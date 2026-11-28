//! The tables of a framework's output and of a ground-truth `.html` sidecar, as table HTML.
//!
//! Ported from OmniDocBench's prediction parser at github.com/opendatalab/OmniDocBench commit
//! baf13e5a009cb3bc7400ab7891b6a05d7fd330b7: `md_tex_filter` and `extract_html_table` in
//! `src/core/preprocess/extract.py`, and the markdown-table conversion in
//! `src/core/preprocess/table_utils.py` (`convert_markdown_to_html`, `markdown_to_html`,
//! `replace_table_with_placeholder`, `merge_tables`, `convert_table`). The conversion is upstream's,
//! quirks included: each pipe row becomes a one-row table before consecutive ones are merged, and a
//! converted line holding `:` or `---` is dropped, which removes the separator row and any cell
//! containing a colon.
//!
//! Not ported: LaTeX `tabular` tables, which upstream converts with an external tool, and the
//! formula-delimiter handling inside image descriptions.

use std::sync::LazyLock;

use regex::Regex;

use super::structural_sidecar::TableNode;

static FENCE_RES: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [
        r"(?m)^```markdown\n?",
        r"(?m)^```html\n?",
        r"(?m)^```latex\n?",
        r"(?m)```\n?$",
    ]
    .map(|pattern| Regex::new(pattern).expect("invalid fence regex"))
});
static UNDERSCORE_RUN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_{4,}").expect("invalid regex"));
static SPACE_RUN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" {4,}").expect("invalid regex"));
static IMAGE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!\[.*?\]\(.*?\)").expect("invalid image regex"));
static HTML_TABLE_BEGIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<table(?:[^>]*)>").expect("invalid table regex"));
static MD_TABLE_ROW_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)\|\s*.*?\s*\|\n").expect("invalid markdown row regex"));
static HTML_TABLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)(<table.*?</table>)").expect("invalid table regex"));
static COMMENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<!--[\s\S]*?-->").expect("invalid regex"));
static TABLE_BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<table>[\s\S]*?</table>").expect("invalid regex"));
static TABLE_SECTION_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"</?t(able|head|body)>").expect("invalid regex"));

const TABLE_END: &str = "</table>";
/// `len(begin_pattern)` in upstream's `extract_html_table`: the length of the regex source text,
/// which upstream uses as a character offset when it retries after an unclosed table.
const BEGIN_PATTERN_SOURCE_CHARS: usize = 16;

/// Byte offset `chars` characters after `from`, clamped to the end.
fn advance_chars(text: &str, from: usize, chars: usize) -> usize {
    text[from..]
        .char_indices()
        .nth(chars)
        .map_or(text.len(), |(offset, _)| from + offset)
}

/// Upstream's `extract_html_table`: outermost `<table>` elements, as byte ranges of `text`.
pub fn extract_html_tables(text: &str) -> Vec<(usize, usize)> {
    let mut positions = Vec::new();
    let mut current = 0;
    let mut stack: Vec<usize> = Vec::new();
    while current < text.len() {
        let begin = HTML_TABLE_BEGIN_RE.find(&text[current..]).map(|found| found.start());
        let end = text[current..].find(TABLE_END);
        match (begin, end) {
            (None, None) => break,
            (Some(begin), _) if end.is_none_or(|end| begin < end) => {
                stack.push(current + begin);
                current = advance_chars(text, current + begin, TABLE_END.len());
            }
            (_, Some(end)) => {
                if let Some(start) = stack.pop()
                    && stack.is_empty()
                {
                    positions.push((start, current + end + TABLE_END.len()));
                }
                current += end + TABLE_END.len();
            }
            (Some(_), None) => unreachable!("a begin without an end is taken by the previous arm"),
        }
    }
    if let Some(&first) = stack.first() {
        let retry = advance_chars(text, first, BEGIN_PATTERN_SOURCE_CHARS);
        positions.extend(
            extract_html_tables(&text[retry..])
                .into_iter()
                .map(|(start, end)| (start + retry, end + retry)),
        );
    }
    positions
}

/// The HTML of every outermost table in a ground-truth `.html` sidecar.
pub fn split_html_tables(html: &str) -> Vec<String> {
    extract_html_tables(html)
        .into_iter()
        .map(|(start, end)| html[start..end].to_string())
        .collect()
}

/// Replace `range` of `text` with as many spaces as it has characters.
fn blank(text: &mut String, (start, end): (usize, usize)) {
    let spaces = " ".repeat(text[start..end].chars().count());
    text.replace_range(start..end, &spaces);
}

/// `markdown_to_html`: a header row of `th`, then body rows from the third line on.
fn markdown_to_html(markdown_table: &str) -> String {
    let rows: Vec<&str> = markdown_table.trim().split('\n').map(str::trim).collect();
    let cells = |row: &str| -> Vec<String> {
        let parts: Vec<&str> = row.split('|').collect();
        if parts.len() < 2 {
            return Vec::new();
        }
        parts[1..parts.len() - 1]
            .iter()
            .map(|cell| cell.trim().to_string())
            .collect()
    };
    let mut html = String::from("<table>\n  <thead>\n    <tr>\n");
    for cell in cells(rows[0]) {
        html.push_str(&format!("      <th>{cell}</th>\n"));
    }
    html.push_str("    </tr>\n  </thead>\n  <tbody>\n");
    for row in rows.iter().skip(2) {
        html.push_str("    <tr>\n");
        for cell in cells(row) {
            html.push_str(&format!("      <td>{cell}</td>\n"));
        }
        html.push_str("    </tr>\n");
    }
    html.push_str("  </tbody>\n</table>\n");
    html
}

/// `find_md_table_mode`: its patterns match any line holding `:` or `---`.
fn is_markdown_table_mode_line(line: &str) -> bool {
    line.contains(':') || line.contains("---")
}

/// `merge_tables`: one table of every block's rows, blocks of no more than two lines dropped.
fn merge_tables(input: &str) -> String {
    let input = COMMENT_RE.replace_all(input, "");
    let mut output_lines: Vec<String> = Vec::new();
    for block in TABLE_BLOCK_RE.find_iter(&input) {
        let rows: Vec<String> = block
            .as_str()
            .split('\n')
            .map(|line| {
                if line.contains("<th>") {
                    line.replace("<th>", "<td>").replace("</th>", "</td>")
                } else {
                    line.to_string()
                }
            })
            .filter(|line| !TABLE_SECTION_TAG_RE.is_match(line))
            .collect();
        if rows.len() > 2 {
            output_lines.extend(rows);
        }
    }
    format!("\n\n<table>\n{}\n</table>\n\n", output_lines.join("\n"))
}

/// `replace_table_with_placeholder`, line for line, including its one-line lag.
fn replace_table_with_placeholder(input: &str) -> String {
    let mut output_lines: Vec<String> = Vec::new();
    let mut in_table_block = false;
    let mut temp_block = String::new();
    let mut last_line = "";
    for line in input.split('\n') {
        if line.contains("<table>") {
            in_table_block = true;
            temp_block.push_str(last_line);
        } else if in_table_block {
            if !is_markdown_table_mode_line(last_line) && !last_line.contains("</thead>") {
                temp_block.push('\n');
                temp_block.push_str(last_line);
            }
            if last_line.contains("</table>") && !line.contains("<table>") {
                in_table_block = false;
                output_lines.push(merge_tables(&temp_block));
                temp_block.clear();
            }
        } else {
            output_lines.push(last_line.to_string());
        }
        last_line = line;
    }
    if !last_line.is_empty() {
        if in_table_block || last_line.contains("</table>") {
            temp_block.push('\n');
            temp_block.push_str(last_line);
            output_lines.push(merge_tables(&temp_block));
        } else {
            output_lines.push(last_line.to_string());
        }
    }
    output_lines.join("\n")
}

/// `convert_markdown_to_html` followed by `convert_table`.
fn convert_markdown_to_html(content: &str) -> String {
    let mut content = format!("{}\n", content.replace('\r', ""));
    let rows: Vec<String> = MD_TABLE_ROW_RE
        .find_iter(&content)
        .map(|found| found.as_str().to_string())
        .collect();
    for row in rows {
        content = content.replacen(&row, &markdown_to_html(&row), 1);
    }
    replace_table_with_placeholder(&content)
        .replace("<table>", "<table border=\"1\" >")
        .replace("<td>", "<td colspan=\"1\" rowspan=\"1\">")
}

/// Every table in a framework's `output`, as upstream's `md_tex_filter` finds them: HTML tables
/// first, then pipe tables converted to HTML once there are at least two pipe rows.
pub fn tables_in_output(output: &str) -> Vec<String> {
    let mut content = output.to_string();
    let images: Vec<(usize, usize)> = IMAGE_RE.find_iter(&content).map(|m| (m.start(), m.end())).collect();
    for range in images.into_iter().rev() {
        blank(&mut content, range);
    }
    for fence in FENCE_RES.iter() {
        content = fence.replace_all(&content, "").into_owned();
    }
    content = UNDERSCORE_RUN_RE.replace_all(&content, "____").into_owned();
    content = SPACE_RUN_RE.replace_all(&content, "    ").into_owned();
    for wrapper in ["<html>", "</html>", "<body>", "</body>"] {
        content = content.replace(wrapper, "");
    }

    let html_ranges = extract_html_tables(&content);
    let mut tables: Vec<String> = html_ranges
        .iter()
        .map(|&(start, end)| content[start..end].to_string())
        .collect();
    for &range in html_ranges.iter().rev() {
        blank(&mut content, range);
    }

    if MD_TABLE_ROW_RE.find_iter(&format!("{content}\n")).count() >= 2 {
        let converted = convert_markdown_to_html(&content);
        tables.extend(
            HTML_TABLE_RE
                .find_iter(&converted)
                .map(|found| found.as_str().trim().to_string()),
        );
    }
    tables
}

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A `.structural.json` table rendered as HTML, for fixtures without an `.html` sidecar.
pub fn table_node_html(table: &TableNode) -> String {
    let mut html = String::from("<table>");
    let n_rows = table
        .n_rows
        .max(table.cells.iter().map(|cell| cell.row + 1).max().unwrap_or(0));
    for row in 0..n_rows {
        let mut cells: Vec<_> = table.cells.iter().filter(|cell| cell.row == row).collect();
        cells.sort_by_key(|cell| cell.col);
        html.push_str("<tr>");
        for cell in cells {
            html.push_str(&format!(
                "<td colspan=\"{}\" rowspan=\"{}\">{}</td>",
                cell.colspan,
                cell.rowspan,
                escape_text(&cell.text)
            ));
        }
        html.push_str("</tr>");
    }
    html.push_str("</table>");
    html
}

#[cfg(test)]
#[path = "html_tables/tests.rs"]
mod tests;
