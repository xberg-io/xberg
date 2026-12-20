//! Row leveling for an OCR text layer whose words carry the geometry of their own boxes. ~keep
//!
//! Some capture engines (RecoStar on the City of Austin scans) show each recognised word at the
//! bottom-left corner of its box on the scan, in a font size that fits the box: a word with a
//! descender sits up to a quarter em below its neighbours, and on one printed line the sizes run
//! from 7.6 pt (`over`, `areas`) to 15.3 pt (`subdividing`). Every later pass reads that jitter as
//! layout: the merge keeps the words of a line apart because their baselines differ by more than a
//! point, the sort splits the line into two rows, the paragraph builder breaks at each size change,
//! and the larger words become headings or the smaller ones superscripts. Each printed line of
//! such a layer is given one baseline and one size before any of those passes runs.

use super::*;

/// Largest drop below a row's topmost baseline, in ems of the larger of the two words, at which a
/// word of the layer still belongs to the row. A descender box sits about 0.25 em low; the next
/// printed line sits more than one em below. ~keep
const ROW_BASELINE_SPREAD_EM: f32 = 0.4;

/// Largest size, in multiples of the page's median layer size, from which a row takes its reach: a
/// title set six times the body size would otherwise reach the first body line under it. ~keep
const ROW_REACH_MAX_SIZE_RATIO: f32 = 1.5;

/// Widest gap, in ems of the smaller word, between two title-sized words that reach past the capped
/// row reach: words of one title sit a space apart, headings of two columns a gutter apart. ~keep
const TITLE_WORD_GAP_EM: f32 = 1.0;

/// Widest gap between two words of one run, in ems of the smaller of the two words on either
/// side. A wider gap is a gutter or a table column, and the text on either side is leveled on
/// its own. ~keep
const RUN_MAX_WORD_GAP_EM: f32 = 3.0;

/// Fewest words in a run whose size spread counts as a measurement of the layer's size noise.
const MIN_MEASURED_RUN_WORDS: usize = 3;

/// Fewest measured runs before a page's layer is judged at all.
const MIN_MEASURED_RUNS: usize = 3;

/// Smallest median ratio of the largest to the smallest size within a run at which the layer sizes
/// each word by its box. A layer set at one size per line measures 1.0, a Paper Capture form that
/// sets its filled-in values larger than its labels 1.2 (pdfa_026.pdf), the Austin scans 1.7 to
/// 2.0. ~keep
const MIN_SIZE_NOISE_RATIO: f32 = 1.4;

/// Fewest distinct word sizes, to a hundredth of a point, of a layer that sizes each word by its
/// box. Such a layer takes a size per word: an Austin page shows 21 to 23. A layer set in type has
/// a handful (a NASA scan's 10.5 pt body, 6.825 pt subscripts and one 13 pt heading), and its
/// subscripts alone measure past [`MIN_SIZE_NOISE_RATIO`] on every line that holds one. ~keep
const MIN_DISTINCT_WORD_SIZES: usize = 8;

/// Share of a page's multi-word runs whose words all sit on one baseline, from which the layer is
/// set in type rather than sized by its boxes. A box-sized layer drops each word with a descender
/// to its box's bottom: 3 to 7% of an Austin page's runs share one baseline. A typeset layer sets
/// subscripts on the body's baseline in a smaller size: 81 to 86% of a NASA scan's runs
/// (ntrs-19940027557), whose equations show a dozen sizes. ~keep
const MAX_ONE_BASELINE_RUN_SHARE: f32 = 0.5;

/// Baselines within this many points are one.
const SAME_BASELINE_PT: f32 = 0.05;

impl TextExtractor<'_> {
    /// Give each printed line of a page-level OCR layer (`ocr_layer_spans`) the baseline of its
    /// topmost word and one font size, when the layer sizes its words by their boxes.
    ///
    /// The size is the page's median layer size for a run whose own median lies within the
    /// layer's per-word noise band around it, and the run's median otherwise: a difference
    /// smaller than the noise between the words of one line is no evidence of a heading, while a
    /// title set clearly larger than the body keeps its size. A layer with one size per line
    /// measures no noise and is left as drawn. ~keep
    pub(super) fn level_ocr_layer_rows(&mut self) {
        if self.ocr_layer_spans.is_empty() {
            return;
        }
        let members: Vec<usize> = self
            .spans
            .iter()
            .enumerate()
            .filter(|(_, span)| is_levelable(span) && self.ocr_layer_spans.contains(&SpanKey::of(span)))
            .map(|(index, _)| index)
            .collect();
        let sizes = word_sizes(&self.spans, &members);
        if distinct_sizes(&sizes) < MIN_DISTINCT_WORD_SIZES {
            return;
        }
        let Some(page_size) = median(sizes) else {
            return;
        };
        let runs = word_runs(&self.spans, members, page_size);
        if one_baseline_run_share(&self.spans, &runs) >= MAX_ONE_BASELINE_RUN_SHARE {
            return;
        }
        let Some(noise) = size_noise_ratio(&self.spans, &runs) else {
            return;
        };
        let band = noise.sqrt();
        for run in runs {
            let Some(run_size) = median(word_sizes(&self.spans, &run)) else {
                continue;
            };
            let size = if (run_size / page_size).max(page_size / run_size) <= band {
                page_size
            } else {
                run_size
            };
            let baseline = run
                .iter()
                .map(|&index| &self.spans[index])
                .filter(|span| is_word(span))
                .map(|span| span.bbox.y)
                .fold(f32::NEG_INFINITY, f32::max);
            for index in run {
                self.level_span(index, baseline, size);
            }
        }
    }

    /// Move one span onto `baseline` at `size`, carrying the marks keyed on its position along.
    fn level_span(&mut self, index: usize, baseline: f32, size: f32) {
        let span = &mut self.spans[index];
        let before = SpanKey::of(span);
        span.bbox.height *= size / span.font_size;
        span.font_size = size;
        span.bbox.y = baseline;
        let after = SpanKey::of(span);
        if after == before {
            return;
        }
        if self.ocr_layer_spans.remove(&before) {
            self.ocr_layer_spans.insert(after);
        }
        if self.pen_continuations.remove(&before) {
            self.pen_continuations.insert(after);
        }
    }
}

/// A horizontal span with finite, positive geometry. Blank spans are levelable so a space shown
/// between two words moves with them, but they never measure a size.
fn is_levelable(span: &TextSpan) -> bool {
    span.rotation_degrees == 0.0
        && span.wmode == 0
        && span.font_size.is_finite()
        && span.font_size > 0.0
        && span.bbox.x.is_finite()
        && span.bbox.y.is_finite()
        && span.bbox.width.is_finite()
        && span.bbox.height.is_finite()
}

fn is_word(span: &TextSpan) -> bool {
    !span.text.trim().is_empty()
}

fn word_sizes(spans: &[TextSpan], indices: &[usize]) -> Vec<f32> {
    indices
        .iter()
        .map(|&index| &spans[index])
        .filter(|span| is_word(span))
        .map(|span| span.font_size)
        .collect()
}

/// How many sizes `sizes` holds, to a hundredth of a point.
fn distinct_sizes(sizes: &[f32]) -> usize {
    let mut hundredths: Vec<i64> = sizes.iter().map(|size| (size * 100.0).round() as i64).collect();
    hundredths.sort_unstable();
    hundredths.dedup();
    hundredths.len()
}

fn median(mut values: Vec<f32>) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f32::total_cmp);
    Some(values[values.len() / 2])
}

/// Group `members` into rows anchored (not chained) on their topmost baseline, then cut each row,
/// left to right, at every gap wider than `RUN_MAX_WORD_GAP_EM` times the smaller word on either
/// side of it. No size above [`ROW_REACH_MAX_SIZE_RATIO`] times `page_size` widens the reach
/// between a word and a smaller one; two title-sized words keep their own reach only within
/// [`TITLE_WORD_GAP_EM`] of a word of the row.
fn word_runs(spans: &[TextSpan], mut members: Vec<usize>, page_size: f32) -> Vec<Vec<usize>> {
    let reach_size_cap = page_size * ROW_REACH_MAX_SIZE_RATIO;
    members.sort_by(|&a, &b| {
        spans[b]
            .bbox
            .y
            .total_cmp(&spans[a].bbox.y)
            .then_with(|| spans[a].bbox.x.total_cmp(&spans[b].bbox.x))
    });
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for index in members {
        let joins = rows.last().is_some_and(|row| {
            let anchor = &spans[row[0]];
            let (size, other) = (anchor.font_size, spans[index].font_size);
            let drop = anchor.bbox.y - spans[index].bbox.y;
            let title_size = size.min(other);
            drop <= ROW_BASELINE_SPREAD_EM * size.max(other).min(reach_size_cap)
                || (drop <= ROW_BASELINE_SPREAD_EM * title_size
                    && row.iter().any(|&member| {
                        horizontal_gap(&spans[member].bbox, &spans[index].bbox) <= TITLE_WORD_GAP_EM * title_size
                    }))
        });
        match rows.last_mut() {
            Some(row) if joins => row.push(index),
            _ => rows.push(vec![index]),
        }
    }
    let mut runs = Vec::new();
    for mut row in rows {
        if !row.iter().any(|&index| is_word(&spans[index])) {
            continue;
        }
        row.sort_by(|&a, &b| spans[a].bbox.x.total_cmp(&spans[b].bbox.x));
        let mut run: Vec<usize> = Vec::new();
        let mut right = f32::NEG_INFINITY;
        for index in row {
            let bbox = &spans[index].bbox;
            if let Some(&previous) = run.last() {
                let gap_size = spans[index].font_size.min(spans[previous].font_size);
                if bbox.x - right > RUN_MAX_WORD_GAP_EM * gap_size {
                    runs.push(std::mem::take(&mut run));
                    right = f32::NEG_INFINITY;
                }
            }
            right = right.max(bbox.x + bbox.width);
            run.push(index);
        }
        runs.push(run);
    }
    runs
}

/// The horizontal distance between two boxes, zero where they overlap.
fn horizontal_gap(a: &Rect, b: &Rect) -> f32 {
    (b.x - (a.x + a.width)).max(a.x - (b.x + b.width)).max(0.0)
}

/// The median ratio of the largest to the smallest word size within the runs that hold at least
/// `MIN_MEASURED_RUN_WORDS` words, when there are `MIN_MEASURED_RUNS` such runs and the ratio
/// reaches `MIN_SIZE_NOISE_RATIO`.
fn size_noise_ratio(spans: &[TextSpan], runs: &[Vec<usize>]) -> Option<f32> {
    let ratios: Vec<f32> = runs
        .iter()
        .map(|run| word_sizes(spans, run))
        .filter(|sizes| sizes.len() >= MIN_MEASURED_RUN_WORDS)
        .map(|sizes| {
            let largest = sizes.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let smallest = sizes.iter().copied().fold(f32::INFINITY, f32::min);
            largest / smallest
        })
        .collect();
    if ratios.len() < MIN_MEASURED_RUNS {
        return None;
    }
    median(ratios).filter(|&ratio| ratio >= MIN_SIZE_NOISE_RATIO)
}

/// Share of `runs` holding two or more words whose words all sit on one baseline; 0 with no such
/// run.
fn one_baseline_run_share(spans: &[TextSpan], runs: &[Vec<usize>]) -> f32 {
    let mut multi_word = 0_usize;
    let mut one_baseline = 0_usize;
    for run in runs {
        let baselines: Vec<f32> = run
            .iter()
            .map(|&index| &spans[index])
            .filter(|span| is_word(span))
            .map(|span| span.bbox.y)
            .collect();
        if baselines.len() < 2 {
            continue;
        }
        multi_word += 1;
        let low = baselines.iter().copied().fold(f32::INFINITY, f32::min);
        let high = baselines.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        if high - low <= SAME_BASELINE_PT {
            one_baseline += 1;
        }
    }
    if multi_word == 0 {
        return 0.0;
    }
    one_baseline as f32 / multi_word as f32
}
