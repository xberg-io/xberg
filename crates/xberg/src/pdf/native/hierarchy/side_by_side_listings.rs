//! Two code listings set side by side, as a slide compares a Java class with its C++ twin
//! (#3928). Their lines share baselines, so a row-by-row read alternates the two languages line
//! by line and neither listing can be read. A band of rows that an empty corridor splits, with
//! code on both sides of it, is read side by side: the left side top to bottom, then the right.
//!
//! The code test is what keeps tables and prose out: the cells of a table and the lines of a
//! paragraph do not end in `{`, `}` or `;`, so a table whose columns leave a corridor keeps its
//! row order.

use xberg_native_pdf::layout::TextSpan;

use super::super::text::span_has_ink;

/// Baseline difference, as a fraction of the glyph height, within which consecutive spans share a row.
const SAME_ROW_FRACTION: f32 = 0.2;
/// Narrowest corridor between the two listings, in median glyph heights of the page: the spaces
/// between the words of one line are narrower. The median, not the tallest, so a slide title
/// above the listings does not set the measure.
const MIN_CORRIDOR_HEIGHTS: f32 = 2.0;
/// Fewest lines that open or close a block or end a statement on each side of the corridor.
const MIN_LISTING_ROWS: usize = 3;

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
        let Some((start, end, corridor)) = listing_band(spans, &rows[first..], min_corridor) else {
            first += 1;
            continue;
        };
        let band = &mut spans[rows[first + start].start..rows[first + end].end];
        // A stable sort keeps each side top to bottom. ~keep
        band.sort_by_key(|span| !is_left_of(span, corridor));
        first += end + 1;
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
    span.rotation_degrees == 0.0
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
/// lines the taller listing runs on alone, and one row of labels under the listings. Each side must hold at least `MIN_LISTING_ROWS` lines that open or close
/// a block or end a statement, and those lines with its comment lines must be at least half of
/// its lines: a listing's label (`Java`) and its access specifiers (`private:`) are not code by
/// the test, a table cell or a line of prose never is, and a column of aligned trailing comments
/// alone does not make a listing.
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
    if lines.get(end + 1).is_some_and(two_sided) {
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
        statements >= MIN_LISTING_ROWS && (statements + comments) * 2 >= side_lines.len()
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

    #[test]
    fn a_table_whose_columns_leave_a_corridor_keeps_its_row_order() {
        let table = vec![
            span("Region", 100.0, 500.0, 30.0),
            span("Revenue", 200.0, 500.0, 35.0),
            span("North", 100.0, 490.0, 25.0),
            span("1200", 200.0, 490.0, 20.0),
            span("South", 100.0, 480.0, 25.0),
            span("1350", 200.0, 480.0, 20.0),
            span("East", 100.0, 470.0, 20.0),
            span("990", 200.0, 470.0, 15.0),
        ];
        let mut spans = rows(table);
        let before: Vec<String> = texts(&spans).into_iter().map(str::to_owned).collect();

        read_side_by_side_listings(&mut spans);

        assert_eq!(texts(&spans), before);
    }

    #[test]
    fn a_listing_with_aligned_trailing_comments_keeps_its_row_order() {
        let listing = vec![
            span("int x = 1;", 100.0, 500.0, 25.0),
            span("// the first value", 200.0, 500.0, 45.0),
            span("int y = 2;", 100.0, 490.0, 25.0),
            span("// the second value", 200.0, 490.0, 48.0),
            span("int z = x + y;", 100.0, 480.0, 35.0),
            span("// their sum", 200.0, 480.0, 30.0),
            span("print(z);", 100.0, 470.0, 22.0),
            span("// shows 3", 200.0, 470.0, 25.0),
        ];
        let mut spans = rows(listing);
        let before: Vec<String> = texts(&spans).into_iter().map(str::to_owned).collect();

        read_side_by_side_listings(&mut spans);

        assert_eq!(texts(&spans), before);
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
    fn a_listing_beside_prose_keeps_its_row_order() {
        let page = vec![
            span("public class Person {", 100.0, 500.0, 48.0),
            span("The class keeps", 200.0, 500.0, 40.0),
            span("private String mName;", 102.0, 490.0, 50.0),
            span("one field and", 200.0, 490.0, 35.0),
            span("public Person() {", 102.0, 480.0, 40.0),
            span("one constructor", 200.0, 480.0, 40.0),
            span("}", 100.0, 470.0, 5.0),
            span("for the name.", 200.0, 470.0, 35.0),
        ];
        let mut spans = rows(page);
        let before: Vec<String> = texts(&spans).into_iter().map(str::to_owned).collect();

        read_side_by_side_listings(&mut spans);

        assert_eq!(texts(&spans), before);
    }
}
