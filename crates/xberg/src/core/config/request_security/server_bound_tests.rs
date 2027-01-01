//! A request that drops a section does not lift the server's limits from a per-input override.

use serde_json::json;

use super::adopt_file_operator_policy;
use crate::core::config::{ExtractionConfig, FileExtractionConfig};

#[test]
fn should_hold_a_per_input_override_to_the_server_limits_when_the_request_drops_the_section() {
    let operator: ExtractionConfig = serde_json::from_value(json!({
        "keywords": {"max_input_bytes": 10},
        "pdf_options": {"plan_regions": {"max_segments": 10}}
    }))
    .expect("operator config");
    let caller = json!({"keywords": null, "pdf_options": null});
    let effective = super::resolve_caller_extraction_config(&operator, Some(&caller))
        .map_err(|error| error.reason)
        .expect("caller config resolves");
    let mut file: FileExtractionConfig = serde_json::from_value(json!({
        "keywords": {"max_input_bytes": 1000},
        "pdf_options": {"plan_regions": {"max_segments": 1000}}
    }))
    .expect("file config");

    adopt_file_operator_policy(&mut file, &effective);
    super::adopt_file_operator_bounds(&mut file, &operator);

    assert_eq!(file.keywords.map(|keywords| keywords.max_input_bytes), Some(10));
    assert_eq!(
        file.pdf_options
            .and_then(|pdf| pdf.plan_regions)
            .map(|regions| regions.max_segments),
        Some(10)
    );
}

#[test]
fn should_hold_a_per_input_embed_timeout_to_the_server_value_when_the_request_drops_chunking() {
    let operator: ExtractionConfig =
        serde_json::from_value(json!({"chunking": {"embedding": {"embed_timeout_secs": 30}}}))
            .expect("operator config");
    let effective = super::resolve_caller_extraction_config(&operator, Some(&json!({"chunking": null})))
        .map_err(|error| error.reason)
        .expect("caller config resolves");
    let mut file: FileExtractionConfig =
        serde_json::from_value(json!({"chunking": {"embedding": {"embed_timeout_secs": 3600}}})).expect("file config");

    adopt_file_operator_policy(&mut file, &effective);
    super::adopt_file_operator_bounds(&mut file, &operator);

    let embedding = file.chunking.and_then(|chunking| chunking.embedding);
    assert_eq!(embedding.map(|embedding| embedding.embed_timeout_secs), Some(30));
}

#[cfg(feature = "transcription-types")]
#[test]
fn should_hold_a_per_input_override_to_the_server_transcription_limits_when_the_request_drops_the_section() {
    let operator: ExtractionConfig = serde_json::from_value(json!({"transcription": {
        "max_duration_ms": 1000,
        "max_bytes": 2000,
        "transcription_timeout_secs": 30,
        "allow_network": false,
        "verify_hash": true
    }}))
    .expect("operator config");
    let effective = super::resolve_caller_extraction_config(&operator, Some(&json!({"transcription": null})))
        .map_err(|error| error.reason)
        .expect("caller config resolves");
    let mut file: FileExtractionConfig = serde_json::from_value(json!({"transcription": {
        "max_duration_ms": 100_000,
        "max_bytes": 200_000,
        "transcription_timeout_secs": 3600,
        "allow_network": true,
        "verify_hash": false
    }}))
    .expect("file config");

    adopt_file_operator_policy(&mut file, &effective);
    super::adopt_file_operator_bounds(&mut file, &operator);

    assert_eq!(
        file.transcription.map(|transcription| (
            transcription.max_duration_ms,
            transcription.max_bytes,
            transcription.transcription_timeout_secs,
            transcription.allow_network,
            transcription.verify_hash,
        )),
        Some((Some(1000), Some(2000), 30, false, true))
    );
}

#[cfg(feature = "transcription-types")]
#[test]
fn should_compose_remote_request_and_per_input_transcription_limits() {
    use crate::core::config::TranscriptionConfig;
    use crate::service::remote::{self, RemotePolicy};

    let operator: ExtractionConfig = serde_json::from_value(json!({
        "transcription": {
            "max_duration_ms": 30_000,
            "max_bytes": 4_194_304,
            "transcription_timeout_secs": 40,
            "allow_network": false,
            "verify_hash": true
        }
    }))
    .expect("operator config");
    let policy = RemotePolicy {
        remote_caller: true,
        allow_local_paths: false,
        allow_caller_llm_env_credentials: false,
    };
    let request = policy
        .resolve_request(
            &operator,
            Some(&json!({
                "transcription": {
                    "language": "en",
                    "max_duration_ms": 12_000,
                    "transcription_timeout_secs": 25
                }
            })),
        )
        .expect("ordinary request settings resolve");
    let config_values = |config: &TranscriptionConfig| {
        (
            config.max_duration_ms,
            config.max_bytes,
            config.transcription_timeout_secs,
            config.allow_network,
            config.verify_hash,
        )
    };
    let request_limits = (Some(12_000), Some(4_194_304), 25, false, true);
    assert_eq!(request.transcription.as_ref().map(config_values), Some(request_limits));

    let resolve_input = |mut value| {
        remote::prepare_input_override(&request, &mut value).expect("input overrides merge");
        let mut input: FileExtractionConfig = serde_json::from_value(value).expect("typed input config");
        policy
            .check_input_llm_stages(&request, &input)
            .expect("ordinary options do not change provider selection");
        remote::adopt_input_operator_policy(&mut input, &request);
        remote::hold_input_to_server_limits(&mut input, &operator);
        request.with_file_overrides(&input)
    };

    let first = resolve_input(json!({
        "transcription": {
            "language": "fr",
            "timestamps": true,
            "max_duration_ms": 15_000,
            "max_bytes": 1_048_576
        }
    }));
    let first = first.transcription.expect("per-input transcription settings");
    assert_eq!(config_values(&first), (Some(12_000), Some(1_048_576), 25, false, true));
    assert_eq!(first.language.as_deref(), Some("fr"));
    assert!(first.timestamps);

    let second = resolve_input(json!({"pages": {"extract_pages": true}}));
    assert!(second.pages.expect("per-input page setting").extract_pages);
    let second = second.transcription.expect("inherited transcription settings");
    assert_eq!(config_values(&second), request_limits);
    assert_eq!(second.language.as_deref(), Some("en"));
    assert!(!second.timestamps);
}
