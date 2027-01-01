use super::*;

// The assertions below pin the message each refusal carries; `policy` tests pin the pointer. ~keep
fn validate_caller_extraction_config(config: &Value) -> Result<(), String> {
    super::validate_caller_extraction_config(config).map_err(|error| error.reason)
}

fn resolve_caller_extraction_config(
    operator: &crate::ExtractionConfig,
    caller: Option<&Value>,
) -> Result<crate::ExtractionConfig, String> {
    super::resolve_caller_extraction_config(operator, caller).map_err(|error| error.reason)
}

fn resolve_remote_caller_extraction_config(
    operator: &crate::ExtractionConfig,
    caller: Option<&Value>,
    allow_env_credentials: bool,
) -> Result<crate::ExtractionConfig, String> {
    super::resolve_remote_caller_extraction_config(operator, caller, allow_env_credentials)
        .map_err(|error| error.reason)
}

fn check_caller_tessdata_model(operator: &crate::ExtractionConfig, caller: &Value) -> Result<(), String> {
    super::check_caller_tessdata_model(operator, caller).map_err(|error| error.reason)
}

fn strip_per_input_tessdata_model(effective: &crate::ExtractionConfig, input: &mut Value) -> Result<(), String> {
    super::strip_per_input_tessdata_model(effective, input).map_err(|error| error.reason)
}

fn check_caller_llm_stages(operator: &Value, run: &Value, allow_env_credentials: bool) -> Result<(), String> {
    super::check_caller_llm_stages(operator, run, allow_env_credentials).map_err(|error| error.reason)
}

fn reject_caller_input_llm_stages(
    effective: &crate::ExtractionConfig,
    input: &crate::FileExtractionConfig,
    allow_env_credentials: bool,
) -> Result<(), String> {
    super::reject_caller_input_llm_stages(effective, input, allow_env_credentials).map_err(|error| error.reason)
}

#[test]
fn should_reject_a_concurrency_section_from_a_caller() {
    let caller = serde_json::json!({"concurrency": {}});
    let error = resolve_caller_extraction_config(&Default::default(), Some(&caller)).unwrap_err();
    assert!(error.contains("unknown field `concurrency`"), "{error}");
}

#[test]
#[cfg(feature = "html")]
fn should_preserve_omitted_operator_html_settings() {
    use super::super::html_output::{HtmlOutputConfig, HtmlTheme};

    let operator = super::super::ExtractionConfig {
        html_output: Some(HtmlOutputConfig {
            css_file: Some("operator.css".into()),
            theme: HtmlTheme::Dark,
            class_prefix: "operator-".into(),
            embed_css: false,
            ..Default::default()
        }),
        ..Default::default()
    };
    let caller = serde_json::json!({"html_output": {"css": "body { color: red; }", "embed_css": true}});
    let resolved = resolve_caller_extraction_config(&operator, Some(&caller)).unwrap();
    let html = resolved.html_output.as_ref().unwrap();
    assert_eq!(html.css_file.as_deref(), Some(std::path::Path::new("operator.css")));
    assert_eq!(html.theme, HtmlTheme::Dark);
    assert_eq!(html.class_prefix, "operator-");
    assert_eq!(html.css.as_deref(), Some("body { color: red; }"));
    assert!(html.embed_css);

    let mut file = super::super::FileExtractionConfig {
        html_output: Some(HtmlOutputConfig::default()),
        ..Default::default()
    };
    adopt_file_operator_policy(&mut file, &resolved);
    assert_eq!(file.html_output.unwrap().css_file, html.css_file);
}

const LLM_PATHS: &[&[&str]] = &[
    &["structured_extraction", "llm"],
    &["ocr", "vlm_config"],
    &["chunking", "embedding", "model", "llm"],
    &["ner", "llm"],
    &["redaction", "ner", "llm"],
    &["summarization", "llm"],
    &["translation", "llm"],
    &["page_classification", "llm"],
    &["chunk_classification", "llm"],
    &["captioning", "llm"],
    &["image_classification", "llm"],
];

const FORBIDDEN_FIELDS: &[&str] = &[
    "api_key",
    "base_url",
    "load_env",
    "headers",
    "providers",
    "bedrock",
    "credential_provider",
];

const OPERATOR_OWNED_FIELDS: &[&str] = &[
    "/html_output/css_file",
    "/tree_sitter/cache_dir",
    "/ocr/tessdata_path",
    "/chunking/embedding/cache_dir",
    "/chunking/embedding/model/model_id",
    "/chunking/embedding/model/dimensions",
    "/chunking/embedding/model/pooling",
    "/chunking/embedding/model/additional_files",
    "/chunking/embedding/acceleration/provider",
    "/chunking/embedding/acceleration/device_id",
    "/chunking/sparse_embedding/cache_dir",
    "/chunking/sparse_embedding/model/model_id",
    "/chunking/sparse_embedding/model/model_file",
    "/chunking/sparse_embedding/model/additional_files",
    "/chunking/sparse_embedding/acceleration/provider",
    "/chunking/sparse_embedding/acceleration/device_id",
    "/chunking/late_interaction/cache_dir",
    "/chunking/late_interaction/model/model_id",
    "/chunking/late_interaction/model/model_file",
    "/chunking/late_interaction/model/additional_files",
    "/chunking/late_interaction/acceleration/provider",
    "/chunking/late_interaction/acceleration/device_id",
    #[cfg(feature = "chunking-tokenizers")]
    "/chunking/sizing/cache_dir",
    #[cfg(feature = "chunking-tokenizers")]
    "/chunking/sizing/model",
    "/transcription/model_cache_dir",
    "/redaction/findings_path",
    "/redaction/ner/model",
    "/redaction/ner/acceleration/provider",
    "/redaction/ner/acceleration/device_id",
    "/ner/model",
    "/ner/acceleration/provider",
    "/ner/acceleration/device_id",
    "/acceleration/provider",
    "/acceleration/device_id",
    "/layout/acceleration/provider",
    "/layout/acceleration/device_id",
    "/cache_namespace",
];

/// LLM settings, besides the credential and transport ones, that only the operator sets.
const OPERATOR_OWNED_LLM_FIELDS: &[&str] = &[
    "cache",
    "budget",
    "rate_limit",
    "tracing",
    "cost_tracking",
    "cooldown_secs",
    "health_check_secs",
];

const OPERATOR_OWNED_OCR_ENGINE_FIELDS: &[&str] = &[
    "/tesseract_config/tessdata_path",
    "/paddle_ocr_settings/cache_dir",
    "/backend_options/cache_dir",
    "/backend_options/cache-dir",
    "/backend_options/model_path",
    "/backend_options/model-path",
    "/backend_options/model_id",
    "/backend_options/model-id",
    "/backend_options/hf_revision",
    "/backend_options/hf-revision",
    "/backend_options/revision",
    "/backend_options/security_limits",
    "/backend_options/device",
    "/backend_options/model/detector_path",
    "/backend_options/model/recognizer_path",
    "/backend_options/model/cache_dir",
    "/backend_options/model/registry_owner",
    "/backend_options/model/accelerator",
];

#[cfg(feature = "url-config-types")]
const FORBIDDEN_CRAWL_FIELDS: &[&str] = &[
    "/danger_accept_invalid_certs",
    "/ssrf",
    "/ssrf_deny_private_explicit",
    "/max_redirects",
    "/proxy",
    "/browser/proxy",
    "/browser/endpoint",
    "/browser/chrome_path",
    "/browser/chrome_args",
    "/browser/private_pipe",
    "/browser/eval_script",
    "/browser/session_affinity",
    "/browser_profile",
    "/save_browser_profile",
    "/document_output_dir",
    "/warc_output",
];

fn nested_config(path: &[&str], field: &str, value: Value) -> Value {
    let mut current = serde_json::json!({field: value});
    for segment in path.iter().rev() {
        current = serde_json::json!({(*segment): current});
    }
    current
}

fn value_with_pointer(pointer: &str, leaf: Value) -> Value {
    pointer
        .split('/')
        .filter(|segment| !segment.is_empty())
        .rev()
        .fold(leaf, |value, segment| serde_json::json!({segment: value}))
}

#[test]
fn should_reject_each_transport_field_at_every_llm_path() {
    for path in LLM_PATHS {
        for field in FORBIDDEN_FIELDS {
            let config = nested_config(path, field, serde_json::json!("secret"));
            let error = validate_caller_extraction_config(&config).expect_err("field must be rejected");
            assert_eq!(
                error,
                format!("Caller extraction config may not set {}.{field}", path.join("."))
            );
        }
    }
}

#[test]
fn should_reject_transport_fields_in_each_ocr_pipeline_stage() {
    let config = serde_json::json!({
        "ocr": {
            "pipeline": {
                "stages": [
                    {"vlm_config": {"model": "safe"}},
                    {"vlm_config": {"base_url": "http://internal"}}
                ]
            }
        }
    });

    let error = validate_caller_extraction_config(&config).expect_err("base_url must be rejected");
    assert_eq!(
        error,
        "Caller extraction config may not set ocr.pipeline.stages[1].vlm_config.base_url"
    );
}

#[test]
fn should_reject_operator_owned_llm_settings_at_every_llm_path() {
    for path in LLM_PATHS {
        for field in OPERATOR_OWNED_LLM_FIELDS {
            let config = nested_config(path, field, serde_json::json!(1));
            assert_eq!(
                validate_caller_extraction_config(&config),
                Err(format!(
                    "Caller extraction config may not set {}.{field}",
                    path.join(".")
                ))
            );
        }
    }
}

#[test]
fn should_allow_null_transport_fields_and_safe_generation_fields() {
    let config = serde_json::json!({
        "structured_extraction": {
            "llm": {
                "api_key": null,
                "base_url": null,
                "load_env": null,
                "headers": null,
                "providers": null,
                "bedrock": null,
                "credential_provider": null,
                "model": "openai/gpt-4o-mini",
                "temperature": 0.2,
                "max_tokens": 100
            }
        }
    });

    assert_eq!(validate_caller_extraction_config(&config), Ok(()));
}

#[test]
fn should_ignore_forbidden_lookalikes_in_opaque_values() {
    let config = serde_json::json!({
        "ocr": {
            "backend_options": {"api_key": "backend-owned"},
            "pipeline": {
                "stages": [{"backend": "custom", "backend_options": {"providers": []}}]
            }
        },
        "structured_extraction": {
            "llm": {
                "model": "openai/gpt-4o-mini",
                "extra_body": {"base_url": "provider-specific", "headers": {"x": "y"}}
            },
            "schema": {
                "type": "object",
                "properties": {"credential_provider": {"type": "string"}}
            }
        }
    });

    assert_eq!(validate_caller_extraction_config(&config), Ok(()));
}

fn operator_with_vlm(llm: super::super::LlmConfig) -> super::super::ExtractionConfig {
    super::super::ExtractionConfig {
        ocr: Some(super::super::OcrConfig {
            vlm_config: Some(llm),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn operator_vlm() -> super::super::LlmConfig {
    super::super::LlmConfig {
        model: "openai/gpt-4o-mini".to_string(),
        temperature: Some(0.2),
        ..Default::default()
    }
}

fn caller_vlm(temperature: f64) -> Value {
    serde_json::json!({"ocr": {"vlm_config": {"model": "openai/gpt-4o-mini", "temperature": temperature}}})
}

fn env_credentials_error(path: &str) -> String {
    format!(
        "Caller extraction config may not use the server's LLM credentials for {path}; \
         the server operator must set XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1 to allow it"
    )
}

/// The operator and effective configs as JSON, after the caller JSON is merged as it runs.
fn operator_and_effective(operator: &super::super::ExtractionConfig, caller: &Value) -> (Value, Value) {
    let effective = resolve_caller_extraction_config(operator, Some(caller)).expect("caller config merges");
    (config_json(operator).unwrap(), config_json(&effective).unwrap())
}

#[test]
fn should_reject_new_llm_stage_at_every_path_without_operator_opt_in() {
    let operator = config_json(&super::super::ExtractionConfig::default()).unwrap();
    for path in LLM_PATHS {
        let effective = nested_config(path, "model", serde_json::json!("openai/gpt-4o-mini"));

        assert_eq!(
            check_caller_llm_stages(&operator, &effective, false),
            Err(env_credentials_error(&path.join(".")))
        );
        assert_eq!(check_caller_llm_stages(&operator, &effective, true), Ok(()));
    }
}

#[test]
fn should_reject_caller_vlm_stage_inheriting_operator_vlm_config_through_pipeline_change() {
    let llm = serde_json::json!({"model": "openai/gpt-4o-mini", "temperature": 0.2});
    let operator = serde_json::json!({
        "ocr": {
            "backend": "tesseract",
            "vlm_config": llm,
            "pipeline": {"stages": [{"backend": "tesseract"}]}
        }
    });
    let caller_stage_without_config = serde_json::json!({
        "ocr": {
            "backend": "tesseract",
            "vlm_config": llm,
            "pipeline": {"stages": [{"backend": "vlm"}]}
        }
    });
    let caller_stage_null_config = serde_json::json!({
        "ocr": {
            "backend": "tesseract",
            "vlm_config": llm,
            "pipeline": {"stages": [{"backend": "vlm", "vlm_config": null}]}
        }
    });

    assert_eq!(
        check_caller_llm_stages(&operator, &operator, false),
        Ok(()),
        "the operator's own pipeline must stay usable"
    );
    for run in [caller_stage_without_config, caller_stage_null_config] {
        assert_eq!(
            check_caller_llm_stages(&operator, &run, false),
            Err(env_credentials_error("ocr.vlm_config")),
            "{run}"
        );
    }

    let operator_config = super::super::ExtractionConfig {
        ocr: Some(super::super::OcrConfig {
            backend: "tesseract".to_string(),
            vlm_config: Some(operator_vlm()),
            pipeline: Some(super::super::OcrPipelineConfig {
                stages: vec![super::super::OcrPipelineStage {
                    backend: "tesseract".to_string(),
                    priority: 100,
                    language: None,
                    preprocessing: None,
                    tesseract_config: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: None,
                }],
                quality_thresholds: Default::default(),
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let caller = serde_json::json!({
        "ocr": {
            "vlm_config": {"model": "openai/gpt-4o-mini", "temperature": 0.2},
            "pipeline": {"stages": [{"backend": "vlm", "vlm_config": null}]}
        }
    });
    assert_eq!(
        resolve_remote_caller_extraction_config(&operator_config, Some(&caller), false).map(drop),
        Err(env_credentials_error("ocr.vlm_config"))
    );
}

#[test]
fn should_reject_new_vlm_in_ocr_pipeline_stage_without_operator_opt_in() {
    let effective = serde_json::json!({
        "ocr": {"pipeline": {"stages": [{"backend": "tesseract"}, {"vlm_config": {"model": "openai/gpt-4o"}}]}}
    });

    assert_eq!(
        check_caller_llm_stages(&serde_json::json!({}), &effective, false),
        Err(env_credentials_error("ocr.pipeline.stages[1].vlm_config"))
    );
}

#[test]
fn should_list_run_selectors_for_every_llm_location() {
    let locations: Vec<&str> = LLM_LOCATIONS.iter().map(|(pointer, _)| *pointer).collect();
    let selectors: Vec<&str> = LLM_STAGE_SELECTORS.iter().map(|(pointer, _)| *pointer).collect();
    assert_eq!(locations, selectors);
}

#[test]
fn should_reject_operator_stage_woken_by_a_changed_selector() {
    let llm = serde_json::json!({"model": "openai/gpt-4o-mini"});
    let cases = [
        (
            serde_json::json!({"ocr": {"backend": "tesseract", "vlm_config": llm}}),
            serde_json::json!({"ocr": {"backend": "vlm", "vlm_config": llm}}),
            "ocr.vlm_config",
        ),
        (
            serde_json::json!({"ocr": {"vlm_config": llm, "vlm_fallback": {"mode": "disabled"}}}),
            serde_json::json!({"ocr": {"vlm_config": llm, "vlm_fallback": {"mode": "always"}}}),
            "ocr.vlm_config",
        ),
        (
            serde_json::json!({"ocr": {"backend": "vlm", "vlm_config": llm, "pipeline": {"stages": []}}}),
            serde_json::json!({"ocr": {"backend": "vlm", "vlm_config": llm}}),
            "ocr.vlm_config",
        ),
        (
            serde_json::json!({"ocr_mode": {"mode": "disabled"}, "ocr": {"backend": "vlm", "vlm_config": llm}}),
            serde_json::json!({"ocr_mode": {"mode": "auto"}, "ocr": {"backend": "vlm", "vlm_config": llm}}),
            "ocr.vlm_config",
        ),
        (
            serde_json::json!({
                "ocr_mode": {"mode": "disabled"},
                "ocr": {"pipeline": {"stages": [{"backend": "vlm", "vlm_config": llm}]}}
            }),
            serde_json::json!({
                "ocr_mode": {"mode": "auto"},
                "ocr": {"pipeline": {"stages": [{"backend": "vlm", "vlm_config": llm}]}}
            }),
            "ocr.pipeline.stages[0].vlm_config",
        ),
        (
            serde_json::json!({"ocr": {"enabled": false, "backend": "vlm", "vlm_config": llm}}),
            serde_json::json!({"ocr": {"enabled": true, "backend": "vlm", "vlm_config": llm}}),
            "ocr.vlm_config",
        ),
        (
            serde_json::json!({"ocr": {"pipeline": {"stages": [{"backend": "tesseract", "vlm_config": llm}]}}}),
            serde_json::json!({"ocr": {"pipeline": {"stages": [{"backend": "vlm", "vlm_config": llm}]}}}),
            "ocr.pipeline.stages[0].vlm_config",
        ),
        (
            serde_json::json!({"ner": {"backend": "onnx", "llm": llm}}),
            serde_json::json!({"ner": {"backend": "llm", "llm": llm}}),
            "ner.llm",
        ),
        (
            serde_json::json!({"redaction": {"ner": {"backend": "onnx", "llm": llm}}}),
            serde_json::json!({"redaction": {"ner": {"backend": "llm", "llm": llm}}}),
            "redaction.ner.llm",
        ),
        (
            serde_json::json!({"redaction": {"categories": ["email"], "ner": {"backend": "llm", "llm": llm}}}),
            serde_json::json!({"redaction": {"categories": ["person"], "ner": {"backend": "llm", "llm": llm}}}),
            "redaction.ner.llm",
        ),
        (
            serde_json::json!({
                "redaction": {
                    "categories": ["email"],
                    "ner": {"backend": "llm", "llm": llm, "custom_labels": []}
                }
            }),
            serde_json::json!({
                "redaction": {
                    "categories": ["email"],
                    "ner": {"backend": "llm", "llm": llm, "custom_labels": ["Product"]}
                }
            }),
            "redaction.ner.llm",
        ),
        (
            serde_json::json!({
                "postprocessor": {"enabled": false},
                "redaction": {"ner": {"backend": "llm", "llm": llm}}
            }),
            serde_json::json!({
                "postprocessor": {"enabled": true},
                "redaction": {"ner": {"backend": "llm", "llm": llm}}
            }),
            "redaction.ner.llm",
        ),
        (
            serde_json::json!({"summarization": {"strategy": "extractive", "llm": llm}}),
            serde_json::json!({"summarization": {"strategy": "abstractive", "llm": llm}}),
            "summarization.llm",
        ),
        (
            serde_json::json!({"chunk_classification": {"llm": llm}}),
            serde_json::json!({"chunk_classification": {"llm": llm}, "chunking": {}}),
            "chunk_classification.llm",
        ),
        (
            serde_json::json!({"captioning": {"llm": llm}}),
            serde_json::json!({"captioning": {"llm": llm}, "images": {"extract_images": true}}),
            "captioning.llm",
        ),
        (
            serde_json::json!({"captioning": {"llm": llm, "min_image_area": 1000}}),
            serde_json::json!({"captioning": {"llm": llm, "min_image_area": 0}}),
            "captioning.llm",
        ),
        (
            serde_json::json!({"captioning": {"llm": llm, "prompt": "Describe the picture."}}),
            serde_json::json!({"captioning": {"llm": llm, "prompt": "Another prompt."}}),
            "captioning.llm",
        ),
        (
            serde_json::json!({"image_classification": {"llm": llm}}),
            serde_json::json!({"image_classification": {"llm": llm}, "images": {"extract_images": true}}),
            "image_classification.llm",
        ),
        (
            serde_json::json!({"image_classification": {"llm": llm, "min_image_area": 1000}}),
            serde_json::json!({"image_classification": {"llm": llm, "min_image_area": 0}}),
            "image_classification.llm",
        ),
        (
            serde_json::json!({"image_classification": {"llm": llm, "classify_below_confidence": 0.7}}),
            serde_json::json!({"image_classification": {"llm": llm, "classify_below_confidence": 1.0}}),
            "image_classification.llm",
        ),
        (
            serde_json::json!({"image_classification": {"llm": llm, "labels": ["logo"]}}),
            serde_json::json!({"image_classification": {"llm": llm, "labels": ["logo", "chart"]}}),
            "image_classification.llm",
        ),
        (
            serde_json::json!({"image_classification": {"llm": llm, "prompt": "operator prompt"}}),
            serde_json::json!({"image_classification": {"llm": llm, "prompt": "caller prompt"}}),
            "image_classification.llm",
        ),
        (
            serde_json::json!({"translation": {"llm": llm}, "postprocessor": {"enabled": false}}),
            serde_json::json!({"translation": {"llm": llm}, "postprocessor": {"enabled": true}}),
            "translation.llm",
        ),
    ];

    for (operator, run, path) in cases {
        assert_eq!(check_caller_llm_stages(&operator, &operator, false), Ok(()), "{path}");
        assert_eq!(
            check_caller_llm_stages(&operator, &run, false),
            Err(env_credentials_error(path)),
            "{run}"
        );
        assert_eq!(check_caller_llm_stages(&operator, &run, true), Ok(()), "{path}");
    }
}

#[test]
fn should_reject_request_config_that_wakes_a_dormant_operator_vlm_stage() {
    let operator = operator_with_vlm(operator_vlm());
    let caller = serde_json::json!({"ocr": {"backend": "vlm", "vlm_config": {"model": "openai/gpt-4o-mini", "temperature": 0.2}}});

    assert_eq!(
        resolve_remote_caller_extraction_config(&operator, Some(&caller), false).map(drop),
        Err(env_credentials_error("ocr.vlm_config"))
    );
}

#[test]
fn should_reject_per_input_override_that_wakes_a_dormant_operator_stage() {
    let effective = super::super::ExtractionConfig {
        ocr_mode: crate::OcrMode::Disabled,
        ocr: Some(super::super::OcrConfig {
            backend: "vlm".to_string(),
            vlm_config: Some(operator_vlm()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = |disable_ocr| super::super::FileExtractionConfig {
        ocr_mode: Some(if disable_ocr {
            crate::OcrMode::Disabled
        } else {
            crate::OcrMode::Auto
        }),
        ..Default::default()
    };

    assert_eq!(
        reject_caller_input_llm_stages(&effective, &input(false), false),
        Err(env_credentials_error("ocr.vlm_config"))
    );
    assert_eq!(reject_caller_input_llm_stages(&effective, &input(true), false), Ok(()));
}

#[test]
fn should_reject_per_input_1x_key_that_wakes_a_dormant_operator_stage() {
    let effective = super::super::ExtractionConfig {
        ocr_mode: crate::OcrMode::Disabled,
        ocr: Some(super::super::OcrConfig {
            backend: "vlm".to_string(),
            vlm_config: Some(operator_vlm()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = |json: &str| serde_json::from_str::<super::super::FileExtractionConfig>(json).unwrap();

    assert_eq!(
        reject_caller_input_llm_stages(&effective, &input(r#"{"disable_ocr":false}"#), false),
        Err(env_credentials_error("ocr.vlm_config"))
    );
    assert_eq!(
        reject_caller_input_llm_stages(&effective, &input(r#"{"disable_ocr":true}"#), false),
        Ok(())
    );
}

#[test]
fn should_accept_operator_llm_stage_resent_unchanged() {
    let operator = operator_with_vlm(operator_vlm());
    let (operator_json, effective) = operator_and_effective(&operator, &caller_vlm(0.2));

    assert_eq!(check_caller_llm_stages(&operator_json, &effective, false), Ok(()));
    assert_eq!(
        resolve_remote_caller_extraction_config(&operator, Some(&caller_vlm(0.2)), false)
            .map(|config| config.ocr.and_then(|ocr| ocr.vlm_config)),
        Ok(Some(operator_vlm()))
    );
}

#[test]
#[cfg(all(feature = "redaction", feature = "ner"))]
fn should_accept_operator_redaction_llm_stage_resent_unchanged() {
    use super::super::{ExtractionConfig, LlmConfig, NerBackendKind, NerConfig, RedactionConfig};
    use crate::types::redaction::PiiCategory;

    let operator = ExtractionConfig {
        redaction: Some(RedactionConfig {
            categories: [PiiCategory::Email, PiiCategory::Person, PiiCategory::Location]
                .into_iter()
                .collect(),
            ner: Some(NerConfig {
                backend: NerBackendKind::Llm,
                llm: Some(LlmConfig {
                    model: "openai/gpt-4o-mini".to_string(),
                    ..Default::default()
                }),
                custom_labels: vec!["Product".to_string()],
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let caller = serde_json::json!({
        "redaction": config_json(operator.redaction.as_ref().unwrap()).unwrap()
    });

    assert_eq!(
        check_caller_llm_stages(
            &config_json(&operator).unwrap(),
            &config_json(&resolve_caller_extraction_config(&operator, Some(&caller)).unwrap()).unwrap(),
            false,
        ),
        Ok(())
    );
    assert_eq!(
        resolve_remote_caller_extraction_config(&operator, Some(&caller), false).map(drop),
        Ok(())
    );
}

#[test]
fn should_refuse_a_request_that_changes_a_redaction_holding_a_dormant_llm_stage() {
    use super::super::{ExtractionConfig, LlmConfig, NerBackendKind, NerConfig, RedactionConfig};
    use crate::types::redaction::PiiCategory;

    let operator = ExtractionConfig {
        redaction: Some(RedactionConfig {
            categories: [PiiCategory::Email].into_iter().collect(),
            ner: Some(NerConfig {
                backend: NerBackendKind::Llm,
                llm: Some(LlmConfig {
                    model: "openai/gpt-4o-mini".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let llm = serde_json::json!({"model": "openai/gpt-4o-mini"});
    for caller in [
        serde_json::json!({
            "redaction": {"categories": [], "ner": {"backend": "llm", "llm": llm}}
        }),
        serde_json::json!({
            "redaction": {
                "categories": ["email"],
                "ner": {"backend": "llm", "llm": llm, "custom_labels": ["Product"]}
            }
        }),
    ] {
        assert_eq!(
            resolve_remote_caller_extraction_config(&operator, Some(&caller), false).map(drop),
            Err(CHANGED_REDACTION.to_string())
        );
    }
}

#[test]
fn should_gate_per_input_redaction_llm_stage_selector_changes() {
    use super::super::{ExtractionConfig, FileExtractionConfig, LlmConfig, NerBackendKind, NerConfig, RedactionConfig};
    use crate::types::redaction::PiiCategory;

    let redaction = |category| RedactionConfig {
        categories: [category].into_iter().collect(),
        ner: Some(NerConfig {
            backend: NerBackendKind::Llm,
            llm: Some(LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let operator = ExtractionConfig {
        redaction: Some(redaction(PiiCategory::Email)),
        ..Default::default()
    };
    let input = |category| FileExtractionConfig {
        redaction: Some(redaction(category)),
        ..Default::default()
    };

    assert_eq!(
        reject_caller_input_llm_stages(&operator, &input(PiiCategory::Email), false),
        Ok(())
    );
    assert_eq!(
        reject_caller_input_llm_stages(&operator, &input(PiiCategory::Person), false),
        Err(env_credentials_error("redaction.ner.llm"))
    );
    assert_eq!(
        reject_caller_input_llm_stages(&operator, &input(PiiCategory::Person), true),
        Ok(())
    );
}

#[test]
fn should_reject_per_input_redaction_llm_stage_that_would_use_server_env_credentials() {
    use super::super::{LlmConfig, NerBackendKind, NerConfig, RedactionConfig};

    let input = super::super::FileExtractionConfig {
        redaction: Some(RedactionConfig {
            ner: Some(NerConfig {
                backend: NerBackendKind::Llm,
                llm: Some(LlmConfig {
                    model: "openai/gpt-4o-mini".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };

    assert_eq!(
        reject_caller_input_llm_stages(&super::super::ExtractionConfig::default(), &input, false),
        Err(env_credentials_error("redaction.ner.llm"))
    );
}

#[test]
fn should_reject_tweaked_operator_stage_without_opt_in_and_accept_it_with_opt_in() {
    let operator = operator_with_vlm(operator_vlm());
    let (operator_json, effective) = operator_and_effective(&operator, &caller_vlm(0.7));

    assert_eq!(
        check_caller_llm_stages(&operator_json, &effective, false),
        Err(env_credentials_error("ocr.vlm_config"))
    );
    assert_eq!(check_caller_llm_stages(&operator_json, &effective, true), Ok(()));
}

#[test]
fn should_reject_operator_stage_resent_without_its_credentials() {
    let operator = operator_with_vlm(super::super::LlmConfig {
        api_key: Some("operator-key".to_string()),
        ..operator_vlm()
    });
    let (operator_json, effective) = operator_and_effective(&operator, &caller_vlm(0.2));

    let error = check_caller_llm_stages(&operator_json, &effective, false)
        .expect_err("the caller's copy drops the operator's key, so it would run on the environment");
    assert_eq!(error, env_credentials_error("ocr.vlm_config"));
    assert!(!error.contains("operator-key"));
}

#[test]
fn should_gate_caller_llm_stage_only_when_resolving_a_remote_request_config() {
    let operator = super::super::ExtractionConfig::default();
    let caller = serde_json::json!({"ocr": {"vlm_config": {"model": "openai/gpt-4o"}}});

    assert_eq!(
        resolve_remote_caller_extraction_config(&operator, Some(&caller), false).map(drop),
        Err(env_credentials_error("ocr.vlm_config"))
    );
    let local = resolve_caller_extraction_config(&operator, Some(&caller)).expect("local caller is the operator");
    assert_eq!(
        local.ocr.and_then(|ocr| ocr.vlm_config).map(|llm| llm.model),
        Some("openai/gpt-4o".to_string())
    );
}

#[test]
fn should_compare_per_input_llm_stage_with_the_request_stage() {
    let effective = operator_with_vlm(operator_vlm());
    let input = |llm| super::super::FileExtractionConfig {
        ocr: Some(super::super::OcrConfig {
            vlm_config: Some(llm),
            ..Default::default()
        }),
        ..Default::default()
    };

    assert_eq!(
        reject_caller_input_llm_stages(&effective, &input(operator_vlm()), false),
        Ok(())
    );
    let tweaked = super::super::LlmConfig {
        temperature: Some(0.7),
        ..operator_vlm()
    };
    assert_eq!(
        reject_caller_input_llm_stages(&effective, &input(tweaked), false),
        Err(env_credentials_error("ocr.vlm_config"))
    );
    assert_eq!(
        reject_caller_input_llm_stages(
            &super::super::ExtractionConfig::default(),
            &input(operator_vlm()),
            false
        ),
        Err(env_credentials_error("ocr.vlm_config"))
    );
}

#[test]
fn should_reserve_raw_html_output_to_the_operator() {
    let config = serde_json::json!({"allow_raw_html": true});
    assert_eq!(
        validate_caller_extraction_config(&config),
        Err("Caller extraction config may not set allow_raw_html".to_string())
    );

    let operator = super::super::ExtractionConfig {
        allow_raw_html: true,
        ..Default::default()
    };
    let caller = serde_json::json!({"use_cache": false});
    let resolved = resolve_caller_extraction_config(&operator, Some(&caller)).unwrap();
    assert!(resolved.allow_raw_html);
    assert!(!super::super::ExtractionConfig::default().allow_raw_html);
}

#[test]
fn should_reject_caller_css_file() {
    let config = serde_json::json!({"html_output": {"css_file": "/proc/self/environ"}});

    assert_eq!(
        validate_caller_extraction_config(&config),
        Err("Caller extraction config may not set html_output.css_file".to_string())
    );
}

#[test]
fn should_reject_caller_tree_sitter_cache_dir() {
    let config = serde_json::json!({"tree_sitter": {"cache_dir": "/tmp/attacker-grammars"}});

    assert_eq!(
        validate_caller_extraction_config(&config),
        Err("Caller extraction config may not set tree_sitter.cache_dir".to_string())
    );
}

#[test]
fn should_reject_caller_tessdata_path() {
    let config = serde_json::json!({"ocr": {"tessdata_path": "/tmp/attacker-tessdata"}});

    assert_eq!(
        validate_caller_extraction_config(&config),
        Err("Caller extraction config may not set ocr.tessdata_path".to_string())
    );
}

#[test]
fn should_reject_only_a_caller_tessdata_model_that_differs_from_the_operators() {
    use super::super::{OcrConfig, TessdataModel};

    let fast_operator = super::super::ExtractionConfig::default();
    let best_operator = super::super::ExtractionConfig {
        tessdata_model: Some(TessdataModel::Best),
        ..Default::default()
    };
    let in_ocr = |model: &str| serde_json::json!({"ocr": {"tessdata_model": model}});
    let top_level = |model: &str| serde_json::json!({"tessdata_model": model});
    let rejected_ocr = Err("Caller extraction config may not set ocr.tessdata_model".to_string());
    let rejected_top = Err("Caller extraction config may not set tessdata_model".to_string());

    assert_eq!(
        check_caller_tessdata_model(&fast_operator, &in_ocr("best")),
        rejected_ocr
    );
    assert_eq!(
        check_caller_tessdata_model(&best_operator, &in_ocr("fast")),
        rejected_ocr
    );
    assert_eq!(
        check_caller_tessdata_model(&fast_operator, &top_level("best")),
        rejected_top
    );
    assert_eq!(
        check_caller_tessdata_model(&best_operator, &top_level("fast")),
        rejected_top
    );
    assert_eq!(check_caller_tessdata_model(&fast_operator, &in_ocr("fast")), Ok(()));
    assert_eq!(check_caller_tessdata_model(&best_operator, &in_ocr("best")), Ok(()));
    assert_eq!(check_caller_tessdata_model(&best_operator, &top_level("best")), Ok(()));
    assert!(resolve_caller_extraction_config(&fast_operator, Some(&in_ocr("best"))).is_err());

    assert_eq!(
        check_caller_tessdata_model(&best_operator, &in_ocr("Best")),
        Ok(()),
        "an invalid value is left to deserialization"
    );
    let invalid = resolve_caller_extraction_config(&best_operator, Some(&in_ocr("Best")))
        .expect_err("an invalid set must be rejected");
    assert!(!invalid.contains("may not set"), "{invalid}");

    let serialized = serde_json::json!({"ocr": serde_json::to_value(OcrConfig::default()).unwrap()});
    assert!(
        resolve_caller_extraction_config(&fast_operator, Some(&serialized)).is_ok(),
        "a caller that serializes a default OCR config must not be rejected"
    );
    let resolved = resolve_caller_extraction_config(&best_operator, Some(&serialized)).unwrap();
    assert_eq!(
        resolved.effective_tessdata_model(),
        TessdataModel::Best,
        "an omitted set keeps the operator's"
    );
}

#[test]
fn should_keep_the_operator_section_set_when_a_caller_drops_the_ocr_section() {
    use super::super::{OcrConfig, TessdataModel};

    let operator = super::super::ExtractionConfig {
        ocr: Some(OcrConfig {
            tessdata_model: Some(TessdataModel::Best),
            ..Default::default()
        }),
        ..Default::default()
    };
    let caller = serde_json::json!({"ocr": null});

    for resolved in [
        resolve_caller_extraction_config(&operator, Some(&caller)).unwrap(),
        resolve_remote_caller_extraction_config(&operator, Some(&caller), false).unwrap(),
    ] {
        assert!(resolved.ocr.is_none(), "the caller may drop the section itself");
        assert_eq!(resolved.effective_tessdata_model(), TessdataModel::Best);
    }
}

#[test]
fn should_accept_a_caller_echoing_a_mixed_operator_config() {
    use super::super::{OcrConfig, TessdataModel};

    let operator = super::super::ExtractionConfig {
        tessdata_model: Some(TessdataModel::Best),
        ocr: Some(OcrConfig {
            tessdata_model: Some(TessdataModel::Fast),
            ..Default::default()
        }),
        ..Default::default()
    };
    let echo = serde_json::json!({"tessdata_model": "best", "ocr": {"tessdata_model": "fast"}});
    let swapped = serde_json::json!({"tessdata_model": "fast", "ocr": {"tessdata_model": "best"}});

    assert_eq!(check_caller_tessdata_model(&operator, &echo), Ok(()));
    assert!(check_caller_tessdata_model(&operator, &swapped).is_err());
    assert_eq!(
        resolve_caller_extraction_config(&operator, Some(&echo))
            .unwrap()
            .effective_tessdata_model(),
        TessdataModel::Fast
    );
}

#[test]
fn should_explain_a_per_input_top_level_tessdata_model() {
    use super::super::TessdataModel;

    let request = super::super::ExtractionConfig {
        tessdata_model: Some(TessdataModel::Best),
        ..Default::default()
    };
    let mut differing = serde_json::json!({"tessdata_model": "fast", "force_ocr": true});
    let mut restated = serde_json::json!({"tessdata_model": "best", "force_ocr": true});

    let error = strip_per_input_tessdata_model(&request, &mut differing).unwrap_err();
    assert!(
        error.starts_with("Per-input config may not set tessdata_model"),
        "{error}"
    );
    strip_per_input_tessdata_model(&request, &mut restated).unwrap();
    assert_eq!(restated, serde_json::json!({"force_ocr": true}));
    assert!(serde_json::from_value::<super::super::FileExtractionConfig>(restated).is_ok());
}

#[test]
fn should_hold_a_per_input_override_to_the_redaction_the_request_set() {
    let caller = serde_json::json!({"redaction": {"categories": ["email"]}});
    let effective =
        resolve_caller_extraction_config(&crate::ExtractionConfig::default(), Some(&caller)).expect("accepted");

    let mut extended = serde_json::json!({"redaction": {"categories": ["email", "phone"]}});
    assert_eq!(
        super::merge_caller_input_override(&effective, &mut extended).map_err(|error| error.reason),
        Err(CHANGED_REDACTION.to_string())
    );
    let mut restated = serde_json::json!({"redaction": {"categories": ["email"]}});
    assert_eq!(
        super::merge_caller_input_override(&effective, &mut restated).map_err(|error| error.reason),
        Ok(())
    );
}

#[test]
fn should_keep_operator_tessdata_model_when_caller_sends_an_ocr_object() {
    use super::super::{OcrConfig, TessdataModel};

    let operator = super::super::ExtractionConfig {
        ocr: Some(OcrConfig {
            tessdata_model: Some(TessdataModel::Best),
            ..Default::default()
        }),
        ..Default::default()
    };
    let caller = serde_json::json!({"ocr": {"language": ["deu"]}});

    let resolved = resolve_caller_extraction_config(&operator, Some(&caller)).unwrap();
    let ocr = resolved.ocr.as_ref().unwrap();
    assert_eq!(ocr.tessdata_model, Some(TessdataModel::Best));
    assert_eq!(ocr.language, ["deu"]);

    let mut file = super::super::FileExtractionConfig {
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    adopt_file_operator_policy(&mut file, &resolved);
    assert_eq!(file.ocr.unwrap().tessdata_model, Some(TessdataModel::Best));

    let top_level_operator = super::super::ExtractionConfig {
        tessdata_model: Some(TessdataModel::Best),
        ..Default::default()
    };
    let mut config = super::super::ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    adopt_operator_policy(&mut config, &top_level_operator);
    assert_eq!(config.tessdata_model, Some(TessdataModel::Best));
    assert_eq!(config.effective_tessdata_model(), TessdataModel::Best);

    let mut config = super::super::ExtractionConfig {
        tessdata_model: Some(TessdataModel::Best),
        ocr: Some(OcrConfig {
            tessdata_model: Some(TessdataModel::Best),
            ..Default::default()
        }),
        ..Default::default()
    };
    adopt_operator_policy(&mut config, &super::super::ExtractionConfig::default());
    assert_eq!(config.effective_tessdata_model(), TessdataModel::Fast);
}

#[test]
fn should_reject_each_operator_owned_field_without_leaking_its_value() {
    for pointer in OPERATOR_OWNED_FIELDS {
        let secret = format!("/secret/for{pointer}");
        let config = value_with_pointer(pointer, serde_json::json!(secret));

        let error = validate_caller_extraction_config(&config).expect_err("operator-owned field must be rejected");

        let path = pointer.trim_start_matches('/').replace('/', ".");
        assert_eq!(error, format!("Caller extraction config may not set {path}"));
        assert!(!error.contains(&secret), "rejection must not expose the field value");
    }
}

#[test]
fn should_reserve_model_file_selection_for_the_operator() {
    let cases = [
        (
            "/chunking/embedding/model/model_file",
            serde_json::json!("weights/model.onnx"),
            "Caller extraction config may not set chunking.embedding.model.model_file",
        ),
        (
            "/chunking/sparse_embedding/model/model_file",
            serde_json::json!("weights/model.onnx"),
            "Caller extraction config may not set chunking.sparse_embedding.model.model_file",
        ),
        (
            "/chunking/sparse_embedding/model/additional_files",
            serde_json::json!(["weights/model.onnx.data"]),
            "Caller extraction config may not set chunking.sparse_embedding.model.additional_files",
        ),
        (
            "/chunking/late_interaction/model/model_file",
            serde_json::json!("weights/model.onnx"),
            "Caller extraction config may not set chunking.late_interaction.model.model_file",
        ),
        (
            "/chunking/late_interaction/model/additional_files",
            serde_json::json!(["weights/model.onnx.data"]),
            "Caller extraction config may not set chunking.late_interaction.model.additional_files",
        ),
    ];
    for (pointer, value, message) in cases {
        let config = value_with_pointer(pointer, value);
        assert_eq!(validate_caller_extraction_config(&config), Err(message.to_string()));
    }
}

#[test]
fn should_reserve_model_revisions_and_ner_cache_dirs_for_the_operator() {
    let cases = [
        (
            "/chunking/embedding/model/revision",
            "Caller extraction config may not set chunking.embedding.model.revision",
        ),
        (
            "/chunking/sparse_embedding/model/revision",
            "Caller extraction config may not set chunking.sparse_embedding.model.revision",
        ),
        (
            "/chunking/late_interaction/model/revision",
            "Caller extraction config may not set chunking.late_interaction.model.revision",
        ),
        ("/ner/cache_dir", "Caller extraction config may not set ner.cache_dir"),
        (
            "/redaction/ner/cache_dir",
            "Caller extraction config may not set redaction.ner.cache_dir",
        ),
    ];
    for (pointer, message) in cases {
        let config = value_with_pointer(pointer, serde_json::json!("value"));
        assert_eq!(validate_caller_extraction_config(&config), Err(message.to_string()));
    }
}

#[test]
fn should_reject_operator_owned_ocr_engine_fields_in_ocr_and_each_pipeline_stage() {
    for pointer in OPERATOR_OWNED_OCR_ENGINE_FIELDS
        .iter()
        .copied()
        .chain(["/paddle_ocr_config/cache_dir"])
    {
        let path = pointer.trim_start_matches('/').replace('/', ".");
        let engine = value_with_pointer(pointer, serde_json::json!("/srv/models"));

        let config = serde_json::json!({"ocr": engine.clone()});
        assert_eq!(
            validate_caller_extraction_config(&config),
            Err(format!("Caller extraction config may not set ocr.{path}"))
        );

        let config = serde_json::json!({"ocr": {"pipeline": {"stages": [{"backend": "tesseract"}, engine]}}});
        assert_eq!(
            validate_caller_extraction_config(&config),
            Err(format!(
                "Caller extraction config may not set ocr.pipeline.stages[1].{path}"
            ))
        );
    }
}

#[test]
fn should_reject_legacy_paddle_cache_dir_alias_at_both_ocr_levels() {
    let engine = serde_json::json!({"backend": "paddleocr", "paddle_ocr_config": {"cacheDir": "model-cache"}});
    let top_level = serde_json::json!({"ocr": engine.clone()});
    let pipeline = serde_json::json!({"ocr": {"pipeline": {"stages": [engine]}}});

    assert_eq!(
        validate_caller_extraction_config(&top_level),
        Err("Caller extraction config may not set ocr.paddle_ocr_config.cache_dir".to_string())
    );
    assert_eq!(
        validate_caller_extraction_config(&pipeline),
        Err("Caller extraction config may not set ocr.pipeline.stages[0].paddle_ocr_config.cache_dir".to_string())
    );
}

#[test]
fn should_read_the_1x_paddle_key_from_a_request_at_both_ocr_levels() {
    let engine = serde_json::json!({"backend": "paddleocr", "paddle_ocr_config": {"modelTier": "server"}});
    let mut caller = serde_json::json!({"ocr": engine.clone()});
    caller["ocr"]["pipeline"] = serde_json::json!({"stages": [engine]});

    let ocr = resolve_caller_extraction_config(&crate::ExtractionConfig::default(), Some(&caller))
        .expect("a 1.x request is accepted")
        .ocr
        .expect("an ocr block");

    assert_eq!(ocr.paddle_ocr_settings.expect("ocr settings").model_tier, "server");
    let stage = &ocr.pipeline.expect("a pipeline").stages[0];
    assert_eq!(
        stage.paddle_ocr_settings.as_ref().expect("stage settings").model_tier,
        "server"
    );
}

#[test]
fn should_allow_null_operator_owned_fields_and_preset_models() {
    for pointer in OPERATOR_OWNED_FIELDS {
        assert_eq!(
            validate_caller_extraction_config(&value_with_pointer(pointer, Value::Null)),
            Ok(())
        );
    }
    for pointer in OPERATOR_OWNED_OCR_ENGINE_FIELDS
        .iter()
        .copied()
        .chain(["/paddle_ocr_config/cache_dir"])
    {
        let config = serde_json::json!({"ocr": value_with_pointer(pointer, Value::Null)});
        assert_eq!(validate_caller_extraction_config(&config), Ok(()));
    }

    let config = serde_json::json!({
        "chunking": {"embedding": {"model": {"type": "preset", "name": "balanced"}}},
        "ocr": {"backend": "tesseract", "language": ["eng"], "backend_options": {"mode": "accurate"}},
        "tree_sitter": {"enabled": true},
        "html_output": {"css": "body { color: red; }"}
    });
    assert_eq!(validate_caller_extraction_config(&config), Ok(()));
}

#[test]
#[cfg(feature = "url-config-types")]
fn should_reject_each_operator_owned_crawl_field_without_leaking_its_value() {
    let mut dependency_fields = crawlberg::UNTRUSTED_CALLER_FORBIDDEN_FIELDS.to_vec();
    let mut expected_fields = FORBIDDEN_CRAWL_FIELDS.to_vec();
    dependency_fields.sort_unstable();
    expected_fields.sort_unstable();
    assert_eq!(dependency_fields, expected_fields);

    for pointer in FORBIDDEN_CRAWL_FIELDS {
        let secret = format!("secret-for-{pointer}");
        let config = serde_json::json!({
            "url": {"crawl": value_with_pointer(pointer, serde_json::json!(secret))}
        });

        let error =
            validate_caller_extraction_config(&config).expect_err("operator-owned crawl field must be rejected");

        assert_eq!(
            error,
            format!(
                "Caller extraction config contains forbidden url.crawl setting: \
                 invalid_config: untrusted caller may not set {pointer}"
            )
        );
        assert!(!error.contains(&secret), "rejection must not expose the field value");
    }
}

#[test]
#[cfg(feature = "url-config-types")]
fn should_allow_null_operator_owned_crawl_fields_and_caller_owned_fields() {
    for pointer in FORBIDDEN_CRAWL_FIELDS {
        let config = serde_json::json!({
            "url": {"crawl": value_with_pointer(pointer, Value::Null)}
        });
        assert_eq!(validate_caller_extraction_config(&config), Ok(()));
    }

    let config = serde_json::json!({
        "url": {
            "crawl": {
                "max_depth": 2,
                "auth": {"type": "bearer", "token": "caller-target-token"},
                "custom_headers": {"Authorization": "caller-target-token"}
            }
        }
    });
    assert_eq!(validate_caller_extraction_config(&config), Ok(()));
}

#[test]
#[cfg(feature = "url-config-types")]
fn should_reject_caller_tls_verification_overrides_for_both_boolean_values() {
    for enabled in [false, true] {
        let config = serde_json::json!({
            "url": {"crawl": {"danger_accept_invalid_certs": enabled}}
        });
        let error = validate_caller_extraction_config(&config).expect_err("TLS policy is operator-owned");
        assert_eq!(
            error,
            "Caller extraction config contains forbidden url.crawl setting: \
             invalid_config: untrusted caller may not set /danger_accept_invalid_certs"
        );
    }
}

#[test]
#[cfg(feature = "url-config-types")]
fn should_preserve_operator_tls_verification_policy_for_both_config_surfaces() {
    for enabled in [false, true] {
        let mut operator = crate::ExtractionConfig::default();
        operator.url.crawl.danger_accept_invalid_certs = enabled;
        let mut config = crate::ExtractionConfig::default();
        config.url.crawl.danger_accept_invalid_certs = !enabled;
        adopt_operator_crawl_egress(&mut config, &operator);
        assert_eq!(config.url.crawl.danger_accept_invalid_certs, enabled);

        let mut file = crate::FileExtractionConfig {
            url: Some(config.url.clone()),
            ..Default::default()
        };
        file.url
            .as_mut()
            .expect("URL configuration exists")
            .crawl
            .danger_accept_invalid_certs = !enabled;
        adopt_file_operator_crawl_egress(&mut file, &operator);
        assert_eq!(
            file.url
                .expect("URL configuration stays present")
                .crawl
                .danger_accept_invalid_certs,
            enabled
        );
    }
}

#[test]
fn should_list_the_same_llm_locations_as_the_merge() {
    let locations: Vec<&str> = LLM_LOCATIONS.iter().map(|(pointer, _)| *pointer).collect();
    assert_eq!(locations, super::super::merge::LLM_POINTERS);
}

#[test]
fn should_not_carry_configured_llm_fields_into_a_caller_llm_object() {
    let operator = operator_with_vlm(super::super::LlmConfig {
        api_key: Some("operator-key".to_string()),
        base_url: Some("http://llm.internal".to_string()),
        ..operator_vlm()
    });
    let caller = serde_json::json!({"ocr": {"vlm_config": {"model": "openai/gpt-4o"}}});

    let resolved = resolve_caller_extraction_config(&operator, Some(&caller)).unwrap();

    assert_eq!(
        resolved.ocr.and_then(|ocr| ocr.vlm_config),
        Some(super::super::LlmConfig {
            model: "openai/gpt-4o".to_string(),
            ..Default::default()
        })
    );
}

#[test]
fn should_gate_a_backend_change_that_keeps_the_configured_vlm_stage() {
    let operator = super::super::ExtractionConfig {
        ocr: Some(super::super::OcrConfig {
            backend: "vlm".to_string(),
            vlm_config: Some(operator_vlm()),
            ..Default::default()
        }),
        ..Default::default()
    };

    assert_eq!(
        resolve_remote_caller_extraction_config(
            &operator,
            Some(&serde_json::json!({"ocr": {"backend": "tesseract"}})),
            false
        )
        .map(drop),
        Err(env_credentials_error("ocr.vlm_config"))
    );
    let dropped = resolve_remote_caller_extraction_config(
        &operator,
        Some(&serde_json::json!({"ocr": {"backend": "tesseract", "vlm_config": null}})),
        false,
    )
    .expect("dropping the VLM stage is allowed");
    let ocr = dropped.ocr.expect("ocr section");
    assert_eq!(ocr.backend, "tesseract");
    assert_eq!(ocr.vlm_config, None);
}

#[test]
fn should_reject_a_changed_sibling_of_an_inherited_llm_config() {
    let llm = serde_json::json!({"model": "openai/gpt-4o-mini", "api_key": "operator-key"});
    let operator: super::super::ExtractionConfig = serde_json::from_value(serde_json::json!({
        "ocr": {"backend": "vlm", "vlm_config": llm},
        "structured_extraction": {"schema": {"type": "object"}, "llm": llm},
        "translation": {"target_lang": "de", "llm": llm},
        "chunking": {"embedding": {"model": {"type": "llm", "llm": llm}}}
    }))
    .unwrap();

    for (caller, path) in [
        (
            serde_json::json!({"ocr": {"vlm_prompt": "caller prompt"}}),
            "ocr.vlm_config",
        ),
        (serde_json::json!({"ocr": {"language": ["deu"]}}), "ocr.vlm_config"),
        (
            serde_json::json!({"structured_extraction": {"prompt": "caller prompt {{ content }}"}}),
            "structured_extraction.llm",
        ),
        (
            serde_json::json!({"translation": {"target_lang": "fr"}}),
            "translation.llm",
        ),
        (
            serde_json::json!({"chunking": {"max_size": 50, "overlap": 0}}),
            "chunking.embedding.model.llm",
        ),
    ] {
        assert_eq!(
            resolve_remote_caller_extraction_config(&operator, Some(&caller), false).map(drop),
            Err(env_credentials_error(path)),
            "{caller}"
        );
        assert_eq!(
            resolve_remote_caller_extraction_config(&operator, Some(&caller), true).map(drop),
            Ok(()),
            "{caller}"
        );
    }
    assert_eq!(
        resolve_remote_caller_extraction_config(&operator, Some(&serde_json::json!({"use_cache": false})), false)
            .map(drop),
        Ok(())
    );
}

/// Settings outside `ocr.vlm_config` that decide whether, how often or with what prompt it runs.
fn vlm_run_setting_overrides() -> Vec<Value> {
    let mut overrides = vec![
        serde_json::json!({"ocr": {"quality_thresholds": {"min_total_non_whitespace": 100000}}}),
        serde_json::json!({"ocr": {"tesseract_config": {"psm": 13}}}),
        serde_json::json!({"ocr": {"backend_options": {"source_region_recovery": true}}}),
    ];
    if cfg!(feature = "layout-types") {
        overrides.extend([
            serde_json::json!({"layout": {}}),
            serde_json::json!({"layout": {"vlm_regions": {"table_prompt": "caller prompt"}}}),
        ]);
    }
    // `LayoutDetectionConfig::validate_backend` rejects this value in any other build.
    if cfg!(all(
        feature = "formula-recognition",
        feature = "layout-detection",
        feature = "liter-llm"
    )) {
        overrides.push(serde_json::json!({"layout": {"formula_model": "vlm"}}));
    }
    overrides
}

fn operator_with_vlm_fallback() -> super::super::ExtractionConfig {
    serde_json::from_value(serde_json::json!({
        "output_format": "markdown",
        "ocr": {
            "vlm_config": {"model": "openai/gpt-4o-mini"},
            "vlm_fallback": {"mode": "on_low_quality", "quality_threshold": 0.5}
        }
    }))
    .unwrap()
}

#[test]
fn should_gate_a_request_setting_that_drives_the_inherited_vlm_config() {
    let operator = operator_with_vlm_fallback();

    for caller in vlm_run_setting_overrides() {
        assert_eq!(
            resolve_remote_caller_extraction_config(&operator, Some(&caller), false).map(drop),
            Err(env_credentials_error("ocr.vlm_config")),
            "{caller}"
        );
        assert_eq!(
            resolve_remote_caller_extraction_config(&operator, Some(&caller), true).map(drop),
            Ok(()),
            "{caller}"
        );
    }
}

#[test]
fn should_gate_a_per_input_setting_that_drives_the_inherited_vlm_config() {
    let effective = operator_with_vlm_fallback();
    let ocr = config_json(&effective).unwrap()["ocr"].clone();
    let input = |json: Value| serde_json::from_value::<super::super::FileExtractionConfig>(json).unwrap();

    assert_eq!(
        reject_caller_input_llm_stages(&effective, &input(serde_json::json!({"ocr": ocr.clone()})), false),
        Ok(())
    );
    for mut overrides in vlm_run_setting_overrides() {
        // A per-input section replaces the request's, so resend the `ocr` section with the change.
        if let Some(changes) = overrides.get("ocr").and_then(Value::as_object).cloned() {
            let mut section = ocr.clone();
            section.as_object_mut().unwrap().extend(changes);
            overrides["ocr"] = section;
        }
        assert_eq!(
            reject_caller_input_llm_stages(&effective, &input(overrides.clone()), false),
            Err(env_credentials_error("ocr.vlm_config")),
            "{overrides}"
        );
    }
}

#[test]
fn should_accept_a_per_input_ocr_section_that_omits_the_operator_model_set() {
    let mut effective = operator_with_vlm(operator_vlm());
    effective.ocr.as_mut().unwrap().tessdata_model = Some(super::super::TessdataModel::Best);
    let input = super::super::FileExtractionConfig {
        ocr: Some(super::super::OcrConfig {
            vlm_config: Some(operator_vlm()),
            ..Default::default()
        }),
        ..Default::default()
    };

    assert_eq!(reject_caller_input_llm_stages(&effective, &input, false), Ok(()));
}

#[test]
fn should_reject_a_per_input_override_that_wakes_a_dormant_stage_by_merging() {
    let effective: super::super::ExtractionConfig = serde_json::from_value(serde_json::json!({
        "summarization": {"strategy": "extractive", "llm": {"model": "openai/gpt-4o-mini"}}
    }))
    .unwrap();
    let mut caller = serde_json::json!({"summarization": {"strategy": "abstractive"}});
    merge_caller_input_override(&effective, &mut caller).unwrap();
    let input: super::super::FileExtractionConfig = serde_json::from_value(caller).unwrap();

    assert_eq!(
        reject_caller_input_llm_stages(&effective, &input, false),
        Err(env_credentials_error("summarization.llm"))
    );
}

#[test]
fn should_replace_a_configured_llm_object_with_the_per_input_one() {
    let effective: super::super::ExtractionConfig = serde_json::from_value(serde_json::json!({
        "summarization": {
            "max_tokens": 64,
            "llm": {"model": "openai/gpt-4o-mini", "api_key": "operator-key", "temperature": 0.2}
        }
    }))
    .unwrap();
    let mut caller = serde_json::json!({"summarization": {"llm": {"model": "openai/gpt-4o"}}});

    merge_caller_input_override(&effective, &mut caller).unwrap();

    assert_eq!(caller["summarization"]["max_tokens"], 64);
    assert_eq!(
        caller["summarization"]["llm"],
        serde_json::json!({"model": "openai/gpt-4o"})
    );
}

#[test]
fn should_report_a_wrong_type_override_without_an_error_prefix() {
    let operator = crate::ExtractionConfig::default();
    let caller = serde_json::json!({"use_cache": "no"});

    assert_eq!(
        resolve_caller_extraction_config(&operator, Some(&caller)).map(drop),
        Err("Failed to deserialize merged config: invalid type: string \"no\", expected a boolean".to_string())
    );
}

#[test]
fn should_treat_a_zero_time_limit_as_the_loosest_one() {
    assert_eq!(stricter_timeout(0, 30), 30);
    assert_eq!(stricter_timeout(30, 0), 30);
    assert_eq!(stricter_timeout(0, 0), 0);
    assert_eq!(stricter_timeout(5, 30), 5);
    assert_eq!(stricter_timeout(30, 5), 5);
}

#[test]
fn should_keep_the_operator_time_limit_when_the_caller_asks_for_none() {
    let operator = super::super::ExtractionConfig {
        extraction_timeout_secs: 30,
        ..Default::default()
    };
    let caller = serde_json::json!({"extraction_timeout_secs": 0});
    let resolved = resolve_caller_extraction_config(&operator, Some(&caller)).unwrap();
    assert_eq!(resolved.extraction_timeout_secs, 30);

    let mut file = super::super::FileExtractionConfig {
        extraction_timeout_secs: Some(0),
        ..Default::default()
    };
    adopt_file_operator_policy(&mut file, &operator);
    assert_eq!(file.extraction_timeout_secs, Some(30));
}

#[test]
fn should_preserve_operator_owned_values_through_the_merge() {
    let operator: super::super::ExtractionConfig = serde_json::from_value(serde_json::json!({
        "chunking": {"embedding": {"model": {
            "type": "custom", "model_id": "org/model", "dimensions": 8, "revision": "v2"
        }}},
        "ner": {"cache_dir": "/srv/models"}
    }))
    .unwrap();
    let configured = config_json(&operator).unwrap();
    let caller = serde_json::json!({
        "chunking": {"embedding": {"model": {"type": "custom", "revision": null}}},
        "ner": {"cache_dir": null}
    });

    let resolved = config_json(&resolve_caller_extraction_config(&operator, Some(&caller)).unwrap()).unwrap();
    let mut input = caller.clone();
    merge_caller_input_override(&operator, &mut input).unwrap();

    for merged in [&resolved, &input] {
        assert_eq!(
            merged.pointer("/chunking/embedding/model/revision"),
            Some(&serde_json::json!("v2"))
        );
        assert_eq!(
            merged.pointer("/ner/cache_dir"),
            Some(&serde_json::json!("/srv/models"))
        );
    }
    assert_eq!(resolved["ner"], configured["ner"]);
}

#[test]
fn should_drop_only_the_null_operator_owned_fields() {
    let mut caller = serde_json::json!({
        "ner": {"cache_dir": null, "model": null, "categories": null},
        "ocr": {
            "paddle_ocr_settings": {"cache_dir": null},
            "paddle_ocr_config": {"cacheDir": null, "use_angle_cls": null}
        }
    });

    strip_null_operator_owned_fields(&mut caller);

    assert_eq!(
        caller,
        serde_json::json!({
            "ner": {"categories": null},
            "ocr": {"paddle_ocr_settings": {}, "paddle_ocr_config": {"use_angle_cls": null}}
        })
    );
}
const CHANGED_REDACTION: &str = "Caller extraction config may not change the configured redaction";

fn redacting_operator() -> crate::ExtractionConfig {
    crate::ExtractionConfig {
        redaction: Some(crate::core::config::RedactionConfig {
            categories: [crate::types::redaction::PiiCategory::Email].into_iter().collect(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn should_refuse_a_request_that_changes_the_configured_redaction() {
    let operator = redacting_operator();
    for redaction in [
        serde_json::json!({"categories": ["phone"]}),
        serde_json::json!({"categories": ["email", "phone"]}),
        serde_json::json!({"strategy": "hash"}),
        serde_json::json!({"custom_terms": [{"label": "code", "value": "orchid"}]}),
        serde_json::json!({"countries": ["DE"]}),
    ] {
        let caller = serde_json::json!({"redaction": redaction});
        for refused in [
            resolve_caller_extraction_config(&operator, Some(&caller)).map(drop),
            resolve_remote_caller_extraction_config(&operator, Some(&caller), true).map(drop),
        ] {
            assert_eq!(refused, Err(CHANGED_REDACTION.to_string()), "{caller}");
        }
    }
}

#[test]
fn should_keep_the_configured_redaction_when_a_request_omits_clears_or_restates_it() {
    let operator = redacting_operator();
    for caller in [
        serde_json::json!({}),
        serde_json::json!({"redaction": null}),
        serde_json::json!({"redaction": {}}),
        serde_json::json!({"redaction": {"categories": ["email"], "strategy": "mask"}}),
    ] {
        let resolved = resolve_caller_extraction_config(&operator, Some(&caller)).expect("accepted");
        assert_eq!(resolved.redaction, operator.redaction, "{caller}");
    }
}

#[test]
fn should_let_a_request_set_redaction_when_the_server_configures_none() {
    let caller = serde_json::json!({"redaction": {"categories": ["phone"]}});
    let resolved =
        resolve_caller_extraction_config(&crate::ExtractionConfig::default(), Some(&caller)).expect("accepted");
    assert_eq!(
        resolved.redaction.map(|redaction| redaction.categories),
        Some([crate::types::redaction::PiiCategory::Phone].into_iter().collect())
    );
}

/// The `postprocessor` of the resolved config, serialized.
fn resolved_postprocessor(operator: &crate::ExtractionConfig, postprocessor: &Value) -> Value {
    let caller = serde_json::json!({"postprocessor": postprocessor});
    let resolved = resolve_caller_extraction_config(operator, Some(&caller)).expect("accepted");
    serde_json::to_value(resolved.postprocessor).expect("serializes")
}

#[test]
fn should_keep_the_configured_redaction_running_whatever_postprocessor_says() {
    let operator = redacting_operator();
    for postprocessor in [
        serde_json::json!({"enabled": false}),
        serde_json::json!({"disabled_processors": ["redaction"]}),
        serde_json::json!({"enabled_processors": []}),
    ] {
        assert_eq!(
            resolved_postprocessor(&operator, &postprocessor),
            Value::Null,
            "{postprocessor}"
        );
    }

    let other = serde_json::json!({"disabled_processors": ["summarization"]});
    assert_eq!(
        resolved_postprocessor(&operator, &other),
        serde_json::json!({"enabled": true, "enabled_processors": null, "disabled_processors": ["summarization"]})
    );
    assert_eq!(
        resolved_postprocessor(
            &crate::ExtractionConfig::default(),
            &serde_json::json!({"enabled": false})
        ),
        serde_json::json!({"enabled": false, "enabled_processors": null, "disabled_processors": null})
    );
}

#[test]
fn should_hold_a_per_input_override_to_the_configured_redaction() {
    let effective = redacting_operator();

    let mut changed = serde_json::json!({"redaction": {"categories": ["phone"]}});
    assert_eq!(
        super::merge_caller_input_override(&effective, &mut changed).map_err(|error| error.reason),
        Err(CHANGED_REDACTION.to_string())
    );
    let mut restated = serde_json::json!({"redaction": {"categories": ["email"]}});
    assert_eq!(
        super::merge_caller_input_override(&effective, &mut restated).map_err(|error| error.reason),
        Ok(())
    );

    let mut input = crate::FileExtractionConfig {
        redaction: Some(Default::default()),
        postprocessor: Some(crate::core::config::PostProcessorConfig {
            enabled: false,
            ..Default::default()
        }),
        ..Default::default()
    };
    super::adopt_file_operator_policy(&mut input, &effective);
    assert_eq!(input.redaction, effective.redaction);
    assert!(input.postprocessor.is_none());
}

#[test]
#[cfg(feature = "ocr-pipeline")]
fn should_hold_a_vlm_ocr_stage_to_the_operators_page_and_image_selection() {
    let operator: super::super::ExtractionConfig = serde_json::from_value(serde_json::json!({
        "ocr": {"backend": "vlm", "vlm_config": {"model": "openai/gpt-4o-mini"}},
        "ocr_embedded_images": false
    }))
    .expect("operator config");
    let wider = [
        serde_json::json!({"ocr_mode": {"mode": "force"}}),
        serde_json::json!({"force_ocr": true}),
        serde_json::json!({"ocr_mode": {"mode": "force_pages", "pages": [1]}}),
        serde_json::json!({"ocr_mode": {"mode": "scanned_pages", "min_confidence": 0.1}}),
        serde_json::json!({"ocr_embedded_images": true}),
        serde_json::json!({"pdf_options": {"ocr_inline_images": true}}),
    ];
    for caller in &wider {
        assert_eq!(
            resolve_remote_caller_extraction_config(&operator, Some(caller), false).map(drop),
            Err(env_credentials_error("ocr.vlm_config")),
            "{caller}"
        );
        assert!(
            resolve_remote_caller_extraction_config(&operator, Some(caller), true).is_ok(),
            "{caller}"
        );
    }

    let no_wider = [
        serde_json::json!({"ocr_mode": {"mode": "disabled"}}),
        serde_json::json!({"ocr_mode": {"mode": "auto"}}),
        serde_json::json!({"ocr_embedded_images": false}),
        serde_json::json!({"ocr_near_empty_fallback": false}),
    ];
    for caller in &no_wider {
        assert!(
            resolve_remote_caller_extraction_config(&operator, Some(caller), false).is_ok(),
            "{caller}"
        );
    }
}

#[test]
#[cfg(feature = "ocr-pipeline")]
fn should_hold_a_vlm_ocr_stage_to_the_operators_images_per_page_and_quality_gate() {
    let vlm = serde_json::json!({"backend": "vlm", "vlm_config": {"model": "openai/gpt-4o-mini"}});
    let scanned = serde_json::json!({"mode": "scanned_pages", "min_confidence": 0.5});
    let cases = [
        (
            serde_json::json!({"ocr": vlm, "images": {"max_images_per_page": 5}}),
            serde_json::json!({"images": {"max_images_per_page": 6}}),
            serde_json::json!({"images": {"max_images_per_page": 4}}),
        ),
        (
            serde_json::json!({"ocr": vlm, "images": {"max_images_per_page": 5}}),
            serde_json::json!({"images": null}),
            serde_json::json!({"images": {"max_images_per_page": 5}}),
        ),
        (
            serde_json::json!({"ocr": vlm, "ocr_mode": scanned, "ocr_scanned_page_quality_gate": false}),
            serde_json::json!({"ocr_mode": {"mode": "auto"}}),
            serde_json::json!({"ocr_mode": {"mode": "disabled"}}),
        ),
    ];
    for (operator, wider, no_wider) in cases {
        let operator: super::super::ExtractionConfig = serde_json::from_value(operator).expect("operator config");
        assert_eq!(
            resolve_remote_caller_extraction_config(&operator, Some(&wider), false).map(drop),
            Err(env_credentials_error("ocr.vlm_config")),
            "{wider}"
        );
        assert!(
            resolve_remote_caller_extraction_config(&operator, Some(&no_wider), false).is_ok(),
            "{no_wider}"
        );
    }
}

#[test]
fn archive_image_ocr_rules_cannot_widen_operator_selection() {
    use serde_json::json;

    let operator = json!({
        "images": {
            "run_ocr_on_images": true,
            "archive_member_image_ocr": {"application/pdf": false, "application/docx": true}
        }
    });
    let wider = json!({
        "images": {
            "run_ocr_on_images": true,
            "archive_member_image_ocr": {"application/pdf": true}
        }
    });
    assert!(!super::ocr_no_wider_than(&operator, &wider));
    let cleared = json!({"images": {"run_ocr_on_images": true}});
    assert!(!super::ocr_no_wider_than(&operator, &cleared));
    let narrowed = json!({
        "images": {
            "run_ocr_on_images": false,
            "archive_member_image_ocr": {"APPLICATION/DOCX": true}
        }
    });
    assert!(super::ocr_no_wider_than(&operator, &narrowed));
    let disabled = json!({"ocr_mode": {"mode": "disabled"}});
    assert!(!super::ocr_no_wider_than(&disabled, &narrowed));
    let embedded_off = json!({"ocr_embedded_images": false});
    assert!(!super::ocr_no_wider_than(&embedded_off, &narrowed));
    let still_off =
        json!({"ocr_embedded_images": false, "images": {"archive_member_image_ocr": {"application/pdf": true}}});
    assert!(super::ocr_no_wider_than(&embedded_off, &still_off));
    let invalid = json!({"images": {"archive_member_image_ocr": {"application/*": true}}});
    assert!(!super::ocr_no_wider_than(&operator, &invalid));
}

#[test]
fn archive_inline_pdf_ocr_rules_cannot_widen_operator_selection() {
    use serde_json::json;

    let operator = json!({
        "ocr_embedded_images": false,
        "pdf_options": {"ocr_inline_images": true},
        "images": {"archive_member_image_ocr": {"application/pdf": false}}
    });
    let wider = json!({
        "ocr_embedded_images": false,
        "pdf_options": {"ocr_inline_images": true}
    });
    let narrower = json!({"ocr_embedded_images": false});

    assert!(!super::ocr_no_wider_than(&operator, &wider));
    assert!(super::ocr_no_wider_than(&operator, &narrower));
}
