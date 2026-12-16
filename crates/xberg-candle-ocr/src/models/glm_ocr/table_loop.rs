//! Table-cell loops and truncated HTML tables in GLM-OCR output.
//!
//! GLM-OCR answers tables in HTML and can loop on cells (`<td></td><td></td></tr>...`) with a
//! row length that keeps changing, so the token tail is not periodic and
//! [`crate::generation::stop_if_degenerate`] does not fire until much later, if at all. A
//! generation that stops before EOS also leaves its table open, and an open table is not parsed
//! as a table downstream.

/// Consecutive cells with the same content, ignoring row boundaries, that count as a loop.
///
// ~keep: in line with the token-period guard, which already collapses a single-row run of empty
// cells after about 128 tokens. A real table with this many identical cells in a row is cut too.
const RUNAWAY_CELL_RUN: usize = 32;

/// Names of the closing tags after which a truncated table can be cut without leaving half a
/// cell. `</table>` keeps a closed nested table closed, so the appended closers reach the tables
/// around it.
const COMPLETE_TAGS: [&str; 6] = ["td", "th", "tr", "thead", "tbody", "table"];

/// The byte offset just past the first cell of the first run of [`RUNAWAY_CELL_RUN`] identical
/// cells, or `None` when `text` holds no such run.
pub(super) fn runaway_cell_run(text: &str) -> Option<usize> {
    let mut content_start = None;
    let mut previous = None;
    let (mut run, mut first_end) = (0usize, 0usize);
    for (start, _) in text.match_indices('<') {
        let Some(length) = text[start..].find('>') else {
            break;
        };
        let end = start + length + 1;
        let tag = &text[start + 1..end - 1];
        let (closing, tag) = tag.strip_prefix('/').map_or((false, tag), |rest| (true, rest));
        match tag.split_ascii_whitespace().next() {
            Some("td" | "th") if !closing => content_start = Some(end),
            Some("td" | "th") => {
                // ~keep: the content starts after this `<` when this "closing tag" lies inside
                // the opening tag (`<td </td>`, or `</td>` in an attribute value).
                let Some(content) = content_start.and_then(|from| text.get(from..start)) else {
                    continue;
                };
                content_start = None;
                let content = content.trim();
                if previous == Some(content) {
                    run += 1;
                } else {
                    previous = Some(content);
                    run = 1;
                    first_end = end;
                }
                if run >= RUNAWAY_CELL_RUN {
                    return Some(first_end);
                }
            }
            Some("tr") => content_start = None,
            Some("table") => (content_start, previous) = (None, None),
            _ => {}
        }
    }
    None
}

/// Whether decoded output is a table-cell loop that [`crate::generation::stop_if_degenerate`] misses.
pub(super) fn is_runaway(text: &str) -> bool {
    runaway_cell_run(text).is_some()
}

/// The output of a generation, repaired when it stopped before an EOS token: a cut-off table is
/// closed and a finished one is left as the model wrote it.
pub(super) fn finish_output(text: String, output_ids: &[u32], eos_token_ids: &[u32]) -> String {
    let ended = output_ids.last().is_some_and(|id| eos_token_ids.contains(id));
    if ended { text } else { repair_truncated_output(&text) }
}

/// Byte offsets of the `<name` tags (`</name` when `closing`) in `lower`, an ASCII-lowercased
/// copy of the text. The name must end at `>`, whitespace or `/`, so `<tablet` is not `<table`.
fn tag_offsets(lower: &str, name: &str, closing: bool) -> Vec<usize> {
    let prefix = if closing { "</" } else { "<" };
    lower
        .match_indices(prefix)
        .filter(|(start, _)| {
            lower[start + prefix.len()..].strip_prefix(name).is_some_and(|rest| {
                rest.chars()
                    .next()
                    .is_none_or(|c| c == '>' || c == '/' || c.is_whitespace())
            })
        })
        .map(|(start, _)| start)
        .collect()
}

/// Repair output of a generation that stopped before EOS: drop a runaway run of cells but for its
/// first, then close a table left open after its last complete cell or row. Tag names match in
/// any case, as the downstream table matcher does.
pub(super) fn repair_truncated_output(text: &str) -> String {
    let text = runaway_cell_run(text).map_or(text, |end| &text[..end]);
    let lower = text.to_ascii_lowercase();
    let opened = tag_offsets(&lower, "table", false);
    let open = opened.len().saturating_sub(tag_offsets(&lower, "table", true).len());
    let Some(table_start) = opened.last().copied().filter(|_| open > 0) else {
        return text.to_string();
    };
    let end = COMPLETE_TAGS
        .iter()
        .filter_map(|name| {
            let at = *tag_offsets(&lower[table_start..], name, true).last()?;
            let close = lower[table_start + at..].find('>')?;
            Some(table_start + at + close + 1)
        })
        .max()
        .unwrap_or(text.len());
    format!("{}{}", &text[..end], "</table>".repeat(open))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of the loop on a scanned receipt: empty cells in rows of changing length.
    fn empty_rows(lengths: &[usize]) -> String {
        lengths
            .iter()
            .map(|cells| format!("{}</tr>", "<td></td>".repeat(*cells)))
            .collect()
    }

    const RECEIPT_HEAD: &str = concat!(
        "Bill To: Lone Star Civil Works\n\n",
        "<table><thead><tr><th>ITEM</th><th>QTY</th></tr></thead>",
        "<tbody><tr><td>Bolts</td><td>7</td></tr>"
    );

    #[test]
    fn should_detect_empty_cells_in_rows_of_changing_length() {
        let text = format!("{RECEIPT_HEAD}{}", empty_rows(&[3, 2, 4, 5, 3, 4, 2, 3, 4, 3]));
        let end = runaway_cell_run(&text).expect("33 empty cells are a loop");
        assert_eq!(&text[..end], format!("{RECEIPT_HEAD}<td></td>"));
    }

    #[test]
    fn should_not_flag_one_cell_short_of_the_run() {
        let text = format!("{RECEIPT_HEAD}{}", empty_rows(&[RUNAWAY_CELL_RUN - 1]));
        assert_eq!(runaway_cell_run(&text), None);
    }

    #[test]
    fn should_count_th_and_attributed_cells_and_ignore_a_cell_left_open() {
        let cells = "<th colspan=\"2\">Nº</th><td>Nº</th><td></tr><tr>".repeat(RUNAWAY_CELL_RUN / 2);
        assert!(runaway_cell_run(&format!("<table><tr>{cells}")).is_some());
    }

    #[test]
    fn should_not_flag_a_long_table_with_different_cells() {
        let rows: String = (0..100)
            .map(|row| format!("<tr><td>{row}</td><td></td></tr>"))
            .collect();
        assert_eq!(runaway_cell_run(&format!("<table>{rows}</table>")), None);
    }

    #[test]
    fn should_restart_the_run_at_a_new_table() {
        let table = format!("<table><tr>{}</tr></table>", "<td></td>".repeat(20));
        assert_eq!(runaway_cell_run(&table.repeat(2)), None);
    }

    #[test]
    fn should_cut_a_looping_table_to_one_cell_of_the_run_and_close_it() {
        let text = format!(
            "{RECEIPT_HEAD}{}<td></td><td",
            empty_rows(&[3, 2, 4, 5, 3, 4, 2, 3, 4, 3])
        );
        assert_eq!(
            repair_truncated_output(&text),
            format!("{RECEIPT_HEAD}<td></td></table>")
        );
    }

    #[test]
    fn should_close_a_truncated_table_after_its_last_complete_cell() {
        assert_eq!(
            repair_truncated_output("<table><tr><th>Nº</th><th>CN</th><td>N"),
            "<table><tr><th>Nº</th><th>CN</th></table>"
        );
    }

    #[test]
    fn should_leave_closed_tables_and_plain_text_alone() {
        for text in ["<table><tr><td>a</td></tr></table>\n\ntail <td", "no table here"] {
            assert_eq!(repair_truncated_output(text), text);
        }
    }

    #[test]
    fn should_not_panic_on_a_closing_tag_inside_an_opening_tag() {
        for text in [
            "<td </td>",
            "<th </th>",
            "<td title=\"</td>\">x</td>",
            "<th title=\"</th>\">x</th>",
        ] {
            assert_eq!(runaway_cell_run(text), None, "{text}");
        }
    }

    #[test]
    fn should_still_count_cells_whose_attribute_holds_a_closing_tag() {
        let cells = "<td title=\"</td>\">x</td>".repeat(RUNAWAY_CELL_RUN);
        assert!(runaway_cell_run(&cells).is_some());
    }

    #[test]
    fn should_close_the_outer_table_after_a_closed_nested_table() {
        let text = "<table><tr><td><table><tr><td>x</td></tr></table>";
        assert_eq!(repair_truncated_output(text), format!("{text}</table>"));
    }

    #[test]
    fn should_count_cells_that_differ_only_in_surrounding_whitespace_as_equal() {
        let cells: String = (0..RUNAWAY_CELL_RUN)
            .map(|at| if at % 2 == 0 { "<td> x </td>" } else { "<td>x</td>" })
            .collect();
        assert!(runaway_cell_run(&format!("<table><tr>{cells}")).is_some());
    }

    #[test]
    fn should_close_every_table_open_at_the_cut() {
        let text = "<table><tr><td><table><tr><td>x</td></tr><tr><td>y";
        assert_eq!(
            repair_truncated_output(text),
            "<table><tr><td><table><tr><td>x</td></tr></table></table>"
        );
    }

    #[test]
    fn should_cut_after_a_closed_thead_or_tbody() {
        assert_eq!(
            repair_truncated_output("<table><thead><tr><th>a</th></tr></thead><tbody><tr><td>b"),
            "<table><thead><tr><th>a</th></tr></thead></table>"
        );
        assert_eq!(
            repair_truncated_output("<table><tbody></tbody><tfoot><td>b"),
            "<table><tbody></tbody></table>"
        );
    }

    #[test]
    fn should_cut_the_last_table_of_a_page_and_keep_the_closed_ones() {
        let first = "<table><tr><td>a</td></tr></table>\n\n";
        assert_eq!(
            repair_truncated_output(&format!("{first}<table><tr><td>b</td><td>c")),
            format!("{first}<table><tr><td>b</td></table>")
        );
    }

    #[test]
    fn should_start_the_cut_at_the_last_open_table_even_before_its_first_complete_tag() {
        let first = "<table><tr><td>a</td></tr></table>\n\n";
        assert_eq!(
            repair_truncated_output(&format!("{first}<table><tr><td>b")),
            format!("{first}<table><tr><td>b</table>")
        );
    }

    #[test]
    fn should_report_a_runaway_run_and_nothing_else() {
        assert!(is_runaway(&format!(
            "<table><tr>{}",
            "<td></td>".repeat(RUNAWAY_CELL_RUN)
        )));
        assert!(!is_runaway("<table><tr><td>a</td></tr></table>"));
    }

    #[test]
    fn should_repair_output_only_when_the_last_token_is_not_eos() {
        let cut = "<table><tr><td>a</td><td>b".to_string();
        assert_eq!(
            finish_output(cut.clone(), &[5, 6], &[0, 7]),
            "<table><tr><td>a</td></table>"
        );
        assert_eq!(finish_output(cut.clone(), &[5, 7], &[0, 7]), cut);
        assert_eq!(
            finish_output(cut.clone(), &[], &[0, 7]),
            "<table><tr><td>a</td></table>"
        );
    }

    #[test]
    fn should_treat_a_table_closed_in_capitals_or_with_spaces_as_closed() {
        for text in [
            "<table><tr><td>a</td></tr></TABLE>\n\nTotal 10",
            "<TABLE><TR><TD>a</TD></TR></Table >\n\nTotal 10",
        ] {
            assert_eq!(repair_truncated_output(text), text);
        }
    }

    #[test]
    fn should_close_an_open_table_written_in_capitals_after_its_last_complete_cell() {
        assert_eq!(
            repair_truncated_output("<TABLE><TR><TD>a</TD ><TD>b"),
            "<TABLE><TR><TD>a</TD ></table>"
        );
    }
}
