//! Renderer registry.

use super::named::{self, NamedRegistry};
use crate::plugins::{InternalRenderer, Plugin, Renderer, RendererCapabilities};
use crate::types::internal::InternalDocument;
use crate::{Result, XbergError};
use ahash::AHashMap;
use std::sync::{Arc, LazyLock};

#[derive(Clone)]
pub(crate) struct RegisteredRenderer {
    renderer: Arc<dyn Renderer>,
    internal: Option<Arc<dyn InternalRenderer>>,
}

impl RegisteredRenderer {
    pub(crate) fn public(renderer: Arc<dyn Renderer>) -> Self {
        Self {
            renderer,
            internal: None,
        }
    }

    fn internal<T>(renderer: Arc<T>) -> Self
    where
        T: InternalRenderer + 'static,
    {
        Self {
            renderer: renderer.clone(),
            internal: Some(renderer),
        }
    }

    fn render(&self, doc: &mut InternalDocument) -> Result<String> {
        if let Some(internal) = &self.internal {
            return internal.render(doc);
        }

        // Public renderers only ever see `ExtractedDocument`. The plain `From` conversion
        // derives without document structure and never fills in `elements`, which strips
        // every layout signal a renderer needs. Derive the structure tree explicitly and
        // attach both the element list and the source document so a foreign renderer can
        // do layout-aware rendering. The renderer's output is the `content` the caller
        // gets, so the pages of this document are built as for an output that is not plain.
        let mut result = crate::extraction::derive::derive_renderer_input(doc.clone());
        // Lent to the result for the call, so that it is not cloned a second time. ~keep
        result.internal_document = Some(std::mem::replace(doc, InternalDocument::new("")));
        result.elements = Some(crate::extraction::transform::transform_extraction_result_to_elements(
            &result,
        ));
        let rendered = self.renderer.render_result(&result);
        if let Some(lent) = result.internal_document.take() {
            *doc = lent;
        }
        rendered
    }
}

/// Built-in Markdown renderer.
struct MarkdownRenderer;

impl Plugin for MarkdownRenderer {
    fn name(&self) -> &str {
        "markdown"
    }
}

impl InternalRenderer for MarkdownRenderer {
    fn render(&self, doc: &InternalDocument) -> Result<String> {
        Ok(crate::rendering::render_markdown(doc))
    }

    fn writes_markdown(&self) -> bool {
        true
    }
}

/// Built-in HTML renderer.
struct HtmlRenderer;

impl Plugin for HtmlRenderer {
    fn name(&self) -> &str {
        "html"
    }
}

impl InternalRenderer for HtmlRenderer {
    fn render(&self, doc: &InternalDocument) -> Result<String> {
        Ok(crate::rendering::render_html(doc))
    }

    fn writes_markup_html(&self) -> bool {
        true
    }
}

/// Built-in Djot renderer.
struct DjotRenderer;

impl Plugin for DjotRenderer {
    fn name(&self) -> &str {
        "djot"
    }
}

impl InternalRenderer for DjotRenderer {
    fn render(&self, doc: &InternalDocument) -> Result<String> {
        Ok(crate::rendering::render_djot(doc))
    }

    fn writes_structure(&self) -> bool {
        true
    }
}

/// Built-in Docling DocTags renderer.
struct DocTagsRenderer;

impl Plugin for DocTagsRenderer {
    fn name(&self) -> &str {
        "doctags"
    }
}

impl InternalRenderer for DocTagsRenderer {
    fn render(&self, doc: &InternalDocument) -> Result<String> {
        Ok(crate::rendering::render_doctags(doc))
    }

    fn writes_structure(&self) -> bool {
        true
    }

    /// A picture is written as an empty `<picture>` element.
    fn capabilities(&self) -> RendererCapabilities {
        RendererCapabilities {
            picture_text: false,
            ..Default::default()
        }
    }
}

/// Built-in JSON tree renderer.
struct JsonRenderer;

impl Plugin for JsonRenderer {
    fn name(&self) -> &str {
        "json"
    }
}

impl InternalRenderer for JsonRenderer {
    fn render(&self, doc: &InternalDocument) -> Result<String> {
        Ok(crate::rendering::render_json(doc))
    }

    /// The tree leaves out the text of a picture that has an image element.
    fn capabilities(&self) -> RendererCapabilities {
        RendererCapabilities {
            picture_text: false,
            ..Default::default()
        }
    }
}

/// Built-in Graphviz DOT renderer.
struct DotRenderer;

impl Plugin for DotRenderer {
    fn name(&self) -> &str {
        "dot"
    }
}

impl InternalRenderer for DotRenderer {
    fn render(&self, doc: &InternalDocument) -> Result<String> {
        Ok(crate::rendering::render_dot(doc))
    }

    /// DOT output holds diagrams only.
    fn capabilities(&self) -> RendererCapabilities {
        RendererCapabilities {
            paragraph_text: false,
            picture_text: false,
            page_content: false,
        }
    }
}

// ~keep Liveness is configuration-dependent: `DocxRenderer` needs `office`, `PdfRenderer`
// needs `pdf`, and the redaction engine's nested-document check needs `redaction`, so
// `-D dead-code` fires on a leg without them. A hand-kept union-of-consumers `cfg` is what
// drifted and failed the 1.3.0 publish (GH#1951).
/// Name of the built-in DOCX renderer, reached through `OutputFormat::Custom`.
#[allow(dead_code)]
pub(crate) const DOCX_RENDERER_NAME: &str = "docx";

/// Name of the built-in PDF renderer, reached through `OutputFormat::Custom`.
#[allow(dead_code)]
pub(crate) const PDF_RENDERER_NAME: &str = "pdf";

/// How the base64 encoding of a zip archive begins: its first local file header, `PK\x03\x04`.
#[allow(dead_code)]
const BASE64_ZIP_PREFIX: &str = "UEsDB";

/// How the base64 encoding of a PDF file begins: its `%PDF-` header.
#[allow(dead_code)]
const BASE64_PDF_PREFIX: &str = "JVBERi0";

/// Whether a finished document's `content` is a base64-encoded binary document (DOCX or
/// PDF) rather than text that can still be rewritten.
///
/// Both the recorded format and the bytes have to agree, so text that merely claims the
/// format is still treated as text.
#[allow(dead_code)]
pub(crate) fn holds_encoded_package(output_format: Option<&str>, content: &str) -> bool {
    let prefix = match output_format {
        Some(DOCX_RENDERER_NAME) => BASE64_ZIP_PREFIX,
        Some(PDF_RENDERER_NAME) => BASE64_PDF_PREFIX,
        _ => return false,
    };
    content.starts_with(prefix)
}

/// Whether the output of the renderer `name` prints headings, lists and tables, so that an extractor
/// has to recover them. A renderer that has taken the name of such a built-in counts as one.
#[allow(dead_code)]
pub(crate) fn renders_structure(name: &str) -> bool {
    crate::plugins::registry::get_renderer_registry()
        .read()
        .renders_structure(name)
}

/// Built-in DOCX renderer.
///
/// Renders Markdown, which the redaction processor rewrites like any other text output,
/// then packages it in [`InternalRenderer::finish`] as base64-encoded `.docx` bytes.
#[cfg(feature = "office")]
struct DocxRenderer;

#[cfg(feature = "office")]
impl Plugin for DocxRenderer {
    fn name(&self) -> &str {
        DOCX_RENDERER_NAME
    }
}

#[cfg(feature = "office")]
impl InternalRenderer for DocxRenderer {
    fn render(&self, doc: &InternalDocument) -> Result<String> {
        Ok(crate::rendering::render_markdown(doc))
    }

    fn writes_markdown(&self) -> bool {
        true
    }

    fn renders_from_markdown(&self) -> bool {
        true
    }

    fn finish(&self, rendered: String) -> Result<String> {
        use base64::Engine as _;
        let package = crate::rendering::render_docx(&rendered)?;
        Ok(base64::engine::general_purpose::STANDARD.encode(package))
    }
}

/// Built-in PDF renderer.
///
/// Renders Markdown, which the redaction processor rewrites like any other text output,
/// then lays it out in [`InternalRenderer::finish`] as a base64-encoded PDF file.
#[cfg(feature = "pdf")]
struct PdfRenderer;

#[cfg(feature = "pdf")]
impl Plugin for PdfRenderer {
    fn name(&self) -> &str {
        PDF_RENDERER_NAME
    }
}

#[cfg(feature = "pdf")]
impl InternalRenderer for PdfRenderer {
    fn render(&self, doc: &InternalDocument) -> Result<String> {
        Ok(crate::rendering::render_markdown(doc))
    }

    fn writes_markdown(&self) -> bool {
        true
    }

    fn renders_from_markdown(&self) -> bool {
        true
    }

    fn finish(&self, rendered: String) -> Result<String> {
        use base64::Engine as _;
        let document = crate::rendering::render_pdf(&rendered)?;
        Ok(base64::engine::general_purpose::STANDARD.encode(document))
    }
}

/// Built-in plain text renderer.
struct PlainRenderer;

impl Plugin for PlainRenderer {
    fn name(&self) -> &str {
        "plain"
    }
}

impl InternalRenderer for PlainRenderer {
    fn render(&self, doc: &InternalDocument) -> Result<String> {
        Ok(crate::rendering::render_plain(doc))
    }
}

/// Built-in renderer names registered by [`RendererRegistry::register_builtins`].
///
/// Used by [`RendererRegistry::is_missing_builtin_renderer`] to detect when
/// [`clear`](RendererRegistry::clear) has stripped a built-in that the `Custom`
/// output-format dispatch path (`extraction::derive::derive_extraction_result`) looks up
/// by name — including `"dot"`, which is reachable only through `Custom` since
/// `OutputFormat::from_str` never maps a string directly to a dedicated variant for it. ~keep
const BUILTIN_RENDERER_NAMES: &[&str] = &[
    "markdown",
    "html",
    "djot",
    "doctags",
    "json",
    "dot",
    #[cfg(feature = "office")]
    DOCX_RENDERER_NAME,
    #[cfg(feature = "pdf")]
    PDF_RENDERER_NAME,
    "plain",
];

/// The built-in renderers, for questions about a name that `clear` has removed from a registry.
static BUILTINS: LazyLock<RendererRegistry> = LazyLock::new(RendererRegistry::new);

/// Registry for document renderer plugins.
///
/// Manages renderers that convert internal pipeline documents to output format strings.
///
/// # Thread Safety
///
/// The registry is thread-safe and can be accessed concurrently from multiple threads.
///
/// # Example
///
/// ```rust,no_run
/// use xberg::plugins::registry::RendererRegistry;
/// use std::sync::Arc;
///
/// let registry = RendererRegistry::new();
/// let available = registry.list();
/// // Built-in renderers: "markdown", "html", "djot", "doctags", "json", "dot", "docx", "pdf", "plain"
/// ```
#[cfg_attr(alef, alef(skip))]
pub struct RendererRegistry {
    renderers: AHashMap<String, RegisteredRenderer>,
    /// Counts the changes made after seeding: a public renderer added, or any renderer removed.
    generation: u64,
}

impl RendererRegistry {
    /// Create a new renderer registry with built-in renderers.
    ///
    /// Registers the following built-in renderers:
    /// - `markdown` — GFM Markdown (via comrak)
    /// - `html` — HTML5 (via comrak)
    /// - `djot` — Djot markup
    /// - `doctags` — Docling DocTags (tables as OTSL)
    /// - `json` — JSON tree with heading-driven sections
    /// - `dot` — Graphviz DOT (diagrams recovered from vector sources)
    /// - `docx` — Office Open XML, base64-encoded (with the `office` feature)
    /// - `pdf` — PDF, base64-encoded (with the `pdf` feature)
    /// - `plain` — Plain text (no formatting)
    pub fn new() -> Self {
        let mut registry = Self {
            renderers: AHashMap::new(),
            generation: 0,
        };

        registry.register_builtins();
        registry
    }

    /// Create a new empty renderer registry without built-in renderers.
    ///
    /// Useful for testing or when you want full control over renderer registration.
    pub fn new_empty() -> Self {
        Self {
            renderers: AHashMap::new(),
            generation: 0,
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether a renderer registered through the public API is present.
    pub(crate) fn has_custom(&self) -> bool {
        self.renderers.values().any(|entry| entry.internal.is_none())
    }

    /// Register the built-in renderers under the names that no renderer has.
    fn register_builtins(&mut self) {
        self.add_builtin("markdown", MarkdownRenderer);
        self.add_builtin("html", HtmlRenderer);
        self.add_builtin("djot", DjotRenderer);
        self.add_builtin("doctags", DocTagsRenderer);
        self.add_builtin("json", JsonRenderer);
        self.add_builtin("dot", DotRenderer);
        #[cfg(feature = "office")]
        self.add_builtin(DOCX_RENDERER_NAME, DocxRenderer);
        #[cfg(feature = "pdf")]
        self.add_builtin(PDF_RENDERER_NAME, PdfRenderer);
        self.add_builtin("plain", PlainRenderer);
    }

    fn add_builtin<T>(&mut self, name: &str, renderer: T)
    where
        T: InternalRenderer + 'static,
    {
        self.renderers
            .entry(name.to_string())
            .or_insert_with(|| RegisteredRenderer::internal(Arc::new(renderer)));
    }

    /// Register a renderer.
    ///
    /// # Arguments
    ///
    /// * `renderer` - The renderer to register
    ///
    /// # Returns
    ///
    /// - `Ok(())` if registration succeeded
    /// - `Err(...)` if a renderer with the same name, built-ins included, is already registered,
    ///   or if the name is invalid or `initialize()` fails. [`replace`](Self::replace) swaps a
    ///   registered renderer.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// # use xberg::plugins::registry::RendererRegistry;
    /// # use std::sync::Arc;
    /// let mut registry = RendererRegistry::new();
    /// // let renderer = Arc::new(MyRenderer);
    /// // registry.register(renderer)?;
    /// # Ok::<(), xberg::XbergError>(())
    /// ```
    pub fn register(&mut self, renderer: Arc<dyn Renderer>) -> Result<()> {
        named::register(self, RegisteredRenderer::public(renderer))
    }

    /// Register `renderer`, then shut down any renderer it displaces under its name.
    ///
    /// Returns `true` when a renderer was replaced and `false` when the name was free.
    ///
    /// # Errors
    ///
    /// If the name is invalid or `initialize()` fails, the registry is unchanged. An error from
    /// the displaced renderer's `shutdown()` is returned with the new one already registered.
    pub fn replace(&mut self, renderer: Arc<dyn Renderer>) -> Result<bool> {
        named::replace(self, RegisteredRenderer::public(renderer))
    }

    /// Whether the renderer `name` writes the HTML of the document's markup.
    pub(crate) fn renders_html(&self, name: &str) -> bool {
        self.declares(name, |renderer| renderer.writes_markup_html())
    }

    /// Whether the built-in renderer `name` builds its output from the Markdown rendering.
    pub(crate) fn renders_from_markdown(&self, name: &str) -> bool {
        self.declares(name, |renderer| renderer.renders_from_markdown())
    }

    fn renders_structure(&self, name: &str) -> bool {
        let writes_structure = |registry: &Self| {
            registry.declares(name, |renderer| {
                renderer.writes_structure()
                    || renderer.writes_markup_html()
                    || renderer.writes_markdown()
                    || renderer.renders_from_markdown()
            })
        };
        // A public renderer declares nothing, and the format it replaces keeps its input. ~keep
        writes_structure(self) || (self.is_replaced(name) && writes_structure(&BUILTINS))
    }

    /// Whether a renderer registered through the public API has the name `name`.
    pub(crate) fn is_replaced(&self, name: &str) -> bool {
        self.renderers.get(name).is_some_and(|entry| entry.internal.is_none())
    }

    /// Ask the renderer `name` a question about its output. A public renderer answers no, and
    /// a built-in removed from the registry still answers for itself.
    fn declares(&self, name: &str, question: impl FnOnce(&dyn InternalRenderer) -> bool) -> bool {
        self.renderers
            .get(name)
            .or_else(|| BUILTINS.renderers.get(name))
            .and_then(|entry| entry.internal.as_deref())
            .is_some_and(|renderer| question(renderer))
    }

    /// What the renderer `name` keeps, or `None` when no renderer has that name.
    #[cfg(any(test, all(feature = "ocr", feature = "tokio-runtime")))]
    pub(crate) fn capabilities(&self, name: &str) -> Option<RendererCapabilities> {
        self.renderers.get(name).map(|entry| entry.renderer.capabilities())
    }

    /// Whether the renderer `name` returns the output of the Markdown writer.
    pub(crate) fn renders_markdown(&self, name: &str) -> bool {
        self.declares(name, |renderer| renderer.writes_markdown())
    }

    /// Render a document using the named renderer.
    ///
    /// Convenience method that looks up the renderer by name and renders the document.
    ///
    /// # Arguments
    ///
    /// * `name` - Renderer name (e.g., "markdown", "html")
    /// * `doc` - The internal document to render
    ///
    /// # Returns
    ///
    /// The rendered output string, or an error if the renderer is not found or rendering fails.
    pub(crate) fn render(&self, name: &str, doc: &mut InternalDocument) -> Result<String> {
        self.renderers
            .get(name)
            .ok_or_else(|| XbergError::Plugin {
                message: format!("Renderer '{}' not registered", name),
                plugin_name: name.to_string(),
            })?
            .render(doc)
    }

    /// Finish a rendering that [`render`](Self::render) produced, once post-processing
    /// has run on it.
    ///
    /// Only a built-in renderer has a finishing step. A public renderer's output, and the
    /// output of a name that is not registered, is returned unchanged.
    pub(crate) fn finish(&self, name: &str, rendered: String) -> Result<String> {
        match self.renderers.get(name).and_then(|entry| entry.internal.as_ref()) {
            Some(internal) => internal.finish(rendered),
            None => Ok(rendered),
        }
    }

    /// List all registered renderer names.
    pub fn list(&self) -> Vec<String> {
        self.renderers.keys().cloned().collect()
    }

    /// Remove a renderer from the registry, calling its `shutdown()` method.
    pub fn remove(&mut self, name: &str) -> Result<()> {
        named::remove(self, name)
    }

    /// Clear all renderers from the registry.
    ///
    /// Removes every renderer, including the built-in defaults, and returns the first
    /// `shutdown()` error. After calling this the registry is empty; re-register renderers as
    /// needed.
    pub fn clear_all(&mut self) -> Result<()> {
        named::shutdown_all(self)
    }

    /// Drain the registry. Alias for `clear_all` used by alef trait-bridge codegen.
    pub fn clear(&mut self) -> Result<()> {
        self.clear_all()
    }

    /// Clear all renderers and re-register the built-in defaults.
    #[cfg(test)]
    pub(crate) fn reset_to_defaults(&mut self) -> Result<()> {
        self.renderers.clear();
        self.register_builtins();
        Ok(())
    }

    /// True when the registry is missing one or more built-in renderers and should be
    /// re-seeded.
    ///
    /// [`clear`](Self::clear) empties the registry, including the built-ins, leaving the
    /// `Custom` output-format dispatch path with no renderer to look up by name.
    pub(crate) fn is_missing_builtin_renderer(&self) -> bool {
        BUILTIN_RENDERER_NAMES
            .iter()
            .any(|name| !self.renderers.contains_key(*name))
    }

    /// Non-destructively re-seed the built-in renderers when any are missing.
    ///
    /// Keeps any user-registered renderers; a no-op when every built-in is already
    /// present. Mirrors `OcrBackendRegistry::ensure_defaults` for the OCR backend
    /// registry: used by the self-healing dispatch path so a registry emptied via
    /// [`clear`](Self::clear) (e.g. by a sibling test or a plugin lifecycle reset) heals
    /// itself before the next `Custom`-format render.
    pub(crate) fn ensure_defaults(&mut self) {
        if self.is_missing_builtin_renderer() {
            self.register_builtins();
        }
    }
}

impl NamedRegistry for RendererRegistry {
    type Entry = RegisteredRenderer;

    const KIND: &'static str = "Renderer";

    fn entry_name(entry: &Self::Entry) -> String {
        entry.renderer.name().to_string()
    }

    fn initialize_entry(entry: &Self::Entry) -> Result<()> {
        entry.renderer.initialize()
    }

    fn shutdown_entry(entry: &Self::Entry) -> Result<()> {
        entry.renderer.shutdown()
    }

    fn same_instance(left: &Self::Entry, right: &Self::Entry) -> bool {
        Arc::ptr_eq(&left.renderer, &right.renderer)
    }

    fn entry(&self, name: &str) -> Option<&Self::Entry> {
        self.renderers.get(name)
    }

    fn insert_entry(&mut self, entry: Self::Entry) {
        if entry.internal.is_none() {
            self.generation = self.generation.wrapping_add(1);
        }
        self.renderers.insert(Self::entry_name(&entry), entry);
    }

    fn take_entry(&mut self, name: &str) -> Option<Self::Entry> {
        let taken = self.renderers.remove(name)?;
        self.generation = self.generation.wrapping_add(1);
        Some(taken)
    }

    fn entry_names(&self) -> Vec<String> {
        self.list()
    }
}

impl Default for RendererRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockRenderer {
        format_name: String,
    }

    impl Plugin for MockRenderer {
        fn name(&self) -> &str {
            &self.format_name
        }
    }

    impl InternalRenderer for MockRenderer {
        fn render(&self, doc: &InternalDocument) -> Result<String> {
            Ok(format!("mock-rendered-{}-elements", doc.elements.len()))
        }
    }

    #[test]
    fn test_renderer_registry_new_has_builtins() {
        let registry = RendererRegistry::new();
        let names = registry.list();
        assert!(names.contains(&"markdown".to_string()));
        assert!(names.contains(&"html".to_string()));
        assert!(names.contains(&"djot".to_string()));
        assert!(names.contains(&"doctags".to_string()));
        assert!(names.contains(&"json".to_string()));
        assert!(names.contains(&"plain".to_string()));
    }

    #[test]
    fn test_renderer_registry_new_empty() {
        let registry = RendererRegistry::new_empty();
        assert_eq!(registry.list().len(), 0);
    }

    #[test]
    fn test_renderer_registry_register_and_get() {
        let mut registry = RendererRegistry::new_empty();

        let renderer = Arc::new(MockRenderer {
            format_name: "test-format".to_string(),
        });

        registry.register(renderer).unwrap();

        assert!(registry.list().contains(&"test-format".to_string()));
    }

    #[test]
    fn test_renderer_registry_get_missing() {
        let registry = RendererRegistry::new_empty();
        assert!(!registry.list().contains(&"nonexistent".to_string()));
    }

    #[test]
    fn test_renderer_registry_render_convenience() {
        let registry = RendererRegistry::new();
        let mut doc = InternalDocument::new("text/plain");

        let result = registry.render("plain", &mut doc);
        assert!(result.is_ok());
    }

    #[test]
    fn test_renderer_registry_render_missing() {
        let registry = RendererRegistry::new_empty();
        let mut doc = InternalDocument::new("text/plain");

        let result = registry.render("nonexistent", &mut doc);
        assert!(result.is_err());
    }

    #[test]
    fn test_renderer_registry_remove() {
        let mut registry = RendererRegistry::new_empty();
        let renderer = Arc::new(MockRenderer {
            format_name: "to-remove".to_string(),
        });
        registry.register(renderer).unwrap();

        registry.remove("to-remove").unwrap();
        assert_eq!(registry.list().len(), 0);
    }

    #[test]
    fn test_renderer_registry_remove_nonexistent_returns_ok() {
        let mut registry = RendererRegistry::new_empty();
        let result = registry.remove("nonexistent-renderer");
        assert!(result.is_ok());
        assert_eq!(registry.list().len(), 0);
    }

    #[test]
    fn test_renderer_registry_clear_all_drops_builtins() {
        let mut registry = RendererRegistry::new();
        assert!(!registry.list().is_empty());

        registry.clear_all().unwrap();
        assert!(registry.list().is_empty());
    }

    #[test]
    fn test_renderer_registry_clear_alias_matches_clear_all() {
        let mut registry = RendererRegistry::new();
        let custom = Arc::new(MockRenderer {
            format_name: "custom".to_string(),
        });
        registry.register(custom).unwrap();

        registry.clear().unwrap();
        assert!(registry.list().is_empty());
    }

    #[test]
    fn test_renderer_registry_is_missing_builtin_renderer_after_clear() {
        let mut registry = RendererRegistry::new();
        assert!(!registry.is_missing_builtin_renderer());

        registry.clear().unwrap();
        assert!(registry.is_missing_builtin_renderer());
    }

    #[test]
    fn ensure_defaults_keeps_a_replacement_of_a_built_in() {
        struct Replacement;
        impl Plugin for Replacement {
            fn name(&self) -> &str {
                "markdown"
            }
        }
        impl Renderer for Replacement {
            fn render_result(&self, _result: &crate::types::ExtractedDocument) -> Result<String> {
                Ok("replacement".to_string())
            }
        }
        let mut registry = RendererRegistry::new();
        registry.remove("dot").unwrap();
        registry.register(Arc::new(Replacement)).unwrap();

        registry.ensure_defaults();

        assert!(registry.is_replaced("markdown"));
        assert!(registry.list().contains(&"dot".to_string()));
    }

    #[test]
    fn ensure_defaults_reseeds_builtins_after_clear_and_keeps_user_renderer() {
        let mut registry = RendererRegistry::new();
        registry.clear().unwrap();
        let custom = Arc::new(MockRenderer {
            format_name: "custom-after-clear".to_string(),
        });
        registry.register(custom).unwrap();
        assert!(
            registry.is_missing_builtin_renderer(),
            "precondition: built-ins absent after clear"
        );

        registry.ensure_defaults();

        assert!(
            !registry.is_missing_builtin_renderer(),
            "ensure_defaults should re-seed every built-in renderer"
        );
        assert!(
            registry.list().contains(&"custom-after-clear".to_string()),
            "ensure_defaults must be non-destructive: the user renderer is kept"
        );
    }

    #[test]
    fn ensure_defaults_keeps_a_renderer_registered_under_a_built_in_name() {
        let mut registry = RendererRegistry::new();
        registry.remove("markdown").unwrap();
        registry.remove("dot").unwrap();
        registry
            .register(Arc::new(MockRenderer {
                format_name: "markdown".to_string(),
            }))
            .unwrap();

        registry.ensure_defaults();

        assert!(!registry.is_missing_builtin_renderer());
        assert!(!registry.renders_markdown("markdown"));
        assert_eq!(
            registry.render("markdown", &mut InternalDocument::new("test")).unwrap(),
            "mock-rendered-0-elements"
        );
    }

    #[test]
    fn test_renderer_registry_reset_to_defaults() {
        let mut registry = RendererRegistry::new();
        let custom = Arc::new(MockRenderer {
            format_name: "custom".to_string(),
        });
        registry.register(custom).unwrap();
        assert!(registry.list().contains(&"custom".to_string()));

        registry.reset_to_defaults().unwrap();
        assert!(!registry.list().contains(&"custom".to_string()));
        assert!(registry.list().contains(&"markdown".to_string()));
    }

    #[test]
    fn test_renderer_registry_invalid_name_empty() {
        let mut registry = RendererRegistry::new_empty();
        let renderer = Arc::new(MockRenderer {
            format_name: "".to_string(),
        });

        let result = registry.register(renderer);
        assert!(matches!(result, Err(XbergError::Validation { .. })));
    }

    #[test]
    fn test_renderer_registry_invalid_name_with_spaces() {
        let mut registry = RendererRegistry::new_empty();
        let renderer = Arc::new(MockRenderer {
            format_name: "invalid format".to_string(),
        });

        let result = registry.register(renderer);
        assert!(matches!(result, Err(XbergError::Validation { .. })));
    }

    #[test]
    fn test_renderer_registry_builtin_markdown_renders() {
        let registry = RendererRegistry::new();
        let mut doc = InternalDocument::new("text/plain");

        let result = registry.render("markdown", &mut doc).unwrap();
        let _ = result;
    }

    #[test]
    fn test_renderer_registry_builtin_html_renders() {
        let registry = RendererRegistry::new();
        let mut doc = InternalDocument::new("text/plain");

        let result = registry.render("html", &mut doc).unwrap();
        let _ = result;
    }

    #[test]
    fn test_renderer_registry_builtin_djot_renders() {
        let registry = RendererRegistry::new();
        let mut doc = InternalDocument::new("text/plain");

        let result = registry.render("djot", &mut doc).unwrap();
        let _ = result;
    }

    #[test]
    fn test_renderer_registry_builtin_doctags_renders() {
        let registry = RendererRegistry::new();
        let mut doc = InternalDocument::new("text/plain");

        let result = registry.render("doctags", &mut doc).unwrap();
        assert_eq!(result, "<doctag></doctag>");
    }

    #[test]
    fn test_renderer_registry_builtin_plain_renders() {
        let registry = RendererRegistry::new();
        let mut doc = InternalDocument::new("text/plain");

        let result = registry.render("plain", &mut doc).unwrap();
        let _ = result;
    }

    #[cfg(feature = "office")]
    #[test]
    fn test_renderer_registry_builtin_docx_finishes_into_a_base64_package() {
        let registry = RendererRegistry::new();
        let rendered = registry
            .render("docx", &mut InternalDocument::new("text/plain"))
            .unwrap();
        let finished = registry.finish("docx", rendered).unwrap();

        use base64::Engine as _;
        let package = base64::engine::general_purpose::STANDARD.decode(&finished).unwrap();
        assert!(package.starts_with(b"PK\x03\x04"), "not a zip archive");
        assert!(holds_encoded_package(Some("docx"), &finished));
    }

    #[test]
    fn test_renderer_registry_finish_leaves_text_formats_unchanged() {
        let registry = RendererRegistry::new();
        assert_eq!(registry.finish("markdown", "# Title".to_string()).unwrap(), "# Title");
        assert_eq!(registry.finish("unregistered", "text".to_string()).unwrap(), "text");
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn test_renderer_registry_builtin_pdf_finishes_into_a_base64_document() {
        let registry = RendererRegistry::new();
        let rendered = registry
            .render("pdf", &mut InternalDocument::new("text/plain"))
            .unwrap();
        let finished = registry.finish("pdf", rendered).unwrap();

        use base64::Engine as _;
        let document = base64::engine::general_purpose::STANDARD.decode(&finished).unwrap();
        assert!(document.starts_with(b"%PDF-"), "not a PDF file");
        assert!(holds_encoded_package(Some("pdf"), &finished));
    }

    #[test]
    fn test_text_that_only_claims_the_docx_format_is_not_an_encoded_package() {
        assert!(!holds_encoded_package(Some("docx"), "Jane Doe signed off."));
        assert!(!holds_encoded_package(Some("markdown"), "UEsDBBQAAAAIAAAAIQ"));
    }

    #[test]
    fn test_text_that_only_claims_the_pdf_format_is_not_an_encoded_package() {
        assert!(!holds_encoded_package(Some("pdf"), "Jane Doe signed off."));
        assert!(!holds_encoded_package(Some("pdf"), "UEsDBBQAAAAIAAAAIQ"));
        assert!(!holds_encoded_package(Some("docx"), "JVBERi0xLjcKJcK1wrY"));
        assert!(holds_encoded_package(Some("pdf"), "JVBERi0xLjcKJcK1wrY"));
    }
    #[test]
    fn foreign_renderer_replacement_cannot_claim_builtin_markdown_kind() {
        let mut registry = RendererRegistry::new();
        assert!(registry.renders_markdown("markdown"));
        let replacement = Arc::new(MockRenderer {
            format_name: "markdown".into(),
        });
        let error = registry.register(replacement.clone()).unwrap_err();
        assert!(
            matches!(
                &error,
                XbergError::Plugin { message, .. } if message == "Renderer 'markdown' is already registered"
            ),
            "{error}"
        );
        assert!(registry.replace(replacement).unwrap());
        assert!(!registry.renders_markdown("markdown"));
        assert_eq!(
            registry.render("markdown", &mut InternalDocument::new("test")).unwrap(),
            "mock-rendered-0-elements"
        );
    }

    #[test]
    fn a_renderer_that_fails_to_initialize_is_not_registered() {
        struct Broken;

        impl Plugin for Broken {
            fn name(&self) -> &str {
                "broken"
            }
            fn initialize(&self) -> Result<()> {
                Err(XbergError::Other("initialize failed".to_string()))
            }
        }

        impl InternalRenderer for Broken {
            fn render(&self, _doc: &InternalDocument) -> Result<String> {
                Ok(String::new())
            }
        }

        let mut registry = RendererRegistry::new_empty();

        let error = registry.register(Arc::new(Broken)).unwrap_err();

        assert_eq!(
            error.to_string(),
            XbergError::Other("initialize failed".to_string()).to_string()
        );
        assert_eq!(registry.list(), Vec::<String>::new());
    }

    /// A name no renderer has reports no capabilities, which the pipeline reads as plain defaults.
    #[test]
    fn capabilities_of_an_unregistered_renderer_is_none() {
        let registry = RendererRegistry::new();
        assert_eq!(registry.capabilities("not-registered"), None);
    }

    /// Markdown, HTML, DOCX, PDF and plain output count as keeping picture words whatever the
    /// image element renders as. Every other built-in renderer declares what its output does
    /// keep of a paragraph and of a picture with OCR text.
    #[test]
    fn built_in_renderers_declare_the_text_their_output_keeps() {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

        let mut doc = InternalDocument::new("test");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "paragraphword", 0));
        doc.push_element(InternalElement::text(ElementKind::Image { image_index: 0 }, "", 0));
        doc.images = vec![crate::types::ExtractedImage {
            ocr_result: Some(Box::new(crate::types::ExtractedDocument {
                content: "pictureword".to_string(),
                ..Default::default()
            })),
            ..Default::default()
        }];
        let registry = RendererRegistry::new();
        let names = registry.list();
        assert!(names.iter().any(|name| name == "dot"), "{names:?}");

        for name in names {
            let keeps = registry.capabilities(&name).expect("a listed renderer is registered");
            if matches!(name.as_str(), "markdown" | "html" | "docx" | "pdf" | "plain") {
                assert_eq!(keeps, RendererCapabilities::default(), "{name}");
                continue;
            }
            let rendered = registry.render(&name, &mut doc).expect("a built-in renderer renders");

            assert_eq!(
                keeps.paragraph_text,
                rendered.contains("paragraphword"),
                "{name}: {rendered:?}"
            );
            assert_eq!(
                keeps.picture_text,
                rendered.contains("pictureword"),
                "{name}: {rendered:?}"
            );
            assert!(!keeps.page_content, "{name}");
        }
    }

    /// The capability answers come from the renderers, and stay the same for a built-in that
    /// `clear` removed.
    #[test]
    fn built_in_renderers_declare_how_their_output_is_written() {
        let mut registry = RendererRegistry::new();
        let names = |registry: &RendererRegistry, question: fn(&RendererRegistry, &str) -> bool| {
            BUILTIN_RENDERER_NAMES
                .iter()
                .copied()
                .filter(|name| question(registry, name))
                .collect::<Vec<_>>()
        };
        let mut markdown = vec!["markdown"];
        #[allow(unused_mut)]
        let mut from_markdown: Vec<&str> = Vec::new();
        #[cfg(feature = "office")]
        from_markdown.push("docx");
        #[cfg(feature = "pdf")]
        from_markdown.push("pdf");
        markdown.extend(&from_markdown);
        let mut structure = vec!["markdown", "html", "djot", "doctags"];
        structure.extend(&from_markdown);

        for cleared in [false, true] {
            if cleared {
                registry.clear().unwrap();
            }
            assert_eq!(names(&registry, RendererRegistry::renders_html), ["html"]);
            assert_eq!(names(&registry, RendererRegistry::renders_markdown), markdown);
            assert_eq!(names(&registry, RendererRegistry::renders_from_markdown), from_markdown);
            assert_eq!(names(&registry, RendererRegistry::renders_structure), structure);
        }
        assert!(!registry.renders_structure("not-registered"));
    }

    #[test]
    fn a_replacement_of_a_structure_writing_built_in_still_needs_structure() {
        let mut registry = RendererRegistry::new();
        for name in ["markdown", "html", "djot", "doctags", "json", "plain", "new-name"] {
            registry
                .register(Arc::new(MockRenderer {
                    format_name: name.to_string(),
                }))
                .unwrap();
        }

        for name in ["markdown", "html", "djot", "doctags"] {
            assert!(registry.renders_structure(name), "{name}");
        }
        for name in ["json", "plain", "new-name"] {
            assert!(!registry.renders_structure(name), "{name}");
        }
    }

    /// The renderer borrows the document for the call and hands it back.
    #[test]
    fn a_public_renderer_leaves_the_document_as_it_was() {
        use crate::types::internal::{ElementKind, InternalElement};

        struct Echo;
        impl Plugin for Echo {
            fn name(&self) -> &str {
                "echo"
            }
        }
        impl Renderer for Echo {
            fn render_result(&self, result: &crate::types::ExtractedDocument) -> Result<String> {
                Ok(result.content.clone())
            }
        }
        let mut registry = RendererRegistry::new_empty();
        registry.register(Arc::new(Echo)).unwrap();
        let mut doc = InternalDocument::new("test");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "kept", 0));

        assert_eq!(registry.render("echo", &mut doc).unwrap(), "kept");
        assert_eq!(doc.source_format, "test");
        assert_eq!(doc.elements.len(), 1);
    }
}
