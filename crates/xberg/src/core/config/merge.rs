//! JSON-level configuration merging.
//!
//! Provides a unified merge function for combining a base `ExtractionConfig` with
//! JSON overrides. Used by both the CLI (`--config-json`) and MCP server to apply
//! partial configuration overrides without losing unspecified fields.

use serde_json::{Map, Value};

use super::ExtractionConfig;
use super::OcrConfig;
use super::extraction::LegacyOcrSwitches;
use crate::XbergError;
use crate::paddle_ocr::PaddleOcrConfig;
use crate::plugins::registry::{TESSERACT, backend_is};

/// JSON pointers of every LLM config outside an OCR pipeline stage (stages are array items, which
/// an override always replaces).
pub(crate) const LLM_POINTERS: &[&str] = &[
    "/structured_extraction/llm",
    "/ocr/vlm_config",
    "/chunking/embedding/model/llm",
    "/ner/llm",
    "/redaction/ner/llm",
    "/summarization/llm",
    "/translation/llm",
    "/page_classification/llm",
    "/chunk_classification/llm",
    "/captioning/llm",
    "/image_classification/llm",
];

/// Values an override always replaces whole: the OCR mode pair, and JSON that xberg passes on
/// without interpreting it, where a union of two objects means nothing.
const REPLACED_POINTERS: &[&str] = &[
    "/ocr_mode",
    "/ocr_switches",
    "/structured_extraction/schema",
    "/ocr/backend_options",
    "/images/archive_member_image_ocr",
];

/// Tagged enums and their tag key. An override that names another variant replaces the value, so
/// that no field of the old variant survives. `credential_provider` of every LLM config is one too.
const TAGGED_POINTERS: &[(&str, &str)] = &[
    ("/ocr/vlm_fallback", "mode"),
    ("/chunking/sizing", "type"),
    ("/chunking/embedding/model", "type"),
    ("/chunking/sparse_embedding/model", "type"),
    ("/chunking/late_interaction/model", "type"),
    ("/images/output_format", "type"),
    ("/url/crawl/auth", "type"),
];

/// Merge `override_json` into `base` as a JSON Merge Patch (RFC 7386).
///
/// Objects are merged recursively, so a section keeps every field the override does not name.
/// Arrays and scalars replace the base value. `null` removes a key, which gives the field its
/// default value. Three kinds of value are replaced instead of merged:
///
/// - a tagged enum (embedding model, chunk sizing, image output format and so on) when the
///   override names another variant;
/// - JSON passed on without interpretation: `structured_extraction.schema`, `ocr.backend_options`
///   and every LLM `extra_body`;
/// - `ocr_mode`.
///
/// # Errors
///
/// Returns `Err` if the base config cannot be serialized, or if the merged JSON
/// cannot be deserialized back into `ExtractionConfig` (e.g., wrong field types).
///
/// # Examples
///
/// ```rust,ignore
/// use xberg::ExtractionConfig;
/// use serde_json::json;
///
/// let mut base = ExtractionConfig::default();
/// base.use_cache = true;
///
/// let overrides = r#"{"ocr_mode": {"mode": "force"}}"#;
/// let merged = xberg::core::config::merge::merge_config_json(&base, overrides).unwrap();
/// assert!(merged.use_cache);   // preserved from base
/// assert!(merged.ocr_mode.forces_all());   // applied from override
/// ```
#[cfg_attr(alef, alef(skip))]
pub fn merge_config_json(base: &ExtractionConfig, override_json: &str) -> crate::Result<ExtractionConfig> {
    merge_config_json_replacing(base, override_json, &[])
}

/// [`merge_config_json`] that also replaces the value at each JSON pointer in `replaced` whole.
pub(crate) fn merge_config_json_replacing(
    base: &ExtractionConfig,
    override_json: &str,
    replaced: &[&str],
) -> crate::Result<ExtractionConfig> {
    let override_value: serde_json::Value = serde_json::from_str(override_json)
        .map_err(|e| XbergError::validation(format!("Failed to parse override JSON: {e}")))?;

    let mut config_json = serde_json::to_value(base)
        .map_err(|e| XbergError::validation(format!("Failed to serialize base config to JSON: {e}")))?;

    if let Value::Object(mut json_obj) = override_value {
        if json_obj.contains_key("ocr_mode")
            && let Some(config_obj) = config_json.as_object_mut()
        {
            config_obj.remove("ocr_switches");
        }
        fold_legacy_ocr_switches(base, &mut json_obj)?;
        canonicalize_legacy_keys(base, &mut json_obj)?;
        merge_patch(&mut config_json, Value::Object(json_obj), "", replaced);
    }

    let mut merged: ExtractionConfig = serde_json::from_value(config_json)
        .map_err(|e| XbergError::validation(format!("Failed to deserialize merged config: {e}")))?;

    restore_skipped_fields(base, &mut merged);

    merged.validate()?;

    Ok(merged)
}

/// Merge a per-input override over `base` section by section, with the rule of
/// [`merge_config_json`], and return the override JSON to deserialize as a
/// [`super::FileExtractionConfig`].
///
/// Each object in `overrides` comes back merged over the section `base` has under the same key, so
/// it keeps the fields it does not name. Every other value passes through: a `null` section
/// inherits the base one. A typed `FileExtractionConfig` skips this and replaces a section whole.
///
/// # Errors
///
/// Returns `Err` if the base config cannot be serialized or a 1.x `paddle_ocr_config` section is
/// invalid. Unknown keys and wrong types are left to deserialization.
#[cfg_attr(alef, alef(skip))]
pub fn merge_file_override_json(base: &ExtractionConfig, overrides: Value) -> crate::Result<Value> {
    merge_file_override_json_replacing(base, overrides, &[])
}

/// [`merge_file_override_json`] that also replaces the value at each JSON pointer in `replaced` whole.
pub(crate) fn merge_file_override_json_replacing(
    base: &ExtractionConfig,
    overrides: Value,
    replaced: &[&str],
) -> crate::Result<Value> {
    let Value::Object(mut overrides) = overrides else {
        return Ok(overrides);
    };
    canonicalize_legacy_keys(base, &mut overrides)?;
    let mut config_json = serde_json::to_value(base)
        .map_err(|e| XbergError::validation(format!("Failed to serialize base config to JSON: {e}")))?;
    for (key, value) in &mut overrides {
        if value.is_object() {
            let mut section = config_json.get_mut(key).map(Value::take).unwrap_or_default();
            merge_patch(&mut section, value.take(), &format!("/{key}"), replaced);
            *value = section;
        }
    }
    Ok(Value::Object(overrides))
}

fn merge_patch(base: &mut Value, patch: Value, pointer: &str, replaced: &[&str]) {
    let patch = match patch {
        Value::Object(patch) if !replaces_whole(pointer, base, &patch, replaced) => patch,
        patch => {
            *base = patch;
            return;
        }
    };
    if !base.is_object() {
        *base = Value::Object(Map::new());
    }
    let Some(target) = base.as_object_mut() else {
        return;
    };
    for (key, value) in patch {
        if value.is_null() {
            target.remove(&key);
            continue;
        }
        let child = format!("{pointer}/{}", key.replace('~', "~0").replace('/', "~1"));
        merge_patch(target.entry(key).or_insert(Value::Null), value, &child, replaced);
    }
}

fn replaces_whole(pointer: &str, base: &Value, patch: &Map<String, Value>, replaced: &[&str]) -> bool {
    let llm_field = LLM_POINTERS.iter().find_map(|llm| pointer.strip_prefix(llm));
    if REPLACED_POINTERS.contains(&pointer) || replaced.contains(&pointer) || llm_field == Some("/extra_body") {
        return true;
    }
    let tag = if llm_field == Some("/credential_provider") {
        Some("type")
    } else {
        TAGGED_POINTERS
            .iter()
            .find(|(tagged, _)| *tagged == pointer)
            .map(|&(_, tag)| tag)
    };
    tag.is_some_and(|tag| patch.get(tag).is_some_and(|variant| base.get(tag) != Some(variant)))
}

/// Rewrite the 1.x spellings in an override to the keys the serialized base carries. Left as they
/// are, a chunking alias collides with its canonical key and `paddle_ocr_config` loses to the
/// base's `paddle_ocr_settings`; a `tesseract_config.preprocessing` block would lose to the
/// base's `preprocessing`. An override that names both spellings is left to deserialization.
fn canonicalize_legacy_keys(base: &ExtractionConfig, overrides: &mut Map<String, Value>) -> crate::Result<()> {
    if let Some(chunking) = overrides.get_mut("chunking").and_then(Value::as_object_mut) {
        for (alias, canonical) in [
            ("max_chars", "max_size"),
            ("max_characters", "max_size"),
            ("max_overlap", "overlap"),
        ] {
            if !chunking.contains_key(canonical)
                && let Some(value) = chunking.remove(alias)
            {
                chunking.insert(canonical.to_string(), value);
            }
        }
    }
    if let Some(ocr) = overrides.get_mut("ocr").and_then(Value::as_object_mut) {
        move_legacy_preprocessing(base, ocr);
    }
    if let Some(ocr) = overrides.get_mut("ocr").and_then(Value::as_object_mut)
        && !ocr.contains_key("paddle_ocr_settings")
        && ocr.get("paddle_ocr_config").is_some_and(Value::is_object)
        && let Some(legacy) = ocr.remove("paddle_ocr_config")
    {
        let parsed = PaddleOcrConfig::from_legacy_value(&legacy)
            .and_then(serde_json::to_value)
            .map_err(|e| XbergError::validation(format!("Failed to deserialize paddle_ocr_config: {e}")))?;
        // Only the keys the override names, so the rest of the base section survives. Unknown
        // 1.x keys are not in `parsed` and drop out.
        let settings: Map<String, Value> = PaddleOcrConfig::canonicalize_legacy_fields(&legacy)
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, _)| parsed.get(key).map(|value| (key.clone(), value.clone())))
            .collect();
        ocr.insert("paddle_ocr_settings".to_string(), Value::Object(settings));
    }
    Ok(())
}

/// Move an override's 1.x `ocr.tesseract_config.preprocessing` block to `ocr.preprocessing`,
/// and the rotation it asked for to `ocr.auto_rotate` when neither side states one.
fn move_legacy_preprocessing(base: &ExtractionConfig, ocr: &mut Map<String, Value>) {
    if ocr.contains_key("preprocessing") {
        return;
    }
    let Some(mut legacy) = ocr
        .get_mut("tesseract_config")
        .and_then(Value::as_object_mut)
        .and_then(|fields| fields.remove("preprocessing"))
    else {
        return;
    };
    let rotate = legacy.as_object_mut().and_then(|fields| fields.remove("auto_rotate"));
    let base_ocr = base.ocr.as_ref();
    let backend = ocr
        .get("backend")
        .and_then(Value::as_str)
        .or_else(|| base_ocr.map(|ocr| ocr.backend.as_str()));
    let read_by_tesseract = backend.is_none_or(|backend| backend_is(backend, TESSERACT))
        || a_stage_inherits_tesseract_config(base_ocr, ocr);
    if rotate == Some(Value::Bool(true)) && read_by_tesseract && base_ocr.is_none_or(|ocr| ocr.auto_rotate.is_none()) {
        ocr.entry("auto_rotate").or_insert(Value::Bool(true));
    }
    ocr.insert("preprocessing".to_string(), legacy);
}

/// Whether the merged pipeline has a Tesseract stage without its own `tesseract_config`, which
/// therefore reads the parent's. The override's stages replace the base's.
fn a_stage_inherits_tesseract_config(base: Option<&OcrConfig>, ocr: &Map<String, Value>) -> bool {
    let patched = match ocr.get("pipeline") {
        Some(Value::Null) => return false,
        pipeline => pipeline.and_then(|pipeline| pipeline.get("stages")),
    };
    match patched {
        Some(stages) => stages.as_array().into_iter().flatten().any(|stage| {
            stage.get("tesseract_config").is_none_or(Value::is_null)
                && stage
                    .get("backend")
                    .and_then(Value::as_str)
                    .is_some_and(|backend| backend_is(backend, TESSERACT))
        }),
        None => base.and_then(|base| base.pipeline.as_ref()).is_some_and(|pipeline| {
            pipeline
                .stages
                .iter()
                .any(|stage| stage.tesseract_config.is_none() && backend_is(&stage.backend, TESSERACT))
        }),
    }
}

const LEGACY_OCR_SWITCH_KEYS: [&str; 4] = ["force_ocr", "force_ocr_pages", "disable_ocr", "ocr_strategy"];

/// Replace 1.x OCR switches in an override with the `ocr_mode` they select on top of `base`.
///
/// The serialized base already carries `ocr_mode`, so a legacy key left in the override would
/// collide with it. Each switch overrides only itself, as it did before `ocr_mode` existed, and a
/// contradiction with the base survives for extraction to reject.
fn fold_legacy_ocr_switches(
    base: &ExtractionConfig,
    overrides: &mut serde_json::Map<String, serde_json::Value>,
) -> crate::Result<()> {
    let legacy: serde_json::Map<String, serde_json::Value> = LEGACY_OCR_SWITCH_KEYS
        .iter()
        .filter_map(|key| overrides.remove(*key).map(|value| ((*key).to_string(), value)))
        .collect();
    if legacy.is_empty() {
        return Ok(());
    }
    if overrides.contains_key("ocr_mode") {
        let keys: Vec<&str> = legacy.keys().map(String::as_str).collect();
        return Err(XbergError::validation(format!(
            "`ocr_mode` cannot be combined with the 1.x OCR switches ({}); use `ocr_mode` alone",
            keys.join(", ")
        )));
    }
    let clears_pages = legacy.get("force_ocr_pages").is_some_and(serde_json::Value::is_null);
    let clears_strategy = legacy.get("ocr_strategy").is_some_and(serde_json::Value::is_null);
    let switches: LegacyOcrSwitches = serde_json::from_value(serde_json::Value::Object(legacy))
        .map_err(|e| XbergError::validation(format!("Failed to deserialize merged config: {e}")))?;
    switches.validate()?;
    let mut base_switches = base.ocr_switches();
    if clears_pages {
        base_switches.force_ocr_pages = None;
    }
    if clears_strategy {
        base_switches.ocr_strategy = Default::default();
    }
    let mut merged = ExtractionConfig::default();
    merged.set_ocr_switches(switches.overlay_onto(base_switches));
    for (key, value) in [
        ("ocr_mode", serde_json::to_value(&merged.ocr_mode)),
        ("ocr_switches", serde_json::to_value(&merged.ocr_switches)),
    ] {
        let value = value.map_err(|e| XbergError::validation(format!("Failed to serialize {key}: {e}")))?;
        overrides.insert(key.to_string(), value);
    }
    Ok(())
}

/// Restore fields marked `#[serde(skip)]` that the JSON round-trip in
/// [`merge_config_json`] cannot carry through the override.
///
/// These fields are never present in `override_json` (they don't serialize at
/// all), so there is no override semantics to apply here — the caller's
/// runtime-injected values from `base` always survive the merge unchanged:
///
/// - [`ExtractionConfig::runtime`]
/// - [`crate::core::config::OcrConfig::acceleration`],
///   [`crate::core::config::OcrConfig::tessdata_bytes`], and
///   [`crate::core::config::OcrConfig::security_limits`] (only when the merged
///   config still has an `ocr` section — an override that removes it entirely
///   has nothing to restore onto)
fn restore_skipped_fields(base: &ExtractionConfig, merged: &mut ExtractionConfig) {
    merged.runtime = base.runtime.clone();

    if let (Some(base_ocr), Some(merged_ocr)) = (base.ocr.as_ref(), merged.ocr.as_mut()) {
        merged_ocr.acceleration = base_ocr.acceleration.clone();
        merged_ocr.tessdata_bytes = base_ocr.tessdata_bytes.clone();
        // GH#1554: `security_limits` is `#[serde(skip)]` just like the two fields above, so
        // the JSON round-trip drops it the same way. Defensive rather than an observed bug:
        // dispatch-time injection (`ExtractionConfig::security_limits` -> `OcrConfig`) runs
        // after any merge on every real call path today, so this only matters for a caller
        // that sets `OcrConfig::security_limits` directly and then merges. ~keep
        merged_ocr.security_limits = base_ocr.security_limits.clone();
    }
}

/// Build extraction config by optionally merging JSON overrides into a base config.
///
/// If `override_json` is `None`, returns a clone of `base` after validating it. Otherwise
/// delegates to [`merge_config_json`], which validates the merged result.
#[cfg_attr(alef, alef(skip))]
pub fn build_config_from_json(base: &ExtractionConfig, override_json: Option<&str>) -> crate::Result<ExtractionConfig> {
    match override_json {
        Some(json) => merge_config_json(base, json),
        None => {
            base.validate()?;
            Ok(base.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn should_apply_a_1x_preprocessing_patch_over_the_shared_block() {
        let base = ExtractionConfig {
            ocr: Some(crate::core::config::OcrConfig {
                preprocessing: Some(crate::types::ImagePreprocessingConfig {
                    target_dpi: 450,
                    deskew: false,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };

        let merged = merge_config_json(
            &base,
            r#"{"ocr":{"tesseract_config":{"preprocessing":{"target_dpi":600,"auto_rotate":true}}}}"#,
        )
        .unwrap();

        let ocr = merged.ocr.expect("the OCR section");
        let preprocessing = ocr.preprocessing.expect("the shared block");
        assert_eq!(preprocessing.target_dpi, 600);
        assert!(!preprocessing.deskew, "the patch keeps what it does not name");
        assert_eq!(ocr.auto_rotate, Some(true));
    }

    #[test]
    fn should_keep_1x_rotation_for_a_tesseract_stage_that_inherits_the_section() {
        let stages = |stage: &str| format!(r#""pipeline":{{"stages":[{stage}]}}"#);
        let inheriting = stages(r#"{"backend":"tesseract"}"#);
        let own_config = stages(r#"{"backend":"tesseract","tesseract_config":{"psm":6}}"#);
        let legacy = r#""tesseract_config":{"preprocessing":{"auto_rotate":true}}"#;
        let paddle_over = |pipeline: &str| -> ExtractionConfig {
            serde_json::from_str(&format!(r#"{{"ocr":{{"backend":"paddle-ocr",{pipeline}}}}}"#)).unwrap()
        };
        let rotation = |base: &ExtractionConfig, patch: String| {
            merge_config_json(base, &patch)
                .unwrap()
                .ocr
                .expect("the OCR section")
                .auto_rotate
        };

        let patch_without_pipeline = format!(r#"{{"ocr":{{{legacy}}}}}"#);
        assert_eq!(
            rotation(&paddle_over(&inheriting), patch_without_pipeline.clone()),
            Some(true)
        );
        assert_eq!(rotation(&paddle_over(&own_config), patch_without_pipeline), None);
        assert_eq!(
            rotation(
                &paddle_over(&own_config),
                format!(r#"{{"ocr":{{{legacy},{inheriting}}}}}"#)
            ),
            Some(true)
        );
        assert_eq!(
            rotation(
                &paddle_over(&inheriting),
                format!(r#"{{"ocr":{{{legacy},{own_config}}}}}"#)
            ),
            None
        );
    }

    #[test]
    fn test_merge_preserves_unspecified_fields() {
        let base = ExtractionConfig {
            use_cache: false,
            enable_quality_processing: true,
            ..Default::default()
        };

        let merged = merge_config_json(&base, r#"{"force_ocr": true}"#).unwrap();

        assert!(!merged.use_cache, "use_cache should be preserved from base");
        assert!(
            merged.enable_quality_processing,
            "enable_quality_processing should be preserved"
        );
        assert!(merged.ocr_mode.forces_all(), "force_ocr should be overridden");
    }

    #[test]
    fn test_merge_override_to_default_value() {
        let base = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };

        let merged = merge_config_json(&base, r#"{"use_cache": true}"#).unwrap();
        assert!(
            merged.use_cache,
            "Should use explicit override even if it matches the struct default"
        );
    }

    #[test]
    fn test_merge_multiple_fields() {
        let base = ExtractionConfig {
            use_cache: true,
            ocr_mode: crate::OcrMode::Force,
            ..Default::default()
        };

        let merged = merge_config_json(&base, r#"{"use_cache": false, "output_format": "markdown"}"#).unwrap();

        assert!(!merged.use_cache);
        assert!(merged.ocr_mode.forces_all(), "force_ocr should be preserved");
        assert_eq!(
            merged.output_format,
            crate::core::config::formats::OutputFormat::Markdown,
        );
    }

    #[test]
    fn test_merge_invalid_field_type_returns_error() {
        let base = ExtractionConfig::default();
        let result = merge_config_json(&base, r#"{"use_cache": "not_a_boolean"}"#);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Failed to deserialize"));
    }

    #[test]
    fn should_report_unparseable_override_json_as_a_validation_error() {
        let error = merge_config_json(&ExtractionConfig::default(), "{").unwrap_err();
        assert!(
            matches!(
                &error,
                XbergError::Validation { message, .. } if message.starts_with("Failed to parse override JSON: ")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn test_build_config_from_json_none_returns_clone() {
        let base = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        let result = build_config_from_json(&base, None).unwrap();
        assert!(!result.use_cache);
    }

    #[test]
    fn test_build_config_from_json_some_merges() {
        let base = ExtractionConfig::default();
        let result = build_config_from_json(&base, Some(r#"{"force_ocr": true}"#)).unwrap();
        assert!(result.ocr_mode.forces_all());
    }

    /// Regression test for #218: the JSON round-trip in `merge_config_json`
    /// serializes `base` to `serde_json::Value`, which drops every
    /// `#[serde(skip)]` field before the override is even applied. Before the
    /// fix, the runtime token and source name were always `None` and
    /// `merged.ocr.{acceleration,tessdata_bytes}` were always `None` —
    /// regardless of what `base` held — even when the override JSON never
    /// touched those sections at all.
    #[test]
    fn test_merge_preserves_serde_skip_fields() {
        use crate::cancellation::CancellationToken;
        use crate::core::config::{AccelerationConfig, ExecutionProviderType, OcrConfig};

        let token = CancellationToken::new();

        let base = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime {
                source_name: Some("secret/report.pdf".to_string()),
                ..crate::core::config::ExtractionRuntime::with_token(token.clone())
            },
            ocr: Some(OcrConfig {
                acceleration: Some(AccelerationConfig {
                    provider: ExecutionProviderType::Cpu,
                    device_id: 2,
                }),
                tessdata_bytes: Some(
                    std::collections::HashMap::from([("eng".to_string(), bytes::Bytes::from_static(&[1u8, 2, 3]))])
                        .into(),
                ),
                ..Default::default()
            }),
            ..Default::default()
        };

        // Override touches an unrelated top-level field only.
        let merged = merge_config_json(&base, r#"{"use_cache": false}"#).unwrap();
        assert!(!merged.use_cache, "override field should still apply");

        assert_eq!(
            merged.runtime.source_name,
            Some("secret/report.pdf".to_string()),
            "source_name must survive the merge"
        );

        // cancel_token must be the SAME token (a clone of the same Arc), not merely
        // present: cancelling the original must be observable through the merged copy.
        token.cancel();
        assert!(
            merged
                .runtime
                .cancel_token
                .expect("cancel_token must survive merge")
                .is_cancelled(),
            "merged cancel_token must be a clone of base's token"
        );

        let merged_ocr = merged.ocr.expect("ocr section must survive merge");
        assert_eq!(
            merged_ocr.acceleration.map(|a| (a.provider, a.device_id)),
            Some((ExecutionProviderType::Cpu, 2)),
            "ocr.acceleration must survive merge"
        );
        assert_eq!(
            merged_ocr
                .tessdata_bytes
                .and_then(|m| m.get("eng").map(|bytes| bytes.to_vec())),
            Some(vec![1u8, 2, 3]),
            "ocr.tessdata_bytes must survive merge"
        );
    }

    #[test]
    fn should_keep_the_render_admission_hook_of_the_base_runtime_across_a_merge() {
        let hook =
            crate::core::config::RenderAdmissionHook::new(|_| crate::core::config::RenderAdmissionDecision::Skip);
        let options = crate::cancellation::ExtractOptions::new().with_render_admission_hook(hook);
        let base = options.apply(&ExtractionConfig::default()).into_owned();

        let merged = merge_config_json(&base, r#"{"use_cache": false}"#).unwrap();

        assert!(merged.runtime.render_admission_hook.is_some());
    }

    fn merged(base: &ExtractionConfig, overrides: serde_json::Value) -> ExtractionConfig {
        merge_config_json(base, &overrides.to_string()).unwrap()
    }

    fn base_from(config: serde_json::Value) -> ExtractionConfig {
        merged(&ExtractionConfig::default(), config)
    }

    fn chunking_sizes(config: &ExtractionConfig) -> (usize, usize) {
        let chunking = config.chunking.as_ref().expect("chunking section");
        (chunking.max_size, chunking.overlap)
    }

    #[test]
    fn should_keep_the_section_fields_an_override_does_not_name() {
        let base = base_from(json!({"chunking": {"max_size": 1024, "overlap": 100}}));

        for (overrides, expected) in [
            (json!({"chunking": {"overlap": 50}}), (1024, 50)),
            (json!({"chunking": {"max_chars": 512}}), (512, 100)),
            (json!({"chunking": {"max_characters": 512}}), (512, 100)),
            (json!({"chunking": {"max_overlap": 10}}), (1024, 10)),
        ] {
            assert_eq!(
                chunking_sizes(&merged(&base, overrides.clone())),
                expected,
                "{overrides}"
            );
        }
    }

    #[test]
    fn should_reject_an_override_naming_both_spellings_of_a_key() {
        let base = base_from(json!({"chunking": {"max_size": 1024, "overlap": 100}}));

        let error = merge_config_json(&base, r#"{"chunking": {"max_size": 1, "max_chars": 2}}"#)
            .unwrap_err()
            .to_string();

        assert!(error.contains("duplicate field `max_size`"), "{error}");
    }

    #[test]
    fn should_replace_arrays_and_keep_sibling_fields() {
        let base = base_from(json!({"ocr": {"backend": "tesseract", "language": ["eng", "fra"]}}));

        let ocr = merged(&base, json!({"ocr": {"language": ["deu"]}})).ocr.unwrap();

        assert_eq!(ocr.language, ["deu"]);
        assert_eq!(ocr.backend, "tesseract");
        let kept = merged(&base, json!({"ocr": {}})).ocr.unwrap();
        assert_eq!(kept.language, ["eng", "fra"]);
        assert!(merged(&base, json!({"ocr": null})).ocr.is_none());
    }

    #[test]
    fn should_restore_the_default_for_a_null_override() {
        let base = ExtractionConfig {
            extraction_timeout_secs: 30,
            max_embedded_file_bytes: Some(1),
            ..Default::default()
        };

        let result = merged(
            &base,
            json!({"extraction_timeout_secs": null, "max_embedded_file_bytes": null}),
        );

        let defaults = ExtractionConfig::default();
        assert_eq!(result.extraction_timeout_secs, defaults.extraction_timeout_secs);
        assert_eq!(result.max_embedded_file_bytes, defaults.max_embedded_file_bytes);
    }

    #[test]
    fn should_reject_a_wrong_type_inside_a_section() {
        let base = base_from(json!({"chunking": {}}));

        let error = merge_config_json(&base, r#"{"chunking": {"overlap": "x"}}"#)
            .unwrap_err()
            .to_string();

        assert!(error.contains("Failed to deserialize"), "{error}");
    }

    #[test]
    fn should_replace_a_tagged_value_when_the_variant_changes() {
        use crate::core::config::{EmbeddingModelType, VlmFallbackPolicy};

        let base = base_from(json!({"chunking": {"embedding": {"model": {"type": "preset", "name": "balanced"}}}}));
        let result = merged(
            &base,
            json!({"chunking": {"embedding": {"model": {"type": "plugin", "name": "host"}}}}),
        );
        let model = result.chunking.unwrap().embedding.unwrap().model;
        assert!(matches!(model, EmbeddingModelType::Plugin { name } if name == "host"));

        let base = base_from(json!({"images": {"output_format": {"type": "jpeg", "quality": 40}}}));
        let result = merged(&base, json!({"images": {"output_format": {"type": "png"}}}));
        assert_eq!(
            result.images.unwrap().output_format,
            crate::core::config::extraction::ImageOutputFormat::Png
        );

        let base = base_from(json!({"ocr_mode": {"mode": "force_pages", "pages": [2]}}));
        let result = merged(&base, json!({"ocr_mode": {"mode": "force"}}));
        assert_eq!(result.ocr_mode, crate::OcrMode::Force);

        let base = base_from(json!({"ocr": {
            "vlm_config": {"model": "openai/gpt-4o-mini"},
            "vlm_fallback": {"mode": "on_low_quality", "quality_threshold": 0.6}
        }}));
        let result = merged(&base, json!({"ocr": {"vlm_fallback": {"mode": "disabled"}}}));
        assert_eq!(result.ocr.unwrap().vlm_fallback, VlmFallbackPolicy::Disabled);
    }

    #[test]
    #[cfg(feature = "chunking-tokenizers")]
    fn should_replace_chunk_sizing_when_the_variant_changes() {
        let base = base_from(json!({"chunking": {"sizing": {"type": "tokenizer", "model": "bert-base-uncased"}}}));

        let result = merged(&base, json!({"chunking": {"sizing": {"type": "characters"}}}));

        assert!(matches!(
            result.chunking.unwrap().sizing,
            crate::core::config::ChunkSizing::Characters
        ));
    }

    #[test]
    fn archive_image_ocr_rules_replace_the_whole_map() {
        let base = base_from(json!({
            "images": {"archive_member_image_ocr": {"application/pdf": false, "application/docx": true}}
        }));
        let result = merged(&base, json!({"images": {"archive_member_image_ocr": {}}}));
        assert!(
            result
                .images
                .expect("image options")
                .archive_member_image_ocr
                .is_empty()
        );
    }

    #[test]
    fn should_replace_opaque_json_instead_of_uniting_it() {
        let base = base_from(json!({
            "ocr": {"backend_options": {"source_region_recovery": true}},
            "structured_extraction": {
                "schema": {"type": "object", "properties": {"a": {}}},
                "llm": {"model": "openai/gpt-4o-mini", "temperature": 0.2, "extra_body": {"a": 1}}
            }
        }));

        let result = merged(
            &base,
            json!({
                "ocr": {"backend_options": {"source_region_max_calls": 2}},
                "structured_extraction": {"schema": {"properties": {"b": {}}}, "llm": {"extra_body": {"b": 2}}}
            }),
        );

        assert_eq!(
            result.ocr.unwrap().backend_options,
            Some(json!({"source_region_max_calls": 2}))
        );
        let structured = result.structured_extraction.unwrap();
        assert_eq!(structured.schema, json!({"properties": {"b": {}}}));
        assert_eq!(structured.llm.extra_body, Some(json!({"b": 2})));
        assert_eq!(structured.llm.model, "openai/gpt-4o-mini");
        assert_eq!(structured.llm.temperature, Some(0.2));
    }

    #[test]
    fn should_apply_the_1x_paddle_key_over_configured_settings() {
        let base = base_from(json!({"ocr": {
            "paddle_ocr_settings": {"model_tier": "server", "use_angle_cls": true}
        }}));

        let result = merged(
            &base,
            json!({"ocr": {"paddle_ocr_config": {"modelTier": "mobile", "unknown_1x_key": 1}}}),
        );

        let settings = result.ocr.unwrap().paddle_ocr_settings.unwrap();
        assert_eq!(settings.model_tier, "mobile");
        assert!(settings.use_angle_cls);
    }

    #[test]
    fn should_require_null_to_add_a_pipeline_over_configured_top_level_options() {
        let base = base_from(json!({"ocr": {"backend_options": {"source_region_recovery": true}}}));
        let stages = json!({"stages": [{"backend": "tesseract"}]});

        let error = merge_config_json(&base, &json!({"ocr": {"pipeline": stages}}).to_string())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("ocr.backend_options is ignored when ocr.pipeline is set"),
            "{error}"
        );

        let result = merged(&base, json!({"ocr": {"pipeline": stages, "backend_options": null}}));
        assert_eq!(result.ocr.unwrap().backend_options, None);
    }

    #[test]
    fn should_merge_each_section_of_a_per_input_override_over_the_base() {
        let base = base_from(json!({"chunking": {"max_size": 1024, "overlap": 100}}));

        let result = merge_file_override_json(
            &base,
            json!({"chunking": {"max_overlap": 50}, "ocr": null, "extraction_timeout_secs": 5}),
        )
        .unwrap();

        assert_eq!(result["chunking"]["max_size"], 1024);
        assert_eq!(result["chunking"]["overlap"], 50);
        assert_eq!(result["ocr"], Value::Null);
        assert_eq!(result["extraction_timeout_secs"], 5);
        assert_eq!(result.as_object().map(Map::len), Some(3));
    }

    #[test]
    fn should_pass_an_override_without_a_base_section_through_without_its_nulls() {
        let result = merge_file_override_json(
            &ExtractionConfig::default(),
            json!({"chunking": {"max_size": 10, "overlap": null}}),
        )
        .unwrap();

        assert_eq!(result, json!({"chunking": {"max_size": 10}}));
    }
}
