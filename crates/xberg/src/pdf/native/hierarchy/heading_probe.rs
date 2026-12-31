//! Count-only lineage for the public Federal Register p7 heading.

use xberg_native_pdf::layout::TextSpan;

use super::rows::{Row, is_upright};
use crate::pdf::structure::{
    pipeline::{HyphenWitnesses, WrapHyphen, classify_wrap},
    types::PdfLine,
};

const HEAD: &str = "Physician-";
const TAIL: &str = "administered";
const HYPHENATED: &str = "Physician-administered";
const FUSED: &str = "Physicianadministered";

fn enabled() -> bool {
    std::env::var_os("XBERG_PDF_5995_HEADING_PROBE").is_some()
}

fn contains_token(text: &str, token: &str) -> bool {
    text.split_whitespace().any(|word| word == token)
}

fn positions<'a>(texts: impl Iterator<Item = (usize, &'a str)>) -> [Vec<usize>; 4] {
    let mut hits = [vec![], vec![], vec![], vec![]];
    for (index, text) in texts {
        for (positions, token) in hits.iter_mut().zip([HEAD, TAIL, HYPHENATED, FUSED]) {
            if contains_token(text, token) {
                positions.push(index);
            }
        }
    }
    hits
}

fn center_owned(upper: &TextSpan, lower: &TextSpan) -> bool {
    if !is_upright(upper) || !is_upright(lower) || upper.wmode != 0 || lower.wmode != 0 {
        return false;
    }
    let center = |span: &TextSpan| span.bbox.x + span.bbox.width / 2.0;
    let height = upper.bbox.height.min(lower.bbox.height);
    let step = upper.bbox.y - lower.bbox.y;
    step >= height / 2.0
        && step <= height * 2.0
        && upper.font_name == lower.font_name
        && (center(upper) - center(lower)).abs() <= height / 4.0
}

pub(super) fn span_order(stage: &str, spans: &[TextSpan]) {
    if !enabled() {
        return;
    }
    let [heads, tails, hyphenated, fused] = positions(spans.iter().map(|span| span.text.as_str()).enumerate());
    let ([head], [tail]) = (heads.as_slice(), tails.as_slice()) else {
        eprintln!(
            "proof5995 stage={stage} upper={} lower={} hyphenated={} fused={}",
            heads.len(),
            tails.len(),
            hyphenated.len(),
            fused.len(),
        );
        return;
    };
    let (upper, lower) = (&spans[*head], &spans[*tail]);
    let between = head.abs_diff(*tail).saturating_sub(1);
    let (start, end) = ((*head).min(*tail), (*head).max(*tail));
    let intervening_ink = spans
        .get(start + 1..end)
        .into_iter()
        .flatten()
        .filter(|span| super::super::text::span_has_ink(span))
        .count();
    let alternatives = spans
        .iter()
        .enumerate()
        .filter(|(index, span)| index != tail && super::super::text::span_has_ink(span) && center_owned(upper, span))
        .count();
    eprintln!(
        "proof5995 stage={stage} upper=1 lower=1 forward={} between={between} between_ink={intervening_ink} same_center={} alternate_centered_runs={} hyphenated={} fused={}",
        head < tail,
        center_owned(upper, lower),
        alternatives,
        hyphenated.len(),
        fused.len(),
    );
}

pub(super) fn stacked_rows(spans: &[TextSpan], rows: &[Row], stacks: impl Fn(usize, &Row, &Row) -> bool) {
    if !enabled() {
        return;
    }
    let [heads, tails, _, _] = positions(spans.iter().map(|span| span.text.as_str()).enumerate());
    let ([head], [tail]) = (heads.as_slice(), tails.as_slice()) else {
        return;
    };
    let row_index = |index: usize| rows.iter().position(|row| (row.start..row.end).contains(&index));
    let (Some(upper), Some(lower)) = (row_index(*head), row_index(*tail)) else {
        return;
    };
    let (start, end) = (upper.min(lower), upper.max(lower));
    let joins = rows[start..=end]
        .windows(2)
        .enumerate()
        .filter(|(index, pair)| stacks(*index, &pair[0], &pair[1]))
        .count();
    let (head, tail) = (&spans[*head], &spans[*tail]);
    let overlaps = |first: &TextSpan, second: &TextSpan| {
        first.bbox.x < second.bbox.x + second.bbox.width && second.bbox.x < first.bbox.x + first.bbox.width
    };
    let middle = rows[(start + 1).min(end)..end]
        .iter()
        .flat_map(|row| &spans[row.start..row.end]);
    let middle_ink: Vec<_> = middle.filter(|span| super::super::text::span_has_ink(span)).collect();
    let overlap_head = middle_ink.iter().filter(|span| overlaps(head, span)).count();
    let overlap_tail = middle_ink.iter().filter(|span| overlaps(tail, span)).count();
    let overlap_both = middle_ink
        .iter()
        .filter(|span| overlaps(head, span) && overlaps(tail, span))
        .count();
    let candidates = spans.iter().filter(|span| {
        !std::ptr::eq(*span, tail) && super::super::text::span_has_ink(span) && center_owned(head, span)
    });
    let (mut centered_between, mut centered_same_row, mut centered_below) = (0, 0, 0);
    for candidate in candidates {
        let baseline = candidate.bbox.y;
        let tolerance = tail.bbox.height.min(candidate.bbox.height) * super::rows::SAME_ROW_FRACTION;
        if (baseline - tail.bbox.y).abs() <= tolerance {
            centered_same_row += 1;
        } else if baseline < tail.bbox.y {
            centered_below += 1;
        } else if baseline < head.bbox.y {
            centered_between += 1;
        }
    }
    eprintln!(
        "proof5995 stage=stacked_column_ownership middle_ink={} overlap_head={overlap_head} overlap_tail={overlap_tail} overlap_both={overlap_both} centered_between={centered_between} centered_same_row={centered_same_row} centered_below={centered_below}",
        middle_ink.len(),
    );
    let ink_count = |row: &Row| {
        spans[row.start..row.end]
            .iter()
            .filter(|span| super::super::text::span_has_ink(span))
            .count()
    };
    eprintln!(
        "proof5995 stage=stacked_row_gates upper_ink={} lower_ink={} sequence_row_distance={} valid_joins={joins} same_center={}",
        ink_count(&rows[upper]),
        ink_count(&rows[lower]),
        upper.abs_diff(lower),
        center_owned(head, tail),
    );
}

pub(crate) fn paragraph_order(stage: &str, lines: &[PdfLine], witnesses: &HyphenWitnesses) {
    if !enabled() {
        return;
    }
    let [heads, tails, kept, fused] = positions(
        lines
            .iter()
            .enumerate()
            .flat_map(|(line, item)| item.segments.iter().map(move |segment| (line, segment.text.as_str()))),
    );
    if heads.is_empty() && tails.is_empty() && kept.is_empty() && fused.is_empty() {
        return;
    }
    let same_line = matches!((heads.as_slice(), tails.as_slice()), ([head], [tail]) if head == tail);
    let successive_lines = matches!((heads.as_slice(), tails.as_slice()), ([head], [tail]) if *head + 1 == *tail);
    let weld_if_adjacent = matches!(classify_wrap(HEAD, TAIL, witnesses), WrapHyphen::Weld);
    eprintln!(
        "proof5995 stage={stage} upper={} lower={} hyphenated={} fused={} same_line={same_line} successive_lines={successive_lines} weld_if_adjacent={weld_if_adjacent}",
        heads.len(),
        tails.len(),
        kept.len(),
        fused.len(),
    );
}

pub(crate) fn rendered_paragraph(text: &str) {
    if !enabled() {
        return;
    }
    use std::sync::atomic::{AtomicBool, Ordering};
    static ASSEMBLY_REACHED: AtomicBool = AtomicBool::new(false);
    if !ASSEMBLY_REACHED.swap(true, Ordering::Relaxed) {
        eprintln!("proof5995 stage=assembled_paragraph_entered count=1");
    }
    let [heads, tails, kept, fused] = positions(text.lines().enumerate());
    if !heads.is_empty() || !tails.is_empty() || !kept.is_empty() || !fused.is_empty() {
        eprintln!(
            "proof5995 stage=assembled_paragraph upper={} lower={} hyphenated={} fused={}",
            heads.len(),
            tails.len(),
            kept.len(),
            fused.len(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::native::hierarchy::test_spans::span;

    #[test]
    fn probe_distinguishes_centered_heading_wrap_from_neighbor_or_same_line() {
        let head = span(HEAD, 40.0, 100.0, 45.0, 8.0);
        let tail = span(TAIL, 36.0, 91.0, 53.0, 8.0);
        assert!(center_owned(&head, &tail));
        assert!(!center_owned(&head, &span(TAIL, 92.0, 91.0, 53.0, 8.0)));
        assert!(!center_owned(&head, &span(TAIL, 36.0, 100.0, 53.0, 8.0)));
        assert!(!center_owned(&head, &span(TAIL, 36.0, 65.0, 53.0, 8.0)));
        let hits = positions(
            [HEAD, "Neighboring heading", TAIL, "Other body"]
                .into_iter()
                .enumerate(),
        );
        assert_eq!(hits, [vec![0], vec![2], vec![], vec![]]);
    }
}
