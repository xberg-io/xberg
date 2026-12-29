use super::document::{
    LineBox, native_layer_decodes_cleanly, ocr_confirms_layer, ocr_page_has_only_plain_payload_with,
    ocr_page_only_segments_text_with, processed_ocr_layout_dimensions, valid_ocr_layout_dimension,
};
use crate::core::config::OcrQualityThresholds;
use crate::ocr_metadata_keys::{
    OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
    OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY,
};
use crate::types::internal::InternalDocument;
use crate::types::metadata_keys::PSM;
use crate::types::{ExtractedDocument, OcrBoundingGeometry, OcrElement, OcrElementLevel};
use xberg_native_pdf::{PdfDocument, geometry::Rect};

/// Compare the source's glyph-derived words against the actual Tesseract result iterator before
/// the backend's dictionary filtering. Neither reflowed lines nor approximate block subdivisions
/// establish word ownership.
pub(super) fn covers_complete_native_page(
    pdf: &PdfDocument,
    page_index: usize,
    layer: &str,
    read: &ExtractedDocument,
) -> bool {
    if layer.contains(super::super::unmapped_glyphs::is_lost_glyph) {
        return false;
    }
    let Some(elements) = Some(read.ocr_elements.as_slice()).filter(|items| !items.is_empty()) else {
        return false;
    };
    let words = || elements.iter().filter(|element| element.level == OcrElementLevel::Word);
    if !layer.split_whitespace().eq(words().map(|word| word.text.trim())) {
        return false;
    }
    let Some(first) = words().next() else {
        return false;
    };
    if !is_iterator_word(first) {
        return false;
    }
    let Some(raster) = processed_ocr_layout_dimensions(&read.metadata) else {
        return false;
    };
    let Ok(info) = pdf.get_page_info(page_index) else {
        return false;
    };
    let media = info.media_box;
    if info.rotation != 0 || media.x != 0.0 || media.y != 0.0 || info.crop_box.is_some_and(|crop| crop != media) {
        return false;
    }
    let Ok(lines) = pdf.extract_text_lines(page_index) else {
        return false;
    };
    let native = || lines.iter().flat_map(|line| &line.words);
    layer.split_whitespace().eq(native().map(|word| word.text.as_str()))
        && native().zip(words()).all(|(source, ocr)| {
            is_iterator_word(ocr)
                && ocr_word_in_page_points(ocr, raster, media)
                    .is_some_and(|placed| native_box(source.bbox).owns(&placed))
        })
}

/// One painted native word with its box, letter weight and final-render glyph visibility. ~keep
struct NativeWordInk {
    placed: LineBox,
    weight: usize,
    visible: bool,
    kept_white: bool,
    line_index: usize,
}

enum WordInkRasters {
    Weighted(xberg_native_pdf::rendering::TextInkRasters),
    Margin(xberg_native_pdf::rendering::MarginTextInkMask),
}

impl WordInkRasters {
    fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Weighted(rasters) => (rasters.width, rasters.height),
            Self::Margin(mask) => (mask.width, mask.height),
        }
    }

    fn visible(&self, placed: &LineBox, media: Rect, scale: f32) -> bool {
        match self {
            Self::Weighted(rasters) => glyph_ink_in(rasters, placed, media, scale),
            Self::Margin(mask) => {
                let width = mask.width as usize;
                let (columns, mut rows) = pixel_window(mask.width, mask.height, placed, media, scale);
                !columns.is_empty()
                    && rows.any(|row| {
                        let at = row * width;
                        mask.changed[at + columns.start..at + columns.end].contains(&1)
                    })
            }
        }
    }
}

#[derive(Clone, Copy)]
enum InkProof {
    Weighted,
    Margin { keep_white: bool },
}

/// The painted native words of a page with their glyph ink and final-render visibility. ~keep
fn native_word_ink(
    pdf: &PdfDocument,
    page_index: usize,
    max_working_bytes: usize,
    proof: InkProof,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<NativeWordInk>> {
    if super::VisibleRasterProof::paints_no_text(pdf, page_index) {
        return None;
    }
    let margin_proof = matches!(proof, InkProof::Margin { .. });
    let keep_white = matches!(proof, InkProof::Margin { keep_white: true });
    let media = upright_media_box(pdf, page_index)?;
    let painted = pdf.extract_painting_spans(page_index).ok()?;
    let painted: Vec<_> = painted
        .iter()
        .filter(|span| !span.text.trim().is_empty() && (margin_proof || !span.color.is_white()))
        .map(|span| (span.bbox, keep_white && span.color.is_white()))
        .collect();
    if painted.is_empty() {
        return None;
    }
    let lines = pdf.extract_text_lines(page_index).ok()?;
    let paint = |rect: &xberg_native_pdf::geometry::Rect| {
        let (cx, cy) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
        let mut matches = painted.iter().filter(|(span, _)| {
            span.x <= cx && cx <= span.x + span.width && span.y <= cy && cy <= span.y + span.height
        });
        let matched = matches.next()?;
        // Alternate ink elsewhere inside an overlapping word box does not prove this word.
        Some(
            matched.1
                && matches.next().is_none()
                && !painted
                    .iter()
                    .any(|span| !std::ptr::eq(span, matched) && span.0.intersects(rect)),
        )
    };
    let words: Vec<_> = lines
        .iter()
        .enumerate()
        .flat_map(|(index, line)| line.words.iter().map(move |word| (index, word)))
        .filter(|(_, word)| !word.text.trim().is_empty())
        .filter_map(|(index, word)| Some((index, word.text.as_str(), native_box(word.bbox), paint(&word.bbox)?)))
        .filter(|(_, text, _, _)| {
            margin_proof
                || text.chars().any(char::is_alphanumeric)
                || text.contains(super::super::unmapped_glyphs::is_lost_glyph)
        })
        .collect();
    if margin_proof
        && words.len()
            != lines
                .iter()
                .flat_map(|line| &line.words)
                .filter(|word| !word.text.trim().is_empty())
                .count()
    {
        return None;
    }
    if words.is_empty() || cancelled() {
        return None;
    }
    let rasters = if margin_proof {
        WordInkRasters::Margin(
            xberg_native_pdf::rendering::render_margin_text_ink_rasters(
                pdf,
                page_index,
                INK_PROOF_DPI,
                max_working_bytes,
                cancelled,
            )
            .ok()??,
        )
    } else {
        WordInkRasters::Weighted(
            xberg_native_pdf::rendering::render_text_ink_rasters(
                pdf,
                page_index,
                INK_PROOF_DPI,
                max_working_bytes,
                cancelled,
            )
            .ok()??,
        )
    };
    let scale = INK_PROOF_DPI as f32 / 72.0;
    let (width, height) = rasters.dimensions();
    if margin_proof
        && words.iter().any(|(_, _, placed, _)| {
            let (columns, rows) = pixel_window(width, height, placed, media, scale);
            columns.is_empty() || rows.is_empty()
        })
    {
        return None;
    }
    let mut needs_alternate = false;
    let mut words: Vec<_> = words
        .into_iter()
        .map(|(line_index, text, placed, white)| {
            let weight = text.chars().filter(|c| c.is_alphanumeric()).count()
                + text.matches(super::super::unmapped_glyphs::is_lost_glyph).count();
            let visible = rasters.visible(&placed, media, scale);
            let white_candidate = white && !visible;
            needs_alternate |= white_candidate;
            NativeWordInk {
                placed,
                weight,
                visible,
                kept_white: white_candidate,
                line_index,
            }
        })
        .collect();
    // The alternate pair gets the same workspace cap after dropping the ordinary masks.
    drop(rasters);
    if needs_alternate {
        use xberg_native_pdf::rendering::render_margin_text_ink_rasters_on_background;
        let alternate = render_margin_text_ink_rasters_on_background(
            pdf,
            page_index,
            INK_PROOF_DPI,
            max_working_bytes,
            Some([0.0, 0.0, 0.0, 1.0]),
            cancelled,
        )
        .ok()
        .flatten()
        .map(WordInkRasters::Margin);
        if cancelled() {
            return None;
        }
        let alternate = alternate.filter(|alternate| alternate.dimensions() == (width, height));
        for word in &mut words {
            word.kept_white = word.kept_white
                && alternate
                    .as_ref()
                    .is_some_and(|alternate| alternate.visible(&word.placed, media, scale));
            word.visible |= word.kept_white;
        }
    }
    Some(words)
}

/// Whether most of the page's visible-style native text is hidden by later paint: the page has
/// painted text, and the non-white painting native words holding letters, digits or lost glyphs
/// that leave no visible glyph ink in the final render outweigh the words that do. Text hidden by
/// its own style (white ink, render mode 3 or 7) is not covered text and does not count, and a
/// minority of visible native lines such as a running header does not stop a covered body from
/// being replaced. A word with no ink lies under a fill, is clipped or matches its ground. ~keep
pub(in crate::extractors::pdf) fn native_page_layer_covered(
    pdf: &PdfDocument,
    page_index: usize,
    max_working_bytes: usize,
    cancelled: &dyn Fn() -> bool,
) -> bool {
    let Some(words) = native_word_ink(pdf, page_index, max_working_bytes, InkProof::Weighted, cancelled) else {
        return false;
    };
    let (hidden, visible) = words.iter().fold((0usize, 0usize), |(hidden, visible), word| {
        if word.visible {
            (hidden, visible + word.weight)
        } else {
            (hidden + word.weight, visible)
        }
    });
    hidden > visible
}

/// Whether a margin-only text layer has painted words and none retain glyph ink.
pub(in crate::extractors::pdf) fn native_margin_layer_covered(
    pdf: &PdfDocument,
    page_index: usize,
    max_working_bytes: usize,
    keep_white: bool,
    cancelled: &dyn Fn() -> bool,
) -> bool {
    // White glyphs can be visible on a dark margin.
    native_word_ink(
        pdf,
        page_index,
        max_working_bytes,
        InkProof::Margin { keep_white },
        cancelled,
    )
    .is_some_and(|words| !words.is_empty() && words.iter().all(|word| !word.visible))
}

/// Classify complete native rows only when every word has a painting span and all words in
/// each row agree about visibility. Ambiguous or unpainted rows cannot establish ownership.
pub(in crate::extractors::pdf) fn native_margin_row_visibility(
    pdf: &PdfDocument,
    page_index: usize,
    max_working_bytes: usize,
    keep_white: bool,
    cancelled: &dyn Fn() -> bool,
) -> Option<(Vec<(String, bool)>, bool)> {
    let words = native_word_ink(
        pdf,
        page_index,
        max_working_bytes,
        InkProof::Margin { keep_white },
        cancelled,
    )?;
    let lines = pdf.extract_text_lines(page_index).ok()?;
    let mut rows = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if line.text.trim().is_empty() {
            continue;
        }
        if !line.text.split_whitespace().eq(line
            .words
            .iter()
            .filter(|word| !word.text.trim().is_empty())
            .map(|word| word.text.as_str()))
        {
            return None;
        }
        let mut row_words = words.iter().filter(|word| word.line_index == index);
        let visible = row_words.next()?.visible;
        if row_words.any(|word| word.visible != visible) {
            return None;
        }
        rows.push((line.text.clone(), visible));
    }
    (!rows.is_empty()).then(|| (rows, words.iter().any(|word| word.kept_white)))
}

/// Whether most painted native words whose centre lies in each region are hidden by later paint. ~keep
pub(in crate::extractors::pdf) fn native_regions_covered(
    pdf: &PdfDocument,
    page_index: usize,
    max_working_bytes: usize,
    cancelled: &dyn Fn() -> bool,
    regions: &[xberg_native_pdf::geometry::Rect],
) -> Vec<bool> {
    let Some(words) = native_word_ink(pdf, page_index, max_working_bytes, InkProof::Weighted, cancelled) else {
        return vec![false; regions.len()];
    };
    regions
        .iter()
        .map(|region| {
            let center = |word: &NativeWordInk| {
                let cx = (word.placed.left + word.placed.right) / 2.0;
                let cy = (word.placed.top + word.placed.bottom) / 2.0;
                region.x <= cx && cx <= region.x + region.width && region.y <= cy && cy <= region.y + region.height
            };
            let (hidden, visible) =
                words
                    .iter()
                    .filter(|word| center(word))
                    .fold((0usize, 0usize), |(hidden, visible), word| {
                        if word.visible {
                            (hidden, visible + word.weight)
                        } else {
                            (hidden + word.weight, visible)
                        }
                    });
            hidden > 0 && hidden > visible
        })
        .collect()
}

/// What bounds an ink proof: the quality thresholds that judge the native layer, the memory the
/// two renders may use, and a cancellation check consulted between them.
pub(super) struct InkProofLimits<'a> {
    pub(super) thresholds: &'a OcrQualityThresholds,
    pub(super) max_working_bytes: usize,
    pub(super) cancelled: &'a dyn Fn() -> bool,
}

/// Luminance difference, on a 0-255 scale, that makes a pixel visibly differ from its surround.
const MIN_VISIBLE_CONTRAST: u8 = 51;
/// The share of native words the read must show at their own place. The read judges the native
/// layer only where it is reliable: Tesseract misreads a few percent of the words of a clean
/// render (2.6% on the code-listing page and about 8% on the NIST checklist, which sets in
/// small type and symbols), so a layer that disagrees with the read at more than 15% of its words
/// is more than misreads explain and the read is the better witness. ~keep
const MIN_NATIVE_READ_AGREEMENT: f64 = 0.85;
/// The most the ground may vary under a read word that no glyph and no native word accounts for.
/// One gray level is the rounding of the luminance conversion; more is a mark, and Tesseract
/// binarizes a page, so a faint mark can be read, which makes it content the native text lacks. ~keep
const FLAT_GROUND_SPREAD: u8 = 1;
/// Resolution of the two rasters that tell glyph ink from every other mark. Word boxes are tested
/// in points, so the resolution only has to resolve a glyph; it is not an OCR resolution.
pub(super) const INK_PROOF_DPI: u32 = 144;

/// Whether the native text paints all the ink that a Tesseract read of the page sits on, for a
/// read whose words do not literally equal the native words. Every iterator word must lie in a
/// native text line, show glyph ink, and hold no mark that is not a glyph, so the read can only
/// be a second reading of ink the native text already holds. A word that differs from the native
/// word at its place is still a reading of that ink; a word over a raster, an outline, a rule or
/// a fill is not provably one.
///
/// A glyph without a Unicode value is content the native text lacks. The layer may carry such
/// markers only when each one sits in a located native word and no read word lies over it: a read
/// that sees something there may hold what the native text lost.
pub(super) fn native_text_paints_all_read_ink(
    pdf: &PdfDocument,
    page_index: usize,
    layer: &str,
    read: &ExtractedDocument,
    limits: InkProofLimits<'_>,
) -> bool {
    let InkProofLimits {
        thresholds,
        max_working_bytes,
        cancelled,
    } = limits;
    let mut layer = layer.to_owned();
    let lost = super::super::unmapped_glyphs::strip_native_fragment(&mut layer);
    if !native_layer_decodes_cleanly(&layer, thresholds) || !ocr_confirms_layer(&layer, &read.content, thresholds) {
        return false;
    }
    let Some(elements) = Some(read.ocr_elements.as_slice()).filter(|items| !items.is_empty()) else {
        return false;
    };
    let words = || elements.iter().filter(|element| element.level == OcrElementLevel::Word);
    if words().next().is_none()
        || !words().all(is_iterator_word)
        || !content_holds_exactly_the_read_words(&read.content, words().map(|word| word.text.trim()))
    {
        return false;
    }
    let Some(placement) = ReadPlacement::of(pdf, page_index, read) else {
        return false;
    };
    let Some(read_words) = words()
        .map(|word| placement.read_word(word))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let ReadPlacement { media, lines, .. } = placement;
    if !lost_glyphs_leave_native_text(&lines, lost, &read_words) {
        return false;
    }
    let native_words = native_words_with_boxes(&lines);
    let Some(placed) = read_on_native_lines(&read_words, &lines) else {
        return false;
    };
    // The words are the unit because a lost glyph spoils the word it stands in, and a reader
    // takes the page in by words: with more holes than words, most words are holed, and the
    // intact native text no longer carries the page the read would replace. ~keep
    let solid_native_words = native_words
        .iter()
        .filter(|(text, _)| !alnum_key(text).is_empty())
        .count();
    if lost > solid_native_words {
        return false;
    }
    let Ok(Some(rasters)) = xberg_native_pdf::rendering::render_text_ink_rasters(
        pdf,
        page_index,
        INK_PROOF_DPI,
        max_working_bytes,
        cancelled,
    ) else {
        return false;
    };
    !native_word_glues_separate_cells(&native_words, &read_words)
        && agreement_share(&native_words, &read_words) >= MIN_NATIVE_READ_AGREEMENT
        && ink_is_glyph_ink(&rasters, media, &placed, &read_words, &native_words)
}

/// What places a Tesseract read on its page: the raster its word boxes are in, the page's upright
/// media box and the page's native text lines. The ink proof and the placed-word count both build
/// their word boxes from it. ~keep
struct ReadPlacement {
    raster: (u32, u32),
    media: Rect,
    lines: Vec<xberg_native_pdf::layout::TextLine>,
}

impl ReadPlacement {
    /// The placement of a read with a raster size on an unrotated, uncropped page with text lines.
    fn of(pdf: &PdfDocument, page_index: usize, read: &ExtractedDocument) -> Option<Self> {
        let raster = processed_ocr_layout_dimensions(&read.metadata)?;
        let media = upright_media_box(pdf, page_index)?;
        let lines = pdf.extract_text_lines(page_index).ok()?;
        Some(Self { raster, media, lines })
    }

    /// A read word with its box in page points, or none when its box falls outside the raster.
    fn read_word(&self, word: &OcrElement) -> Option<(String, LineBox)> {
        ocr_word_in_page_points(word, self.raster, self.media).map(|placed| (word.text.clone(), placed))
    }
}

/// The page's native words with their boxes, in line order.
fn native_words_with_boxes(lines: &[xberg_native_pdf::layout::TextLine]) -> Vec<(String, LineBox)> {
    lines
        .iter()
        .flat_map(|line| &line.words)
        .map(|word| (word.text.clone(), native_box(word.bbox)))
        .collect()
}

/// Repeated words can share an index bucket. Limit the geometry work across all buckets. ~keep
const MAX_NATIVE_PLACEMENT_COMPARISONS: usize = 16_384;

/// Distinct iterator words read at a matching native word's place. Missing geometry or
/// exhausted comparison budget leaves placement unproved. ~keep
pub(super) fn read_words_at_native_place(
    pdf: &PdfDocument,
    page_index: usize,
    read: &ExtractedDocument,
) -> std::collections::HashSet<String> {
    let Some(elements) = Some(read.ocr_elements.as_slice()).filter(|items| !items.is_empty()) else {
        return std::collections::HashSet::new();
    };
    let mut words = elements
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word && is_iterator_word(element))
        .peekable();
    if words.peek().is_none() {
        return std::collections::HashSet::new();
    }
    let Some(placement) = ReadPlacement::of(pdf, page_index, read) else {
        return std::collections::HashSet::new();
    };
    let native = placement
        .lines
        .iter()
        .flat_map(|line| &line.words)
        .map(|word| (word.text.as_str(), native_box(word.bbox)));
    let read = words.filter_map(|word| {
        ocr_word_in_page_points(word, placement.raster, placement.media).map(|bbox| (word.text.as_str(), bbox))
    });
    placed_word_keys(native, read, MAX_NATIVE_PLACEMENT_COMPARISONS)
}

/// The share of two boxes' union that their overlap must hold for the boxes to coincide. Half: one box
/// is at most a third off the other along each axis. ~keep
const MIN_COINCIDENT_OVERLAP: f32 = 0.5;

/// Whether two word boxes lie on one another: their overlap is at least half of their union.
fn boxes_coincide(a: &LineBox, b: &LineBox) -> bool {
    let shared_width = (a.right.min(b.right) - a.left.max(b.left)).max(0.0);
    let shared_height = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0.0);
    let overlap = shared_width * shared_height;
    let union = (a.right - a.left) * (a.bottom - a.top) + (b.right - b.left) * (b.bottom - b.top) - overlap;
    union > 0.0 && overlap >= MIN_COINCIDENT_OVERLAP * union
}

/// The most box pairs one layer and one read may compare: a page of 2,000 words against 2,000. ~keep
const MAX_LAYER_BOX_COMPARISONS: usize = 4_000_000;

/// The share of the page's native words whose box coincides with the box of a word of the read. A
/// layer that transcribes the picture puts its words where the read finds them; an independent text
/// laid over the picture does not. `None` when the read holds no placed word, the page holds no
/// native word, or the comparison exceeds its budget: the layer is then not proved to be a transcript.
pub(super) fn layer_words_on_read_words(pdf: &PdfDocument, page_index: usize, read: &ExtractedDocument) -> Option<f64> {
    let elements = Some(read.ocr_elements.as_slice()).filter(|items| !items.is_empty())?;
    let placement = ReadPlacement::of(pdf, page_index, read)?;
    let read_boxes: Vec<LineBox> = elements
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word && is_iterator_word(element))
        .filter_map(|word| placement.read_word(word).map(|(_, placed)| placed))
        .collect();
    let layer_boxes: Vec<LineBox> = native_words_with_boxes(&placement.lines)
        .into_iter()
        .filter(|(text, _)| !alnum_key(text).is_empty())
        .map(|(_, placed)| placed)
        .collect();
    let comparisons = layer_boxes.len().saturating_mul(read_boxes.len());
    if comparisons == 0 || comparisons > MAX_LAYER_BOX_COMPARISONS {
        return None;
    }
    let on_read = layer_boxes
        .iter()
        .filter(|layer| read_boxes.iter().any(|read| boxes_coincide(layer, read)))
        .count();
    Some(on_read as f64 / layer_boxes.len() as f64)
}

fn single_placement_word(text: &str) -> Option<String> {
    let mut words = super::document::whole_words(text);
    let word = words.next()?;
    words.next().is_none().then_some(word)
}

fn placed_word_keys<'a>(
    native: impl IntoIterator<Item = (&'a str, LineBox)>,
    read: impl IntoIterator<Item = (&'a str, LineBox)>,
    mut comparisons: usize,
) -> std::collections::HashSet<String> {
    let mut native_boxes = std::collections::HashMap::<String, Vec<LineBox>>::new();
    for (text, bbox) in native {
        if let Some(key) = single_placement_word(text) {
            native_boxes.entry(key).or_default().push(bbox);
        }
    }
    let mut placed = std::collections::HashSet::new();
    for (text, bbox) in read {
        let Some(key) = single_placement_word(text) else {
            continue;
        };
        if placed.contains(&key) {
            continue;
        }
        for native in native_boxes.get(&key).into_iter().flatten() {
            let Some(remaining) = comparisons.checked_sub(1) else {
                return std::collections::HashSet::new();
            };
            comparisons = remaining;
            if native.owns(&bbox) {
                placed.insert(key);
                break;
            }
        }
    }
    placed
}

/// Whether the read's text is the iterator words and nothing else. A read that Tesseract laid out
/// as a table renders the same words in cell order inside markdown pipes and separator rows, and
/// leaves out the iterator words that are only a ruling mark, so such a read is compared as a
/// multiset of its words with the table markup set aside. The table renderer escapes a cell's `|`
/// as `\|` (`render_table_markdown`), so that escape is undone on the content side. ~keep
fn content_holds_exactly_the_read_words<'a>(content: &str, words: impl Iterator<Item = &'a str> + Clone) -> bool {
    if content.split_whitespace().eq(words.clone()) {
        return true;
    }
    let is_table_markup = |token: &str| token.chars().all(|c| matches!(c, '|' | '-' | '\\'));
    let sorted = |tokens: &mut dyn Iterator<Item = &str>| {
        let mut kept: Vec<String> = tokens
            .filter(|token| !is_table_markup(token))
            .map(str::to_owned)
            .collect();
        kept.sort_unstable();
        kept
    };
    let unescaped = content.replace("\\|", "|");
    content.contains('|') && sorted(&mut unescaped.split_whitespace()) == sorted(&mut words.clone())
}

/// Whether every lost glyph of the layer sits in a located native word and the read does not
/// recover them as text (see [`lost_glyphs_recovered_by_read`]).
fn lost_glyphs_leave_native_text(
    lines: &[xberg_native_pdf::layout::TextLine],
    lost: usize,
    read_words: &[(String, LineBox)],
) -> bool {
    use super::super::unmapped_glyphs::is_lost_glyph;

    let lost_words: Vec<_> = lines
        .iter()
        .flat_map(|line| &line.words)
        .filter(|word| word.text.contains(is_lost_glyph))
        .collect();
    let located: usize = lost_words
        .iter()
        .map(|word| word.text.matches(is_lost_glyph).count())
        .sum();
    located == lost
        && !lost_glyphs_recovered_by_read(&lost_words, |gap| {
            read_words
                .iter()
                .any(|(text, placed)| !alnum_key(text).is_empty() && gap.owns(placed))
        })
}

/// Every read word holds only glyph ink (or sits on blank paper between native words), glyph ink
/// shows in at least one, and every native word with letters, digits or a lost glyph shows glyph ink.
fn ink_is_glyph_ink(
    rasters: &xberg_native_pdf::rendering::TextInkRasters,
    media: Rect,
    placed: &[(LineBox, bool)],
    read_words: &[(String, LineBox)],
    native_words: &[(String, LineBox)],
) -> bool {
    debug_assert_eq!(placed.len(), read_words.len());
    let scale = INK_PROOF_DPI as f32 / 72.0;
    let shown: Option<Vec<bool>> = placed
        .iter()
        .zip(read_words)
        .filter(|(_, (text, _))| !is_ruling_bar(text))
        .map(|((word, over_native_word), _)| {
            word_ink(rasters, word, media, scale).filter(|shows_glyph| *shows_glyph || !over_native_word)
        })
        .collect();
    shown.is_some_and(|shown| shown.contains(&true))
        && native_words
            .iter()
            .filter(|(text, _)| {
                !alnum_key(text).is_empty() || text.contains(super::super::unmapped_glyphs::is_lost_glyph)
            })
            .all(|(_, word)| glyph_ink_in(rasters, word, media, scale))
}

/// A read word that is only vertical bars is how Tesseract reads a table's ruling. It holds no
/// text, so it neither needs glyph ink nor counts against the page being glyph ink. ~keep
fn is_ruling_bar(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c == '|')
}

fn alnum_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The share of native words with letters or digits that the read shows at the same place: the
/// read words over a native word, joined, hold its letters and digits. A native word that the read
/// omits counts against the share.
fn agreement_share(native: &[(String, LineBox)], read: &[(String, LineBox)]) -> f64 {
    let mut total = 0usize;
    let mut agreed = 0usize;
    for (text, place) in native {
        let key = alnum_key(text);
        if key.is_empty() {
            continue;
        }
        total += 1;
        let seen: String = read
            .iter()
            .filter(|(_, at)| place.owns(at))
            .map(|(word, _)| alnum_key(word))
            .collect();
        if seen.contains(&key) {
            agreed += 1;
        }
    }
    if total == 0 { 0.0 } else { agreed as f64 / total as f64 }
}

/// How far, as a share of the line height, a read leader's box may reach into a neighbouring read
/// word and still count as lying in the gap: OCR boxes of a leader and its neighbours overlap by a
/// pixel or two.
const LEADER_BOX_SLACK: f32 = 0.1;

/// The fewest leader characters that make a run a leader rather than punctuation.
const MIN_LEADER_RUN: usize = 3;

/// How many leader characters `c` counts for: dots, middle dots, underscores and hyphens count
/// one, the two-dot leader two, and the ellipses a whole run. Anything else is not a leader.
fn leader_weight(c: char) -> Option<usize> {
    match c {
        '.' | '·' | '_' | '-' => Some(1),
        '\u{2025}' => Some(2),
        '\u{2026}' | '\u{22EF}' => Some(MIN_LEADER_RUN),
        _ => None,
    }
}

/// Whether `text` is a run of the characters a table of contents or form sets between a label and
/// its value. A lone `.` or a `|` is not one.
fn is_leader_run(text: &str) -> bool {
    text.chars()
        .map(leader_weight)
        .sum::<Option<usize>>()
        .is_some_and(|weight| weight >= MIN_LEADER_RUN)
}

/// The letter-and-digit counts at which the token holds a leader run of [`MIN_LEADER_RUN`] or
/// more leader characters in a row: where a leader joined a label to its value.
fn leader_run_offsets(token: &str) -> Vec<usize> {
    let (mut run, mut seen) = (0, 0);
    let mut offsets = Vec::new();
    for c in token.chars() {
        match leader_weight(c) {
            Some(weight) => {
                let before = run;
                run += weight;
                if before < MIN_LEADER_RUN && run >= MIN_LEADER_RUN {
                    offsets.push(seen);
                }
            }
            None => {
                run = 0;
                seen += usize::from(c.is_alphanumeric());
            }
        }
    }
    offsets
}

/// Whether a native word glues read words that stand a cell apart. The native text joins cells
/// that touch in its glyph stream (`1ThreadOvf_PMC1`) although the page sets them a column apart,
/// so the words the read separates are not words of the native text, and the share cannot credit
/// the token for them: the joined read words contain it, yet a reader of the native text never
/// sees `Ovf_PMC1`. The gap is measured along the line from the furthest right edge of the read
/// words before it. A gap under one line height is a break inside a word. A leader run read
/// inside the gap (`.....`) closes it; a `|` or a lone `.` does not, since a ruled table reads its
/// rules that way, and neither does a leader that overlaps a read word, which is a rule drawn
/// through the word. A native token that holds a leader run is a label and its value joined by a
/// leader whether or not the read kept the dots (`Introduction.........12`), so only the gap at
/// the run, found by counting the letters and digits before it, is exempt and any other gap in
/// the token still vetoes. That position is a count, so a read that miscounts the letters before
/// the run (`rn` for `m`) while dropping the dots no longer matches it and keeps the OCR read,
/// the safe side. Gaps are measured between read words only; a leader never moves the edge a
/// gap is measured from. Words set sideways stack their read words vertically and are out of
/// scope. ~keep
fn native_word_glues_separate_cells(native: &[(String, LineBox)], read: &[(String, LineBox)]) -> bool {
    native.iter().any(|(text, place)| {
        let height = place.bottom - place.top;
        if height <= 0.0 {
            return false;
        }
        let run_offsets = leader_run_offsets(text);
        let mut parts: Vec<(&LineBox, usize, bool)> = read
            .iter()
            .filter(|(word, at)| place.owns(at) && !word.trim().is_empty())
            .map(|(word, at)| {
                (
                    at,
                    word.chars().filter(|c| c.is_alphanumeric()).count(),
                    is_leader_run(word),
                )
            })
            .filter(|(_, letters, is_leader)| *letters > 0 || *is_leader)
            .collect();
        parts.sort_by(|a, b| a.0.left.total_cmp(&b.0.left));
        let mut reach = f32::NEG_INFINITY;
        let mut letters_before: Option<usize> = None;
        let mut leader_right = f32::INFINITY;
        let slack = height * LEADER_BOX_SLACK;
        for (part, letters, is_leader) in parts {
            if is_leader {
                if part.left >= reach - slack {
                    leader_right = leader_right.min(part.right);
                }
                continue;
            }
            if let Some(before) = letters_before
                && part.left - reach > height
                && leader_right > part.left + slack
                && !run_offsets.contains(&before)
            {
                return true;
            }
            letters_before = Some(letters_before.unwrap_or(0) + letters);
            leader_right = f32::INFINITY;
            reach = reach.max(part.right);
        }
        false
    })
}

fn pixel_window(
    width: u32,
    height: u32,
    placed: &LineBox,
    media: Rect,
    scale: f32,
) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
    let (width, height) = (width as usize, height as usize);
    let columns = (placed.left * scale).floor().max(0.0) as usize..((placed.right * scale).ceil() as usize).min(width);
    let rows = ((media.height - placed.bottom) * scale).floor().max(0.0) as usize
        ..(((media.height - placed.top) * scale).ceil() as usize).min(height);
    (columns, rows)
}

/// Whether glyph paints made a visible difference somewhere in the box. A native word with none
/// is not shown on the page: it lies under a fill, is clipped, is invisible, or matches its ground.
pub(super) fn glyph_ink_in(
    rasters: &xberg_native_pdf::rendering::TextInkRasters,
    placed: &LineBox,
    media: Rect,
    scale: f32,
) -> bool {
    let width = rasters.width as usize;
    let (columns, rows) = pixel_window(rasters.width, rasters.height, placed, media, scale);
    !columns.is_empty()
        && rows.clone().any(|row| {
            let at = row * width;
            rasters.drawn[at + columns.start..at + columns.end]
                .iter()
                .zip(&rasters.without_glyphs[at + columns.start..at + columns.end])
                .any(|(drawn, bare)| drawn.abs_diff(*bare) >= MIN_VISIBLE_CONTRAST)
        })
}

/// The page's media box when the page is unrotated, starts at the origin and is not cropped.
pub(super) fn upright_media_box(pdf: &PdfDocument, page_index: usize) -> Option<Rect> {
    let info = pdf.get_page_info(page_index).ok()?;
    let media = info.media_box;
    (info.rotation == 0 && media.x == 0.0 && media.y == 0.0 && info.crop_box.is_none_or(|crop| crop == media))
        .then_some(media)
}

/// How far below or above its line, as a share of the line height, an underscore may lie and
/// still belong to that line: a native line box spans the font's ascent and descent, and the
/// underscore glyph is drawn under the baseline, so its ink can fall just outside that box.
const UNDERSCORE_HANG: f32 = 0.25;

/// Whether `placed` is an underscore run drawn just outside `line`, across the same stretch of it.
fn is_underscore_hanging_from(text: &str, placed: &LineBox, line: &LineBox) -> bool {
    let hang = (line.bottom - line.top) * UNDERSCORE_HANG;
    let width = placed.right - placed.left;
    !text.is_empty()
        && text.chars().all(|c| c == '_')
        && hang > 0.0
        && width > 0.0
        && placed.top >= line.top - hang
        && placed.bottom <= line.bottom + hang
        && placed.right.min(line.right) - placed.left.max(line.left) >= width / 2.0
}

/// Each read box with whether it lies over a native word that holds its own glyphs, or `None`
/// when a box lies in no native line. A box over a lost glyph or in the gap between words is not
/// over such a word. An underscore run that hangs just outside a line counts as on that line, and
/// as over a word, so that it must show glyph ink. ~keep
fn read_on_native_lines(
    read: &[(String, LineBox)],
    lines: &[xberg_native_pdf::layout::TextLine],
) -> Option<Vec<(LineBox, bool)>> {
    let line_boxes: Vec<LineBox> = lines.iter().map(|line| native_box(line.bbox)).collect();
    let word_boxes: Vec<LineBox> = lines
        .iter()
        .flat_map(|line| &line.words)
        .filter(|word| !word.text.contains(super::super::unmapped_glyphs::is_lost_glyph))
        .map(|word| native_box(word.bbox))
        .collect();
    read.iter()
        .map(|(text, placed)| {
            if line_boxes.iter().any(|line| line.owns(placed)) {
                Some((*placed, word_boxes.iter().any(|native| native.owns(placed))))
            } else {
                line_boxes
                    .iter()
                    .any(|line| is_underscore_hanging_from(text, placed, line))
                    .then_some((*placed, true))
            }
        })
        .collect()
}

/// Half a point: font sizes that differ by less print as one size.
const SIZE_STEP_PT: f32 = 0.5;
/// A tenth of a point: glyphs of one code advance by the same width, and a smaller difference is
/// rounding in the box.
const ADVANCE_STEP_PT: f32 = 0.1;

/// Places of the glyphs the native text lost that stand for one glyph code: the same font, the
/// same printed size and, for a word that is only lost glyphs, the same advance per glyph. Glyphs
/// inside a word with letters cannot be told apart by width and share the key of their font and size.
#[derive(Hash, PartialEq, Eq)]
struct LostGlyphKind<'a> {
    font: &'a str,
    size: i32,
    advance: Option<i32>,
}

impl<'a> LostGlyphKind<'a> {
    fn of(word: &'a xberg_native_pdf::layout::Word, markers: usize) -> Self {
        let alone = word.text.chars().all(super::super::unmapped_glyphs::is_lost_glyph);
        Self {
            font: word.dominant_font.as_str(),
            size: (word.avg_font_size / SIZE_STEP_PT).round() as i32,
            advance: alone.then(|| (word.bbox.width / markers as f32 / ADVANCE_STEP_PT).round() as i32),
        }
    }
}

/// The fewest places of a kind that can show a pattern. One or two places of a font and size say
/// nothing about a glyph code, so such kinds decide a page only together.
const MIN_KIND_PLACES: usize = 3;

/// Whether the read recovers the glyphs the native text lost. A missing Unicode mapping belongs to
/// a glyph code of one font, so every place that shows the glyph is lost the same way, and a read
/// that really recovers the glyph recovers it wherever it stands, as letters or digits. A kind
/// whose places the read sees as text at fewer than half is being misread, not recovered: the
/// unread places outnumber the read ones, which a recovered glyph does not explain. At half or
/// more the misses are ordinary read misses of a recovered glyph; the tie goes to the read
/// because keeping the native text would then discard characters the read supplied. Kinds are
/// judged one by one, never by a tally over the page: a kind of `MIN_KIND_PLACES` or more that the
/// read recovers is text the native layer lacks, and no number of unread symbols elsewhere
/// outweighs it. Kinds of fewer places cannot show a pattern one by one, and one code can split
/// into several of them when its boxes differ in size or advance by a step; they are pooled, and
/// the pool decides the page when it holds `MIN_KIND_PLACES` places or more, or when no larger
/// kind exists. A lone read letter among many unread symbols is a pool of one and decides
/// nothing. ~keep
fn lost_glyphs_recovered_by_read(
    lost_words: &[&xberg_native_pdf::layout::Word],
    is_read_as_text_at: impl Fn(&LineBox) -> bool,
) -> bool {
    let mut kinds: std::collections::HashMap<LostGlyphKind<'_>, (usize, usize)> = std::collections::HashMap::new();
    for word in lost_words {
        let markers = word.text.matches(super::super::unmapped_glyphs::is_lost_glyph).count();
        let (places, read) = kinds.entry(LostGlyphKind::of(word, markers)).or_default();
        *places += markers;
        if is_read_as_text_at(&native_box(word.bbox)) {
            *read += markers;
        }
    }
    let recovered = |&&(places, read): &&(usize, usize)| read * 2 >= places;
    let (large, small): (Vec<_>, Vec<_>) = kinds.values().partition(|(places, _)| *places >= MIN_KIND_PLACES);
    if large.iter().any(recovered) {
        return true;
    }
    let places: usize = small.iter().map(|(places, _)| places).sum();
    let read: usize = small.iter().map(|(_, read)| read).sum();
    (large.is_empty() || places >= MIN_KIND_PLACES) && places > 0 && read * 2 >= places
}

/// `None` when the word holds a mark that is not a glyph; otherwise whether glyph ink shows in it.
/// A read word in the gap between native words that sits on blank paper reads nothing, so it
/// cannot hide native content; over a native word, blank paper means that word's glyphs are not
/// shown, which the caller refuses. ~keep
fn word_ink(
    rasters: &xberg_native_pdf::rendering::TextInkRasters,
    placed: &LineBox,
    media: Rect,
    scale: f32,
) -> Option<bool> {
    let ground = ground_spread(rasters, placed, media, scale)?;
    let glyph_ink = glyph_ink_in(rasters, placed, media, scale);
    (ground < MIN_VISIBLE_CONTRAST && (glyph_ink || ground <= FLAT_GROUND_SPREAD)).then_some(glyph_ink)
}

/// How far the page without its glyphs varies under the box, or `None` when the box holds no pixel.
fn ground_spread(
    rasters: &xberg_native_pdf::rendering::TextInkRasters,
    placed: &LineBox,
    media: Rect,
    scale: f32,
) -> Option<u8> {
    let width = rasters.width as usize;
    let (columns, rows) = pixel_window(rasters.width, rasters.height, placed, media, scale);
    if columns.is_empty() || rows.is_empty() {
        return None;
    }
    let (mut low, mut high) = (u8::MAX, u8::MIN);
    for row in rows {
        for &value in &rasters.without_glyphs[row * width + columns.start..row * width + columns.end] {
            low = low.min(value);
            high = high.max(value);
        }
    }
    Some(high.saturating_sub(low))
}

/// The redrawn rows of the OCR read of `page` (its PDF and index), for the band pass: the one call that both
/// routes that read a page make. A page that is not kept for its band (`band`: the kept pages and the page
/// number) has none: its rows are never paired, and the proof costs two renders. A page with raw margins is
/// not read from its whole raster, so the boxes of its words are not fractions of the page. ~keep
#[cfg(ocr_native)]
pub(super) fn redrawn_rows_of_read(
    page: (&PdfDocument, usize),
    band: (&[u32], u32),
    pdf_options: Option<&crate::core::config::PdfConfig>,
    lines: &[Vec<crate::types::internal::OcrWordBox>],
    max_working_bytes: usize,
    cancelled: &dyn Fn() -> bool,
) -> ahash::AHashSet<String> {
    let (pdf, page_index) = page;
    let (band_kept, page_number) = band;
    if !band_kept.contains(&page_number) || pdf_options.is_some_and(|pdf| pdf.has_nonzero_raw_margins()) {
        return ahash::AHashSet::new();
    }
    redrawn_row_keys(pdf, page_index, lines, max_working_bytes, cancelled)
}

/// The keys of the OCR rows of a page that are a second reading of its text layer, from the words of each row
/// of the read with their boxes as fractions of the page. Each word of such a row reads the layer words under
/// it, one of them with letters where the layer drew marks alone (see [`layer_reading`]), and lies on glyph ink
/// (see [`rows_on_glyph_ink_alone`]). The ink proof costs two renders, so a page with no row that passes the
/// first test is not rendered. A page that is rotated, cropped or offset, or whose two renders fail, gives
/// none. The caller guarantees that the boxes are fractions of the whole page raster of the read: a read that
/// was turned or cut up has none (the lines of the document are empty then). ~keep
pub(super) fn redrawn_row_keys(
    pdf: &PdfDocument,
    page_index: usize,
    lines: &[Vec<crate::types::internal::OcrWordBox>],
    max_working_bytes: usize,
    cancelled: &dyn Fn() -> bool,
) -> ahash::AHashSet<String> {
    let Some(media) = upright_media_box(pdf, page_index) else {
        return ahash::AHashSet::new();
    };
    let Ok(text_lines) = pdf.extract_text_lines(page_index) else {
        return ahash::AHashSet::new();
    };
    let layer = native_words_with_boxes(&text_lines);
    // A word with no box holds zeros, and a box of no area owns no layer word. ~keep
    let placed = |[left, top, right, bottom]: [f32; 4]| LineBox {
        left: left * media.width,
        right: right * media.width,
        top: (1.0 - bottom) * media.height,
        bottom: (1.0 - top) * media.height,
    };
    // A row that does not read the layer holds no box: it is no redrawn row, and it keeps its key out. ~keep
    let rows: Vec<(String, Vec<LineBox>)> = lines
        .iter()
        .map(|line| {
            let text = line.iter().map(|word| &*word.text).collect::<Vec<_>>().join(" ");
            let mut on_marks = false;
            let boxes = line
                .iter()
                .map(|word| {
                    let at = placed(word.bounds);
                    on_marks |= layer_reading(&word.text, &at, &layer)? == LayerReading::OnMarks;
                    Some(at)
                })
                .collect::<Option<Vec<_>>>()
                .filter(|_| on_marks)
                .unwrap_or_default();
            (text, boxes)
        })
        .collect();
    if rows.iter().all(|(_, boxes)| boxes.is_empty()) {
        return ahash::AHashSet::new();
    }
    let Ok(Some(rasters)) = xberg_native_pdf::rendering::render_text_ink_rasters(
        pdf,
        page_index,
        INK_PROOF_DPI,
        max_working_bytes,
        cancelled,
    ) else {
        return ahash::AHashSet::new();
    };
    rows_on_glyph_ink_alone(&rasters, media, rows)
}

/// How a read word reads the layer words under it.
#[derive(Debug, PartialEq)]
enum LayerReading {
    /// Its letters and digits are those of the layer words.
    Spelled,
    /// It holds the letters and digits of the layer words in order, and more where the layer drew marks alone.
    OnMarks,
}

/// How a read word at `at` reads the layer words it owns (see [`LineBox::owns`]), taken left to right, or
/// `None` when it holds letters that the layer does not. A layer word with a character that spells nothing
/// gives `None`: the layer does not hold what the read saw there. A layer word of spaces is no word, so glyphs
/// mapped to spaces are never marks. ~keep
fn layer_reading(read: &str, at: &LineBox, layer: &[(String, LineBox)]) -> Option<LayerReading> {
    let mut under: Vec<&(String, LineBox)> = layer
        .iter()
        .filter(|(text, place)| !text.trim().is_empty() && at.owns(place))
        .collect();
    if under.iter().any(|(text, _)| text.chars().any(is_unspelled)) {
        return None;
    }
    under.sort_by(|a, b| a.1.left.total_cmp(&b.1.left));
    let words: Vec<String> = under.iter().map(|(text, _)| alnum_key(text)).collect();
    let read = alnum_key(read);
    if read == words.concat() {
        return Some(LayerReading::Spelled);
    }
    holds_words_around_marks(&read, &words).then_some(LayerReading::OnMarks)
}

/// Whether `read` is `words` in order with any letters in place of each empty word (a layer word of marks
/// alone): the run before the first marks opens the read, the run after the last marks ends it, and the runs
/// between stand in order. With no marks nothing may be added. ~keep
fn holds_words_around_marks(read: &str, words: &[String]) -> bool {
    let runs: Vec<String> = words.split(String::is_empty).map(<[String]>::concat).collect();
    let [first, between @ .., last] = runs.as_slice() else {
        return false;
    };
    let Some(mut rest) = read
        .strip_prefix(first.as_str())
        .and_then(|rest| rest.strip_suffix(last.as_str()))
    else {
        return false;
    };
    between
        .iter()
        .all(|run| rest.split_once(run.as_str()).map(|(_, after)| rest = after).is_some())
}

/// Whether `c` stands for no letter or mark that the layer can spell: a control character, a private-use code
/// point, or the replacement character of a lost glyph. ~keep
fn is_unspelled(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{FFFD}' | '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{100000}'..='\u{10FFFD}')
}

/// The keys of the rows whose every word lies on glyph ink of the text layer, over a ground that varies by no
/// more than [`FLAT_GROUND_SPREAD`] once the glyphs are left out. Such a row reads nothing that the layer did
/// not draw there. The ground must be flat, not merely below the contrast that [`word_ink`] allows: pen ink
/// too faint for that contrast is still a written word, and a read of it is content. A row with no box has no
/// word to place and is no such row. The result holds a key only when every row of that text passes: the band
/// pass finds a row by its text, so a row of the same text that reads something else keeps the key out. ~keep
pub(super) fn rows_on_glyph_ink_alone(
    rasters: &xberg_native_pdf::rendering::TextInkRasters,
    media: Rect,
    rows: impl IntoIterator<Item = (String, Vec<LineBox>)>,
) -> ahash::AHashSet<String> {
    let scale = INK_PROOF_DPI as f32 / 72.0;
    let mut every_row_passes = ahash::AHashMap::<String, bool>::new();
    for (text, words) in rows {
        let on_ink = !words.is_empty()
            && words.iter().all(|word| {
                ground_spread(rasters, word, media, scale).is_some_and(|ground| ground <= FLAT_GROUND_SPREAD)
                    && glyph_ink_in(rasters, word, media, scale)
            });
        *every_row_passes.entry(super::document::line_key(&text)).or_insert(true) &= on_ink;
    }
    every_row_passes
        .into_iter()
        .filter_map(|(key, passes)| passes.then_some(key))
        .collect()
}

pub(super) fn is_iterator_word(word: &OcrElement) -> bool {
    word.backend_metadata.get("backend").and_then(serde_json::Value::as_str) == Some("tesseract-iterator")
}

pub(super) fn native_box(rect: Rect) -> LineBox {
    LineBox {
        left: rect.x,
        top: rect.y,
        right: rect.x + rect.width,
        bottom: rect.y + rect.height,
    }
}

pub(super) fn ocr_word_in_page_points(word: &OcrElement, raster: (u32, u32), media: Rect) -> Option<LineBox> {
    let OcrBoundingGeometry::Rectangle {
        left,
        top,
        width,
        height,
    } = word.geometry
    else {
        return None;
    };
    let (raster_width, raster_height) = raster;
    let right = left.checked_add(width)?;
    let bottom = top.checked_add(height)?;
    if width == 0 || height == 0 || right > raster_width || bottom > raster_height {
        return None;
    }
    let scale_x = media.width / raster_width as f32;
    let scale_y = media.height / raster_height as f32;
    Some(LineBox {
        left: left as f32 * scale_x,
        right: right as f32 * scale_x,
        top: (raster_height - bottom) as f32 * scale_y,
        bottom: (raster_height - top) as f32 * scale_y,
    })
}

/// These entries describe the detached hOCR run, not extracted document metadata. The mixed merge
/// publishes only the segmentation modes of retained OCR pages from this page-local map.
pub(super) fn has_only_certified_tesseract_text(doc: &InternalDocument) -> bool {
    doc.prebuilt_ocr_elements.is_none() && ocr_page_has_only_plain_payload_with(doc, is_hocr_bookkeeping)
}

/// Whether the page's final structure only cuts a certified Tesseract read into blocks.
pub(super) fn only_segments_certified_tesseract_text(doc: &InternalDocument, read: &str) -> bool {
    doc.prebuilt_ocr_elements.is_none() && ocr_page_only_segments_text_with(doc, read, is_hocr_bookkeeping)
}

/// Whether the page's final structure cuts a certified Tesseract read into blocks and tables
/// without adding anything else (see [`only_segments_certified_tesseract_text`]).
pub(super) fn only_segments_certified_tesseract_text_and_tables(doc: &InternalDocument, read: &str) -> bool {
    doc.prebuilt_ocr_elements.is_none()
        && super::document::ocr_page_only_segments_text_and_tables_with(doc, read, is_hocr_bookkeeping_with_tables)
}

/// Whether the single-page Type0 decision can discard the final OCR payload. ~keep
pub(super) fn single_page_type0_structure_can_yield_to_native(
    doc: Option<&InternalDocument>,
    read: &str,
    collected_tables: &[crate::types::Table],
) -> bool {
    // Cell-only sidecar tables can be absent from the structured document. ~keep
    collected_tables.is_empty()
        && doc.is_none_or(|doc| {
            super::document::plain_ocr_page_can_yield_to_native(doc, read)
                || only_structures_certified_tesseract_text(doc)
        })
}

/// The Type0 shape check may discard text segmentation. It has no cell-level proof
/// that the native layer can replace an OCR table. ~keep
pub(super) fn only_structures_certified_tesseract_text(doc: &InternalDocument) -> bool {
    doc.tables.is_empty()
        && doc.prebuilt_ocr_elements.is_none()
        && super::document::ocr_page_only_structures_text_with(doc, is_hocr_bookkeeping)
}

/// Only for a complete read already certified by `native_text_paints_all_read_ink`: its final
/// structure may omit words, but every retained occurrence and asset must remain certified. ~keep
pub(super) fn uses_only_certified_tesseract_text_and_tables(doc: &InternalDocument, read: &str) -> bool {
    doc.prebuilt_ocr_elements.is_none()
        && super::document::ocr_page_uses_only_read_text_and_tables_with(doc, read, is_hocr_bookkeeping_with_tables)
}

/// Only an admission with a complete native layer may omit words from the final structure.
/// Marker-bearing layers and later ink-only admissions retain exact matching. ~keep
pub(super) fn ink_owned_table_structure_can_yield_to_native(
    doc: &InternalDocument,
    read: &str,
    original_native_layer: Option<&str>,
) -> bool {
    if original_native_layer.is_some_and(|layer| !layer.contains(super::super::unmapped_glyphs::is_lost_glyph)) {
        uses_only_certified_tesseract_text_and_tables(doc, read)
    } else {
        only_segments_certified_tesseract_text_and_tables(doc, read)
    }
}

/// The admission sets the pipeline consults for the final yield decision; the module (and its
/// callers) only compile where `ocr` is on and the target is not wasm32, so the fields need no
/// feature gates. ~keep
pub(super) struct FinalOcrStructureYieldSets<'a> {
    pub(super) native_words_covered_pages: &'a ahash::AHashSet<u32>,
    pub(super) native_ink_owned_pages: &'a ahash::AHashSet<u32>,
    pub(super) native_coverage_layers: Option<&'a std::sync::Arc<ahash::AHashMap<u32, String>>>,
    pub(super) clean_native_ink_pages: &'a std::collections::HashSet<u32>,
    /// Pages whose native layer the Type0 keep rule judged against this same read. ~keep
    pub(super) type0_loss_pages: &'a ahash::AHashSet<u32>,
}

/// The pipeline's final call on whether a `complete_native_pages` member yields its OCR page to the
/// native replacement: plain acceptance first, then the Type0 route, then the words-covered route,
/// then ink ownership — whose clean layer reaches the check only for pages the clean-ink admission
/// accepted. The formula and automatic-preservation gates stay with the pipeline caller. ~keep
pub(super) fn final_ocr_structure_can_yield_to_native(
    page: u32,
    doc: &InternalDocument,
    read: &str,
    sets: FinalOcrStructureYieldSets<'_>,
) -> bool {
    let type0_loss = sets.type0_loss_pages.contains(&page);
    if type0_loss && !doc.tables.is_empty() {
        return false;
    }
    if super::document::plain_ocr_page_can_yield_to_native(doc, read) {
        return true;
    }
    // The Type0 rule judged this read before it was split into blocks and lists. ~keep
    if type0_loss && only_structures_certified_tesseract_text(doc) {
        return true;
    }
    if sets.native_words_covered_pages.contains(&page) {
        return has_only_certified_tesseract_text(doc) && super::document::ocr_elements_follow_text(doc, read);
    }
    if sets.native_ink_owned_pages.contains(&page) {
        let clean_ink_layer = sets
            .native_coverage_layers
            .filter(|_| sets.clean_native_ink_pages.contains(&page))
            .and_then(|layers| layers.get(&page))
            .map(String::as_str);
        return only_segments_certified_tesseract_text(doc, read)
            || ink_owned_table_structure_can_yield_to_native(doc, read, clean_ink_layer);
    }
    false
}

/// The yield decision for a page as the document-global pass left it. That pass only cuts the page's
/// read again, so a page proven before it is not judged on words a second time: only payload the
/// pass added keeps the OCR page. A page without that proof is judged as it is now.
pub(super) fn reshaped_ocr_page_can_yield_to_native(
    page: u32,
    doc: &InternalDocument,
    read: &str,
    proven_before_reshape: bool,
    sets: FinalOcrStructureYieldSets<'_>,
) -> bool {
    (proven_before_reshape
        && super::document::ocr_page_holds_only_text_and_tables_with(doc, is_hocr_bookkeeping_with_tables))
        || final_ocr_structure_can_yield_to_native(page, doc, read, sets)
}

fn is_hocr_bookkeeping_with_tables(key: &str, value: &serde_json::Value) -> bool {
    match key {
        "tables_detected" | "table_count" | "table_rows" | "table_cols" => value.as_u64().is_some(),
        _ => is_hocr_bookkeeping(key, value),
    }
}

fn is_hocr_bookkeeping(key: &str, value: &serde_json::Value) -> bool {
    match key {
        "source_format" => value.as_str() == Some("hocr"),
        "language" => value.as_str().is_some_and(|language| !language.is_empty()),
        PSM => value
            .as_str()
            .and_then(|mode| mode.parse::<u8>().ok())
            .is_some_and(|mode| mode <= 13),
        "mean_text_conf" | "p10_word_conf" | "median_word_conf" => {
            value.as_u64().is_some_and(|confidence| confidence <= 100)
        }
        "word_count" | "low_conf_word_count" | "non_text_block_word_count" => value.as_u64().is_some(),
        "tables_detected" | "table_count" => value.as_u64() == Some(0),
        OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY | OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY => {
            valid_ocr_layout_dimension(value).is_some()
        }
        OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY => {
            value.as_f64().is_some_and(|ratio| (0.0..=1.0).contains(&ratio))
        }
        _ => false,
    }
}

#[cfg(test)]
#[path = "native_word_coverage_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "native_word_coverage_structure_tests.rs"]
mod structure_tests;
