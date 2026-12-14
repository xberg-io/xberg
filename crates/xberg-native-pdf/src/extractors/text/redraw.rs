//! Words that a run draws twice a fraction of a point apart (faux bold), judged at flush.

use super::{TextExtractor, TjBuffer};

/// The most glyphs back from a glyph that its twin is looked for. A longer redrawn run is kept whole.
const MAX_TWIN_DISTANCE: usize = 1024;

/// How far, relative to the width it is read at (at least 1), the widths of a draw's glyphs may lie from
/// the move that the run's width made over that draw: the rounding of `f32` sums, not a glyph.
const WIDTH_TOLERANCE: f32 = 1e-4;

/// The start of one draw of a run: the glyphs shown after a continuing `Tm`.
#[derive(Debug, Clone, Copy)]
pub(super) struct DrawMark {
    /// Index of the first glyph of the draw.
    glyph: usize,
    /// Pen of the `Tm` along the run's writing axis, in the text-space units of the run's width.
    pen: f32,
    /// The width of the run the `Tm` set, which the glyphs of the draw then add to.
    width: f32,
    /// The width the run had when the `Tm` came: the end of the glyphs before it.
    reached: f32,
    /// How far the `Tm` moved the run's origin on the page, in points, along `x` and along `y`.
    shift: (f32, f32),
}

/// Where one glyph lies: its pen along the run and its line across it (from the line of the first draw), in points.
#[derive(Clone, Copy)]
struct Place {
    pen: f32,
    line: f32,
}

impl TjBuffer {
    /// Records one draw: a continuing `Tm` at `(e, f)` that sets the run's width to `advance`. Call before the
    /// `Tm` moves the run's width.
    pub(super) fn mark_draw(&mut self, e: f32, f: f32, advance: f32) {
        let m = self.start_matrix;
        if m.a * m.d == m.b * m.c {
            self.draws_ruled_out = true;
        }
        let along = (m.a * (e - m.e) + m.b * (f - m.f)) / (m.a * m.a + m.b * m.b);
        let origin = self.ctm.transform_point(e, f);
        self.draws.push(DrawMark {
            glyph: self.char_widths.len(),
            pen: along,
            width: advance,
            reached: self.accumulated_width,
            shift: (origin.x - self.user_pos_x, origin.y - self.user_pos_y),
        });
    }

    /// Where each glyph lies. The line of a draw is its shift across the line of the first draw, which is 0:
    /// the page's `x` for a run turned a quarter and its `y` for an upright one. It is not rounded: the
    /// distance between two lines is what `drop_redrawn_draws` judges, so no origin is added to them.
    fn glyph_places(&self) -> Vec<Place> {
        let vertical = (self.rotation_degrees.rem_euclid(180.0) - 90.0).abs() < 0.01;
        let mut places = Vec::with_capacity(self.char_widths.len());
        let (mut pen, mut line) = (0.0f32, 0.0f32);
        let mut next = 0;
        for (i, width) in self.char_widths.iter().enumerate() {
            while next < self.draws.len() && self.draws[next].glyph <= i {
                let mark = self.draws[next];
                pen = mark.pen;
                line = if vertical { mark.shift.0 } else { mark.shift.1 };
                next += 1;
            }
            places.push(Place { pen, line });
            pen += width;
        }
        places
    }

    /// Whether the widths of the glyphs are the moves of the run's pen. Over each draw, from the width the `Tm`
    /// set to the width the run had when the next draw came (the run's end for the last), they add up to the
    /// same. A move that has no glyph, such as the advance of a code that has no text, makes the pens that
    /// `glyph_places` builds from the glyphs wrong, and then no draw is judged.
    fn glyph_widths_follow_the_pen(&self) -> bool {
        let marks = self.draws.iter().map(|mark| (mark.glyph, mark.reached, mark.width));
        let (mut first, mut from) = (0, 0.0f32);
        marks
            .chain(std::iter::once((self.char_widths.len(), self.accumulated_width, 0.0)))
            .all(|(glyph, reached, width)| {
                let follows = glyph <= first || {
                    let glyphs: f32 = self.char_widths[first..glyph].iter().sum();
                    (from + glyphs - reached).abs() <= WIDTH_TOLERANCE * reached.abs().max(1.0)
                };
                (first, from) = (glyph, width);
                follows
            })
    }

    /// Drops every draw whose glyphs all lie on a glyph of an earlier draw (same character, closer than the
    /// character-overlap bar both along the line and across it), and returns how many glyphs went.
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
        if chars.len() != self.char_widths.len() || !self.glyph_widths_follow_the_pen() {
            return 0;
        }
        let places = self.glyph_places();
        let scale = self.user_h_scale.abs();
        // The nearest glyph first: the twin of a redrawn glyph is the glyph one draw back, so a page of redrawn
        // glyphs costs a few tests for each glyph and only a page with no twin walks the whole bound.
        let lies_on_earlier = |i: usize, first: usize| {
            let (place, advance) = (places[i], self.char_widths[i] * scale);
            (i.saturating_sub(MAX_TWIN_DISTANCE)..first).rev().any(|q| {
                chars[q] == chars[i]
                    && TextExtractor::overlaps_as_one_glyph(advance, (places[q].pen - place.pen) * scale)
                    && TextExtractor::overlaps_as_one_glyph(advance, places[q].line - place.line)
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
            let mut keep = gone.iter().map(|g| !g);
            self.unicode = chars.iter().filter(|_| keep.next().unwrap_or(true)).collect();
            let mut keep = gone.iter().map(|g| !g);
            self.char_widths.retain(|_| keep.next().unwrap_or(true));
        }
        dropped
    }
}
