//! The native lines that a read lacks, put where they stand on the page.
//!
//! A read without native glyphs holds none of the painted native lines, so each one has a known
//! place: between the lines of the read that are above it and below it.

use super::super::document::{LineAt, PageLineBoxes, line_key};

/// The lines of `native` that the read does not hold where they stand. A read without native glyphs
/// cannot see a painted line, so the same words elsewhere on the page are another text. A line
/// whose place is not known is kept: without boxes, each one. ~keep
pub(in crate::extractors::pdf::ocr) fn lines_not_read_in_place<'a>(
    native: &'a str,
    boxes: Option<&PageLineBoxes>,
) -> Vec<&'a str> {
    let mut earlier = ahash::AHashMap::<String, usize>::new();
    native
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter(|line| {
            let key = line_key(line);
            // Equal lines take the layer boxes of their key in order. ~keep
            let nth = earlier.entry(key.clone()).or_default();
            let at = boxes.and_then(|boxes| boxes.layer.iter().filter(|line| line.key == key).nth(*nth));
            *nth += 1;
            let (Some(at), Some(boxes)) = (at, boxes) else {
                return true;
            };
            let there: Vec<&str> = boxes
                .ocr
                .iter()
                .filter(|read| at.bbox.owns(&read.bbox))
                .flat_map(|read| read.key.split(' '))
                .collect();
            let words: Vec<&str> = key.split(' ').collect();
            !there.windows(words.len()).any(|window| window == words)
        })
        .collect()
}

/// The read with the lines of `missing` inserted by position, and for each of them the index of the
/// read line it now precedes (the number of read lines when it follows them all). A line without a
/// box follows the read.
pub(in crate::extractors::pdf::ocr) fn place_lines<'a>(
    read: &str,
    missing: &[&'a str],
    boxes: Option<&PageLineBoxes>,
) -> (String, Vec<(usize, &'a str)>) {
    let read_lines: Vec<&str> = read.trim_end().lines().collect();
    let middle = |line: &LineAt| (line.bbox.top + line.bbox.bottom) / 2.0;
    let centre = |lines: &[LineAt], key: &str| lines.iter().find(|line| line.key == key).map(middle);
    let read_centres: Vec<Option<f32>> = read_lines
        .iter()
        .map(|line| boxes.and_then(|boxes| centre(&boxes.ocr, &line_key(line))))
        .collect();
    // The vertical axis points up: a line below `height` has a lower centre. A line above every box of
    // the read precedes all of it, also the read lines that have no box of their own. ~keep
    let index_in_read = |height: f32| {
        let ocr = &boxes?.ocr;
        if !ocr.is_empty() && ocr.iter().all(|read| middle(read) < height) {
            return Some(0);
        }
        read_centres.iter().position(|y| y.is_some_and(|y| y < height))
    };
    let mut placed: Vec<(usize, &str)> = missing
        .iter()
        .map(|&line| {
            let before = boxes
                .and_then(|boxes| centre(&boxes.layer, &line_key(line)))
                .and_then(index_in_read);
            (before.unwrap_or(read_lines.len()), line.trim())
        })
        .collect();
    placed.sort_by_key(|&(before, _)| before);

    let mut lines = Vec::with_capacity(read_lines.len() + placed.len());
    let mut next = placed.iter().peekable();
    for index in 0..=read_lines.len() {
        while let Some(&(_, line)) = next.next_if(|&&(before, _)| before == index) {
            lines.push(line);
        }
        lines.extend(read_lines.get(index).copied());
    }
    (lines.join("\n"), placed)
}

#[cfg(test)]
mod tests {
    use super::super::super::document::LineBox;
    use super::*;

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
    fn each_of_two_equal_lines_needs_its_own_place() {
        let boxes = PageLineBoxes {
            layer: vec![at("Total", 500.0), at("Total", 300.0)],
            ocr: vec![at("Total", 500.0)],
        };
        assert_eq!(lines_not_read_in_place("Total\nTotal", Some(&boxes)), vec!["Total"]);
    }

    #[test]
    fn a_header_precedes_the_read_and_a_footer_follows_it() {
        let boxes = PageLineBoxes {
            layer: vec![at("Running header", 750.0), at("Page 7", 30.0)],
            ocr: vec![at("first body line", 500.0), at("second body line", 480.0)],
        };
        let (text, _) = place_lines(
            "first body line\nsecond body line\n",
            &["Running header", "Page 7"],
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
        let (text, placed) = place_lines("above\nbelow", &["Figure 2"], Some(&boxes));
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
        let (text, placed) = place_lines(
            "apples\n12\n13\ntotal",
            &["Report introduction", "End of report"],
            Some(&boxes),
        );
        assert_eq!(text, "Report introduction\napples\n12\n13\ntotal\nEnd of report");
        assert_eq!(placed, vec![(0, "Report introduction"), (4, "End of report")]);
    }

    #[test]
    fn without_boxes_the_lines_follow_the_read() {
        let (text, _) = place_lines("read", &["Running header", "Page 7"], None);
        assert_eq!(text, "read\nRunning header\nPage 7");
    }
}
