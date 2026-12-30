use super::*;
use crate::extractors::pdf::reconcile::span_edit::{self, ReadSurfaces};
use crate::extractors::pdf::{ink_probe, unreadable_script};

pub(in crate::extractors::pdf::ocr) fn is_english_read(read: &ExtractedDocument) -> bool {
    matches!(
        &read.metadata.format,
        Some(crate::types::FormatMetadata::Ocr(metadata)) if metadata.language == "eng"
    )
}

fn is_khmer(ch: char) -> bool {
    ('\u{1780}'..='\u{17ff}').contains(&ch)
}

pub(in crate::extractors::pdf::ocr) fn plan_minority_khmer(
    pdf: &PdfDocument,
    page: usize,
    read: &ExtractedDocument,
    limits: &InkProofLimits<'_>,
) -> Option<(Vec<AddedWord>, Option<String>)> {
    let (frame, font, candidates, leading) = painting_candidates(pdf, page, read)?;
    let rasters = xberg_native_pdf::rendering::render_font_ink_rasters(
        pdf,
        page,
        INK_PROOF_DPI,
        limits.max_working_bytes,
        &font,
        limits.cancelled,
    )
    .ok()??;
    let scale = INK_PROOF_DPI as f32 / 72.0;
    let count = candidates.len();
    let additions: Vec<_> = candidates
        .into_iter()
        .filter(|run| !(limits.cancelled)() && glyph_ink_in(&rasters, &run.place, frame.media, scale))
        .filter_map(|run| Some((run.text, frame.to_raster(&run.place)?)))
        .collect();
    (leading.is_none() || additions.len() == count).then_some((additions, leading))
}

pub(in crate::extractors::pdf::ocr) struct MinorityKhmerPlan {
    edits: Vec<SpanEdit>,
    leading: Option<leading_khmer::LeadingKhmerPlan>,
}

impl MinorityKhmerPlan {
    pub(in crate::extractors::pdf::ocr) fn apply(self, read: &mut ExtractedDocument) -> Option<LeadingKhmerRows> {
        span_edit::apply(ReadSurfaces::of(read), self.edits);
        self.leading.map(|leading| leading.apply(read))
    }
}

pub(in crate::extractors::pdf::ocr) fn plan_minority_khmer_edits(
    read: &ExtractedDocument,
    additions: &[AddedWord],
    leading: Option<String>,
    cancelled: &dyn Fn() -> bool,
) -> MinorityKhmerPlan {
    if let Some(source) = leading {
        return MinorityKhmerPlan {
            edits: Vec::new(),
            leading: leading_khmer::plan(read, additions, source, cancelled),
        };
    }
    MinorityKhmerPlan {
        edits: plan_inline_and_blocks(read, additions, cancelled),
        leading: None,
    }
}

fn plan_inline_and_blocks(
    read: &ExtractedDocument,
    additions: &[AddedWord],
    cancelled: &dyn Fn() -> bool,
) -> Vec<SpanEdit> {
    let mut blocks = Vec::new();
    let mut inline = std::collections::BTreeMap::<usize, Vec<_>>::new();
    let page = read.ocr_elements.first().map_or(1, |word| word.page_number);
    for addition in additions {
        let (run, place) = addition;
        if cancelled() {
            break;
        }
        let (left, top, width, height) = *place;
        let area = PixelBox {
            left: i64::from(left),
            top: i64::from(top),
            right: i64::from(left) + i64::from(width),
            bottom: i64::from(top) + i64::from(height),
        };
        if !outside_tables(read, &area) {
            continue;
        }
        match inline_khmer_anchor(read, &area) {
            InlineAnchor::Word(index, after) => inline.entry(index).or_default().push((after, (run.as_str(), *place))),
            InlineAnchor::Ambiguous => {}
            InlineAnchor::Separate => blocks.push((addition, area)),
        }
    }
    let mut edits = inline_run_edits(read, inline);
    if !blocks.is_empty() && !read.content.chars().any(is_khmer) {
        append_block_edits(read, blocks, page, cancelled, &mut edits);
    }
    edits
}

fn append_block_edits(
    read: &ExtractedDocument,
    blocks: Vec<(&AddedWord, PixelBox)>,
    page: u32,
    cancelled: &dyn Fn() -> bool,
    edits: &mut Vec<SpanEdit>,
) {
    // Every block sees earlier edits to the flat text, words and structured elements.
    let mut staged = ExtractedDocument {
        content: read.content.clone(),
        ocr_elements: read.ocr_elements.clone(),
        ocr_internal_document: read.ocr_internal_document.as_ref().map(|doc| {
            let mut staged = crate::types::internal::InternalDocument::new("ocr");
            staged.elements.clone_from(&doc.elements);
            staged
        }),
        ..Default::default()
    };
    span_edit::apply(ReadSurfaces::of(&mut staged), edits.clone());
    let mut text = PageText::of(&staged);
    for ((run, place), area) in blocks {
        if cancelled() {
            break;
        }
        let block = plan_block(&staged, &mut text, run, *place, page, &area);
        span_edit::apply(ReadSurfaces::of(&mut staged), block.clone());
        edits.extend(block);
    }
}

fn plan_block(
    read: &ExtractedDocument,
    text: &mut PageText,
    run: &str,
    place: (u32, u32, u32, u32),
    page: u32,
    area: &PixelBox,
) -> Vec<SpanEdit> {
    if let Some(insertion) = line_insertion(read, text, area) {
        text.insert(run, *area);
        return recovered_text_edits(read, run, place, page, insertion);
    }
    let Some((flat, element, offset)) = shared_line_boundary(read, text, area) else {
        return Vec::new();
    };
    // These words share an element's text without adding separate OCR word boxes.
    for token in run.split_whitespace() {
        text.record_token(token);
    }
    let prefix = format!("{run}\n");
    vec![
        SpanEdit::Text {
            range: flat..flat,
            replacement: prefix.clone(),
        },
        SpanEdit::ElementText {
            element,
            range: offset..offset,
            replacement: prefix,
        },
    ]
}

#[path = "leading_khmer.rs"]
mod leading_khmer;
pub(in crate::extractors::pdf::ocr) use leading_khmer::LeadingKhmerRows;

fn inline_run_edits(
    read: &ExtractedDocument,
    groups: std::collections::BTreeMap<usize, Vec<InlineRun<'_>>>,
) -> Vec<SpanEdit> {
    let mut edits = Vec::new();
    for (word_index, mut runs) in groups {
        runs.sort_by_key(|(after, (_, (left, _, _, _)))| (*after, *left));
        if let Some(edit) = inline_edit(read, word_index, runs) {
            edits.push(edit);
        }
    }
    // Apply from right to left in each surface so original byte and word offsets stay valid.
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.flat));
    let mut changes = Vec::new();
    for edit in &edits {
        changes.push(SpanEdit::Text {
            range: edit.flat..edit.flat + edit.anchor_len,
            replacement: edit.text.clone(),
        });
    }
    if read.ocr_internal_document.is_some() {
        edits.sort_by_key(|edit| std::cmp::Reverse(edit.structured));
        for edit in &edits {
            if let Some((index, offset)) = edit.structured {
                changes.push(SpanEdit::ElementText {
                    element: index,
                    range: offset..offset + edit.anchor_len,
                    replacement: edit.text.clone(),
                });
            }
        }
    }
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.word_index));
    changes.extend(edits.into_iter().map(|edit| SpanEdit::WordRange {
        range: edit.word_index..edit.word_index + 1,
        replacement: edit.words,
    }));
    changes
}

enum InlineAnchor {
    Word(usize, bool),
    Ambiguous,
    Separate,
}

fn inline_khmer_anchor(read: &ExtractedDocument, area: &PixelBox) -> InlineAnchor {
    let mut left = None;
    let mut right = None;
    let mut has_khmer = false;
    let mut overlaps_word = false;
    for (index, word) in read.ocr_elements.iter().enumerate() {
        if word.level != OcrElementLevel::Word || word.text.trim().is_empty() {
            continue;
        }
        let Some(place) = PixelBox::of(word).filter(|place| place.shares_line_with(area)) else {
            continue;
        };
        let after = place.right <= area.left;
        let gap = if after {
            area.left - place.right
        } else {
            place.left - area.right
        };
        has_khmer |= word.text.chars().any(is_khmer) && gap <= area.height() * MAX_LINE_GAP_HEIGHTS;
        if gap < 0 {
            overlaps_word = true;
            continue;
        }
        let side = if after { &mut left } else { &mut right };
        if side.is_none_or(|(best, _)| gap < best) {
            *side = Some((gap, index));
        }
    }
    if !has_khmer {
        return InlineAnchor::Separate;
    }
    if overlaps_word || matches!((left, right), (Some((_, a)), Some((_, b))) if a >= b) {
        return InlineAnchor::Ambiguous;
    }
    match (left, right) {
        (Some((a, index)), Some((b, _))) if a <= b => InlineAnchor::Word(index, true),
        (_, Some((_, index))) => InlineAnchor::Word(index, false),
        (Some((_, index)), None) => InlineAnchor::Word(index, true),
        _ => InlineAnchor::Ambiguous,
    }
}

type InlineRun<'a> = (bool, (&'a str, (u32, u32, u32, u32)));

struct InlineEdit {
    flat: usize,
    structured: Option<(usize, usize)>,
    word_index: usize,
    anchor_len: usize,
    text: String,
    words: Vec<OcrElement>,
}

fn inline_edit(read: &ExtractedDocument, word_index: usize, runs: Vec<InlineRun<'_>>) -> Option<InlineEdit> {
    let elements = Some(read.ocr_elements.as_slice()).filter(|items| !items.is_empty())?;
    let source = elements.get(word_index)?;
    let anchor = source.text.trim();
    if anchor.split_whitespace().count() != 1 {
        return None;
    }
    let occurrences = elements
        .iter()
        .enumerate()
        .filter(|(_, word)| word.level == OcrElementLevel::Word && word.text.trim() == anchor)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let ordinal = occurrences.iter().position(|&index| index == word_index)?;
    let flat_offsets = whole_token_offsets(&read.content, anchor);
    if flat_offsets.len() != occurrences.len() {
        return None;
    }
    if occurrences.len() > 1 && !repeated_anchor_is_one_line(read, elements, &occurrences, &flat_offsets) {
        return None;
    }
    let flat = flat_offsets[ordinal];
    let structured = match &read.ocr_internal_document {
        Some(doc) => {
            let owners = doc
                .elements
                .iter()
                .enumerate()
                .flat_map(|(index, element)| {
                    whole_token_offsets(&element.text, anchor)
                        .into_iter()
                        .map(move |offset| (index, offset))
                })
                .collect::<Vec<_>>();
            if owners.len() != occurrences.len() {
                return None;
            }
            let (index, offset) = owners[ordinal];
            if owners.iter().any(|&(owner, _)| owner != index) {
                return None;
            }
            let element = &doc.elements[index];
            if !intervening_tokens_agree(&read.content, &flat_offsets, &element.text, &owners, anchor.len()) {
                return None;
            }
            let bbox = element.bbox?;
            let source_place = PixelBox::of(source)?;
            if bbox.x0 > source_place.left as f64 || bbox.x1 < source_place.right as f64 {
                return None;
            }
            if runs.iter().any(|(_, (_, (_, top, _, height)))| {
                bbox.y0 >= f64::from(*top) + f64::from(*height) || bbox.y1 <= f64::from(*top)
            }) {
                return None;
            }
            Some((index, offset))
        }
        None => None,
    };
    let mut words = Vec::with_capacity(runs.len() + 1);
    let split = runs.partition_point(|(after, _)| !after);
    words.extend(runs[..split].iter().map(|run| recovered_word(source, run)));
    words.push(source.clone());
    words.extend(runs[split..].iter().map(|run| recovered_word(source, run)));
    let text = words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    Some(InlineEdit {
        flat,
        structured,
        word_index,
        anchor_len: anchor.len(),
        text,
        words,
    })
}

fn intervening_tokens_agree(
    flat_text: &str,
    flat_offsets: &[usize],
    structured_text: &str,
    owners: &[(usize, usize)],
    anchor_len: usize,
) -> bool {
    flat_offsets
        .windows(2)
        .zip(owners.windows(2))
        .all(|(flat, structured)| {
            let flat_between = &flat_text[flat[0] + anchor_len..flat[1]];
            let structured_between = &structured_text[structured[0].1 + anchor_len..structured[1].1];
            flat_between
                .split_whitespace()
                .eq(structured_between.split_whitespace())
        })
}

// Ordinals identify repeats only inside one verified left-to-right line. Across lines or
// structured elements, OCR and rendering can traverse equal-height columns differently.
fn repeated_anchor_is_one_line(
    read: &ExtractedDocument,
    elements: &[OcrElement],
    occurrences: &[usize],
    offsets: &[usize],
) -> bool {
    let Some((&first, &last)) = offsets.first().zip(offsets.last()) else {
        return false;
    };
    if read.content[first..last].contains('\n') {
        return false;
    }
    occurrences.windows(2).zip(offsets.windows(2)).all(|(pair, bounds)| {
        let anchor_len = elements[pair[0]].text.trim().len();
        let between = &read.content[bounds[0] + anchor_len..bounds[1]];
        if !between.split_whitespace().eq(elements[pair[0] + 1..pair[1]]
            .iter()
            .filter(|word| word.level == OcrElementLevel::Word)
            .map(|word| word.text.trim()))
        {
            return false;
        }
        let Some((left, right)) = PixelBox::of(&elements[pair[0]]).zip(PixelBox::of(&elements[pair[1]])) else {
            return false;
        };
        left.shares_line_with(&right)
            && left.right <= right.left
            && right.left - left.right <= left.height().min(right.height()) * MAX_LINE_GAP_HEIGHTS
    })
}

fn recovered_word(source: &OcrElement, (_, (run, (left, top, width, height))): &InlineRun<'_>) -> OcrElement {
    let mut recovered = source.clone();
    recovered.text = (*run).to_owned();
    recovered.geometry = OcrBoundingGeometry::Rectangle {
        left: *left,
        top: *top,
        width: *width,
        height: *height,
    };
    recovered.confidence.recognition = 1.0;
    recovered
        .backend_metadata
        .insert("backend".into(), RECOVERY_BACKEND.into());
    recovered
}

fn whole_token_offsets(content: &str, token: &str) -> Vec<usize> {
    content
        .match_indices(token)
        .filter_map(|(at, found)| {
            (content[..at].chars().next_back().is_none_or(char::is_whitespace)
                && content[at + found.len()..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace))
            .then_some(at)
        })
        .collect()
}

fn line_insertion(read: &ExtractedDocument, text: &PageText, area: &PixelBox) -> Option<(Insertion, Option<usize>)> {
    let mut offset = 0;
    let mut above = None;
    let mut below = None;
    for line in read.content.split_inclusive('\n') {
        let words = line
            .split_whitespace()
            .filter_map(|word| Some((word, text.once(word)?)));
        let mut place = None::<PixelBox>;
        let mut anchor = None;
        for (word, bbox) in words {
            place = Some(place.map_or(bbox, |current| current.union(&bbox)));
            anchor.get_or_insert(word);
        }
        if let (Some(place), Some(anchor)) = (place, anchor) {
            if place.bottom <= area.bottom {
                if below.is_some() {
                    return None;
                }
                above = Some((offset + line.trim_end_matches('\n').len(), anchor));
            } else if place.top >= area.top {
                below.get_or_insert((offset, anchor));
            }
        }
        offset += line.len();
    }
    let (offset, anchor, trailing_break) = match (above, below) {
        (_, Some((offset, anchor))) => (offset, anchor, true),
        (Some((offset, anchor)), None) => (offset, anchor, false),
        _ => return None,
    };
    let position = match &read.ocr_internal_document {
        None => None,
        Some(doc) => {
            let position = reading_position(&doc.elements, area);
            let owner = if trailing_break {
                position
            } else {
                position.checked_sub(1)?
            };
            let element = doc.elements.get(owner)?;
            if !element.text.split_whitespace().any(|word| word == anchor) {
                return None;
            }
            let bbox = element.bbox?;
            if (trailing_break && bbox.y0 < area.bottom as f64) || (!trailing_break && bbox.y1 > area.top as f64) {
                return None;
            }
            Some(position)
        }
    };
    Some((Insertion::Block { offset, trailing_break }, position))
}

// A multiline OCR element can own lines on both sides of a recovered run. In that
// case use the same uniquely located whole line as the insertion boundary on both surfaces.
fn shared_line_boundary(read: &ExtractedDocument, text: &PageText, area: &PixelBox) -> Option<(usize, usize, usize)> {
    let doc = read.ocr_internal_document.as_ref()?;
    let mut offset = 0;
    for line in read.content.split_inclusive('\n') {
        let flat = offset;
        offset += line.len();
        let line = line.trim_end_matches('\n');
        let placed = line
            .split_whitespace()
            .filter_map(|word| text.once(word))
            .reduce(|left, right| left.union(&right));
        if placed.is_none_or(|place| place.top < area.top) {
            continue;
        }
        if read
            .content
            .lines()
            .filter(|candidate| *candidate == line)
            .take(2)
            .count()
            != 1
        {
            return None;
        }
        let mut owners = doc.elements.iter().enumerate().flat_map(|(index, element)| {
            element
                .text
                .match_indices(line)
                .filter(move |(at, found)| {
                    (*at == 0 || element.text.as_bytes()[*at - 1] == b'\n')
                        && element
                            .text
                            .as_bytes()
                            .get(*at + found.len())
                            .is_none_or(|byte| *byte == b'\n')
                })
                .map(move |(offset, _)| (index, offset))
        });
        let (index, offset) = owners.next()?;
        return owners.next().is_none().then_some((flat, index, offset));
    }
    None
}

fn painting_candidates(
    pdf: &PdfDocument,
    page: usize,
    read: &ExtractedDocument,
) -> Option<(Frame, String, Vec<PlacedWord>, Option<String>)> {
    if !pdf.page_image_handles(page).ok()?.is_empty() {
        return None;
    }
    let raster = super::super::document::processed_ocr_layout_dimensions(&read.metadata)?;
    let media = upright_media_box(pdf, page)?;
    if ((raster.0 as f32 / raster.1 as f32) / (media.width / media.height) - 1.0).abs() > MAX_ASPECT_DRIFT {
        return None;
    }
    let (painting, spans) = pdf.extract_painting_text_and_spans(page).ok()?;
    let khmer = minority_transcript(&painting)?;
    let leading = !fragmented_latin_layer(&painting);
    if leading && !corroborated_latin_layer(&painting, &read.content) {
        return None;
    }
    if spans.len() > MAX_LAYER_WORDS {
        return None;
    }
    let ordered = xberg_native_pdf::pipeline::order_page_spans(pdf, page, spans).ok()?;
    let candidates = ordered_khmer_runs(&ordered, &khmer)?;
    let count = candidates.len();
    if leading {
        let last = candidates.last()?.place.top;
        if candidates
            .windows(2)
            .any(|pair| pair[0].place.top < pair[1].place.bottom)
            || ordered.iter().any(|item| {
                item.span.text.chars().any(|ch| !is_khmer(ch) && ch.is_alphanumeric())
                    && item.span.bbox.y + item.span.bbox.height > last
            })
        {
            return None;
        }
    }
    let frame = Frame { raster, media };
    let places: Vec<_> = ordered.iter().map(|item| native_box(item.span.bbox)).collect();
    let mut font = None;
    let mut admitted = Vec::new();
    let mut font_resources = HashMap::new();
    for run in candidates {
        let mut owners = ordered
            .iter()
            .zip(&places)
            .filter(|(_, place)| overlaps(place, &run.place));
        let Some((owner, _)) = owners.next() else { continue };
        if owners.next().is_some() {
            continue;
        }
        let Some(resource) = font_resources
            .entry(owner.span.font_name.as_str())
            .or_insert_with(|| isolated_outline_font_resource(pdf, page, &owner.span.font_name))
            .as_ref()
        else {
            continue;
        };
        let remaining = unmatched_runs(read, &frame, run, &owner.span)?;
        if leading && remaining.len() != 1 {
            return None;
        }
        if remaining.is_empty() {
            continue;
        }
        if font.as_ref().is_some_and(|font| font != resource) {
            return None;
        }
        font.get_or_insert_with(|| resource.clone());
        admitted.extend(remaining);
    }
    (!leading || admitted.len() == count).then_some((frame, font?, admitted, leading.then_some(painting)))
}

fn ordered_khmer_runs(ordered: &[xberg_native_pdf::pipeline::OrderedTextSpan], khmer: &str) -> Option<Vec<PlacedWord>> {
    // Position clustering can rearrange glyphs within a source span when vowel signs
    // and base letters have overlapping advances. Keep each painting span intact.
    let candidates: Vec<_> = ordered
        .iter()
        .filter_map(|ordered| {
            let span = &ordered.span;
            let text = khmer_run(&span.text);
            (!text.is_empty()
                && span.rotation_degrees == 0.0
                && !span.text.chars().any(|ch| ch.is_ascii_alphanumeric()))
            .then(|| PlacedWord {
                text,
                place: native_box(span.bbox),
                confidence: 1.0,
            })
        })
        .collect();
    if candidates.is_empty() || candidates.len() > MAX_ADDITIONS {
        return None;
    }
    if !candidates
        .iter()
        .flat_map(|run| run.text.chars().filter(|ch| is_khmer(*ch)))
        .eq(khmer.chars().filter(|ch| is_khmer(*ch)))
    {
        return None;
    }
    Some(candidates)
}

fn corroborated_latin_layer(painting: &str, ocr_text: &str) -> bool {
    let latin_words = |text: &str| {
        super::super::document::whole_words(text)
            .filter(|word| word.bytes().all(|byte| byte.is_ascii_alphabetic()))
            .collect::<std::collections::HashSet<_>>()
    };
    if !painting.chars().any(xberg_native_pdf::is_lost_glyph_marker) {
        return false;
    }
    let native = latin_words(painting);
    native.len() >= MIN_LOCATED_WORDS && native.is_subset(&latin_words(ocr_text))
}

fn fragmented_latin_layer(painting: &str) -> bool {
    let mut total = 0;
    let mut short = 0;
    for token in painting.split_whitespace() {
        let latin = token.bytes().filter(u8::is_ascii_alphabetic).count();
        if latin != 0 {
            total += 1;
            short += usize::from(latin <= 2);
        }
    }
    total >= 10 && short * 5 >= total * 4
}

fn minority_transcript(painting: &str) -> Option<String> {
    let letters = unreadable_script::script_letters(painting, &["eng".into()])?;
    let [(unreadable_script::Script::Khmer, count)] = letters.uncovered.as_slice() else {
        return None;
    };
    if *count >= letters.covered || *count < 8 {
        return None;
    }
    let khmer: String = painting
        .chars()
        .filter(|ch| is_khmer(*ch) || ch.is_whitespace())
        .collect();
    unreadable_script::is_complete_khmer_retry_witness(&khmer).then_some(khmer)
}

fn isolated_outline_font_resource(pdf: &PdfDocument, page: usize, font: &str) -> Option<String> {
    use xberg_native_pdf::content::{Operator, parse_content_stream};
    let resources = pdf.get_page_resources(page).ok()?;
    let resources = resources.as_dict()?;
    if ["XObject", "Pattern", "ExtGState"]
        .iter()
        .any(|key| resources.contains_key(*key))
    {
        return None;
    }
    let fonts = pdf.resolve_object(resources.get("Font")?).ok()?;
    let mut resource_key = None;
    for (key, value) in fonts.as_dict()? {
        let resolved = pdf.resolve_object(value).ok()?;
        let dictionary = resolved.as_dict()?;
        let base_font = dictionary.get("BaseFont").and_then(|value| value.as_name());
        if key != font && base_font != Some(font) {
            continue;
        }
        if dictionary.get("Subtype")?.as_name()? != "Type0" || resource_key.replace(key.clone()).is_some() {
            return None;
        }
    }
    let data = pdf.get_page_content_shared(page).ok()?;
    let operators = parse_content_stream(&data).ok()?;
    if operators.iter().any(|operator| matches!(operator, Operator::Do { .. })) {
        return None;
    }
    resource_key
}

fn khmer_run(text: &str) -> String {
    text.split_whitespace()
        .map(|word| word.chars().filter(|ch| is_khmer(*ch)).collect::<String>())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn unmatched_runs(
    read: &ExtractedDocument,
    frame: &Frame,
    run: PlacedWord,
    span: &xberg_native_pdf::layout::TextSpan,
) -> Option<Vec<PlacedWord>> {
    let words = Some(read.ocr_elements.as_slice()).filter(|items| !items.is_empty())?;
    if words.len() > MAX_READ_WORDS {
        return None;
    }
    let mut local = Vec::new();
    let mut matched = Vec::new();
    let mut corroborating = 0;
    for word in words
        .iter()
        .filter(|word| word.level == OcrElementLevel::Word && is_iterator_word(word))
    {
        let place = ocr_word_in_page_points(word, frame.raster, frame.media)?;
        if overlaps(&run.place, &place) {
            if word.text.chars().any(is_khmer) {
                matched.push((khmer_run(&word.text), place));
            } else if word.confidence.recognition >= MAX_CORRECTED_CONFIDENCE {
                local.push((word.text.as_str(), place));
            }
        } else if word.text.chars().any(|ch| ch.is_ascii_alphabetic()) {
            corroborating += 1;
        }
    }
    let latin_label = local.iter().any(|(word, place)| {
        let word = word.trim_matches(|ch: char| ch.is_ascii_punctuation());
        if word.len() < 2 || !word.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return false;
        }
        let overlap = run.place.right.min(place.right) - run.place.left.max(place.left);
        let narrower = (run.place.right - run.place.left).min(place.right - place.left);
        word.len() >= 4 || overlap >= narrower * 0.75
    });
    let local_text = local.iter().map(|(word, _)| *word).collect::<Vec<_>>().join(" ");
    if corroborating < MIN_LOCATED_WORDS || latin_label || ink_probe::read_contradicts_layer(&run.text, &local_text) {
        return Some(Vec::new());
    }
    if matched.is_empty() {
        return Some(vec![run]);
    }
    Some(unmatched_occurrences(span, &matched).unwrap_or_default())
}

fn unmatched_occurrences(
    span: &xberg_native_pdf::layout::TextSpan,
    matched: &[(String, LineBox)],
) -> Option<Vec<PlacedWord>> {
    let count = span.text.chars().count();
    if span.char_x_offsets.len() != count || span.char_widths.len() != count {
        return None;
    }
    let chars = span.to_chars();
    let words: Vec<_> = chars
        .split(|glyph| glyph.char.is_whitespace())
        .filter_map(|glyphs| {
            let text: String = glyphs
                .iter()
                .map(|glyph| glyph.char)
                .filter(|ch| is_khmer(*ch))
                .collect();
            let place = glyphs
                .iter()
                .map(|glyph| native_box(glyph.bbox))
                .reduce(|a, b| LineBox {
                    left: a.left.min(b.left),
                    right: a.right.max(b.right),
                    top: a.top.min(b.top),
                    bottom: a.bottom.max(b.bottom),
                })?;
            (!text.is_empty()).then_some(PlacedWord {
                text,
                place,
                confidence: 1.0,
            })
        })
        .collect();
    let mut used = vec![false; words.len()];
    for (text, place) in matched {
        let mut overlapping = words
            .iter()
            .enumerate()
            .filter(|(_, word)| overlaps(place, &word.place));
        let (index, word) = overlapping.next()?;
        if overlapping.next().is_some() || used[index] || word.text != *text {
            return None;
        }
        used[index] = true;
    }
    Some(
        words
            .into_iter()
            .zip(used)
            .filter_map(|(word, used)| (!used).then_some(word))
            .collect(),
    )
}

#[cfg(test)]
#[test]
fn partial_khmer_read_spends_one_of_two_identical_occurrences() {
    let span = xberg_native_pdf::layout::TextSpan {
        text: "ក ក".into(),
        bbox: Rect::new(10.0, 20.0, 30.0, 10.0),
        char_x_offsets: vec![10.0, 20.0, 30.0],
        char_widths: vec![10.0; 3],
        ..Default::default()
    };
    let read = ("ក".to_owned(), native_box(Rect::new(10.0, 20.0, 10.0, 10.0)));
    let remaining = unmatched_occurrences(&span, std::slice::from_ref(&read)).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].text, "ក");
    assert_eq!(remaining[0].place.left, 30.0);
    assert!(unmatched_occurrences(&span, &[read.clone(), read]).is_none());
}

#[cfg(test)]
#[test]
fn separate_khmer_blocks_plan_against_prior_edits_and_stop_at_cancellation() {
    let source = "Before\nAfter";
    let mut document = crate::types::internal::InternalDocument::new("ocr");
    let mut paragraph = InternalElement::text(ElementKind::Paragraph, source, 0);
    paragraph.bbox = Some(crate::types::BoundingBox {
        x0: 0.0,
        y0: 10.0,
        x1: 30.0,
        y1: 90.0,
    });
    document.push_element(paragraph);
    let read = ExtractedDocument {
        content: source.into(),
        ocr_elements: [("Before", 10), ("After", 80)]
            .into_iter()
            .map(|(word, top)| OcrElement {
                text: word.into(),
                geometry: OcrBoundingGeometry::Rectangle {
                    left: 0,
                    top,
                    width: 30,
                    height: 10,
                },
                level: OcrElementLevel::Word,
                ..Default::default()
            })
            .collect(),
        ocr_internal_document: Some(document),
        ..Default::default()
    };
    let additions = [("ក".into(), (0, 35, 30, 10)), ("ខ".into(), (0, 55, 30, 10))];
    for (cancel_after, expected, edit_count) in [(3, "Before\nក\nAfter", 2), (usize::MAX, "Before\nក\nខ\nAfter", 4)]
    {
        let polls = std::cell::Cell::new(0);
        let plan = plan_minority_khmer_edits(&read, &additions, None, &|| {
            let poll = polls.get();
            polls.set(poll + 1);
            poll >= cancel_after
        });
        assert_eq!(polls.get(), 4);
        assert_eq!(plan.edits.len(), edit_count);
        assert_eq!(read.content, source);
        let mut published = read.clone();
        assert!(plan.apply(&mut published).is_none());
        assert_eq!(published.content, expected);
        assert_eq!(published.ocr_internal_document.unwrap().elements[0].text, expected);
        assert_eq!(published.ocr_elements.len(), 2);
    }
}

#[cfg(test)]
#[test]
fn shared_khmer_insertion_cannot_leave_a_repeated_word_as_a_later_anchor() {
    let mut document = crate::types::internal::InternalDocument::new("ocr");
    let mut paragraph = InternalElement::text(ElementKind::Paragraph, "ក\nEnglish", 0);
    paragraph.bbox = Some(crate::types::BoundingBox {
        x0: 0.0,
        y0: 10.0,
        x1: 30.0,
        y1: 90.0,
    });
    document.push_element(paragraph);
    let mut read = ExtractedDocument {
        content: "ក\nEnglish".into(),
        ocr_elements: [("ក", 10), ("English", 80)]
            .into_iter()
            .map(|(word, top)| OcrElement {
                text: word.into(),
                geometry: OcrBoundingGeometry::Rectangle {
                    left: 0,
                    top,
                    width: 30,
                    height: 10,
                },
                level: OcrElementLevel::Word,
                ..Default::default()
            })
            .collect(),
        ocr_internal_document: Some(document),
        ..Default::default()
    };
    let mut text = PageText::of(&read);
    let shared_area = PixelBox {
        left: 0,
        top: 45,
        right: 30,
        bottom: 55,
    };
    let edits = plan_block(&read, &mut text, "ក ខ", (0, 45, 30, 10), 1, &shared_area);
    assert!(matches!(
        edits.as_slice(),
        [SpanEdit::Text { .. }, SpanEdit::ElementText { element: 0, .. }]
    ));
    assert_eq!(read.content, "ក\nEnglish");
    span_edit::apply(ReadSurfaces::of(&mut read), edits);

    assert_eq!(read.content, "ក\nក ខ\nEnglish");
    let document = read.ocr_internal_document.as_ref().unwrap();
    assert_eq!(document.elements[0].text, read.content);
    assert_eq!(read.ocr_elements.len(), 2);
    assert!(text.once("ក").is_none());
    assert!(text.once("ខ").is_none());

    let later_area = PixelBox {
        left: 0,
        top: 0,
        right: 30,
        bottom: 5,
    };
    let (insertion, _) = line_insertion(&read, &text, &later_area).unwrap();
    assert!(matches!(
        insertion,
        Insertion::Block { offset, trailing_break: true } if offset == "ក\nក ខ\n".len()
    ));
}

#[cfg(test)]
fn assert_inline_recovery(
    input: &str,
    words: &[(&str, u32)],
    additions: &[AddedWord],
    expected: &str,
    expected_lefts: &[u32],
) {
    assert_inline_surfaces((input, input), words, additions, (expected, expected), expected_lefts);
}

#[cfg(test)]
fn assert_inline_surfaces(
    (input, structured_input): (&str, &str),
    words: &[(&str, u32)],
    additions: &[AddedWord],
    (expected, structured_expected): (&str, &str),
    expected_lefts: &[u32],
) {
    let mut doc = crate::types::internal::InternalDocument::new("ocr");
    let mut line = InternalElement::text(ElementKind::Paragraph, structured_input.to_owned(), 0);
    line.bbox = Some(crate::types::BoundingBox {
        x0: 0.0,
        y0: 10.0,
        x1: 180.0,
        y1: 30.0,
    });
    doc.push_element(line);
    let mut read = ExtractedDocument {
        content: input.into(),
        ocr_internal_document: Some(doc),
        ocr_elements: words
            .iter()
            .map(|(text, left)| OcrElement {
                text: (*text).into(),
                geometry: OcrBoundingGeometry::Rectangle {
                    left: *left,
                    top: 10,
                    width: 10,
                    height: 20,
                },
                confidence: OcrConfidence {
                    detection: None,
                    recognition: 0.9,
                },
                level: OcrElementLevel::Word,
                rotation: None,
                page_number: 1,
                parent_id: None,
                backend_metadata: Default::default(),
            })
            .collect(),
        ..Default::default()
    };
    let plan = plan_minority_khmer_edits(&read, additions, None, &|| false);
    if input != expected {
        assert!(plan.edits.iter().any(|edit| matches!(edit, SpanEdit::Text { .. })));
        assert!(
            plan.edits
                .iter()
                .any(|edit| matches!(edit, SpanEdit::ElementText { .. }))
        );
        assert!(plan.edits.iter().any(|edit| matches!(edit, SpanEdit::WordRange { .. })));
    } else {
        assert!(plan.edits.is_empty());
    }
    assert_eq!(read.content, input);
    assert_eq!(
        read.ocr_internal_document.as_ref().unwrap().elements[0].text,
        structured_input
    );
    assert_eq!(read.ocr_elements.len(), words.len());
    assert!(plan.apply(&mut read).is_none());
    assert_eq!(read.content, expected);
    let document = read.ocr_internal_document.as_ref().unwrap();
    assert_eq!(document.elements.len(), 1);
    assert_eq!(document.elements[0].text, structured_expected);
    let lefts: Vec<_> = read
        .ocr_elements
        .iter()
        .map(|word| {
            let OcrBoundingGeometry::Rectangle { left, .. } = word.geometry else {
                panic!("expected rectangle")
            };
            left
        })
        .collect();
    assert_eq!(lefts, expected_lefts);
    if input == expected && structured_input == structured_expected {
        let unchanged = read.ocr_elements.iter().map(|word| word.text.as_str());
        assert!(unchanged.eq(words.iter().map(|(text, _)| *text)));
    }
}

#[cfg(test)]
#[test]
fn inline_plan_keeps_original_offsets_until_applied() {
    let mut doc = crate::types::internal::InternalDocument::new("ocr");
    let mut line = InternalElement::text(ElementKind::Paragraph, "ក English ខ".to_owned(), 0);
    line.bbox = Some(crate::types::BoundingBox {
        x0: 0.0,
        y0: 10.0,
        x1: 180.0,
        y1: 30.0,
    });
    doc.push_element(line);
    let mut read = ExtractedDocument {
        content: "ក English ខ".into(),
        ocr_internal_document: Some(doc),
        ocr_elements: [("ក", 20), ("English", 45), ("ខ", 80)]
            .into_iter()
            .map(|(text, left)| OcrElement {
                text: text.into(),
                geometry: OcrBoundingGeometry::Rectangle {
                    left,
                    top: 10,
                    width: 10,
                    height: 20,
                },
                confidence: OcrConfidence {
                    detection: None,
                    recognition: 0.9,
                },
                level: OcrElementLevel::Word,
                rotation: None,
                page_number: 1,
                parent_id: None,
                backend_metadata: Default::default(),
            })
            .collect(),
        ..Default::default()
    };
    let groups = [
        (0, vec![(true, ("គ", (35, 10, 10, 20)))]),
        (2, vec![(false, ("ឃ", (65, 10, 10, 20)))]),
    ]
    .into_iter()
    .collect();
    let edits = inline_run_edits(&read, groups);
    assert_eq!(read.content, "ក English ខ");
    assert_eq!(
        read.ocr_internal_document.as_ref().unwrap().elements[0].text,
        read.content
    );
    assert_eq!(read.ocr_elements.len(), 3);
    span_edit::apply(ReadSurfaces::of(&mut read), edits);
    assert_eq!(read.content, "ក គ English ឃ ខ");
    assert_eq!(
        read.ocr_internal_document.as_ref().unwrap().elements[0].text,
        read.content
    );
    assert_eq!(
        read.ocr_elements
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>(),
        ["ក", "គ", "English", "ឃ", "ខ"]
    );
}

#[cfg(test)]
#[test]
fn missing_khmer_occurrence_is_published_inline_in_both_surfaces() {
    assert_inline_recovery(
        "Before ក after",
        &[("ក", 30)],
        &[
            ("ក".into(), (60, 10, 10, 20)),
            ("ក".into(), (45, 10, 10, 20)),
            ("ក".into(), (15, 10, 10, 20)),
        ],
        "Before ក ក ក ក after",
        &[15, 30, 45, 60],
    );
}

#[cfg(test)]
#[test]
fn missing_middle_khmer_repeat_uses_the_original_occurrence_position() {
    assert_inline_recovery(
        "Before ក ក after",
        &[("ក", 20), ("ក", 80)],
        &[("ក".into(), (50, 10, 10, 20))],
        "Before ក ក ក after",
        &[20, 50, 80],
    );
}

#[cfg(test)]
#[test]
fn located_english_word_keeps_its_place_between_khmer_occurrences() {
    assert_inline_recovery(
        "Before ក English ខ after",
        &[("ក", 20), ("English", 45), ("ខ", 120)],
        &[("ក".into(), (65, 10, 10, 20))],
        "Before ក English ក ខ after",
        &[20, 45, 65, 120],
    );
}

#[cfg(test)]
#[test]
fn same_height_columns_with_repeated_words_do_not_share_an_inline_anchor() {
    let mut doc = crate::types::internal::InternalDocument::new("ocr");
    for (text, x0, x1) in [("Right ក", 120.0, 190.0), ("Left ក", 0.0, 100.0)] {
        let mut paragraph = InternalElement::text(ElementKind::Paragraph, text.to_owned(), 0);
        paragraph.bbox = Some(crate::types::BoundingBox {
            x0,
            y0: 10.0,
            x1,
            y1: 30.0,
        });
        doc.push_element(paragraph);
    }
    let mut read = ExtractedDocument {
        content: "Right ក\n\nLeft ក".into(),
        ocr_internal_document: Some(doc),
        ocr_elements: [20, 150]
            .into_iter()
            .map(|left| OcrElement {
                text: "ក".into(),
                geometry: OcrBoundingGeometry::Rectangle {
                    left,
                    top: 10,
                    width: 10,
                    height: 20,
                },
                confidence: OcrConfidence {
                    detection: None,
                    recognition: 0.9,
                },
                level: OcrElementLevel::Word,
                rotation: None,
                page_number: 1,
                parent_id: None,
                backend_metadata: Default::default(),
            })
            .collect(),
        ..Default::default()
    };
    let plan = plan_minority_khmer_edits(&read, &[("ខ".into(), (40, 10, 10, 20))], None, &|| false);
    assert!(plan.edits.is_empty());
    assert!(plan.apply(&mut read).is_none());
    assert_eq!(read.content, "Right ក\n\nLeft ក");
    let elements = &read.ocr_internal_document.as_ref().unwrap().elements;
    assert_eq!(
        elements.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
        ["Right ក", "Left ក"]
    );
    assert_eq!(read.ocr_elements.len(), 2);
}

#[cfg(test)]
#[test]
fn repeated_khmer_anchor_abstains_when_structured_intervening_words_disagree() {
    assert_inline_surfaces(
        ("ក English ក", "ក ក English"),
        &[("ក", 20), ("English", 45), ("ក", 80)],
        &[("ខ".into(), (65, 10, 10, 20))],
        ("ក English ក", "ក ក English"),
        &[20, 45, 80],
    );
    assert_inline_recovery(
        "ក English ក",
        &[("ក", 20), ("English", 45), ("ក", 80)],
        &[("ខ".into(), (65, 10, 10, 20))],
        "ក English ខ ក",
        &[20, 45, 65, 80],
    );
}
