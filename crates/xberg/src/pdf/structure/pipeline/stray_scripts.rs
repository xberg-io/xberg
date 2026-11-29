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

use super::{INLINE_STYLE_BASELINE_TOLERANCE, INLINE_STYLE_MAX_OVERLAP_FONT_FACTOR, abuts_script_run};

/// Two halves of a row cut apart by a script differ in size by at most this many points, the
/// paragraph grouper's own font-change threshold.
const ROW_FONT_TOLERANCE_PT: f32 = 1.5;

/// The furthest, in ems of the row's size, the second half of a row may start past the end of the
/// first. A row's halves are one printed row: a section number and its indented title are 4.4 ems
/// apart (NIST SP 800-22 p. 115), and every other row this pass has rejoined is 1.6 ems apart or
/// less. Text in the next column starts a gutter and more further on, and is no continuation.
const CONTINUES_ROW_MAX_GAP_EM: f32 = 6.0;

/// Two runs whose right edges lie within this many ems of the base of each other are equally near
/// a script's start, and the script is left where it is.
const NEAREST_BASE_TIE_EM: f32 = 0.1;

/// A segment's place on the page: paragraph, line and position in the line.
type Position = (usize, usize, usize);

/// Moves each script that stands in another paragraph than its base into the base's line, right
/// after the base and the scripts of it that start further left; a script set in several runs
/// (`−1` of `m−1`, `0.08`) moves whole. A paragraph left empty is dropped, and the two halves of a
/// row it stood between are joined again.
///
/// A script already in its base's paragraph, as `z_0` and reference marks on prose are, is left
/// where it is, so a paragraph the grouper kept whole is never reordered. A footnote mark opens its own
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
        // A script already in its base's paragraph and read there as a script is the markup pass's:
        // moving it reordered `v_{i₁…iₘ}` (NIST SP 800-22 p. 49) and split `Re^{0.08}` (NTRS
        // 20040081236 p. 36). One the paragraph holds on a later line, unmarked (the exponents of
        // a units table read as one paragraph, NIST SP 811 p. 18), still moves. ~keep
        if order.iter().all(|&member| positions[member].0 == positions[root].0)
            && order[1..]
                .iter()
                .any(|&member| marked_in_place(paragraphs.as_slice(), &positions, member))
        {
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

/// Whether neither paragraph is set at script size against the other: neither's dominant size,
/// the size most of its characters are set in, is four fifths of the other's or less. A row of
/// raised text left between an equation's rows (`Re^{−0.15}` over equation (2) of NTRS 20040081236
/// p. 13) is joined to it by the continuation merge as before; two body rows stay apart however
/// large a bracket or checkbox one of them holds (NIST SP 800-22 p. 74, p. 81, SP 811 p. 7).
fn full_size_rows(previous: &PdfParagraph, next: &PdfParagraph) -> bool {
    let (before, after) = (dominant_size(previous), dominant_size(next));
    before > 0.0 && after > 0.0 && before.min(after) > before.max(after) * SCRIPT_ROW_SIZE_RATIO
}

/// A paragraph whose dominant size is this fraction of its neighbour's or less is set at script
/// size against it.
const SCRIPT_ROW_SIZE_RATIO: f32 = 0.8;

/// The font size most of `paragraph`'s characters are set in, the larger on a tie.
fn dominant_size(paragraph: &PdfParagraph) -> f32 {
    let mut sizes: Vec<(f32, usize)> = Vec::new();
    for segment in paragraph.lines.iter().flat_map(|line| &line.segments) {
        let characters = segment.text.chars().filter(|c| !c.is_whitespace()).count();
        if !segment.font_size.is_finite() || characters == 0 {
            continue;
        }
        match sizes
            .iter_mut()
            .find(|(size, _)| size.to_bits() == segment.font_size.to_bits())
        {
            Some((_, count)) => *count += characters,
            None => sizes.push((segment.font_size, characters)),
        }
    }
    sizes
        .into_iter()
        .max_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.total_cmp(&right.0)))
        .map_or(0.0, |(size, _)| size)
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

/// Whether the markup pass reads the segment at `flat` as a script where it stands in its
/// paragraph.
fn marked_in_place(paragraphs: &[PdfParagraph], positions: &[Position], flat: usize) -> bool {
    let (paragraph, line, segment) = positions[flat];
    let lines = &paragraphs[paragraph].lines;
    let segments: Vec<&SegmentData> = lines.iter().flat_map(|line| &line.segments).collect();
    let index = lines[..line].iter().map(|line| line.segments.len()).sum::<usize>() + segment;
    super::super::assembly::segment_script_kind(&segments, index).is_some()
}

/// For each segment, the run it hangs on as a script. A script set in several runs (`0`, `.`, `08`
/// of `Re^{0.08}`) hangs on its base whole, or not at all. Members and bases of a script stack take
/// no part.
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
    let mut parents = vec![None; segments.len()];
    for unit in script_units(segments, &stacked, max_font) {
        if let Some(base) = unit_base(segments, &edges, &unit) {
            for member in unit {
                parents[member] = Some(base);
            }
        }
    }
    parents
}

/// The right edges of a page's runs, sorted, with the reach a script may start from one.
struct RightEdges {
    edges: Vec<(f32, usize)>,
    reach: f32,
}

/// The page's script units: runs at one size on one line, each starting where the one before ends,
/// in x order. A unit whose run touches two runs on one side, or that runs past
/// [`super::SCRIPT_UNIT_MAX_RUNS`] runs, is left out whole, so no part of it is ever moved without
/// the rest.
fn script_units(segments: &[&SegmentData], stacked: &[bool], max_font: f32) -> Vec<Vec<usize>> {
    let mut starts: Vec<(f32, usize)> = segments
        .iter()
        .enumerate()
        .filter(|&(index, _)| !stacked[index])
        .map(|(index, segment)| (segment.upright_advance_extent().0, index))
        .filter(|(start, _)| start.is_finite())
        .collect();
    starts.sort_by(|left, right| left.0.total_cmp(&right.0));
    let mut next: Vec<Option<usize>> = vec![None; segments.len()];
    let mut joins = vec![0_usize; segments.len()];
    let mut forked = vec![false; segments.len()];
    for &(_, index) in &starts {
        let end = segments[index].upright_advance_extent().1;
        let first = starts.partition_point(|(start, _)| *start < end - max_font * super::SCRIPT_PIECE_MAX_OVERLAP_EM);
        let mut following = starts[first..]
            .iter()
            .take_while(|(start, _)| *start <= end + max_font * super::SCRIPT_PIECE_MAX_GAP_EM)
            .map(|&(_, other)| other)
            .filter(|&other| other != index && abuts_script_run(segments[index], segments[other]));
        match (following.next(), following.next()) {
            (Some(other), None) => {
                next[index] = Some(other);
                joins[other] += 1;
            }
            (Some(first), Some(second)) => {
                // Two runs abut this one, so neither is its successor: both are refused with it,
                // or one of them would head a unit of its own and be moved away from the run it
                // hangs on, leaving that run behind.
                forked[index] = true;
                forked[first] = true;
                forked[second] = true;
            }
            _ => {}
        }
    }
    let mut units = Vec::new();
    for &(_, first) in &starts {
        if joins[first] != 0 {
            continue;
        }
        let mut unit = vec![first];
        let mut whole = !forked[first];
        while let Some(following) = next[*unit.last().unwrap_or(&first)] {
            if unit.len() == super::SCRIPT_UNIT_MAX_RUNS || unit.contains(&following) {
                whole = false;
                break;
            }
            whole &= joins[following] == 1 && !forked[following];
            unit.push(following);
        }
        if whole {
            units.push(unit);
        }
    }
    units
}

/// The run the script unit `unit` hangs on: of the runs it is sized and shifted to be a script of,
/// the one whose right edge lies nearest its start. Nothing when that run does not carry the whole
/// unit as one script, when another run's edge lies about as near, when the base is a glyph set
/// off its line, or when a run of the base's line spans the script's start or starts between the
/// base and the script, so a script is never moved onto a base it does not touch.
fn unit_base(segments: &[&SegmentData], edges: &RightEdges, unit: &[usize]) -> Option<usize> {
    let runs: Vec<&SegmentData> = unit.iter().map(|&member| segments[member]).collect();
    let head = *runs.first()?;
    let start = head.upright_advance_extent().0;
    if !start.is_finite() {
        return None;
    }
    let first = edges.edges.partition_point(|(right, _)| *right < start - edges.reach);
    let mut near: Vec<(f32, usize)> = edges.edges[first..]
        .iter()
        .take_while(|(right, _)| *right <= start + edges.reach)
        .filter(|&&(_, base)| {
            !unit.contains(&base)
                && segments[base].font_size > head.font_size
                && super::is_sized_and_shifted_script_of(segments[base], head)
        })
        .map(|&(right, base)| ((start - right).abs(), base))
        .collect();
    near.sort_by(|left, right| left.0.total_cmp(&right.0));
    let &(distance, base) = near.first()?;
    let carrier = segments[base];
    if near
        .get(1)
        .is_some_and(|&(other, _)| other - distance <= carrier.font_size * NEAREST_BASE_TIE_EM)
    {
        return None;
    }
    let (base_start, base_end) = carrier.upright_advance_extent();
    let size = carrier.font_size;
    let overlap = size * super::EDGE_SCRIPT_MAX_EDGE_OFFSET_EM;
    let inside = size * super::EDGE_SCRIPT_MIN_SHIFT_EM;
    let last = *runs.last()?;
    let unit_end = last.upright_advance_extent().1;
    let touches_edge = (start - base_end).abs() <= overlap;
    let spanned = line_run_spans(segments, carrier, head, start, overlap);
    let interposed = line_run_starts_within(segments, carrier, head, base_start + inside, start - inside);
    let crossed = line_run_starts_within(segments, carrier, head, start + inside, unit_end - inside);
    let opens_stack = segments.iter().any(|run| super::opens_script_stack(carrier, last, run));
    (touches_edge
        && !spanned
        && !interposed
        && !crossed
        && !opens_stack
        && !is_displaced_glyph(segments, carrier)
        && super::is_script_unit_of(carrier, &runs))
    .then_some(base)
}

/// Whether a run larger than `script`, on `carrier`'s line, other than `carrier`, covers `at` by more
/// than `margin` on both sides. A run that overlaps `carrier` itself by more than `margin` does not
/// count: two full-size runs cannot share one place, so its extent was reported across its
/// neighbours, not over the script (NIST SP 811 p. 18 reports ` kg ` across `· s` of `kg · s⁻³`).
fn line_run_spans(
    segments: &[&SegmentData],
    carrier: &SegmentData,
    script: &SegmentData,
    at: f32,
    margin: f32,
) -> bool {
    let line_tolerance = carrier.font_size * super::EDGE_SCRIPT_MIN_SHIFT_EM;
    let (carrier_left, carrier_right) = carrier.upright_advance_extent();
    segments.iter().any(|run| {
        let (left, right) = run.upright_advance_extent();
        let carrier_overlap = right.min(carrier_right) - left.max(carrier_left);
        !std::ptr::eq(*run, carrier)
            && carrier_overlap <= margin
            && run.font_size > script.font_size
            && (run.upright_baseline() - carrier.upright_baseline()).abs() <= line_tolerance
            && left < at - margin
            && right > at + margin
    })
}

/// Whether a run larger than `script`, on `carrier`'s line, starts strictly between `from` and
/// `to`. Between a base's start and its script's start it means the base's extent runs over other
/// text (NIST SP 811 p. 18 reported `m` across `· m · s`); inside the script, that it was read
/// across a full-size glyph (`mn` of `J_{2m}(β_n)` on arXiv 2403.02894 p. 2).
fn line_run_starts_within(
    segments: &[&SegmentData],
    carrier: &SegmentData,
    script: &SegmentData,
    from: f32,
    to: f32,
) -> bool {
    let line_tolerance = carrier.font_size * super::EDGE_SCRIPT_MIN_SHIFT_EM;
    from < to
        && segments.iter().any(|run| {
            let (left, _) = run.upright_advance_extent();
            !std::ptr::eq(*run, carrier)
                && run.font_size > script.font_size
                && run.has_same_rotation(carrier)
                && (run.upright_baseline() - carrier.upright_baseline()).abs() <= line_tolerance
                && left > from
                && left < to
        })
}

/// Same-size text beside a displaced glyph sits more than this many ems of it off its baseline.
const DISPLACED_GLYPH_MIN_OFFSET_EM: f32 = 0.25;
/// ...and at most this many: an integral hoisted 1.4 em above its row (arXiv 2403.00970 p. 3).
const DISPLACED_GLYPH_MAX_OFFSET_EM: f32 = 2.0;
/// Text within this many ems of a glyph, left or right of it, stands beside it.
const BESIDE_GLYPH_GAP_EM: f32 = 1.0;

/// Whether `carrier` is one glyph set off the line of the text beside it, as an integral drawn from
/// a math extension font is, sunk below or hoisted above its row (`Z` on arXiv 2403.00970 p. 3).
/// Its limits are not scripts: against the displaced glyph they read as raised or lowered.
///
/// The glyph has no same-size text on its own baseline within an em of it, and same-size text
/// beside it, clear of it to the left or right, sits a quarter em to two ems off its baseline. A
/// line above or below lies over the glyph, not beside it, and does not count. A lone letter
/// touching the glyph does not make a line: the bracket piece set against an integral decodes as one
/// (`ï` from the extension font). A bracket or a sign does: the `(` of `(F_{M−1}` on NIST SP 800-22
/// p. 33 seats `F` on its line, though the fraction's `+` sits 0.69 em beside it.
fn is_displaced_glyph(segments: &[&SegmentData], carrier: &SegmentData) -> bool {
    let mut glyphs = carrier.text.chars().filter(|c| !c.is_whitespace());
    if glyphs.next().is_none() || glyphs.next().is_some() {
        return false;
    }
    let size = carrier.font_size;
    let (left, right) = carrier.upright_advance_extent();
    let reach = size * BESIDE_GLYPH_GAP_EM;
    let same_size_near = |run: &&&SegmentData| {
        let (run_left, run_right) = run.upright_advance_extent();
        !std::ptr::eq(**run, carrier)
            && run.has_same_rotation(carrier)
            && (run.font_size - size).abs() <= size * super::SCRIPT_PIECE_TOLERANCE
            && run_left < right + reach
            && run_right > left - reach
    };
    let touch = size * super::EDGE_SCRIPT_MIN_SHIFT_EM;
    let on_own_line = segments.iter().filter(same_size_near).any(|run| {
        let (run_left, run_right) = run.upright_advance_extent();
        let mut glyphs = run.text.chars().filter(|c| !c.is_whitespace());
        let lone_letter = glyphs.next().is_some_and(char::is_alphabetic) && glyphs.next().is_none();
        let touching = run_right > left - touch && run_left < right + touch;
        (run.upright_baseline() - carrier.upright_baseline()).abs() <= touch && !(lone_letter && touching)
    });
    !on_own_line
        && segments.iter().filter(same_size_near).any(|run| {
            let (run_left, run_right) = run.upright_advance_extent();
            let offset = (run.upright_baseline() - carrier.upright_baseline()).abs();
            (run_right <= left || run_left >= right)
                && offset > size * DISPLACED_GLYPH_MIN_OFFSET_EM
                && offset <= size * DISPLACED_GLYPH_MAX_OFFSET_EM
        })
}

/// The scripts of each segment, in the order they read: by where they start, a raised script before
/// a lowered one that starts at the same place (`ψ²ₘ`). The runs of one script stay together, so a
/// raised script and a lowered one that start at the same place do not interleave: the markup pass
/// links only runs that abut, and a lowered run between two raised ones cuts their script in two.
fn ordered_children(segments: &[&SegmentData], parents: &[Option<usize>]) -> Vec<Vec<usize>> {
    let mut children = vec![Vec::new(); segments.len()];
    for (script, parent) in parents.iter().enumerate() {
        if let Some(parent) = *parent {
            children[parent].push(script);
        }
    }
    for (parent, scripts) in children.iter_mut().enumerate() {
        let base_line = segments[parent].upright_baseline();
        let start = |index: usize| segments[index].upright_advance_extent().0;
        let lowered = |index: usize| segments[index].upright_baseline() <= base_line;
        scripts.sort_by(|&left, &right| {
            start(left)
                .total_cmp(&start(right))
                .then_with(|| lowered(left).cmp(&lowered(right)))
        });
        let mut units: Vec<Vec<usize>> = Vec::new();
        for &script in scripts.iter() {
            let unit = units.iter_mut().rev().find(|unit| {
                unit.last()
                    .is_some_and(|&last| abuts_script_run(segments[last], segments[script]))
            });
            match unit {
                Some(unit) => unit.push(script),
                None => units.push(vec![script]),
            }
        }
        *scripts = units.into_iter().flatten().collect();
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
                if full_size_rows(previous, &paragraph) {
                    breaks.extend(row_break(previous, &paragraph));
                }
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
        && start <= end + first.font_size * CONTINUES_ROW_MAX_GAP_EM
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
