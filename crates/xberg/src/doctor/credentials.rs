//! Whether each configured LLM stage has a credential. Variable names are reported, values never.

use super::DoctorCheck;
use crate::core::config::layout::FormulaModel;
use crate::core::config::{
    EmbeddingModelType, ExtractionConfig, LlmConfig, NerBackendKind, NerConfig, VlmFallbackPolicy,
};
use crate::types::SummaryStrategy;

const SHARED_VARIABLE: &str = "XBERG_LLM_API_KEY";

/// Where the provider of a model reads its API key from.
#[cfg_attr(not(all(feature = "liter-llm", not(target_arch = "wasm32"))), allow(dead_code))]
pub(super) enum ProviderKey {
    Variable(String),
    NotRequired,
    Unknown,
    /// This build has no LLM client, so no stage can run.
    #[cfg_attr(all(feature = "liter-llm", not(target_arch = "wasm32")), allow(dead_code))]
    NotCompiled,
}

struct Stage<'a> {
    location: String,
    llm: &'a LlmConfig,
}

pub(super) fn check(
    config: &ExtractionConfig,
    provider_key: &dyn Fn(&str) -> ProviderKey,
    is_set: &dyn Fn(&str) -> bool,
) -> Vec<DoctorCheck> {
    let stages = stages(config);
    if stages.is_empty() {
        return vec![DoctorCheck::skip("llm.credentials", "no LLM stage is configured")];
    }
    stages
        .iter()
        .map(|stage| check_stage(stage, provider_key, is_set))
        .collect()
}

fn check_stage(
    stage: &Stage<'_>,
    provider_key: &dyn Fn(&str) -> ProviderKey,
    is_set: &dyn Fn(&str) -> bool,
) -> DoctorCheck {
    let name = format!("llm.credentials.{}", stage.location);
    let llm = stage.llm;
    let source = match provider_key(&llm.model) {
        ProviderKey::NotCompiled => return DoctorCheck::skip(name, "LLM support is not compiled into this build"),
        source => source,
    };
    let is_filled = |value: &Option<String>| value.as_deref().is_some_and(|value| !value.is_empty());
    let has_bedrock_keys = llm.model.starts_with("bedrock/")
        && llm
            .bedrock
            .as_ref()
            .is_some_and(|aws| is_filled(&aws.access_key_id) && is_filled(&aws.secret_access_key));
    if is_filled(&llm.api_key) || llm.credential_provider.is_some() || has_bedrock_keys {
        return DoctorCheck::pass(name, "the configuration supplies a credential");
    }
    let variable = match source {
        ProviderKey::NotRequired => return DoctorCheck::pass(name, "the provider needs no API key"),
        ProviderKey::Unknown | ProviderKey::NotCompiled => {
            return DoctorCheck::warn(
                name,
                "no api_key, and the variable this model's provider reads is not known",
            );
        }
        ProviderKey::Variable(variable) => variable,
    };
    if llm.base_url.is_some() {
        return DoctorCheck::warn(
            name,
            format!("no api_key for a custom base_url; {variable} may not apply to that endpoint"),
        );
    }
    if llm.load_env != Some(false) && is_set(&variable) {
        return DoctorCheck::pass(name, format!("{variable} is set"));
    }
    if is_set(SHARED_VARIABLE) {
        return DoctorCheck::warn(
            name,
            format!(
                "{SHARED_VARIABLE} applies to this stage in extract and batch only; serve and mcp need \
                 {variable} or the stage's api_key"
            ),
        );
    }
    DoctorCheck::fail(
        name,
        format!(
            "no API key: set {variable} or the stage's api_key; extract and batch also accept \
             {SHARED_VARIABLE} or --api-key-file"
        ),
    )
}

fn stages(config: &ExtractionConfig) -> Vec<Stage<'_>> {
    fn push<'a>(stages: &mut Vec<Stage<'a>>, location: impl Into<String>, llm: Option<&'a LlmConfig>) {
        if let Some(llm) = llm {
            stages.push(Stage {
                location: location.into(),
                llm,
            });
        }
    }
    fn ner_llm(ner: Option<&NerConfig>) -> Option<&LlmConfig> {
        ner.filter(|ner| ner.backend == NerBackendKind::Llm)
            .and_then(|ner| ner.llm.as_ref())
    }

    let mut stages = Vec::new();
    for (location, llm) in ocr_models(config) {
        push(&mut stages, location, Some(llm));
    }
    push(
        &mut stages,
        "structured_extraction.llm",
        config.structured_extraction.as_ref().map(|section| &section.llm),
    );
    let embedding = config
        .chunking
        .as_ref()
        .and_then(|chunking| chunking.embedding.as_ref())
        .and_then(|embedding| match &embedding.model {
            EmbeddingModelType::Llm { llm } => Some(llm.as_ref()),
            _ => None,
        });
    push(&mut stages, "chunking.embedding.model.llm", embedding);
    push(
        &mut stages,
        "translation.llm",
        config.translation.as_ref().map(|section| &section.llm),
    );
    push(
        &mut stages,
        "page_classification.llm",
        config.page_classification.as_ref().map(|section| &section.llm),
    );
    push(
        &mut stages,
        "chunk_classification.llm",
        config.chunk_classification.as_ref().map(|section| &section.llm),
    );
    push(
        &mut stages,
        "captioning.llm",
        config.captioning.as_ref().map(|section| &section.llm),
    );
    push(
        &mut stages,
        "image_classification.llm",
        config.image_classification.as_ref().map(|section| &section.llm),
    );
    let summary = config
        .summarization
        .as_ref()
        .filter(|section| section.strategy == SummaryStrategy::Abstractive)
        .and_then(|section| section.llm.as_ref());
    push(&mut stages, "summarization.llm", summary);
    push(&mut stages, "ner.llm", ner_llm(config.ner.as_ref()));
    let redaction_ner = config.redaction.as_ref().and_then(|redaction| redaction.ner.as_ref());
    push(&mut stages, "redaction.ner.llm", ner_llm(redaction_ner));
    stages
}

fn ocr_models(config: &ExtractionConfig) -> Vec<(String, &LlmConfig)> {
    let Some(ocr) = config.ocr.as_ref() else {
        return Vec::new();
    };
    let single = ocr.vlm_config.as_ref().map(|llm| ("ocr.vlm_config".to_string(), llm));
    if config.effective_disable_ocr() {
        return single.filter(|_| layout_reads_with_vlm(config)).into_iter().collect();
    }
    let pipeline = ocr.pipeline.iter().flat_map(|pipeline| &pipeline.stages).enumerate();
    single
        .into_iter()
        .chain(pipeline.filter_map(|(index, stage)| {
            let location = format!("ocr.pipeline.stages.{index}.vlm_config");
            stage.vlm_config.as_ref().map(|llm| (location, llm))
        }))
        .collect()
}

/// Whether layout regions go to `ocr.vlm_config`, which disabling OCR does not stop: it skips page
/// OCR only.
fn layout_reads_with_vlm(config: &ExtractionConfig) -> bool {
    let Some(layout) = config.layout.as_ref() else {
        return false;
    };
    let reads_regions = match &layout.vlm_regions {
        Some(regions) => regions.tables || regions.figures,
        None => config
            .ocr
            .as_ref()
            .is_some_and(|ocr| ocr.vlm_fallback != VlmFallbackPolicy::Disabled),
    };
    reads_regions || layout.formula_model == Some(FormulaModel::Vlm)
}

#[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
pub(super) fn provider_key(model: &str) -> ProviderKey {
    use liter_llm::AuthType;

    let Ok(providers) = liter_llm::all_providers() else {
        return ProviderKey::Unknown;
    };
    let provider = match model.split_once('/') {
        Some((prefix, _)) => providers.iter().find(|provider| provider.name == prefix),
        None => providers.iter().find(|provider| {
            provider
                .model_prefixes
                .iter()
                .flatten()
                .any(|prefix| model.starts_with(prefix.as_str()))
        }),
    };
    match provider.and_then(|provider| provider.auth.as_ref()) {
        Some(auth) if auth.auth_type == AuthType::None => ProviderKey::NotRequired,
        Some(auth) => auth.env_var.clone().map_or(ProviderKey::Unknown, ProviderKey::Variable),
        None => ProviderKey::Unknown,
    }
}

#[cfg(not(all(feature = "liter-llm", not(target_arch = "wasm32"))))]
pub(super) fn provider_key(_model: &str) -> ProviderKey {
    ProviderKey::NotCompiled
}

pub(super) fn variable_is_set(variable: &str) -> bool {
    std::env::var_os(variable).is_some_and(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::TranslationConfig;
    use crate::doctor::ProbeStatus;

    fn translation(llm: LlmConfig) -> ExtractionConfig {
        ExtractionConfig {
            translation: Some(TranslationConfig {
                target_lang: "de".to_string(),
                source_lang: None,
                preserve_markup: false,
                max_segment_chars: TranslationConfig::default_max_segment_chars(),
                llm,
            }),
            ..Default::default()
        }
    }

    fn model() -> LlmConfig {
        LlmConfig {
            model: "openai/gpt-4o-mini".to_string(),
            ..Default::default()
        }
    }

    fn run(config: &ExtractionConfig, set: &[&str]) -> (ProbeStatus, String) {
        let checks = check(
            config,
            &|_| ProviderKey::Variable("OPENAI_API_KEY".to_string()),
            &|variable| set.contains(&variable),
        );
        assert_eq!(checks.len(), 1);
        (checks[0].status, checks[0].message.clone())
    }

    #[test]
    fn no_llm_stage_is_skipped() {
        let checks = check(&ExtractionConfig::default(), &|_| ProviderKey::Unknown, &|_| false);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].name, "llm.credentials");
        assert_eq!(checks[0].status, ProbeStatus::Skip);
    }

    #[test]
    fn a_missing_key_fails_and_names_every_source() {
        assert_eq!(
            run(&translation(model()), &[]),
            (
                ProbeStatus::Fail,
                "no API key: set OPENAI_API_KEY or the stage's api_key; extract and batch also accept \
                 XBERG_LLM_API_KEY or --api-key-file"
                    .to_string()
            )
        );
    }

    #[test]
    fn a_configured_or_environment_key_passes_without_showing_it() {
        let configured = translation(LlmConfig {
            api_key: Some("configured-value".to_string()),
            ..model()
        });
        let (status, message) = run(&configured, &[]);
        assert_eq!(status, ProbeStatus::Pass);
        assert!(!message.contains("configured-value"));
        assert_eq!(
            run(&translation(model()), &["OPENAI_API_KEY"]),
            (ProbeStatus::Pass, "OPENAI_API_KEY is set".to_string())
        );
    }

    #[test]
    fn the_shared_variable_alone_warns_about_the_servers() {
        assert_eq!(run(&translation(model()), &["XBERG_LLM_API_KEY"]).0, ProbeStatus::Warn);
    }

    fn verdicts(config: serde_json::Value, set: &[&str]) -> Vec<(String, ProbeStatus, String)> {
        let config: ExtractionConfig = serde_json::from_value(config).unwrap();
        let provider_key = |model: &str| match model.split_once('/') {
            Some(("keyless", _)) => ProviderKey::NotRequired,
            Some(("openai", _)) => ProviderKey::Variable("OPENAI_API_KEY".to_string()),
            _ => ProviderKey::Unknown,
        };
        check(&config, &provider_key, &|variable| set.contains(&variable))
            .into_iter()
            .map(|check| (check.name, check.status, check.message))
            .collect()
    }

    #[test]
    fn every_stage_is_reported_and_takes_the_shared_key() {
        let llm = serde_json::json!({"model": "openai/gpt-4o-mini"});
        let ner = serde_json::json!({"backend": "llm", "llm": llm});
        let checks = verdicts(
            serde_json::json!({
                "ocr": {
                    "vlm_config": llm,
                    "pipeline": {"stages": [{"backend": "tesseract"}, {"backend": "vlm", "vlm_config": llm}]}
                },
                "structured_extraction": {"schema": {}, "llm": llm},
                "chunking": {"embedding": {"model": {"type": "llm", "llm": llm}}},
                "translation": {"target_lang": "de", "llm": llm},
                "page_classification": {"labels": ["a"], "llm": llm},
                "chunk_classification": {"definitions": [], "llm": llm},
                "captioning": {"llm": llm},
                "image_classification": {"llm": llm},
                "summarization": {"strategy": "abstractive", "llm": llm},
                "ner": ner,
                "redaction": {"ner": ner}
            }),
            &["XBERG_LLM_API_KEY"],
        );

        let statuses: Vec<_> = checks
            .iter()
            .map(|(name, status, _)| (name.as_str(), *status))
            .collect();
        let expected = [
            ("llm.credentials.ocr.vlm_config", ProbeStatus::Warn),
            ("llm.credentials.ocr.pipeline.stages.1.vlm_config", ProbeStatus::Warn),
            ("llm.credentials.structured_extraction.llm", ProbeStatus::Warn),
            ("llm.credentials.chunking.embedding.model.llm", ProbeStatus::Warn),
            ("llm.credentials.translation.llm", ProbeStatus::Warn),
            ("llm.credentials.page_classification.llm", ProbeStatus::Warn),
            ("llm.credentials.chunk_classification.llm", ProbeStatus::Warn),
            ("llm.credentials.captioning.llm", ProbeStatus::Warn),
            ("llm.credentials.image_classification.llm", ProbeStatus::Warn),
            ("llm.credentials.summarization.llm", ProbeStatus::Warn),
            ("llm.credentials.ner.llm", ProbeStatus::Warn),
            ("llm.credentials.redaction.ner.llm", ProbeStatus::Warn),
        ];
        assert_eq!(statuses, expected);
        assert_eq!(
            checks[6].2,
            "XBERG_LLM_API_KEY applies to this stage in extract and batch only; serve and mcp need \
             OPENAI_API_KEY or the stage's api_key"
        );
    }

    #[test]
    fn a_custom_endpoint_a_keyless_provider_and_an_unknown_provider_have_their_own_verdicts() {
        let verdict = |llm: serde_json::Value| {
            let config = serde_json::json!({"translation": {"target_lang": "de", "llm": llm}});
            let (_, status, message) = verdicts(config, &["OPENAI_API_KEY"]).remove(0);
            (status, message)
        };

        assert_eq!(
            verdict(serde_json::json!({"model": "openai/gpt-4o-mini", "base_url": "http://localhost:8000/v1"})),
            (
                ProbeStatus::Warn,
                "no api_key for a custom base_url; OPENAI_API_KEY may not apply to that endpoint".to_string()
            )
        );
        assert_eq!(
            verdict(serde_json::json!({"model": "keyless/llama3"})),
            (ProbeStatus::Pass, "the provider needs no API key".to_string())
        );
        assert_eq!(
            verdict(serde_json::json!({"model": "mystery/model"})),
            (
                ProbeStatus::Warn,
                "no api_key, and the variable this model's provider reads is not known".to_string()
            )
        );
    }

    #[test]
    fn a_bedrock_key_pair_counts_as_a_configured_credential() {
        let status = |model: &str, bedrock: serde_json::Value| {
            let llm = serde_json::json!({"model": model, "bedrock": bedrock});
            let config = serde_json::json!({"translation": {"target_lang": "de", "llm": llm}});
            verdicts(config, &[]).remove(0).1
        };
        let pair = serde_json::json!({"access_key_id": "id", "secret_access_key": "secret"});

        assert_eq!(status("bedrock/amazon.nova-lite-v1:0", pair.clone()), ProbeStatus::Pass);
        assert_eq!(
            status(
                "bedrock/amazon.nova-lite-v1:0",
                serde_json::json!({"access_key_id": "id"})
            ),
            ProbeStatus::Warn
        );
        assert_eq!(status("mystery/model", pair), ProbeStatus::Warn);
    }

    #[test]
    fn disabled_ocr_keeps_the_vlm_stage_that_layout_regions_read_with() {
        let llm = serde_json::json!({"model": "openai/gpt-4o-mini"});
        let statuses = |mut config: serde_json::Value| {
            config["ocr"]["vlm_config"] = llm.clone();
            config["ocr"]["pipeline"] = serde_json::json!({"stages": [{"backend": "vlm", "vlm_config": llm}]});
            verdicts(config, &[])
                .into_iter()
                .map(|(name, status, _)| (name, status))
                .collect::<Vec<_>>()
        };
        let vlm_stage = [("llm.credentials.ocr.vlm_config".to_string(), ProbeStatus::Fail)];
        let no_stage = [("llm.credentials".to_string(), ProbeStatus::Skip)];
        let formulas = serde_json::json!({"formula_model": "vlm"});

        assert_eq!(
            statuses(serde_json::json!({"ocr_mode": {"mode": "disabled"}, "ocr": {}, "layout": formulas})),
            vlm_stage
        );
        assert_eq!(
            statuses(serde_json::json!({"ocr": {"enabled": false}, "layout": formulas})),
            vlm_stage
        );
        assert_eq!(
            statuses(serde_json::json!({"ocr": {"enabled": false}, "layout": {"vlm_regions": {}}})),
            vlm_stage
        );
        assert_eq!(
            statuses(serde_json::json!({"ocr": {"enabled": false, "vlm_fallback": {"mode": "always"}}, "layout": {}})),
            vlm_stage
        );
        assert_eq!(
            statuses(serde_json::json!({"ocr": {"enabled": false}, "layout": {}})),
            no_stage
        );
        assert_eq!(statuses(serde_json::json!({"ocr": {"enabled": false}})), no_stage);
    }

    #[test]
    fn a_build_without_llm_support_skips_every_stage() {
        let configured = translation(LlmConfig {
            api_key: Some("configured-value".to_string()),
            ..model()
        });
        for config in [configured, translation(model())] {
            let checks = check(&config, &|_| ProviderKey::NotCompiled, &|_| false);
            assert_eq!(checks.len(), 1);
            assert_eq!(checks[0].name, "llm.credentials.translation.llm");
            assert_eq!(checks[0].status, ProbeStatus::Skip);
            assert_eq!(checks[0].message, "LLM support is not compiled into this build");
        }
    }

    #[cfg(not(all(feature = "liter-llm", not(target_arch = "wasm32"))))]
    #[test]
    fn the_production_probe_reports_missing_llm_support() {
        assert!(matches!(provider_key("openai/gpt-4o-mini"), ProviderKey::NotCompiled));
    }

    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    #[test]
    fn provider_variables_come_from_the_provider_catalog() {
        assert!(matches!(
            provider_key("anthropic/claude-sonnet-4-20250514"),
            ProviderKey::Variable(variable) if variable == "ANTHROPIC_API_KEY"
        ));
        assert!(matches!(provider_key("ollama/llama3"), ProviderKey::NotRequired));
        assert!(matches!(provider_key("no-such-provider/model"), ProviderKey::Unknown));
    }
}
