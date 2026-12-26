//! Native Rust reStructuredText (RST) extractor.
//!
//! This extractor provides comprehensive RST document parsing.
//! It extracts:
//! - Document title and headings
//! - Field list metadata (:Author:, :Date:, :Version:, etc.)
//! - Paragraphs and text content
//! - Code blocks with language specifications
//! - Lists (bullet, numbered, definition lists)
//! - Tables (both simple and grid tables)
//! - Directives (image, code-block, note, math, etc.)
//! - Inline markup (emphasis, strong, code, links)
//! - Images and references

#[cfg(feature = "office")]
use crate::Result;
#[cfg(feature = "office")]
use crate::core::config::ExtractionConfig;
#[cfg(feature = "office")]
use crate::extractors::security::SecurityBudget;
#[cfg(feature = "office")]
use crate::plugins::{InternalDocumentExtractor, Plugin};
#[cfg(feature = "office")]
use crate::types::Metadata;
#[cfg(feature = "office")]
use crate::types::document_structure::{AnnotationKind, TextAnnotation};
#[cfg(feature = "office")]
use crate::types::internal::InternalDocument;
#[cfg(feature = "office")]
use crate::types::internal::{RelationshipKind, RelationshipTarget};
#[cfg(feature = "office")]
use crate::types::internal_builder::InternalDocumentBuilder;
#[cfg(feature = "office")]
use crate::types::metadata_keys;
#[cfg(feature = "office")]
use crate::types::uri::ExtractedUri;
#[cfg(feature = "office")]
use ahash::AHashMap;
#[cfg(feature = "office")]
use async_trait::async_trait;
#[cfg(feature = "office")]
use std::borrow::Cow;

/// `ProcessingWarning::source` for every warning this extractor emits (#171).
#[cfg(feature = "office")]
const RST_WARNING_SOURCE: &str = "rst";

/// What a directive holds besides its body, by the directive classes of docutils and Sphinx.
#[cfg(feature = "office")]
struct DirectiveRule {
    /// Whether the text on the line of the directive is text of the document
    shows_argument: bool,
    /// The option names it accepts. No other line is an option of it.
    options: &'static [&'static str],
}

/// The directives whose body docutils or Sphinx reads as literal text, so a `..` line in it is no comment.
#[cfg(feature = "office")]
const LITERAL_BODIES: [&str; 12] = [
    "code",
    "code-block",
    "sourcecode",
    "doctest",
    "testcode",
    "testoutput",
    "testsetup",
    "testcleanup",
    "math",
    "raw",
    "parsed-literal",
    "line-block",
];

/// The directives whose title can go on below the line of the directive, up to a blank line.
#[cfg(feature = "office")]
const TITLED: [&str; 3] = ["admonition", "sidebar", "topic"];

/// The directives whose body starts on the line of the directive, so that line can open a literal block.
#[cfg(feature = "office")]
const BODY_ON_DIRECTIVE_LINE: [&str; 17] = [
    "attention",
    "caution",
    "compound",
    "danger",
    "epigraph",
    "error",
    "footer",
    "header",
    "highlights",
    "hint",
    "important",
    "note",
    "pull-quote",
    "seealso",
    "tip",
    "todo",
    "warning",
];

/// The options whose value is text of the document.
#[cfg(feature = "office")]
const OPTIONS_WITH_TEXT: [&str; 2] = ["caption", "subtitle"];

#[cfg(feature = "office")]
const CLASS_AND_NAME: &[&str] = &["class", "name"];
#[cfg(feature = "office")]
const ADMONITION_OPTIONS: &[&str] = &["class", "collapsible", "name"];
#[cfg(feature = "office")]
const CODE_OPTIONS: &[&str] = &[
    "caption",
    "class",
    "dedent",
    "emphasize-lines",
    "force",
    "lineno-start",
    "linenos",
    "name",
    "number-lines",
];
#[cfg(feature = "office")]
const DOCTEST_OPTIONS: &[&str] = &[
    "hide",
    "no-trim-doctest-flags",
    "options",
    "pyversion",
    "skipif",
    "trim-doctest-flags",
];
#[cfg(feature = "office")]
const GRAPH_OPTIONS: &[&str] = &["align", "alt", "caption", "class", "graphviz_dot", "layout", "name"];

/// The rule of the directive `name`. A directive that is not listed keeps every line: a word too many is
/// better than a lost one.
#[cfg(feature = "office")]
fn directive_rule(name: &str) -> DirectiveRule {
    let shown = |options| DirectiveRule {
        shows_argument: true,
        options,
    };
    let hidden = |options| DirectiveRule {
        shows_argument: false,
        options,
    };
    match name.to_ascii_lowercase().as_str() {
        "admonition" | "attention" | "caution" | "danger" | "error" | "hint" | "important" | "note" | "seealso"
        | "tip" | "todo" | "warning" => shown(ADMONITION_OPTIONS),
        "compound" | "line-block" | "parsed-literal" | "topic" => shown(CLASS_AND_NAME),
        "rubric" => shown(&["class", "heading-level", "name"]),
        "sidebar" => shown(&["class", "name", "subtitle"]),
        "hlist" => shown(&["columns"]),
        "glossary" => shown(&["sorted"]),
        "table" => shown(&["align", "class", "name", "width", "widths"]),
        "csv-table" => shown(&[
            "align",
            "class",
            "delim",
            "encoding",
            "escape",
            "file",
            "header",
            "header-rows",
            "keepspace",
            "name",
            "quote",
            "stub-columns",
            "url",
            "width",
            "widths",
        ]),
        "list-table" => shown(&[
            "align",
            "class",
            "header-rows",
            "name",
            "stub-columns",
            "width",
            "widths",
        ]),
        "contents" => shown(&["backlinks", "class", "depth", "local"]),
        "autosummary" => shown(&[
            "caption",
            "class",
            "nosignatures",
            "recursive",
            "signatures",
            "template",
            "toctree",
        ]),
        "code" | "code-block" | "sourcecode" => hidden(CODE_OPTIONS),
        "literalinclude" => hidden(&[
            "append",
            "caption",
            "class",
            "dedent",
            "diff",
            "emphasize-lines",
            "encoding",
            "end-at",
            "end-before",
            "force",
            "language",
            "lineno-match",
            "lineno-start",
            "linenos",
            "lines",
            "name",
            "prepend",
            "pyobject",
            "start-after",
            "start-at",
            "tab-width",
        ]),
        "toctree" => hidden(&[
            "caption",
            "class",
            "glob",
            "hidden",
            "includehidden",
            "maxdepth",
            "name",
            "numbered",
            "reversed",
            "titlesonly",
        ]),
        "digraph" | "graph" | "graphviz" => hidden(GRAPH_OPTIONS),
        "inheritance-diagram" => hidden(&["caption", "include-subclasses", "parts", "private-bases", "top-classes"]),
        "plot" => hidden(&[
            "align",
            "alt",
            "caption",
            "class",
            "code-caption",
            "context",
            "filename-prefix",
            "format",
            "height",
            "include-source",
            "nofigs",
            "scale",
            "show-source-link",
            "width",
        ]),
        "ipython" => hidden(&["doctest", "okexcept", "okwarning", "python", "suppress", "verbatim"]),
        "doctest" | "testcleanup" | "testcode" | "testoutput" | "testsetup" => hidden(DOCTEST_OPTIONS),
        "container" | "index" => hidden(&["name"]),
        "raw" => hidden(&["class", "encoding", "file", "url"]),
        "module" | "py:module" => hidden(&[
            "deprecated",
            "no-contents-entry",
            "no-index",
            "no-index-entry",
            "no-typesetting",
            "nocontentsentry",
            "noindex",
            "platform",
            "synopsis",
        ]),
        "class" | "codeauthor" | "cssclass" | "currentmodule" | "default-domain" | "default-role" | "highlightlang"
        | "meta" | "moduleauthor" | "only" | "productionlist" | "program" | "py:currentmodule" | "role"
        | "rst-class" | "sectionauthor" | "tabularcolumns" | "title" => hidden(&[]),
        _ => shown(&[]),
    }
}

/// Native Rust reStructuredText extractor.
///
/// Parses RST documents using document tree parsing and extracts:
/// - Metadata from field lists
/// - Document structure (headings, sections)
/// - Text content and inline formatting
/// - Code blocks and directives
/// - Tables and lists
#[cfg_attr(alef, alef(skip))]
#[cfg(feature = "office")]
pub struct RstExtractor;

/// Wrap a `.. math::` block that uses alignment columns in an `aligned`
/// environment. Sphinx renders such blocks inside an align environment, so a
/// bare `E &= mc^2 \\ F &= \pi E` is only valid LaTeX with the wrapper.
#[cfg(feature = "office")]
use crate::extraction::latex_shape::wrap_aligned_math;

/// Hyperlink targets and `replace::` substitutions, which a reference may use before the
/// definition appears.
#[cfg(feature = "office")]
#[derive(Default)]
struct RstReferences<'a> {
    /// Target name (normalized) -> URL, from `.. _name: url`.
    targets: AHashMap<String, String>,
    /// Substitution name (normalized) -> replacement text, from `.. |name| replace:: text`.
    substitutions: AHashMap<String, String>,
    /// Charged for the text substitutions add, so their expansion stays within the content limit
    budget: Option<std::cell::RefCell<&'a mut SecurityBudget>>,
    /// The limit an expansion ran into; the document is then refused
    exceeded: std::cell::RefCell<Option<crate::extractors::security::SecurityError>>,
}

#[cfg(feature = "office")]
impl RstReferences<'_> {
    /// Reference names match case-insensitively and with whitespace collapsed, as in docutils.
    fn normalize(name: &str) -> String {
        name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    }

    /// Whether `len` more bytes of expanded text fit the budget. The first refusal is kept and
    /// makes the extraction fail.
    fn charge(&self, len: usize) -> bool {
        if self.exceeded.borrow().is_some() {
            return false;
        }
        let Some(budget) = &self.budget else {
            return true;
        };
        match budget.borrow_mut().account_text(len) {
            Ok(()) => true,
            Err(error) => {
                self.exceeded.replace(Some(error));
                false
            }
        }
    }

    /// The column of the first character of `line` that is not white space. A tab reaches to the next
    /// multiple of eight columns.
    fn column(line: &str) -> usize {
        Self::width(&line[..line.len() - line.trim_start().len()])
    }

    /// The number of columns that `start`, the start of a line, takes.
    fn width(start: &str) -> usize {
        start
            .chars()
            .fold(0, |column, c| if c == '\t' { (column / 8 + 1) * 8 } else { column + 1 })
    }

    /// The text after the marker of a list item, if `text` starts with one: a bullet, or a number, a
    /// letter, a short Roman number or `#` with `.`, `)` or `( )`. `Etc.` is a word and no marker.
    fn after_list_marker(text: &str) -> Option<&str> {
        let (marker, rest) = text.split_once(char::is_whitespace)?;
        let number = marker.strip_suffix('.').or_else(|| {
            let number = marker.strip_suffix(')')?;
            Some(number.strip_prefix('(').unwrap_or(number))
        });
        let is_number = number.is_some_and(|number| {
            !number.is_empty()
                && (number == "#"
                    || number.chars().all(|c| c.is_ascii_digit())
                    || number.chars().all(|c| "ivxIVX".contains(c))
                    || (number.len() == 1 && number.starts_with(|c: char| c.is_ascii_alphabetic())))
        });
        let is_marker = is_number || matches!(marker, "-" | "*" | "+" | "•" | "‣" | "⁃");
        is_marker.then(|| rest.trim_start())
    }

    /// Whether `text` starts a field: `:name: value`. A role, as in ``:ref:`a: b` ``, is no field.
    fn is_field(text: &str) -> bool {
        text.strip_prefix(':')
            .and_then(|rest| rest.split_once(": "))
            .is_some_and(|(name, _)| !name.is_empty() && !name.starts_with(char::is_whitespace) && !name.contains(":`"))
    }

    /// The text of `line` after the markers of the list items that start on it, and the column of it.
    fn item_text(line: &str) -> (&str, usize) {
        let mut text = line.trim_start();
        while let Some(rest) = Self::after_list_marker(text) {
            text = rest;
        }
        (text, Self::width(&line[..line.len() - text.len()]))
    }

    /// On which lines a block, such as a directive or a list item, can start: below a blank line, a border
    /// or an underline, at a change of the indent, and below another item or explicit markup. Every other
    /// line continues the paragraph above it, whatever it looks like.
    fn block_starts(lines: &[&str]) -> Vec<bool> {
        let mut starts = vec![true; lines.len()];
        for index in 1..lines.len() {
            let above = lines[index - 1].trim_end();
            if above.is_empty() {
                continue;
            }
            let trimmed = above.trim_start();
            let (text, text_column) = Self::item_text(above);
            let column = Self::column(lines[index]);
            let is_item = starts[index - 1] && text.len() < trimmed.len();
            let is_field = starts[index - 1] && Self::is_field(text);
            let is_explicit = starts[index - 1] && trimmed.starts_with(".. ");
            starts[index] = match Self::column(above).cmp(&column) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Equal => {
                    let is_border = trimmed.len() > 2 && trimmed.chars().all(|c| c.is_ascii_punctuation() || c == ' ');
                    is_item || is_field || is_explicit || is_border
                }
                // Text on the line of a directive, a field or an item goes on below it ~keep
                std::cmp::Ordering::Less if is_explicit => {
                    Self::directive(trimmed).is_some_and(|(_, argument)| argument.is_empty())
                }
                std::cmp::Ordering::Less => !is_field && !(is_item && text_column == column),
            };
        }
        starts
    }

    /// For each line, the column of the body below it: the least column of the lines that follow and are
    /// deeper than its text. `None` if the next line with text is not deeper.
    ///
    /// One pass from the last line up reads each line once, so that nesting does not multiply the work.
    fn body_columns(lines: &[&str], starts: &[bool]) -> Vec<Option<usize>> {
        let mut bodies = vec![None; lines.len()];
        // The columns of the lines below that can still bound a body, the nearest and deepest last ~keep
        let mut below: Vec<usize> = Vec::new();
        for (index, line) in lines.iter().enumerate().rev() {
            if line.trim().is_empty() {
                continue;
            }
            let column = Self::column(line);
            let opener = if starts[index] { Self::item_text(line).1 } else { column };
            while below.last().is_some_and(|&deeper| deeper > opener) {
                bodies[index] = below.pop();
            }
            while below.last().is_some_and(|&deeper| deeper >= column) {
                below.pop();
            }
            below.push(column);
        }
        bodies
    }

    /// The name and the argument of `trimmed`, if it starts a directive: `.. name:: argument`. The name
    /// is one word, one space may stand before the `::`, and white space or the end of the line follows it.
    fn directive(trimmed: &str) -> Option<(&str, &str)> {
        let (name, argument) = trimmed.strip_prefix(".. ")?.trim_start().split_once("::")?;
        let name = name.strip_suffix(' ').unwrap_or(name);
        let is_directive = name.starts_with(char::is_alphanumeric)
            && !name.contains(char::is_whitespace)
            && (argument.is_empty() || argument.starts_with(char::is_whitespace));
        is_directive.then(|| (name, argument.trim()))
    }

    /// Whether `lines[index]` starts a comment that holds the indented lines below it. A `..` alone above
    /// a blank line is an empty comment: the indented paragraph below it is text.
    fn opens_comment(lines: &[&str], index: usize) -> bool {
        let trimmed = lines[index].trim();
        let is_empty = trimmed == ".." && lines.get(index + 1).is_none_or(|next| next.trim().is_empty());
        Self::is_comment(trimmed) && !is_empty
    }

    /// Whether `trimmed` (a line without its indentation) starts an RST comment: `..` alone, or
    /// followed by text that is not a directive, target, substitution, footnote or citation.
    fn is_comment(trimmed: &str) -> bool {
        let Some(rest) = trimmed.strip_prefix("..") else {
            return false;
        };
        if rest.is_empty() {
            return true;
        }
        let Some(rest) = rest.strip_prefix(' ') else {
            return false;
        };
        let rest = rest.trim_start();
        Self::directive(trimmed).is_none()
            && !Self::is_target(rest)
            && !Self::is_substitution(rest)
            && !Self::is_label(rest)
    }

    /// Whether `rest`, the text after `..`, is a hyperlink target: `_name:`, `` _`a name`: `` or the
    /// anonymous `__`.
    fn is_target(rest: &str) -> bool {
        let Some(name) = rest.strip_prefix('_') else {
            return false;
        };
        name.starts_with('_')
            || name
                .match_indices(':')
                .any(|(colon, _)| colon > 0 && name[colon + 1..].chars().next().is_none_or(char::is_whitespace))
    }

    /// The address of the anonymous target `__ address` on `lines[index]`, the short form of
    /// `.. __: address`. As in docutils it is explicit markup only in a block of its own, here below a
    /// blank line or other explicit markup; otherwise the line is text. An alias (`name_`) is no address.
    fn anonymous_target<'a>(lines: &[&'a str], index: usize) -> Option<&'a str> {
        let url = lines[index].trim().strip_prefix("__ ")?.trim();
        let starts_block = index.checked_sub(1).is_none_or(|above| {
            let above = lines[above].trim();
            above.is_empty() || above.starts_with(".. ") || above.starts_with("__ ")
        });
        let goes_on = lines
            .get(index + 1)
            .is_some_and(|next| !next.trim().is_empty() && Self::column(next) > Self::column(lines[index]));
        let is_address = !url.is_empty() && !url.contains(char::is_whitespace) && !url.ends_with('_');
        (starts_block && !goes_on && is_address).then_some(url)
    }

    /// Whether `rest` is a substitution definition: `|name| directive::`.
    fn is_substitution(rest: &str) -> bool {
        rest.strip_prefix('|')
            .and_then(|rest| rest.split_once('|'))
            .is_some_and(|(name, definition)| {
                !name.is_empty()
                    && !name.starts_with(char::is_whitespace)
                    && definition.starts_with(char::is_whitespace)
                    && Self::directive(&format!(".. {}", definition.trim_start())).is_some()
            })
    }

    /// Whether `rest` is the label of a footnote or citation: `[1]`, `[#name]`, `[*]` or `[name]`.
    fn is_label(rest: &str) -> bool {
        rest.strip_prefix('[')
            .and_then(|rest| rest.split_once(']'))
            .is_some_and(|(label, text)| {
                !label.is_empty()
                    && (label == "*"
                        || label
                            .trim_start_matches('#')
                            .chars()
                            .all(|c| c.is_alphanumeric() || "-_.:+".contains(c)))
                    && text.chars().next().is_none_or(char::is_whitespace)
            })
    }

    /// Which lines are literal text: the body of a directive in `LITERAL_BODIES`, the literal block
    /// after a paragraph that ends in `::`, and the rows of a simple table. `ends` are the
    /// block ends.
    fn literal_lines(lines: &[&str], ends: &[usize], table_ends: &AHashMap<usize, usize>) -> Vec<bool> {
        let closers = Self::table_closers(lines);
        let starts = Self::block_starts(lines);
        let bodies = Self::body_columns(lines, &starts);
        let mut literal = vec![false; lines.len()];
        let mut index = 0;
        while index < lines.len() {
            let trimmed = lines[index].trim();
            if literal[index] {
                index += 1;
                continue;
            }
            if Self::opens_comment(lines, index) {
                index = ends[index];
                continue;
            }
            if let Some((name, argument)) = Self::directive(trimmed) {
                let name = name.to_ascii_lowercase();
                if LITERAL_BODIES.contains(&name.as_str()) {
                    literal[index + 1..ends[index]].fill(true);
                } else if starts[index] && TITLED.contains(&name.as_str()) {
                    // A title that ends in `::` opens no literal block ~keep
                    let column = Self::column(lines[index]);
                    let is_title = |line: &&str| !line.trim().is_empty() && Self::column(line) > column;
                    index += 1 + lines[index + 1..].iter().take_while(|line| is_title(line)).count();
                    continue;
                } else if trimmed.ends_with("::")
                    && (!starts[index] || (BODY_ON_DIRECTIVE_LINE.contains(&name.as_str()) && !argument.is_empty()))
                {
                    Self::mark_literal_block(lines, index, starts[index], bodies[index], &mut literal);
                }
            } else if let Some(&closer) = closers.get(&index) {
                // A line right under the table must not carry the search on to the border of a later table ~keep
                let closer = table_ends.get(&index).copied().unwrap_or(closer);
                let columns = RstExtractor::simple_table_column_ranges(lines[index]);
                let gap = columns[0].1..columns[1].0;
                for row in index + 1..=closer {
                    if !Self::is_comment(lines[row].trim()) || Self::is_dotted_row(lines, row, &gap) {
                        literal[row] = true;
                    }
                }
            } else if RstExtractor::opens_literal_block(trimmed) && !Self::underlines_a_title(lines, index) {
                Self::mark_literal_block(lines, index, starts[index], bodies[index], &mut literal);
            }
            index += 1;
        }
        literal
    }

    /// Whether `lines[index]` underlines the title on the line above it. A line of colons also ends the
    /// introduction of a literal block, so it is an underline only under a title that can open a paragraph
    /// there, as docutils reads it. It then introduces no literal block.
    fn underlines_a_title(lines: &[&str], index: usize) -> bool {
        if index == 0 || !RstExtractor::is_section_underline(lines[index]) {
            return false;
        }
        let underline = lines[index].trim();
        if !underline.starts_with(':') {
            return true;
        }
        let title = lines[index - 1];
        let text = title.trim();
        let is_markup = text == ".."
            || text == "|"
            || [".. ", "- ", "* ", "+ ", "| ", ">>> "]
                .iter()
                .any(|mark| text.starts_with(mark))
            || Self::is_field(text);
        if is_markup {
            return false;
        }
        let Some(above) = index.checked_sub(2).map(|at| lines[at].trim()) else {
            return true;
        };
        // An overline holds a title at any indent. Under the heading before, its own title starts the block
        above == underline
            || (Self::column(title) == Self::column(lines[index])
                && (above.is_empty()
                    || (RstExtractor::is_section_underline(above)
                        && index >= 3
                        && !lines[index - 3].trim().is_empty()
                        && (index == 3 || lines[index - 4].trim().is_empty()))))
    }

    /// Whether the `..` on `lines[row]` starts a table row and not a comment. A row leaves `gap`, the
    /// columns between the first two cells, blank and has text after it. For a `..` alone, the text is on
    /// the next line.
    fn is_dotted_row(lines: &[&str], row: usize, gap: &std::ops::Range<usize>) -> bool {
        if lines[row].trim() == ".." {
            return lines
                .get(row + 1)
                .is_some_and(|next| !next.trim().is_empty() && Self::column(next) >= gap.end);
        }
        let mut cells = lines[row].chars().skip(gap.start);
        cells.by_ref().take(gap.len()).all(char::is_whitespace) && cells.any(|c| !c.is_whitespace())
    }

    /// Mark the literal block of the paragraph on `lines[index]`: the deeper lines below it, or else the
    /// quoted lines at its column, which start with one punctuation character and end at a blank line.
    /// `starts` and `body` are the entries of the line in `block_starts` and `body_columns`. The text of a
    /// list item starts after its marker. A paragraph on the line of a directive or a field has the column
    /// of the body below it.
    fn mark_literal_block(lines: &[&str], index: usize, starts: bool, body: Option<usize>, literal: &mut [bool]) {
        let (text, opener) = if starts {
            Self::item_text(lines[index])
        } else {
            (lines[index].trim_start(), Self::column(lines[index]))
        };
        let has_body = starts && (text.starts_with(".. ") || Self::is_field(text));
        let Some(first) = (index + 1..lines.len()).find(|&next| !lines[next].trim().is_empty()) else {
            return;
        };
        let column = Self::column(lines[first]);
        let paragraph = if has_body {
            let Some(body) = body else {
                return;
            };
            body
        } else {
            opener
        };
        let quote = lines[first].trim().chars().next().filter(char::is_ascii_punctuation);
        for next in first..lines.len() {
            let trimmed = lines[next].trim();
            let is_inside = if column > paragraph {
                trimmed.is_empty() || Self::column(lines[next]) > paragraph
            } else {
                column == paragraph
                    && Self::column(lines[next]) == column
                    && quote.is_some_and(|quote| trimmed.starts_with(quote))
            };
            if !is_inside {
                break;
            }
            literal[next] = true;
        }
    }

    /// Whether `line` is a border of a simple table with two columns or more.
    fn is_table_border(line: &str) -> bool {
        let mut groups = line.split_whitespace();
        groups.clone().count() > 1 && groups.all(|group| group.chars().all(|c| c == '='))
    }

    /// For each top border of a simple table with two columns or more, the border that ends the table, if
    /// the borders show it.
    ///
    /// Before the next blank line, it is the last line equal to the top border when three or more stand
    /// there. The second of only two can be the header border, so it closes nothing. A second border right
    /// above the blank line ends the table there. In every other case the body can hold blank lines, and
    /// the closing border stands below them. One pass from the last line up finds them all. Only the last
    /// two equal borders of a block look below it, so that many tables do not multiply the work.
    fn table_ends(lines: &[&str]) -> AHashMap<usize, usize> {
        let mut ends = AHashMap::new();
        // The last line of each border before the next blank line, and how many of them stand there ~keep
        let mut borders: AHashMap<&str, (usize, usize)> = AHashMap::new();
        let mut blank = lines.len();
        // The nearest line of `=` below the current line, and the first one below the next blank line ~keep
        let mut separator = None;
        let mut separator_below = None;
        for (index, line) in lines.iter().enumerate().rev() {
            if line.trim().is_empty() {
                // A new map: to clear a map that was large once costs its whole size each time ~keep
                borders = AHashMap::new();
                blank = index;
                separator_below = separator;
            } else if RstExtractor::is_simple_table_separator(line) {
                separator = Some(index);
                if !Self::is_table_border(line) {
                    continue;
                }
                let (last, count) = borders.entry(line.trim_end()).or_insert((index, 0));
                *count += 1;
                if *count > 2 {
                    ends.insert(index, *last);
                    continue;
                }
                // A border with a blank line right under it is more likely an end than a top ~keep
                if blank == index + 1 {
                    continue;
                }
                // The second of two borders right above a blank line or the end closes the table there ~keep
                if *count == 2 && *last + 1 == blank {
                    ends.insert(index, *last);
                    continue;
                }
                if let Some(closer) = separator_below
                    && Self::closes_below_blank_lines(lines, index, blank, closer)
                {
                    ends.insert(index, closer);
                }
            }
        }
        ends
    }

    /// Whether `lines[closer]`, the first line of `=` below the blank line, closes the table that starts on
    /// `lines[top]`. It must stand at the indent of the top border, equal it and have a blank line or
    /// nothing below it: the top border of a later table has a row below it. Every line above it must fit
    /// the columns and read as a table row rather than a comment, list item, heading or code introduction,
    /// as docutils requires, so that no comment shows and no word of a paragraph is cut and a list or
    /// literal block stays text.
    fn closes_below_blank_lines(lines: &[&str], top: usize, blank: usize, closer: usize) -> bool {
        if lines[closer].trim_end() != lines[top].trim_end()
            || Self::column(lines[closer]) != Self::column(lines[top])
            || lines.get(closer + 1).is_some_and(|line| !line.trim().is_empty())
        {
            return false;
        }
        let columns = RstExtractor::simple_table_column_ranges(lines[top].trim_end());
        let gap = columns[0].1..columns[1].0;
        lines[blank..closer].iter().enumerate().all(|(offset, line)| {
            let row = blank + offset;
            let trimmed = line.trim();
            (!Self::is_comment(trimmed) || Self::is_dotted_row(lines, row, &gap))
                && RstExtractor::fits_columns(line, &columns)
                && !RstExtractor::is_list_item(trimmed)
                && !RstExtractor::opens_literal_block(trimmed)
                && !trimmed.starts_with("::")
                && !RstExtractor::is_section_underline(trimmed)
        })
    }

    /// For each border of a simple table with two columns or more, the next border at its column that
    /// ends a table: one with a blank line or nothing below it.
    fn table_closers(lines: &[&str]) -> AHashMap<usize, usize> {
        let mut closers = AHashMap::new();
        let mut closer_at_column = AHashMap::new();
        for (index, line) in lines.iter().enumerate().rev() {
            if !Self::is_table_border(line) {
                continue;
            }
            let column = Self::column(line);
            if let Some(&closer) = closer_at_column.get(&column) {
                closers.insert(index, closer);
            }
            if lines.get(index + 1).is_none_or(|next| next.trim().is_empty()) {
                closer_at_column.insert(column, index);
            }
        }
        closers
    }

    /// Whether the indented block after `trimmed` is not RST markup: the literal block after a
    /// paragraph ending in `::` or the body of a code or raw directive. A comment is one too: see
    /// `opens_comment`.
    fn opens_inactive_block(trimmed: &str) -> bool {
        let is_literal_intro = RstExtractor::opens_literal_block(trimmed);
        let is_code_directive = RstExtractor::is_verbatim_directive(trimmed);
        is_literal_intro || is_code_directive
    }

    fn collect(lines: &[&str]) -> Self {
        let mut references = Self::default();
        // The indentation of the line that opened a literal, code or comment block: the lines ~keep
        // indented deeper belong to it, and a definition shown there is not in effect ~keep
        let mut inactive_indent: Option<usize> = None;
        // The first line after the body of the substitution definition last read ~keep
        let mut skip_until = 0;
        for (index, line) in lines.iter().enumerate() {
            if index < skip_until {
                continue;
            }
            let trimmed = line.trim();
            let indent = Self::column(line);
            if let Some(block_indent) = inactive_indent {
                if trimmed.is_empty() || indent > block_indent {
                    continue;
                }
                inactive_indent = None;
            }
            if Self::opens_comment(lines, index) {
                inactive_indent = Some(indent);
                continue;
            }
            if Self::opens_inactive_block(trimmed) {
                inactive_indent = Some(indent);
            }
            if let Some(rest) = trimmed.strip_prefix(".. _") {
                // `.. _name: url`, or `` .. _`name: with a colon`: url `` ~keep
                let target = match rest.strip_prefix('`') {
                    Some(quoted) => quoted.split_once("`:"),
                    None => rest.split_once(": "),
                };
                // A URL ending in `_` names another target (an alias), not an address ~keep
                if let Some((name, url)) = target
                    && let url = url.trim()
                    && !name.is_empty()
                    && !url.is_empty()
                    && !url.ends_with('_')
                {
                    references.targets.insert(Self::normalize(name), url.to_string());
                }
            } else if let Some(rest) = trimmed.strip_prefix(".. |")
                && let Some((name, directive)) = rest.split_once('|')
                && let Some(text) = directive.trim_start().strip_prefix("replace::")
            {
                let mut text = text.trim().to_string();
                // The definition continues on lines indented deeper than it is; the next ~keep
                // definition at the same indentation is its own ~keep
                for (offset, next) in lines[index + 1..].iter().enumerate() {
                    if next.trim().is_empty() || Self::column(next) <= indent {
                        break;
                    }
                    text.push(' ');
                    text.push_str(next.trim());
                    // A body line is read once, here, not again as a line of its own ~keep
                    skip_until = index + 2 + offset;
                }
                references.substitutions.insert(Self::normalize(name), text);
            }
        }
        references
    }
}

/// Tracks whether indented continuation lines of a list item or field body are comments to hide.
///
/// A literal block (`Example::`) or verbatim directive nested in explicit markup opens a block
/// whose lines stay literal until its indentation ends. A comment hides its deeper indented body
/// until its indentation ends, as in [`RstReferences::collect`]. Other comment lines inside a
/// directive, comment, target or substitution body are hidden. ~keep
#[cfg(feature = "office")]
struct RstContinuationComments {
    active: bool,
    block_indent: Option<usize>,
    comment_indent: Option<usize>,
}

#[cfg(feature = "office")]
impl RstContinuationComments {
    /// The explicit-markup content after any enclosing list-item or field-list markers.
    fn explicit_content(line: &str) -> &str {
        let mut content = line.trim();
        loop {
            let Some(next) =
                RstExtractor::list_item_content(content).or_else(|| RstExtractor::field_list_content(content))
            else {
                return content;
            };
            let next = next.trim_start();
            if next.len() >= content.len() {
                return content;
            }
            content = next;
        }
    }

    fn new(content: &str) -> Self {
        let content = Self::explicit_content(content);
        let active = content.starts_with(".. ") && !RstExtractor::is_verbatim_directive(content);
        Self {
            active,
            block_indent: (active && RstExtractor::directive_opens_literal_block(content)).then_some(0),
            comment_indent: None,
        }
    }

    /// Whether a comment body is open and blank lines stay part of its continuation.
    fn in_comment(&self) -> bool {
        self.comment_indent.is_some()
    }

    fn skips(&mut self, line: &str) -> bool {
        if !self.active {
            return false;
        }
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        if let Some(comment_indent) = self.comment_indent {
            if trimmed.is_empty() || indent > comment_indent {
                return true;
            }
            self.comment_indent = None;
        }
        if let Some(block_indent) = self.block_indent {
            if indent > block_indent {
                return false;
            }
            self.block_indent = None;
        }
        let content = Self::explicit_content(trimmed);
        if RstExtractor::is_verbatim_directive(content)
            || RstExtractor::opens_literal_block(content)
            || RstExtractor::directive_opens_literal_block(content)
        {
            self.block_indent = Some(indent);
            return false;
        }
        if RstReferences::is_comment(content) {
            self.comment_indent = Some(indent);
            return true;
        }
        false
    }
}

#[cfg(feature = "office")]
impl RstExtractor {
    /// Create a new RST extractor.
    pub(crate) fn new() -> Self {
        Self
    }

    /// The document metadata the field lists of `content` declare.
    fn extract_metadata(content: &str) -> Metadata {
        let mut metadata = Metadata::default();
        let mut additional: AHashMap<Cow<'static, str>, serde_json::Value> = AHashMap::new();

        Self::collect_field_metadata(content, &mut additional);

        metadata.title = additional
            .remove(&Cow::Borrowed(metadata_keys::TITLE))
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        metadata.authors = additional
            .remove(&Cow::Borrowed(metadata_keys::AUTHOR))
            .and_then(|v| v.as_str().map(|s| vec![s.to_string()]));
        let date = additional
            .remove(&Cow::Borrowed(metadata_keys::DATE))
            .and_then(|v| v.as_str().map(|s| s.to_string()));

        metadata.additional = additional;
        if let Some(date) = date {
            crate::extractors::frontmatter_utils::set_created_date(&mut metadata, &date);
        }
        metadata
    }

    /// Add every field list entry outside headings, literal blocks and directive bodies.
    fn collect_field_metadata(content: &str, metadata: &mut AHashMap<Cow<'static, str>, serde_json::Value>) {
        let lines: Vec<&str> = content.lines().collect();
        let mut i = 0;

        while i < lines.len() {
            let line = lines[i];
            let trimmed = line.trim();

            if trimmed.starts_with(':')
                && let Some((key, value)) = Self::parse_field_list_line(line)
            {
                let mut full_value = value.clone();
                let mut comment_filter = RstContinuationComments::new(&full_value);
                while i + 1 < lines.len() {
                    let next = lines[i + 1];
                    if next.trim().is_empty() {
                        if !comment_filter.in_comment() {
                            break;
                        }
                        i += 1;
                        continue;
                    }
                    if !(next.starts_with("   ") || next.starts_with("\t")) {
                        break;
                    }
                    if comment_filter.skips(next) {
                        i += 1;
                        continue;
                    }
                    full_value.push('\n');
                    full_value.push_str(next);
                    i += 1;
                }
                Self::add_metadata_field(&key, &full_value, metadata);
                i += 1;
                continue;
            }

            if Self::is_section_underline(trimmed)
                && i + 2 < lines.len()
                && !lines[i + 1].trim().is_empty()
                && Self::is_section_underline(lines[i + 2])
                && trimmed.chars().next() == lines[i + 2].trim().chars().next()
            {
                i += 3;
                continue;
            }

            if i + 1 < lines.len() && RstReferences::underlines_a_title(&lines, i + 1) && !trimmed.is_empty() {
                i += 2;
                continue;
            }

            if trimmed.starts_with(".. code-block::") || trimmed.starts_with(".. code::") {
                i += 1;
                while i < lines.len() && lines[i].trim().is_empty() {
                    i += 1;
                }
                while i < lines.len() && (lines[i].starts_with("   ") || lines[i].is_empty()) {
                    i += 1;
                }
                continue;
            }

            if trimmed.starts_with(".. highlight::") {
                i += 1;
                continue;
            }

            if Self::opens_literal_block(trimmed) {
                i += 1;
                while i < lines.len() && (lines[i].starts_with("    ") || lines[i].is_empty()) {
                    i += 1;
                }
                continue;
            }

            if !Self::is_list_item(line) && (trimmed.starts_with(".. ") || trimmed == "..") {
                // An image directive is its own line; every other directive owns its indented body.
                let is_image = trimmed
                    .strip_prefix(".. ")
                    .is_some_and(|directive| directive.starts_with("image::"));
                i += 1;
                if !is_image {
                    while i < lines.len() && (lines[i].starts_with("   ") || lines[i].is_empty()) {
                        i += 1;
                    }
                }
                continue;
            }

            i += 1;
        }
    }

    /// Parse a field list line (e.g., ":Author: John Doe")
    fn parse_field_list_line(line: &str) -> Option<(String, String)> {
        let trimmed = line.trim();
        if !trimmed.starts_with(':') {
            return None;
        }

        let rest = &trimmed[1..];
        if let Some(end_pos) = rest.find(':') {
            let key = rest[..end_pos].to_string();
            if key.is_empty() {
                return None;
            }
            let value = rest[end_pos + 1..].trim().to_string();
            return Some((key, value));
        }

        None
    }

    /// Add a metadata field from RST field list.
    fn add_metadata_field(key: &str, value: &str, metadata: &mut AHashMap<Cow<'static, str>, serde_json::Value>) {
        let key_lower = key.to_lowercase();
        match key_lower.as_str() {
            "author" | "authors" => {
                metadata.insert(
                    Cow::Borrowed(metadata_keys::AUTHOR),
                    serde_json::Value::String(value.to_string()),
                );
            }
            "date" => {
                metadata.insert(
                    Cow::Borrowed(metadata_keys::DATE),
                    serde_json::Value::String(value.to_string()),
                );
            }
            "version" | "revision" => {
                metadata.insert(
                    Cow::Borrowed(metadata_keys::VERSION),
                    serde_json::Value::String(value.to_string()),
                );
            }
            "title" => {
                metadata.insert(
                    Cow::Borrowed(metadata_keys::TITLE),
                    serde_json::Value::String(value.to_string()),
                );
            }
            _ => {
                metadata.insert(
                    Cow::Owned(format!("{}{key_lower}", metadata_keys::FIELD_PREFIX)),
                    serde_json::Value::String(value.to_string()),
                );
            }
        }
    }

    /// Check if a line is a section underline.
    fn is_section_underline(line: &str) -> bool {
        let trimmed = line.trim();
        if trimmed.len() < 3 {
            return false;
        }
        let chars: Vec<char> = trimmed.chars().collect();
        let first = chars[0];
        // Three colons can end a short line that introduces a literal block, so a heading needs four ~keep
        let is_adornment =
            matches!(first, '=' | '-' | '~' | '+' | '^' | '"' | '`' | '#' | '*') || (first == ':' && chars.len() >= 4);
        is_adornment && chars.iter().all(|c| *c == first)
    }

    /// Check if a line is a list item.
    fn is_list_item(line: &str) -> bool {
        let trimmed = line.trim_start();
        if trimmed.starts_with("* ")
            || trimmed.starts_with("+ ")
            || trimmed.starts_with("- ")
            || trimmed.starts_with("*\t")
            || trimmed.starts_with("+\t")
            || trimmed.starts_with("-\t")
        {
            return true;
        }
        if trimmed.starts_with("#. ")
            || trimmed.starts_with("#.\t")
            || trimmed.starts_with("(#) ")
            || trimmed.starts_with("(#)\t")
        {
            return true;
        }
        if trimmed.starts_with('(')
            && let Some(close) = trimmed.find(')')
            && close > 1
            && close < 6
        {
            let inner = &trimmed[1..close];
            let after = &trimmed[close + 1..];
            if (after.starts_with(' ') || after.starts_with('\t'))
                && (inner.chars().all(|c| c.is_alphanumeric()) || inner == "#")
            {
                return true;
            }
        }
        let sep_pos = trimmed.find([' ', '\t']);
        if let Some(space_pos) = sep_pos
            && space_pos > 0
            && space_pos < 6
        {
            let prefix = &trimmed[..space_pos];
            if prefix.ends_with('.') || prefix.ends_with(')') {
                let body = &prefix[..prefix.len() - 1];
                if body.chars().all(|c| c.is_ascii_digit()) {
                    return true;
                }
                if body.chars().all(|c| c.is_ascii_alphabetic()) && body.len() <= 3 {
                    return true;
                }
            }
        }
        false
    }

    /// Whether `trimmed` is a directive whose indented body is kept verbatim.
    fn is_verbatim_directive(trimmed: &str) -> bool {
        ["code", "code-block", "sourcecode", "raw", "math"]
            .iter()
            .any(|name| trimmed.starts_with(&format!(".. {name}::")))
    }

    /// The content of a list item line after its bullet or enumerator marker.
    fn list_item_content(trimmed: &str) -> Option<&str> {
        if !Self::is_list_item(trimmed) {
            return None;
        }
        for prefix in ["* ", "*\t", "+ ", "+\t", "- ", "-\t", "#. ", "#.\t", "(#) ", "(#)\t"] {
            if let Some(rest) = trimmed.strip_prefix(prefix) {
                return Some(rest.trim_start());
            }
        }
        let space_pos = trimmed.find([' ', '\t'])?;
        Some(trimmed[space_pos + 1..].trim_start())
    }

    /// The body of a field list line after its `:name:` marker.
    fn field_list_content(trimmed: &str) -> Option<&str> {
        let rest = trimmed.strip_prefix(':')?;
        let (name, value) = rest.split_once(':')?;
        (!name.is_empty()).then(|| value.trim_start())
    }

    /// Whether `trimmed` is a directive whose text on the directive line is body text ending in `::`,
    /// so the indented block below it is a literal block, as in `.. note:: See::`. A titled directive
    /// (`.. admonition:: See::`), a comment, a target or a substitution keeps its line as markup.
    fn directive_opens_literal_block(trimmed: &str) -> bool {
        RstReferences::directive(trimmed).is_some_and(|(name, argument)| {
            BODY_ON_DIRECTIVE_LINE.contains(&name.to_ascii_lowercase().as_str())
                && !argument.is_empty()
                && argument.ends_with("::")
        })
    }

    /// Whether a line ends in `::` as a paragraph introducing a literal block.
    ///
    /// A list item or field list whose content starts with explicit markup (`.. directive`,
    /// comment, target or substitution) holds markup, not prose, so docutils starts no literal
    /// block at its trailing colons, except for a directive whose line text is body text and ends
    /// in `::` (a note, for instance), whose `::` opens a literal block.
    fn opens_literal_block(trimmed: &str) -> bool {
        if !trimmed.ends_with("::") || trimmed.starts_with("..") {
            return false;
        }
        let content = Self::list_item_content(trimmed)
            .or_else(|| Self::field_list_content(trimmed))
            .unwrap_or(trimmed);
        if content.starts_with(".. ") {
            return Self::directive_opens_literal_block(content);
        }
        true
    }

    /// Check if a line is just markup (underlines, etc.)
    fn is_markup_line(line: &str) -> bool {
        let trimmed = line.trim();
        if trimmed.len() < 3 {
            return false;
        }
        let first = trimmed.chars().next().unwrap();
        trimmed.chars().all(|c| c == first)
            && matches!(first, '=' | '-' | '~' | '+' | '^' | '"' | '`' | '#' | '*' | '/')
    }

    /// The annotation kind of a standard RST interpreted-text role.
    fn role_annotation_kind(role: &str) -> Option<AnnotationKind> {
        match role.to_ascii_lowercase().as_str() {
            "strong" => Some(AnnotationKind::Bold),
            "emphasis" | "title-reference" | "title" | "t" => Some(AnnotationKind::Italic),
            "code" | "literal" => Some(AnnotationKind::Code),
            "subscript" | "sub" => Some(AnnotationKind::Subscript),
            "superscript" | "sup" => Some(AnnotationKind::Superscript),
            _ => None,
        }
    }

    /// The address of a role whose target is a published reference. The target of any other role is a
    /// label inside the project. ~keep
    fn role_reference_url(role: &str, target: &str) -> Option<String> {
        let target = target.trim();
        if target.is_empty() || target.contains(char::is_whitespace) {
            return None;
        }
        let number = target.parse::<u32>().ok();
        match role.to_ascii_lowercase().as_str() {
            "arxiv" => Some(format!("https://arxiv.org/abs/{target}")),
            "doi" => Some(format!("https://doi.org/{target}")),
            "pep" => number.map(|number| format!("https://peps.python.org/pep-{number:04}/")),
            "rfc" => number.map(|number| format!("https://datatracker.ietf.org/doc/html/rfc{number}")),
            _ => None,
        }
    }

    /// The position of the backtick of a role, `:name:` or `:domain:name:`, that starts at `start`.
    fn role_tick(raw: &str, start: usize) -> Option<usize> {
        const MAX_ROLE_LEN: usize = 64;
        let bytes = raw.as_bytes();
        if bytes.get(start) != Some(&b':')
            || raw[..start].chars().next_back().is_some_and(char::is_alphanumeric)
            || !bytes.get(start + 1).is_some_and(u8::is_ascii_alphanumeric)
        {
            return None;
        }
        let tick = start
            + 1
            + bytes[start + 1..]
                .iter()
                .take(MAX_ROLE_LEN)
                .position(|byte| !(byte.is_ascii_alphanumeric() || b"-_+.:".contains(byte)))?;
        (bytes[tick] == b'`' && bytes[tick - 1] == b':' && bytes.get(tick + 1) != Some(&b'`')).then_some(tick)
    }

    /// The text a role at `start` shows, its annotation and the position after it.
    fn parse_role(raw: &str, start: usize) -> Option<(String, Option<AnnotationKind>, usize)> {
        let tick = Self::role_tick(raw, start)?;
        let end = Self::find_closing_single_backtick(raw, tick + 1)?;
        let role = &raw[start + 1..tick - 1];
        let inner = &raw[tick + 1..end];
        if role.eq_ignore_ascii_case("math") {
            return Some((format!("${inner}$"), None, end + 1));
        }
        if let Some(kind) = Self::role_annotation_kind(role) {
            return Some((inner.to_string(), Some(kind), end + 1));
        }
        // `title <target>` shows the title; `~a.b.c` shows `c`; `!name` shows the name ~keep
        let explicit_title = inner.strip_suffix('>').and_then(|rest| {
            let (title, target) = rest.rsplit_once('<')?;
            if title.is_empty() {
                return Some((target, target));
            }
            title.ends_with(char::is_whitespace).then(|| (title.trim_end(), target))
        });
        let target = explicit_title.map_or(inner, |(_, target)| target);
        let link = Self::role_reference_url(role, target).map(|url| AnnotationKind::Link { url, title: None });
        let text = match explicit_title {
            Some((title, _)) => title,
            None => match inner.strip_prefix('~') {
                Some(target) => target.rsplit('.').next().unwrap_or(target),
                None => inner.strip_prefix('!').unwrap_or(inner),
            },
        };
        Some((text.to_string(), link, end + 1))
    }

    /// `text` with each role replaced by what it shows, for text that keeps its other markup.
    fn strip_roles(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut copied = 0;
        let mut i = 0;
        while i < text.len() {
            // A role written in ``literal`` text is that text ~keep
            if text[i..].starts_with("``") {
                let Some(end) = text[i + 2..].find("``") else {
                    break;
                };
                i += end + 4;
                continue;
            }
            if Self::role_tick(text, i).is_some() {
                let Some((shown, _, end)) = Self::parse_role(text, i) else {
                    break;
                };
                out.push_str(&text[copied..i]);
                out.push_str(&shown);
                copied = end;
                i = end;
                continue;
            }
            i += text[i..].chars().next().map_or(1, char::len_utf8);
        }
        out.push_str(&text[copied..]);
        out
    }

    /// Strip RST inline markup from text and produce annotations with byte offsets
    /// into the stripped text.
    ///
    /// Handles: `**strong**` (bold), `*emphasis*` (italic), ``` ``literal`` ``` (code),
    /// `` `interpreted` `` (code), and standard roles such as `:code:`text``.
    fn parse_inline_markup(raw: &str, references: &RstReferences) -> (String, Vec<TextAnnotation>) {
        let mut out = String::with_capacity(raw.len());
        let mut annotations = Vec::new();
        let bytes = raw.as_bytes();
        let len = bytes.len();
        let mut i = 0;
        // Whether a marker can close does not depend on where its span opened, so after one search ~keep
        // fails none is repeated: unmatched asterisks stay linear ~keep
        let (mut bold_can_close, mut italic_can_close) = (true, true);
        let mut roles_can_close = true;

        while i < len {
            if roles_can_close && Self::role_tick(raw, i).is_some() {
                if let Some((text, kind, end)) = Self::parse_role(raw, i) {
                    let start = out.len() as u32;
                    out.push_str(&text);
                    if let Some(kind) = kind
                        && start < out.len() as u32
                    {
                        annotations.push(TextAnnotation {
                            start,
                            end: out.len() as u32,
                            kind,
                        });
                    }
                    i = end;
                    continue;
                }
                roles_can_close = false;
            }
            let marker = match &bytes[i..] {
                [b'*', b'*', ..] if bold_can_close => Some(("**", AnnotationKind::Bold)),
                [b'*', next, ..] if *next != b'*' && italic_can_close => Some(("*", AnnotationKind::Italic)),
                _ => None,
            };
            if let Some((marker, kind)) = marker
                && Self::opens_emphasis(raw, i, marker.len())
            {
                if let Some(end) = Self::find_emphasis_end(raw, i + marker.len(), marker) {
                    let start = out.len() as u32;
                    out.push_str(&raw[i + marker.len()..end]);
                    annotations.push(TextAnnotation {
                        start,
                        end: out.len() as u32,
                        kind,
                    });
                    i = end + marker.len();
                    continue;
                }
                if marker.len() == 2 {
                    bold_can_close = false;
                } else {
                    italic_can_close = false;
                }
            }
            if i + 1 < len
                && bytes[i] == b'`'
                && bytes[i + 1] == b'`'
                && let Some(end) = Self::find_closing_marker(raw, i + 2, "``")
            {
                let inner = &raw[i + 2..end];
                let start = out.len() as u32;
                out.push_str(inner);
                let end_off = out.len() as u32;
                if start < end_off {
                    annotations.push(TextAnnotation {
                        start,
                        end: end_off,
                        kind: AnnotationKind::Code,
                    });
                }
                i = end + 2;
                continue;
            }
            if bytes[i] == b'`'
                && (i + 1 >= len || bytes[i + 1] != b'`')
                && let Some(end) = Self::find_closing_single_backtick(raw, i + 1)
            {
                let inner = &raw[i + 1..end];
                let after_close = end + 1;
                if after_close < len && bytes[after_close] == b'_' {
                    // `__` ends an anonymous reference ~keep
                    let reference_end = if bytes.get(after_close + 1) == Some(&b'_') {
                        after_close + 2
                    } else {
                        after_close + 1
                    };
                    // An embedded address stands alone or after white space; `vector<int>` is a name ~keep
                    if let Some(angle_start) = inner.rfind('<')
                        && inner.ends_with('>')
                        && inner[..angle_start].chars().next_back().is_none_or(char::is_whitespace)
                    {
                        let url = inner[angle_start + 1..inner.len() - 1].trim().to_string();
                        // Without a text of its own the reference shows the address ~keep
                        let link_text = match inner[..angle_start].trim() {
                            "" => url.trim_end_matches('_'),
                            text => text,
                        };
                        let start = out.len() as u32;
                        out.push_str(link_text);
                        let end_off = out.len() as u32;
                        if start < end_off {
                            annotations.push(TextAnnotation {
                                start,
                                end: end_off,
                                kind: AnnotationKind::Link { url, title: None },
                            });
                        }
                        i = reference_end;
                        continue;
                    }
                    // A named reference reads as its text, linked to the target of that name ~keep
                    let start = out.len() as u32;
                    out.push_str(inner);
                    let end_off = out.len() as u32;
                    if start < end_off
                        && let Some(url) = references.targets.get(&RstReferences::normalize(inner))
                    {
                        annotations.push(TextAnnotation {
                            start,
                            end: end_off,
                            kind: AnnotationKind::Link {
                                url: url.clone(),
                                title: None,
                            },
                        });
                    }
                    i = reference_end;
                    continue;
                }
                let start = out.len() as u32;
                out.push_str(inner);
                let end_off = out.len() as u32;
                if start < end_off {
                    annotations.push(TextAnnotation {
                        start,
                        end: end_off,
                        kind: AnnotationKind::Code,
                    });
                }
                i = end + 1;
                continue;
            }
            if bytes[i] == b'['
                && let Some(close) = raw[i + 1..].find(']')
            {
                let label_end = i + 1 + close;
                if label_end + 1 < len && bytes[label_end + 1] == b'_' {
                    let label = &raw[i + 1..label_end];
                    out.push('[');
                    out.push_str(label);
                    out.push(']');
                    i = label_end + 2;
                    continue;
                }
            }
            // `|name|` is replaced by its `replace::` text; `|name|_` also links it to the target `name` ~keep
            if bytes[i] == b'|'
                && let Some(close) = raw[i + 1..].find('|')
                && let name = &raw[i + 1..i + 1 + close]
                && !name.is_empty()
                && name.trim() == name
                && let Some(replacement) = references.substitutions.get(&RstReferences::normalize(name))
            {
                let start = out.len() as u32;
                // Expansion is charged before anything is built or appended: the definition's ~keep
                // length bounds the text it reads as. Past the limit the document is refused. ~keep
                if references.charge(replacement.len()) {
                    let (text, inner_annotations) = Self::parse_inline_markup(replacement, &RstReferences::default());
                    out.push_str(&text);
                    annotations.extend(inner_annotations.into_iter().map(|mut annotation| {
                        annotation.start += start;
                        annotation.end += start;
                        annotation
                    }));
                }
                i += close + 2;
                if bytes.get(i) == Some(&b'_') {
                    i += if bytes.get(i + 1) == Some(&b'_') { 2 } else { 1 };
                    if let Some(url) = references.targets.get(&RstReferences::normalize(name))
                        && start < out.len() as u32
                    {
                        annotations.push(TextAnnotation {
                            start,
                            end: out.len() as u32,
                            kind: AnnotationKind::Link {
                                url: url.clone(),
                                title: None,
                            },
                        });
                    }
                }
                continue;
            }
            // `name_` is a reference to the target `name`. Only a defined target counts, so an ~keep
            // identifier such as `value_` in prose keeps its underscore. ~keep
            if bytes[i] == b'_'
                && !raw[i + 1..]
                    .chars()
                    .next()
                    .is_some_and(|next| next == '_' || next.is_alphanumeric())
                && let Some(name) = Self::simple_reference_name(&raw[..i])
                && out.ends_with(name)
                && let Some(url) = references.targets.get(&RstReferences::normalize(name))
            {
                annotations.push(TextAnnotation {
                    start: (out.len() - name.len()) as u32,
                    end: out.len() as u32,
                    kind: AnnotationKind::Link {
                        url: url.clone(),
                        title: None,
                    },
                });
                i += 1;
                continue;
            }
            let ch = raw[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }

        (out, annotations)
    }

    /// The simple reference name `before` ends with: words joined by single `-`, `_`, `.`, `:` or `+`.
    ///
    /// The punctuation must be isolated, as in docutils: two adjacent marks end the name, so the
    /// backward scan stops there and no character is scanned for more than one reference.
    fn simple_reference_name(before: &str) -> Option<&str> {
        let mut start = before.len();
        // Whether the character after the current one (in reading order) is alphanumeric ~keep
        let mut followed_by_alnum = false;
        for (index, c) in before.char_indices().rev() {
            if c.is_alphanumeric() {
                start = index;
                followed_by_alnum = true;
            } else if matches!(c, '-' | '_' | '.' | ':' | '+')
                && followed_by_alnum
                && before[..index].chars().next_back().is_some_and(char::is_alphanumeric)
            {
                followed_by_alnum = false;
            } else {
                break;
            }
        }
        let name = &before[start..];
        (!name.is_empty() && name.ends_with(char::is_alphanumeric)).then_some(name)
    }

    /// docutils' start-string rule for `*` and `**`: not inside a word or after a backslash, followed
    /// by text, and not quoted, as the asterisk in `(*)` is. Anything else is a sign the page shows.
    fn opens_emphasis(text: &str, at: usize, width: usize) -> bool {
        let before = text[..at].chars().next_back();
        let after = text[at + width..].chars().next();
        let quoted = matches!(
            (before, after),
            (Some('('), Some(')'))
                | (Some('['), Some(']'))
                | (Some('{'), Some('}'))
                | (Some('<'), Some('>'))
                | (Some('"'), Some('"'))
                | (Some('\''), Some('\''))
                | (Some('\u{2018}'), Some('\u{2019}'))
                | (Some('\u{201c}'), Some('\u{201d}'))
                | (Some('\u{ab}'), Some('\u{bb}'))
        );
        !quoted
            && !before.is_some_and(|c| c.is_alphanumeric() || c == '*' || c == '\\')
            && after.is_some_and(|c| !c.is_whitespace() && c != '*')
    }

    /// The first `marker` from `from` that meets docutils' end-string rule: after text, not after a
    /// backslash and not inside a word.
    fn find_emphasis_end(text: &str, from: usize, marker: &str) -> Option<usize> {
        let mut search = from;
        while let Some(end) = Self::find_closing_marker(text, search, marker) {
            let before = text[..end].chars().next_back();
            let after = text[end + marker.len()..].chars().next();
            if end > from
                && !before.is_some_and(|c| c.is_whitespace() || c == '\\' || (marker == "*" && c == '*'))
                && !after.is_some_and(|c| c.is_alphanumeric() || (marker == "*" && c == '*'))
            {
                return Some(end);
            }
            search = end + 1;
        }
        None
    }

    /// Find the position of a closing marker substring starting from `from`.
    fn find_closing_marker(text: &str, from: usize, marker: &str) -> Option<usize> {
        text[from..].find(marker).map(|pos| from + pos)
    }

    /// Find closing single backtick that is NOT part of a double backtick.
    fn find_closing_single_backtick(text: &str, from: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        let mut j = from;
        while j < bytes.len() {
            if bytes[j] == b'`' {
                if j + 1 < bytes.len() && bytes[j + 1] == b'`' {
                    j += 2;
                    continue;
                }
                return Some(j);
            }
            j += 1;
        }
        None
    }

    /// Parse RST footnote references from a line.
    /// Returns footnote labels found (e.g. "1" from `[1]_` or "#" from `[#]_`).
    fn find_footnote_references(line: &str) -> Vec<String> {
        let mut refs = Vec::new();
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'['
                && let Some(close) = line[i + 1..].find(']')
            {
                let label_end = i + 1 + close;
                let label = &line[i + 1..label_end];
                if label_end + 1 < bytes.len()
                    && bytes[label_end + 1] == b'_'
                    && (label.chars().all(|c| c.is_ascii_digit()) || label.starts_with('#'))
                {
                    refs.push(label.to_string());
                }
            }
            i += 1;
        }
        refs
    }

    /// The block-end rule, for every line: an explicit markup block (a comment or a directive) that starts
    /// at `lines[i]` ends at `ends[i]`, the first line after it that has text and is not indented deeper.
    /// One pass reads each line once, so that nesting does not multiply the work.
    fn block_ends(lines: &[&str]) -> Vec<usize> {
        let mut ends = vec![lines.len(); lines.len()];
        // The column and index of the lines below that can still end a block, the nearest one last ~keep
        let mut open: Vec<(usize, usize)> = Vec::new();
        for (index, line) in lines.iter().enumerate().rev() {
            if line.trim().is_empty() {
                continue;
            }
            let column = RstReferences::column(line);
            while open.last().is_some_and(|&(below, _)| below > column) {
                open.pop();
            }
            ends[index] = open.last().map_or(lines.len(), |&(_, end)| end);
            open.push((column, index));
        }
        ends
    }

    /// Where the body lines that are read with their directive stop: the first line at or after `from`
    /// that has text and does not start with three spaces or a tab. The main loop reads what follows, so
    /// a body indented by less keeps its tables and its paragraphs.
    fn body_end(lines: &[&str], from: usize) -> usize {
        lines[from..]
            .iter()
            .position(|line| !(line.trim().is_empty() || line.starts_with("   ") || line.starts_with('\t')))
            .map_or(lines.len(), |offset| from + offset)
    }

    /// The lines of `range` without the lines of `options` and without the comments. A `..` line is a
    /// comment only where a block can start: in a paragraph, or in a literal or code block, it is text.
    /// `text_above` says that a paragraph stands right above `range`.
    fn lines_outside_comments<'a>(
        lines: &[&'a str],
        ends: &[usize],
        literal: &[bool],
        range: std::ops::Range<usize>,
        options: std::ops::Range<usize>,
        text_above: bool,
    ) -> Vec<&'a str> {
        let mut kept = Vec::new();
        let mut in_paragraph = text_above;
        let mut index = range.start;
        while index < range.end {
            if options.contains(&index) {
                in_paragraph = false;
                index = options.end;
                continue;
            }
            if !literal[index] && !in_paragraph && RstReferences::is_comment(lines[index].trim()) {
                // An empty comment holds no line below it ~keep
                let holds_lines = RstReferences::opens_comment(lines, index);
                index = if holds_lines { ends[index] } else { index + 1 };
                continue;
            }
            in_paragraph = !lines[index].trim().is_empty();
            kept.push(lines[index]);
            index += 1;
        }
        kept
    }

    /// The first blank line at or after `from`, or the end of `lines`.
    fn next_blank(lines: &[&str], from: usize) -> usize {
        lines[from..]
            .iter()
            .position(|line| line.trim().is_empty())
            .map_or(lines.len(), |offset| from + offset)
    }

    /// The name and value of `line`, if it is an option in `accepted`: `:name:` or `:name: value`.
    fn option<'a>(line: &'a str, accepted: &[&str]) -> Option<(&'a str, &'a str)> {
        let (name, value) = line.trim().strip_prefix(':')?.split_once(':')?;
        let is_field = value.is_empty() || value.starts_with(char::is_whitespace);
        (is_field && accepted.contains(&name)).then(|| (name, value.trim()))
    }

    /// The number of lines at the start of `lines` that continue the line of a directive: they run to
    /// the first blank line or option line.
    fn continuation_len(lines: &[&str], accepted: &[&str]) -> usize {
        lines
            .iter()
            .take_while(|line| !line.trim().is_empty() && Self::option(line, accepted).is_none())
            .count()
    }

    /// Read the option lines of a directive from `lines[start]` on, each with the deeper lines that
    /// continue it, and push the values that are text. Returns the first line that is not one of them.
    fn read_options(
        b: &mut InternalDocumentBuilder,
        lines: &[&str],
        start: usize,
        accepted: &[&str],
        references: &RstReferences,
    ) -> usize {
        let mut index = start;
        while let Some((name, value)) = lines.get(index).and_then(|line| Self::option(line, accepted)) {
            let column = RstReferences::column(lines[index]);
            let more = lines[index + 1..]
                .iter()
                .take_while(|line| !line.trim().is_empty() && RstReferences::column(line) > column)
                .count();
            if OPTIONS_WITH_TEXT.contains(&name) {
                Self::push_directive_text(b, value, &lines[index + 1..index + 1 + more], references);
            }
            index += 1 + more;
        }
        index
    }

    /// Push the text on the line of a directive and the lines that continue it, as one paragraph.
    fn push_directive_text(
        b: &mut InternalDocumentBuilder,
        argument: &str,
        continuation: &[&str],
        references: &RstReferences,
    ) {
        let text = std::iter::once(argument)
            .chain(continuation.iter().copied())
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            let (stripped, annotations) = Self::parse_inline_markup(&text, references);
            b.push_paragraph(&stripped, annotations, None, None);
        }
    }

    /// Parse image directive options (`:alt:`, `:width:`, `:height:`) from the lines of its block.
    fn parse_image_options(lines: &[&str], start: &mut usize) -> AHashMap<String, String> {
        let mut opts = AHashMap::new();
        while *start < lines.len() {
            let line = lines[*start];
            if !line.starts_with("   ") && !line.starts_with("\t") {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                *start += 1;
                break;
            }
            if trimmed.starts_with(':')
                && let Some(colon2) = trimmed[1..].find(':')
            {
                let key = trimmed[1..1 + colon2].to_string();
                let value = trimmed[2 + colon2..].trim().to_string();
                opts.insert(key, value);
            }
            *start += 1;
        }
        opts
    }

    /// Push an image (or figure) URI and, if configured, a placeholder paragraph for it.
    ///
    /// Shared by the `.. image::` and `.. figure::` directive handlers so figures build on the
    /// same image-emission logic instead of duplicating it.
    fn push_image_directive(
        b: &mut InternalDocumentBuilder,
        uri: &str,
        opts: &AHashMap<String, String>,
        inject_placeholders: bool,
    ) {
        let alt = opts.get("alt").cloned();
        let desc = alt.as_deref().unwrap_or(uri);
        if !uri.is_empty() {
            b.push_uri(ExtractedUri::image(uri, alt.clone()));
        }
        if inject_placeholders {
            let idx = b.push_paragraph(&format!("[image: {}]", desc), vec![], None, None);
            if !uri.is_empty() {
                let mut attrs = ahash::AHashMap::new();
                attrs.insert("src".to_string(), uri.to_string());
                b.set_attributes(idx, attrs);
            }
        }
    }

    /// Push an RST table after reading each cell's inline markup into its annotations.
    ///
    /// The table stops before the first row that takes its padded cell count (rows x widest row) past
    /// the `security_limits.max_table_cells` left in the document's budget.
    fn push_inline_table(
        b: &mut InternalDocumentBuilder,
        mut cells: Vec<Vec<String>>,
        has_header: bool,
        header_flags: &mut Vec<bool>,
        references: &RstReferences,
    ) {
        if let Some(budget) = &references.budget {
            let mut budget = budget.borrow_mut();
            let remaining = budget.remaining_table_cells();
            let (mut rows, mut width, mut charged) = (0usize, 0usize, 0usize);
            for row in &cells {
                width = width.max(row.len());
                let Some(needed) = (rows + 1).checked_mul(width).filter(|&needed| needed <= remaining) else {
                    break;
                };
                charged = needed;
                rows += 1;
            }
            budget.add_cells(charged).expect("table cells fit the remaining budget");
            if rows < cells.len() {
                cells.truncate(rows);
                let max = budget.max_table_cells();
                b.add_warning(crate::core::diagnostics::warning(
                    RST_WARNING_SOURCE,
                    format!(
                        "a table exceeded the maximum of {max} table cells \
                         (`security_limits.max_table_cells`); the table stopped at the limit and remaining rows \
                         were not extracted"
                    ),
                ));
            }
            if cells.is_empty() {
                return;
            }
        }
        let mut parsed_rows = Vec::with_capacity(cells.len());
        let mut annotations = Vec::new();
        for (row_index, row) in cells.into_iter().enumerate() {
            let mut parsed_row = Vec::with_capacity(row.len());
            for (col_index, cell) in row.into_iter().enumerate() {
                let (text, cell_annotations) = Self::parse_inline_markup(&cell, references);
                parsed_row.push(text);
                annotations.extend(
                    cell_annotations
                        .into_iter()
                        .map(|annotation| crate::types::TableCellAnnotation {
                            row: row_index as u32,
                            col: col_index as u32,
                            annotation,
                        }),
                );
            }
            parsed_rows.push(parsed_row);
        }
        header_flags.push(has_header);
        if annotations.is_empty() {
            b.push_table_from_cells(&parsed_rows, None, None);
        } else {
            b.push_table_from_cells_with_annotations(&parsed_rows, annotations, None, None);
        }
    }

    /// Whether the options of a table directive declare at least one header row.
    fn declares_header_rows(opts: &AHashMap<String, String>) -> bool {
        opts.get("header-rows")
            .and_then(|rows| rows.trim().parse::<usize>().ok())
            .is_some_and(|rows| rows > 0)
    }

    /// Parse the row/cell structure of a `.. list-table::` directive body.
    ///
    /// A list-table row is a top-level bullet item (`* - <cell>`), and each additional cell in
    /// that row is a nested bullet item (`- <cell>`) indented deeper than the row marker:
    ///
    /// ```rst
    /// * - Name
    ///   - Age
    /// * - Alice
    ///   - 30
    /// ```
    ///
    /// A bare `-` is an empty cell.
    fn parse_list_table_rows(lines: &[&str], start: &mut usize) -> Vec<Vec<String>> {
        let mut rows: Vec<Vec<String>> = Vec::new();
        while *start < lines.len() {
            let line = lines[*start];
            if line.trim().is_empty() {
                break;
            }
            let leading = line.len() - line.trim_start().len();
            let trimmed = line.trim_start();
            let Some(after_star) = trimmed.strip_prefix("* ") else {
                break;
            };
            let Some(cell_text) = Self::list_table_cell(after_star) else {
                break;
            };
            let mut row = vec![cell_text.trim().to_string()];
            *start += 1;
            while *start < lines.len() {
                let cell_line = lines[*start];
                if cell_line.trim().is_empty() {
                    break;
                }
                let cell_leading = cell_line.len() - cell_line.trim_start().len();
                let cell_trimmed = cell_line.trim_start();
                if cell_leading > leading
                    && let Some(text) = Self::list_table_cell(cell_trimmed)
                {
                    row.push(text.trim().to_string());
                    *start += 1;
                } else {
                    break;
                }
            }
            rows.push(row);
        }
        rows
    }

    /// The text of a list-table cell item, if `item` is one.
    fn list_table_cell(item: &str) -> Option<&str> {
        item.strip_prefix("- ").or_else(|| (item == "-").then_some(""))
    }

    /// Parse a single CSV-formatted line into fields, honoring double-quoted fields with
    /// embedded commas and `""`-escaped quotes (RFC 4180-style), as used by `.. csv-table::`.
    fn parse_csv_line(line: &str) -> Vec<String> {
        let mut fields = Vec::new();
        let mut current = String::new();
        let mut in_quotes = false;
        let chars: Vec<char> = line.chars().collect();
        let mut idx = 0;

        while idx < chars.len() {
            let ch = chars[idx];
            if in_quotes {
                if ch == '"' {
                    if idx + 1 < chars.len() && chars[idx + 1] == '"' {
                        current.push('"');
                        idx += 2;
                        continue;
                    }
                    in_quotes = false;
                    idx += 1;
                    continue;
                }
                current.push(ch);
                idx += 1;
                continue;
            }
            match ch {
                '"' => {
                    in_quotes = true;
                    idx += 1;
                }
                ',' => {
                    fields.push(current.trim().to_string());
                    current = String::new();
                    idx += 1;
                }
                _ => {
                    current.push(ch);
                    idx += 1;
                }
            }
        }
        fields.push(current.trim().to_string());
        fields
    }

    /// Build an `InternalDocument` from RST content.
    ///
    /// Handles sections, paragraphs, code blocks, tables, footnotes, citations,
    /// and cross-references.
    #[cfg(test)]
    pub(crate) fn build_internal_document(content: &str, inject_placeholders: bool) -> InternalDocument {
        Self::build_internal_document_within(content, inject_placeholders, None)
            .expect("without a budget the build cannot fail")
    }

    /// Build the document, charging `budget` (when given) for the text substitutions add.
    fn build_internal_document_within(
        content: &str,
        inject_placeholders: bool,
        budget: Option<&mut SecurityBudget>,
    ) -> Result<InternalDocument> {
        let mut b = InternalDocumentBuilder::new("rst");
        let mut header_flags: Vec<bool> = Vec::new();
        let lines: Vec<&str> = content.lines().collect();
        let mut references = RstReferences::collect(&lines);
        references.budget = budget.map(std::cell::RefCell::new);
        let ends = Self::block_ends(&lines);
        let table_ends = RstReferences::table_ends(&lines);
        let literal = RstReferences::literal_lines(&lines, &ends, &table_ends);
        let mut heading_char_order: Vec<char> = Vec::new();
        let mut has_overline_heading = false;
        let mut highlight_lang: Option<String> = None;
        let mut i = 0;

        while i < lines.len() {
            let line = lines[i];
            let trimmed = line.trim();

            if trimmed.starts_with(':')
                && trimmed.len() > 1
                && let Some((key, value)) = Self::parse_field_list_line(trimmed)
            {
                let mut full_value = value;
                let mut comment_filter = RstContinuationComments::new(&full_value);
                while i + 1 < lines.len() {
                    let next = lines[i + 1];
                    if next.trim().is_empty() {
                        if !comment_filter.in_comment() {
                            break;
                        }
                        i += 1;
                        continue;
                    }
                    if !(next.starts_with("   ") || next.starts_with("\t")) {
                        break;
                    }
                    if comment_filter.skips(next) {
                        i += 1;
                        continue;
                    }
                    if !full_value.is_empty() {
                        full_value.push(' ');
                    }
                    full_value.push_str(next.trim());
                    i += 1;
                }
                b.push_metadata_block(&[(key, full_value)], None);
                i += 1;
                continue;
            }

            if Self::is_section_underline(trimmed)
                && i + 2 < lines.len()
                && !lines[i + 1].trim().is_empty()
                && Self::is_section_underline(lines[i + 2])
            {
                let overline_char = trimmed.chars().next().unwrap_or('=');
                let underline_char = lines[i + 2].trim().chars().next().unwrap_or('=');
                if overline_char == underline_char {
                    let title_text = lines[i + 1].trim();
                    has_overline_heading = true;
                    b.push_heading(1, &Self::strip_roles(title_text), None, None);
                    i += 3;
                    continue;
                }
            }

            if i + 1 < lines.len() && !trimmed.is_empty() && RstReferences::underlines_a_title(&lines, i + 1) {
                let underline_char = lines[i + 1].trim().chars().next().unwrap_or('=');
                if !heading_char_order.contains(&underline_char) {
                    heading_char_order.push(underline_char);
                }
                let base = if has_overline_heading { 2 } else { 1 };
                let level = heading_char_order
                    .iter()
                    .position(|&c| c == underline_char)
                    .map(|p| (p + base) as u8)
                    .unwrap_or(base as u8);
                b.push_heading(level, &Self::strip_roles(trimmed), None, None);
                i += 2;
                continue;
            }

            if literal[i] && RstReferences::is_comment(trimmed) {
                b.push_paragraph(trimmed, Vec::new(), None, None);
                i += 1;
                continue;
            }

            if RstReferences::opens_comment(&lines, i) {
                i = ends[i];
                continue;
            }

            if trimmed.starts_with(".. code-block::") || trimmed.starts_with(".. code::") {
                let language: Option<&str> = if let Some(rest) = trimmed.strip_prefix(".. code-block::") {
                    let lang = rest.trim();
                    if lang.is_empty() { None } else { Some(lang) }
                } else if let Some(rest) = trimmed.strip_prefix(".. code::") {
                    let lang = rest.trim();
                    if lang.is_empty() { None } else { Some(lang) }
                } else {
                    None
                };
                let end = ends[i];
                i = Self::read_options(&mut b, &lines[..end], i + 1, CODE_OPTIONS, &references);
                while i < end && lines[i].trim().is_empty() {
                    i += 1;
                }
                let mut code_content = String::new();
                let stop = Self::body_end(&lines[..end], i);
                while i < stop {
                    if !code_content.is_empty() {
                        code_content.push('\n');
                    }
                    match lines[i].strip_prefix("   ") {
                        Some(code) => code_content.push_str(code),
                        None => code_content.push_str(lines[i].trim_start()),
                    }
                    i += 1;
                }
                b.push_code(code_content.trim_end(), language, None, None);
                continue;
            }

            if trimmed.starts_with(".. note::")
                || trimmed.starts_with(".. warning::")
                || trimmed.starts_with(".. important::")
                || trimmed.starts_with(".. caution::")
                || trimmed.starts_with(".. hint::")
                || trimmed.starts_with(".. tip::")
            {
                // The body may start on the directive line itself: `.. note:: Text`.
                let directive = trimmed.strip_prefix(".. ").unwrap_or("");
                let (kind, inline_body) = directive.split_once("::").unwrap_or((directive, ""));
                let idx = b.push_admonition(kind, None, None);
                let end = ends[i];
                i += 1;
                let continued = i + Self::continuation_len(&lines[i..end], ADMONITION_OPTIONS);
                let after_options =
                    Self::read_options(&mut b, &lines[..end], continued, ADMONITION_OPTIONS, &references);
                let stop = Self::body_end(&lines[..end], after_options);
                let admonition_text = std::iter::once(inline_body)
                    .chain(Self::lines_outside_comments(
                        &lines,
                        &ends,
                        &literal,
                        i..stop,
                        continued..after_options,
                        !inline_body.is_empty(),
                    ))
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                i = stop;
                if !admonition_text.is_empty() {
                    b.set_admonition_body(idx, &Self::strip_roles(&admonition_text));
                }
                continue;
            }

            if trimmed.starts_with(".. image::") {
                let uri = trimmed.strip_prefix(".. image::").unwrap_or("").trim();
                let end = ends[i];
                i += 1;
                let opts = Self::parse_image_options(&lines[..end], &mut i);
                Self::push_image_directive(&mut b, uri, &opts, inject_placeholders);
                continue;
            }

            if trimmed.starts_with(".. figure::") {
                let uri = trimmed.strip_prefix(".. figure::").unwrap_or("").trim().to_string();
                let end = ends[i];
                i += 1;
                let opts = Self::parse_image_options(&lines[..end], &mut i);
                Self::push_image_directive(&mut b, &uri, &opts, inject_placeholders);

                // The figure body (an indented paragraph following the option block) is the
                // figure's caption. Collect it and emit it as a regular paragraph so the
                // caption text is preserved instead of being dropped.
                let mut caption_text = String::new();
                while i < end {
                    if lines[i].trim().is_empty() {
                        if !caption_text.is_empty() {
                            break;
                        }
                        i += 1;
                        continue;
                    }
                    if !(lines[i].starts_with("   ") || lines[i].starts_with('\t')) {
                        break;
                    }
                    if !caption_text.is_empty() {
                        caption_text.push(' ');
                    }
                    caption_text.push_str(lines[i].trim());
                    i += 1;
                }
                if !caption_text.is_empty() {
                    let (stripped, annotations) = Self::parse_inline_markup(&caption_text, &references);
                    b.push_paragraph(&stripped, annotations, None, None);
                }
                continue;
            }

            if let Some(argument) = trimmed.strip_prefix(".. list-table::") {
                let end = ends[i];
                i += 1;
                let title = i..i + Self::continuation_len(&lines[i..end], directive_rule("list-table").options);
                i = title.end;
                Self::push_directive_text(&mut b, argument, &lines[title], &references);
                let opts = Self::parse_image_options(&lines[..end], &mut i);
                let has_header = Self::declares_header_rows(&opts);
                // `parse_image_options` only consumes the blank line that separates the option
                // block from the body when options were actually present; skip any that remain
                // so the row parser doesn't see a leading blank line and bail out immediately.
                while i < end && lines[i].trim().is_empty() {
                    i += 1;
                }
                let cells = Self::parse_list_table_rows(&lines[..end], &mut i);
                if !cells.is_empty() {
                    Self::push_inline_table(&mut b, cells, has_header, &mut header_flags, &references);
                }
                continue;
            }

            if let Some(argument) = trimmed.strip_prefix(".. csv-table::") {
                let end = ends[i];
                i += 1;
                let title = i..i + Self::continuation_len(&lines[i..end], directive_rule("csv-table").options);
                i = title.end;
                Self::push_directive_text(&mut b, argument, &lines[title], &references);
                let opts = Self::parse_image_options(&lines[..end], &mut i);
                while i < end && lines[i].trim().is_empty() {
                    i += 1;
                }
                let mut cells: Vec<Vec<String>> = Vec::new();
                if let Some(header_line) = opts.get("header") {
                    cells.push(Self::parse_csv_line(header_line));
                }
                while i < end {
                    let l = lines[i];
                    if l.trim().is_empty() || !(l.starts_with("   ") || l.starts_with("\t")) {
                        break;
                    }
                    cells.push(Self::parse_csv_line(l.trim()));
                    i += 1;
                }
                if !cells.is_empty() {
                    let has_header = opts.contains_key("header") || Self::declares_header_rows(&opts);
                    Self::push_inline_table(&mut b, cells, has_header, &mut header_flags, &references);
                }
                continue;
            }

            if trimmed.starts_with(".. math::") {
                let inline_math = trimmed.strip_prefix(".. math::").unwrap_or("").trim();
                let end = ends[i];
                i += 1;
                while i < end {
                    let l = lines[i].trim();
                    if (l.starts_with(':') && l.ends_with(':') || (l.starts_with(':') && l.contains(": ")))
                        && (lines[i].starts_with("   ") || lines[i].starts_with("\t"))
                    {
                        i += 1;
                        continue;
                    }
                    break;
                }
                let mut math_content = if inline_math.is_empty() {
                    String::new()
                } else {
                    inline_math.to_string()
                };
                let stop = Self::body_end(&lines[..end], i);
                while i < stop {
                    if lines[i].trim().is_empty() {
                        if !math_content.is_empty() {
                            b.push_formula(&wrap_aligned_math(&math_content), None, None);
                            math_content = String::new();
                        }
                    } else {
                        if !math_content.is_empty() {
                            math_content.push('\n');
                        }
                        math_content.push_str(lines[i].trim());
                    }
                    i += 1;
                }
                if !math_content.is_empty() {
                    b.push_formula(&wrap_aligned_math(&math_content), None, None);
                }
                continue;
            }

            if trimmed.starts_with(".. [")
                && let Some(close) = trimmed.find(']')
                && close > 4
            {
                let label = &trimmed[4..close];
                let footnote_text = trimmed[close + 1..].trim();
                let mut full_text = footnote_text.to_string();
                i += 1;
                while i < lines.len() && (lines[i].starts_with("   ") || lines[i].starts_with("\t")) {
                    if !full_text.is_empty() {
                        full_text.push(' ');
                    }
                    full_text.push_str(lines[i].trim());
                    i += 1;
                }
                let is_citation = label.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
                    && !label.chars().all(|c| c.is_ascii_digit())
                    && !label.starts_with('#');
                let (full_text, annotations) = Self::parse_inline_markup(&full_text, &references);
                if is_citation {
                    let idx = b.push_citation_with_annotations(&full_text, annotations, label, None);
                    // The other formats show a footnote; plain output shows the label in the text ~keep
                    let plain = format!("[{label}] {full_text}");
                    b.merge_attribute(
                        idx,
                        crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE,
                        plain.trim_end(),
                    );
                } else {
                    b.push_footnote_definition_with_annotations(&full_text, annotations, label, None);
                }
                continue;
            }

            if trimmed.starts_with(".. _")
                && let Some(colon_pos) = trimmed[4..].find(": ")
            {
                let label = &trimmed[4..4 + colon_pos];
                let url = trimmed[4 + colon_pos + 2..].trim();
                if !url.is_empty() && !label.is_empty() {
                    Self::push_target(&mut b, label, url, trimmed);
                }
                i += 1;
                continue;
            }

            if !literal[i]
                && let Some(url) = RstReferences::anonymous_target(&lines, i)
            {
                Self::push_target(&mut b, "_", url, trimmed);
                i += 1;
                continue;
            }

            if trimmed.starts_with(".. highlight::") {
                let lang = trimmed.strip_prefix(".. highlight::").unwrap_or("").trim();
                highlight_lang = if lang.is_empty() { None } else { Some(lang.to_string()) };
                i = ends[i];
                continue;
            }

            // `.. include:: path` inlines another file's rendered content at this
            // point in the source. This parser works on a single in-memory
            // document and never resolves the reference, so unlike a generic
            // unhandled directive (whose *own* body is still captured by the
            // fallback below) the referenced file's content is always missing
            // from the extracted text (#171). ~keep
            if trimmed.starts_with(".. include::") {
                let target = trimmed.strip_prefix(".. include::").unwrap_or("").trim();
                b.add_warning(crate::core::diagnostics::warning(
                    RST_WARNING_SOURCE,
                    format!(
                        "'.. include:: {target}' references an external file that was not read; \
                         its content is missing from the extracted text"
                    ),
                ));
                i = ends[i];
                continue;
            }

            if let Some(argument) = trimmed.strip_prefix(".. contents::") {
                let end = ends[i];
                let options = directive_rule("contents").options;
                let title = i + 1..i + 1 + Self::continuation_len(&lines[i + 1..end], options);
                Self::push_directive_text(&mut b, argument, &lines[title], &references);
                i = end;
                continue;
            }

            if trimmed.starts_with(".. ") || trimmed == ".." {
                let end = ends[i];
                let Some((name, argument)) = RstReferences::directive(trimmed) else {
                    // A comment is gone by now. A target, a substitution definition and an empty comment ~keep
                    // hold no line below a blank one, so what follows it is text. ~keep
                    i = Self::next_blank(&lines[..end], i + 1);
                    continue;
                };

                i += 1;
                // The first paragraph of the body is read here when a blank line follows the directive ~keep
                // line. Else the loop reads the body, so a table under an option keeps its cells. ~keep
                let body_follows_a_blank = i < end && lines[i].trim().is_empty();
                let rule = directive_rule(name);
                let continued = i + Self::continuation_len(&lines[i..end], rule.options);
                let argument = if rule.shows_argument { argument } else { "" };
                Self::push_directive_text(&mut b, argument, &lines[i..continued], &references);
                i = Self::read_options(&mut b, &lines[..end], continued, rule.options, &references);
                while i < end && lines[i].trim().is_empty() {
                    i += 1;
                }
                // A comment or a directive that starts the body is left to the loop too ~keep
                if body_follows_a_blank && i < end && !lines[i].trim().starts_with("..") {
                    // The scan stops at the end of the paragraph, not at the end of the block ~keep
                    let length = lines[i..end]
                        .iter()
                        .take_while(|line| {
                            !line.trim().is_empty() && (line.starts_with("   ") || line.starts_with('\t'))
                        })
                        .count();
                    Self::push_directive_text(&mut b, "", &lines[i..i + length], &references);
                    i += length;
                }
                continue;
            }

            if Self::is_simple_table_separator(trimmed) {
                let closer = table_ends.get(&i).copied();
                let end = closer.map_or_else(|| Self::next_blank(&lines, i), |closer| closer + 1);
                let cells = Self::parse_simple_table_cells(&lines[i..end], closer.is_some());
                // The middle one of three borders ends the header. ~keep
                let borders = lines[i..end]
                    .iter()
                    .filter(|line| Self::is_simple_table_separator(line));
                let has_header = borders.count() >= 3;
                i = end;
                if !cells.is_empty() {
                    Self::push_inline_table(&mut b, cells, has_header, &mut header_flags, &references);
                }
                continue;
            }

            if trimmed.starts_with('+') && trimmed.ends_with('+') && trimmed.contains('-') {
                let mut table_lines = Vec::new();
                while i < lines.len() && (lines[i].trim().starts_with('+') || lines[i].trim().starts_with('|')) {
                    table_lines.push(lines[i]);
                    i += 1;
                }
                let cells = Self::parse_grid_table_cells(&table_lines);
                // A grid table ends its header with a border drawn in `=`. A row-spanning line
                // also starts with `+` but carries cell text. ~keep
                let has_header = table_lines.iter().any(|line| {
                    let line = line.trim();
                    line.starts_with('+') && line.contains('=') && line.chars().all(|c| "+=|: ".contains(c))
                });
                if !cells.is_empty() {
                    Self::push_inline_table(&mut b, cells, has_header, &mut header_flags, &references);
                }
                continue;
            }

            if Self::is_list_item(line) {
                let is_ordered = {
                    let t = trimmed.trim_start();
                    if t.starts_with("#. ") || t.starts_with("#.\t") {
                        true
                    } else if let Some(space_pos) = t.find([' ', '\t']) {
                        let prefix = &t[..space_pos];
                        prefix.ends_with('.') || prefix.ends_with(')')
                    } else {
                        false
                    }
                };
                b.push_list(is_ordered);
                while i < lines.len() && Self::is_list_item(lines[i]) {
                    let item_trimmed = lines[i].trim();
                    let text = if let Some(rest) = item_trimmed
                        .strip_prefix("* ")
                        .or_else(|| item_trimmed.strip_prefix("*\t"))
                        .or_else(|| item_trimmed.strip_prefix("+ "))
                        .or_else(|| item_trimmed.strip_prefix("+\t"))
                        .or_else(|| item_trimmed.strip_prefix("- "))
                        .or_else(|| item_trimmed.strip_prefix("-\t"))
                        .or_else(|| item_trimmed.strip_prefix("#. "))
                        .or_else(|| item_trimmed.strip_prefix("#.\t"))
                    {
                        rest
                    } else if let Some(space_pos) = item_trimmed.find([' ', '\t']) {
                        &item_trimmed[space_pos + 1..]
                    } else {
                        item_trimmed
                    };
                    let mut full_text = text.to_string();
                    let mut comment_filter = RstContinuationComments::new(&full_text);
                    i += 1;
                    while i < lines.len() {
                        let next = lines[i];
                        if next.trim().is_empty() {
                            if !comment_filter.in_comment() {
                                break;
                            }
                            i += 1;
                            continue;
                        }
                        if !(next.starts_with("   ") || next.starts_with("\t")) || Self::is_list_item(next) {
                            break;
                        }
                        if comment_filter.skips(next) {
                            i += 1;
                            continue;
                        }
                        full_text.push(' ');
                        full_text.push_str(next.trim());
                        i += 1;
                    }
                    let (parsed_text, item_annotations) = Self::parse_inline_markup(&full_text, &references);
                    b.push_list_item(&parsed_text, is_ordered, item_annotations, None, None);
                }
                b.end_list();
                continue;
            }

            if Self::opens_literal_block(trimmed) {
                if let Some(display_text) = trimmed.strip_suffix("::")
                    && !display_text.is_empty()
                {
                    // docutils keeps one colon of `Text::`, and none of `Text ::` ~keep
                    let display_text = if display_text.ends_with(char::is_whitespace) {
                        display_text.trim_end().to_string()
                    } else {
                        format!("{display_text}:")
                    };
                    let (stripped, annotations) = Self::parse_inline_markup(&display_text, &references);
                    b.push_paragraph(&stripped, annotations, None, None);
                }
                i += 1;
                while i < lines.len() && lines[i].trim().is_empty() {
                    i += 1;
                }
                let indent = {
                    let mut indent_len = 3usize;
                    let mut j = i;
                    while j < lines.len() {
                        let l = lines[j];
                        if !l.trim().is_empty() {
                            indent_len = l.len() - l.trim_start().len();
                            if indent_len == 0 {
                                indent_len = 3;
                            }
                            break;
                        }
                        j += 1;
                    }
                    indent_len
                };
                let mut code_content = String::new();
                while i < lines.len() {
                    let l = lines[i];
                    let is_indented = l.starts_with("\t")
                        || (l.len() >= indent && l.as_bytes().iter().take(indent).all(|&b| b == b' '));
                    if !is_indented && !l.is_empty() {
                        break;
                    }
                    if !code_content.is_empty() {
                        code_content.push('\n');
                    }
                    if let Some(stripped) = l.strip_prefix('\t') {
                        code_content.push_str(stripped);
                    } else if is_indented && !l.is_empty() {
                        code_content.push_str(&l[indent..]);
                    }
                    i += 1;
                }
                if !code_content.is_empty() {
                    b.push_code(code_content.trim_end(), highlight_lang.as_deref(), None, None);
                }
                continue;
            }

            // A line block keeps its line breaks. Each line starts with `| ` (a bare `|` is an
            // empty line), and a line indented past the `|` continues the line above. ~keep
            if trimmed == "|" || trimmed.starts_with("| ") {
                let indent = line.len() - line.trim_start().len();
                let mut block_lines: Vec<String> = Vec::new();
                while i < lines.len() {
                    let l = lines[i];
                    let l_trimmed = l.trim();
                    if l_trimmed == "|" || l_trimmed.starts_with("| ") {
                        block_lines.push(l_trimmed[1..].trim().to_string());
                    } else if !l_trimmed.is_empty()
                        && l.len() - l.trim_start().len() > indent
                        && let Some(last) = block_lines.last_mut()
                    {
                        last.push(' ');
                        last.push_str(l_trimmed);
                    } else {
                        break;
                    }
                    i += 1;
                }
                let block_text = block_lines.join("\n");
                let (stripped, annotations) = Self::parse_inline_markup(block_text.trim_matches('\n'), &references);
                if !stripped.is_empty() {
                    let idx = b.push_paragraph(&stripped, annotations, None, None);
                    for fref in Self::find_footnote_references(&block_text) {
                        b.push_footnote_ref(&format!("[{fref}]"), &fref, None);
                    }
                    Self::extract_rst_cross_refs(&block_text, idx, &mut b);
                }
                continue;
            }

            if !trimmed.is_empty() && !Self::is_markup_line(line) {
                let mut para_text = trimmed.to_string();
                while i + 1 < lines.len() {
                    let next = lines[i + 1];
                    let next_trimmed = next.trim();
                    if next_trimmed.is_empty() {
                        break;
                    }
                    if next.starts_with(' ') || next.starts_with('\t') {
                        break;
                    }
                    // Colons under the second line of a paragraph are no heading underline ~keep
                    if Self::is_section_underline(next_trimmed) && !next_trimmed.ends_with(':') {
                        break;
                    }
                    if Self::is_markup_line(next) {
                        break;
                    }
                    if next_trimmed.starts_with(".. ") || next_trimmed == ".." {
                        break;
                    }
                    if Self::is_list_item(next) {
                        break;
                    }
                    if next_trimmed.starts_with(':')
                        && next_trimmed.len() > 1
                        && Self::parse_field_list_line(next_trimmed).is_some()
                    {
                        break;
                    }
                    if Self::is_simple_table_separator(next_trimmed) {
                        break;
                    }
                    if next_trimmed.starts_with('+') && next_trimmed.ends_with('+') && next_trimmed.contains('-') {
                        break;
                    }
                    para_text.push(' ');
                    para_text.push_str(next_trimmed);
                    i += 1;
                }
                let footnote_refs = Self::find_footnote_references(&para_text);
                let (stripped, annotations) = Self::parse_inline_markup(&para_text, &references);
                let idx = b.push_paragraph(&stripped, annotations, None, None);

                for fref in &footnote_refs {
                    let ref_idx = b.push_footnote_ref(&format!("[{}]", fref), fref, None);
                    let _ = ref_idx;
                }

                Self::extract_rst_cross_refs(&para_text, idx, &mut b);
            }

            i += 1;
        }

        if let Some(error) = references.exceeded.take() {
            return Err(error.into());
        }
        let mut document = b.build();
        // Every table comes from `push_inline_table`, so the flags line up with them. ~keep
        for (table, has_header) in document.tables.iter_mut().zip(header_flags) {
            table.has_header = has_header;
        }
        Self::push_link_uris(&mut document);
        Ok(document)
    }

    /// Show the hyperlink target on the line `source` as its name, linked to `url`.
    fn push_target(b: &mut InternalDocumentBuilder, label: &str, url: &str, source: &str) {
        let link = TextAnnotation {
            start: 0,
            end: label.len() as u32,
            kind: AnnotationKind::Link {
                url: url.to_string(),
                title: None,
            },
        };
        let idx = b.push_paragraph(label, vec![link], None, None);
        // Markdown and HTML show the link; plain output shows the source line ~keep
        b.merge_attribute(idx, crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE, source);
    }

    /// Record the target of every link of the elements and table cells as a URI of the document. Plain
    /// and JSON output show only the text of a link, so its address is nowhere else in them.
    fn push_link_uris(doc: &mut InternalDocument) {
        let elements = doc.elements.iter().flat_map(|element| {
            element
                .annotations
                .iter()
                .map(move |annotation| (element.text.as_str(), annotation))
        });
        let cells = doc.tables.iter().flat_map(|table| {
            table.cell_annotations.iter().map(move |cell| {
                let text = table
                    .cells
                    .get(cell.row as usize)
                    .and_then(|row| row.get(cell.col as usize));
                (text.map_or("", String::as_str), &cell.annotation)
            })
        });
        let uris: Vec<ExtractedUri> = elements
            .chain(cells)
            .filter_map(|(text, annotation)| match &annotation.kind {
                AnnotationKind::Link { url, .. } if !url.is_empty() => {
                    let label = text.get(annotation.start as usize..annotation.end as usize);
                    Some(ExtractedUri::hyperlink(url, label.map(str::to_string)))
                }
                _ => None,
            })
            .collect();
        for uri in uris {
            doc.push_uri(uri);
        }
    }

    /// Extract RST cross-reference roles (`:ref:`, `:doc:`, etc.) and emit relationships.
    fn extract_rst_cross_refs(line: &str, source_idx: u32, b: &mut InternalDocumentBuilder) {
        let roles = [":ref:", ":doc:", ":numref:"];
        for role in &roles {
            let mut search_from = 0;
            while let Some(pos) = line[search_from..].find(role) {
                let abs_pos = search_from + pos;
                let after = &line[abs_pos + role.len()..];
                if after.starts_with('`')
                    && let Some(close) = after[1..].find('`')
                {
                    let target = &after[1..1 + close];
                    let key = if let Some(angle_pos) = target.find('<') {
                        let end = target.find('>').unwrap_or(target.len());
                        &target[angle_pos + 1..end]
                    } else {
                        target
                    };
                    if !key.is_empty() {
                        b.push_relationship(
                            source_idx,
                            RelationshipTarget::Key(key.to_string()),
                            RelationshipKind::CrossReference,
                        );
                    }
                    search_from = abs_pos + role.len() + 1 + close + 1;
                    continue;
                }
                search_from = abs_pos + role.len();
            }
        }
    }

    /// Parse cells from grid table lines (for DocumentStructure). An empty cell keeps its column.
    fn parse_grid_table_cells(lines: &[&str]) -> Vec<Vec<String>> {
        let mut boundaries: Vec<usize> = lines
            .iter()
            .map(|line| line.trim())
            .filter(|line| line.starts_with('+'))
            .flat_map(|border| border.match_indices('+').map(|(column, _)| column))
            .collect();
        boundaries.sort_unstable();
        boundaries.dedup();

        let mut cells = Vec::new();
        for line in lines {
            let row = line.trim();
            let content = row.trim_matches('|');
            if content.is_empty() {
                continue;
            }
            if content
                .chars()
                .all(|c| c == '-' || c == '=' || c == '+' || c == '|' || c == ' ')
            {
                continue;
            }
            cells.push(Self::split_grid_row(row, &boundaries));
        }
        cells
    }

    /// Split a grid table row into its cells. `boundaries` are the display columns of the `+` in
    /// the borders.
    ///
    /// Only a `|` at a boundary separates cells, so the `|` of a substitution reference stays in its
    /// cell, and a cell that spans columns is followed by an empty cell for each further column. A
    /// row that does not line up with the borders is split at every `|`.
    fn split_grid_row(row: &str, boundaries: &[usize]) -> Vec<String> {
        let mut separators: Vec<(usize, usize)> = Vec::new();
        let mut has_other_pipe = false;
        let mut column = 0;
        for (at, c) in row.char_indices() {
            if c == '|' {
                match boundaries.binary_search(&column) {
                    Ok(boundary) => separators.push((at, boundary)),
                    Err(_) => has_other_pipe = true,
                }
            }
            column += unicode_width::UnicodeWidthChar::width(c).unwrap_or(1);
        }

        let lines_up = separators
            .first()
            .is_some_and(|&(at, boundary)| at == 0 && boundary == 0)
            && separators
                .last()
                .is_some_and(|&(at, boundary)| at + 1 == row.len() && boundary + 1 == boundaries.len());
        // A stray `|` next to a missing separator is a misplaced separator, not a span ~keep
        if lines_up && (!has_other_pipe || separators.len() == boundaries.len()) {
            let mut cells = Vec::new();
            for pair in separators.windows(2) {
                let ((open, first), (close, next)) = (pair[0], pair[1]);
                cells.push(row[open + 1..close].trim().to_string());
                cells.extend(std::iter::repeat_n(String::new(), next - first - 1));
            }
            return cells;
        }

        let inner = row.strip_prefix('|').unwrap_or(row);
        inner
            .strip_suffix('|')
            .unwrap_or(inner)
            .split('|')
            .map(|cell| cell.trim().to_string())
            .collect()
    }

    /// Check if a line is a simple RST table separator (e.g. `=====  =====  =====`).
    fn is_simple_table_separator(line: &str) -> bool {
        let trimmed = line.trim();
        if trimmed.len() < 3 {
            return false;
        }
        if !trimmed.chars().all(|c| c == '=' || c == ' ') {
            return false;
        }
        trimmed.contains('=')
    }

    /// Whether `line` has only white space outside the `columns`. The last column has no right edge.
    fn fits_columns(line: &str, columns: &[(usize, usize)]) -> bool {
        let mut display_col = 0;
        line.chars().all(|c| {
            let at = display_col;
            display_col += unicode_width::UnicodeWidthChar::width(c).unwrap_or(1);
            let begun = columns.partition_point(|&(start, _)| start <= at);
            c.is_whitespace() || begun == columns.len() || (begun > 0 && at < columns[begun - 1].1)
        })
    }

    /// Parse a simple RST table into cell rows.
    ///
    /// Simple tables use `=====  =====` separator lines. Column boundaries
    /// are determined by the positions of whitespace gaps in the first separator.
    ///
    /// The separator positions are display columns, so each data row is measured
    /// in display columns too (an `é` is one column, a CJK ideograph two), not in
    /// bytes. A column runs up to the start of the next one, and the rightmost
    /// column is unbounded: docutils lets its text run past the separator's end.
    /// In a table with a closing border, a cell of two dots is empty, as docutils reads it.
    fn parse_simple_table_cells(lines: &[&str], closed: bool) -> Vec<Vec<String>> {
        if lines.is_empty() {
            return Vec::new();
        }

        let separator = lines[0];
        let col_ranges = Self::simple_table_column_ranges(separator);
        if col_ranges.is_empty() {
            return Vec::new();
        }
        let col_starts: Vec<usize> = col_ranges.iter().map(|&(start, _)| start).collect();

        let mut cells = Vec::new();
        for line in lines {
            let trimmed = line.trim();
            if Self::is_simple_table_separator(trimmed) {
                continue;
            }
            let mut row = vec![String::new(); col_starts.len()];
            let mut display_col = 0usize;
            let mut col_idx = 0usize;
            for ch in line.chars() {
                while col_starts.get(col_idx + 1).is_some_and(|&start| start <= display_col) {
                    col_idx += 1;
                }
                row[col_idx].push(ch);
                display_col += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
            }
            let row: Vec<String> = row
                .iter()
                .map(|cell| match cell.trim() {
                    ".." if closed => String::new(),
                    text => text.to_string(),
                })
                .collect();
            if row.iter().any(|c| !c.is_empty()) {
                cells.push(row);
            }
        }
        cells
    }

    /// Determine column start/end byte positions from a simple table separator line.
    fn simple_table_column_ranges(separator: &str) -> Vec<(usize, usize)> {
        let mut ranges = Vec::new();
        let bytes = separator.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'=' {
                let start = i;
                while i < bytes.len() && bytes[i] == b'=' {
                    i += 1;
                }
                ranges.push((start, i));
            } else {
                i += 1;
            }
        }
        ranges
    }
}

#[cfg(feature = "office")]
impl Default for RstExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "office")]
impl Plugin for RstExtractor {
    fn name(&self) -> &str {
        "rst-extractor"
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
impl InternalDocumentExtractor for RstExtractor {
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
        tracing::debug!(format = "rst", size_bytes = content.len(), "extraction starting");
        let mut budget = SecurityBudget::from_config(config);
        budget.account_text(content.len())?;
        let inject_placeholders = config
            .images
            .as_ref()
            .map(|img| img.inject_placeholders)
            .unwrap_or(true);
        let decoded = crate::utils::decode_markup_source(content);
        let decoded_lossily = decoded.replaced_characters;
        let text = decoded.text;

        let metadata = Self::extract_metadata(&text);

        // Tables are parsed in place inside `build_internal_document` (via
        // `push_table_from_cells`), which produces correctly-positioned table elements. A second
        // `extract_tables` pass used to raw-push the same tables again, adding an unreferenced
        // (and, for grid tables, less accurate) entry to `doc.tables` for every table without
        // contributing anything to rendered output.
        let mut doc = Self::build_internal_document_within(&text, inject_placeholders, Some(&mut budget))?;
        doc.mime_type = mime_type.to_string();
        doc.metadata = metadata;
        if decoded_lossily {
            crate::core::diagnostics::push_lossy_decode_warning(
                &mut doc.processing_warnings,
                RST_WARNING_SOURCE,
                "reStructuredText source",
            );
        }

        tracing::debug!(
            element_count = doc.elements.len(),
            format = "rst",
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
        &["text/prs.fallenstein.rst"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(all(test, feature = "office"))]
mod tests {
    use super::*;
    use crate::types::internal::ElementKind;

    #[test]
    fn should_report_the_date_field_as_rfc3339() {
        let metadata = RstExtractor::extract_metadata(":date: 2024-03-05\n");

        assert_eq!(metadata.created_at.as_deref(), Some("2024-03-05T00:00:00Z"));
    }

    #[test]
    fn test_rst_extractor_plugin_interface() {
        let extractor = RstExtractor::new();
        assert_eq!(extractor.name(), "rst-extractor");
        assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(extractor.priority(), 50);
        assert!(!extractor.supported_mime_types().is_empty());
    }

    #[test]
    fn should_claim_only_the_canonical_rst_type() {
        let extractor = RstExtractor::new();
        assert_eq!(extractor.supported_mime_types(), &["text/prs.fallenstein.rst"]);
    }

    #[test]
    fn test_rst_extractor_supports_fallenstein_rst() {
        let extractor = RstExtractor::new();
        assert!(extractor.supported_mime_types().contains(&"text/prs.fallenstein.rst"));
    }

    fn rst_elements(content: &str, kind: fn(&ElementKind) -> bool) -> Vec<String> {
        RstExtractor::build_internal_document(content, false)
            .elements
            .into_iter()
            .filter(|element| kind(&element.kind))
            .map(|element| element.text)
            .collect()
    }

    fn rst_formulas(content: &str) -> Vec<String> {
        rst_elements(content, |kind| matches!(kind, ElementKind::Formula))
    }

    #[test]
    fn test_rst_simple_document() {
        let content = r#"
Title
=====

This is a paragraph.

Another paragraph.
"#;

        let texts = rst_elements(content, |_| true);
        assert_eq!(texts, ["Title", "This is a paragraph.", "Another paragraph."]);
    }

    #[test]
    fn test_math_block_with_alignment_wraps_in_aligned() {
        // Sphinx renders `.. math::` blocks with alignment columns inside an
        // align environment; a bare `&` is not valid LaTeX.
        let content = "\n.. math::\n\n   E &= mc^2\\\\\n   F &= \\pi E\n\nAfter.\n";

        assert_eq!(
            rst_formulas(content),
            ["\\begin{aligned}E &= mc^2\\\\\nF &= \\pi E\\end{aligned}"]
        );
    }

    #[test]
    fn test_rst_math_directive_keeps_math_markup() {
        let content = r#"
Intro paragraph.

.. math::

   E = mc^2

Closing paragraph.
"#;

        assert_eq!(rst_formulas(content), ["E = mc^2"]);
    }

    #[test]
    fn test_rst_math_inline_argument_and_options() {
        let content = "\nBefore.\n\n.. math:: E = mc^2\n\nAfter.\n\n.. math::\n   :label: eq2\n\n   a + b\n";

        assert_eq!(rst_formulas(content), ["E = mc^2", "a + b"]);
    }

    #[test]
    fn test_rst_math_colon_line_after_options() {
        let content = "\n.. math::\n   :label: eq3\n\n   :\\mathbb{R}: \\to \\mathbb{R}\n";

        assert_eq!(rst_formulas(content), [":\\mathbb{R}: \\to \\mathbb{R}"]);
    }

    #[test]
    fn test_rst_with_code_block() {
        let content = r#"
.. code-block:: python

   def hello():
       print("world")

Some text after.
"#;

        let code = rst_elements(content, |kind| matches!(kind, ElementKind::Code));
        assert_eq!(code, ["def hello():\n    print(\"world\")"]);
        let paragraphs = rst_elements(content, |kind| matches!(kind, ElementKind::Paragraph));
        assert_eq!(paragraphs, ["Some text after."]);
    }

    #[test]
    fn test_rst_with_metadata() {
        let content = r#"
:Author: John Doe
:Date: 2024-01-15

First paragraph.

Second paragraph.
"#;

        let metadata = RstExtractor::extract_metadata(content);
        assert_eq!(metadata.authors, Some(vec!["John Doe".to_string()]));
        let texts = rst_elements(content, |kind| matches!(kind, ElementKind::Paragraph));
        for paragraph in ["First paragraph.", "Second paragraph."] {
            assert!(texts.iter().any(|text| text == paragraph), "{texts:?}");
        }
    }

    #[test]
    fn test_rst_extractor_default() {
        let extractor = RstExtractor;
        assert_eq!(extractor.name(), "rst-extractor");
    }

    #[test]
    fn test_rst_extractor_initialize_shutdown() {
        let extractor = RstExtractor::new();
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    /// Regression test: the trait-level `extract_content` used to additionally re-push every
    /// table via the raw, element-less `InternalDocument::push_table`, on top of the correctly
    /// created table element from `build_internal_document`. That created a duplicate,
    /// unreferenced (and sometimes incomplete, since the removed `extract_tables` grid-table
    /// parser was less accurate) entry in `doc.tables` for every table without changing
    /// rendered output. Assert there is exactly one table, not two.
    #[tokio::test]
    async fn test_rst_table_is_not_duplicated_in_structured_output() {
        let rst = b"Intro.\n\n===== =====\nName  Age\n===== =====\nAlice 30\n===== =====\n\nOutro.\n";
        let extractor = RstExtractor::new();
        let config = ExtractionConfig::default();

        let doc = extractor
            .extract_content(rst, "text/x-rst", &config)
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

    /// A data row with multi-byte UTF-8 characters (here `é`, 2 bytes) must not be
    /// sliced on the separator's positions as byte offsets: that once panicked with
    /// "byte index 3 is not a char boundary; it is inside 'é' (bytes 2..4) of
    /// `éé  yyy`". The table must still be extracted.
    #[tokio::test]
    async fn test_simple_table_multibyte_column_boundary_does_not_panic() {
        let rst = "Intro.\n\n===  ===\n\u{e9}\u{e9}  yyy\n===  ===\n\nOutro.\n";
        let extractor = RstExtractor::new();
        let config = ExtractionConfig::default();

        let doc = extractor
            .extract_content(rst.as_bytes(), "text/x-rst", &config)
            .await
            .expect("extraction must not panic on a multi-byte column boundary");

        assert_eq!(
            doc.tables.len(),
            1,
            "the simple table must still be extracted: {:?}",
            doc.tables
        );
    }

    /// Text that falls in the margin between two columns stays in the column it started in.
    #[test]
    fn test_simple_table_margin_text_keeps_every_character() {
        let lines = ["===  ===", "\u{e9}\u{e9}\u{e9} yyy", "===  ==="];
        assert_eq!(
            RstExtractor::parse_simple_table_cells(&lines, true),
            vec![vec!["\u{e9}\u{e9}\u{e9} y".to_string(), "yy".to_string()]]
        );
    }

    /// A combining mark is zero display columns wide, so it does not push later text right.
    #[test]
    fn test_simple_table_combining_mark_takes_no_column() {
        let lines = ["===  ===", "e\u{301}ee yyy", "===  ==="];
        assert_eq!(
            RstExtractor::parse_simple_table_cells(&lines, true),
            vec![vec!["e\u{301}ee y".to_string(), "yy".to_string()]]
        );
    }

    #[test]
    fn test_simple_table_with_many_columns_is_extracted() {
        let columns = 20_000;
        let separator = vec!["="; columns].join(" ");
        let data = vec!["x"; columns].join(" ");
        let rst = format!("{separator}\n{data}\n{separator}\n");
        let started = web_time::Instant::now();
        let doc = RstExtractor::build_internal_document(&rst, false);
        // A per-character scan of every column start took ~4.6s here; the cursor takes well under 0.1s.
        assert!(started.elapsed().as_secs() < 2, "took {:?}", started.elapsed());
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].cells.len(), 1);
        assert_eq!(doc.tables[0].cells[0].len(), columns);
        assert!(doc.tables[0].cells[0].iter().all(|cell| cell == "x"));
    }

    /// Each paragraph's text with the URL of every link annotation in it.
    fn paragraph_links(rst: &str) -> Vec<(String, Vec<String>)> {
        RstExtractor::build_internal_document(rst, false)
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Paragraph))
            .map(|e| {
                let urls = e
                    .annotations
                    .iter()
                    .filter_map(|a| match &a.kind {
                        AnnotationKind::Link { url, .. } => {
                            Some(format!("{}={url}", &e.text[a.start as usize..a.end as usize]))
                        }
                        _ => None,
                    })
                    .collect();
                (e.text.clone(), urls)
            })
            .collect()
    }

    #[test]
    fn should_resolve_named_references_to_their_targets() {
        let rst = "See Python_, `the docs`_, `Anonymous <https://a.example>`__ and missing_.\n\n\
                   Keep value_ and snake_case_name as written; `Unknown name`_ is plain.\n\n\
                   .. _python: https://python.org\n\
                   .. _`The  Docs`: https://docs.example\n";
        let paragraphs = paragraph_links(rst);

        assert_eq!(paragraphs[0].0, "See Python, the docs, Anonymous and missing_.");
        assert_eq!(
            paragraphs[0].1,
            [
                "Python=https://python.org",
                "the docs=https://docs.example",
                "Anonymous=https://a.example"
            ]
        );
        assert_eq!(
            paragraphs[1],
            (
                "Keep value_ and snake_case_name as written; Unknown name is plain.".to_string(),
                vec![]
            )
        );
    }

    fn uri_addresses(rst: &str) -> Vec<String> {
        RstExtractor::build_internal_document(rst, false)
            .uris
            .into_iter()
            .map(|uri| uri.url.to_string())
            .collect()
    }

    #[test]
    fn should_list_the_address_of_a_short_anonymous_target() {
        for (rst, expected) in [
            (
                "T\n=\n\nSee the paper__.\n\n__ https://example.org/anon\n",
                &["https://example.org/anon"][..],
            ),
            (
                "__ https://example.org/a\n__ https://example.org/b\n",
                &["https://example.org/a", "https://example.org/b"],
            ),
            (".. a comment\n__ https://example.org/c\n", &["https://example.org/c"]),
        ] {
            assert_eq!(uri_addresses(rst), expected, "{rst:?}");
        }
    }

    #[test]
    fn should_read_a_double_underscore_line_that_is_no_target_as_text() {
        for rst in [
            "A paragraph\n__ https://example.org/x\n",
            "Example::\n\n    __ https://example.org/x\n",
            "__ https://example.org/x and more words\n",
            "__ alias_\n",
            "__ https://example.org/\n   continued\n",
        ] {
            assert!(uri_addresses(rst).is_empty(), "{rst:?}");
        }
    }

    #[test]
    fn should_ignore_definitions_shown_in_literal_code_and_comment_blocks() {
        let rst = "See |project| at site_ and |inner|.\n\n\
                   .. |project| replace:: REAL\n\
                   .. _site: https://real.example\n\n\
                   Example::\n\n    .. |project| replace:: SPOOF\n\n\
                   .. code-block:: rst\n\n    .. _site: https://spoof.example\n\n\
                   .. a comment\n   .. |project| replace:: COMMENT\n\n\
                   .. note::\n\n   .. |inner| replace:: INNER\n";
        let paragraphs = paragraph_links(rst);

        assert_eq!(
            paragraphs[0],
            (
                "See REAL at site and INNER.".to_string(),
                vec!["site=https://real.example".to_string()]
            )
        );
    }

    #[tokio::test]
    async fn should_charge_substitution_expansion_to_the_content_budget() {
        use crate::plugins::InternalDocumentExtractor;

        let rst = format!(".. |big| replace:: {}\n\n{}\n", "x".repeat(256), "|big| ".repeat(48));
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_content_size: 4 * rst.len(),
                ..Default::default()
            }),
            ..ExtractionConfig::default()
        };

        let error = RstExtractor::new()
            .extract_content(rst.as_bytes(), "text/x-rst", &config)
            .await
            .expect_err("expanded substitutions must consume the security budget");

        assert!(error.to_string().contains("Content too large"), "got: {error}");
    }

    #[test]
    fn should_end_a_substitution_body_at_the_next_definition_of_the_same_indentation() {
        let rst = "Read |a| and |b|.\n\n.. note::\n\n   .. |a| replace:: A\n   .. |b| replace:: B\n      continued\n";
        assert_eq!(paragraph_links(rst)[0].0, "Read A and B continued.");

        // Each definition stores only its own text, however many there are ~keep
        let definitions: String = (0..400)
            .map(|i| format!("   .. |d{i}| replace:: value {i}\n"))
            .collect();
        let lines: Vec<&str> = definitions.lines().collect();
        let references = RstReferences::collect(&lines);
        let stored: usize = references.substitutions.values().map(String::len).sum();
        assert!(
            stored < definitions.len(),
            "stored {stored} bytes for {} source bytes",
            definitions.len()
        );
    }

    #[test]
    fn should_resolve_unicode_names_without_linking_internal_underscores() {
        for (reference, name, expected, linked) in [
            ("x_é", "x", "x_é", false),
            ("x_٣", "x", "x_٣", false),
            ("é_", "é", "é", true),
            ("x_", "x", "x", true),
        ] {
            let rst = format!("Use {reference} here.\n\n.. _{name}: https://example.test\n");
            let links = if linked {
                vec![format!("{expected}=https://example.test")]
            } else {
                vec![]
            };
            assert_eq!(paragraph_links(&rst)[0], (format!("Use {expected} here."), links));
        }
    }

    #[test]
    fn should_scan_reference_names_in_linear_time() {
        // A rescan of the whole name run per underscore would take hundreds of millions of steps ~keep
        let rst = format!("{}\n\n.. _x: https://x.example\n", "x_-".repeat(20_000));
        let paragraphs = paragraph_links(&rst);
        assert_eq!(paragraphs[0].1.len(), 20_000);
    }

    #[test]
    fn should_replace_substitutions_defined_anywhere() {
        let rst = "Built with |project| and |Link|_; |unknown| stays.\n\n\
                   | Not | a substitution\n\n\
                   .. |project| replace:: *Xberg*\n   the extractor\n\
                   .. |link| replace:: the site\n\
                   .. _link: https://site.example\n";
        let paragraphs = paragraph_links(rst);

        assert_eq!(
            paragraphs[0],
            (
                "Built with Xberg the extractor and the site; |unknown| stays.".to_string(),
                vec!["the site=https://site.example".to_string()]
            )
        );
        // A line block whose text holds a `|`, not a substitution reference ~keep
        assert_eq!(paragraphs[1].0, "Not | a substitution", "got: {paragraphs:?}");
    }

    #[test]
    fn test_rst_inject_placeholders_true() {
        let rst = "Some text\n\n.. image:: photo.png\n   :alt: A photo\n\nMore text\n";
        let doc = RstExtractor::build_internal_document(rst, true);
        let has_image = doc.elements.iter().any(|e| e.text.contains("[image:"));
        assert!(has_image, "expected image placeholder with inject_placeholders=true");
    }

    #[test]
    fn test_rst_inject_placeholders_false() {
        let rst = "Some text\n\n.. image:: photo.png\n   :alt: A photo\n\nMore text\n";
        let doc = RstExtractor::build_internal_document(rst, false);
        let has_image = doc.elements.iter().any(|e| e.text.contains("[image:"));
        assert!(
            !has_image,
            "expected no image placeholder with inject_placeholders=false"
        );
    }

    fn paragraph_texts(rst: &str) -> Vec<String> {
        RstExtractor::build_internal_document(rst, false)
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Paragraph))
            .map(|e| e.text.clone())
            .collect()
    }

    #[test]
    fn should_keep_the_line_breaks_of_a_line_block() {
        let rst = "| Line one\n|     indented *two*\n|\n| Line four, which\n  continues here\n\nAfter.\n";
        assert_eq!(
            paragraph_texts(rst),
            ["Line one\nindented two\n\nLine four, which continues here", "After."]
        );
    }

    #[test]
    fn should_keep_an_admonition_body_that_starts_on_the_directive_line() {
        let rst = "Intro.\n\n.. note:: Back up your data first.\n   Then run the upgrade.\n\n.. tip:: Short tip.\n\n.. warning:: Run a::b first.\n";
        let admonitions: Vec<(String, String)> = RstExtractor::build_internal_document(rst, false)
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Admonition))
            .map(|e| {
                let kind = e
                    .attributes
                    .as_ref()
                    .and_then(|a| a.get("kind"))
                    .cloned()
                    .unwrap_or_default();
                (kind, e.text.clone())
            })
            .collect();
        assert_eq!(
            admonitions,
            [
                (
                    "note".to_string(),
                    "Back up your data first. Then run the upgrade.".to_string()
                ),
                ("tip".to_string(), "Short tip.".to_string()),
                ("warning".to_string(), "Run a::b first.".to_string()),
            ]
        );
    }

    #[test]
    fn should_keep_one_colon_before_a_literal_block() {
        let rst = "Example::\n\n    code\n\nSpaced ::\n\n    code\n";
        assert_eq!(paragraph_texts(rst), ["Example:", "Spaced"]);
    }

    fn rst_warnings(doc: &crate::types::internal::InternalDocument) -> Vec<String> {
        doc.processing_warnings
            .iter()
            .filter(|w| w.source == RST_WARNING_SOURCE)
            .map(|w| w.message.to_string())
            .collect()
    }

    /// #171: `.. include:: path` inlines another file's rendered content, which
    /// this single-file, line-based parser has no way to read.
    #[test]
    fn should_warn_when_rst_include_directive_is_skipped() {
        let rst = "Intro text\n\n.. include:: chapter1.rst\n\nMore text\n";
        let doc = RstExtractor::build_internal_document(rst, true);

        let warnings = rst_warnings(&doc);
        assert_eq!(warnings.len(), 1, "expected exactly one rst warning, got {warnings:?}");
        assert!(
            warnings[0].contains("chapter1.rst") && warnings[0].contains("was not read"),
            "warning must name the skipped include target, got {warnings:?}"
        );
    }

    /// A document with no `include` directive must not warn.
    #[test]
    fn should_not_warn_for_rst_document_without_include() {
        let rst = "Intro text\n\n.. note::\n   A note body.\n\nMore text\n";
        let doc = RstExtractor::build_internal_document(rst, true);

        assert!(
            rst_warnings(&doc).is_empty(),
            "a document without .. include:: must not warn, got {:?}",
            rst_warnings(&doc)
        );
    }

    #[test]
    fn should_retain_footnote_reference_relationship_in_a_line_block() {
        let source = "| First [1]_\n| Second\n\n.. [1] A note.\n";
        let doc = RstExtractor::build_internal_document(source, false);

        assert_eq!(
            doc.elements
                .iter()
                .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::FootnoteRef))
                .count(),
            1
        );
        assert_eq!(
            doc.relationships
                .iter()
                .filter(|relationship| relationship.kind == RelationshipKind::FootnoteReference)
                .count(),
            1
        );
    }

    #[test]
    fn should_retain_cross_reference_relationship_in_a_line_block() {
        let source = "| See :ref:`target`\n| Another line\n";
        let doc = RstExtractor::build_internal_document(source, false);

        assert_eq!(
            doc.relationships
                .iter()
                .filter(|relationship| relationship.kind == RelationshipKind::CrossReference)
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn should_keep_rst_text_and_warn_when_one_stray_byte_is_not_utf8() {
        use crate::plugins::InternalDocumentExtractor as _;
        let mut content = "건강검진 안내\n====================\n\n".as_bytes().to_vec();
        content.push(0xFF);
        content.push(b'\n');

        let doc = RstExtractor::new()
            .extract_content(
                &content,
                "text/x-rst",
                &crate::core::config::ExtractionConfig::default(),
            )
            .await
            .expect("extraction should succeed");

        assert!(
            doc.elements.iter().any(|e| e.text == "건강검진 안내"),
            "valid multi-byte text must not turn into mojibake: {:?}",
            doc.elements
        );
        let warnings: Vec<_> = doc.processing_warnings.iter().filter(|w| w.source == "rst").collect();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].message.contains("not valid UTF-8"), "{warnings:?}");
    }

    #[test]
    fn should_leave_a_body_indented_by_two_spaces_to_the_loop() {
        let table = "\n\n  ====  ====\n  a     b\n  ====  ====\n  c     d\n  ====  ====\n";
        for directive in [
            "table:: titlew",
            "tip::",
            "warning::",
            "code-block:: c",
            "math::",
            "doctest:: titlew",
        ] {
            let doc = RstExtractor::build_internal_document(&format!(".. {directive}{table}"), false);
            assert_eq!(doc.tables.len(), 1, "{directive}");
        }
    }

    /// The whole plain text of a document, one entry for each line that has text.
    fn plain_lines(rst: &str) -> Vec<String> {
        crate::rendering::render_plain(&RstExtractor::build_internal_document(rst, false))
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_string)
            .collect()
    }

    fn assert_plain(rst: &str, expected: &[&str]) {
        assert_eq!(plain_lines(rst), expected, "{rst:?}");
    }

    /// The text on the line of a directive shows where docutils (or, for its own directives, Sphinx) shows it.
    #[test]
    fn should_show_the_text_on_the_line_of_a_directive() {
        const NAMES: [&str; 20] = [
            "topic",
            "sidebar",
            "attention",
            "danger",
            "error",
            "epigraph",
            "highlights",
            "pull-quote",
            "compound",
            "parsed-literal",
            "table",
            "seealso",
            "centered",
            "versionadded",
            "versionchanged",
            "deprecated",
            "rubric",
            "Rubric",
            "unknown-name",
            "py:function",
        ];
        // These accept no option, so a field under them is their content ~keep
        const WITHOUT_OPTIONS: [&str; 9] = [
            "epigraph",
            "highlights",
            "pull-quote",
            "centered",
            "versionadded",
            "versionchanged",
            "deprecated",
            "unknown-name",
            "py:function",
        ];
        for name in NAMES {
            let options: &[&str] = if WITHOUT_OPTIONS.contains(&name) {
                &[""]
            } else {
                &["", "\n   :class: hidden\n   :name: hidden"]
            };
            for option in options {
                for (argument, shown) in [
                    ("titlew", "titlew"),
                    ("titlew firstw\n   secondw", "titlew firstw secondw"),
                ] {
                    let rst = format!("Start.\n\n.. {name}:: {argument}{option}\n\n   bodyw\n   morew\n\nAfter.\n");
                    // Under an option or a second title line the body is read line by line, as before ~keep
                    let body: &[&str] = if option.is_empty() && !argument.contains('\n') {
                        &["bodyw morew"]
                    } else {
                        &["bodyw", "morew"]
                    };
                    assert_plain(&rst, &[&["Start.", shown][..], body, &["After."]].concat());
                }
            }
        }
    }

    #[test]
    fn should_show_the_title_of_a_table_and_of_a_table_of_contents() {
        for option in ["", "\n   :widths: 1, 1"] {
            for (argument, shown) in [("titlew", "titlew"), ("titlew\n   secondw", "titlew secondw")] {
                for (name, body) in [("csv-table", "bodyw,cellw"), ("list-table", "* - bodyw\n     - cellw")] {
                    let rst = format!("Start.\n\n.. {name}:: {argument}{option}\n\n   {body}\n\nAfter.\n");
                    assert_plain(&rst, &["Start.", shown, "bodyw cellw", "After."]);
                }
                let option = option.replace("widths: 1, 1", "depth: 1");
                let rst = format!("Start.\n\n.. contents:: {argument}{option}\n\nAfter.\n");
                assert_plain(&rst, &["Start.", shown, "After."]);
            }
        }
        assert_plain(
            "Start.\n\n.. table:: titlew\n   :widths: auto\n\n   =====  =====\n   bodyw  cellw\n   =====  =====\n\nAfter.\n",
            &["Start.", "titlew", "bodyw cellw", "After."],
        );
        // One space may stand before the `::` ~keep
        assert_plain(
            "Start.\n\n.. topic :: titlew\n\n   bodyw\n\nAfter.\n",
            &["Start.", "titlew", "bodyw", "After."],
        );
        // Without an argument, the lines under the directive are its title, as in docutils ~keep
        assert_plain(
            "Start.\n\n.. csv-table::\n   titlew\n\nAfter.\n",
            &["Start.", "titlew", "After."],
        );
    }

    #[test]
    fn should_show_the_text_on_the_line_of_an_admonition_and_hide_its_options() {
        for name in ["note", "warning", "important", "caution", "hint", "tip"] {
            for option in ["", "\n   :class: hidden"] {
                for (argument, shown) in [("titlew", "titlew"), ("titlew\n   secondw", "titlew secondw")] {
                    let rst = format!("Start.\n\n.. {name}:: {argument}{option}\n\n   bodyw\n\nAfter.\n");
                    assert_plain(&rst, &["Start.", name, &format!("{shown} bodyw"), "After."]);
                }
            }
        }
        // A line that starts with a role is text, not an option ~keep
        assert_plain(
            "Start.\n\n.. seealso::\n   :ref:`linkw`\n\nAfter.\n",
            &["Start.", "linkw", "After."],
        );
    }

    #[test]
    fn should_hide_the_line_of_a_directive_that_holds_no_text() {
        for name in [
            "container",
            "class",
            "Class",
            "default-role",
            "title",
            "literalinclude",
            "only",
            "index",
            "toctree",
            "raw",
            "role",
            "sourcecode",
        ] {
            let accepts_name = ["container", "literalinclude", "index", "toctree", "sourcecode"].contains(&name);
            for option in ["", "\n   :name: hidden"] {
                if option.is_empty() || accepts_name {
                    let rst = format!("Start.\n\n.. {name}:: hidden{option}\n\n   bodyw\n\nAfter.\n");
                    assert_plain(&rst, &["Start.", "bodyw", "After."]);
                }
            }
        }
        for name in ["code", "code-block"] {
            for option in ["", "\n   :name: hidden"] {
                let rst = format!("Start.\n\n.. {name}:: python{option}\n\n   bodyw\n\nAfter.\n");
                assert_plain(&rst, &["Start.", "bodyw", "After."]);
            }
        }
        for name in ["include", "highlight"] {
            let rst = format!("Start.\n\n.. {name}:: hidden\n   :name: hidden\n\nAfter.\n");
            assert_plain(&rst, &["Start.", "After."]);
        }
    }

    /// A comment holds every line indented deeper than its marker, across blank lines.
    #[test]
    fn should_end_a_comment_at_the_first_line_that_is_not_indented_deeper() {
        for (rst, expected) in [
            (
                "Start.\n\n.. hidden\n   hidden\n\n   hidden\n\nOne.\n",
                &["Start.", "One."][..],
            ),
            (
                "Start.\n\n.. hidden\n\n   hidden\n\n\n   hidden\n\nOne.\n",
                &["Start.", "One."],
            ),
            (
                "Start.\n\n   .. hidden\n\n   One.\n\n   Two.\n",
                &["Start.", "One.", "Two."],
            ),
            ("Start.\n\n   .. hidden\n   \n   One.\n", &["Start.", "One."]),
            ("Start.\n\n.. hidden\n   \n   hidden\n\nOne.\n", &["Start.", "One."]),
            (
                "Start.\n\n   One.\n\n      .. hidden\n         hidden\n\n      Two.\n\n   Three.\n",
                &["Start.", "One.", "Two.", "Three."],
            ),
            (
                "Start.\n\n   .. hidden\n        hidden\n      hidden\n\n   One.\n",
                &["Start.", "One."],
            ),
            ("Start.\n\n.. hidden\n hidden\n\nOne.\n", &["Start.", "One."]),
            ("Start.\n\n   .. hidden\n\thidden\n\n   One.\n", &["Start.", "One."]),
            ("Start.\n\n\t.. hidden\n\n\tOne.\n", &["Start.", "One."]),
            ("Start.\n\n  \t.. hidden\n\n\tOne.\n", &["Start.", "One."]),
            ("Start.\n\n..\n   hidden\n\n   hidden\n\nOne.\n", &["Start.", "One."]),
            // `..` above a blank line is an empty comment ~keep
            ("Start.\n\n..\n\n   One.\n", &["Start.", "One."]),
            ("Start.\n\n..\n   \n   One.\n", &["Start.", "One."]),
            // `::` with no space after it does not make a directive ~keep
            ("Start.\n\n.. std::hidden\n\n   hidden\n\nOne.\n", &["Start.", "One."]),
            // A target ends at a blank line: the quotation under it shows ~keep
            ("Start.\n\n.. _here:\n\n   One.\n", &["Start.", "One."]),
            ("Start.\n\n   .. _here:\n\n   One.\n", &["Start.", "One."]),
            (
                "Start.\n\n.. |here| image:: a.png\n   :alt: hidden\n\n   One.\n",
                &["Start.", "One."],
            ),
        ] {
            assert_plain(rst, expected);
        }
    }

    #[test]
    fn should_keep_definitions_below_an_empty_comment_in_effect() {
        let linked = paragraph_links("See name_.\n\n..\n\n   .. _name: https://example.com\n");
        assert_eq!(linked[0].1, ["name=https://example.com"]);
        for hidden in [
            "See name_.\n\n.. hidden\n\n   .. _name: https://example.com\n",
            "See name_.\n\n..\n   .. _name: https://example.com\n",
            "See name_.\n\n  \t.. hidden\n\n\t   .. _name: https://example.com\n",
        ] {
            assert!(paragraph_links(hidden)[0].1.is_empty(), "{hidden:?}");
        }
    }

    /// A directive ends where a comment does, so the paragraph at its indentation is not part of it.
    #[test]
    fn should_keep_the_paragraph_after_an_indented_directive() {
        for (directive, shown) in [
            (".. note:: titlew", &["note", "titlew"][..]),
            // A code body loses three spaces of indentation, as before ~keep
            (".. code:: python\n\n      bodyw", &["   bodyw"]),
            (".. math::\n\n      bodyw", &["bodyw"]),
            (".. image:: a.png", &[]),
            (".. figure:: a.png\n\n      bodyw", &["bodyw"]),
            (".. csv-table:: titlew\n\n      bodyw,cellw", &["titlew", "bodyw cellw"]),
            (".. csv-table:: titlew", &["titlew"]),
            (
                ".. list-table:: titlew\n\n      * - bodyw\n        - cellw",
                &["titlew", "bodyw cellw"],
            ),
            (".. list-table:: titlew", &["titlew"]),
            (".. contents:: titlew", &["titlew"]),
            (".. highlight:: rust", &[]),
            (".. include:: part.txt", &[]),
            (".. topic:: titlew", &["titlew"]),
            (".. topic:: titlew\n\n      bodyw", &["titlew", "bodyw"]),
            (".. container::", &[]),
        ] {
            // The blank line is inside the block quote, so it has its indentation ~keep
            let rst = format!("Start.\n\n   Before.\n\n   {directive}\n\n   Last.\n\nEnd.\n");
            let expected = [&["Start.", "Before."][..], shown, &["Last.", "End."]].concat();
            assert_plain(&rst, &expected);
        }
    }

    /// The body of a directive is read as one paragraph only when it is not markup of its own.
    #[test]
    fn should_read_a_block_that_starts_the_body_of_a_directive_as_markup() {
        assert_plain(
            "Start.\n\n.. topic:: titlew\n\n   .. hidden\n\n   .. note:: bodyw\n\nAfter.\n",
            &["Start.", "titlew", "note", "bodyw", "After."],
        );
    }

    /// The kind and text of each element of a document.
    fn elements(rst: &str) -> Vec<(String, String)> {
        RstExtractor::build_internal_document(rst, false)
            .elements
            .iter()
            .map(|e| (format!("{:?}", e.kind), e.text.clone()))
            .collect()
    }

    /// A directive ends where its block does at each place that reads one, so the line at its own column
    /// stays a paragraph of its own.
    #[test]
    fn should_keep_a_paragraph_that_follows_a_directive_without_a_blank_line() {
        for directive in [
            ".. note:: titlew",
            ".. code:: python\n\n      bodyw",
            ".. math::\n\n      bodyw",
            ".. image:: a.png",
            ".. figure:: a.png\n\n      bodyw",
            ".. csv-table:: titlew",
            ".. csv-table:: titlew\n\n      bodyw,cellw",
            ".. list-table:: titlew",
            ".. contents:: titlew",
            ".. highlight:: rust",
            ".. include:: part.txt",
            ".. topic:: titlew",
            ".. hidden",
        ] {
            let rst = format!("Start.\n\n   Before.\n\n   {directive}\n   Last.\n\nEnd.\n");
            let found = elements(&rst);
            let after = found.iter().rev().nth(1);
            assert_eq!(
                after,
                Some(&("Paragraph".to_string(), "Last.".to_string())),
                "{rst:?} {found:?}"
            );
        }
        // A list under a list table with no rows is not its body ~keep
        let found = elements("Start.\n\n   .. list-table:: titlew\n\n   * - bodyw\n\nEnd.\n");
        assert!(found.iter().all(|(kind, _)| kind != "Table"), "{found:?}");
    }

    #[test]
    fn should_keep_a_tab_indented_code_line() {
        let found = elements("Start.\n\n.. code:: python\n\n\tbodyw\n\tmorew\n\nEnd.\n");
        assert_eq!(found[1], ("Code".to_string(), "bodyw\nmorew".to_string()), "{found:?}");
    }

    /// A directive that is not known may hold text on any line, so none of them is dropped.
    #[test]
    fn should_keep_every_line_of_a_directive_that_is_not_known() {
        assert_plain(
            "Start.\n\n.. unknown-name:: titlew\n   :class: classw\n   :whatever: valuew\n\n   bodyw\n\nAfter.\n",
            &["Start.", "titlew :class: classw :whatever: valuew", "bodyw", "After."],
        );
        assert_plain(
            "Start.\n\n.. py:function:: namew(a)\n   :noindex:\n\n   bodyw\n\nAfter.\n",
            &["Start.", "namew(a) :noindex:", "bodyw", "After."],
        );
    }

    /// Only the option names that a directive accepts are option lines of it.
    #[test]
    fn should_hide_only_the_options_that_a_directive_accepts() {
        for (rst, expected) in [
            (
                ".. note:: alpha\n   :class:`Bravo`: charlie\n   echo",
                &["note", "alpha Bravo: charlie echo"][..],
            ),
            (".. seealso::\n   :func:`alpha` : bravo", &["alpha : bravo"]),
            (
                ".. note:: alpha\n   :subtitle: bravo",
                &["note", "alpha :subtitle: bravo"],
            ),
            (".. topic:: alpha\n   :subtitle: bravo", &["alpha :subtitle: bravo"]),
            (
                ".. note::\n   :class: hidden\n   :name: hidden\n\n   alpha",
                &["note", "alpha"],
            ),
            (".. note::\n   :collapsible: hidden\n\n   alpha", &["note", "alpha"]),
            (
                ".. list-table:: alpha\n   :header-rows: 1\n\n   * - bravo",
                &["alpha", "bravo"],
            ),
            (".. rubric:: alpha\n   :heading-level: 2", &["alpha"]),
        ] {
            let rst = format!("Start.\n\n{rst}\n\nAfter.\n");
            assert_plain(&rst, &[&["Start."][..], expected, &["After."]].concat());
        }
    }

    /// An option whose value is text of the document shows it, with the lines that continue it.
    #[test]
    fn should_show_the_value_of_an_option_that_holds_text() {
        for (rst, expected) in [
            (
                ".. sidebar:: Title\n   :subtitle: alpha\n      bravo\n\n   bodyw",
                &["Title", "alpha bravo", "bodyw"][..],
            ),
            (
                ".. code-block:: python\n   :caption: alpha bravo\n   :linenos:\n\n   bodyw",
                &["alpha bravo", "bodyw"],
            ),
            (
                ".. sourcecode:: python\n   :caption: alpha bravo\n\n   bodyw",
                &["alpha bravo", "bodyw"],
            ),
            (".. literalinclude:: a.py\n   :caption: alpha bravo", &["alpha bravo"]),
            (
                ".. toctree::\n   :caption: alpha bravo\n   :maxdepth: 2",
                &["alpha bravo"],
            ),
        ] {
            let rst = format!("Start.\n\n{rst}\n\nAfter.\n");
            assert_plain(&rst, &[&["Start."][..], expected, &["After."]].concat());
        }
    }

    #[test]
    fn should_hide_the_argument_that_names_something_other_than_text() {
        for name in [
            "plot",
            "rst-class",
            "cssclass",
            "currentmodule",
            "py:currentmodule",
            "py:module",
            "module",
            "ipython",
            "default-domain",
            "tabularcolumns",
            "program",
            "productionlist",
            "codeauthor",
            "sectionauthor",
            "moduleauthor",
            "doctest",
            "testcode",
            "testoutput",
            "testsetup",
            "testcleanup",
            "graphviz",
            "digraph",
            "graph",
            "inheritance-diagram",
            "meta",
            "highlightlang",
        ] {
            let rst = format!("Start.\n\n.. {name}:: hidden\n\n   bodyw\n\nAfter.\n");
            assert_plain(&rst, &["Start.", "bodyw", "After."]);
        }
    }

    /// `..` text that is not a well formed target or substitution is a comment, as in docutils.
    #[test]
    fn should_hide_a_malformed_target_or_substitution_as_a_comment() {
        for comment in [
            ".. _old section, do not publish",
            ".. _see http:this",
            ".. |unit| removed:",
            ".. [not a label] hidden",
            ".. _",
        ] {
            let rst = format!("Start.\n\n{comment}\n\n   hidden\n\nAfter.\n");
            assert_plain(&rst, &["Start.", "After."]);
        }
    }

    #[test]
    fn should_hide_a_comment_inside_an_admonition() {
        assert_plain(
            "Start.\n\n.. note::\n   alpha\n\n   .. hidden\n      hidden\n\n   bravo\n\nAfter.\n",
            &["Start.", "note", "alpha bravo", "After."],
        );
        assert_plain(
            "Start.\n\n.. topic:: titlew\n\n   .. note::\n      alpha\n\n      .. hidden\n\nAfter.\n",
            &["Start.", "titlew", "note", "alpha", "After."],
        );
        // In a paragraph, a `..` line is text of the paragraph ~keep
        for rst in [".. note:: alpha\n   .. shown", ".. note::\n   alpha\n   .. shown"] {
            let rst = format!("Start.\n\n{rst}\n\nAfter.\n");
            assert_plain(&rst, &["Start.", "note", "alpha .. shown", "After."]);
        }
        // A `..` line in a literal block is literal text ~keep
        assert_plain(
            "Start.\n\n.. note::\n   alpha::\n\n      .. shown\n\nAfter.\n",
            &["Start.", "note", "alpha:: .. shown", "After."],
        );
    }

    /// A `..` alone above a blank line is a marker and not text. The paragraph below it stays, and in a
    /// literal block the two dots are literal text.
    #[test]
    fn should_hide_an_empty_comment_inside_an_admonition() {
        for body in ["alpha\n\n   ..\n\n   bravo", "alpha\n\n   ..\n\n      bravo"] {
            let rst = format!("Start.\n\n.. note::\n   {body}\n\nAfter.\n");
            assert_plain(&rst, &["Start.", "note", "alpha bravo", "After."]);
        }
        assert_plain(".. note::\n   alpha\n\n   ..\n", &["note", "alpha"]);
        assert_plain(
            "Start.\n\n.. note::\n   alpha::\n\n      ..\n\nAfter.\n",
            &["Start.", "note", "alpha:: ..", "After."],
        );
    }

    /// Whether the plain text of `rst` holds the word of its literal `..` line.
    fn shows_marked_line(rst: &str) -> bool {
        plain_lines(rst).iter().any(|line| line.contains("literalw"))
    }

    /// docutils and Sphinx show each of these `..` lines: it is literal text, not a comment.
    #[test]
    fn should_keep_a_line_of_dots_that_is_literal_text() {
        for name in [
            "code",
            "code-block",
            "sourcecode",
            "SourceCode",
            "doctest",
            "testcode",
            "testoutput",
            "testsetup",
            "testcleanup",
            "math",
            "raw",
            "parsed-literal",
            "line-block",
        ] {
            for rst in [
                format!(".. {name}:: rst\n\n   alpha\n\n   .. literalw\n\nAfter.\n"),
                format!(".. note::\n\n   .. {name}:: rst\n\n      alpha\n\n      .. literalw\n\nAfter.\n"),
            ] {
                assert!(shows_marked_line(&rst), "{rst:?}");
            }
        }
        for rst in [
            // The literal block of a paragraph that starts on the line of a directive ~keep
            ".. note:: See this::\n\n   .. literalw\n",
            ".. warning:: See this::\n\n   .. literalw\n",
            ".. seealso:: See this::\n\n      .. literalw\n",
            // Quoted literal blocks stand at the column of their paragraph ~keep
            "Text::\n\n.. literalw\n",
            "Text::\n\n.. quoted\n.. literalw\n",
            ".. note::\n\n   See this::\n\n   .. literalw\n",
            "- item::\n\n     .. literalw\n",
            // A row of a simple table whose first cell is empty ~keep
            "=====  =====\nA      B\n=====  =====\none    two\n\n..     literalw\n=====  =====\n",
            ".. note::\n\n   =====  =====\n   A      B\n   =====  =====\n   one    two\n\n   ..     literalw\n   =====  =====\n",
            // The blank line stands above the row with the empty first cell, and a data row follows it ~keep
            ".. note::\n\n   ========  =====\n   Kolone    Ketto\n   ========  =====\n   alfa      bravo\n\n   \
             ..        literalw delta\n   golf      hotel\n   ========  =====\n\nOutro.\n",
        ] {
            assert!(shows_marked_line(rst), "{rst:?}");
        }
    }

    /// A note in a list item or field whose line text ends in `::` opens a literal block, so a `..` line
    /// below it is shown as literal text, as docutils shows it (#4888).
    #[test]
    fn should_show_a_literal_dot_line_under_a_note_in_a_list_item() {
        for rst in [
            "Start alpha.\n\n- .. note:: See::\n\n     .. secretone hidden\n\nOutro bravo.\n",
            "Start alpha.\n\n- .. note:: See::\n     .. secretone hidden\n\nOutro bravo.\n",
            "Start alpha.\n\n:Field: .. note:: See::\n\n     .. secretone hidden\n\nOutro bravo.\n",
            "Start alpha.\n\n:Field: .. note:: See::\n     .. secretone hidden\n\nOutro bravo.\n",
        ] {
            let lines = plain_lines(rst);
            assert!(
                lines.iter().any(|line| line.contains(".. secretone hidden")),
                "{rst:?} {lines:?}"
            );
        }
    }

    /// The literal text of a block ends where docutils ends it, and the comment below stays hidden.
    #[test]
    fn should_hide_a_comment_below_literal_text() {
        for rst in [
            ".. code:: python\n\n   alpha\n\n.. literalw\n",
            "Text::\n\n   quoted\n\n.. literalw\n",
            "Text::\n\n.. quoted\n\n.. literalw\n",
            ".. note:: See this::\n\n   .. quoted\n\n   .. literalw\n",
            ".. note:: alpha\n\n   .. literalw\n",
            ".. admonition:: See this::\n\n   .. literalw\n",
            ".. a comment::\n\n.. literalw\n",
            ".. a comment\n\n   Text::\n\n.. literalw\n",
            "=====  =====\nA      B\n=====  =====\none    two\n=====  =====\n\n..     literalw\n",
            "=====\nTitle\n=====\n\n.. literalw\n\nA\n\n=====\n",
            // A border of one column starts no table, and a target that ends in `::` opens no literal block ~keep
            "Title\n=====\n\n.. literalw\n\nA\n=====\n\nBody.\n",
            ".. _target::\n\n   .. literalw\n",
        ] {
            assert!(!shows_marked_line(rst), "{rst:?}");
        }
    }

    /// docutils shows each of these `..` lines. A list item or a field starts only where a block can start.
    #[test]
    fn should_keep_literal_dots_under_a_directive_a_field_or_a_list_item() {
        for rst in [
            ".. attention:: See::\n\n   .. literalw\n",
            ".. caution:: See::\n\n   .. literalw\n",
            ".. danger:: See::\n\n   .. literalw\n",
            ".. error:: See::\n\n   .. literalw\n",
            ".. hint:: See::\n\n   .. literalw\n",
            ".. important:: See::\n\n   .. literalw\n",
            ".. tip:: See::\n\n   .. literalw\n",
            ".. todo:: See::\n\n   .. literalw\n",
            ".. epigraph:: See::\n\n   .. literalw\n",
            ".. highlights:: See::\n\n   .. literalw\n",
            ".. pull-quote:: See::\n\n   .. literalw\n",
            ".. compound:: See::\n\n   .. literalw\n",
            ".. header:: See::\n\n   .. literalw\n",
            ".. footer:: See::\n\n   .. literalw\n",
            ".. note:: See::\n\n      .. quoted\n\n      .. literalw\n\n   Later.\n",
            ":field: x::\n\n      .. quoted\n\n      .. literalw\n\n   Later.\n",
            ":field: x::\n\n      .. quoted\n\n    .. literalw\n\n   - item\n\n    text\n",
            "- item::\n\n     alpha\n\n     .. literalw\n",
            "- item::\n\n  .. literalw\n",
            "Text::\n\n   alpha\n\n   .. literalw\n",
            "Text\n- item::\n\n  .. quoted\n\n  .. literalw\n",
            ".. note:: Text\n   - item::\n\n     .. quoted\n\n     .. literalw\n",
            "Text\n:field: x::\n\n   .. quoted\n\n   .. literalw\n",
            ":ref:`a: b` x::\n\n   .. quoted\n\n   .. literalw\n",
            "Etc. item::\n\n  .. quoted\n\n  .. literalw\n",
        ] {
            assert!(shows_marked_line(rst), "{rst:?}");
        }
    }

    /// In a paragraph, a line that looks like a directive is text, so the block below it is literal text.
    #[test]
    fn should_keep_literal_dots_under_a_directive_line_that_is_part_of_a_paragraph() {
        for rst in [
            "Text\n.. note:: See::\n\n   .. literalw\n",
            "Text\nmore\n.. note:: See::\n\n   .. quoted\n\n   .. literalw\n",
            "Text\n.. admonition:: See::\n\n   .. literalw\n",
            "Text\n.. admonition::\n\n   .. literalw\n",
            "Text\n.. note:: See::\n\n.. literalw\n",
            ".. note:: Text\n   .. note:: See::\n\n   .. literalw\n",
            ".. note:: Text\n   .. admonition:: See::\n\n      .. literalw\n",
            ".. note::\n   Text\n   .. admonition:: See::\n\n      .. literalw\n",
            "- one\n  .. admonition:: See::\n\n     .. literalw\n",
            ":one: two\n   .. admonition:: See::\n\n      .. literalw\n",
            ".. [1] one\n   .. admonition:: See::\n\n      .. literalw\n",
            "Text\n- one\n.. admonition:: See::\n\n   .. literalw\n",
            "Text\n:one: two\n.. admonition:: See::\n\n   .. literalw\n",
            "Text\n.. _a: https://x.example\n.. admonition:: See::\n\n   .. literalw\n",
            ".. admonition:: Title\nText::\n\n   .. literalw\n",
            ".. admonition:: Title\n- item::\n\n     .. literalw\n",
            "Text\n.. topic:: Title\n   more::\n\n   .. literalw\n",
            "Text\n--\n.. admonition:: See::\n\n   .. literalw\n",
        ] {
            assert!(shows_marked_line(rst), "{rst:?}");
        }
    }

    /// Here a block starts with no blank line above it, so the `..` line below the title is a comment.
    #[test]
    fn should_hide_a_comment_under_a_directive_that_starts_with_no_blank_line_above() {
        for above in [
            "Title\n=====\n",
            "=====  =====\none    two\n=====  =====\nthree  four\n=====  =====\n",
            ".. _a: https://x.example\n",
            "- one\n",
            ":one: two\n",
            "Term\n   more\n",
        ] {
            let rst = format!("{above}.. admonition:: See::\n\n   .. literalw\n");
            assert!(!shows_marked_line(&rst), "{rst:?}");
        }
        for rst in [
            ".. admonition:: Title\n   .. note:: See::\n\n   .. literalw\n",
            ".. topic:: Title\n   goes on::\n\n   .. literalw\n",
            ".. sidebar:: Title\n   more\n   - item::\n\n     .. literalw\n",
        ] {
            assert!(!shows_marked_line(rst), "{rst:?}");
        }
        for above in ["Term\n", ".. note::\n", "- one\n"] {
            let rst = format!("{above}     .. admonition:: See::\n\n        .. literalw\n");
            assert!(!shows_marked_line(&rst), "{rst:?}");
        }
    }

    /// docutils hides each of these `..` lines: the comment stands at the column of the text of the item,
    /// below its literal block, or the line is not a well formed label, target or substitution.
    #[test]
    fn should_hide_a_comment_below_the_literal_text_of_an_item_and_a_malformed_label() {
        for marker in [
            "- ", "* ", "+ ", "• ", "1. ", "12) ", "(3) ", "#. ", "a. ", "iv. ", "-   ", "- 1. ",
        ] {
            let column = marker.chars().count();
            let rst = format!("{marker}item::\n\n{0:1$}   alpha\n\n{0:1$}.. literalw\n", "", column);
            assert!(!shows_marked_line(&rst), "{rst:?}");
        }
        for rst in [
            "-\titem::\n\n\t   alpha\n\n\t.. literalw\n",
            ":field: x::\n\n      alpha\n\n   .. literalw\n",
            "- :field: x::\n\n       alpha\n\n     .. literalw\n",
            "- :field: x::\n\n      .. quoted\n\n      .. literalw\n\n text\n",
            "- one\n- item::\n\n     alpha\n\n  .. literalw\n",
            ":one: two\n:field: x::\n\n      alpha\n\n   .. literalw\n",
            "- one\n  more\n- item::\n\n     alpha\n\n  .. literalw\n",
            ".. note::\n   - item::\n\n        alpha\n\n     .. literalw\n",
            ".. note:: See::\n\n.. literalw\n",
            ".. note:: See::\n\n      .. quoted\n\n      .. literalw\n\nAfter.\n",
            ".. note::\n   .. literalw\n\n   shown\n",
            "  =====  =====\n  one    two\n\n..       literalw\n\n\
             =====  =====\nA      B\n=====  =====\none    two\n=====  =====\n",
            ".. [1]literalw\n\n   literalw\n",
            ".. _: x\n\n   literalw\n",
            ".. || replace:: x\n\n   literalw\n",
            ".. | a| replace:: x\n\n   literalw\n",
            ".. |a|replace:: x\n\n   literalw\n",
        ] {
            assert!(!shows_marked_line(rst), "{rst:?}");
        }
    }

    #[test]
    fn should_show_the_text_of_a_footnote_or_citation_with_any_label() {
        for label in ["1", "#", "#kite", "*", "CIT-2002", "a.b_c:d+e"] {
            let rst = format!("Start.\n\n.. [{label}] shownw\n\nAfter.\n");
            let lines = plain_lines(&rst);
            assert!(lines.iter().any(|line| line.contains("shownw")), "{rst:?} {lines:?}");
        }
    }

    #[test]
    fn should_keep_the_asterisks_that_are_not_emphasis() {
        for text in [
            "2*2 = 4*1",
            "p* < 0.05 and q* < 0.1",
            "2**10 and 3**5",
            "marked (*) and (*)",
            "f(*args, **kwargs)",
            "card **** **** 1234",
            r"\*not emphasis\*",
        ] {
            let (parsed, annotations) = RstExtractor::parse_inline_markup(text, &RstReferences::default());
            assert_eq!(parsed, text);
            assert!(annotations.is_empty(), "{text}");
        }
        let (parsed, _) = RstExtractor::parse_inline_markup("*the 2*2 matrix* and **a**.", &RstReferences::default());
        assert_eq!(parsed, "the 2*2 matrix and a.");
    }

    #[test]
    fn should_keep_the_address_and_the_angle_brackets_of_a_reference_in_a_footnote() {
        let rst = ".. [1] See `<https://x.example/a>`_ and `vector<int>`_.\n";
        assert_eq!(plain_lines(rst), ["See https://x.example/a and vector<int>."]);
    }

    #[test]
    fn should_read_the_inline_markup_of_a_footnote_and_a_citation() {
        let rst = "Text [Ab]_ here.\n\n.. [Ab] **Note:** free from the OECD_.\n\n.. [1] See ``code``.\n\n\
                   .. _OECD: https://x.example\n";
        let doc = RstExtractor::build_internal_document(rst, false);
        let definitions: Vec<&str> = doc
            .elements
            .iter()
            .filter(|element| {
                matches!(
                    element.kind,
                    crate::types::internal::ElementKind::Citation
                        | crate::types::internal::ElementKind::FootnoteDefinition
                )
            })
            .map(|element| element.text.as_str())
            .collect();
        assert_eq!(definitions, ["Note: free from the OECD.", "See code."]);
        assert!(plain_lines(rst).contains(&"[Ab] Note: free from the OECD.".to_string()));

        let markdown = crate::rendering::render_markdown(&doc);
        assert!(
            markdown.contains("[^Ab]:\n    **Note:** free from the [OECD](https://x.example).\n"),
            "{markdown}"
        );
    }

    const BORDER: &str = "=======  =======\n";
    const HEADER: &str = "=======  =======\nKolone   Ketto\n=======  =======\nalfa     bravo\n";
    const TARGETS: &str = ".. _isomath: https://www.ctan.org/pkg/isomath\n\
        .. _mathrsfs: https://www.ctan.org/pkg/mathrsfs\n";

    fn table_cells(rst: &str) -> Vec<Vec<Vec<String>>> {
        RstExtractor::build_internal_document(rst, false)
            .tables
            .iter()
            .map(|table| table.cells.clone())
            .collect()
    }

    fn rows(rows: &[[&str; 2]]) -> Vec<Vec<String>> {
        rows.iter().map(|row| row.map(String::from).to_vec()).collect()
    }

    #[test]
    fn should_keep_empty_grid_cells_in_their_column() {
        let document = RstExtractor::build_internal_document(
            "+------+-----+-----+\n\
             | item | jan | feb |\n\
             +======+=====+=====+\n\
             | rent |     | 100 |\n\
             +------+-----+-----+\n\
             | food | 20  |     |\n\
             +------+-----+-----+\n\
             |      |     | 5   |\n\
             +------+-----+-----+\n\
             |      |     |     |\n\
             +------+-----+-----+\n",
            false,
        );
        assert_eq!(document.tables.len(), 1);
        assert_eq!(
            document.tables[0].cells,
            vec![
                vec!["item", "jan", "feb"],
                vec!["rent", "", "100"],
                vec!["food", "20", ""],
                vec!["", "", "5"],
            ]
        );
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "| item | jan | feb |\n| --- | --- | --- |\n| rent |  | 100 |\n| food | 20 |  |\n|  |  | 5 |\n"
        );
    }

    #[test]
    fn should_split_grid_rows_only_at_column_boundaries() {
        let border = "+--------+-----+-----+\n";
        for (row, cells) in [
            // A substitution reference ~keep
            ("| |who|  |     | 100 |\n", ["ann", "", "100"]),
            // A cell that spans two columns ~keep
            ("| wide         | 100 |\n", ["wide", "", "100"]),
            // Wide characters take two columns each ~keep
            ("| 家賃   |     | 100 |\n", ["家賃", "", "100"]),
            // Separators that miss the boundaries ~keep
            ("| rent |    |    100 |\n", ["rent", "", "100"]),
        ] {
            let rst = format!(".. |who| replace:: ann\n\n{border}{row}{border}");
            assert_eq!(
                table_cells(&rst),
                vec![vec![cells.map(str::to_string).to_vec()]],
                "{rst}"
            );
        }
    }

    #[test]
    fn should_report_a_header_row_only_when_the_table_declares_one() {
        let has_header = |rst: &str| RstExtractor::build_internal_document(rst, false).tables[0].has_header;

        assert!(has_header("+---+\n| a |\n+===+\n| 1 |\n+---+\n"));
        assert!(!has_header("+---+\n| a |\n+---+\n| 1 |\n+---+\n"));
        assert!(!has_header(
            "+-----+-------+\n| a   | b     |\n|     +-------+\n|     | c     |\n+-----+ d = e |\n| f   |       |\n+-----+-------+\n"
        ));
        assert!(has_header("===  ===\na    b\n===  ===\n1    2\n===  ===\n"));
        assert!(!has_header("===  ===\na    b\n1    2\n===  ===\n"));
        assert!(has_header(
            ".. list-table::\n   :header-rows: 1\n\n   * - a\n   * - 1\n"
        ));
        assert!(!has_header(".. list-table::\n\n   * - a\n   * - 1\n"));
        assert!(has_header(".. csv-table::\n   :header: a, b\n\n   1, 2\n"));
        assert!(!has_header(".. csv-table::\n\n   1, 2\n"));
    }

    #[test]
    fn should_keep_bare_dash_list_table_cells_empty() {
        assert_eq!(
            table_cells(".. list-table::\n\n   * - rent\n     -\n     - 100\n   * -\n     - 20\n     -\n"),
            vec![vec![vec!["rent", "", "100"], vec!["", "20", ""]]]
        );
    }

    #[tokio::test]
    async fn should_charge_empty_grid_cells_to_max_table_cells() {
        let grid = "+---+---+---+\n| a |   |   |\n+---+---+---+\n| b |   |   |\n+---+---+---+\n";
        for (max_table_cells, rows, warnings) in [(6, 2, 0), (5, 1, 1), (2, 0, 1)] {
            let config = ExtractionConfig {
                security_limits: Some(crate::extractors::security::SecurityLimits {
                    max_table_cells,
                    ..Default::default()
                }),
                ..Default::default()
            };

            let doc = RstExtractor::new()
                .extract_content(grid.as_bytes(), "text/x-rst", &config)
                .await
                .expect("extraction should truncate the table instead of failing");

            let found: usize = doc.tables.iter().map(|table| table.cells.len()).sum();
            assert_eq!(found, rows, "limit {max_table_cells}");
            let found = rst_warnings(&doc);
            assert_eq!(found.len(), warnings, "limit {max_table_cells}: {found:?}");
            assert!(
                found.iter().all(|w| w.contains("security_limits.max_table_cells")),
                "{found:?}"
            );
        }
    }

    /// What stands right under the last border of a table reads as it does under a blank line.
    #[test]
    fn should_end_a_simple_table_at_the_last_of_three_or_more_borders() {
        for (glued, shown) in [
            (TARGETS, "https://www.ctan.org/pkg/isomath"),
            (
                "Closing words that cross the columns.\n",
                "Closing words that cross the columns.",
            ),
            ("Section heading\n----------------\n\nMore.\n", "Section heading"),
            (".. rubric:: Extra words here\n", "Extra words here"),
            (".. note:: Extra words here\n", "Extra words here"),
            (".. hidden comment words\n", "Outro."),
        ] {
            for (table, cells) in [
                (
                    format!("{HEADER}{BORDER}"),
                    rows(&[["Kolone", "Ketto"], ["alfa", "bravo"]]),
                ),
                (
                    format!("{HEADER}{BORDER}golf     hotel\n{BORDER}"),
                    rows(&[["Kolone", "Ketto"], ["alfa", "bravo"], ["golf", "hotel"]]),
                ),
            ] {
                let rst = format!("Intro.\n\n{table}{glued}\nOutro.\n");
                assert_eq!(table_cells(&rst), vec![cells], "{rst}");
                let lines = plain_lines(&rst);
                assert_eq!(
                    lines,
                    plain_lines(&format!("Intro.\n\n{table}\n{glued}\nOutro.\n")),
                    "{rst}"
                );
                assert!(lines.iter().any(|line| line.contains(shown)), "{lines:?}");
                assert!(!lines.iter().any(|line| line.contains("hidden")), "{lines:?}");
            }
        }
    }

    #[test]
    fn should_end_an_indented_simple_table_and_one_with_trailing_spaces_at_the_last_border() {
        for rst in [
            format!(
                "- item\n\n  {}  Closing words here.\n",
                format!("{HEADER}{BORDER}").replace('\n', "\n  ").trim_end_matches(' ')
            ),
            format!("{HEADER}=======  =======  \nClosing words here.\n"),
        ] {
            assert_eq!(
                table_cells(&rst),
                vec![rows(&[["Kolone", "Ketto"], ["alfa", "bravo"]])],
                "{rst}"
            );
            assert_eq!(
                plain_lines(&rst).last().map(|line| line.trim()),
                Some("Closing words here."),
                "{rst}"
            );
        }
    }

    #[test]
    fn should_end_a_simple_table_that_has_a_header_and_no_body() {
        let rst = format!("{BORDER}Kolone   Ketto\n{BORDER}{BORDER}Closing words here.\n");

        assert_eq!(table_cells(&rst), vec![rows(&[["Kolone", "Ketto"]])]);
        assert_eq!(
            plain_lines(&rst).last().map(String::as_str),
            Some("Closing words here.")
        );
    }

    #[test]
    fn should_read_two_simple_tables_with_no_blank_line_between() {
        let first = rows(&[["Kolone", "Ketto"], ["alfa", "bravo"]]);
        let second = [["papa", "romeo"], ["sierra", "tango"]];
        let other = "=====  =========\npapa   romeo\n=====  =========\nsierra tango\n=====  =========\n";
        assert_eq!(
            table_cells(&format!("{HEADER}{BORDER}{other}")),
            vec![first.clone(), rows(&[["papa", "romeo"], ["sierra", "tango"]])]
        );
        // The borders are equal, so nothing tells the second table from more rows of the first ~keep
        assert_eq!(
            table_cells(&format!(
                "{HEADER}{BORDER}{BORDER}papa     romeo\n{BORDER}sierra   tango\n{BORDER}"
            )),
            vec![[first, rows(&second)].concat()]
        );
    }

    /// Only a line equal to the top border, with its indent, is a border of the table.
    #[test]
    fn should_not_read_a_border_inside_a_cell_as_a_border_of_the_table() {
        let cells = [["Kolone", "Ketto"], ["alfa", "bravo"], ["golf", "hotel"]];
        assert_eq!(
            table_cells(&format!("{HEADER}         =======  =======\ngolf     hotel\n")),
            vec![rows(&cells)]
        );
        let literal = "charlie  ``=======  =======``\n";
        assert_eq!(
            table_cells(&format!("{HEADER}{literal}golf     hotel\n")),
            vec![rows(&[cells[0], cells[1], ["charlie", "=======  ======="], cells[2]])]
        );
    }

    /// With two borders the second one can be the header border, so what stands under it is a row.
    #[test]
    fn should_keep_every_line_of_a_simple_table_with_fewer_than_three_borders() {
        assert_eq!(
            table_cells(&format!("{BORDER}alfa     bravo\n{BORDER}.. _x:   https://x.example\n")),
            vec![rows(&[["alfa", "bravo"], [".. _x:", "https://x.example"]])]
        );
        assert_eq!(
            table_cells(&format!("{HEADER}..       charlie\ngolf     hotel\n")),
            vec![rows(&[
                ["Kolone", "Ketto"],
                ["alfa", "bravo"],
                ["..", "charlie"],
                ["golf", "hotel"]
            ])]
        );
    }

    /// A line of `=` with no gap is no simple table border, however often it stands there.
    #[test]
    fn should_not_end_a_block_with_one_column_at_its_third_border() {
        let one = |cells: &[&str]| cells.iter().map(|cell| vec![cell.to_string()]).collect::<Vec<_>>();
        assert_eq!(
            table_cells("=====\nab\ncd\n=====\nef\n=====\ngh\n"),
            vec![one(&["ab", "cd", "ef", "gh"])]
        );
    }

    #[test]
    fn should_end_a_simple_table_at_a_blank_line_above_its_closing_border() {
        let rst = format!("{HEADER}..       charlie\n\nA paragraph that crosses the columns.\n\n{HEADER}{BORDER}");

        assert_eq!(
            table_cells(&rst),
            vec![
                rows(&[["Kolone", "Ketto"], ["alfa", "bravo"], ["..", "charlie"]]),
                rows(&[["Kolone", "Ketto"], ["alfa", "bravo"]]),
            ]
        );
        assert!(plain_lines(&rst).contains(&"A paragraph that crosses the columns.".to_string()));
    }

    /// A simple table keeps the rows below a blank line up to its closing border, and a `..` cell is empty.
    #[test]
    fn should_keep_the_rows_under_a_blank_line_in_a_simple_table() {
        let rst = "Start.\n\n=======  =======\nName     Colour\n=======  =======\napple    green\n\n\
                   ..       red\ncherry   black\n=======  =======\n\nEnd.\n";
        assert_eq!(
            table_cells(rst),
            vec![rows(&[
                ["Name", "Colour"],
                ["apple", "green"],
                ["", "red"],
                ["cherry", "black"],
            ])]
        );
        let lines = plain_lines(rst);
        assert_eq!(lines.first().map(String::as_str), Some("Start."));
        assert_eq!(lines.last().map(String::as_str), Some("End."));
        let markdown = crate::rendering::render_markdown(&RstExtractor::build_internal_document(rst, false));
        for word in ["Name", "Colour", "apple", "green", "red", "cherry", "black"] {
            assert!(markdown.contains(word), "{markdown}");
        }

        for body in [
            "apple    green\n\n..       red\ncherry   black\n",
            "apple    green\n..       red\n\n\ncherry   black\n",
        ] {
            let rst = format!("Start.\n\n{BORDER}Name     Colour\n{BORDER}{body}{BORDER}\nEnd.\n");
            assert_eq!(
                table_cells(&rst),
                vec![rows(&[
                    ["Name", "Colour"],
                    ["apple", "green"],
                    ["", "red"],
                    ["cherry", "black"],
                ])],
                "{rst}"
            );
            assert_eq!(plain_lines(&rst).last().map(String::as_str), Some("End."), "{rst}");
        }
        // No header, no line end after the closing border, and a last cell that runs past it
        let headerless = format!("{BORDER}apple    green\n\n..       red and very dark\n=======  =======");
        assert_eq!(
            table_cells(&headerless),
            vec![rows(&[["apple", "green"], ["", "red and very dark"]])],
            "{headerless}"
        );
        // A headerless table closed by its own border, with no blank line in the body
        for closed in [
            format!("{BORDER}..       red\n{BORDER}\n"),
            format!("{BORDER}..       red\n{BORDER}"),
        ] {
            assert_eq!(table_cells(&closed), vec![rows(&[["", "red"]])], "{closed}");
        }
    }

    /// Text between a table with no closing border and a later table stays text, and a comment stays hidden.
    #[test]
    fn should_leave_text_under_a_table_that_has_no_closing_border() {
        let second = format!("{BORDER}papa     romeo\n{BORDER}sierra   tango\n{BORDER}");
        for (between, shown) in [
            ("Short\n", Some("Short")),
            ("Paragraph crosses.\n", Some("Paragraph crosses.")),
            ("Head\n----\n", Some("Head")),
            ("- one\n- two\n", Some("two")),
            ("Code::\n\n   x=1\n", Some("x=1")),
            (".. hidden words\n", None),
        ] {
            let rst = format!("{HEADER}\n{between}\n{second}");
            assert_eq!(
                table_cells(&rst),
                vec![
                    rows(&[["Kolone", "Ketto"], ["alfa", "bravo"]]),
                    rows(&[["papa", "romeo"], ["sierra", "tango"]]),
                ],
                "{rst}"
            );
            let text = plain_lines(&rst).join("\n");
            assert!(shown.is_none_or(|word| text.contains(word)), "{rst} {text}");
            assert!(!text.contains("hidden"), "{rst} {text}");
        }
    }

    /// A matching border directly under text, a heading, a list or a code block closes no open table.
    #[test]
    fn should_not_close_an_open_table_on_a_border_under_text_or_markup() {
        let table = format!("{HEADER}\n");
        let cells = rows(&[["Kolone", "Ketto"], ["alfa", "bravo"]]);
        for (between, shown) in [
            ("Paragraph crosses.\n", Some("Paragraph crosses.")),
            ("Head\n----\n", Some("Head")),
            ("- one\n- two\n", Some("two")),
            ("Code::\n\n   x=1\n", Some("x=1")),
            (".. hidden words\n", None),
            (".. hide\n", None),
            ("..\n   hide\n", None),
        ] {
            let rst = format!("{table}{between}\n{BORDER}\n\nOutro.\n");
            assert_eq!(table_cells(&rst), vec![cells.clone()], "{rst}");
            let text = plain_lines(&rst).join("\n");
            assert!(shown.is_none_or(|word| text.contains(word)), "{rst} {text}");
            assert!(!text.contains("hide"), "{rst} {text}");
        }
    }

    /// An indented border inside a code block closes no table, also when an unindented border follows.
    #[test]
    fn should_not_take_an_indented_border_in_a_code_block_as_a_closing_border() {
        let open = vec![rows(&[["Kolone", "Ketto"], ["alfa", "bravo"]])];
        for rst in [
            format!("{HEADER}\nCode::\n\n   {BORDER}\n\n{BORDER}"),
            format!("{HEADER}\nCode::\n\n   {BORDER}   x\n\n{BORDER}"),
        ] {
            assert_eq!(table_cells(&rst), open, "{rst}");
        }
    }

    #[test]
    fn should_hide_a_comment_between_a_table_with_a_line_under_it_and_a_later_table() {
        // The second comment has the shape of a table row, but the table above it is closed ~keep
        for comment in [".. hidden words", "..       hidden words"] {
            let rst = format!("{HEADER}{BORDER}Closing words here.\n\n{comment}\n\n{HEADER}{BORDER}");

            assert_eq!(table_cells(&rst).len(), 2);
            let lines = plain_lines(&rst);
            assert!(lines.contains(&"Closing words here.".to_string()), "{lines:?}");
            assert!(!lines.iter().any(|line| line.contains("hidden")), "{lines:?}");
        }
    }

    /// A table row leaves the gap between its columns blank. The text of a comment runs across it.
    #[test]
    fn should_hide_a_comment_between_an_open_table_and_a_later_table() {
        let wide = "==============  =====\nName            Value\n==============  =====\nalfa            bravo\n";
        for table in [HEADER, wide] {
            for comment in [".. hidden words\n", ".. hidden\n", "..\n   hidden words\n"] {
                let border = table.lines().next().unwrap_or_default();
                let rst = format!("{table}\n{comment}\n{table}{border}\n");
                assert_eq!(table_cells(&rst).len(), 2, "{rst}");
                for rst in [
                    format!("{rst}\nOutro.\n"),
                    format!(".. note::\n\n   {}", rst.replace('\n', "\n   ")),
                ] {
                    let lines = plain_lines(&rst);
                    assert!(!lines.iter().any(|line| line.contains("hidden")), "{rst}{lines:?}");
                }
            }
        }
    }

    #[test]
    fn should_keep_a_row_that_starts_with_two_dots_under_a_blank_line() {
        for row in ["..       charlie\n", "..\n         charlie\n", ".. mike  charlie\n"] {
            let rst = format!("{HEADER}\n{row}golf     hotel\n{BORDER}");
            for rst in [rst.clone(), format!(".. note::\n\n   {}", rst.replace('\n', "\n   "))] {
                let lines = plain_lines(&rst);
                assert!(lines.iter().any(|line| line.contains("charlie")), "{rst}{lines:?}");
            }
        }
    }

    #[test]
    fn should_show_the_label_of_a_citation_in_plain_output() {
        let rst = "Text [Ab]_ here.\n\n.. [Ab] cited words\n   and more\n\n.. [Cd]\n\nOutro.\n";
        assert_plain(rst, &["Text [Ab] here.", "[Ab] cited words and more", "[Cd]", "Outro."]);

        let markdown = crate::rendering::render_markdown(&RstExtractor::build_internal_document(rst, false));
        assert!(markdown.contains("[^Ab]:"), "{markdown}");
        assert!(!markdown.contains("[Ab] cited"), "{markdown}");
    }

    /// docutils reports a table with a fourth border, ends it at the third and shows the rest as text.
    /// This reader keeps the later rows in the table, so it reads the line under the last border as markup.
    #[test]
    fn known_limit_markup_under_a_table_with_four_borders_is_not_shown_as_text() {
        let table = format!("{HEADER}{BORDER}golf     hotel\n{BORDER}");
        for (glued, shown) in [
            (".. rubric:: Extra words\n", vec!["Extra words"]),
            (".. hidden words\n", vec![]),
        ] {
            let rst = format!("{table}{glued}");
            assert_eq!(
                table_cells(&rst),
                vec![rows(&[["Kolone", "Ketto"], ["alfa", "bravo"], ["golf", "hotel"]])]
            );
            assert_eq!(plain_lines(&rst)[3..], shown, "{rst}");
        }
    }

    /// Plain output shows the source line of a target. Markdown and HTML show the link.
    #[test]
    fn should_show_a_target_line_as_a_link_in_markdown_and_html_and_as_source_in_plain() {
        let table = format!("{HEADER}{BORDER}");
        for rst in [format!("{table}{TARGETS}"), format!("{table}\n{TARGETS}")] {
            let doc = RstExtractor::build_internal_document(&rst, false);
            let markdown = crate::rendering::render_markdown(&doc);
            assert!(
                markdown.contains("[isomath](https://www.ctan.org/pkg/isomath)"),
                "{markdown}"
            );
            assert!(!markdown.contains(".. "), "{markdown}");
            let html = crate::rendering::render_html(&doc);
            assert!(
                html.contains("<a href=\"https://www.ctan.org/pkg/isomath\">isomath</a>"),
                "{html}"
            );
            assert!(!html.contains(".. "), "{html}");
            let lines = plain_lines(&rst);
            assert_eq!(lines[2..], TARGETS.lines().collect::<Vec<_>>(), "{lines:?}");
        }
    }

    #[test]
    fn should_read_many_simple_tables_with_no_blank_line_between_in_linear_time() {
        // Each table has a border of its own: a scan to the next blank line for each takes half a minute ~keep
        let count = 5_000;
        let rst: String = (0..count)
            .map(|table| {
                let columns: String = (0..14)
                    .map(|bit| if table >> bit & 1 == 1 { "= " } else { "==" })
                    .collect();
                let border = format!("== {columns}=");
                format!("{border}\na  b\n{border}\nc  d\n{border}\n")
            })
            .collect();
        let started = web_time::Instant::now();
        let doc = RstExtractor::build_internal_document(&rst, false);
        assert!(started.elapsed().as_secs() < 10, "took {:?}", started.elapsed());
        assert_eq!(doc.tables.len(), count);
        assert!(doc.tables.iter().all(|table| table.cells.len() == 2));
    }

    #[test]
    fn should_read_deeply_nested_fields_in_linear_time() {
        // A scan of the whole body for each field reads the last lines 600 times ~keep
        let depth = 600;
        let mut rst: String = (0..depth)
            .map(|level| format!("{}:a: b::\n", " ".repeat(level)))
            .collect();
        rst.push_str(&format!("{}text\n", " ".repeat(depth)).repeat(2_400));
        let started = web_time::Instant::now();
        let doc = RstExtractor::build_internal_document(&rst, false);
        assert!(started.elapsed().as_secs() < 10, "took {:?}", started.elapsed());
        let words: usize = doc.elements.iter().map(|e| e.text.matches("text").count()).sum();
        assert_eq!(words, 2_400);
    }

    /// docutils takes a line of colons as a heading underline, so it introduces no literal block.
    #[test]
    fn should_read_a_line_of_colons_under_a_title_as_a_heading_underline() {
        for rst in [
            "Section heading\n:::::::::::::::\n\n.. gone\n\nBody text.\n",
            "Body text.\n\nSection heading\n::::\n\n.. gone\n",
            "1. Numbered section\n::::::::::::::::::::\n\n.. gone\n\nBody text.\n",
            // Right under the underline of the heading before it
            "Body text.\n\nTop\n===\nSection heading\n::::\n\n.. gone\n",
            // An overline holds a title at any indent
            "::::::::\n  Title\n::::::::\n\n.. gone\n\nBody text.\n",
        ] {
            assert_eq!(
                elements(rst),
                elements(&rst.replace(':', "-")),
                "the colons read as the dashes do: {rst}"
            );
            assert!(!plain_lines(rst).join("\n").contains("gone"), "{rst}");
        }
    }

    /// Where no title can open a paragraph, the colons introduce a literal block, as they did before.
    #[test]
    fn should_keep_the_literal_block_of_colons_that_underline_no_title() {
        for above in [
            "- item",
            "* item",
            "+ item",
            "| verse",
            "|",
            ">>> print(1)",
            ":field: value",
            ".. a comment",
            "..",
            "Term\n   its meaning",
            "First line\nsecond line",
            "=====  =====\na      b\n=====  =====\nTitle",
            "=====\nalfa\n=====\nTitle",
            "- item\nTitle",
            // A title indented past its underline
            "Body.\n\n   indented words",
        ] {
            let rst = format!("{above}\n::::\n\n   .. shown words\n");
            let text = plain_lines(&rst).join("\n");
            assert!(text.contains("shown words"), "{rst:?} {text:?}");
        }
        // The colons stay in the paragraph of two lines that they end
        let lines = plain_lines("First line\nsecond line\n::::\n\n   .. shown words\n");
        assert_eq!(lines[0], "First line second line ::::", "{lines:?}");
        // Inside an admonition too, the block that a field and colons introduce is literal, not a comment
        let rst = ".. note::\n\n   :field: value\n   ::::\n\n      .. shown words\n";
        let text = plain_lines(rst).join("\n");
        assert!(text.contains("shown words"), "{rst:?} {text:?}");
        // Three colons can end a short line that introduces a literal block
        let lines = plain_lines("Example\n:::\n\n   .. shown words\n");
        assert_eq!(lines[0], "Example :::", "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("shown words")), "{lines:?}");
    }

    /// The document and the metadata reader take the same lines for headings. A list item above colons
    /// is none, and an indented field below them is no metadata.
    #[test]
    fn should_read_no_heading_and_no_metadata_at_colons_under_a_list_item() {
        let read = elements("- item\n::::\n\n   .. shown words\n");
        assert!(read.iter().all(|(kind, _)| !kind.starts_with("Heading")), "{read:?}");
        let mut metadata = AHashMap::new();
        RstExtractor::collect_field_metadata("- item\n::::\n\n    :author: quoted\n", &mut metadata);
        assert!(!metadata.contains_key("author"), "{metadata:?}");
    }

    #[test]
    fn a_role_that_names_a_published_reference_links_to_it() {
        let rst = "See :arxiv:`A. Writer. (2015). Solvers. <1505.03410>`, :doi:`J Stat 33(1) <10.18637/jss.v033.i01>`, \
                   :DOI:`10.1000/182`, :pep:`8`, :rfc:`HTTP <9110>`, :pep:`8#naming` and :ref:`the guide <intro>`.\n";
        assert_eq!(
            crate::rendering::render_markdown(&RstExtractor::build_internal_document(rst, false)).trim(),
            "See [A. Writer. (2015). Solvers.](https://arxiv.org/abs/1505.03410), \
             [J Stat 33(1)](https://doi.org/10.18637/jss.v033.i01), [10.1000/182](https://doi.org/10.1000/182), \
             [8](https://peps.python.org/pep-0008/), [HTTP](https://datatracker.ietf.org/doc/html/rfc9110), \
             8\\#naming and the guide."
        );
    }

    #[test]
    fn should_show_what_a_role_stands_for() {
        assert_plain(
            "See :doc:`the guide <guide/index>`, :ref:`label`, :py:func:`~pkg.mod.run`, :math:`x^2` \
             and :class:`!Foo`; ``:ref:`kept` here``.\n",
            &["See the guide, label, run, $x^2$ and Foo; :ref:`kept` here."],
        );
        assert_plain("Head :func:`run`\n===============\n", &["Head run"]);
        let unfinished = ":a:`x ".repeat(20_000);
        assert!(!plain_lines(&unfinished).is_empty());
    }
}
