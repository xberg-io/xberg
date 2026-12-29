//! Conservative replay of direct, text-bearing leaf Forms. The first draw supplies the glyph
//! geometry. A later draw may advance that geometry's paint order only under the same entry state.

use super::operators::{Walked, walk_operator};
use super::*;
use crate::content::walk::ContentWalk;

const MAX_BYTES: usize = 16 * 1024;
const MAX_OPERATORS: usize = 256;
const MAX_SHOWS: usize = 32;
const MAX_SAVES: usize = 16;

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
    /// Operator ordinal and the original, possibly clipped, span sequence.
    shows: Vec<(usize, usize)>,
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

    /// Certify a complete simple stream and a one-to-one mapping from every show to its
    /// directly sourced first-draw span. A split or missing show is deliberately ineligible.
    pub(super) fn certify_mixed_form(
        &self,
        entry: ReplayEntry,
        form: ObjectRef,
        bytes: &[u8],
        spans_before: usize,
        limits: &crate::limits::ResourceLimits,
    ) -> Option<MixedFormReplay> {
        if bytes.len() > MAX_BYTES || self.spans.len().checked_sub(spans_before)? > MAX_SHOWS {
            return None;
        }
        let doc = self.document?;
        let resources = self.resources.as_deref()?.as_dict()?;
        let fonts = doc.resolve_borrowed(resources.get("Font")?).ok()?;
        let fonts = fonts.as_dict()?;
        let mut operators = 0;
        let mut depth = 0_usize;
        let mut phase = 0_u8;
        let mut shows = Vec::new();
        let mut painted = false;
        let complete = crate::content::parser::visit_strict_content_stream(bytes, MAX_OPERATORS, limits, |op| {
            let ordinal = operators;
            operators += 1;
            match (phase, op) {
                (0, Operator::SaveState) if depth < MAX_SAVES => depth += 1,
                (0, Operator::RestoreState) if depth > 0 => depth -= 1,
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
                    shows.push(ordinal);
                    phase = 4;
                }
                (4, Operator::EndText) => phase = 0,
                _ => return false,
            }
            true
        });
        if !matches!(complete, Ok(true)) || phase != 0 || depth != 0 || !painted || shows.is_empty() {
            return None;
        }
        let spans = &self.spans[spans_before..];
        if spans.len() != shows.len() {
            return None;
        }
        let mut mapped = Vec::with_capacity(shows.len());
        for operator in shows {
            let mut matching = spans.iter().filter(|span| {
                self.placed_paint
                    .span_paint(span.sequence)
                    .and_then(|paint| paint.source)
                    .is_some_and(|source| source.form == form && source.operator == operator)
            });
            let sequence = matching.next()?.sequence;
            if matching.next().is_some() {
                return None;
            }
            mapped.push((operator, sequence));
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
        let start = self.span_sequence_counter;
        let mut orders = Vec::with_capacity(replay.shows.len());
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
                        let Some(&(_, sequence)) = replay.shows.iter().find(|(index, _)| *index == current) else {
                            return false;
                        };
                        let order = walk.state.0.span_sequence_counter;
                        walk.state.0.span_sequence_counter += 1;
                        orders.push((sequence, order));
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
        let success = matches!(&complete, Ok(true)) && execution.is_ok() && orders.len() == replay.shows.len();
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
