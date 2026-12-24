//! Line-numbered code listings: a gutter of consecutive integers beside monospace code.
//!
//! The gutter is set in another face than the code, so the lines are not all monospace and the
//! paragraph builder joins the whole listing into one running paragraph.

use super::super::lines::segments_need_space;
use super::super::types::{PdfLine, PdfParagraph};
use super::{SegmentData, finish_pdf_line};

/// Fewest numbered lines that need no strong code token to be a listing.
const MIN_WEAKLY_PROVEN_LINES: usize = 3;
/// Fewest words that make a line without a code token read as a sentence.
const MIN_PROSE_WORDS: usize = 5;
/// How far apart, in advance widths, two runs on a line must be to be separate words.
const WORD_GAP_IN_ADVANCES: f32 = 0.25;
/// How far apart, in font sizes, two baselines of one printed line may be.
const ROW_TOLERANCE_IN_EM: f32 = 0.3;
/// Furthest below the line above, in font sizes, that a wrapped line's baseline may sit.
const WRAP_GAP_IN_EM: f32 = 2.0;
/// Furthest below the line above, in font sizes, that the next numbered line's baseline may sit:
/// room for a double-spaced listing, not for the gap between two excerpts.
const NUMBERED_GAP_IN_EM: f32 = 3.0;
/// Widest column a run is padded to. A PDF can scale its glyphs to almost no width, which
/// would turn any gap into millions of columns. ~keep
const MAX_COLUMN: usize = 512;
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

/// Whether a line on `baseline_y` sits under `above`, at most `gap_in_em` font sizes down.
fn follows_at(above: &SegmentData, baseline_y: f32, font_size: f32, gap_in_em: f32) -> bool {
    let gap = above.baseline_y - baseline_y;
    gap >= 0.0 && gap <= font_size * gap_in_em
}

/// Whether `line` sits under `above`, at most `gap_in_em` font sizes down.
fn follows(above: &SegmentData, line: &SegmentData, gap_in_em: f32) -> bool {
    follows_at(above, line.baseline_y, line.font_size, gap_in_em)
}

/// The line number of `row`, when it ends in the same column as the `first` one. A wrapped line
/// can itself be digits only; it starts right of that column, however narrow it is set. ~keep
fn numbered_at(row: &[SegmentData], first: &Gutter) -> Option<Gutter> {
    let starts_in_gutter = row.first().is_some_and(|segment| segment.x <= first.right);
    gutter(row).filter(|next| starts_in_gutter && (next.right - first.right).abs() <= GUTTER_TOLERANCE)
}

/// The end of the listing that starts at `rows[start]`, and how many numbered lines it holds.
/// A line without a number belongs to it when it is a wrapped line: code right of the gutter,
/// directly under the line above.
fn listing_end(segments: &[SegmentData], rows: &[Row], start: usize) -> Option<usize> {
    let first = gutter(&segments[rows[start].start..rows[start].end])?;
    let mut number = first.number;
    let mut numbered = 1;
    let mut end = start + 1;
    let mut code_font_size = segments[rows[start].start..rows[start].end]
        .get(1)
        .map(|segment| segment.font_size);
    for (index, row) in rows.iter().enumerate().skip(start + 1) {
        let line = &segments[row.start..row.end];
        match numbered_at(line, &first) {
            Some(next)
                if number.checked_add(1) == Some(next.number) && {
                    let anchor = line.get(1).unwrap_or(&line[0]);
                    let gap_font_size = line.get(1).map_or_else(
                        || code_font_size.unwrap_or(anchor.font_size),
                        |segment| segment.font_size,
                    );
                    follows_at(
                        &segments[row.start - 1],
                        anchor.baseline_y,
                        gap_font_size,
                        NUMBERED_GAP_IN_EM,
                    )
                } =>
            {
                number = next.number;
                numbered += 1;
                if code_font_size.is_none() {
                    code_font_size = line.get(1).map(|segment| segment.font_size);
                }
            }
            _ if is_code(line)
                && line.first().is_some_and(|segment| {
                    segment.x > first.right && follows(&segments[row.start - 1], segment, WRAP_GAP_IN_EM)
                }) => {}
            _ => break,
        }
        end = index + 1;
    }
    reads_as_code(segments, &rows[start..end], first.number, numbered).then_some(end)
}

/// Whether the numbered rows hold code, not bare numbers (axis labels) or line-numbered prose
/// set in a monospace face (a legislative bill).
fn reads_as_code(segments: &[SegmentData], rows: &[Row], first_number: u32, numbered: usize) -> bool {
    let Some(first) = gutter(&segments[rows[0].start..rows[0].end]) else {
        return false;
    };
    let lines: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            let line = &segments[row.start..row.end];
            numbered_at(line, &first)?;
            let code = line[1..]
                .iter()
                .map(|segment| segment.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            (!code.trim().is_empty()).then_some(code)
        })
        .collect();
    let has_token = |strong_only| {
        lines
            .iter()
            .any(|line| crate::pdf::table_reconstruct::has_code_token(line, strong_only))
    };
    let has_strong_token = has_token(true);
    if numbered < MIN_WEAKLY_PROVEN_LINES {
        return first_number == 1 && has_strong_token;
    }
    // Blank lines are numbered too, but most lines of a listing carry code. ~keep
    let mostly_filled = lines.len() * 2 >= numbered;
    let prose = lines.iter().filter(|line| is_prose_line(line)).count();
    mostly_filled && (has_strong_token || (has_token(false) && prose * 2 <= lines.len()))
}

/// Five words or more, nearly all of them plain alphabetic words.
fn is_prose_line(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let plain = words
        .iter()
        .filter(|word| {
            let word = word.trim_matches(|character: char| "()[]\"'.,;:?!".contains(character));
            !word.is_empty()
                && word
                    .chars()
                    .all(|character| character.is_alphabetic() || matches!(character, '-' | '\''))
        })
        .count();
    words.len() >= MIN_PROSE_WORDS && plain * 5 >= words.len() * 4
}

/// Treat a monospace run that shares its printed line with another face as inline text, so a
/// code word inside a sentence does not split the paragraph. A line that is monospace throughout
/// keeps its flag, and so does a single character: a Courier `o` is a list bullet.
pub(super) fn demote_inline_monospace(segments: &mut [SegmentData]) {
    let rows = rows(segments);
    let mut to_demote: Vec<usize> = Vec::new();
    let mut spaced: Vec<usize> = Vec::new();
    let demoted = |segment: &SegmentData| segment.text.trim().chars().count() > 1;
    let flag_after = |segment: &SegmentData| segment.is_monospace && !demoted(segment);
    for (row_index, row) in rows.iter().enumerate() {
        let line = &segments[row.start..row.end];
        if line
            .iter()
            .any(|segment| !segment.is_monospace && !segment.text.trim().is_empty())
        {
            // A change of face is what separates the words around a code word, and demoting removes
            // it: write the space the original flags would have drawn. ~keep
            spaced.extend((1..line.len()).filter_map(|index| {
                let (previous, next) = (&line[index - 1], &line[index]);
                (previous.is_monospace != next.is_monospace
                    && flag_after(previous) == flag_after(next)
                    && (is_note_number(previous, next)
                        || match (
                            previous.text.split_whitespace().last(),
                            next.text.split_whitespace().next(),
                        ) {
                            (Some(last), Some(first)) => segments_need_space(previous, last, next, first),
                            _ => false,
                        }))
                .then_some(row.start + index - 1)
            }));
            to_demote.extend(
                line.iter()
                    .enumerate()
                    .filter_map(|(index, segment)| demoted(segment).then_some(row.start + index)),
            );
        }
        if row_index > 0 {
            let previous_index = rows[row_index - 1].end - 1;
            let previous = &segments[previous_index];
            let next = &line[0];
            if previous.is_unrotated()
                && next.is_unrotated()
                && previous.is_monospace != next.is_monospace
                && flag_after(previous) == flag_after(next)
                && is_note_number(previous, next)
                && has_horizontal_gap(previous, next)
            {
                spaced.push(previous_index);
            }
        }
    }
    for index in to_demote {
        segments[index].is_monospace = false;
    }
    for index in spaced {
        if !segments[index].text.ends_with(char::is_whitespace) {
            segments[index].text.push(' ');
        }
    }
}

/// A note or footnote number set against the monospace text it numbers: the page draws no gap
/// between them, but they are words of their own. ~keep
fn is_note_number(previous: &SegmentData, next: &SegmentData) -> bool {
    let number = previous.text.trim();
    !previous.is_monospace
        && next.is_monospace
        && !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whether the source leaves a gap between `previous` and `next` along the line.
fn has_horizontal_gap(previous: &SegmentData, next: &SegmentData) -> bool {
    let (_, previous_end) = previous.upright_advance_extent();
    let (next_start, _) = next.upright_advance_extent();
    next_start - previous_end > 0.0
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
            let mut previous_right: Option<f32> = None;
            for segment in *code {
                let column = if advance > 0.0 {
                    (((segment.x - left) / advance).round().max(0.0) as usize).min(MAX_COLUMN)
                } else {
                    0
                };
                let written = line.chars().count();
                let mut padding = column.saturating_sub(written);
                // A run whose column is already written over must still not fuse with the text. ~keep
                let apart =
                    previous_right.is_some_and(|right| (segment.x - right).abs() > advance * WORD_GAP_IN_ADVANCES);
                if padding == 0 && apart && !line.ends_with(' ') && !segment.text.starts_with(' ') {
                    padding = 1;
                }
                line.extend(std::iter::repeat_n(' ', padding));
                line.push_str(segment.text.trim_end());
                previous_right = Some(segment.x + segment.width);
            }
            let number = number.as_deref().unwrap_or("");
            format!("{number:>number_width$} {line}").trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn listing_paragraph(segments: Vec<SegmentData>, rows: &[Row]) -> PdfParagraph {
    let offset = rows[0].start;
    let first = gutter(&segments[..rows[0].end - offset]);
    let split: Vec<(Option<String>, &[SegmentData])> = rows
        .iter()
        .map(|row| {
            let line = &segments[row.start - offset..row.end - offset];
            match first.as_ref().and_then(|first| numbered_at(line, first)) {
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
            vertical_writing: false,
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
            heading_text: None,
            ink_extent: None,
            text_style: None,
            inferred_space_offsets: Vec::new(),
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

    fn paragraph_text(segments: Vec<SegmentData>) -> String {
        let paragraphs = super::super::segments_to_paragraphs(segments, &[], &[], &Default::default());
        paragraphs
            .iter()
            .map(|paragraph| {
                super::super::super::assembly::extract_text_and_annotations(paragraph, &Default::default()).0
            })
            .collect::<Vec<_>>()
            .join(" ")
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
    fn a_wrapped_line_of_digits_is_code_not_a_line_number() {
        let segments = vec![
            number(1, 700.0),
            code("config :app, port:", 0, 700.0),
            code("8080", 4, 688.0),
            number(2, 676.0),
            code("end", 0, 676.0),
        ];
        assert_eq!(
            listings(segments),
            vec!["1 config :app, port:\n      8080\n2 end".to_string()]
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

        element.annotations = vec![crate::types::builder::bold(0, 1)];
        super::super::normalize_element_text(&mut element, false);
        assert_eq!(element.text, "1 # key: value, #default");
    }

    #[test]
    fn a_column_of_bare_numbers_is_not_a_listing() {
        let segments = (3..=6)
            .map(|value| number(value, 700.0 - value as f32 * 12.0))
            .collect();
        assert!(listings(segments).is_empty());
    }

    #[test]
    fn line_numbered_prose_in_a_monospace_face_is_not_a_listing() {
        let prose = [
            "for the purpose of enabling a provider to originate or terminate",
            "telecommunication services within the local exchange. Except for",
            "access service to a person who is not a provider.",
            "(b) \"Basic local exchange service\" or \"local exchange service\"",
        ];
        let segments = prose
            .iter()
            .zip(1..)
            .flat_map(|(text, value)| {
                let baseline = 700.0 - value as f32 * 12.0;
                [number(value, baseline), code(text, 0, baseline)]
            })
            .collect();
        assert!(listings(segments).is_empty());
    }

    #[test]
    fn runs_that_overrun_their_column_stay_separate_words() {
        let segments = vec![
            number(1, 700.0),
            code("x = per_second.call()", 0, 700.0),
            segment("by wire", CODE_LEFT + 20.0 * ADVANCE, 700.0, true),
        ];
        assert_eq!(listings(segments), vec!["1 x = per_second.call() by wire".to_string()]);
    }

    #[test]
    fn a_monospace_word_inside_a_sentence_loses_its_monospace_flag() {
        let mut segments = vec![
            segment("The ", 90.0, 700.0, false),
            segment("export", 114.0, 700.0, true),
            code("$ make", 0, 688.0),
            segment("o", 90.0, 676.0, true),
            segment("Switches", 114.0, 676.0, false),
        ];
        demote_inline_monospace(&mut segments);
        let flags: Vec<bool> = segments.iter().map(|segment| segment.is_monospace).collect();
        assert_eq!(flags, vec![false, false, true, true, false]);
    }

    #[test]
    fn a_monospace_line_after_a_vertical_gap_is_not_a_wrapped_line() {
        let segments = vec![
            number(1, 700.0),
            code("def run do", 0, 700.0),
            number(2, 688.0),
            code(":ok", 2, 688.0),
            number(3, 676.0),
            code("end", 0, 676.0),
            code("Press any key to continue.", 2, 500.0),
        ];
        assert_eq!(listings(segments), vec!["1 def run do\n2   :ok\n3 end".to_string()]);
    }

    #[test]
    fn short_numbered_sentences_without_a_code_token_are_not_a_listing() {
        let segments = ["All rights reserved.", "No entry allowed.", "Please try again."]
            .into_iter()
            .zip(1..)
            .flat_map(|(text, value)| {
                let baseline = 700.0 - value as f32 * 12.0;
                [number(value, baseline), code(text, 0, baseline)]
            })
            .collect();
        assert!(listings(segments).is_empty());
    }

    #[test]
    fn a_tiny_advance_does_not_pad_a_line_without_bound() {
        let mut squeezed = code("def abc", 0, 700.0);
        squeezed.width = 4.0e-6;
        let segments = vec![number(1, 700.0), squeezed, code("=", 2, 700.0)];
        let text = listings(segments).remove(0);
        assert!(text.len() <= MAX_COLUMN + 16, "{} bytes", text.len());
    }

    #[test]
    fn narrow_wrapped_digits_beside_the_gutter_stay_in_the_code() {
        let mut narrow = code("2", 0, 688.0);
        narrow.x = 81.0;
        narrow.width = 0.5;
        let segments = vec![
            number(1, 700.0),
            code("def run do", 0, 700.0),
            narrow,
            number(2, 676.0),
            code("end", 0, 676.0),
        ];
        let text = listings(segments).remove(0);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text:?}");
        assert!(lines[1].starts_with(' ') && lines[1].trim() == "2", "{text:?}");
        assert!(lines[2].starts_with("2 ") && lines[2].ends_with("end"), "{text:?}");
    }

    #[test]
    fn excerpts_apart_on_the_page_are_two_listings() {
        let segments = [(1, 700.0), (2, 688.0), (3, 676.0), (4, 500.0), (5, 488.0), (6, 476.0)]
            .into_iter()
            .flat_map(|(value, baseline)| [number(value, baseline), code("def run do", 0, baseline)])
            .collect();
        assert_eq!(listings(segments).len(), 2);
    }

    #[test]
    fn a_double_spaced_listing_is_one_listing() {
        let segments = (1..=4)
            .flat_map(|value| {
                let baseline = 700.0 - value as f32 * 24.0;
                [number(value, baseline), code("def run do", 0, baseline)]
            })
            .collect();
        assert_eq!(listings(segments).len(), 1);
    }

    #[test]
    fn a_monospace_word_between_words_keeps_the_spaces_around_it() {
        let segments = vec![
            segment("additions to", 90.0, 700.0, false),
            segment("cat;", 162.5, 700.0, true),
            segment("name like", 90.0, 688.0, false),
            segment("linenumber", 144.5, 688.0, true),
            segment("the diff", 205.0, 688.0, false),
        ];
        let paragraphs = super::super::segments_to_paragraphs(segments, &[], &[], &Default::default());
        let text = paragraphs
            .iter()
            .map(|paragraph| {
                super::super::super::assembly::extract_text_and_annotations(paragraph, &Default::default()).0
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("additions to cat;"), "{text}");
        assert!(text.contains("name like linenumber the diff"), "{text}");
    }

    #[test]
    fn a_footnote_number_touching_a_monospace_run_keeps_its_space() {
        let segments = vec![
            segment("4", 90.0, 700.0, false),
            segment("git clone https://example.org/tool", 90.0 + ADVANCE, 700.0, true),
        ];
        let paragraphs = super::super::segments_to_paragraphs(segments, &[], &[], &Default::default());
        let text = paragraphs
            .iter()
            .map(|paragraph| {
                super::super::super::assembly::extract_text_and_annotations(paragraph, &Default::default()).0
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("4 git clone"), "{text}");
    }

    #[test]
    fn a_footnote_number_in_another_row_keeps_its_space_when_the_source_has_a_gap() {
        let mut gutter = segment("4", 83.0, 697.2, false);
        gutter.width = 4.0;
        gutter.height = 6.0;
        gutter.font_size = 6.0;
        let mut code = segment("git clone https://github.com/lwiest/StarRaiders", 87.4, 700.0, true);
        code.height = 8.0;
        code.font_size = 8.0;
        let mut junction = segment("or", 310.0, 700.0, false);
        junction.height = 8.0;
        junction.font_size = 8.0;
        let mut rest = segment("unzip pocorgtfo13.pdf StarRaiders.zip", 325.0, 700.0, true);
        rest.height = 8.0;
        rest.font_size = 8.0;
        let text = paragraph_text(vec![gutter, code, junction, rest]);
        assert!(text.contains("4 git clone"), "{text}");
        assert!(text.contains("or unzip"), "{text}");
    }

    #[test]
    fn a_footnote_number_before_a_monospace_url_keeps_its_space() {
        let mut gutter = segment("14", 42.24, 697.2, false);
        gutter.width = 6.672;
        gutter.height = 6.0;
        gutter.font_size = 6.0;
        let mut url = segment("http://yurichev.com/mirrors/x86-timing.pdf", 49.5, 700.0, true);
        url.height = 8.0;
        url.font_size = 8.0;
        let mut bracket = segment("]", 230.0, 700.0, false);
        bracket.height = 8.0;
        bracket.font_size = 8.0;
        let text = paragraph_text(vec![gutter, url, bracket]);
        assert!(text.contains("14 http://"), "{text}");
    }

    #[test]
    fn a_footnote_number_touching_monospace_in_another_row_does_not_add_a_space() {
        let mut gutter = segment("4", 83.0, 697.2, false);
        gutter.width = 4.0;
        gutter.height = 6.0;
        gutter.font_size = 6.0;
        let mut code = segment("git clone https://github.com/lwiest/StarRaiders", 87.0, 700.0, true);
        code.height = 8.0;
        code.font_size = 8.0;
        let mut junction = segment("or", 310.0, 700.0, false);
        junction.height = 8.0;
        junction.font_size = 8.0;
        let mut rest = segment("unzip pocorgtfo13.pdf StarRaiders.zip", 325.0, 700.0, true);
        rest.height = 8.0;
        rest.font_size = 8.0;
        let text = paragraph_text(vec![gutter, code, junction, rest]);
        assert!(text.contains("4git clone"), "{text}");
    }

    #[test]
    fn a_double_spaced_listing_with_a_numbered_blank_row_is_one_listing() {
        let segments = (1..=6)
            .flat_map(|value| {
                let baseline = 700.0 - value as f32 * 24.0;
                let mut gutter = number(value, baseline);
                gutter.font_size = 6.0;
                let mut row = vec![gutter];
                if value != 4 {
                    row.push(code("def run do", 0, baseline));
                }
                row
            })
            .collect();
        assert_eq!(
            listings(segments),
            vec!["1 def run do\n2 def run do\n3 def run do\n4\n5 def run do\n6 def run do".to_string()]
        );
    }

    #[test]
    fn a_double_spaced_listing_with_small_line_numbers_is_one_listing() {
        let segments = (1..=4)
            .flat_map(|value| {
                let baseline = 700.0 - value as f32 * 24.0;
                let mut gutter = number(value, baseline);
                gutter.font_size = 6.0;
                [gutter, code("def run do", 0, baseline)]
            })
            .collect();
        assert_eq!(
            listings(segments),
            vec!["1 def run do\n2 def run do\n3 def run do\n4 def run do".to_string()]
        );
    }

    #[test]
    fn the_pipeline_makes_one_code_paragraph_of_a_numbered_listing() {
        let segments = vec![
            number(1, 700.0),
            code("def run do", 0, 700.0),
            number(2, 688.0),
            code(":ok", 2, 688.0),
            number(3, 676.0),
            code("end", 0, 676.0),
        ];
        let paragraphs = super::super::segments_to_paragraphs(segments, &[], &[], &Default::default());

        assert_eq!(paragraphs.len(), 1);
        assert!(paragraphs[0].is_code_block);
        assert_eq!(paragraphs[0].text, "1 def run do\n2   :ok\n3 end");
    }

    #[test]
    fn the_pipeline_keeps_a_monospace_word_in_its_sentence() {
        let segments = vec![
            segment("Run the", 90.0, 700.0, false),
            segment("export", 138.0, 700.0, true),
            segment("command once.", 180.0, 700.0, false),
        ];
        let paragraphs = super::super::segments_to_paragraphs(segments, &[], &[], &Default::default());

        assert_eq!(paragraphs.len(), 1);
        assert!(!paragraphs[0].is_code_block);
        let flags = paragraphs[0].lines.iter().flat_map(|line| &line.segments);
        assert!(flags.into_iter().all(|segment| !segment.is_monospace));
    }

    #[test]
    fn numbers_that_do_not_share_a_right_edge_are_not_a_gutter() {
        let segments = (1..=4)
            .flat_map(|value| {
                let baseline = 700.0 - value as f32 * 12.0;
                let mut gutter = number(value, baseline);
                gutter.x -= value as f32 * 5.0;
                [gutter, code("def run do", 0, baseline)]
            })
            .collect();
        assert_eq!(listings(segments), vec!["1 def run do".to_string()]);
    }

    #[test]
    fn numbers_that_skip_do_not_make_a_listing() {
        let segments = [2, 4, 6, 8]
            .into_iter()
            .flat_map(|value| {
                let baseline = 700.0 - value as f32 * 12.0;
                [
                    number(value, baseline + value as f32 * 6.0),
                    code("def run do", 0, baseline + value as f32 * 6.0),
                ]
            })
            .collect();
        assert!(listings(segments).is_empty());
    }
}
