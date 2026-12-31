use super::{
    central_region_seam, is_numeric_word, median_word_height, numeric_rows, partition_region_at_seam,
    region_bounding_box, region_image_bounds,
};
use crate::pdf::table_reconstruct::HocrWord;
use crate::types::Table;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use xberg_native_pdf::layout::TextSpan;
use xberg_native_pdf::structure::McidScope;

const COLUMNS_PER_COPY: usize = 3;
const COLUMNS: usize = 2 * COLUMNS_PER_COPY;
const MAX_PAGE_WORDS: usize = 4_096;
const MAX_SOURCE_WORDS: usize = 1_024;
const MAX_SOURCE_TEXT_BYTES: usize = MAX_SOURCE_WORDS * 64;
const MAX_BODY_ROWS: usize = 128;
const MAX_HEADER_WORDS: usize = 128;
// Word projection rounds the native text coordinates to whole points. ~keep
const ALIGNMENT: u32 = 2;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct WordBox(u32, u32, u32, u32);

impl From<&HocrWord> for WordBox {
    fn from(word: &HocrWord) -> Self {
        Self(word.left, word.top, word.width, word.height)
    }
}

struct SourceOccurrence {
    text: String,
    sequence: Option<usize>,
    words_in_span: usize,
}

#[derive(Default)]
pub(super) struct SourceOrder {
    words: BTreeMap<WordBox, SourceOccurrence>,
    duplicate_sequences: BTreeSet<usize>,
}

#[derive(Debug)]
struct CapturedWord {
    word: HocrWord,
    pdf_top: f32,
    sequence: Option<usize>,
    words_in_span: usize,
}

#[derive(Debug)]
pub(crate) struct CapturedSourceOrder {
    words: Vec<CapturedWord>,
    duplicate_sequences: BTreeSet<usize>,
}

impl CapturedSourceOrder {
    pub(crate) fn read(spans: &[TextSpan], page_index: usize, unordered_folds: &[usize]) -> Option<Self> {
        // Each body cell must have one source span; a smaller source cannot supply
        // the minimum three six-cell rows even before the heading proof. ~keep
        if spans.len() > MAX_SOURCE_WORDS
            || spans
                .iter()
                .map(|span| span.text.len())
                .fold(0usize, usize::saturating_add)
                > MAX_SOURCE_TEXT_BYTES
            || spans
                .iter()
                .filter(|span| is_numeric_word(&span.text))
                .take(3 * COLUMNS)
                .count()
                < 3 * COLUMNS
        {
            return None;
        }
        let page_scope = McidScope::Page(u32::try_from(page_index).ok()?);
        let mut words = Vec::new();
        let mut sequences = BTreeSet::new();
        let mut duplicate_sequences = BTreeSet::new();
        for span in spans {
            if !sequences.insert(span.sequence) {
                duplicate_sequences.insert(span.sequence);
            }
            if span.rotation_degrees != 0.0 || span.wmode != 0 {
                continue;
            }
            let remaining_words = MAX_SOURCE_WORDS - words.len();
            // Count before projecting: each word's position scans its source prefix. ~keep
            if span.text.split_whitespace().take(remaining_words + 1).count() > remaining_words {
                return None;
            }
            let segment = super::super::hierarchy::project_flat_painted_span(span);
            // The final segments determine the table's frame height later. The raw
            // PDF top preserves that last conversion without an early rounding. ~keep
            let pdf_top = span.bbox.y + span.bbox.height;
            if !pdf_top.is_finite() {
                return None;
            }
            let projected = crate::pdf::table_reconstruct::split_segment_to_words(&segment, 0.0);
            let words_in_span = projected.len();
            if words_in_span > remaining_words {
                return None;
            }
            let sequence = (span.mcid_scope.as_ref() == Some(&page_scope)
                && !span.split_boundary_before
                && !span.offset_semantic
                && unordered_folds.binary_search(&span.sequence).is_err())
            .then_some(span.sequence);
            words.extend(projected.into_iter().map(|word| CapturedWord {
                word,
                pdf_top,
                sequence,
                words_in_span,
            }));
        }
        Some(Self {
            words,
            duplicate_sequences,
        })
    }

    pub(super) fn in_table_frame(self, page_height: f32) -> SourceOrder {
        let mut order = SourceOrder {
            words: BTreeMap::new(),
            duplicate_sequences: self.duplicate_sequences,
        };
        for occurrence in self.words {
            let mut word = occurrence.word;
            word.top = crate::pdf::table_reconstruct::word_coord(page_height - occurrence.pdf_top);
            order.record(&word, occurrence.sequence, occurrence.words_in_span);
        }
        order
    }
}

impl SourceOrder {
    fn record(&mut self, word: &HocrWord, sequence: Option<usize>, words_in_span: usize) {
        self.words
            .entry(word.into())
            .and_modify(|occurrence| occurrence.sequence = None)
            .or_insert_with(|| SourceOccurrence {
                text: word.text.clone(),
                sequence,
                words_in_span,
            });
    }

    fn occurrence(&self, word: &HocrWord) -> Option<(&SourceOccurrence, usize)> {
        let occurrence = self.words.get(&word.into())?;
        let sequence = occurrence.sequence?;
        (occurrence.text == word.text && !self.duplicate_sequences.contains(&sequence))
            .then_some((occurrence, sequence))
    }

    fn heading_bounds(&self, words: &[&HocrWord]) -> Option<RangeInclusive<usize>> {
        let mut spans = BTreeMap::<usize, (usize, usize)>::new();
        for word in words {
            let (occurrence, sequence) = self.occurrence(word)?;
            let (owned, expected) = spans.entry(sequence).or_insert((0, occurrence.words_in_span));
            if *expected != occurrence.words_in_span {
                return None;
            }
            *owned += 1;
        }
        if spans.values().any(|(owned, expected)| owned != expected) {
            return None;
        }
        Some(*spans.first_key_value()?.0..=*spans.last_key_value()?.0)
    }

    fn body_bounds(&self, side: &[HocrWord], row_tolerance: u32) -> Option<RangeInclusive<usize>> {
        let mut first = None;
        let mut last = None;
        for mut row in numeric_rows(side, row_tolerance) {
            row.sort_unstable_by_key(|word| word.left);
            for word in row {
                let (occurrence, sequence) = self.occurrence(word)?;
                if occurrence.words_in_span != 1 || last.is_some_and(|previous| previous >= sequence) {
                    return None;
                }
                first.get_or_insert(sequence);
                last = Some(sequence);
            }
        }
        Some(first?..=last?)
    }

    fn compares_as_copies(
        &self,
        headings: &RepeatedHeaders<'_>,
        left: &[HocrWord],
        right: &[HocrWord],
        row_tolerance: u32,
    ) -> Option<()> {
        let left_heading = self.heading_bounds(&headings.left)?;
        let right_heading = self.heading_bounds(&headings.right)?;
        let left_body = self.body_bounds(left, row_tolerance)?;
        let right_body = self.body_bounds(right, row_tolerance)?;
        (left_heading.end() < left_body.start()
            && left_body.end() < right_heading.start()
            && right_heading.end() < right_body.start())
        .then_some(())
    }
}

/// Split only a headerless body whose six tracks are owned by two separate, repeated
/// heading bands. The bands prove the split without moving them into the table. ~keep
pub(super) fn split<'a>(
    parent: &Table,
    words: &[HocrWord],
    page_height: f32,
    source_order: impl FnOnce() -> Option<&'a SourceOrder>,
) -> Option<[Table; 2]> {
    if parent.has_header
        || parent.columns.is_some()
        || !parent.cell_styles.is_empty()
        || !parent.cell_annotations.is_empty()
        || !(3..=MAX_BODY_ROWS).contains(&parent.cells.len())
        || parent.cells.iter().any(|row| row.len() != COLUMNS)
        || words.len() > MAX_PAGE_WORDS
    {
        return None;
    }

    let bounds = parent.bounding_box.as_ref()?;
    let top = f64::from(page_height) - bounds.y1;
    let bottom = f64::from(page_height) - bounds.y0;
    let body: Vec<_> = words
        .iter()
        .filter(|word| {
            f64::from(word.left) < bounds.x1
                && f64::from(word.right()) > bounds.x0
                && f64::from(word.top) < bottom
                && f64::from(word.bottom()) > top
        })
        .cloned()
        .collect();
    if body.len() != parent.cells.len() * COLUMNS || region_bounding_box(&body, page_height).as_ref()? != bounds {
        return None;
    }

    let height = median_word_height(&body).max(1);
    let tracks = exact_numeric_tracks(&body, parent, height)?;
    let (left_edge, body_top, right_edge, _) = region_image_bounds(&body)?;
    let seam = central_region_seam(&body, left_edge, right_edge - left_edge)?;
    if seam <= u64::from(tracks[COLUMNS_PER_COPY - 1]) + u64::from(ALIGNMENT)
        || seam + u64::from(ALIGNMENT) > u64::from(tracks[COLUMNS_PER_COPY])
    {
        return None;
    }
    let (left, right) = partition_region_at_seam(&body, seam)?;
    if left.len() != right.len() {
        return None;
    }
    let headings = separate_repeated_headers(words, tracks, body_top, height, seam)?;

    // A wide comparison table can print exactly the same heading bands. Only commit the
    // split if independently owned body words were emitted in copy order, before visual sorting. ~keep
    source_order()?.compares_as_copies(&headings, &left, &right, (height / 2).max(3))?;

    let half = |offset: usize, side: &[HocrWord]| {
        Some(Table {
            cells: parent
                .cells
                .iter()
                .map(|row| row[offset..offset + COLUMNS_PER_COPY].to_vec())
                .collect(),
            bounding_box: Some(region_bounding_box(side, page_height)?),
            ..parent.clone()
        })
    };
    Some([half(0, &left)?, half(COLUMNS_PER_COPY, &right)?])
}

fn exact_numeric_tracks(body: &[HocrWord], parent: &Table, height: u32) -> Option<[u32; COLUMNS]> {
    let rows = numeric_rows(body, (height / 2).max(3));
    if rows.len() != parent.cells.len() || rows.iter().any(|row| row.len() != COLUMNS) {
        return None;
    }

    let mut tracks = [0; COLUMNS];
    for (index, (mut row, cells)) in rows.into_iter().zip(&parent.cells).enumerate() {
        row.sort_unstable_by_key(|word| word.left);
        for (col, (word, cell)) in row.into_iter().zip(cells).enumerate() {
            if word.text != *cell || !is_numeric_word(cell) {
                return None;
            }
            if index == 0 {
                tracks[col] = word.left;
            } else if tracks[col].abs_diff(word.left) > ALIGNMENT {
                return None;
            }
        }
    }
    tracks
        .windows(2)
        .all(|pair| pair[1] - pair[0] > height)
        .then_some(tracks)
}

struct RepeatedHeaders<'a> {
    left: Vec<&'a HocrWord>,
    right: Vec<&'a HocrWord>,
}

fn separate_repeated_headers(
    words: &[HocrWord],
    tracks: [u32; COLUMNS],
    body_top: u32,
    height: u32,
    seam: u64,
) -> Option<RepeatedHeaders<'_>> {
    let offset = tracks[COLUMNS_PER_COPY] - tracks[0];
    if (0..COLUMNS_PER_COPY).any(|col| (tracks[col + COLUMNS_PER_COPY] - tracks[col]).abs_diff(offset) > ALIGNMENT) {
        return None;
    }

    let top = body_top.saturating_sub(height.saturating_mul(8));
    let right = tracks[COLUMNS - 1].saturating_add((tracks[1] - tracks[0]) / 2);
    let left = tracks[0].saturating_sub(height);
    let header = words
        .iter()
        .filter(|word| word.top >= top && word.bottom() <= body_top && word.right() > left && word.left < right);

    let mut lhs = Vec::new();
    let mut rhs = Vec::new();
    for word in header {
        if lhs.len() + rhs.len() == MAX_HEADER_WORDS || !word.text.chars().any(char::is_alphabetic) {
            return None;
        }
        if u64::from(word.right()) <= seam {
            lhs.push(word);
        } else if u64::from(word.left) >= seam {
            rhs.push(word);
        } else {
            return None;
        }
    }
    if lhs.len() != rhs.len()
        || !tracks[..COLUMNS_PER_COPY]
            .iter()
            .all(|track| lhs.iter().any(|word| word.left.abs_diff(*track) <= ALIGNMENT))
    {
        return None;
    }

    lhs.sort_unstable_by_key(|word| (word.top, word.left));
    rhs.sort_unstable_by_key(|word| (word.top, word.left));
    if !matches!((lhs.first(), lhs.last()), (Some(first), Some(last)) if last.top - first.top > height / 2) {
        return None;
    }
    lhs.iter()
        .zip(&rhs)
        .all(|(a, b)| {
            a.text == b.text
                && a.top.abs_diff(b.top) <= ALIGNMENT
                && a.left.saturating_add(offset).abs_diff(b.left) <= ALIGNMENT
                && a.width.abs_diff(b.width) <= ALIGNMENT
        })
        .then_some(RepeatedHeaders { left: lhs, right: rhs })
}

#[cfg(test)]
#[path = "../../../../tests/support/pdf_repeated_halves.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE_HEIGHT: f32 = 600.0;
    const TRACKS: [u32; COLUMNS] = [40, 170, 300, 450, 580, 710];

    fn word(text: &str, left: u32, top: u32) -> HocrWord {
        HocrWord {
            text: text.to_string(),
            left,
            top,
            width: 25,
            height: 11,
            confidence: 100.0,
        }
    }

    fn repeated_header_fixture() -> (Table, Vec<HocrWord>) {
        let cells = (0..3)
            .map(|row| {
                (0..COLUMNS)
                    .map(|col| (100 + 10 * row + col).to_string())
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let mut words = Vec::new();
        for (row, cells) in cells.iter().enumerate() {
            for (text, left) in cells.iter().zip(TRACKS) {
                words.push(word(text, left, 160 + 18 * row as u32));
            }
        }
        let bounding_box = region_bounding_box(&words, PAGE_HEIGHT);
        for (col, left) in TRACKS.into_iter().enumerate() {
            let label = ["Bracket", "Single", "Joint"][col % COLUMNS_PER_COPY];
            words.push(word(label, left, 118));
        }
        words.push(word("Households", TRACKS[1], 100));
        words.push(word("Households", TRACKS[4], 100));
        let parent = Table {
            cells,
            bounding_box,
            has_header: false,
            ..Default::default()
        };
        (parent, words)
    }

    fn copy_order(words: &[HocrWord]) -> SourceOrder {
        let mut order = SourceOrder::default();
        for (sequence, word) in words
            .iter()
            .filter(|word| word.top < 160 && word.left < 400)
            .chain(words.iter().filter(|word| word.top >= 160 && word.left < 400))
            .chain(words.iter().filter(|word| word.top < 160 && word.left >= 400))
            .chain(words.iter().filter(|word| word.top >= 160 && word.left >= 400))
            .enumerate()
        {
            order.record(word, Some(sequence), 1);
        }
        order
    }

    #[test]
    fn splits_only_the_body_with_exact_repeated_headers_and_occurrences() {
        let (parent, words) = repeated_header_fixture();
        let order = copy_order(&words);
        let [left, right] = split(&parent, &words, PAGE_HEIGHT, || Some(&order)).expect("two proved table copies");
        assert_eq!(
            left.cells,
            [["100", "101", "102"], ["110", "111", "112"], ["120", "121", "122"]]
        );
        assert_eq!(
            right.cells,
            [["103", "104", "105"], ["113", "114", "115"], ["123", "124", "125"]]
        );
        assert!(!left.has_header && !right.has_header);
        let left = left.bounding_box.unwrap();
        let right = right.bounding_box.unwrap();
        assert!(left.x1 < right.x0);
        assert_eq!(left.y1, parent.bounding_box.unwrap().y1);
        assert_eq!(left.y1, right.y1);
    }

    #[test]
    fn retains_ordinary_six_column_table_without_two_independent_headers() {
        let (parent, words) = repeated_header_fixture();
        let unexpected_source_read = || panic!("geometry alone should reject this candidate");
        let mut different = words.clone();
        different.last_mut().unwrap().text = "Applicants".into();
        assert!(split(&parent, &different, PAGE_HEIGHT, unexpected_source_read).is_none());
        let mut shared_heading = words.clone();
        let mut title = word("One overall heading", 300, 96);
        title.width = 200;
        shared_heading.push(title);
        assert!(split(&parent, &shared_heading, PAGE_HEIGHT, unexpected_source_read).is_none());
        let body_only = &words[..parent.cells.len() * COLUMNS];
        assert!(split(&parent, body_only, PAGE_HEIGHT, unexpected_source_read).is_none());
        let single_heading_row = &words[..words.len() - 2];
        assert!(split(&parent, single_heading_row, PAGE_HEIGHT, unexpected_source_read).is_none());
    }

    #[test]
    fn retains_parent_when_a_cell_has_no_unique_source_occurrence() {
        let (parent, mut words) = repeated_header_fixture();
        words.push(words[0].clone());
        assert!(
            split(&parent, &words, PAGE_HEIGHT, || panic!(
                "ambiguous body should reject before source read"
            ))
            .is_none()
        );
    }

    #[test]
    fn source_order_refuses_row_major_or_ambiguous_occurrences() {
        let (parent, words) = repeated_header_fixture();
        let mut row_major = SourceOrder::default();
        let headings = words.iter().filter(|word| word.top < 160);
        let mut body: Vec<_> = words.iter().filter(|word| word.top >= 160).collect();
        for (sequence, word) in headings.clone().chain(body.iter().copied()).enumerate() {
            row_major.record(word, Some(sequence), 1);
        }
        assert!(split(&parent, &words, PAGE_HEIGHT, || Some(&row_major)).is_none());

        body.sort_by_key(|word| word.left >= 400);
        let mut headings_before_both_bodies = SourceOrder::default();
        for (sequence, word) in headings.chain(body).enumerate() {
            headings_before_both_bodies.record(word, Some(sequence), 1);
        }
        assert!(split(&parent, &words, PAGE_HEIGHT, || Some(&headings_before_both_bodies)).is_none());

        let mut ambiguous = copy_order(&words);
        ambiguous.record(&words[0], Some(100), 1);
        assert!(split(&parent, &words, PAGE_HEIGHT, || Some(&ambiguous)).is_none());
    }

    #[test]
    fn source_capture_refuses_a_multiword_span_above_the_remaining_budget() {
        let numeric_spans = 3 * COLUMNS;
        let mut spans: Vec<_> = (0..numeric_spans)
            .map(|sequence| TextSpan {
                text: "7".into(),
                sequence,
                mcid_scope: Some(McidScope::Page(0)),
                ..Default::default()
            })
            .collect();
        spans.push(TextSpan {
            text: "label ".repeat(MAX_SOURCE_WORDS - numeric_spans),
            sequence: numeric_spans,
            mcid_scope: Some(McidScope::Page(0)),
            ..Default::default()
        });

        let captured = CapturedSourceOrder::read(&spans, 0, &[]).expect("exactly the configured source word budget");
        assert_eq!(captured.words.len(), MAX_SOURCE_WORDS);

        spans.last_mut().unwrap().text.push_str("label");
        assert!(CapturedSourceOrder::read(&spans, 0, &[]).is_none());
    }

    #[test]
    fn native_table_copy_ownership_rejects_a_late_touching_fragment() {
        use self::super::fixture::{Emission, pdf};
        use crate::pdf::native::NativeDocument;
        use crate::pdf::native::hierarchy::ArtifactRetention;
        use crate::pdf::native::table::{TablePagePaths, extract_tables_heuristic};
        use std::collections::HashSet;
        use xberg_native_pdf::document::ReadingOrder;

        let bytes = pdf(&[(false, Emission::Copies), (false, Emission::LateFragment)]);
        let mut doc = NativeDocument::open_bytes(&bytes).unwrap();
        let value_box = |page_index| {
            let page = doc
                .doc
                .extract_page_spans_with_options(page_index, ReadingOrder::TopToBottom)
                .unwrap();
            let matches: Vec<_> = page.spans.iter().filter(|span| span.text == "340").collect();
            assert_eq!(matches.len(), 1, "the native merger must preserve the complete value");
            matches[0].bbox
        };
        let before = value_box(0);
        let after = value_box(1);
        assert_eq!((before.x, before.y, before.height), (after.x, after.y, after.height));
        assert!((before.width - after.width).abs() < 0.01);

        let extract = |doc: &mut NativeDocument| {
            extract_tables_heuristic(
                doc,
                false,
                &HashSet::new(),
                ArtifactRetention::default(),
                &mut TablePagePaths::default(),
                None,
            )
            .expect("extract the native tables")
            .tables
        };
        let tables = extract(&mut doc);
        let shapes: Vec<_> = tables
            .iter()
            .map(|table| (table.page_number, table.cells.len(), table.cells[0].len()))
            .collect();
        assert_eq!(shapes, [(1, 3, 3), (1, 3, 3), (2, 3, 6)]);
        assert_eq!(tables[2].cells[0], ["1,000", "210", "340", "8,000", "880", "990"]);

        doc.doc.begin_page_passes();
        for page_index in 0..2 {
            drop(
                doc.doc
                    .extract_page_spans_with_options(page_index, ReadingOrder::TopToBottom)
                    .unwrap(),
            );
        }
        let warmed = doc.doc.page_pass_stats();
        assert_eq!(warmed.interpretations, 2);
        assert_eq!(extract(&mut doc), tables);
        assert!(doc.doc.page_pass_stats().hits >= warmed.hits + 2);
    }

    #[test]
    fn native_table_copy_ownership_does_not_depend_on_page_cache_admission() {
        use self::super::fixture::{Emission, pdf};
        use crate::pdf::native::NativeDocument;
        use crate::pdf::native::hierarchy::ArtifactRetention;
        use crate::pdf::native::table::{TablePagePaths, extract_tables_heuristic};
        use std::collections::HashSet;
        use xberg_native_pdf::document::ReadingOrder;

        let bytes = pdf(&[
            (false, Emission::Copies),
            (false, Emission::Rows),
            (true, Emission::Copies),
            (false, Emission::SharedHeadings),
        ]);
        let extract = |doc: &mut NativeDocument| {
            extract_tables_heuristic(
                doc,
                false,
                &HashSet::new(),
                ArtifactRetention::default(),
                &mut TablePagePaths::default(),
                None,
            )
            .expect("extract the native tables")
            .tables
        };
        let mut uncached = NativeDocument::open_bytes(&bytes).unwrap();
        let without_cache = extract(&mut uncached);
        assert_eq!(uncached.doc.page_pass_stats(), Default::default());
        let shapes: Vec<_> = without_cache
            .iter()
            .map(|table| (table.page_number, table.cells.len(), table.cells[0].len()))
            .collect();
        assert_eq!(
            shapes,
            [(1, 3, 3), (1, 3, 3), (2, 3, 6), (3, 3, 3), (3, 3, 3), (4, 3, 6)]
        );

        let mut cached = NativeDocument::open_bytes(&bytes).unwrap();
        cached.doc.begin_page_passes();
        for page in 0..4 {
            drop(
                cached
                    .doc
                    .extract_page_spans_with_options(page, ReadingOrder::TopToBottom)
                    .unwrap(),
            );
        }
        let warmed = cached.doc.page_pass_stats();
        assert_eq!(warmed.interpretations, 4);
        let with_cache = extract(&mut cached);
        assert!(cached.doc.page_pass_stats().hits >= warmed.hits + 4);
        assert_eq!(with_cache, without_cache);
    }
}
