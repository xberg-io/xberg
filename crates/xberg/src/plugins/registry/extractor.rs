//! Document extractor registry implementation.

use super::named::{self, NamedRegistry};
use crate::core::config::{ExtractInput, ExtractionConfig};
use crate::plugins::extractor::BuiltinExtractor;
use crate::plugins::{DocumentExtractor, InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use crate::{Result, XbergError};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

/// Registered document extractor plus optional native pipeline capability.
#[derive(Clone)]
pub(crate) struct RegisteredDocumentExtractor {
    extractor: Arc<dyn DocumentExtractor>,
    internal: Option<Arc<dyn InternalDocumentExtractor>>,
    layout_pages_capability: Option<Arc<dyn crate::core::layout_pages::LayoutPagesExtractor>>,
    layout_page_selection: Option<crate::core::layout_pages::LayoutPageSelection>,
}

impl RegisteredDocumentExtractor {
    pub(crate) fn public(extractor: Arc<dyn DocumentExtractor>) -> Self {
        Self {
            extractor,
            internal: None,
            layout_pages_capability: None,
            layout_page_selection: None,
        }
    }

    fn internal<T>(extractor: Arc<T>) -> Self
    where
        T: InternalDocumentExtractor + 'static,
    {
        Self {
            extractor: extractor.clone(),
            internal: Some(extractor),
            layout_pages_capability: None,
            layout_page_selection: None,
        }
    }

    pub(crate) fn with_layout_pages(mut self, pages: &crate::core::layout_pages::LayoutPageSelection) -> Result<Self> {
        if self.layout_pages_capability.is_none() {
            return Err(XbergError::validation(format!(
                "selected extractor {:?} does not support explicit layout-page selection",
                self.plugin().name()
            )));
        }
        self.layout_page_selection = Some(pages.clone());
        Ok(self)
    }

    pub(crate) fn extractor(&self) -> Arc<dyn DocumentExtractor> {
        Arc::clone(&self.extractor)
    }

    pub(crate) fn plugin(&self) -> &dyn DocumentExtractor {
        self.extractor.as_ref()
    }

    pub(crate) fn is_builtin(&self) -> bool {
        self.internal.is_some()
    }

    /// The checks every built-in result passes. A cancelled extraction reports as cancelled, even
    /// when the parser swallowed or rewrapped the error its budget raised, and a finished document
    /// is held to the table cell limit.
    fn settle(&self, config: &ExtractionConfig, result: Result<InternalDocument>) -> Result<InternalDocument> {
        if !self.is_builtin() {
            return result;
        }
        crate::cancellation::check_cancelled(config.runtime.cancel_token.as_ref())?;
        let document = result?;
        if self.enforces_table_cell_limit() {
            let limits = config.security_limits.clone().unwrap_or_default();
            crate::extractors::security::enforce_table_cell_limit(&document, &limits)?;
        }
        Ok(document)
    }

    async fn extract_shared_inner(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        if self.layout_page_selection.is_some() {
            // Explicit layout-page dispatch takes a borrowed slice.
            return self.extract_content_inner(&content, mime_type, config).await;
        }
        if let Some(internal) = &self.internal {
            #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if let Some(runtime) = offload_runtime(internal.as_ref(), content.len()) {
                return extract_shared_on_blocking_pool(runtime, internal, content, mime_type, config).await;
            }
            return internal.extract_shared(content, mime_type, config).await;
        }
        let result = self
            .extractor
            .extract(ExtractInput::from_bytes(content, mime_type.to_string(), None), config)
            .await?;
        Ok(result.into())
    }

    async fn extract_content_inner(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        if let Some(pages) = &self.layout_page_selection {
            let capability = self.layout_pages_capability.as_ref().ok_or_else(|| {
                XbergError::validation("selected extractor lacks explicit layout-page support".to_string())
            })?;
            return capability
                .extract_with_layout_pages(content, mime_type, config, pages)
                .await;
        }
        if let Some(internal) = &self.internal {
            #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if let Some(runtime) = offload_runtime(internal.as_ref(), content.len()) {
                let content = crate::core::io::owned_or_copy(None, content);
                return extract_shared_on_blocking_pool(runtime, internal, content, mime_type, config).await;
            }
            return internal.extract_content(content, mime_type, config).await;
        }

        let result = self
            .extractor
            .extract(
                ExtractInput::from_bytes(content.to_vec(), mime_type.to_string(), None),
                config,
            )
            .await?;
        Ok(result.into())
    }

    async fn extract_path_inner(
        &self,
        path: &Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        if let Some(internal) = &self.internal {
            #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if let Some(runtime) = offload_runtime(internal.as_ref(), file_len(path)) {
                let (internal, path) = (Arc::clone(internal), path.to_path_buf());
                let (mime_type, owned) = (mime_type.to_owned(), config.clone());
                let extraction = async move { internal.extract_path(&path, &mime_type, &owned).await };
                return on_blocking_pool(runtime, config, extraction).await;
            }
            return internal.extract_path(path, mime_type, config).await;
        }

        let mut input = ExtractInput::from_uri(path.to_string_lossy().into_owned());
        input.mime_type = Some(mime_type.to_string());
        let result = self.extractor.extract(input, config).await?;
        Ok(result.into())
    }
}

/// The runtime to offload to, for a CPU-bound extractor with an input worth a thread hop.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn offload_runtime(internal: &dyn InternalDocumentExtractor, input_len: usize) -> Option<tokio::runtime::Handle> {
    if !internal.is_cpu_bound() || input_len < crate::core::runtime::OFFLOAD_MIN_TEXT_BYTES {
        return None;
    }
    crate::core::runtime::current_global_runtime()
}

/// An unreadable path counts as empty, so the extractor itself reports the error.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn file_len(path: &Path) -> usize {
    std::fs::metadata(path).map_or(0, |metadata| usize::try_from(metadata.len()).unwrap_or(usize::MAX))
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn extract_shared_on_blocking_pool(
    runtime: tokio::runtime::Handle,
    internal: &Arc<dyn InternalDocumentExtractor>,
    content: bytes::Bytes,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let internal = Arc::clone(internal);
    let (mime_type, owned) = (mime_type.to_owned(), config.clone());
    let extraction = async move { internal.extract_shared(content, &mime_type, &owned).await };
    on_blocking_pool(runtime, config, extraction).await
}

/// Drive `extraction` on the blocking pool under the caller's task-local state.
///
/// A blocking thread inherits none of it. Without the document slot, an embedded document that
/// the extractor extracts would wait for a second permit while its parent holds the first.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn on_blocking_pool<F>(
    runtime: tokio::runtime::Handle,
    config: &ExtractionConfig,
    extraction: F,
) -> Result<InternalDocument>
where
    F: std::future::Future<Output = Result<InternalDocument>> + Send + 'static,
{
    let extraction = crate::core::extractor::cacheability::inherit(extraction);
    let extraction = crate::core::extractor::inherit_slot(extraction);
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let extraction = crate::engine::seams::inherit_progress(extraction);
    let handle = runtime.clone();
    crate::core::runtime::run_blocking(&runtime, config.runtime.cancel_token.as_ref(), move |_| {
        handle.block_on(extraction)
    })
    .await
}

impl Plugin for RegisteredDocumentExtractor {
    fn name(&self) -> &str {
        self.plugin().name()
    }

    fn version(&self) -> String {
        self.plugin().version()
    }

    fn initialize(&self) -> Result<()> {
        self.plugin().initialize()
    }

    fn shutdown(&self) -> Result<()> {
        self.plugin().shutdown()
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl InternalDocumentExtractor for RegisteredDocumentExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let result = self.extract_content_inner(content, mime_type, config).await;
        self.settle(config, result)
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let result = self.extract_shared_inner(content, mime_type, config).await;
        self.settle(config, result)
    }

    async fn extract_path(&self, path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let result = self.extract_path_inner(path, mime_type, config).await;
        self.settle(config, result)
    }

    fn supported_mime_types(&self) -> &[&str] {
        self.plugin().supported_mime_types()
    }

    fn priority(&self) -> i32 {
        self.plugin().priority()
    }

    fn can_handle(&self, path: &Path, mime_type: &str) -> bool {
        self.plugin().can_handle(path, mime_type)
    }

    fn is_cpu_bound(&self) -> bool {
        self.internal.as_ref().is_some_and(|internal| internal.is_cpu_bound())
    }

    fn enforces_table_cell_limit(&self) -> bool {
        self.internal
            .as_ref()
            .is_some_and(|internal| internal.enforces_table_cell_limit())
    }

    fn builtin_kind(&self) -> BuiltinExtractor {
        self.internal
            .as_ref()
            .map_or(BuiltinExtractor::Other, |internal| internal.builtin_kind())
    }
}

#[cfg_attr(alef, alef(skip))]
/// Registry for document extractor plugins.
///
/// Manages extractors with MIME type and priority-based selection.
///
/// # Thread Safety
///
/// The registry is thread-safe and can be accessed concurrently from multiple threads.
pub struct DocumentExtractorRegistry {
    extractors: HashMap<String, BTreeMap<i32, RegisteredDocumentExtractor>>,
    name_index: HashMap<String, Vec<(String, i32)>>,
    /// Counts the changes a caller made: a public extractor added, or any extractor removed.
    generation: u64,
}

/// The key a MIME type is registered and looked up under: the canonical type of a known type or
/// alias, and any other string (a custom type, a `type/*` wildcard) as given.
fn registry_key(mime_type: &str) -> &str {
    crate::core::mime::canonical_mime_type(mime_type).unwrap_or(mime_type)
}

/// The distinct registry keys of the declared MIME types, in declaration order.
fn registry_keys(declared: &[&str]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for key in declared.iter().map(|mime_type| registry_key(mime_type)) {
        if !keys.iter().any(|known| known == key) {
            keys.push(key.to_string());
        }
    }
    keys
}

impl DocumentExtractorRegistry {
    /// Create a new empty extractor registry.
    pub fn new() -> Self {
        Self {
            extractors: HashMap::new(),
            name_index: HashMap::new(),
            generation: 0,
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether an extractor registered through the public API can be selected.
    pub(crate) fn has_custom(&self) -> bool {
        self.extractors
            .values()
            .flat_map(BTreeMap::values)
            .any(|entry| !entry.is_builtin())
    }

    /// Register a document extractor.
    ///
    /// The extractor is registered for all MIME types it supports.
    ///
    /// # Arguments
    ///
    /// * `extractor` - The extractor to register
    ///
    /// # Returns
    ///
    /// - `Ok(())` if registration succeeded
    /// - `Err(...)` if an extractor with the same name is already registered, or if the name is
    ///   invalid or initialization failed. [`replace`](Self::replace) swaps a registered
    ///   extractor.
    pub fn register(&mut self, extractor: Arc<dyn DocumentExtractor>) -> Result<()> {
        named::register(self, RegisteredDocumentExtractor::public(extractor))
    }

    /// Register `extractor`, then shut down any extractor it displaces under its name.
    ///
    /// Returns `true` when an extractor was replaced and `false` when the name was free.
    ///
    /// # Errors
    ///
    /// If the name is invalid or `initialize()` fails, the registry is unchanged. An error from
    /// the displaced extractor's `shutdown()` is returned with the new one already registered.
    pub fn replace(&mut self, extractor: Arc<dyn DocumentExtractor>) -> Result<bool> {
        named::replace(self, RegisteredDocumentExtractor::public(extractor))
    }

    /// Register a native extractor with access to the internal pipeline representation.
    #[cfg(test)]
    pub(crate) fn register_internal<T>(&mut self, extractor: Arc<T>) -> Result<()>
    where
        T: InternalDocumentExtractor + 'static,
    {
        named::register(self, RegisteredDocumentExtractor::internal(extractor))
    }

    /// Seed a built-in extractor without displacing one the caller registered.
    pub(crate) fn register_internal_if_absent<T>(&mut self, extractor: Arc<T>) -> Result<()>
    where
        T: InternalDocumentExtractor + 'static,
    {
        self.register_builtin_entry(RegisteredDocumentExtractor::internal(extractor))
    }

    #[cfg(all(test, feature = "pdf", feature = "layout-detection"))]
    pub(crate) fn register_internal_with_layout_pages<T>(&mut self, extractor: Arc<T>) -> Result<()>
    where
        T: InternalDocumentExtractor + crate::core::layout_pages::LayoutPagesExtractor + 'static,
    {
        let mut entry = RegisteredDocumentExtractor::internal(Arc::clone(&extractor));
        entry.layout_pages_capability = Some(extractor);
        named::register(self, entry)
    }

    /// [`register_internal_if_absent`](Self::register_internal_if_absent) for an extractor
    /// that supports explicit layout-page selection.
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    pub(crate) fn register_internal_with_layout_pages_if_absent<T>(&mut self, extractor: Arc<T>) -> Result<()>
    where
        T: InternalDocumentExtractor + crate::core::layout_pages::LayoutPagesExtractor + 'static,
    {
        let mut entry = RegisteredDocumentExtractor::internal(Arc::clone(&extractor));
        entry.layout_pages_capability = Some(extractor);
        self.register_builtin_entry(entry)
    }

    /// Seed `entry` unless its name is taken. A (MIME type, priority) slot held by a public
    /// extractor is left to it.
    fn register_builtin_entry(&mut self, entry: RegisteredDocumentExtractor) -> Result<()> {
        let extractor = entry.extractor();
        let name = extractor.name().to_string();
        if self.name_index.contains_key(&name) {
            return Ok(());
        }
        let priority = extractor.priority();
        let mut mime_types = registry_keys(extractor.supported_mime_types());
        let declared = mime_types.len();
        mime_types.retain(|mime_type| !self.is_held_by_public(mime_type, priority));
        if declared > 0 && mime_types.is_empty() {
            return Ok(());
        }

        super::validate_plugin_name(&name)?;

        if let Err(e) = extractor.initialize() {
            tracing::error!(
                "Failed to initialize document extractor '{}': {}. \
                 Extraction for MIME types {:?} will be unavailable.",
                name,
                e,
                mime_types
            );
            return Err(e);
        }

        self.insert_slots(entry, mime_types);
        Ok(())
    }

    /// Claim the (MIME type, priority) slot of `entry` for each of `mime_types`.
    fn insert_slots(&mut self, entry: RegisteredDocumentExtractor, mime_types: Vec<String>) {
        let extractor = entry.extractor();
        let name = extractor.name().to_string();
        let priority = extractor.priority();
        let mut index_entries = Vec::new();

        for mime_type in &mime_types {
            let priority_map = self.extractors.entry(mime_type.clone()).or_default();
            if let Some(displaced) = priority_map.insert(priority, entry.clone()) {
                let displaced_name = displaced.plugin().name().to_string();
                if displaced_name != name {
                    tracing::warn!(
                        "Document extractor '{}' claims MIME type '{}' at priority {}, the same \
                         (MIME type, priority) slot already held by extractor '{}'. Only one extractor \
                         can occupy a given slot; '{}' now shadows '{}' for this MIME type. Register at \
                         a distinct priority to keep both reachable.",
                        name,
                        mime_type,
                        priority,
                        displaced_name,
                        name,
                        displaced_name
                    );
                    self.remove_shadowed_slot(&displaced_name, mime_type, priority);
                }
            }
            index_entries.push((mime_type.clone(), priority));
        }

        self.name_index.insert(name.clone(), index_entries);
        tracing::debug!(
            "Registered document extractor '{}' with priority {} for MIME types: {:?}",
            name,
            priority,
            mime_types
        );
    }

    fn is_held_by_public(&self, mime_type: &str, priority: i32) -> bool {
        let holder = self.extractors.get(mime_type).and_then(|slots| slots.get(&priority));
        holder.is_some_and(|entry| !entry.is_builtin())
    }

    fn remove_shadowed_slot(&mut self, name: &str, mime_type: &str, priority: i32) {
        // ~keep A displaced slot must leave the name index so later removal only visits slots still owned (#216).
        let Some(entries) = self.name_index.get_mut(name) else {
            return;
        };
        entries.retain(|(mime, value)| !(mime == mime_type && *value == priority));
        if entries.is_empty() {
            self.name_index.remove(name);
        }
    }

    /// Get the highest priority extractor for a MIME type.
    ///
    /// # Arguments
    ///
    /// * `mime_type` - MIME type to look up
    ///
    /// # Returns
    ///
    /// The highest priority extractor, or an error if none found.
    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self),
        fields(
            { crate::telemetry::conventions::DOCUMENT_MIME_TYPE } = %mime_type,
            { crate::telemetry::conventions::REGISTRY_FOUND } = tracing::field::Empty,
        )
    ))]
    pub fn get(&self, mime_type: &str) -> Result<Arc<dyn DocumentExtractor>> {
        Ok(self.get_registered(mime_type)?.extractor())
    }

    pub(crate) fn get_registered(&self, mime_type: &str) -> Result<RegisteredDocumentExtractor> {
        let key = registry_key(mime_type);
        if let Some(priority_map) = self.extractors.get(key)
            && let Some((_priority, entry)) = priority_map.iter().next_back()
        {
            #[cfg(feature = "otel")]
            tracing::Span::current().record(crate::telemetry::conventions::REGISTRY_FOUND, true);
            return Ok(entry.clone());
        }

        let mut best_match: Option<(i32, RegisteredDocumentExtractor)> = None;

        for (registered_mime, priority_map) in &self.extractors {
            if !registered_mime.ends_with("/*") {
                continue;
            }
            let prefix = &registered_mime[..registered_mime.len() - 1];
            if !key.starts_with(prefix) {
                continue;
            }
            let Some((_priority, entry)) = priority_map.iter().next_back() else {
                continue;
            };
            let priority = entry.extractor.priority();
            if best_match
                .as_ref()
                .is_none_or(|(current_priority, _)| priority > *current_priority)
            {
                best_match = Some((priority, entry.clone()));
            }
        }

        if let Some((_priority, entry)) = best_match {
            #[cfg(feature = "otel")]
            tracing::Span::current().record(crate::telemetry::conventions::REGISTRY_FOUND, true);
            return Ok(entry);
        }

        #[cfg(feature = "otel")]
        tracing::Span::current().record(crate::telemetry::conventions::REGISTRY_FOUND, false);
        Err(XbergError::UnsupportedFormat(mime_type.to_string()))
    }

    /// Ordered extractor fallback candidates for `(path, mime_type)` (#217).
    ///
    /// Mirrors `get_registered`'s "exact MIME match wins over `type/*` wildcard"
    /// rule, but instead of returning only the single highest-priority match,
    /// returns every match in priority order (highest first) so a caller can
    /// fall back to the next one when the first fails. Unlike `get_registered`,
    /// this also consults [`DocumentExtractor::can_handle`]: an extractor that
    /// declares a MIME type but declines this specific file is excluded from
    /// the candidate list entirely, rather than being selected and left to fail.
    pub(crate) fn get_candidates(&self, path: &Path, mime_type: &str) -> Vec<RegisteredDocumentExtractor> {
        let mime_type = registry_key(mime_type);
        self.candidates_matching(mime_type, |entry| entry.plugin().can_handle(path, mime_type))
    }

    /// [`Self::get_candidates`] for an input with no path, which `can_handle` cannot be asked about.
    pub(crate) fn get_candidates_for_mime(&self, mime_type: &str) -> Vec<RegisteredDocumentExtractor> {
        self.candidates_matching(registry_key(mime_type), |_| true)
    }

    /// The accepted entries for a registry key, highest priority first. Wildcard entries are
    /// consulted only when no exact entry is accepted.
    fn candidates_matching(
        &self,
        key: &str,
        accepts: impl Fn(&RegisteredDocumentExtractor) -> bool,
    ) -> Vec<RegisteredDocumentExtractor> {
        let mut exact: Vec<RegisteredDocumentExtractor> = Vec::new();
        if let Some(priority_map) = self.extractors.get(key) {
            for entry in priority_map.values().rev() {
                if accepts(entry) {
                    exact.push(entry.clone());
                }
            }
        }
        if !exact.is_empty() {
            return exact;
        }

        let mut wildcard: Vec<(i32, RegisteredDocumentExtractor)> = Vec::new();
        for (registered_mime, priority_map) in &self.extractors {
            if !registered_mime.ends_with("/*") {
                continue;
            }
            let prefix = &registered_mime[..registered_mime.len() - 1];
            if !key.starts_with(prefix) {
                continue;
            }
            for entry in priority_map.values().rev() {
                if accepts(entry) {
                    wildcard.push((entry.plugin().priority(), entry.clone()));
                }
            }
        }
        wildcard.sort_by_key(|(priority, _)| std::cmp::Reverse(*priority));
        wildcard.into_iter().map(|(_, entry)| entry).collect()
    }

    #[cfg(test)]
    pub(crate) fn entries(&self) -> Vec<RegisteredDocumentExtractor> {
        self.list()
            .iter()
            .filter_map(|name| NamedRegistry::entry(self, name).cloned())
            .collect()
    }

    /// List all registered extractors.
    pub fn list(&self) -> Vec<String> {
        self.name_index.keys().cloned().collect()
    }

    /// Remove an extractor from the registry.
    pub fn remove(&mut self, name: &str) -> Result<()> {
        named::remove(self, name)
    }

    /// Remove every extractor and shut each one down, returning the first error.
    pub fn shutdown_all(&mut self) -> Result<()> {
        named::shutdown_all(self)
    }

    /// Drain the registry. Alias for `shutdown_all` used by alef trait-bridge codegen.
    pub fn clear(&mut self) -> Result<()> {
        self.shutdown_all()
    }
}

impl NamedRegistry for DocumentExtractorRegistry {
    type Entry = RegisteredDocumentExtractor;

    const KIND: &'static str = "Document extractor";

    fn entry_name(entry: &Self::Entry) -> String {
        entry.plugin().name().to_string()
    }

    fn initialize_entry(entry: &Self::Entry) -> Result<()> {
        entry.plugin().initialize()
    }

    fn shutdown_entry(entry: &Self::Entry) -> Result<()> {
        entry.plugin().shutdown()
    }

    fn same_instance(left: &Self::Entry, right: &Self::Entry) -> bool {
        std::ptr::addr_eq(Arc::as_ptr(&left.extractor), Arc::as_ptr(&right.extractor))
    }

    fn entry(&self, name: &str) -> Option<&Self::Entry> {
        let (mime_type, priority) = self.name_index.get(name)?.first()?;
        self.extractors.get(mime_type)?.get(priority)
    }

    fn contains_name(&self, name: &str) -> bool {
        self.name_index.contains_key(name)
    }

    fn insert_entry(&mut self, entry: Self::Entry) {
        // Built-ins are seeded during an extraction, so they do not count. ~keep
        if !entry.is_builtin() {
            self.generation = self.generation.wrapping_add(1);
        }
        let mime_types = registry_keys(entry.extractor.supported_mime_types());
        self.insert_slots(entry, mime_types);
    }

    fn take_entry(&mut self, name: &str) -> Option<Self::Entry> {
        let mut taken = None;
        for (mime_type, priority) in self.name_index.remove(name)? {
            if let Some(priority_map) = self.extractors.get_mut(&mime_type) {
                let removed = priority_map.remove(&priority);
                taken = taken.or(removed);
                if priority_map.is_empty() {
                    self.extractors.remove(&mime_type);
                }
            }
        }
        self.generation = self.generation.wrapping_add(1);
        taken
    }

    fn entry_names(&self) -> Vec<String> {
        self.list()
    }
}

impl Default for DocumentExtractorRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
