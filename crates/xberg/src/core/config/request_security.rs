//! Trust-boundary validation for caller-owned REST and MCP extraction config.

use serde_json::Value;

use super::policy::PolicyError;

mod classes;

const FORBIDDEN_LLM_FIELDS: &[&str] = &[
    "api_key",
    "base_url",
    "load_env",
    "headers",
    "providers",
    "bedrock",
    "credential_provider",
];

/// Pointers must equal [`super::merge::LLM_POINTERS`].
const LLM_LOCATIONS: &[(&str, &str)] = &[
    ("/structured_extraction/llm", "structured_extraction.llm"),
    ("/ocr/vlm_config", "ocr.vlm_config"),
    ("/chunking/embedding/model/llm", "chunking.embedding.model.llm"),
    ("/ner/llm", "ner.llm"),
    ("/redaction/ner/llm", "redaction.ner.llm"),
    ("/summarization/llm", "summarization.llm"),
    ("/translation/llm", "translation.llm"),
    ("/page_classification/llm", "page_classification.llm"),
    ("/chunk_classification/llm", "chunk_classification.llm"),
    ("/captioning/llm", "captioning.llm"),
    ("/image_classification/llm", "image_classification.llm"),
];

/// A setting outside an LLM stage that decides whether the stage runs. A caller who resends the
/// operator's stage unchanged must leave these as the operator has them too, or it could wake a
/// stage the operator configured but left dormant.
#[derive(Clone, Copy)]
enum StageSelector {
    /// The value at this JSON pointer must equal the operator's.
    Equal(&'static str),
    /// `ocr_mode` and the other settings that send pages or images to OCR may select no more than
    /// the operator's do.
    OcrNoWiderThanOperators,
    /// Which of `PERSON`, `ORGANIZATION` and `LOCATION` the redaction categories select must
    /// match the operator's; with `custom_labels`, they decide whether the NER backend is called.
    RedactionNerCategories,
}

impl StageSelector {
    fn matches(self, operator: &Value, run: &Value) -> bool {
        fn value<'a>(config: &'a Value, pointer: &str) -> Option<&'a Value> {
            config.pointer(pointer).filter(|value| !value.is_null())
        }
        match self {
            Self::Equal(pointer) => value(operator, pointer) == value(run, pointer),
            Self::OcrNoWiderThanOperators => ocr_no_wider_than(operator, run),
            Self::RedactionNerCategories => redaction_ner_categories(operator) == redaction_ner_categories(run),
        }
    }
}

/// Whether `run` sends no page and no image to OCR that `operator` would not.
fn ocr_no_wider_than(operator: &Value, run: &Value) -> bool {
    let on = |config: &Value, pointer: &str, default: bool| {
        config.pointer(pointer).and_then(Value::as_bool).unwrap_or(default)
    };
    let disabled = |config: &Value| ocr_mode_name(config) == "disabled";
    // Each default is the one that holds while there is an `ocr` section, as there is wherever a
    // VLM OCR stage runs.
    let rules = |config: &Value| match config
        .pointer("/images/archive_member_image_ocr")
        .filter(|value| !value.is_null())
    {
        Some(value) => serde_json::from_value::<std::collections::HashMap<String, bool>>(value.clone())
            .ok()
            .and_then(|rules| super::extraction::normalize_archive_image_ocr_rules(&rules).ok()),
        None => Some(std::collections::HashMap::new()),
    };
    let (Some(operator_rules), Some(run_rules)) = (rules(operator), rules(run)) else {
        return false;
    };
    let embedded = |config: &Value, rule: Option<bool>| {
        !disabled(config)
            && on(config, "/ocr_embedded_images", true)
            && rule.unwrap_or_else(|| on(config, "/images/run_ocr_on_images", true))
    };
    let image_selection_is_narrower = [None]
        .into_iter()
        .chain(operator_rules.keys().chain(run_rules.keys()).map(Some))
        .all(|mime| {
            let operator_rule = mime.and_then(|mime| operator_rules.get(mime).copied());
            let run_rule = mime.and_then(|mime| run_rules.get(mime).copied());
            embedded(operator, operator_rule) || !embedded(run, run_rule)
        });
    let archived_pdf_inline = |config: &Value, rule: Option<&bool>| {
        !disabled(config) && on(config, "/pdf_options/ocr_inline_images", false) && rule != Some(&false)
    };
    let pdf_inline_selection_is_narrower = archived_pdf_inline(operator, operator_rules.get("application/pdf"))
        || !archived_pdf_inline(run, run_rules.get("application/pdf"));
    let text_layer_policy = |config: &Value| {
        config
            .pointer("/images/text_layer_image_policy")
            .and_then(Value::as_str)
            .unwrap_or("extract")
            .to_string()
    };
    let requested_policy = text_layer_policy(run);
    let images_per_page = |config: &Value| config.pointer("/images/max_images_per_page").and_then(Value::as_u64);
    ocr_mode_no_wider_than(operator, run)
        && image_selection_is_narrower
        && pdf_inline_selection_is_narrower
        && images_per_page(operator)
            .is_none_or(|bound| images_per_page(run).is_some_and(|requested| requested <= bound))
        && [
            ("/pdf_options/ocr_inline_images", false),
            ("/ocr_near_empty_fallback", true),
            ("/ocr_scanned_page_quality_gate", true),
        ]
        .into_iter()
        .all(|(pointer, default)| on(operator, pointer, default) || !on(run, pointer, default))
        && (requested_policy == "skip"
            || requested_policy == text_layer_policy(operator)
            || text_layer_policy(operator) == "extract")
}

fn ocr_mode_name(config: &Value) -> &str {
    config
        .pointer("/ocr_mode/mode")
        .and_then(Value::as_str)
        .unwrap_or("auto")
}

/// Whether the pages `run`'s `ocr_mode` selects are among those `operator`'s selects.
fn ocr_mode_no_wider_than(operator: &Value, run: &Value) -> bool {
    if operator.pointer("/ocr_mode") == run.pointer("/ocr_mode") {
        return true;
    }
    let confidence = |config: &Value| config.pointer("/ocr_mode/min_confidence").and_then(Value::as_f64);
    let pages = |config: &Value| {
        config
            .pointer("/ocr_mode/pages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    match (ocr_mode_name(operator), ocr_mode_name(run)) {
        (_, "disabled") | ("force", _) => true,
        // With its quality gate off, `scanned_pages` leaves out pages that `auto` would read.
        ("scanned_pages", "auto") => operator
            .pointer("/ocr_scanned_page_quality_gate")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        // A higher threshold selects fewer pages.
        ("scanned_pages", "scanned_pages") => confidence(run) >= confidence(operator),
        ("force_pages", "force_pages") => {
            let allowed = pages(operator);
            pages(run).iter().all(|page| allowed.contains(page))
        }
        _ => false,
    }
}

/// The redaction categories that decide whether the NER backend is called: `PERSON`,
/// `ORGANIZATION` and `LOCATION`. Deserialization stores `categories` in a `HashSet`, so read the
/// serialized array as a set; an empty array selects the defaults, which include all three when
/// `redaction.ner` is set.
fn redaction_ner_categories(config: &Value) -> (bool, bool, bool) {
    let Some(categories) = config.pointer("/redaction/categories").and_then(Value::as_array) else {
        return (true, true, true);
    };
    if categories.is_empty() {
        return (true, true, true);
    }
    let selected = |name: &str| categories.iter().any(|category| category.as_str() == Some(name));
    (selected("person"), selected("organization"), selected("location"))
}

/// The post-processor stages (NER, summarization, translation, page and chunk classification,
/// captioning) run only when `postprocessor` leaves their processor enabled.
const POSTPROCESSOR: StageSelector = StageSelector::Equal("/postprocessor");

/// What decides whether the stage at each [`LLM_LOCATIONS`] pointer runs, how often it calls the
/// model and what it asks. A caller override merges into the operator's sections, so a caller can
/// keep the operator's LLM config while changing its siblings: each section that holds an LLM
/// config must be the operator's. Traced from each stage's dispatch:
/// - `ocr.vlm_config`: see [`OCR_VLM_STAGE_SELECTORS`].
/// - `ner.llm`: only the `llm` backend uses it (`NerProcessor`).
/// - `redaction.ner.llm`: the redaction post-processor runs only when `redaction` is set and
///   `postprocessor` leaves it enabled, and calls the NER backend only for the `llm` backend,
///   when `redaction.categories` (or its defaults) selects `PERSON`, `ORGANIZATION` or `LOCATION`,
///   or `redaction.ner.custom_labels` names a label (`RedactionProcessor` and the redaction engine).
/// - `summarization.llm`: the `extractive` strategy never calls it (`SummarizationProcessor`).
/// - `chunk_classification.llm`: classifies chunks, which exist only with `chunking`; the chunking
///   settings decide how many calls are made, here and for `chunking.embedding.model.llm`.
/// - `captioning.llm`: captions extracted images, which exist only with `images.extract_images`.
/// - `image_classification.llm`: classifies extracted images, on the same condition.
/// - `structured_extraction.llm`, `translation.llm` and `page_classification.llm` run whenever their
///   section is set.
const LLM_STAGE_SELECTORS: &[(&str, &[StageSelector])] = &[
    (
        "/structured_extraction/llm",
        &[StageSelector::Equal("/structured_extraction")],
    ),
    ("/ocr/vlm_config", OCR_VLM_STAGE_SELECTORS),
    ("/chunking/embedding/model/llm", &[StageSelector::Equal("/chunking")]),
    ("/ner/llm", &[StageSelector::Equal("/ner"), POSTPROCESSOR]),
    (
        "/redaction/ner/llm",
        &[
            StageSelector::RedactionNerCategories,
            StageSelector::Equal("/redaction/ner"),
            POSTPROCESSOR,
        ],
    ),
    (
        "/summarization/llm",
        &[StageSelector::Equal("/summarization"), POSTPROCESSOR],
    ),
    (
        "/translation/llm",
        &[StageSelector::Equal("/translation"), POSTPROCESSOR],
    ),
    (
        "/page_classification/llm",
        &[StageSelector::Equal("/page_classification"), POSTPROCESSOR],
    ),
    (
        "/chunk_classification/llm",
        &[
            StageSelector::Equal("/chunking"),
            StageSelector::Equal("/chunk_classification"),
            POSTPROCESSOR,
        ],
    ),
    (
        "/captioning/llm",
        &[
            StageSelector::Equal("/images/extract_images"),
            StageSelector::Equal("/captioning"),
            POSTPROCESSOR,
        ],
    ),
    (
        "/image_classification/llm",
        &[
            StageSelector::Equal("/images/extract_images"),
            StageSelector::Equal("/image_classification"),
            POSTPROCESSOR,
        ],
    ),
];

/// What decides whether `ocr.vlm_config` or an `ocr.pipeline.stages[i].vlm_config` runs, how often
/// and with what prompt. The whole `ocr` section counts: besides the backend, pipeline, language and
/// prompt, any setting of the classical OCR pass (`quality_thresholds`, `tesseract_config`,
/// `backend_options`) moves the quality score that sends a page to the VLM. So does the whole
/// `layout` section, whose regions and formulas `ocr.vlm_config` reads whatever the OCR backend is.
/// Outside those, `ocr_mode` and the image OCR switches decide how many pages and images there are.
const OCR_VLM_STAGE_SELECTORS: &[StageSelector] = &[
    StageSelector::Equal("/ocr"),
    StageSelector::Equal("/layout"),
    StageSelector::OcrNoWiderThanOperators,
];

/// Server environment variable that lets a caller's LLM stage authenticate with the server's
/// environment credentials (provider API-key variables, the AWS credential chain, Vertex ADC).
pub(crate) const ALLOW_CALLER_LLM_ENV_CREDENTIALS_ENV: &str =
    crate::core::server_config::env::ALLOW_CALLER_LLM_ENV_CREDENTIALS;

/// Whether `name` is a top-level `ExtractionConfig` setting, including one this build leaves out
/// or that serialization omits while unset.
#[cfg(feature = "api-compat")]
pub(crate) fn is_config_field(name: &str) -> bool {
    name == "html_options"
        || classes::FIELD_CLASSES
            .iter()
            .any(|(pointer, _)| pointer.split('/').nth(1).is_some_and(|field| field == name))
}

/// Reject transport, credential, filesystem and process-global settings supplied by an
/// untrusted request: every [`classes::FieldClass::OperatorOwned`] row, plus the keys in
/// [`classes::EXTRA_REJECTED`]. An object that holds such a setting must be given in its object
/// form, so that each of its fields is checked by name.
pub(crate) fn validate_caller_extraction_config(config: &Value) -> Result<(), PolicyError> {
    #[cfg(feature = "url-config-types")]
    if let Some(crawl) = config.pointer("/url/crawl") {
        crawlberg::reject_untrusted_fields(crawl).map_err(|error| {
            PolicyError::at(
                "/url/crawl",
                format!("Caller extraction config contains forbidden url.crawl setting: {error}"),
            )
        })?;
    }

    for pointer in classes::REJECTED.iter() {
        let segments: Vec<&str> = pointer.split('/').skip(1).collect();
        reject_at(config, &segments, "")?;
    }

    if let Some(ocr) = config.get("ocr") {
        reject_legacy_paddle_cache_dir(ocr, "ocr")?;
    }
    if let Some(stages) = config.pointer("/ocr/pipeline/stages").and_then(Value::as_array) {
        for (index, stage) in stages.iter().enumerate() {
            reject_legacy_paddle_cache_dir(stage, &format!("ocr.pipeline.stages[{index}]"))?;
        }
    }

    Ok(())
}

/// The 1.x spelling of `paddle_ocr_settings`, read with camelCase keys too.
fn reject_legacy_paddle_cache_dir(engine: &Value, path: &str) -> Result<(), PolicyError> {
    if let Some(legacy) = engine.get("paddle_ocr_config") {
        let canonical = crate::paddle_ocr::PaddleOcrConfig::canonicalize_legacy_fields(legacy);
        reject_at(&canonical, &["cache_dir"], &format!("{path}.paddle_ocr_config"))?;
    }
    Ok(())
}

/// Refuse a non-null value at `segments` below `value`, which sits at the dotted `path`.
fn reject_at(value: &Value, segments: &[&str], path: &str) -> Result<(), PolicyError> {
    let Some((&segment, rest)) = segments.split_first() else {
        return if value.is_null() {
            Ok(())
        } else {
            Err(not_allowed(path))
        };
    };
    match value {
        Value::Array(items) if segment == "*" => {
            for (index, item) in items.iter().enumerate() {
                reject_at(item, rest, &format!("{path}[{index}]"))?;
            }
            Ok(())
        }
        Value::Array(_) => Err(not_an_object(path)),
        _ => match value.get(segment) {
            Some(child) if path.is_empty() => reject_at(child, rest, segment),
            Some(child) => reject_at(child, rest, &format!("{path}.{segment}")),
            None => Ok(()),
        },
    }
}

/// The JSON pointer of the setting at the dotted `path`.
fn pointer_of(path: &str) -> String {
    format!("/{}", path.replace(']', "").replace(['.', '['], "/"))
}

/// Remove unset operator-owned fields so the merge leaves the operator's values in place.
fn strip_null_operator_owned_fields(caller: &mut Value) {
    for pointer in classes::REJECTED.iter() {
        let segments: Vec<&str> = pointer.split('/').skip(1).collect();
        remove_null_field(caller, &segments);
    }
    if let Some(ocr) = caller.get_mut("ocr") {
        strip_null_legacy_paddle_cache_dir(ocr);
        if let Some(stages) = ocr.pointer_mut("/pipeline/stages").and_then(Value::as_array_mut) {
            stages.iter_mut().for_each(strip_null_legacy_paddle_cache_dir);
        }
    }
}

fn strip_null_legacy_paddle_cache_dir(engine: &mut Value) {
    if let Some(legacy) = engine.get_mut("paddle_ocr_config").and_then(Value::as_object_mut) {
        legacy.retain(|key, value| {
            let field = Value::Object([(key.clone(), value.clone())].into_iter().collect());
            let canonical = crate::paddle_ocr::PaddleOcrConfig::canonicalize_legacy_fields(&field);
            canonical.get("cache_dir").is_none_or(|cache_dir| !cache_dir.is_null())
        });
    }
}

fn remove_null_field(value: &mut Value, segments: &[&str]) {
    match (segments, value) {
        ([field], Value::Object(fields)) => {
            if fields.get(*field).is_some_and(Value::is_null) {
                fields.remove(*field);
            }
        }
        (["*", rest @ ..], Value::Array(items)) => items.iter_mut().for_each(|item| remove_null_field(item, rest)),
        ([segment, rest @ ..], Value::Object(fields)) => {
            if let Some(child) = fields.get_mut(*segment) {
                remove_null_field(child, rest);
            }
        }
        _ => {}
    }
}

/// The refusal of the setting at the dotted `path`, such as `ocr.pipeline.stages[0].vlm_config`.
fn not_allowed(path: &str) -> PolicyError {
    PolicyError::at(pointer_of(path), format!("Caller extraction config may not set {path}"))
}

/// The refusal of an array where the setting at the dotted `path` must be an object.
fn not_an_object(path: &str) -> PolicyError {
    if path.is_empty() {
        return PolicyError::whole("Caller extraction config must be an object".to_string());
    }
    PolicyError::at(
        pointer_of(path),
        format!("Caller extraction config must give {path} as an object"),
    )
}

/// Build the effective config for an untrusted request: validate the caller JSON, merge it
/// over the operator config and re-apply the operator's policy to the result. A caller's LLM
/// object replaces the configured one, so it never inherits its credentials or endpoint.
pub(crate) fn resolve_caller_extraction_config(
    operator: &super::ExtractionConfig,
    caller: Option<&Value>,
) -> Result<super::ExtractionConfig, PolicyError> {
    if let Some(caller) = caller {
        validate_caller_extraction_config(caller)?;
    }
    let mut config = match caller {
        Some(caller) => {
            check_caller_tessdata_model(operator, caller)?;
            let mut caller = caller.clone();
            strip_null_operator_owned_fields(&mut caller);
            super::merge::merge_config_json_replacing(operator, &caller.to_string(), &llm_pointers())
                .map_err(bare_message)?
        }
        None => super::merge::build_config_from_json(operator, None).map_err(bare_message)?,
    };
    reject_redaction_change(operator.redaction.as_ref(), config.redaction.as_ref())?;
    adopt_operator_policy(&mut config, operator);
    Ok(config)
}

/// [`resolve_caller_extraction_config`] for a caller that reaches the server over the network
/// (the REST API and MCP over HTTP), whose LLM stages also need the operator's opt-in; see
/// [`check_caller_llm_stages`]. MCP over stdio runs as the operator and skips it.
/// `allow_env_credentials` is `ServerConfig::allow_caller_llm_env_credentials` on a server.
///
/// Such a caller also picks what the crawler fetches, so the operator's target-site credentials,
/// header policy and persistent browser state are left out.
pub(crate) fn resolve_remote_caller_extraction_config(
    operator: &super::ExtractionConfig,
    caller: Option<&Value>,
    allow_env_credentials: bool,
) -> Result<super::ExtractionConfig, PolicyError> {
    let operator = &without_crawl_session_state(operator);
    let effective = resolve_caller_extraction_config(operator, caller)?;
    if caller.is_some() {
        check_caller_llm_stages(
            &config_json(operator)?,
            &config_json(&effective)?,
            allow_env_credentials,
        )?;
    }
    Ok(effective)
}

/// Clear target-site credentials and state on the operator baseline used for both the merge and
/// egress adoption, so adoption cannot restore a persistent browser profile or session.
fn without_crawl_session_state(operator: &super::ExtractionConfig) -> super::ExtractionConfig {
    #[cfg_attr(not(feature = "url-config-types"), allow(unused_mut))]
    let mut operator = operator.clone();
    #[cfg(feature = "url-config-types")]
    {
        let crawl = &mut operator.url.crawl;
        crawl.auth = None;
        crawl.custom_headers.clear();
        crawl.subdomain_header_allowlist.clear();
        crawl.browser_profile = None;
        crawl.save_browser_profile = false;
        crawl.browser.session_affinity = false;
        crawl.browser.endpoint = None;
        crawl.browser.chrome_args.retain(|arg| {
            // Crawlberg requires lowercase double-dash flags. Chromium trims padding on bare switches.
            let arg = arg.trim_end();
            let switch = arg.split_once('=').map_or(arg, |(name, _)| name);
            !matches!(
                switch,
                "--user-data-dir"
                    | "--profile-directory"
                    | "--load-extension"
                    | "--disable-extensions-except"
                    | "--load-and-launch-app"
            )
        });
        #[cfg(feature = "url-ingestion-browser")]
        {
            crawl.browser_pool = None;
            crawl.browser_session_pool = None;
        }
    }
    operator
}

/// Merge a caller's per-input override over the request's effective config, so a section keeps
/// the fields the caller does not name. As on the request config, a caller's LLM object replaces
/// the configured one. Run it before the policy checks, which then see the sections that will run.
pub(crate) fn merge_caller_input_override(
    effective: &super::ExtractionConfig,
    caller: &mut Value,
) -> Result<(), PolicyError> {
    strip_null_operator_owned_fields(caller);
    *caller = super::merge::merge_file_override_json_replacing(effective, caller.take(), &llm_pointers())
        .map_err(bare_message)?;
    // A value that does not deserialize is left to per-input deserialization, which reports it.
    if let Some(section) = caller.get("redaction").filter(|section| !section.is_null())
        && let Ok(requested) = serde_json::from_value::<super::RedactionConfig>(section.clone())
    {
        reject_redaction_change(effective.redaction.as_ref(), Some(&requested))?;
    }
    Ok(())
}

/// Once the server, or for a per-input override the request, sets `redaction`, a caller may
/// restate it but not change it.
fn reject_redaction_change(
    configured: Option<&super::RedactionConfig>,
    requested: Option<&super::RedactionConfig>,
) -> Result<(), PolicyError> {
    match (configured, requested) {
        (Some(configured), Some(requested)) if configured != requested => Err(PolicyError::at(
            "/redaction",
            "Caller extraction config may not change the configured redaction",
        )),
        _ => Ok(()),
    }
}

/// Whether `postprocessor` leaves the redaction post-processor enabled, by the rules the
/// pipeline applies to every processor.
fn runs_redaction(postprocessor: Option<&super::PostProcessorConfig>) -> bool {
    postprocessor.is_none_or(|config| {
        let names_redaction = |names: &[String]| names.iter().any(|name| name == "redaction");
        config.enabled
            && match (&config.enabled_processors, &config.disabled_processors) {
                (Some(enabled), _) => names_redaction(enabled),
                (None, Some(disabled)) => !names_redaction(disabled),
                (None, None) => true,
            }
    })
}

/// The message without the `Validation error:` prefix, which the REST layer adds when it
/// wraps the string in a validation error again.
fn bare_message(error: crate::XbergError) -> PolicyError {
    PolicyError::whole(match error {
        crate::XbergError::Validation { message, .. } => message,
        other => other.to_string(),
    })
}

fn llm_pointers() -> Vec<&'static str> {
    LLM_LOCATIONS.iter().map(|(pointer, _)| *pointer).collect()
}

/// Re-apply operator policy to a request config already merged over `operator`: crawl
/// egress and a configured redaction come from the operator, and resource limits can only
/// tighten.
pub(crate) fn adopt_operator_policy(config: &mut super::ExtractionConfig, operator: &super::ExtractionConfig) {
    adopt_operator_crawl_egress(config, operator);
    if operator.redaction.is_some() {
        config.redaction = operator.redaction.clone();
        if runs_redaction(operator.postprocessor.as_ref()) && !runs_redaction(config.postprocessor.as_ref()) {
            config.postprocessor = operator.postprocessor.clone();
        }
    }
    // ~keep A caller `"ocr": null` drops the operator's section, and its set with it; carry that
    // set on the top level so the caller cannot change the set by removing the section.
    config.tessdata_model = if config.ocr.is_some() {
        operator.tessdata_model
    } else {
        operator_section_model(operator).or(operator.tessdata_model)
    };
    adopt_operator_tessdata_model(config.ocr.as_mut(), operator.ocr.as_ref());
    #[cfg(feature = "html")]
    preserve_operator_css_file(config.html_output.as_mut(), operator.html_output.as_ref());
    tighten_security_limits(&mut config.security_limits, operator.security_limits.as_ref());
    config.max_archive_depth = config.max_archive_depth.min(operator.max_archive_depth);
    config.extraction_timeout_secs = stricter_timeout(config.extraction_timeout_secs, operator.extraction_timeout_secs);
    config.max_embedded_file_bytes = stricter_cap(config.max_embedded_file_bytes, operator.max_embedded_file_bytes);
    tighten_url_limits(&mut config.url, &operator.url);
    config.max_concurrent_extractions =
        stricter_cap(config.max_concurrent_extractions, operator.max_concurrent_extractions);
    tighten_embed_timeouts(config.chunking.as_mut(), operator.chunking.as_ref());
    keep_svg_sanitizing(config.images.as_mut(), operator.images.as_ref());
    tighten_keyword_limits(config.keywords.as_mut(), operator.keywords.as_ref());
    tighten_plan_region_limits(config.pdf_options.as_mut(), operator.pdf_options.as_ref());
    tighten_llm_call_limits(
        config.page_classification.as_mut(),
        config.captioning.as_mut(),
        operator,
    );
    #[cfg(feature = "html")]
    {
        // HTML is converted with or without the section, so a caller `null` must not drop the
        // operator's limits.
        if config.html_options.is_none() {
            config.html_options = operator.html_options.clone();
        }
        tighten_html_limits(config.html_options.as_mut(), operator.html_options.as_ref());
    }
    #[cfg(feature = "transcription-types")]
    if let Some(transcription) = config.transcription.as_mut() {
        tighten_transcription_limits(transcription, operator.transcription.as_ref());
    }
}

/// Apply the policy of the request's effective config to a per-input override, which
/// `ExtractionConfig::with_file_overrides` would otherwise let replace it.
pub(crate) fn adopt_file_operator_policy(
    config: &mut super::FileExtractionConfig,
    effective: &super::ExtractionConfig,
) {
    adopt_file_operator_crawl_egress(config, effective);
    if effective.redaction.is_some() {
        // A per-input section replaces the request's, so restore both where the input sets them.
        if config.redaction.is_some() {
            config.redaction = effective.redaction.clone();
        }
        if runs_redaction(effective.postprocessor.as_ref()) && !runs_redaction(config.postprocessor.as_ref()) {
            config.postprocessor = effective.postprocessor.clone();
        }
    }
    adopt_operator_tessdata_model(config.ocr.as_mut(), effective.ocr.as_ref());
    #[cfg(feature = "html")]
    preserve_operator_css_file(config.html_output.as_mut(), effective.html_output.as_ref());
    if let Some(timeout) = config.extraction_timeout_secs {
        config.extraction_timeout_secs = Some(stricter_timeout(timeout, effective.extraction_timeout_secs));
    }
    if let Some(url) = config.url.as_mut() {
        tighten_url_limits(url, &effective.url);
    }
    tighten_embed_timeouts(config.chunking.as_mut(), effective.chunking.as_ref());
    keep_svg_sanitizing(config.images.as_mut(), effective.images.as_ref());
    tighten_keyword_limits(config.keywords.as_mut(), effective.keywords.as_ref());
    tighten_plan_region_limits(config.pdf_options.as_mut(), effective.pdf_options.as_ref());
    tighten_llm_call_limits(
        config.page_classification.as_mut(),
        config.captioning.as_mut(),
        effective,
    );
    #[cfg(feature = "html")]
    tighten_html_limits(config.html_options.as_mut(), effective.html_options.as_ref());
    #[cfg(feature = "transcription-types")]
    if let Some(transcription) = config.transcription.as_mut() {
        tighten_transcription_limits(transcription, effective.transcription.as_ref());
    }
}

/// Hold a per-input override to the server's limits as well. A request that drops a section
/// drops its limits from the effective config, so [`adopt_file_operator_policy`] cannot see them.
pub(crate) fn adopt_file_operator_bounds(config: &mut super::FileExtractionConfig, operator: &super::ExtractionConfig) {
    tighten_keyword_limits(config.keywords.as_mut(), operator.keywords.as_ref());
    tighten_plan_region_limits(config.pdf_options.as_mut(), operator.pdf_options.as_ref());
    tighten_llm_call_limits(
        config.page_classification.as_mut(),
        config.captioning.as_mut(),
        operator,
    );
    tighten_embed_timeouts(config.chunking.as_mut(), operator.chunking.as_ref());
    #[cfg(feature = "transcription-types")]
    if let Some(transcription) = config.transcription.as_mut() {
        tighten_transcription_limits(transcription, operator.transcription.as_ref());
    }
}

fn operator_section_model(operator: &super::ExtractionConfig) -> Option<super::TessdataModel> {
    operator.ocr.as_ref().and_then(|ocr| ocr.tessdata_model)
}

/// Reject a caller `tessdata_model` or `ocr.tessdata_model` that differs from what the operator's
/// config holds in the same place (its effective set where it holds none): the set decides what
/// the server downloads and caches. Echoing the operator's config, including a mixed one with a
/// different set per field, is allowed. A value that is not a set name is left to config
/// deserialization, which reports it as invalid.
pub(crate) fn check_caller_tessdata_model(
    operator: &super::ExtractionConfig,
    caller: &Value,
) -> Result<(), PolicyError> {
    let effective = operator.effective_tessdata_model();
    for (pointer, path, expected) in [
        (
            "/tessdata_model",
            "tessdata_model",
            operator.tessdata_model.unwrap_or(effective),
        ),
        (
            "/ocr/tessdata_model",
            "ocr.tessdata_model",
            operator_section_model(operator).unwrap_or(effective),
        ),
    ] {
        let Some(value) = caller.pointer(pointer).filter(|value| !value.is_null()) else {
            continue;
        };
        if let Ok(requested) = serde_json::from_value::<super::TessdataModel>(value.clone())
            && requested != expected
        {
            return Err(not_allowed(path));
        }
    }
    Ok(())
}

/// Reject a top-level `tessdata_model` in a per-input config with a message that says where it
/// belongs, instead of an unknown-field error, and drop it when it restates the request's set.
pub(crate) fn strip_per_input_tessdata_model(
    effective: &super::ExtractionConfig,
    input: &mut Value,
) -> Result<(), PolicyError> {
    let Some(object) = input.as_object_mut() else {
        return Ok(());
    };
    let Some(value) = object.get("tessdata_model") else {
        return Ok(());
    };
    let restated = value.is_null()
        || serde_json::from_value::<super::TessdataModel>(value.clone())
            .is_ok_and(|model| model == effective.tessdata_model.unwrap_or(effective.effective_tessdata_model()));
    if !restated {
        return Err(PolicyError::at(
            "/tessdata_model",
            "Per-input config may not set tessdata_model: the request's Tesseract model set applies to every input",
        ));
    }
    object.remove("tessdata_model");
    Ok(())
}

/// A caller `ocr` object can set or drop the set, so restore the operator's Tesseract model set:
/// it selects what the server downloads and caches. `None` inherits the top-level set.
fn adopt_operator_tessdata_model(ocr: Option<&mut super::OcrConfig>, operator: Option<&super::OcrConfig>) {
    if let Some(ocr) = ocr {
        ocr.tessdata_model = operator.and_then(|operator| operator.tessdata_model);
    }
}

#[cfg(feature = "html")]
fn preserve_operator_css_file(
    html: Option<&mut super::html_output::HtmlOutputConfig>,
    operator: Option<&super::html_output::HtmlOutputConfig>,
) {
    if let Some(html) = html {
        html.css_file = operator.and_then(|html| html.css_file.clone());
    }
}

/// The stricter of two optional caps, where `None` means unlimited.
fn stricter_cap<T: Ord>(caller: Option<T>, operator: Option<T>) -> Option<T> {
    match (caller, operator) {
        (Some(caller), Some(operator)) => Some(caller.min(operator)),
        (caller, operator) => caller.or(operator),
    }
}

/// The stricter of two time limits, where `0` means unlimited and so is the loosest value.
fn stricter_timeout(caller: u64, operator: u64) -> u64 {
    match (caller, operator) {
        (0, other) | (other, 0) => other,
        (caller, operator) => caller.min(operator),
    }
}

fn tighten_security_limits(
    limits: &mut Option<crate::security::SecurityLimits>,
    operator: Option<&crate::security::SecurityLimits>,
) {
    let Some(caller) = limits.as_mut() else {
        *limits = operator.cloned();
        return;
    };
    // `None` on the operator side means the defaults are in force, so they are the bound.
    *caller = caller.tightened_by(&operator.cloned().unwrap_or_default());
}

/// The limits the engine applies to document-URL following when the config names none. Must equal
/// the fallbacks in `engine::extract_impl`.
const DEFAULT_MAX_DOCUMENT_URLS_PER_RESULT: u32 = 100;
const DEFAULT_MAX_TOTAL_URLS: u32 = 1_000;
#[cfg(feature = "url-config-types")]
const DEFAULT_DOCUMENT_URL_DEPTH: u32 = 1;

fn tighten_url_limits(url: &mut super::UrlExtractionConfig, operator: &super::UrlExtractionConfig) {
    url.max_document_urls_per_result = within(
        url.max_document_urls_per_result,
        operator.max_document_urls_per_result,
        Some(DEFAULT_MAX_DOCUMENT_URLS_PER_RESULT),
    );
    url.max_total_urls = within(
        url.max_total_urls,
        operator.max_total_urls,
        Some(DEFAULT_MAX_TOTAL_URLS),
    );
    url.allow_local_file_inputs &= operator.allow_local_file_inputs;
    url.allow_file_uris &= operator.allow_file_uris;
    #[cfg(feature = "url-config-types")]
    tighten_crawl_limits(&mut url.crawl, &operator.crawl);
}

/// The pages the crawler fetches at once when `max_concurrent` is unset.
#[cfg(feature = "url-config-types")]
const CRAWL_DEFAULT_MAX_CONCURRENT: usize = 10;

/// The largest document the crawler downloads when `document_max_size` is unset.
#[cfg(feature = "url-config-types")]
const CRAWL_DEFAULT_DOCUMENT_MAX_SIZE: usize = 50 * 1024 * 1024;

/// The largest response body the crawler reads when `max_body_size` is unset.
#[cfg(feature = "url-config-types")]
const CRAWL_DEFAULT_MAX_BODY_SIZE: usize = 100 * 1024 * 1024;

/// The links the crawler follows from one page when `max_links_per_page` is unset.
#[cfg(feature = "url-config-types")]
const CRAWL_DEFAULT_MAX_LINKS_PER_PAGE: usize = 10_000;

/// The delay between HTTP requests to one host when `rate_limit_ms` is unset.
#[cfg(feature = "url-config-types")]
const CRAWL_DEFAULT_RATE_LIMIT_MS: u64 = 200;

/// The caller's value, held to the operator's bound or, where the operator names none, the
/// `default`. An unset caller value takes the operator's.
fn within<T: Ord + Copy>(caller: Option<T>, operator: Option<T>, default: Option<T>) -> Option<T> {
    match caller {
        Some(caller) => Some(operator.or(default).map_or(caller, |bound| caller.min(bound))),
        None => operator,
    }
}

#[cfg(feature = "url-config-types")]
fn tighten_crawl_limits(crawl: &mut crawlberg::CrawlConfig, operator: &crawlberg::CrawlConfig) {
    crawl.max_depth = within(crawl.max_depth, operator.max_depth, None);
    crawl.max_pages = within(crawl.max_pages, operator.max_pages, None);
    crawl.max_links_per_page = within(
        crawl.max_links_per_page,
        operator.max_links_per_page,
        Some(CRAWL_DEFAULT_MAX_LINKS_PER_PAGE),
    );
    crawl.max_concurrent = within(
        crawl.max_concurrent,
        operator.max_concurrent,
        Some(CRAWL_DEFAULT_MAX_CONCURRENT),
    );
    // The crawler raises an unset `max_body_size` to `document_max_size` for document URLs only,
    // so a request value must stay within that cap, and within the ceiling for other pages. ~keep
    let document_cap = operator.document_max_size.unwrap_or(CRAWL_DEFAULT_DOCUMENT_MAX_SIZE);
    crawl.max_body_size = within(
        crawl.max_body_size,
        operator.max_body_size,
        Some(document_cap.min(CRAWL_DEFAULT_MAX_BODY_SIZE)),
    );
    crawl.max_asset_size = within(crawl.max_asset_size, operator.max_asset_size, None);
    crawl.map_limit = within(crawl.map_limit, operator.map_limit, None);
    crawl.document_max_size = within(
        crawl.document_max_size,
        operator.document_max_size,
        Some(CRAWL_DEFAULT_DOCUMENT_MAX_SIZE),
    );
    // An unset document depth follows `max_depth`, so that bounds it too. ~keep
    let depth_bound = operator
        .document_url_depth
        .or_else(|| operator.max_depth.map(|depth| u32::try_from(depth).unwrap_or(u32::MAX)))
        .unwrap_or(DEFAULT_DOCUMENT_URL_DEPTH);
    let max_depth_exceeds_bound = crawl
        .max_depth
        .is_some_and(|depth| u32::try_from(depth).unwrap_or(u32::MAX) > depth_bound);
    crawl.document_url_depth = match crawl.document_url_depth {
        Some(depth) => Some(depth.min(depth_bound)),
        None => operator
            .document_url_depth
            .or_else(|| max_depth_exceeds_bound.then_some(depth_bound)),
    };
    crawl.request_timeout = crawl.request_timeout.min(operator.request_timeout);
    crawl.retry_count = crawl.retry_count.min(operator.retry_count);
    let operator_delay = operator.rate_limit_ms.unwrap_or(CRAWL_DEFAULT_RATE_LIMIT_MS);
    crawl.rate_limit_ms = crawl
        .rate_limit_ms
        .map(|delay| delay.max(operator_delay))
        .or(operator.rate_limit_ms);
    crawl.respect_robots_txt |= operator.respect_robots_txt;
    crawl.browser.timeout = crawl.browser.timeout.min(operator.browser.timeout);
    crawl.browser.overall_timeout = crawl.browser.overall_timeout.min(operator.browser.overall_timeout);
    crawl.browser.shutdown_timeout = crawl.browser.shutdown_timeout.min(operator.browser.shutdown_timeout);
}

/// The time limit of an embedding section the operator does not configure.
const DEFAULT_EMBED_TIMEOUT_SECS: u64 = 60;

fn tighten_embed_timeouts(chunking: Option<&mut super::ChunkingConfig>, operator: Option<&super::ChunkingConfig>) {
    let Some(chunking) = chunking else {
        return;
    };
    let bound = |timeout: Option<u64>| timeout.unwrap_or(DEFAULT_EMBED_TIMEOUT_SECS);
    if let Some(embedding) = chunking.embedding.as_mut() {
        let operator = operator.and_then(|chunking| chunking.embedding.as_ref());
        embedding.embed_timeout_secs = stricter_timeout(
            embedding.embed_timeout_secs,
            bound(operator.map(|config| config.embed_timeout_secs)),
        );
    }
    if let Some(sparse) = chunking.sparse_embedding.as_mut() {
        let operator = operator.and_then(|chunking| chunking.sparse_embedding.as_ref());
        sparse.embed_timeout_secs = stricter_timeout(
            sparse.embed_timeout_secs,
            bound(operator.map(|config| config.embed_timeout_secs)),
        );
    }
    if let Some(late) = chunking.late_interaction.as_mut() {
        let operator = operator.and_then(|chunking| chunking.late_interaction.as_ref());
        late.embed_timeout_secs = stricter_timeout(
            late.embed_timeout_secs,
            bound(operator.map(|config| config.embed_timeout_secs)),
        );
    }
}

fn tighten_keyword_limits(keywords: Option<&mut super::KeywordConfig>, operator: Option<&super::KeywordConfig>) {
    if let Some(keywords) = keywords {
        let bound = operator.map_or_else(
            || super::KeywordConfig::default().max_input_bytes,
            |operator| operator.max_input_bytes,
        );
        keywords.max_input_bytes = keywords.max_input_bytes.min(bound);
    }
}

/// Hold the number of LLM calls one document may cause to the operator's.
fn tighten_llm_call_limits(
    page_classification: Option<&mut super::PageClassificationConfig>,
    captioning: Option<&mut super::CaptioningConfig>,
    operator: &super::ExtractionConfig,
) {
    if let Some(caller) = page_classification {
        let bound = operator
            .page_classification
            .as_ref()
            .and_then(|config| config.max_pages);
        caller.max_pages = stricter_cap(caller.max_pages, bound);
    }
    if let Some(caller) = captioning {
        let bound = operator.captioning.as_ref().and_then(|config| config.max_images);
        caller.max_images = stricter_cap(caller.max_images, bound);
    }
}

fn tighten_plan_region_limits(pdf: Option<&mut super::pdf::PdfConfig>, operator: Option<&super::pdf::PdfConfig>) {
    if let Some(regions) = pdf.and_then(|pdf| pdf.plan_regions.as_mut()) {
        let bound = operator.and_then(|pdf| pdf.plan_regions.as_ref()).map_or_else(
            || super::pdf::PlanRegionConfig::default().max_segments,
            |operator| operator.max_segments,
        );
        regions.max_segments = regions.max_segments.min(bound);
    }
}

#[cfg(feature = "html")]
fn tighten_html_limits(
    html: Option<&mut html_to_markdown_rs::ConversionOptions>,
    operator: Option<&html_to_markdown_rs::ConversionOptions>,
) {
    let Some(html) = html else {
        return;
    };
    let defaults = html_to_markdown_rs::ConversionOptions::default();
    let operator = operator.unwrap_or(&defaults);
    html.max_image_size = html.max_image_size.min(operator.max_image_size);
    // `None` is the library's own limit for both, so any value is stricter.
    html.max_input_size = stricter_cap(html.max_input_size, operator.max_input_size);
    html.max_depth = stricter_cap(html.max_depth, operator.max_depth);
}

/// A caller may turn SVG sanitizing on, not off.
fn keep_svg_sanitizing(
    images: Option<&mut super::ImageExtractionConfig>,
    operator: Option<&super::ImageExtractionConfig>,
) {
    #[cfg(feature = "svg")]
    if let Some(images) = images {
        images.svg.sanitize |= operator.is_none_or(|operator| operator.svg.sanitize);
    }
    #[cfg(not(feature = "svg"))]
    let _ = (images, operator);
}

#[cfg(feature = "transcription-types")]
fn tighten_transcription_limits(
    transcription: &mut super::TranscriptionConfig,
    operator: Option<&super::TranscriptionConfig>,
) {
    let operator = operator.cloned().unwrap_or_default();
    transcription.max_duration_ms = stricter_cap(transcription.max_duration_ms, operator.max_duration_ms);
    transcription.max_bytes = stricter_cap(transcription.max_bytes, operator.max_bytes);
    transcription.transcription_timeout_secs = stricter_timeout(
        transcription.transcription_timeout_secs,
        operator.transcription_timeout_secs,
    );
    transcription.allow_network &= operator.allow_network;
    transcription.verify_hash |= operator.verify_hash;
}

/// Reject a remote caller's per-input override that adds or changes an LLM stage, or a setting
/// that decides whether one runs, relative to the request's effective config, unless the operator
/// set [`ALLOW_CALLER_LLM_ENV_CREDENTIALS_ENV`]. `input` is the override as it will run.
pub(crate) fn reject_caller_input_llm_stages(
    effective: &super::ExtractionConfig,
    input: &super::FileExtractionConfig,
    allow_env_credentials: bool,
) -> Result<(), PolicyError> {
    let effective_config = effective;
    let effective = config_json(effective)?;
    let mut input = input.clone();
    // The servers restore the operator's Tesseract model set on every input, so an `ocr` override
    // that omits it has not changed it.
    adopt_operator_tessdata_model(input.ocr.as_mut(), effective_config.ocr.as_ref());
    let mut run = with_input_overrides(&effective, &config_json(&input)?);
    if let Some(run) = run.as_object_mut() {
        // A 1.x switch in the input (`disable_ocr`) selects the mode only once folded onto the
        // request's switches, so read the mode from the config that will actually run.
        for key in ["force_ocr", "force_ocr_pages", "disable_ocr", "ocr_strategy"] {
            run.remove(key);
        }
        run.insert(
            "ocr_mode".to_string(),
            config_json(&effective_config.with_file_overrides(&input).ocr_mode)?,
        );
    }
    check_caller_llm_stages(&effective, &run, allow_env_credentials)
}

/// `effective` with each section the per-input override sets replaced by the override's, as
/// `ExtractionConfig::with_file_overrides` applies it.
fn with_input_overrides(effective: &Value, input: &Value) -> Value {
    let mut run = effective.clone();
    if let (Some(run), Some(input)) = (run.as_object_mut(), input.as_object()) {
        for (key, value) in input.iter().filter(|(_, value)| !value.is_null()) {
            run.insert(key.clone(), value.clone());
        }
    }
    run
}

fn config_json(config: &impl serde::Serialize) -> Result<Value, PolicyError> {
    serde_json::to_value(config).map_err(|e| PolicyError::whole(format!("Failed to serialize extraction config: {e}")))
}

/// Every LLM stage of the configuration that will run (`run`) must be identical, field for field,
/// to the stage the trusted configuration (`operator`) has at the same place, and so must the
/// settings that decide whether it runs ([`LLM_STAGE_SELECTORS`]): then the caller changed nothing
/// and the stage runs only as the operator configured it. A new, changed or newly enabled stage
/// could spend the server's credentials on the caller's terms, so it needs the operator's opt-in.
fn check_caller_llm_stages(operator: &Value, run: &Value, allow_env_credentials: bool) -> Result<(), PolicyError> {
    if allow_env_credentials {
        return Ok(());
    }
    for (pointer, path, selectors) in caller_llm_stages(run) {
        let unchanged = run.pointer(&pointer) == operator.pointer(&pointer)
            && selectors.iter().all(|selector| selector.matches(operator, run));
        if !unchanged {
            let reason = format!(
                "Caller extraction config may not use the server's LLM credentials for {path}; \
                 the server operator must set {ALLOW_CALLER_LLM_ENV_CREDENTIALS_ENV}=1 to allow it"
            );
            return Err(PolicyError::at(pointer, reason));
        }
    }
    Ok(())
}

/// JSON pointer, dotted path and run selectors of every non-null LLM config in `config`.
fn caller_llm_stages(config: &Value) -> Vec<(String, String, &'static [StageSelector])> {
    let mut stages: Vec<(String, String, &'static [StageSelector])> = LLM_LOCATIONS
        .iter()
        .filter(|(pointer, _)| config.pointer(pointer).is_some_and(|llm| !llm.is_null()))
        .map(|(pointer, path)| ((*pointer).to_string(), (*path).to_string(), stage_selectors(pointer)))
        .collect();
    if let Some(pipeline) = config.pointer("/ocr/pipeline/stages").and_then(Value::as_array) {
        for (index, stage) in pipeline.iter().enumerate() {
            if stage.get("vlm_config").is_some_and(|llm| !llm.is_null()) {
                stages.push((
                    format!("/ocr/pipeline/stages/{index}/vlm_config"),
                    format!("ocr.pipeline.stages[{index}].vlm_config"),
                    OCR_VLM_STAGE_SELECTORS,
                ));
            } else if stage
                .get("backend")
                .and_then(Value::as_str)
                .is_some_and(|backend| crate::plugins::registry::backend_is(backend, crate::plugins::registry::VLM))
            {
                // A vlm stage with `vlm_config: null` inherits the parent `ocr.vlm_config` when the
                // pipeline runs. Treat it as an LLM stage so a caller cannot replace an operator's
                // pipeline with such a stage to spend the operator's credentials.
                stages.push((
                    "/ocr/vlm_config".to_string(),
                    "ocr.vlm_config".to_string(),
                    OCR_VLM_STAGE_SELECTORS,
                ));
            }
        }
    }
    stages
}

fn stage_selectors(pointer: &str) -> &'static [StageSelector] {
    LLM_STAGE_SELECTORS
        .iter()
        .find(|(location, _)| *location == pointer)
        .map_or(&[][..], |&(_, selectors)| selectors)
}

pub(crate) fn adopt_operator_crawl_egress(config: &mut super::ExtractionConfig, operator: &super::ExtractionConfig) {
    #[cfg(feature = "url-config-types")]
    config.url.crawl.adopt_operator_egress(&operator.url.crawl);
    #[cfg(not(feature = "url-config-types"))]
    let _ = (config, operator);
}

pub(crate) fn adopt_file_operator_crawl_egress(
    config: &mut super::FileExtractionConfig,
    operator: &super::ExtractionConfig,
) {
    #[cfg(feature = "url-config-types")]
    if let Some(url) = config.url.as_mut() {
        url.crawl.adopt_operator_egress(&operator.url.crawl);
    }
    #[cfg(not(feature = "url-config-types"))]
    let _ = (config, operator);
}

#[cfg(test)]
mod class_tests;
#[cfg(test)]
mod server_bound_tests;
#[cfg(test)]
mod tests;
