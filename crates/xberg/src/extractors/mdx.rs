//! MDX extractor with JSX stripping and frontmatter support.
//!
//! MDX is a superset of Markdown that adds JSX support (imports, exports,
//! JSX components, and inline expressions). This extractor strips MDX-specific
//! syntax and then processes the remaining content as standard Markdown.
//!
//! Requires the `mdx` feature (which includes `pulldown-cmark`).

use super::frontmatter_utils::{
    extract_frontmatter_with_warning, extract_metadata_from_yaml, extract_title_from_content,
};
use super::markdown::{MarkdownExtractor, markdown_options};
use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extractors::security::SecurityBudget;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::Metadata;
use crate::types::internal::InternalDocument;
use async_trait::async_trait;
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

const MDX_WARNING_SOURCE: &str = "mdx";

/// Regex matching JSX component tags (capitalized tag names).
/// Matches opening tags like `<Component prop="value">`, closing tags like `</Component>`,
/// and self-closing tags like `<Component />`.
static JSX_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"</?[A-Z][a-zA-Z0-9_.]*(?:\s[^>]*)?>|<[A-Z][a-zA-Z0-9_.]*(?:\s[^>]*)?\s*/>").unwrap());

/// Regex matching standalone JSX expression lines like `{expression}` or `{/* comment */}`.
static JSX_EXPR_LINE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\{.*\}\s*$").unwrap());

/// Regex matching inline JSX comments like `{/* ... */}`.
static JSX_INLINE_COMMENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\{/\*.*?\*/\}").unwrap());

/// Regex matching inline JSX expressions embedded in prose, e.g. `The count is {count}
/// today.` or a self-closing component's props left dangling after tag stripping. Must
/// start with a JS-identifier character so it does not swallow Pandoc/Quarto heading-
/// attribute or fenced-div syntax such as `{#id}` or `{.class}`. See issue #142.
static INLINE_JSX_EXPR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[A-Za-z_$][^{}]*\}").unwrap());

/// The start of an `import` or `export` statement, as opposed to prose that begins with the word.
static ESM_STATEMENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?x)^(?:
            import (?: \s*["'{*] | \s+ (?:type\s+)? (?: [{*] | [A-Za-z_$][\w$]* \s* (?: , | from\s*["'] ) ) )
          | export (?: \s*[{*] | \s+ (?:
                (?:const|let|var) \s+ (?: [{\[] | [A-Za-z_$][\w$]* \s* (?: [=:,;] | $ ) )
              | (?:async\s+)? function \b [^(]* \(
              | class \s+ [A-Za-z_$][\w$]* \s* (?: \{ | extends\b | $ )
              | (?:type|interface|enum) \s+ [A-Za-z_$][\w$]* \s* (?: [=<{] | extends\b )
              | default \s+ (?: (?:function|class|async) \b | [{\[("'`<] | [A-Za-z_$][\w$.]* \s* (?: \( | ; | $ ) )
            ) )
        )"#,
    )
    .unwrap()
});

/// MDX extractor with JSX stripping and Markdown processing.
///
/// Strips MDX-specific syntax (imports, exports, JSX component tags,
/// inline expressions) and processes the remaining content as Markdown,
/// extracting metadata from YAML frontmatter and tables.
#[cfg_attr(alef, alef(skip))]
pub struct MdxExtractor;

impl MdxExtractor {
    /// Create a new MDX extractor.
    pub(crate) fn new() -> Self {
        Self
    }

    /// Strip MDX-specific syntax from content, preserving standard Markdown.
    ///
    /// Removes:
    /// - `import` statements (single and multi-line)
    /// - `export` statements (single and multi-line)
    /// - JSX component tags (capitalized: `<Component>`, `</Component>`, `<Component />`)
    /// - Standalone JSX expression lines (`{expression}`, `{/* comment */}`)
    ///
    /// Preserves:
    /// - Content of code fences (``` or ~~~), code spans and math
    /// - Standard HTML tags (lowercase: `<div>`, `<p>`, etc.)
    /// - Text content between JSX component tags
    #[cfg(test)]
    pub(crate) fn strip_mdx_syntax(content: &str) -> String {
        Self::strip_mdx_syntax_collecting(content, None)
    }

    /// Strip MDX syntax, optionally collecting stripped JSX blocks into `jsx_blocks`.
    fn strip_mdx_syntax_collecting(content: &str, mut jsx_blocks: Option<&mut Vec<String>>) -> String {
        let mut result = String::with_capacity(content.len());
        // The marker and length of the open code fence.
        let mut fence: Option<(char, usize)> = None;
        let mut skip_block_depth: i32 = 0;
        let literals = literal_ranges(content);
        let mut offset = 0;
        // An `import` or `export` statement cannot interrupt a paragraph.
        let mut at_block_start = true;

        for source_line in content.split_inclusive('\n') {
            let line_start = offset;
            offset += source_line.len();
            let line = source_line.strip_suffix('\n').unwrap_or(source_line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            let trimmed = line.trim();

            let was_fenced = fence.is_some();
            fence = next_fence(fence, trimmed);
            if was_fenced || fence.is_some() {
                at_block_start = fence.is_none();
                result.push_str(line);
                result.push('\n');
                continue;
            }

            if skip_block_depth > 0 {
                skip_block_depth += count_braces(trimmed);
                if skip_block_depth <= 0 {
                    skip_block_depth = 0;
                    at_block_start = true;
                }
                continue;
            }

            // A line that goes on inside a code span or math starts no MDX statement.
            if !is_literal(&literals, line_start + line.len() - line.trim_start().len()) {
                if at_block_start && try_skip_import_export(trimmed, &mut skip_block_depth) {
                    continue;
                }

                if JSX_EXPR_LINE_RE.is_match(trimmed) {
                    record_jsx_expression_line(trimmed, &mut jsx_blocks);
                    at_block_start = true;
                    continue;
                }
            }

            let Some(processed) = process_mdx_prose_line(line, line_start, &literals, &mut jsx_blocks) else {
                at_block_start = true;
                continue;
            };
            at_block_start = trimmed.is_empty() || trimmed.starts_with('#');

            result.push_str(&processed);
            result.push('\n');
        }

        result
    }
}

/// Byte ranges of `content` that Markdown reads as fenced code, a code span or math, where MDX
/// syntax is only text.
fn literal_ranges(content: &str) -> Vec<Range<usize>> {
    // A component tag on its own line opens an HTML block, in which no code span is read.
    let masked = JSX_TAG_RE.replace_all(content, |tag: &regex::Captures| {
        if tag[0].contains(['`', '$']) {
            return tag[0].to_string();
        }
        let lines: Vec<String> = tag[0].split('\n').map(|line| "x".repeat(line.len())).collect();
        lines.join("\n")
    });
    Parser::new_ext(&masked, markdown_options())
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Code(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => Some(range),
            _ => None,
        })
        .collect()
}

/// Whether `position` is inside one of `literals`, which are in order and do not overlap.
fn is_literal(literals: &[Range<usize>], position: usize) -> bool {
    let next = literals.partition_point(|literal| literal.end <= position);
    literals.get(next).is_some_and(|literal| literal.start <= position)
}

/// The code fence that is open after the line `trimmed`, given the one open before it.
fn next_fence(open: Option<(char, usize)>, trimmed: &str) -> Option<(char, usize)> {
    let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
    let run = marker.map_or(0, |marker| trimmed.len() - trimmed.trim_start_matches(marker).len());
    let rest = &trimmed[run..];
    match (open, marker) {
        (Some((open_marker, open_run)), Some(marker))
            if marker == open_marker && run >= open_run && rest.trim().is_empty() =>
        {
            None
        }
        (None, Some(marker)) if run >= 3 && !(marker == '`' && rest.contains('`')) => Some((marker, run)),
        _ => open,
    }
}

/// `line` without the bytes of `ranges`.
fn without_ranges(line: &str, mut ranges: Vec<Range<usize>>) -> String {
    ranges.sort_unstable_by_key(|range| range.start);
    let mut kept = String::with_capacity(line.len());
    let mut end = 0;
    for range in ranges {
        if range.start >= end {
            kept.push_str(&line[end..range.start]);
        }
        end = end.max(range.end);
    }
    kept.push_str(&line[end..]);
    kept
}

/// Count net brace depth change in a line (opening `{` minus closing `}`).
fn count_braces(line: &str) -> i32 {
    let mut depth: i32 = 0;
    for ch in line.chars() {
        match ch {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
    }
    depth
}

/// If `trimmed` is a top-level `import`/`export` statement, update `skip_block_depth` so the
/// remainder of a multi-line statement is skipped, and report that the line was consumed.
fn try_skip_import_export(trimmed: &str, skip_block_depth: &mut i32) -> bool {
    if !ESM_STATEMENT_RE.is_match(trimmed) {
        return false;
    }

    let depth = count_braces(trimmed);
    if depth > 0 {
        *skip_block_depth = depth;
    }
    true
}

/// Record a standalone `{expression}` line as a raw JSX block before it is dropped, rather
/// than silently discarding it. See #142.
///
/// A JSX *comment* is excluded: it carries no document content, and recording it puts
/// `{/* ... */}` straight back into the rendered output through the raw-block element —
/// which is precisely what stripping exists to prevent.
fn record_jsx_expression_line(trimmed: &str, jsx_blocks: &mut Option<&mut Vec<String>>) {
    if let Some(blocks) = jsx_blocks
        && !JSX_INLINE_COMMENT_RE.replace_all(trimmed, "").trim().is_empty()
    {
        blocks.push(trimmed.to_string());
    }
}

/// Strip JSX component tags and inline expressions from a prose line, recording what was
/// stripped into `jsx_blocks`. What starts in code or math, per `literals`, is text and stays.
/// Returns `None` when stripping emptied an originally non-empty line, signalling that the line
/// should be dropped entirely.
fn process_mdx_prose_line(
    line: &str,
    line_start: usize,
    literals: &[Range<usize>],
    jsx_blocks: &mut Option<&mut Vec<String>>,
) -> Option<String> {
    let matches_outside = |regex: &Regex| -> Vec<Range<usize>> {
        let matches = regex.find_iter(line).map(|m| m.range());
        matches
            .filter(|range| !is_literal(literals, line_start + range.start))
            .collect()
    };

    // Component tags (with their props) are recorded as raw JSX blocks at match
    // time, not only when stripping empties the whole line — an inline component
    // such as `See <Chart data={data} type="line" /> below.` used to lose its props
    // entirely because the surrounding prose kept the line non-empty. See #142.
    let tags = matches_outside(&JSX_TAG_RE);
    if let Some(blocks) = jsx_blocks {
        let written = tags.iter().map(|range| &line[range.clone()]);
        blocks.extend(written.map(|tag| JSX_INLINE_COMMENT_RE.replace_all(tag, "").into_owned()));
    }

    let comments = matches_outside(&JSX_INLINE_COMMENT_RE);
    let mut removed = comments.clone();
    removed.extend_from_slice(&tags);

    if without_ranges(line, removed.clone()).trim().is_empty() && !line.trim().is_empty() {
        return None;
    }

    // Inline JSX expressions left over in prose after tag/comment stripping (e.g.
    // `The count is {count} today.`) are likewise recorded rather than dropped.
    if let Some(blocks) = jsx_blocks {
        let expressions: Vec<Range<usize>> = matches_outside(&INLINE_JSX_EXPR_RE)
            .into_iter()
            .filter(|found| !is_literal(&comments, found.start) && !is_literal(&tags, found.start))
            .collect();
        for range in &expressions {
            blocks.push(JSX_TAG_RE.replace_all(&line[range.clone()], "").into_owned());
        }
        removed.extend(expressions);
    }

    Some(without_ranges(line, removed))
}

impl Default for MdxExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for MdxExtractor {
    fn name(&self) -> &str {
        "mdx-extractor"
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

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for MdxExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let decoded = crate::utils::decode_markup_source(content);
        let decoded_lossily = decoded.replaced_characters;
        let text = decoded.text;

        let (yaml, remaining_content, frontmatter_warning) = extract_frontmatter_with_warning(&text);

        let mut metadata = if let Some(ref yaml_value) = yaml {
            extract_metadata_from_yaml(yaml_value)
        } else {
            Metadata::default()
        };

        let mut jsx_blocks_buf = Some(Vec::new());
        let clean_markdown = Self::strip_mdx_syntax_collecting(&remaining_content, jsx_blocks_buf.as_mut());

        if metadata.title.is_none()
            && let Some(title) = extract_title_from_content(&clean_markdown)
        {
            metadata.title = Some(title);
        }

        // Use the same full pulldown-cmark option set as the Markdown extractor (issue
        // #123) — previously MDX enabled only tables/strikethrough/footnotes, so math, GFM
        // alerts, definition lists, task lists, super/subscript, heading attributes, smart
        // punctuation, and wikilinks were all silently unsupported in `.mdx` files.
        let parser = Parser::new_ext(&clean_markdown, markdown_options());
        let mut budget = SecurityBudget::from_config(config);
        let events = parser
            .map(|event| budget.step().map(|()| event))
            .collect::<std::result::Result<Vec<Event>, _>>()?;

        let raw_jsx = jsx_blocks_buf.unwrap_or_default();

        // Images (including data-URI decoding) and every other event kind are handled by the
        // single shared builder also used by the Markdown extractor (issue #273) — this used
        // to be a ~470-line copy-paste fork that had drifted and silently dropped math,
        // inline HTML, superscript/subscript, and definition lists in `.mdx` files.
        let mut doc = MarkdownExtractor::build_internal_document_with_jsx(&events, &yaml, &raw_jsx);
        crate::extractors::markdown_utils::classify_images(&mut doc.images, config);
        doc.mime_type = mime_type.to_string();
        doc.metadata = metadata;
        doc.processing_warnings.extend(frontmatter_warning);
        if decoded_lossily {
            crate::core::diagnostics::push_lossy_decode_warning(
                &mut doc.processing_warnings,
                MDX_WARNING_SOURCE,
                "MDX source",
            );
        }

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
        &["text/mdx"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_strip_import_statements() {
        let input = "import { Chart } from './Chart'\nimport Alert from './Alert'\n\n# Hello\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(!result.contains("import"));
        assert!(result.contains("# Hello"));
    }

    #[test]
    fn test_strip_multiline_import() {
        let input = "import {\n  Chart,\n  Table,\n} from './components'\n\n# Hello\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(!result.contains("import"));
        assert!(!result.contains("Chart"));
        assert!(result.contains("# Hello"));
    }

    #[test]
    fn test_strip_export_statements() {
        let input = "export const meta = { title: 'Hello' }\n\n# Hello\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(!result.contains("export"));
        assert!(result.contains("# Hello"));
    }

    #[test]
    fn test_strip_multiline_export() {
        let input = "export const meta = {\n  title: 'Hello',\n  date: '2024-01-01',\n}\n\n# Hello\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(!result.contains("export"));
        assert!(!result.contains("title"));
        assert!(result.contains("# Hello"));
    }

    #[test]
    fn test_strip_export_default() {
        let input = "export default function Layout({ children }) { return children }\n\n# Hello\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(!result.contains("export"));
        assert!(result.contains("# Hello"));
    }

    #[test]
    fn test_strip_jsx_component_tags() {
        let input = "# Hello\n\n<Alert type=\"warning\">\nBe careful!\n</Alert>\n\nMore text.\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(!result.contains("<Alert"));
        assert!(!result.contains("</Alert>"));
        assert!(result.contains("Be careful!"));
        assert!(result.contains("More text."));
    }

    #[test]
    fn test_strip_self_closing_jsx() {
        let input = "# Hello\n\n<Chart data={data} />\n\nSome text.\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(!result.contains("<Chart"));
        assert!(result.contains("Some text."));
    }

    #[test]
    fn test_strip_jsx_expression_lines() {
        let input = "# Hello\n\n{/* This is a comment */}\n\n{someExpression}\n\nText.\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(!result.contains("comment"));
        assert!(!result.contains("someExpression"));
        assert!(result.contains("Text."));
    }

    #[test]
    fn should_keep_braces_and_tags_in_code_and_math() {
        let input = "Use `Vec<String>` and `{name}`.\n\n$\\sum_{i=1}^{n}$\n\n~~~\n<A/> {x}\n~~~\n\n\
                     <Note>\nKeep `{y}` here {z}.\n</Note>\n";
        let mut blocks = Vec::new();
        let result = MdxExtractor::strip_mdx_syntax_collecting(input, Some(&mut blocks));
        assert_eq!(
            result,
            "Use `Vec<String>` and `{name}`.\n\n$\\sum_{i=1}^{n}$\n\n~~~\n<A/> {x}\n~~~\n\n\
             Keep `{y}` here .\n"
        );
        assert_eq!(blocks, ["<Note>", "{z}", "</Note>"]);
    }

    #[test]
    fn should_record_a_tag_without_its_comments() {
        let mut blocks = Vec::new();
        let result = MdxExtractor::strip_mdx_syntax_collecting("See <Chart {/* n */} /> here.\n", Some(&mut blocks));
        assert_eq!(result, "See  here.\n");
        assert_eq!(blocks, ["<Chart />"]);
    }

    #[test]
    fn should_keep_prose_that_starts_with_import_or_export() {
        let prose = "You can then\nexport const values as PDF.\n\nimport your data from the dashboard.\n\n\
                     export the report.\n\nExport done, then\nimport X from 'y'\n\n";
        assert_eq!(MdxExtractor::strip_mdx_syntax(prose), prose);
        let statements = "import X from 'y'\nimport * as z from \"z\"\nimport './a.css'\n\n\
                          export default Layout\nexport function f() { return 1 }\n";
        assert_eq!(MdxExtractor::strip_mdx_syntax(statements), "\n");
    }

    #[test]
    fn test_preserve_code_fences() {
        let input =
            "# Hello\n\n```jsx\nimport React from 'react'\nconst x = <Component />\nexport default App\n```\n\nText.\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(result.contains("import React from 'react'"));
        assert!(result.contains("<Component />"));
        assert!(result.contains("export default App"));
        assert!(result.contains("Text."));
    }

    #[test]
    fn test_preserve_standard_html_tags() {
        let input = "# Hello\n\n<div>Some content</div>\n\n<p>Paragraph</p>\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(result.contains("<div>"));
        assert!(result.contains("</div>"));
        assert!(result.contains("<p>"));
    }

    #[test]
    fn test_preserve_markdown_content() {
        let input = "# Title\n\nThis is **bold** and *italic* text.\n\n- Item 1\n- Item 2\n\n> Blockquote\n";
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(result.contains("# Title"));
        assert!(result.contains("**bold**"));
        assert!(result.contains("*italic*"));
        assert!(result.contains("- Item 1"));
        assert!(result.contains("> Blockquote"));
    }

    #[test]
    fn test_strip_complex_mdx() {
        let input = r#"import { Chart } from './Chart'
import Alert from './Alert'

export const meta = {
  title: 'My Post',
  date: '2024-01-01',
}

# My Post

This is a paragraph with **bold** text.

<Alert type="warning">
  Be careful with this!
</Alert>

<Chart data={data} />

{/* A comment */}

Some more text.

```javascript
const x = <div>Not JSX</div>
```

Final paragraph.
"#;
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(!result.contains("import"));
        assert!(!result.contains("export"));
        assert!(!result.contains("<Alert"));
        assert!(!result.contains("<Chart"));
        assert!(!result.contains("comment"));
        assert!(result.contains("# My Post"));
        assert!(result.contains("**bold**"));
        assert!(result.contains("Be careful with this!"));
        assert!(result.contains("Some more text."));
        assert!(result.contains("const x = <div>Not JSX</div>"));
        assert!(result.contains("Final paragraph."));
    }

    #[test]
    fn test_empty_content() {
        let result = MdxExtractor::strip_mdx_syntax("");
        assert!(result.is_empty());
    }

    #[test]
    fn test_plugin_interface() {
        let extractor = MdxExtractor::new();
        assert_eq!(extractor.name(), "mdx-extractor");
        assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(extractor.priority(), 50);
        assert_eq!(extractor.supported_mime_types(), &["text/mdx"]);
    }

    #[tokio::test]
    async fn test_extract_mdx_basic() {
        let content = b"import Chart from './Chart'\n\n# Hello World\n\nThis is content.\n";
        let extractor = MdxExtractor::new();
        let result = extractor
            .extract_content(content, "text/mdx", &ExtractionConfig::default())
            .await
            .expect("Should extract MDX content");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(result.mime_type, "text/mdx");
        assert!(result.content.contains("Hello World"));
        assert!(result.content.contains("This is content"));
        assert!(!result.content.contains("import"));
    }

    #[tokio::test]
    async fn test_extract_mdx_with_frontmatter() {
        let content = b"---\ntitle: My MDX Post\nauthor: Test Author\ndate: 2024-01-15\n---\n\nimport Alert from './Alert'\n\n# Content\n\nBody text.\n";
        let extractor = MdxExtractor::new();
        let result = extractor
            .extract_content(content, "text/mdx", &ExtractionConfig::default())
            .await
            .expect("Should extract MDX with frontmatter");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(result.metadata.title.as_deref(), Some("My MDX Post"));
        assert_eq!(result.metadata.created_by.as_deref(), Some("Test Author"));
        assert!(result.content.contains("Body text"));
        assert!(!result.content.contains("import"));
    }

    #[tokio::test]
    async fn test_extract_mdx_with_jsx_components() {
        let content = b"# Title\n\n<Alert type=\"warning\">\nImportant message!\n</Alert>\n\nRegular text.\n";
        let extractor = MdxExtractor::new();
        let result = extractor
            .extract_content(content, "text/mdx", &ExtractionConfig::default())
            .await
            .expect("Should extract MDX with JSX components");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(result.content.contains("Important message"));
        assert!(result.content.contains("Regular text"));
        // NOTE: JSX tags appear in content because they are stored as RawBlock elements
    }

    #[tokio::test]
    async fn test_extract_mdx_with_tables() {
        let content = b"# Tables\n\n| Header 1 | Header 2 |\n|----------|----------|\n| Cell 1   | Cell 2   |\n";
        let extractor = MdxExtractor::new();
        let result = extractor
            .extract_content(content, "text/mdx", &ExtractionConfig::default())
            .await
            .expect("Should extract MDX with tables");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(!result.tables.is_empty());
        let table = &result.tables[0];
        assert_eq!(table.cells[0].len(), 2);
    }

    /// Regression test: `build_internal_document` used to create an `ElementKind::Image`
    /// placeholder with a sentinel `image_index: u32::MAX` for every image, then a separate pass
    /// in `extract_content` pushed the actual bytes via the raw, non-index-patching
    /// `InternalDocument::push_image`. The placeholder's index was never fixed up, so every
    /// renderer (which looks images up by walking `ElementKind::Image` elements) silently
    /// dropped the image from rendered output even though `doc.images` had the data. Images are
    /// now decoded and pushed in a single step with a correct index.
    #[tokio::test]
    async fn test_mdx_data_uri_image_renders_in_output() {
        let png_b64 =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";
        let content = format!("Intro.\n\n![a photo](data:image/png;base64,{png_b64})\n\nOutro.\n");

        let extractor = MdxExtractor::new();
        let doc = extractor
            .extract_content(content.as_bytes(), "text/mdx", &ExtractionConfig::default())
            .await
            .expect("extraction should succeed");

        assert_eq!(doc.images.len(), 1);
        let image_element_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Image { .. }))
            .count();
        assert_eq!(
            image_element_count, 1,
            "expected one Image element in {:?}",
            doc.elements
        );

        let markdown = crate::rendering::render_markdown(&doc);
        assert!(
            markdown.contains("a photo"),
            "image description missing from rendered markdown: {markdown}"
        );
    }

    #[tokio::test]
    async fn test_extract_mdx_title_from_heading() {
        let content = b"# My Document Title\n\nContent here.\n";
        let extractor = MdxExtractor::new();
        let result = extractor
            .extract_content(content, "text/mdx", &ExtractionConfig::default())
            .await
            .expect("Should extract title from heading");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(result.metadata.title, Some("My Document Title".to_string()));
    }

    #[test]
    fn test_count_braces_balanced() {
        assert_eq!(count_braces("{ a: 1 }"), 0);
    }

    #[test]
    fn test_count_braces_opening() {
        assert_eq!(count_braces("const x = {"), 1);
    }

    #[test]
    fn test_count_braces_closing() {
        assert_eq!(count_braces("}"), -1);
    }

    #[test]
    fn test_count_braces_nested() {
        assert_eq!(count_braces("{ a: { b: 1 }"), 1);
    }

    #[test]
    fn test_count_braces_none() {
        assert_eq!(count_braces("no braces here"), 0);
    }

    /// Helper: load a test document from the test_documents directory.
    fn load_test_doc(relative_path: &str) -> Vec<u8> {
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let path = std::path::Path::new(manifest_dir)
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("test_documents")
            .join(relative_path);
        std::fs::read(&path).unwrap_or_else(|e| panic!("Failed to read {}: {}", path.display(), e))
    }

    #[tokio::test]
    async fn test_extract_real_world_getting_started() {
        let content = load_test_doc("markdown/mdx_getting_started.mdx");
        let extractor = MdxExtractor::new();
        let result = extractor
            .extract_content(&content, "text/mdx", &ExtractionConfig::default())
            .await
            .expect("Should extract getting-started.mdx");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(result.content.contains("Getting started"), "Missing main heading");

        assert!(
            result.content.contains("how to integrate MDX into your project"),
            "Missing introductory text"
        );

        assert!(
            result.content.contains("Prerequisites"),
            "Missing Prerequisites section"
        );
        assert!(result.content.contains("Quick start"), "Missing Quick start section");
        assert!(result.content.contains("Bundler"), "Missing Bundler section");
        assert!(result.content.contains("Security"), "Missing Security section");
        assert!(result.content.contains("Integrations"), "Missing Integrations section");

        assert!(result.content.contains("React"), "Missing React mention");
        assert!(result.content.contains("webpack"), "Missing webpack mention");
        assert!(result.content.contains("esbuild"), "Missing esbuild mention");

        assert!(
            !result.content.contains("import {Note}"),
            "import statement not stripped"
        );
        assert!(
            !result.content.contains("export const info"),
            "export const info not stripped"
        );
        assert!(
            !result.content.contains("export const navSortSelf"),
            "export const navSortSelf not stripped"
        );

        // NOTE: JSX component tags appear in content as RawBlock element text from the derive pipeline.

        assert!(!result.content.contains("{/* more */}"), "JSX comment not stripped");

        assert!(
            result.content.contains("npm install @types/mdx"),
            "Code block content should be preserved"
        );

        assert!(
            result.content.len() > 2000,
            "Extracted content too short: {} chars",
            result.content.len()
        );
    }

    #[tokio::test]
    async fn test_extract_real_world_using_mdx() {
        let content = load_test_doc("markdown/mdx_using_mdx.mdx");
        let extractor = MdxExtractor::new();
        let result = extractor
            .extract_content(&content, "text/mdx", &ExtractionConfig::default())
            .await
            .expect("Should extract using-mdx.mdx");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(result.content.contains("Using MDX"), "Missing main heading");

        assert!(
            result.content.contains("How MDX works"),
            "Missing 'How MDX works' section"
        );
        assert!(result.content.contains("MDX content"), "Missing 'MDX content' section");
        assert!(result.content.contains("Props"), "Missing Props section");
        assert!(result.content.contains("Components"), "Missing Components section");
        assert!(result.content.contains("Layout"), "Missing Layout section");
        assert!(result.content.contains("MDX provider"), "Missing MDX provider section");

        assert!(!result.content.contains("import {Note}"), "import not stripped");
        assert!(!result.content.contains("export const info"), "export not stripped");

        // NOTE: JSX component tags appear in content as RawBlock element text from the derive pipeline.

        assert!(
            result.content.len() > 2000,
            "Extracted content too short: {} chars",
            result.content.len()
        );
    }

    #[tokio::test]
    async fn test_extract_real_world_troubleshooting() {
        let content = load_test_doc("markdown/mdx_troubleshooting.mdx");
        let extractor = MdxExtractor::new();
        let result = extractor
            .extract_content(&content, "text/mdx", &ExtractionConfig::default())
            .await
            .expect("Should extract troubleshooting-mdx.mdx");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(result.content.contains("Troubleshooting MDX"), "Missing main heading");

        assert!(
            result.content.contains("Problems integrating MDX"),
            "Missing integrating section"
        );
        assert!(result.content.contains("ESM"), "Missing ESM section");
        assert!(result.content.contains("Problems using MDX"), "Missing using section");
        assert!(
            result.content.contains("Problems writing MDX"),
            "Missing writing section"
        );

        assert!(!result.content.contains("import {Note}"), "import not stripped");
        assert!(!result.content.contains("export const info"), "export not stripped");

        assert!(!result.content.contains("{/* lint disable"), "JSX comment not stripped");

        // NOTE: JSX component tags appear in content as RawBlock element text from the derive pipeline.

        assert!(
            result.content.contains("Had trouble with something"),
            "Content inside <Note> should be preserved"
        );

        assert!(
            result.content.len() > 2000,
            "Extracted content too short: {} chars",
            result.content.len()
        );
    }

    #[tokio::test]
    async fn test_strip_mdx_real_world_multiline_exports() {
        let input = r#"import {Note} from '../_component/note.jsx'

export const info = {
  author: [
    {github: 'wooorm', name: 'Titus Wormer'}
  ],
  modified: new Date('2025-01-27'),
  published: new Date('2021-10-05')
}
export const navSortSelf = 2

# Getting started

Content here.
"#;
        let result = MdxExtractor::strip_mdx_syntax(input);
        assert!(!result.contains("import"), "import not stripped");
        assert!(!result.contains("export"), "export not stripped");
        assert!(!result.contains("wooorm"), "Nested export content not stripped");
        assert!(!result.contains("navSortSelf"), "Single-line export not stripped");
        assert!(result.contains("# Getting started"), "Heading should be preserved");
        assert!(result.contains("Content here"), "Content should be preserved");
    }

    #[tokio::test]
    async fn test_trimmed_paragraph_with_emoji_mdx() {
        let mdx = b"  **bold** \xf0\x9f\x8e\x89 text  ";

        let extractor = MdxExtractor::new();
        let result = extractor
            .extract_content(mdx, "text/mdx", &ExtractionConfig::default())
            .await
            .expect("Should handle emoji in trimmed MDX paragraph");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(result.content.contains("bold"), "Bold text preserved");
        assert!(result.content.contains("\u{1F389}"), "Emoji preserved after trim");
    }

    #[tokio::test]
    async fn test_cjk_paragraph_with_formatting_mdx() {
        let mdx = "# CJK\n\nこれは**太字**テスト".as_bytes();

        let extractor = MdxExtractor::new();
        let result = extractor
            .extract_content(mdx, "text/mdx", &ExtractionConfig::default())
            .await
            .expect("Should handle CJK with bold formatting");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(result.content.contains("太字"), "Bold CJK content present");
        assert!(result.content.contains("これは"), "Leading CJK preserved");
    }

    #[tokio::test]
    async fn should_keep_mdx_text_and_warn_when_one_stray_byte_is_not_utf8() {
        use crate::plugins::InternalDocumentExtractor as _;
        let mut content = "# 건강검진 안내\n\n".as_bytes().to_vec();
        content.push(0xFF);
        content.push(b'\n');

        let doc = MdxExtractor::new()
            .extract_content(&content, "text/mdx", &crate::core::config::ExtractionConfig::default())
            .await
            .expect("extraction should succeed");

        assert!(
            doc.elements.iter().any(|e| e.text == "건강검진 안내"),
            "valid multi-byte text must not turn into mojibake: {:?}",
            doc.elements
        );
        let warnings: Vec<_> = doc.processing_warnings.iter().filter(|w| w.source == "mdx").collect();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].message.contains("not valid UTF-8"), "{warnings:?}");
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    #[tokio::test]
    async fn should_classify_images_under_the_configured_limits() {
        use crate::extractors::markdown_utils::classification_fixture;
        use crate::types::ImageKind;

        let content = format!("![a](data:image/png;base64,{})\n", classification_fixture::png_base64());

        for (config, expected) in [
            (ExtractionConfig::default(), (ImageKind::Chart, 0.60)),
            (
                classification_fixture::limits_refusing_the_image(),
                (ImageKind::Unknown, 0.0),
            ),
        ] {
            let document = MdxExtractor::new()
                .extract_content(content.as_bytes(), "text/mdx", &config)
                .await
                .expect("extraction should succeed");

            let image = &document.images[0];
            assert_eq!(
                (image.image_kind, image.kind_confidence),
                (Some(expected.0), Some(expected.1))
            );
        }
    }
}
