use super::*;
use crate::core::config::TokenReductionOptions;
use crate::core::config::csv::CsvConfig;
use crate::core::config::llm::StructuredExtractionConfig;
use crate::core::config::ocr::OcrConfig;
use crate::core::config::processing::{ChunkingConfig, EmbeddingConfig};

fn run_in_isolated_environment(name: &str, variables: &[(&str, &str)]) -> bool {
    if std::env::var("XBERG_ENV_OVERRIDE_CHILD").as_deref() == Ok(name) {
        return true;
    }
    let output = isolated_test_command(name)
        .env("XBERG_ENV_OVERRIDE_CHILD", name)
        .env("RUST_MIN_STACK", "16777216")
        .envs(variables.iter().copied())
        .output()
        .expect("isolated environment override test");
    assert_child_succeeded(&output, name);
    false
}

fn qualified_test_name(name: &str) -> String {
    let module = module_path!().strip_prefix("xberg::").expect("crate module prefix");
    format!("{module}::{name}")
}

fn isolated_test_command(name: &str) -> std::process::Command {
    let mut command = std::process::Command::new(std::env::current_exe().expect("test executable"));
    command.args(["--exact", &qualified_test_name(name), "--nocapture"]);
    // CI's system ORT needs inherited loader paths; preserve every non-XBERG variable. ~keep
    // Snapshot inheritance so parallel tests cannot add overrides before spawn. ~keep
    command
        .env_clear()
        .envs(std::env::vars_os().filter(|(key, _)| !key.to_string_lossy().to_ascii_uppercase().starts_with("XBERG_")));
    command
}

fn assert_child_succeeded(output: &std::process::Output, name: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("running 1 test"),
        "child did not run exactly one test: {stdout}"
    );
    let expected = format!("test {} ... ok", qualified_test_name(name));
    assert!(
        stdout.lines().any(|line| line == expected),
        "expected named test was not successful: {stdout}"
    );
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn should_reject_child_filter_that_runs_no_tests() {
    let name = "nonexistent_environment_override_negative_control";
    let output = isolated_test_command(name)
        .output()
        .expect("zero-test negative control");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("running 0 tests"));
    assert!(std::panic::catch_unwind(|| assert_child_succeeded(&output, name)).is_err());
}

#[test]
fn should_inherit_runtime_environment_without_inheriting_xberg_overrides() {
    const NAME: &str = "should_inherit_runtime_environment_without_inheriting_xberg_overrides";
    if std::env::var("XBERG_ENV_OVERRIDE_CHILD").as_deref() == Ok(NAME) {
        assert_eq!(
            std::env::var("ENV_OVERRIDE_RUNTIME_SENTINEL").as_deref(),
            Ok("runtime-inherited")
        );
        assert!(std::env::var_os("XBERG_CACHE_ENABLED").is_none());
        assert!(std::env::var_os("xberg_runtime_test_override").is_none());
        assert!(std::env::var_os("XBERG_ENV_INHERITANCE_STAGE").is_none());
        let mut config = ExtractionConfig::default();
        config
            .apply_env_overrides()
            .expect("only the explicit case override applies");
        assert_eq!((config.use_cache, config.ocr_mode.is_disabled()), (false, true));
        return;
    }
    if std::env::var("XBERG_ENV_INHERITANCE_STAGE").as_deref() == Ok("seeded") {
        assert_eq!(
            std::env::var("ENV_OVERRIDE_RUNTIME_SENTINEL").as_deref(),
            Ok("runtime-inherited")
        );
        assert_eq!(
            std::env::var("XBERG_CACHE_ENABLED").as_deref(),
            Ok("accidental-override")
        );
        assert!(!run_in_isolated_environment(NAME, &[("XBERG_DISABLE_OCR", "1")]));
        return;
    }
    let output = isolated_test_command(NAME)
        .env("XBERG_ENV_INHERITANCE_STAGE", "seeded")
        .env("ENV_OVERRIDE_RUNTIME_SENTINEL", "runtime-inherited")
        .env("XBERG_CACHE_ENABLED", "accidental-override")
        .env("xberg_runtime_test_override", "lowercase-override")
        .output()
        .expect("seeded intermediate process");
    assert_child_succeeded(&output, NAME);
}

fn validation_message(error: XbergError) -> String {
    match error {
        XbergError::Validation { message, source: None } => message,
        other => panic!("expected a validation error without a source, got {other:?}"),
    }
}

#[test]
fn should_accept_case_insensitive_booleans_and_numeric_ocr_flags() {
    if !run_in_isolated_environment(
        "should_accept_case_insensitive_booleans_and_numeric_ocr_flags",
        &[
            ("XBERG_CACHE_ENABLED", "TrUe"),
            ("XBERG_DISABLE_OCR", "1"),
            ("XBERG_STRICT_PARSE", "0"),
        ],
    ) {
        return;
    }
    let mut config = ExtractionConfig {
        use_cache: false,
        strict_parse: true,
        ..Default::default()
    };
    config.apply_env_overrides().expect("supported boolean spellings");
    assert_eq!(
        (config.use_cache, config.ocr_mode.is_disabled(), config.strict_parse),
        (true, true, false)
    );
}

#[test]
fn should_reject_numeric_cache_flag_before_applying_later_overrides() {
    if !run_in_isolated_environment(
        "should_reject_numeric_cache_flag_before_applying_later_overrides",
        &[("XBERG_CACHE_ENABLED", "1"), ("XBERG_DISABLE_OCR", "1")],
    ) {
        return;
    }
    let mut config = ExtractionConfig::default();
    let error = config
        .apply_env_overrides()
        .expect_err("numeric cache flag is unsupported");
    assert_eq!(
        validation_message(error),
        "Invalid value for XBERG_CACHE_ENABLED: '1'. Must be 'true' or 'false'."
    );
    assert!(!config.ocr_mode.is_disabled());
}

#[test]
fn should_validate_chunk_size_against_existing_overlap_before_override() {
    if !run_in_isolated_environment(
        "should_validate_chunk_size_against_existing_overlap_before_override",
        &[
            ("XBERG_OCR_LANGUAGE", "fra"),
            ("XBERG_CHUNKING_MAX_SIZE", "1"),
            ("XBERG_CHUNKING_OVERLAP", "0"),
        ],
    ) {
        return;
    }
    let mut config = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        chunking: Some(ChunkingConfig::default()),
        ..Default::default()
    };
    let defaults = ChunkingConfig::default();
    let error = config
        .apply_env_overrides()
        .expect_err("existing overlap is validated first");
    assert_eq!(
        validation_message(error),
        format!("overlap ({}) must be less than max_size (1)", defaults.overlap)
    );
    assert_eq!(config.ocr.expect("earlier override is retained").language, ["fra"]);
    let chunking = config.chunking.expect("the section stays");
    assert_eq!(
        (chunking.max_size, chunking.overlap),
        (defaults.max_size, defaults.overlap)
    );
}

#[test]
fn should_preserve_integer_parse_error_without_creating_parent() {
    if !run_in_isolated_environment(
        "should_preserve_integer_parse_error_without_creating_parent",
        &[("XBERG_CHUNKING_MAX_SIZE", " 42")],
    ) {
        return;
    }
    let mut config = ExtractionConfig::default();
    let error = config
        .apply_env_overrides()
        .expect_err("integer whitespace is rejected");
    assert_eq!(
        validation_message(error),
        "Invalid value for XBERG_CHUNKING_MAX_SIZE: ' 42'. Must be a positive integer."
    );
    assert!(config.chunking.is_none());
}

#[test]
fn should_forward_credentials_after_creating_vlm_without_enabling_structured_extraction() {
    if !run_in_isolated_environment(
        "should_forward_credentials_after_creating_vlm_without_enabling_structured_extraction",
        &[
            ("XBERG_VLM_OCR_MODEL", "provider/vision"),
            ("XBERG_LLM_API_KEY", "example-key"),
            ("XBERG_LLM_BASE_URL", "https://example.test"),
        ],
    ) {
        return;
    }
    let mut config = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    config
        .apply_env_overrides()
        .expect("credentials configure the explicitly selected model");
    assert!(config.structured_extraction.is_none());
    let vlm = config.ocr.expect("OCR config").vlm_config.expect("VLM config");
    assert_eq!(vlm.model, "provider/vision");
    assert_eq!(vlm.api_key.as_deref(), Some("example-key"));
    assert_eq!(vlm.base_url.as_deref(), Some("https://example.test"));
}

#[test]
fn should_retain_embedding_mutation_when_conflicting_plugin_is_rejected() {
    if !run_in_isolated_environment(
        "should_retain_embedding_mutation_when_conflicting_plugin_is_rejected",
        &[
            ("XBERG_VLM_EMBEDDING_MODEL", "provider/embedding"),
            ("XBERG_EMBEDDING_PLUGIN_NAME", "custom"),
        ],
    ) {
        return;
    }
    let mut config = ExtractionConfig {
        chunking: Some(ChunkingConfig {
            embedding: Some(EmbeddingConfig::default()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let error = config
        .apply_env_overrides()
        .expect_err("two embedding backends conflict");
    assert_eq!(
        validation_message(error),
        "XBERG_EMBEDDING_PLUGIN_NAME and XBERG_VLM_EMBEDDING_MODEL are mutually exclusive — set one or the other, not both."
    );
    let embedding = config
        .chunking
        .expect("chunking stays")
        .embedding
        .expect("embedding applied first");
    match embedding.model {
        EmbeddingModelType::Llm { llm } => assert_eq!(llm.model, "provider/embedding"),
        other => panic!("expected LLM embedding, got {other:?}"),
    }
}

#[test]
fn should_trim_csv_prefixes_and_preserve_duplicates() {
    if !run_in_isolated_environment(
        "should_trim_csv_prefixes_and_preserve_duplicates",
        &[
            ("XBERG_CSV_DELIMITER", "|"),
            ("XBERG_CSV_COMMENT_PREFIXES", " #, , // ,#"),
        ],
    ) {
        return;
    }
    let mut config = ExtractionConfig {
        csv: Some(CsvConfig::default()),
        ..Default::default()
    };
    config.apply_env_overrides().expect("valid CSV overrides");
    let csv = config.csv.expect("CSV parent");
    assert_eq!(csv.delimiter.as_deref(), Some("|"));
    assert_eq!(csv.comment_prefixes, ["#", "//", "#"]);
}

#[test]
fn should_lift_only_the_disable_switch_when_disable_ocr_is_false() {
    const NAME: &str = "should_lift_only_the_disable_switch_when_disable_ocr_is_false";
    if !run_in_isolated_environment(NAME, &[("XBERG_DISABLE_OCR", "false")]) {
        return;
    }
    let mut config: ExtractionConfig =
        serde_json::from_str(r#"{"disable_ocr": true, "force_ocr_pages": [3]}"#).unwrap();
    config.apply_env_overrides().unwrap();
    assert_eq!(config.ocr_mode, crate::OcrMode::ForcePages { pages: vec![3] });
}

#[cfg(feature = "layout-detection")]
#[test]
fn should_ignore_the_removed_layout_preset_variable() {
    const NAME: &str = "should_ignore_the_removed_layout_preset_variable";
    if !run_in_isolated_environment(NAME, &[("XBERG_LAYOUT_PRESET", "fast")]) {
        return;
    }
    let mut config = ExtractionConfig::default();
    config
        .apply_env_overrides()
        .expect("an unread variable changes nothing");
    assert!(config.layout.is_none());
}

/// One variable, a valid value for it, and the JSON pointers it changes in [`populated_config`].
struct VariableCase {
    variable: &'static str,
    value: &'static str,
    section_gated: bool,
    changes: &'static [&'static str],
}

const fn gated(variable: &'static str, value: &'static str, changes: &'static [&'static str]) -> VariableCase {
    VariableCase {
        variable,
        value,
        section_gated: true,
        changes,
    }
}

const fn top_level(variable: &'static str, value: &'static str, changes: &'static [&'static str]) -> VariableCase {
    VariableCase {
        variable,
        value,
        section_gated: false,
        changes,
    }
}

const VARIABLE_CASES: &[VariableCase] = &[
    gated("XBERG_OCR_LANGUAGE", "fra", &["/ocr/language"]),
    gated("XBERG_OCR_BACKEND", "paddleocr", &["/ocr/backend"]),
    gated(
        "XBERG_OCR_MODEL_VERSION",
        "pp-ocrv5",
        &["/ocr/paddle_ocr_settings/model_version"],
    ),
    gated(
        "XBERG_OCR_MODEL_TIER",
        "server",
        &["/ocr/paddle_ocr_settings/model_tier"],
    ),
    gated("XBERG_VLM_OCR_MODEL", "provider/new", &["/ocr/vlm_config/model"]),
    gated("XBERG_CHUNKING_MAX_SIZE", "512", &["/chunking/max_size"]),
    gated("XBERG_CHUNKING_OVERLAP", "50", &["/chunking/overlap"]),
    gated(
        "XBERG_CHUNKING_TOKENIZER",
        "bert-base-uncased",
        if cfg!(feature = "chunking-tokenizers") {
            &["/chunking/sizing/model", "/chunking/sizing/type"]
        } else {
            &[]
        },
    ),
    gated(
        "XBERG_VLM_EMBEDDING_MODEL",
        "provider/new",
        &["/chunking/embedding/model/llm/model"],
    ),
    gated(
        "XBERG_EMBEDDING_PLUGIN_NAME",
        "my-embedder",
        &[
            "/chunking/embedding/model/llm",
            "/chunking/embedding/model/name",
            "/chunking/embedding/model/type",
        ],
    ),
    gated("XBERG_TOKEN_REDUCTION_MODE", "light", &["/token_reduction/mode"]),
    gated("XBERG_LLM_MODEL", "provider/new", &["/structured_extraction/llm/model"]),
    gated(
        "XBERG_LLM_API_KEY",
        "example-key",
        &["/ocr/vlm_config/api_key", "/structured_extraction/llm/api_key"],
    ),
    gated(
        "XBERG_LLM_BASE_URL",
        "https://example.test",
        &["/ocr/vlm_config/base_url", "/structured_extraction/llm/base_url"],
    ),
    gated("XBERG_CSV_DELIMITER", ";", &["/csv/delimiter"]),
    gated("XBERG_CSV_COMMENT_PREFIXES", "#", &["/csv/comment_prefixes"]),
    top_level("XBERG_OCR_TESSDATA_MODEL", "best", &["/tessdata_model"]),
    top_level("XBERG_CACHE_ENABLED", "true", &["/use_cache"]),
    top_level("XBERG_OUTPUT_FORMAT", "djot", &["/output_format"]),
    top_level("XBERG_DISABLE_OCR", "true", &["/ocr_mode/mode"]),
    top_level("XBERG_STRICT_PARSE", "true", &["/strict_parse"]),
];

fn llm(model: &str) -> LlmConfig {
    LlmConfig {
        model: model.to_string(),
        ..Default::default()
    }
}

fn populated_config() -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(OcrConfig {
            paddle_ocr_settings: Some(crate::paddle_ocr::PaddleOcrConfig::default()),
            vlm_config: Some(llm("provider/old")),
            ..Default::default()
        }),
        chunking: Some(ChunkingConfig {
            embedding: Some(EmbeddingConfig {
                model: EmbeddingModelType::Llm {
                    llm: Box::new(llm("provider/old")),
                },
                ..Default::default()
            }),
            ..Default::default()
        }),
        token_reduction: Some(TokenReductionOptions {
            mode: crate::core::config::ReductionLevel::Off,
            preserve_important_words: true,
        }),
        structured_extraction: Some(StructuredExtractionConfig {
            schema: serde_json::json!({"type": "object"}),
            schema_name: "invoice".to_string(),
            schema_description: None,
            strict: false,
            prompt: None,
            llm: llm("provider/old"),
        }),
        csv: Some(CsvConfig::default()),
        ..Default::default()
    }
}

/// The JSON pointers at which `after` differs from `before`, descending through objects only.
fn changed_pointers(before: &serde_json::Value, after: &serde_json::Value, pointer: &str, found: &mut Vec<String>) {
    match (before, after) {
        (serde_json::Value::Object(before), serde_json::Value::Object(after)) => {
            let keys: std::collections::BTreeSet<&String> = before.keys().chain(after.keys()).collect();
            for key in keys {
                let child = format!("{pointer}/{key}");
                match (before.get(key), after.get(key)) {
                    (Some(before), Some(after)) => changed_pointers(before, after, &child, found),
                    _ => found.push(child),
                }
            }
        }
        _ if before != after => found.push(pointer.to_string()),
        _ => {}
    }
}

fn apply_and_diff(mut config: ExtractionConfig) -> (ExtractionConfig, Vec<String>) {
    let before = serde_json::to_value(&config).expect("config serializes");
    config.apply_env_overrides().expect("a valid value");
    let after = serde_json::to_value(&config).expect("config serializes");
    let mut found = Vec::new();
    changed_pointers(&before, &after, "", &mut found);
    (config, found)
}

#[test]
fn should_set_values_without_ever_creating_a_section() {
    const NAME: &str = "should_set_values_without_ever_creating_a_section";
    if let Ok(case) = std::env::var("ENV_VARIABLE_CASE") {
        let case = VARIABLE_CASES
            .iter()
            .find(|candidate| candidate.variable == case)
            .expect("known variable case");

        let (config, changed) = apply_and_diff(ExtractionConfig::default());
        let expected: &[&str] = if case.section_gated { &[] } else { case.changes };
        assert_eq!(changed, expected, "{} over the default config", case.variable);
        assert_eq!(
            config.runs_ocr_on_embedded_images(),
            ExtractionConfig::default().runs_ocr_on_embedded_images(),
            "{}",
            case.variable
        );

        let (_, changed) = apply_and_diff(populated_config());
        assert_eq!(changed, case.changes, "{} over a populated config", case.variable);
        return;
    }
    for case in VARIABLE_CASES {
        let output = isolated_test_command(NAME)
            .env("ENV_VARIABLE_CASE", case.variable)
            .env("RUST_MIN_STACK", "16777216")
            .env(case.variable, case.value)
            .output()
            .expect("isolated variable case");
        assert_child_succeeded(&output, NAME);
    }
}

#[test]
fn should_cover_every_variable_env_rs_reads() {
    let read: std::collections::BTreeSet<&str> = include_str!("env.rs")
        .split("std::env::var(\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .filter(|name| name.starts_with("XBERG_"))
        .collect();
    let covered: std::collections::BTreeSet<&str> = VARIABLE_CASES.iter().map(|case| case.variable).collect();
    assert_eq!(read.len(), 21);
    assert_eq!(read, covered);
}

#[test]
fn should_document_every_variable_in_the_reference() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs-site/src/content/docs/reference/environment-variables.md");
    let reference = std::fs::read_to_string(path).expect("the environment variable reference");
    let headings: std::collections::BTreeSet<&str> =
        reference.lines().filter_map(|line| line.strip_prefix("### ")).collect();
    // The server variables are named by constants and read through a lookup function. ~keep
    let read: std::collections::BTreeSet<&str> = include_str!("env.rs")
        .split("std::env::var(\"")
        .skip(1)
        .chain(include_str!("../../server_config/env.rs").split(": &str = \"").skip(1))
        .filter_map(|rest| rest.split('"').next())
        .filter(|name| name.starts_with("XBERG_"))
        .collect();

    assert_eq!(read.len(), 40);
    let undocumented: Vec<&&str> = read.difference(&headings).collect();
    assert!(undocumented.is_empty(), "no `### NAME` heading for {undocumented:?}");
}

#[derive(Clone, Default)]
struct CapturedLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CapturedLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log buffer").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn should_warn_once_per_ignored_variable_without_logging_its_value() {
    const NAME: &str = "should_warn_once_per_ignored_variable_without_logging_its_value";
    if !run_in_isolated_environment(
        NAME,
        &[
            ("XBERG_LLM_API_KEY", "example-secret-value"),
            ("XBERG_CSV_DELIMITER", ";"),
        ],
    ) {
        return;
    }
    let log = CapturedLog::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        ExtractionConfig::default()
            .apply_env_overrides()
            .expect("ignored variables are not errors");
    });
    let log = String::from_utf8(log.0.lock().expect("log buffer").clone()).expect("utf-8 log");
    let warnings: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("environment variable ignored"))
        .collect();
    assert_eq!(warnings.len(), 2, "{log}");
    assert!(warnings[0].contains("XBERG_LLM_API_KEY"), "{log}");
    assert!(warnings[0].contains("structured_extraction or ocr.vlm_config"), "{log}");
    assert!(warnings[1].contains("XBERG_CSV_DELIMITER"), "{log}");
    assert!(warnings[1].contains("csv"), "{log}");
    assert!(!log.contains("example-secret-value"), "{log}");
}

#[cfg(feature = "layout-types")]
#[test]
fn should_validate_the_config_the_overrides_produce() {
    const NAME: &str = "should_validate_the_config_the_overrides_produce";
    if !run_in_isolated_environment(NAME, &[("XBERG_OUTPUT_FORMAT", "plain")]) {
        return;
    }
    let mut config = ExtractionConfig {
        layout: Some(crate::core::config::layout::LayoutDetectionConfig::default()),
        ..Default::default()
    };
    let error = config
        .apply_env_overrides()
        .expect_err("plain output discards layout detection");
    assert!(validation_message(error).starts_with("layout detection cannot produce plaintext output"),);
}

#[test]
fn should_reject_a_miscased_built_in_output_format() {
    const NAME: &str = "should_reject_a_miscased_built_in_output_format";
    if !run_in_isolated_environment(NAME, &[("XBERG_OUTPUT_FORMAT", "Markdown")]) {
        return;
    }
    let mut config = ExtractionConfig {
        output_format: crate::OutputFormat::Djot,
        ..Default::default()
    };
    let error = config
        .apply_env_overrides()
        .expect_err("a miscased name must not select a custom renderer");
    assert_eq!(
        validation_message(error),
        "Invalid value for XBERG_OUTPUT_FORMAT: 'Markdown'. Format names are case-sensitive; use 'markdown'."
    );
    assert_eq!(config.output_format, crate::OutputFormat::Djot);
}
