//! Per-page counts the gate decides from: the page's spans, its raster image
//! boxes and its vector paths, each read once per page.

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::document::ReadingOrder;
use xberg_native_pdf::elements::PathContent;
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;

use super::damage::{TextDamage, is_mathpi_glyph, is_space, text_damage};
use super::{SCAN_MIN_IMAGE_COVERAGE, TABLE_COLUMN_MIN_ROWS, TEXT_LAYER_MIN_CHARS};
use crate::pdf::rules::{GRID_EDGE_ALIGN_TOLERANCE_PTS, count_thin_horizontal_paths};

/// Font-name fragments of maths fonts (lowercased, subset prefix removed).
/// `symbol` is kept apart: word processors set bullets in Symbol.
const MATH_FONT_FRAGMENTS: &[&str] = &[
    "cmmi",
    "cmsy",
    "cmex",
    "cmbsy",
    "msam",
    "msbm",
    "eufm",
    "eusm",
    "rsfs",
    "wasy",
    "stmary",
    "mathpi",
    "mtextra",
    "mt extra",
    "mt-extra",
    "cambria math",
    "cambriamath",
    "stix",
    "euclid",
    "mtmi",
    "mtsy",
    "mtex",
    "txmi",
    "txsy",
    "txex",
    "pxmi",
    "pxsy",
    "pxex",
    "rtxmi",
    "lmmi",
    "lmsy",
    "lmex",
    "xits",
    "asana",
    "math",
];

/// Minimum width of an empty vertical band read as a column gutter, in points.
const COLUMN_GUTTER_MIN_WIDTH_PTS: f32 = 12.0;

/// A span this many times taller than its font size is not a run of text on
/// one line. Rotation and writing mode are what mark a run off the lines; this
/// is a backstop for a box that is tall anyway.
const TALL_SPAN_FONT_RATIO: f32 = 2.5;

/// A single path covering at least this fraction of the page is a background
/// fill or a page frame, which says nothing about what is on the page.
const PAGE_BACKGROUND_MIN_COVERAGE: f32 = 0.9;

/// A gap between two spans of a line at least this many font sizes wide reads
/// as a space; a narrower one is an accent drawn over its letter.
const WORD_GAP_EMS: f32 = 0.1;

/// A script's neighbour is at least this many times its font size.
const SCRIPT_BASE_FONT_RATIO: f32 = 1.18;
/// A script sits at most this many of its neighbour's font sizes from it.
const SCRIPT_MAX_GAP_EMS: f32 = 0.6;
/// A superscript's baseline sits at least this share of its neighbour's
/// height above the neighbour's; a subscript's [`SUBSCRIPT_MIN_DROP`] below.
const SUPERSCRIPT_MIN_RISE: f32 = 0.2;
const SUBSCRIPT_MIN_DROP: f32 = 0.1;

/// A display line holds at least this many maths glyphs and scripts, and
/// either they make up [`DISPLAY_LINE_MATHS_SHARE`] of its characters or the
/// line is short and centred: narrower than [`DISPLAY_LINE_MAX_WIDTH`] of its
/// column, its centre within [`DISPLAY_LINE_CENTRE_TOLERANCE`] of the column's
/// width from the column's centre.
const DISPLAY_LINE_MIN_MATHS: usize = 2;
const DISPLAY_LINE_MATHS_SHARE: f32 = 0.3;
const DISPLAY_LINE_MAX_WIDTH: f32 = 0.7;
const DISPLAY_LINE_CENTRE_TOLERANCE: f32 = 0.12;

/// An equation number ends within this share of its column's width of the
/// column's right edge.
const EQUATION_NUMBER_EDGE_SHARE: f32 = 0.12;

/// Numeric spans whose vertical centres round to the same multiple of this
/// many points share a row.
const NUMERIC_ROW_PITCH_PTS: f32 = 4.0;

/// Private-use code points Symbol and Wingdings put bullets and arrows at.
const PUA_BULLETS: &[u32] = &[
    0xF0B7, 0xF0A7, 0xF0D8, 0xF0E0, 0xF0FC, 0xF06C, 0xF06E, 0xF075, 0xF0A8, 0xF071, 0xF0B2, 0xF076, 0xF0FB, 0xF0E8,
    0xF0F0, 0xF0DE, 0xF0DF, 0xF0AE, 0xF0AF, 0xF020,
];

/// What a span's font says about its glyphs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FontClass {
    pub math: bool,
    /// Symbol: maths symbols, but also bullets.
    pub symbol: bool,
    /// Wingdings, Webdings or another dingbat font.
    pub dingbat: bool,
    /// The span holds MathPi stand-ins and spaces only, whatever its font.
    pub mathpi_span: bool,
}

impl FontClass {
    pub(super) fn of(font_name: &str) -> Self {
        let font = base_font_name(font_name);
        Self {
            math: MATH_FONT_FRAGMENTS.iter().any(|f| font.contains(f)),
            symbol: font.contains("symbol"),
            dingbat: font.contains("wingding") || font.contains("webding") || font.contains("dingbat"),
            mathpi_span: false,
        }
    }

    pub(super) fn of_span(font_name: &str, text: &str) -> Self {
        Self {
            mathpi_span: text.chars().any(is_mathpi_glyph) && text.chars().all(|c| is_space(c) || is_mathpi_glyph(c)),
            ..Self::of(font_name)
        }
    }
}

/// A private-use glyph that is a drawn mark, not lost text: a bullet code
/// point, or anything a dingbat font puts there. Not every Symbol glyph: maths
/// is set there too (`F0A3` for less-or-equal, `F0E5` for a sum).
pub(super) fn is_private_use_mark(c: char, font: FontClass) -> bool {
    let u = c as u32;
    (0xE000..=0xF8FF).contains(&u) && (PUA_BULLETS.contains(&u) || font.dingbat)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct TextGateSignals {
    /// Characters other than space.
    pub text_chars: usize,
    /// Fractions of the visible page under raster images, curved or filled paths
    /// other than page backgrounds, and text-span boxes, each summed.
    pub image_coverage: f32,
    pub vector_coverage: f32,
    pub text_coverage: f32,
    /// Fraction of the text-box area that lies on a raster image.
    pub text_on_image: f32,
    /// Curved or filled paths other than page backgrounds.
    pub vector_paths: usize,
    pub display_lines: usize,
    pub equation_numbers: usize,
    pub numeric_columns: usize,
    pub horizontal_rules: usize,
    pub damage: TextDamage,
}

fn base_font_name(name: &str) -> String {
    let name = name.split_once('+').map_or(name, |(_, rest)| rest);
    name.to_ascii_lowercase()
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_space).filter(|word| !word.is_empty())
}

fn is_math_symbol(c: char) -> bool {
    let u = c as u32;
    matches!(u,
        0x0391..=0x03A8 | 0x03AA..=0x03BB | 0x03BD..=0x03C9 | 0x03D0..=0x03F6
        | 0x2200..=0x2211 | 0x2213..=0x2218 | 0x221A..=0x22FF
        | 0x27C0..=0x27EF | 0x2980..=0x2AFF | 0x1D400..=0x1D7FF)
}

/// `(8)`, `(4.12)`, `(3a)`, or the same between MathPi stand-ins for the
/// brackets: one to three digits per part.
fn is_equation_number(token: &str) -> bool {
    let bracketed = |open: char, close: char| token.strip_prefix(open).and_then(|t| t.strip_suffix(close));
    let Some(inner) = bracketed('(', ')').or_else(|| bracketed('\u{F0}', '\u{DE}')) else {
        return false;
    };
    let inner = inner.strip_suffix(|c: char| c.is_ascii_lowercase()).unwrap_or(inner);
    !inner.is_empty()
        && inner
            .split('.')
            .all(|part| !part.is_empty() && part.len() <= 3 && part.chars().all(|c| c.is_ascii_digit()))
}

fn is_numeric_token(token: &str) -> bool {
    let t = token.trim_matches(|c: char| {
        matches!(
            c,
            '(' | ')' | '[' | ']' | ',' | ';' | ':' | '$' | '\u{20AC}' | '\u{A3}' | '%'
        )
    });
    !t.is_empty()
        && t.chars().any(|c| c.is_ascii_digit())
        && t.chars().all(|c| {
            c.is_ascii_digit()
                || matches!(
                    c,
                    '.' | ',' | '-' | '+' | '/' | '%' | ':' | '\u{B1}' | '\u{2212}' | '\u{D7}'
                )
        })
}

struct Bx {
    left: f32,
    bottom: f32,
    right: f32,
    top: f32,
    size: f32,
    /// Rotated or vertical text.
    turned: bool,
}

impl Bx {
    fn of(span: &TextSpan) -> Self {
        Self {
            left: span.bbox.x,
            bottom: span.bbox.y,
            right: span.bbox.x + span.bbox.width,
            top: span.bbox.y + span.bbox.height,
            size: span.font_size,
            turned: span.rotation_degrees != 0.0 || span.wmode != 0,
        }
    }

    fn height(&self) -> f32 {
        (self.top - self.bottom).abs().max(0.1)
    }

    fn center(&self) -> f32 {
        (self.top + self.bottom) / 2.0
    }

    fn area(&self) -> f32 {
        ((self.right - self.left) * (self.top - self.bottom)).abs()
    }

    fn of_rect(r: &Rect) -> Self {
        Self {
            left: r.x.min(r.x + r.width),
            bottom: r.y.min(r.y + r.height),
            right: r.x.max(r.x + r.width),
            top: r.y.max(r.y + r.height),
            size: 0.0,
            turned: false,
        }
    }

    /// The part of `self` inside `to`, empty when they do not meet.
    fn clipped(&self, to: &Bx) -> Self {
        let (left, bottom) = (self.left.max(to.left), self.bottom.max(to.bottom));
        Self {
            left,
            bottom,
            right: self.right.min(to.right).max(left),
            top: self.top.min(to.top).max(bottom),
            size: self.size,
            turned: self.turned,
        }
    }

    /// Whether `self` and `to` share a point; a hairline rule on the page has no area but meets it.
    fn meets(&self, to: &Bx) -> bool {
        self.left <= to.right && self.right >= to.left && self.bottom <= to.top && self.top >= to.bottom
    }

    /// Rotated, vertical or tall text (a margin stamp, a watermark, a sidebar):
    /// let into line grouping it joins the lines its box crosses, and in a
    /// gutter it hides the gutter.
    fn off_line(&self) -> bool {
        self.turned || (self.size > 0.0 && self.height() > TALL_SPAN_FONT_RATIO * self.size)
    }
}

/// Spans between two empty vertical bands of the page, grouped into lines.
struct Column {
    left: f32,
    right: f32,
    lines: Vec<Vec<usize>>,
}

/// Super- and subscripts: spans in a clearly smaller font beside a larger one
/// on the same line, shifted off its baseline.
fn script_flags(boxes: &[Bx]) -> Vec<bool> {
    boxes
        .iter()
        .enumerate()
        .map(|(i, s)| {
            s.size > 0.0
                && boxes.iter().enumerate().any(|(j, n)| {
                    if i == j || n.size < s.size * SCRIPT_BASE_FONT_RATIO {
                        return false;
                    }
                    let gap = (s.left - n.right).max(n.left - s.right);
                    if gap > n.size * SCRIPT_MAX_GAP_EMS || s.bottom > n.top || s.top < n.bottom {
                        return false;
                    }
                    let shift = s.bottom - n.bottom;
                    shift > n.height() * SUPERSCRIPT_MIN_RISE || shift < -n.height() * SUBSCRIPT_MIN_DROP
                })
        })
        .collect()
}

fn shares_line(a: &Bx, b: &Bx) -> bool {
    (a.top.min(b.top) - a.bottom.max(b.bottom)) >= 0.5 * a.height().min(b.height())
}

/// Group the spans `members` into text lines: a span joins the line above it
/// when it overlaps, by at least half the smaller height, the band of that
/// line's largest-font span so far. Not the union of the line's boxes: each
/// raised or lowered span would widen it until it reached the next line. Not
/// the line's first span either: in centre order that is often a superscript,
/// which a subscript of the same line misses.
fn text_lines(boxes: &[Bx], members: &[usize]) -> Vec<Vec<usize>> {
    let mut order = members.to_vec();
    order.sort_by(|&a, &b| boxes[b].center().total_cmp(&boxes[a].center()));
    let mut lines: Vec<(usize, Vec<usize>)> = Vec::new();
    for i in order {
        match lines.last_mut() {
            Some((anchor, line)) if shares_line(&boxes[*anchor], &boxes[i]) => {
                if boxes[i].size > boxes[*anchor].size {
                    *anchor = i;
                }
                line.push(i);
            }
            _ => lines.push((i, vec![i])),
        }
    }
    lines.into_iter().map(|(_, line)| line).collect()
}

/// The page's spans split into columns at empty vertical bands at least
/// [`COLUMN_GUTTER_MIN_WIDTH_PTS`] wide, each grouped into lines, so a line
/// never runs across a gutter. Spans off the lines are left out.
fn columns(boxes: &[Bx]) -> Vec<Column> {
    let mut by_left: Vec<usize> = (0..boxes.len()).filter(|&i| !boxes[i].off_line()).collect();
    by_left.sort_by(|&a, &b| boxes[a].left.total_cmp(&boxes[b].left));
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut covered_right = f32::NEG_INFINITY;
    for i in by_left {
        match groups.last_mut() {
            Some(group) if boxes[i].left - covered_right < COLUMN_GUTTER_MIN_WIDTH_PTS => group.push(i),
            _ => groups.push(vec![i]),
        }
        covered_right = covered_right.max(boxes[i].right);
    }
    groups
        .into_iter()
        .map(|members| Column {
            left: members.iter().map(|&i| boxes[i].left).fold(f32::INFINITY, f32::min),
            right: members
                .iter()
                .map(|&i| boxes[i].right)
                .fold(f32::NEG_INFINITY, f32::max),
            lines: text_lines(boxes, &members),
        })
        .collect()
}

/// The page as text, each character with its span's font: each line's spans
/// left to right, joined with a space only across a visible gap, so an accent
/// drawn over its letter stays attached the way plain text keeps it.
fn line_text(texts: &[&str], fonts: &[FontClass], boxes: &[Bx], lines: &[Vec<usize>]) -> Vec<(char, FontClass)> {
    let mut text = Vec::new();
    for line in lines {
        let mut members = line.clone();
        members.sort_by(|&a, &b| boxes[a].left.total_cmp(&boxes[b].left));
        if !text.is_empty() {
            text.push(('\n', FontClass::default()));
        }
        for (k, &i) in members.iter().enumerate() {
            if k > 0 {
                let prev = &boxes[members[k - 1]];
                let gap = boxes[i].left - prev.right;
                if gap >= WORD_GAP_EMS * prev.size.max(boxes[i].size).max(1.0) {
                    text.push((' ', FontClass::default()));
                }
            }
            text.extend(texts[i].chars().map(|c| (c, fonts[i])));
        }
    }
    text
}

/// Maths glyphs and characters per span, as the display-line count weighs them.
struct SpanCounts<'a> {
    math: &'a [usize],
    chars: &'a [usize],
    scripts: &'a [bool],
}

fn count_display_lines(columns: &[Column], boxes: &[Bx], counts: &SpanCounts<'_>) -> usize {
    columns
        .iter()
        .flat_map(|column| column.lines.iter().map(move |line| (column, line)))
        .filter(|(column, line)| {
            let width = (column.right - column.left).max(1.0);
            let centre = (column.left + column.right) / 2.0;
            let math: usize = line
                .iter()
                .map(|&i| counts.math[i] + usize::from(counts.scripts[i]))
                .sum();
            let total: usize = line.iter().map(|&i| counts.chars[i]).sum::<usize>().max(1);
            if math < DISPLAY_LINE_MIN_MATHS {
                return false;
            }
            let l = line.iter().map(|&i| boxes[i].left).fold(f32::INFINITY, f32::min);
            let r = line.iter().map(|&i| boxes[i].right).fold(f32::NEG_INFINITY, f32::max);
            let short_centred = (r - l) < DISPLAY_LINE_MAX_WIDTH * width
                && ((l + r) / 2.0 - centre).abs() < DISPLAY_LINE_CENTRE_TOLERANCE * width;
            math as f32 >= DISPLAY_LINE_MATHS_SHARE * total as f32 || short_centred
        })
        .count()
}

/// Equation numbers like `(8)` at the right edge of their column, with other
/// text on the line to their left.
fn count_equation_numbers(texts: &[&str], boxes: &[Bx], columns: &[Column]) -> usize {
    columns
        .iter()
        .flat_map(|column| column.lines.iter().flatten().map(move |&i| (column, i)))
        .filter(|&(column, i)| {
            let (text, b) = (texts[i], &boxes[i]);
            let Some(last) = words(text).last() else {
                return false;
            };
            let width = (column.right - column.left).max(1.0);
            if !is_equation_number(last) || b.right < column.right - width * EQUATION_NUMBER_EDGE_SHARE {
                return false;
            }
            // A lone `(3)` in the margin is a list marker. The text to its left
            // may be in any column: a number set apart from its equation can
            // form a column of its own. ~keep
            text.trim_end_matches(is_space).len() > last.len()
                || boxes
                    .iter()
                    .any(|o| !o.off_line() && o.right < b.left && o.top > b.bottom && o.bottom < b.top)
        })
        .count()
}

/// Distinct right edges of whole-numeric spans recurring on
/// [`TABLE_COLUMN_MIN_ROWS`] rows.
fn count_numeric_columns(texts: &[&str], boxes: &[Bx]) -> usize {
    let mut edges: Vec<(f32, i64)> = texts
        .iter()
        .zip(boxes)
        .filter(|(text, _)| words(text).next().is_some() && words(text).all(is_numeric_token))
        .map(|(_, b)| (b.right, (b.center() / NUMERIC_ROW_PITCH_PTS).round() as i64))
        .collect();
    edges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut columns = 0;
    let mut start = 0;
    for index in 1..=edges.len() {
        if index == edges.len() || edges[index].0 - edges[start].0 > GRID_EDGE_ALIGN_TOLERANCE_PTS {
            let mut rows: Vec<i64> = edges[start..index].iter().map(|e| e.1).collect();
            rows.sort_unstable();
            rows.dedup();
            if rows.len() >= TABLE_COLUMN_MIN_ROWS {
                columns += 1;
            }
            start = index;
        }
    }
    columns
}

/// Counts characters into `s`; returns each span's maths glyph and character counts.
fn count_glyphs(texts: &[&str], fonts: &[FontClass], s: &mut TextGateSignals) -> (Vec<usize>, Vec<usize>) {
    let mut span_math = vec![0usize; texts.len()];
    let mut span_chars = vec![0usize; texts.len()];
    for (index, text) in texts.iter().enumerate() {
        let font = fonts[index];
        for c in text.chars().filter(|&c| !is_space(c)) {
            s.text_chars += 1;
            span_chars[index] += 1;
            let bullet =
                PUA_BULLETS.contains(&(c as u32)) || matches!(c, '\u{2022}' | '\u{B7}' | '\u{2013}' | '-' | '\u{2219}');
            if ((font.math || font.symbol) && !bullet) || is_math_symbol(c) {
                span_math[index] += 1;
            }
        }
    }
    (span_math, span_chars)
}

/// Area of `b` under the union of `images`, so a span across tiles counts
/// whole and overlapping images count once.
fn area_on_images(b: &Bx, images: &[Bx]) -> f32 {
    let parts: Vec<Bx> = images
        .iter()
        .map(|i| i.clipped(b))
        .filter(|part| part.area() > 0.0)
        .collect();
    if parts.len() < 2 {
        return parts.first().map_or(0.0, Bx::area);
    }
    let mut xs: Vec<f32> = parts.iter().flat_map(|p| [p.left, p.right]).collect();
    xs.sort_by(f32::total_cmp);
    xs.dedup();
    xs.windows(2)
        .map(|x| {
            let mut ys: Vec<(f32, f32)> = parts
                .iter()
                .filter(|p| p.left <= x[0] && p.right >= x[1])
                .map(|p| (p.bottom, p.top))
                .collect();
            ys.sort_by(|a, b| a.0.total_cmp(&b.0));
            let (mut covered, mut reach) = (0.0, f32::NEG_INFINITY);
            for (bottom, top) in ys {
                covered += (top - bottom.max(reach)).max(0.0);
                reach = reach.max(top);
            }
            covered * (x[1] - x[0])
        })
        .sum()
}

fn share_on_images(boxes: &[Bx], images: &[Bx]) -> f32 {
    let total: f32 = boxes.iter().map(Bx::area).sum();
    if total <= 0.0 {
        return 0.0;
    }
    let on: f32 = boxes.iter().map(|b| area_on_images(b, images)).sum();
    (on / total).clamp(0.0, 1.0)
}

/// A page box `(x0, y0, x1, y1)`, or `None` when it is empty.
fn page_box((x0, y0, x1, y1): (f32, f32, f32, f32)) -> Option<Bx> {
    let page = Bx {
        left: x0.min(x1),
        bottom: y0.min(y1),
        right: x0.max(x1),
        top: y0.max(y1),
        size: 0.0,
        turned: false,
    };
    (page.area() > f32::EPSILON).then_some(page)
}

/// Painted images inside `page`. An image's `/Mask` or `/SMask` comes back as a
/// handle of its own with the image's placement; it paints nothing by itself.
fn image_boxes(doc: &PdfDocument, page_index: usize, page: &Bx) -> Option<Vec<Bx>> {
    let handles = doc.page_image_handles(page_index).ok()?;
    Some(
        handles
            .iter()
            .filter(|handle| handle.is_inline || handle.painted_object_reference().is_some())
            .map(|handle| Bx::of_rect(&handle.bbox).clipped(page))
            .collect(),
    )
}

fn measure_images(images: &[Bx], boxes: &[Bx], page_area: f32, s: &mut TextGateSignals) {
    let raster: f32 = images.iter().map(Bx::area).sum();
    s.image_coverage = (raster / page_area).clamp(0.0, 1.0);
    let text_area: f32 = boxes.iter().map(Bx::area).sum();
    s.text_coverage = (text_area / page_area).clamp(0.0, 1.0);
    s.text_on_image = share_on_images(boxes, images);
}

/// Areas inside `page` of the curved or filled paths, leaving out shapes off
/// the page, page backgrounds and frames.
fn drawn_areas<'a>(paths: &'a [PathContent], page: &'a Bx) -> impl Iterator<Item = f32> + 'a {
    let page_area = page.area();
    paths
        .iter()
        .filter(|path| !path.is_straight_line())
        .map(|path| Bx::of_rect(&path.bbox).clipped(page).area())
        .filter(move |&area| area > 0.0 && area / page_area < PAGE_BACKGROUND_MIN_COVERAGE)
}

fn page_paths(doc: &PdfDocument, page_index: usize) -> Option<Vec<PathContent>> {
    crate::pdf::native::guard_native_panic(
        || doc.extract_paths(page_index).map_err(|error| error.to_string()),
        |message| message,
    )
    .ok()
}

fn measure_paths(paths: &[PathContent], page: &Bx, s: &mut TextGateSignals) {
    s.vector_paths = drawn_areas(paths, page).count();
    s.vector_coverage = (drawn_areas(paths, page).sum::<f32>() / page.area()).min(1.0);
    if s.text_chars >= TEXT_LAYER_MIN_CHARS {
        s.horizontal_rules =
            count_thin_horizontal_paths(paths.iter().filter(|path| Bx::of_rect(&path.bbox).meets(page)));
    }
}

fn text_spans(doc: &PdfDocument, page_index: usize) -> Option<Vec<TextSpan>> {
    let page_text = crate::pdf::native::guard_native_panic(
        || {
            doc.extract_page_spans_with_options(page_index, ReadingOrder::ColumnAware)
                .map_err(|error| error.to_string())
        },
        |message| message,
    )
    .ok()?;
    Some(
        page_text
            .spans
            .into_iter()
            .filter(|span| !span.text.chars().all(is_space))
            .collect(),
    )
}

/// The text-layer counts of a page with a usable text layer.
fn count_text_structure(
    texts: &[&str],
    boxes: &[Bx],
    columns: &[Column],
    counts: &SpanCounts<'_>,
    s: &mut TextGateSignals,
) {
    s.display_lines = count_display_lines(columns, boxes, counts);
    s.numeric_columns = count_numeric_columns(texts, boxes);
}

/// One page's signals, or `None` when any of them cannot be gathered.
pub(super) fn page_signals(doc: &PdfDocument, page_index: usize) -> Option<TextGateSignals> {
    let spans = text_spans(doc, page_index)?;
    let page = page_box(doc.get_page_visible_box(page_index).ok()?)?;
    signals_from(
        &spans,
        &page,
        || image_boxes(doc, page_index, &page),
        || page_paths(doc, page_index),
    )
}

/// [`page_signals`] over spans already read, reading images and paths only
/// when the page needs them.
fn signals_from(
    spans: &[TextSpan],
    page: &Bx,
    images: impl FnOnce() -> Option<Vec<Bx>>,
    paths: impl FnOnce() -> Option<Vec<PathContent>>,
) -> Option<TextGateSignals> {
    let boxes: Vec<Bx> = spans.iter().map(Bx::of).collect();
    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    let fonts: Vec<FontClass> = spans
        .iter()
        .map(|span| FontClass::of_span(&span.font_name, &span.text))
        .collect();
    let columns = columns(&boxes);
    let reading_lines: Vec<Vec<usize>> = columns
        .iter()
        .flat_map(|column| column.lines.iter().cloned())
        .chain((0..boxes.len()).filter(|&i| boxes[i].off_line()).map(|i| vec![i]))
        .collect();
    let mut s = TextGateSignals {
        damage: text_damage(&line_text(&texts, &fonts, &boxes, &reading_lines)),
        ..TextGateSignals::default()
    };
    let (math, chars) = count_glyphs(&texts, &fonts, &mut s);
    measure_images(&images()?, &boxes, page.area(), &mut s);
    if s.text_chars < TEXT_LAYER_MIN_CHARS && s.image_coverage >= SCAN_MIN_IMAGE_COVERAGE {
        // A scan needs no path parse. ~keep
        return Some(s);
    }
    // Two short equations with their numbers can be fewer characters than a text layer. ~keep
    s.equation_numbers = count_equation_numbers(&texts, &boxes, &columns);
    if s.text_chars >= TEXT_LAYER_MIN_CHARS {
        let scripts = script_flags(&boxes);
        let counts = SpanCounts {
            math: &math,
            chars: &chars,
            scripts: &scripts,
        };
        count_text_structure(&texts, &boxes, &columns, &counts, &mut s);
    }
    measure_paths(&paths()?, page, &mut s);
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use xberg_native_pdf::elements::PathOperation;
    use xberg_native_pdf::layout::Color;

    fn sized(left: f32, right: f32, bottom: f32, top: f32, size: f32) -> Bx {
        Bx {
            left,
            bottom,
            right,
            top,
            size,
            turned: false,
        }
    }

    fn bx(left: f32, right: f32, bottom: f32) -> Bx {
        sized(left, right, bottom, bottom + 10.0, 10.0)
    }

    fn sorted_lines(columns: &[Column]) -> Vec<Vec<usize>> {
        columns
            .iter()
            .flat_map(|column| column.lines.iter().cloned())
            .map(|mut line| {
                line.sort_unstable();
                line
            })
            .collect()
    }

    #[test]
    fn equation_numbers_are_short_bracketed_numbers() {
        assert!(is_equation_number("(8)"));
        assert!(is_equation_number("(4.12)"));
        assert!(is_equation_number("(3a)"));
        assert!(is_equation_number("\u{F0}4.12\u{DE}"));
        assert!(!is_equation_number("(2019)"));
        assert!(!is_equation_number("(a)"));
        assert!(!is_equation_number("8"));
        assert!(!is_equation_number("(3\u{DE}"));
        assert!(!is_equation_number("\u{F0}3)"));
    }

    #[test]
    fn line_text_joins_touching_spans_and_spaces_gaps() {
        let texts = ["\u{2D9}", "x", "= v", "next line"];
        let boxes = [
            bx(1.0, 4.0, 100.0),
            bx(0.0, 5.0, 100.0),
            bx(9.0, 30.0, 100.0),
            bx(0.0, 50.0, 80.0),
        ];
        let fonts = [FontClass::default(); 4];
        let lines = text_lines(&boxes, &[0, 1, 2, 3]);
        let text: String = line_text(&texts, &fonts, &boxes, &lines)
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        assert_eq!(text, "x\u{2D9} = v\nnext line");
    }

    #[test]
    fn text_lines_compare_with_the_anchor_not_the_grown_band() {
        // A line, a lowered span on it, and a raised span of the line below
        // that touches only the lowered one.
        let boxes = [
            bx(0.0, 50.0, 100.0),
            sized(50.0, 60.0, 96.0, 104.0, 10.0),
            sized(60.0, 70.0, 92.0, 100.0, 10.0),
        ];
        assert_eq!(text_lines(&boxes, &[0, 1, 2]), vec![vec![0, 1], vec![2]]);
    }

    #[test]
    fn text_lines_anchor_on_the_largest_font_so_far() {
        // A superscript, its base and a subscript of one line: the superscript
        // comes first in centre order, and the subscript does not touch it.
        let boxes = [
            sized(20.0, 24.0, 105.0, 112.0, 7.0),
            bx(0.0, 20.0, 100.0),
            sized(24.0, 28.0, 97.0, 104.0, 7.0),
        ];
        assert_eq!(text_lines(&boxes, &[0, 1, 2]), vec![vec![0, 1, 2]]);
    }

    #[test]
    fn columns_leave_out_rotated_and_tall_spans() {
        let lines = || (0..3).map(|k| bx(0.0, 200.0, 100.0 - 14.0 * k as f32));
        // A rotated margin stamp, boxed as if unrotated, on the first line's band.
        let mut rotated: Vec<Bx> = lines().collect();
        rotated.push(Bx {
            turned: true,
            ..bx(150.0, 260.0, 100.0)
        });
        assert_eq!(sorted_lines(&columns(&rotated)), vec![vec![0], vec![1], vec![2]]);
        // A sidebar beside the text, reaching above it.
        let mut tall: Vec<Bx> = lines().collect();
        tall.push(sized(205.0, 215.0, 70.0, 160.0, 10.0));
        assert_eq!(sorted_lines(&columns(&tall)), vec![vec![0], vec![1], vec![2]]);
    }

    #[test]
    fn columns_split_at_a_gutter() {
        let boxes = [
            bx(72.0, 290.0, 100.0),
            bx(322.0, 540.0, 100.0),
            bx(72.0, 290.0, 86.0),
            bx(322.0, 540.0, 86.0),
        ];
        let columns = columns(&boxes);
        assert_eq!(sorted_lines(&columns), vec![vec![0], vec![2], vec![1], vec![3]]);
        assert_eq!(
            columns.iter().map(|c| (c.left, c.right)).collect::<Vec<_>>(),
            vec![(72.0, 290.0), (322.0, 540.0)]
        );
        let narrow = [bx(72.0, 290.0, 100.0), bx(301.0, 540.0, 100.0)];
        assert_eq!(super::columns(&narrow).len(), 1);
    }

    #[test]
    fn display_lines_are_centred_in_their_own_column() {
        // Left column: prose, a short maths line centred in the column (not
        // on the page), prose. Right column: prose beside each.
        let boxes = [
            bx(72.0, 290.0, 100.0),
            bx(150.0, 212.0, 86.0),
            bx(72.0, 290.0, 72.0),
            bx(322.0, 540.0, 100.0),
            bx(322.0, 540.0, 86.0),
            bx(322.0, 540.0, 72.0),
        ];
        let counts = SpanCounts {
            math: &[0, 3, 0, 0, 0, 0],
            chars: &[40, 20, 40, 40, 40, 40],
            scripts: &[false; 6],
        };
        assert_eq!(count_display_lines(&columns(&boxes), &boxes, &counts), 1);
        // A full-width line that is mostly maths is a display line too.
        let dense = SpanCounts {
            math: &[12, 0, 0, 0, 0, 0],
            ..counts
        };
        assert_eq!(count_display_lines(&columns(&boxes), &boxes, &dense), 1);
    }

    #[test]
    fn equation_numbers_count_at_the_right_edge_of_their_column() {
        // `x = y + z (1)` near the right edge of the left column of two, a
        // `(3)` ending mid-column, and a lone `(2)` list marker at the right
        // edge of the other column.
        let texts = ["x = y + z", "(1)", "prose", "prose", "(2)", "prose", "y = 2 (3)"];
        let boxes = [
            bx(120.0, 200.0, 100.0),
            bx(262.0, 282.0, 100.0),
            bx(72.0, 290.0, 86.0),
            bx(72.0, 290.0, 72.0),
            bx(520.0, 540.0, 58.0),
            bx(322.0, 540.0, 86.0),
            bx(100.0, 250.0, 44.0),
        ];
        assert_eq!(count_equation_numbers(&texts, &boxes, &columns(&boxes)), 1);
    }

    #[test]
    fn numeric_columns_need_aligned_right_edges_on_three_rows() {
        // Two right-aligned columns of figures on three rows, their edges a
        // point apart from row to row, and a third column on two rows.
        let mut texts = Vec::new();
        let mut boxes = Vec::new();
        for (row, bottom) in [100.0, 86.0, 72.0].into_iter().enumerate() {
            for (right, text) in [(200.0, "1,204"), (230.0, "(3.5)")] {
                let right = right + row as f32;
                texts.push(text);
                boxes.push(bx(right - 25.0, right, bottom));
            }
            if row < 2 {
                texts.push("$12");
                boxes.push(bx(370.0, 400.0, bottom));
            }
        }
        texts.push("Total 12");
        boxes.push(bx(420.0, 500.0, 100.0));
        assert_eq!(count_numeric_columns(&texts, &boxes), 2);
    }

    #[test]
    fn script_flags_mark_smaller_spans_raised_or_lowered_beside_a_larger_one() {
        let boxes = [
            bx(0.0, 20.0, 100.0),
            sized(20.0, 24.0, 105.0, 112.0, 7.0),
            sized(24.0, 28.0, 97.0, 104.0, 7.0),
            sized(16.0, 20.0, 100.0, 107.0, 7.0),
            sized(60.0, 64.0, 105.0, 112.0, 7.0),
        ];
        assert_eq!(script_flags(&boxes), vec![false, true, true, false, false]);
    }

    #[test]
    fn glyph_counts_leave_out_bullets_and_spaces() {
        let texts = ["\u{3B1} + \u{3B2}", "\u{2022} x \u{F0B7}", "a\u{1C}b\u{1F}c"];
        let fonts = [
            FontClass::of("Times-Roman"),
            FontClass::of("Symbol"),
            FontClass::of("Times-Roman"),
        ];
        let mut s = TextGateSignals::default();
        let (math, chars) = count_glyphs(&texts, &fonts, &mut s);
        assert_eq!(math, vec![2, 1, 0]);
        assert_eq!(chars, vec![3, 3, 3]);
        assert_eq!(s.text_chars, 9);
    }

    #[test]
    fn share_on_images_measures_text_area_on_the_images() {
        let image = sized(0.0, 600.0, 0.0, 800.0, 0.0);
        // A stamp on the image, and a caption half off it.
        let boxes = [bx(10.0, 110.0, 700.0), bx(550.0, 650.0, 50.0)];
        assert!((share_on_images(&boxes, &[image]) - 0.75).abs() < 1e-6);
        assert_eq!(share_on_images(&boxes, &[]), 0.0);
        // A stamp across three tiles lies wholly on them, and an image drawn
        // twice counts once.
        let tiles: Vec<Bx> = (0..3)
            .map(|t| sized(200.0 * t as f32, 200.0 * (t + 1) as f32, 0.0, 800.0, 0.0))
            .collect();
        let stamp = [bx(50.0, 550.0, 700.0)];
        assert!((share_on_images(&stamp, &tiles) - 1.0).abs() < 1e-6);
        let twice = [sized(0.0, 300.0, 0.0, 800.0, 0.0), sized(0.0, 300.0, 0.0, 800.0, 0.0)];
        assert!((share_on_images(&stamp, &twice) - 0.5).abs() < 1e-6);
    }

    fn filled_at(x: f32, y: f32, width: f32, height: f32) -> PathContent {
        PathContent::from_operations(vec![PathOperation::Rectangle(x, y, width, height)])
            .with_fill(Color::black())
            .with_stroke_width(0.0)
    }

    fn filled(width: f32, height: f32) -> PathContent {
        filled_at(0.0, 0.0, width, height)
    }

    #[test]
    fn drawn_paths_leave_out_page_backgrounds_and_coverage_is_clamped() {
        let page = sized(0.0, 600.0, 0.0, 800.0, 0.0);
        let mut s = TextGateSignals::default();
        measure_paths(
            &[filled(600.0, 800.0), filled(580.0, 790.0), filled(5.0, 10.0)],
            &page,
            &mut s,
        );
        assert_eq!(s.vector_paths, 1);
        assert!((s.vector_coverage - 50.0 / page.area()).abs() < 1e-9);
        let panels = vec![filled(500.0, 700.0); 3];
        measure_paths(&panels, &page, &mut s);
        assert_eq!((s.vector_paths, s.vector_coverage), (3, 1.0));
        // Only the part of a shape on the page counts, and a shape off the page not at all.
        measure_paths(&[filled_at(590.0, 0.0, 20.0, 10.0)], &page, &mut s);
        assert!((s.vector_coverage - 100.0 / page.area()).abs() < 1e-9);
        let off_page = vec![filled_at(700.0, 0.0, 5.0, 10.0); 100];
        measure_paths(&off_page, &page, &mut s);
        assert_eq!((s.vector_paths, s.vector_coverage), (0, 0.0));
        // Hairline rules count only where they meet the page.
        s.text_chars = TEXT_LAYER_MIN_CHARS;
        let mut rules = vec![filled_at(10.0, 100.0, 300.0, 0.5); 2];
        rules.extend(vec![filled_at(10.0, 900.0, 300.0, 0.5); 40]);
        measure_paths(&rules, &page, &mut s);
        assert_eq!(s.horizontal_rules, 2);
    }

    #[test]
    fn page_box_is_unavailable_when_empty() {
        assert_eq!(
            page_box((0.0, 792.0, 612.0, 0.0)).map(|page| page.area()),
            Some(612.0 * 792.0)
        );
        assert!(page_box((10.0, 10.0, 10.0, 792.0)).is_none());
    }

    /// One page of `MediaBox [0 0 1000 1000]` painting a 300 x 400 point image at (100, 100).
    fn page_with_image(crop_box: Option<[i64; 4]>, masked: bool) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let pixel = |space: &str| {
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 1,
                "Height" => 1,
                "ColorSpace" => space,
                "BitsPerComponent" => 8,
            }
        };
        let mut image = pixel("DeviceRGB");
        if masked {
            image.set(
                "SMask",
                document.add_object(Stream::new(pixel("DeviceGray"), vec![255])),
            );
        }
        let image_id = document.add_object(Stream::new(image, vec![0, 0, 0]));
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            b"q 300 0 0 400 100 100 cm /Im0 Do Q".to_vec(),
        ));
        let mut page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image_id } },
            "MediaBox" => vec![0.into(), 0.into(), 1000.into(), 1000.into()],
        };
        if let Some(crop_box) = crop_box {
            page.set("CropBox", crop_box.map(Object::from).to_vec());
        }
        let page_id = document.add_object(page);
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }),
        );
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("the page must save");
        bytes
    }

    #[test]
    fn image_coverage_counts_painted_images_on_the_visible_page() {
        let coverage = |crop_box, masked| {
            let doc = PdfDocument::from_bytes(page_with_image(crop_box, masked)).expect("the page must load");
            page_signals(&doc, 0)
                .expect("the page must give signals")
                .image_coverage
        };
        // The soft mask is not a second image.
        assert!((coverage(None, true) - 0.12).abs() < 1e-4);
        // The image fills a CropBox, and lies half outside another.
        assert!((coverage(Some([100, 100, 400, 500]), false) - 1.0).abs() < 1e-4);
        assert!((coverage(Some([250, 100, 550, 500]), false) - 0.5).abs() < 1e-4);
    }

    fn span(text: &str, x: f32, y: f32) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: xberg_native_pdf::geometry::Rect::new(x, y, 400.0, 10.0),
            font_size: 10.0,
            ..TextSpan::default()
        }
    }

    fn prose() -> Vec<TextSpan> {
        (0..5)
            .map(|line| {
                span(
                    "A plain line of prose that reads as it is.",
                    72.0,
                    700.0 - 14.0 * line as f32,
                )
            })
            .collect()
    }

    #[test]
    fn equation_numbers_count_on_a_page_too_short_for_a_text_layer() {
        let line = |text: &str, x: f32, y: f32| TextSpan {
            bbox: xberg_native_pdf::geometry::Rect::new(x, y, 50.0, 10.0),
            ..span(text, x, y)
        };
        let spans = [
            line("x = 1", 200.0, 400.0),
            line("(1)", 500.0, 400.0),
            line("y = 2", 200.0, 370.0),
            line("(2)", 500.0, 370.0),
        ];
        let page = sized(0.0, 612.0, 0.0, 792.0, 0.0);
        let s = signals_from(&spans, &page, || Some(Vec::new()), || Some(Vec::new())).expect("signals");
        assert!(s.text_chars < TEXT_LAYER_MIN_CHARS);
        assert_eq!(s.equation_numbers, 2);
    }

    #[test]
    fn any_signal_that_cannot_be_read_makes_the_page_unavailable() {
        let page = &sized(0.0, 612.0, 0.0, 792.0, 0.0);
        let no_images = || None::<Vec<Bx>>;
        let no_paths = || None::<Vec<PathContent>>;
        assert!(signals_from(&prose(), page, || Some(Vec::new()), || Some(Vec::new())).is_some());
        assert!(signals_from(&prose(), page, no_images, || Some(Vec::new())).is_none());
        assert!(signals_from(&prose(), page, || Some(Vec::new()), no_paths).is_none());
        // A page with no text layer needs its paths to tell outlined text from a blank page,
        // but a scan does not read them.
        assert!(signals_from(&[], page, || Some(Vec::new()), no_paths).is_none());
        assert!(signals_from(&[], page, no_images, || Some(Vec::new())).is_none());
        let full_page = || Some(vec![sized(0.0, 612.0, 0.0, 792.0, 0.0)]);
        assert!(signals_from(&[], page, full_page, no_paths).is_some());
    }

    #[test]
    fn private_use_marks_are_bullets_or_dingbat_glyphs() {
        let plain = FontClass::of("ABCDEF+Calibri");
        assert!(is_private_use_mark('\u{F0B7}', plain));
        assert!(!is_private_use_mark('\u{E000}', plain));
        assert!(is_private_use_mark('\u{F0B7}', FontClass::of("Symbol")));
        assert!(!is_private_use_mark('\u{F0A3}', FontClass::of("Symbol")));
        assert!(is_private_use_mark('\u{F06E}', FontClass::of("Wingdings-Regular")));
        assert!(!is_private_use_mark('\u{2022}', FontClass::of("Symbol")));
    }

    #[test]
    fn font_class_reads_the_name_without_its_subset_prefix() {
        assert!(FontClass::of("ABCDEF+CMMI10").math);
        assert!(!FontClass::of("ABCDEF+Times-Roman").math);
        assert!(FontClass::of("SymbolMT").symbol);
        assert!(FontClass::of_span("Times-Roman", "\u{BF} ").mathpi_span);
        assert!(!FontClass::of_span("Times-Roman", "\u{BF}Qu\u{E9}").mathpi_span);
    }
}
