//! Line-numbered code listings: a gutter of consecutive integers beside monospace code.
//!
//! The gutter is set in another face than the code, so the lines are not all monospace and the
//! paragraph builder joins the whole listing into one running paragraph.

use super::super::types::{PdfLine, PdfParagraph};
use super::{SegmentData, finish_pdf_line};

/// Fewest numbered lines that need no further evidence that they are code.
const MIN_UNPROVEN_LINES: usize = 3;
/// How far apart, in font sizes, two baselines of one printed line may be.
const ROW_TOLERANCE_IN_EM: f32 = 0.3;
/// How far apart, in points, the right edges of right-aligned line numbers may be.
const GUTTER_TOLERANCE: f32 = 2.0;

/// A run of segments that is either a listing or anything else, in the input order.
pub(super) enum Chunk {
    Prose(Vec<SegmentData>),
    Listing(PdfParagraph),
}

/// One printed line: a range of segments that share a baseline.
struct Row {
    start: usize,
    end: usize,
}

struct Gutter {
    number: u32,
    right: f32,
}

fn rows(segments: &[SegmentData]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        match rows.last_mut() {
            Some(row)
                if segment.is_unrotated()
                    && segments[row.start].is_unrotated()
                    && (segments[row.start].baseline_y - segment.baseline_y).abs()
                        <= segment.font_size * ROW_TOLERANCE_IN_EM =>
            {
                row.end = index + 1;
            }
            _ => rows.push(Row {
                start: index,
                end: index + 1,
            }),
        }
    }
    rows
}

fn is_code(segments: &[SegmentData]) -> bool {
    segments
        .iter()
        .all(|segment| segment.is_unrotated() && segment.is_monospace)
}

/// The line number that opens `row`, when only monospace code follows it.
fn gutter(row: &[SegmentData]) -> Option<Gutter> {
    let (first, code) = row.split_first()?;
    let text = first.text.trim();
    if !first.is_unrotated() || !text.bytes().all(|byte| byte.is_ascii_digit()) || !is_code(code) {
        return None;
    }
    let right = first.x + first.width;
    if code.first().is_some_and(|segment| segment.x <= right) {
        return None;
    }
    Some(Gutter {
        number: text.parse().ok()?,
        right,
    })
}

/// The end of the listing that starts at `rows[start]`, and how many numbered lines it holds.
/// A line without a number belongs to it when it is a wrapped line: code right of the gutter.
fn listing_end(segments: &[SegmentData], rows: &[Row], start: usize) -> Option<usize> {
    let first = gutter(&segments[rows[start].start..rows[start].end])?;
    let mut number = first.number;
    let mut numbered = 1;
    let mut end = start + 1;
    for (index, row) in rows.iter().enumerate().skip(start + 1) {
        let line = &segments[row.start..row.end];
        match gutter(line) {
            Some(next)
                if number.checked_add(1) == Some(next.number)
                    && (next.right - first.right).abs() <= GUTTER_TOLERANCE =>
            {
                number = next.number;
                numbered += 1;
            }
            _ if is_code(line) && line.first().is_some_and(|segment| segment.x > first.right) => {}
            _ => break,
        }
        end = index + 1;
    }
    let proven = numbered >= MIN_UNPROVEN_LINES
        || (first.number == 1
            && rows[start..end].iter().any(|row| {
                let code = segments[row.start + 1..row.end]
                    .iter()
                    .map(|segment| segment.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                crate::pdf::table_reconstruct::has_code_token(&code, true)
            }));
    proven.then_some(end)
}

/// The listing's text, one printed line per line, each segment placed in its character column.
fn listing_text(lines: &[(Option<String>, &[SegmentData])]) -> String {
    let code = || lines.iter().flat_map(|(_, code)| code.iter());
    let left = code().map(|segment| segment.x).fold(f32::INFINITY, f32::min);
    // The longest segment gives the steadiest measure of the face's one advance width. ~keep
    let advance = code()
        .max_by_key(|segment| segment.text.chars().count())
        .map_or(0.0, |segment| {
            segment.width / segment.text.chars().count().max(1) as f32
        });
    let number_width = lines
        .iter()
        .filter_map(|(number, _)| number.as_ref().map(String::len))
        .max()
        .unwrap_or(0);

    lines
        .iter()
        .map(|(number, code)| {
            let mut line = String::new();
            for segment in *code {
                let column = if advance > 0.0 {
                    ((segment.x - left) / advance).round().max(0.0) as usize
                } else {
                    0
                };
                let written = line.chars().count();
                line.extend(std::iter::repeat_n(' ', column.saturating_sub(written)));
                line.push_str(segment.text.trim_end());
            }
            let number = number.as_deref().unwrap_or("");
            format!("{number:>number_width$} {line}").trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn listing_paragraph(segments: Vec<SegmentData>, rows: &[Row]) -> PdfParagraph {
    let offset = rows[0].start;
    let split: Vec<(Option<String>, &[SegmentData])> = rows
        .iter()
        .map(|row| {
            let line = &segments[row.start - offset..row.end - offset];
            match gutter(line) {
                Some(_) => (Some(line[0].text.trim().to_string()), &line[1..]),
                None => (None, line),
            }
        })
        .collect();
    let text = listing_text(&split);
    let font_size = split
        .iter()
        .find_map(|(_, code)| code.first())
        .unwrap_or(&segments[0])
        .font_size;
    let mut remaining = segments.into_iter();
    let lines: Vec<PdfLine> = rows
        .iter()
        .map(|row| {
            let line: Vec<SegmentData> = remaining.by_ref().take(row.end - row.start).collect();
            let baseline = line.first().map_or(0.0, |segment| segment.baseline_y);
            finish_pdf_line(line, baseline)
        })
        .collect();

    PdfParagraph {
        word_count: text.split_whitespace().count(),
        text,
        lines,
        dominant_font_size: font_size,
        heading_level: None,
        is_bold: false,
        is_list_item: false,
        is_code_block: true,
        is_formula: false,
        is_page_furniture: false,
        layout_class: None,
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: None,
        block_bbox: None,
    }
}

/// Cut `segments` into the listings they hold and the runs between them.
pub(super) fn split(segments: Vec<SegmentData>) -> Vec<Chunk> {
    let rows = rows(&segments);
    let mut listings: Vec<std::ops::Range<usize>> = Vec::new();
    let mut index = 0;
    while index < rows.len() {
        match listing_end(&segments, &rows, index) {
            Some(end) => {
                listings.push(index..end);
                index = end;
            }
            None => index += 1,
        }
    }
    if listings.is_empty() {
        return vec![Chunk::Prose(segments)];
    }

    let mut chunks = Vec::new();
    let mut remaining = segments.into_iter();
    let mut consumed = 0;
    for listing in listings {
        let (start, end) = (rows[listing.start].start, rows[listing.end - 1].end);
        if start > consumed {
            chunks.push(Chunk::Prose(remaining.by_ref().take(start - consumed).collect()));
        }
        let lines = remaining.by_ref().take(end - start).collect();
        chunks.push(Chunk::Listing(listing_paragraph(lines, &rows[listing])));
        consumed = end;
    }
    let tail: Vec<SegmentData> = remaining.collect();
    if !tail.is_empty() {
        chunks.push(Chunk::Prose(tail));
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADVANCE: f32 = 6.0;
    const CODE_LEFT: f32 = 90.0;

    fn segment(text: &str, x: f32, baseline: f32, monospace: bool) -> SegmentData {
        SegmentData {
            text: text.to_string(),
            x,
            y: baseline,
            width: text.chars().count() as f32 * ADVANCE,
            height: 10.0,
            font_size: 10.0,
            is_bold: false,
            is_italic: false,
            is_monospace: monospace,
            baseline_y: baseline,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            ink_extent: None,
        }
    }

    /// The gutter number of one line: proportional, right-aligned at x = 80, a shade off the
    /// code's baseline, as a LaTeX listing sets it.
    fn number(value: u32, baseline: f32) -> SegmentData {
        let text = value.to_string();
        let x = 80.0 - text.chars().count() as f32 * ADVANCE;
        segment(&text, x, baseline + 1.0, false)
    }

    fn code(text: &str, column: usize, baseline: f32) -> SegmentData {
        segment(text, CODE_LEFT + column as f32 * ADVANCE, baseline, true)
    }

    fn listings(segments: Vec<SegmentData>) -> Vec<String> {
        split(segments)
            .into_iter()
            .filter_map(|chunk| match chunk {
                Chunk::Listing(paragraph) => Some(paragraph.text),
                Chunk::Prose(_) => None,
            })
            .collect()
    }

    #[test]
    fn a_numbered_listing_keeps_its_lines_indentation_and_wrapped_lines() {
        let segments = vec![
            segment("Here is an example:", 60.0, 730.0, false),
            number(1, 700.0),
            code("defmodule GitHub", 0, 700.0),
            code("do", 17, 700.0),
            number(2, 688.0),
            number(3, 676.0),
            code("# pass options to the", 2, 676.0),
            code("parameter", 4, 664.0),
            number(4, 652.0),
            code("end", 0, 652.0),
            segment("The prose resumes.", 60.0, 620.0, false),
        ];

        assert_eq!(
            listings(segments),
            vec!["1 defmodule GitHub do\n2\n3   # pass options to the\n      parameter\n4 end".to_string()]
        );
    }

    #[test]
    fn a_one_line_listing_needs_a_code_token() {
        let listing = vec![number(1, 700.0), code("config :oauth2, debug: true", 0, 700.0)];
        assert_eq!(listings(listing), vec!["1 config :oauth2, debug: true".to_string()]);

        let label = vec![number(1, 700.0), code("Introduction", 0, 700.0)];
        assert!(listings(label).is_empty());
    }

    #[test]
    fn numbered_proportional_rows_are_not_a_listing() {
        let segments = (1..=4)
            .flat_map(|row| {
                let baseline = 700.0 - row as f32 * 12.0;
                [
                    number(row, baseline),
                    segment("Water (fresh)", CODE_LEFT, baseline, false),
                ]
            })
            .collect();
        assert!(listings(segments).is_empty());
    }

    #[test]
    fn a_listing_keeps_a_sigil_the_ligature_repair_would_rewrite() {
        let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("pdf");
        builder.push_code("1 # key: value, #default", None, None, None);
        let mut element = builder.build().elements.remove(0);
        super::super::normalize_element_text(&mut element, false);
        assert_eq!(element.text, "1 # key: value, #default");
    }

    #[test]
    fn numbers_that_skip_do_not_make_a_listing() {
        let segments = [2, 4, 6, 8]
            .into_iter()
            .flat_map(|value| {
                let baseline = 700.0 - value as f32 * 12.0;
                [number(value, baseline), code("value", 0, baseline)]
            })
            .collect();
        assert!(listings(segments).is_empty());
    }
}
