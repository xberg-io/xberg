//! Conservative replay of direct, text-bearing leaf Forms. The first draw supplies the glyph
//! geometry. A later draw may advance that geometry's paint order only under the same entry state.

use super::operators::{Walked, walk_operator};
use super::*;
use crate::content::walk::{ContentVisitor, ContentWalk, UnmatchedRestore};

const MAX_BYTES: usize = 16 * 1024;
const MAX_OPERATORS: usize = 256;
const MAX_SHOWS: usize = 32;
const MAX_FRAGMENTS: usize = 256;
const MAX_SAVES: usize = 16;

/// The certificate checks the admitted operator grammar without interpreting
/// graphics state. The walk owns only the save/restore depth.
struct CertificateVisitor<F>(F);

impl<F: FnMut(usize, Operator) -> bool> ContentVisitor for CertificateVisitor<F> {
    type State = ();
    const UNMATCHED_RESTORE: UnmatchedRestore = UnmatchedRestore::Stop;

    fn operator(&mut self, _: &mut (), depth: usize, op: Operator) -> bool {
        // Depth includes the save just applied. Reject the first excess
        // save before the grammar can accept it.
        depth <= MAX_SAVES && (self.0)(depth, op)
    }
}

/// Only the state that can vary for the admitted, explicitly positioned leaf grammar is retained.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ReplayEntry {
    ctm: Matrix,
    hold: u32,
    page_group: u32,
    mcid: Option<u32>,
}

#[derive(Clone, Debug)]
pub(super) struct MixedFormReplay {
    entry: ReplayEntry,
    /// Operator ordinal and all surviving fragments of its original show.
    shows: Vec<(usize, Vec<usize>)>,
}

struct SourceFragment {
    start: usize,
    end: usize,
    sequence: usize,
    draw_order: usize,
}

/// A show may have disjoint source ranges after Form BBox clipping, but every
/// surviving range must come from the same original draw and occur only once.
fn ordered_fragments(mut pieces: Vec<SourceFragment>) -> Option<(usize, Vec<usize>)> {
    pieces.sort_unstable_by_key(|piece| piece.start);
    let order = pieces.first()?.draw_order;
    let mut end = 0;
    let mut sequences = Vec::with_capacity(pieces.len());
    for SourceFragment {
        start,
        end: next_end,
        sequence,
        draw_order,
    } in pieces
    {
        if start < end || start >= next_end || draw_order != order || sequences.contains(&sequence) {
            return None;
        }
        end = next_end;
        sequences.push(sequence);
    }
    Some((order, sequences))
}

impl<'doc> TextExtractor<'doc> {
    /// Reject inherited state we cannot prove equivalent. The grammar supplies the font and
    /// text matrix explicitly, and excludes nested Forms, state dictionaries and marked content.
    pub(super) fn mixed_replay_entry(&self) -> Option<ReplayEntry> {
        let state = self.state_stack.current();
        (self.xobject_depth == 0
            && self.judges_placed_text()
            && !self.placed_pdf_keep
            && !self.inside_artifact
            && !self.inside_excluded_layer
            && !self.inside_excluded_ink
            && !self.has_emission_filter()
            && self.tj_span_buffer.is_none()
            && self
                .marked_content_stack
                .iter()
                .all(|scope| scope.actual_text.is_none())
            // The implicit Form frame and every certified q must fit in both
            // independent stacks. Overflow saves do not isolate nested state.
            && self.state_stack.has_save_capacity(1 + MAX_SAVES)
            && self.placed_paint.plain_replay_entry(1 + MAX_SAVES)
            && state.char_space == 0.0
            && state.word_space == 0.0
            && state.horizontal_scaling == 100.0
            && state.text_rise == 0.0
            && state.render_mode == 0
            && state.text_wmode == 0
            && state.fill_alpha == 1.0
            && state.stroke_alpha == 1.0
            && state.blend_mode == "Normal"
            && state.smask.is_none()
            && !state.fill_overprint
            && !state.stroke_overprint
            && state.fill_pattern_name.is_none()
            && state.fill_spot_inks.is_empty()
            && state.fill_color_space == "DeviceGray"
            && state.fill_color_rgb == (0.0, 0.0, 0.0)
            && [
                state.ctm.a,
                state.ctm.b,
                state.ctm.c,
                state.ctm.d,
                state.ctm.e,
                state.ctm.f,
            ]
            .iter()
            .all(|v| v.is_finite()))
        .then_some(ReplayEntry {
            ctm: state.ctm,
            hold: self.placed_hold,
            page_group: self.placed_page_group,
            mcid: self.current_mcid,
        })
    }

    /// Certify a complete simple stream and map every show to its directly sourced
    /// first-draw fragments. Only the Form BBox clip can create source subranges.
    pub(super) fn certify_mixed_form(
        &self,
        entry: ReplayEntry,
        form: ObjectRef,
        bytes: &[u8],
        spans_before: usize,
        limits: &crate::limits::ResourceLimits,
    ) -> Option<MixedFormReplay> {
        if bytes.len() > MAX_BYTES || self.spans.len().checked_sub(spans_before)? > MAX_FRAGMENTS {
            return None;
        }
        let doc = self.document?;
        let resources = self.resources.as_deref()?.as_dict()?;
        let fonts = doc.resolve_borrowed(resources.get("Font")?).ok()?;
        let fonts = fonts.as_dict()?;
        let mut operators = 0;
        let mut phase = 0_u8;
        let mut shows = Vec::new();
        let mut painted = false;
        let (complete, balanced) = {
            let mut walk = ContentWalk::new(());
            let mut visitor = CertificateVisitor(|_: usize, op: Operator| {
                let ordinal = operators;
                operators += 1;
                match (phase, op) {
                    // Unmatched restores stop the walk before the visitor.
                    (0, Operator::SaveState | Operator::RestoreState) => {}
                    (0, Operator::Cm { .. } | Operator::SetFillGray { .. } | Operator::SetFillRgb { .. }) => {}
                    (0, Operator::Rectangle { .. }) => phase = 5,
                    (5, Operator::Fill | Operator::FillEvenOdd) => {
                        phase = 0;
                        painted = true;
                    }
                    (0, Operator::BeginText) => phase = 1,
                    (1, Operator::Tf { ref font, .. })
                        if self.fonts.contains_key(font)
                            && fonts.get(font).is_some_and(|font| {
                                doc.resolve_borrowed(font)
                                    .ok()
                                    .is_some_and(|font| font.as_dict().is_some())
                            }) =>
                    {
                        phase = 2
                    }
                    (2, Operator::Tm { .. } | Operator::Td { .. }) => phase = 3,
                    (3, Operator::Tj { ref text }) if !text.is_empty() && shows.len() < MAX_SHOWS => {
                        shows.push((ordinal, text.clone()));
                        phase = 4;
                    }
                    (4, Operator::EndText) => phase = 0,
                    _ => return false,
                }
                true
            });
            let complete = crate::content::parser::visit_strict_content_stream(bytes, MAX_OPERATORS, limits, |op| {
                walk.step(&mut visitor, op)
            });
            (complete, walk.balanced())
        };
        if !matches!(complete, Ok(true)) || phase != 0 || !balanced || !painted || shows.is_empty() {
            return None;
        }
        let spans = &self.spans[spans_before..];
        let mut fragments: Vec<Vec<SourceFragment>> = (0..shows.len()).map(|_| Vec::new()).collect();
        for span in spans {
            let paint = self.placed_paint.span_paint(span.sequence)?;
            let source = paint.source?;
            if source.form != form || source.len == 0 {
                return None;
            }
            let index = shows.iter().position(|(operator, _)| *operator == source.operator)?;
            let end = source.start.checked_add(source.len)?;
            if shows[index].1.get(source.start..end)? != span.text.as_bytes() {
                return None;
            }
            fragments[index].push(SourceFragment {
                start: source.start,
                end,
                sequence: span.sequence,
                draw_order: paint.draw_order,
            });
        }
        let mut mapped = Vec::with_capacity(shows.len());
        let mut previous_order = None;
        for ((operator, _), pieces) in shows.into_iter().zip(fragments) {
            let (order, sequences) = ordered_fragments(pieces)?;
            if previous_order.is_some_and(|previous| order <= previous) {
                return None;
            }
            previous_order = Some(order);
            mapped.push((operator, sequences));
        }
        Some(MixedFormReplay { entry, shows: mapped })
    }

    pub(super) fn matches_mixed_entry(&self, replay: &MixedFormReplay) -> bool {
        self.mixed_replay_entry() == Some(replay.entry)
    }

    /// Walk paints under the current graphics state, reserving an order at each proven show.
    /// No provisional text enters the ordinary hold verdict. Failed walks publish nothing.
    pub(super) fn replay_mixed_form(
        &mut self,
        bytes: &[u8],
        replay: &MixedFormReplay,
        limits: &crate::limits::ResourceLimits,
    ) -> Result<bool> {
        // A replay cannot publish a subset if any original fragment is no longer tracked.
        if replay
            .shows
            .iter()
            .flat_map(|(_, sequences)| sequences)
            .any(|&sequence| {
                self.placed_paint
                    .span_paint(sequence)
                    .and_then(|paint| paint.source)
                    .is_none()
            })
        {
            return Ok(false);
        }
        let start = self.span_sequence_counter;
        let fragment_count = replay.shows.iter().map(|(_, sequences)| sequences.len()).sum();
        let mut orders = Vec::with_capacity(fragment_count);
        let mut ordinal = 0;
        let mut execution = Ok(());
        self.placed_paint.begin_cover_replay();
        let complete = {
            let mut walk = ContentWalk::new(Walked(self));
            crate::content::parser::visit_strict_content_stream(bytes, MAX_OPERATORS, limits, |op| {
                let current = ordinal;
                ordinal += 1;
                match op {
                    Operator::BeginText
                    | Operator::Tf { .. }
                    | Operator::Tm { .. }
                    | Operator::Td { .. }
                    | Operator::EndText => true,
                    Operator::Tj { .. } => {
                        let Some((_, sequences)) = replay.shows.iter().find(|(index, _)| *index == current) else {
                            return false;
                        };
                        let order = walk.state.0.span_sequence_counter;
                        walk.state.0.span_sequence_counter += 1;
                        orders.extend(sequences.iter().map(|&sequence| (sequence, order)));
                        true
                    }
                    op @ (Operator::SaveState
                    | Operator::RestoreState
                    | Operator::Cm { .. }
                    | Operator::SetFillGray { .. }
                    | Operator::SetFillRgb { .. }
                    | Operator::Rectangle { .. }
                    | Operator::Fill
                    | Operator::FillEvenOdd) => {
                        execution = walk_operator(&mut walk, op, None);
                        execution.is_ok()
                    }
                    _ => false,
                }
            })
        };
        let success = matches!(&complete, Ok(true)) && execution.is_ok() && orders.len() == fragment_count;
        self.placed_paint.finish_cover_replay(success);
        if success {
            self.placed_paint.advance_replayed_spans(&orders);
        } else {
            self.span_sequence_counter = start;
        }
        execution?;
        complete?;
        Ok(success)
    }
}

#[cfg(test)]
mod tests {
    use super::{CertificateVisitor, ContentWalk, MAX_SAVES, Operator, SourceFragment, ordered_fragments};

    #[test]
    fn certificate_walk_rejects_unmatched_and_excess_saves() {
        let mut visitor = CertificateVisitor(|_: usize, _: Operator| true);
        let mut walk = ContentWalk::new(());
        assert!(!walk.step(&mut visitor, Operator::RestoreState));
        for _ in 0..MAX_SAVES {
            assert!(walk.step(&mut visitor, Operator::SaveState));
        }
        for _ in 0..MAX_SAVES {
            assert!(walk.step(&mut visitor, Operator::RestoreState));
        }
        assert!(walk.balanced());
        for _ in 0..MAX_SAVES {
            assert!(walk.step(&mut visitor, Operator::SaveState));
        }
        assert!(!walk.step(&mut visitor, Operator::SaveState));
    }

    #[test]
    fn fragment_ranges_require_one_original_draw() {
        let piece = |start, end, sequence, draw_order| SourceFragment {
            start,
            end,
            sequence,
            draw_order,
        };
        assert_eq!(
            ordered_fragments(vec![piece(3, 4, 12, 8), piece(0, 1, 10, 8)]),
            Some((8, vec![10, 12]))
        );
        assert_eq!(ordered_fragments(vec![]), None);
        assert_eq!(ordered_fragments(vec![piece(0, 2, 10, 8), piece(1, 3, 12, 8)]), None);
        assert_eq!(ordered_fragments(vec![piece(0, 1, 10, 8), piece(3, 4, 12, 9)]), None);
        assert_eq!(ordered_fragments(vec![piece(2, 2, 10, 8)]), None);
        assert_eq!(ordered_fragments(vec![piece(0, 1, 10, 8), piece(3, 4, 10, 8)]), None);
    }
}
