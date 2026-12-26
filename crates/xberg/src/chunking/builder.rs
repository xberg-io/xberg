//! Chunk construction and building logic.
//!
//! This module handles the construction of individual chunks from text segments,
//! including overlap calculation, offset tracking, and metadata assembly.

use crate::chunking::text_splitter::{Characters, ChunkCapacity, ChunkConfig};
use crate::error::{Result, XbergError};
use crate::plugins::set::PluginSet;
use crate::types::{Chunk, ChunkMetadata, HeadingContext, PageBoundary, ProcessingWarning};
use std::borrow::Cow;

use super::boundaries::PageIndex;
use super::classifier::classify_chunk;
use super::config::{ChunkSizing, ChunkingConfig};

#[cfg(feature = "chunking-tokenizers")]
use crate::chunking::text_splitter::ChunkSizer;
#[cfg(feature = "chunking-tokenizers")]
use crate::plugins::TokenizerBackend;
#[cfg(feature = "chunking-tokenizers")]
use std::sync::Arc;

/// Adapts a registered [`crate::plugins::TokenizerBackend`] to the splitter's
/// [`ChunkSizer`] interface: chunk size is the backend's token count.
///
/// A backend reporting zero tokens for non-empty text is not trusted: a zero
/// count would make every span appear to fit any budget and silently produce
/// oversized chunks. Host-language bridges surface backend exceptions as a
/// zero count, so this is also the failure mode of a backend that starts
/// erroring mid-run. The sizer falls back to the character count — tokens
/// don't exceed characters for practical tokenizers, so the budget degrades
/// to the conservative `max_size` semantics instead of an unbounded
/// chunk — logs the substitution and records it for [`tokenizer_failure_since`].
#[cfg(feature = "chunking-tokenizers")]
pub(crate) struct TokenizerBackendSizer(pub(crate) Arc<dyn TokenizerBackend>);

#[cfg(feature = "chunking-tokenizers")]
impl TokenizerBackendSizer {
    /// The backend's token count, or `None` when it reported zero for text that has tokens.
    ///
    /// Whitespace-only spans are exempt from being recorded as a failure: a word-based
    /// backend correctly counts none there.
    fn try_size(&self, chunk: &str) -> Option<usize> {
        let count = self.0.count_tokens(chunk);
        if count != 0 || chunk.trim().is_empty() {
            return Some(count);
        }
        tracing::warn!(
            backend = self.0.name(),
            chunk_len = chunk.len(),
            "Tokenizer backend reported zero tokens for non-empty text; using character count instead"
        );
        TOKENIZER_FAILURES.with_borrow_mut(|(failures, backend)| {
            *failures += 1;
            self.0.name().clone_into(backend);
        });
        None
    }
}

#[cfg(feature = "chunking-tokenizers")]
impl ChunkSizer for TokenizerBackendSizer {
    fn size(&self, chunk: &str) -> usize {
        match self.try_size(chunk) {
            Some(0) if !chunk.is_empty() => chunk.chars().count(),
            Some(count) => count,
            None => chunk.chars().count(),
        }
    }

    /// A prefix the backend counts as nothing is sized by its characters, which says nothing
    /// about a longer text that the backend does count.
    fn prefix_can_reject(&self, prefix: &str) -> bool {
        self.0.count_tokens(prefix) != 0
    }
}

#[cfg(feature = "chunking-tokenizers")]
thread_local! {
    /// Failures counted on this thread, and the backend behind the latest one. Chunking runs
    /// synchronously on the caller's thread, so a mark taken before a run sees only that run's.
    static TOKENIZER_FAILURES: std::cell::RefCell<(u64, String)> = const { std::cell::RefCell::new((0, String::new())) };
}

/// A point to compare later tokenizer backend failures against.
pub(crate) fn tokenizer_failure_mark() -> u64 {
    #[cfg(feature = "chunking-tokenizers")]
    {
        TOKENIZER_FAILURES.with_borrow(|(failures, _)| *failures)
    }
    #[cfg(not(feature = "chunking-tokenizers"))]
    0
}

/// The name of the tokenizer backend that failed on this thread since `mark`, if one did.
pub(crate) fn tokenizer_failure_since(mark: u64) -> Option<String> {
    #[cfg(feature = "chunking-tokenizers")]
    {
        TOKENIZER_FAILURES.with_borrow(|(failures, backend)| (*failures != mark).then(|| backend.clone()))
    }
    #[cfg(not(feature = "chunking-tokenizers"))]
    {
        let _ = mark;
        None
    }
}

/// Add a `chunking` warning if a tokenizer backend failed since `mark`.
///
/// The warning is added once: the pipeline chunks twice when post-processors read the chunks.
pub(crate) fn report_tokenizer_failure(warnings: &mut Vec<ProcessingWarning>, mark: u64) {
    let Some(backend) = tokenizer_failure_since(mark) else {
        return;
    };
    // A degraded result must not be cached: a healed backend has to re-chunk it. ~keep
    crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
    let warning = ProcessingWarning {
        source: Cow::Borrowed("chunking"),
        message: Cow::Owned(format!(
            "tokenizer backend '{backend}' reported zero tokens for non-empty text; \
             the document was sized by characters, and token_count is unset on its chunks"
        )),
    };
    if !warnings
        .iter()
        .any(|known| known.source == warning.source && known.message == warning.message)
    {
        warnings.push(warning);
    }
}

/// A function that counts "tokens" in a text span, per whatever tokenizer
/// [`resolve_token_counter`] resolved from a [`crate::core::config::ChunkSizing`].
/// `None` means the tokenizer failed on that span, so there is no token count to report.
pub(crate) type TokenCounter = Box<dyn Fn(&str) -> Option<usize>>;

/// Resolve a token-counting function for `sizing`, if it specifies a tokenizer.
///
/// Returns `None` for [`crate::core::config::ChunkSizing::Characters`] — character-based
/// sizing has no meaningful "token count" to report — or when the `chunking-tokenizers`
/// feature is not compiled in. When `sizing` is
/// [`crate::core::config::ChunkSizing::Tokenizer`], resolves a registered
/// [`TokenizerBackend`] by name first, falling back to a HuggingFace tokenizer id (see
/// [`super::tokenizer_cache::get_or_init_tokenizer`]). A resolution failure (unknown
/// model, no network) is logged and treated as "no counter available" rather than
/// aborting the caller's chunking run — `token_count` simply stays `None` for that run,
/// matching the existing best-effort semantics of `ChunkMetadata`'s other optional fields.
#[cfg_attr(not(feature = "chunking-tokenizers"), allow(unused_variables))]
pub(crate) fn resolve_token_counter(
    plugins: &PluginSet,
    sizing: &crate::core::config::ChunkSizing,
) -> Option<TokenCounter> {
    match sizing {
        crate::core::config::ChunkSizing::Characters => None,
        #[cfg(feature = "chunking-tokenizers")]
        crate::core::config::ChunkSizing::Tokenizer { model, .. } => resolve_tokenizer_counter(plugins, model),
    }
}

#[cfg(feature = "chunking-tokenizers")]
fn resolve_tokenizer_counter(plugins: &PluginSet, model: &str) -> Option<TokenCounter> {
    if let Some(backend) = plugins.tokenizer().read().lookup(model) {
        return Some(Box::new(move |text: &str| {
            TokenizerBackendSizer(backend.clone()).try_size(text)
        }));
    }

    match super::tokenizer_cache::get_or_init_tokenizer(model) {
        Ok(tokenizer) => Some(Box::new(move |text: &str| Some(tokenizer.size(text)))),
        Err(e) => {
            tracing::warn!(
                model,
                error = %e,
                "Failed to resolve tokenizer for chunk token_count; leaving token_count unset"
            );
            None
        }
    }
}

/// The size of a text span in the unit `max_size` and `overlap` are given in.
pub(crate) type ChunkMeasure = Box<dyn Fn(&str) -> usize>;

/// Resolve the size function for `config.sizing`: characters, or a tokenizer's token count.
///
/// A tokenizer that cannot be loaded is an error. A registered backend that fails is recorded
/// for [`tokenizer_failure_since`] and measured in characters.
#[cfg_attr(not(feature = "chunking-tokenizers"), allow(unused_variables))]
pub(crate) fn chunk_measure(plugins: &PluginSet, config: &ChunkingConfig) -> Result<ChunkMeasure> {
    match &config.sizing {
        ChunkSizing::Characters => Ok(Box::new(|text: &str| text.chars().count())),
        #[cfg(feature = "chunking-tokenizers")]
        ChunkSizing::Tokenizer { model, .. } => {
            let registered = plugins.tokenizer().read().lookup(model);
            if let Some(backend) = registered {
                let sizer = TokenizerBackendSizer(backend);
                return Ok(Box::new(move |text: &str| sizer.size(text)));
            }
            let tokenizer = load_sizing_tokenizer(model)?;
            Ok(Box::new(move |text: &str| tokenizer.size(text)))
        }
    }
}

/// Load the HuggingFace tokenizer named by `ChunkSizing::Tokenizer`, for a name no backend is
/// registered under.
#[cfg(feature = "chunking-tokenizers")]
pub(crate) fn load_sizing_tokenizer(model: &str) -> Result<Arc<tokenizers::Tokenizer>> {
    super::tokenizer_cache::get_or_init_tokenizer(model).map_err(|e| match e {
        XbergError::Validation { message, source } => XbergError::Validation {
            message: format!(
                "{message}. No tokenizer backend is registered under '{model}' either; \
                 use a HuggingFace model id, or register your own tokenizer with \
                 register_tokenizer_backend."
            ),
            source,
        },
        other => other,
    })
}

/// Derive `heading_path` from a `HeadingContext`.
///
/// Returns the heading texts in outermost-first order (h1 → h2 → … → deepest).
/// Returns an empty `Vec` when `heading_context` is `None`.
///
/// # Example
///
/// ```rust,ignore
/// use xberg::types::{HeadingContext, HeadingLevel};
/// let ctx = HeadingContext {
///     headings: vec![
///         HeadingLevel { level: 1, text: "Guide".to_string() },
///         HeadingLevel { level: 2, text: "Setup".to_string() },
///     ],
/// };
/// let path = heading_path_from_context(&Some(ctx));
/// assert_eq!(path, vec!["Guide", "Setup"]);
/// ```
pub(crate) fn heading_path_from_context(heading_context: &Option<HeadingContext>) -> Vec<String> {
    match heading_context {
        Some(ctx) => ctx.headings.iter().map(|h| h.text.clone()).collect(),
        None => Vec::new(),
    }
}

/// Default chunk size used when a zero value is passed (mirrors `default_chunk_size()`).
const DEFAULT_CHUNK_SIZE: usize = 1000;

/// Build a ChunkConfig from chunking parameters.
///
/// # Arguments
///
/// * `max_size` - Maximum characters per chunk. A value of `0` is clamped to
///   [`DEFAULT_CHUNK_SIZE`] (1000) to prevent panics from downstream `text-splitter`
///   which requires a non-zero capacity.
/// * `overlap` - Character overlap between consecutive chunks
/// * `trim` - Whether to trim whitespace from boundaries
///
/// # Returns
///
/// A configured ChunkConfig ready for use with text splitters.
///
/// # Errors
///
/// Returns `XbergError::Validation` if configuration is invalid.
pub(crate) fn build_chunk_config(max_size: usize, overlap: usize, trim: bool) -> Result<ChunkConfig<Characters>> {
    let effective_max = if max_size == 0 {
        tracing::warn!(
            clamped_to = DEFAULT_CHUNK_SIZE,
            "chunk max_size is 0; clamping to default to avoid panic"
        );
        DEFAULT_CHUNK_SIZE
    } else {
        max_size
    };
    ChunkConfig::new(ChunkCapacity::new(effective_max))
        .with_overlap(overlap)
        .map(|config| config.with_trim(trim))
        .map_err(|e| XbergError::validation(format!("Invalid chunking configuration: {}", e)))
}

/// A chunk with its content and source range, and every other field empty.
pub(crate) fn new_chunk(content: String, byte_start: usize, byte_end: usize) -> Chunk {
    Chunk {
        content,
        chunk_type: Default::default(),
        embedding: None,
        sparse_embedding: None,
        late_interaction: None,
        metadata: ChunkMetadata {
            byte_start,
            byte_end,
            token_count: None,
            chunk_index: 0,
            total_chunks: 0,
            first_page: None,
            last_page: None,
            heading_context: None,
            heading_path: Vec::new(),
            image_indices: Vec::new(),
            node_ids: Vec::new(),
            page_spans: Vec::new(),
            classifications: Vec::new(),
        },
    }
}

/// Set `chunk_index` and `total_chunks` from each chunk's position in `chunks`.
pub(crate) fn number_chunks(chunks: &mut [Chunk]) {
    let total_chunks = chunks.len();
    for (index, chunk) in chunks.iter_mut().enumerate() {
        chunk.metadata.chunk_index = index;
        chunk.metadata.total_chunks = total_chunks;
    }
}

/// Build chunks from text segments with optional page boundary tracking.
///
/// This function takes a collection of text segments (produced by a text splitter)
/// and constructs Chunk objects with proper metadata, including:
/// - Byte offsets derived from the chunk's position in the source text
/// - Chunk indices and total count
/// - Page boundary information (if provided)
///
/// # Arguments
///
/// * `source_text` - The original text that the chunks were split from. Chunk
///   slices must borrow from this text (as `text-splitter` guarantees).
/// * `text_chunks` - Iterator of text segments to convert into chunks
/// * `page_boundaries` - Optional page boundary markers for mapping chunks to pages
///
/// # Returns
///
/// A vector of Chunk objects with complete metadata.
///
/// # Errors
///
/// Returns an error if page boundary calculation fails.
pub(crate) fn build_chunks<'a, I>(
    source_text: &'a str,
    text_chunks: I,
    page_boundaries: Option<&[PageBoundary]>,
) -> Result<Vec<Chunk>>
where
    I: IntoIterator<Item = &'a str>,
{
    let chunks_vec: Vec<&str> = text_chunks.into_iter().collect();
    let page_index = match page_boundaries {
        Some(boundaries) if !chunks_vec.is_empty() => Some(PageIndex::new(boundaries)?),
        _ => None,
    };
    let source_start = source_text.as_ptr() as usize;
    let mut chunks = Vec::with_capacity(chunks_vec.len());

    for chunk_text in chunks_vec {
        let byte_start = chunk_text.as_ptr() as usize - source_start;
        let byte_end = byte_start + chunk_text.len();

        let mut chunk = new_chunk(chunk_text.to_string(), byte_start, byte_end);
        chunk.chunk_type = classify_chunk(chunk_text, None);
        if let Some(pages) = &page_index {
            (chunk.metadata.first_page, chunk.metadata.last_page) = pages.range(byte_start, byte_end);
            chunk.metadata.page_spans = pages.spans(byte_start, byte_end);
        }
        chunks.push(chunk);
    }
    number_chunks(&mut chunks);

    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{HeadingContext, HeadingLevel};

    #[test]
    fn heading_path_from_context_none_returns_empty() {
        let path = heading_path_from_context(&None);
        assert!(path.is_empty(), "None heading_context must produce empty path");
    }

    #[test]
    fn heading_path_from_context_single_heading() {
        let ctx = Some(HeadingContext {
            headings: vec![HeadingLevel {
                level: 1,
                text: "Introduction".to_string(),
            }],
        });
        let path = heading_path_from_context(&ctx);
        assert_eq!(path, vec!["Introduction"]);
    }

    #[test]
    fn heading_path_from_context_nested_headings_outermost_first() {
        let ctx = Some(HeadingContext {
            headings: vec![
                HeadingLevel {
                    level: 1,
                    text: "Guide".to_string(),
                },
                HeadingLevel {
                    level: 2,
                    text: "Setup".to_string(),
                },
                HeadingLevel {
                    level: 3,
                    text: "Prerequisites".to_string(),
                },
            ],
        });
        let path = heading_path_from_context(&ctx);
        assert_eq!(path, vec!["Guide", "Setup", "Prerequisites"]);
        assert_eq!(path[0], "Guide");
        assert_eq!(path[2], "Prerequisites");
    }

    #[test]
    fn heading_path_from_context_empty_headings_vec() {
        let ctx = Some(HeadingContext { headings: vec![] });
        let path = heading_path_from_context(&ctx);
        assert!(path.is_empty());
    }

    #[test]
    fn test_build_chunk_config_valid() {
        let result = build_chunk_config(100, 10, true);
        assert!(result.is_ok());
    }

    #[test]
    fn test_build_chunk_config_zero_clamps_to_default() {
        let result = build_chunk_config(0, 0, true);
        assert!(result.is_ok(), "zero max_size must be clamped, not panic");
    }

    #[test]
    fn test_build_chunk_config_invalid_overlap() {
        let result = build_chunk_config(10, 20, true);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, XbergError::Validation { .. }));
    }

    #[test]
    fn test_build_chunks_empty() {
        let source = "";
        let text_chunks: Vec<&str> = vec![];
        let result = build_chunks(source, text_chunks, None).unwrap();
        assert_eq!(result.len(), 0);
    }

    #[test]
    fn test_build_chunks_single() {
        let source = "Single chunk";
        let result = build_chunks(source, vec![source], None).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].content, "Single chunk");
        assert_eq!(result[0].metadata.chunk_index, 0);
        assert_eq!(result[0].metadata.total_chunks, 1);
        assert_eq!(result[0].metadata.byte_start, 0);
        assert_eq!(result[0].metadata.byte_end, 12);
    }

    #[test]
    fn test_build_chunks_with_page_boundaries() {
        let source = "First chunkSecond chunk";
        let text_chunks = vec![&source[0..11], &source[11..23]];
        let boundaries = vec![
            PageBoundary {
                byte_start: 0,
                byte_end: 11,
                page_number: 1,
            },
            PageBoundary {
                byte_start: 11,
                byte_end: 23,
                page_number: 2,
            },
        ];

        let result = build_chunks(source, text_chunks, Some(&boundaries)).unwrap();

        assert_eq!(result.len(), 2);
        assert_eq!(result[0].metadata.first_page, Some(1));
        assert_eq!(result[1].metadata.first_page, Some(2));
    }

    #[test]
    fn test_build_chunks_offset_from_source() {
        let source = "AAAAABBBBBCCCCC";
        let text_chunks = vec![&source[0..5], &source[3..8], &source[6..11]];
        let result = build_chunks(source, text_chunks, None).unwrap();

        assert_eq!(result.len(), 3);

        assert_eq!(result[0].metadata.byte_start, 0);
        assert_eq!(result[0].metadata.byte_end, 5);

        assert_eq!(result[1].metadata.byte_start, 3);
        assert_eq!(result[1].metadata.byte_end, 8);

        assert_eq!(result[2].metadata.byte_start, 6);
        assert_eq!(result[2].metadata.byte_end, 11);
    }

    #[test]
    fn test_build_chunks_no_overlap() {
        let source = "AAAAABBBBBCCCCC";
        let text_chunks = vec![&source[0..5], &source[5..10], &source[10..15]];
        let result = build_chunks(source, text_chunks, None).unwrap();

        assert_eq!(result.len(), 3);

        assert_eq!(result[0].metadata.byte_start, 0);
        assert_eq!(result[0].metadata.byte_end, 5);

        assert_eq!(result[1].metadata.byte_start, 5);
        assert_eq!(result[1].metadata.byte_end, 10);

        assert_eq!(result[2].metadata.byte_start, 10);
        assert_eq!(result[2].metadata.byte_end, 15);
    }

    #[cfg(feature = "chunking-tokenizers")]
    mod tokenizer_backend {
        use super::*;
        use crate::chunking::text_splitter::TextSplitter;

        struct WordTokenizer;
        impl crate::plugins::Plugin for WordTokenizer {
            fn name(&self) -> &str {
                "builder-word-tokenizer"
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> Result<()> {
                Ok(())
            }
        }
        impl TokenizerBackend for WordTokenizer {
            fn count_tokens(&self, text: &str) -> usize {
                text.split_whitespace().count()
            }
        }

        #[test]
        fn tokenizer_backend_counting_nothing_in_whitespace_is_not_a_failure() {
            let sizer = TokenizerBackendSizer(Arc::new(WordTokenizer));
            let mark = tokenizer_failure_mark();

            assert_eq!(sizer.try_size(" \n\n "), Some(0));
            assert_eq!(sizer.size(" \n\n "), 4, "the splitter keeps the character fallback");
            assert_eq!(tokenizer_failure_since(mark), None);
        }

        #[test]
        fn leading_whitespace_prefix_does_not_reject_a_fitting_section() {
            let text = "\n".to_owned() + &" ".repeat(600) + "\nword\n\nend";
            let config = ChunkConfig::new(64)
                .with_sizer(TokenizerBackendSizer(Arc::new(WordTokenizer)))
                .with_trim(false);

            let chunks = TextSplitter::new(config).chunks(&text).collect::<Vec<_>>();

            assert_eq!(chunks, [text.as_str()]);
        }
    }
}
