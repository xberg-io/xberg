//! Native Rust LaTeX text extractor.
//!
//! This extractor provides comprehensive LaTeX document parsing and text extraction.
//!
//! Features:
//! - Metadata extraction: title, author, date from \title{}, \author{}, \date{}
//! - Section hierarchy: \section{}, \subsection{}, \subsubsection{}, etc.
//! - Inline formatting: \emph{}, \textbf{}, \textit{}, \texttt{}, \underline{}
//! - Lists: itemize, enumerate, description environments
//! - Tables: tabular environment parsing
//! - Math: inline ($...$) and display (\[...\]) math preservation
//! - Unicode support
//!
//! Requires the `office` feature.

mod environments;
pub(crate) use environments::is_math_environment;
mod metadata;
mod utilities;

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::SecurityBudget;
use crate::types::document_structure::{AnnotationKind, TextAnnotation};
use crate::types::internal::InternalDocument;
use crate::types::internal::{RelationshipKind, RelationshipTarget};
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::uri::ExtractedUri;
use async_trait::async_trait;

use std::ops::Range;
use std::sync::LazyLock;

use utilities::{collect_environment, extract_env_name, extract_heading_title};

/// Heading command → level map for documents that contain `\chapter` commands.
/// Chapter occupies level 1; section is demoted to level 2, etc.
static HEADING_LEVELS_WITH_CHAPTERS: LazyLock<ahash::AHashMap<&'static str, u8>> = LazyLock::new(|| {
    let mut m = ahash::AHashMap::with_capacity(10);
    m.insert("chapter", 1);
    m.insert("chapter*", 1);
    m.insert("section", 2);
    m.insert("section*", 2);
    m.insert("subsection", 3);
    m.insert("subsection*", 3);
    m.insert("subsubsection", 4);
    m.insert("subsubsection*", 4);
    m.insert("paragraph", 5);
    m.insert("paragraph*", 5);
    m
});

/// Heading command → level map for documents without `\chapter` commands.
/// Section starts at level 1.
static HEADING_LEVELS_NO_CHAPTERS: LazyLock<ahash::AHashMap<&'static str, u8>> = LazyLock::new(|| {
    let mut m = ahash::AHashMap::with_capacity(8);
    m.insert("section", 1);
    m.insert("section*", 1);
    m.insert("subsection", 2);
    m.insert("subsection*", 2);
    m.insert("subsubsection", 3);
    m.insert("subsubsection*", 3);
    m.insert("paragraph", 4);
    m.insert("paragraph*", 4);
    m
});

/// `ProcessingWarning::source` for every warning this extractor emits (#171).
const LATEX_WARNING_SOURCE: &str = "latex";

/// Deepest nesting of environments, lists or inline commands that is parsed; the source of
/// anything deeper is kept as written.
const MAX_LATEX_NESTING: usize = 128;

const LATEX_NESTING_WARNING: &str =
    "LaTeX markup is nested too deeply; the source of the innermost content was kept as written";

/// The most source lines a heading argument is read over.
const MAX_HEADING_LINES: usize = 64;

/// The openers of one inline text that never close, found once so that no command looks for its
/// end again.
struct Unclosed<'a> {
    text: &'a str,
    /// Byte offsets of the `{` without a matching `}`, in order.
    braces: Vec<usize>,
    /// Byte offsets of the `]`, in order.
    brackets: Vec<usize>,
    /// Start and end of each closed `\(...\)`, in order. An opener before another one is stray, and a
    /// delimiter in a literal argument, such as `\lstinline|\(|`, is only printed.
    inline_math: Vec<(usize, usize)>,
    /// Start and end of each closed `\[...\]`, in order.
    display_math: Vec<(usize, usize)>,
}

impl<'a> Unclosed<'a> {
    fn new(text: &'a str) -> Self {
        let mut braces = Vec::new();
        let mut inline_math = Vec::new();
        let mut display_math = Vec::new();
        let mut inline_start = None;
        let mut display_start = None;
        let mut literal_end = 0;
        let mut literals_close = true;
        let mut chars = text.char_indices();
        while let Some((index, ch)) = chars.next() {
            match ch {
                '\\' => match chars.next() {
                    _ if index < literal_end => {}
                    Some((_, next)) if next.is_ascii_alphabetic() => {
                        let in_group = !braces.is_empty();
                        if let Some(len) = utilities::literal_span_len(&text[index..], in_group, &mut literals_close) {
                            literal_end = index + len;
                        }
                    }
                    Some((_, '(')) => inline_start = Some(index),
                    Some((_, '[')) => display_start = Some(index),
                    Some((_, ')')) => inline_math.extend(inline_start.take().map(|start| (start, index + 2))),
                    Some((_, ']')) => display_math.extend(display_start.take().map(|start| (start, index + 2))),
                    _ => {}
                },
                '{' => braces.push(index),
                '}' => {
                    braces.pop();
                }
                _ => {}
            }
        }
        Self {
            text,
            braces,
            brackets: text.match_indices(']').map(|(index, _)| index).collect(),
            inline_math,
            display_math,
        }
    }

    /// [`LatexExtractor::read_braced_content`] of `after`, a suffix of the text that follows a `{`.
    fn read(&self, after: &str) -> Option<(String, usize)> {
        let open = (self.text.len() - after.len()).checked_sub(1)?;
        if self.braces.binary_search(&open).is_ok() {
            return None;
        }
        LatexExtractor::read_braced_content(after)
    }

    /// The offset of the first `]` in `rest`, a suffix of the text.
    fn bracket_end(&self, rest: &str) -> Option<usize> {
        let start = self.text.len() - rest.len();
        let next = self.brackets.partition_point(|bracket| *bracket < start);
        self.brackets.get(next).map(|bracket| bracket - start)
    }

    /// The length of the closed `\(...\)` or `\[...\]` that starts `rest`, a suffix of the text.
    fn math_len(&self, rest: &str) -> Option<usize> {
        let spans = if rest.starts_with("\\(") {
            &self.inline_math
        } else if rest.starts_with("\\[") {
            &self.display_math
        } else {
            return None;
        };
        let start = self.text.len() - rest.len();
        let span = spans.binary_search_by_key(&start, |(open, _)| *open).ok()?;
        Some(spans[span].1 - start)
    }
}

/// LaTeX document extractor
#[cfg_attr(alef, alef(skip))]
pub struct LatexExtractor;

impl LatexExtractor {
    /// Create a new LaTeX extractor.
    pub(crate) fn new() -> Self {
        Self
    }

    /// The element texts, metadata and tables of `content`.
    #[cfg(test)]
    pub(crate) fn extract_from_latex(content: &str) -> (String, crate::types::Metadata, Vec<crate::types::Table>) {
        let document = Self::build_internal_document(content, true);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        (texts.join("\n"), metadata::extract_metadata(content), document.tables)
    }

    /// Strip inline LaTeX formatting commands from text, returning the plain text
    /// and a list of `TextAnnotation`s referencing byte offsets in the output.
    ///
    /// Handles: `\textbf`, `\emph`, `\textit`, `\underline`, `\texttt`, `\href`.
    fn strip_inline_commands(input: &str) -> (String, Vec<TextAnnotation>) {
        Self::strip_inline_commands_with_symbols(input, true, 0, &mut false)
    }

    /// [`Self::strip_inline_commands`] that records on `b` when the nesting limit was reached.
    fn strip_inline_commands_into(b: &mut InternalDocumentBuilder, input: &str) -> (String, Vec<TextAnnotation>) {
        let mut too_deep = false;
        let stripped = Self::strip_inline_commands_with_symbols(input, true, 0, &mut too_deep);
        if too_deep {
            Self::warn_nesting(b);
        }
        stripped
    }

    fn warn_nesting(b: &mut InternalDocumentBuilder) {
        b.add_warning(crate::core::diagnostics::warning(
            LATEX_WARNING_SOURCE,
            LATEX_NESTING_WARNING,
        ));
    }

    fn strip_inline_commands_with_symbols(
        input: &str,
        decode_symbols: bool,
        depth: usize,
        too_deep: &mut bool,
    ) -> (String, Vec<TextAnnotation>) {
        if depth >= MAX_LATEX_NESTING {
            *too_deep = true;
            return (input.to_string(), Vec::new());
        }
        let resolved = if decode_symbols {
            utilities::resolve_text_symbols(input)
        } else {
            input.to_string()
        };
        let input = resolved.as_str();
        let mut output = String::with_capacity(input.len());
        let mut annotations = Vec::new();
        let bytes = input.as_bytes();
        let len = bytes.len();
        let mut pos = 0;
        let unclosed = Unclosed::new(input);

        while pos < len {
            if bytes[pos] == b'\\' {
                // Commands inside math belong to the formula; they are not text markup. ~keep
                if let Some(math_len) = unclosed.math_len(&input[pos..]) {
                    output.push_str(&input[pos..pos + math_len]);
                    pos += math_len;
                    continue;
                }

                if let Some((kind, content, new_pos)) = Self::try_parse_inline_command(&input[pos..], &unclosed) {
                    let start = output.len() as u32;
                    // `\verb` contents are literal; the other commands hold more markup. ~keep
                    let (inner_text, inner_anns) = if input[pos..].starts_with("\\verb") {
                        (content, Vec::new())
                    } else {
                        let decode_inner = decode_symbols && !input[pos..].starts_with("\\url{");
                        Self::strip_inline_commands_with_symbols(&content, decode_inner, depth + 1, too_deep)
                    };
                    output.push_str(&inner_text);
                    let end = output.len() as u32;
                    for mut ann in inner_anns {
                        ann.start += start;
                        ann.end += start;
                        annotations.push(ann);
                    }
                    if start < end {
                        annotations.push(TextAnnotation { start, end, kind });
                    }
                    pos += new_pos;
                    continue;
                }

                if let Some((replacement, consumed)) = Self::try_parse_special_command(&input[pos..], &unclosed) {
                    output.push_str(&replacement);
                    pos += consumed;
                    continue;
                }

                if let Some((plain, consumed)) = Self::try_skip_unknown_command(&input[pos..], &unclosed) {
                    if !plain.is_empty() {
                        let (inner_text, inner_anns) =
                            Self::strip_inline_commands_with_symbols(&plain, decode_symbols, depth + 1, too_deep);
                        let start = output.len() as u32;
                        output.push_str(&inner_text);
                        for mut ann in inner_anns {
                            ann.start += start;
                            ann.end += start;
                            annotations.push(ann);
                        }
                    }
                    pos += consumed;
                    continue;
                }

                output.push('\\');
                pos += 1;
            } else if bytes[pos] == b'$' {
                output.push('$');
                pos += 1;
                while pos < len && bytes[pos] != b'$' {
                    let ch = input[pos..].chars().next().unwrap();
                    output.push(ch);
                    pos += ch.len_utf8();
                }
                if pos < len {
                    output.push('$');
                    pos += 1;
                }
            } else if bytes[pos] == b'-' && pos + 2 < len && bytes[pos + 1] == b'-' && bytes[pos + 2] == b'-' {
                output.push('\u{2014}');
                pos += 3;
            } else if bytes[pos] == b'-' && pos + 1 < len && bytes[pos + 1] == b'-' {
                output.push('\u{2013}');
                pos += 2;
            } else if bytes[pos] == b'`' && pos + 1 < len && bytes[pos + 1] == b'`' {
                output.push('\u{201C}');
                pos += 2;
            } else if bytes[pos] == b'\'' && pos + 1 < len && bytes[pos + 1] == b'\'' {
                output.push('\u{201D}');
                pos += 2;
            } else if bytes[pos] == b'~' {
                output.push('\u{a0}');
                pos += 1;
            } else if bytes[pos] == b'`' {
                output.push('\u{2018}');
                pos += 1;
            } else if bytes[pos] == b'\'' {
                output.push('\u{2019}');
                pos += 1;
            } else {
                let ch = input[pos..].chars().next().unwrap();
                output.push(ch);
                pos += ch.len_utf8();
            }
        }

        (output, annotations)
    }

    /// Try to parse an inline formatting command at the start of `text`.
    ///
    /// Returns `Some((kind, braced_content, bytes_consumed))` on success.
    fn try_parse_inline_command(text: &str, unclosed: &Unclosed) -> Option<(AnnotationKind, String, usize)> {
        let commands: &[(&str, AnnotationKind)] = &[
            ("\\textbf{", AnnotationKind::Bold),
            ("\\emph{", AnnotationKind::Italic),
            ("\\textit{", AnnotationKind::Italic),
            ("\\underline{", AnnotationKind::Underline),
            ("\\texttt{", AnnotationKind::Code),
        ];

        for (prefix, kind) in commands {
            if let Some(after) = text.strip_prefix(prefix)
                && let Some((content, consumed)) = unclosed.read(after)
            {
                return Some((kind.clone(), content, prefix.len() + consumed));
            }
        }

        if let Some(after_href) = text.strip_prefix("\\href{")
            && let Some((url, url_consumed)) = unclosed.read(after_href)
        {
            let after_url = &after_href[url_consumed..];
            if let Some(after_brace) = after_url.strip_prefix('{')
                && let Some((link_text, text_consumed)) = unclosed.read(after_brace)
            {
                let total = "\\href{".len() + url_consumed + 1 + text_consumed;
                return Some((AnnotationKind::Link { url, title: None }, link_text, total));
            }
        }

        if let Some(after_url_cmd) = text.strip_prefix("\\url{")
            && let Some((url, consumed)) = unclosed.read(after_url_cmd)
        {
            let total = "\\url{".len() + consumed;
            return Some((
                AnnotationKind::Link {
                    url: url.clone(),
                    title: None,
                },
                url,
                total,
            ));
        }

        if let Some(after_verb) = text.strip_prefix("\\verb")
            && let Some(delim) = after_verb.chars().next()
            && !delim.is_alphabetic()
            && delim != '{'
        {
            let after_delim = &after_verb[delim.len_utf8()..];
            if let Some(end_pos) = after_delim.find(delim) {
                let content = after_delim[..end_pos].to_string();
                let total = "\\verb".len() + delim.len_utf8() + end_pos + delim.len_utf8();
                return Some((AnnotationKind::Code, content, total));
            }
        }

        None
    }

    /// Try to parse a special character command at the start of `text`.
    ///
    /// Returns `Some((replacement_string, bytes_consumed))` on success.
    fn try_parse_special_command(text: &str, unclosed: &Unclosed) -> Option<(String, usize)> {
        let braced_replacements: &[(&str, &str)] = &[
            ("\\textgreater{}", ">"),
            ("\\textless{}", "<"),
            ("\\textbackslash{}", "\\"),
            ("\\ldots{}", "\u{2026}"),
            ("\\textendash{}", "\u{2013}"),
            ("\\textemdash{}", "\u{2014}"),
            ("\\textasciitilde{}", "~"),
            ("\\textasciicircum{}", "^"),
            ("\\textbar{}", "|"),
        ];

        for (prefix, replacement) in braced_replacements {
            if text.starts_with(prefix) {
                return Some((replacement.to_string(), prefix.len()));
            }
        }

        let simple_replacements: &[(&str, &str)] = &[
            ("\\ldots", "\u{2026}"),
            ("\\dots", "\u{2026}"),
            ("\\&", "&"),
            ("\\#", "#"),
            ("\\_", "_"),
            ("\\{", "{"),
            ("\\}", "}"),
            ("\\%", "%"),
            ("\\$", "$"),
            ("\\\\", "\n"),
            ("\\,", "\u{2009}"),
            ("\\;", " "),
            ("\\!", ""),
            ("\\~", "~"),
            ("\\^{}", "^"),
        ];

        for (prefix, replacement) in simple_replacements {
            if text.starts_with(prefix) {
                return Some((replacement.to_string(), prefix.len()));
            }
        }

        if let Some(after) = text.strip_prefix("\\ensuremath{")
            && let Some((content, consumed)) = unclosed.read(after)
        {
            return Some((content, "\\ensuremath{".len() + consumed));
        }

        None
    }

    /// Try to skip an unknown command at the start of `text`.
    ///
    /// If the command has a braced argument, return its content as plain text.
    /// Otherwise, skip just the command name.
    ///
    /// Returns `Some((extracted_text, bytes_consumed))`.
    fn try_skip_unknown_command(text: &str, unclosed: &Unclosed) -> Option<(String, usize)> {
        if !text.starts_with('\\') {
            return None;
        }

        let after_backslash = &text[1..];
        let cmd_end = after_backslash
            .find(|c: char| !c.is_alphabetic())
            .unwrap_or(after_backslash.len());

        if cmd_end == 0 {
            return None;
        }

        let total_cmd = 1 + cmd_end;

        if let Some((settings, has_text)) = Self::setting_arguments(&after_backslash[..cmd_end]) {
            return Some(Self::skip_setting_arguments(
                text, total_cmd, settings, has_text, unclosed,
            ));
        }

        let rest = &text[total_cmd..];
        let mut consumed = total_cmd;
        let rest = if rest.starts_with('[') {
            if let Some(bracket_end) = unclosed.bracket_end(rest) {
                consumed += bracket_end + 1;
                &text[consumed..]
            } else {
                rest
            }
        } else {
            rest
        };

        if let Some(inner) = rest.strip_prefix('{')
            && let Some((content, brace_consumed)) = unclosed.read(inner)
        {
            consumed += 1 + brace_consumed;
            return Some((content, consumed));
        }

        Some((String::new(), consumed))
    }

    /// For a command with arguments that are settings and not text: how many braced settings
    /// come first, and whether a braced argument after them is text.
    fn setting_arguments(command: &str) -> Option<(usize, bool)> {
        Some(match command {
            "textcolor" | "colorbox" | "raisebox" | "scalebox" | "rotatebox" | "parbox" | "captionof" => (1, true),
            "fcolorbox" | "resizebox" | "multicolumn" | "multirow" => (2, true),
            "label" | "vspace" | "hspace" | "phantom" | "hphantom" | "vphantom" | "index" | "nocite" | "color"
            | "pagecolor" | "captionsetup" | "includegraphics" | "enlargethispage" | "linespread" | "setstretch"
            | "stepcounter" | "refstepcounter" | "pagestyle" | "thispagestyle" | "pagenumbering" | "usepackage"
            | "documentclass" | "graphicspath" | "hypersetup" | "geometry" | "bibliography" | "bibliographystyle" => {
                (1, false)
            }
            "begin" | "end" | "rowcolor" | "arrayrulecolor" => (1, false),
            "setlength" | "addtolength" | "setcounter" | "addtocounter" | "fontsize" | "rule" => (2, false),
            "definecolor" | "addcontentsline" | "rowcolors" => (3, false),
            _ => return None,
        })
    }

    /// The text argument, if any, of a command whose first `settings` arguments are not text, with
    /// the bytes the command takes. `name_len` is the length of the command name with its `\`.
    fn skip_setting_arguments(
        text: &str,
        name_len: usize,
        settings: usize,
        has_text: bool,
        unclosed: &Unclosed,
    ) -> (String, usize) {
        let skip_options = |mut rest: &str| {
            loop {
                let next = rest.trim_start_matches([' ', '\t']);
                match next.starts_with('[').then(|| unclosed.bracket_end(next)).flatten() {
                    Some(end) => rest = &next[end + 1..],
                    None => return text.len() - rest.len(),
                }
            }
        };
        let braced = |from: usize| {
            let next = text[from..].trim_start_matches([' ', '\t']);
            let inner = next.strip_prefix('{')?;
            let (content, consumed) = unclosed.read(inner)?;
            Some((content, text.len() - inner.len() + consumed))
        };

        let mut end = name_len + usize::from(text[name_len..].starts_with('*'));
        for _ in 0..settings {
            end = skip_options(&text[end..]);
            if let Some((_, after)) = braced(end) {
                end = after;
            } else if let Some(register) = text[end..].strip_prefix('\\') {
                // A setting written without braces, as in `\setlength\tabcolsep{4pt}`.
                let len = register
                    .find(|c: char| !c.is_ascii_alphabetic())
                    .unwrap_or(register.len());
                end += 1 + len;
            } else {
                return (String::new(), end);
            }
        }
        // Without a text argument to come, a `[` after white space is text.
        if !has_text && !text[end..].starts_with('[') {
            return (String::new(), end);
        }
        end = skip_options(&text[end..]);
        if !has_text {
            return (String::new(), end);
        }
        if let Some(argument) = braced(end) {
            return argument;
        }
        // The text argument is closed on a later line, so only its brace is dropped here.
        let next = text[end..].trim_start_matches([' ', '\t']);
        if let Some(inner) = next.strip_prefix('{') {
            end = text.len() - inner.len();
        }
        (String::new(), end)
    }

    /// `text` without surrounding white space, and `annotations` moved to match.
    fn trim_annotated(text: &str, mut annotations: Vec<TextAnnotation>) -> (&str, Vec<TextAnnotation>) {
        let leading = (text.len() - text.trim_start().len()) as u32;
        let text = text.trim();
        let len = text.len() as u32;
        for annotation in &mut annotations {
            annotation.start = annotation.start.saturating_sub(leading).min(len);
            annotation.end = annotation.end.saturating_sub(leading).min(len);
        }
        annotations.retain(|annotation| annotation.start < annotation.end);
        (text, annotations)
    }

    /// Read braced content starting after an opening `{` has already been consumed
    /// by the prefix match. The input starts at the first character inside the braces.
    ///
    /// Returns `(content, bytes_consumed_including_closing_brace)`.
    fn read_braced_content(input: &str) -> Option<(String, usize)> {
        let mut depth: u32 = 1;
        let mut content = String::new();
        let mut pos = 0;
        let bytes = input.as_bytes();

        while pos < bytes.len() {
            let ch = input[pos..].chars().next()?;
            let ch_len = ch.len_utf8();
            match ch {
                '\\' => {
                    content.push(ch);
                    let escaped = input[pos + ch_len..].chars().next();
                    if let Some(escaped) = escaped {
                        content.push(escaped);
                        pos += escaped.len_utf8();
                    }
                }
                '{' => {
                    depth += 1;
                    content.push(ch);
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((content, pos + ch_len));
                    }
                    content.push(ch);
                }
                _ => content.push(ch),
            }
            pos += ch_len;
        }
        None
    }

    /// The text of a `\title`, `\author` or `\date` argument, read like a heading.
    ///
    /// Inline commands keep their text, a `\thanks` or `\footnote` note is dropped, `\texorpdfstring`
    /// keeps its plain-text argument, `\and` (or `\And`, `\AND`) separates the authors and a `\\` line
    /// break, with its optional `*` and `[2ex]` length, becomes a space.
    pub(crate) fn metadata_text(raw: &str) -> String {
        const AUTHOR_SEPARATOR: char = '\u{1}';
        let mut source = String::with_capacity(raw.len());
        let mut rest = raw;
        while let Some(pos) = rest.find('\\') {
            source.push_str(&rest[..pos]);
            rest = &rest[pos..];
            let name_len = rest[1..]
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(rest.len() - 1);
            let after = &rest[1 + name_len..];
            match &rest[1..1 + name_len] {
                "and" | "And" | "AND" => {
                    source.push(AUTHOR_SEPARATOR);
                    rest = after.trim_start();
                }
                "thanks" | "footnote" => {
                    let after = after.trim_start();
                    rest = after
                        .strip_prefix('{')
                        .and_then(Self::read_braced_content)
                        .map_or(after, |(_, consumed)| &after[1 + consumed..]);
                }
                "texorpdfstring" => {
                    if let Some((plain, tail)) = Self::read_texorpdfstring(after) {
                        source.push_str(&plain);
                        rest = tail;
                    } else {
                        source.push_str(&rest[..1 + name_len]);
                        rest = after;
                    }
                }
                _ => {
                    // Keep the command, or both characters of an escape such as `\\` or `\&`.
                    let keep = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                    source.push_str(&rest[..keep]);
                    rest = &rest[keep..];
                    // A `\\[2ex]` line break takes an optional `*` and length, which are not text.
                    if source.ends_with("\\\\") {
                        rest = rest.strip_prefix('*').unwrap_or(rest);
                        if let Some(length) = rest.strip_prefix('[')
                            && let Some(end) = length.find(']')
                        {
                            rest = &length[end + 1..];
                        }
                    }
                }
            }
        }
        source.push_str(rest);
        let (text, _) = Self::strip_inline_commands(&source);
        // Separators are judged on the stripped text, so an entry that formats to nothing adds none.
        let mut joined = String::new();
        for entry in text.split(AUTHOR_SEPARATOR) {
            let entry = entry.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
            if entry.is_empty() {
                continue;
            }
            if !joined.is_empty() {
                joined.push_str(if joined.ends_with(',') { " " } else { ", " });
            }
            joined.push_str(&entry);
        }
        joined
    }

    /// The plain-text argument of `\texorpdfstring{typeset}{plain}` and the input after it, given
    /// the input after the command name.
    fn read_texorpdfstring(after: &str) -> Option<(String, &str)> {
        let after = after.trim_start().strip_prefix('{')?;
        let (_, first) = Self::read_braced_content(after)?;
        let after = after[first..].trim_start().strip_prefix('{')?;
        let (plain, second) = Self::read_braced_content(after)?;
        Some((plain, &after[second..]))
    }

    /// The range and argument of each `command{...}` of `content` outside comments and literal
    /// text. A `*` and `[...]` options may stand between the two.
    fn braced_commands(content: &str, command: &str) -> Vec<(Range<usize>, String)> {
        let unclosed = Unclosed::new(content);
        let mut found = Vec::new();
        let mut line_start = 0;
        let mut taken = 0;
        for line in content.split_inclusive('\n') {
            for offset in utilities::find_markers(line, command) {
                let start = line_start + offset;
                if start < taken {
                    continue;
                }
                let after = &content[start + command.len()..];
                let mut rest = after.strip_prefix('*').unwrap_or(after).trim_start();
                while rest.starts_with('[')
                    && let Some(end) = unclosed.bracket_end(rest)
                {
                    rest = rest[end + 1..].trim_start();
                }
                if let Some(inner) = rest.strip_prefix('{')
                    && let Some((argument, consumed)) = unclosed.read(inner)
                {
                    taken = content.len() - inner.len() + consumed;
                    found.push((start..taken, argument));
                }
            }
            line_start += line.len();
        }
        found
    }

    /// `text` with each `\includegraphics` replaced by its placeholder, or removed, and the paths
    /// the commands name.
    fn take_images(text: &str, inject_placeholders: bool) -> (String, Vec<String>) {
        let mut kept = String::with_capacity(text.len());
        let mut paths = Vec::new();
        let mut end = 0;
        for (range, path) in Self::braced_commands(text, "\\includegraphics") {
            let path = path.trim();
            if path.is_empty() {
                continue;
            }
            kept.push_str(&text[end..range.start]);
            if inject_placeholders {
                // A command word just before would take the `[` as the start of its option.
                if kept.ends_with(|c: char| c.is_ascii_alphabetic()) {
                    kept.push(' ');
                }
                kept.push_str(&format!("[image: {path}]"));
            }
            paths.push(path.to_string());
            end = range.end;
        }
        kept.push_str(&text[end..]);
        (kept, paths)
    }

    /// The paths of the images of a line that prints nothing else.
    fn image_line(line: &str) -> Option<Vec<String>> {
        let (rest, paths) = Self::take_images(line, false);
        let prints_nothing = || {
            let (text, _) = Self::strip_inline_commands(&rest);
            text.chars().all(|c| matches!(c, '{' | '}') || c.is_whitespace())
        };
        (!paths.is_empty() && (rest.trim_start().starts_with('%') || prints_nothing())).then_some(paths)
    }

    fn push_link_uris(b: &mut InternalDocumentBuilder, text: &str, annotations: &[TextAnnotation]) {
        for ann in annotations {
            if let AnnotationKind::Link { url, .. } = &ann.kind
                && !url.is_empty()
            {
                let label = text.get(ann.start as usize..ann.end as usize).map(|s| s.to_string());
                b.push_uri(ExtractedUri::hyperlink(url, label));
            }
        }
    }

    /// Push the paragraph of a caption, related to the element it captions.
    fn push_caption(b: &mut InternalDocumentBuilder, caption: &str, target: Option<u32>) -> Option<u32> {
        let (text, annotations) = Self::strip_inline_commands_into(b, caption);
        let (text, annotations) = Self::trim_annotated(&text, annotations);
        if text.is_empty() {
            return None;
        }
        Self::push_link_uris(b, text, &annotations);
        let idx = b.push_paragraph(text, annotations, None, None);
        if let Some(target) = target {
            b.push_relationship(idx, RelationshipTarget::Index(target), RelationshipKind::Caption);
        }
        Some(idx)
    }

    /// Emit a `table` environment: all of its body, with its captions and label on its table.
    fn build_table_environment(
        b: &mut InternalDocumentBuilder,
        content: &str,
        heading_map: &ahash::AHashMap<&'static str, u8>,
        macros: &utilities::DefinedMacros,
        inject_placeholders: bool,
        depth: usize,
    ) {
        let label = Self::extract_label(content);
        let mut body = String::with_capacity(content.len());
        let mut captions = Vec::new();
        let mut end = 0;
        for (range, caption) in Self::braced_commands(content, "\\caption") {
            body.push_str(&content[end..range.start]);
            end = range.end;
            captions.push(caption);
        }
        body.push_str(&content[end..]);

        let emit = |b: &mut InternalDocumentBuilder, part: &str| {
            let lines: Vec<&str> = part.lines().collect();
            Self::build_internal_body(b, &lines, heading_map, macros, inject_placeholders, depth + 1);
        };
        let mut table = None;
        if let Some((env_name, span, inner)) = utilities::captioned_tabular_body(&body) {
            emit(b, &body[..span.start]);
            let cells = utilities::split_table_rows(&inner, macros);
            if !cells.is_empty() {
                let has_header = Self::declares_header(env_name, &inner);
                table = Some(b.push_table_from_cells_with_header(&cells, has_header, None, None, None));
            }
            emit(b, &body[span.end..]);
        } else {
            emit(b, &body);
        }

        let mut anchor = table;
        for caption in &captions {
            let idx = Self::push_caption(b, caption, table);
            anchor = anchor.or(idx);
        }
        if let (Some(idx), Some(label)) = (anchor, label) {
            b.set_anchor(idx, &label);
        }
    }

    /// Emit the images and captions of a `figure` environment, in source order.
    fn build_figure_environment(b: &mut InternalDocumentBuilder, content: &str, inject_placeholders: bool) {
        let images = Self::braced_commands(content, "\\includegraphics");
        let captions = Self::braced_commands(content, "\\caption");
        let mut label = Self::extract_label(content);
        if images.is_empty() {
            b.add_warning(crate::core::diagnostics::warning(
                LATEX_WARNING_SOURCE,
                "A figure environment without \\includegraphics was skipped; \
                 only its captions are in the extracted text",
            ));
        }

        let mut parts: Vec<(usize, bool, &str)> = images
            .iter()
            .map(|(range, path)| (range.start, true, path.trim()))
            .chain(captions.iter().map(|(range, text)| (range.start, false, text.as_str())))
            .filter(|(_, _, value)| !value.is_empty())
            .collect();
        parts.sort_unstable_by_key(|(start, _, _)| *start);
        let has_image = parts.iter().any(|(_, is_image, _)| *is_image);

        // The caption that follows each image, before the next one, names it.
        let mut names = vec![None; parts.len()];
        let mut following = None;
        for (index, (_, is_image, value)) in parts.iter().enumerate().rev() {
            if *is_image {
                names[index] = following
                    .take()
                    .or_else(|| captions.first().map(|(_, text)| text.as_str()));
            } else {
                following = Some(*value);
            }
        }

        let mut image = None;
        let mut waiting = Vec::new();
        for ((_, is_image, value), name) in parts.into_iter().zip(names) {
            if is_image {
                b.push_uri(ExtractedUri::image(value, name.map(Self::metadata_text)));
                if inject_placeholders {
                    let idx = b.push_paragraph(&format!("[image: {value}]"), vec![], None, None);
                    if let Some(label) = label.take() {
                        b.set_anchor(idx, &label);
                    }
                    image = Some(idx);
                    for caption in waiting.drain(..) {
                        Self::push_caption(b, caption, image);
                    }
                }
            } else if inject_placeholders && image.is_none() && has_image {
                waiting.push(value);
            } else {
                let idx = Self::push_caption(b, value, image);
                if image.is_none()
                    && let Some(idx) = idx
                    && let Some(label) = label.take()
                {
                    b.set_anchor(idx, &label);
                }
            }
        }
    }

    /// Extract the text from `\caption{text}`.
    fn extract_caption(content: &str) -> Option<String> {
        let prefix = "\\caption{";
        let start = content.find(prefix)?;
        let after = &content[start + prefix.len()..];
        Self::read_braced_content(after).map(|(text, _)| text)
    }

    /// Build an `InternalDocument` from LaTeX source.
    ///
    /// Captures `\label{}` as anchors, `\ref{}` as CrossReference relationships,
    /// `\cite{}` as CitationReference relationships, and footnotes.
    pub(crate) fn build_internal_document(source: &str, inject_placeholders: bool) -> InternalDocument {
        let mut b = InternalDocumentBuilder::new("latex");
        let lines: Vec<&str> = source.lines().collect();
        let mut in_document = false;
        let is_plain_tex = source.contains("\\bye") && !source.contains("\\begin{document}");
        if is_plain_tex {
            in_document = true;
        }

        let has_chapters = source.contains("\\chapter{") || source.contains("\\chapter*{");
        let heading_map = if has_chapters {
            &*HEADING_LEVELS_WITH_CHAPTERS
        } else {
            &*HEADING_LEVELS_NO_CHAPTERS
        };

        let macros = utilities::defined_macros(source);
        let mut metadata_entries: Vec<(String, String)> = Vec::new();
        for &cmd in &["title", "author", "date"] {
            if let Some(raw) = utilities::extract_braced_raw(source, cmd)
                && let value = Self::metadata_text(&raw)
                && !value.is_empty()
            {
                metadata_entries.push((cmd.to_string(), value));
            }
        }
        if !metadata_entries.is_empty() {
            b.push_metadata_block(&metadata_entries, None);
        }

        let mut i = 0;

        while i < lines.len() {
            let trimmed = lines[i].trim();

            if is_plain_tex && utilities::find_marker(trimmed, "\\bye").is_some() {
                break;
            }
            if !is_plain_tex && let Some(begin) = utilities::find_marker(trimmed, "\\begin{document}") {
                in_document = true;

                // A document opened and closed on one line holds its body between the two.
                let body = utilities::find_marker(trimmed, "\\end{document}")
                    .and_then(|end| trimmed.get(begin + "\\begin{document}".len()..end));
                if let Some(body) = body {
                    Self::build_internal_body(&mut b, &[body], heading_map, &macros, inject_placeholders, 1);
                    break;
                }

                i += 1;
                continue;
            }
            if !is_plain_tex && utilities::find_marker(trimmed, "\\end{document}").is_some() {
                break;
            }
            if !in_document {
                i += 1;
                continue;
            }

            if (trimmed.contains("\\begin{") || trimmed.contains("\\begin {"))
                && let Some(env_name) = extract_env_name(trimmed)
                // Only a literal `\begin{document}` gets this far, and its line is text.
                && env_name != "document"
            {
                match env_name.as_str() {
                    "itemize" | "enumerate" | "description" => {
                        let ordered = env_name == "enumerate";
                        let (env_content, new_i) = collect_environment(&lines, i, &env_name);
                        b.push_list(ordered);
                        Self::build_internal_list_items(&mut b, &env_content, ordered, inject_placeholders, 1);
                        b.end_list();
                        i = new_i;
                        continue;
                    }
                    "tabular" | "longtable" | "tabularx" | "tabulary" => {
                        let (env_content, new_i) = collect_environment(&lines, i, &env_name);
                        let cells = utilities::split_table_rows(&env_content, &macros);
                        if !cells.is_empty() {
                            let caption = Self::extract_caption(&env_content);
                            let label = Self::extract_label(&env_content);
                            let has_header = Self::declares_header(&env_name, &env_content);
                            let idx = b.push_table_from_cells_with_header(&cells, has_header, None, None, None);
                            if let Some(lbl) = label {
                                b.set_anchor(idx, &lbl);
                            }
                            if let Some(cap) = caption {
                                let cap_idx = b.push_paragraph(&cap, vec![], None, None);
                                b.push_relationship(cap_idx, RelationshipTarget::Index(idx), RelationshipKind::Caption);
                            }
                        }
                        i = new_i;
                        continue;
                    }
                    "table" | "table*" => {
                        let (env_content, new_i) = collect_environment(&lines, i, &env_name);
                        Self::build_table_environment(
                            &mut b,
                            &env_content,
                            heading_map,
                            &macros,
                            inject_placeholders,
                            0,
                        );
                        i = new_i;
                        continue;
                    }
                    "figure" => {
                        let (env_content, new_i) = collect_environment(&lines, i, "figure");
                        Self::build_figure_environment(&mut b, &env_content, inject_placeholders);
                        i = new_i;
                        continue;
                    }
                    name if environments::is_math_environment(name) => {
                        let (env_content, new_i) = collect_environment(&lines, i, &env_name);
                        let formula_text = format!("\\begin{{{}}}\n{}\\end{{{}}}", env_name, env_content, env_name);
                        let idx = b.push_formula(&formula_text, None, None);
                        if let Some(lbl) = Self::extract_label(&env_content) {
                            b.set_anchor(idx, &lbl);
                        }
                        i = new_i;
                        continue;
                    }
                    "lstlisting" | "verbatim" | "minted" | "Verbatim" => {
                        let (env_content, new_i) = collect_environment(&lines, i, &env_name);
                        let language = if env_name == "lstlisting" || env_name == "minted" {
                            Self::extract_code_language(trimmed)
                        } else {
                            None
                        };
                        b.push_code(env_content.trim(), language, None, None);
                        i = new_i;
                        continue;
                    }
                    "quote" | "quotation" => {
                        let (env_content, new_i) = collect_environment(&lines, i, &env_name);
                        b.push_quote_start();
                        let inner_lines: Vec<&str> = env_content.lines().collect();
                        Self::build_internal_body(&mut b, &inner_lines, heading_map, &macros, inject_placeholders, 1);
                        b.push_quote_end();
                        i = new_i;
                        continue;
                    }
                    "obeylines" => {
                        let (env_content, new_i) = collect_environment(&lines, i, &env_name);
                        for line in env_content.lines() {
                            let line_trimmed = line.trim();
                            if !line_trimmed.is_empty() {
                                let (text, annotations) = Self::strip_inline_commands_into(&mut b, line_trimmed);
                                if !text.is_empty() {
                                    b.push_paragraph(&text, annotations, None, None);
                                }
                            }
                        }
                        i = new_i;
                        continue;
                    }
                    "center" => {
                        let (env_content, new_i) = collect_environment(&lines, i, "center");
                        let content_trimmed = env_content.trim();
                        if content_trimmed.starts_with("\\rule{") || content_trimmed.starts_with("\\rule ") {
                            b.push_paragraph("---", vec![], None, None);
                        } else {
                            let inner_lines: Vec<&str> = env_content.lines().collect();
                            Self::build_internal_body(
                                &mut b,
                                &inner_lines,
                                heading_map,
                                &macros,
                                inject_placeholders,
                                1,
                            );
                        }
                        i = new_i;
                        continue;
                    }
                    _ => {
                        let (env_content, new_i) = collect_environment(&lines, i, &env_name);
                        let inner_lines: Vec<&str> = env_content.lines().collect();
                        Self::build_internal_body(&mut b, &inner_lines, heading_map, &macros, inject_placeholders, 1);
                        i = new_i;
                        continue;
                    }
                }
            }

            Self::process_content_line(trimmed, &lines, &mut i, &mut b, heading_map, inject_placeholders);

            i += 1;
        }

        let mut doc = b.build();
        let mut warned = false;
        doc.processing_warnings
            .retain(|warning| warning.message != LATEX_NESTING_WARNING || !std::mem::replace(&mut warned, true));
        doc
    }

    /// Process body lines (shared between top-level and recursive calls for environments like quote).
    fn build_internal_body(
        b: &mut InternalDocumentBuilder,
        lines: &[&str],
        heading_map: &ahash::AHashMap<&'static str, u8>,
        macros: &utilities::DefinedMacros,
        inject_placeholders: bool,
        depth: usize,
    ) {
        if depth > MAX_LATEX_NESTING {
            let rest = lines.join("\n");
            if !rest.trim().is_empty() {
                b.push_paragraph(rest.trim(), vec![], None, None);
                Self::warn_nesting(b);
            }
            return;
        }

        let mut i = 0;
        while i < lines.len() {
            let trimmed = lines[i].trim();

            if (trimmed.contains("\\begin{") || trimmed.contains("\\begin {"))
                && let Some(env_name) = extract_env_name(trimmed)
            {
                match env_name.as_str() {
                    "itemize" | "enumerate" | "description" => {
                        let ordered = env_name == "enumerate";
                        let (env_content, new_i) = collect_environment(lines, i, &env_name);
                        b.push_list(ordered);
                        Self::build_internal_list_items(b, &env_content, ordered, inject_placeholders, depth + 1);
                        b.end_list();
                        i = new_i;
                        continue;
                    }
                    "tabular" | "longtable" | "tabularx" | "tabulary" => {
                        let (env_content, new_i) = collect_environment(lines, i, &env_name);
                        let cells = utilities::split_table_rows(&env_content, macros);
                        if !cells.is_empty() {
                            let caption = Self::extract_caption(&env_content);
                            let label = Self::extract_label(&env_content);
                            let has_header = Self::declares_header(&env_name, &env_content);
                            let idx = b.push_table_from_cells_with_header(&cells, has_header, None, None, None);
                            if let Some(lbl) = label {
                                b.set_anchor(idx, &lbl);
                            }
                            if let Some(cap) = caption {
                                let cap_idx = b.push_paragraph(&cap, vec![], None, None);
                                b.push_relationship(cap_idx, RelationshipTarget::Index(idx), RelationshipKind::Caption);
                            }
                        }
                        i = new_i;
                        continue;
                    }
                    "table" | "table*" => {
                        let (env_content, new_i) = collect_environment(lines, i, &env_name);
                        Self::build_table_environment(b, &env_content, heading_map, macros, inject_placeholders, depth);
                        i = new_i;
                        continue;
                    }
                    name if environments::is_math_environment(name) => {
                        let (env_content, new_i) = collect_environment(lines, i, &env_name);
                        let formula_text = format!("\\begin{{{}}}\n{}\\end{{{}}}", env_name, env_content, env_name);
                        b.push_formula(&formula_text, None, None);
                        i = new_i;
                        continue;
                    }
                    "lstlisting" | "verbatim" | "minted" | "Verbatim" => {
                        let (env_content, new_i) = collect_environment(lines, i, &env_name);
                        let language = if env_name == "lstlisting" || env_name == "minted" {
                            Self::extract_code_language(trimmed)
                        } else {
                            None
                        };
                        b.push_code(env_content.trim(), language, None, None);
                        i = new_i;
                        continue;
                    }
                    "quote" | "quotation" => {
                        let (env_content, new_i) = collect_environment(lines, i, &env_name);
                        b.push_quote_start();
                        let inner_lines: Vec<&str> = env_content.lines().collect();
                        Self::build_internal_body(b, &inner_lines, heading_map, macros, inject_placeholders, depth + 1);
                        b.push_quote_end();
                        i = new_i;
                        continue;
                    }
                    "center" => {
                        let (env_content, new_i) = collect_environment(lines, i, "center");
                        let content_trimmed = env_content.trim();
                        if content_trimmed.starts_with("\\rule{") || content_trimmed.starts_with("\\rule ") {
                            b.push_paragraph("---", vec![], None, None);
                        } else {
                            let inner_lines: Vec<&str> = env_content.lines().collect();
                            Self::build_internal_body(
                                b,
                                &inner_lines,
                                heading_map,
                                macros,
                                inject_placeholders,
                                depth + 1,
                            );
                        }
                        i = new_i;
                        continue;
                    }
                    _ => {
                        let (env_content, new_i) = collect_environment(lines, i, &env_name);
                        let inner_lines: Vec<&str> = env_content.lines().collect();
                        Self::build_internal_body(b, &inner_lines, heading_map, macros, inject_placeholders, depth + 1);
                        i = new_i;
                        continue;
                    }
                }
            }

            Self::process_content_line(trimmed, lines, &mut i, b, heading_map, inject_placeholders);

            i += 1;
        }
    }

    /// Unescaped comments suppress their line break; source wrapping alone is not a paragraph boundary. ~keep
    fn join_paragraph_lines(
        first: &str,
        lines: &[&str],
        i: &mut usize,
        heading_map: &ahash::AHashMap<&'static str, u8>,
    ) -> String {
        let mut text = first.to_string();
        let mut comments = utilities::CommentState::default();
        let mut glued = comments.strip_new_comment(&mut text, 0);
        while *i + 1 < lines.len() {
            let next = lines[*i + 1].trim();
            if next.starts_with('%') {
                *i += 1;
                continue;
            }
            // Match the outer document parser's terminators before adding continuation text. ~keep
            if next.is_empty()
                || utilities::find_marker(next, "\\bye").is_some()
                || utilities::find_marker(next, "\\end{document}").is_some()
                || Self::starts_block(next, heading_map)
            {
                break;
            }
            let start = text.len();
            if !glued {
                text.push(' ');
            }
            text.push_str(next);
            glued = comments.strip_new_comment(&mut text, start);
            *i += 1;
        }
        text
    }

    fn starts_block(line: &str, heading_map: &ahash::AHashMap<&'static str, u8>) -> bool {
        if line.starts_with("\\[") || line.starts_with("$$") || Self::is_skip_command(line) {
            return true;
        }
        let Some(after_backslash) = line.strip_prefix('\\') else {
            return false;
        };
        let cmd_end = after_backslash
            .find(|c: char| !c.is_ascii_alphabetic() && c != '*')
            .unwrap_or(after_backslash.len());
        let cmd = after_backslash[..cmd_end].trim_end_matches('*');
        matches!(cmd, "begin" | "end" | "item" | "par")
            || heading_map.contains_key(cmd)
            || (cmd == "includegraphics" && Self::image_line(line).is_some())
    }

    /// Commands that should be silently skipped (no text output).
    const SKIP_COMMANDS: &[&str] = &[
        "maketitle",
        "tableofcontents",
        "listoffigures",
        "listoftables",
        "setcounter",
        "addtocounter",
        "newpage",
        "clearpage",
        "cleardoublepage",
        "pagestyle",
        "thispagestyle",
        "pagenumbering",
        "setlength",
        "addtolength",
        "newcommand",
        "renewcommand",
        "def",
        "let",
        "input",
        "include",
        "bibliography",
        "bibliographystyle",
        "graphicspath",
        "geometry",
        "hypersetup",
        "usepackage",
        "documentclass",
        "doublespacing",
        "singlespacing",
        "onehalfspacing",
        "VerbatimFootnotes",
    ];

    /// If `trimmed` is an `\input{file}` or `\include{file}` command, return the
    /// command name and the referenced file argument.
    ///
    /// Both commands are in [`Self::SKIP_COMMANDS`] because this extractor works
    /// line-by-line over a single file and has no way to resolve or read the
    /// referenced file — so the entire referenced document's content vanishes
    /// with no trace (#171). That is a real, guaranteed loss on every match, not
    /// a heuristic, so it is always worth naming.
    fn extract_input_include_target(trimmed: &str) -> Option<(&'static str, String)> {
        let after_backslash = trimmed.strip_prefix('\\')?;
        // Match the command-name boundary exactly as `is_skip_command` does, so
        // `\inputenc{...}` (a real, unrelated command) is never mistaken for
        // `\input{...}`.
        let cmd_end = after_backslash
            .find(|c: char| !c.is_alphabetic())
            .unwrap_or(after_backslash.len());
        let cmd = match &after_backslash[..cmd_end] {
            "input" => "input",
            "include" => "include",
            _ => return None,
        };
        let after = after_backslash[cmd_end..].trim_start();
        let target = if let Some(braced) = after.strip_prefix('{') {
            braced.split('}').next()?.trim()
        } else {
            after.trim()
        };
        if target.is_empty() {
            return None;
        }
        Some((cmd, target.to_string()))
    }

    /// Check if a line starts with a command that should be silently skipped.
    fn is_skip_command(trimmed: &str) -> bool {
        if !trimmed.starts_with('\\') {
            return false;
        }
        let after = &trimmed[1..];
        let cmd_end = after.find(|c: char| !c.is_alphabetic()).unwrap_or(after.len());
        let cmd = &after[..cmd_end];
        Self::SKIP_COMMANDS.contains(&cmd)
    }

    fn collect_heading_source(
        first_line: &str,
        lines: &[&str],
        start_index: usize,
        command: &str,
    ) -> Option<(String, usize)> {
        let prefix = format!("\\{}", command);
        let command_start = first_line.find(&prefix)?;
        let after_start = command_start + prefix.len();
        let after = &first_line[after_start..];
        let brace_offset = if after.starts_with('[') {
            after.find(']')? + 1
        } else {
            0
        };
        let opening = after_start + brace_offset;
        if first_line.as_bytes().get(opening) != Some(&b'{') {
            return None;
        }

        let mut source = first_line.to_string();
        let mut depth = 0_u32;
        for ch in first_line[opening..].chars() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some((source, start_index));
                    }
                }
                _ => {}
            }
        }

        let following = lines.iter().enumerate().skip(start_index + 1);
        for (line_index, line) in following.take(MAX_HEADING_LINES) {
            let trimmed = line.trim();
            source.push(' ');
            source.push_str(trimmed);
            for ch in trimmed.chars() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return Some((source, line_index));
                        }
                    }
                    _ => {}
                }
            }
        }
        None
    }

    /// Process a single content line (heading, image, math, or paragraph).
    fn process_content_line(
        trimmed: &str,
        lines: &[&str],
        i: &mut usize,
        b: &mut InternalDocumentBuilder,
        heading_map: &ahash::AHashMap<&'static str, u8>,
        inject_placeholders: bool,
    ) {
        if trimmed.is_empty() || trimmed.starts_with('%') {
            return;
        }

        if let Some((cmd, target)) = Self::extract_input_include_target(trimmed) {
            b.add_warning(crate::core::diagnostics::warning(
                LATEX_WARNING_SOURCE,
                format!(
                    "\\{cmd}{{{target}}} references an external file that was not read; \
                     its content is missing from the extracted text"
                ),
            ));
            return;
        }

        if Self::is_skip_command(trimmed) {
            return;
        }

        if let Some(after_backslash) = trimmed.strip_prefix('\\') {
            let cmd_end = after_backslash
                .find(|c: char| c == '{' || c == '[' || c.is_whitespace())
                .unwrap_or(after_backslash.len());
            let cmd_name = &after_backslash[..cmd_end];
            if let Some(&level) = heading_map.get(cmd_name) {
                let rest = &after_backslash[cmd_end..].trim_start();
                if (rest.starts_with('{') || rest.starts_with('['))
                    && let Some((heading_source, end_index)) =
                        Self::collect_heading_source(trimmed, lines, *i, cmd_name)
                {
                    if let Some(title) = extract_heading_title(&heading_source, cmd_name) {
                        let (title, images) = Self::take_images(&title, false);
                        for path in images {
                            b.push_uri(ExtractedUri::image(&path, None));
                        }
                        let (title_text, title_anns) = Self::strip_inline_commands_into(b, &title);
                        let (title_text, title_anns) = Self::trim_annotated(&title_text, title_anns);
                        let idx = b.push_heading(level, title_text, None, None);
                        if !title_anns.is_empty() {
                            for ann in &title_anns {
                                if let AnnotationKind::Link { url, .. } = &ann.kind
                                    && !url.is_empty()
                                {
                                    let label = title_text
                                        .get(ann.start as usize..ann.end as usize)
                                        .map(|s| s.to_string());
                                    b.push_uri(ExtractedUri::hyperlink(url, label));
                                }
                            }
                        }
                        *i = end_index;
                        let mut label = Self::extract_label(&heading_source);
                        // A label on the line under a heading names that heading.
                        if label.is_none()
                            && let Some(next) = lines.get(end_index + 1).map(|line| line.trim())
                            && let Some(key) = next.strip_prefix("\\label{").and_then(|key| key.strip_suffix('}'))
                            && !key.contains('}')
                        {
                            label = Some(key.to_string());
                            *i += 1;
                        }
                        if let Some(lbl) = label {
                            b.set_anchor(idx, &lbl);
                        }
                    }
                    return;
                }
            }
        }

        if let Some(paths) = Self::image_line(trimmed) {
            for path in paths {
                b.push_uri(ExtractedUri::image(&path, None));
                if inject_placeholders {
                    b.push_paragraph(&format!("[image: {}]", path), vec![], None, None);
                }
            }
            return;
        }

        let joined = if trimmed.starts_with("\\[") {
            trimmed.to_string()
        } else {
            Self::join_paragraph_lines(trimmed, lines, i, heading_map)
        };
        let trimmed = joined.as_str();

        if trimmed.starts_with("\\[") {
            let mut math_content = trimmed.to_string();
            if !trimmed.contains("\\]") {
                *i += 1;
                while *i < lines.len() {
                    math_content.push('\n');
                    math_content.push_str(lines[*i]);
                    if lines[*i].trim().contains("\\]") {
                        break;
                    }
                    *i += 1;
                }
            }
            let formula = math_content.trim_start_matches("\\[").trim_end_matches("\\]").trim();
            if !formula.is_empty() {
                let idx = b.push_formula(formula, None, None);
                Self::extract_refs(&math_content, idx, b);
            }
            return;
        }

        let unclosed = Unclosed::new(trimmed);
        let mut line_text = String::with_capacity(trimmed.len());
        let mut rest = trimmed;
        // Pushed after the line's paragraph: renderers attach a `FootnoteRef` to the block it
        // follows, so a reference pushed first showed up on the previous paragraph.
        let mut notes: Vec<(String, String, String)> = Vec::new();
        while let Some(fn_start) = rest.find("\\footnote{") {
            let after = &rest[fn_start + "\\footnote{".len()..];
            let Some((fn_text, consumed)) = unclosed.read(after) else {
                break;
            };
            line_text.push_str(&rest[..fn_start]);
            rest = &after[consumed..];
            let fn_stripped = utilities::clean_text(&fn_text);
            if !fn_stripped.is_empty() {
                let fn_key = format!("fn:{}", fn_stripped.chars().take(20).collect::<String>());
                notes.push((fn_stripped, fn_key, fn_text));
            }
        }
        line_text.push_str(rest);

        let (line_text, images) = Self::take_images(&line_text, inject_placeholders);
        for path in images {
            b.push_uri(ExtractedUri::image(&path, None));
        }
        let line_text = line_text.trim();
        // A line of bare group braces prints nothing.
        if !line_text.chars().all(|c| matches!(c, '{' | '}') || c.is_whitespace()) {
            let (text, annotations) = Self::strip_inline_commands_into(b, line_text);
            let (text, annotations) = Self::trim_annotated(&text, annotations);
            if !text.is_empty() {
                for ann in &annotations {
                    if let AnnotationKind::Link { url, .. } = &ann.kind
                        && !url.is_empty()
                    {
                        let label = text.get(ann.start as usize..ann.end as usize).map(|s| s.to_string());
                        b.push_uri(ExtractedUri::hyperlink(url, label));
                    }
                }
                let idx = b.push_paragraph(text, annotations, None, None);
                if let Some(lbl) = Self::extract_label(line_text) {
                    b.set_anchor(idx, &lbl);
                }
                Self::extract_refs(line_text, idx, b);
            }
        }

        // A reference inside a footnote belongs to the footnote, also on a line that holds
        // nothing but the footnote and so pushes no paragraph. ~keep
        for (note, key, source) in &notes {
            b.push_footnote_ref(note, key, None);
            let idx = b.push_footnote_definition(note, key, None);
            Self::extract_refs(source, idx, b);
        }
    }

    /// Extract `\label{key}` from text.
    fn extract_label(text: &str) -> Option<String> {
        let prefix = "\\label{";
        let start = text.find(prefix)?;
        let after = &text[start + prefix.len()..];
        Self::read_braced_content(after).map(|(content, _)| content)
    }

    /// Emit a relationship from the element at `source_idx` for every `\ref{key}` and
    /// `\cite{key}` in its source text, as the RST and Org extractors attach theirs. ~keep
    fn extract_refs(text: &str, source_idx: u32, b: &mut InternalDocumentBuilder) {
        for (prefix, kind) in [
            ("\\ref{", RelationshipKind::CrossReference),
            ("\\cite{", RelationshipKind::CitationReference),
        ] {
            let mut search_from = 0;
            while let Some(pos) = text[search_from..].find(prefix) {
                let abs_pos = search_from + pos;
                let after = &text[abs_pos + prefix.len()..];
                if let Some((key, consumed)) = Self::read_braced_content(after) {
                    for k in key.split(',').map(str::trim).filter(|k| !k.is_empty()) {
                        b.push_relationship(source_idx, RelationshipTarget::Key(k.to_string()), kind);
                    }
                    search_from = abs_pos + prefix.len() + consumed;
                } else {
                    break;
                }
            }
        }
    }

    /// Build list items for InternalDocument.
    fn build_internal_list_items(
        b: &mut InternalDocumentBuilder,
        content: &str,
        ordered: bool,
        inject_placeholders: bool,
        depth: usize,
    ) {
        if depth > MAX_LATEX_NESTING {
            if !content.trim().is_empty() {
                b.push_list_item(content.trim(), ordered, vec![], None, None);
                Self::warn_nesting(b);
            }
            return;
        }

        let all_lines: Vec<&str> = content.lines().collect();
        let mut i = 0;

        while i < all_lines.len() {
            let trimmed = all_lines[i].trim();

            if (trimmed.contains("\\begin{itemize}")
                || trimmed.contains("\\begin{enumerate}")
                || trimmed.contains("\\begin{description}"))
                && let Some(env_name) = extract_env_name(trimmed)
            {
                let nested_ordered = env_name == "enumerate";
                let (env_content, new_i) = collect_environment(&all_lines, i, &env_name);
                b.push_list(nested_ordered);
                Self::build_internal_list_items(b, &env_content, nested_ordered, inject_placeholders, depth + 1);
                b.end_list();
                i = new_i;
                continue;
            }

            if trimmed.starts_with("\\item") {
                let after = trimmed.strip_prefix("\\item").unwrap_or("").trim();

                let mut item_parts = Vec::new();
                let first_part = if after.starts_with('[') {
                    if let Some(bracket_end) = after.find(']') {
                        let label = &after[1..bracket_end];
                        let rest = after[bracket_end + 1..].trim();
                        if rest.is_empty() {
                            format!("{}:", label)
                        } else {
                            format!("{}: {}", label, rest)
                        }
                    } else {
                        after.to_string()
                    }
                } else {
                    after.to_string()
                };

                if !first_part.is_empty() {
                    item_parts.push(first_part);
                }

                i += 1;
                while i < all_lines.len() {
                    let next = all_lines[i].trim();
                    if next.is_empty()
                        || next.starts_with("\\item")
                        || next.starts_with("\\begin{")
                        || next.starts_with("\\end{")
                        || next.starts_with("\\setcounter")
                    {
                        break;
                    }
                    item_parts.push(next.to_string());
                    i += 1;
                }

                let text = item_parts.join(" ");
                if !text.is_empty() {
                    let (text, images) = Self::take_images(&text, inject_placeholders);
                    for path in images {
                        b.push_uri(ExtractedUri::image(&path, None));
                    }
                    let (stripped, annotations) = Self::strip_inline_commands_into(b, &text);
                    let (stripped, annotations) = Self::trim_annotated(&stripped, annotations);
                    if !stripped.is_empty() {
                        b.push_list_item(stripped, ordered, annotations, None, None);
                    }
                }
                continue;
            }

            i += 1;
        }
    }

    /// Whether a table may have a header row. Only `longtable` has markup for one, so any other
    /// environment keeps the default.
    fn declares_header(env_name: &str, content: &str) -> bool {
        env_name != "longtable" || content.contains("\\endhead") || content.contains("\\endfirsthead")
    }

    /// Extract language from code environment options.
    fn extract_code_language(begin_line: &str) -> Option<&str> {
        if let Some(lang_pos) = begin_line.find("language=") {
            let after = &begin_line[lang_pos + 9..];
            let end = after.find([',', ']', '}']).unwrap_or(after.len());
            let lang = after[..end].trim();
            if !lang.is_empty() {
                return Some(lang);
            }
        }
        if begin_line.contains("minted")
            && let Some(brace_start) = begin_line.rfind('{')
        {
            let after = &begin_line[brace_start + 1..];
            if let Some(brace_end) = after.find('}') {
                let lang = after[..brace_end].trim();
                if !lang.is_empty() && lang != "minted" {
                    return Some(lang);
                }
            }
        }
        None
    }
}

impl Default for LatexExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for LatexExtractor {
    fn name(&self) -> &str {
        "latex-extractor"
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
impl InternalDocumentExtractor for LatexExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        tracing::debug!(format = "latex", size_bytes = content.len(), "extraction starting");
        let mut budget = SecurityBudget::from_config(config);
        budget.account_text(content.len())?;
        let inject_placeholders = config
            .images
            .as_ref()
            .map(|img| img.inject_placeholders)
            .unwrap_or(true);
        let latex_str = String::from_utf8_lossy(content).into_owned();
        let metadata = metadata::extract_metadata(&latex_str);
        let mut doc = Self::build_internal_document(&latex_str, inject_placeholders);
        doc.mime_type = mime_type.to_string();
        doc.metadata = metadata;
        tracing::debug!(
            element_count = doc.elements.len(),
            format = "latex",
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
        &["application/x-latex"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_title_extraction() {
        let latex = r#"\title{Hello World}"#;
        let (_, metadata, _) = LatexExtractor::extract_from_latex(latex);
        assert_eq!(metadata.title.as_deref(), Some("Hello World"));
    }

    #[test]
    fn should_keep_the_body_of_a_document_written_on_one_line() {
        let document =
            LatexExtractor::build_internal_document(r#"\begin{document}\section{Introduction}\end{document}"#, false);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["Introduction"]);
    }

    #[test]
    fn should_report_no_header_row_for_a_longtable_without_a_head() {
        let latex = "\\begin{document}\n\
            \\begin{longtable}{l}\na \\\\\n\\endhead\nb \\\\\n\\end{longtable}\n\
            \\begin{longtable}{l}\nc \\\\\nd \\\\\n\\end{longtable}\n\
            \\begin{tabular}{l}\ne \\\\\n\\end{tabular}\n\
            \\end{document}";

        let document = LatexExtractor::build_internal_document(latex, false);
        let headers: Vec<bool> = document.tables.iter().map(|table| table.has_header).collect();

        assert_eq!(headers, [true, false, true]);
    }

    #[test]
    fn should_keep_empty_cells_in_their_columns() {
        let content = "item & jan & feb \\\\\nrent &  & 100 \\\\\nfood & 20 & \\\\\n & & \\\\\n";

        assert_eq!(
            utilities::split_table_rows(content, &Default::default()),
            vec![
                vec!["item", "jan", "feb"],
                vec!["rent", "", "100"],
                vec!["food", "20", ""],
            ]
        );
    }

    #[test]
    fn should_keep_escaped_ampersands_in_their_cell() {
        let content = "Johnson \\& Johnson & Research\\& \\\\\n\\& first & last \\\\\n";

        assert_eq!(
            utilities::split_table_rows(content, &Default::default()),
            vec![vec!["Johnson & Johnson", "Research&"], vec!["& first", "last"]]
        );
    }

    #[test]
    fn test_author_extraction() {
        let latex = r#"\author{John Doe}"#;
        let (_, metadata, _) = LatexExtractor::extract_from_latex(latex);
        assert!(metadata.created_by.is_some());
    }

    #[test]
    fn test_section_extraction() {
        let latex = r#"\begin{document}\section{Introduction}\end{document}"#;
        let (content, _, _) = LatexExtractor::extract_from_latex(latex);
        assert!(content.contains("Introduction"));
    }

    #[test]
    fn should_attach_references_to_the_paragraph_that_cites_them() {
        let latex = "\\begin{document}\nFirst paragraph.\n\nSee Section~\\ref{sec:a} and \\cite{knuth, lamport}.\n\\end{document}";
        let document = LatexExtractor::build_internal_document(latex, false);
        let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(
            texts,
            ["First paragraph.", "See Section\u{a0}sec:a and knuth, lamport."]
        );
        let relationships: Vec<(u32, RelationshipKind)> = document
            .relationships
            .iter()
            .map(|relationship| (relationship.source, relationship.kind))
            .collect();
        assert_eq!(
            relationships,
            [
                (1, RelationshipKind::CrossReference),
                (1, RelationshipKind::CitationReference),
                (1, RelationshipKind::CitationReference),
            ]
        );
    }

    #[test]
    fn should_attach_the_references_in_a_footnote_to_the_footnote() {
        use crate::types::internal::ElementKind;

        let latex = "\\begin{document}\nSee \\ref{sec:a}.\\footnote{Compare \\cite{knuth}.}\n\n\
                     \\footnote{As in \\ref{sec:b} and \\cite{lamport}.}\n\\end{document}";
        let document = LatexExtractor::build_internal_document(latex, false);
        let references: Vec<(ElementKind, &str, RelationshipKind, &str)> = document
            .relationships
            .iter()
            .filter(|relationship| {
                matches!(
                    relationship.kind,
                    RelationshipKind::CrossReference | RelationshipKind::CitationReference
                )
            })
            .map(|relationship| {
                let RelationshipTarget::Key(key) = &relationship.target else {
                    panic!("unresolved reference expected, got {relationship:?}");
                };
                let source = &document.elements[relationship.source as usize];
                let first_word = source.text.split_whitespace().next().unwrap_or_default();
                (source.kind, first_word, relationship.kind, key.as_str())
            })
            .collect();
        assert_eq!(
            references,
            [
                (ElementKind::Paragraph, "See", RelationshipKind::CrossReference, "sec:a"),
                (
                    ElementKind::FootnoteDefinition,
                    "Compare",
                    RelationshipKind::CitationReference,
                    "knuth"
                ),
                (
                    ElementKind::FootnoteDefinition,
                    "As",
                    RelationshipKind::CrossReference,
                    "sec:b"
                ),
                (
                    ElementKind::FootnoteDefinition,
                    "As",
                    RelationshipKind::CitationReference,
                    "lamport"
                ),
            ]
        );
    }

    #[test]
    fn should_preserve_multiline_section_title_and_label() {
        let latex = r#"\begin{document}
\section{Cache Layer 4.2 Release
Notes}\label{cache-layer-4.2-release-notes}
Body text.
\end{document}"#;
        let document = LatexExtractor::build_internal_document(latex, false);

        assert_eq!(document.elements.len(), 2);
        assert_eq!(
            document.elements[0].kind,
            crate::types::internal::ElementKind::Heading { level: 1 }
        );
        assert_eq!(document.elements[0].text, "Cache Layer 4.2 Release Notes");
        assert_eq!(
            document.elements[0].anchor.as_deref(),
            Some("cache-layer-4.2-release-notes")
        );
        assert_eq!(
            document.elements[1].kind,
            crate::types::internal::ElementKind::Paragraph
        );
        assert_eq!(document.elements[1].text, "Body text.");
    }

    #[test]
    fn test_strip_inline_bold() {
        let (text, anns) = LatexExtractor::strip_inline_commands("hello \\textbf{world} end");
        assert_eq!(text, "hello world end");
        assert_eq!(anns.len(), 1);
        assert!(matches!(anns[0].kind, AnnotationKind::Bold));
        assert_eq!(&text[anns[0].start as usize..anns[0].end as usize], "world");
    }

    #[test]
    fn test_strip_inline_italic_variants() {
        let (text, anns) = LatexExtractor::strip_inline_commands("\\emph{a} and \\textit{b}");
        assert_eq!(text, "a and b");
        assert_eq!(anns.len(), 2);
        assert!(anns.iter().all(|a| matches!(a.kind, AnnotationKind::Italic)));
    }

    #[test]
    fn test_strip_inline_underline_code() {
        let (text, anns) = LatexExtractor::strip_inline_commands("\\underline{u} \\texttt{c}");
        assert_eq!(text, "u c");
        assert!(anns.iter().any(|a| matches!(a.kind, AnnotationKind::Underline)));
        assert!(anns.iter().any(|a| matches!(a.kind, AnnotationKind::Code)));
    }

    #[test]
    fn test_strip_inline_nested() {
        let (text, anns) = LatexExtractor::strip_inline_commands("\\textbf{\\emph{nested}}");
        assert_eq!(text, "nested");
        assert_eq!(anns.len(), 2);
        assert!(anns.iter().any(|a| matches!(a.kind, AnnotationKind::Bold)));
        assert!(anns.iter().any(|a| matches!(a.kind, AnnotationKind::Italic)));
    }

    #[test]
    fn test_strip_inline_href() {
        let (text, anns) = LatexExtractor::strip_inline_commands("see \\href{https://example.com}{link text} here");
        assert_eq!(text, "see link text here");
        assert_eq!(anns.len(), 1);
        match &anns[0].kind {
            AnnotationKind::Link { url, .. } => assert_eq!(url, "https://example.com"),
            _ => panic!("expected Link annotation"),
        }
        assert_eq!(&text[anns[0].start as usize..anns[0].end as usize], "link text");
    }

    #[test]
    fn test_strip_no_commands() {
        let (text, anns) = LatexExtractor::strip_inline_commands("plain text only");
        assert_eq!(text, "plain text only");
        assert!(anns.is_empty());
    }

    #[test]
    fn test_extract_includegraphics_path() {
        let paths = |line: &str| LatexExtractor::take_images(line, false).1;
        assert_eq!(paths("\\includegraphics[width=5cm]{img/photo.png}"), ["img/photo.png"]);
        assert_eq!(paths("\\includegraphics{simple.jpg}"), ["simple.jpg"]);
        assert!(paths("no graphics here").is_empty());
    }

    #[test]
    fn test_extract_caption() {
        assert_eq!(
            LatexExtractor::extract_caption("\\caption{A nice figure}"),
            Some("A nice figure".to_string())
        );
        assert_eq!(LatexExtractor::extract_caption("no caption"), None);
    }

    #[test]
    fn test_read_braced_content_nested() {
        let (content, consumed) = LatexExtractor::read_braced_content("outer {inner} end}rest").unwrap();
        assert_eq!(content, "outer {inner} end");
        assert_eq!(&"outer {inner} end}rest"[consumed..], "rest");
    }

    #[test]
    fn test_latex_inject_placeholders_true() {
        let latex = r#"\documentclass{article}
\begin{document}
\begin{figure}
\includegraphics{photo.png}
\caption{A photo}
\end{figure}
\end{document}"#;
        let doc = LatexExtractor::build_internal_document(latex, true);
        let has_image = doc.elements.iter().any(|e| e.text.contains("[image:"));
        assert!(has_image, "expected image placeholder with inject_placeholders=true");
    }

    #[test]
    fn test_latex_inject_placeholders_false() {
        let latex = r#"\documentclass{article}
\begin{document}
\begin{figure}
\includegraphics{photo.png}
\caption{A photo}
\end{figure}
\end{document}"#;
        let doc = LatexExtractor::build_internal_document(latex, false);
        let has_image = doc.elements.iter().any(|e| e.text.contains("[image:"));
        assert!(
            !has_image,
            "expected no image placeholder with inject_placeholders=false"
        );
    }

    fn latex_warnings(doc: &InternalDocument) -> Vec<String> {
        doc.processing_warnings
            .iter()
            .filter(|w| w.source == LATEX_WARNING_SOURCE)
            .map(|w| w.message.to_string())
            .collect()
    }

    /// #171: `\input`/`\include` are silently skipped because this extractor
    /// only ever sees a single in-memory file; the referenced file's content
    /// never appears anywhere in the output.
    #[test]
    fn should_warn_when_latex_input_command_is_skipped() {
        let latex = r#"\documentclass{article}
\begin{document}
\input{chapter1}
\end{document}"#;
        let doc = LatexExtractor::build_internal_document(latex, true);

        let warnings = latex_warnings(&doc);
        assert_eq!(
            warnings.len(),
            1,
            "expected exactly one latex warning, got {warnings:?}"
        );
        assert!(
            warnings[0].contains("\\input{chapter1}") && warnings[0].contains("was not read"),
            "warning must name the skipped \\input target, got {warnings:?}"
        );
    }

    #[test]
    fn should_warn_when_latex_include_command_is_skipped() {
        let latex = r#"\documentclass{article}
\begin{document}
\include{appendix}
\end{document}"#;
        let doc = LatexExtractor::build_internal_document(latex, true);

        let warnings = latex_warnings(&doc);
        assert_eq!(
            warnings.len(),
            1,
            "expected exactly one latex warning, got {warnings:?}"
        );
        assert!(
            warnings[0].contains("\\include{appendix}"),
            "warning must name the skipped \\include target, got {warnings:?}"
        );
    }

    /// A document with no `\input`/`\include` must not warn.
    #[test]
    fn should_not_warn_for_latex_document_without_input_or_include() {
        let latex = r#"\documentclass{article}
\begin{document}
\section{Introduction}
Plain body text.
\end{document}"#;
        let doc = LatexExtractor::build_internal_document(latex, true);

        assert!(
            latex_warnings(&doc).is_empty(),
            "a document without \\input/\\include must not warn, got {:?}",
            latex_warnings(&doc)
        );
    }

    /// #171: a `figure` environment with no `\includegraphics` (a caption-only
    /// figure, a `\resizebox`'d graphic, a sub-figure wrapper, ...) previously
    /// vanished with no trace — the arm's only other output path is the image
    /// placeholder.
    #[test]
    fn should_warn_when_latex_figure_without_includegraphics_is_skipped() {
        let latex = r#"\documentclass{article}
\begin{document}
\begin{figure}
\caption{A figure with no graphic}
\end{figure}
\end{document}"#;
        let doc = LatexExtractor::build_internal_document(latex, true);

        let warnings = latex_warnings(&doc);
        assert_eq!(
            warnings.len(),
            1,
            "expected exactly one latex warning, got {warnings:?}"
        );
        assert!(
            warnings[0].contains("figure environment without \\includegraphics"),
            "warning must describe the skipped figure, got {warnings:?}"
        );
    }

    /// A figure that does contain `\includegraphics` must not warn.
    #[test]
    fn should_not_warn_for_latex_figure_with_includegraphics() {
        let latex = r#"\documentclass{article}
\begin{document}
\begin{figure}
\includegraphics{photo.png}
\caption{A photo}
\end{figure}
\end{document}"#;
        let doc = LatexExtractor::build_internal_document(latex, true);

        assert!(
            latex_warnings(&doc).is_empty(),
            "a figure with \\includegraphics must not warn, got {:?}",
            latex_warnings(&doc)
        );
    }

    #[test]
    fn should_join_wrapped_source_lines_into_one_paragraph() {
        let latex = "\\begin{document}\nThis sentence is wrapped\nacross two source lines.\n\nSecond paragraph\nalso wrapped.\n\\section{Next}\nBody\n\\begin{itemize}\n\\item one\n\\end{itemize}\nAfter list\n\\end{document}";
        let document = LatexExtractor::build_internal_document(latex, false);
        let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();

        assert_eq!(
            texts,
            [
                "This sentence is wrapped across two source lines.",
                "Second paragraph also wrapped.",
                "Next",
                "Body",
                "",
                "one",
                "",
                "After list"
            ]
        );
    }

    #[test]
    fn should_read_a_footnote_that_spans_two_source_lines() {
        let latex = "\\begin{document}\nStart\\footnote{split\nacross lines} end.\n\\end{document}";
        let document = LatexExtractor::build_internal_document(latex, false);
        let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();

        assert_eq!(texts[0], "Start end.");
        assert!(texts.contains(&"split across lines"), "got: {texts:?}");
    }

    #[test]
    fn should_follow_latex_comments_and_ties_when_joining_lines() {
        let latex = "\\begin{document}\nDr.~Smith keeps % a comment\ngoing on%\nand glued.\n% a full comment line\nSee \\url{https://example.com/a%20b} here.\n\\end{document}";
        let document = LatexExtractor::build_internal_document(latex, false);

        assert_eq!(
            document.elements[0].text,
            "Dr.\u{a0}Smith keeps going onand glued. See https://example.com/a%20b here."
        );
    }

    #[test]
    fn should_keep_verb_contents_literal_when_joining_lines() {
        let latex = "\\begin{document}\nBody \\verb|a%b~c| tail\nnext line.\n\\end{document}";
        let document = LatexExtractor::build_internal_document(latex, false);
        let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();

        assert_eq!(texts, ["Body a%b~c tail next line."]);
    }

    #[test]
    fn should_stop_a_paragraph_at_the_end_of_the_document() {
        let plain = "Body\n\\bye\nIgnored after document end";
        let document = LatexExtractor::build_internal_document(plain, false);
        let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["Body"]);

        let latex = "\\begin{document}\nBody\nLast words. \\end{document}\nIgnored";
        let document = LatexExtractor::build_internal_document(latex, false);
        let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["Body"]);
    }

    #[test]
    fn should_preserve_comment_context_across_wrapped_url_arguments() {
        let lines = [
            r"See \url{https://example.com/first",
            r"next%20piece} and \verb|a%b~c| end% discarded",
            "glued.",
        ];
        let mut index = 0;
        let joined = LatexExtractor::join_paragraph_lines(lines[0], &lines, &mut index, &ahash::AHashMap::default());
        assert_eq!(index, 2);
        assert_eq!(
            joined,
            r"See \url{https://example.com/first next%20piece} and \verb|a%b~c| endglued."
        );
    }

    #[test]
    fn should_print_accent_and_letter_commands_as_their_characters() {
        let latex = r#"\begin{document}
Schr\"odinger, \'Ecole, na\"{\i}ve, \c{c}a, Gro\ss e, Garc\'\i a, Erd\H{o}s, Dvo\v{r}\'ak, \L{}\'od\'z, \c c.

Schr{\"o}dinger and {\o}ster, \~n\^o\=a\.z\u{g}\k{a}\r{u}, Mr.\ Smith.
\end{document}"#;
        let document = LatexExtractor::build_internal_document(latex, false);
        let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Schrödinger, École, naïve, ça, Große, García, Erdős, Dvořák, Łódź, ç.",
                "Schrödinger and øster, ñôāżğąů, Mr. Smith."
            ]
        );
    }

    #[test]
    fn should_print_accents_in_headings_and_list_items() {
        let latex = "\\begin{document}\n\\section{\\\"Uber M\\\"unchen}\n\\begin{itemize}\n\\item Caf\\'e \\`a la cr\\`eme\n\\end{itemize}\n\\end{document}";
        let (content, _, _) = LatexExtractor::extract_from_latex(latex);
        assert!(content.contains("Über München"), "{content:?}");
        assert!(content.contains("Café à la crème"), "{content:?}");
    }

    #[test]
    fn should_leave_math_verbatim_and_other_commands_to_the_command_parser() {
        assert_eq!(
            utilities::resolve_text_symbols(r#"$\"o$ \verb|\"o| a\\b \$5 \'{ab} \'{} \textbf{x} {grouped}"#),
            r#"$\"o$ \verb|\"o| a\\b \$5 \'{ab} \'{} \textbf{x} {grouped}"#
        );
    }

    #[test]
    fn should_read_repeated_unclosed_accent_groups_in_linear_time() {
        // Looking for a closing brace through the rest of the text per occurrence would take
        // millions of steps ~keep
        for unit in ["{\\'{", "\\\"{", "{\\o", "\\c "] {
            let text = unit.repeat(20_000);
            assert!(!utilities::resolve_text_symbols(&text).is_empty());
        }
    }

    #[test]
    fn should_preserve_text_symbols_inside_math_delimiters() {
        for input in [
            r#"$$\"o$$"#,
            r#"$x + \$ + \"o$"#,
            r#"$$x + \$ + \"o$$"#,
            r#"\[\"o + \o\]"#,
            r#"\(\~x + \o\)"#,
            r#"$\text{caf\'e}$"#,
        ] {
            assert_eq!(utilities::resolve_text_symbols(input), input);
        }
    }

    #[test]
    fn should_keep_commands_inside_bracketed_math() {
        for math in [
            r"\(a \le b\)",
            r"\(\frac{1}{2} + x_{\text{max}}\)",
            r"\[a \le b\]",
            r"\[\]",
        ] {
            let (text, annotations) = LatexExtractor::strip_inline_commands(&format!(r"if {math} then \textbf{{x}}"));
            assert_eq!(text, format!("if {math} then x"));
            assert_eq!(
                annotations.len(),
                1,
                "only the bold text after the math is markup: {math}"
            );
        }
    }

    #[test]
    fn should_keep_math_commands_in_headings_paragraphs_and_lists() {
        let source = r"\begin{document}
\section{When \(a \le b\)}
Also \[ p \to q \] holds.
\begin{itemize}
\item \(k \geq 0\)
\end{itemize}
\end{document}";

        let texts = element_texts(source, false);

        for math in [r"When \(a \le b\)", r"Also \[ p \to q \] holds", r"\(k \geq 0\)"] {
            assert!(
                texts.iter().any(|text| text.contains(math)),
                "{math} is missing from {texts:?}"
            );
        }
    }

    #[test]
    fn should_still_read_text_markup_around_bracketed_math() {
        for (source, expected) in [
            (r"Open \(a and \emph{more} caf\'e", r"Open \(a and more caf\’e"),
            (r"\] \emph{after} \)", r"\] after \)"),
            (r"\(a\) \emph{b} \(c", r"\(a\) b \(c"),
            (r"Mean\\(SD) \emph{x} \(n \le 2\)", "Mean\n(SD) x \\(n \\le 2\\)"),
            (r"$$ a $$ where \emph{u} $$ b $$", r"$$ a $$ where u $$ b $$"),
        ] {
            assert_eq!(LatexExtractor::strip_inline_commands(source).0, expected, "{source}");
        }
    }

    #[test]
    fn should_not_pair_math_delimiters_in_literal_arguments() {
        for (open, close) in [
            (r"\lstinline|\(|", r"\lstinline|\)|"),
            (r"\lstinline{\(}", r"\lstinline{\)}"),
            (r"\path|\[|", r"\path|\]|"),
        ] {
            let source = format!(r"Use {open} then \textbf{{bold}} then {close} and \(a \le b\).");
            let (text, annotations) = LatexExtractor::strip_inline_commands(&source);
            assert!(text.contains(" then bold then "), "{source}: {text}");
            assert!(text.ends_with(r" and \(a \le b\)."), "{source}: {text}");
            assert_eq!(annotations.len(), 1, "{source}");
        }
    }

    #[test]
    fn should_preserve_link_targets_while_decoding_visible_accents() {
        for (body, expected_text) in [
            (r#"\href{https://example.org/\~user}{Caf\'e}"#, "Café"),
            (
                r#"\url{https://example.org/\~user} Caf\'e"#,
                "https://example.org/~user Café",
            ),
        ] {
            let input = format!("\\begin{{document}}\n{body}\n\\end{{document}}");
            let document = LatexExtractor::build_internal_document(&input, false);
            assert_eq!(document.uris.len(), 1);
            assert_eq!(document.uris[0].url, r"https://example.org/\~user");
            assert_eq!(document.elements.len(), 1);
            assert_eq!(document.elements[0].text, expected_text);
        }
    }

    #[test]
    fn should_keep_required_command_braces_around_a_single_accent() {
        for (body, expected) in [
            (r#"\textbf{\'e}"#, AnnotationKind::Bold),
            (
                r#"\href{https://example.org}{\'e}"#,
                AnnotationKind::Link {
                    url: "https://example.org".to_string(),
                    title: None,
                },
            ),
        ] {
            let input = format!("\\begin{{document}}\n{body}\n\\end{{document}}");
            let document = LatexExtractor::build_internal_document(&input, false);
            assert_eq!(document.elements.len(), 1);
            assert_eq!(document.elements[0].text, "é");
            let annotations = &document.elements[0].annotations;
            assert_eq!(annotations.len(), 1);
            assert_eq!(annotations[0].kind, expected);
            assert_eq!((annotations[0].start, annotations[0].end), (0, 2));
        }
    }

    #[test]
    fn should_keep_references_on_a_standalone_footnote_definition() {
        let latex = concat!(
            "\\begin{document}\n",
            "\\section{Target}\\label{sec:a}\n",
            "\\footnote{See \\ref{sec:a} and \\cite{inside}.}\n",
            "\\end{document}",
        );
        let document = LatexExtractor::build_internal_document(latex, false);
        let kinds: Vec<_> = document.elements.iter().map(|element| element.kind).collect();
        assert_eq!(
            kinds,
            [
                crate::types::internal::ElementKind::Heading { level: 1 },
                crate::types::internal::ElementKind::FootnoteRef,
                crate::types::internal::ElementKind::FootnoteDefinition,
            ]
        );
        let references: Vec<_> = document
            .relationships
            .iter()
            .map(|relationship| (relationship.source, relationship.target.clone(), relationship.kind))
            .collect();
        assert_eq!(
            references,
            [
                (
                    1,
                    RelationshipTarget::Key(document.elements[2].anchor.clone().unwrap()),
                    RelationshipKind::FootnoteReference
                ),
                (
                    2,
                    RelationshipTarget::Key("sec:a".into()),
                    RelationshipKind::CrossReference
                ),
                (
                    2,
                    RelationshipTarget::Key("inside".into()),
                    RelationshipKind::CitationReference
                ),
            ]
        );
    }

    #[test]
    fn should_keep_paragraph_and_footnote_reference_owners_separate() {
        let latex = concat!(
            "\\begin{document}\n",
            "\\section{Target}\\label{sec:a}\n",
            "Host \\ref{sec:a}\\footnote{See \\ref{sec:a} and \\cite{inside}.}.\n",
            "\\end{document}",
        );
        let document = LatexExtractor::build_internal_document(latex, false);
        assert_eq!(document.elements.len(), 4);
        assert_eq!(document.elements[1].text, "Host sec:a.");
        assert_eq!(
            document.elements[3].kind,
            crate::types::internal::ElementKind::FootnoteDefinition
        );
        let references: Vec<_> = document
            .relationships
            .iter()
            .map(|relationship| (relationship.source, relationship.target.clone(), relationship.kind))
            .collect();
        assert_eq!(
            references,
            [
                (
                    1,
                    RelationshipTarget::Key("sec:a".into()),
                    RelationshipKind::CrossReference
                ),
                (
                    2,
                    RelationshipTarget::Key(document.elements[3].anchor.clone().unwrap()),
                    RelationshipKind::FootnoteReference
                ),
                (
                    3,
                    RelationshipTarget::Key("sec:a".into()),
                    RelationshipKind::CrossReference
                ),
                (
                    3,
                    RelationshipTarget::Key("inside".into()),
                    RelationshipKind::CitationReference
                ),
            ]
        );
    }

    fn parse_on_a_small_stack(source: String) -> InternalDocument {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || LatexExtractor::build_internal_document(&source, false))
            .expect("thread must start")
            .join()
            .expect("parsing must not overflow the stack")
    }

    fn assert_kept_with_one_warning(source: String) {
        let doc = parse_on_a_small_stack(source);

        assert!(
            doc.elements.iter().any(|element| element.text.contains("INNERMOST")),
            "the innermost text must be kept"
        );
        assert_eq!(latex_warnings(&doc), vec![LATEX_NESTING_WARNING.to_string()]);
    }

    #[test]
    fn should_keep_the_source_of_deeply_nested_environments() {
        let depth = 5_000;
        assert_kept_with_one_warning(format!(
            "\\begin{{document}}\n{}INNERMOST\n{}\\end{{document}}\n",
            "\\begin{quote}\n".repeat(depth),
            "\\end{quote}\n".repeat(depth)
        ));
    }

    #[test]
    fn should_keep_the_source_of_deeply_nested_lists() {
        let depth = 5_000;
        assert_kept_with_one_warning(format!(
            "\\begin{{document}}\n{}\\item INNERMOST\n{}\\end{{document}}\n",
            "\\begin{itemize}\n".repeat(depth),
            "\\end{itemize}\n".repeat(depth)
        ));
    }

    #[test]
    fn should_keep_the_source_of_deeply_nested_inline_commands() {
        let depth = 5_000;
        assert_kept_with_one_warning(format!(
            "\\begin{{document}}\n{}INNERMOST{}\n\\end{{document}}\n",
            "\\textbf{".repeat(depth),
            "}".repeat(depth)
        ));
    }

    /// Cells of the only table in `source`.
    fn table_cells_of(source: &str) -> Vec<Vec<String>> {
        let document = LatexExtractor::build_internal_document(source, false);
        assert_eq!(document.tables.len(), 1, "one table in {source}");
        document.tables[0].cells.clone()
    }

    fn tabular_cells(body: &str) -> Vec<Vec<String>> {
        table_cells_of(&format!(
            "\\begin{{document}}\n\\begin{{tabular}}{{lll}}\n{body}\n\\end{{tabular}}\n\\end{{document}}"
        ))
    }

    #[test]
    fn should_end_table_rows_at_row_breaks_and_not_at_source_lines() {
        assert_eq!(
            tabular_cells(
                "Name\n  & 2023\n  & 2024 \\\\\nA & 1 & 2 \\\\ B & 3 & 4 \\\\[2pt] C & 5 & 6 \\\\*\nD & 7 & 8"
            ),
            [
                ["Name", "2023", "2024"],
                ["A", "1", "2"],
                ["B", "3", "4"],
                ["C", "5", "6"],
                ["D", "7", "8"]
            ]
        );
        for row_break in ["\\tabularnewline", "\\cr", "\\crcr", "\\endline"] {
            assert_eq!(
                tabular_cells(&format!("A & 1 {row_break}\nB & 2 {row_break}")),
                [["A", "1"], ["B", "2"]],
                "{row_break}"
            );
        }
    }

    #[test]
    fn should_not_join_a_multiline_column_specification_to_the_first_cell() {
        for (specification, row) in [
            ("{\n  l\n  r\n}", "l r }"),
            ("{@{}l\n  >{\\bfseries}r@{}}", ">{\\bfseries}r@{}}"),
            ("\n{lr}", "{lr}"),
            ("[t]\n  {@{}l\n  >{\\bfseries}r@{}}", "{@{}l >{\\bfseries}r@{}}"),
            ("\n{lr} % columns", "{lr}"),
            ("\n{\\linewidth}\n{Xr}", "{\\linewidth} {Xr}"),
            ("\n{\\linewidth} % width\n{Xr}", "{\\linewidth} {Xr}"),
        ] {
            assert_eq!(
                table_cells_of(&format!(
                    "\\begin{{document}}\n\\begin{{tabular}}{specification}\nName & Qty \\\\\nA & 1 \\\\\n\\end{{tabular}}\n\\end{{document}}"
                )),
                [vec![row], vec!["Name", "Qty"], vec!["A", "1"]],
                "{specification}"
            );
        }
        assert_eq!(tabular_cells("A & 1 \\\\ b} c & 2 \\\\"), [["A", "1"], ["b} c", "2"]]);
        assert_eq!(tabular_cells("A & b} c \\\\"), [["A", "b} c"]]);
    }

    #[test]
    fn should_not_read_a_group_in_a_cell_as_a_column_specification() {
        for (row, first) in [
            ("{Name}\n& Qty", "{Name}"),
            ("{Long} name & Qty", "{Long} name"),
            ("{\\bf Long}\nname & Qty", "{\\bf Long} name"),
            ("{\\bf Long} {x}\nname & Qty", "{\\bf Long} {x} name"),
            ("Long\n{x}\nname & Qty", "Long {x} name"),
            ("{Long {x}\nname} & Qty", "{Long {x} name}"),
            (
                "{\\bf Long}\n\\begin{tabular}\n{l}\nname\\end{tabular} & Qty",
                "{\\bf Long} \\begin{tabular} {l} name\\end{tabular}",
            ),
        ] {
            assert_eq!(tabular_cells(&format!("{row} \\\\")), [[first, "Qty"]], "{row}");
        }
        assert_eq!(
            tabular_cells("A & 1 \\\\\n{x}\nb & 2 \\\\"),
            [["A", "1"], ["{x} b", "2"]]
        );
        assert_eq!(tabular_cells("A & {x}\nb \\\\"), [["A", "{x} b"]]);
    }

    #[test]
    fn should_keep_the_text_after_a_figure_whose_url_wraps() {
        let figure =
            "\\begin{figure}\n\\includegraphics{plot.png}\nSee \\url{https://example.test/a\nnext%20b} \\end{figure}";
        let source = format!("\\begin{{document}}\n{figure}\n\nAfter.\n\\end{{document}}");
        let document = LatexExtractor::build_internal_document(&source, false);
        assert!(document.elements.iter().any(|e| e.text == "After."));
        assert!(LatexExtractor::extract_from_latex(&source).0.contains("After."));

        // A literal argument that is never closed ends at the blank line.
        let source = "\\begin{document}\n\\begin{quote}\nSee \\url{a\n\nText % \\end{quote}\nLast.\n\\end{quote}\n\nAfter.\n\\end{document}";
        let document = LatexExtractor::build_internal_document(source, false);
        assert!(document.elements.iter().any(|e| e.text == "After."));
    }

    #[test]
    fn should_read_a_literal_argument_that_starts_on_the_next_line() {
        for command in [
            "\\url\n{a%20b}",
            "\\url \n  {a%20b}",
            "\\url\n|a%20b|",
            "\\verb\n|a%20b|",
            "\\href\n{a%20b}{link}",
            "\\lstinline\n[language=C]\n{a%b}",
            "\\Verb*\n{a%b}",
            "\\mintinline\n{c}\n{a%b}",
        ] {
            let source = format!(
                "\\begin{{document}}\n\\begin{{figure}}\n\\includegraphics{{plot.png}}\nSee {command} \\end{{figure}}\n\nAfter.\n\\end{{document}}"
            );
            let document = LatexExtractor::build_internal_document(&source, false);
            assert!(document.elements.iter().any(|e| e.text == "After."), "{command}");
            assert!(
                LatexExtractor::extract_from_latex(&source).0.contains("After."),
                "{command}"
            );
        }
        assert_eq!(
            tabular_cells("A & \\lstinline\n{\\label} \\\\\nB & 2 \\\\"),
            [["A", "\\lstinline {\\label}"], ["B", "2"]]
        );
        assert_eq!(
            tabular_cells("A & \\verb\n|a & b| \\\\\nB & 2 \\\\"),
            [["A", "\\verb |a & b|"], ["B", "2"]]
        );
        // A blank line ends the command, and a `%` in an option is a comment.
        for (cell, text) in [
            ("\\url\n\n{1 % \\end{tabular}\n}", "\\url {1 }"),
            ("\\lstinline\n\n{1 % \\end{tabular}\n}", "\\lstinline {1 }"),
            ("\\lstinline[a%b]\nc", "\\lstinline[ac"),
        ] {
            assert_eq!(
                tabular_cells(&format!("A & {cell} \\\\\nB & 2 \\\\")),
                [["A", text], ["B", "2"]],
                "{cell}"
            );
        }
    }

    #[test]
    fn should_read_a_literal_argument_after_an_option_or_comment_that_ends_its_line() {
        for command in [
            "\\lstinline[language=C,\nbreaklines]{a%b}",
            "\\lstinline\n[language=C,\nbreaklines,\ncolumns=flexible]\n{a%b}",
            "\\lstinline[language=C, % note\nbreaklines]|a%b|",
            "\\Verb[fontsize=\\small,\nshowspaces]{a%b}",
            "\\Verb*\n[fontsize=\\small,\nshowspaces]{a%b}",
            "\\mintinline[fontsize=\\small,\nshowspaces]{c}{a%b}",
            "\\mintinline{c}%\n{a%b}",
            "\\href[pdfnewwindow,\nismap]{a%20b}{link}",
            "\\url%\n{a%20b}",
            "\\url % note \\end{figure}\n% note\n{a%20b}",
        ] {
            let source = format!(
                "\\begin{{document}}\n\\begin{{figure}}\n\\includegraphics{{plot.png}}\nSee {command} \\end{{figure}}\n\nAfter.\n\\end{{document}}"
            );
            let document = LatexExtractor::build_internal_document(&source, false);
            assert!(document.elements.iter().any(|e| e.text == "After."), "{command}");
        }
        assert_eq!(
            tabular_cells("A & \\lstinline[language=C,\nbreaklines]{a%b} \\\\\nB & 2 \\\\"),
            [["A", "\\lstinline[language=C, breaklines]{a%b}"], ["B", "2"]]
        );
    }

    #[test]
    fn should_read_an_option_with_brackets_or_braces_inside_before_a_literal_argument() {
        for option in [
            "[language={[LaTeX]TeX}]",
            "[language={[LaTeX]TeX},\nbreaklines]",
            "[breaklines,\nlanguage={[LaTeX]TeX}]",
            "[emph={a,\nb},\nbreaklines]",
            "[emph={a]\n[b}]",
            "[moredelim=[l]{x},\nbreaklines]",
            "[escapeinside={[}{]}]",
            "[escapechar=\\],\nbreaklines]",
        ] {
            for command in [
                format!("\\lstinline{option}{{a%b}}"),
                format!("\\Verb{option}{{a%b}}"),
                format!("\\Verb*{option}|a%b|"),
                format!("\\mintinline{option}{{c}}{{a%b}}"),
                format!("\\href{option}{{a%20b}}{{link}}"),
            ] {
                let row = format!("A & {command} \\\\ B & 2 \\\\");
                for body in [
                    format!("\\begin{{figure}}\nSee {command} \\end{{figure}}"),
                    format!("\\begin{{itemize}}\n\\item See {command} \\end{{itemize}}"),
                    format!("\\begin{{tabular}}{{ll}}\n{row} \\end{{tabular}}"),
                    format!(
                        "\\begin{{table}}\n\\caption{{Budget}}\n\\begin{{tabular}}{{ll}}\n{row} \\end{{tabular}}\n\\end{{table}}"
                    ),
                ] {
                    let source = format!("\\begin{{document}}\n{body}\n\nAfter.\n\\end{{document}}");
                    let document = LatexExtractor::build_internal_document(&source, false);
                    assert!(document.elements.iter().any(|e| e.text == "After."), "{body}");
                    if body.contains("{tabular}") {
                        let rows = [
                            ["A".to_string(), command.replace('\n', " ")],
                            ["B".to_string(), "2".to_string()],
                        ];
                        assert_eq!(table_cells_of(&source), rows, "{body}");
                    }
                }
            }
        }
    }

    #[test]
    fn should_keep_the_output_of_many_unfinished_groups() {
        let source = format!(
            "\\begin{{document}}\n{}\n\\end{{document}}\n",
            "\\textbf{x[ ".repeat(40_000)
        );
        let document = LatexExtractor::build_internal_document(&source, true);
        assert_eq!(document.elements.len(), 1);
        assert_eq!(document.elements[0].text.matches('x').count(), 40_000);
    }

    #[test]
    fn should_keep_every_line_of_many_unfinished_headings() {
        let source = format!(
            "\\begin{{document}}\n{}\\end{{document}}\n",
            "\\section{x\n".repeat(40_000)
        );
        let document = LatexExtractor::build_internal_document(&source, true);
        assert_eq!(document.elements.len(), 40_000);
    }

    #[test]
    fn should_read_a_heading_argument_over_a_bounded_number_of_lines() {
        let heading = |wrapped: usize| {
            let source = format!(
                "\\begin{{document}}\n\\section{{a\n{}b}}\n\\end{{document}}\n",
                "x\n".repeat(wrapped)
            );
            let document = LatexExtractor::build_internal_document(&source, true);
            matches!(
                document.elements[0].kind,
                crate::types::internal::ElementKind::Heading { .. }
            )
        };
        assert!(heading(MAX_HEADING_LINES - 1));
        assert!(!heading(MAX_HEADING_LINES));
    }

    #[test]
    fn should_not_end_a_plain_tex_document_at_a_commented_or_literal_bye() {
        let source = "First.\n% \\bye\n\nSecond \\verb|\\bye| here.\n\nThird % \\bye\nstays.\n\\bye\nAfter.\n";
        let document = LatexExtractor::build_internal_document(source, true);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["First.", "Second \\bye here.", "Third stays."]);
    }

    #[test]
    fn should_not_print_the_settings_of_a_command_as_text() {
        let source = "\\begin{document}\n\\section{Intro}\n\\label{sec:intro}\nWe study X.\n\n\
                      \\vspace{1em}\n\n\\vspace*{2pt}\\hspace{1em}A \\textcolor{red}{Warning} and \
                      \\colorbox[rgb]{1,0,0}{box}\\label{a} \\setlength\\tabcolsep{4pt}end.\n\n\
                      \\label{b} \\textbf{Bold}\n\\end{document}\n";
        let document = LatexExtractor::build_internal_document(source, true);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["Intro", "We study X.", "A Warning and box end.", "Bold"]);
        assert_eq!(document.elements[0].anchor.as_deref(), Some("sec:intro"));
        let bold = &document.elements[3].annotations[0];
        assert_eq!((bold.start, bold.end), (0, 4));
    }

    fn element_texts(source: &str, inject_placeholders: bool) -> Vec<String> {
        let source = format!("\\begin{{document}}\n{source}\n\\end{{document}}\n");
        let document = LatexExtractor::build_internal_document(&source, inject_placeholders);
        let texts = document.elements.iter().map(|element| element.text.clone());
        texts.filter(|text| !text.is_empty()).collect()
    }

    #[test]
    fn should_keep_all_of_a_table_environment() {
        for env in ["tabularx", "tabulary", "longtable", "tabular"] {
            let source = format!(
                "\\begin{{table}}\n\\centering\n\\caption{{Results}}\\label{{tab:r}}\n\
                 \\begin{{{env}}}{{ll}}\nA & B \\\\\n1 & 2 \\\\\n\\end{{{env}}}\nNote below.\n\\end{{table}}"
            );
            let document = LatexExtractor::build_internal_document(
                &format!("\\begin{{document}}\n{source}\n\\end{{document}}"),
                true,
            );
            assert_eq!(document.tables.len(), 1, "{env}");
            assert_eq!(document.tables[0].cells, [["A", "B"], ["1", "2"]], "{env}");
            assert_eq!(element_texts(&source, true), ["Note below.", "Results"], "{env}");
            assert_eq!(document.elements[0].anchor.as_deref(), Some("tab:r"), "{env}");
        }
        assert_eq!(
            element_texts("\\begin{table}\n\\caption{Only}\nPlain words.\n\\end{table}", true),
            ["Plain words.", "Only"]
        );
    }

    #[test]
    fn should_keep_the_sentence_around_an_inline_image() {
        let source = "Click \\includegraphics[height=1em]{gear.png} to open\n\
                      the \\includegraphics{menu.png} menu.";
        assert_eq!(
            element_texts(source, true),
            ["Click [image: gear.png] to open the [image: menu.png] menu."]
        );
        assert_eq!(element_texts(source, false), ["Click  to open the  menu."]);
        assert_eq!(
            element_texts(
                "\\begin{itemize}\n\\item See \\includegraphics{i.png} here\n\\end{itemize}",
                true
            ),
            ["See [image: i.png] here"]
        );
    }

    #[test]
    fn should_keep_text_and_labels_next_to_settings() {
        assert_eq!(element_texts("A\\hspace{1em} [sic] here.", true), ["A [sic] here."]);
        assert_eq!(element_texts("\\captionof{table}{Budget}", true), ["Budget"]);
        assert_eq!(
            element_texts(
                "\\begin{figure}\n\\includegraphics{ }\n\\caption{Kept}\n\\end{figure}",
                true
            ),
            ["Kept"]
        );
        let figure =
            "\\begin{document}\n\\begin{figure}\n\\caption{Only}\\label{fig:o}\n\\end{figure}\n\\end{document}";
        let document = LatexExtractor::build_internal_document(figure, true);
        assert_eq!(document.elements[0].anchor.as_deref(), Some("fig:o"));
    }

    #[test]
    fn should_keep_every_figure_caption_and_image() {
        let figure = "\\begin{figure}\n\\begin{subfigure}{1in}\n\\includegraphics{a.png}\n\\caption{Left}\n\
                      \\end{subfigure}\n\\includegraphics{b.png}\n\\caption{Both}\n\\end{figure}";
        assert_eq!(element_texts(figure, false), ["Left", "Both"]);
        assert_eq!(
            element_texts(figure, true),
            ["[image: a.png]", "Left", "[image: b.png]", "Both"]
        );
    }

    #[test]
    fn should_read_repeated_unclosed_options_in_linear_time() {
        for option in [
            "\\hline\\cmidrule(",
            "\\hdashline[",
            "\\hdashline[{",
            "{\\\\[}",
            "\\lstinline[x=",
        ] {
            let body = format!("A & 1 \\\\\n{}", option.repeat(20_000));
            let started = web_time::Instant::now();
            assert_eq!(tabular_cells(&body)[0], ["A", "1"], "{option}");
            assert!(started.elapsed() < std::time::Duration::from_secs(5), "{option}");
        }
    }

    #[test]
    fn should_not_open_or_close_an_environment_in_literal_text() {
        for (open, close) in [
            ("\\verb|\\begin{tabular}|", "\\verb*|\\end{tabular}|"),
            ("\\lstinline|\\begin{tabular}|", "\\Verb|\\end{tabular}|"),
            ("\\lstinline{\\begin{tabular}}", "\\url{\\end{tabular}}"),
        ] {
            for rows in [
                vec![[open, "opens"], ["B", "2"]],
                vec![[close, "closes"], ["B", "2"]],
                vec![[close, "closes"], [open, "opens"], ["B", "2"]],
            ] {
                let body: String = rows.iter().map(|[a, b]| format!("{a} & {b} \\\\\n")).collect();
                let tabular = format!("\\begin{{tabular}}{{ll}}\n{body}\\end{{tabular}}");
                for table in [
                    tabular.clone(),
                    format!("\\begin{{table}}\n\\caption{{Budget}}\n{tabular}\n\\end{{table}}"),
                ] {
                    let source = format!("\\begin{{document}}\n{table}\n\nAfter.\n\\end{{document}}");
                    assert_eq!(table_cells_of(&source), rows, "{table}");
                    let document = LatexExtractor::build_internal_document(&source, false);
                    assert!(document.elements.iter().any(|e| e.text == "After."), "{table}");
                }
            }
        }
        let source = "\\begin{document}\nType \\verb|\\begin{center}| and \\verb|\\end{center}| here.\n\nAfter.\n\\end{document}";
        let document = LatexExtractor::build_internal_document(source, false);
        assert!(document.elements.iter().any(|e| e.text == "After."));
    }

    #[test]
    fn should_keep_a_captioned_table_whose_nested_table_is_not_closed() {
        let source = "\\begin{document}\n\\begin{table}\n\\caption{Budget}\n\\begin{tabular}{ll}\nA & \\begin{tabular}{l} x \\\\\nB & 2 \\\\\n\\end{tabular}\n\\end{table}\n\\end{document}";
        assert_eq!(table_cells_of(source), [["A", "\\begin{tabular}{l} x B & 2"]]);
        let document = LatexExtractor::build_internal_document(source, false);
        assert!(document.elements.iter().any(|e| e.text == "Budget"));
    }

    #[test]
    fn should_not_end_a_table_in_a_literal_argument_that_wraps() {
        let rows = [["A", "\\url{x \\end{tabular}}"], ["B", "2"]];
        let body = "A & \\url{x\n\\end{tabular}} \\\\\nB & 2 \\\\";
        assert_eq!(tabular_cells(body), rows);
        let source = format!(
            "\\begin{{document}}\n\\begin{{table}}\n\\begin{{tabular}}{{ll}}\n{body}\n\\end{{tabular}}\n\\end{{table}}\n\\end{{document}}"
        );
        assert_eq!(table_cells_of(&source), rows);
    }

    #[test]
    fn should_not_end_a_table_on_a_line_that_a_literal_argument_stays_open_over() {
        for (body, cell) in [
            (
                "A & \\url{x \\end{tabular}\n} \\\\\nB & 2 \\\\",
                "\\url{x \\end{tabular} }",
            ),
            (
                "A & \\url{x\n\\end{tabular}\ny} \\\\\nB & 2 \\\\",
                "\\url{x \\end{tabular} y}",
            ),
        ] {
            let rows = [["A", cell], ["B", "2"]];
            assert_eq!(tabular_cells(body), rows, "{body}");
            let source = format!(
                "\\begin{{document}}\n\\begin{{table}}\n\\begin{{tabular}}{{ll}}\n{body}\n\\end{{tabular}}\n\\end{{table}}\n\\end{{document}}"
            );
            assert_eq!(table_cells_of(&source), rows, "{body}");
        }
    }

    #[test]
    fn should_end_an_environment_at_a_marker_in_an_argument_that_is_never_closed() {
        let lines = ["\\begin{figure}", "\\url{a", "\\end{figure}", "After."];
        assert_eq!(
            utilities::collect_environment(&lines, 0, "figure"),
            ("\\url{a\n".to_string(), 3)
        );
        assert_eq!(
            utilities::captioned_tabular_body("\\begin{tabular}{l}\n\\url{a\n\\end{tabular}\n")
                .map(|(_, _, body)| body),
            Some("\\url{a\n".to_string())
        );
    }

    #[test]
    fn should_keep_the_rest_of_a_one_line_document_opening_that_only_prints_its_end() {
        for opening in ["Type \\verb|\\end{document}| here.", "Type here. % \\end{document}"] {
            let source = format!("\\begin{{document}} {opening}\n\nAfter.\n\\end{{document}}");
            let document = LatexExtractor::build_internal_document(&source, false);
            assert!(document.elements.iter().any(|e| e.text == "After."), "{opening}");
        }
    }

    #[test]
    fn should_look_for_the_end_of_many_open_arguments_in_linear_time() {
        let source = "\\begin{figure}\n\\url{a\n\\end{figure}\n\n".repeat(20_000);
        let lines: Vec<&str> = source.lines().collect();
        let start = web_time::Instant::now();
        let mut next = 0;
        let mut found = 0;
        while next < lines.len() {
            next = utilities::collect_environment(&lines, next, "figure").1 + 1;
            found += 1;
        }
        assert_eq!(found, 20_000);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn should_not_open_or_close_the_document_in_a_comment_or_literal_text() {
        for line in [
            "Type \\verb|\\end{document}| here.",
            "Type \\verb|\\begin{document}| here.",
            "Type % \\end{document}\nhere.",
        ] {
            let source = format!("\\begin{{document}}\nStart.\n\n{line}\n\nAfter.\n\\end{{document}}");
            let document = LatexExtractor::build_internal_document(&source, false);
            assert!(document.elements.iter().any(|e| e.text.contains("here.")), "{line}");
            assert!(document.elements.iter().any(|e| e.text == "After."), "{line}");
        }
        let source = "% \\begin{document}\n\\title{Budget}\n\\begin{document}\nBody.\n\\end{document}";
        assert_eq!(metadata::extract_metadata(source).title.as_deref(), Some("Budget"));
    }

    #[test]
    fn should_keep_the_rows_after_a_nested_table() {
        let nested = "\\begin{tabular}{l} x \\\\ y \\end{tabular}";
        let cell = "\\begin{tabular}{l} x y \\end{tabular}";
        for (tabular, first) in [
            (format!("{{ll}}\nA & {nested} \\\\\nB & 2 \\\\\n"), "A"),
            (format!("{{ll}} A & {nested} \\\\\nB & 2 \\\\\n"), "{ll} A"),
            (format!("{{ll}} A & {nested} \\\\ B & 2 \\\\ "), "{ll} A"),
            (
                format!("{{ll}} A & {nested} \\\\\nB & 2 \\\\\n").replace("{l} x", "{l}\nx"),
                "{ll} A",
            ),
        ] {
            let tabular = format!("\\begin{{tabular}}{tabular}\\end{{tabular}}");
            for body in [
                tabular.clone(),
                format!("\\begin{{table}}\n\\caption{{Budget}}\n{tabular}\n\\end{{table}}"),
            ] {
                assert_eq!(
                    table_cells_of(&format!("\\begin{{document}}\n{body}\n\\end{{document}}")),
                    [[first, cell], ["B", "2"]],
                    "{body}"
                );
            }
        }
    }

    #[test]
    fn should_find_the_table_after_a_url_that_wraps() {
        assert_eq!(
            table_cells_of(
                "\\begin{document}\n\\begin{table}\nSee \\url{a\nb%20c} \\begin{tabular}{ll}\nA & 1 \\\\\n\\end{tabular}\n\\end{table}\n\\end{document}"
            ),
            [["A", "1"]]
        );
    }

    #[test]
    fn should_keep_the_row_on_the_line_of_the_end_marker() {
        let tabular = "\\begin{tabular}{ll}\nA & 1 \\\\\nB & 2 \\\\\\end{tabular}";
        for source in [
            format!("\\begin{{document}}\n{tabular}\n\\end{{document}}"),
            format!("\\begin{{document}}\n\\begin{{table}}\n{tabular}\n\\end{{table}}\n\\end{{document}}"),
            format!("\\begin{{document}}\n{tabular}\n\\end{{document}}").replace("\\end{tabular}", "\\end {tabular}"),
        ] {
            assert_eq!(table_cells_of(&source), [["A", "1"], ["B", "2"]], "{source}");
        }
    }

    #[test]
    fn should_copy_a_literal_argument_into_the_cell_as_written() {
        for literal in [
            "\\lstinline{\\label}",
            "\\lstinline{a & b}",
            "\\lstinline{a \\\\ b}",
            "\\lstinline{\\}",
            "\\lstinline{x  y}",
            "\\verb|x  y|",
        ] {
            let source = format!("A  a & {literal} \\\\\nB & 2 \\\\");
            let rows = utilities::split_table_rows(&source, &Default::default());
            assert_eq!(rows, [["A a", literal], ["B", "2"]], "{literal}");
        }
        assert_eq!(
            tabular_cells("A & \\url{a\nb%20c} \\\\ B & 2"),
            [["A", "\\url{a b%20c}"], ["B", "2"]]
        );
        // An unclosed argument is an ordinary open group.
        assert_eq!(
            tabular_cells("A & 1 \\\\ B & \\url{a \\label{b}"),
            [["A", "1"], ["B", "\\url{a"]]
        );
    }

    #[test]
    fn should_not_count_the_brace_of_a_character_code_as_a_group() {
        for code in ["\\char`{", "\\char`}", "\\char `{", "\\char`\\{", "\\char`\\\\"] {
            let cell = code.replace("\\char `", "\\char`");
            let rows = utilities::split_table_rows(
                &format!("{code} & Open \\\\\nClose & 2 \\\\\nTotal & 3 \\\\"),
                &Default::default(),
            );
            assert_eq!(
                rows,
                [[cell.as_str(), "Open"], ["Close", "2"], ["Total", "3"]],
                "{code}"
            );
        }
    }

    #[test]
    fn should_end_rows_at_source_lines_when_the_table_has_no_row_break() {
        assert_eq!(
            tabular_cells("\\hline\nAlpha & 1 \\nl % first\nBeta & {2\n3} \\nl% second\n\nGamma & 4 \\nl"),
            [["Alpha", "1 \\nl"], ["Beta", "{2 3} \\nl"], ["Gamma", "4 \\nl"]]
        );
        // A row break inside a cell is not one of the table.
        assert_eq!(
            tabular_cells("Alpha & \\shortstack{a \\\\ b} \\nl\nBeta & 2 \\nl"),
            [["Alpha", "\\shortstack{a b} \\nl"], ["Beta", "2 \\nl"]]
        );
        // One row break is enough to read the rows by their row breaks.
        assert_eq!(
            tabular_cells("Alpha\n& 1 \\\\\nBeta\n& 2"),
            [["Alpha", "1"], ["Beta", "2"]]
        );
    }

    #[test]
    fn should_end_rows_at_a_macro_the_document_defines_as_a_row_break() {
        let table =
            "\\begin{tabular}{ll}\nName & Year \\\\ \\hline\nA & 1 \\nl\nB & 2 \\nl\nC & 3 \\\\\n\\end{tabular}";
        let cells = |definition: &str, table: &str| {
            table_cells_of(&format!(
                "{definition}\n\\begin{{document}}\n{table}\n\\end{{document}}"
            ))
        };
        let rows = [["Name", "Year"], ["A", "1"], ["B", "2"], ["C", "3"]];
        for definition in [
            "\\newcommand{\\nl}{\\\\}",
            "\\newcommand{\\nl}{\\\\[2pt] \\hline}",
            "\\renewcommand*\\nl{\\tabularnewline}",
            "\\def\\nl{\\cr}",
        ] {
            assert_eq!(cells(definition, table), rows, "{definition}");
            // Inside a line, only the definition says that the macro ends a row.
            assert_eq!(
                cells(
                    definition,
                    "\\begin{tabular}{ll}\nA & 1 \\nl{} B & 2 \\\\\n\\end{tabular}"
                ),
                [["A", "1"], ["B", "2"]],
                "{definition}"
            );
        }
        for definition in ["\\newcommand{\\nl}{nautical}", "\\newcommand{\\nl}{\\\\ text}"] {
            assert_eq!(cells(definition, table).len(), 2, "{definition}");
        }
        // A definition in a comment does not count, so the rows end as for a macro of unknown meaning,
        // which stays in its cell.
        assert_eq!(
            cells("% \\newcommand{\\nl}{nautical}", table),
            [["Name", "Year"], ["A", "1 \\nl"], ["B", "2 \\nl"], ["C", "3"]]
        );
    }

    #[test]
    fn should_not_count_an_escaped_brace_in_a_literal_argument() {
        for command in ["\\lstinline", "\\url", "\\mintinline{c}"] {
            let (open, close) = (format!("{command}{{\\{{}}"), format!("{command}{{\\}}}}"));
            assert_eq!(
                tabular_cells(&format!(
                    "Open & {open} \\\\\nClose & {close} \\\\\nTotal & 3 \\\\ % old"
                )),
                [["Open", open.as_str()], ["Close", close.as_str()], ["Total", "3"]],
                "{command}"
            );
        }
        assert_eq!(
            tabular_cells("\\lstinline{\\{} & 1 \\\\\n\\lstinline{\\label} & 2 \\\\"),
            [["\\lstinline{\\{}", "1"], ["\\lstinline{\\label}", "2"]]
        );
    }

    #[test]
    fn should_keep_the_rows_after_a_tabular_inside_a_cell_of_a_captioned_table() {
        assert_eq!(
            table_cells_of(concat!(
                "\\begin{document}\n\\begin{table}\n\\caption{Budget}\n\\begin{tabular}{ll}\n",
                "A & \\begin{tabular}{c}\nx\n\\end{tabular} \\\\\nB & 2 \\\\\n",
                "\\end{tabular}\n\\end{table}\n\\end{document}",
            )),
            [["A", "\\begin{tabular}{c} x \\end{tabular}"], ["B", "2"]]
        );
    }

    #[test]
    fn should_not_join_a_command_on_its_own_line_to_the_next_row() {
        for command in ["\\rowgroup{Men}", "\\rowgroup*[2]{Men {x}}", "\\myrule"] {
            for end in ["", " ", " % note"] {
                assert_eq!(
                    tabular_cells(&format!(
                        "A & 1 \\\\\n{command}{end}\nB & 2 \\\\ {command}{end}\nC & 3 \\\\"
                    )),
                    [
                        vec!["A", "1"],
                        vec![command],
                        vec!["B", "2"],
                        vec![command],
                        vec!["C", "3"]
                    ],
                    "{command}{end}"
                );
            }
            assert_eq!(
                tabular_cells(&format!("{command}\n& 1 \\\\")),
                [[command, "1"]],
                "{command}"
            );
            assert_eq!(
                tabular_cells(&format!("{command}\n\\\\ A & 1 \\\\")),
                [vec![command], vec!["A", "1"]]
            );
        }
        // A command after the start of the row belongs to its cell, and `\ ` is a space.
        assert_eq!(
            utilities::split_table_rows("\\ \nname & 1 \\\\", &Default::default()),
            [["\\ name", "1"]]
        );
        assert_eq!(
            tabular_cells("A \\note{x}\nb & 1 \\\\\n& \\note{x}\nc \\\\"),
            [["A \\note{x} b", "1"], ["", "\\note{x} c"]]
        );
        let styles = "\\textbf{Long} \\multicolumn{1}{l}{Long} \\ttfamily \\bfseries \\itshape \\bf \\it \\em \\tt \\sc \\rm \\sf \\sl \\emph{Long} \\underline{Long} \\mbox{Long} \\makecell{Long} \\thead{Long} \\shortstack{Long} \\parbox{2cm}{Long} \\cellcolor{gray} \\color{red} \\centering \\raggedright \\raggedleft \\normalfont \\tiny \\scriptsize \\footnotesize \\small \\normalsize \\large \\Large \\LARGE \\huge \\Huge";
        for command in styles.split(' ') {
            assert_eq!(
                tabular_cells(&format!("{command}\nname & 1 \\\\")),
                [[format!("{command} name"), "1".to_string()]],
                "{command}"
            );
        }
        for command in ["\\vspace{2pt}", "\\vspace*{2pt}", "\\rowcolor{gray}", "\\label{tab:a}"] {
            assert_eq!(
                tabular_cells(&format!("A & 1 \\\\\n{command}\nB {command} & 2 \\\\")),
                [["A", "1"], ["B", "2"]],
                "{command}"
            );
        }
        for command in ["\\kill", "\\cr", "\\tabularnewline", "\\end{minipage}"] {
            assert_eq!(
                tabular_cells(&format!("A & 1 \\\\\n{command}\nB & 2 \\\\")),
                [["A", "1"], ["B", "2"]],
                "{command}"
            );
        }
    }

    #[test]
    fn should_not_read_a_killed_row_as_a_table_row() {
        assert_eq!(
            tabular_cells("Widest name & 0000 \\kill\nA & 1 \\\\ B & 2 \\kill C & 3 \\\\"),
            [["A", "1"], ["C", "3"]]
        );
    }

    #[test]
    fn should_not_read_the_length_after_a_row_break_as_cell_text() {
        for row_break in [
            "\\\\[2pt]",
            "\\\\ [2pt]",
            "\\\\*\t[2pt]",
            "\\tabularnewline[2pt]",
            "\\tabularnewline [2pt]",
        ] {
            assert_eq!(
                tabular_cells(&format!("A & 1 {row_break}\nB & 2 {row_break} C & 3")),
                [["A", "1"], ["B", "2"], ["C", "3"]],
                "{row_break}"
            );
        }
        for row_break in ["\\\\", "\\tabularnewline"] {
            assert_eq!(
                tabular_cells(&format!("A & 1 {row_break}\n[b] & 2")),
                [["A", "1"], ["[b]", "2"]],
                "{row_break}"
            );
        }
    }

    #[test]
    fn should_keep_separators_inside_a_group_in_the_table_cell() {
        assert_eq!(
            tabular_cells("\\makecell{a & b \\\\ c} & q & \\verb|{&| \\\\\nx & y & z \\\\"),
            [["\\makecell{a & b c}", "q", "\\verb|{&|"], ["x", "y", "z"]]
        );
        assert_eq!(
            tabular_cells("\\url{https://a.example/?x=1&y=2} & 1 \\\\"),
            [["\\url{https://a.example/?x=1&y=2}", "1"]]
        );
        assert_eq!(
            tabular_cells("A & \\begin{array}{c}b & c\\\\ d\\end{array} & E \\\\\nx & y & z \\\\"),
            [["A", "\\begin{array}{c}b & c d\\end{array}", "E"], ["x", "y", "z"]]
        );
        assert_eq!(
            tabular_cells("A & \\begin{array}{c}b \\\\ \\hline c\\end{array} & E \\\\"),
            [["A", "\\begin{array}{c}b \\hline c\\end{array}", "E"]]
        );
        assert_eq!(
            tabular_cells("A & \\begin{array}{c}b \\tabularnewline c\\end{array} & E \\\\"),
            [["A", "\\begin{array}{c}b \\tabularnewline c\\end{array}", "E"]]
        );
        assert_eq!(
            tabular_cells("A & \\begin{tabbing}b \\= c \\kill d\\end{tabbing} & E \\\\"),
            [["A", "\\begin{tabbing}b \\= c \\kill d\\end{tabbing}", "E"]]
        );
    }

    #[test]
    fn should_read_the_delimiter_of_a_starred_verb_after_the_star() {
        assert_eq!(
            tabular_cells("\\verb*|a&b| & 1 \\\\*\nB & 2 \\\\*\nC & 3 \\\\"),
            [["\\verb*|a&b|", "1"], ["B", "2"], ["C", "3"]]
        );
        assert_eq!(
            tabular_cells("\\verb*|a%b| & 1 \\\\\nB & 2 \\\\"),
            [["\\verb*|a%b|", "1"], ["B", "2"]]
        );
    }

    #[test]
    fn should_read_only_the_text_of_a_minipage_in_a_table_cell() {
        for alignment in ["", "\\raggedright", "\\raggedleft", "\\centering"] {
            let begin = format!("\\begin{{minipage}}[b]{{\\linewidth}}{alignment}");
            assert_eq!(
                tabular_cells(&format!(
                    "\\toprule\\noalign{{}}\n{begin}\nName\n\\end{{minipage}} & {begin}\nQty \\\\ (kg)\n\\end{{minipage}} \\\\\n\\midrule\\noalign{{}}\nA & 1 \\\\"
                )),
                [["Name", "Qty (kg)"], ["A", "1"]],
                "{alignment}"
            );
        }
        assert_eq!(
            tabular_cells("\\begin{minipage}[t][2cm][c]{3cm}a & b\\end{minipage} & 1 \\\\ B & 2 \\\\"),
            [["a & b", "1"], ["B", "2"]]
        );
    }

    #[test]
    fn should_keep_the_rows_after_an_unclosed_option() {
        assert_eq!(
            tabular_cells("A & 1 \\\\[ B & 2 \\\\[2pt] C & 3 \\\\"),
            [["A", "1"], ["[ B", "2"], ["C", "3"]]
        );
        assert_eq!(
            tabular_cells("A & 1 \\\\[ B [x] & 2 \\\\ C ] & 3 \\\\"),
            [["A", "1"], ["[ B [x]", "2"], ["C ]", "3"]]
        );
        assert_eq!(
            tabular_cells("\\toprule[ A & 1 \\\\[2pt] B & 2 \\\\"),
            [["[ A", "1"], ["B", "2"]]
        );
        assert_eq!(
            tabular_cells("\\cmidrule( A & 1 \\\\ \\cmidrule(lr){1-2} B & 2 \\\\"),
            [["( A", "1"], ["B", "2"]]
        );
    }

    #[test]
    fn should_not_read_commands_between_table_rows_as_cell_text() {
        for command in [
            "\\hline",
            "\\hdashline[1pt/2pt]",
            "\\hhline{|=|=|}",
            "\\Xhline{1pt}",
            "\\hlineB{3}",
            "\\hlinewd{1pt}",
            "\\firsthline",
            "\\lasthline",
            "\\thickhline",
            "\\tophline",
            "\\middlehline",
            "\\bottomhline",
            "\\svhline",
            "\\colrule",
            "\\botrule",
            "\\tableline",
            "\\cline{1-2}",
            "\\clineB{1-2}{2}",
            "\\tabucline{1-2}",
            "\\tabucline[1pt]{1-2}",
            "\\cdashline{1-2}",
            "\\cdashline{1-2}[1pt/2pt]",
            "\\Xcline{1-2}{1pt}",
            "\\cmidrule(lr){1-2}",
            "\\cmidrule (lr){1-2}",
            "\\cmidrule[1pt] (lr) {1-2}",
            "\\toprule[1pt]",
            "\\toprule [1pt]",
            "\\midrule",
            "\\bottomrule",
            "\\addlinespace[2pt]",
            "\\specialrule{1pt}{2pt}{3pt}",
            "\\morecmidrules",
            "\\noalign{\\smallskip}",
            "\\noalign{\\smallskip}\\hline\\noalign{\\smallskip}",
            "\\arrayrulecolor[gray]{0.5}",
            "\\pagebreak[4]",
            "\\nopagebreak",
            "\\newpage",
            "\\endhead",
            "\\endfirsthead",
            "\\endfoot",
            "\\endlastfoot",
            "\\caption[Short]{A {long} \\} one} \\label{tab:a} \\\\",
            "\\caption*{Budget} \\\\",
            "\\captionof{table}[Short]{Budget}",
            "\\captionof*{table}{Budget}",
            "\\captionsetup{width=5cm}",
            "\\captionsetup*[longtable]{width=5cm}",
            "\\rowcolor[gray]{0.9}",
            "\\rowcolor [gray]{0.9}",
            "\\rowcolor{gray!10}[0pt][0pt]",
            "\\rowcolors{2}{gray}{white}",
            "\\rowcolors*[\\hline]{2}{gray}{white}",
            "\\showrowcolors",
            "\\hiderowcolors",
        ] {
            assert_eq!(
                tabular_cells(&format!("{command}\nA & 1 \\\\ {command} B & 2 \\\\\n{command}")),
                [["A", "1"], ["B", "2"]],
                "{command}"
            );
        }
        assert_eq!(tabular_cells("A & 1\n\\hline\nB & 2 \\\\"), [["A", "1"], ["B", "2"]]);
        for command in ["\\hline ", "\\hline\n", "\\toprule\n", "\\rowcolor{gray}\n"] {
            assert_eq!(
                tabular_cells(&format!("{command}[b] & 2 \\\\")),
                [["[b]", "2"]],
                "{command}"
            );
        }
        assert_eq!(tabular_cells("\\hline\n{\\bf Total} & 2 \\\\"), [["{\\bf Total}", "2"]]);
        assert_eq!(tabular_cells("A \\label{row:a} & 1 \\\\"), [["A", "1"]]);
        assert_eq!(tabular_cells("\\cline {1-2} A & 1 \\\\"), [["A", "1"]]);
        assert_eq!(
            tabular_cells("\\makecell{A \\label{a}} & 1 \\\\"),
            [["\\makecell{A }", "1"]]
        );
    }

    #[test]
    fn should_not_read_comments_as_table_cells() {
        assert_eq!(
            tabular_cells("% Old & 0 \\\\\n\\hline% rule\nA & 5 \\\\ % note & more\nB & 6 \\\\"),
            [["A", "5"], ["B", "6"]]
        );
        assert_eq!(tabular_cells("Rev%\n  enue & 5 \\\\"), [["Revenue", "5"]]);
        assert_eq!(tabular_cells(&"a%\n".repeat(20_000)), [["a".repeat(20_000)]]);
    }

    #[test]
    fn should_not_read_a_percent_sign_in_a_literal_argument_as_a_comment() {
        for cell in [
            "\\url{a%20b}",
            "\\url {a%20b}",
            "\\href{a%20b}{t}",
            "\\href[page=2]{a%20b}{t}",
            "\\path{a%b}",
            "\\nolinkurl{a%20b}",
            "\\lstinline{a%b}",
            "\\lstinline[language=C]{a%b}",
            "\\mintinline{c}{a%b}",
            "\\mintinline[breaklines]{c}{a%b}",
            "\\Verb{a%b}",
            "\\url|a%20b|",
            "\\path|a%b&c|",
            "\\nolinkurl!a%20b!",
            "\\lstinline|a%{b|",
            "\\lstinline[language=C]|a%b|",
            "\\mintinline{c}|a%b|",
            "\\Verb|a%b|",
            "\\Verb*[fontsize=\\small]|a%b|",
        ] {
            assert_eq!(
                tabular_cells(&format!("{cell} & 1 \\\\ % old\nB & 2 \\\\")),
                [[cell, "1"], ["B", "2"]],
                "{cell}"
            );
        }
        for after in ["(a)", "[a]", "\\a", "#1", "$", "}", "%", "|a"] {
            let printed = after.trim_end_matches('%');
            assert_eq!(
                tabular_cells(&format!("1 & \\path{after} % ( [ \\ # $ }}\nB| \\\\")),
                [["1".to_string(), format!("\\path{printed} B|")]],
                "{after}"
            );
        }
        assert_eq!(tabular_cells("\\path a% b\nB & 1 \\\\"), [["\\path aB", "1"]]);
        assert_eq!(
            tabular_cells("\\url|a & 1 \\\\\nB| & 2 \\\\"),
            [["\\url|a", "1"], ["B|", "2"]]
        );
        assert_eq!(tabular_cells("\\path& 1 % &\nB \\\\"), [["\\path", "1 B"]]);
        assert_eq!(
            tabular_cells("A \\\\url{a % old\n} & 1 \\\\"),
            [vec!["A"], vec!["url{a }", "1"]]
        );
    }

    #[test]
    fn should_keep_the_text_after_a_literal_argument_in_a_paragraph() {
        for command in ["\\path{a%b}", "\\nolinkurl|a%b|", "\\lstinline|a%b|"] {
            let document = LatexExtractor::build_internal_document(
                &format!("\\begin{{document}}\nSee {command} here. % old\nNext.\n\\end{{document}}"),
                false,
            );
            let text = &document.elements[0].text;
            assert!(
                text.contains("a%b") && text.ends_with("here. Next."),
                "{command}: {text}"
            );
        }
    }

    const COMMENTED_SPEC_TABLE: &str =
        "%\\begin{tabular}{lll}\n\\begin{tabular}{ll}%\nA & 1 \\\\\nB & 2 \\\\\n\\end{tabular}";

    #[test]
    fn should_not_open_a_commented_out_table() {
        let old = "%\\begin{tabular}{ll}\n% Old & 0 \\\\\n%\\end{tabular}\n";
        for body in [
            COMMENTED_SPEC_TABLE.to_string(),
            format!("Note % \\begin{{tabular}}{{l}}\n{COMMENTED_SPEC_TABLE}"),
            format!("{old}{COMMENTED_SPEC_TABLE}"),
            format!("\\begin{{table}}\n{COMMENTED_SPEC_TABLE}\n\\end{{table}}"),
            format!("\\begin{{table}}\n{old}{COMMENTED_SPEC_TABLE}\n\\end{{table}}"),
        ] {
            assert_eq!(
                table_cells_of(&format!("\\begin{{document}}\n{body}\n\\end{{document}}")),
                [["A", "1"], ["B", "2"]]
            );
        }
        for environment in ["center", "table*"] {
            let document = LatexExtractor::build_internal_document(
                &format!(
                    "\\begin{{document}}\n\\begin{{{environment}}}\n{COMMENTED_SPEC_TABLE}\n\\end{{{environment}}}\n\\end{{document}}"
                ),
                false,
            );
            assert_eq!(document.tables.len(), 1, "one table in {environment}");
            assert_eq!(document.tables[0].cells, [["A", "1"], ["B", "2"]], "{environment}");
        }
    }

    #[test]
    fn should_keep_the_paragraphs_after_a_commented_out_begin() {
        for body in [
            COMMENTED_SPEC_TABLE,
            "%\\begin{itemize}\n\\begin{itemize}\n\\item A\n\\end{itemize}",
            "\\begin{itemize}\n\\item A\n%\\begin{enumerate}\n\\end{itemize}",
        ] {
            let source = format!("\\begin{{document}}\n{body}\n\nFirst after.\n\nSecond after.\n\\end{{document}}");
            let document = LatexExtractor::build_internal_document(&source, false);
            let texts: Vec<&str> = document.elements.iter().map(|e| e.text.as_str()).collect();
            assert!(texts.ends_with(&["First after.", "Second after."]), "got: {texts:?}");
        }
    }

    #[test]
    fn should_not_end_a_table_at_a_commented_out_end() {
        let table = "\\begin{tabular}{ll} % \\end{tabular}\nA & 1 \\\\\n%\\end{tabular}\n%\\begin{tabular}{l}\nB & 2 \\\\\n\\end{tabular}";
        for body in [
            table.to_string(),
            format!("\\begin{{table}}\n{table}\n%\\end{{table}}\n\\end{{table}}"),
        ] {
            assert_eq!(
                table_cells_of(&format!("\\begin{{document}}\n{body}\n\\end{{document}}")),
                [["A", "1"], ["B", "2"]]
            );
        }
    }

    #[test]
    fn should_end_verbatim_text_after_a_percent_sign() {
        for environment in [
            "lstlisting",
            "verbatim",
            "minted",
            "Verbatim",
            "alltt",
            "verbatim*",
            "Verbatim*",
            "lstlisting*",
            "BVerbatim",
            "LVerbatim",
            "SaveVerbatim",
            "VerbatimOut",
            "spverbatim",
            "semiverbatim",
            "Highlighting",
            "comment",
            "filecontents",
            "filecontents*",
        ] {
            let source = format!(
                "\\begin{{document}}\n\\begin{{{environment}}}\n50 %\\end{{{environment}}}\n\nAfter.\n\\end{{document}}"
            );
            let document = LatexExtractor::build_internal_document(&source, false);
            let last = document.elements.last().map(|e| e.text.as_str());
            assert_eq!(last, Some("After."), "{environment}");
        }
    }

    #[test]
    fn should_end_a_literal_argument_after_an_escaped_brace() {
        for command in [
            "\\lstinline",
            "\\url",
            "\\path",
            "\\nolinkurl",
            "\\Verb",
            "\\mintinline{c}",
            "\\lstinline[x=1]",
        ] {
            assert_eq!(
                utilities::split_table_rows(
                    &format!(
                        "Open & {command}{{\\{{}} \\\\\nClose & {command}{{\\}}}} \\\\\nLabel & {command}{{\\}}\\label}} \\\\"
                    ),
                    &Default::default()
                ),
                [
                    ["Open".to_string(), format!("{command}{{\\{{}}")],
                    ["Close".to_string(), format!("{command}{{\\}}}}")],
                    ["Label".to_string(), format!("{command}{{\\}}\\label}}")],
                ]
            );
        }
        assert_eq!(
            utilities::split_table_rows(
                "A & \\path{C:\\dir\\} \\\\\nB & {\\bf \\path{C:\\dir\\}} \\\\\nC & \\textbf{\\Verb{\\{}} \\\\\nD & 4 \\\\",
                &Default::default()
            ),
            [
                ["A", "\\path{C:\\dir\\}"],
                ["B", "{\\bf \\path{C:\\dir\\}}"],
                ["C", "\\textbf{\\Verb{\\{}}"],
                ["D", "4"]
            ]
        );
    }

    #[test]
    fn should_end_a_literal_argument_after_an_escaped_brace_in_a_paragraph() {
        for (body, expected) in [
            ("See \\url{\\{} here. % hidden", "here."),
            ("See \\url{a\\{\nb} here. % hidden", "here."),
            ("See \\path{C:\\dir\\} here. % hidden", "here."),
            ("See \\url{\\{} in the caf\\'e", "in the caf\u{e9}"),
            (
                "\\begin{figure}\nSee \\lstinline{\\}%} \\end{figure}\n\nAfter.",
                "After.",
            ),
        ] {
            let source = format!("\\begin{{document}}\n{body}\n\\end{{document}}");
            let document = LatexExtractor::build_internal_document(&source, false);
            let last = document.elements.last().map_or("", |e| e.text.as_str());
            assert!(last.ends_with(expected), "{body}: {last}");
        }
    }

    #[test]
    fn should_read_a_comment_after_a_literal_argument_that_ends_in_a_backslash() {
        let source = "\\begin{document}\nSee \\path{C:\\dir\\} % closes }\n\\end{document}";
        let document = LatexExtractor::build_internal_document(source, false);
        let text = &document.elements[0].text;
        assert!(text.starts_with("See") && !text.contains("closes"), "{text}");
        assert_eq!(
            tabular_cells("A & \\path{C:\\} \\\\ % } old\nB & 2 \\\\"),
            [["A", "\\path{C:\\}"], ["B", "2"]]
        );
    }

    #[test]
    fn should_keep_the_text_after_an_escaped_brace_that_ends_a_line_of_a_literal_argument() {
        let source = "\\begin{document}\n\\begin{figure}\n\\lstinline{a\\}\nb%c} \\end{figure}\n\nAfter the block.\n\\end{document}";
        let document = LatexExtractor::build_internal_document(source, false);
        let last = document.elements.last().map(|e| e.text.as_str());
        assert_eq!(last, Some("After the block."));
    }

    #[test]
    fn should_end_an_unclosed_literal_argument_at_a_blank_line() {
        let lines = ["\\begin{figure}", "\\url{a", "", "%\\end{figure}", "B", "\\end{figure}"];
        assert_eq!(utilities::collect_environment(&lines, 0, "figure").1, lines.len());
    }

    #[test]
    fn should_read_repeated_escaped_closing_braces_in_linear_time() {
        let source = "\\path{\\}".repeat(20_000);
        let start = web_time::Instant::now();
        assert_eq!(
            utilities::split_table_rows(&format!("A & {source} \\\\"), &Default::default()).len(),
            1
        );
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn should_read_many_literal_arguments_on_one_line() {
        for argument in ["\\lstinline{a}", "\\path{C:\\}"] {
            let cell = argument.repeat(80_000);
            let start = web_time::Instant::now();
            assert_eq!(
                utilities::split_table_rows(&format!("A & {cell} \\\\\nB & 2 \\\\"), &Default::default()),
                [["A", cell.as_str()], ["B", "2"]],
                "{argument}"
            );
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "{argument}");
        }
    }

    #[test]
    fn should_skip_many_environment_markers_in_literal_text_on_one_line() {
        let line = "\\verb|\\end{tabular}|".repeat(80_000);
        let lines = ["\\begin{tabular}", line.as_str(), "\\end{tabular}", "After."];
        let start = web_time::Instant::now();
        let (content, next) = utilities::collect_environment(&lines, 0, "tabular");
        assert_eq!((content, next), (format!("{line}\n"), 3));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn should_end_rows_at_a_macro_when_the_header_ends_in_a_row_break() {
        let rows = [["Name", "Qty"], ["A", "1 \\nl"], ["B", "2 \\nl"], ["C", "3 \\nl"]];
        let table = "Name & Qty \\\\ \\hline\nA & 1 \\nl\nB & 2 \\nl \\hline\nC & 3 \\nl";
        assert_eq!(tabular_cells(table), rows);
        assert_eq!(
            table_cells_of(&format!(
                "\\begin{{document}}\n\\begin{{table}}\n\\caption{{T}}\n\\begin{{tabular}}{{ll}}\n{table}\n\\end{{tabular}}\n\\end{{table}}\n\\end{{document}}"
            )),
            rows
        );
        assert_eq!(
            tabular_cells("Name & Qty \\\\\nA & 1 \\nl[2pt]\nB & 2 \\\\"),
            [["Name", "Qty"], ["A", "1 \\nl[2pt]"], ["B", "2"]]
        );
        assert_eq!(
            tabular_cells("Name \\\\\nA \\nl\nB \\nl"),
            [["Name"], ["A \\nl"], ["B \\nl"]]
        );
        for end in ["\\nl{}", "\\nl {}", "\\nl[2pt]", "\\nl*"] {
            assert_eq!(
                tabular_cells(&format!(
                    "Name & Qty \\\\\nA & 1 {end}\nB & 2 {end} \\hline\nC & 3 \\\\"
                )),
                [
                    ["Name", "Qty"],
                    ["A", &format!("1 {end}")],
                    ["B", &format!("2 {end}")],
                    ["C", "3"]
                ],
                "{end}"
            );
            assert_eq!(
                tabular_cells(&format!("Name \\\\\nA {end}\nB {end}")),
                [["Name"], [&format!("A {end}")], [&format!("B {end}")]],
                "{end}"
            );
        }
    }

    #[test]
    fn should_end_rows_at_a_macro_when_a_row_starts_with_an_empty_cell() {
        for end in ["\\nl", "\\nl{}"] {
            let (one, two, three) = (format!("1 {end}"), format!("2 {end}"), format!("3 {end}"));
            let group = "\\multirow{2}{*}{A}";
            assert_eq!(
                tabular_cells(&format!("Name & Qty \\\\\n{group} & {one}\n & {two}")),
                [["Name", "Qty"], [group, &one], ["", &two]]
            );
            assert_eq!(
                tabular_cells(&format!(
                    "\\hline\nName & Qty \\\\ \\hline\n{group} & {one}\n & {two} \\hline\nB & {three}"
                )),
                [["Name", "Qty"], [group, &one], ["", &two], ["B", &three]]
            );
            // The last row or the header may be the one that ends in a row break.
            assert_eq!(
                tabular_cells(&format!("Name & Qty {end}\nA & {one}\n & {two}\nB & 3 \\\\")),
                [["Name", &format!("Qty {end}")], ["A", &one], ["", &two], ["B", "3"]]
            );
            // The first row may be a title with fewer cells.
            assert_eq!(
                tabular_cells(&format!(
                    "\\multicolumn{{2}}{{c}}{{T}} \\\\\nA & {one}\n & {two}\nB & {three}"
                )),
                [
                    vec!["\\multicolumn{2}{c}{T}"],
                    vec!["A", &one],
                    vec!["", &two],
                    vec!["B", &three]
                ]
            );
            // Each group of rows may end in a row break.
            assert_eq!(
                tabular_cells(&format!(
                    "Name & Qty \\\\\nA & {one}\n & 2 \\\\\nB & {three}\n & 4 \\\\"
                )),
                [["Name", "Qty"], ["A", &one], ["", "2"], ["B", &three], ["", "4"]]
            );
            assert_eq!(
                tabular_cells(&format!("\\multicolumn{{2}}{{c}}{{T}} \\\\\nA & {one}\n & 2 \\\\")),
                [vec!["\\multicolumn{2}{c}{T}"], vec!["A", &one], vec!["", "2"]]
            );
            // A macro that ends one line of cell text does not hide the one that ends the rows.
            assert_eq!(
                tabular_cells(&format!(
                    "Name & Text \\\\\nA & uses \\LaTeX\nand {one}\n & {two}\nB & {three}"
                )),
                [
                    ["Name", "Text"],
                    ["A", &format!("uses \\LaTeX and {one}")],
                    ["", &two],
                    ["B", &three]
                ]
            );
        }
    }

    #[test]
    fn should_end_rows_at_a_macro_that_also_stands_in_literal_text() {
        for literal in ["\\verb|\\nl|", "\\lstinline{\\nl}"] {
            assert_eq!(
                tabular_cells(&format!("Name & Text \\\\\nA & {literal} \\nl\nB & 2 \\nl")),
                [["Name", "Text"], ["A", &format!("{literal} \\nl")], ["B", "2 \\nl"]],
                "{literal}"
            );
        }
    }

    #[test]
    fn should_not_end_a_row_at_a_macro_that_is_cell_text() {
        for logo in ["\\LaTeX", "\\LaTeX{}"] {
            assert_eq!(
                tabular_cells(&format!("Name & Text \\\\\nA & uses {logo}\nand more \\\\\nB & 2 \\\\")),
                [["Name", "Text"], ["A", &format!("uses {logo} and more")], ["B", "2"]]
            );
        }
        assert_eq!(
            tabular_cells("A & \\yes\n& 1 \\\\\nB & \\yes\n& 2 \\\\"),
            [["A", "\\yes", "1"], ["B", "\\yes", "2"]]
        );
        assert_eq!(
            tabular_cells("Name & Ok & Qty \\\\\nA & \\yes\n& 1 \\\\\nB & \\yes\n& 2 \\\\"),
            [["Name", "Ok", "Qty"], ["A", "\\yes", "1"], ["B", "\\yes", "2"]]
        );
        assert_eq!(
            tabular_cells("Name & Ok & New \\\\\nA & \\yes\n& \\yes"),
            [["Name", "Ok", "New"], ["A", "\\yes", "\\yes"]]
        );
        let head = "\\multicolumn{2}{c}{Name}";
        assert_eq!(
            tabular_cells(&format!("{head} & Qty \\\\\nA & \\yes\n& 1 \\\\")),
            [vec![head, "Qty"], vec!["A", "\\yes", "1"]]
        );
        assert_eq!(
            tabular_cells("Group \\\\\nA & \\yes\n& 1 \\\\"),
            [vec!["Group"], vec!["A", "\\yes", "1"]]
        );
        // Another macro ends the rows, on fewer source lines.
        assert_eq!(
            tabular_cells("Name & Ok & New & Qty \\\\\nA & \\yes\n& \\yes\n& 1 \\nl\nB & \\yes\n& \\yes\n& 2 \\nl"),
            [
                ["Name", "Ok", "New", "Qty"],
                ["A", "\\yes", "\\yes", "1 \\nl"],
                ["B", "\\yes", "\\yes", "2 \\nl"]
            ]
        );
        let title = "\\multicolumn{3}{c}{T}";
        assert_eq!(
            tabular_cells(&format!("{title} \\\\\nA & \\yes\n& 1 \\\\\nB & \\yes\n& 2 \\\\")),
            [vec![title], vec!["A", "\\yes", "1"], vec!["B", "\\yes", "2"]]
        );
        assert_eq!(
            tabular_cells("A & \\yes & 1 \\\\\nB & \\yes\nC & \\yes"),
            [["A", "\\yes", "1"], ["B", "\\yes C", "\\yes"]]
        );
    }

    #[test]
    fn should_keep_empty_cells_of_a_captioned_table() {
        assert_eq!(
            table_cells_of(concat!(
                "\\begin{document}\n\\begin{table}\n\\caption{Budget}\n\\begin{tabular}{lll}\n",
                "Legal & & 7 \\\\\n\\end{tabular}\n\\end{table}\n\\end{document}",
            )),
            [["Legal", "", "7"]]
        );
    }

    #[test]
    fn should_keep_parenthesized_text_after_row_break() {
        assert_eq!(
            tabular_cells("\\makecell{Mean\\\\(SD)} & N \\\\\nA & 1 \\\\(a) & 2 \\\\"),
            [["\\makecell{Mean (SD)}", "N"], ["A", "1"], ["(a)", "2"]]
        );
    }
}
