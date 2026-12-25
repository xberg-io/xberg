//! Backend trait shared by every NER implementation.

use crate::Result;
use crate::types::LlmUsage;
use crate::types::entity::{Entity, EntityCategory};
use async_trait::async_trait;

/// The trait every NER backend implements; only [`detect`](NerBackend::detect) is required.
///
/// The redaction engine and the NER post-processor both consume backends through
/// this trait so they can be swapped without rewriting consumer code.
/// On wasm32 the `async_trait` futures are `?Send`: a JS-bridge backend's
/// futures hold `JsValue`s driven by `wasm_bindgen_futures`, which are not
/// `Send`, and the target is single-threaded so `Send` futures buy nothing.
/// Every other target keeps the plain `Send` contract unchanged.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(alef, alef(skip))]
pub trait NerBackend: Send + Sync {
    /// Identify entities in `text` belonging to any of the `categories`.
    ///
    /// Implementations must return entities in source byte-offset order. Byte offsets
    /// are 0-indexed and refer to UTF-8 byte positions in `text`. When `categories`
    /// is empty the backend returns every entity it can identify.
    async fn detect(&self, text: &str, categories: &[EntityCategory]) -> Result<Vec<Entity>>;

    /// Identify entities in `text`, including user-supplied custom labels for
    /// zero-shot detection.
    ///
    /// Backends should treat each label in `custom_labels` as if the caller had
    /// passed `EntityCategory::Custom(label)` in `categories`. The default
    /// implementation forwards to [`detect`](Self::detect) after appending each
    /// custom label as a `Custom` category — backends that can do something
    /// smarter (e.g. `xberg-gliner` native multi-label zero-shot inference) should
    /// override this method.
    async fn detect_with_custom(
        &self,
        text: &str,
        categories: &[EntityCategory],
        custom_labels: &[String],
    ) -> Result<Vec<Entity>> {
        if custom_labels.is_empty() {
            return self.detect(text, categories).await;
        }
        let mut all: Vec<EntityCategory> = categories.to_vec();
        for label in custom_labels {
            all.push(EntityCategory::Custom(label.clone()));
        }
        self.detect(text, &all).await
    }

    /// [`detect_with_custom`](Self::detect_with_custom) that adds the usage of each provider
    /// request to `usages`, so the caller keeps it when the detection fails.
    ///
    /// The default adds nothing: only a backend that calls a billed provider overrides it.
    #[cfg_attr(alef, alef(skip))]
    async fn detect_with_usage(
        &self,
        text: &str,
        categories: &[EntityCategory],
        custom_labels: &[String],
        usages: &mut Vec<LlmUsage>,
    ) -> Result<Vec<Entity>> {
        let _ = usages;
        self.detect_with_custom(text, categories, custom_labels).await
    }
}
