//! What the Markdown and Djot renderers share to honour [`RenderSettings`].

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::types::internal::InternalDocument;
use crate::types::metadata::{FormatMetadata, Metadata};
use crate::types::render_settings::{RenderCodeBlockStyle, RenderListIndent, RenderSettings};

/// The bullet of an item `depth` levels below the outermost list (0 for that list).
pub(super) fn bullet(settings: &RenderSettings, depth: usize) -> char {
    let count = settings.bullets.chars().count().max(1);
    settings.bullets.chars().nth(depth % count).unwrap_or('-')
}

/// The indentation one nesting level adds below a parent whose marker takes `marker_width` columns.
pub(super) fn indent_step(indent: Option<RenderListIndent>, marker_width: usize) -> String {
    match indent {
        Some(RenderListIndent { tabs: true, .. }) => "\t".to_string(),
        Some(RenderListIndent { width, .. }) => " ".repeat(width.max(marker_width)),
        None => " ".repeat(marker_width),
    }
}

/// `url` with every byte but the RFC 3986 unreserved characters and `/` percent-encoded. A `data:`
/// address is its payload, and is kept.
pub(super) fn percent_encode_url(url: &str) -> Cow<'_, str> {
    let kept = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/');
    if url.starts_with("data:") || url.bytes().all(kept) {
        return Cow::Borrowed(url);
    }
    let mut encoded = String::with_capacity(url.len() * 2);
    for byte in url.bytes() {
        if kept(byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    Cow::Owned(encoded)
}

/// The YAML block that leads a rendering, or `None` when the settings ask for none or the metadata
/// holds nothing to write. Keys are those the HTML converter writes, in order.
pub(super) fn front_matter(settings: &RenderSettings, metadata: &Metadata) -> Option<String> {
    if !settings.front_matter {
        return None;
    }
    let mut entries = BTreeMap::new();
    let mut put = |key: String, value: Option<&str>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            entries.entry(key).or_insert_with(|| value.to_string());
        }
    };
    if let Some(FormatMetadata::Html(html)) = &metadata.format {
        put("title".to_string(), html.title.as_deref());
        put("base".to_string(), html.base_href.as_deref());
        put("canonical".to_string(), html.canonical_url.as_deref());
        put("meta-author".to_string(), html.author.as_deref());
        put("meta-description".to_string(), html.description.as_deref());
        put("meta-keywords".to_string(), Some(&html.keywords.join(", ")));
        for (key, value) in &html.open_graph {
            put(format!("meta-og:{}", key.replace('_', "-")), Some(value));
        }
        for (key, value) in &html.twitter_card {
            put(format!("meta-twitter:{key}"), Some(value));
        }
        for (key, value) in &html.meta_tags {
            put(format!("meta-{key}"), Some(value));
        }
    }
    put("title".to_string(), metadata.title.as_deref());
    put(
        "meta-author".to_string(),
        metadata.authors.as_ref().map(|authors| authors.join(", ")).as_deref(),
    );
    put("meta-description".to_string(), metadata.subject.as_deref());
    put(
        "meta-keywords".to_string(),
        metadata.keywords.as_ref().map(|words| words.join(", ")).as_deref(),
    );
    put("meta-language".to_string(), metadata.language.as_deref());

    if entries.is_empty() {
        return None;
    }
    let mut block = String::from("---\n");
    for (key, value) in &entries {
        block.push_str(&yaml_scalar(key));
        block.push_str(": ");
        block.push_str(&yaml_scalar(value));
        block.push('\n');
    }
    block.push_str("---\n");
    Some(block)
}

/// `body` behind the front matter, with a blank line between them.
pub(super) fn with_front_matter(front_matter: Option<String>, body: String) -> String {
    match front_matter {
        Some(front) if body.is_empty() => front,
        Some(front) => format!("{front}\n{body}"),
        None => body,
    }
}

/// `value` as a plain YAML scalar where it reads back as the same string, else double-quoted.
fn yaml_scalar(value: &str) -> Cow<'_, str> {
    if is_plain_yaml_string(value) {
        return Cow::Borrowed(value);
    }
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for c in value.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                quoted.push_str(&format!("\\u{:04X}", u32::from(c)));
            }
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    Cow::Owned(quoted)
}

fn is_plain_yaml_string(value: &str) -> bool {
    const INDICATORS: &str = "-?:,[]{}#&*!|>'\"%@`";
    const OTHER_TYPES: [&str; 10] = ["null", "true", "false", "yes", "no", "on", "off", "y", "n", "<<"];
    let Some(first) = value.chars().next() else {
        return false;
    };
    // A leading digit, sign or dot may make a number or a date. ~keep
    !INDICATORS.contains(first)
        && !first.is_ascii_digit()
        && !matches!(first, '+' | '.' | '~' | '=')
        && first != ' '
        && !value.ends_with([' ', ':'])
        && !value.contains(": ")
        && !value.contains(" #")
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        && !OTHER_TYPES.iter().any(|word| value.eq_ignore_ascii_case(word))
}

/// The largest number that the text of `doc` writes in brackets, or 0. Reference links are numbered
/// after it, so that a `[1]` of the text stays text.
pub(super) fn largest_bracketed_number(doc: &InternalDocument) -> usize {
    let cells = doc.tables.iter().flat_map(|table| table.cells.iter().flatten());
    doc.elements
        .iter()
        .map(|element| element.text.as_str())
        .chain(cells.map(String::as_str))
        .flat_map(|text| text.split('[').skip(1))
        .filter_map(|after| {
            let (number, _) = after.split_once(']')?;
            // Longer runs of digits are identifiers, and no reference reaches them. ~keep
            let digits = number.len() <= 9 && number.bytes().all(|byte| byte.is_ascii_digit());
            digits.then(|| number.parse().ok()).flatten()
        })
        .max()
        .unwrap_or(0)
}

/// The widest a column is padded to.
const MAX_PADDED_WIDTH: usize = 200;

/// `output` with each cell of each pipe table padded to the width of its column, when the settings
/// ask for it. Fenced code blocks are left as they are.
pub(super) fn pad_tables(output: String, settings: &RenderSettings) -> String {
    // An indented code block cannot be told from a table in a list item. ~keep
    if !settings.pad_tables || settings.code_block_style == RenderCodeBlockStyle::Indented || !output.contains('|') {
        return output;
    }
    let lines: Vec<&str> = output.split('\n').collect();
    let mut padded: Vec<Cow<'_, str>> = Vec::with_capacity(lines.len());
    let mut fence: Option<&str> = None;
    let mut at = 0;
    while at < lines.len() {
        let (prefix, content) = split_container_prefix(lines[at]);
        if let Some(open) = fence {
            if content.starts_with(open) {
                fence = None;
            }
        } else if let Some(mark) = ["```", "~~~"].into_iter().find(|mark| content.starts_with(mark)) {
            let marker = mark.as_bytes()[0];
            fence = Some(&content[..content.bytes().take_while(|&byte| byte == marker).count()]);
        } else if content.starts_with('|')
            && lines.get(at + 1).is_some_and(|next| {
                let (next_prefix, next) = split_container_prefix(next);
                next_prefix == prefix && is_separator_row(next)
            })
        {
            let rows: Vec<Vec<&str>> = lines[at..]
                .iter()
                .map(|line| split_container_prefix(line))
                .take_while(|(row_prefix, row)| *row_prefix == prefix && row.starts_with('|'))
                .map(|(_, row)| table_cells(row))
                .collect();
            let mut widths: Vec<usize> = Vec::new();
            for (index, row) in rows.iter().enumerate() {
                widths.resize(widths.len().max(row.len()), 0);
                if index != 1 {
                    for (width, cell) in widths.iter_mut().zip(row) {
                        *width = (*width).max(cell.chars().count().min(MAX_PADDED_WIDTH));
                    }
                }
            }
            for (index, row) in rows.iter().enumerate() {
                let mut line = format!("{prefix}|");
                for (column, cell) in row.iter().enumerate() {
                    let width = widths.get(column).copied().unwrap_or(0);
                    if index == 1 {
                        let dashes = "-".repeat(width.max(3));
                        line.push_str(&format!(" {dashes} |"));
                    } else {
                        line.push_str(&format!(" {cell:<width$} |"));
                    }
                }
                padded.push(Cow::Owned(line));
            }
            at += rows.len();
            continue;
        }
        padded.push(Cow::Borrowed(lines[at]));
        at += 1;
    }
    padded.join("\n")
}

/// `line` split after its quote marks and indentation.
fn split_container_prefix(line: &str) -> (&str, &str) {
    let content = line.trim_start_matches([' ', '>']);
    line.split_at(line.len() - content.len())
}

fn is_separator_row(row: &str) -> bool {
    row.starts_with('|') && row.contains('-') && row.chars().all(|c| matches!(c, '|' | '-' | ' '))
}

/// The trimmed cells of one table row, split at each `|` without a backslash before it.
fn table_cells(row: &str) -> Vec<&str> {
    let mut cells = Vec::new();
    let mut start = 1;
    let mut escaped = false;
    for (index, c) in row.char_indices().skip(1) {
        if c == '|' && !escaped {
            cells.push(row[start..index].trim());
            start = index + 1;
        }
        escaped = c == '\\' && !escaped;
    }
    if !row[start..].trim().is_empty() {
        cells.push(row[start..].trim());
    }
    cells
}

/// Document text with the backslashes the escape settings ask for. A `|` is left to the table
/// writer, which escapes it in a cell; a second backslash would end the cell.
pub(super) fn escape_djot_text<'a>(text: &'a str, settings: &RenderSettings) -> Cow<'a, str> {
    if !escapes_text(settings) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut previous = '\0';
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let asked = if settings.escape_ascii {
            c.is_ascii_punctuation()
        } else {
            (settings.escape_misc
                && (matches!(c, '&' | '<' | '`' | '[' | ']' | '>' | '~' | '#' | '=' | '+' | '-')
                    || (matches!(c, '.' | ')') && previous.is_ascii_digit())))
                || (settings.escape_asterisks && c == '*')
                || (settings.escape_underscores && c == '_')
        };
        // A literal backslash must not take the next character, or a delimiter written after the
        // text, as its escape.
        let backslash = c == '\\'
            && chars
                .peek()
                .is_none_or(|&next| next.is_ascii_punctuation() || matches!(next, '\n' | '\r'));
        if c != '|' && (asked || backslash) {
            out.push('\\');
        }
        out.push(c);
        previous = c;
    }
    Cow::Owned(out)
}

/// Whether any setting asks for text to be escaped.
pub(super) fn escapes_text(settings: &RenderSettings) -> bool {
    settings.escape_ascii || settings.escape_misc || settings.escape_asterisks || settings.escape_underscores
}

/// `text` broken at spaces into lines of at most `width` characters, each continuation line led by
/// `indent`. A code span and a link destination are not broken, and a longer word keeps its line.
pub(super) fn wrap_djot(text: &str, width: usize, first_column: usize, indent: &str) -> String {
    if width == 0 {
        return text.to_string();
    }
    let mut words = Vec::new();
    let (mut start, mut in_code, mut in_destination) = (0, false, false);
    let mut previous = '\0';
    for (at, c) in text.char_indices() {
        match c {
            '`' if previous != '\\' => in_code = !in_code,
            '(' if previous == ']' && !in_code => in_destination = true,
            ')' if !in_code => in_destination = false,
            ' ' if !in_code && !in_destination => {
                words.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
        previous = c;
    }
    words.push(&text[start..]);

    let mut out = String::with_capacity(text.len() + text.len() / width);
    let mut column = first_column;
    for (index, word) in words.into_iter().enumerate() {
        let length = word.chars().count();
        if index > 0 {
            if column + 1 + length > width && !word.is_empty() {
                out.push('\n');
                out.push_str(indent);
                column = indent.chars().count();
            } else {
                out.push(' ');
                column += 1;
            }
        }
        out.push_str(word);
        column += length;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::metadata::HtmlMetadata;

    fn with_front() -> RenderSettings {
        RenderSettings {
            front_matter: true,
            ..Default::default()
        }
    }

    #[test]
    fn should_write_front_matter_from_html_metadata_in_key_order() {
        let metadata = Metadata {
            format: Some(FormatMetadata::Html(Box::new(HtmlMetadata {
                title: Some("A: B".to_string()),
                author: Some("Ada".to_string()),
                keywords: vec!["x".to_string(), "y".to_string()],
                open_graph: BTreeMap::from([("site_name".to_string(), "true".to_string())]),
                ..Default::default()
            }))),
            ..Default::default()
        };
        assert_eq!(
            front_matter(&with_front(), &metadata).as_deref(),
            Some("---\nmeta-author: Ada\nmeta-keywords: x, y\nmeta-og:site-name: \"true\"\ntitle: \"A: B\"\n---\n")
        );
    }

    #[test]
    fn should_write_no_front_matter_unless_asked_and_non_empty() {
        let metadata = Metadata {
            title: Some("T".to_string()),
            ..Default::default()
        };
        assert_eq!(front_matter(&RenderSettings::default(), &metadata), None);
        assert_eq!(front_matter(&with_front(), &Metadata::default()), None);
        assert_eq!(
            front_matter(&with_front(), &metadata).as_deref(),
            Some("---\ntitle: T\n---\n")
        );
    }

    #[test]
    fn should_percent_encode_all_but_unreserved_bytes_and_slashes() {
        assert_eq!(percent_encode_url("/file (1).pdf"), "/file%20%281%29.pdf");
        assert_eq!(percent_encode_url("data:a b"), "data:a b");
    }

    #[test]
    fn should_wrap_outside_code_spans_and_destinations() {
        assert_eq!(
            wrap_djot("one two `a b c` [l](u v)", 8, 0, "  "),
            "one two\n  `a b c`\n  [l](u v)"
        );
    }
}
