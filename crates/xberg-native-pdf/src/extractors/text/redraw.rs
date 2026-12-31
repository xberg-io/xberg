//! Words drawn twice a fraction of a point apart (faux bold): the draws of one run, judged at flush, and
//! spans whose second draw also holds a space that the first did not.

use super::{TextExtractor, TjBuffer};
use crate::layout::TextSpan;
use ahash::AHashMap;
use std::ops::Range;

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

/// The glyphs of a run that go, and the spaces of a dropped draw that move instead.
struct Redrawn {
    gone: Vec<bool>,
    /// The space to print before the glyph at each index.
    before: Vec<Option<usize>>,
    /// The space to print after the glyph at each index.
    after: Vec<Option<usize>>,
}

impl Redrawn {
    fn new(glyphs: usize) -> Self {
        Self {
            gone: vec![false; glyphs],
            before: vec![None; glyphs],
            after: vec![None; glyphs],
        }
    }

    /// Drops `draw`, whose glyphs other than spaces each have a `twin` in an earlier draw. A space with no
    /// twin goes to the twin of the glyph before it in the draw, or else of the glyph after it, and stays
    /// where it is when that twin went too.
    fn draw_with_glyphs(&mut self, draw: Range<usize>, chars: &[char], twin: impl Fn(usize) -> Option<usize>) {
        self.gone[draw.clone()].fill(true);
        let mut previous = None;
        let mut leading = None;
        for i in draw {
            if !chars[i].is_whitespace() {
                previous = twin(i);
                if let (Some(space), Some(anchor)) = (leading.take(), previous) {
                    if self.gone[anchor] {
                        self.gone[space] = false;
                    } else {
                        self.before[anchor].get_or_insert(space);
                    }
                }
            } else if twin(i).is_none() {
                match previous {
                    Some(anchor) if self.gone[anchor] => self.gone[i] = false,
                    Some(anchor) => {
                        self.after[anchor].get_or_insert(i);
                    }
                    None => {
                        leading.get_or_insert(i);
                    }
                }
            }
        }
    }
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
    ///
    /// Spaces need no twin in a draw whose other glyphs all have one. Such a space moves beside the twin of
    /// its neighbor in the draw, so that the words stay apart, unless a space is there already. A draw of
    /// spaces only goes when every space has a twin.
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
        let twin = |i: usize, first: usize| {
            let (place, advance) = (places[i], self.char_widths[i] * scale);
            (i.saturating_sub(MAX_TWIN_DISTANCE)..first).find(|&q| {
                chars[q] == chars[i]
                    && places[q].line == place.line
                    && TextExtractor::overlaps_as_one_glyph(advance, (places[q].pen - place.pen) * scale)
            })
        };
        let is_glyph = |i: &usize| !chars[*i].is_whitespace();
        let mut redrawn = Redrawn::new(chars.len());
        for k in 0..self.draws.len() {
            let end = self.draws.get(k + 1).map_or(chars.len(), |next| next.glyph);
            let first = self.draws[k].glyph;
            let lies_on_earlier = |i: &usize| twin(*i, first).is_some();
            if !(first..end).any(|i| is_glyph(&i)) {
                if (first..end).all(|i| lies_on_earlier(&i)) {
                    redrawn.gone[first..end].fill(true);
                }
            } else if (first..end).filter(is_glyph).all(|i| lies_on_earlier(&i)) {
                redrawn.draw_with_glyphs(first..end, &chars, |i| twin(i, first));
            }
        }
        let Redrawn { gone, before, after } = redrawn;
        if !gone.contains(&true) {
            return 0;
        }
        let kept: Vec<usize> = (0..chars.len()).filter(|&i| !gone[i]).collect();
        let mut order: Vec<usize> = Vec::with_capacity(kept.len());
        let is_space = |glyph: Option<&usize>| glyph.is_some_and(|&glyph| chars[glyph].is_whitespace());
        for (at, &i) in kept.iter().enumerate() {
            if let Some(space) = before[i].filter(|_| !is_space(order.last())) {
                order.push(space);
            }
            order.push(i);
            if let Some(space) = after[i].filter(|_| !is_space(kept.get(at + 1))) {
                order.push(space);
            }
        }
        self.keep_glyphs(&chars, &order);
        chars.len() - order.len()
    }

    /// Rebuilds the run's text, widths and inferred-space offsets from the glyphs `order` of `chars`.
    fn keep_glyphs(&mut self, chars: &[char], order: &[usize]) {
        let old_byte_offsets: Vec<usize> = self.unicode.char_indices().map(|(offset, _)| offset).collect();
        let mut new_text = String::with_capacity(self.unicode.len());
        let mut inferred = Vec::new();
        for &i in order {
            if self.inferred_space_offsets.binary_search(&old_byte_offsets[i]).is_ok() {
                inferred.push(new_text.len());
            }
            new_text.push(chars[i]);
        }
        self.unicode = new_text;
        self.inferred_space_offsets = inferred;
        self.char_widths = order.iter().map(|&i| self.char_widths[i]).collect();
    }
}

/// The most copies of one string whose positions are remembered.
const MAX_TRACKED_CORES: usize = 32;

/// The glyphs of a horizontal span without its leading and trailing whitespace.
struct Core<'a> {
    text: &'a str,
    /// Byte offset of `text` in the span's text, which is also the count of bytes of leading whitespace.
    start: usize,
    leading_chars: usize,
    leading_width: f32,
    trailing_width: f32,
    /// Mean advance of the glyphs of `text`, in points.
    advance: f32,
    /// Origin of the first glyph of `text`.
    origin: (f32, f32),
}

impl<'a> Core<'a> {
    /// `None` for a span of whitespace only, a vertical or mirrored one, and one whose widths do not match
    /// its characters.
    fn of(span: &'a TextSpan) -> Option<Self> {
        let text = span.text.trim();
        if text.is_empty() || span.wmode != 0 || span.mirrored || span.char_widths.len() != span.text.chars().count() {
            return None;
        }
        let start = span.text.len() - span.text.trim_start().len();
        let leading_chars = span.text[..start].chars().count();
        let chars = text.chars().count();
        let width = |widths: &[f32]| widths.iter().sum::<f32>();
        let leading_width = width(&span.char_widths[..leading_chars]);
        let (sin, cos) = span.rotation_degrees.to_radians().sin_cos();
        Some(Self {
            text,
            start,
            leading_chars,
            leading_width,
            trailing_width: width(&span.char_widths[leading_chars + chars..]),
            advance: width(&span.char_widths[leading_chars..leading_chars + chars]) / chars as f32,
            origin: (span.bbox.x + cos * leading_width, span.bbox.y + sin * leading_width),
        })
    }
}

type DrawnCore = ((f32, f32), f32, usize);

/// Where the kept spans drew their glyphs, by their text without edge whitespace. Each entry holds the
/// origin, the rotation and the index of the span.
#[derive(Default)]
pub(super) struct DrawnCores(AHashMap<String, Vec<DrawnCore>>);

impl DrawnCores {
    /// Remembers `span`, which is kept at `index`.
    pub(super) fn record(&mut self, span: &TextSpan, index: usize) {
        let Some(core) = Core::of(span) else {
            return;
        };
        let drawn = self.0.entry(core.text.to_string()).or_default();
        if drawn.len() == MAX_TRACKED_CORES {
            drawn.remove(0);
        }
        drawn.push((core.origin, span.rotation_degrees, index));
    }

    /// Whether `span` draws the glyphs of a kept span a second time and differs from it in edge whitespace.
    /// The kept span takes the whitespace it lacks, so that dropping `span` joins no words.
    pub(super) fn absorb(&self, span: &TextSpan, kept: &mut [TextSpan]) -> bool {
        let Some(core) = Core::of(span) else {
            return false;
        };
        let (sin, cos) = span.rotation_degrees.to_radians().sin_cos();
        let reach = TextExtractor::same_line_reach(span, span.bbox.height);
        let twin = self.0.get(core.text).and_then(|drawn| {
            drawn.iter().find(|&&(origin, rotation, _)| {
                let (dx, dy) = (core.origin.0 - origin.0, core.origin.1 - origin.1);
                TextExtractor::same_direction(span.rotation_degrees, rotation)
                    && (dy * cos - dx * sin).abs() < reach
                    && TextExtractor::overlaps_as_one_glyph(core.advance, dx * cos + dy * sin)
            })
        });
        let Some(survivor) = twin.and_then(|&(_, _, index)| kept.get_mut(index)) else {
            return false;
        };
        if span.text == core.text && survivor.text == core.text {
            return false;
        }
        take_edge_spaces(survivor, span, &core);
        true
    }
}

/// Gives `survivor` the leading and trailing whitespace that `span` has and it lacks.
fn take_edge_spaces(survivor: &mut TextSpan, span: &TextSpan, core: &Core<'_>) {
    let leading = &span.text[..core.start];
    let trailing = &span.text[core.start + core.text.len()..];
    let take_leading = !leading.is_empty() && !survivor.text.starts_with(char::is_whitespace);
    let take_trailing = !trailing.is_empty() && !survivor.text.ends_with(char::is_whitespace);
    if !take_leading && !take_trailing {
        return;
    }
    let ink = survivor.ink_x_range();
    survivor.char_x_offsets.clear();
    if take_trailing {
        let chars = survivor.text.chars().count();
        survivor.text.push_str(trailing);
        let widths = &span.char_widths[span.char_widths.len() - trailing.chars().count()..];
        survivor.char_widths.extend_from_slice(widths);
        survivor.bbox.width += core.trailing_width;
        if let Some(style) = survivor.style.as_mut() {
            style.grow(chars, widths.len());
        }
    }
    if take_leading {
        survivor.text.insert_str(0, leading);
        survivor
            .char_widths
            .splice(0..0, span.char_widths[..core.leading_chars].iter().copied());
        for offset in &mut survivor.inferred_space_offsets {
            *offset += leading.len();
        }
        let (sin, cos) = survivor.rotation_degrees.to_radians().sin_cos();
        survivor.bbox.x -= cos * core.leading_width;
        survivor.bbox.y -= sin * core.leading_width;
        survivor.bbox.width += core.leading_width;
        if let Some(style) = survivor.style.as_mut() {
            style.grow(0, core.leading_chars);
        }
    }
    survivor.set_ink_x_range(ink);
}
