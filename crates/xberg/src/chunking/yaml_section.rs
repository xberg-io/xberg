//! Structured data section-aware chunking (YAML and JSON).
//!
//! Splits YAML and JSON documents by nested keys, creating one chunk per
//! leaf section. Each chunk includes the full key path for context, making it
//! possible for RAG systems to index configuration files at the section level
//! rather than as a single monolithic document.
//!
//! Both formats are parsed into a value tree (`yaml_serde` for YAML,
//! `serde_json` for JSON) and walked with BFS to avoid stack overflow on
//! deeply nested untrusted input (see RUSTSEC-2024-0012).

use crate::plugins::set::PluginSet;
use std::collections::VecDeque;

use crate::error::Result;
use crate::types::{Chunk, PageBoundary};

use super::boundaries::PageIndex;
use super::builder::{TokenCounter, new_chunk, number_chunks};
use super::config::{ChunkingConfig, ChunkingResult};
use super::section_spans::{Span, json_member_spans, yaml_member_spans};

/// Split YAML or JSON text into per-section chunks.
///
/// Detects JSON (starts with `{` or `[`) and parses with `serde_json`.
/// Otherwise parses with `yaml_serde`. Both are walked with BFS.
///
/// Falls back to plain text chunking if the input cannot be parsed
/// or has no extractable mapping keys.
pub(crate) fn chunk_yaml_by_sections(
    plugins: &PluginSet,
    text: &str,
    config: &ChunkingConfig,
    page_boundaries: Option<&[PageBoundary]>,
) -> Result<ChunkingResult> {
    if text.is_empty() {
        return Ok(ChunkingResult {
            chunks: vec![],
            chunk_count: 0,
        });
    }

    let trimmed = text.trim();
    let is_json = trimmed.starts_with('{') || trimmed.starts_with('[');
    let mut sections = if is_json {
        flatten_json(text)?
    } else {
        flatten_yaml(text)?
    };

    if sections.is_empty() {
        return fallback_to_text(plugins, text, config, page_boundaries);
    }

    assign_source_spans(text, is_json, &mut sections);

    build_chunks_from_sections(plugins, text, &sections, config, page_boundaries)
}

/// Locate each section in the source text, falling back to its nearest located ancestor.
///
/// Sections the scanners cannot place keep a `0..0` range.
fn assign_source_spans(text: &str, is_json: bool, sections: &mut [Section]) {
    let spans = if is_json {
        json_member_spans(text)
    } else {
        let prefixes: Vec<&[String]> = sections
            .iter()
            .flat_map(|section| (1..=section.path.len()).map(|len| &section.path[..len]))
            .collect();
        yaml_member_spans(text, prefixes)
    };
    for section in sections {
        let located: Option<Span> = (1..=section.path.len())
            .rev()
            .find_map(|len| spans.get(&section.path[..len].join(" > ")).copied());
        if let Some((start, end)) = located {
            section.byte_start = start;
            section.byte_end = end;
        }
    }
}

/// Parse JSON and flatten into leaf sections via BFS.
///
/// Uses serde_json for strict JSON parsing, then converts to yaml_serde::Value
/// so both paths share the same BFS walker.
fn flatten_json(text: &str) -> Result<Vec<Section>> {
    let json_val: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return Ok(Vec::new()),
    };
    if !json_val.is_object() {
        return Ok(Vec::new());
    }
    let yaml_str = serde_json::to_string(&json_val).unwrap_or_default();
    let yaml_val: yaml_serde::Value = match yaml_serde::from_str(&yaml_str) {
        Ok(v) => v,
        Err(_) => return Ok(Vec::new()),
    };
    let mapping = match yaml_val.as_mapping() {
        Some(m) => m,
        None => return Ok(Vec::new()),
    };
    Ok(flatten_mapping(mapping))
}

/// Parse YAML and flatten into leaf sections via BFS.
fn flatten_yaml(text: &str) -> Result<Vec<Section>> {
    let parsed: yaml_serde::Value = match yaml_serde::from_str(text) {
        Ok(v) => v,
        Err(_) => return Ok(Vec::new()),
    };
    let mapping = match parsed.as_mapping() {
        Some(m) => m,
        None => return Ok(Vec::new()),
    };
    Ok(flatten_mapping(mapping))
}

/// Sections of a document mapping.
///
/// A root key that is not a scalar has no key path, so the document yields no sections and is
/// chunked as text.
fn flatten_mapping(mapping: &yaml_serde::Mapping) -> Vec<Section> {
    let roots: Option<Vec<(String, yaml_serde::Value)>> = mapping
        .iter()
        .map(|(key, value)| Some((scalar_key(key)?, value.clone())))
        .collect();
    roots.map_or_else(Vec::new, |roots| flatten_value_tree(roots.into_iter()))
}

/// The key path segment of a scalar key.
fn scalar_key(key: &yaml_serde::Value) -> Option<String> {
    use yaml_serde::Value;
    match key {
        Value::Tagged(tagged) => scalar_key(&tagged.value),
        Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null => Some(format_yaml_value(key)),
        Value::Sequence(_) | Value::Mapping(_) => None,
    }
}

/// BFS walk of a key-value tree, collecting leaf sections.
///
/// Uses a VecDeque work queue instead of recursion to avoid stack overflow
/// on deeply nested input (RUSTSEC-2024-0012).
///
/// A node is a leaf if it is not a mapping/object, is an empty one, or has a key that is not a
/// scalar.
fn flatten_value_tree(roots: impl Iterator<Item = (String, yaml_serde::Value)>) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut queue: VecDeque<(Vec<String>, yaml_serde::Value)> = VecDeque::new();

    for (key, val) in roots {
        queue.push_back((vec![key], val));
    }

    while let Some((path, value)) = queue.pop_front() {
        match value {
            yaml_serde::Value::Mapping(map) if !map.is_empty() && map.keys().all(|key| scalar_key(key).is_some()) => {
                for (key, child) in map {
                    let mut child_path = path.clone();
                    child_path.extend(scalar_key(&key));
                    queue.push_back((child_path, child));
                }
            }
            other => {
                sections.push(Section {
                    key: path.join(" > "),
                    path,
                    value: format_yaml_value(&other),
                    byte_start: 0,
                    byte_end: 0,
                });
            }
        }
    }

    sections
}

/// Format a YAML value as a readable string for chunk content.
fn format_yaml_value(value: &yaml_serde::Value) -> String {
    match value {
        yaml_serde::Value::String(s) => s.clone(),
        yaml_serde::Value::Null => "null".to_string(),
        yaml_serde::Value::Bool(b) => b.to_string(),
        yaml_serde::Value::Number(n) => n.to_string(),
        other => yaml_serde::to_string(other).unwrap_or_default().trim().to_string(),
    }
}

/// Fall back to the plain text chunker.
fn fallback_to_text(
    plugins: &PluginSet,
    text: &str,
    config: &ChunkingConfig,
    page_boundaries: Option<&[PageBoundary]>,
) -> Result<ChunkingResult> {
    let fallback_config = ChunkingConfig {
        chunker_type: super::config::ChunkerType::Text,
        ..config.clone()
    };
    super::core::chunk_text_lenient(plugins, text, &fallback_config, page_boundaries)
}

/// Per-chunk page data derived from `page_boundaries`.
struct SectionPageData {
    first_page: Option<u32>,
    last_page: Option<u32>,
    page_spans: Vec<crate::types::PageSpan>,
}

/// Compute the page data for a source range from the pages it overlaps.
///
/// A section the scanners could not place has an empty range at offset 0 and resolves to the
/// page containing that offset.
fn section_page_data(byte_start: usize, byte_end: usize, pages: Option<&PageIndex<'_>>) -> SectionPageData {
    let Some(pages) = pages else {
        return SectionPageData {
            first_page: None,
            last_page: None,
            page_spans: Vec::new(),
        };
    };
    let end = byte_end.max(byte_start + 1);
    let (first_page, last_page) = pages.range(byte_start, end);
    SectionPageData {
        first_page,
        last_page,
        page_spans: pages.spans(byte_start, end),
    }
}

/// Build the chunk of a section, or of one of its sub-chunks.
fn section_chunk(
    content: String,
    (byte_start, byte_end): Span,
    pages: Option<&PageIndex<'_>>,
    token_counter: Option<&TokenCounter>,
) -> Chunk {
    let page_data = section_page_data(byte_start, byte_end, pages);
    let token_count = token_counter.and_then(|counter| counter(&content));
    let mut chunk = new_chunk(content, byte_start, byte_end);
    chunk.metadata.token_count = token_count;
    chunk.metadata.first_page = page_data.first_page;
    chunk.metadata.last_page = page_data.last_page;
    chunk.metadata.page_spans = page_data.page_spans;
    chunk
}

/// Source bytes the sub-chunk searches of one document may read, as a multiple of its length.
const SCAN_BUDGET_PER_SOURCE_BYTE: usize = 32;

/// Sub-chunks of one section that may be searched for and not found before its search stops.
const MAX_MISSES_PER_SECTION: usize = 16;

/// The sub-chunks of one section's source range, found again in the source text.
///
/// Values are re-serialised, so a sub-chunk is not always a slice of the source. One that is gets
/// its exact range; any other keeps the section's.
///
/// A failed search reads the rest of the section, so the number of failures per section is capped.
/// Several sections can share one source range, so the bytes read are also capped per document.
/// Past either cap every sub-chunk keeps the section's range.
struct SourceCursor<'a> {
    source: &'a str,
    section: Span,
    from: usize,
    overlapping: bool,
    misses: usize,
}

impl<'a> SourceCursor<'a> {
    fn new(source: &'a str, section: Span, overlapping: bool) -> Self {
        Self {
            source,
            section,
            from: section.0,
            overlapping,
            misses: 0,
        }
    }

    fn locate(&mut self, sub_chunk: &str, scan_budget: &mut usize) -> Span {
        if self.misses >= MAX_MISSES_PER_SECTION || *scan_budget == 0 {
            return self.section;
        }
        let Some(rest) = self.source.get(self.from..self.section.1) else {
            return self.section;
        };
        let found = rest.find(sub_chunk);
        let read = found.map_or(rest.len(), |offset| offset + sub_chunk.len());
        *scan_budget = scan_budget.saturating_sub(read);
        let Some(offset) = found else {
            self.misses += 1;
            return self.section;
        };
        let start = self.from + offset;
        let end = start + sub_chunk.len();
        // Without overlap the next sub-chunk starts after this one; with it, anywhere past its start.
        self.from = if self.overlapping {
            start + sub_chunk.chars().next().map_or(0, char::len_utf8)
        } else {
            end
        };
        (start, end)
    }
}

/// Shared logic: convert Sections into Chunks, handling oversized splitting.
fn build_chunks_from_sections(
    plugins: &PluginSet,
    text: &str,
    sections: &[Section],
    config: &ChunkingConfig,
    page_boundaries: Option<&[PageBoundary]>,
) -> Result<ChunkingResult> {
    let mut chunks: Vec<Chunk> = Vec::new();
    let token_counter = super::builder::resolve_token_counter(plugins, &config.sizing);
    let measure = super::builder::chunk_measure(plugins, config)?;
    let page_index = page_boundaries
        .filter(|b| !b.is_empty())
        .map(PageIndex::new)
        .transpose()?;
    let mut scan_budget = text.len().saturating_mul(SCAN_BUDGET_PER_SOURCE_BYTE);

    for section in sections {
        let prefix = format!("# {}\n\n", section.key);
        let value = section.value.trim();
        let content = format!("{prefix}{value}");

        if config.max_size == 0 || measure(&content) <= config.max_size {
            let range = (section.byte_start, section.byte_end);
            chunks.push(section_chunk(
                content,
                range,
                page_index.as_ref(),
                token_counter.as_ref(),
            ));
            continue;
        }

        let budget = config.max_size.saturating_sub(measure(&prefix)).max(1);
        let sub_config = ChunkingConfig {
            chunker_type: super::config::ChunkerType::Text,
            max_size: budget,
            overlap: config.overlap.min(budget - 1),
            ..config.clone()
        };
        let (sub_chunks, _) = super::core::split_text_by_sizing(plugins, value, &sub_config)?;
        let mut cursor = SourceCursor::new(text, (section.byte_start, section.byte_end), sub_config.overlap > 0);
        for sub_chunk in sub_chunks {
            let range = cursor.locate(sub_chunk, &mut scan_budget);
            let content = format!("{prefix}{sub_chunk}");
            chunks.push(section_chunk(
                content,
                range,
                page_index.as_ref(),
                token_counter.as_ref(),
            ));
        }
    }

    number_chunks(&mut chunks);

    Ok(ChunkingResult {
        chunk_count: chunks.len(),
        chunks,
    })
}

struct Section {
    key: String,
    /// Key segments from the document root to this section.
    path: Vec<String>,
    value: String,
    byte_start: usize,
    byte_end: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunking::config::ChunkerType;

    /// The YAML chunker with the default plugins.
    fn chunk_yaml_by_sections(
        text: &str,
        config: &ChunkingConfig,
        page_boundaries: Option<&[PageBoundary]>,
    ) -> Result<ChunkingResult> {
        let plugins = crate::plugins::set::default_plugin_set();
        super::chunk_yaml_by_sections(plugins, text, config, page_boundaries)
    }

    fn make_config() -> ChunkingConfig {
        ChunkingConfig {
            max_size: 10000,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Yaml,
            ..Default::default()
        }
    }

    #[test]
    fn test_simple_yaml() {
        let yaml = "server:\n  host: localhost\n  port: 8080\ndb:\n  name: mydb\n  user: admin";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 4);
        assert!(result.chunks[0].content.contains("# server > host"));
        assert!(result.chunks[0].content.contains("localhost"));
        assert!(result.chunks[1].content.contains("# server > port"));
        assert!(result.chunks[2].content.contains("# db > name"));
        assert!(result.chunks[2].content.contains("mydb"));
        assert!(result.chunks[3].content.contains("# db > user"));
    }

    #[test]
    fn test_nested_yaml() {
        let yaml = "app:\n  name: test\n  config:\n    debug: true\n    log_level: info";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 3);
        assert!(result.chunks[0].content.contains("# app > name"));
        assert!(result.chunks[0].content.contains("test"));
        assert!(result.chunks[1].content.contains("# app > config > debug"));
        assert!(result.chunks[1].content.contains("true"));
        assert!(result.chunks[2].content.contains("# app > config > log_level"));
        assert!(result.chunks[2].content.contains("info"));
    }

    #[test]
    fn test_inline_values() {
        let yaml = "name: myapp\nversion: 1.0\ndescription: A test app";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 3);
        assert!(result.chunks[0].content.contains("# name"));
        assert!(result.chunks[0].content.contains("myapp"));
    }

    #[test]
    fn should_keep_the_entries_under_keys_that_are_not_strings() {
        let yaml = "openapi:\n  responses:\n    200:\n      description: OK\n    404:\n      description: Missing\n  \
                    true: enabled\nname: api\n8080: http";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        let contents: Vec<&str> = result.chunks.iter().map(|chunk| chunk.content.as_str()).collect();
        assert_eq!(
            contents,
            [
                "# name\n\napi",
                "# 8080\n\nhttp",
                "# openapi > true\n\nenabled",
                "# openapi > responses > 200 > description\n\nOK",
                "# openapi > responses > 404 > description\n\nMissing",
            ]
        );
    }

    #[test]
    fn should_name_a_tagged_key_by_its_value() {
        let result = chunk_yaml_by_sections("!label name: api", &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 1);
        assert_eq!(result.chunks[0].content, "# name\n\napi");
    }

    #[test]
    fn should_keep_the_entries_under_keys_that_are_not_scalars() {
        let nested = chunk_yaml_by_sections("a:\n  ? [x, y]\n  : pair\nb: 1", &make_config(), None).unwrap();
        assert_eq!(nested.chunk_count, 2);
        assert!(nested.chunks[0].content.starts_with("# a\n\n"));
        assert!(nested.chunks[0].content.contains("pair"));

        let root = chunk_yaml_by_sections("? [x, y]\n: pair\nb: 1", &make_config(), None).unwrap();
        assert_eq!(root.chunk_count, 1);
        assert_eq!(root.chunks[0].content, "? [x, y]\n: pair\nb: 1");
    }

    #[test]
    fn test_empty_yaml() {
        let result = chunk_yaml_by_sections("", &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 0);
    }

    #[test]
    fn test_comments_and_blanks() {
        let yaml = "# Top comment\n\nserver:\n  port: 8080\n\n# Another comment\nclient:\n  timeout: 30";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
    }

    #[test]
    fn test_chunk_indices() {
        let yaml = "a: 1\nb: 2\nc: 3";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        for (i, chunk) in result.chunks.iter().enumerate() {
            assert_eq!(chunk.metadata.chunk_index, i);
            assert_eq!(chunk.metadata.total_chunks, 3);
        }
    }

    #[test]
    fn test_produces_chunks_for_flat_yaml() {
        let yaml = "first: value\nsecond: value";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks[0].content.contains("# first"));
        assert!(result.chunks[1].content.contains("# second"));
    }

    #[test]
    fn test_single_scalar() {
        let yaml = "a: 1";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 1);
        assert!(result.chunks[0].content.contains("# a"));
    }

    #[test]
    fn test_array_values() {
        let yaml = "items:\n  - one\n  - two\n  - three\nother: stuff";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks[0].content.contains("- one"));
    }

    #[test]
    fn test_no_top_level_keys_falls_back() {
        let yaml = "  indented: value\n  another: value";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert!(result.chunk_count >= 1);
    }

    #[test]
    fn test_unicode_keys() {
        let yaml = "\u{540d}\u{524d}: test\n\u{8a2d}\u{5b9a}:\n  key: value";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
    }

    #[test]
    fn test_multiline_string_values() {
        let yaml = "description: |\n  This is a\n  multiline string\nother: value";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks[0].content.contains("multiline string"));
    }

    #[test]
    fn test_colon_in_value() {
        let yaml = "url: http://example.com:8080\nname: test";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks[0].content.contains("# url"));
    }

    #[test]
    fn test_windows_line_endings() {
        let yaml = "a: 1\r\nb: 2\r\nc: 3";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 3);
        assert!(result.chunks[0].content.contains("# a"));
        assert!(result.chunks[1].content.contains("# b"));
        assert!(result.chunks[2].content.contains("# c"));
    }

    #[test]
    fn test_oversized_section_split() {
        let long_text = "word ".repeat(500);
        let yaml = format!("description: |\n  {}\nother: ok", long_text.trim());
        let config = ChunkingConfig {
            max_size: 100,
            ..make_config()
        };
        let result = chunk_yaml_by_sections(&yaml, &config, None).unwrap();
        assert!(result.chunk_count > 2);
    }

    #[test]
    fn oversized_block_scalar_sub_chunks_report_their_own_source_ranges() {
        let words: Vec<String> = (0..500).map(|i| format!("w{i}")).collect();
        let yaml = format!("description: |\n  {}\nother: ok", words.join(" "));
        let config = ChunkingConfig {
            max_size: 100,
            ..make_config()
        };

        let page_break = yaml.find("w250 ").unwrap();
        let boundaries = [
            PageBoundary {
                byte_start: 0,
                byte_end: page_break,
                page_number: 1,
            },
            PageBoundary {
                byte_start: page_break,
                byte_end: yaml.len(),
                page_number: 2,
            },
        ];

        let result = chunk_yaml_by_sections(&yaml, &config, Some(&boundaries)).unwrap();

        let description: Vec<_> = result
            .chunks
            .iter()
            .filter(|c| c.content.starts_with("# description\n\n"))
            .collect();
        assert!(description.len() > 2);
        let pages = |chunk: &Chunk| (chunk.metadata.first_page, chunk.metadata.last_page);
        assert_eq!(pages(description[0]), (Some(1), Some(1)));
        assert_eq!(pages(description[description.len() - 1]), (Some(2), Some(2)));
        for pair in description.windows(2) {
            assert!(pair[0].metadata.byte_start < pair[1].metadata.byte_start);
        }
        for chunk in &description {
            let body = &chunk.content["# description\n\n".len()..];
            assert_eq!(&yaml[chunk.metadata.byte_start..chunk.metadata.byte_end], body);
            assert!(chunk.content.chars().count() <= 100);
        }
    }

    #[test]
    fn source_cursor_keeps_the_section_range_after_too_many_misses() {
        let source = "key: target";
        let section = (0, source.len());
        let mut budget = usize::MAX;

        let mut within = SourceCursor::new(source, section, false);
        for _ in 1..MAX_MISSES_PER_SECTION {
            assert_eq!(within.locate("absent", &mut budget), section);
        }
        assert_eq!(within.locate("target", &mut budget), (5, 11));

        let mut past = SourceCursor::new(source, section, false);
        for _ in 0..MAX_MISSES_PER_SECTION {
            assert_eq!(past.locate("absent", &mut budget), section);
        }
        assert_eq!(past.locate("target", &mut budget), section);
    }

    #[test]
    fn source_cursor_keeps_the_section_range_once_the_scan_budget_is_spent() {
        let source = "key: target";
        let section = (0, source.len());
        let mut budget = source.len();

        let mut cursor = SourceCursor::new(source, section, false);
        assert_eq!(cursor.locate("absent", &mut budget), section);
        assert_eq!(budget, 0);
        assert_eq!(cursor.locate("target", &mut budget), section);
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn sections_are_sized_and_split_in_tokens() {
        use crate::plugins::{Plugin, TokenizerBackend};
        use std::sync::Arc;

        const NAME: &str = "chunking-yaml-section-budget-tokenizer";

        struct WordCountTokenizer;
        impl Plugin for WordCountTokenizer {
            fn name(&self) -> &str {
                NAME
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }
        impl TokenizerBackend for WordCountTokenizer {
            fn count_tokens(&self, text: &str) -> usize {
                text.split_whitespace().count()
            }
        }

        let plugins = crate::plugins::set::PluginSet::isolated();
        plugins
            .register_tokenizer_backend(Arc::new(WordCountTokenizer))
            .unwrap();
        let config = |max_size| ChunkingConfig {
            max_size,
            sizing: crate::core::config::ChunkSizing::Tokenizer {
                model: NAME.to_string(),
                cache_dir: None,
            },
            ..make_config()
        };

        // Far more than 6 characters, but exactly 6 words with the key prefix.
        let yaml = "title: alphabravo charliedelta echofoxtrot golfhotel";
        let result = super::chunk_yaml_by_sections(&plugins, yaml, &config(6), None).unwrap();
        assert_eq!(result.chunk_count, 1);
        assert_eq!(
            result.chunks[0].content,
            "# title\n\nalphabravo charliedelta echofoxtrot golfhotel"
        );

        let words: Vec<String> = (0..30).map(|i| format!("w{i}")).collect();
        let yaml = format!("k: {}", words.join(" "));
        let result = super::chunk_yaml_by_sections(&plugins, &yaml, &config(10), None).unwrap();
        assert!(result.chunk_count >= 4, "{}", result.chunk_count);
        let mut bodies = Vec::new();
        for chunk in &result.chunks {
            assert!(chunk.content.split_whitespace().count() <= 10, "{:?}", chunk.content);
            let body = chunk.content.strip_prefix("# k\n\n").expect("key prefix");
            bodies.extend(body.split_whitespace());
        }
        assert_eq!(bodies, words);
    }

    #[test]
    fn section_is_sized_in_characters_not_bytes() {
        let yaml = format!("k: {}", "\u{65e5}".repeat(20));
        let config = ChunkingConfig {
            max_size: 30,
            ..make_config()
        };

        let result = chunk_yaml_by_sections(&yaml, &config, None).unwrap();

        assert_eq!(result.chunk_count, 1);
        assert_eq!(result.chunks[0].content, format!("# k\n\n{}", "\u{65e5}".repeat(20)));
    }

    #[test]
    fn text_fallback_keeps_page_numbers() {
        let text = "- alpha\n- bravo\n";
        let boundaries = vec![
            PageBoundary {
                byte_start: 0,
                byte_end: 8,
                page_number: 1,
            },
            PageBoundary {
                byte_start: 8,
                byte_end: text.len(),
                page_number: 2,
            },
        ];
        let config = ChunkingConfig {
            max_size: 8,
            ..make_config()
        };

        let result = chunk_yaml_by_sections(text, &config, Some(&boundaries)).unwrap();

        let pages: Vec<_> = result.chunks.iter().map(|c| c.metadata.first_page).collect();
        assert_eq!(pages, [Some(1), Some(2)]);
    }

    #[test]
    fn test_document_separator() {
        let yaml = "---\nname: test\nversion: 1.0";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert!(result.chunk_count >= 1);
    }

    #[test]
    fn test_single_key() {
        let yaml = "only_key:\n  a: 1\n  b: 2";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks[0].content.contains("# only_key > a"));
        assert!(result.chunks[1].content.contains("# only_key > b"));
    }

    #[test]
    fn test_flow_style_value() {
        let yaml = "ports: [80, 443]\nname: test";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks.iter().any(|c| c.content.contains("# ports")));
        assert!(result.chunks.iter().any(|c| c.content.contains("# name")));
    }

    #[test]
    fn test_chunk_indices_after_split() {
        let yaml = "a: 1\nb: 2\nc: 3";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        for (i, chunk) in result.chunks.iter().enumerate() {
            assert_eq!(chunk.metadata.chunk_index, i);
            assert_eq!(chunk.metadata.total_chunks, result.chunk_count);
        }
    }

    #[test]
    fn test_anchor_alias() {
        let yaml = "defaults: &defaults\n  adapter: postgres\nproduction:\n  <<: *defaults\n  host: prod-db";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 3);
    }

    #[test]
    fn test_chunk_metadata_valid() {
        let yaml = "server:\n  host: localhost\n  port: 8080\ndb:\n  name: mydb";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        for chunk in &result.chunks {
            assert!(chunk.metadata.byte_start <= chunk.metadata.byte_end);
            assert!(!chunk.content.is_empty());
        }
    }

    #[test]
    fn test_max_size_zero_disables_splitting() {
        let long_text = "word ".repeat(500);
        let yaml = format!("big: |\n  {}\nsmall: ok", long_text.trim());
        let config = ChunkingConfig {
            max_size: 0,
            ..make_config()
        };
        let result = chunk_yaml_by_sections(&yaml, &config, None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks.iter().any(|c| c.content.contains("# big")));
        assert!(result.chunks.iter().any(|c| c.content.contains("# small")));
    }

    #[test]
    fn test_nested_yaml_creates_leaf_chunks() {
        let yaml = "database:\n  primary:\n    host: db1\n  replica:\n    host: db2";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks[0].content.contains("# database > primary > host"));
        assert!(result.chunks[0].content.contains("db1"));
        assert!(result.chunks[1].content.contains("# database > replica > host"));
        assert!(result.chunks[1].content.contains("db2"));
    }

    #[test]
    fn test_deeply_nested_4_levels() {
        let yaml = "a:\n  b:\n    c:\n      d: deep_value";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 1);
        assert!(result.chunks[0].content.contains("# a > b > c > d"));
        assert!(result.chunks[0].content.contains("deep_value"));
    }

    #[test]
    fn test_nested_with_sibling_reset() {
        let yaml = "parent1:\n  child_a: 1\n  child_b: 2\nparent2:\n  child_c: 3\n  child_d: 4";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 4);
        assert!(result.chunks[0].content.contains("# parent1 > child_a"));
        assert!(result.chunks[1].content.contains("# parent1 > child_b"));
        assert!(result.chunks[2].content.contains("# parent2 > child_c"));
        assert!(result.chunks[3].content.contains("# parent2 > child_d"));
        assert!(!result.chunks[2].content.contains("parent1"));
        assert!(!result.chunks[3].content.contains("parent1"));
    }

    #[test]
    fn test_json_object_by_keys() {
        let json = r#"{"server": "localhost", "port": 8080, "debug": true}"#;
        let result = chunk_yaml_by_sections(json, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 3);
        let all_content: String = result
            .chunks
            .iter()
            .map(|c| c.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all_content.contains("# debug"), "should contain debug key");
        assert!(all_content.contains("# port"), "should contain port key");
        assert!(all_content.contains("# server"), "should contain server key");
        assert!(all_content.contains("localhost"), "should contain localhost value");
    }

    #[test]
    fn test_json_nested_objects() {
        let json = r#"{"database": {"primary": {"host": "db1"}, "replica": {"host": "db2"}}}"#;
        let result = chunk_yaml_by_sections(json, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks[0].content.contains("# database > primary > host"));
        assert!(result.chunks[0].content.contains("db1"));
        assert!(result.chunks[1].content.contains("# database > replica > host"));
        assert!(result.chunks[1].content.contains("db2"));
    }

    #[test]
    fn test_json_array_root_fallback() {
        let json = r#"[1, 2, 3, 4, 5]"#;
        let result = chunk_yaml_by_sections(json, &make_config(), None).unwrap();
        assert!(result.chunk_count >= 1);
        assert!(!result.chunks[0].content.starts_with("# "));
    }

    #[test]
    fn test_json_minified() {
        let json = r#"{"a":1,"b":{"c":2,"d":3},"e":"hello"}"#;
        let result = chunk_yaml_by_sections(json, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 4);
        assert!(result.chunks[0].content.contains("# a"));
        assert!(result.chunks[1].content.contains("# e"));
        assert!(result.chunks[1].content.contains("hello"));
        assert!(result.chunks[2].content.contains("# b > c"));
        assert!(result.chunks[3].content.contains("# b > d"));
    }

    #[test]
    fn test_json_empty_object() {
        let json = r#"{}"#;
        let result = chunk_yaml_by_sections(json, &make_config(), None).unwrap();
        assert!(result.chunk_count <= 1);
    }

    #[test]
    fn test_json_deeply_nested() {
        let json = r#"{"a": {"b": {"c": {"d": {"e": "deep"}}}}}"#;
        let result = chunk_yaml_by_sections(json, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 1);
        assert!(result.chunks[0].content.contains("# a > b > c > d > e"));
        assert!(result.chunks[0].content.contains("deep"));
    }

    #[test]
    fn test_invalid_yaml_falls_back() {
        let yaml = ":\n  - :\n  invalid:: yaml::: [unterminated";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert!(result.chunk_count > 0);
    }

    #[test]
    fn test_malformed_json_falls_back() {
        let json = r#"{"key": "unterminated"#;
        let result = chunk_yaml_by_sections(json, &make_config(), None).unwrap();
        assert!(result.chunk_count > 0);
    }

    #[test]
    fn test_null_values_handled() {
        let yaml = "present: value\nmissing:\nempty: \"\"";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 3);
        assert!(result.chunks[0].content.contains("# present"));
        assert!(result.chunks[1].content.contains("# missing"));
        assert!(result.chunks[2].content.contains("# empty"));
    }

    #[test]
    fn test_yaml_scalar_root_falls_back() {
        let yaml = "just a plain string";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert!(result.chunk_count >= 1);
        assert!(!result.chunks[0].content.starts_with("# "));
    }

    #[test]
    fn test_yaml_list_root_falls_back() {
        let yaml = "- item1\n- item2\n- item3";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert!(result.chunk_count >= 1);
        assert!(!result.chunks[0].content.starts_with("# "));
    }

    #[test]
    fn test_json_null_value() {
        let json = r#"{"key": null, "other": "value"}"#;
        let result = chunk_yaml_by_sections(json, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks.iter().any(|c| c.content.contains("# key")));
        assert!(result.chunks.iter().any(|c| c.content.contains("# other")));
    }

    #[test]
    fn test_boolean_leaf_values() {
        let yaml = "debug: true\nverbose: false";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        assert_eq!(result.chunk_count, 2);
        assert!(result.chunks[0].content.contains("true"));
        assert!(result.chunks[1].content.contains("false"));
    }

    #[test]
    fn test_page_bounds_none_without_boundaries() {
        let yaml = "server:\n  host: localhost\n  port: 8080";
        let result = chunk_yaml_by_sections(yaml, &make_config(), None).unwrap();
        for chunk in &result.chunks {
            assert_eq!(chunk.metadata.first_page, None);
            assert_eq!(chunk.metadata.last_page, None);
        }
    }

    #[test]
    fn test_page_bounds_set_from_single_boundary() {
        let yaml = "server:\n  host: localhost\n  port: 8080";
        let boundaries = vec![PageBoundary {
            byte_start: 0,
            byte_end: yaml.len(),
            page_number: 3,
        }];
        let result = chunk_yaml_by_sections(yaml, &make_config(), Some(&boundaries)).unwrap();
        assert_eq!(result.chunk_count, 2);
        for chunk in &result.chunks {
            assert_eq!(chunk.metadata.first_page, Some(3), "first_page should be page 3");
            assert_eq!(chunk.metadata.last_page, Some(3), "last_page should be page 3");
        }
    }

    #[test]
    fn test_page_bounds_set_for_oversized_sub_chunks() {
        let long_text = "word ".repeat(500);
        let yaml = format!("description: |\n  {}\nother: ok", long_text.trim());
        let config = ChunkingConfig {
            max_size: 100,
            ..make_config()
        };
        let boundaries = vec![PageBoundary {
            byte_start: 0,
            byte_end: yaml.len(),
            page_number: 7,
        }];
        let result = chunk_yaml_by_sections(&yaml, &config, Some(&boundaries)).unwrap();
        assert!(result.chunk_count > 1);
        for chunk in &result.chunks {
            assert_eq!(chunk.metadata.first_page, Some(7));
            assert_eq!(chunk.metadata.last_page, Some(7));
        }
    }

    #[test]
    fn test_empty_boundaries_slice_leaves_pages_none() {
        let yaml = "a: 1\nb: 2";
        let boundaries: Vec<PageBoundary> = vec![];
        let result = chunk_yaml_by_sections(yaml, &make_config(), Some(&boundaries)).unwrap();
        for chunk in &result.chunks {
            assert_eq!(chunk.metadata.first_page, None);
            assert_eq!(chunk.metadata.last_page, None);
        }
    }

    /// Regression test for #255: the single-chunk-per-section path always set
    /// `token_count: None` even with `ChunkSizing::Tokenizer` configured.
    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn test_token_count_populated_for_single_chunk_section() {
        use crate::plugins::registry::test_support::TokenizerRegistryGuard;
        use crate::plugins::{Plugin, TokenizerBackend, register_tokenizer_backend};
        use std::sync::Arc;

        struct WordCountTokenizer;
        impl Plugin for WordCountTokenizer {
            fn name(&self) -> &str {
                "chunking-yaml-word-count-tokenizer"
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }
        impl TokenizerBackend for WordCountTokenizer {
            fn count_tokens(&self, text: &str) -> usize {
                text.split_whitespace().count()
            }
        }

        let _guard = TokenizerRegistryGuard::acquire();
        register_tokenizer_backend(Arc::new(WordCountTokenizer)).unwrap();

        let yaml = "a: one two three";
        let config = ChunkingConfig {
            sizing: crate::core::config::ChunkSizing::Tokenizer {
                model: "chunking-yaml-word-count-tokenizer".to_string(),
                cache_dir: None,
            },
            ..make_config()
        };
        let result = chunk_yaml_by_sections(yaml, &config, None).unwrap();

        assert_eq!(result.chunk_count, 1);
        assert!(
            result.chunks[0].metadata.token_count.is_some(),
            "token_count must be populated for a single-chunk section, got None"
        );
    }

    /// Regression test for #255: the oversized-section split path discarded the
    /// delegated `chunk_text` sub-chunks' `token_count`, hardcoding `None` instead of
    /// carrying it through.
    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn test_token_count_carried_over_for_oversized_sub_chunks() {
        use crate::plugins::registry::test_support::TokenizerRegistryGuard;
        use crate::plugins::{Plugin, TokenizerBackend, register_tokenizer_backend};
        use std::sync::Arc;

        struct WordCountTokenizer;
        impl Plugin for WordCountTokenizer {
            fn name(&self) -> &str {
                "chunking-yaml-oversized-word-count-tokenizer"
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }
        impl TokenizerBackend for WordCountTokenizer {
            fn count_tokens(&self, text: &str) -> usize {
                text.split_whitespace().count()
            }
        }

        let _guard = TokenizerRegistryGuard::acquire();
        register_tokenizer_backend(Arc::new(WordCountTokenizer)).unwrap();

        let long_text = "word ".repeat(500);
        let yaml = format!("description: |\n  {}\nother: ok", long_text.trim());
        let config = ChunkingConfig {
            max_size: 100,
            sizing: crate::core::config::ChunkSizing::Tokenizer {
                model: "chunking-yaml-oversized-word-count-tokenizer".to_string(),
                cache_dir: None,
            },
            ..make_config()
        };
        let result = chunk_yaml_by_sections(&yaml, &config, None).unwrap();

        assert!(result.chunk_count > 2, "expected the oversized section to split");
        let description_chunks: Vec<_> = result
            .chunks
            .iter()
            .filter(|c| c.content.contains("# description"))
            .collect();
        assert!(
            !description_chunks.is_empty(),
            "expected at least one chunk from the oversized 'description' section"
        );
        for chunk in description_chunks {
            assert!(
                chunk.metadata.token_count.is_some(),
                "oversized sub-chunk must carry over token_count from the delegated chunk_text call, got None"
            );
        }
    }
}
