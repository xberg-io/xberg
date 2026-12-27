//! Release embedding engines that a process no longer needs.

use std::num::NonZeroUsize;

use super::{custom_model_file, get_preset};
use crate::XbergError;
use crate::core::config::EmbeddingModelType;

#[cfg(feature = "embeddings")]
use super::FAMILY;
#[cfg(feature = "static-embeddings")]
use super::STATIC_ENGINE_CACHE;

/// Resolve the repository and model file that identify `model` in the engine caches.
fn resolve_model_identity(model: &EmbeddingModelType) -> crate::Result<(String, String)> {
    match model {
        EmbeddingModelType::Preset { name } => {
            let preset =
                get_preset(name).ok_or_else(|| XbergError::embedding(format!("Unknown embedding preset: {name}")))?;
            Ok((preset.model_repo, preset.model_file))
        }
        EmbeddingModelType::Custom {
            model_id, model_file, ..
        } => Ok((model_id.clone(), custom_model_file(model_file.as_deref()))),
        EmbeddingModelType::Llm { .. } => Err(XbergError::embedding(
            "LLM embeddings keep no local model to evict; the provider serves them over HTTP.",
        )),
        EmbeddingModelType::Plugin { .. } => Err(XbergError::embedding(
            "Plugin embeddings keep no local model to evict; the registered backend owns the model lifecycle.",
        )),
    }
}

/// Drop every resident engine loaded for `model` so its memory can be freed.
///
/// Engines are matched by repository and model file, whatever pooling, sequence
/// length, acceleration or cache directory they were loaded with. A caller that
/// still holds an engine keeps it alive until it drops its handle. Returns the
/// number of engines removed; `Ok(0)` means none was resident.
///
/// # Errors
///
/// - [`crate::XbergError::Embedding`] for an unknown preset, or for an `Llm` or
///   `Plugin` model, which keep no local engine.
#[cfg_attr(alef, alef(skip))]
pub fn evict_model(model: &EmbeddingModelType) -> crate::Result<usize> {
    let (repo_name, model_file) = resolve_model_identity(model)?;
    let mut removed = 0;
    #[cfg(feature = "embeddings")]
    {
        removed += FAMILY.evict(&repo_name, &model_file);
    }
    #[cfg(feature = "static-embeddings")]
    {
        removed += STATIC_ENGINE_CACHE.evict_where(|key| key.repo_name == repo_name && key.model_file == model_file);
    }
    Ok(removed)
}

/// Drop every resident embedding engine, ONNX and static alike. Returns the
/// number of engines removed.
#[cfg_attr(alef, alef(skip))]
pub fn clear_engine_cache() -> usize {
    let mut removed = 0;
    #[cfg(feature = "embeddings")]
    {
        removed += FAMILY.clear();
    }
    #[cfg(feature = "static-embeddings")]
    {
        removed += STATIC_ENGINE_CACHE.clear();
    }
    removed
}

/// Drop only the ONNX embedding engines affected by ONNX Runtime session options. ~keep
#[cfg(feature = "embeddings")]
pub(crate) fn clear_onnx_engine_cache() -> usize {
    FAMILY.clear()
}

/// Bound the number of embedding engines kept resident, or lift the bound with `None`.
///
/// The bound applies to each backend's cache: at most `max_resident` ONNX engines
/// and at most `max_resident` static (model2vec) engines stay loaded. When a new
/// engine would exceed the bound, the least recently used one is dropped first.
/// Lowering the bound drops engines at once. The default is 2 engines.
#[cfg_attr(alef, alef(skip))]
pub fn set_engine_cache_limit(max_resident: Option<NonZeroUsize>) {
    #[cfg(feature = "embeddings")]
    FAMILY.set_limit(max_resident);
    #[cfg(feature = "static-embeddings")]
    STATIC_ENGINE_CACHE.set_limit(max_resident);
}

#[cfg(all(test, feature = "embeddings"))]
pub(crate) fn resident_limit() -> NonZeroUsize {
    FAMILY.limit()
}

#[cfg(all(test, feature = "static-embeddings"))]
pub(crate) fn static_resident_limit() -> NonZeroUsize {
    STATIC_ENGINE_CACHE.limit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evict_model_reports_zero_when_the_model_is_not_resident() {
        let removed = evict_model(&EmbeddingModelType::Preset {
            name: "fast".to_string(),
        })
        .expect("a known preset resolves");
        assert_eq!(removed, 0);
    }

    #[test]
    fn evict_model_rejects_an_unknown_preset() {
        let err = evict_model(&EmbeddingModelType::Preset {
            name: "no-such-preset".to_string(),
        })
        .unwrap_err();
        assert!(err.to_string().contains("Unknown embedding preset"), "{err}");
    }

    #[test]
    fn should_identify_a_custom_model_by_its_model_file() {
        for (model_file, expected) in [
            (None, "onnx/model.onnx"),
            (Some("onnx/model_int8.onnx"), "onnx/model_int8.onnx"),
        ] {
            let identity = resolve_model_identity(&EmbeddingModelType::Custom {
                model_id: "org/model".to_string(),
                dimensions: 384,
                model_file: model_file.map(str::to_string),
                revision: None,
                pooling: None,
                additional_files: Vec::new(),
            })
            .expect("a custom model resolves");
            assert_eq!(identity, ("org/model".to_string(), expected.to_string()));
        }
    }

    #[test]
    fn evict_model_rejects_a_plugin_model_which_keeps_no_local_engine() {
        let err = evict_model(&EmbeddingModelType::Plugin {
            name: "custom".to_string(),
        })
        .unwrap_err();
        assert!(err.to_string().contains("no local model to evict"), "{err}");
    }

    // `set_engine_cache_limit` forwards to the process-global caches, which only a real model
    // download populates. The bound's behaviour is proven with network-free engines in
    // `engine_cache`'s tests, and that the setter reaches each cache is proven by
    // `set_engine_cache_limits_bounds_every_cache_and_defaults_to_two`. ~keep
}
