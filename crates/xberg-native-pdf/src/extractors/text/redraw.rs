//! Words that a run draws twice a fraction of a point apart (faux bold), judged at flush.

use super::{TextExtractor, TjBuffer};

/// The most glyphs back from a glyph that its twin is looked for. A longer redrawn run is kept whole.
const MAX_TWIN_DISTANCE: usize = 1024;

/// The start of one draw of a run: the glyphs shown after a continuing `Tm`.
#[derive(Debug, Clone, Copy)]
pub(super) struct DrawMark {
    /// Index of the first glyph of the draw.
    glyph: usize,
    /// Pen of the `Tm` along the run, in the text-space units of the run's width.
    pen: f32,
    /// How far the `Tm` lies off the run's line, in points, along the run's text-space `y` axis.
    across: f32,
}

/// Where one glyph lies: its pen along the run and its rounded line across it.
#[derive(Clone, Copy)]
struct Place {
    pen: f32,
    line: i32,
}

impl TjBuffer {
    /// Records one draw: a continuing `Tm` at pen `pen`, at `(e, f)`. Call before the `Tm` moves the run's width.
    pub(super) fn mark_draw(&mut self, e: f32, f: f32, pen: f32) {
        let m = self.start_matrix;
        let axis = m.a.hypot(m.b);
        let ctm_scale = self.user_h_scale.abs() / axis;
        let across = if axis > 0.0 && ctm_scale.is_finite() {
            ((f - m.f) * m.a - (e - m.e) * m.b) / axis * ctm_scale
        } else {
            self.draws_ruled_out = true;
            0.0
        };
        self.draws.push(DrawMark {
            glyph: self.char_widths.len(),
            pen,
            across,
        });
    }

    /// Where each glyph lies. The line of a draw is the run's own line moved by the draw's `across`, whose
    /// direction in user space is the sign of the matrix term that carries it.
    fn glyph_places(&self) -> Vec<Place> {
        let vertical = (self.rotation_degrees.rem_euclid(180.0) - 90.0).abs() < 0.01;
        let (origin, sign) = if vertical {
            (self.user_pos_x, -self.start_matrix.b.signum())
        } else {
            (self.user_pos_y, self.start_matrix.a.signum())
        };
        let mut places = Vec::with_capacity(self.char_widths.len());
        let (mut pen, mut line) = (0.0f32, origin.round() as i32);
        let mut next = 0;
        for (i, width) in self.char_widths.iter().enumerate() {
            while next < self.draws.len() && self.draws[next].glyph <= i {
                let mark = self.draws[next];
                pen = mark.pen;
                line = (origin + sign * mark.across).round() as i32;
                next += 1;
            }
            places.push(Place { pen, line });
            pen += width;
        }
        places
    }

    /// Drops every draw whose glyphs all lie on a glyph of an earlier draw
    /// (same character, same line, closer than the character-overlap bar), and returns how many glyphs went.
    /// A draw that has one glyph of its own stays whole: a glyph-wise drop would garble narrow glyphs.
    pub(super) fn drop_redrawn_draws(&mut self) -> usize {
        if self.draws.is_empty() {
            return 0;
        }
        let chars: Vec<char> = self.unicode.chars().collect();
        let upright_or_quarter = self.rotation_degrees.rem_euclid(90.0) == 0.0;
        if self.draws_ruled_out || self.wmode != 0 || self.mirrored || !upright_or_quarter {
            return 0;
        }
        if chars.len() != self.char_widths.len() {
            return 0;
        }
        let places = self.glyph_places();
        let scale = self.user_h_scale.abs();
        let lies_on_earlier = |i: usize, first: usize| {
            let (place, advance) = (places[i], self.char_widths[i] * scale);
            (i.saturating_sub(MAX_TWIN_DISTANCE)..first).any(|q| {
                chars[q] == chars[i]
                    && places[q].line == place.line
                    && TextExtractor::overlaps_as_one_glyph(advance, (places[q].pen - place.pen) * scale)
            })
        };
        let mut gone = vec![false; chars.len()];
        for k in 0..self.draws.len() {
            let end = self.draws.get(k + 1).map_or(chars.len(), |next| next.glyph);
            let first = self.draws[k].glyph;
            if (first..end).all(|i| lies_on_earlier(i, first)) {
                gone[first..end].fill(true);
            }
        }
        let dropped = gone.iter().filter(|g| **g).count();
        if dropped > 0 {
            let old_byte_offsets: Vec<usize> = self.unicode.char_indices().map(|(offset, _)| offset).collect();
            let mut new_byte_offsets = Vec::with_capacity(chars.len());
            let mut new_text = String::with_capacity(self.unicode.len());
            for (character, dropped) in chars.iter().zip(&gone) {
                if *dropped {
                    new_byte_offsets.push(None);
                } else {
                    new_byte_offsets.push(Some(new_text.len()));
                    new_text.push(*character);
                }
            }
            self.unicode = new_text;
            self.inferred_space_offsets = self
                .inferred_space_offsets
                .iter()
                .filter_map(|&offset| {
                    let index = old_byte_offsets.binary_search(&offset).ok()?;
                    new_byte_offsets[index]
                })
                .collect();
            let mut keep = gone.iter().map(|g| !g);
            self.char_widths.retain(|_| keep.next().unwrap_or(true));
        }
        dropped
    }
}
