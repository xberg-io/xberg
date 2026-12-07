//! Two code listings set side by side, as a slide compares a Java class with its C++ twin
//! (#3928). Their lines share baselines, so a row-by-row read alternates the two languages line
//! by line and neither listing can be read. A band of rows that an empty corridor splits, with
//! code on both sides of it, is read side by side: the left side top to bottom, then the right.
//!
//! The code test is what keeps tables, prose and one listing's aligned columns out: the cells of
//! a table and the lines of a paragraph do not end in `{`, `}` or `;`, and the second column of
//! one listing (`case 1: a = 1;   break;`) opens and closes no block of its own.

use xberg_native_pdf::layout::TextSpan;

use super::super::span_geometry::is_unrotated;
use super::super::text::span_has_ink;

/// Baseline difference, as a fraction of the glyph height, within which consecutive spans share a row.
const SAME_ROW_FRACTION: f32 = 0.2;
/// Narrowest corridor between the two listings, in median glyph heights of the page: the spaces
/// between the words of one line are narrower. The median, not the tallest, so a slide title
/// above the listings does not set the measure.
const MIN_CORRIDOR_HEIGHTS: f32 = 2.0;
/// Fewest lines that open or close a block or end a statement on each side of the corridor.
const MIN_LISTING_ROWS: usize = 3;
/// Most rows one band scan reads, so a page whose every row fails to open a band costs a bounded
/// scan per row rather than one to the page's end.
const MAX_BAND_ROWS: usize = 128;
/// Most words in each label of the row of labels under two listings (`Java`, `C++`).
const MAX_LABEL_WORDS: usize = 3;

/// Read every band of `spans` that sets two code listings side by side one listing after the
/// other, leaving all other spans in place. `spans` come top to bottom, then left to right, and
/// hold one page: each page of a two-up sheet is read on its own.
pub(super) fn read_side_by_side_listings(spans: &mut [TextSpan]) {
    let statements = spans.iter().filter(|span| is_statement(span.text.trim())).count();
    if statements < 2 * MIN_LISTING_ROWS {
        return;
    }
    let rows = sequence_rows(spans);
    let heights: Vec<f32> = spans
        .iter()
        .filter(|span| span_has_ink(span))
        .map(|span| span.bbox.height)
        .collect();
    let min_corridor = median(&heights) * MIN_CORRIDOR_HEIGHTS;
    let mut first = 0;
    while first < rows.len() {
        let window = &rows[first..rows.len().min(first + MAX_BAND_ROWS)];
        let Some((start, end, corridor)) = listing_band(spans, window, min_corridor) else {
            first += 1;
            continue;
        };
        read_band_side_by_side(&mut spans[rows[first + start].start..rows[first + end].end], corridor);
        first += end + 1;
    }
}

/// Move the spans left of `corridor` ahead of the ones right of it. A whitespace span whose box
/// reaches into the corridor keeps to the side of the ink span it follows, as it joins that span's
/// row; one wholly on a side, such as the indentation before a line, goes by its position.
fn read_band_side_by_side(band: &mut [TextSpan], corridor: (f32, f32)) {
    let mut ink_right = false;
    let mut keyed: Vec<(bool, TextSpan)> = band
        .iter_mut()
        .map(|span| {
            let right = if span_has_ink(span) {
                ink_right = !is_left_of(span, corridor);
                ink_right
            } else if span.bbox.x < corridor.1 && span.bbox.x + span.bbox.width > corridor.0 {
                ink_right
            } else {
                !is_left_of(span, corridor)
            };
            (right, std::mem::take(span))
        })
        .collect();
    // A stable sort keeps each side top to bottom. ~keep
    keyed.sort_by_key(|(right, _)| *right);
    for (slot, (_, span)) in band.iter_mut().zip(keyed) {
        *slot = span;
    }
}

/// A run of consecutive spans on one baseline.
struct Row {
    start: usize,
    end: usize,
}

/// Split `spans` into runs of consecutive ink spans on one baseline; a whitespace span joins
/// the row it follows.
fn sequence_rows(spans: &[TextSpan]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut row_anchor: Option<usize> = None;
    for (index, span) in spans.iter().enumerate() {
        if !span_has_ink(span)
            && let Some(row) = rows.last_mut()
        {
            row.end = index + 1;
            continue;
        }
        let joins = row_anchor.is_some_and(|anchor| {
            let anchor = &spans[anchor];
            (span.bbox.y - anchor.bbox.y).abs() <= SAME_ROW_FRACTION * anchor.bbox.height.min(span.bbox.height)
        });
        if joins && let Some(row) = rows.last_mut() {
            row.end = index + 1;
            continue;
        }
        rows.push(Row {
            start: index,
            end: index + 1,
        });
        row_anchor = span_has_ink(span).then_some(index);
    }
    rows
}

fn is_upright(span: &TextSpan) -> bool {
    is_unrotated(span)
        && span.bbox.x.is_finite()
        && span.bbox.y.is_finite()
        && span.bbox.width.is_finite()
        && span.bbox.height.is_finite()
        && span.bbox.height > 0.0
}

fn is_left_of(span: &TextSpan, corridor: (f32, f32)) -> bool {
    span.bbox.x + span.bbox.width * 0.5 < (corridor.0 + corridor.1) * 0.5
}

/// The band of rows from the first of `rows` on that an empty corridor at least `min_corridor`
/// wide splits into two code listings: the index of its first and last row and the corridor's
/// left and right edge. The rows grow one by one while a corridor stays open, then [`accept`]
/// trims them to the listings.
fn listing_band(spans: &[TextSpan], rows: &[Row], min_corridor: f32) -> Option<(usize, usize, (f32, f32))> {
    let mut occupied: Vec<(f32, f32)> = Vec::new();
    let mut band: Option<(usize, (f32, f32))> = None;
    for (index, row) in rows.iter().enumerate() {
        for span in spans[row.start..row.end].iter().filter(|span| span_has_ink(span)) {
            if !is_upright(span) {
                return accept(spans, rows, band);
            }
            occupied.push((span.bbox.x, span.bbox.x + span.bbox.width));
        }
        merge_extents(&mut occupied);
        match widest_gap(&occupied, min_corridor) {
            Some(corridor) => band = Some((index + 1, corridor)),
            None if band.is_some() => break,
            None => {}
        }
    }
    accept(spans, rows, band)
}

/// The first `count` rows trimmed to the listings, when they read as two: from the first row with
/// text on both sides of the corridor to the last such row that holds code, on through the code
/// lines the taller listing runs on alone, and one row of short labels under the listings. Each
/// side must hold at least `MIN_LISTING_ROWS` lines that open or close a block or end a statement,
/// those lines with its comment lines must be at least half of its lines, and it must open a block
/// and close one: a listing's label (`Java`) and its access specifiers (`private:`) are not code by
/// the test, a table cell or a line of prose never is, and a column of aligned trailing comments
/// or of `break;` statements beside one listing does not make a second listing.
fn accept(spans: &[TextSpan], rows: &[Row], band: Option<(usize, (f32, f32))>) -> Option<(usize, usize, (f32, f32))> {
    let (count, corridor) = band?;
    let side_line = |row: &Row, left: bool| {
        spans[row.start..row.end]
            .iter()
            .filter(|span| span_has_ink(span) && is_left_of(span, corridor) == left)
            .map(|span| span.text.trim())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let lines: Vec<[String; 2]> = rows[..count]
        .iter()
        .map(|row| [side_line(row, true), side_line(row, false)])
        .collect();
    let two_sided = |line: &[String; 2]| line.iter().all(|side| !side.is_empty());
    let holds_code = |line: &[String; 2]| line.iter().any(|side| is_statement(side) || is_comment(side));
    let start = lines.iter().position(two_sided)?;
    let mut end = lines.iter().rposition(|line| two_sided(line) && holds_code(line))?;
    while lines.get(end + 1).is_some_and(holds_code) {
        end += 1;
    }
    if lines
        .get(end + 1)
        .is_some_and(|line| two_sided(line) && line.iter().all(|side| is_label(side)))
    {
        end += 1;
    }
    let side_reads_as_code = |side: usize| {
        let side_lines: Vec<&str> = lines[start..=end]
            .iter()
            .map(|line| line[side].as_str())
            .filter(|line| !line.is_empty())
            .collect();
        let statements = side_lines.iter().filter(|line| is_statement(line)).count();
        let comments = side_lines.iter().filter(|line| is_comment(line)).count();
        let opens = side_lines.iter().any(|line| line.ends_with('{'));
        let closes = side_lines.iter().any(|line| line.starts_with('}'));
        statements >= MIN_LISTING_ROWS && (statements + comments) * 2 >= side_lines.len() && opens && closes
    };
    (side_reads_as_code(0) && side_reads_as_code(1)).then_some((start, end, corridor))
}

/// Whether a line of C-family code opens or closes a block or ends a statement.
fn is_statement(line: &str) -> bool {
    line.ends_with(['{', '}', ';'])
}

fn is_comment(line: &str) -> bool {
    line.starts_with("//")
}

/// Whether a line reads as a listing's label: a few words that are neither code nor a comment.
fn is_label(line: &str) -> bool {
    line.split_whitespace().count() <= MAX_LABEL_WORDS && !is_statement(line) && !is_comment(line)
}

fn median(values: &[f32]) -> f32 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    sorted.get(sorted.len() / 2).copied().unwrap_or(0.0)
}

/// Sort `extents` and merge the ones that overlap.
fn merge_extents(extents: &mut Vec<(f32, f32)>) {
    extents.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f32, f32)> = Vec::with_capacity(extents.len());
    for &(left, right) in extents.iter() {
        match merged.last_mut() {
            Some(last) if left <= last.1 => last.1 = last.1.max(right),
            _ => merged.push((left, right)),
        }
    }
    *extents = merged;
}

/// The widest gap between two merged extents, when it is at least `min_width` wide.
fn widest_gap(extents: &[(f32, f32)], min_width: f32) -> Option<(f32, f32)> {
    extents
        .windows(2)
        .map(|pair| (pair[0].1, pair[1].0))
        .filter(|(left, right)| right - left >= min_width)
        .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::native::hierarchy::test_spans::{rows, texts};

    const GLYPH_HEIGHT: f32 = 4.4;

    fn span(text: &str, x: f32, y: f32, width: f32) -> TextSpan {
        super::super::test_spans::span(text, x, y, width, GLYPH_HEIGHT)
    }

    /// The #3928 slide: a Java class beside its C++ twin, their lines partly on shared
    /// baselines, a title above, the language labels below and a sentence under them all.
    fn java_beside_cpp() -> Vec<TextSpan> {
        vec![
            span("Comparison", 524.0, 470.0, 50.0),
            span("public class Person {", 530.0, 436.0, 48.0),
            span("private String mName;", 532.0, 427.0, 50.0),
            span("// Constructor", 532.0, 417.0, 36.0),
            span("public Person(String name) {", 532.0, 412.0, 66.0),
            span("mName=name;", 536.0, 406.0, 27.0),
            span("}", 532.0, 401.0, 5.0),
            span("}", 530.0, 395.0, 5.0),
            span("class Person {", 645.0, 436.0, 33.0),
            span("private:", 647.0, 427.0, 20.0),
            span("std::string mName;", 650.0, 422.0, 45.0),
            span("public:", 647.0, 412.0, 18.0),
            span("Person(std::string &name) {", 650.0, 406.0, 66.0),
            span("mName=name;", 654.0, 401.0, 29.0),
            span("};", 645.0, 394.0, 5.0),
            span("Java", 602.0, 380.0, 14.0),
            span("C++", 700.0, 380.0, 13.0),
            span(
                "Both classes keep the name in one field of their own.",
                524.0,
                360.0,
                200.0,
            ),
        ]
    }

    #[test]
    fn two_listings_side_by_side_are_read_one_after_the_other() {
        let mut spans = rows(java_beside_cpp());

        read_side_by_side_listings(&mut spans);

        assert_eq!(
            texts(&spans),
            [
                "Comparison",
                "public class Person {",
                "private String mName;",
                "// Constructor",
                "public Person(String name) {",
                "mName=name;",
                "}",
                "}",
                "Java",
                "class Person {",
                "private:",
                "std::string mName;",
                "public:",
                "Person(std::string &name) {",
                "mName=name;",
                "};",
                "C++",
                "Both classes keep the name in one field of their own.",
            ]
        );
    }

    /// Read `page` and assert it keeps its row order. Each page holds the `2 * MIN_LISTING_ROWS`
    /// statements that let the pass look at it, and a band the code test alone turns away.
    fn assert_keeps_row_order(page: Vec<TextSpan>) {
        let mut spans = rows(page);
        let statements = spans.iter().filter(|span| is_statement(span.text.trim())).count();
        assert!(statements >= 2 * MIN_LISTING_ROWS, "{statements} statements");
        let before: Vec<String> = texts(&spans).into_iter().map(str::to_owned).collect();

        read_side_by_side_listings(&mut spans);

        assert_eq!(texts(&spans), before);
    }

    /// One row per pair, `left` at x 100 and `right` at x 220, 10 apart from y 500 down.
    fn two_columns(pairs: &[(&str, &str)]) -> Vec<TextSpan> {
        pairs
            .iter()
            .enumerate()
            .flat_map(|(index, (left, right))| {
                let y = 500.0 - 10.0 * index as f32;
                [
                    span(left, 100.0, y, 5.0 * left.len() as f32 / 2.0),
                    span(right, 220.0, y, 5.0 * right.len() as f32 / 2.0),
                ]
            })
            .filter(|span| !span.text.is_empty())
            .collect()
    }

    #[test]
    fn a_cheat_sheet_table_whose_columns_leave_a_corridor_keeps_its_row_order() {
        assert_keeps_row_order(two_columns(&[
            ("Statement", "Meaning"),
            ("int x = 1;", "declares x"),
            ("x += 2;", "adds two"),
            ("x--;", "subtracts one"),
            ("return x;", "hands x back"),
            ("break;", "leaves the loop"),
            ("continue;", "starts the next pass"),
        ]));
    }

    #[test]
    fn a_listing_with_aligned_trailing_comments_keeps_its_row_order() {
        assert_keeps_row_order(two_columns(&[
            ("int sum(int x, int y) {", ""),
            ("int a = x;", "// the first value"),
            ("int b = y;", "// the second value"),
            ("int c = a + b;", "// their sum"),
            ("log(c);", "// shows it"),
            ("check(c);", "// tests it"),
            ("return c;", "// hands it back"),
            ("}", ""),
        ]));
    }

    #[test]
    fn a_switch_whose_breaks_align_in_a_column_keeps_its_row_order() {
        assert_keeps_row_order(two_columns(&[
            ("switch (k) {", ""),
            ("case 1: a = 1;", "break;"),
            ("case 2: a = 4;", "break;"),
            ("case 3: a = 9;", "break;"),
            ("case 4: a = 16;", "break;"),
            ("default: a = 0;", "break;"),
            ("}", ""),
        ]));
    }

    #[test]
    fn rows_beside_the_listings_but_outside_them_keep_their_place() {
        let mut page = java_beside_cpp();
        page.pop();
        page.push(span("3/12", 700.0, 480.0, 12.0));
        page.push(span("Author", 524.0, 360.0, 30.0));
        page.push(span("Lecture 3", 700.0, 360.0, 30.0));
        let mut spans = rows(page);

        read_side_by_side_listings(&mut spans);

        let order = texts(&spans);
        assert_eq!(order[..3], ["3/12", "Comparison", "public class Person {"]);
        assert_eq!(order[order.len() - 2..], ["Author", "Lecture 3"]);
    }

    #[test]
    fn a_blank_span_reaching_across_the_corridor_stays_with_the_span_it_follows() {
        let mut page = java_beside_cpp();
        // The corridor runs from the `Java` label's right edge (616) to the C++ listing (645); the
        // blank's centre (635) lies right of its middle, its row's ink span left of it.
        page.push(span(" ", 600.0, 427.0, 70.0));
        let mut spans = rows(page);

        read_side_by_side_listings(&mut spans);

        let order = texts(&spans);
        let line = order.iter().position(|text| *text == "private String mName;").unwrap();
        assert_eq!(order[line + 1], " ");
        assert_eq!(order.iter().position(|text| *text == "Java"), Some(9));
    }

    #[test]
    fn an_indentation_blank_right_of_the_corridor_stays_with_the_line_it_indents() {
        let mut page = java_beside_cpp();
        // After the Java listing's `}` on its row, wholly right of the corridor (616 to 645).
        page.push(span(" ", 646.0, 401.0, 8.0));
        let mut spans = rows(page);

        read_side_by_side_listings(&mut spans);

        let order = texts(&spans);
        let line = order.iter().rposition(|text| *text == "mName=name;").unwrap();
        assert_eq!(order[line - 1], " ");
        assert_eq!(order.iter().position(|text| *text == "Java"), Some(8));
    }

    #[test]
    fn a_table_header_under_the_listings_is_not_read_as_their_labels() {
        let mut page = java_beside_cpp();
        page.truncate(page.len() - 3);
        page.push(span("Field kept by the class", 530.0, 380.0, 60.0));
        page.push(span("Field kept by the struct", 645.0, 380.0, 60.0));
        let mut spans = rows(page);

        read_side_by_side_listings(&mut spans);

        let order = texts(&spans);
        assert_eq!(
            order[order.len() - 3..],
            ["};", "Field kept by the class", "Field kept by the struct"]
        );
    }

    #[test]
    fn a_listing_beside_prose_keeps_its_row_order() {
        assert_keeps_row_order(two_columns(&[
            ("public class Person {", "The class keeps"),
            ("private String mName;", "one field"),
            ("private int mAge;", "for the name,"),
            ("public Person() {", "one for the age"),
            ("mName = null;", "and a constructor"),
            ("mAge = 0;", "that clears"),
            ("}", "them both."),
            ("}", ""),
        ]));
    }
}
