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

/// The run that counts as a loop when every complete row in it holds the same number of empty
/// cells: a blank form grid looks like that, and a loop of fixed-length rows is caught earlier
/// by the token-period guard.
const RUNAWAY_BLANK_GRID_RUN: usize = 256;

/// Names of the closing tags after which a truncated table can be cut without leaving half a
/// cell. `</table>` keeps a closed nested table closed, so the appended closers reach the tables
/// around it.
const COMPLETE_TAGS: [&str; 6] = ["td", "th", "tr", "thead", "tbody", "table"];

/// The byte offset just past the first cell of the first run of [`RUNAWAY_CELL_RUN`] identical
/// cells, or `None` when `text` holds no such run. A run of empty cells in rows of one length,
/// as a blank form grid has, needs [`RUNAWAY_BLANK_GRID_RUN`] cells.
pub(super) fn runaway_cell_run(text: &str) -> Option<usize> {
    let mut content_start = None;
    let mut previous = None;
    let (mut run, mut first_end) = (0usize, 0usize);
    let mut rows = RunRows::default();
    for (start, _) in text.match_indices('<') {
        let Some(length) = text[start..].find('>') else {
            break;
        };
        let end = start + length + 1;
        let tag = &text[start + 1..end - 1];
        let (closing, tag) = tag.strip_prefix('/').map_or((false, tag), |rest| (true, rest));
        let name = tag.split_ascii_whitespace().next().map(str::to_ascii_lowercase);
        match name.as_deref() {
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
                    rows.cells += 1;
                } else {
                    previous = Some(content);
                    run = 1;
                    first_end = end;
                    rows = RunRows {
                        cells: 1,
                        ..RunRows::default()
                    };
                }
                let blank_grid = content.is_empty() && rows.is_uniform();
                let needed = if blank_grid {
                    RUNAWAY_BLANK_GRID_RUN
                } else {
                    RUNAWAY_CELL_RUN
                };
                if run >= needed {
                    return Some(first_end);
                }
            }
            Some("tr") => {
                content_start = None;
                if closing && run > 0 {
                    rows.close_row();
                }
            }
            Some("table") => (content_start, previous) = (None, None),
            _ => {}
        }
    }
    None
}

/// The row lengths seen inside the current run of identical cells.
#[derive(Default)]
struct RunRows {
    /// Cells counted in the row being read.
    cells: usize,
    /// Rows closed inside the run; the first may have begun before it.
    closed: usize,
    /// Length of the second closed row, the one the later rows are compared with.
    reference: usize,
    differs: bool,
}

impl RunRows {
    fn close_row(&mut self) {
        self.closed += 1;
        if self.closed == 2 {
            self.reference = self.cells;
        } else if self.closed > 2 && self.cells != self.reference {
            self.differs = true;
        }
        self.cells = 0;
    }

    /// At least two rows after the first closed, all of one length.
    fn is_uniform(&self) -> bool {
        self.closed >= 3 && !self.differs
    }
}

/// Whether decoded output is a table-cell loop that [`crate::generation::stop_if_degenerate`] misses.
pub(super) fn is_runaway(text: &str) -> bool {
    runaway_cell_run(text).is_some()
}

/// The output of a generation, repaired when it stopped before an EOS token: a cut-off table is
/// closed and a finished one is left as the model wrote it. The flag is whether the repair
/// changed the text.
pub(super) fn finish_output(text: String, output_ids: &[u32], eos_token_ids: &[u32]) -> (String, bool) {
    let ended = output_ids.last().is_some_and(|id| eos_token_ids.contains(id));
    if ended {
        return (text, false);
    }
    let repaired = repair_truncated_output(&text);
    let changed = repaired != text;
    (repaired, changed)
}

/// One tag found by [`scan_tags`].
struct Tag<'a> {
    start: usize,
    /// Byte offset just past the closing `>`, or `None` when the text ends inside the tag.
    end: Option<usize>,
    closing: bool,
    name: &'a str,
}

/// The tags of `lower`, an ASCII-lowercased copy of the text, in order. A tag reaches to the `>`
/// outside quotes, so a tag name inside an attribute value is not a tag. A `<` not followed by a
/// tag name is text.
fn scan_tags(lower: &str) -> Vec<Tag<'_>> {
    let mut tags = Vec::new();
    let mut from = 0;
    while let Some(found) = lower[from..].find('<') {
        let start = from + found;
        let rest = &lower[start + 1..];
        let (closing, rest) = rest.strip_prefix('/').map_or((false, rest), |after| (true, after));
        let name_len = rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
        if name_len == 0 {
            from = start + 1;
            continue;
        }
        let name = &rest[..name_len];
        let body = start + 1 + usize::from(closing) + name_len;
        let mut quote = None;
        let mut end = None;
        for (at, c) in lower[body..].char_indices() {
            match (quote, c) {
                (None, '>') => {
                    end = Some(body + at + 1);
                    break;
                }
                (None, '"' | '\'') => quote = Some(c),
                (Some(open), c) if c == open => quote = None,
                _ => {}
            }
        }
        tags.push(Tag {
            start,
            end,
            closing,
            name,
        });
        match end {
            Some(end) => from = end,
            None => break,
        }
    }
    tags
}

/// Repair output of a generation that stopped before EOS: drop a runaway run of cells but for its
/// first, then close a table left open after its last complete cell or row. Tag names match in
/// any case, as the downstream table matcher does, and only a tag that reaches its `>` closes
/// anything.
pub(super) fn repair_truncated_output(text: &str) -> String {
    let text = runaway_cell_run(text).map_or(text, |end| &text[..end]);
    let lower = text.to_ascii_lowercase();
    let tags = scan_tags(&lower);
    let is_table = |tag: &&Tag<'_>| tag.name == "table";
    let opened: Vec<usize> = tags
        .iter()
        .filter(is_table)
        .filter(|tag| !tag.closing)
        .map(|tag| tag.start)
        .collect();
    let closed = tags
        .iter()
        .filter(is_table)
        .filter(|tag| tag.closing && tag.end.is_some())
        .count();
    let open = opened.len().saturating_sub(closed);
    let Some(table_start) = opened.last().copied().filter(|_| open > 0) else {
        return text.to_string();
    };
    let end = tags
        .iter()
        .filter(|tag| tag.start > table_start && tag.closing && COMPLETE_TAGS.contains(&tag.name))
        .filter_map(|tag| tag.end)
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
        let repaired = "<table><tr><td>a</td></table>".to_string();
        assert_eq!(finish_output(cut.clone(), &[5, 6], &[0, 7]), (repaired.clone(), true));
        assert_eq!(finish_output(cut.clone(), &[5, 7], &[0, 7]), (cut.clone(), false));
        assert_eq!(finish_output(cut.clone(), &[], &[0, 7]), (repaired, true));
        let whole = "<table><tr><td>a</td></tr></table>".to_string();
        assert_eq!(finish_output(whole.clone(), &[5, 6], &[0, 7]), (whole, false));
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

    #[test]
    fn should_not_treat_an_unfinished_closing_tag_as_closing_the_table() {
        assert_eq!(
            repair_truncated_output("<table><tr><td>a</td></tr></table"),
            "<table><tr><td>a</td></tr></table>"
        );
    }

    #[test]
    fn should_not_count_table_tags_inside_attribute_values() {
        for text in [
            "<table><tr><td title=\"</table>\">a</td></tr></table>\n\nTotal 10",
            "<table summary='<table>'><tr><td>a</td></tr></table>\n\nTotal 10",
        ] {
            assert_eq!(repair_truncated_output(text), text);
        }
        assert_eq!(
            repair_truncated_output("<table><tr><td title=\"</table>\">a</td><td>b"),
            "<table><tr><td title=\"</table>\">a</td></table>"
        );
    }

    #[test]
    fn should_detect_a_loop_written_in_capitals() {
        let cells = "<TD></TD>".repeat(RUNAWAY_CELL_RUN);
        assert!(runaway_cell_run(&format!("<TABLE><TR>{cells}")).is_some());
    }

    fn blank_grid(rows: usize, columns: usize) -> String {
        let row = format!("<tr>{}</tr>", "<td></td>".repeat(columns));
        format!("<table>{}</table>", row.repeat(rows))
    }

    #[test]
    fn should_leave_a_blank_form_grid_alone() {
        let grid = blank_grid(8, 4);
        assert_eq!(runaway_cell_run(&grid), None);
        assert_eq!(repair_truncated_output(&grid), grid);
        assert_eq!(runaway_cell_run(&blank_grid(20, 8)), None);
    }

    #[test]
    fn should_still_cut_a_blank_grid_that_never_ends() {
        assert!(runaway_cell_run(&blank_grid(RUNAWAY_BLANK_GRID_RUN / 4 + 1, 4)).is_some());
    }

    #[test]
    fn should_cut_a_grid_whose_rows_change_length_at_the_normal_run() {
        let rows = format!(
            "{}{}",
            blank_grid(6, 4).trim_end_matches("</table>"),
            empty_rows(&[3, 5, 4, 6, 3])
        );
        assert!(runaway_cell_run(&rows).is_some());
    }
}
