//! Native Org Mode extractor.
//!
//! This extractor provides comprehensive Org Mode document parsing and extraction.
//! It extracts:
//!
//! - **Metadata**: #+TITLE, #+AUTHOR, #+DATE, #+KEYWORDS from document preamble
//! - **Properties**: :PROPERTIES: drawers with additional metadata
//! - **Headings**: Multi-level headings with proper hierarchy (* to *****)
//! - **Content**: Paragraphs and text blocks
//! - **Lists**: Ordered, unordered, and nested lists
//! - **Code blocks**: #+BEGIN_SRC...#+END_SRC with language specification
//! - **Tables**: Pipe tables (| cell | cell |) converted to Table structs
//! - **Inline formatting**: *bold*, /italic/, =code=, ~verbatim~, `[[links]]`
//!
//! Requires the `office` feature.

#[cfg(feature = "office")]
use crate::Result;
#[cfg(feature = "office")]
use crate::core::config::ExtractionConfig;
#[cfg(feature = "office")]
use crate::extractors::security::SecurityBudget;
#[cfg(feature = "office")]
use crate::plugins::{InternalDocumentExtractor, Plugin};
#[cfg(feature = "office")]
use crate::types::document_structure::{AnnotationKind, TextAnnotation};
#[cfg(feature = "office")]
use crate::types::internal::InternalDocument;
#[cfg(feature = "office")]
use crate::types::internal::RelationshipKind;
#[cfg(feature = "office")]
use crate::types::internal::RelationshipTarget;
#[cfg(feature = "office")]
use crate::types::internal_builder::InternalDocumentBuilder;
#[cfg(feature = "office")]
use crate::types::uri::ExtractedUri;
#[cfg(feature = "office")]
use crate::types::{Metadata, Table};
#[cfg(feature = "office")]
use ahash::AHashMap;
#[cfg(feature = "office")]
use async_trait::async_trait;
#[cfg(feature = "office")]
use std::borrow::Cow;

/// The closers of display math that a block of text no longer holds, so they are not searched for
/// again.
#[cfg(feature = "office")]
#[derive(Default)]
struct MissingMathClosers {
    bracket: bool,
    dollars: bool,
    environments: Vec<String>,
}

/// Longer than the name of any math environment.
#[cfg(feature = "office")]
const MAX_MATH_NAME_LEN: usize = 32;

/// Org Mode document extractor.
///
/// Provides native Rust-based Org Mode extraction of structured content and metadata.
/// `ProcessingWarning::source` for every warning this extractor emits (#171).
#[cfg(feature = "office")]
const ORGMODE_WARNING_SOURCE: &str = "orgmode";

#[cfg_attr(alef, alef(skip))]
#[cfg(feature = "office")]
pub struct OrgModeExtractor;

#[cfg(feature = "office")]
impl OrgModeExtractor {
    /// Create a new Org Mode extractor.
    pub(crate) fn new() -> Self {
        Self
    }

    /// The date, and the time if it has one, of an Org timestamp: `<2024-01-15 Mon 10:30 +1w>`
    /// or its inactive `[...]` form. A time range gives its start; the day name, repeater and
    /// warning period are dropped. `None` for anything else, a date range included.
    fn timestamp_date_time(value: &str) -> Option<String> {
        let inner = value
            .strip_prefix('<')
            .and_then(|rest| rest.strip_suffix('>'))
            .or_else(|| value.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')))?;
        if inner.contains(['<', '>', '[', ']']) {
            return None;
        }
        let mut words = inner.split_whitespace();
        let date = words.next()?;
        match words.find(|word| word.starts_with(|c: char| c.is_ascii_digit())) {
            Some(time) => Some(format!("{date} {}", time.split('-').next().unwrap_or(time))),
            None => Some(date.to_string()),
        }
    }

    /// Uppercase is only a convention for Org keywords.
    fn keyword_value<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
        let (key, value) = line.strip_prefix("#+")?.split_once(':')?;
        key.eq_ignore_ascii_case(keyword).then_some(value)
    }

    /// Extract the document metadata from the directives at the top of an Org document.
    ///
    /// Looks for:
    /// - #+TITLE: → title
    /// - #+AUTHOR: → author/authors
    /// - #+DATE: → date
    /// - #+KEYWORDS: → keywords
    /// - Other #+DIRECTIVE: entries
    fn extract_metadata(org_text: &str) -> Metadata {
        let mut metadata = Metadata::default();
        let mut additional: AHashMap<Cow<'static, str>, serde_json::Value> = Default::default();

        let mut date = None;

        for line in org_text.lines().take(100) {
            let trimmed = line.trim();

            if let Some(rest) = Self::keyword_value(trimmed, "TITLE") {
                let value = rest.trim().to_string();
                additional.insert(
                    Cow::Borrowed(crate::types::metadata_keys::TITLE),
                    serde_json::json!(value),
                );
            } else if let Some(rest) = Self::keyword_value(trimmed, "AUTHOR") {
                let value = rest.trim().to_string();
                additional.insert(
                    Cow::Borrowed(crate::types::metadata_keys::AUTHOR),
                    serde_json::json!(&value),
                );
                additional.insert(
                    Cow::Borrowed(crate::types::metadata_keys::AUTHORS),
                    serde_json::json!(vec![value]),
                );
            } else if let Some(rest) = Self::keyword_value(trimmed, "DATE") {
                let value = rest.trim().to_string();
                date = Some(value);
            } else if let Some(rest) = Self::keyword_value(trimmed, "KEYWORDS") {
                let value = rest.trim();
                let keywords: Vec<&str> = value.split(',').map(|s| s.trim()).collect();
                additional.insert(
                    Cow::Borrowed(crate::types::metadata_keys::KEYWORDS),
                    serde_json::json!(keywords),
                );
            } else if let Some(rest) = trimmed.strip_prefix("#+")
                && let Some((key, val)) = rest.split_once(':')
            {
                let key_lower = key.trim().to_lowercase();
                let value = val.trim();
                if !key_lower.is_empty() && !value.is_empty() {
                    additional.insert(
                        Cow::Owned([crate::types::metadata_keys::DIRECTIVE_PREFIX, &key_lower].concat()),
                        serde_json::json!(value),
                    );
                }
            }
        }

        metadata.title = additional
            .remove(&Cow::Borrowed(crate::types::metadata_keys::TITLE))
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        metadata.authors = additional
            .remove(&Cow::Borrowed(crate::types::metadata_keys::AUTHORS))
            .and_then(|v| {
                v.as_array()
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            });
        additional.remove(&Cow::Borrowed(crate::types::metadata_keys::AUTHOR));
        metadata.keywords = additional
            .remove(&Cow::Borrowed(crate::types::metadata_keys::KEYWORDS))
            .and_then(|v| {
                v.as_array()
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            });

        metadata.additional = additional;
        if let Some(date) = date {
            // Text that is not a timestamp of a real day is kept as written. ~keep
            let timestamp = Self::timestamp_date_time(&date)
                .filter(|timestamp| crate::utils::datetime::normalize_document_date(timestamp).is_some());
            crate::extractors::frontmatter_utils::set_created_date(
                &mut metadata,
                timestamp.as_deref().unwrap_or(&date),
            );
        }

        metadata
    }

    /// Strip OrgMode inline markup from text and produce annotations with byte offsets.
    ///
    /// Handles: `*bold*`, `/italic/`, `_underline_`, `=verbatim=`, `~code~`,
    /// `+strikethrough+`, and `[[url][desc]]` links.
    fn parse_inline_markup(raw: &str) -> (String, Vec<TextAnnotation>) {
        let mut out = String::with_capacity(raw.len());
        let mut annotations = Vec::new();
        let bytes = raw.as_bytes();
        let len = bytes.len();
        let mut i = 0;
        let last_link_close = raw.rfind("]]");
        // With no closer after one position there is none after a later one, so each marker is
        // searched to the end of the text only once.
        let mut without_close = [false; 128];

        while i < len {
            if i + 1 < len
                && bytes[i] == b'['
                && bytes[i + 1] == b'['
                && last_link_close.is_some_and(|close| close >= i + 2)
                && let Some((url, display, consumed_to)) = Self::parse_org_link(raw, i)
            {
                let start = out.len() as u32;
                out.push_str(&display);
                let end = out.len() as u32;
                if start < end {
                    annotations.push(TextAnnotation {
                        start,
                        end,
                        kind: AnnotationKind::Link { url, title: None },
                    });
                }
                i = consumed_to;
                continue;
            }

            if bytes[i].is_ascii() && Self::is_org_markup_char(bytes[i]) {
                let marker = bytes[i];
                let preceded_ok = i == 0 || Self::is_org_emphasis_pre(bytes[i - 1]);
                if preceded_ok
                    && i + 1 < len
                    && !bytes[i + 1].is_ascii_whitespace()
                    && !without_close[usize::from(marker)]
                {
                    let Some(close) = Self::find_org_markup_close(bytes, i + 1, marker) else {
                        without_close[usize::from(marker)] = true;
                        out.push(char::from(marker));
                        i += 1;
                        continue;
                    };
                    let inner = &raw[i + 1..close];
                    let start = out.len() as u32;
                    out.push_str(inner);
                    let end_off = out.len() as u32;
                    let kind = match marker {
                        b'*' => AnnotationKind::Bold,
                        b'/' => AnnotationKind::Italic,
                        b'_' => AnnotationKind::Underline,
                        b'=' | b'~' => AnnotationKind::Code,
                        b'+' => AnnotationKind::Strikethrough,
                        _ => unreachable!("byte not in is_org_markup_char set"),
                    };
                    if start < end_off {
                        annotations.push(TextAnnotation {
                            start,
                            end: end_off,
                            kind,
                        });
                    }
                    i = close + 1;
                    continue;
                }
            }

            let ch = &raw[i..];
            let c = ch.chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }

        (out, annotations)
    }

    /// Strip the inline markup of one block of text and record the targets of its links.
    fn parse_block_text(b: &mut InternalDocumentBuilder, raw: &str) -> (String, Vec<TextAnnotation>) {
        let (text, annotations) = Self::parse_inline_markup(raw);
        Self::push_link_uris(b, &text, &annotations);
        (text, annotations)
    }

    /// Record the target of every link in `text` as a URI of the document.
    fn push_link_uris(b: &mut InternalDocumentBuilder, text: &str, annotations: &[TextAnnotation]) {
        for ann in annotations {
            if let AnnotationKind::Link { url, .. } = &ann.kind
                && !url.is_empty()
            {
                let label = text.get(ann.start as usize..ann.end as usize).map(|s| s.to_string());
                let is_image = url.ends_with(".png")
                    || url.ends_with(".jpg")
                    || url.ends_with(".jpeg")
                    || url.ends_with(".gif")
                    || url.ends_with(".svg")
                    || (url.starts_with("file:")
                        && label
                            .as_deref()
                            .is_some_and(|l| l.ends_with(".png") || l.ends_with(".jpg") || l.ends_with(".jpeg")));
                if is_image {
                    b.push_uri(ExtractedUri::image(url, label));
                } else {
                    b.push_uri(ExtractedUri::hyperlink(url, label));
                }
            }
        }
    }

    fn is_org_markup_char(b: u8) -> bool {
        matches!(b, b'*' | b'/' | b'_' | b'=' | b'~' | b'+')
    }

    /// Characters that may come right before an opening emphasis marker
    /// (the PRE set of Org's `org-emphasis-regexp-components`).
    fn is_org_emphasis_pre(b: u8) -> bool {
        b.is_ascii_whitespace() || matches!(b, b'-' | b'(' | b'\'' | b'"' | b'{')
    }

    /// Characters that may come right after a closing emphasis marker
    /// (the POST set of Org's `org-emphasis-regexp-components`).
    fn is_org_emphasis_post(b: u8) -> bool {
        b.is_ascii_whitespace()
            || matches!(
                b,
                b'-' | b'.' | b',' | b':' | b'!' | b'?' | b';' | b'\'' | b'"' | b')' | b'}' | b'\\' | b'['
            )
    }

    /// Find the closing position of an Org markup character.
    /// The closing marker must not be preceded by whitespace.
    fn find_org_markup_close(bytes: &[u8], from: usize, marker: u8) -> Option<usize> {
        let mut j = from;
        while j < bytes.len() {
            if bytes[j] == marker
                && j > from
                && !bytes[j - 1].is_ascii_whitespace()
                && (j + 1 >= bytes.len() || Self::is_org_emphasis_post(bytes[j + 1]) || bytes[j + 1] == b']')
            {
                return Some(j);
            }
            j += 1;
        }
        None
    }

    /// Parse `[[url][desc]]` or `[[url]]` starting at position `start` (the first `[`).
    /// Returns `(url, display_text, end_position)`.
    fn parse_org_link(text: &str, start: usize) -> Option<(String, String, usize)> {
        if !text[start..].starts_with("[[") {
            return None;
        }
        let after_open = start + 2;
        let rest = &text[after_open..];
        let (target_end, has_description) = Self::find_link_target_end(rest)?;
        let url = &rest[..target_end];
        if !has_description {
            return Some((url.to_string(), url.to_string(), after_open + target_end + 2));
        }
        let desc_begin = after_open + target_end + 2;
        let close = text[desc_begin..].find("]]")?;
        let description = &text[desc_begin..desc_begin + close];
        Some((url.to_string(), description.to_string(), desc_begin + close + 2))
    }

    /// Where the target of a link ends in `rest`, the text after its `[[`, and whether a
    /// description follows: at the first `]]` or `][`.
    fn find_link_target_end(rest: &str) -> Option<(usize, bool)> {
        rest.match_indices(']')
            .find_map(|(index, _)| match rest.as_bytes().get(index + 1) {
                Some(b'[') => Some((index, true)),
                Some(b']') => Some((index, false)),
                _ => None,
            })
    }

    /// Parse `[fn:name]` footnote references from text, returning label names.
    fn find_footnote_references(line: &str) -> Vec<String> {
        let mut refs = Vec::new();
        let mut search_from = 0;
        while let Some(pos) = line[search_from..].find("[fn:") {
            let abs_pos = search_from + pos;
            if let Some(close) = line[abs_pos..].find(']') {
                let label = &line[abs_pos + 4..abs_pos + close];
                if !label.is_empty() {
                    refs.push(label.to_string());
                }
                search_from = abs_pos + close + 1;
            } else {
                break;
            }
        }
        refs
    }

    /// Build an `InternalDocument` from Org Mode source text.
    ///
    /// Handles headings, paragraphs, lists, code blocks, tables, inline links,
    /// and footnote references.
    #[cfg(test)]
    pub(crate) fn build_internal_document(org_text: &str) -> InternalDocument {
        let mut budget = SecurityBudget::with_defaults();
        Self::build_internal_document_with_budget(org_text, &mut budget)
    }

    /// [`Self::build_internal_document`] with a caller-supplied security budget.
    fn build_internal_document_with_budget(org_text: &str, budget: &mut SecurityBudget) -> InternalDocument {
        let mut b = InternalDocumentBuilder::new("orgmode");
        let lines: Vec<&str> = org_text.lines().collect();
        let mut i = 0;

        let mut metadata_entries: Vec<(String, String)> = Vec::new();
        while i < lines.len() {
            let trimmed = lines[i].trim();
            if let Some(rest) = trimmed.strip_prefix("#+") {
                let rest_upper = rest.to_ascii_uppercase();
                if rest_upper.starts_with("BEGIN") || rest_upper.starts_with("END") {
                    break;
                }
                if let Some((key, val)) = rest.split_once(':') {
                    let key_upper = key.trim().to_uppercase();
                    // `#+CAPTION:`/`#+NAME:` are body-level affiliated keywords that attach to
                    // the immediately-following element (image link, table, ...), not
                    // document-level preamble metadata — hand them to the body loop below
                    // instead of swallowing them into `metadata_entries`.
                    if key_upper == "CAPTION" || key_upper == "NAME" {
                        break;
                    }
                    let value = val.trim().to_string();
                    if !value.is_empty() {
                        if key_upper == "INCLUDE" {
                            // Recorded as preamble metadata below, but the referenced file's
                            // content itself is never read by this single-file parser (#171).
                            b.add_warning(crate::core::diagnostics::warning(
                                ORGMODE_WARNING_SOURCE,
                                format!(
                                    "'#+INCLUDE: {value}' references an external file that was not read; \
                                     its content is missing from the extracted text"
                                ),
                            ));
                        }
                        metadata_entries.push((key_upper, value));
                    }
                }
                i += 1;
                continue;
            }
            if !trimmed.is_empty() {
                break;
            }
            i += 1;
        }
        if !metadata_entries.is_empty() {
            b.push_metadata_block(&metadata_entries, None);
        }

        let mut pending_caption: Option<String> = None;
        let mut pending_name: Option<String> = None;
        let mut warned_table_cells = false;
        let mut no_comment_closers_remain = false;

        while i < lines.len() {
            let trimmed = lines[i].trim();

            if !trimmed.is_empty()
                && (pending_caption.is_some() || pending_name.is_some())
                && !Self::is_caption_keyword_line(trimmed)
                && !Self::is_caption_target_line(trimmed)
            {
                // The buffered `#+CAPTION:`/`#+NAME:` line was not immediately followed by an
                // element that can carry it (image link or table); drop it rather than
                // mis-attaching it to an unrelated, later element.
                pending_caption = None;
                pending_name = None;
            }

            // A comment line (`#` alone or followed by whitespace) is not document text
            if Self::is_comment_line(trimmed) {
                i += 1;
                continue;
            }

            // A comment block is never exported. Its delimiters match in any case, and only an
            // exact `#+END_COMMENT` line closes it; without one the opener is not a block and
            // the lines after it are read as usual.
            if trimmed
                .split_whitespace()
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("#+BEGIN_COMMENT"))
            {
                let close = if no_comment_closers_remain {
                    None
                } else {
                    (i + 1..lines.len()).find(|&j| lines[j].trim().eq_ignore_ascii_case("#+END_COMMENT"))
                };
                // A failed search also rules out closers for every later opener. ~keep
                no_comment_closers_remain = close.is_none();
                i = close.map_or(i + 1, |j| j + 1);
                continue;
            }

            if trimmed.starts_with("#+")
                && !trimmed.starts_with("#+BEGIN")
                && !trimmed.starts_with("#+begin")
                && !trimmed.starts_with("#+END")
                && !trimmed.starts_with("#+end")
            {
                if let Some((key, val)) = trimmed[2..].split_once(':') {
                    let key_upper = key.trim().to_ascii_uppercase();
                    let value = val.trim();
                    if key_upper == "CAPTION" && !value.is_empty() {
                        pending_caption = Some(match pending_caption.take() {
                            Some(existing) => format!("{existing} {value}"),
                            None => value.to_string(),
                        });
                    } else if key_upper == "NAME" && !value.is_empty() {
                        pending_name = Some(value.to_string());
                    } else if key_upper == "INCLUDE" && !value.is_empty() {
                        // `#+INCLUDE: "file.org"` inlines another file's rendered content at
                        // this point. This parser works on a single in-memory document and
                        // never resolves the reference, so the referenced file's content is
                        // always missing from the extracted text (#171).
                        b.add_warning(crate::core::diagnostics::warning(
                            ORGMODE_WARNING_SOURCE,
                            format!(
                                "'#+INCLUDE: {value}' references an external file that was not read; \
                                 its content is missing from the extracted text"
                            ),
                        ));
                    }
                }
                i += 1;
                continue;
            }

            if trimmed == ":PROPERTIES:" {
                let mut props: Vec<(String, String)> = Vec::new();
                i += 1;
                while i < lines.len() {
                    let pt = lines[i].trim();
                    if pt == ":END:" {
                        i += 1;
                        break;
                    }
                    if pt.starts_with(':')
                        && pt.len() > 1
                        && let Some(colon2) = pt[1..].find(':')
                    {
                        let key = pt[1..1 + colon2].to_string();
                        let value = pt[2 + colon2..].trim().to_string();
                        if !key.is_empty() {
                            props.push((key, value));
                        }
                    }
                    i += 1;
                }
                if !props.is_empty() {
                    b.push_metadata_block(&props, None);
                }
                continue;
            }

            if trimmed.starts_with('*') {
                let mut level: u8 = 0;
                for ch in trimmed.chars() {
                    if ch == '*' {
                        level += 1;
                    } else {
                        break;
                    }
                }
                if level > 0 && trimmed.len() > level as usize && trimmed.as_bytes()[level as usize] == b' ' {
                    let raw_heading = trimmed[level as usize + 1..].trim();
                    if !raw_heading.is_empty() {
                        let todo_keywords = ["TODO", "DONE", "NEXT", "WAITING", "CANCELLED", "CANCELED"];
                        let mut heading_text = raw_heading;
                        for kw in &todo_keywords {
                            if heading_text.starts_with(kw) {
                                let after = &heading_text[kw.len()..];
                                if after.is_empty() || after.starts_with(' ') {
                                    heading_text = after.trim_start();
                                    break;
                                }
                            }
                        }
                        // A priority cookie (`[#A]`, `[#1]`) follows the keyword and is not heading text.
                        // The space after it is kept so that tags right after it (`[#A] :tag:`) are
                        // still found by the ` :` search below.
                        if let Some(rest) = heading_text.strip_prefix("[#")
                            && let Some(close) = rest.find(']')
                            && is_priority_cookie(&rest[..close])
                            && (rest.len() == close + 1 || rest[close + 1..].starts_with(' '))
                        {
                            heading_text = &rest[close + 1..];
                        }
                        if let Some(tag_start) = heading_text.rfind(" :") {
                            let potential_tags = &heading_text[tag_start + 1..];
                            if potential_tags.ends_with(':') && potential_tags.len() > 2 {
                                heading_text = &heading_text[..tag_start];
                            }
                        }
                        let heading_text = heading_text.trim();
                        let (stripped, annotations) = Self::parse_block_text(&mut b, heading_text);
                        let idx = b.push_heading(level, &stripped, None, None);
                        if !annotations.is_empty() {
                            b.set_annotations(idx, annotations);
                        }
                        Self::extract_internal_links(heading_text, idx, &mut b);
                    }
                    i += 1;
                    continue;
                }
            }

            if trimmed.starts_with("#+BEGIN_SRC") || trimmed.starts_with("#+begin_src") {
                let language: Option<&str> = trimmed.split_whitespace().nth(1);
                i += 1;
                let mut code_content = String::new();
                while i < lines.len() {
                    let t = lines[i].trim();
                    if t.starts_with("#+END_SRC") || t.starts_with("#+end_src") {
                        i += 1;
                        break;
                    }
                    if !code_content.is_empty() {
                        code_content.push('\n');
                    }
                    code_content.push_str(lines[i]);
                    i += 1;
                }
                b.push_code(code_content.trim_end(), language, None, None);
                continue;
            }

            if trimmed.starts_with("#+BEGIN_QUOTE") || trimmed.starts_with("#+begin_quote") {
                b.push_quote_start();
                i += 1;
                while i < lines.len() {
                    let t = lines[i].trim();
                    if t.starts_with("#+END_QUOTE") || t.starts_with("#+end_quote") {
                        i += 1;
                        break;
                    }
                    if !t.is_empty() {
                        // A quote keeps its lines separate, so only math that fits
                        // on one line leaves the text here.
                        let (line_text, display_math) = Self::split_display_math(t);
                        Self::push_display_math(&mut b, &display_math);
                        if !line_text.trim().is_empty() {
                            let (text, annotations) = Self::parse_block_text(&mut b, &line_text);
                            let idx = b.push_paragraph(&text, annotations, None, None);
                            Self::extract_internal_links(&line_text, idx, &mut b);
                        }
                    }
                    i += 1;
                }
                b.push_quote_end();
                continue;
            }

            if Self::is_fixed_width_line(trimmed) {
                Self::push_fixed_width_block(&mut b, &lines, &mut i, 0);
                continue;
            }

            if trimmed.starts_with("#+BEGIN_EXAMPLE") || trimmed.starts_with("#+begin_example") {
                i += 1;
                let mut block_content = String::new();
                while i < lines.len() {
                    let t = lines[i].trim();
                    if t.starts_with("#+END_EXAMPLE") || t.starts_with("#+end_example") {
                        i += 1;
                        break;
                    }
                    if !block_content.is_empty() {
                        block_content.push('\n');
                    }
                    block_content.push_str(lines[i]);
                    i += 1;
                }
                b.push_code(block_content.trim_end(), None, None, None);
                continue;
            }

            if trimmed.starts_with("#+BEGIN_") || trimmed.starts_with("#+begin_") {
                let block_type = trimmed
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .strip_prefix("#+BEGIN_")
                    .or_else(|| trimmed.split_whitespace().next().unwrap_or("").strip_prefix("#+begin_"))
                    .unwrap_or("UNKNOWN")
                    .to_string();
                let end_marker_upper = format!("#+END_{}", block_type);
                let end_marker_lower = end_marker_upper.to_lowercase();
                i += 1;
                let mut block_content = String::new();
                while i < lines.len() {
                    let t = lines[i].trim();
                    if t.starts_with(&end_marker_upper) || t.starts_with(&end_marker_lower) {
                        i += 1;
                        break;
                    }
                    if !block_content.is_empty() {
                        block_content.push('\n');
                    }
                    block_content.push_str(lines[i]);
                    i += 1;
                }
                b.push_raw_block("orgmode", block_content.trim_end(), None);
                continue;
            }

            if trimmed.starts_with('|') && trimmed.ends_with('|') {
                let (table_idx, truncated) = Self::parse_org_table(&mut b, &lines, &mut i, budget);
                if let Some(element_idx) = table_idx {
                    Self::attach_pending_caption_and_name(&mut b, element_idx, &mut pending_caption, &mut pending_name);
                }
                if truncated && !warned_table_cells {
                    warned_table_cells = true;
                    let max = budget.max_table_cells();
                    b.add_warning(crate::core::diagnostics::warning(
                        ORGMODE_WARNING_SOURCE,
                        format!(
                            "Org table cells, including padding to the widest row, exceeded the {max}-cell limit \
                             (`security_limits.max_table_cells`); the table stopped at the limit and remaining rows \
                             were dropped"
                        ),
                    ));
                }
                continue;
            }

            if !trimmed.is_empty() && Self::is_org_list_item(trimmed) {
                let is_ordered = Self::is_org_ordered_item(trimmed);
                b.push_list(is_ordered);
                let list_indent = Self::indent_width(lines[i]);
                while i < lines.len() {
                    let t = lines[i].trim();
                    if t.is_empty() {
                        break;
                    }
                    if Self::is_org_list_item(t) {
                        let item_text = Self::strip_list_prefix(t);
                        let mut item_parts: Vec<&str> = vec![item_text];
                        i += 1;
                        while i < lines.len() {
                            let raw_next = lines[i];
                            let next_t = raw_next.trim();
                            if next_t.is_empty() || Self::is_org_list_item(next_t) || Self::is_structural_start(next_t)
                            {
                                break;
                            }
                            if raw_next.starts_with(' ') || raw_next.starts_with('\t') {
                                item_parts.push(next_t);
                                i += 1;
                            } else {
                                break;
                            }
                        }
                        let joined_item = item_parts.join(" ");
                        let (joined_item, display_math) = Self::split_display_math(&joined_item);
                        Self::push_display_math(&mut b, &display_math);
                        if !joined_item.trim().is_empty() {
                            let (text, annotations) = Self::parse_block_text(&mut b, &joined_item);
                            let idx = b.push_list_item(&text, is_ordered, annotations, None, None);
                            Self::extract_internal_links(&joined_item, idx, &mut b);
                        }
                    } else if Self::is_fixed_width_line(t) && Self::indent_width(lines[i]) > list_indent {
                        // Indented past the list's markers, so part of the item: the list stays open ~keep
                        Self::push_fixed_width_block(&mut b, &lines, &mut i, list_indent + 1);
                    } else {
                        break;
                    }
                }
                b.end_list();
                continue;
            }

            if trimmed.starts_with("[fn:") {
                if let Some(close) = trimmed.find(']') {
                    let name = &trimmed[4..close];
                    if !name.is_empty() {
                        let def_text = trimmed[close + 1..].trim();
                        if !def_text.is_empty() {
                            let (text, annotations) = Self::parse_block_text(&mut b, def_text);
                            let idx = b.push_footnote_definition_with_annotations(&text, annotations, name, None);
                            Self::extract_internal_links(def_text, idx, &mut b);
                        }
                    }
                }
                i += 1;
                continue;
            }

            if !trimmed.is_empty() {
                if let Some((url, display, consumed_to)) = Self::parse_org_link(trimmed, 0)
                    && consumed_to == trimmed.len()
                    && Self::is_image_url(&url)
                {
                    use crate::types::document_structure::ContentLayer;
                    use crate::types::internal::{ElementKind, InternalElement, InternalElementId};
                    let alt = if display == url { String::new() } else { display.clone() };
                    let kind = ElementKind::Image { image_index: u32::MAX };
                    let id = InternalElementId::generate(kind.discriminant(), &alt, None, 0);
                    let element_idx = b.push_element(InternalElement {
                        id,
                        kind,
                        text: alt,
                        depth: 0,
                        page: None,
                        bbox: None,
                        layer: ContentLayer::Body,
                        annotations: Vec::new(),
                        attributes: None,
                        anchor: None,
                        ocr_geometry: None,
                        ocr_source_spans: Vec::new(),
                        without_table_lines: None,
                        source: None,
                        ocr_confidence: None,
                        ocr_rotation: None,
                    });
                    Self::attach_pending_caption_and_name(&mut b, element_idx, &mut pending_caption, &mut pending_name);
                    let label = if display == url { None } else { Some(display) };
                    b.push_uri(ExtractedUri::image(&url, label));
                    i += 1;
                    continue;
                }

                let mut para_raw_lines: Vec<&str> = vec![trimmed];
                let mut next = i + 1;
                while next < lines.len() {
                    let next_trimmed = lines[next].trim();
                    if next_trimmed.is_empty() || Self::is_structural_start(next_trimmed) {
                        break;
                    }
                    if let Some((url, _, consumed_to)) = Self::parse_org_link(next_trimmed, 0)
                        && consumed_to == next_trimmed.len()
                        && Self::is_image_url(&url)
                    {
                        break;
                    }
                    para_raw_lines.push(next_trimmed);
                    next += 1;
                }

                let joined_raw = para_raw_lines.join(" ");
                // Math leaves the text before the markup parser runs: Org markup
                // characters (`_`, `/`, `=`) also occur inside LaTeX.
                let (joined_raw, display_math) = Self::split_display_math(&joined_raw);
                Self::push_display_math(&mut b, &display_math);
                if joined_raw.trim().is_empty() {
                    i = next;
                    continue;
                }

                let footnote_refs = Self::find_footnote_references(&joined_raw);
                let (stripped, annotations) = Self::parse_block_text(&mut b, &joined_raw);

                let idx = b.push_paragraph(&stripped, annotations, None, None);

                for fref in &footnote_refs {
                    let ref_idx = b.push_footnote_ref(&format!("[fn:{}]", fref), fref, None);
                    let _ = ref_idx;
                }

                Self::extract_internal_links(&joined_raw, idx, &mut b);

                i = next;
                continue;
            }

            i += 1;
        }

        b.build()
    }

    /// Parse the contiguous Org table at `lines[*i]`, charging each row's padded cell count
    /// (rows × widest accepted row) to `budget` (`security_limits.max_table_cells`).
    ///
    /// Stops the table at the first row that would exceed the remaining budget and consumes the
    /// rest of the table block without retaining it. Returns the created table element, if any,
    /// and whether the table was truncated.
    fn parse_org_table(
        b: &mut InternalDocumentBuilder,
        lines: &[&str],
        i: &mut usize,
        budget: &mut SecurityBudget,
    ) -> (Option<u32>, bool) {
        let mut table_cells: Vec<Vec<String>> = Vec::new();
        let mut has_header_separator = false;
        let mut widest_row = 0usize;
        let mut charged_cells = 0usize;
        let mut stopped = false;

        while *i < lines.len() {
            let t = lines[*i].trim();
            if !t.starts_with('|') || !t.ends_with('|') {
                break;
            }
            if Self::is_org_table_horizontal_line(t) {
                has_header_separator |= !table_cells.is_empty();
                *i += 1;
                continue;
            }
            if stopped {
                *i += 1;
                continue;
            }
            // Counted before they are stored, so a row beyond the budget allocates nothing.
            let cells = t
                .strip_prefix('|')
                .and_then(|row| row.strip_suffix('|'))
                .unwrap_or_default()
                .split('|')
                .map(str::trim);
            if cells.clone().any(|cell| !cell.is_empty()) {
                let row_count = table_cells.len() + 1;
                let width = widest_row.max(cells.clone().count());
                let Some(needed) = row_count.checked_mul(width) else {
                    stopped = true;
                    *i += 1;
                    continue;
                };
                let growth = needed - charged_cells;
                if growth > budget.remaining_table_cells() {
                    stopped = true;
                } else {
                    budget
                        .add_cells(growth)
                        .expect("table-cell growth fits the remaining budget");
                    charged_cells = needed;
                    widest_row = width;
                    table_cells.push(cells.map(str::to_string).collect());
                }
            }
            *i += 1;
        }

        let table_idx = (!table_cells.is_empty()).then(|| Self::push_org_table(b, table_cells, has_header_separator));
        (table_idx, stopped)
    }

    /// Push an Org table while preserving whether the source declared a header separator.
    ///
    /// Returns the index of the created `Table` element so callers can attach a preceding
    /// `#+CAPTION:`/`#+NAME:` affiliated keyword to it (see `attach_pending_caption_and_name`).
    fn push_org_table(b: &mut InternalDocumentBuilder, mut cells: Vec<Vec<String>>, has_header: bool) -> u32 {
        let mut cell_annotations = Vec::new();
        let mut internal_links = Vec::new();
        for (row, cells) in cells.iter_mut().enumerate() {
            for (col, cell) in cells.iter_mut().enumerate() {
                let (text, annotations) = Self::parse_block_text(b, cell);
                cell_annotations.extend(
                    annotations
                        .into_iter()
                        .map(|annotation| crate::types::TableCellAnnotation {
                            row: row as u32,
                            col: col as u32,
                            annotation,
                        }),
                );
                if cell.contains("[[") {
                    internal_links.push(std::mem::replace(cell, text));
                } else {
                    *cell = text;
                }
            }
        }
        let columns = has_header.then(|| cells[0].clone());
        let table = Table {
            cells,
            columns,
            has_header,
            cell_annotations,
            ..Default::default()
        };
        let idx = b.push_table(table, None, None);
        for source in internal_links {
            Self::extract_internal_links(&source, idx, b);
        }
        idx
    }

    /// Check whether a trimmed line is a `#+CAPTION:` or `#+NAME:` affiliated keyword line.
    /// Used to decide whether a still-pending caption/name should keep being carried forward
    /// to a subsequent line (multi-line captions, or a `#+NAME:` line following `#+CAPTION:`).
    fn is_caption_keyword_line(trimmed: &str) -> bool {
        let Some(rest) = trimmed.strip_prefix("#+") else {
            return false;
        };
        let Some((key, _)) = rest.split_once(':') else {
            return false;
        };
        matches!(key.trim().to_ascii_uppercase().as_str(), "CAPTION" | "NAME")
    }

    /// Pull display math out of a block of Org text.
    ///
    /// Returns the text without its math and the LaTeX of every fragment removed,
    /// in the order the fragments appeared. Org writes display math as `\[...\]`,
    /// `$$...$$`, or a LaTeX math environment, and each becomes a formula element.
    /// Inline math (`\(...\)`, `$...$`) stays in the text, as it does for
    /// markdown: it belongs to the sentence around it.
    fn split_display_math(raw: &str) -> (String, Vec<String>) {
        let mut rest = raw;
        let mut text = String::new();
        let mut formulas: Vec<String> = Vec::new();

        let mut missing = MissingMathClosers::default();

        while let Some((start, latex, resume)) = Self::next_display_math(rest, &mut missing) {
            text.push_str(&rest[..start]);
            formulas.push(latex);
            rest = &rest[resume..];
        }
        if formulas.is_empty() {
            return (raw.to_string(), formulas);
        }
        text.push_str(rest);

        (text.split_whitespace().collect::<Vec<_>>().join(" "), formulas)
    }

    /// Locate the first display-math fragment in `text`.
    ///
    /// Returns its start offset, its LaTeX, and the offset just past its closing
    /// delimiter. An unclosed fragment is not math: the text keeps it.
    fn next_display_math(text: &str, missing: &mut MissingMathClosers) -> Option<(usize, String, usize)> {
        let mut search = 0;
        while search < text.len() {
            let rel = text[search..].find(['\\', '$'])?;
            let start = search + rel;
            let tail = &text[start..];

            if let Some(body) = tail.strip_prefix("\\[") {
                if !missing.bracket {
                    match body.find("\\]") {
                        Some(end) => return Some((start, body[..end].trim().to_string(), start + 2 + end + 2)),
                        None => missing.bracket = true,
                    }
                }
            } else if let Some(body) = tail.strip_prefix("$$") {
                if !missing.dollars {
                    match body.find("$$") {
                        Some(end) => return Some((start, body[..end].trim().to_string(), start + 2 + end + 2)),
                        None => missing.dollars = true,
                    }
                }
            } else if let Some(body) = tail.strip_prefix("\\begin{")
                && let Some(name_end) = body.bytes().take(MAX_MATH_NAME_LEN).position(|byte| byte == b'}')
            {
                let name = &body[..name_end];
                if crate::extractors::latex::is_math_environment(name)
                    && !missing.environments.iter().any(|unclosed| unclosed == name)
                {
                    let closing = format!("\\end{{{name}}}");
                    match body.find(&closing) {
                        Some(end) => {
                            let inner = &body[name_end + 1..end];
                            let latex = format!("\\begin{{{name}}}{inner}\\end{{{name}}}");
                            return Some((start, latex, start + 7 + end + closing.len()));
                        }
                        None => missing.environments.push(name.to_string()),
                    }
                }
            }

            search = start + 1;
        }
        None
    }

    /// Emit a formula element per LaTeX fragment, in order.
    fn push_display_math(b: &mut InternalDocumentBuilder, formulas: &[String]) {
        for latex in formulas {
            if !latex.is_empty() {
                b.push_formula(latex, None, None);
            }
        }
    }

    /// Check whether a trimmed line starts an element that Org "affiliated keywords"
    /// (`#+CAPTION:`, `#+NAME:`) can attach to: an image link or a table row.
    fn is_caption_target_line(trimmed: &str) -> bool {
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            return true;
        }
        if let Some((_, _, consumed_to)) = Self::parse_org_link(trimmed, 0)
            && consumed_to == trimmed.len()
        {
            return true;
        }
        false
    }

    /// Attach any buffered `#+CAPTION:` / `#+NAME:` affiliated keywords to the element at
    /// `element_idx`, consuming (`take`-ing) them so they are not applied a second time.
    fn attach_pending_caption_and_name(
        b: &mut InternalDocumentBuilder,
        element_idx: u32,
        pending_caption: &mut Option<String>,
        pending_name: &mut Option<String>,
    ) {
        if let Some(caption) = pending_caption.take() {
            let mut attributes: AHashMap<String, String> = AHashMap::default();
            attributes.insert("caption".to_string(), caption);
            b.set_attributes(element_idx, attributes);
        }
        if let Some(name) = pending_name.take() {
            b.set_anchor(element_idx, name);
        }
    }

    fn is_org_table_horizontal_line(line: &str) -> bool {
        let Some(inner) = line.trim().strip_prefix('|').and_then(|line| line.strip_suffix('|')) else {
            return false;
        };

        inner
            .split('+')
            .all(|segment| !segment.is_empty() && segment.bytes().all(|byte| byte == b'-'))
    }

    /// Extract internal org links from a line and add relationships.
    fn extract_internal_links(line: &str, source_idx: u32, b: &mut InternalDocumentBuilder) {
        let mut search_from = 0;
        while let Some(pos) = line[search_from..].find("[[") {
            let abs_pos = search_from + pos;
            let after = &line[abs_pos + 2..];
            let close = match Self::find_link_target_end(after) {
                Some((desc_start, true)) => after[desc_start + 2..]
                    .find("]]")
                    .map(|close| desc_start + 2 + close + 2),
                Some((target_end, false)) => Some(target_end + 2),
                None => None,
            };

            if let Some(consumed) = close {
                let link_content = &after[..consumed - 2];
                let url_part = if let Some(sep) = link_content.find("][") {
                    &link_content[..sep]
                } else {
                    link_content
                };

                if let Some(anchor) = url_part.strip_prefix('#') {
                    b.push_relationship(
                        source_idx,
                        RelationshipTarget::Key(anchor.to_string()),
                        RelationshipKind::InternalLink,
                    );
                } else if let Some(heading) = url_part.strip_prefix('*') {
                    b.push_relationship(
                        source_idx,
                        RelationshipTarget::Key(heading.to_string()),
                        RelationshipKind::InternalLink,
                    );
                }

                search_from = abs_pos + 2 + consumed;
            } else {
                break;
            }
        }
    }

    /// Check if a trimmed line starts a new structural element (heading, block, table, list, etc.).
    /// Used to determine paragraph continuation boundaries.
    fn is_structural_start(trimmed: &str) -> bool {
        if trimmed.starts_with('*') {
            let mut level: u8 = 0;
            for ch in trimmed.chars() {
                if ch == '*' {
                    level += 1;
                } else {
                    break;
                }
            }
            if level > 0 && trimmed.len() > level as usize && trimmed.as_bytes()[level as usize] == b' ' {
                return true;
            }
        }
        if trimmed.starts_with("#+BEGIN")
            || trimmed.starts_with("#+begin")
            || trimmed.starts_with("#+END")
            || trimmed.starts_with("#+end")
        {
            return true;
        }
        if trimmed.starts_with("#+") {
            return true;
        }
        if trimmed == ":PROPERTIES:" || trimmed == ":END:" {
            return true;
        }
        // A comment line is an element of its own, so it ends the paragraph above it
        if Self::is_comment_line(trimmed) {
            return true;
        }
        if Self::is_fixed_width_line(trimmed) {
            return true;
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            return true;
        }
        if Self::is_org_list_item(trimmed) {
            return true;
        }
        if trimmed.starts_with("[fn:") {
            return true;
        }
        false
    }

    /// Check if a trimmed line is an Org fixed-width line: `:` alone or followed by a space.
    /// Drawer lines such as `:PROPERTIES:` are not.
    fn is_fixed_width_line(trimmed: &str) -> bool {
        trimmed == ":" || trimmed.starts_with(": ")
    }

    /// Bytes of leading whitespace.
    fn indent_width(line: &str) -> usize {
        line.len() - line.trim_start().len()
    }

    /// Push the consecutive fixed-width lines at `lines[*i]` that are indented at least
    /// `min_indent` as one example block, without the `: ` prefix, and advance past them.
    ///
    /// Empty `:` lines are kept, except at the end of the block, where they add nothing to the
    /// example. A block of only empty lines is dropped.
    fn push_fixed_width_block(b: &mut InternalDocumentBuilder, lines: &[&str], i: &mut usize, min_indent: usize) {
        let mut content = Vec::new();
        while let Some(line) = lines.get(*i).copied() {
            if !Self::is_fixed_width_line(line.trim()) || Self::indent_width(line) < min_indent {
                break;
            }
            content.push(line.trim_start().strip_prefix(": ").unwrap_or(""));
            *i += 1;
        }
        let content = content.join("\n");
        let content = content.trim_end_matches('\n');
        if !content.is_empty() {
            b.push_code(content, None, None, None);
        }
    }

    /// Check if a trimmed line is an Org comment: `#` alone or followed by whitespace.
    /// `#+KEYWORD` lines and `#tag`-like text are not comments.
    fn is_comment_line(trimmed: &str) -> bool {
        trimmed == "#"
            || trimmed
                .strip_prefix('#')
                .is_some_and(|rest| rest.starts_with([' ', '\t']))
    }

    /// Check if a line is an Org list item.
    fn is_org_list_item(line: &str) -> bool {
        let t = line.trim_start();
        if t.starts_with("- ") || t.starts_with("+ ") {
            return true;
        }
        if let Some(space_pos) = t.find(' ')
            && space_pos > 0
            && space_pos < 5
        {
            let prefix = &t[..space_pos];
            if (prefix.ends_with('.') || prefix.ends_with(')'))
                && prefix[..prefix.len() - 1].chars().all(|c| c.is_numeric())
            {
                return true;
            }
        }
        false
    }

    /// Check if a list item is ordered.
    fn is_org_ordered_item(line: &str) -> bool {
        let t = line.trim_start();
        if let Some(space_pos) = t.find(' ')
            && space_pos > 0
            && space_pos < 5
        {
            let prefix = &t[..space_pos];
            return (prefix.ends_with('.') || prefix.ends_with(')'))
                && prefix[..prefix.len() - 1].chars().all(|c| c.is_numeric());
        }
        false
    }

    /// Strip list prefix (-, +, 1., 1)) from a list item line.
    fn strip_list_prefix(line: &str) -> &str {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("+ ")) {
            return rest;
        }
        if let Some(space_pos) = t.find(' ') {
            return &t[space_pos + 1..];
        }
        t
    }

    /// Check if a URL points to an image based on its file extension.
    fn is_image_url(url: &str) -> bool {
        let path = url
            .strip_prefix("file:")
            .unwrap_or(url)
            .split(['?', '#'])
            .next()
            .unwrap_or(url);
        let lower = path.to_ascii_lowercase();
        lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".gif")
            || lower.ends_with(".svg")
            || lower.ends_with(".webp")
            || lower.ends_with(".bmp")
            || lower.ends_with(".tiff")
            || lower.ends_with(".tif")
            || lower.ends_with(".avif")
    }
}

/// True for the inside of an Org priority cookie: one uppercase letter (`A`) or an
/// integer from 0 to 64 (`1`, `64`).
#[cfg(feature = "office")]
fn is_priority_cookie(inner: &str) -> bool {
    match inner.as_bytes() {
        [c] if c.is_ascii_uppercase() => true,
        bytes if (1..=2).contains(&bytes.len()) && bytes.iter().all(u8::is_ascii_digit) => {
            inner.parse::<u8>().is_ok_and(|n| n <= 64)
        }
        _ => false,
    }
}

#[cfg(feature = "office")]
impl Default for OrgModeExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "office")]
impl Plugin for OrgModeExtractor {
    fn name(&self) -> &str {
        "orgmode-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(feature = "office")]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for OrgModeExtractor {
    #[cfg_attr(
        feature = "otel",
        tracing::instrument(
            skip(self, content, config),
            fields(
                { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
                { crate::telemetry::conventions::DOCUMENT_SIZE_BYTES } = content.len(),
            )
        )
    )]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        tracing::debug!(format = "orgmode", size_bytes = content.len(), "extraction starting");
        let mut budget = SecurityBudget::from_config(config);
        budget.account_text(content.len())?;
        let decoded = crate::utils::decode_markup_source(content);
        let decoded_lossily = decoded.replaced_characters;
        let org_text = decoded.text;

        let metadata = Self::extract_metadata(&org_text);

        // Tables are parsed in place inside `build_internal_document` (see `push_org_table`),
        // which produces correctly-positioned table elements. A second `extract_tables` tree walk
        // used to raw-push the same tables again, doubling `counts.tables` in structured output
        // without contributing anything to rendered output.
        let mut doc = Self::build_internal_document_with_budget(&org_text, &mut budget);
        doc.mime_type = mime_type.to_string();
        doc.metadata = metadata;
        if decoded_lossily {
            crate::core::diagnostics::push_lossy_decode_warning(
                &mut doc.processing_warnings,
                ORGMODE_WARNING_SOURCE,
                "Org source",
            );
        }

        tracing::debug!(
            element_count = doc.elements.len(),
            format = "orgmode",
            "extraction complete"
        );
        Ok(doc)
    }

    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        crate::core::path_resolver::extract_file_with_image_resolution(self, path, mime_type, config).await
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["text/org"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(all(test, feature = "office"))]
mod tests {
    use super::*;

    #[test]
    fn test_orgmode_extractor_plugin_interface() {
        let extractor = OrgModeExtractor::new();
        assert_eq!(extractor.name(), "orgmode-extractor");
        assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(extractor.priority(), 50);
        assert!(!extractor.supported_mime_types().is_empty());
    }

    #[test]
    fn should_claim_only_the_canonical_org_type() {
        let extractor = OrgModeExtractor::new();
        assert_eq!(extractor.supported_mime_types(), &["text/org"]);
    }

    #[test]
    fn test_orgmode_extractor_default() {
        let extractor = OrgModeExtractor;
        assert_eq!(extractor.name(), "orgmode-extractor");
    }

    #[test]
    fn test_orgmode_extractor_initialize_shutdown() {
        let extractor = OrgModeExtractor::new();
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    /// The element texts of the document built from `org_text`, one per line.
    fn document_text(org_text: &str) -> String {
        let document = OrgModeExtractor::build_internal_document(org_text);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        texts.join("\n")
    }

    #[test]
    fn test_extract_metadata_with_title() {
        let org_text = "#+TITLE: Test Document\n\nContent here.";
        let metadata = OrgModeExtractor::extract_metadata(org_text);

        assert!(metadata.title.is_some());
    }

    #[test]
    fn test_extract_metadata_with_author() {
        let org_text = "#+AUTHOR: John Doe\n\nContent here.";
        let metadata = OrgModeExtractor::extract_metadata(org_text);

        assert!(metadata.authors.is_some());
    }

    #[test]
    fn test_extract_metadata_with_date() {
        let org_text = "#+DATE: 2024-01-15\n\nContent here.";
        let metadata = OrgModeExtractor::extract_metadata(org_text);

        assert_eq!(metadata.created_at, Some("2024-01-15T00:00:00Z".to_string()));
        assert!(metadata.additional.is_empty(), "{:?}", metadata.additional);
    }

    #[test]
    fn should_read_active_and_inactive_timestamps_as_dates() {
        for (written, created_at) in [
            ("<2024-01-15 Mon>", "2024-01-15T00:00:00Z"),
            ("[2024-01-15 Mon]", "2024-01-15T00:00:00Z"),
            ("<2024-01-15 Mon 10:30 +1w>", "2024-01-15T10:30:00Z"),
            ("[2024-01-15 10:30-11:45]", "2024-01-15T10:30:00Z"),
        ] {
            let metadata = OrgModeExtractor::extract_metadata(&format!("#+DATE: {written}\n"));

            assert_eq!(metadata.created_at.as_deref(), Some(created_at), "{written}");
            assert!(metadata.additional.is_empty(), "{:?}", metadata.additional);
        }
    }

    #[test]
    fn should_keep_a_timestamp_that_names_no_single_day_as_written() {
        for written in ["<2024-13-40 Mon>", "<2024-01-15 Mon>--<2024-01-17 Wed>", "<soon>"] {
            let metadata = OrgModeExtractor::extract_metadata(&format!("#+DATE: {written}\n"));

            assert_eq!(metadata.created_at, None, "{written}");
            assert_eq!(metadata.additional["source_date"], serde_json::json!(written));
        }
    }

    #[test]
    fn test_extract_metadata_with_keywords() {
        let org_text = "#+KEYWORDS: rust, org-mode, parsing\n\nContent here.";
        let metadata = OrgModeExtractor::extract_metadata(org_text);

        assert!(metadata.keywords.is_some());
    }

    #[test]
    fn should_read_metadata_keywords_in_any_case() {
        for org_text in [
            "#+title: Notes\n#+author: Jane Roe\n#+date: 2026-01-05\n#+keywords: rust, org\n",
            "#+Title: Notes\n#+Author: Jane Roe\n#+Date: 2026-01-05\n#+Keywords: rust, org\n",
            "#+TITLE: Notes\n#+AUTHOR: Jane Roe\n#+DATE: 2026-01-05\n#+KEYWORDS: rust, org\n",
        ] {
            let metadata = OrgModeExtractor::extract_metadata(org_text);

            assert_eq!(metadata.title.as_deref(), Some("Notes"), "{org_text:?}");
            assert_eq!(metadata.authors, Some(vec!["Jane Roe".to_string()]), "{org_text:?}");
            assert_eq!(
                metadata.created_at.as_deref(),
                Some("2026-01-05T00:00:00Z"),
                "{org_text:?}"
            );
            assert_eq!(
                metadata.keywords,
                Some(vec!["rust".to_string(), "org".to_string()]),
                "{org_text:?}"
            );
            assert!(
                metadata.additional.is_empty(),
                "{org_text:?}: {:?}",
                metadata.additional
            );
        }
    }

    #[test]
    fn test_extract_content_with_headings() {
        let org_text = "* Heading 1\n\nSome content.\n\n** Heading 2\n\nMore content.";
        let content = document_text(org_text);

        assert!(content.contains("Heading 1"));
        assert!(content.contains("Heading 2"));
        assert!(content.contains("Some content"));
        assert!(content.contains("More content"));
    }

    #[test]
    fn test_extract_content_with_paragraphs() {
        let org_text = "First paragraph.\n\nSecond paragraph.";
        let content = document_text(org_text);

        assert!(content.contains("First paragraph"));
        assert!(content.contains("Second paragraph"));
    }

    /// Regression test: the trait-level `extract_content` used to additionally re-push every
    /// table via the raw, element-less `InternalDocument::push_table`, on top of the correctly
    /// created table element from `build_internal_document`'s `push_org_table`. That created a
    /// duplicate, unreferenced entry in `doc.tables` for every table without changing rendered
    /// output. Assert there is exactly one table, not two.
    #[tokio::test]
    async fn test_orgmode_table_is_not_duplicated_in_structured_output() {
        let org_text = b"| Name | Age |\n| Alice | 30 |\n";
        let extractor = OrgModeExtractor::new();
        let config = ExtractionConfig::default();

        let doc = extractor
            .extract_content(org_text, "text/x-org", &config)
            .await
            .expect("extraction should succeed");

        assert_eq!(doc.tables.len(), 1, "table should not be duplicated: {:?}", doc.tables);
        let table_element_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Table { .. }))
            .count();
        assert_eq!(table_element_count, 1);
    }

    #[test]
    fn test_extract_content_with_lists() {
        let org_text = "- Item 1\n- Item 2\n- Item 3";
        let content = document_text(org_text);

        assert!(content.contains("Item 1"));
        assert!(content.contains("Item 2"));
        assert!(content.contains("Item 3"));
    }

    #[test]
    fn test_cells_to_markdown_format() {
        let cells = vec![
            vec!["Name".to_string(), "Age".to_string()],
            vec!["Alice".to_string(), "30".to_string()],
            vec!["Bob".to_string(), "25".to_string()],
        ];

        let markdown = crate::rendering::common::render_table_markdown(&cells);
        assert!(markdown.contains("Name"));
        assert!(markdown.contains("Age"));
        assert!(markdown.contains("Alice"));
        assert!(markdown.contains("Bob"));
        assert!(markdown.contains("---"));
    }

    #[test]
    fn should_preserve_separator_header_in_structured_and_rendered_org_table() {
        let document = OrgModeExtractor::build_internal_document("| Name | Age |\n|------+-----|\n| Alice | 30 |");
        assert_eq!(document.tables.len(), 1);
        let table = &document.tables[0];

        assert_eq!(
            table.cells,
            vec![
                vec!["Name".to_string(), "Age".to_string()],
                vec!["Alice".to_string(), "30".to_string()],
            ]
        );
        assert_eq!(table.columns, Some(vec!["Name".to_string(), "Age".to_string()]));
        assert!(table.has_header);
        assert_eq!(
            crate::table_to_markdown(table),
            "| Name | Age |\n| --- | --- |\n| Alice | 30 |\n"
        );
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "| Name | Age |\n| --- | --- |\n| Alice | 30 |\n"
        );
    }

    #[test]
    fn should_keep_empty_org_cells_in_their_column() {
        let document = OrgModeExtractor::build_internal_document(
            "| item | jan | feb |\n|------+-----+-----|\n| rent |     | 100 |\n| food | 20  |     |\n|      |     | 5   |\n|      |     |     |\n|\n| a || b |\n| short |",
        );
        assert_eq!(document.tables.len(), 1);
        assert_eq!(
            document.tables[0].cells,
            vec![
                vec!["item", "jan", "feb"],
                vec!["rent", "", "100"],
                vec!["food", "20", ""],
                vec!["", "", "5"],
                vec!["a", "", "b"],
                vec!["short"],
            ]
        );
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "| item | jan | feb |\n| --- | --- | --- |\n| rent |  | 100 |\n| food | 20 |  |\n|  |  | 5 |\n| a |  | b |\n| short |  |  |\n"
        );
    }

    #[test]
    fn should_preserve_data_containing_horizontal_line_substrings() {
        let document = OrgModeExtractor::build_internal_document(
            "| Version | Status |\n|---------+--------|\n| release---candidate | stable |",
        );
        let table = &document.tables[0];

        assert_eq!(
            table.cells,
            vec![
                vec!["Version".to_string(), "Status".to_string()],
                vec!["release---candidate".to_string(), "stable".to_string()],
            ]
        );
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "| Version | Status |\n| --- | --- |\n| release---candidate | stable |\n"
        );
    }

    #[test]
    fn should_preserve_headerless_rows_in_structured_and_rendered_org_table() {
        let document = OrgModeExtractor::build_internal_document("| Alice | 30 |\n| Bob | 40 |");
        assert_eq!(document.tables.len(), 1);
        let table = &document.tables[0];

        assert_eq!(
            table.cells,
            vec![
                vec!["Alice".to_string(), "30".to_string()],
                vec!["Bob".to_string(), "40".to_string()],
            ]
        );
        assert_eq!(table.columns, None);
        assert!(!table.has_header);
        assert_eq!(
            crate::table_to_markdown(table),
            "|  |  |\n| --- | --- |\n| Alice | 30 |\n| Bob | 40 |\n"
        );
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "|  |  |\n| --- | --- |\n| Alice | 30 |\n| Bob | 40 |\n"
        );
    }

    /// #5015: many short rows followed by one wide row pad every row to the wide row's width.
    /// The budget accepts all short rows, then rejects the wide row because its padded total
    /// (1001 rows × 1000 columns) exceeds the cell budget; only the short rows remain.
    #[tokio::test]
    async fn should_stop_an_org_table_when_padded_rows_exceed_max_table_cells() {
        let n = 1000;
        let org_text = format!("{}{}|", "| a |\n".repeat(n), "|a".repeat(n));
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_table_cells: 100_000,
                ..Default::default()
            }),
            ..Default::default()
        };

        let doc = OrgModeExtractor::new()
            .extract_content(org_text.as_bytes(), "text/x-org", &config)
            .await
            .expect("extraction should truncate the table instead of failing");

        assert_eq!(doc.tables.len(), 1);
        assert_eq!(
            doc.tables[0].cells.len(),
            n,
            "the short rows fit the budget and the wide row is rejected"
        );
        assert!(
            doc.tables[0].cells.iter().all(|row| row.len() == 1 && row[0] == "a"),
            "only the short rows remain and the wide row is absent"
        );
        let markdown = crate::rendering::render_markdown(&doc);
        assert!(
            markdown.len() < 10_000,
            "output must stay bounded, got {} bytes",
            markdown.len()
        );
        let warnings = orgmode_warnings(&doc);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("security_limits.max_table_cells"),
            "warning must name the limit, got {warnings:?}"
        );
    }

    /// #5015: empty cells take the same place in the padded table as filled ones.
    #[tokio::test]
    async fn should_charge_empty_org_cells_to_max_table_cells() {
        for (max_table_cells, tables, warnings) in [(4, 1, 0), (3, 0, 1)] {
            let config = ExtractionConfig {
                security_limits: Some(crate::extractors::security::SecurityLimits {
                    max_table_cells,
                    ..Default::default()
                }),
                ..Default::default()
            };

            let doc = OrgModeExtractor::new()
                .extract_content(b"| a |  |  |  |\n", "text/x-org", &config)
                .await
                .expect("extraction should truncate the table instead of failing");

            assert_eq!(doc.tables.len(), tables, "limit {max_table_cells}");
            let found = orgmode_warnings(&doc);
            assert_eq!(found.len(), warnings, "limit {max_table_cells}: {found:?}");
            assert!(
                found.iter().all(|w| w.contains("security_limits.max_table_cells")),
                "{found:?}"
            );
        }
    }

    #[tokio::test]
    async fn should_preserve_a_normal_org_table_within_max_table_cells() {
        let org_text = b"| Name | Age |\n|------+-----|\n| Alice | 30 |\n";
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_table_cells: 4,
                ..Default::default()
            }),
            ..Default::default()
        };

        let doc = OrgModeExtractor::new()
            .extract_content(org_text, "text/x-org", &config)
            .await
            .expect("extraction should succeed");

        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].cells.len(), 2);
        assert!(orgmode_warnings(&doc).is_empty(), "{:?}", orgmode_warnings(&doc));
        assert_eq!(
            crate::rendering::render_markdown(&doc),
            "| Name | Age |\n| --- | --- |\n| Alice | 30 |\n"
        );
    }

    #[test]
    fn test_orgmode_extractor_supported_mime_types() {
        let extractor = OrgModeExtractor::new();
        assert_eq!(extractor.supported_mime_types(), &["text/org"]);
    }

    #[test]
    fn test_link_with_description() {
        let org_text = r#"* Links Test

[[http://att.com/][AT&T]]
"#;
        let content = document_text(org_text);

        assert!(content.contains("AT&T"), "Should contain link description 'AT&T'");
    }

    #[test]
    fn test_link_without_description() {
        let org_text = r#"* Links Test

[[https://example.com]]
"#;
        let content = document_text(org_text);

        assert!(
            content.contains("example.com"),
            "Should contain link path when no description provided"
        );
    }

    #[test]
    fn test_link_with_ampersand_in_description() {
        let org_text = r#"* Company Links

[[http://att.com/][AT&T Company]]
"#;
        let content = document_text(org_text);

        assert!(
            content.contains("AT&T"),
            "Should preserve ampersand in link description"
        );
    }

    #[test]
    fn test_multiple_links_with_mixed_descriptions() {
        let org_text = r#"* Multiple Links

[[https://example.com][Example Link]]

[[https://example.org]]

[[mailto:test@example.com][Contact]]
"#;
        let content = document_text(org_text);

        assert!(content.contains("Example Link"));
        assert!(content.contains("example.org"));
        assert!(content.contains("Contact"));
    }

    #[test]
    fn test_link_description_priority_over_url() {
        let org_text = r#"[[http://att.com/][AT&T]]"#;
        let content = document_text(org_text);

        assert!(content.contains("AT&T"), "Description should be prioritized over URL");
        assert!(
            !content.contains("[["),
            "Raw org link syntax should be stripped by inline markup processing"
        );
    }

    #[test]
    fn test_heading_drops_the_priority_cookie() {
        let headings = |src: &str| -> Vec<String> {
            OrgModeExtractor::build_internal_document(src)
                .elements
                .iter()
                .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Heading { .. }))
                .map(|e| e.text.clone())
                .collect()
        };
        assert_eq!(headings("* TODO [#A] Task :tag:\n"), ["Task"]);
        assert_eq!(headings("** [#B] Plain\n"), ["Plain"]);
        assert_eq!(headings("* DONE [#1] Numbered\n"), ["Numbered"]);
        assert_eq!(headings("* [#64] Lowest\n"), ["Lowest"]);
        // Tags right after the cookie are still split off, and a cookie-only heading is empty.
        assert_eq!(headings("* [#A] :tag:\n"), [""]);
        assert_eq!(headings("* TODO [#A] :work:urgent:\n"), [""]);
        assert_eq!(headings("* [#A]\n"), [""]);
        // Brackets that are not a priority cookie stay.
        assert_eq!(headings("* [#ABC] not a cookie\n"), ["[#ABC] not a cookie"]);
        assert_eq!(headings("* [#a] lowercase\n"), ["[#a] lowercase"]);
        assert_eq!(headings("* [#ab] two letters\n"), ["[#ab] two letters"]);
        assert_eq!(headings("* [#65] out of range\n"), ["[#65] out of range"]);
        assert_eq!(headings("* [2024-01-01] dated\n"), ["[2024-01-01] dated"]);
    }

    #[test]
    fn test_heading_link_is_read_as_a_link() {
        let doc = OrgModeExtractor::build_internal_document("* See [[/url][embedded link]] here\n");
        let heading = &doc.elements[0];

        assert_eq!(heading.text, "See embedded link here");
        assert_eq!(heading.annotations, [crate::types::builder::link(4, 17, "/url", None)]);
        assert_eq!(doc.uris.len(), 1);
        assert_eq!(doc.uris[0].url, "/url");
        assert_eq!(
            crate::rendering::render_markdown(&doc),
            "# See [embedded link](/url) here\n"
        );
    }

    #[test]
    fn test_priority_cookie_values() {
        for inner in ["A", "Z", "0", "1", "64"] {
            assert!(is_priority_cookie(inner), "{inner}");
        }
        for inner in ["", "a", "ab", "AB", "65", "100", "-1", "1A"] {
            assert!(!is_priority_cookie(inner), "{inner}");
        }
    }

    #[test]
    fn test_fixed_width_lines_are_an_example_block() {
        let doc = OrgModeExtractor::build_internal_document("Output:\n: $ ls\n:   a.txt\n:\n: done\nAfter.\n");
        let elements: Vec<_> = doc.elements.iter().map(|e| (e.kind, e.text.as_str())).collect();
        assert_eq!(
            elements,
            [
                (crate::types::internal::ElementKind::Paragraph, "Output:"),
                (crate::types::internal::ElementKind::Code, "$ ls\n  a.txt\n\ndone"),
                (crate::types::internal::ElementKind::Paragraph, "After."),
            ]
        );
    }

    #[test]
    fn test_fixed_width_block_keeps_leading_and_drops_trailing_empty_lines() {
        let code = |src: &str| -> Vec<String> {
            OrgModeExtractor::build_internal_document(src)
                .elements
                .iter()
                .filter(|e| e.kind == crate::types::internal::ElementKind::Code)
                .map(|e| e.text.clone())
                .collect()
        };
        assert_eq!(code(":\n: done\n"), ["\ndone"]);
        assert_eq!(code(":\n:\n: done\n"), ["\n\ndone"]);
        assert_eq!(code(": done\n:\n:\n"), ["done"]);
        assert_eq!(code(":\n: done\n:\n"), ["\ndone"]);
        assert_eq!(code(": x  \n: y\t\n"), ["x  \ny\t"]);
        assert_eq!(code("1. a\n   : x  \n   : y\t\n"), ["x  \ny\t"]);
    }

    /// An indented fixed-width block belongs to the item above it, so the list stays open
    /// and the items after it keep their numbers.
    #[test]
    fn test_indented_fixed_width_block_does_not_renumber_the_list() {
        let doc = OrgModeExtractor::build_internal_document("1. a\n   : $ ls\n   : done\n2. b\n");

        let plain = crate::rendering::render_plain(&doc);
        assert_eq!(plain.trim_end(), "a\n$ ls\ndone\n\nb");
        let markdown = crate::rendering::render_markdown(&doc);
        assert_eq!(
            markdown.trim_end(),
            "1. a\n   \n   ```\n   $ ls\n   done\n   ```\n\n2. b"
        );
    }

    /// A colon line is part of a list item only when it is indented past the list's markers; at
    /// the markers' indent or left of it, it ends the list and starts a block of its own.
    #[test]
    fn test_fixed_width_line_not_indented_past_the_markers_ends_the_list() {
        use crate::types::internal::ElementKind;

        const OPEN: (ElementKind, &str) = (ElementKind::ListStart { ordered: true }, "");
        const CLOSE: (ElementKind, &str) = (ElementKind::ListEnd, "");
        let item = |text: &'static str| (ElementKind::ListItem { ordered: true }, text);
        let code = |text: &'static str| (ElementKind::Code, text);
        let cases = [
            (
                "1. a\n: x\n2. b\n",
                vec![OPEN, item("a"), CLOSE, code("x"), OPEN, item("b"), CLOSE],
            ),
            ("1. a\n : x\n2. b\n", vec![OPEN, item("a"), code("x"), item("b"), CLOSE]),
            (
                "1. a\n   : x\n: y\n",
                vec![OPEN, item("a"), code("x"), CLOSE, code("y")],
            ),
            ("  1. a\n  : x\n", vec![OPEN, item("a"), CLOSE, code("x")]),
            (
                "  1. a\n   : x\n  : y\n  2. b\n",
                vec![OPEN, item("a"), code("x"), CLOSE, code("y"), OPEN, item("b"), CLOSE],
            ),
        ];
        for (source, expected) in cases {
            let doc = OrgModeExtractor::build_internal_document(source);
            let elements: Vec<_> = doc.elements.iter().map(|e| (e.kind, e.text.as_str())).collect();
            assert_eq!(elements, expected, "{source:?}");
        }
    }

    /// Drawer lines look like fixed-width lines but are not: next to one, in the body or in a
    /// list item, they never join its example block.
    #[test]
    fn test_drawer_lines_stay_out_of_a_fixed_width_block() {
        for source in [
            ":LOGBOOK:\n: x\n:END:\n",
            ": x\n:LOGBOOK:\n:END:\n",
            "* Head\n:PROPERTIES:\n:ID: 1\n:END:\n: x\n",
            "1. a\n   : x\n   :LOGBOOK:\n   :END:\n",
            "1. a\n   :LOGBOOK:\n   :END:\n   : x\n",
        ] {
            let doc = OrgModeExtractor::build_internal_document(source);
            let code: Vec<_> = doc
                .elements
                .iter()
                .filter(|e| e.kind == crate::types::internal::ElementKind::Code)
                .map(|e| e.text.as_str())
                .collect();
            assert_eq!(code, ["x"], "{source:?}");
        }
    }

    #[test]
    fn test_empty_fixed_width_lines_emit_no_code_block() {
        for source in [":\n", ":\n:\n:\n", "Before.\n:\nAfter.\n", "1. a\n   :\n2. b\n"] {
            let doc = OrgModeExtractor::build_internal_document(source);
            assert!(
                !doc.elements
                    .iter()
                    .any(|e| e.kind == crate::types::internal::ElementKind::Code),
                "{source:?}"
            );
            let markdown = crate::rendering::render_markdown(&doc);
            assert!(!markdown.contains("```"), "{source:?}: {markdown:?}");
        }
        let doc = OrgModeExtractor::build_internal_document("1. a\n   :\n2. b\n");
        assert_eq!(crate::rendering::render_markdown(&doc).trim_end(), "1. a\n2. b");
    }

    #[test]
    fn test_colon_without_a_following_space_is_not_fixed_width() {
        for line in [":LOGBOOK:", ":END:", ":smile:", ":-)", ":\tx"] {
            assert!(!OrgModeExtractor::is_fixed_width_line(line), "{line:?}");
        }
        for line in [":", ": x", ":   indented"] {
            assert!(OrgModeExtractor::is_fixed_width_line(line), "{line:?}");
        }
    }

    #[test]
    fn test_inline_markup_accepts_org_emphasis_border_characters() {
        for (raw, text, inner) in [
            ("Is it *bold*?", "Is it bold?", "bold"),
            ("Run ~ls~!", "Run ls!", "ls"),
            ("It's /italic/'s", "It's italic's", "italic"),
            ("a {*b*} c", "a {b} c", "b"),
            ("x -*y*- z", "x -y- z", "y"),
        ] {
            let (out, annotations) = OrgModeExtractor::parse_inline_markup(raw);
            assert_eq!(out, text, "{raw}");
            assert_eq!(annotations.len(), 1, "{raw}");
            assert_eq!(
                &out[annotations[0].start as usize..annotations[0].end as usize],
                inner,
                "{raw}"
            );
        }
        // A marker inside a word is still literal.
        assert_eq!(OrgModeExtractor::parse_inline_markup("a*b*c").0, "a*b*c");
    }

    #[test]
    fn test_emoji_and_cjk_with_inline_markup() {
        let (text, annotations) = OrgModeExtractor::parse_inline_markup("🎉 *太字* テスト");
        assert!(text.contains("🎉"), "Emoji preserved");
        assert!(text.contains("太字"), "Bold content present");
        assert!(text.contains("テスト"), "Trailing CJK preserved");
        assert!(!annotations.is_empty(), "Should have bold annotation");
    }

    #[test]
    fn test_cjk_heading_with_markup() {
        let org_text = "* 見出し\n\n🎉 *太字* テスト";
        let content = document_text(org_text);
        assert!(content.contains("見出し"), "CJK heading preserved");
        assert!(content.contains("太字"), "Bold CJK text present");
    }

    /// Collect the LaTeX of every formula element, in document order.
    #[cfg(test)]
    fn formula_texts(doc: &InternalDocument) -> Vec<String> {
        use crate::types::internal::ElementKind;
        doc.elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Formula))
            .map(|e| e.text.clone())
            .collect()
    }

    /// Collect the text of every paragraph and list item, in document order.
    #[cfg(test)]
    fn prose_texts(doc: &InternalDocument) -> Vec<String> {
        use crate::types::internal::ElementKind;
        doc.elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Paragraph | ElementKind::ListItem { .. }))
            .map(|e| e.text.clone())
            .collect()
    }

    #[test]
    fn test_bracket_display_math_becomes_a_formula() {
        let doc = OrgModeExtractor::build_internal_document("Einstein wrote \\[E = mc^2\\] in 1905.\n");

        assert_eq!(formula_texts(&doc), vec!["E = mc^2"]);
        assert_eq!(prose_texts(&doc), vec!["Einstein wrote in 1905."]);
    }

    #[test]
    fn test_dollar_display_math_becomes_a_formula() {
        let doc = OrgModeExtractor::build_internal_document("$$\\int_0^1 x\\,dx = \\frac{1}{2}$$\n");

        assert_eq!(formula_texts(&doc), vec!["\\int_0^1 x\\,dx = \\frac{1}{2}"]);
        assert!(prose_texts(&doc).is_empty(), "a math-only paragraph emits no prose");
    }

    /// An environment that spans lines becomes one formula. Org joins the lines of
    /// a block with spaces, and `\\` separates the rows, so the result renders the
    /// same as the source.
    #[test]
    fn test_math_environment_becomes_a_formula() {
        let org_text = "Result:\n\n\\begin{align}\na &= b \\\\\nc &= d\n\\end{align}\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        assert_eq!(
            formula_texts(&doc),
            vec!["\\begin{align} a &= b \\\\ c &= d \\end{align}"]
        );
        assert_eq!(prose_texts(&doc), vec!["Result:"]);
    }

    #[test]
    fn test_prose_environment_stays_prose() {
        let org_text = "\\begin{center}\nnot math\n\\end{center}\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        assert!(
            formula_texts(&doc).is_empty(),
            "a non-math environment is not a formula"
        );
    }

    #[test]
    fn test_inline_math_stays_in_the_sentence() {
        let doc = OrgModeExtractor::build_internal_document("The value $x$ and \\(y\\) stay inline.\n");

        assert!(formula_texts(&doc).is_empty());
        assert_eq!(prose_texts(&doc), vec!["The value $x$ and \\(y\\) stay inline."]);
    }

    #[test]
    fn test_unclosed_display_math_stays_text() {
        let doc = OrgModeExtractor::build_internal_document("An open \\[ fragment with no close.\n");

        assert!(formula_texts(&doc).is_empty());
        assert_eq!(prose_texts(&doc), vec!["An open \\[ fragment with no close."]);
    }

    #[test]
    fn test_display_math_spanning_lines_becomes_one_formula() {
        let doc = OrgModeExtractor::build_internal_document("\\[\na^2 + b^2\n= c^2\n\\]\n");

        assert_eq!(formula_texts(&doc), vec!["a^2 + b^2 = c^2"]);
    }

    #[test]
    fn test_quoted_math_becomes_a_formula() {
        let org_text = "#+BEGIN_QUOTE\nHe wrote \\[E = mc^2\\] there.\n#+END_QUOTE\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        assert_eq!(formula_texts(&doc), vec!["E = mc^2"]);
        assert_eq!(prose_texts(&doc), vec!["He wrote there."]);
    }

    #[test]
    fn test_example_block_math_stays_verbatim() {
        let org_text = "#+BEGIN_EXAMPLE\n\\[E = mc^2\\]\n#+END_EXAMPLE\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        assert!(
            formula_texts(&doc).is_empty(),
            "an example block shows its content as written"
        );
    }

    #[test]
    fn test_list_item_math_becomes_a_formula() {
        let doc = OrgModeExtractor::build_internal_document("- energy \\[E = mc^2\\]\n- mass\n");

        assert_eq!(formula_texts(&doc), vec!["E = mc^2"]);
        assert_eq!(prose_texts(&doc), vec!["energy", "mass"]);
    }

    #[test]
    fn test_src_block_lowercase_produces_code_element() {
        use crate::types::internal::ElementKind;

        let org_text = "#+begin_src python\ndef hello():\n    print(\"Hello, World!\")\n#+end_src\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        let code_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Code))
            .collect();
        assert!(
            !code_elements.is_empty(),
            "Should produce Code element for lowercase #+begin_src block"
        );
        let code = &code_elements[0];
        assert!(
            code.text.contains("def hello():"),
            "Code element should contain the function definition"
        );
        let lang = code
            .attributes
            .as_ref()
            .and_then(|a| a.get("language"))
            .map(|s| s.as_str());
        assert_eq!(lang, Some("python"), "Language should be python");
    }

    #[test]
    fn test_src_block_uppercase_produces_code_element() {
        use crate::types::internal::ElementKind;

        let org_text = "#+BEGIN_SRC bash\necho \"hello\"\n#+END_SRC\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        let code_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Code))
            .collect();
        assert!(
            !code_elements.is_empty(),
            "Should produce Code element for uppercase #+BEGIN_SRC block"
        );
        assert!(code_elements[0].text.contains("echo"));
    }

    #[test]
    fn test_example_block_produces_code_element() {
        use crate::types::internal::ElementKind;

        let org_text = "#+BEGIN_EXAMPLE\nSome example text\nSecond line\n#+END_EXAMPLE\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        let code_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Code))
            .collect();
        assert!(
            !code_elements.is_empty(),
            "Should produce Code element for #+BEGIN_EXAMPLE block"
        );
        assert!(
            code_elements[0].text.contains("Some example text"),
            "Code element should contain example content"
        );
        let lang = code_elements[0].attributes.as_ref().and_then(|a| a.get("language"));
        assert!(lang.is_none(), "EXAMPLE blocks should not have a language attribute");
    }

    #[test]
    fn test_lowercase_example_block_produces_code_element() {
        use crate::types::internal::ElementKind;

        let org_text = "#+begin_example\nExample content\n#+end_example\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        let code_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Code))
            .collect();
        assert!(
            !code_elements.is_empty(),
            "Should produce Code element for lowercase #+begin_example block"
        );
    }

    fn orgmode_warnings(doc: &crate::types::internal::InternalDocument) -> Vec<String> {
        doc.processing_warnings
            .iter()
            .filter(|w| w.source == ORGMODE_WARNING_SOURCE)
            .map(|w| w.message.to_string())
            .collect()
    }

    /// #171: `#+INCLUDE: "file.org"` inlines another file's rendered content,
    /// which this single-file parser has no way to read, whether the keyword
    /// appears in the document preamble or later in the body.
    #[test]
    fn should_warn_when_orgmode_include_keyword_in_preamble_is_skipped() {
        let org_text = "#+TITLE: Doc\n#+INCLUDE: \"chapter1.org\"\n\n* Heading\nBody text\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        let warnings = orgmode_warnings(&doc);
        assert_eq!(
            warnings.len(),
            1,
            "expected exactly one orgmode warning, got {warnings:?}"
        );
        assert!(
            warnings[0].contains("chapter1.org") && warnings[0].contains("was not read"),
            "warning must name the skipped #+INCLUDE target, got {warnings:?}"
        );
    }

    #[test]
    fn should_warn_when_orgmode_include_keyword_in_body_is_skipped() {
        let org_text = "* Heading\nBody text\n#+INCLUDE: \"chapter2.org\"\nMore text\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        let warnings = orgmode_warnings(&doc);
        assert_eq!(
            warnings.len(),
            1,
            "expected exactly one orgmode warning, got {warnings:?}"
        );
        assert!(
            warnings[0].contains("chapter2.org"),
            "warning must name the skipped #+INCLUDE target, got {warnings:?}"
        );
    }

    /// A document with no `#+INCLUDE` keyword must not warn.
    #[test]
    fn should_not_warn_for_orgmode_document_without_include() {
        let org_text = "#+TITLE: Doc\n\n* Heading\nBody text\n";
        let doc = OrgModeExtractor::build_internal_document(org_text);

        assert!(
            orgmode_warnings(&doc).is_empty(),
            "a document without #+INCLUDE must not warn, got {:?}",
            orgmode_warnings(&doc)
        );
    }

    /// A comment line (`#` alone or followed by whitespace, indented or not) and a
    /// `#+BEGIN_COMMENT` block are not exported by Org. Before, a comment line was
    /// joined into the paragraph around it and a comment block came out as text.
    #[test]
    fn should_leave_out_comment_lines_and_comment_blocks() {
        let org_text = "* H\ntext one\n# a comment line\n#\ntext two\n#+BEGIN_COMMENT\nHIDDEN BLOCK\n#+END_COMMENT\n  # indented comment\n#notacomment\nend\n";
        let document = OrgModeExtractor::build_internal_document(org_text);
        let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();

        assert_eq!(texts, ["H", "text one", "text two", "#notacomment end"]);
    }

    /// Comment delimiters match in any case and the closer must be the whole line; an
    /// opener that is never closed is not a block, so the text after it stays.
    #[test]
    fn should_match_comment_block_delimiters_exactly_and_keep_text_after_an_unclosed_one() {
        let texts = |org: &str| {
            OrgModeExtractor::build_internal_document(org)
                .elements
                .iter()
                .map(|e| e.text.clone())
                .collect::<Vec<_>>()
        };

        assert_eq!(texts("#+begin_comment\nHIDDEN\n#+END_COMMENT\nVisible\n"), ["Visible"]);
        assert_eq!(texts("#+BEGIN_COMMENT\nHIDDEN\n#+end_Comment\nVisible\n"), ["Visible"]);
        assert_eq!(
            texts("#+BEGIN_COMMENT\nHIDDEN\n#+END_COMMENTARY\nSTILL HIDDEN\n#+END_COMMENT\nVisible\n"),
            ["Visible"]
        );
        assert_eq!(texts("#+BEGIN_COMMENT\nNever closed\n"), ["Never closed"]);
    }

    #[test]
    fn should_skip_mixed_case_comment_openers_before_keyword_handling() {
        for opener in ["#+BeGiN_CoMmEnT", "#+Begin_COMMENT", "#+BEGIN_Comment"] {
            for closer in ["#+END_COMMENT", "#+end_comment", "#+EnD_CoMmEnT"] {
                let org = format!("{opener}\nHIDDEN\n{closer}\nVisible\n");
                let document = OrgModeExtractor::build_internal_document(&org);
                let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();
                assert_eq!(texts, ["Visible"], "opener {opener:?}, closer {closer:?}");
            }
        }
    }

    #[test]
    fn should_detach_affiliated_keywords_when_a_comment_separates_the_target() {
        use crate::types::internal::ElementKind;

        for (between, expected_caption, expected_anchor) in [
            ("", Some("Table caption"), Some("table-name")),
            ("# A separate comment\n", None, None),
            ("#+BEGIN_COMMENT\nHidden\n#+END_COMMENT\n", None, None),
        ] {
            let org = format!("#+CAPTION: Table caption\n#+NAME: table-name\n{between}| A | B |\n| 1 | 2 |\n");
            let document = OrgModeExtractor::build_internal_document(&org);
            let table = document
                .elements
                .iter()
                .find(|e| matches!(e.kind, ElementKind::Table { .. }))
                .expect("table remains present");
            assert_eq!(document.tables.len(), 1);
            let caption = table
                .attributes
                .as_ref()
                .and_then(|attrs| attrs.get("caption"))
                .map(String::as_str);
            assert_eq!(caption, expected_caption, "separator {between:?}");
            assert_eq!(table.anchor.as_deref(), expected_anchor, "separator {between:?}");
        }
    }

    #[test]
    fn should_keep_visible_text_after_many_unclosed_comment_openers() {
        let mut org = "#+BEGIN_COMMENT\n".repeat(1_000);
        org.push_str("Visible\n");
        let document = OrgModeExtractor::build_internal_document(&org);
        let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["Visible"]);
    }

    #[tokio::test]
    async fn should_keep_orgmode_text_and_warn_when_one_stray_byte_is_not_utf8() {
        use crate::plugins::InternalDocumentExtractor as _;
        let mut content = "* 건강검진 안내\n\n".as_bytes().to_vec();
        content.push(0xFF);
        content.push(b'\n');

        let doc = OrgModeExtractor::new()
            .extract_content(
                &content,
                "text/x-org",
                &crate::core::config::ExtractionConfig::default(),
            )
            .await
            .expect("extraction should succeed");

        assert!(
            doc.elements.iter().any(|e| e.text == "건강검진 안내"),
            "valid multi-byte text must not turn into mojibake: {:?}",
            doc.elements
        );
        let warnings: Vec<_> = doc
            .processing_warnings
            .iter()
            .filter(|w| w.source == "orgmode")
            .collect();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].message.contains("not valid UTF-8"), "{warnings:?}");
    }

    #[test]
    fn should_keep_the_output_of_much_unfinished_markup() {
        for unit in [" *a", " [[a", " [[a]", "\\[a ", "\\begin{equation} a "] {
            let source = unit.repeat(40_000);
            let document = OrgModeExtractor::build_internal_document(&source);
            assert_eq!(document.elements.len(), 1, "{unit}");
            assert_eq!(document.elements[0].text, source.trim(), "{unit}");
        }
    }

    #[test]
    fn should_end_each_link_target_at_its_own_brackets() {
        let (text, _) = OrgModeExtractor::parse_inline_markup("[[a]] and [[b][c]]");
        assert_eq!(text, "a and c");
    }

    #[test]
    fn should_read_links_in_lists_quotes_tables_and_footnotes() {
        let source = "- a [[https://a.org][list]]\n\n#+BEGIN_QUOTE\na [[https://b.org][quote]]\n#+END_QUOTE\n\n\
                      | a [[https://c.org][cell]] |\n\n[fn:1] a [[https://d.org][note]]\n";
        let document = OrgModeExtractor::build_internal_document(source);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        let texts: Vec<&str> = texts.into_iter().filter(|text| !text.is_empty()).collect();
        assert_eq!(texts, ["a list", "a quote", "a note"]);
        assert_eq!(document.tables[0].cells, [["a cell"]]);
        assert_eq!(document.tables[0].cell_annotations.len(), 1);
        let urls: Vec<&str> = document.uris.iter().map(|uri| uri.url.as_str()).collect();
        assert_eq!(
            urls,
            ["https://a.org", "https://b.org", "https://c.org", "https://d.org"]
        );
    }
}
