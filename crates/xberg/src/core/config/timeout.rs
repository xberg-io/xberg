//! Time limits are configured in whole seconds, where `0` means no limit.

use std::time::Duration;

use serde::{Deserialize, Deserializer};

/// The duration to enforce for a configured limit, or `None` when the limit is `0`.
#[cfg_attr(not(all(feature = "tokio-runtime", not(target_arch = "wasm32"))), allow(dead_code))]
pub(crate) fn timeout_from_secs(secs: u64) -> Option<Duration> {
    (secs > 0).then(|| Duration::from_secs(secs))
}

/// `deserialize_with` for a limit whose default is `DEFAULT`. Bindings send an unset field as an
/// explicit `null`, which has to read as the default and not as `0`.
pub(crate) fn null_as<'de, const DEFAULT: u64, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<u64>::deserialize(deserializer)?.unwrap_or(DEFAULT))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::core::config::{
        EmbeddingConfig, ExtractionConfig, LateInteractionConfig, RerankerConfig, SparseEmbeddingConfig,
        TranscriptionConfig,
    };

    #[test]
    fn zero_is_no_limit() {
        assert_eq!(timeout_from_secs(0), None);
        assert_eq!(timeout_from_secs(30), Some(Duration::from_secs(30)));
    }

    fn assert_limit_contract<T>(field: &str, default: u64)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + Default,
    {
        let omitted: T = serde_json::from_value(json!({})).unwrap();
        let omitted = serde_json::to_value(omitted).unwrap();
        assert_eq!(
            serde_json::to_value(T::default()).unwrap()[field],
            omitted[field],
            "{field}"
        );
        assert_eq!(omitted[field], json!(default), "{field}");

        for (input, expected) in [(Value::Null, default), (json!(0), 0), (json!(7), 7)] {
            let parsed: T = serde_json::from_value(json!({ field: input })).unwrap();
            let serialized = serde_json::to_value(&parsed).unwrap();
            assert_eq!(serialized[field], json!(expected), "{field} from {input}");
        }

        for expected in [0, 7] {
            let parsed: T = toml::from_str(&format!("{field} = {expected}")).unwrap();
            assert_eq!(
                serde_json::to_value(parsed).unwrap()[field],
                json!(expected),
                "{field} from TOML"
            );
        }
    }

    #[test]
    fn every_limit_round_trips_zero_and_reads_null_as_its_default() {
        assert_limit_contract::<ExtractionConfig>("extraction_timeout_secs", 600);
        assert_limit_contract::<EmbeddingConfig>("embed_timeout_secs", 60);
        assert_limit_contract::<SparseEmbeddingConfig>("embed_timeout_secs", 60);
        assert_limit_contract::<LateInteractionConfig>("embed_timeout_secs", 60);
        assert_limit_contract::<RerankerConfig>("rerank_timeout_secs", 60);
        assert_limit_contract::<TranscriptionConfig>("transcription_timeout_secs", 600);
    }

    #[test]
    fn renamed_keys_are_rejected() {
        fn rejects<T: serde::de::DeserializeOwned>(old: &str) {
            let error = serde_json::from_value::<T>(json!({ old: 1 }))
                .err()
                .unwrap_or_else(|| panic!("{old} must be rejected"));
            assert!(error.to_string().contains(old), "{old}: {error}");
        }
        rejects::<EmbeddingConfig>("max_embed_duration_secs");
        rejects::<SparseEmbeddingConfig>("max_embed_duration_secs");
        rejects::<LateInteractionConfig>("max_embed_duration_secs");
        rejects::<RerankerConfig>("max_rerank_duration_secs");
        rejects::<TranscriptionConfig>("timeout_ms");
        rejects::<crate::core::config::FileExtractionConfig>("timeout_secs");
    }

    #[test]
    fn a_per_file_extraction_timeout_round_trips() {
        let parsed: crate::core::config::FileExtractionConfig =
            serde_json::from_value(json!({"extraction_timeout_secs": 0})).unwrap();
        assert_eq!(parsed.extraction_timeout_secs, Some(0));
        assert_eq!(
            serde_json::to_value(&parsed).unwrap(),
            json!({"extraction_timeout_secs": 0})
        );
    }

    #[test]
    fn every_limit_is_accepted_at_seven_days_and_rejected_above() {
        type ConfigWithLimit = fn(u64) -> Value;
        let seconds: &[(&str, ConfigWithLimit)] = &[
            ("extraction_timeout_secs", |n| json!({"extraction_timeout_secs": n})),
            (
                "chunking.embedding.embed_timeout_secs",
                |n| json!({"chunking": {"embedding": {"embed_timeout_secs": n}}}),
            ),
            (
                "chunking.sparse_embedding.embed_timeout_secs",
                |n| json!({"chunking": {"sparse_embedding": {"embed_timeout_secs": n}}}),
            ),
            (
                "chunking.late_interaction.embed_timeout_secs",
                |n| json!({"chunking": {"late_interaction": {"embed_timeout_secs": n}}}),
            ),
            (
                "timeout_secs",
                |n| json!({"translation": {"target_lang": "de", "llm": {"model": "openai/gpt-4o-mini", "timeout_secs": n}}}),
            ),
        ];
        let validate = |value: Value| serde_json::from_value::<ExtractionConfig>(value).unwrap().validate();
        for (field, config) in seconds {
            validate(config(0)).unwrap();
            validate(config(604_800)).unwrap();
            let message = validate(config(604_801)).unwrap_err().to_string();
            assert!(
                message.contains(&format!(
                    "{field} must be at most 604800 seconds (0 disables the limit), got 604801"
                )),
                "{field}: {message}"
            );
        }
    }

    #[cfg(feature = "transcription-types")]
    #[test]
    fn the_transcription_limit_is_accepted_at_seven_days_and_rejected_above() {
        let validate = |secs: u64| {
            serde_json::from_value::<ExtractionConfig>(json!({"transcription": {"transcription_timeout_secs": secs}}))
                .unwrap()
                .validate()
        };
        validate(0).unwrap();
        validate(604_800).unwrap();
        assert_eq!(
            validate(604_801).unwrap_err().to_string(),
            "Validation error: transcription.transcription_timeout_secs must be at most 604800 seconds \
             (0 disables the limit), got 604801"
        );
    }
}
