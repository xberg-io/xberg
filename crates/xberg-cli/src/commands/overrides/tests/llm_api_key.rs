use super::super::*;
use xberg::ExtractionConfig;

use crate::commands::env_test;

const CHILD: &str = "commands::overrides::tests::llm_api_key::llm_api_key_env_child";
const ENV_TEST_VALUE: &str = "env-value";
const LLM_API_KEY_VAR: &str = "XBERG_LLM_API_KEY";

fn run_key_case(case: &str, value: Option<&str>) {
    env_test::run_child_test(CHILD, env_test::CASE, case, |command| {
        command.env_remove(LLM_API_KEY_VAR);
        if let Some(value) = value {
            command.env(LLM_API_KEY_VAR, value);
        }
    });
}

#[test]
fn api_key_file_takes_precedence_over_env_var() {
    run_key_case("file-wins", Some(ENV_TEST_VALUE));
}

#[test]
fn env_var_used_when_no_key_file_is_given() {
    run_key_case("env-fallback", Some(ENV_TEST_VALUE));
}

#[test]
fn returns_none_when_neither_source_is_set() {
    run_key_case("absent", None);
}

#[test]
fn blank_file_key_does_not_count() {
    run_key_case("blank-file-key", Some(ENV_TEST_VALUE));
}

#[test]
#[should_panic(expected = "LLM API key expectation failed")]
fn llm_api_key_child_reports_a_wrong_expectation() {
    run_key_case("wrong-expectation", None);
}

#[test]
#[ignore = "run with an isolated environment by its parent test"]
fn llm_api_key_env_child() {
    let Some(case) = env_test::child_test_root(env_test::CASE) else {
        return;
    };
    let (file_value, expected_input, expected_key) = match case.to_str().expect("non-UTF-8 case selector") {
        "file-wins" => (Some("file-value"), Some(ENV_TEST_VALUE), Some("file-value")),
        "env-fallback" => (None, Some(ENV_TEST_VALUE), Some(ENV_TEST_VALUE)),
        "absent" => (None, None, None),
        "blank-file-key" => (Some("   "), Some(ENV_TEST_VALUE), Some(ENV_TEST_VALUE)),
        "wrong-expectation" => (None, None, Some(ENV_TEST_VALUE)),
        _ => panic!("unknown LLM API key test case"),
    };
    let input = std::env::var_os(LLM_API_KEY_VAR);
    assert!(
        input.as_deref() == expected_input.map(std::ffi::OsStr::new),
        "expected synthetic LLM API key input was not installed"
    );
    assert!(
        resolve_llm_api_key(file_value).as_deref() == expected_key,
        "LLM API key expectation failed"
    );
}

#[test]
fn apply_llm_api_key_fills_translation_slot() {
    use xberg::core::config::{LlmConfig, TranslationConfig};
    let mut config = ExtractionConfig {
        translation: Some(TranslationConfig {
            max_segment_chars: 16_000,
            target_lang: "de".to_string(),
            source_lang: None,
            preserve_markup: false,
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
        }),
        ..Default::default()
    };
    apply_llm_api_key(&mut config, "resolved");
    let t = config.translation.unwrap();
    assert_eq!(t.llm.api_key.as_deref(), Some("resolved"));
}

#[test]
fn apply_llm_api_key_preserves_existing_key() {
    use xberg::core::config::{LlmConfig, TranslationConfig};
    let mut config = ExtractionConfig {
        translation: Some(TranslationConfig {
            max_segment_chars: 16_000,
            target_lang: "de".to_string(),
            source_lang: None,
            preserve_markup: false,
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                api_key: Some("explicit".to_string()),
                ..Default::default()
            },
        }),
        ..Default::default()
    };
    apply_llm_api_key(&mut config, "resolved");
    let t = config.translation.unwrap();
    assert_eq!(
        t.llm.api_key.as_deref(),
        Some("explicit"),
        "explicit config keys take precedence over the resolved value"
    );
}

#[test]
fn apply_llm_api_key_fills_page_classification_slot() {
    use xberg::core::config::{LlmConfig, PageClassificationConfig};
    let mut config = ExtractionConfig {
        page_classification: Some(PageClassificationConfig {
            max_pages: None,
            prompt_template: None,
            labels: vec!["a".to_string()],
            multi_label: false,
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
        }),
        ..Default::default()
    };
    apply_llm_api_key(&mut config, "resolved");
    let pc = config.page_classification.unwrap();
    assert_eq!(pc.llm.api_key.as_deref(), Some("resolved"));
}

#[test]
fn apply_llm_api_key_fills_the_nested_stage_slots() {
    let llm = serde_json::json!({"model": "openai/gpt-4o-mini"});
    let own = serde_json::json!({"model": "openai/gpt-4o-mini", "api_key": "explicit"});
    let mut config: ExtractionConfig = serde_json::from_value(serde_json::json!({
        "ocr": {"pipeline": {"stages": [
            {"backend": "tesseract"},
            {"backend": "vlm", "vlm_config": llm},
            {"backend": "vlm", "vlm_config": own}
        ]}},
        "chunk_classification": {"definitions": [], "llm": llm},
        "redaction": {"ner": {"backend": "llm", "llm": llm}}
    }))
    .unwrap();

    apply_llm_api_key(&mut config, "resolved");

    let stages = config.ocr.unwrap().pipeline.unwrap().stages;
    let stage_keys: Vec<_> = stages
        .iter()
        .map(|stage| stage.vlm_config.as_ref().and_then(|llm| llm.api_key.as_deref()))
        .collect();
    assert_eq!(stage_keys, [None, Some("resolved"), Some("explicit")]);
    assert_eq!(
        config.chunk_classification.unwrap().llm.api_key.as_deref(),
        Some("resolved")
    );
    let redaction_llm = config.redaction.unwrap().ner.unwrap().llm.unwrap();
    assert_eq!(redaction_llm.api_key.as_deref(), Some("resolved"));
}

#[test]
fn the_key_file_reaches_an_llm_stage_without_its_trailing_newline() {
    use xberg::core::config::{LlmConfig, TranslationConfig};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("key");
    std::fs::write(&path, "k-123\n").unwrap();
    let overrides = ExtractionOverrides {
        api_key_file: Some(path),
        ..Default::default()
    };
    let mut config = ExtractionConfig {
        translation: Some(TranslationConfig {
            max_segment_chars: TranslationConfig::default_max_segment_chars(),
            target_lang: "de".to_string(),
            source_lang: None,
            preserve_markup: false,
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
        }),
        ..Default::default()
    };
    overrides.load_api_key_file().unwrap().apply(&mut config);
    assert_eq!(config.translation.unwrap().llm.api_key.as_deref(), Some("k-123"));
}

#[test]
fn a_blank_key_file_is_an_error_that_names_only_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("key");
    std::fs::write(&path, " \n\n").unwrap();
    let error = read_api_key_file(&path).unwrap_err();
    assert_eq!(
        format!("{error:#}"),
        format!("The API key file '{}' is empty", path.display())
    );
}

#[test]
fn a_missing_key_file_is_an_error_that_names_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("absent");
    let error = read_api_key_file(&path).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("Failed to read the API key file '{}'", path.display())
    );
}
