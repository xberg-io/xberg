//! Utility functions for LaTeX parsing.
//!
//! This module contains helper functions for text cleaning, brace extraction,
//! and other common operations used throughout the LaTeX parser.

use std::ops::Range;

/// The content between the braces of the first `command` in `text`, as written, with its commands.
pub(crate) fn extract_braced_raw(text: &str, command: &str) -> Option<String> {
    let pattern = format!("\\{}{{", command);
    if let Some(start) = text.find(&pattern) {
        let after = &text[start + pattern.len()..];
        let mut depth = 1;
        let mut content = String::new();

        let mut chars = after.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => {
                    content.push(ch);
                    content.extend(chars.next());
                }
                '{' => {
                    depth += 1;
                    content.push(ch);
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(content);
                    }
                    content.push(ch);
                }
                _ => content.push(ch),
            }
        }
    }
    None
}

/// Extracts environment name from a \begin{} statement.
///
/// Example: `\begin{itemize}` returns "itemize"
/// Also handles `\begin {itemize}` (with space).
pub(crate) fn extract_env_name(line: &str) -> Option<String> {
    let line = CommentState::default().code_line(line).text;
    let start = line.find("\\begin{").or_else(|| line.find("\\begin {"))?;
    let brace_pos = line[start..].find('{')?;
    let after = &line[start + brace_pos + 1..];
    let end = after.find('}')?;
    Some(after[..end].to_string())
}

/// Cleans LaTeX text by removing escape sequences.
///
/// Handles common LaTeX escape sequences like \\&, \\#, \\\_, etc.
pub(crate) fn clean_text(text: &str) -> String {
    tie_to_nbsp(&resolve_text_symbols(text))
        .replace("\\\\", "\n")
        .replace("\\&", "&")
        .replace("\\#", "#")
        .replace("\\_", "_")
        .replace("\\{", "{")
        .replace("\\}", "}")
        .replace("\\%", "%")
        .trim()
        .to_string()
}

/// The combining mark an accent command puts on its letter, as in `\'e` or `\c{c}`. ~keep
fn accent_mark(command: &str) -> Option<char> {
    Some(match command {
        "`" => '\u{300}',
        "'" => '\u{301}',
        "^" => '\u{302}',
        "~" => '\u{303}',
        "=" => '\u{304}',
        "u" => '\u{306}',
        "." => '\u{307}',
        "\"" => '\u{308}',
        "r" => '\u{30A}',
        "H" => '\u{30B}',
        "v" => '\u{30C}',
        "d" => '\u{323}',
        "c" => '\u{327}',
        "k" => '\u{328}',
        "b" => '\u{331}',
        _ => return None,
    })
}

/// Letters that LaTeX writes as a command, such as `\ss` or `\o`. ~keep
fn letter_command(command: &str) -> Option<char> {
    Some(match command {
        "ss" => 'ß',
        "o" => 'ø',
        "O" => 'Ø',
        "ae" => 'æ',
        "AE" => 'Æ',
        "oe" => 'œ',
        "OE" => 'Œ',
        "aa" => 'å',
        "AA" => 'Å',
        "l" => 'ł',
        "L" => 'Ł',
        "i" => 'ı',
        "j" => 'ȷ',
        _ => return None,
    })
}

/// Bytes of spaces and tabs at the start of `text`, which TeX skips after a command word. ~keep
fn skipped_spaces(text: &str) -> usize {
    text.len() - text.trim_start_matches([' ', '\t']).len()
}

/// The letter an accent applies to, with the bytes it takes: a letter, or `\i` / `\j` for an
/// undotted i or j, bare or alone in braces. Only a few bytes are looked at, so an unclosed
/// brace never makes the scan run to the end of the text. ~keep
fn accent_argument(text: &str) -> Option<(char, usize)> {
    let (inner, braced) = match text.strip_prefix('{') {
        Some(inner) => (inner, true),
        None => (text, false),
    };
    let dotless = [("\\i", 'i'), ("\\j", 'j')].into_iter().find(|(command, _)| {
        inner
            .strip_prefix(command)
            .is_some_and(|after| !after.starts_with(|c: char| c.is_ascii_alphabetic()))
    });
    let (base, mut len) = match dotless {
        Some((command, letter)) => (letter, command.len()),
        None => {
            let letter = inner.chars().next().filter(|c| c.is_alphabetic())?;
            (letter, letter.len_utf8())
        }
    };
    if braced {
        return inner[len..].starts_with('}').then_some((base, len + 2));
    }
    if dotless.is_some() {
        len += skipped_spaces(&inner[len..]);
    }
    Some((base, len))
}

/// The text that an accent command (`\"o`, `\'{e}`, `\c c`, `\'\i`), a letter command (`\ss`,
/// `\o`) or a control space (`\ `) at the start of `text` prints, with the bytes it takes. ~keep
fn symbol_command(text: &str) -> Option<(String, usize)> {
    let after = text.strip_prefix('\\')?;
    if after.starts_with(' ') {
        return Some((" ".to_string(), 2));
    }
    let word_len = after.len() - after.trim_start_matches(|c: char| c.is_ascii_alphabetic()).len();
    let command_len = if word_len > 0 {
        word_len
    } else {
        after.chars().next()?.len_utf8()
    };
    let command = &after[..command_len];
    let after_command = &after[command_len..];
    if let Some(mark) = accent_mark(command) {
        let skip = if word_len > 0 { skipped_spaces(after_command) } else { 0 };
        let (base, len) = accent_argument(&after_command[skip..])?;
        let printed = match unicode_normalization::char::compose(base, mark) {
            Some(composed) => composed.to_string(),
            None => [base, mark].iter().collect(),
        };
        return Some((printed, 1 + command_len + skip + len));
    }
    if word_len == 0 {
        return None;
    }
    let letter = letter_command(command)?;
    let terminator = if after_command.starts_with("{}") {
        2
    } else {
        skipped_spaces(after_command)
    };
    Some((letter.to_string(), 1 + command_len + terminator))
}

fn opening_argument_len(text: &str) -> usize {
    let spaces = text.len() - text.trim_start_matches(char::is_whitespace).len();
    if text[spaces..].starts_with('{') { spaces + 1 } else { 0 }
}

fn math_span_len(text: &str) -> Option<usize> {
    let (open, close) = [("$$", "$$"), ("$", "$"), ("\\[", "\\]"), ("\\(", "\\)")]
        .into_iter()
        .find(|(open, _)| text.starts_with(open))?;
    let mut escaped = false;
    for (index, ch) in text[open.len()..].char_indices() {
        if !escaped && text[open.len() + index..].starts_with(close) {
            return Some(open.len() + index + close.len());
        }
        escaped = ch == '\\' && !escaped;
    }
    Some(text.len())
}

/// Link targets are literal; only the following `\href` label may decode text symbols. ~keep
fn url_span_len(text: &str) -> Option<usize> {
    let command = ["\\url", "\\href"].into_iter().find(|command| {
        text.strip_prefix(command)
            .is_some_and(|after| !after.starts_with(|c: char| c.is_ascii_alphabetic()))
    })?;
    let argument = opening_argument_len(&text[command.len()..]);
    if argument == 0 {
        return None;
    }
    let start = command.len() + argument;
    let Some(len) = literal_group_len(&text[start..], false) else {
        return Some(text.len());
    };
    let end = start + len;
    Some(if command == "\\href" {
        end + opening_argument_len(&text[end..])
    } else {
        end
    })
}

/// Preserve an argument's opening brace so a sole accent does not erase its command syntax. ~keep
fn unchanged_command_len(text: &str) -> usize {
    let after = &text[1..];
    let word_len = after.len() - after.trim_start_matches(|c: char| c.is_ascii_alphabetic()).len();
    let command_len = if word_len > 0 {
        word_len
    } else {
        after.chars().next().map_or(0, char::len_utf8)
    };
    let argument = if word_len > 0 {
        opening_argument_len(&after[command_len..])
    } else {
        0
    };
    1 + command_len + argument
}

/// Standalone symbol groups collapse, while command arguments, math, URLs and verbatim keep
/// the syntax their downstream parsers require. ~keep
pub(crate) fn resolve_text_symbols(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while let Some(offset) = text[index..].find(['\\', '$', '{']) {
        out.push_str(&text[index..index + offset]);
        index += offset;
        let rest = &text[index..];
        if let Some(len) = math_span_len(rest)
            .or_else(|| verb_span_len(rest))
            .or_else(|| url_span_len(rest))
        {
            out.push_str(&rest[..len]);
            index += len;
            continue;
        }
        if let Some(group) = rest.strip_prefix('{') {
            match symbol_command(group) {
                Some((printed, len)) if group[len..].starts_with('}') => {
                    out.push_str(&printed);
                    index += len + 2;
                }
                _ => {
                    out.push('{');
                    index += 1;
                }
            }
            continue;
        }
        if let Some((printed, len)) = symbol_command(rest) {
            out.push_str(&printed);
            index += len;
            continue;
        }
        let len = unchanged_command_len(rest);
        out.push_str(&rest[..len]);
        index += len;
    }
    out.push_str(&text[index..]);
    out
}

/// `\~` is an accent command, so only unescaped ties become no-break spaces. ~keep
fn tie_to_nbsp(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut escaped = false;
    let mut verbatim_end = 0;
    for (index, ch) in text.char_indices() {
        if index < verbatim_end {
            out.push(ch);
            continue;
        }
        if ch == '\\'
            && !escaped
            && let Some(len) = verb_span_len(&text[index..])
        {
            verbatim_end = index + len;
            out.push(ch);
            continue;
        }
        if ch == '~' && !escaped {
            out.push('\u{a0}');
        } else {
            out.push(ch);
        }
        escaped = ch == '\\' && !escaped;
    }
    out
}

/// Match the inline parser's `\verb` delimiter rules so its literal contents survive. ~keep
fn verb_span_len(text: &str) -> Option<usize> {
    let after_verb = text.strip_prefix("\\verb")?;
    let delim = after_verb.chars().next()?;
    if delim.is_alphabetic() || matches!(delim, '{' | '\n') {
        return None;
    }
    let end = after_verb[delim.len_utf8()..].find(delim)?;
    Some("\\verb".len() + 2 * delim.len_utf8() + end)
}

/// Length of a `\verb|...|` span or of its starred form `\verb*|...|`, whose delimiter follows the star.
fn starred_verb_span_len(text: &str) -> Option<usize> {
    let Some(after_star) = text.strip_prefix("\\verb*") else {
        return verb_span_len(text);
    };
    let delim = after_star.chars().next()?;
    let end = after_star[delim.len_utf8()..].find(delim)?;
    Some("\\verb*".len() + 2 * delim.len_utf8() + end)
}

/// How a command with a literal argument, in which `%` starts no comment, writes that argument.
enum LiteralArgument {
    /// In braces. The length runs up to and including the opening brace.
    Braced(usize),
    /// Between two equal characters on one line, as in `\url|...|`. The length is that of the whole command.
    Delimited(usize),
    /// After the end of `text`, on a later source line. The string is the part to remember until then. Of an
    /// open option it holds only the brackets and braces that are not closed yet.
    OnNextLine(String),
}

/// The literal argument of the command at the start of `text`. `\verb` is read by [`starred_verb_span_len`],
/// unless a line break stands before its delimiter.
fn literal_argument(text: &str) -> Option<LiteralArgument> {
    let after = text.strip_prefix('\\')?;
    let name_len = after.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(after.len());
    let (name, tail) = after.split_at(name_len);
    let after_break = skip_line_break(tail);
    let splits_verb = name == "verb" && (tail.trim().is_empty() || after_break.len() < tail.len());
    let tail = after_break;
    let options: &[&str] = match name {
        "url" | "path" | "nolinkurl" => &[],
        "verb" if splits_verb => &[],
        "href" | "lstinline" | "mintinline" => &["["],
        "Verb" => &["*", "["],
        _ => return None,
    };
    let mut argument = skip_literal_options(tail, options);
    if !options.is_empty()
        && let Some(OptionEnd::Open(groups)) = scan_option(argument.trim_start_matches([' ', '\t']), '[', ']')
    {
        let command = text[..text.len() - argument.len()].trim_end();
        return Some(LiteralArgument::OnNextLine(format!("{command}{groups}")));
    }
    if name == "mintinline" && !starts_after_line(argument) {
        argument = skip_line_break(skip_option(argument, '{', '}')?);
    }
    if starts_after_line(argument) {
        let command = text[..text.len() - argument.len()].trim_end();
        return Some(LiteralArgument::OnNextLine(command.to_string()));
    }
    if let Some(inner) = argument.trim_start_matches([' ', '\t']).strip_prefix('{') {
        return Some(LiteralArgument::Braced(text.len() - inner.len()));
    }
    // TikZ has a `\path` of its own, which goes on with `(`, `[` or a space.
    let delim = argument
        .chars()
        .next()
        .filter(|c| c.is_ascii_punctuation() && !"}[(\\%&#$".contains(*c))?;
    let inner = &argument[1..];
    let closing = &inner[inner.find([delim, '\n'])?..];
    let rest = closing.strip_prefix(delim)?;
    Some(LiteralArgument::Delimited(text.len() - rest.len()))
}

/// Skips one line break, which may stand between a command and its argument. A blank line may not.
fn skip_line_break(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
        .strip_prefix('\n')
        .map_or(text, |next| next.trim_start_matches([' ', '\t']))
}

/// Whether nothing but a comment is left on the source line of `text`.
fn starts_after_line(text: &str) -> bool {
    let rest = text.trim_start();
    rest.is_empty() || rest.starts_with('%')
}

/// Skips the options before a literal argument and one line break after each.
fn skip_literal_options<'a>(text: &'a str, options: &[&str]) -> &'a str {
    options.iter().fold(text, |rest, option| {
        let next = skip_command_arguments(rest, option);
        if next.len() < rest.len() {
            skip_line_break(next)
        } else {
            rest
        }
    })
}

/// Length of the span at the start of `text` that is literal up to a closing delimiter, such as `\verb|...|`.
fn delimited_span_len(text: &str) -> Option<usize> {
    starred_verb_span_len(text).or_else(|| match literal_argument(text)? {
        LiteralArgument::Delimited(len) => Some(len),
        LiteralArgument::Braced(_) | LiteralArgument::OnNextLine(_) => None,
    })
}

/// Length of the command at the start of `text` with its literal argument, such as `\url{a&b}`.
/// `literals_close` stops the search for braced arguments once one is not closed up to the end of the body,
/// which keeps the scan linear.
pub(super) fn literal_span_len(text: &str, in_group: bool, literals_close: &mut bool) -> Option<usize> {
    if let Some(len) = delimited_span_len(text) {
        return Some(len);
    }
    if !*literals_close {
        return None;
    }
    let Some(LiteralArgument::Braced(open)) = literal_argument(text) else {
        return None;
    };
    let len = literal_group_len(&text[open..], in_group).map(|len| open + len);
    *literals_close = len.is_some();
    len
}

/// Comment parsing state retained across physical source lines. ~keep
#[derive(Default)]
pub(super) struct CommentState {
    /// The braces of a literal argument that goes on over the next source line.
    argument: Option<LiteralBraces>,
    /// A command at the end of the last source line, whose literal argument may start on the next one.
    pending: String,
    /// The literal text of the last source line, in order.
    literals: Vec<Range<usize>>,
    /// The line, as counted by [`Self::code_line_of`], on which the open argument is closed.
    closes_on: usize,
    /// Set in a paragraph with an argument that is never closed.
    unclosed: bool,
}

/// A source line without its comment.
struct CodeLine<'a> {
    text: &'a str,
    /// The spans of `text` that are literal, so a `\begin` or `\end` in them is only printed.
    literals: Vec<Range<usize>>,
}

impl CodeLine<'_> {
    fn is_literal(&self, index: usize) -> bool {
        let next = self.literals.partition_point(|literal| literal.end <= index);
        self.literals.get(next).is_some_and(|literal| literal.start <= index)
    }

    /// Byte offset of the first `needle` outside literal text.
    fn find(&self, needle: &str) -> Option<usize> {
        let mut found = self.text.match_indices(needle).map(|(index, _)| index);
        found.find(|index| !self.is_literal(*index))
    }

    /// Byte offset of each `\begin{env_name}` (`true`) and `\end{env_name}` (`false`) outside literal text.
    fn markers(&self, env_name: &str) -> impl Iterator<Item = (usize, bool)> {
        let argument = format!("{{{env_name}}}");
        self.text.match_indices('\\').filter_map(move |(index, _)| {
            let command = &self.text[index + 1..];
            let (rest, opens) = match command.strip_prefix("begin") {
                Some(rest) => (rest, true),
                None => (command.strip_prefix("end")?, false),
            };
            let is_marker = rest.strip_prefix(' ').unwrap_or(rest).starts_with(&argument);
            (is_marker && !self.is_literal(index)).then_some((index, opens))
        })
    }
}

impl CommentState {
    /// Scan newly appended text only; rescanning the growing paragraph is quadratic. ~keep
    pub(super) fn strip_new_comment(&mut self, text: &mut String, start: usize) -> bool {
        match self.comment_start(&text[start..]) {
            Some(index) => {
                text.truncate(start + index);
                true
            }
            None => false,
        }
    }

    /// The part of the next source line before its comment.
    fn code_line<'a>(&mut self, line: &'a str) -> CodeLine<'a> {
        CodeLine {
            text: self.comment_start(line).map_or(line, |index| &line[..index]),
            literals: std::mem::take(&mut self.literals),
        }
    }

    /// [`Self::code_line`] for line `index` of `lines`. An argument that is not closed before the paragraph
    /// ends is code, so it hides no marker. No other argument of that paragraph is then looked up, which keeps
    /// the scan linear.
    fn code_line_of<'a>(&mut self, lines: &[&'a str], index: usize) -> CodeLine<'a> {
        if lines[index].trim().is_empty() {
            self.unclosed = false;
        }
        let mut code = self.code_line(lines[index]);
        if let Some(braces) = &self.argument
            && (self.unclosed || index >= self.closes_on)
        {
            let rest = &lines[index + 1..];
            match (!self.unclosed).then(|| braces.closing_line(rest)).flatten() {
                Some(offset) => self.closes_on = index + 1 + offset,
                None => {
                    self.unclosed = true;
                    self.argument = None;
                    // The open argument is the last literal text of its line.
                    code.literals.pop();
                }
            }
        }
        code
    }

    /// Where the comment of the next source line starts. A literal argument may go on from the line
    /// before, but not past a blank line, where TeX ends it with an error.
    fn comment_start(&mut self, text: &str) -> Option<usize> {
        let pending = std::mem::take(&mut self.pending);
        self.literals.clear();
        if text.trim().is_empty() {
            self.argument = None;
            return None;
        }
        if pending.is_empty() {
            return self.scan(text);
        }
        // The pending command has no comment of its own, so one found here is in `text`.
        let start = pending.len() + 1;
        let comment = self.scan(&format!("{pending}\n{text}"));
        for literal in &mut self.literals {
            *literal = literal.start.saturating_sub(start)..literal.end.saturating_sub(start);
        }
        comment.map(|index| index - start)
    }

    fn scan(&mut self, text: &str) -> Option<usize> {
        let mut escaped = false;
        let mut verbatim_end = 0;
        if let Some(mut braces) = self.argument.take() {
            let LineClose::At(len) = braces.close(text, false) else {
                self.argument = Some(braces);
                self.literals.push(0..text.len());
                return None;
            };
            verbatim_end = len;
            self.literals.push(0..len);
        }
        for (index, ch) in text.char_indices() {
            if index < verbatim_end {
                continue;
            }
            if ch == '\\'
                && !escaped
                && let Some(len) = starred_verb_span_len(&text[index..])
            {
                verbatim_end = index + len;
                self.literals.push(index..verbatim_end);
                continue;
            }
            if ch == '\\'
                && !escaped
                && let Some(argument) = literal_argument(&text[index..])
            {
                match argument {
                    LiteralArgument::Braced(open) => {
                        let start = index + open;
                        let mut braces = LiteralBraces::default();
                        let LineClose::At(len) = braces.close(&text[start..], false) else {
                            self.argument = Some(braces);
                            self.literals.push(index..text.len());
                            return None;
                        };
                        verbatim_end = start + len;
                        self.literals.push(index..verbatim_end);
                    }
                    LiteralArgument::Delimited(len) => {
                        verbatim_end = index + len;
                        self.literals.push(index..verbatim_end);
                    }
                    LiteralArgument::OnNextLine(_) => {
                        // A `%` here, also one inside an option, starts a comment, and the command goes on after it.
                        let comment = unescaped_percent(&text[index..]).map(|percent| index + percent);
                        let command = &text[index..comment.unwrap_or(text.len())];
                        if let Some(LiteralArgument::OnNextLine(pending)) = literal_argument(command) {
                            self.pending = pending;
                        }
                        return comment;
                    }
                }
                continue;
            }
            if ch == '%' && !escaped {
                return Some(index);
            }
            escaped = ch == '\\' && !escaped;
        }
        None
    }
}

/// Byte offset of the first `marker` of a source line outside its comment and literal text.
pub(super) fn find_marker(line: &str, marker: &str) -> Option<usize> {
    CommentState::default().code_line(line).find(marker)
}

/// Byte offset of each `marker` of a source line outside its comment and literal text.
pub(super) fn find_markers(line: &str, marker: &str) -> Vec<usize> {
    let code = CommentState::default().code_line(line);
    let offsets = code.text.match_indices(marker).map(|(index, _)| index);
    offsets.filter(|index| !code.is_literal(*index)).collect()
}

/// Byte offset of the first `%` that no backslash escapes.
fn unescaped_percent(text: &str) -> Option<usize> {
    let mut escaped = false;
    text.char_indices().find_map(|(index, ch)| {
        let found = ch == '%' && !escaped;
        escaped = ch == '\\' && !escaped;
        found.then_some(index)
    })
}

/// Splits the body of a table environment into rows of source cell text.
///
/// `&` ends a cell and `\\`, `\tabularnewline`, `\cr` or `\endline` ends a row, wherever the source lines
/// break. Inside braces, a nested environment, `\verb` or `\url|...|` they belong to the cell, and `\&` is a
/// literal ampersand. Empty cells are kept, so the values after them stay in their column, and a
/// row whose cells are all empty is dropped.
///
/// A macro of the document, such as `\nl`, may end the rows too. In a body without any row break the source
/// lines are the rows. In one that also has a row break, for example after the header, the macro that ends
/// the lines ends a row if the rows are too wide without it or if the last one ends in it. One that stands
/// before a line that starts with `&` may also be the last word of a cell, so there only the width counts.
///
/// A macro that the document defines is not guessed at: one in `macros` that is a row break ends a row
/// wherever it stands, and one that is not is cell text.
pub(crate) fn split_table_rows(content: &str, macros: &DefinedMacros) -> Vec<Vec<String>> {
    let source = strip_table_comments(content);
    let Some(rows) = split_rows(&source, RowEnd::Break, macros) else {
        return split_rows(&source, RowEnd::Line, macros).unwrap_or_default();
    };
    let Some((name, line_ends)) = row_end_macro(&source, macros) else {
        return rows;
    };
    let rows_at_macro = split_rows(&source, RowEnd::Macro(name), macros).unwrap_or_default();
    let width = |rows: &[Vec<String>]| rows.iter().map(Vec::len).max();
    let is_narrower = width(&rows_at_macro) < width(&rows);
    let ends_in_macro = rows
        .last()
        .and_then(|row| row.last()?.rsplit_once(name))
        .is_some_and(|(before, after)| before.ends_with('\\') && skip_row_end_macro_arguments(after).is_empty());
    let ends_rows = if line_ends.before_ampersand == 0 {
        is_narrower || ends_in_macro
    } else if line_ends.before_other == 0 {
        // Each line may go on in the next cell, unless only that gives a row more columns than the first one.
        let columns = rows.first().map(|row| column_count(row));
        width(&rows) > columns && width(&rows_at_macro) <= columns
    } else {
        is_narrower
    };
    if ends_rows { rows_at_macro } else { rows }
}

/// The macros that a document defines without arguments, each with whether it is a row break.
pub(crate) type DefinedMacros = ahash::AHashMap<String, bool>;

/// The macros of `source` that are a row break with nothing but rules after it, such as
/// `\newcommand{\nl}{\\ \hline}`, or that hold text. One whose body goes on with another command is left out.
pub(crate) fn defined_macros(source: &str) -> DefinedMacros {
    let source = strip_table_comments(source);
    let mut macros = DefinedMacros::default();
    for definition in ["\\newcommand", "\\renewcommand", "\\providecommand", "\\def"] {
        for (index, _) in source.match_indices(definition) {
            let rest = &source[index + definition.len()..];
            let rest = rest.strip_prefix('*').unwrap_or(rest).trim_start();
            let (braced, rest) = match rest.strip_prefix('{') {
                Some(rest) => (true, rest.trim_start()),
                None => (false, rest),
            };
            let Some(rest) = rest.strip_prefix('\\') else {
                continue;
            };
            let (name, rest) = rest.split_at(rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len()));
            let rest = rest.trim_start();
            let body = if braced { rest.strip_prefix('}') } else { Some(rest) }
                .and_then(|rest| rest.trim_start().strip_prefix('{'));
            if let Some(is_row_break) = body.and_then(is_row_break_body)
                && !name.is_empty()
            {
                *macros.entry(name.to_string()).or_default() |= is_row_break;
            }
        }
    }
    macros
}

/// Whether `body`, up to the brace that closes it, is a row break followed only by rules. `None` if it goes
/// on with another command, whose effect is not known.
fn is_row_break_body(body: &str) -> Option<bool> {
    let mut rest = body.trim_start();
    let mut breaks = false;
    while let Some(after) = rest.strip_prefix('\\') {
        let name_len = after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len())
            .max(after.chars().next().map_or(0, char::len_utf8));
        let (name, tail) = after.split_at(name_len);
        rest = if ROW_BREAKS.contains(&name) {
            breaks = true;
            skip_row_break_length(tail)
        } else {
            let arguments = row_separator_arguments(name).filter(|_| breaks)?;
            skip_command_arguments(tail, arguments)
        }
        .trim_start();
    }
    Some(breaks && rest.starts_with('}'))
}

/// How many columns a row spans. A `\multicolumn{3}` cell counts as three.
fn column_count(row: &[String]) -> usize {
    row.iter()
        .map(|cell| {
            cell.split_once("\\multicolumn{")
                .and_then(|(_, span)| span.split_once('}')?.0.trim().parse::<u8>().ok())
                .map_or(1, usize::from)
        })
        .sum()
}

/// What ends a table row.
#[derive(Clone, Copy, PartialEq)]
enum RowEnd<'a> {
    /// A row break of LaTeX.
    Break,
    /// A row break or the end of a source line.
    Line,
    /// A row break or this macro.
    Macro(&'a str),
}

/// How many source lines of a table body end in a macro, by what the next line starts with. The order
/// puts the macro that is most likely to end the rows last.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct LineEnds {
    /// The next line does not start with `&`, or there is none.
    before_other: usize,
    /// The next line starts with `&`: it goes on with the row, or the first cell of its own row is empty.
    before_ampersand: usize,
}

impl LineEnds {
    /// Counts one more macro, which `text` follows. `None` if the macro does not end its source line. A
    /// command that stands between rows may follow it there.
    fn add(mut self, text: &str) -> Option<Self> {
        let text = skip_row_end_macro_arguments(text).trim_start_matches([' ', '\t']);
        let next = text.trim_start();
        let is_separator = next.strip_prefix('\\').is_some_and(|command| {
            let name_len = command
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(command.len());
            row_separator_arguments(&command[..name_len]).is_some()
        });
        if !is_separator && !next.is_empty() && !text.starts_with('\n') {
            return None;
        }
        if next.starts_with('&') {
            self.before_ampersand += 1;
        } else {
            self.before_other += 1;
        }
        Some(self)
    }
}

/// The macro that ends the most source lines of a table body and may end its rows. One that also stands
/// elsewhere is cell text.
fn row_end_macro<'a>(source: &'a str, macros: &DefinedMacros) -> Option<(&'a str, LineEnds)> {
    let mut line_ends: Vec<(&str, Option<LineEnds>)> = Vec::new();
    let mut slots: ahash::AHashMap<&str, usize> = ahash::AHashMap::new();
    let mut rest = source;
    let mut literals_close = true;
    while let Some(start) = rest.find('\\') {
        if let Some(len) = literal_span_len(&rest[start..], false, &mut literals_close) {
            rest = &rest[start + len..];
            continue;
        }
        let after = &rest[start + 1..];
        let name_len = after.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(after.len());
        let (name, tail) = after.split_at(name_len);
        if name.is_empty() {
            rest = &after[after.chars().next().map_or(0, char::len_utf8)..];
            continue;
        }
        rest = tail;
        if ROW_BREAKS.contains(&name)
            || row_separator_arguments(name).is_some()
            || styles_cell_text(name)
            || macros.contains_key(name)
        {
            continue;
        }
        let slot = *slots.entry(name).or_insert_with(|| {
            line_ends.push((name, Some(LineEnds::default())));
            line_ends.len() - 1
        });
        let ends = &mut line_ends[slot].1;
        *ends = ends.and_then(|ends| ends.add(tail));
    }
    line_ends
        .into_iter()
        .filter_map(|(name, ends)| Some((name, ends?)))
        .max_by_key(|(_, ends)| *ends)
}

/// The rows of a table body without comments. With [`RowEnd::Break`] a body that has no row break gives `None`.
fn split_rows(source: &str, row_end: RowEnd, macros: &DefinedMacros) -> Option<Vec<Vec<String>>> {
    let mut has_row_break = row_end != RowEnd::Break;
    let mut literals_close = true;
    let mut rows = Vec::new();
    let mut row = vec![String::new()];
    let mut braces = 0_usize;
    let mut group_start = 0;
    let mut environments = 0_usize;
    let mut rest = source;
    while let Some(ch) = rest.chars().next() {
        let nested = braces > 0 || environments > 0;
        if let Some(len) = literal_span_len(rest, braces > 0, &mut literals_close) {
            push_to_cell(&mut row, &rest[..len]);
            rest = &rest[len..];
            continue;
        }
        if ch != '\\' {
            rest = &rest[ch.len_utf8()..];
            match ch {
                '{' => {
                    if braces == 0 {
                        group_start = row.last().map_or(0, String::len);
                    }
                    braces += 1;
                }
                '}' => braces = braces.saturating_sub(1),
                _ => {}
            }
            match ch {
                '&' if !nested => row.push(String::new()),
                '\n' if !nested && row_end == RowEnd::Line => finish_table_row(&mut rows, &mut row),
                _ if ch.is_ascii_whitespace() => push_space_to_cell(&mut row, ch == '\n'),
                _ => push_to_cell(&mut row, ch.encode_utf8(&mut [0; 4])),
            }
            // This brace closes a column specification that started on the `\begin` line or on the next one.
            if ch == '}'
                && rows.is_empty()
                && row.len() == 1
                && (!nested || braces + environments == 0 && is_specification_line(&row[0], group_start, rest))
            {
                finish_table_row(&mut rows, &mut row);
            }
            continue;
        }

        let after = &rest[1..];
        let name_len = after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len())
            .max(after.chars().next().map_or(0, char::len_utf8));
        let (name, tail) = after.split_at(name_len);
        if !nested
            && row.len() == 1
            && row[0].trim().is_empty()
            && macros.get(name) != Some(&true)
            && let Some(len) = lone_command_line_len(rest)
        {
            push_to_cell(&mut row, &rest[..len]);
            finish_table_row(&mut rows, &mut row);
            rest = &rest[len..];
            continue;
        }
        rest = tail;
        if !nested && macros.get(name) == Some(&true) {
            has_row_break = true;
            rest = skip_row_end_macro_arguments(tail);
            finish_table_row(&mut rows, &mut row);
            continue;
        }
        has_row_break |= !nested && ROW_BREAKS.contains(&name);
        match name {
            "\\" => {
                rest = skip_row_break_length(tail);
                if nested {
                    push_space_to_cell(&mut row, false);
                } else {
                    finish_table_row(&mut rows, &mut row);
                }
            }
            "&" => push_to_cell(&mut row, "&"),
            // The macro stays in its cell, as its meaning is not known.
            _ if !nested && row_end == RowEnd::Macro(name) => {
                let next = skip_row_end_macro_arguments(tail);
                push_to_cell(
                    &mut row,
                    &source[source.len() - after.len() - 1..source.len() - next.len()],
                );
                rest = next;
                finish_table_row(&mut rows, &mut row);
            }
            "tabularnewline" if !nested => {
                rest = skip_row_break_length(tail);
                finish_table_row(&mut rows, &mut row);
            }
            "cr" | "crcr" | "endline" if !nested => finish_table_row(&mut rows, &mut row),
            // A `longtable` row that ends in `\kill` only sets the column widths and is not printed.
            "kill" if !nested => row = vec![String::new()],
            // The character after the backquote is a number here, so in \char`{ the brace opens no group and in
            // \char`\\ the backslashes end no row.
            "char" if tail.trim_start().starts_with('`') => {
                let code = tail.trim_start();
                let character = ["{", "}", "\\\\"].into_iter().find(|c| code[1..].starts_with(c));
                let (code, after_code) = code.split_at(1 + character.map_or(0, str::len));
                push_to_cell(&mut row, "\\char");
                push_to_cell(&mut row, code);
                rest = after_code;
            }
            // These stay inside a row and print nothing.
            "vspace" => rest = skip_command_arguments(tail, "*{"),
            "label" => rest = skip_command_arguments(tail, "{"),
            "rowcolor" => rest = skip_command_arguments(tail, "[{[["),
            "rowcolors" => rest = skip_command_arguments(tail, "*[{{{"),
            // Pandoc wraps header cells in a `minipage`; only its text is cell text.
            "begin" if tail.starts_with("{minipage}") => {
                environments += 1;
                rest = skip_command_arguments(&tail["{minipage}".len()..], "[[[{");
                rest = ["\\raggedright", "\\raggedleft", "\\centering"]
                    .iter()
                    .find_map(|alignment| rest.strip_prefix(alignment))
                    .unwrap_or(rest);
            }
            "end" if tail.starts_with("{minipage}") => {
                environments = environments.saturating_sub(1);
                rest = &tail["{minipage}".len()..];
            }
            _ => {
                if let Some(arguments) = row_separator_arguments(name)
                    && !nested
                {
                    finish_table_row(&mut rows, &mut row);
                    rest = skip_command_arguments(tail, arguments);
                    continue;
                }
                match name {
                    "begin" => environments += 1,
                    "end" => environments = environments.saturating_sub(1),
                    _ => {}
                }
                push_to_cell(&mut row, "\\");
                push_to_cell(&mut row, name);
            }
        }
    }
    finish_table_row(&mut rows, &mut row);
    has_row_break.then_some(rows)
}

/// The commands that end a table row.
const ROW_BREAKS: [&str; 5] = ["\\", "tabularnewline", "cr", "crcr", "endline"];

/// The braces that are open in a literal argument. A backslash may be literal there, as in `\path{C:\dir\}`,
/// or escape a brace, as in `\lstinline{\{}`, so both readings are counted.
struct LiteralBraces {
    literal: usize,
    escaped: usize,
}

impl Default for LiteralBraces {
    /// The argument with only its opening brace read.
    fn default() -> Self {
        Self { literal: 1, escaped: 1 }
    }
}

impl LiteralBraces {
    /// The first of `lines`, before a blank one, on which the argument ends.
    fn closing_line(&self, lines: &[&str]) -> Option<usize> {
        let mut braces = Self {
            literal: self.literal,
            escaped: self.escaped,
        };
        let mut paragraph = lines.iter().take_while(|line| !line.trim().is_empty());
        paragraph.position(|line| matches!(braces.close(line, false), LineClose::At(_)))
    }

    /// Reads `text` up to the end of its first line.
    /// A brace that closes the argument with escapes counts first, but with `in_group` the first closing brace
    /// of either reading does, since a later one on the line may close the group around the command. A `%`
    /// after a space starts a comment once the literal reading has closed. When that reading closes at the end
    /// of a line, the next line is read too, for the brace that closes the argument with escapes.
    fn close(&mut self, text: &str, in_group: bool) -> LineClose {
        let carried = self.literal == 0;
        let mut after_space = true;
        let mut content_end = 0;
        let mut literal_end = None;
        let mut is_escaped = false;
        let mut read = text.len();
        for (index, ch) in text.char_indices() {
            if ch == '%' && !is_escaped && after_space && (carried || literal_end.is_some()) {
                content_end = index + 1;
                break;
            }
            after_space = ch.is_whitespace();
            if !after_space {
                content_end = index + ch.len_utf8();
            }
            match ch {
                '\n' => {
                    read = index + 1;
                    break;
                }
                '{' => {
                    self.literal += 1;
                    self.escaped += usize::from(!is_escaped);
                }
                '}' => {
                    self.literal = self.literal.saturating_sub(1);
                    self.escaped -= usize::from(!is_escaped);
                }
                _ => {}
            }
            is_escaped = ch == '\\' && !is_escaped;
            if self.escaped == 0 {
                return LineClose::At(index + 1);
            }
            if !carried && self.literal == 0 && literal_end.is_none() {
                literal_end = Some(index + 1);
            }
            // The depth limit keeps the search past `literal_end` linear, as for options.
            if literal_end.is_some() && (in_group || self.escaped > MAX_OPTION_DEPTH) {
                break;
            }
        }
        match literal_end {
            _ if carried => LineClose::At(0),
            Some(end) if in_group || end != content_end => LineClose::At(end),
            _ => LineClose::Open { read, literal_end },
        }
    }
}

/// What one source line does to an open literal argument.
enum LineClose {
    /// The argument ends after this many bytes; zero if it ended with the line before.
    At(usize),
    /// It may go on after the line, which takes `read` bytes. `literal_end` is where it ends on this line
    /// if its backslashes are literal.
    Open { read: usize, literal_end: Option<usize> },
}

/// Length of the literal text at the start of `text` up to and including the brace that closes it. No line
/// is read past that brace, which keeps many arguments on one line linear.
fn literal_group_len(text: &str, in_group: bool) -> Option<usize> {
    let mut braces = LiteralBraces::default();
    let mut start = 0;
    let mut literal_end = None;
    while start < text.len() {
        match braces.close(&text[start..], in_group) {
            LineClose::At(0) => break,
            LineClose::At(len) => return Some(start + len),
            LineClose::Open { read, literal_end: end } => {
                literal_end = end.map(|end| start + end);
                start += read;
            }
        }
    }
    literal_end
}

/// Length of the command at the start of a table row that has its source line to itself, such as
/// `\rowgroup{Men}`. It is a row of its own, unless it styles the text after it or its cell goes on.
fn lone_command_line_len(text: &str) -> Option<usize> {
    let after = text.strip_prefix('\\')?;
    let name_len = after.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(after.len());
    let (name, tail) = after.split_at(name_len);
    if name.is_empty()
        || ["begin", "end", "kill", "label", "vspace", "rowcolor", "rowcolors"].contains(&name)
        || ROW_BREAKS.contains(&name)
        || row_separator_arguments(name).is_some()
        || styles_cell_text(name)
    {
        return None;
    }
    let mut rest = tail.strip_prefix('*').unwrap_or(tail);
    loop {
        rest = match rest.chars().next() {
            Some('{') => skip_group(rest),
            Some('[') => skip_option(rest, '[', ']')?,
            _ => break,
        };
    }
    let next = rest.trim_start_matches([' ', '\t']).strip_prefix('\n')?.trim_start();
    (!next.starts_with('&')).then_some(text.len() - rest.len())
}

/// Whether a command sets or styles text of a cell, so text on the next source line belongs to it.
fn styles_cell_text(name: &str) -> bool {
    name.starts_with("text")
        || name.starts_with("multi")
        || name.ends_with("family")
        || name.ends_with("series")
        || name.ends_with("shape")
        || matches!(
            name,
            "bf" | "it"
                | "em"
                | "tt"
                | "sc"
                | "rm"
                | "sf"
                | "sl"
                | "emph"
                | "underline"
                | "mbox"
                | "makecell"
                | "thead"
                | "shortstack"
                | "parbox"
                | "cellcolor"
                | "color"
                | "centering"
                | "raggedright"
                | "raggedleft"
                | "normalfont"
                | "tiny"
                | "scriptsize"
                | "footnotesize"
                | "small"
                | "normalsize"
                | "large"
                | "Large"
                | "LARGE"
                | "huge"
                | "Huge"
        )
}

/// Whether the group at `group_start`, which ends the first cell, is a column specification on a line of
/// its own. A group that opens with a command, as in `{\bf Name}`, or that a `&` follows is cell text.
fn is_specification_line(cell: &str, group_start: usize, after: &str) -> bool {
    let (before, group) = cell.split_at(group_start);
    cell.starts_with('{')
        && (before.is_empty() || before.ends_with('\n'))
        && !group.starts_with("{\\")
        && after.starts_with('\n')
        && !after.trim_start().starts_with('&')
}

fn push_to_cell(row: &mut [String], text: &str) {
    if let Some(cell) = row.last_mut() {
        cell.push_str(text);
    }
}

/// Adds a space or a line break to the last cell, unless it ends in one.
fn push_space_to_cell(row: &mut [String], is_line_break: bool) {
    if let Some(cell) = row.last_mut()
        && !cell.ends_with([' ', '\n'])
    {
        cell.push(if is_line_break { '\n' } else { ' ' });
    }
}

fn finish_table_row(rows: &mut Vec<Vec<String>>, row: &mut Vec<String>) {
    let cells: Vec<String> = std::mem::replace(row, vec![String::new()])
        .iter()
        .map(|cell| cell.trim_matches([' ', '\n']).replace('\n', " "))
        .collect();
    if cells.iter().any(|cell| !cell.is_empty()) {
        rows.push(cells);
    }
}

/// The arguments of a command that stands between table rows (rules and their color, page breaks,
/// `longtable` page-break markers, the caption), as [`skip_command_arguments`] reads them, or `None`
/// for a command that belongs to a cell.
fn row_separator_arguments(name: &str) -> Option<&'static str> {
    Some(match name {
        "hline" | "firsthline" | "lasthline" | "thickhline" | "tophline" | "middlehline" | "bottomhline"
        | "svhline" | "colrule" | "botrule" | "tableline" | "morecmidrules" | "showrowcolors" | "hiderowcolors"
        | "endhead" | "endfirsthead" | "endfoot" | "endlastfoot" | "newpage" => "",
        "hdashline" | "toprule" | "midrule" | "bottomrule" | "addlinespace" | "pagebreak" | "nopagebreak" => "[",
        "cline" | "hhline" | "hlineB" | "hlinewd" | "Xhline" | "noalign" => "{",
        "arrayrulecolor" | "tabucline" => "[{",
        "caption" | "captionsetup" => "*[{",
        "captionof" => "*{[{",
        "cdashline" => "{[",
        "cmidrule" => "[({",
        "Xcline" | "clineB" => "{{",
        "specialrule" => "{{{",
        _ => return None,
    })
}

/// Skips the `*` and the `[2pt]` length after a row break. The length may follow spaces, but a
/// bracket on the next source line is read as cell text, and so is one with another bracket inside.
fn skip_row_break_length(text: &str) -> &str {
    let rest = text.strip_prefix('*').unwrap_or(text);
    let length = rest.trim_start_matches([' ', '\t']);
    skip_option(length, '[', ']')
        .filter(|next| !length[1..length.len() - next.len()].contains('['))
        .unwrap_or(rest)
}

/// Skips what may follow a macro that ends a row: the `*` and length of a row break, or an empty group as in `\nl{}`.
fn skip_row_end_macro_arguments(text: &str) -> &str {
    let rest = skip_row_break_length(text);
    rest.trim_start_matches([' ', '\t']).strip_prefix("{}").unwrap_or(rest)
}

/// Skips the option at the start of `text`. One that is not closed is cell text.
fn skip_option(text: &str, open: char, close: char) -> Option<&str> {
    match scan_option(text, open, close)? {
        OptionEnd::Closed(rest) => Some(rest),
        OptionEnd::Open(_) => None,
    }
}

/// Where an option ends.
enum OptionEnd<'a> {
    /// Before this text.
    Closed(&'a str),
    /// After the end of the text. The string holds the brackets and braces that are still open.
    Open(String),
}

/// The most brackets and braces that may be open at once in an option. Each one in the text is then read by
/// at most this many options around it, so repeated unclosed options stay linear.
const MAX_OPTION_DEPTH: usize = 16;

/// Finds the end of the option at the start of `text`. A bracket in a brace group, as in
/// `[language={[LaTeX]TeX}]`, does not close it, and neither does the end of a nested pair of brackets.
fn scan_option(text: &str, open: char, close: char) -> Option<OptionEnd<'_>> {
    if !text.starts_with(open) {
        return None;
    }
    let mut groups = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                chars.next();
            }
            _ if ch == close && groups.ends_with(open) => {
                groups.pop();
                if groups.is_empty() {
                    return Some(OptionEnd::Closed(chars.as_str()));
                }
            }
            _ if ch == open || ch == '{' => {
                if groups.len() == MAX_OPTION_DEPTH {
                    return None;
                }
                groups.push(ch);
            }
            // A brace that closes a group around the option ends the search.
            '}' => groups.truncate(groups.rfind('{')?),
            _ => {}
        }
    }
    Some(OptionEnd::Open(groups))
}

/// Skips the arguments after a command name, listed in order by the character each one opens with:
/// `{` for a group, `[` or `(` for an option and `*` for a star. An absent one is passed over. An
/// option may follow spaces, but a bracket on the next source line is read as cell text.
fn skip_command_arguments<'a>(text: &'a str, arguments: &str) -> &'a str {
    let mut rest = text;
    for argument in arguments.chars() {
        let next = match argument {
            '{' => rest.trim_start(),
            _ => rest.trim_start_matches([' ', '\t']),
        };
        if !next.starts_with(argument) {
            continue;
        }
        rest = match argument {
            '{' => skip_group(next),
            '[' => skip_option(next, '[', ']').unwrap_or(rest),
            '(' => skip_option(next, '(', ')').unwrap_or(rest),
            _ => &next[1..],
        };
    }
    rest
}

/// Skips the brace group at the start of `text`.
fn skip_group(text: &str) -> &str {
    let mut chars = text.chars();
    let mut depth = 0_usize;
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                chars.next();
            }
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            break;
        }
    }
    chars.as_str()
}

/// Drops the comments of a table body. A comment also ends the command name before it, and glues the next
/// line only to text without a space before the `%`.
fn strip_table_comments(content: &str) -> String {
    let mut source = String::with_capacity(content.len());
    let mut comments = CommentState::default();
    for line in content.lines() {
        let start = source.len();
        source.push_str(line.trim());
        let glued = comments.strip_new_comment(&mut source, start);
        let ends_in_command = source[start..]
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .ends_with('\\');
        let ends_in_space = source[start..].ends_with([' ', '\t']);
        source.truncate(start + source[start..].trim_end_matches([' ', '\t']).len());
        if !glued || ends_in_command || ends_in_space {
            source.push('\n');
        }
    }
    source
}

/// The first tabular environment of a `table` environment: its name, the range it takes in `content`
/// and its body. It ends at its own end marker, not at that of a tabular in one of its cells. If the
/// two do not pair up, it ends at the last one.
pub(crate) fn captioned_tabular_body(content: &str) -> Option<(&'static str, Range<usize>, String)> {
    let (env_name, begin_marker) = [
        ("tabular", "\\begin{tabular}"),
        ("tabularx", "\\begin{tabularx}"),
        ("tabulary", "\\begin{tabulary}"),
        ("longtable", "\\begin{longtable}"),
    ]
    .into_iter()
    .filter_map(|(name, marker)| Some((content.find(marker)?, name, marker)))
    .min()
    .map(|(_, name, marker)| (name, marker))?;
    let mut comments = CommentState::default();
    let source_lines: Vec<&str> = content.split_inclusive('\n').collect();
    let mut offset = 0;
    let mut start = None;
    let mut end = None;
    let mut depth = 0_usize;
    'lines: for (line_index, line) in source_lines.iter().enumerate() {
        let code = comments.code_line_of(&source_lines, line_index);
        let first = start.or_else(|| code.find(begin_marker).map(|index| offset + index));
        start = first;
        for (index, opens) in code.markers(env_name) {
            let index = offset + index;
            if first.is_none_or(|first| index < first) {
                continue;
            }
            if opens {
                depth += 1;
                continue;
            }
            end = Some(index);
            depth -= 1;
            if depth == 0 {
                break 'lines;
            }
        }
        offset += line.len();
    }
    let (start, end) = (start?, end?);
    let tabular = &content[start..end];
    let span = start..end + content[end..].find('}')? + 1;
    let body = if tabular.contains('\n') {
        let lines: Vec<&str> = tabular.lines().collect();
        collect_environment(&lines, 0, env_name).0
    } else {
        tabular[begin_marker.len()..].to_string()
    };
    Some((env_name, span, body))
}

/// Whether a `%` in the environment is literal text or, as in `comment`, not read at all, so it hides no
/// `\end`. The starred form is the same environment.
fn is_literal_environment(name: &str) -> bool {
    matches!(
        name.strip_suffix('*').unwrap_or(name),
        "verbatim"
            | "Verbatim"
            | "BVerbatim"
            | "LVerbatim"
            | "SaveVerbatim"
            | "VerbatimOut"
            | "spverbatim"
            | "semiverbatim"
            | "alltt"
            | "lstlisting"
            | "minted"
            | "Highlighting"
            | "comment"
            | "filecontents"
    )
}

/// Collects content of an environment from begin to end.
///
/// Returns the content and the index of the line after \end{environment}.
/// Handles nested environments of the same type and single-line environments.
pub(crate) fn collect_environment(lines: &[&str], start_idx: usize, env_name: &str) -> (String, usize) {
    let begin_marker = format!("\\begin{{{}}}", env_name);

    // `%` and `\verb` are literal text in a verbatim environment, so a marker after one still counts.
    let is_literal = is_literal_environment(env_name);
    let mut comments = CommentState::default();
    let mut code_line = |index: usize| {
        if is_literal {
            CodeLine {
                text: lines[index],
                literals: Vec::new(),
            }
        } else {
            comments.code_line_of(lines, index)
        }
    };

    let mut content = String::new();
    let mut depth = 1_isize;
    let mut start_line = code_line(start_idx);
    // [`extract_env_name`] also takes a `\begin` in literal text, as in `\verb|\begin{table}|`, and the `\end`
    // that goes with it is then in literal text too.
    let opens_in_literal = start_line.text.contains(&begin_marker) && start_line.find(&begin_marker).is_none();
    if opens_in_literal {
        start_line.literals.clear();
    }
    if let Some(begin_pos) = start_line.find(&begin_marker) {
        let after_begin = begin_pos + begin_marker.len();
        let mut has_nested = false;
        for (index, opens) in start_line.markers(env_name).filter(|(index, _)| *index >= after_begin) {
            has_nested |= opens;
            depth += if opens { 1 } else { -1 };
            if depth == 0 {
                return (start_line.text[after_begin..index].to_string(), start_idx + 1);
            }
        }
        // A nested environment that starts on this line belongs to the content.
        if has_nested {
            content.push_str(&start_line.text[after_begin..]);
            content.push('\n');
        }
    }

    let mut i = start_idx + 1;

    while i < lines.len() {
        let line = lines[i];
        let mut code = code_line(i);
        if opens_in_literal {
            code.literals.clear();
        }
        let mut end = 0;
        for (index, opens) in code.markers(env_name) {
            if opens {
                depth += 1;
            } else {
                depth -= 1;
                end = index;
            }
        }

        if depth <= 0 {
            // The end marker may share its line with the last content, as in `B & 2 \\\end{tabular}`.
            let last = &code.text[..end];
            if !last.trim().is_empty() {
                content.push_str(last);
                content.push('\n');
            }
            return (content, i + 1);
        }

        content.push_str(line);
        content.push('\n');
        i += 1;
    }

    (content, i)
}

/// Extracts a section/heading title, handling optional `[short]` arguments.
///
/// Supports `\section{title}`, `\section[short]{title}`, `\section*{title}`, etc.
pub(crate) fn extract_heading_title(line: &str, command: &str) -> Option<String> {
    let prefix = format!("\\{}", command);
    let start = line.find(&prefix)?;
    let after = &line[start + prefix.len()..];

    let rest = if after.starts_with('[') {
        let bracket_end = after.find(']')?;
        &after[bracket_end + 1..]
    } else {
        after
    };

    if !rest.starts_with('{') {
        return None;
    }

    let content = &rest[1..];
    let mut depth = 1;
    let mut result = String::new();

    for ch in content.chars() {
        match ch {
            '{' => {
                depth += 1;
                result.push(ch);
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(clean_text(&result));
                }
                result.push(ch);
            }
            _ => result.push(ch),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_split_a_row_only_at_unescaped_ampersands() {
        let cases: [(&str, &[&[&str]]); 8] = [
            (r"a & b", &[&["a", "b"]]),
            (r"a \& b", &[&["a & b"]]),
            (r"a \\& b", &[&["a"], &["", "b"]]),
            (r"a \\\& b", &[&["a"], &["& b"]]),
            (r"a & b\&", &[&["a", "b&"]]),
            (r"\& a & b", &[&["& a", "b"]]),
            ("&", &[]),
            ("", &[]),
        ];
        for (row, rows) in cases {
            assert_eq!(split_table_rows(row, &DefinedMacros::default()), rows, "{row}");
        }
    }
}
