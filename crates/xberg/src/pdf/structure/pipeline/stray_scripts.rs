//! Sub- and superscripts that reading order set a line away from their base, joined to the base's
//! line once paragraphs are grouped.
//!
//! A page without TeX math fonts is never rebuilt by `math_latex`, and reading order sorts a script
//! by its own baseline, so it can arrive before its base's line or after the next one: NIST SP 800-22
//! p. 115 read the exponent of `x_{i+1} = x_i^2 mod p` before the rule and its indices after the
//! next section's number, each as a paragraph of its own. Reordering the segments before grouping
//! does not fix that: the grouper then judges the rest of the base's line against the script and
//! breaks it. Here the paragraphs are already grouped; a script moves into the line of the run it
//! hangs on, right after it, and the paragraph it leaves keeps its other segments.

use std::collections::HashMap;

use crate::pdf::hierarchy::SegmentData;
use crate::pdf::structure::types::PdfParagraph;

use super::{
    INLINE_STYLE_BASELINE_TOLERANCE, INLINE_STYLE_MAX_OVERLAP_FONT_FACTOR, is_edge_script_of, is_script_piece_of,
    is_script_sign_text,
};

/// Two halves of a row cut apart by a script differ in size by at most this many points, the
/// paragraph grouper's own font-change threshold.
const ROW_FONT_TOLERANCE_PT: f32 = 1.5;

/// Two runs whose right edges lie within this many ems of the base of each other are equally near
/// a script's start, and the script is left where it is.
const NEAREST_BASE_TIE_EM: f32 = 0.1;

/// A segment's place on the page: paragraph, line and position in the line.
type Position = (usize, usize, usize);

/// Moves each script that does not already follow its base into the base's line, right after the
/// base and the scripts of it that start further left; a script's later pieces (`−1` of `m−1`)
/// follow it. A paragraph left empty is dropped, and the two halves of a row it stood between are
/// joined again.
///
/// A script already right after its base, as `z_0` and reference marks on prose are, is left
/// where it is, so a line the grouper kept whole is never changed. A footnote mark opens its own
/// line and hangs on no run's right edge, so it stays too. A page with a rotated run, or with a
/// formula `math_latex` rebuilt, is left as is.
///
/// Returns where a dropped paragraph stood between two that were not rejoined: the stray kept them
/// apart before, and [`keeps_apart`] keeps the continuation merge from joining them now.
pub(super) fn join_stray_scripts(paragraphs: &mut Vec<PdfParagraph>) -> Vec<RowBreak> {
    let positions: Vec<Position> = paragraphs
        .iter()
        .enumerate()
        .flat_map(|(paragraph, item)| {
            item.lines
                .iter()
                .enumerate()
                .flat_map(move |(line, row)| (0..row.segments.len()).map(move |segment| (paragraph, line, segment)))
        })
        .collect();
    let segments: Vec<&SegmentData> = positions
        .iter()
        .map(|&(paragraph, line, segment)| &paragraphs[paragraph].lines[line].segments[segment])
        .collect();
    if segments.len() < 2
        || segments.iter().any(|segment| {
            !segment.is_unrotated() || crate::pdf::native::math_latex::sentinels::contains_sentinel(&segment.text)
        })
    {
        return Vec::new();
    }
    let parents = script_parents(&segments);
    let children = ordered_children(&segments, &parents);
    let mut moved = vec![false; segments.len()];
    let mut inserted: HashMap<usize, Vec<SegmentData>> = HashMap::new();
    for root in (0..segments.len()).filter(|&root| parents[root].is_none() && !children[root].is_empty()) {
        let mut order = Vec::new();
        visit(root, &children, &mut order);
        let same_paragraph = order.iter().all(|&member| positions[member].0 == positions[root].0);
        let on_base_line = order
            .iter()
            .all(|&member| positions[member].0 == positions[root].0 && positions[member].1 == positions[root].1);
        if on_base_line || (same_paragraph && order.windows(2).all(|pair| pair[1] == pair[0] + 1)) {
            continue;
        }
        for &member in &order[1..] {
            moved[member] = true;
        }
        inserted.insert(
            root,
            order[1..].iter().map(|&member| segments[member].clone()).collect(),
        );
    }
    if inserted.is_empty() {
        return Vec::new();
    }
    let mut touched = vec![false; paragraphs.len()];
    for (flat, &(paragraph, _, _)) in positions.iter().enumerate() {
        if moved[flat] || inserted.contains_key(&flat) {
            touched[paragraph] = true;
        }
    }
    rebuild(paragraphs, &moved, inserted, &touched)
}

/// Where a paragraph the move emptied stood: the last segment of the paragraph before it and the
/// first of the one after, by position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RowBreak {
    before: [u32; 4],
    after: [u32; 4],
}

fn position_key(segment: &SegmentData) -> [u32; 4] {
    [segment.x, segment.baseline_y, segment.width, segment.font_size].map(f32::to_bits)
}

fn row_break(previous: &PdfParagraph, next: &PdfParagraph) -> Option<RowBreak> {
    let last = previous.lines.last()?.segments.last()?;
    let first = next.lines.first()?.segments.first()?;
    Some(RowBreak {
        before: position_key(last),
        after: position_key(first),
    })
}

/// Whether a stray script paragraph stood between `current` and `next` until it was moved out.
///
/// The stray, set smaller than either neighbour, kept the continuation merge from joining them, so
/// they stay apart: NTRS 20040081236 p. 13 would otherwise run display equation (1) into "per
/// degree.", and NASA TP 2002-211556 p. 10 equation (1) into the paragraph after it.
pub(super) fn keeps_apart(breaks: &[RowBreak], current: &PdfParagraph, next: &PdfParagraph) -> bool {
    !breaks.is_empty() && row_break(current, next).is_some_and(|key| breaks.contains(&key))
}

/// Which segments belong to a nested script stack, as its base or a member. Stack placement has set
/// each stack after its base and the markup pass reads it there, so this pass leaves it alone.
fn stack_segments(segments: &[&SegmentData]) -> Vec<bool> {
    let mut stacked = vec![false; segments.len()];
    for base in 0..segments.len() {
        let members = super::script_stack_members(segments, base);
        if !members.is_empty() {
            stacked[base] = true;
            for member in members {
                stacked[member] = true;
            }
        }
    }
    stacked
}

/// For each segment, the run it hangs on as a script; a later piece of a script hangs on that
/// script's base. Members and bases of a script stack take no part.
fn script_parents(segments: &[&SegmentData]) -> Vec<Option<usize>> {
    let stacked = stack_segments(segments);
    let max_font = segments
        .iter()
        .map(|segment| segment.font_size)
        .filter(|size| size.is_finite())
        .fold(0.0_f32, f32::max);
    let mut edges: Vec<(f32, usize)> = segments
        .iter()
        .enumerate()
        .filter(|&(index, _)| !stacked[index])
        .map(|(index, segment)| (segment.upright_advance_extent().1, index))
        .filter(|(right, _)| right.is_finite())
        .collect();
    edges.sort_by(|left, right| left.0.total_cmp(&right.0));
    let edges = RightEdges {
        edges,
        reach: max_font * super::EDGE_SCRIPT_MAX_EDGE_OFFSET_EM,
    };
    let mut parents: Vec<Option<usize>> = (0..segments.len())
        .map(|index| edge_base(segments, &stacked, &edges, index))
        .collect();
    let heads: Vec<usize> = (0..segments.len()).filter(|&index| parents[index].is_some()).collect();
    let mut claimed = vec![false; segments.len()];
    for head in heads {
        let Some(base) = parents[head] else { continue };
        let free = |candidate: usize| {
            !stacked[candidate] && parents[candidate].is_none() && !claimed[candidate] && candidate != base
        };
        match piece_chain(segments, free, base, head) {
            Some(chain) => {
                for piece in chain {
                    parents[piece] = Some(base);
                    claimed[piece] = true;
                }
            }
            None => parents[head] = None,
        }
    }
    parents
}

/// The right edges of a page's runs, sorted, with the reach a script may start from one.
struct RightEdges {
    edges: Vec<(f32, usize)>,
    reach: f32,
}

/// The run `segments[index]` hangs on as an edge script: of the runs it is sized and shifted to be a
/// script of, the one whose right edge lies nearest its start. Nothing when that run does not carry
/// it, when another run's edge lies about as near, or when a run of the base's line spans across the
/// script's start, so a script is never moved onto a base it does not touch.
fn edge_base(segments: &[&SegmentData], stacked: &[bool], edges: &RightEdges, index: usize) -> Option<usize> {
    let script = segments[index];
    let start = script.upright_advance_extent().0;
    if stacked[index] || !super::is_compact_script_text(&script.text) || !start.is_finite() {
        return None;
    }
    let first = edges.edges.partition_point(|(right, _)| *right < start - edges.reach);
    let mut near: Vec<(f32, usize)> = edges.edges[first..]
        .iter()
        .take_while(|(right, _)| *right <= start + edges.reach)
        .filter(|&&(_, base)| {
            base != index
                && segments[base].font_size > script.font_size
                && super::is_sized_and_shifted_script_of(segments[base], script)
        })
        .map(|&(right, base)| ((start - right).abs(), base))
        .collect();
    near.sort_by(|left, right| left.0.total_cmp(&right.0));
    let &(distance, base) = near.first()?;
    let carrier = segments[base];
    let tie = carrier.font_size * NEAREST_BASE_TIE_EM;
    if near.get(1).is_some_and(|&(other, _)| other - distance <= tie) {
        return None;
    }
    let overlap = carrier.font_size * super::EDGE_SCRIPT_MAX_EDGE_OFFSET_EM;
    let line_tolerance = carrier.font_size * super::EDGE_SCRIPT_MIN_SHIFT_EM;
    let spanned = segments.iter().enumerate().any(|(other, run)| {
        let (left, right) = run.upright_advance_extent();
        other != base
            && other != index
            && run.font_size > script.font_size
            && (run.upright_baseline() - carrier.upright_baseline()).abs() <= line_tolerance
            && left < start - overlap
            && right > start + overlap
    });
    let opens_stack = segments
        .get(index + 1)
        .is_some_and(|next| super::opens_script_stack(carrier, script, next));
    (!spanned && !opens_stack && is_edge_script_of(carrier, script)).then_some(base)
}

/// The later pieces of the script `head` of `base`, in order: each the one free run that continues
/// the piece before as a script of `base`. A chain longer than [`super::MAX_SCRIPT_PIECES`] is
/// refused whole, and trailing signs with no piece after them are dropped.
fn piece_chain(
    segments: &[&SegmentData],
    free: impl Fn(usize) -> bool,
    base: usize,
    head: usize,
) -> Option<Vec<usize>> {
    let carrier = segments[base];
    let mut chain: Vec<usize> = Vec::new();
    let mut last = head;
    loop {
        let mut next = (0..segments.len()).filter(|&candidate| {
            candidate != last
                && candidate != head
                && free(candidate)
                && is_script_piece_of(carrier, segments[last], segments[candidate])
        });
        let (Some(piece), None) = (next.next(), next.next()) else {
            break;
        };
        if chain.len() == super::MAX_SCRIPT_PIECES || chain.contains(&piece) {
            return None;
        }
        chain.push(piece);
        last = piece;
    }
    while chain
        .last()
        .is_some_and(|&piece| is_script_sign_text(&segments[piece].text))
    {
        chain.pop();
    }
    Some(chain)
}

/// The scripts of each segment, in the order they read: by where they start, a raised script before
/// a lowered one that starts at the same place (`ψ²ₘ`).
fn ordered_children(segments: &[&SegmentData], parents: &[Option<usize>]) -> Vec<Vec<usize>> {
    let mut children = vec![Vec::new(); segments.len()];
    for (script, parent) in parents.iter().enumerate() {
        if let Some(parent) = *parent {
            children[parent].push(script);
        }
    }
    for (parent, scripts) in children.iter_mut().enumerate() {
        let base_line = segments[parent].upright_baseline();
        scripts.sort_by(|&left, &right| {
            let start = |index: usize| segments[index].upright_advance_extent().0;
            let lowered = |index: usize| segments[index].upright_baseline() <= base_line;
            start(left)
                .total_cmp(&start(right))
                .then_with(|| lowered(left).cmp(&lowered(right)))
        });
    }
    children
}

/// `index` followed by its scripts, each followed by its own.
fn visit(index: usize, children: &[Vec<usize>], order: &mut Vec<usize>) {
    order.push(index);
    for &child in &children[index] {
        visit(child, children, order);
    }
}

fn rebuild(
    paragraphs: &mut Vec<PdfParagraph>,
    moved: &[bool],
    mut inserted: HashMap<usize, Vec<SegmentData>>,
    touched: &[bool],
) -> Vec<RowBreak> {
    let mut breaks = Vec::new();
    let mut joined: Vec<PdfParagraph> = Vec::with_capacity(paragraphs.len());
    let mut emptied_since_kept = false;
    let mut first_flat = 0;
    for (index, mut paragraph) in std::mem::take(paragraphs).into_iter().enumerate() {
        let segment_count: usize = paragraph.lines.iter().map(|line| line.segments.len()).sum();
        if touched[index] {
            move_scripts(&mut paragraph, first_flat, moved, &mut inserted);
        }
        first_flat += segment_count;
        if touched[index] && paragraph.lines.is_empty() {
            emptied_since_kept = true;
            continue;
        }
        match joined.last_mut() {
            Some(previous) if emptied_since_kept && continues_row(previous, &paragraph) => {
                append_row(previous, paragraph);
            }
            Some(previous) if emptied_since_kept => {
                breaks.extend(row_break(previous, &paragraph));
                joined.push(paragraph);
            }
            _ => joined.push(paragraph),
        }
        emptied_since_kept = false;
    }
    *paragraphs = joined;
    breaks
}

/// Takes the moved scripts out of `paragraph`, whose segments are numbered on from `first_flat`, and
/// sets the scripts of each of its bases after it.
fn move_scripts(
    paragraph: &mut PdfParagraph,
    first_flat: usize,
    moved: &[bool],
    inserted: &mut HashMap<usize, Vec<SegmentData>>,
) {
    let mut flat = first_flat;
    for line in &mut paragraph.lines {
        let mut records = Vec::with_capacity(line.segments.len());
        for segment in std::mem::take(&mut line.segments) {
            if !moved[flat] {
                records.push(segment);
                records.extend(inserted.remove(&flat).unwrap_or_default());
            }
            flat += 1;
        }
        line.segments = records;
    }
    paragraph.lines.retain(|line| !line.segments.is_empty());
    if !paragraph.lines.is_empty() {
        refresh(paragraph);
    }
}

fn refresh(paragraph: &mut PdfParagraph) {
    paragraph.text.clear();
    paragraph.word_count = PdfParagraph::compute_word_count(&paragraph.text, &paragraph.lines);
    if paragraph.block_bbox.take().is_some() {
        paragraph.block_bbox = super::paragraph_geometry_bbox(paragraph);
    }
}

/// Whether `next` opens on the row `previous` ends on, where a script that stood between them cut
/// it: the same baseline, size, weight and role, starting where the row leaves off.
fn continues_row(previous: &PdfParagraph, next: &PdfParagraph) -> bool {
    let (Some(line), Some(first)) = (
        previous.lines.last(),
        next.lines.first().and_then(|line| line.segments.first()),
    ) else {
        return false;
    };
    let row_line = first.upright_baseline();
    let Some(last) = line
        .segments
        .iter()
        .filter(|segment| (segment.upright_baseline() - row_line).abs() <= INLINE_STYLE_BASELINE_TOLERANCE)
        .max_by(|left, right| {
            left.upright_advance_extent()
                .1
                .total_cmp(&right.upright_advance_extent().1)
        })
    else {
        return false;
    };
    let end = line
        .segments
        .iter()
        .map(|segment| segment.upright_advance_extent().1)
        .fold(f32::MIN, f32::max);
    let start = first.upright_advance_extent().0;
    previous.heading_level == next.heading_level
        && !next.is_list_item
        && previous.is_code_block == next.is_code_block
        && last.has_same_rotation(first)
        && last.assigned_role == first.assigned_role
        && last.is_bold == first.is_bold
        && last.is_monospace == first.is_monospace
        && (last.font_size - first.font_size).abs() <= ROW_FONT_TOLERANCE_PT
        && start.is_finite()
        && end.is_finite()
        && start >= end - first.font_size * INLINE_STYLE_MAX_OVERLAP_FONT_FACTOR
}

fn append_row(previous: &mut PdfParagraph, next: PdfParagraph) {
    let mut lines = next.lines.into_iter();
    if let (Some(line), Some(first)) = (previous.lines.last_mut(), lines.next()) {
        line.segments.extend(first.segments);
        line.native_scripts.extend(first.native_scripts);
    }
    previous.lines.extend(lines);
    previous.ocr_source_spans.extend(next.ocr_source_spans);
    refresh(previous);
}

#[cfg(test)]
#[path = "stray_scripts_tests.rs"]
mod tests;
