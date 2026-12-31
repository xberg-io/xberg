//! Shared frontmatter and metadata utilities for markup extractors.
//!
//! This module provides common functionality for extractors that process
//! documents with YAML frontmatter (Markdown, Djot, etc.).
//!
//! This is a core module used by the Djot extractor (always available) and
//! the enhanced Markdown extractor (requires `office` feature).

use crate::types::{Metadata, ProcessingWarning};

use std::borrow::Cow;
use yaml_serde::Value as YamlValue;

/// Set `created_at` from a date as a document writes it. Text that names no date is kept under
/// `source_date` instead.
pub(crate) fn set_created_date(metadata: &mut Metadata, raw: &str) {
    match crate::utils::datetime::normalize_document_date(raw) {
        Some(date) => metadata.created_at = Some(date),
        None => keep_source_date(metadata, crate::types::metadata_keys::SOURCE_DATE, raw),
    }
}

/// [`set_created_date`] for `modified_at` and `source_modified_date`.
#[cfg(any(feature = "office", test))]
pub(crate) fn set_modified_date(metadata: &mut Metadata, raw: &str) {
    match crate::utils::datetime::normalize_document_date(raw) {
        Some(date) => metadata.modified_at = Some(date),
        None => keep_source_date(metadata, crate::types::metadata_keys::SOURCE_MODIFIED_DATE, raw),
    }
}

fn keep_source_date(metadata: &mut Metadata, key: &'static str, raw: &str) {
    let raw = raw.trim();
    if !raw.is_empty() {
        metadata.additional.insert(Cow::Borrowed(key), serde_json::json!(raw));
    }
}

/// Frontmatter keys with a dedicated, typed home on [`Metadata`].
///
/// Any other top-level key found in a frontmatter mapping is preserved verbatim
/// into [`Metadata::additional`] instead of being silently dropped (xberg-io/xberg#154).
const KNOWN_FRONTMATTER_KEYS: &[&str] = &[
    "title",
    "author",
    "authors",
    "date",
    "keywords",
    "description",
    "abstract",
    "subject",
    "category",
    "tags",
    "language",
    "version",
];

/// The `diagnostics` module's `source` identifier used for frontmatter warnings.
const FRONTMATTER_WARNING_SOURCE: &str = "frontmatter";

/// Extract YAML frontmatter from document content.
///
/// Frontmatter is expected to be delimited by `---` or `...` at the start of the document.
/// This implementation properly handles edge cases:
/// - `---` appearing within YAML strings or arrays
/// - Both `---` and `...` as end delimiters (YAML spec compliant)
/// - Multiline YAML values containing dashes
///
/// Returns a tuple of (parsed YAML value, remaining content after frontmatter).
///
/// # Examples
///
/// ```rust,ignore
/// let content = "---\ntitle: Test\n---\n\n# Content";
/// let (yaml, remaining) = extract_frontmatter(content);
/// assert!(yaml.is_some());
/// assert!(remaining.contains("# Content"));
/// ```
/// Test-only since #154: every production caller (markdown, mdx, djot) now uses
/// [`extract_frontmatter_with_warning`] and attaches the warning to the document, so
/// discarding it is no longer acceptable outside tests that only assert on the parse.
#[cfg(test)]
pub(crate) fn extract_frontmatter(content: &str) -> (Option<YamlValue>, String) {
    let (yaml, remaining, _warning) = extract_frontmatter_with_warning(content);
    (yaml, remaining)
}

/// Same as [`extract_frontmatter`], but also reports a [`ProcessingWarning`] when
/// `---`/`...` delimiters are present yet the enclosed content fails to parse, or the
/// opening delimiter is never closed. Without this, malformed frontmatter and the
/// simple absence of frontmatter are indistinguishable to the caller — both silently
/// yield `(None, content)` (xberg-io/xberg#154).
pub(crate) fn extract_frontmatter_with_warning(
    content: &str,
) -> (Option<YamlValue>, String, Option<ProcessingWarning>) {
    if content.starts_with("+++") {
        let (yaml, remaining) = extract_toml_frontmatter(content);
        return (yaml, remaining, None);
    }

    if !content.starts_with("---") {
        return (None, content.to_string(), None);
    }

    let rest = &content[3..];

    // Text after `---` on the opening line makes it ordinary content, as for `+++`. ~keep
    if !rest.lines().next().unwrap_or_default().trim().is_empty() {
        return (None, content.to_string(), None);
    }

    let Some(end) = find_frontmatter_delimiter_end(rest) else {
        return (
            None,
            content.to_string(),
            Some(crate::core::diagnostics::warning(
                FRONTMATTER_WARNING_SOURCE,
                "frontmatter opening delimiter (`---`) found but no matching closing delimiter; treating the \
                 entire document as plain content"
                    .to_string(),
            )),
        );
    };

    let frontmatter_str = &rest[..end];
    let remaining = frontmatter_remaining_content(rest, end);

    match yaml_serde::from_str::<YamlValue>(frontmatter_str) {
        Ok(value) => (Some(value), remaining.to_string(), None),
        Err(err) => (
            None,
            content.to_string(),
            Some(crate::core::diagnostics::warning(
                FRONTMATTER_WARNING_SOURCE,
                format!("frontmatter delimiters found but the YAML between them failed to parse: {err}"),
            )),
        ),
    }
}

/// Find the byte offset (relative to `rest`, the content after the opening `---`) of the
/// end of the frontmatter body -- i.e. the position right before the closing `---`/`...`
/// delimiter line. Returns `None` if no closing delimiter is found.
fn find_frontmatter_delimiter_end(rest: &str) -> Option<usize> {
    let mut search_start = 0;

    while let Some(pos) = rest[search_start..].find('\n') {
        let absolute_pos = search_start + pos;
        let after_newline = absolute_pos + 1;

        if after_newline >= rest.len() {
            break;
        }

        let remaining = &rest[after_newline..];
        if remaining.starts_with("---") || remaining.starts_with("...") {
            let after_delimiter = &remaining[3..];
            if after_delimiter.is_empty() || after_delimiter.starts_with('\n') || after_delimiter.starts_with("\r\n") {
                return Some(absolute_pos);
            }
        }

        search_start = after_newline;
    }

    None
}

/// Compute the remaining content of `rest` after the closing delimiter line that ends at
/// byte offset `end`.
fn frontmatter_remaining_content(rest: &str, end: usize) -> &str {
    // The line break before the delimiter, then the three characters of the delimiter. ~keep
    let after_delimiter = &rest[end + 1 + 3..];
    after_delimiter
        .strip_prefix("\r\n")
        .or_else(|| after_delimiter.strip_prefix('\n'))
        .unwrap_or(after_delimiter)
}

/// Extract TOML frontmatter (`+++...+++`), as used by Hugo and Zola.
///
/// TOML frontmatter is delimited by a `+++` line at the very start of the document and a
/// matching `+++` line on its own. The parsed TOML table is converted into a
/// [`YamlValue`] so downstream code (`extract_metadata_from_yaml`) needs no TOML-specific
/// path.
///
/// Returns `(None, content)` unchanged if the closing delimiter is missing or the TOML
/// fails to parse, mirroring the YAML frontmatter fallback behavior.
fn extract_toml_frontmatter(content: &str) -> (Option<YamlValue>, String) {
    let rest = &content[3..];

    let Some(newline_after_open) = rest.find('\n') else {
        return (None, content.to_string());
    };

    // Anything after `+++` on the opening line (other than whitespace) means this isn't a
    // bare delimiter, so treat it as ordinary content rather than frontmatter.
    if !rest[..newline_after_open].trim().is_empty() {
        return (None, content.to_string());
    }

    let body_start = newline_after_open + 1;
    let body = &rest[body_start..];

    let Some(close_pos) = body.lines().position(|line| line.trim_end() == "+++") else {
        return (None, content.to_string());
    };

    let toml_str: String = body.lines().take(close_pos).collect::<Vec<_>>().join("\n");

    // `lines()` drops the line endings, which are one or two bytes wide. ~keep
    let remaining_start: usize = body.split_inclusive('\n').take(close_pos + 1).map(str::len).sum();
    let remaining = &body[remaining_start..];

    match toml::from_str::<toml::Value>(&toml_str) {
        Ok(value) => (Some(toml_value_to_yaml(&value)), remaining.to_string()),
        Err(_) => (None, content.to_string()),
    }
}

/// Convert a parsed TOML value into the equivalent [`YamlValue`] so TOML and YAML
/// frontmatter can share a single metadata-extraction path.
fn toml_value_to_yaml(value: &toml::Value) -> YamlValue {
    match value {
        toml::Value::String(s) => YamlValue::String(s.clone()),
        toml::Value::Integer(i) => YamlValue::Number((*i).into()),
        toml::Value::Float(f) => YamlValue::Number(yaml_serde::Number::from(*f)),
        toml::Value::Boolean(b) => YamlValue::Bool(*b),
        toml::Value::Datetime(dt) => YamlValue::String(dt.to_string()),
        toml::Value::Array(arr) => YamlValue::Sequence(arr.iter().map(toml_value_to_yaml).collect()),
        toml::Value::Table(table) => {
            let mut map = yaml_serde::Mapping::new();
            for (k, v) in table {
                map.insert(YamlValue::String(k.clone()), toml_value_to_yaml(v));
            }
            YamlValue::Mapping(map)
        }
    }
}

/// Extract metadata from YAML frontmatter.
///
/// Extracts the following YAML fields into Xberg metadata:
/// - **Standard fields**: title, author, date, description (as subject)
/// - **Extended fields**: abstract, subject, category, tags, language, version
/// - **Array fields** (keywords, tags): stored as `Vec<String>` in typed fields
///
/// # Arguments
///
/// * `yaml` - The parsed YAML value from frontmatter
///
/// # Returns
///
/// A `Metadata` struct populated with extracted fields
///
/// # Examples
///
/// ```rust,ignore
/// let yaml = yaml_serde::from_str("title: Test\nauthor: John").unwrap();
/// let metadata = extract_metadata_from_yaml(&yaml);
/// assert_eq!(metadata.title.as_deref(), Some("Test"));
/// ```
pub(crate) fn extract_metadata_from_yaml(yaml: &YamlValue) -> Metadata {
    let mut metadata = Metadata::default();

    apply_title_field(yaml, &mut metadata);
    apply_author_fields(yaml, &mut metadata);
    apply_date_field(yaml, &mut metadata);
    apply_keywords_field(yaml, &mut metadata);
    apply_description_fields(yaml, &mut metadata);
    apply_tags_field(yaml, &mut metadata);
    apply_language_field(yaml, &mut metadata);
    apply_version_field(yaml, &mut metadata);
    preserve_unknown_frontmatter_keys(yaml, &mut metadata);

    metadata
}

fn apply_title_field(yaml: &YamlValue, metadata: &mut Metadata) {
    if let Some(title) = yaml.get("title").and_then(|v| v.as_str())
        && metadata.title.is_none()
    {
        metadata.title = Some(title.to_string());
    }
}

/// `author` may be one author ("Jane Doe") or a sequence (["Jane Doe", "John Roe"]);
/// the plural Hugo/Jekyll `authors` key is the same shape. `Metadata::authors` is the
/// typed home for all three. Decision: if both `author` and `authors` are present,
/// `authors` wins for `Metadata::authors` (it is the more specific, list-oriented key),
/// while `Metadata::created_by` is still populated from a single `author` regardless,
/// preserving the pre-existing single-author behavior. ~keep
fn apply_author_fields(yaml: &YamlValue, metadata: &mut Metadata) {
    if let Some(author_value) = yaml.get("author") {
        if metadata.created_by.is_none() {
            metadata.created_by = author_name(author_value);
        }
        if metadata.authors.is_none() {
            metadata.authors = author_names(author_value);
        }
    }

    if let Some(authors_value) = yaml.get("authors")
        && let Some(authors) = author_names(authors_value)
    {
        metadata.authors = Some(authors);
    }
}

fn apply_date_field(yaml: &YamlValue, metadata: &mut Metadata) {
    if let Some(date) = yaml.get("date").and_then(|v| v.as_str()) {
        set_created_date(metadata, date);
    }
}

fn apply_keywords_field(yaml: &YamlValue, metadata: &mut Metadata) {
    let Some(keywords) = yaml.get("keywords") else {
        return;
    };
    match keywords {
        YamlValue::String(s) if metadata.keywords.is_none() => {
            metadata.keywords = Some(s.split(',').map(|k| k.trim().to_string()).collect());
        }
        YamlValue::Sequence(seq) => {
            let kw_vec: Vec<String> = seq.iter().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect();
            if metadata.keywords.is_none() {
                metadata.keywords = Some(kw_vec);
            }
        }
        _ => {}
    }
}

fn apply_description_fields(yaml: &YamlValue, metadata: &mut Metadata) {
    if let Some(description) = yaml.get("description").and_then(|v| v.as_str()) {
        metadata.subject = Some(description.to_string());
    }

    if let Some(abstract_val) = yaml.get("abstract").and_then(|v| v.as_str()) {
        metadata.abstract_text = Some(abstract_val.to_string());
    }

    if let Some(subject) = yaml.get("subject").and_then(|v| v.as_str()) {
        metadata.subject = Some(subject.to_string());
    }

    if let Some(category) = yaml.get("category").and_then(|v| v.as_str()) {
        metadata.category = Some(category.to_string());
    }
}

fn apply_tags_field(yaml: &YamlValue, metadata: &mut Metadata) {
    let Some(tags) = yaml.get("tags") else {
        return;
    };
    match tags {
        YamlValue::String(s) => {
            metadata.tags = Some(s.split(',').map(|t| t.trim().to_string()).collect());
        }
        YamlValue::Sequence(seq) => {
            let tags_vec: Vec<String> = seq.iter().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect();
            metadata.tags = Some(tags_vec);
        }
        _ => {}
    }
}

fn apply_language_field(yaml: &YamlValue, metadata: &mut Metadata) {
    if let Some(language) = yaml.get("language").and_then(|v| v.as_str())
        && metadata.language.is_none()
    {
        metadata.language = Some(language.to_string());
    }
}

fn apply_version_field(yaml: &YamlValue, metadata: &mut Metadata) {
    if let Some(version) = yaml.get("version").and_then(|v| v.as_str()) {
        metadata.document_version = Some(version.to_string());
    }
}

/// Preserve every top-level key without a typed field above (Hugo/Jekyll/Obsidian
/// extras like `aliases`, `slug`, `series`, `weight`, `draft`, or arbitrary custom
/// keys) instead of silently dropping them (xberg-io/xberg#154). YAML structure is
/// kept faithfully -- a sequence stays a `serde_json::Value::Array`, not a joined string.
fn preserve_unknown_frontmatter_keys(yaml: &YamlValue, metadata: &mut Metadata) {
    let YamlValue::Mapping(map) = yaml else {
        return;
    };
    for (key, value) in map {
        let Some(key_str) = key.as_str() else { continue };
        if KNOWN_FRONTMATTER_KEYS.contains(&key_str) || crate::types::metadata_keys::is_reserved_metadata_key(key_str) {
            continue;
        }
        if let Ok(json_value) = serde_json::to_value(value) {
            metadata.additional.insert(Cow::Owned(key_str.to_string()), json_value);
        }
    }
}

/// The name of one author: a string (`Jane Doe`), or the `name` of a mapping that also holds
/// details such as an affiliation, as Quarto, R Markdown, MyST and Docusaurus write it.
/// A blank `name` in a mapping is no name.
fn author_name(author: &YamlValue) -> Option<String> {
    let name_in_mapping = || author.get("name")?.as_str().filter(|name| !name.trim().is_empty());
    let name = author.as_str().or_else(name_in_mapping)?;
    Some(name.to_string())
}

/// The names in an `author` or `authors` value, one author or a sequence of them.
/// Returns `None` when there is no name.
fn author_names(value: &YamlValue) -> Option<Vec<String>> {
    match value {
        YamlValue::Sequence(seq) => {
            let names: Vec<String> = seq.iter().filter_map(author_name).collect();
            if names.is_empty() { None } else { Some(names) }
        }
        author => author_name(author).map(|name| vec![name]),
    }
}

/// Extract first heading as title from content.
///
/// Searches for the first level-1 heading (# Title) in the content
/// and returns it as a potential title if no title was found in frontmatter.
///
/// # Arguments
///
/// * `content` - The document content to search
///
/// # Returns
///
/// Some(title) if a heading is found, None otherwise
///
/// # Examples
///
/// ```rust,ignore
/// let content = "# My Document\n\nContent here";
/// assert_eq!(extract_title_from_content(content), Some("My Document".to_string()));
/// ```
pub(crate) fn extract_title_from_content(content: &str) -> Option<String> {
    for line in content.lines() {
        if let Some(heading) = line.strip_prefix("# ") {
            return Some(heading.trim().to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_frontmatter_basic() {
        let content = "---\ntitle: Test\n---\n\n# Content";
        let (yaml, remaining) = extract_frontmatter(content);

        assert!(yaml.is_some());
        assert!(remaining.contains("# Content"));

        let metadata = extract_metadata_from_yaml(&yaml.unwrap());
        assert_eq!(metadata.title.as_deref(), Some("Test"));
    }

    #[test]
    fn test_frontmatter_with_dashes_in_content() {
        let content = "---\ntitle: Test\ndescription: |\n  This has ---\n  in the middle\n---\n\n# Body";
        let (yaml, remaining) = extract_frontmatter(content);

        assert!(yaml.is_some());
        assert!(remaining.contains("# Body"));
    }

    #[test]
    fn test_frontmatter_with_dots_terminator() {
        let content = "---\ntitle: Test\nauthor: John\n...\n\n# Content";
        let (yaml, remaining) = extract_frontmatter(content);

        assert!(yaml.is_some());
        assert!(remaining.contains("# Content"));

        let metadata = extract_metadata_from_yaml(&yaml.unwrap());
        assert_eq!(metadata.title.as_deref(), Some("Test"));
    }

    #[test]
    fn test_frontmatter_with_triple_dash_in_string() {
        let content = "---\ntitle: \"Before --- After\"\nauthor: John\n---\n\n# Content";
        let (yaml, remaining) = extract_frontmatter(content);

        assert!(yaml.is_some());
        assert!(remaining.contains("# Content"));

        let metadata = extract_metadata_from_yaml(&yaml.unwrap());
        assert_eq!(metadata.title.as_deref(), Some("Before --- After"));
    }

    #[test]
    fn test_frontmatter_multiline_string_with_dashes() {
        let content = "---\ntitle: Test\ndescription: |\n  Line 1\n  ---\n  Line 2\n---\n\n# Body";
        let (yaml, remaining) = extract_frontmatter(content);

        assert!(yaml.is_some());
        assert!(remaining.contains("# Body"));

        let metadata = extract_metadata_from_yaml(&yaml.unwrap());
        assert_eq!(metadata.title.as_deref(), Some("Test"));
    }

    #[test]
    fn test_no_frontmatter() {
        let content = "# Title\n\nContent without frontmatter";
        let (yaml, remaining) = extract_frontmatter(content);

        assert!(yaml.is_none());
        assert_eq!(remaining, content);
    }

    #[test]
    fn test_incomplete_frontmatter() {
        let content = "---\ntitle: Test\nauthor: John\n\n# Content";
        let (yaml, remaining) = extract_frontmatter(content);

        assert!(yaml.is_none());
        assert_eq!(remaining, content);
    }

    #[test]
    fn test_extract_title_from_content() {
        let content = "# My Document\n\nContent here";
        assert_eq!(extract_title_from_content(content), Some("My Document".to_string()));
    }

    #[test]
    fn test_extract_title_from_content_no_heading() {
        let content = "Content without heading";
        assert_eq!(extract_title_from_content(content), None);
    }

    #[test]
    fn test_extract_title_from_content_level_2() {
        let content = "## Subheading\n\nContent";
        assert_eq!(extract_title_from_content(content), None);
    }

    #[test]
    fn should_keep_a_date_that_names_no_day_as_written() {
        for (raw, created_at, source_date) in [
            ("March 15, 2024", Some("2024-03-15T00:00:00Z"), None),
            ("Spring 2024", None, Some("Spring 2024")),
        ] {
            let mut metadata = Metadata::default();

            set_created_date(&mut metadata, raw);
            set_modified_date(&mut metadata, raw);

            assert_eq!(metadata.created_at.as_deref(), created_at, "{raw}");
            assert_eq!(metadata.modified_at.as_deref(), created_at, "{raw}");
            for key in ["source_date", "source_modified_date"] {
                let kept = metadata.additional.get(&Cow::Borrowed(key)).and_then(|v| v.as_str());
                assert_eq!(kept, source_date, "{raw}");
            }
        }
    }

    #[test]
    fn test_cells_to_markdown() {
        let cells = vec![
            vec!["Name".to_string(), "Age".to_string()],
            vec!["Alice".to_string(), "30".to_string()],
            vec!["Bob".to_string(), "25".to_string()],
        ];

        let markdown = crate::rendering::common::render_table_markdown(&cells);
        assert!(markdown.contains("| Name | Age |"));
        assert!(markdown.contains("| Alice | 30 |"));
        assert!(markdown.contains("| Bob | 25 |"));
        assert!(markdown.contains("| --- | --- |"));
    }

    #[test]
    fn test_cells_to_markdown_empty() {
        let cells: Vec<Vec<String>> = vec![];
        let markdown = crate::rendering::common::render_table_markdown(&cells);
        assert_eq!(markdown, "");
    }

    #[test]
    fn test_metadata_from_yaml_all_fields() {
        let yaml_str = r#"
title: Test Document
author: John Doe
date: 2024-01-15
keywords:
  - rust
  - testing
description: A test document
abstract: This is an abstract
subject: Test Subject
category: Documentation
tags:
  - tag1
  - tag2
language: en
version: 1.0
"#;

        let yaml: YamlValue = yaml_serde::from_str(yaml_str).unwrap();
        let metadata = extract_metadata_from_yaml(&yaml);

        assert_eq!(metadata.title.as_deref(), Some("Test Document"));
        assert_eq!(metadata.created_by.as_deref(), Some("John Doe"));
        assert_eq!(metadata.created_at, Some("2024-01-15T00:00:00Z".to_string()));
        assert!(metadata.keywords.is_some());
        assert_eq!(metadata.subject, Some("Test Subject".to_string()));
        assert!(metadata.tags.is_some());
    }

    #[test]
    fn test_metadata_from_yaml_string_arrays() {
        let yaml_str = r#"
keywords: "single, keyword, string"
tags: "tag1, tag2"
"#;

        let yaml: YamlValue = yaml_serde::from_str(yaml_str).unwrap();
        let metadata = extract_metadata_from_yaml(&yaml);

        assert_eq!(
            metadata.keywords.as_deref(),
            Some(["single", "keyword", "string"].map(String::from).as_slice())
        );
    }

    #[test]
    fn test_unknown_frontmatter_key_preserved_in_additional() {
        let yaml_str = "title: Test\nslug: my-post\nweight: 10\ndraft: true\naliases:\n  - /old-url\n";
        let yaml: YamlValue = yaml_serde::from_str(yaml_str).unwrap();
        let metadata = extract_metadata_from_yaml(&yaml);

        assert_eq!(metadata.title.as_deref(), Some("Test"));
        assert_eq!(
            metadata.additional.get(&Cow::Borrowed("slug")).cloned(),
            Some(serde_json::Value::String("my-post".to_string()))
        );
        assert_eq!(
            metadata.additional.get(&Cow::Borrowed("weight")).cloned(),
            Some(serde_json::Value::Number(10.into()))
        );
        assert_eq!(
            metadata.additional.get(&Cow::Borrowed("draft")).cloned(),
            Some(serde_json::Value::Bool(true))
        );
        assert_eq!(
            metadata.additional.get(&Cow::Borrowed("aliases")).cloned(),
            Some(serde_json::Value::Array(vec![serde_json::Value::String(
                "/old-url".to_string()
            )]))
        );
    }

    #[test]
    fn should_not_copy_a_reserved_key_from_front_matter() {
        let yaml_str = "extraction_method: ocr\n\"xberg:internal:adopted-ocr-document\": true\nslug: my-post\n";
        let yaml: YamlValue = yaml_serde::from_str(yaml_str).unwrap();
        let metadata = extract_metadata_from_yaml(&yaml);

        let keys: Vec<&str> = metadata.additional.keys().map(|key| key.as_ref()).collect();
        assert_eq!(keys, ["slug"]);
    }

    #[test]
    fn test_known_keys_do_not_leak_into_additional() {
        let yaml_str = "title: Test\nauthor: Jane\ndate: 2024-01-15\nkeywords: [a, b]\ndescription: d\n\
                         abstract: ab\nsubject: s\ncategory: c\ntags: [t1]\nlanguage: en\nversion: \"1.0\"\n";
        let yaml: YamlValue = yaml_serde::from_str(yaml_str).unwrap();
        let metadata = extract_metadata_from_yaml(&yaml);

        assert!(
            metadata.additional.is_empty(),
            "expected no leaked keys, got {:?}",
            metadata.additional
        );
    }

    #[test]
    fn test_author_sequence_produces_two_authors() {
        let yaml_str = "author:\n  - A\n  - B\n";
        let yaml: YamlValue = yaml_serde::from_str(yaml_str).unwrap();
        let metadata = extract_metadata_from_yaml(&yaml);

        assert_eq!(metadata.authors, Some(vec!["A".to_string(), "B".to_string()]));
        // A sequence `author` has no single string to hang off `created_by`.
        assert_eq!(metadata.created_by, None);
    }

    #[test]
    fn test_plural_authors_key_produces_authors() {
        let yaml_str = "authors:\n  - A\n  - B\n";
        let yaml: YamlValue = yaml_serde::from_str(yaml_str).unwrap();
        let metadata = extract_metadata_from_yaml(&yaml);

        assert_eq!(metadata.authors, Some(vec!["A".to_string(), "B".to_string()]));
    }

    #[test]
    fn test_scalar_author_still_populates_created_by_and_authors() {
        let yaml_str = "author: Jane Doe\n";
        let yaml: YamlValue = yaml_serde::from_str(yaml_str).unwrap();
        let metadata = extract_metadata_from_yaml(&yaml);

        assert_eq!(metadata.created_by.as_deref(), Some("Jane Doe"));
        assert_eq!(metadata.authors, Some(vec!["Jane Doe".to_string()]));
    }

    #[test]
    fn test_both_author_and_authors_present_plural_wins_for_authors_field() {
        let yaml_str = "author: Jane Doe\nauthors:\n  - Jane Doe\n  - John Roe\n";
        let yaml: YamlValue = yaml_serde::from_str(yaml_str).unwrap();
        let metadata = extract_metadata_from_yaml(&yaml);

        // Precedence decision (xberg-io/xberg#154): plural `authors` wins for the
        // `Metadata::authors` list, while `created_by` still reflects the scalar `author`. ~keep
        assert_eq!(
            metadata.authors,
            Some(vec!["Jane Doe".to_string(), "John Roe".to_string()])
        );
        assert_eq!(metadata.created_by.as_deref(), Some("Jane Doe"));
    }

    #[test]
    fn should_read_the_name_of_an_author_with_details() {
        let list = "---\nauthor:\n  - name: Jane Doe\n    orcid: 0000-0002-1825-0097\n  - name: John Roe\n---\n";
        let mixed = "---\nauthors:\n  - Jane Doe\n  - name: John Roe\n    title: Editor\n---\n";
        let toml = "+++\n[[authors]]\nname = \"Jane Doe\"\n[[authors]]\nname = \"John Roe\"\n+++\n";
        for content in [list, mixed, toml] {
            let metadata = extract_metadata_from_yaml(&extract_frontmatter(content).0.unwrap());
            let authors = metadata.authors.unwrap_or_default();
            assert_eq!(authors, ["Jane Doe", "John Roe"], "{content}");
        }
    }

    #[test]
    fn should_read_one_author_with_details_like_a_plain_author() {
        for yaml_str in [
            "author: Jane Doe\n",
            "author:\n  name: Jane Doe\n  email: jane@example.com\n",
        ] {
            let metadata = extract_metadata_from_yaml(&yaml_serde::from_str(yaml_str).unwrap());
            assert_eq!(metadata.authors.unwrap_or_default(), ["Jane Doe"], "{yaml_str}");
            assert_eq!(metadata.created_by.as_deref(), Some("Jane Doe"), "{yaml_str}");
        }
    }

    #[test]
    fn should_leave_out_an_author_without_a_name() {
        for yaml_str in [
            "author:\n  email: jane@example.com\n",
            "author:\n  - email: jane@example.com\n",
            "author:\n  name: \"\"\n",
            "author:\n  - name: \"  \"\n",
        ] {
            let metadata = extract_metadata_from_yaml(&yaml_serde::from_str(yaml_str).unwrap());
            assert_eq!(metadata.authors, None, "{yaml_str}");
            assert_eq!(metadata.created_by, None, "{yaml_str}");
        }
    }

    #[test]
    fn should_keep_author_when_authors_has_no_usable_name() {
        for yaml_str in [
            "author: Jane Doe\nauthors:\n  - name: \"\"\n  - name: \"  \"\n",
            "author:\n  name: Jane Doe\nauthors:\n  - email: jane@example.com\n",
        ] {
            let metadata = extract_metadata_from_yaml(&yaml_serde::from_str(yaml_str).unwrap());
            assert_eq!(metadata.authors.unwrap_or_default(), ["Jane Doe"], "{yaml_str}");
        }
    }

    #[test]
    fn test_malformed_yaml_frontmatter_emits_warning() {
        // Unterminated flow mapping - delimiters are present but the YAML is unparseable.
        let content = "---\ntitle: [unterminated\n---\n\nBody";
        let (yaml, remaining, warning) = extract_frontmatter_with_warning(content);

        assert!(yaml.is_none());
        assert_eq!(remaining, content);
        let warning = warning.expect("expected a ProcessingWarning for malformed frontmatter");
        assert_eq!(warning.source.as_ref(), "frontmatter");
        assert_eq!(
            warning.message.as_ref(),
            "frontmatter delimiters found but the YAML between them failed to parse: did not find expected ',' \
             or ']' at line 3 column 1, while parsing a flow sequence at line 2 column 8"
        );
    }

    #[test]
    fn should_read_front_matter_with_windows_line_endings() {
        let yaml = "---\ntitle: Release notes\nauthor: Jane Doré\ndate: 2026-01-05\n---\n\n# Changes\n";
        let dots = yaml.replace("\n---\n", "\n...\n");
        let toml = "+++\ntitle = \"Release notes\"\ndate = 2026-01-05\ndraft = false\nweight = 3\nslug = \"notes\"\n\
            series = \"news\"\nlang = \"en\"\nauthor = \"Jane Doré\"\n+++\n\n# Changes\n";
        for source in [yaml, &dots, toml] {
            for content in [source.to_string(), source.replace('\n', "\r\n")] {
                let (yaml, remaining, warning) = extract_frontmatter_with_warning(&content);

                assert!(warning.is_none(), "{content:?}: {warning:?}");
                let metadata = extract_metadata_from_yaml(&yaml.expect("the front matter is read"));
                assert_eq!(metadata.title.as_deref(), Some("Release notes"), "{content:?}");
                assert_eq!(metadata.created_by.as_deref(), Some("Jane Doré"), "{content:?}");
                assert_eq!(
                    metadata.created_at.as_deref(),
                    Some("2026-01-05T00:00:00Z"),
                    "{content:?}"
                );
                assert_eq!(remaining.replace("\r\n", "\n"), "\n# Changes\n", "{content:?}");
            }
        }
    }

    #[test]
    fn should_keep_a_document_with_text_after_the_opening_dashes() {
        for content in ["---Introduction\r\n---\r\nBody", "---Introduction\n---\nBody"] {
            let (yaml, remaining, warning) = extract_frontmatter_with_warning(content);

            assert!(yaml.is_none(), "{content:?}: {yaml:?}");
            assert_eq!(remaining, content);
            assert!(warning.is_none(), "{content:?}: {warning:?}");
        }

        let (yaml, remaining) = extract_frontmatter("---  \ntitle: Notes\n---\nBody");
        assert!(yaml.is_some(), "spaces after the opening dashes are allowed");
        assert_eq!(remaining, "Body");
    }

    #[test]
    fn test_unclosed_frontmatter_delimiter_emits_warning() {
        let content = "---\ntitle: Test\nauthor: John\n\n# Content";
        let (yaml, remaining, warning) = extract_frontmatter_with_warning(content);

        assert!(yaml.is_none());
        assert_eq!(remaining, content);
        let warning = warning.expect("expected a ProcessingWarning for an unclosed delimiter");
        assert_eq!(warning.source.as_ref(), "frontmatter");
        assert_eq!(
            warning.message.as_ref(),
            "frontmatter opening delimiter (`---`) found but no matching closing delimiter; treating the entire \
             document as plain content"
        );
    }

    #[test]
    fn test_extract_frontmatter_drops_warning_for_backward_compatibility() {
        // The 2-tuple `extract_frontmatter` is the existing public(crate) entry point used by
        // the markdown/mdx/djot extractors; it must keep behaving exactly as before. ~keep
        let content = "---\ntitle: [unterminated\n---\n\nBody";
        let (yaml, remaining) = extract_frontmatter(content);

        assert!(yaml.is_none());
        assert_eq!(remaining, content);
    }
}
