//! A table that opens a list item, moved onto the item's marker line.

use std::borrow::Cow;

/// comrak writes a table that opens a list item a blank line below the marker (`- \n  \n  | x |`), but a
/// CommonMark item begins with at most one blank line, so a reader puts that table after the list. Move the
/// table's first row onto the marker line, where GFM reads the table as the item's first block (GH#3578).
pub(super) fn join_table_to_item_marker(input: &str) -> Cow<'_, str> {
    if !input.contains('|') {
        return Cow::Borrowed(input);
    }
    let lines: Vec<&str> = input.split('\n').collect();
    let mut out: Vec<Cow<'_, str>> = Vec::with_capacity(lines.len());
    let mut fence: Option<(char, usize)> = None;
    let mut changed = false;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        fence = next_fence_state(fence, line);
        if fence.is_none()
            && let (Some(blank), Some(row)) = (lines.get(i + 1), lines.get(i + 2))
            && let Some(joined) = table_row_on_marker(line, blank, row)
        {
            out.push(Cow::Owned(joined));
            changed = true;
            i += 3;
            continue;
        }
        out.push(Cow::Borrowed(line));
        i += 1;
    }
    if changed {
        Cow::Owned(out.join("\n"))
    } else {
        Cow::Borrowed(input)
    }
}

/// The open code fence after `line`: its character and length, or `None` outside a fence. A fence
/// that opens a list item's first block starts on the marker line (`- ```), behind the markers. A
/// backtick run followed by another backtick opens a code span, not a fence (CommonMark 4.5).
pub(super) fn next_fence_state(fence: Option<(char, usize)>, line: &str) -> Option<(char, usize)> {
    let run = |content: &str, c: char| content.chars().take_while(|&x| x == c).count();
    match fence {
        Some((c, len)) => {
            let content = line.trim_start_matches([' ', '>']);
            let closes = run(content, c) >= len && content[run(content, c)..].trim().is_empty();
            (!closes).then_some((c, len))
        }
        None => {
            let content = &line[Containers::of(line).len..];
            ['`', '~']
                .into_iter()
                .map(|c| (c, run(content, c)))
                .find(|&(c, len)| len >= 3 && (c == '~' || !content[len..].contains('`')))
        }
    }
}

/// The blockquote markers, list markers and indentation that open a line.
struct Containers {
    /// Bytes they take.
    len: usize,
    /// Whether the last of them is a list marker.
    ends_in_marker: bool,
    /// The prefix a continuation line of the innermost item carries: the markers as spaces.
    continuation: String,
}

impl Containers {
    fn of(line: &str) -> Self {
        let bytes = line.as_bytes();
        let ends_at = |i: usize| i == bytes.len() || bytes[i] == b' ';
        let (mut i, mut ends_in_marker) = (0, false);
        let mut continuation = String::new();
        while i < bytes.len() {
            let digits = bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
            let marker = if matches!(bytes[i], b'-' | b'*' | b'+') && ends_at(i + 1) {
                1
            } else if (1..=9).contains(&digits)
                && matches!(bytes.get(i + digits), Some(b'.' | b')'))
                && ends_at(i + digits + 1)
            {
                digits + 1
            } else {
                0
            };
            if marker > 0 {
                continuation.push_str(&" ".repeat(marker));
                ends_in_marker = true;
                i += marker;
            } else if matches!(bytes[i], b' ' | b'>') {
                continuation.push(bytes[i] as char);
                ends_in_marker &= bytes[i] == b' ';
                i += 1;
            } else {
                break;
            }
        }
        Self {
            len: i,
            ends_in_marker,
            continuation,
        }
    }
}

/// `marker` with `row` appended when `marker` holds only container markers and ends in a list
/// marker, `blank` holds only that item's continuation prefix and `row` is a table row at the
/// item's content column.
fn table_row_on_marker(marker: &str, blank: &str, row: &str) -> Option<String> {
    let containers = Containers::of(marker);
    if !containers.ends_in_marker
        || containers.len != marker.len()
        || !marker.ends_with(' ')
        || blank.trim_end() != containers.continuation.trim_end()
    {
        return None;
    }
    let cells = row.strip_prefix(containers.continuation.as_str())?;
    cells.starts_with('|').then(|| format!("{marker}{cells}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::markdown::{comrak_options, render_markdown};
    use crate::types::internal_builder::InternalDocumentBuilder;
    use comrak::Arena;
    use comrak::nodes::NodeValue;

    fn table_in_list(open_item: impl FnOnce(&mut InternalDocumentBuilder)) -> String {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        open_item(&mut b);
        b.push_table_from_cells(&[vec!["x".to_string()]], None, None);
        b.end_list();
        render_markdown(&b.build())
    }

    /// The parent of every table in `markdown` read back as GFM.
    fn table_parents(markdown: &str) -> Vec<&'static str> {
        let arena = Arena::new();
        let root = comrak::parse_document(&arena, markdown, &comrak_options());
        root.descendants()
            .filter(|node| matches!(node.data.borrow().value, NodeValue::Table(..)))
            .map(
                |table| match table.parent().map(|parent| parent.data.borrow().value.clone()) {
                    Some(NodeValue::Item(..)) => "item",
                    Some(NodeValue::Document) => "document",
                    _ => "other",
                },
            )
            .collect()
    }

    #[test]
    fn should_start_an_empty_list_item_with_its_table_gh3578() {
        let out = table_in_list(|b| {
            b.push_list_item("before", false, vec![], None, None);
            b.push_list_item("", false, vec![], None, None);
        });
        assert_eq!(out, "- before\n\n- | x |\n  | --- |\n");
        assert_eq!(table_parents(&out), ["item"]);
    }

    #[test]
    fn should_start_an_implicit_list_item_with_its_table_gh3578() {
        let out = table_in_list(|_| {});
        assert_eq!(out, "- | x |\n  | --- |\n");
        assert_eq!(table_parents(&out), ["item"]);
    }

    #[test]
    fn should_keep_a_table_below_the_text_of_its_list_item_gh3578() {
        let out = table_in_list(|b| {
            b.push_list_item("before", false, vec![], None, None);
        });
        assert_eq!(out, "- before\n  \n  | x |\n  | --- |\n");
    }

    #[test]
    fn should_keep_an_empty_list_item_without_a_block_gh3578() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_list_item("", false, vec![], None, None);
        b.push_list_item("after", false, vec![], None, None);
        b.end_list();
        assert_eq!(render_markdown(&b.build()), "- \n\n- after\n");
    }

    #[test]
    fn should_join_a_table_to_ordered_and_quoted_item_markers_gh3578() {
        assert_eq!(
            join_table_to_item_marker("1. \n   \n   | x |\n   | --- |\n"),
            "1. | x |\n   | --- |\n"
        );
        assert_eq!(
            join_table_to_item_marker("> - \n>   \n>   | x |\n>   | --- |\n"),
            "> - | x |\n>   | --- |\n"
        );
    }

    #[test]
    fn should_start_a_nested_implicit_list_item_with_its_table_gh3578() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_list(false);
        b.push_table_from_cells(&[vec!["x".to_string()]], None, None);
        b.end_list();
        b.end_list();
        let out = render_markdown(&b.build());
        assert_eq!(out, "- - | x |\n    | --- |\n");
        let arena = Arena::new();
        let root = comrak::parse_document(&arena, &out, &comrak_options());
        let depths: Vec<usize> = root
            .descendants()
            .filter(|node| matches!(node.data.borrow().value, NodeValue::Table(..)))
            .map(|table| {
                table
                    .ancestors()
                    .filter(|node| matches!(node.data.borrow().value, NodeValue::Item(..)))
                    .count()
            })
            .collect();
        assert_eq!(depths, [2], "the table must be read back inside the inner item");
    }

    #[test]
    fn should_not_join_a_table_to_a_marker_inside_a_code_fence_gh3578() {
        let fenced = "```\n- \n  \n  | x |\n```\n";
        assert!(matches!(join_table_to_item_marker(fenced), Cow::Borrowed(_)));
        let code_span_then_fence = "```a`b``c```\n\n```\n- \n  \n  | x |\n```\n";
        assert!(matches!(
            join_table_to_item_marker(code_span_then_fence),
            Cow::Borrowed(_)
        ));
        let fenced_on_marker = "- ```\n  - \n    \n    | x |\n  ```\n- \n  \n  | y |\n";
        assert_eq!(
            join_table_to_item_marker(fenced_on_marker),
            "- ```\n  - \n    \n    | x |\n  ```\n- | y |\n"
        );
        let unindented = "- \n\n| x |\n| --- |\n";
        assert!(matches!(join_table_to_item_marker(unindented), Cow::Borrowed(_)));
    }
}
