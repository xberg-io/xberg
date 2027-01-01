//! The identity of an extraction configuration inside a cache key.
//!
//! The engine key (bytes inputs) and the disk key (path inputs) both go through
//! [`config_fingerprint`], so one configuration is cached under one rule however the input arrives.

use crate::core::config::{ChunkingConfig, EmbeddingModelType, ExtractionConfig, LlmConfig};
use crate::plugins::registry::canonical_builtin_name;
use crate::plugins::set::PluginSet;

/// Digest of everything in `config` and `mime` that shapes a result.
///
/// `None` means the result must not be cached: the configuration cannot be encoded, it names an
/// input whose content no key describes, a plugin that no key can identify would shape the result
/// (see [`has_custom_plugins`]), or the plugin set is not the default one and has no cache
/// identity.
///
/// Cache-control fields (`use_cache`, `cache_ttl_secs`, the `use_cache` backend option of a
/// built-in OCR backend and every `LlmConfig::cache`) do not take part. `cache_namespace` does, so a backend that does not scope
/// by namespace still keeps namespaces apart.
pub(crate) fn config_fingerprint(config: &ExtractionConfig, mime: Option<&str>) -> Option<blake3::Hash> {
    // A findings file is mutable external input whose contents are absent from the key. ~keep
    if config.reads_uncached_external_input() {
        return None;
    }
    // A visitor is caller code that rewrites the output, and it is not serialized. ~keep
    #[cfg(feature = "html")]
    if config
        .html_options
        .as_ref()
        .is_some_and(|options| options.visitor.is_some())
    {
        return None;
    }
    if selects_plugin_model(config.plugins(), config.chunking.as_ref()) || has_custom_plugins(config.plugins()) {
        return None;
    }
    // The set is not serialized, so only its identity keeps its entries apart from others. ~keep
    let plugins = config.plugins();
    let set_identity = if plugins.is_default() {
        None
    } else {
        Some(plugins.cache_identity()?)
    };
    let normalized = without_cache_controls(config);
    let mut encoded = serde_json::to_value(&normalized).ok()?;
    // `categories` is a set: its serialized order differs between two equal values. ~keep
    if let Some(serde_json::Value::Array(categories)) = encoded.pointer_mut("/redaction/categories") {
        categories.sort_by_cached_key(ToString::to_string);
    }

    let mut hasher = blake3::Hasher::new();
    update_field(&mut hasher, mime.map(str::as_bytes));
    update_field(&mut hasher, Some(&canonical_json(&encoded)?));

    // The rest is request state that shapes the output but is not serialized.
    let page_limit = normalized
        .runtime
        .cancel_token
        .as_ref()
        .and_then(|token| token.pdf_page_limit)
        .map(|limit| (limit as u64).to_le_bytes());
    update_field(&mut hasher, page_limit.as_ref().map(<[u8; 8]>::as_slice));
    update_field(
        &mut hasher,
        normalized.runtime.source_name.as_deref().map(str::as_bytes),
    );
    let ocr = normalized.ocr.as_ref();
    let tessdata = ocr
        .and_then(|ocr| ocr.tessdata_bytes.as_ref())
        .map(|models| models.digest());
    update_field(&mut hasher, tessdata.as_ref().map(<[u8; 32]>::as_slice));
    let ocr_limits = match ocr.and_then(|ocr| ocr.security_limits.as_ref()) {
        Some(limits) => Some(canonical_json(&serde_json::to_value(limits).ok()?)?),
        None => None,
    };
    update_field(&mut hasher, ocr_limits.as_deref());

    // A built-in post-processor can be unregistered, which changes the result. ~keep
    let mut processors = config.plugins().processors().read().list();
    processors.sort_unstable();
    update_field(&mut hasher, Some(&serde_json::to_vec(&processors).ok()?));
    if let Some(identity) = set_identity {
        update_field(&mut hasher, Some(identity.as_bytes()));
    }
    if let Some(fallback) = normalized.runtime.archive_member_image_ocr_override {
        update_field(&mut hasher, Some(b"archive_member_image_ocr_override"));
        update_field(&mut hasher, Some(&[u8::from(fallback)]));
    }

    Some(hasher.finalize())
}

/// Whether a plugin the caller registered can shape a result. A plugin name does not identify its
/// behavior, so nothing is cached while one is registered.
///
/// Each kind is read from `plugins`, where the extraction dispatches it from. The cache identity
/// of a set stands for its post-processors, validators and extractors.
pub(crate) fn has_custom_plugins(plugins: &PluginSet) -> bool {
    set_has_custom_plugins(plugins) || plugins.ocr().read().has_custom()
}

/// The part of [`has_custom_plugins`] that `plugins` alone decides.
pub(crate) fn set_has_custom_plugins(plugins: &PluginSet) -> bool {
    let unidentified_own_plugin = plugins.cache_identity().is_none()
        && (plugins.processors().read().has_custom()
            || plugins.validators().read().has_custom()
            || plugins.extractors().read().has_custom());
    unidentified_own_plugin || plugins.renderers().read().has_custom()
}

/// Whether `chunking` hands a stage to a caller's embedding or tokenizer backend.
#[cfg_attr(not(feature = "chunking-tokenizers"), allow(unused_variables))]
fn selects_plugin_model(plugins: &PluginSet, chunking: Option<&ChunkingConfig>) -> bool {
    let Some(chunking) = chunking else {
        return false;
    };
    #[cfg(feature = "chunking-tokenizers")]
    if let crate::core::config::ChunkSizing::Tokenizer { model, .. } = &chunking.sizing
        && plugins.tokenizer().read().lookup(model).is_some()
    {
        return true;
    }
    chunking
        .embedding
        .as_ref()
        .is_some_and(|embedding| matches!(embedding.model, EmbeddingModelType::Plugin { .. }))
}

/// One registration generation per registry whose plugins can shape a result without the
/// configuration naming them as plugins.
pub(crate) type RegistryGenerations = [u64; 6];

pub(crate) fn lifecycle_registry_generations(plugins: &PluginSet) -> RegistryGenerations {
    [
        plugins.processors().read().generation(),
        plugins.validators().read().generation(),
        plugins.extractors().read().generation(),
        plugins.ocr().read().generation(),
        plugins.renderers().read().generation(),
        plugins.tokenizer().read().generation(),
    ]
}

/// Whether a result extracted since `before` was taken may still be published under its key. A
/// plugin registered and removed again in between leaves only a generation behind.
pub(crate) fn plugins_unchanged_since(plugins: &PluginSet, before: RegistryGenerations) -> bool {
    before == lifecycle_registry_generations(plugins) && !has_custom_plugins(plugins)
}

/// Length-prefixed with a presence byte, so no two sequences of fields hash alike.
fn update_field(hasher: &mut blake3::Hasher, field: Option<&[u8]>) {
    match field {
        Some(bytes) => {
            hasher.update(&[1]);
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        }
        None => {
            hasher.update(&[0]);
        }
    }
}

/// JSON with object keys sorted at every level. `serde_json::Map` keeps insertion order when any
/// crate of the build enables `preserve_order`, and a `HashMap` field iterates in arbitrary order.
pub(crate) fn canonical_json(value: &serde_json::Value) -> Option<Vec<u8>> {
    let mut encoded = Vec::new();
    write_canonical(value, &mut encoded)?;
    Some(encoded)
}

fn write_canonical(value: &serde_json::Value, encoded: &mut Vec<u8>) -> Option<()> {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_unstable_by(|left, right| left.0.cmp(right.0));
            encoded.push(b'{');
            for (index, (key, value)) in entries.into_iter().enumerate() {
                if index > 0 {
                    encoded.push(b',');
                }
                serde_json::to_writer(&mut *encoded, key).ok()?;
                encoded.push(b':');
                write_canonical(value, encoded)?;
            }
            encoded.push(b'}');
        }
        serde_json::Value::Array(items) => {
            encoded.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    encoded.push(b',');
                }
                write_canonical(item, encoded)?;
            }
            encoded.push(b']');
        }
        scalar => serde_json::to_writer(&mut *encoded, scalar).ok()?,
    }
    Some(())
}

/// Clear the cache-control field on an `LlmConfig`.
///
/// `LlmConfig::cache` configures liter-llm's own response cache — whether *it* caches, not what the
/// extraction produces.
fn without_llm_cache(llm: &mut LlmConfig) {
    llm.cache = None;
}

/// Drop a built-in OCR backend's `use_cache` option. A custom backend's options are opaque.
fn without_ocr_cache_switch(backend: &str, options: &mut Option<serde_json::Value>) {
    if canonical_builtin_name(backend).is_none() {
        return;
    }
    let Some(fields) = options.as_mut().and_then(serde_json::Value::as_object_mut) else {
        return;
    };
    if fields.remove("use_cache").is_some() && fields.is_empty() {
        *options = None;
    }
}

/// `config` with every field that controls caching, not output, set to one value.
fn without_cache_controls(config: &ExtractionConfig) -> ExtractionConfig {
    let mut normalized = config.clone();
    normalized.use_cache = true;
    normalized.cache_ttl_secs = None;
    // ~keep An unset set, the default one and a set named on the top level or in the `ocr`
    // section run the same OCR, so they hash as the effective set.
    let tessdata_model = normalized.effective_tessdata_model();
    normalized.tessdata_model = Some(tessdata_model);
    if let Some(ocr) = normalized.ocr.as_mut() {
        ocr.tessdata_model = Some(tessdata_model);
        without_ocr_cache_switch(&ocr.backend, &mut ocr.backend_options);
        if let Some(vlm_config) = ocr.vlm_config.as_mut() {
            without_llm_cache(vlm_config);
        }
        if let Some(pipeline) = ocr.pipeline.as_mut() {
            for stage in &mut pipeline.stages {
                without_ocr_cache_switch(&stage.backend, &mut stage.backend_options);
                if let Some(vlm_config) = stage.vlm_config.as_mut() {
                    without_llm_cache(vlm_config);
                }
            }
        }
    }
    if let Some(structured_extraction) = normalized.structured_extraction.as_mut() {
        without_llm_cache(&mut structured_extraction.llm);
    }
    let redaction_ner = normalized
        .redaction
        .as_mut()
        .and_then(|redaction| redaction.ner.as_mut());
    for ner in normalized.ner.as_mut().into_iter().chain(redaction_ner) {
        if let Some(llm) = ner.llm.as_mut() {
            without_llm_cache(llm);
        }
    }
    if let Some(summarization) = normalized.summarization.as_mut()
        && let Some(llm) = summarization.llm.as_mut()
    {
        without_llm_cache(llm);
    }
    if let Some(translation) = normalized.translation.as_mut() {
        without_llm_cache(&mut translation.llm);
    }
    if let Some(page_classification) = normalized.page_classification.as_mut() {
        without_llm_cache(&mut page_classification.llm);
    }
    if let Some(chunk_classification) = normalized.chunk_classification.as_mut() {
        without_llm_cache(&mut chunk_classification.llm);
    }
    if let Some(captioning) = normalized.captioning.as_mut() {
        without_llm_cache(&mut captioning.llm);
    }
    if let Some(image_classification) = normalized.image_classification.as_mut() {
        without_llm_cache(&mut image_classification.llm);
    }
    if let Some(chunking) = normalized.chunking.as_mut()
        && let Some(embedding) = chunking.embedding.as_mut()
        && let EmbeddingModelType::Llm { llm } = &mut embedding.model
    {
        without_llm_cache(llm);
    }
    normalized
}

#[cfg(test)]
mod plugin_model_tests {
    use super::config_fingerprint;
    use crate::core::config::{ChunkingConfig, EmbeddingConfig, EmbeddingModelType, ExtractionConfig};

    fn chunking_with(model: EmbeddingModelType) -> ExtractionConfig {
        ExtractionConfig {
            chunking: Some(ChunkingConfig {
                embedding: Some(EmbeddingConfig {
                    model,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test()))
    }

    #[test]
    fn a_plugin_embedding_model_has_no_fingerprint() {
        let preset = chunking_with(EmbeddingModelType::Preset {
            name: "balanced".to_string(),
        });
        let plugin = chunking_with(EmbeddingModelType::Plugin {
            name: "caller-embedder".to_string(),
        });
        assert!(config_fingerprint(&preset, Some("text/plain")).is_some());
        assert!(config_fingerprint(&plugin, Some("text/plain")).is_none());
    }
}

#[cfg(test)]
mod tests;
