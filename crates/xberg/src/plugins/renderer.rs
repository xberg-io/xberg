//! Renderer plugin trait.
//!
//! This module defines the trait for implementing custom document renderers
//! that convert extraction results to output format strings.

use std::sync::Arc;

use crate::Result;
use crate::plugins::Plugin;
use crate::types::ExtractedDocument;
use crate::types::internal::InternalDocument;

/// What the output of a [`Renderer`] keeps of a document.
///
/// The extraction pipeline reads this to decide whether the OCR text of an embedded picture
/// goes into the document `content` and the page content. The default is what the plain
/// rendering keeps: the text of paragraphs and of pictures. A field left out of the JSON form
/// takes its default; an unknown field is an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(default, deny_unknown_fields)]
pub struct RendererCapabilities {
    /// The output holds the text of the paragraphs of the document.
    pub paragraph_text: bool,
    /// The output holds the OCR text of a picture that has an image element.
    pub picture_text: bool,
    /// The output is written from the content of the pages of the document.
    pub page_content: bool,
}

impl Default for RendererCapabilities {
    fn default() -> Self {
        Self {
            paragraph_text: true,
            picture_text: true,
            page_content: false,
        }
    }
}

/// Trait for document renderers that convert extraction results to output strings.
///
/// Renderers are typically stateless converters that transform extracted
/// content into a specific output format (Markdown, HTML, Djot, plain text,
/// etc.). They participate in the standard [`Plugin`]
/// lifecycle so custom renderers can be registered from any supported binding
/// language.
///
/// The format name is exposed via [`Plugin::name`]. For stateless renderers
/// the [`Plugin`] lifecycle methods (`version`, `initialize`, `shutdown`) all
/// take no-op defaults and need not be overridden.
///
/// # Thread Safety
///
/// Renderers must be `Send + Sync` (inherited from [`Plugin`]).
///
/// # Example
///
/// ```rust
/// use xberg::plugins::{Plugin, Renderer};
/// use xberg::{ExtractedDocument, Result};
///
/// struct CustomRenderer;
///
/// impl Plugin for CustomRenderer {
///     fn name(&self) -> &str { "custom" }
/// }
///
/// impl Renderer for CustomRenderer {
///     fn render_result(&self, result: &ExtractedDocument) -> Result<String> {
///         Ok(result.content.to_uppercase())
///     }
/// }
/// ```
pub trait Renderer: Plugin {
    /// Binding-safe rendering entry point for foreign-language plugin bridges.
    ///
    /// Accepts one public extraction result and returns the rendered output.
    fn render_result(&self, result: &ExtractedDocument) -> Result<String> {
        Ok(result.content.clone())
    }

    /// State what the output of this renderer keeps of a document.
    ///
    /// Override this when the output leaves out the text of paragraphs or of pictures. A renderer
    /// that writes the content of the pages and declares either as left out must also set
    /// [`page_content`](RendererCapabilities::page_content), or those pages can miss the picture
    /// words.
    fn capabilities(&self) -> RendererCapabilities {
        RendererCapabilities::default()
    }
}

/// Crate-private rendering capability used by native Rust renderers.
pub(crate) trait InternalRenderer: Plugin {
    /// Render the pipeline representation to the output format.
    fn render(&self, doc: &InternalDocument) -> Result<String>;

    /// Turn what [`render`](Self::render) produced into the final output.
    ///
    /// The pipeline calls this after every post-processor has run. A binary format
    /// renders text there that redaction can still rewrite, and encodes it here.
    fn finish(&self, rendered: String) -> Result<String> {
        Ok(rendered)
    }

    /// See [`Renderer::capabilities`].
    fn capabilities(&self) -> RendererCapabilities {
        RendererCapabilities::default()
    }

    /// Whether the output is the HTML of the document's markup.
    fn writes_markup_html(&self) -> bool {
        false
    }

    /// Whether [`render`](Self::render) returns the output of the Markdown writer.
    fn writes_markdown(&self) -> bool {
        false
    }

    /// Whether [`finish`](Self::finish) builds the output from that Markdown.
    fn renders_from_markdown(&self) -> bool {
        false
    }

    /// Whether the output prints headings, lists and tables in a markup that none of the
    /// methods above names.
    fn writes_structure(&self) -> bool {
        false
    }
}

impl<T> Renderer for T
where
    T: InternalRenderer + ?Sized,
{
    fn render_result(&self, result: &ExtractedDocument) -> Result<String> {
        // `ExtractedDocument` carries no element tree of its own: `InternalDocument::from`
        // produces a document with zero elements, and rendering that emits an empty
        // document shell instead of the document's content. Render from the preserved
        // `internal_document` when the caller supplied one; otherwise fall back to the
        // `Renderer` default of returning the already-rendered text verbatim. ~keep
        match result.internal_document.as_ref() {
            Some(doc) => self.finish(InternalRenderer::render(self, doc)?),
            None => Ok(result.content.clone()),
        }
    }

    fn capabilities(&self) -> RendererCapabilities {
        InternalRenderer::capabilities(self)
    }
}

/// Register a renderer plugin with the global registry.
///
/// The renderer's format name is taken from [`Plugin::name`]. A name in use,
/// built-in renderers included, is rejected; [`replace_renderer`] swaps one.
///
/// # Errors
///
/// - [`crate::XbergError::Validation`] if the name is empty or contains whitespace.
/// - [`crate::XbergError::Plugin`] if a renderer with that name is already registered.
/// - Any error returned by the renderer's `initialize()` method.
pub fn register_renderer(renderer: Arc<dyn Renderer>) -> Result<()> {
    use crate::plugins::registry::{RegisteredRenderer, get_renderer_registry, register_unlocked};

    register_unlocked(&get_renderer_registry(), RegisteredRenderer::public(renderer))
}

/// Register a renderer, shutting down any registered under the same name.
///
/// [`register_renderer`] rejects a name in use. Use this function to swap a plugin and
/// release the old one's resources. The new plugin is initialized first; if that fails, the
/// previous one stays registered. If the displaced plugin's `shutdown()` fails, the new one is
/// already registered and the error is returned.
///
/// Returns `true` when a plugin was replaced and `false` when the name was free.
///
/// # Errors
///
/// - [`crate::XbergError::Validation`] for an invalid name.
/// - Any error from the new plugin's `initialize()` or the displaced one's `shutdown()`.
#[cfg_attr(alef, alef(skip))]
pub fn replace_renderer(renderer: Arc<dyn Renderer>) -> Result<bool> {
    use crate::plugins::registry::{RegisteredRenderer, get_renderer_registry, replace_unlocked};

    replace_unlocked(&get_renderer_registry(), RegisteredRenderer::public(renderer))
}

/// Unregister a renderer by format name.
///
/// # Errors
///
/// Returns the error of the renderer's `shutdown()` method.
pub fn unregister_renderer(name: &str) -> Result<()> {
    use crate::plugins::registry::{get_renderer_registry, unregister_unlocked};

    unregister_unlocked(&get_renderer_registry(), name)
}

/// List names of all registered renderers.
///
/// # Errors
///
/// Returns an error if the registry lock is poisoned.
pub fn list_renderers() -> Result<Vec<String>> {
    use crate::plugins::registry::get_renderer_registry;

    let registry = get_renderer_registry();
    let registry = registry.read();
    Ok(registry.list())
}

/// Clear all renderers from the global registry.
///
/// Removes every renderer, including the built-in defaults (markdown, html,
/// djot, plain). After calling this no renderers are registered; re-register
/// as needed.
///
/// # Errors
///
/// Every renderer is still shut down, and the first `shutdown()` error is returned.
pub fn clear_renderers() -> Result<()> {
    use crate::plugins::registry::{clear_unlocked, get_renderer_registry};

    clear_unlocked(&get_renderer_registry())
}

/// Ensure the renderer registry of `plugins` has its built-in renderers registered.
///
/// A set's registry is seeded with the built-in renderers (markdown, html, djot,
/// doctags, json, dot, plain) when it is first constructed. However, [`clear_renderers`]
/// empties the registry, including the built-ins, leaving the `Custom` output-format
/// dispatch path (`extraction::derive::derive_extraction_result`) unable to find any
/// renderer by name — including a built-in such as `"dot"`, which is reached only
/// through `Custom` because `OutputFormat::from_str` never maps a string directly to a
/// dedicated variant for it.
///
/// This is the self-healing counterpart, mirroring
/// `crate::plugins::ensure_ocr_backends_initialized` for the OCR backend registry: it
/// re-registers the built-in renderers whenever any are missing, so a registry emptied
/// by [`clear_renderers`] (e.g. by a sibling test or a plugin lifecycle reset) heals
/// itself before the next render. Re-seeding is non-destructive (user-registered
/// renderers are kept) and cheap to invoke before every `Custom`-format render. ~keep
pub(crate) fn ensure_renderers_initialized(plugins: &crate::plugins::set::PluginSet) {
    let registry = plugins.renderers();

    {
        let registry = registry.read();
        if !registry.is_missing_builtin_renderer() {
            return;
        }
    }

    registry.write().ensure_defaults();
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockRenderer {
        format: &'static str,
    }

    impl Plugin for MockRenderer {
        fn name(&self) -> &str {
            self.format
        }
    }

    impl InternalRenderer for MockRenderer {
        fn render(&self, doc: &crate::types::internal::InternalDocument) -> crate::Result<String> {
            Ok(format!("mock-{}-{}", self.format, doc.elements.len()))
        }
    }

    /// Host-language bridges pass the declaration as JSON. A renderer that names one field keeps
    /// that declaration instead of losing it to the full default.
    #[test]
    fn capabilities_json_keeps_the_declared_field_and_defaults_the_rest() {
        let parse = |json| serde_json::from_str::<RendererCapabilities>(json).expect("a partial declaration parses");

        assert_eq!(
            parse(r#"{"picture_text": false}"#),
            RendererCapabilities {
                paragraph_text: true,
                picture_text: false,
                page_content: false,
            }
        );
        assert_eq!(
            parse(r#"{"page_content": true}"#),
            RendererCapabilities {
                paragraph_text: true,
                picture_text: true,
                page_content: true,
            }
        );
        assert_eq!(parse("{}"), RendererCapabilities::default());
    }

    /// With every field optional, a misspelled name would otherwise read as "declares nothing".
    #[test]
    fn capabilities_json_rejects_an_unknown_field() {
        let error = serde_json::from_str::<RendererCapabilities>(r#"{"pictureText": false}"#)
            .expect_err("a misspelled field is not a declaration");

        assert!(error.to_string().contains("pictureText"), "{error}");
    }

    #[test]
    fn register_list_unregister_roundtrip() {
        register_renderer(Arc::new(MockRenderer { format: "test-fmt-a" })).unwrap();
        assert!(list_renderers().unwrap().contains(&"test-fmt-a".to_string()));

        unregister_renderer("test-fmt-a").unwrap();
        assert!(!list_renderers().unwrap().contains(&"test-fmt-a".to_string()));
    }

    /// Regression test for defect #51.
    ///
    /// The blanket `impl<T: InternalRenderer> Renderer for T` used to round-trip through
    /// `InternalDocument::from(result.clone())`, which yields a document with zero
    /// elements, so every native renderer reached through the public `render_result`
    /// entry point emitted an empty shell instead of the document's content.
    #[test]
    fn render_result_renders_from_the_preserved_internal_document() {
        use crate::types::internal::{ElementKind, InternalElement};

        let renderer = MockRenderer { format: "test-fmt-c" };

        let mut doc = InternalDocument::new("text/plain");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "one", 0));
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "two", 0));

        let mut result = ExtractedDocument {
            content: "one\n\ntwo".to_string(),
            ..Default::default()
        };
        result.internal_document = Some(doc);

        assert_eq!(
            Renderer::render_result(&renderer, &result).unwrap(),
            "mock-test-fmt-c-2"
        );
    }

    /// Regression test for defect #51: without a preserved `InternalDocument` there is no
    /// element tree to render from, so the blanket impl must fall back to the documented
    /// `Renderer` default (return the already-rendered text) rather than render an empty
    /// document.
    #[test]
    fn render_result_falls_back_to_content_without_an_internal_document() {
        let renderer = MockRenderer { format: "test-fmt-d" };

        let result = ExtractedDocument {
            content: "already rendered".to_string(),
            ..Default::default()
        };

        assert_eq!(Renderer::render_result(&renderer, &result).unwrap(), "already rendered");
    }

    const CLEAR_CHILD: &str = "XBERG_RENDERER_CLEAR_CHILD";

    /// Clearing drops the built-ins of the default set, so it runs in a process of its own.
    #[test]
    fn register_list_clear_list_roundtrip() {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let child = "register_list_clear_list_roundtrip_child";
        crate::utils::test_support::run_child_test(&format!("{module}::{child}"), CLEAR_CHILD, child, |_| {});
    }

    #[test]
    #[ignore = "run in an isolated subprocess by register_list_clear_list_roundtrip"]
    fn register_list_clear_list_roundtrip_child() {
        if crate::utils::test_support::child_test_root(CLEAR_CHILD).is_none() {
            return;
        }
        register_renderer(Arc::new(MockRenderer { format: "test-fmt-b" })).unwrap();
        assert!(list_renderers().unwrap().contains(&"test-fmt-b".to_string()));

        clear_renderers().unwrap();
        assert!(list_renderers().unwrap().is_empty());
    }
}
