//! Retain rejected-region OCR words that no positioned paragraph occurrence prints.

use ahash::{AHashMap, AHashSet};

use crate::ocr::layout_assembly::RejectedTableRegion;
use crate::pdf::structure::types::{PdfLine, PdfParagraph};
use crate::types::internal::OcrWordBox;
use crate::types::{OcrElement, OcrElementLevel};

type Bounds = [f32; 4];

pub(in crate::extractors::pdf::ocr) struct RejectedTableEvidence<'a> {
    pub elements: &'a [OcrElement],
    pub word_lines: &'a [Vec<OcrWordBox>],
    pub raster: (u32, u32),
}

/// The region indices address the backend elements before projection into the render raster.
/// If the word receipt or the paragraph position is missing, keep the fallback text. ~keep
pub(in crate::extractors::pdf::ocr) fn append_unrecognized_table_fallback_paragraphs(
    paragraphs: &mut Vec<PdfParagraph>,
    regions: &[RejectedTableRegion],
    evidence: Option<RejectedTableEvidence<'_>>,
) {
    if regions.is_empty() {
        return;
    }
    let mut printed = evidence
        .as_ref()
        .map_or_else(AHashMap::new, |evidence| printed_words(paragraphs, evidence));
    let mut seen = AHashSet::new();
    for region in regions {
        let text = match &evidence {
            Some(evidence) => unclaimed_region_text(region, evidence.elements, &mut printed, &mut seen),
            None => region.text.trim().to_owned(),
        };
        if text.is_empty() {
            continue;
        }
        paragraphs.push(fallback_paragraph(text));
    }
}

fn fallback_paragraph(text: String) -> PdfParagraph {
    // Matches the default OCR paragraph size without inventing placement for a recovered block. ~keep
    const DEFAULT_FONT_SIZE: f32 = 12.0;
    PdfParagraph {
        word_count: PdfParagraph::compute_word_count(&text, &[]),
        text,
        lines: Vec::new(),
        dominant_font_size: DEFAULT_FONT_SIZE,
        heading_level: None,
        is_bold: false,
        is_list_item: false,
        is_code_block: false,
        is_formula: false,
        is_page_furniture: false,
        layout_class: None,
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: None,
        block_bbox: None,
    }
}

fn unclaimed_region_text(
    region: &RejectedTableRegion,
    elements: &[OcrElement],
    printed: &mut AHashMap<&str, Vec<Bounds>>,
    seen: &mut AHashSet<usize>,
) -> String {
    let indices = || region.element_lines.iter().flatten().copied();
    if region.element_lines.is_empty()
        || indices().any(|index| elements.get(index).is_none())
        || !region
            .text
            .split_whitespace()
            .eq(indices().flat_map(|index| elements[index].text.split_whitespace()))
    {
        return region.text.trim().to_owned();
    }
    indices()
        .filter(|&index| seen.insert(index))
        .filter_map(|index| {
            let element = &elements[index];
            let text = element.text.trim();
            if text.is_empty() {
                return None;
            }
            let (left, top, width, height) = element.geometry.to_aabb();
            let bounds = [
                left as f32,
                top as f32,
                left as f32 + width as f32,
                top as f32 + height as f32,
            ];
            let covered = element.level == OcrElementLevel::Word
                && valid(bounds)
                && printed.get_mut(text).is_some_and(|placed| claim(placed, bounds));
            (!covered).then_some(text)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn claim(placed: &mut Vec<Bounds>, bounds: Bounds) -> bool {
    let mut matches = placed
        .iter()
        .enumerate()
        .filter(|(_, other)| contains_center(**other, bounds) && contains_center(bounds, **other));
    let Some((index, _)) = matches.next() else {
        return false;
    };
    if matches.next().is_some() {
        return false;
    }
    placed.swap_remove(index);
    true
}

/// Only an unambiguous original read line that still occurs in a positioned output line
/// can supply word claims. Paragraph segments carry line boxes, not individual word boxes. ~keep
fn printed_words<'a>(
    paragraphs: &[PdfParagraph],
    evidence: &RejectedTableEvidence<'a>,
) -> AHashMap<&'a str, Vec<Bounds>> {
    let (width, height) = (evidence.raster.0 as f32, evidence.raster.1 as f32);
    let word_lines = evidence.word_lines;
    let mut by_text: AHashMap<Vec<&str>, Vec<usize>> = AHashMap::new();
    for (index, line) in word_lines.iter().enumerate() {
        if !line.is_empty() && line.iter().all(|word| valid(word.bounds)) {
            by_text
                .entry(line.iter().map(|word| word.text.as_ref()).collect())
                .or_default()
                .push(index);
        }
    }
    let mut used = AHashSet::new();
    let mut printed: AHashMap<&str, Vec<Bounds>> = AHashMap::new();
    for paragraph in paragraphs {
        let text: Vec<_> = paragraph.text.split_whitespace().collect();
        for line in &paragraph.lines {
            let Some(rect) = raster_line_bounds(line, height) else {
                continue;
            };
            let words: Vec<_> = line
                .segments
                .iter()
                .flat_map(|segment| segment.text.split_whitespace())
                .collect();
            if words.is_empty() || !text.windows(words.len()).any(|window| window == words.as_slice()) {
                continue;
            }
            let Some(candidates) = by_text.get(&words) else {
                continue;
            };
            let scale = |word: &OcrWordBox| {
                let [left, top, right, bottom] = word.bounds;
                [left * width, top * height, right * width, bottom * height]
            };
            let mut matching = candidates
                .iter()
                .copied()
                .filter(|&index| word_lines[index].iter().all(|word| contains_center(rect, scale(word))));
            if let Some(index) = matching.next()
                && matching.next().is_none()
                && used.insert(index)
            {
                for word in &word_lines[index] {
                    printed.entry(word.text.as_ref()).or_default().push(scale(word));
                }
            }
        }
    }
    printed
}

fn raster_line_bounds(line: &PdfLine, height: f32) -> Option<Bounds> {
    line.baseline_y?;
    if line
        .segments
        .iter()
        .any(|segment| segment.vertical_writing || segment.rotation_degrees != 0.0)
    {
        return None;
    }
    line.segments
        .iter()
        .map(|segment| {
            [
                segment.x,
                height - segment.y - segment.height,
                segment.x + segment.width,
                height - segment.y,
            ]
        })
        .filter(|bounds| valid(*bounds))
        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

fn valid([left, top, right, bottom]: Bounds) -> bool {
    [left, top, right, bottom].into_iter().all(f32::is_finite) && left < right && top < bottom
}

fn contains_center([left, top, right, bottom]: Bounds, bounds: Bounds) -> bool {
    let x = f32::midpoint(bounds[0], bounds[2]);
    let y = f32::midpoint(bounds[1], bounds[3]);
    left <= x && x < right && top <= y && y < bottom
}
