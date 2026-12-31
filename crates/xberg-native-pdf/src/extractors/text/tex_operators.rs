use super::{TextExtractor, TjBuffer, paints_invisible_text, preserve_unmapped_glyphs};
use crate::content::graphics_state::Matrix;
use crate::content::operators::{Operator, TextElement};
use crate::fonts::FontInfo;
use crate::structure::McidScope;
use std::collections::HashMap;
use std::sync::Arc;

const MAX_STROKE_SLOTS_PER_PAGE: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq)]
struct OperatorAnchor {
    matrix: Matrix,
    size: f32,
    horizontal_scaling: f32,
    fill: (f32, f32, f32),
    alpha: f32,
}

#[derive(Debug, Default)]
pub(super) struct TexNegation {
    pending: Option<OperatorAnchor>,
    stroke_slots: HashMap<(usize, u8), StrokeSlot>,
}

#[derive(Debug)]
struct StrokeSlot {
    // Keep the address used as the key from being reused by another font. ~keep
    _font: Arc<FontInfo>,
    is_stroke: bool,
}

impl TexNegation {
    fn slot_is_stroke(&mut self, font: &Arc<FontInfo>, code: u8) -> bool {
        let key = (Arc::as_ptr(font) as usize, code);
        if let Some(slot) = self.stroke_slots.get(&key) {
            return slot.is_stroke;
        }
        if self.stroke_slots.len() >= MAX_STROKE_SLOTS_PER_PAGE {
            return false;
        }
        let known = font.embedded_font_data.as_deref().is_some_and(|program| {
            crate::fonts::type1_encoding::explicit_glyph_name(program, code) == Some("negationslash")
        }) && font.with_char_to_unicode(u32::from(code), |mapped| mapped == Some("\u{FFFD}"));
        self.stroke_slots.insert(
            key,
            StrokeSlot {
                _font: Arc::clone(font),
                is_stroke: known,
            },
        );
        known
    }
}

impl TextExtractor<'_> {
    pub(super) fn read_tex_negation(&mut self, operator: &Operator) -> bool {
        if !self.extract_spans {
            return false;
        }
        let bytes = match operator {
            Operator::Tf { .. } => return false,
            Operator::Td { tx, ty } if *tx == 0.0 && *ty == 0.0 => return false,
            Operator::Tj { text } => Some(text.as_slice()),
            Operator::TJ { array } => match array.as_slice() {
                [TextElement::String(text)] => Some(text.as_slice()),
                _ => None,
            },
            _ => None,
        };
        let pending = self.tex_negation.pending.take();
        let Some(&[code]) = bytes else { return false };
        let Some(font) = self.cached_current_font.as_ref() else {
            return false;
        };
        let candidate_stroke = font.subtype == "Type1"
            && font.to_unicode.is_none()
            && !font.has_explicit_base_encoding
            && !font.diff_glyph_names.contains_key(&code)
            && font
                .first_char
                .and_then(|first| u32::from(code).checked_sub(first))
                .and_then(|index| font.widths.as_ref()?.get(index as usize))
                == Some(&0.0);
        if pending.is_none() && !candidate_stroke {
            return false;
        }
        let Some(anchor) = self.tex_operator_anchor() else {
            return false;
        };
        if pending == Some(anchor) && font.subtype != "Type0" && font.get_byte_to_char_table()[usize::from(code)] == '='
        {
            return true;
        }
        if candidate_stroke && self.tex_negation.slot_is_stroke(font, code) {
            self.tex_negation.pending = Some(anchor);
        }
        false
    }

    fn tex_operator_anchor(&self) -> Option<OperatorAnchor> {
        let state = self.state_stack.current();
        if preserve_unmapped_glyphs()
            || !matches!(self.current_mcid_scope(), McidScope::Page(_))
            || self.inside_excluded_layer
            || self.inside_excluded_ink
            || self.peek_current_actual_text().0.is_some()
            || state.text_wmode != 0
            || state.text_rise != 0.0
            || state.char_space != 0.0
            || state.render_mode != 0
            || !state.fill_alpha.is_finite()
            || state.fill_alpha <= 0.0
            || paints_invisible_text(state)
        {
            return None;
        }
        let matrix = state.text_matrix.multiply(&state.ctm);
        (matrix.b == 0.0
            && matrix.c == 0.0
            && matrix.a > 0.0
            && matrix.d > 0.0
            && state.font_size > 0.0
            && state.horizontal_scaling > 0.0
            && [
                matrix.a,
                matrix.d,
                matrix.e,
                matrix.f,
                state.font_size,
                state.horizontal_scaling,
            ]
            .into_iter()
            .all(f32::is_finite))
        .then_some(OperatorAnchor {
            matrix,
            size: state.font_size,
            horizontal_scaling: state.horizontal_scaling,
            fill: state.fill_color_rgb,
            alpha: state.fill_alpha,
        })
    }
}

impl TjBuffer {
    pub(super) fn finish_tex_negation(&mut self) {
        if self.unicode.ends_with('=') {
            // TeX paints the zero-advance stroke separately. Keep the equals glyph's layout. ~keep
            self.unicode.pop();
            self.unicode.push('≠');
        }
    }
}
