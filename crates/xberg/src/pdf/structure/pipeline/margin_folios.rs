//! Separates a page number from the running line that shares its baseline, so each is judged by
//! the rules that apply to it on its own (#5118). ~keep

use std::collections::BTreeMap;

use super::super::classify::{SHORT_TITLE_MAX_SEGMENT_GAP_EM, margin_candidate_band, paragraph_plain_text};
use super::super::margin_figures::{figures_follow_pages, margin_line};
use super::super::page_number::{PageNumberConvention, classify_page_number_text};
use super::super::types::{LayoutHintClass, PdfLine, PdfParagraph};
use super::PageBandFrame;
use crate::pdf::bookmarks::PdfOutlineEntry;
use crate::pdf::hierarchy::SegmentData;

/// The share of a font size within which two segments stand on one baseline.
const SAME_BASELINE_EM: f32 = 0.5;

/// The paragraph fields that the running-line passes and the furniture trial set. Kept for the
/// undo of a trial and of a failed split, without copying paragraph text or segments. ~keep
#[derive(Clone, Copy)]
struct ParagraphMarks {
    is_page_furniture: bool,
    heading_level: Option<u8>,
    layout_class: Option<LayoutHintClass>,
}

impl ParagraphMarks {
    fn of(paragraph: &PdfParagraph) -> Self {
        Self {
            is_page_furniture: paragraph.is_page_furniture,
            heading_level: paragraph.heading_level,
            layout_class: paragraph.layout_class,
        }
    }

    fn apply(self, paragraph: &mut PdfParagraph) {
        paragraph.is_page_furniture = self.is_page_furniture;
        paragraph.heading_level = self.heading_level;
        paragraph.layout_class = self.layout_class;
    }
}

fn snapshot_marks(pages: &[Vec<PdfParagraph>]) -> Vec<Vec<ParagraphMarks>> {
    pages
        .iter()
        .map(|page| page.iter().map(ParagraphMarks::of).collect())
        .collect()
}

fn restore_marks(pages: &mut [Vec<PdfParagraph>], marks: &[Vec<ParagraphMarks>]) {
    for (page, page_marks) in pages.iter_mut().zip(marks) {
        debug_assert_eq!(page.len(), page_marks.len());
        for (paragraph, mark) in page.iter_mut().zip(page_marks) {
            mark.apply(paragraph);
        }
    }
}

/// Paragraphs a furniture trial moved out of the pages, so the trial can be undone without
/// holding a second copy of the document. ~keep
pub(super) struct TrialRemovals {
    batches: Vec<(usize, Vec<(usize, PdfParagraph)>)>,
}

impl TrialRemovals {
    fn new() -> Self {
        Self { batches: Vec::new() }
    }

    /// Keep the paragraphs `keep` accepts and hold each removed one at its index for `restore`. ~keep
    pub(super) fn retain(
        &mut self,
        page_index: usize,
        page: &mut Vec<PdfParagraph>,
        mut keep: impl FnMut(&PdfParagraph) -> bool,
    ) {
        let mut kept = Vec::with_capacity(page.len());
        let mut removed = Vec::new();
        for (index, paragraph) in std::mem::take(page).into_iter().enumerate() {
            if keep(&paragraph) {
                kept.push(paragraph);
            } else {
                removed.push((index, paragraph));
            }
        }
        *page = kept;
        if !removed.is_empty() {
            self.batches.push((page_index, removed));
        }
    }

    fn restore(self, pages: &mut [Vec<PdfParagraph>]) {
        for (page_index, removed) in self.batches.into_iter().rev() {
            let Some(page) = pages.get_mut(page_index) else {
                continue;
            };
            for (index, paragraph) in removed {
                let index = index.min(page.len());
                page.insert(index, paragraph);
            }
        }
    }
}

/// A margin line split at its wide gaps into the page numbers at its ends and the rest.
struct FolioSplit {
    /// Where the line stands in the page before it is split. ~keep
    index: usize,
    /// Where its pieces start in the split page. ~keep
    start: usize,
    /// Where the rest stands in `pieces`.
    rest: usize,
    /// The unsplit line with its marks before any running-line pass. ~keep
    original: PdfParagraph,
    /// The pieces with their marks as split, before any running-line pass. ~keep
    pieces: Vec<PdfParagraph>,
    /// The rest piece after the count without numbers. ~keep
    rest_marked: Option<PdfParagraph>,
}

/// Splits each margin line that holds a page number a wide gap away from a running line, and says
/// whether it marked the running lines of the document.
///
/// The marks of `mark_running_lines` here are the final ones, because a second count over the
/// result could decide differently. Lines are counted without the number pieces, so that a number
/// adds nothing to the count of another paragraph. The number pieces take their marks from a count
/// that holds them. `remove_furniture` runs in place on the pages and shows which running pieces
/// leave; the paragraphs it removes and the marks it changes are put back, so the pages keep only
/// the split lines, their marks and the per-line source paragraph. Where a piece stays, its line
/// is joined again, so it prints as it did, and the removal is asked again about the joined pages.
/// With no line left split, the pages stay as they came and the caller marks them. A line whose
/// numbers are data, or whose numbering starts again, is not split. ~keep
pub(super) fn split_margin_folios(
    all_pages: &mut [Vec<PdfParagraph>],
    page_frames: &[PageBandFrame],
    outline_entries: &[PdfOutlineEntry],
    mut mark_running_lines: impl FnMut(&mut [Vec<PdfParagraph>]),
    remove_furniture: impl Fn(&mut [Vec<PdfParagraph>], &mut TrialRemovals),
) -> bool {
    let mut splits = collect_splits(all_pages, page_frames, outline_entries);
    if splits.iter().all(Vec::is_empty) {
        return false;
    }
    let whole = whole_line_keys(all_pages, page_frames);
    for (page, page_splits) in all_pages.iter().zip(&mut splits) {
        page_splits.retain(|split| {
            page.get(split.index)
                .is_some_and(|line| !whole.contains(&line_key_and_figures(line).0))
        });
    }
    if splits.iter().all(Vec::is_empty) {
        return false;
    }

    let initial_marks = snapshot_marks(all_pages);
    mark_without_numbers(all_pages, &mut splits, &initial_marks, &mut mark_running_lines);
    // A line that is joined again changes what the removal counts, so each round judges the pages
    // as they would come out, until the running part of every split line is removed. ~keep
    let mut stays: Vec<Vec<bool>> = splits.iter().map(|page| vec![false; page.len()]).collect();
    loop {
        let newly = trial_joins(all_pages, &splits, &mut stays, &remove_furniture);
        if !newly.iter().flatten().any(|&new| new) {
            break;
        }
        for (page, (page_splits, page_new)) in all_pages.iter_mut().zip(splits.iter_mut().zip(&newly)) {
            join_newly_stays(page, page_splits, page_new);
        }
    }
    if stays.iter().flatten().all(|&stays| stays) {
        restore_marks(all_pages, &initial_marks);
        return false;
    }
    true
}

/// Runs one furniture trial in place, restores the pages, and says which split lines have a rest
/// piece that survives the trial. ~keep
fn trial_joins(
    all_pages: &mut [Vec<PdfParagraph>],
    splits: &[Vec<FolioSplit>],
    stays: &mut [Vec<bool>],
    remove_furniture: &impl Fn(&mut [Vec<PdfParagraph>], &mut TrialRemovals),
) -> Vec<Vec<bool>> {
    let trial_marks = snapshot_marks(all_pages);
    let mut removals = TrialRemovals::new();
    remove_furniture(all_pages, &mut removals);
    let mut newly: Vec<Vec<bool>> = splits.iter().map(|page| vec![false; page.len()]).collect();
    for (page, (page_splits, (page_stays, page_new))) in all_pages
        .iter()
        .zip(splits.iter().zip(stays.iter_mut().zip(&mut newly)))
    {
        claim_survivors(page, page_splits, page_stays, page_new);
    }
    removals.restore(all_pages);
    restore_marks(all_pages, &trial_marks);
    newly
}

fn claim_survivors(page: &[PdfParagraph], splits: &[FolioSplit], stays: &mut [bool], newly: &mut [bool]) {
    for ((split, stays), new) in splits.iter().zip(stays).zip(newly) {
        if *stays {
            continue;
        }
        let survives = split
            .pieces
            .get(split.rest)
            .is_none_or(|rest| page.iter().any(|paragraph| starts_where(paragraph, rest)));
        if survives {
            *stays = true;
            *new = true;
        }
    }
}

/// Joins each newly staying split line back into one paragraph, keeping the marks it had. ~keep
fn join_newly_stays(page: &mut Vec<PdfParagraph>, page_splits: &mut [FolioSplit], newly: &[bool]) {
    for position in (0..page_splits.len()).rev() {
        if !newly[position] {
            continue;
        }
        let start = page_splits[position].start;
        let count = page_splits[position].pieces.len();
        let mut line = page_splits[position].original.clone();
        if let Some(rest) = page.get(start + page_splits[position].rest) {
            // The fields that the running-line passes set. ~keep
            line.is_page_furniture = rest.is_page_furniture;
            line.heading_level = rest.heading_level;
            line.layout_class = rest.layout_class;
        }
        page.splice(start..start + count, [line]);
        for other in page_splits.iter_mut() {
            if other.start > start {
                other.start = other.start + 1 - count;
            }
        }
    }
}

/// The margin lines that split into folios, without lines whose running piece matches any
/// outline title of a page that keeps it whole. ~keep
fn collect_splits(
    all_pages: &[Vec<PdfParagraph>],
    page_frames: &[PageBandFrame],
    outline_entries: &[PdfOutlineEntry],
) -> Vec<Vec<FolioSplit>> {
    let outline_titles = outline_titles_by_page(all_pages.len(), outline_entries);
    let mut protected = ahash::AHashSet::new();
    let mut splits: Vec<Vec<FolioSplit>> = all_pages
        .iter()
        .zip(page_frames)
        .enumerate()
        .map(|(page_index, (page, &frame))| {
            let (page_splits, skipped) = page_splits(page, frame, outline_titles.get(&page_index));
            protected.extend(skipped);
            page_splits
        })
        .collect();
    for page_splits in &mut splits {
        page_splits.retain(|split| {
            split
                .pieces
                .get(split.rest)
                .is_some_and(|rest| !protected.contains(&super::normalize_outline_title(&paragraph_plain_text(rest))))
        });
    }
    splits
}

/// The margin lines of one page that split into folios, plus the titles of running pieces that
/// match an outline title of the page and stay whole. ~keep
fn page_splits(
    page: &[PdfParagraph],
    frame: PageBandFrame,
    titles: Option<&ahash::AHashSet<String>>,
) -> (Vec<FolioSplit>, Vec<String>) {
    let mut splits = Vec::new();
    let mut skipped = Vec::new();
    for (index, paragraph) in page
        .iter()
        .enumerate()
        .filter(|(_, paragraph)| margin_candidate_band(paragraph, frame).is_some())
    {
        let Some(split) = split_line(index, paragraph) else {
            continue;
        };
        let Some(rest) = split.pieces.get(split.rest) else {
            continue;
        };
        let title = super::normalize_outline_title(&paragraph_plain_text(rest));
        if titles.is_some_and(|titles| titles.contains(&title)) {
            skipped.push(title);
        } else {
            splits.push(split);
        }
    }
    (splits, skipped)
}

/// The outline titles each page carries, keyed by normalized title. ~keep
fn outline_titles_by_page(
    page_count: usize,
    outline_entries: &[PdfOutlineEntry],
) -> ahash::AHashMap<usize, ahash::AHashSet<String>> {
    let mut titles: ahash::AHashMap<usize, ahash::AHashSet<String>> = ahash::AHashMap::new();
    for entry in outline_entries {
        if let Some((page_index, title)) = super::outline_match_key(entry, page_count) {
            titles.entry(page_index).or_default().insert(title);
        }
    }
    titles
}

/// The line comparison key and the figures it hides. A Roman folio is parsed by the page-number
/// rules so it reaches the restart check as an ordinal, and the key masks the folio away so lines
/// that differ only by a Roman number share one key. ~keep
fn line_key_and_figures(paragraph: &PdfParagraph) -> (String, Vec<u128>) {
    let text = line_text(paragraph);
    let line = margin_line(&text, false);
    let mut figures = line.figures;
    if let Some(split) = split_line(0, paragraph)
        && let Some(rest) = split.pieces.get(split.rest)
    {
        let mut roman = Vec::new();
        for (index, piece) in split.pieces.iter().enumerate() {
            if index == split.rest {
                continue;
            }
            let Some(candidate) = classify_page_number_text(&paragraph_plain_text(piece)) else {
                continue;
            };
            let Some(value) = candidate.value.map(u128::from) else {
                continue;
            };
            if candidate.convention == PageNumberConvention::Roman {
                roman.push(value);
            } else if !figures.contains(&value) {
                figures.push(value);
            }
        }
        if !roman.is_empty() {
            figures.extend(roman);
            let mut synthetic = String::new();
            if split.rest > 0 {
                synthetic.push_str("1 ");
            }
            synthetic.push_str(&line_text(rest));
            if split.pieces.len() > split.rest + 1 {
                synthetic.push_str(" 1");
            }
            return (margin_line(&synthetic, false).key, figures);
        }
    }
    (line.key, figures)
}

fn line_text(paragraph: &PdfParagraph) -> String {
    paragraph_plain_text(paragraph).trim().to_lowercase()
}

/// The keys of the margin lines that keep their numbers: a number that does not follow the pages is
/// data, and the page-number rules cannot confirm a numbering that starts again, so on its own it
/// would stay behind when its line goes.
fn whole_line_keys(all_pages: &[Vec<PdfParagraph>], page_frames: &[PageBandFrame]) -> ahash::AHashSet<String> {
    let mut figures: ahash::AHashMap<String, BTreeMap<usize, Vec<u128>>> = ahash::AHashMap::new();
    for (page_index, (page, &frame)) in all_pages.iter().zip(page_frames).enumerate() {
        for paragraph in page
            .iter()
            .filter(|paragraph| margin_candidate_band(paragraph, frame).is_some())
        {
            let (key, line_figures) = line_key_and_figures(paragraph);
            let of_key = figures.entry(key).or_default();
            of_key.entry(page_index).or_default().extend(line_figures);
        }
    }
    figures
        .into_iter()
        .filter(|(_, pages)| !figures_follow_pages(pages) || starts_again(pages))
        .map(|(key, _)| key)
        .collect()
}

/// Whether a figure goes back to 1 from one page of its line to the next.
fn starts_again(figures: &BTreeMap<usize, Vec<u128>>) -> bool {
    figures
        .values()
        .zip(figures.values().skip(1))
        .any(|(earlier, later)| later.contains(&1) && !earlier.contains(&1) && earlier.iter().any(|&figure| figure > 1))
}

/// Splits the pages in place and marks them: the lines are counted without the number pieces,
/// the number pieces from a count with them. Only the split lines and their marks are held beside
/// the pages. ~keep
fn mark_without_numbers(
    pages: &mut [Vec<PdfParagraph>],
    splits: &mut [Vec<FolioSplit>],
    initial_marks: &[Vec<ParagraphMarks>],
    mark_running_lines: &mut impl FnMut(&mut [Vec<PdfParagraph>]),
) {
    for (page, page_splits) in pages.iter_mut().zip(splits.iter_mut()) {
        for split in page_splits.iter().rev() {
            if let Some(paragraph) = page.get_mut(split.index) {
                *paragraph = split.pieces[split.rest].clone();
            }
        }
    }
    mark_running_lines(pages);
    for (page, page_splits) in pages.iter().zip(splits.iter_mut()) {
        for split in page_splits {
            split.rest_marked = page.get(split.index).cloned();
        }
    }
    let run1_marks = snapshot_marks(pages);

    for (page, page_splits) in pages.iter_mut().zip(splits.iter_mut()) {
        for split in page_splits.iter().rev() {
            let pieces = split.pieces.clone();
            page.splice(split.index..=split.index, pieces);
        }
    }
    for page_splits in splits.iter_mut() {
        let mut added = 0;
        for split in page_splits.iter_mut() {
            split.start = split.index + added;
            added += split.pieces.len() - 1;
        }
    }
    for ((page, page_splits), marks) in pages.iter_mut().zip(splits.iter()).zip(initial_marks) {
        restore_non_split_marks(page, page_splits, marks);
    }
    mark_running_lines(pages);
    for ((page, page_splits), run1) in pages.iter_mut().zip(splits.iter_mut()).zip(&run1_marks) {
        restore_non_split_marks(page, page_splits, run1);
        for split in page_splits {
            if let Some(rest) = split.rest_marked.take()
                && let Some(paragraph) = page.get_mut(split.start + split.rest)
            {
                *paragraph = rest;
            }
        }
    }
}

/// Put back the marks of the lines that were not split, mapped from the unsplit page layout to
/// the split one. ~keep
fn restore_non_split_marks(page: &mut [PdfParagraph], splits: &[FolioSplit], marks: &[ParagraphMarks]) {
    let mut split_at = splits.iter().peekable();
    let mut extra = 0usize;
    for (original_index, mark) in marks.iter().enumerate() {
        match split_at.peek() {
            Some(split) if split.index == original_index => {
                extra += split.pieces.len() - 1;
                split_at.next();
            }
            _ => {
                if let Some(paragraph) = page.get_mut(original_index + extra) {
                    mark.apply(paragraph);
                }
            }
        }
    }
}

fn split_line(index: usize, paragraph: &PdfParagraph) -> Option<FolioSplit> {
    let first_line = paragraph.lines.first()?;
    let mut segments: Vec<&SegmentData> = paragraph
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .filter(|segment| !segment.text.trim().is_empty())
        .collect();
    let baseline = segments.first()?.baseline_y;
    let one_upright_line = segments.iter().all(|segment| {
        segment.rotation_degrees == 0.0
            && !segment.vertical_writing
            && (segment.baseline_y - baseline).abs() <= segment.font_size * SAME_BASELINE_EM
    });
    if !one_upright_line {
        return None;
    }
    segments.sort_by(|left, right| left.x.total_cmp(&right.x));

    let mut runs: Vec<Vec<&SegmentData>> = Vec::new();
    let mut right_edge = f32::NEG_INFINITY;
    for segment in segments {
        match runs.last_mut() {
            Some(run) if segment.x - right_edge <= segment.font_size * SHORT_TITLE_MAX_SEGMENT_GAP_EM => {
                run.push(segment);
            }
            _ => runs.push(vec![segment]),
        }
        right_edge = right_edge.max(segment.x + segment.width);
    }
    if runs.len() < 2 {
        return None;
    }

    let is_folio = |run: &[&SegmentData]| {
        let text: Vec<&str> = run.iter().map(|segment| segment.text.trim()).collect();
        classify_page_number_text(&text.join(" ")).is_some()
    };
    let leading = runs.first().is_some_and(|run| is_folio(run));
    let trailing = runs.last().is_some_and(|run| is_folio(run));
    if !leading && !trailing {
        return None;
    }
    let rest_end = runs.len() - usize::from(trailing);
    let rest: Vec<&SegmentData> = runs
        .get(usize::from(leading)..rest_end)?
        .iter()
        .flatten()
        .copied()
        .collect();
    if rest.is_empty() {
        return None;
    }

    let piece = |run: &[&SegmentData]| paragraph_of(paragraph, first_line, run);
    // On its own a page number is no heading and no list item: the page-number rules decide. ~keep
    let folio = |run: &[&SegmentData]| {
        let mut folio = piece(run);
        folio.heading_level = None;
        folio.is_list_item = false;
        folio
    };
    let mut pieces = Vec::with_capacity(3);
    if leading {
        pieces.push(folio(runs.first()?));
    }
    let rest_position = pieces.len();
    pieces.push(piece(&rest));
    if trailing {
        pieces.push(folio(runs.last()?));
    }
    Some(FolioSplit {
        index,
        start: index,
        rest: rest_position,
        original: paragraph.clone(),
        pieces,
        rest_marked: None,
    })
}

/// Whether two paragraphs start with the same segment of the page.
fn starts_where(left: &PdfParagraph, right: &PdfParagraph) -> bool {
    let start = |paragraph: &PdfParagraph| {
        let segment = paragraph.lines.first()?.segments.first()?;
        Some((segment.x.to_bits(), segment.baseline_y.to_bits()))
    };
    start(left) == start(right)
}

/// A copy of `paragraph` that holds `segments` as its one line.
fn paragraph_of(paragraph: &PdfParagraph, line: &PdfLine, segments: &[&SegmentData]) -> PdfParagraph {
    let mut line = line.clone();
    line.segments = segments.iter().map(|&segment| segment.clone()).collect();
    let mut piece = paragraph.clone();
    piece.block_bbox = paragraph.block_bbox.map(|(_, bottom, _, top)| {
        let left = segments.iter().map(|segment| segment.x).fold(f32::INFINITY, f32::min);
        let right = segments
            .iter()
            .map(|segment| segment.x + segment.width)
            .fold(f32::NEG_INFINITY, f32::max);
        (left, bottom, right, top)
    });
    piece.text = String::new();
    piece.lines = vec![line];
    piece.word_count = PdfParagraph::compute_word_count("", &piece.lines);
    piece
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::pdf::structure::types::LayoutHintClass;

    const FRAME_HEIGHT: f32 = 792.0;

    fn segment(text: &str, x: f32, baseline_y: f32) -> SegmentData {
        SegmentData {
            vertical_writing: false,
            text: text.to_string(),
            x,
            y: baseline_y,
            width: 6.0 * text.len() as f32,
            height: 10.0,
            font_size: 10.0,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            baseline_y,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            text_style: None,
            inferred_space_offsets: Vec::new(),
        }
    }

    fn paragraph(segments: Vec<SegmentData>) -> PdfParagraph {
        let baseline = segments.first().map_or(0.0, |segment| segment.baseline_y);
        let lines = vec![PdfLine {
            segments,
            native_scripts: Vec::new(),
            baseline_y: Some(baseline),
            end: Default::default(),
            dominant_font_size: 10.0,
            is_bold: false,
            is_monospace: false,
        }];
        PdfParagraph {
            text: String::new(),
            word_count: PdfParagraph::compute_word_count("", &lines),
            lines,
            dominant_font_size: 10.0,
            heading_level: None,
            is_bold: false,
            is_list_item: false,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: Some((27.0, baseline, 580.0, baseline + 10.0)),
        }
    }

    fn folio_line(baseline_y: f32) -> PdfParagraph {
        paragraph(vec![
            segment("Orchard committee report", 100.0, baseline_y),
            segment("417", 560.0, baseline_y),
        ])
    }

    fn frames() -> Vec<PageBandFrame> {
        vec![PageBandFrame::from_height(FRAME_HEIGHT)]
    }

    /// Whether one labelled figure at the foot of each page is split off its label.
    fn splits_figures(figures: &[&str]) -> bool {
        let mut pages: Vec<Vec<PdfParagraph>> = figures
            .iter()
            .map(|figure| {
                vec![paragraph(vec![
                    segment("Households counted", 100.0, 15.0),
                    segment(figure, 560.0, 15.0),
                ])]
            })
            .collect();
        let frames = vec![PageBandFrame::from_height(FRAME_HEIGHT); figures.len()];
        split_margin_folios(
            &mut pages,
            &frames,
            &[],
            |_| {},
            |pages, removals| {
                for (page_index, page) in pages.iter_mut().enumerate() {
                    removals.retain(page_index, page, |_| false);
                }
            },
        )
    }

    #[test]
    fn should_not_split_a_running_title_that_matches_the_page_outline() {
        let mut pages = vec![vec![folio_line(15.0)]];
        let outline = [PdfOutlineEntry::test_entry("Orchard committee report", 0, 1)];
        assert!(!split_margin_folios(
            &mut pages,
            &frames(),
            &outline,
            |_| {},
            |pages, removals| {
                for (page_index, page) in pages.iter_mut().enumerate() {
                    removals.retain(page_index, page, |_| false);
                }
            },
        ));
    }

    #[test]
    fn should_not_split_a_footer_whose_numbering_starts_again() {
        let mut pages: Vec<Vec<PdfParagraph>> = [1, 2, 3, 1, 2, 3, 1, 2]
            .into_iter()
            .map(|number| {
                vec![paragraph(vec![
                    segment("Orchard committee report", 72.0, 15.0),
                    segment(&format!("Page {number}"), 500.0, 15.0),
                ])]
            })
            .collect();
        let frames = vec![PageBandFrame::from_height(FRAME_HEIGHT); pages.len()];
        assert!(!split_margin_folios(
            &mut pages,
            &frames,
            &[],
            |_| {},
            |pages, removals| {
                for (page_index, page) in pages.iter_mut().enumerate() {
                    removals.retain(page_index, page, |_| false);
                }
            },
        ));
    }

    #[test]
    fn should_not_split_a_figure_off_a_label_when_the_figures_do_not_follow_the_pages() {
        assert!(!splits_figures(&["140", "178", "218", "260"]));
    }

    #[test]
    fn should_split_off_a_number_that_goes_up_with_the_pages() {
        assert!(splits_figures(&["12", "13", "14", "15"]));
    }

    #[test]
    fn should_not_split_a_paragraph_that_holds_two_baselines() {
        let two_lines = paragraph(vec![
            segment("Orchard committee report", 100.0, 40.0),
            segment("417", 560.0, 15.0),
        ]);
        assert!(split_line(0, &two_lines).is_none());
        assert!(split_line(0, &folio_line(15.0)).is_some());
    }

    #[test]
    fn should_give_the_number_neither_the_heading_nor_the_list_mark_of_its_line() {
        let mut line = folio_line(15.0);
        line.heading_level = Some(2);
        line.is_list_item = true;
        let split = split_line(0, &line).expect("the line must split");
        let marks: Vec<(Option<u8>, bool)> = split
            .pieces
            .iter()
            .map(|piece| (piece.heading_level, piece.is_list_item))
            .collect();
        assert_eq!(marks, [(Some(2), true), (None, false)]);
    }

    #[test]
    fn should_split_only_at_a_gap_wider_than_two_font_sizes() {
        // The words end at 244, and the font size is 10. ~keep
        let line_with_number_at = |x: f32| {
            paragraph(vec![
                segment("Orchard committee report", 100.0, 15.0),
                segment("417", x, 15.0),
            ])
        };
        assert!(split_line(0, &line_with_number_at(263.0)).is_none());
        assert!(split_line(0, &line_with_number_at(265.0)).is_some());
    }

    #[test]
    fn should_give_each_piece_the_box_of_its_own_segments() {
        // The page-number step places a number by the middle of its box. ~keep
        let split = split_line(0, &folio_line(15.0)).expect("the line must split");
        let sides: Vec<Option<(f32, f32)>> = split
            .pieces
            .iter()
            .map(|piece| piece.block_bbox.map(|(left, _, right, _)| (left, right)))
            .collect();
        assert_eq!(sides, [Some((100.0, 244.0)), Some((560.0, 578.0))]);
    }

    #[test]
    fn should_leave_a_body_line_alone() {
        let mut pages = vec![vec![folio_line(400.0)]];
        let calls = Cell::new(0);
        let split = split_margin_folios(&mut pages, &frames(), &[], |_| calls.set(calls.get() + 1), |_, _| {});
        assert!(!split);
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn should_give_a_line_that_stays_the_marks_of_its_running_piece() {
        // Two lines: the first leaves the page, so the marks are kept; the second stays.
        let mut pages = vec![vec![folio_line(15.0), folio_line(30.0)]];
        for line in &mut pages[0] {
            line.heading_level = Some(2);
        }
        let split = split_margin_folios(
            &mut pages,
            &frames(),
            &[],
            |marked| {
                for piece in marked.iter_mut().flatten().filter(|piece| piece.word_count > 1) {
                    piece.is_page_furniture = true;
                    piece.heading_level = None;
                    piece.layout_class = Some(LayoutHintClass::PageFooter);
                }
            },
            |pages, removals| {
                for (page_index, page) in pages.iter_mut().enumerate() {
                    removals.retain(page_index, page, |piece| {
                        !(piece.is_page_furniture && piece.lines[0].segments[0].baseline_y == 15.0)
                    });
                }
            },
        );
        assert!(split);
        let got: Vec<(usize, bool, Option<u8>, bool)> = pages[0]
            .iter()
            .map(|piece| {
                (
                    piece.lines[0].segments.len(),
                    piece.is_page_furniture,
                    piece.heading_level,
                    piece.layout_class.is_some(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [(1, true, None, true), (1, false, None, false), (2, true, None, true)]
        );
    }

    #[test]
    fn should_count_the_running_piece_without_the_number_pieces() {
        let mut pages = vec![vec![folio_line(15.0)]];
        // The stand-in marks each paragraph with the number of paragraphs that it counted. ~keep
        let split = split_margin_folios(
            &mut pages,
            &frames(),
            &[],
            |marked| {
                for page in marked {
                    let counted = page.len() as u8;
                    for piece in page {
                        piece.heading_level = Some(counted);
                    }
                }
            },
            |pages, removals| {
                for (page_index, page) in pages.iter_mut().enumerate() {
                    removals.retain(page_index, page, |_| false);
                }
            },
        );
        assert!(split);
        let counted: Vec<Option<u8>> = pages[0].iter().map(|piece| piece.heading_level).collect();
        assert_eq!(counted, [Some(1), Some(2)]);
    }

    /// Whether the number stays on the page when the running line leaves it.
    fn keeps_the_number(ocr_text: bool) -> bool {
        let pages: Vec<Vec<SegmentData>> = (1..=8)
            .map(|number| {
                let mut segments: Vec<SegmentData> = (0..12)
                    .map(|row| {
                        let text = format!("Line {row} of the orchard notes on page {number}.");
                        segment(&text, 54.0, 700.0 - 14.0 * row as f32)
                    })
                    .collect();
                if number <= 5 {
                    segments.push(segment("Orchard committee report", 100.0, 15.0));
                }
                if number == 5 {
                    segments.push(segment("417", 560.0, 15.0));
                }
                segments
            })
            .collect();
        let document = super::super::extract_document_structure_from_segments(
            pages,
            super::super::SegmentStructureConfig {
                k_clusters: 4,
                tables: &[],
                outline_entries: &[],
                strip_repeating_text: true,
                include_headers: false,
                include_footers: false,
                include_footnotes: true,
                include_watermarks: false,
                used_structure_tree: false,
                ocr_text,
                image_positions: &[],
                images: None,
                inject_placeholders: false,
                layout_hints: None,
                allow_single_column: true,
                cancel_token: None,
                #[cfg(feature = "layout-detection")]
                layout_images: None,
                #[cfg(feature = "layout-detection")]
                layout_results: None,
                #[cfg(feature = "layout-detection")]
                table_model: crate::core::config::layout::TableModel::Disabled,
                #[cfg(feature = "layout-detection")]
                table_overlap_preference: Default::default(),
                #[cfg(feature = "layout-detection")]
                acceleration: None,
                #[cfg(feature = "layout-detection")]
                session_thread_budget: 1,
                #[cfg(feature = "layout-detection")]
                split_at_formula_regions: false,
            },
        )
        .expect("the pages must assemble");
        document.elements.iter().any(|element| element.text.contains("417"))
    }

    #[test]
    fn should_leave_ocr_text_as_it_came() {
        assert!(keeps_the_number(false));
        assert!(!keeps_the_number(true));
    }

    /// Splits one page, runs the removal once more as the pipeline does, and returns the running
    /// pieces that print without the number of their line. A paragraph that starts with `running`
    /// is a running line. With `confirmed`, a bare number is page furniture too.
    fn running_text_left_without_its_number(page: Vec<PdfParagraph>, confirmed: bool) -> Vec<String> {
        use super::super::super::classify::paragraph_plain_text;
        let text = |paragraph: &PdfParagraph| paragraph_plain_text(paragraph).into_owned();
        let mark = |pages: &mut [Vec<PdfParagraph>]| {
            for paragraph in pages.iter_mut().flatten() {
                paragraph.is_page_furniture |= text(paragraph).starts_with("running");
            }
        };
        let remove = |pages: &mut [Vec<PdfParagraph>], removals: &mut TrialRemovals| {
            for (page_index, page) in pages.iter_mut().enumerate() {
                for paragraph in page.iter_mut() {
                    paragraph.is_page_furniture |=
                        confirmed && text(paragraph).bytes().all(|byte| byte.is_ascii_digit());
                }
                super::super::retain_page_furniture_safely_with(page, |page, keep| {
                    removals.retain(page_index, page, keep);
                });
            }
        };
        let mut pages = vec![page];
        if !split_margin_folios(&mut pages, &frames(), &[], mark, remove) {
            mark(&mut pages);
        }
        let mut removals = TrialRemovals::new();
        remove(&mut pages, &mut removals);
        pages
            .iter()
            .flatten()
            .map(text)
            .filter(|line| line.starts_with("running") && !line.bytes().any(|byte| byte.is_ascii_digit()))
            .collect()
    }

    /// A line of `letters` letters that starts with `running`, and `number` far to its right.
    fn running_line(letters: usize, number: &str, baseline_y: f32) -> PdfParagraph {
        paragraph(vec![
            segment(&format!("running{}", "x".repeat(letters - 7)), 100.0, baseline_y),
            segment(number, 800.0, baseline_y),
        ])
    }

    fn body(letters: usize) -> PdfParagraph {
        paragraph(vec![segment(&"b".repeat(letters), 100.0, 400.0)])
    }

    #[test]
    fn should_keep_a_line_whole_when_its_number_takes_the_furniture_over_the_budget() {
        let page = vec![running_line(20, "123456", 15.0), body(60)];
        assert_eq!(running_text_left_without_its_number(page, true), Vec::<String>::new());
    }

    #[test]
    fn should_not_part_a_line_because_another_line_of_the_page_was_joined_again() {
        // The long line stays. Joined again, its number takes the furniture over the budget.
        let page = vec![
            running_line(20, "1234", 770.0),
            body(283),
            running_line(100, "5678", 15.0),
        ];
        assert_eq!(running_text_left_without_its_number(page, false), Vec::<String>::new());
    }
}
