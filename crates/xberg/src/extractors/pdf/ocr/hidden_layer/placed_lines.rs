//! The native lines that a read lacks, put where they stand on the page.
//!
//! A read without native glyphs holds none of the painted native lines, so each one has a known
//! place: between the lines of the read that are above it and below it.

use super::super::document::{LineAt, LineBox, PageLineBoxes, line_key};
use std::ops::Range;

/// A native line that the read lacks, with its own box when the layer gives one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::extractors::pdf::ocr) struct MissingLine<'a> {
    text: &'a str,
    place: Option<LineBox>,
}

/// Finds the box of each line of a text. Equal lines take the boxes of their key in order. A line without a box of
/// its key takes the boxes of its pieces: a read can print the cells of a row on one line. The boxes also list a
/// line with spaces that the text can lack, so the line then takes the only box with its characters. ~keep
fn boxes_in_order(lines: &[LineAt]) -> impl FnMut(&str) -> Option<LineBox> {
    let mut earlier = ahash::AHashMap::<String, usize>::new();
    move |line| {
        let key = line_key(line);
        let nth = earlier.entry(key.clone()).or_default();
        let own = lines.iter().filter(|line| line.key == key).nth(*nth);
        let found = own.map(|line| line.bbox).or_else(|| {
            let mut runs = (0..lines.len()).filter_map(|at| {
                let count = pieces_of(lines[at..].iter().map(|line| line.key.as_str()), &key)?;
                lines[at..at + count].iter().map(|line| line.bbox).reduce(around)
            });
            runs.nth(*nth)
        });
        let found = found.or_else(|| {
            let mut fits = lines.iter().filter(|line| same_characters(&line.key, &key));
            let only = fits.next().filter(|_| *nth == 0 && fits.next().is_none());
            only.map(|line| line.bbox)
        });
        *nth += 1;
        found
    }
}

/// The box around two boxes.
fn around(a: LineBox, b: LineBox) -> LineBox {
    LineBox {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// Whether two line keys differ in spaces only. ~keep
fn same_characters(a: &str, b: &str) -> bool {
    a.chars().filter(|&c| c != ' ').eq(b.chars().filter(|&c| c != ' '))
}

/// How many of `pieces`, from the first one on and with one space between them, make `whole`.
pub(in crate::extractors::pdf::ocr) fn pieces_of<'k>(
    pieces: impl Iterator<Item = &'k str>,
    whole: &str,
) -> Option<usize> {
    let mut rest = whole;
    for (at, piece) in pieces.enumerate() {
        rest = rest.strip_prefix(piece).filter(|_| !piece.is_empty())?;
        if rest.is_empty() {
            return Some(at + 1);
        }
        rest = rest.strip_prefix(' ')?;
    }
    None
}

/// The lines of `native` that the read does not hold where they stand. A read without native glyphs
/// cannot see a painted line, so the same words elsewhere on the page are another text. A line
/// whose place is not known is kept: without boxes, each one. Each word of the read answers for one line
/// only, and lines with equal words come before lines that differ in loose marks. ~keep
pub(in crate::extractors::pdf::ocr) fn lines_not_read_in_place<'a>(
    native: &'a str,
    boxes: Option<&PageLineBoxes>,
) -> Vec<MissingLine<'a>> {
    let (layer, ocr) = boxes.map_or((&[][..], &[][..]), |boxes| (&boxes.layer[..], &boxes.ocr[..]));
    let mut place_of = boxes_in_order(layer);
    let mut missing: Vec<MissingLine<'a>> = native
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|text| MissingLine {
            text,
            place: place_of(text),
        })
        .collect();
    let words: Vec<(usize, &str)> = ocr
        .iter()
        .enumerate()
        .flat_map(|(at, read)| read.key.split(' ').map(move |word| (at, word)))
        .collect();
    let mut taken = vec![false; words.len()];
    missing.retain(|line| {
        let key = line_key(line.text);
        let wanted: Vec<&str> = key.split(' ').collect();
        let there: Vec<usize> = (0..words.len())
            .filter(|&word| line.place.is_some_and(|place| place.owns(&ocr[words[word].0].bbox)))
            .collect();
        let held = there.windows(wanted.len()).find(|window| {
            window
                .iter()
                .zip(&wanted)
                .all(|(&word, wanted)| !taken[word] && words[word].1 == *wanted)
        });
        held.into_iter().flatten().for_each(|&word| taken[word] = true);
        held.is_none()
    });
    missing.retain(|line| {
        let core = without_loose_marks(&line_key(line.text));
        let held = (0..ocr.len()).find(|&at| {
            line.place.is_some_and(|place| place.owns(&ocr[at].bbox))
                && !core.is_empty()
                && without_loose_marks(&ocr[at].key) == core
                && words
                    .iter()
                    .zip(&taken)
                    .all(|(&(line, _), &taken)| line != at || !taken)
        });
        for (taken, _) in taken
            .iter_mut()
            .zip(&words)
            .filter(|(_, (line, _))| Some(*line) == held)
        {
            *taken = true;
        }
        held.is_none()
    });
    missing
}

/// A line key without the marks that a read often loses: a bullet (U+2022) at the start, punctuation at the
/// end and the spaces beside a mark. A space beside a digit, or before the marks that open a number, stays:
/// `5 -48` is not `5-48`. ~keep
fn without_loose_marks(key: &str) -> String {
    let key = key
        .trim_start_matches(['\u{2022}', ' '])
        .trim_end_matches(['.', ',', ':', ';', ' ']);
    let is_mark = |c: char| !c.is_alphanumeric() && c != ' ';
    key.char_indices()
        .filter(|&(at, c)| {
            let (before, after) = (key[..at].chars().next_back(), key[at + c.len_utf8()..].chars().next());
            let opens_number = key[at + c.len_utf8()..]
                .trim_start_matches(is_mark)
                .starts_with(char::is_numeric);
            let beside_mark = before.is_some_and(is_mark) || after.is_some_and(is_mark);
            c != ' ' || !beside_mark || opens_number || before.is_some_and(char::is_numeric)
        })
        .map(|(_, c)| c)
        .collect()
}

/// Take each hidden line that a cell of the read prints out of `missing`. A line is hidden when no box of
/// `painted`, the text that paints, lies on its place. ~keep
pub(in crate::extractors::pdf::ocr) fn drop_hidden_lines_in_tables(
    missing: &mut Vec<MissingLine<'_>>,
    painted: &[LineBox],
    tables: &[crate::types::Table],
) {
    let is_hidden = |line: &MissingLine<'_>| {
        line.place
            .is_some_and(|place| !painted.iter().any(|painted| place.owns(painted)))
    };
    let mut printed = super::printed_by_a_cell(tables);
    missing.retain(|line| !(is_hidden(line) && printed(line.text)));
}

/// The read with the lines of `missing` inserted by position, and for each of them the index of the
/// read line it now precedes (the number of read lines when it follows them all). A line without a
/// box follows the read.
pub(in crate::extractors::pdf::ocr) fn place_lines<'a>(
    read: &str,
    missing: &[MissingLine<'a>],
    boxes: Option<&PageLineBoxes>,
    tables: &[(Range<usize>, Option<LineBox>)],
) -> (String, Vec<(usize, &'a str)>) {
    let read_lines: Vec<&str> = read.trim_end().lines().collect();
    let ocr = boxes.map_or(&[][..], |boxes| &boxes.ocr[..]);
    let middle = |place: LineBox| (place.top + place.bottom) / 2.0;
    let mut place_of = boxes_in_order(ocr);
    // A row of a table takes no box of the text: the first row stands at the top edge of its table. ~keep
    let read_centres: Vec<Option<f32>> = read_lines
        .iter()
        .enumerate()
        .map(|(at, line)| match tables.iter().find(|(rows, _)| rows.contains(&at)) {
            Some((rows, top)) => top.filter(|_| rows.start == at).map(middle),
            None => place_of(line).map(middle),
        })
        .collect();
    // The vertical axis points up: a line below `height` has a lower centre. A line above every box of
    // the read precedes all of it, also the read lines that have no box of their own. ~keep
    let index_in_read = |height: f32| {
        let tops = tables.iter().filter_map(|&(_, top)| top);
        let mut places = ocr.iter().map(|read| read.bbox).chain(tops).peekable();
        if places.peek().is_some() && places.all(|place| middle(place) < height) {
            return Some(0);
        }
        read_centres.iter().position(|y| y.is_some_and(|y| y < height))
    };
    let mut placed: Vec<(usize, &str)> = missing
        .iter()
        .map(|line| {
            let before = line.place.map(middle).and_then(index_in_read);
            (before.unwrap_or(read_lines.len()), line.text.trim())
        })
        .collect();
    placed.sort_by_key(|&(before, _)| before);

    let mut lines = Vec::with_capacity(read_lines.len() + placed.len());
    let mut next = placed.iter().peekable();
    let is_row = |line: Option<&&str>| line.is_some_and(|line| line.starts_with('|'));
    for index in 0..=read_lines.len() {
        while let Some(&(_, line)) = next.next_if(|&&(before, _)| before == index) {
            // Markdown takes a line right under the last row of a table for one more row. ~keep
            if is_row(lines.last()) && !is_row(read_lines.get(index)) {
                lines.push("");
            }
            lines.push(line);
        }
        lines.extend(read_lines.get(index).copied());
    }
    (lines.join("\n"), placed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The read `text` with every line of `native` that it lacks put in its place.
    fn joined<'a>(text: &str, native: &'a str, boxes: Option<&PageLineBoxes>) -> (String, Vec<(usize, &'a str)>) {
        place_lines(text, &lines_not_read_in_place(native, boxes), boxes, &[])
    }

    fn at(line: &str, bottom: f32) -> LineAt {
        LineAt::new(
            line,
            LineBox {
                left: 72.0,
                top: bottom,
                right: 540.0,
                bottom: bottom + 10.0,
            },
        )
    }

    #[test]
    fn a_read_that_differs_in_loose_marks_holds_the_line() {
        for (native, read, left) in [
            // Read: the two differ in loose marks only. ~keep
            ("north - south", "north-south", ""),
            ("harbour ferry : winter", "harbour ferry: winter", ""),
            ("harbour ferry : 555-0100", "harbour ferry: 555-0100", ""),
            ("winter service.", "winter service", ""),
            ("winter service", "winter service,", ""),
            ("see the notice:", "see the notice", ""),
            ("winter service;", "winter service", ""),
            ("\u{2022} winter service", "winter service", ""),
            ("\u{2022} 5 boats", "5 boats", ""),
            ("48.", "48", ""),
            ("a -b", "a - b", ""),
            // Not read: a word, a number or a sign differs. ~keep
            ("in form", "inform", "in form"),
            ("5 -48", "5-48", "5 -48"),
            ("5 -48", "5 - 48", "5 -48"),
            ("total -48", "total-48", "total -48"),
            ("total -$48", "total-$48", "total -$48"),
            ("total - 48", "total -48", "total - 48"),
            ("5 -b", "5-b", "5 -b"),
            ("555 -0100", "555-0100", "555 -0100"),
            ("3 .5", "3.5", "3 .5"),
            ("3 .5", "3 5", "3 .5"),
            ("1: 2", "1:2", "1: 2"),
            ("48 %", "48%", "48 %"),
            ("1.2", "12", "1.2"),
            (".5", "5", ".5"),
            ("48%", "48", "48%"),
            ("-48", "48", "-48"),
            ("- 48", "48", "- 48"),
            ("\u{2013} 48", "48", "\u{2013} 48"),
            ("* 5", "5", "* 5"),
            ("winter service.", "winter service north", "winter service."),
            // No words are left to compare. ~keep
            ("\u{2022}", ".", "\u{2022}"),
            (":", ",", ":"),
            ("- ", ".", "- "),
            // A word of the read answers for one line only. ~keep
            ("Total\nTotal", "Total", "Total"),
            ("Total.\nTotal.", "Total", "Total."),
            ("Note: see\nNote : see", "Note: see", "Note : see"),
            ("Note : see\nNote: see", "Note: see", "Note : see"),
            ("Year - end", "Year-end\nYear-end", ""),
            ("winter\nservice", "winter service", ""),
        ] {
            let line_at = |line: &str| at(line, 400.0);
            let boxes = PageLineBoxes {
                layer: native.lines().map(line_at).collect(),
                ocr: read.lines().map(line_at).collect(),
            };
            let missing = lines_not_read_in_place(native, Some(&boxes));
            let texts: Vec<&str> = missing.iter().map(|line| line.text).collect();
            assert_eq!(texts.join("\n"), left, "{native:?} {read:?}");
        }
        let boxes = PageLineBoxes {
            layer: vec![at("winter service.", 400.0)],
            ocr: vec![at("winter service", 300.0)],
        };
        assert_eq!(lines_not_read_in_place("winter service.", Some(&boxes)).len(), 1);
    }

    #[test]
    fn a_line_listed_in_pieces_has_a_place() {
        let boxes = PageLineBoxes {
            layer: vec![at("Harbour ferry : 555 -010 -0199", 400.0), at("Year 5", 380.0)],
            ocr: vec![at("Harbour ferry: 555-010-0199", 400.0)],
        };
        let missing = lines_not_read_in_place("Harbour ferry: 555-010-0199\nYear 5", Some(&boxes));
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert_eq!(missing[0].place, Some(boxes.layer[1].bbox));
    }

    #[test]
    fn a_line_that_two_boxes_or_two_lines_fit_has_no_place() {
        for (layer, native) in [
            (vec![at("Pier - 4", 400.0), at("Pier -4", 300.0)], "Pier-4"),
            (vec![at("Pier - 4", 400.0)], "Pier-4\nPier-4"),
        ] {
            let boxes = PageLineBoxes {
                layer,
                ocr: vec![at("Pier-4", 400.0)],
            };
            let missing = lines_not_read_in_place(native, Some(&boxes));
            assert_eq!(missing.len(), 1, "{missing:?}");
            assert_eq!(missing[0].place, None, "{native:?}");
        }
    }

    #[test]
    fn a_missing_line_goes_before_a_read_line_listed_in_pieces() {
        let boxes = PageLineBoxes {
            layer: vec![at("Summer", 450.0)],
            ocr: vec![at("North", 500.0), at("Pier - 4", 400.0), at("Winter", 300.0)],
        };
        let (text, _) = joined("North\nPier-4\nWinter", "Summer", Some(&boxes));
        assert_eq!(text, "North\nSummer\nPier-4\nWinter");
    }

    #[test]
    fn a_line_goes_above_the_row_whose_cells_have_a_box_each() {
        let boxes = PageLineBoxes {
            layer: vec![at("Summer", 450.0), at("Autumn", 350.0)],
            ocr: vec![
                at("North", 500.0),
                at("Pier", 400.0),
                at("4", 400.0),
                at("Winter", 300.0),
            ],
        };
        let (text, _) = joined("North\nPier 4\nWinter", "Summer\nAutumn", Some(&boxes));
        assert_eq!(text, "North\nSummer\nPier 4\nAutumn\nWinter");
    }

    #[test]
    fn a_line_listed_as_two_cells_owns_the_words_under_both() {
        let cell = |line: &str, left: f32, right: f32| {
            let mut cell = at(line, 400.0);
            (cell.bbox.left, cell.bbox.right) = (left, right);
            cell
        };
        let cells = || vec![cell("Year", 72.0, 150.0), cell("South", 300.0, 360.0)];
        let boxes = PageLineBoxes {
            layer: cells(),
            ocr: cells(),
        };
        assert!(lines_not_read_in_place("Year South", Some(&boxes)).is_empty());
    }

    #[test]
    fn a_line_split_by_the_read_is_held_in_its_place() {
        let half = |line: &str, left: f32, right: f32| {
            let mut half = at(line, 400.0);
            (half.bbox.left, half.bbox.right) = (left, right);
            half
        };
        let boxes = PageLineBoxes {
            layer: vec![at("Admission at the door", 400.0)],
            ocr: vec![half("admission at", 72.0, 300.0), half("the door", 310.0, 540.0)],
        };
        assert!(lines_not_read_in_place("Admission at the door", Some(&boxes)).is_empty());
    }

    #[test]
    fn a_hidden_line_leaves_only_when_a_cell_prints_it() {
        let tables = [crate::types::Table {
            cells: vec![
                vec!["Table B-2. Year".into(), "Depot Basis South".into()],
                vec!["1".into(), "137".into()],
            ],
            ..Default::default()
        }];
        let boxes = |lines: &[&str]| PageLineBoxes {
            layer: lines
                .iter()
                .zip([700.0, 680.0, 660.0])
                .map(|(line, y)| at(line, y))
                .collect(),
            ocr: vec![at("elsewhere", 100.0)],
        };
        let first_line = at("", 700.0).bbox;
        for (native, painted, left) in [
            ("Table B-2.\nDepot Basis", &[][..], &[][..]),
            // A painted line with the words of a table is a second copy that the page holds. ~keep
            ("Table B-2.\nDepot Basis", &[first_line][..], &["Table B-2."][..]),
            ("Table B-2.\nDepot Audit", &[], &["Depot Audit"]),
            ("Table B-2.\nTable B-2.", &[], &["Table B-2."]),
            ("Depot Basis\nBasis South", &[], &["Basis South"]),
            ("Year Depot", &[], &["Year Depot"]),
            ("137\nSouth", &[], &["137", "South"]),
        ] {
            let lines: Vec<&str> = native.lines().collect();
            let mut missing = lines_not_read_in_place(native, Some(&boxes(&lines)));
            drop_hidden_lines_in_tables(&mut missing, painted, &tables);
            let texts: Vec<&str> = missing.iter().map(|line| line.text).collect();
            assert_eq!(texts, left, "{native:?} {painted:?}");
        }
    }

    #[test]
    fn each_of_two_equal_lines_needs_its_own_place() {
        let boxes = PageLineBoxes {
            layer: vec![at("Total", 500.0), at("Total", 300.0)],
            ocr: vec![at("Total", 500.0)],
        };
        let missing = lines_not_read_in_place("Total\nTotal", Some(&boxes));
        assert_eq!(missing.len(), 1);
        assert_eq!(
            missing[0].place,
            Some(boxes.layer[1].bbox),
            "the second line is the missing one"
        );
    }

    #[test]
    fn the_second_of_two_equal_lines_goes_to_its_own_place() {
        // The read holds the first line, so only the lower one is missing. ~keep
        let boxes = PageLineBoxes {
            layer: vec![at("Total", 500.0), at("Total", 300.0)],
            ocr: vec![at("Total", 500.0), at("middle", 400.0), at("last", 200.0)],
        };
        let (text, _) = joined("Total\nmiddle\nlast", "Total\nTotal", Some(&boxes));
        assert_eq!(text, "Total\nmiddle\nTotal\nlast");
    }

    #[test]
    fn a_line_between_two_equal_read_lines_goes_between_them() {
        let boxes = PageLineBoxes {
            layer: vec![at("Figure 2", 400.0)],
            ocr: vec![at("Total", 500.0), at("Total", 300.0)],
        };
        let (text, _) = joined("Total\nTotal", "Figure 2", Some(&boxes));
        assert_eq!(text, "Total\nFigure 2\nTotal");
    }

    #[test]
    fn a_header_precedes_the_read_and_a_footer_follows_it() {
        let boxes = PageLineBoxes {
            layer: vec![at("Running header", 750.0), at("Page 7", 30.0)],
            ocr: vec![at("first body line", 500.0), at("second body line", 480.0)],
        };
        let (text, _) = joined(
            "first body line\nsecond body line\n",
            "Running header\nPage 7",
            Some(&boxes),
        );
        assert_eq!(text, "Running header\nfirst body line\nsecond body line\nPage 7");
    }

    #[test]
    fn a_line_between_two_read_lines_goes_between_them() {
        let boxes = PageLineBoxes {
            layer: vec![at("Figure 2", 400.0)],
            ocr: vec![at("above", 500.0), at("below", 300.0)],
        };
        let (text, placed) = joined("above\nbelow", "Figure 2", Some(&boxes));
        assert_eq!(text, "above\nFigure 2\nbelow");
        assert_eq!(placed, vec![(1, "Figure 2")]);
    }

    #[test]
    fn a_line_goes_between_two_tables_by_their_top_edges() {
        let rows = "| Year | North |\n| --- | --- |\n| 1 | 137 |";
        let read = format!("{rows}\n\n{rows}");
        let boxes = PageLineBoxes {
            layer: vec![at("Figure 2", 600.0)],
            ocr: vec![],
        };
        let top = |height: f32| Some(at("", height - 5.0).bbox);
        let tables = [(0..3, top(700.0)), (4..7, top(500.0))];
        let missing = lines_not_read_in_place("Figure 2", Some(&boxes));
        let (_, placed) = place_lines(&read, &missing, Some(&boxes), &tables);
        assert_eq!(placed, vec![(4, "Figure 2")]);
        // A table without a box is no place: it neither takes the line nor puts it first. ~keep
        let tables = [(0..3, None), (4..7, None)];
        let (_, placed) = place_lines(&read, &missing, Some(&boxes), &tables);
        assert_eq!(placed, vec![(7, "Figure 2")]);
    }

    #[test]
    fn a_row_of_a_table_takes_no_box_of_the_text_and_its_top_stands_above_a_line() {
        let read = "| Year | North |\n| --- | --- |\n| 1 | 137 |\n\nYear North";
        let boxes = PageLineBoxes {
            layer: vec![at("Figure 2", 500.0)],
            ocr: vec![at("Year North", 200.0)],
        };
        // The text below the table has the words of its first row. The typed line stands between the two. ~keep
        let tables = [(0..3, Some(at("", 695.0).bbox))];
        let missing = lines_not_read_in_place("Figure 2", Some(&boxes));
        let (_, placed) = place_lines(read, &missing, Some(&boxes), &tables);
        assert_eq!(placed, vec![(4, "Figure 2")]);
    }

    #[test]
    fn a_line_above_a_read_of_one_cell_a_line_precedes_all_of_it() {
        // The read prints a table one cell a line, so only its last line has a box of its own. ~keep
        let boxes = PageLineBoxes {
            layer: vec![at("Report introduction", 750.0), at("End of report", 30.0)],
            ocr: vec![at("apples 12 13", 500.0), at("total", 300.0)],
        };
        let (text, placed) = joined(
            "apples\n12\n13\ntotal",
            "Report introduction\nEnd of report",
            Some(&boxes),
        );
        assert_eq!(text, "Report introduction\napples\n12\n13\ntotal\nEnd of report");
        assert_eq!(placed, vec![(0, "Report introduction"), (4, "End of report")]);
    }

    #[test]
    fn a_line_under_a_table_is_no_row_of_it() {
        let table = "| Year | North |\n| --- | --- |\n| 1 | 137 |";
        let (text, placed) = joined(table, "End of report\nPage 7", None);
        assert_eq!(text, format!("{table}\n\nEnd of report\nPage 7"));
        assert_eq!(placed, vec![(3, "End of report"), (3, "Page 7")]);
    }

    #[test]
    fn without_boxes_the_lines_follow_the_read() {
        let (text, _) = joined("read", "Running header\nPage 7", None);
        assert_eq!(text, "read\nRunning header\nPage 7");
    }
}
