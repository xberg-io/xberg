//! The native lines that a read lacks, put where they stand on the page.
//!
//! A read without native glyphs holds none of the painted native lines, so each one has a known
//! place: between the lines of the read that are above it and below it.

use super::super::document::{LineAt, LineBox, PageLineBoxes, line_key};

/// A native line that the read lacks, with its own box when the layer gives one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::extractors::pdf::ocr) struct MissingLine<'a> {
    text: &'a str,
    place: Option<LineBox>,
}

/// Finds the box of each line of a text. Equal lines take the boxes of their key in order. ~keep
fn boxes_in_order(lines: &[LineAt]) -> impl FnMut(&str) -> Option<LineBox> {
    let mut earlier = ahash::AHashMap::<String, usize>::new();
    move |line| {
        let key = line_key(line);
        let nth = earlier.entry(key.clone()).or_default();
        let found = lines.iter().filter(|line| line.key == key).nth(*nth);
        *nth += 1;
        found.map(|line| line.bbox)
    }
}

/// The lines of `native` that the read does not hold where they stand. A read without native glyphs
/// cannot see a painted line, so the same words elsewhere on the page are another text. A line
/// whose place is not known is kept: without boxes, each one. ~keep
pub(in crate::extractors::pdf::ocr) fn lines_not_read_in_place<'a>(
    native: &'a str,
    boxes: Option<&PageLineBoxes>,
) -> Vec<MissingLine<'a>> {
    let (layer, ocr) = boxes.map_or((&[][..], &[][..]), |boxes| (&boxes.layer[..], &boxes.ocr[..]));
    let mut place_of = boxes_in_order(layer);
    native
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|text| MissingLine {
            text,
            place: place_of(text),
        })
        .filter(|line| {
            let Some(place) = line.place else {
                return true;
            };
            let there: Vec<&str> = ocr
                .iter()
                .filter(|read| place.owns(&read.bbox))
                .flat_map(|read| read.key.split(' '))
                .collect();
            let key = line_key(line.text);
            let words: Vec<&str> = key.split(' ').collect();
            !there.windows(words.len()).any(|window| window == words)
        })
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
) -> (String, Vec<(usize, &'a str)>) {
    let read_lines: Vec<&str> = read.trim_end().lines().collect();
    let ocr = boxes.map_or(&[][..], |boxes| &boxes.ocr[..]);
    let middle = |place: LineBox| (place.top + place.bottom) / 2.0;
    let mut place_of = boxes_in_order(ocr);
    let read_centres: Vec<Option<f32>> = read_lines.iter().map(|line| place_of(line).map(middle)).collect();
    // The vertical axis points up: a line below `height` has a lower centre. A line above every box of
    // the read precedes all of it, also the read lines that have no box of their own. ~keep
    let index_in_read = |height: f32| {
        if !ocr.is_empty() && ocr.iter().all(|read| middle(read.bbox) < height) {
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
        place_lines(text, &lines_not_read_in_place(native, boxes), boxes)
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
