//! Built-in post-processors that ship with xberg.
//!
//! Each submodule registers a single [`PostProcessor`](crate::plugins::PostProcessor)
//! implementation behind its own feature gate so non-OSS targets (no-ort-target,
//! wasm-target, android-target) compile out cleanly. Modules added by parallel
//! work streams plug in here without touching one another's files.

#[cfg(feature = "classification")]
pub mod classification;

#[cfg(feature = "classification")]
pub mod chunk_classification;

#[cfg(feature = "summarization")]
pub mod summarization;

#[cfg(feature = "translation")]
pub mod translation;

#[cfg(feature = "captioning")]
pub mod captioning;

#[cfg(feature = "classification")]
pub mod image_classification;

#[cfg(feature = "qr-codes")]
pub mod qr;

#[cfg(feature = "ner")]
pub mod ner;

#[cfg(feature = "redaction")]
pub mod redaction;

/// Map an [`ExtractedImage::format`](crate::types::ExtractedImage::format) string onto a
/// MIME type the VLM call accepts.
///
/// Shared by the captioning and image-classification processors: both hand raw image
/// bytes to the same `llm::region_extractor` entry point.
#[cfg(any(feature = "captioning", feature = "classification"))]
pub(super) fn mime_for_format(format: &str) -> &'static str {
    match format.to_ascii_lowercase().as_str() {
        "jpeg" | "jpg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "tiff" | "tif" => "image/tiff",
        _ => "image/png",
    }
}

/// A built-in processor's display name paired with its registration function.
type BuiltinRegistration = (&'static str, fn() -> crate::Result<()>);

/// Attempt every `(name, register)` pair in order, continuing past a failure
/// instead of stopping at the first one.
///
/// #271: `register_builtin` used to `?`-propagate the first registration
/// failure, which meant one broken processor (e.g. `summarization`) silently
/// prevented every processor listed *after* it (`qr`, `ner`, `redaction`) from
/// ever registering, with no diagnostic pointing at the real cause. Each
/// failure is logged individually via `tracing::error!` as it happens, and all
/// failures are aggregated into a single `Err` so the caller still learns that
/// registration was incomplete — but every processor that *can* register does.
///
fn register_all(entries: &[BuiltinRegistration]) -> crate::Result<()> {
    let mut failures: Vec<String> = Vec::new();

    for (name, register) in entries {
        if let Err(e) = register() {
            tracing::error!(
                "Failed to register built-in post-processor '{name}': {e}. Configuring this \
                 processor will produce no output for its stage until registration succeeds."
            );
            failures.push(format!("{name}: {e}"));
        }
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(crate::XbergError::Plugin {
            message: format!(
                "{} of {} built-in post-processor(s) failed to register: {}",
                failures.len(),
                entries.len(),
                failures.join("; ")
            ),
            plugin_name: "builtin".to_string(),
        })
    }
}

#[cfg(any(
    feature = "classification",
    feature = "summarization",
    feature = "translation",
    feature = "captioning",
    feature = "qr-codes",
    feature = "ner",
))]
fn register_builtin_processor(processor: std::sync::Arc<dyn crate::plugins::PostProcessor>) -> crate::Result<()> {
    crate::plugins::processor::register_post_processor_if_absent(processor).map(|_| ())
}

#[cfg(feature = "classification")]
fn register_classification() -> crate::Result<()> {
    register_builtin_processor(std::sync::Arc::new(classification::PageClassificationProcessor))
}

#[cfg(feature = "classification")]
fn register_chunk_classification() -> crate::Result<()> {
    register_builtin_processor(std::sync::Arc::new(chunk_classification::ChunkClassificationProcessor))
}

#[cfg(feature = "summarization")]
fn register_summarization() -> crate::Result<()> {
    register_builtin_processor(std::sync::Arc::new(summarization::SummarizationProcessor))
}

#[cfg(feature = "translation")]
fn register_translation() -> crate::Result<()> {
    register_builtin_processor(std::sync::Arc::new(translation::TranslationProcessor))
}

#[cfg(feature = "captioning")]
fn register_captioning() -> crate::Result<()> {
    register_builtin_processor(std::sync::Arc::new(captioning::CaptioningProcessor))
}

#[cfg(feature = "classification")]
fn register_image_classification() -> crate::Result<()> {
    register_builtin_processor(std::sync::Arc::new(image_classification::ImageClassificationProcessor))
}

#[cfg(feature = "qr-codes")]
fn register_qr() -> crate::Result<()> {
    register_builtin_processor(std::sync::Arc::new(qr::QrCodeProcessor))
}

#[cfg(feature = "ner")]
fn register_ner() -> crate::Result<()> {
    register_builtin_processor(std::sync::Arc::new(ner::NerProcessor))
}

#[cfg(feature = "redaction")]
fn register_redaction() -> crate::Result<()> {
    crate::plugins::processor::register_builtin_redaction().map(|_| ())
}

/// Register every built-in post-processor enabled by the active feature set.
///
/// This is the single entry point that callers (including
/// `register_default_post_processors`) use to populate the global
/// post-processor registry with the in-tree built-ins. Each submodule's own
/// `register` function is gated by its feature flag so this aggregate stays
/// safe to call on any target.
///
/// Every enabled processor is attempted regardless of whether an earlier one
/// failed (see `register_all`); the returned `Result` reports failures but does
/// not indicate which processors, if any, still registered successfully.
#[allow(
    clippy::vec_init_then_push,
    reason = "every push below is #[cfg]-gated, so the entries cannot be written as one vec![] literal"
)]
pub fn register_builtin() -> crate::Result<()> {
    #[allow(unused_mut, reason = "mutated conditionally per enabled feature below")]
    let mut entries: Vec<BuiltinRegistration> = Vec::new();

    #[cfg(feature = "classification")]
    entries.push(("classification", register_classification));
    #[cfg(feature = "classification")]
    entries.push(("chunk-classification", register_chunk_classification));
    #[cfg(feature = "summarization")]
    entries.push(("summarization", register_summarization));
    #[cfg(feature = "translation")]
    entries.push(("translation", register_translation));
    #[cfg(feature = "captioning")]
    entries.push(("captioning", register_captioning));
    #[cfg(feature = "classification")]
    entries.push(("image-classification", register_image_classification));
    #[cfg(feature = "qr-codes")]
    entries.push(("qr-codes", register_qr));
    #[cfg(feature = "ner")]
    entries.push(("ner", register_ner));
    #[cfg(feature = "redaction")]
    entries.push(("redaction", register_redaction));

    register_all(&entries)
}

/// Register into `registry` the built-ins the pipeline loads into the default set: the entries of
/// [`register_builtin`], quality processing and keyword extraction.
#[allow(unused_variables, reason = "every registration below is #[cfg]-gated")]
pub(crate) fn register_built_ins_into(
    registry: &mut crate::plugins::registry::PostProcessorRegistry,
) -> crate::Result<()> {
    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    registry.register_if_absent(std::sync::Arc::new(crate::keywords::KeywordExtractor))?;
    #[cfg(feature = "quality")]
    registry.register_if_absent(std::sync::Arc::new(crate::text::QualityProcessor))?;
    #[cfg(feature = "classification")]
    {
        registry.register_if_absent(std::sync::Arc::new(classification::PageClassificationProcessor))?;
        registry.register_if_absent(std::sync::Arc::new(chunk_classification::ChunkClassificationProcessor))?;
        registry.register_if_absent(std::sync::Arc::new(image_classification::ImageClassificationProcessor))?;
    }
    #[cfg(feature = "summarization")]
    registry.register_if_absent(std::sync::Arc::new(summarization::SummarizationProcessor))?;
    #[cfg(feature = "translation")]
    registry.register_if_absent(std::sync::Arc::new(translation::TranslationProcessor))?;
    #[cfg(feature = "captioning")]
    registry.register_if_absent(std::sync::Arc::new(captioning::CaptioningProcessor))?;
    #[cfg(feature = "qr-codes")]
    registry.register_if_absent(std::sync::Arc::new(qr::QrCodeProcessor))?;
    #[cfg(feature = "ner")]
    registry.register_if_absent(std::sync::Arc::new(ner::NerProcessor))?;
    #[cfg(feature = "redaction")]
    registry.register_builtin_redaction()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::register_all;

    #[test]
    fn should_attempt_every_registration_even_when_an_earlier_one_fails() {
        static ATTEMPTED: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

        fn record(name: &'static str) {
            ATTEMPTED.lock().unwrap().push(name);
        }

        fn ok_a() -> crate::Result<()> {
            record("a");
            Ok(())
        }
        fn failing_b() -> crate::Result<()> {
            record("b");
            Err(crate::XbergError::Plugin {
                message: "boom".to_string(),
                plugin_name: "b".to_string(),
            })
        }
        fn ok_c() -> crate::Result<()> {
            record("c");
            Ok(())
        }

        let result = register_all(&[("a", ok_a), ("b", failing_b), ("c", ok_c)]);

        assert!(result.is_err(), "a failure among the entries must be reported");
        // The critical assertion: 'c' (listed after the failing 'b') must still have
        // been attempted. Before the fix, register_builtin used `?` and stopped dead
        // at the first failure, so 'c' was never even called.
        assert_eq!(*ATTEMPTED.lock().unwrap(), vec!["a", "b", "c"]);
    }

    #[test]
    fn should_return_ok_when_every_registration_succeeds() {
        fn ok() -> crate::Result<()> {
            Ok(())
        }
        assert!(register_all(&[("a", ok), ("b", ok)]).is_ok());
    }

    #[test]
    fn should_name_every_failing_processor_in_the_aggregated_error() {
        fn failing() -> crate::Result<()> {
            Err(crate::XbergError::Plugin {
                message: "nope".to_string(),
                plugin_name: "x".to_string(),
            })
        }
        fn ok() -> crate::Result<()> {
            Ok(())
        }

        let err = register_all(&[("first", failing), ("second", ok), ("third", failing)]).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("first"), "message was: {message}");
        assert!(message.contains("third"), "message was: {message}");
        assert!(!message.contains("second"), "message was: {message}");
    }
}
