//! The text placed from another PDF that a page shows and that a read of the page does not give.
//!
//! A read keeps or drops a `/PlacedPDF` region as a whole. A second reader of the same bytes
//! judges each glyph of such a region by what the page shows. Its words that the first read does
//! not hold at the same place are the added text. The first read does not change.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use crate::error::Result;
use crate::extractors::TextExtractor;
use crate::geometry::Rect;
use crate::layout::TextSpan;

use super::{PdfDocument, ReadingOrder};

/// Two glyphs are at one place if their left edges differ by at most this part of the text height.
const SAME_PLACE_SHARE: f32 = 0.25;
/// Two glyphs are on one baseline if their bottom edges differ by at most this, in points.
const SAME_BASELINE: f32 = 1.0;
/// Two words are on one line if their centres differ by at most this part of the lower word.
const SAME_LINE_SHARE: f32 = 0.3;

impl PdfDocument {
    /// The lines of placed text that page `page_index` shows and that the text of the page, read from
    /// top to bottom without the layers that are off by default, does not hold. Each line has its
    /// box, and the lines are from top to bottom.
    pub fn shown_placed_lines(&self, page_index: usize) -> Result<Vec<(String, Rect)>> {
        if !self.page_holds_placed_tag(page_index)? {
            return Ok(Vec::new());
        }
        let hidden_layers = crate::optional_content::compute_default_off_layers(self);
        let held = self.extract_spans_filtered_with_reading_order_with_layers(
            page_index,
            ReadingOrder::TopToBottom,
            hidden_layers.clone(),
            HashSet::new(),
        )?;
        let Some(reader) = self.shown_reader.get_or_init(|| self.new_shown_reader()) else {
            return Ok(Vec::new());
        };
        let shown = reader.extract_spans_filtered_with_reading_order_with_layers(
            page_index,
            ReadingOrder::TopToBottom,
            hidden_layers,
            HashSet::new(),
        )?;
        let (left, bottom, right, top) = self.get_page_visible_box(page_index)?;
        let page = Rect::new(
            left.min(right),
            bottom.min(top),
            (right - left).abs(),
            (top - bottom).abs(),
        );
        let words = words_not_held(&shown, &Glyphs::of(&held));
        Ok(join_lines(words.into_iter().filter(|word| word.is_on(&page))))
    }

    /// Whether the content of the page, or a form that it names, holds a `/PlacedPDF` tag.
    fn page_holds_placed_tag(&self, page_index: usize) -> Result<bool> {
        let content = self.get_page_content_data(page_index)?;
        if TextExtractor::has_placed_tag(&content) {
            return Ok(true);
        }
        let resources = self.get_page_resources_shared(page_index)?;
        Ok(TextExtractor::forms_hold_the_tag(self, &content, &resources))
    }

    fn new_shown_reader(&self) -> Option<Box<PdfDocument>> {
        let reader = PdfDocument::from_bytes(self.source_bytes.clone()).ok()?;
        reader.ensure_encryption_initialized().ok()?;
        *crate::cache::MutexExt::lock_or_recover(&reader.encryption_handler) =
            crate::cache::MutexExt::lock_or_recover(&self.encryption_handler).clone();
        reader.set_keep_white_text(self.keep_white_text.load(Ordering::Relaxed));
        reader.placed_text_by_visibility.store(true, Ordering::Relaxed);
        if let Some(flag) = self.stop_flag.get() {
            reader.set_stop_flag(std::sync::Arc::clone(flag));
        }
        Some(Box::new(reader))
    }
}

/// The places of the glyphs of a read, by character and by baseline.
struct Glyphs(HashMap<(char, i32), Vec<(f32, f32)>>);

impl Glyphs {
    fn of(spans: &[TextSpan]) -> Self {
        let mut places: HashMap<(char, i32), Vec<(f32, f32)>> = HashMap::new();
        for glyph in spans.iter().flat_map(TextSpan::to_chars) {
            places
                .entry((glyph.char, glyph.bbox.y.round() as i32))
                .or_default()
                .push((glyph.bbox.x, glyph.bbox.y));
        }
        Glyphs(places)
    }

    fn holds(&self, character: char, bbox: &Rect) -> bool {
        let row = bbox.y.round() as i32;
        let reach = (bbox.height * SAME_PLACE_SHARE).max(1.0);
        (row - 1..=row + 1).any(|near| {
            self.0.get(&(character, near)).is_some_and(|places| {
                places
                    .iter()
                    .any(|&(x, y)| (x - bbox.x).abs() <= reach && (y - bbox.y).abs() <= SAME_BASELINE)
            })
        })
    }
}

struct Word {
    text: String,
    bbox: Rect,
    turned: bool,
}

impl Word {
    fn is_on(&self, page: &Rect) -> bool {
        let x = self.bbox.x + self.bbox.width / 2.0;
        let y = self.bbox.y + self.bbox.height / 2.0;
        x >= page.x && x <= page.x + page.width && y >= page.y && y <= page.y + page.height
    }
}

/// The words of `spans` of which most glyphs are not in `held`, in the order of `spans`.
fn words_not_held(spans: &[TextSpan], held: &Glyphs) -> Vec<Word> {
    let mut words = Vec::new();
    // Text of size 0 paints nothing. ~keep
    for span in spans.iter().filter(|span| span.bbox.height > 0.0) {
        let glyphs = span.to_chars();
        for run in glyphs.split(|glyph| glyph.char.is_whitespace()) {
            let new = run.iter().filter(|glyph| !held.holds(glyph.char, &glyph.bbox)).count();
            if new * 2 <= run.len() {
                continue;
            }
            let bbox = run
                .iter()
                .map(|glyph| glyph.bbox)
                .reduce(|one, other| one.union(&other));
            if let Some(bbox) = bbox {
                words.push(Word {
                    text: run.iter().map(|glyph| glyph.char).collect(),
                    bbox,
                    turned: span.rotation_degrees != 0.0,
                });
            }
        }
    }
    words
}

fn join_lines(words: impl Iterator<Item = Word>) -> Vec<(String, Rect)> {
    let mut lines: Vec<(String, Rect)> = Vec::new();
    let mut last: Option<(Rect, bool)> = None;
    for word in words {
        let centre = |bbox: &Rect| bbox.y + bbox.height / 2.0;
        let follows = last.filter(|(before, turned)| {
            !turned
                && !word.turned
                && (centre(before) - centre(&word.bbox)).abs() <= SAME_LINE_SHARE * before.height.min(word.bbox.height)
                && word.bbox.x >= before.x
        });
        match (follows, lines.last_mut()) {
            (Some(_), Some((text, bbox))) => {
                text.push(' ');
                text.push_str(&word.text);
                *bbox = bbox.union(&word.bbox);
            }
            _ => lines.push((word.text.clone(), word.bbox)),
        }
        last = Some((word.bbox, word.turned));
    }
    lines
}
