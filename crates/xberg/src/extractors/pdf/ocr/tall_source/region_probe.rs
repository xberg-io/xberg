//! Two bounded source reads of an already certified region. Selection remains with the caller.

use super::{
    Attempt, STRIP_OCR, indexed::IndexedSource, ordered::BoxPx, region_reconciliation::RegionBox, wait_for_cancel,
};
use crate::core::config::OcrConfig;
use crate::plugins::{OcrBackend, OcrPageRead};
use crate::types::OcrElementLevel;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const PAD: u32 = 16;
const MAX_PAIR_PIXELS: u32 = 256 * 1024;
const MAX_READ_WORDS: usize = 64;

pub(super) struct RegionWord {
    pub(super) text: String,
    pub(super) bounds: RegionBox,
    pub(super) confidence: f64,
}

struct Crop {
    region: RegionBox,
    dimensions: (u32, u32),
    pad: u32,
    preserve_samples: bool,
}

impl Crop {
    fn new(region: RegionBox, column: RegionBox) -> Option<Self> {
        Self::with_padding(region, column, PAD)
    }

    fn with_padding(region: RegionBox, column: RegionBox, pad: u32) -> Option<Self> {
        if !column.contains(region) {
            return None;
        }
        let width = (region.right - region.left).checked_add(pad * 2)?;
        let height = (region.bottom - region.top).checked_add(pad * 2)?;
        (width.checked_mul(height)?.checked_mul(2)? <= MAX_PAIR_PIXELS).then_some(Self {
            region,
            dimensions: (width, height),
            pad,
            preserve_samples: false,
        })
    }

    fn project(&self, bounds: BoxPx) -> Option<RegionBox> {
        let region = RegionBox {
            left: self.region.left.checked_add(bounds.x0.checked_sub(self.pad)?)?,
            top: self.region.top.checked_add(bounds.y0.checked_sub(self.pad)?)?,
            right: self.region.left.checked_add(bounds.x1.checked_sub(self.pad)?)?,
            bottom: self.region.top.checked_add(bounds.y1.checked_sub(self.pad)?)?,
        };
        self.region.contains(region).then_some(region)
    }
}

fn read_words(page_read: &OcrPageRead, crop: &Crop, psm: i32) -> Option<Vec<RegionWord>> {
    let read = &page_read.document;
    let (dimensions, read_psm) = match read.ocr_read_receipt {
        Some(receipt) => (receipt.processed_size, receipt.psm),
        None => (
            // Legacy metadata can supply positive integral JSON floats when the plugin omitted its size. ~keep
            page_read
                .processed_size
                .or_else(|| super::super::document::processed_ocr_layout_dimensions(&read.metadata)),
            page_read.psm,
        ),
    };
    let dimensions = dimensions.filter(|&(width, height)| width > 0 && height > 0)?;
    if read_psm != Some(psm)
        || dimensions != crop.dimensions
        || !crate::ocr_metadata_keys::is_clean_read(&read.processing_warnings)
        || !read.tables.is_empty()
        || !read.formulas.is_empty()
    {
        return None;
    }
    let words: Vec<_> = Some(read.ocr_elements.as_slice())
        .filter(|items| !items.is_empty())?
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word)
        .take(MAX_READ_WORDS + 1)
        .map(|word| {
            let bounds = crop.project(BoxPx::read(word, crop.dimensions)?)?;
            Some(RegionWord {
                text: word.text.clone(),
                bounds,
                confidence: word.confidence.recognition * 100.0,
            })
        })
        .collect::<Option<_>>()?;
    let count = usize::try_from(crate::ocr_receipt::selected_word_count(read)?).ok()?;
    (!words.is_empty() && words.len() <= MAX_READ_WORDS && words.len() == count).then_some(words)
}

fn probe_config(plugins: &crate::plugins::set::PluginSet, config: &OcrConfig, dpi: f64, limit: usize) -> OcrConfig {
    let mut probe = super::augmentation::tile_config(plugins, config, dpi);
    let mut tess = probe.tesseract_config.take().unwrap_or_default();
    tess.enable_table_detection = false;
    probe.auto_rotate = Some(false);
    probe.preprocessing = Some(crate::types::ImagePreprocessingConfig {
        target_dpi: dpi as i32,
        deskew: false,
        ..Default::default()
    });
    probe.tesseract_config = Some(tess);
    let mut options = probe
        .backend_options
        .take()
        .and_then(|options| match options {
            serde_json::Value::Object(options) => Some(options),
            _ => None,
        })
        .unwrap_or_default();
    options.remove("source_region_reconciliation");
    options.remove("source_region_recovery");
    options.insert("use_cache".into(), serde_json::Value::Bool(false));
    probe.backend_options = Some(serde_json::Value::Object(options));
    probe.security_limits.get_or_insert_default().max_content_size = limit;

    probe
}

fn agree(left: &[RegionWord], right: &[RegionWord]) -> bool {
    left.len() == right.len()
        && !left.is_empty()
        && left.iter().zip(right).all(|(a, b)| {
            a.text == b.text
                && a.bounds.intersects(b.bounds)
                && (85.0..=100.0).contains(&a.confidence)
                && (85.0..=100.0).contains(&b.confidence)
        })
}

pub(super) fn anchored_ink_edge(words: &[RegionBox], components: &[std::ops::Range<u32>]) -> bool {
    const MIN_EXTENSION: u32 = 8;
    let Some(last) = words.len().checked_sub(1).filter(|&last| last >= 2) else {
        return false;
    };
    let owned = |index: usize, component: &std::ops::Range<u32>| {
        let overlaps = |word: &RegionBox| component.start < word.right && word.left < component.end;
        overlaps(&words[index]) && words.iter().filter(|word| overlaps(word)).count() == 1
    };
    [(0, [1, 2]), (last, [last - 1, last - 2])]
        .into_iter()
        .any(|(edge, anchors)| {
            anchors
                .into_iter()
                .all(|anchor| components.iter().filter(|c| owned(anchor, c)).count() == 1)
                && components.iter().any(|component| {
                    owned(edge, component)
                        && (words[edge].left.saturating_sub(component.start) >= MIN_EXTENSION
                            || component.end.saturating_sub(words[edge].right) >= MIN_EXTENSION)
                })
        })
}

pub(super) fn same_line(a: RegionBox, b: RegionBox) -> bool {
    let height = (a.bottom - a.top).min(b.bottom - b.top);
    let shared = a.bottom.min(b.bottom).saturating_sub(a.top.max(b.top));
    height > 0 && shared >= height.div_ceil(2) && b.left >= a.right && b.left - a.right <= height.saturating_mul(3)
}

pub(super) fn discover_anchored_regions(
    source: &IndexedSource,
    words: &[RegionBox],
    protected: &[RegionBox],
    call_limit: usize,
) -> Option<Vec<(std::ops::Range<usize>, RegionBox)>> {
    if words.len() > 1024 || protected.len() > 1024 {
        return None;
    }
    if words.iter().any(|word| {
        word.left >= word.right || word.top >= word.bottom || word.right > source.width || word.bottom > source.height
    }) {
        return None;
    }
    let mut candidates = Vec::new();
    let mut start = 0;
    for run in words.chunk_by(|a, b| same_line(*a, *b)) {
        let indices = start..start + run.len();
        start = indices.end;
        if run.len() < 3 {
            continue;
        }
        if let Some(region) = anchored_region(source, run, protected)? {
            candidates.push((indices, region));
            if candidates.len().checked_mul(2)? > call_limit {
                return None;
            }
        }
    }
    Some(candidates)
}

fn anchored_region(source: &IndexedSource, run: &[RegionBox], protected: &[RegionBox]) -> Option<Option<RegionBox>> {
    let first = *run.first()?;
    let mut hull = first;
    let (mut band_top, mut band_bottom) = (first.top, first.bottom);
    for &word in run {
        hull.left = hull.left.min(word.left);
        hull.right = hull.right.max(word.right);
        hull.top = hull.top.min(word.top);
        hull.bottom = hull.bottom.max(word.bottom);
        band_top = band_top.max(word.top);
        band_bottom = band_bottom.min(word.bottom);
    }
    if protected.iter().any(|&region| hull.intersects(region)) || band_top >= band_bottom {
        return Some(None);
    }
    let edge_ink = |word: RegionBox| -> Option<bool> {
        let left = RegionBox {
            left: word.left.saturating_sub(4),
            right: word.left,
            ..word
        };
        let right = RegionBox {
            left: word.right,
            right: word.right.saturating_add(4).min(source.width),
            ..word
        };
        for strip in [left, right] {
            if strip.left < strip.right && !source.line_ink_components(strip)?.is_empty() {
                return Some(true);
            }
        }
        Some(false)
    };
    if !edge_ink(first)? && !edge_ink(*run.last()?)? {
        return Some(None);
    }
    let strip = RegionBox {
        left: hull.left.saturating_sub(40),
        top: band_top.saturating_sub(2),
        right: hull.right.saturating_add(40).min(source.width),
        bottom: band_bottom.saturating_add(2).min(source.height),
    };
    let components = source.line_ink_components(strip)?;
    if !anchored_ink_edge(run, &components) {
        return Some(None);
    }
    for component in components {
        if run
            .iter()
            .filter(|word| component.start < word.right && word.left < component.end)
            .count()
            == 1
        {
            hull.left = hull.left.min(component.start);
            hull.right = hull.right.max(component.end);
        }
    }
    let crop = RegionBox {
        left: hull.left.checked_sub(1)?,
        top: hull.top.checked_sub(2)?,
        right: hull.right.checked_add(1)?,
        bottom: hull.bottom.checked_add(2)?,
    };
    if protected.iter().any(|&region| crop.intersects(region)) {
        return Some(None);
    }
    Some(Some(crop))
}

type SourceEdit = (usize, String, String);

pub(super) fn heading_column(source: &IndexedSource, words: [RegionBox; 2]) -> Option<(RegionBox, RegionBox)> {
    let [a, b] = words;
    let bounds = RegionBox {
        left: a.left,
        top: a.top.min(b.top),
        right: b.right,
        bottom: a.bottom.max(b.bottom),
    };
    let column = source.source_line_column(bounds)?;
    if !column.contains(a) || !column.contains(b) {
        return None;
    }
    Crop::new(bounds, column)?;
    source.certify_line_ink(bounds, column)?;
    Some((bounds, column))
}

pub(super) fn discover_isolated_headings(
    source: &IndexedSource,
    words: &[RegionBox],
    call_limit: usize,
) -> Option<Vec<(std::ops::Range<usize>, RegionBox)>> {
    let mut index = 0;
    let mut regions = Vec::new();
    for run in words.chunk_by(|a, b| same_line(*a, *b)) {
        let start = index;
        index += run.len();
        let [a, b] = run else { continue };
        if let Some((bounds, _)) = heading_column(source, [*a, *b]) {
            regions.push((start..index, bounds));
            if regions.len().checked_mul(2)? > call_limit {
                return None;
            }
        }
    }
    Some(regions)
}

pub(super) struct PairReservation<'a> {
    budget: &'a AtomicUsize,
    unused: usize,
}

impl<'a> PairReservation<'a> {
    fn reserve(budget: &'a AtomicUsize) -> Option<Self> {
        budget
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |remaining| {
                remaining.checked_sub(2)
            })
            .ok()?;
        Some(Self { budget, unused: 2 })
    }
}

impl Drop for PairReservation<'_> {
    fn drop(&mut self) {
        self.budget.fetch_add(self.unused, Ordering::Relaxed);
    }
}

fn owns_exact_projection(
    projection: &crate::types::formats::RetainedHocrProjection,
    id: usize,
    expected: &str,
) -> bool {
    let mut ranges = projection.ranges.iter().filter(|(owner, _)| *owner == id);
    ranges
        .next()
        .is_some_and(|(_, bytes)| projection.text.get(bytes.clone()) == Some(expected))
        && ranges.next().is_none()
}

fn discover_collapsed_line(
    source: &IndexedSource,
    read: &crate::types::formats::RetainedHocrRead,
    words: &[RegionBox],
) -> Option<(usize, RegionBox)> {
    let document = read.plain_document.as_ref()?;
    // Table-free pages obtain their byte range from the final Plain renderer. ~keep
    let inline_page = read.inline_page.as_ref();
    if words.len() > 1024 {
        return None;
    }
    let frame = RegionBox {
        left: 0,
        top: 0,
        right: source.width,
        bottom: source.height,
    };
    let mut candidate = None;
    for (index, (word, &region)) in read.occurrences.iter().zip(words).enumerate() {
        let [left, top, right, bottom] = word.bounds;
        let height = bottom - top;
        if height > 4 || right - left < 3 * height {
            continue;
        }
        let expected = read.transcript.get(word.transcript_bytes.clone())?;
        if expected.is_empty() || !expected.bytes().all(|byte| byte.is_ascii_punctuation()) {
            continue;
        }
        if words
            .iter()
            .enumerate()
            .any(|(other, &bounds)| other != index && region.top < bounds.bottom && bounds.top < region.bottom)
        {
            continue;
        }
        let perimeter = source.certify_line_ink(region, frame).is_some();
        let document_owner = owns_exact_projection(document, word.id, expected);
        let page_owner = inline_page.is_none_or(|page| owns_exact_projection(page, word.id, expected));
        tracing::trace!(
            index,
            region = ?[region.left, region.top, region.right, region.bottom],
            perimeter,
            document_owner,
            page_owner,
            "undersampled line candidate"
        );
        if !perimeter || !document_owner || !page_owner {
            continue;
        }
        let Some(column) = source.source_line_column(region) else {
            continue;
        };
        if candidate.replace((index, column)).is_some() {
            return None;
        }
    }
    candidate
}

pub(super) fn collapsed_read_covers_ink(source: &IndexedSource, region: RegionBox, words: &[RegionWord]) -> bool {
    if words.len() < 2 || !words.windows(2).all(|pair| same_line(pair[0].bounds, pair[1].bounds)) {
        return false;
    }
    // Native antialiasing can leave foreground one sample outside a Tesseract box. ~keep
    const BBOX_TOLERANCE: u32 = 1;
    let covered: Vec<_> = words
        .iter()
        .map(|word| {
            let bounds = word.bounds;
            RegionBox {
                left: bounds.left.saturating_sub(BBOX_TOLERANCE).max(region.left),
                top: bounds.top.saturating_sub(BBOX_TOLERANCE).max(region.top),
                right: bounds.right.saturating_add(BBOX_TOLERANCE).min(region.right),
                bottom: bounds.bottom.saturating_add(BBOX_TOLERANCE).min(region.bottom),
            }
        })
        .collect();
    source.line_ink_fully_covered(region, &covered)
}

pub(super) async fn scan_collapsed_line(
    attempt: &Attempt<'_>,
    source: &IndexedSource,
    (backend, config): (&Arc<dyn OcrBackend>, &OcrConfig),
    read: &crate::types::formats::RetainedHocrRead,
    budget: &AtomicUsize,
) -> crate::Result<Option<SourceEdit>> {
    let Some(words) = read
        .occurrences
        .iter()
        .map(|word| source.native_bounds(read.dimensions, word.bounds))
        .collect::<Option<Vec<_>>>()
    else {
        tracing::trace!("undersampled line declined unmappable selected word");
        return Ok(None);
    };
    let Some((index, column)) = discover_collapsed_line(source, read, &words) else {
        return Ok(None);
    };
    let region = words[index];
    let Some(mut reservation) = PairReservation::reserve(budget) else {
        return Ok(None);
    };
    tracing::trace!(
        page = attempt.page + 1,
        index,
        "optional OCR selected isolated undersampled line"
    );
    let Some(mut crop) = Crop::new(region, column) else {
        return Ok(None);
    };
    crop.preserve_samples = true;
    let Some([primary, check]) = read_crop_pair(attempt, source, backend, config, crop, Some(&mut reservation)).await?
    else {
        tracing::trace!(page = attempt.page + 1, "undersampled line declined crop agreement");
        return Ok(None);
    };
    let primary_complete = collapsed_read_covers_ink(source, region, &primary);
    let check_complete = collapsed_read_covers_ink(source, region, &check);
    tracing::trace!(primary_complete, check_complete, counts = ?[primary.len(), check.len()],
        "undersampled line crop coverage");
    if !primary_complete
        || !check_complete
        || !primary
            .iter()
            .any(|word| word.text.bytes().any(|byte| byte.is_ascii_alphabetic()))
    {
        return Ok(None);
    }
    let owner = &read.occurrences[index];
    let Some(expected) = read.transcript.get(owner.transcript_bytes.clone()) else {
        return Ok(None);
    };
    let replacement = primary
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    tracing::trace!(
        page = attempt.page + 1,
        owner = owner.id,
        "undersampled line qualified source edit"
    );
    Ok(Some((owner.id, expected.to_owned(), replacement)))
}

pub(super) async fn scan_selected_inventory(
    attempt: &Attempt<'_>,
    source: &IndexedSource,
    backend: &Arc<dyn OcrBackend>,
    ocr: &OcrConfig,
    selected: &crate::types::ExtractedDocument,
    (read, budget): (&crate::types::formats::RetainedHocrRead, &AtomicUsize),
    heading_only: bool,
) -> crate::Result<Option<Vec<SourceEdit>>> {
    let native = |bounds| source.native_bounds(read.dimensions, bounds);
    let Some(words) = read
        .occurrences
        .iter()
        .map(|word| native(word.bounds))
        .collect::<Option<Vec<_>>>()
    else {
        tracing::trace!("anchored OCR discovery declined an unmappable selected word");
        return Ok(None);
    };
    let Some(tables) = selected
        .tables
        .iter()
        .map(|table| {
            let b = table.bounding_box.as_ref()?;
            let coordinates = [b.x0.floor(), b.y0.floor(), b.x1.ceil(), b.y1.ceil()];
            if coordinates
                .iter()
                .any(|&value| !value.is_finite() || value < 0.0 || value > f64::from(u32::MAX))
            {
                return None;
            }
            native(coordinates.map(|value| value as u32))
        })
        .collect::<Option<Vec<_>>>()
    else {
        tracing::trace!("anchored OCR discovery declined an unmappable table");
        return Ok(None);
    };
    let heading = tables.is_empty() && read.inline_page.is_none();
    if heading_only && !heading {
        return Ok(None);
    }
    let discovered = if heading {
        discover_isolated_headings(source, &words, attempt.max_strips)
    } else {
        discover_anchored_regions(source, &words, &tables, attempt.max_strips)
    };
    let Some(regions) = discovered else {
        tracing::trace!(
            words = words.len(),
            "anchored OCR discovery could not enumerate within budget"
        );
        return Ok(None);
    };
    tracing::trace!(
        words = words.len(),
        regions = regions.len(),
        calls = regions.len() * 2,
        "anchored OCR discovery enumerated selected inventory"
    );
    let frame = RegionBox {
        left: 0,
        top: 0,
        right: source.width,
        bottom: source.height,
    };
    let mut replacement = None;
    let mut ambiguous = false;
    for (stock, region) in regions {
        let tighter = RegionBox {
            top: words[stock.clone()]
                .iter()
                .map(|word| word.top)
                .min()
                .unwrap_or(region.top),
            bottom: words[stock.clone()]
                .iter()
                .map(|word| word.bottom)
                .max()
                .unwrap_or(region.bottom),
            ..region
        };
        let region = source
            .certify_line_ink(region, frame)
            .or_else(|| source.certify_line_ink(tighter, frame));
        let Some(region) = region else {
            tracing::trace!(?stock, "anchored OCR discovery declined candidate perimeter");
            continue;
        };
        let column = source.source_line_column(region);
        let Some(column) = column else {
            tracing::trace!(?stock, "anchored OCR discovery declined source column");
            continue;
        };
        let Some(mut reservation) = PairReservation::reserve(budget) else {
            tracing::trace!(page = attempt.page + 1, "optional region OCR document budget exhausted");
            return Ok(None);
        };
        let Some(reads) = read_pair(attempt, source, backend, ocr, region, column, Some(&mut reservation)).await?
        else {
            continue;
        };
        let originals: Vec<_> = read.occurrences[stock.clone()]
            .iter()
            .zip(&words[stock.clone()])
            .filter_map(|(word, &bounds)| {
                Some(super::region_reconciliation::StockWord {
                    transcript_bytes: Some(word.transcript_bytes.clone()),
                    text: read.transcript.get(word.transcript_bytes.clone())?,
                    bounds,
                })
            })
            .collect();
        if originals.len() != stock.len() {
            continue;
        }
        let protected: Vec<_> = words
            .iter()
            .enumerate()
            .filter_map(|(index, &word)| (!stock.contains(&index)).then_some(word))
            .chain(tables.iter().copied())
            .collect();
        let [a, b] = reads.each_ref().map(|words| {
            words
                .iter()
                .map(|word| super::region_reconciliation::SourceWord {
                    text: word.text.as_str(),
                    bounds: word.bounds,
                    confidence: word.confidence,
                })
                .collect::<Vec<_>>()
        });
        let Some(edits) = super::region_reconciliation::plan_line_edits(
            &read.transcript,
            region,
            column,
            &originals,
            [&a, &b],
            &protected,
        ) else {
            continue;
        };
        if heading {
            if edits.len() != 2 {
                continue;
            }
        } else {
            let [edit] = edits.as_slice() else { continue };
            if edit.selection_index != 0 && edit.selection_index + 1 != stock.len() {
                continue;
            }
        }
        let edits: Vec<_> = edits
            .into_iter()
            .map(|edit| {
                let id = read.occurrences[stock.start + edit.selection_index].id;
                (id, edit.expected.to_owned(), edit.replacement.to_owned())
            })
            .collect();
        if !edits.iter().all(|(id, _, _)| {
            let owns = |projection: &crate::types::formats::RetainedHocrProjection| {
                projection.ranges.iter().filter(|(owner, _)| owner == id).count() == 1
            };
            read.plain_document.as_ref().is_some_and(owns) && (heading || read.inline_page.as_ref().is_some_and(owns))
        }) {
            continue;
        }
        if replacement.replace(edits).is_some() {
            ambiguous = true;
        }
    }
    if ambiguous || replacement.is_some() || tables.is_empty() || read.inline_page.is_none() {
        return Ok(if ambiguous { None } else { replacement });
    }
    scan_full_line(attempt, source, backend, ocr, read, &words, &tables, budget).await
}

#[allow(clippy::too_many_arguments)]
async fn scan_full_line(
    attempt: &Attempt<'_>,
    source: &IndexedSource,
    backend: &Arc<dyn OcrBackend>,
    ocr: &OcrConfig,
    read: &crate::types::formats::RetainedHocrRead,
    words: &[RegionBox],
    tables: &[RegionBox],
    budget: &AtomicUsize,
) -> crate::Result<Option<Vec<SourceEdit>>> {
    let mut start = 0;
    let mut candidates = Vec::new();
    for group in read.occurrences.chunk_by(|a, b| a.element == b.element) {
        let indices = start..start + group.len();
        start = indices.end;
        if let Some((crop, column)) = full_line_candidate(source, read, words, tables, indices.clone()) {
            candidates.push((indices, crop, column));
            if candidates.len() * 2 > attempt.max_strips {
                return Ok(None);
            }
        }
    }
    tracing::trace!(
        page = attempt.page + 1,
        candidates = candidates.len(),
        "full line OCR candidates"
    );
    let mut selected = Vec::new();
    let mut selected_crops = Vec::<RegionBox>::new();
    for (indices, crop, column) in candidates {
        let group = &read.occurrences[indices.clone()];
        let owners: Vec<_> = group.iter().map(|word| word.id).collect();
        tracing::trace!(page = attempt.page + 1, ?indices, ?owners, crop = ?[crop.left, crop.top, crop.right, crop.bottom], "full line OCR enrolled owners");
        let Some(mut reservation) = PairReservation::reserve(budget) else {
            return Ok(None);
        };
        let Some([primary, confirmation]) =
            read_pair(attempt, source, backend, ocr, crop, column, Some(&mut reservation)).await?
        else {
            tracing::trace!(?owners, "full line OCR read pair declined");
            continue;
        };
        let count = primary.len();
        let alphabetic = primary.iter().all(|word| word.text.chars().all(char::is_alphabetic));
        let covers_stock = full_line_pair_covers_stock(&words[indices.clone()], [&primary, &confirmation]);
        if count <= group.len() || !alphabetic || !covers_stock {
            tracing::trace!(
                ?owners,
                count,
                alphabetic,
                covers_stock,
                "full line OCR source ownership declined"
            );
            continue;
        }
        let mut replacement = primary
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let edits = group
            .iter()
            .map(|word| {
                Some((
                    word.id,
                    read.transcript.get(word.transcript_bytes.clone())?.to_owned(),
                    std::mem::take(&mut replacement),
                ))
            })
            .collect::<Option<Vec<_>>>();
        if let Some(edits) = edits {
            tracing::trace!(?owners, "full line OCR qualified");
            if selected_crops.iter().any(|other| crop.intersects(*other)) || selected.len() + edits.len() > 64 {
                return Ok(None);
            }
            selected_crops.push(crop);
            selected.extend(edits);
        }
    }
    Ok((!selected.is_empty()).then_some(selected))
}

fn full_line_pair_covers_stock(stock: &[RegionBox], [primary, confirmation]: [&[RegionWord]; 2]) -> bool {
    let Some(primary_band) = stock_owned_line_band(stock, primary) else {
        return false;
    };
    let Some(confirmation_band) = stock_owned_line_band(stock, confirmation) else {
        return false;
    };
    meaningful_vertical_overlap(primary_band, confirmation_band)
}

fn common_line_band(source: &[RegionWord]) -> Option<std::ops::Range<u32>> {
    let first = source.first()?.bounds;
    let (top, bottom, shortest) = source[1..].iter().fold(
        (first.top, first.bottom, first.bottom - first.top),
        |(top, bottom, shortest), word| {
            let bounds = word.bounds;
            (
                top.max(bounds.top),
                bottom.min(bounds.bottom),
                shortest.min(bounds.bottom - bounds.top),
            )
        },
    );
    (bottom.saturating_sub(top) >= shortest.div_ceil(2).max(2)).then_some(top..bottom)
}

fn meaningful_vertical_overlap(a: std::ops::Range<u32>, b: std::ops::Range<u32>) -> bool {
    let shorter = (a.end - a.start).min(b.end - b.start);
    let shared = a.end.min(b.end).saturating_sub(a.start.max(b.start));
    shared >= shorter.div_ceil(2).max(2)
}

fn stock_owned_line_band(stock: &[RegionBox], source: &[RegionWord]) -> Option<std::ops::Range<u32>> {
    let band = common_line_band(source)?;
    if stock.is_empty()
        || stock.windows(2).any(|pair| pair[0].right > pair[1].left)
        || !source.windows(2).all(|pair| same_line(pair[0].bounds, pair[1].bounds))
    {
        return None;
    }
    // A stock box can be much taller than its source word. Normalize vertical
    // overlap by the shorter box before counting horizontal split/join coverage. ~keep
    stock
        .iter()
        .all(|word| {
            let covered: u32 = source
                .iter()
                .map(|candidate| candidate.bounds)
                .filter(|candidate| meaningful_vertical_overlap(word.top..word.bottom, candidate.top..candidate.bottom))
                .map(|candidate| {
                    word.right
                        .min(candidate.right)
                        .saturating_sub(word.left.max(candidate.left))
                })
                .sum();
            covered >= (word.right - word.left).div_ceil(2)
        })
        .then_some(band)
}

fn full_line_candidate(
    source: &IndexedSource,
    read: &crate::types::formats::RetainedHocrRead,
    words: &[RegionBox],
    tables: &[RegionBox],
    indices: std::ops::Range<usize>,
) -> Option<(RegionBox, RegionBox)> {
    let group = &read.occurrences[indices.clone()];
    let first = group.first()?;
    let last = group.last()?;
    if !(3..=64).contains(&group.len())
        || first.transcript_bytes.start != first.owner_bytes.start
        || last.transcript_bytes.end != first.owner_bytes.end
        || !group.windows(2).all(|pair| {
            read.transcript
                .get(pair[0].transcript_bytes.end..pair[1].transcript_bytes.start)
                == Some(" ")
        })
        || !group.iter().all(|word| {
            [read.plain_document.as_ref(), read.inline_page.as_ref()]
                .into_iter()
                .all(|projection| {
                    projection.is_some_and(|projection| {
                        projection.ranges.iter().filter(|(id, _)| *id == word.id).count() == 1
                    })
                })
        })
    {
        return None;
    }
    let line = &words[indices.clone()];
    let hull = line.iter().copied().reduce(|a, b| RegionBox {
        left: a.left.min(b.left),
        right: a.right.max(b.right),
        top: a.top.min(b.top),
        bottom: a.bottom.max(b.bottom),
    })?;
    let min_height = line.iter().map(|word| word.bottom - word.top).min()?;
    if hull.bottom - hull.top < min_height.checked_mul(3)? {
        return None;
    }
    let protected: Vec<_> = words
        .iter()
        .enumerate()
        .filter_map(|(index, &word)| (!indices.contains(&index)).then_some(word))
        .chain(tables.iter().copied())
        .collect();
    let crop = source.select_full_line_crop(hull, &protected)?;
    if (crop.bottom - crop.top).checked_mul(2)? > hull.bottom - hull.top
        || !line.iter().all(|word| crop.intersects(*word))
    {
        return None;
    }
    Some((crop, source.source_line_column(crop)?))
}

pub(super) fn page_panel_order(
    source: &IndexedSource,
    read: &crate::types::formats::RetainedHocrRead,
    heading: [usize; 2],
) -> Option<crate::types::internal::OcrPanelOrder> {
    let projection = read.plain_document.as_ref()?;
    let [first_id, last_id] = heading;
    let mut windows = read
        .occurrences
        .windows(10)
        .filter(|words| words[0].id == first_id && words[1].id == last_id);
    let window = windows.next()?;
    if windows.next().is_some()
        || !window
            .iter()
            .all(|word| projection.ranges.iter().filter(|(id, _)| *id == word.id).count() == 1)
    {
        return None;
    }
    let [first, last, marker, title, label, panel @ ..] = window else {
        return None;
    };
    if first.element != last.element
        || marker.element != title.element
        || first.element == marker.element
        || first.transcript_bytes.start != first.owner_bytes.start
        || last.transcript_bytes.end != last.owner_bytes.end
        || marker.transcript_bytes.start != marker.owner_bytes.start
        || title.transcript_bytes.end != title.owner_bytes.end
        || label.transcript_bytes != label.owner_bytes
        || !panel.iter().all(|word| word.transcript_bytes == word.owner_bytes)
    {
        return None;
    }
    let boxes = window
        .iter()
        .map(|word| source.native_bounds(read.dimensions, word.bounds))
        .collect::<Option<Vec<_>>>()?;
    let &[a, b, _, title, label, p, q, r, s, t] = boxes.as_slice() else {
        return None;
    };
    let gutter = bound_panel_gutter([a, b], title, label, [p, q, r, s, t])?;
    source
        .has_panel_gutter(gutter)
        .then(|| crate::types::internal::OcrPanelOrder {
            heading,
            panel: std::array::from_fn(|i| panel[i].id),
        })
}

fn bound_panel_gutter(
    [first, last]: [RegionBox; 2],
    title: RegionBox,
    label: RegionBox,
    panel: [RegionBox; 5],
) -> Option<RegionBox> {
    let mut gutter = interleaved_panel_gutter(panel)?;
    let heading_bottom = first.bottom.max(last.bottom);
    let heading_left = first.left.min(last.left);
    let heading_right = first.right.max(last.right);
    let overlap = heading_right
        .min(title.right)
        .saturating_sub(heading_left.max(title.left));
    if heading_bottom > title.top
        || overlap < (heading_right - heading_left).min(title.right - title.left).div_ceil(2)
        || title.top - heading_bottom > (title.bottom - title.top).saturating_mul(2)
        || title.bottom > label.top
        || label.bottom > gutter.top
        || label.left < gutter.left && label.right > gutter.right
    {
        return None;
    }
    if panel[0].right <= gutter.left {
        gutter.left = gutter.left.max(label.right);
    } else {
        gutter.right = gutter.right.min(label.left);
    }
    let shared_left = heading_right <= gutter.left && title.right <= gutter.left;
    let shared_right = heading_left >= gutter.right && title.left >= gutter.right;
    (gutter.right.saturating_sub(gutter.left) >= 16 && (shared_left || shared_right)).then_some(gutter)
}

fn interleaved_panel_gutter([a, b, intruder, c, follower]: [RegionBox; 5]) -> Option<RegionBox> {
    let aligned = |x: RegionBox, y: RegionBox| {
        x.right.min(y.right).saturating_sub(x.left.max(y.left)) * 2 >= (x.right - x.left).max(y.right - y.left)
    };
    let stacked =
        |x: RegionBox, y: RegionBox| x.bottom <= y.top && y.top - x.bottom <= (x.bottom - x.top).min(y.bottom - y.top);
    if !aligned(a, b)
        || !aligned(b, c)
        || !aligned(intruder, follower)
        || !stacked(a, b)
        || !stacked(b, c)
        || !stacked(intruder, follower)
        || intruder.top >= c.bottom
        || c.top >= intruder.bottom
    {
        return None;
    }
    let (left_panel, right_panel) = if a.left > intruder.left {
        ([intruder.right, follower.right, 0], [a.left, b.left, c.left])
    } else {
        ([a.right, b.right, c.right], [intruder.left, follower.left, u32::MAX])
    };
    let left = left_panel.into_iter().max()?;
    let right = right_panel.into_iter().min()?;
    (right.saturating_sub(left) >= 16).then_some(RegionBox {
        left,
        right,
        top: a.top.min(intruder.top),
        bottom: c.bottom.max(follower.bottom),
    })
}

pub(super) async fn scan_owned_gap(
    attempt: &Attempt<'_>,
    source: &IndexedSource,
    backend: &Arc<dyn OcrBackend>,
    ocr: &OcrConfig,
    selected: &crate::types::ExtractedDocument,
    read: &crate::types::formats::RetainedHocrRead,
    budget: &AtomicUsize,
) -> crate::Result<Option<crate::types::internal::OcrGapInsertion>> {
    if !selected.tables.is_empty() || !selected.formulas.is_empty() || read.occurrences.len() > 1024 {
        return Ok(None);
    }
    let Some(mapped) = read
        .occurrences
        .iter()
        .map(|word| source.native_bounds(read.dimensions, word.bounds))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    let mut start = 0;
    let groups: Vec<_> = read
        .occurrences
        .chunk_by(|a, b| a.element == b.element)
        .map(|group| {
            let range = start..start + group.len();
            start = range.end;
            range
        })
        .collect();
    let mut candidate = None;
    let mut scanned = 0;
    for pair in groups.windows(2) {
        if attempt.cancel.is_some_and(|token| token.is_cancelled()) {
            return Err(crate::XbergError::Cancelled);
        }
        let [Some((before, left, left_text)), Some((after, right, right_text))] = [
            gap_anchor(read, &mapped, pair[0].clone()),
            gap_anchor(read, &mapped, pair[1].clone()),
        ] else {
            continue;
        };
        if right.top.saturating_sub(left.bottom) < 64
            || mapped
                .iter()
                .any(|word| word.top < right.top && left.bottom < word.bottom)
        {
            continue;
        }
        let Some(pixels) = source.width.checked_mul(right.top - left.bottom) else {
            return Ok(None);
        };
        scanned += u64::from(pixels);
        if scanned > 6 * 1024 * 1024 {
            return Ok(None);
        }
        if let Some(gap) = owned_gap_crop(source, left.bottom..right.top, [left_text, right_text])
            && candidate.replace((gap, [before, after])).is_some()
        {
            return Ok(None);
        }
    }
    let Some((gap, anchors)) = candidate else {
        return Ok(None);
    };
    let OwnedGapCrop { label, panel, crop } = gap;
    tracing::trace!(page = attempt.page + 1, ?anchors, crop = ?[label.left, label.top, label.right, label.bottom], "owned gap OCR candidate");
    let Some(mut reservation) = PairReservation::reserve(budget) else {
        return Ok(None);
    };
    let Some(reads) = read_crop_pair(attempt, source, backend, ocr, crop, Some(&mut reservation)).await? else {
        return Ok(None);
    };
    let [first, second] = reads.each_ref().map(Vec::as_slice);
    let ([first], [second]) = (first, second) else {
        return Ok(None);
    };
    if ![first, second]
        .into_iter()
        .all(|word| panel_owns_label(word, label, panel))
    {
        return Ok(None);
    }
    Ok(Some(crate::types::internal::OcrGapInsertion {
        anchors,
        text: format!("{}\n\n", first.text),
    }))
}

fn panel_owns_label(word: &RegionWord, label: RegionBox, panel: RegionBox) -> bool {
    let Some((width, height)) = word.text.split_once(['x', 'X']) else {
        return false;
    };
    // An inset label can be outside the anchor lane. Its independently measured
    // panel dimensions tie it to the same rectangular source object. ~keep
    !width.is_empty()
        && !height.is_empty()
        && width.bytes().chain(height.bytes()).all(|digit| digit.is_ascii_digit())
        && width.parse::<u32>() == Ok(panel.right - panel.left)
        && height.parse::<u32>() == Ok(panel.bottom - panel.top)
        && word
            .bounds
            .right
            .min(label.right)
            .saturating_sub(word.bounds.left.max(label.left))
            >= (label.right - label.left).div_ceil(2)
        && meaningful_vertical_overlap(word.bounds.top..word.bounds.bottom, label.top..label.bottom)
}

pub(super) struct OwnedGapCrop {
    label: RegionBox,
    panel: RegionBox,
    crop: Crop,
}

pub(super) fn owned_gap_crop(
    source: &IndexedSource,
    rows: std::ops::Range<u32>,
    [before, after]: [RegionBox; 2],
) -> Option<OwnedGapCrop> {
    let (label, panel) = source.panel_gap_label(rows)?;
    let shared = before
        .right
        .min(after.right)
        .saturating_sub(before.left.max(after.left));
    let shorter = (before.right - before.left).min(after.right - after.left);
    if shared < shorter.div_ceil(2)
        || [before, after]
            .iter()
            .any(|anchor| anchor.left < panel.left || anchor.right > panel.right)
    {
        return None;
    }
    Some(OwnedGapCrop {
        label,
        panel,
        crop: panel_label_crop(label, panel)?,
    })
}

fn panel_label_crop(label: RegionBox, panel: RegionBox) -> Option<Crop> {
    // White padding makes the dark panel a single ink block. Keep the real panel surround. ~keep
    let region = RegionBox {
        left: label.left.checked_sub(PAD)?,
        top: label.top.checked_sub(PAD)?,
        right: label.right.checked_add(PAD)?,
        bottom: label.bottom.checked_add(PAD)?,
    };
    Crop::with_padding(region, panel, 0)
}

fn gap_anchor(
    read: &crate::types::formats::RetainedHocrRead,
    mapped: &[RegionBox],
    range: std::ops::Range<usize>,
) -> Option<([usize; 2], RegionBox, RegionBox)> {
    let [first, last] = &read.occurrences[range.clone()] else {
        return None;
    };
    let [a, b] = &mapped[range] else { return None };
    let projection = read.plain_document.as_ref()?;
    if first.transcript_bytes.start != first.owner_bytes.start
        || last.transcript_bytes.end != first.owner_bytes.end
        || read
            .transcript
            .get(first.transcript_bytes.end..last.transcript_bytes.start)?
            != " "
        || ![first.id, last.id]
            .into_iter()
            .all(|id| projection.ranges.iter().filter(|(owner, _)| *owner == id).count() == 1)
    {
        return None;
    }
    Some((
        [first.id, last.id],
        RegionBox {
            left: a.left.min(b.left),
            right: a.right.max(b.right),
            top: a.top.min(b.top),
            bottom: a.bottom.max(b.bottom),
        },
        *b,
    ))
}

pub(super) async fn read_pair(
    attempt: &Attempt<'_>,
    source: &IndexedSource,
    backend: &Arc<dyn OcrBackend>,
    config: &OcrConfig,
    region: RegionBox,
    column: RegionBox,
    reservation: Option<&mut PairReservation<'_>>,
) -> crate::Result<Option<[Vec<RegionWord>; 2]>> {
    let Some(crop) = Crop::new(region, column) else {
        return Ok(None);
    };
    read_crop_pair(attempt, source, backend, config, crop, reservation).await
}

async fn read_crop_pair(
    attempt: &Attempt<'_>,
    source: &IndexedSource,
    backend: &Arc<dyn OcrBackend>,
    config: &OcrConfig,
    crop: Crop,
    mut reservation: Option<&mut PairReservation<'_>>,
) -> crate::Result<Option<[Vec<RegionWord>; 2]>> {
    if attempt.max_strips < 2 || !attempt.plugins.ocr().read().is_builtin_tesseract(backend) {
        return Ok(None);
    }
    let cancel = || attempt.cancel.is_some_and(|token| token.is_cancelled());
    let _permit = tokio::select! {
        permit = STRIP_OCR.acquire() => permit.expect("strip semaphore never closes"),
        () = wait_for_cancel(attempt.cancel) => return Err(crate::XbergError::Cancelled),
    };
    if cancel() {
        return Err(crate::XbergError::Cancelled);
    }
    let Some(png) = source.encode_region(crop.region, crop.pad) else {
        return Ok(None);
    };
    let Some(limit) = source.backend_limit(png.capacity()) else {
        return Ok(None);
    };
    let dpi = source.dpi;
    let png = Arc::new(png);
    let mut probe = probe_config(attempt.plugins, config, dpi, limit);
    if crop.preserve_samples
        && let Some(preprocessing) = probe.preprocessing.as_mut()
    {
        preprocessing.binarization_method = "none".to_owned();
    }

    let mut reads = [Vec::new(), Vec::new()];
    for (psm, slot) in [3, 11].into_iter().zip(&mut reads) {
        if cancel() {
            return Err(crate::XbergError::Cancelled);
        }
        probe.tesseract_config.as_mut().expect("configured above").psm = Some(psm);
        if !probe.admit_optional_read() {
            return Ok(None);
        }
        if let Some(reservation) = reservation.as_deref_mut() {
            reservation.unused -= 1;
            tracing::trace!(page = attempt.page + 1, psm, "optional region OCR backend call");
        }
        let read = match backend
            .process_page(crate::plugins::shared_image_bytes(&png), &probe)
            .await
        {
            Ok(read) => read,
            Err(error @ crate::XbergError::Cancelled) => return Err(error),
            Err(error) => {
                crate::core::extractor::cacheability::invalidate_current();
                tracing::debug!(%error, "optional indexed region OCR failed");
                let _ = attempt.read_error.set(error);
                return Ok(None);
            }
        };
        if cancel() {
            return Err(crate::XbergError::Cancelled);
        }
        let Some(words) = read_words(&read, &crop, psm) else {
            if crop.preserve_samples {
                tracing::trace!(psm, "undersampled line crop declined OCR word receipts");
            }
            return Ok(None);
        };
        *slot = words;
    }
    let agrees = agree(&reads[0], &reads[1]);
    if crop.preserve_samples && !agrees {
        tracing::trace!(
            counts = ?[reads[0].len(), reads[1].len()],
            same_text = reads[0].iter().map(|word| &word.text).eq(reads[1].iter().map(|word| &word.text)),
            confidence = ?reads.each_ref().map(|words| words.iter().map(|word| word.confidence).collect::<Vec<_>>()),
            "undersampled line reads disagree"
        );
    }
    Ok(agrees.then_some(reads))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
    use crate::ocr_receipt::{OcrReadReceipt, RetainedWordCount};
    use crate::types::{ExtractedDocument, OcrBoundingGeometry, OcrElement};
    use serde_json::json;

    fn probe_word() -> (Crop, ExtractedDocument) {
        let region = RegionBox {
            left: 10,
            top: 20,
            right: 74,
            bottom: 52,
        };
        let crop = Crop::with_padding(region, region, 0).unwrap();
        let mut document = ExtractedDocument {
            ocr_elements: vec![OcrElement {
                text: "word".into(),
                geometry: OcrBoundingGeometry::Rectangle {
                    left: 2,
                    top: 3,
                    width: 4,
                    height: 5,
                },
                level: OcrElementLevel::Word,
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::ocr_receipt::set_processed_size(&mut document.metadata.additional, 64, 32);
        crate::ocr_receipt::set_psm(&mut document.metadata.additional, 3);
        document.metadata.additional.insert("word_count".into(), json!(1));
        (crop, document)
    }

    #[test]
    fn typed_probe_keeps_legacy_size_and_psm_acceptance() {
        for (width, height, psm, accepted) in [
            (json!(64), json!(32), json!("3"), true),
            (json!(64.0), json!(32), json!("3"), true),
            (json!(64.5), json!(32), json!("3"), false),
            (json!(0), json!(32), json!("3"), false),
            (json!(64), json!(null), json!("3"), false),
            (json!(64), json!(32), json!(3), false),
            (json!(64), json!(32), json!("11"), false),
        ] {
            let (crop, mut document) = probe_word();
            document.metadata.additional.extend([
                (OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), width),
                (OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), height),
                ("psm".into(), psm),
            ]);
            assert_eq!(read_words(&document.into(), &crop, 3).is_some(), accepted);
        }
    }

    #[test]
    fn typed_probe_preserves_a_custom_backends_reported_frame_and_mode() {
        let (crop, mut document) = probe_word();
        crate::ocr_receipt::set_processed_size(&mut document.metadata.additional, 128, 64);
        crate::ocr_receipt::set_psm(&mut document.metadata.additional, 11);
        let read = OcrPageRead {
            document,
            processed_size: Some(crop.dimensions),
            psm: Some(3),
        };
        assert!(read_words(&read, &crop, 3).is_some());
    }

    #[test]
    fn typed_probe_prefers_native_receipt_to_public_metadata() {
        let (crop, mut document) = probe_word();
        crate::ocr_receipt::set_processed_size(&mut document.metadata.additional, 128, 64);
        crate::ocr_receipt::set_psm(&mut document.metadata.additional, 11);
        document.metadata.additional.insert("word_count".into(), json!(2));
        document.ocr_read_receipt = Some(OcrReadReceipt {
            processed_size: Some(crop.dimensions),
            psm: Some(3),
            retained_word_count: RetainedWordCount::Recorded(Some(1)),
            ..Default::default()
        });
        let mut read = OcrPageRead {
            document,
            processed_size: Some(crop.dimensions),
            psm: Some(3),
        };
        let words = read_words(&read, &crop, 3).expect("the selected read retains one positioned word");
        assert_eq!(words[0].text, "word");
        let RegionBox {
            left,
            top,
            right,
            bottom,
        } = words[0].bounds;
        assert_eq!((left, top, right, bottom), (12, 23, 16, 28));

        read.processed_size = Some((128, 64));
        read.psm = Some(11);
        assert!(read_words(&read, &crop, 3).is_some());
        assert_eq!(read.document.metadata.additional["word_count"], json!(2));
    }

    #[test]
    fn typed_probe_requires_the_native_frame_mode_and_word_count() {
        let (crop, document) = probe_word();
        let dimensions = Some(crop.dimensions);
        let mode = Some(3);
        let count = RetainedWordCount::Recorded(Some(1));
        let cases = [
            (None, mode, count, false),
            (Some((63, 32)), mode, count, false),
            (dimensions, None, count, false),
            (dimensions, Some(11), count, false),
            (dimensions, mode, RetainedWordCount::Recorded(None), false),
            (dimensions, mode, RetainedWordCount::Recorded(Some(2)), false),
            (dimensions, mode, RetainedWordCount::Unrecorded, true),
        ];
        let observed = cases.map(|(processed_size, psm, retained_word_count, _)| {
            let mut document = document.clone();
            document.ocr_read_receipt = Some(OcrReadReceipt {
                processed_size,
                psm,
                retained_word_count,
                ..Default::default()
            });
            let read = OcrPageRead {
                document,
                processed_size,
                psm,
            };
            read_words(&read, &crop, 3).is_some()
        });
        assert_eq!(observed, cases.map(|(_, _, _, expected)| expected));
    }

    #[test]
    fn interleaved_panel_requires_two_disjoint_ordered_lanes() {
        let bounds = |[left, top, right, bottom]: [u32; 4]| RegionBox {
            left,
            top,
            right,
            bottom,
        };
        let panels = [
            bounds([1791, 684, 2017, 723]),
            bounds([1790, 733, 2022, 764]),
            bounds([422, 724, 727, 823]),
            bounds([1790, 776, 1991, 856]),
            bounds([374, 862, 770, 922]),
        ];
        assert!(interleaved_panel_gutter(panels).is_some());
        let heading = [bounds([206, 157, 251, 171]), bounds([265, 157, 353, 171])];
        let title = bounds([211, 231, 389, 282]);
        let label = bounds([1649, 595, 1759, 609]);
        assert!(bound_panel_gutter(heading, title, label, panels).is_some());
        let unrelated = [bounds([206, 20, 251, 34]), bounds([265, 20, 353, 34])];
        assert!(bound_panel_gutter(unrelated, title, label, panels).is_none());

        let mut bridging = panels;
        bridging[2].right = panels[3].left + 1;
        assert!(interleaved_panel_gutter(bridging).is_none());
        let mut ordered = panels;
        ordered.swap(2, 3);
        assert!(interleaved_panel_gutter(ordered).is_none());
    }

    #[test]
    fn owned_gap_rejects_an_unrelated_right_lane_label_inside_the_same_panel() {
        let panel = RegionBox {
            left: 204,
            top: 360,
            right: 2124,
            bottom: 1200,
        };
        let label = RegionBox {
            left: 1817,
            top: 1122,
            right: 2096,
            bottom: 1160,
        };
        assert!(panel.contains(label));
        let word = |text: &str| RegionWord {
            text: text.to_owned(),
            bounds: label,
            confidence: 99.0,
        };
        assert!(panel_owns_label(&word("1920x840"), label, panel));
        assert!(!panel_owns_label(&word("640x480"), label, panel));
    }

    #[test]
    fn full_line_pair_declines_vertically_displaced_aligned_reads() {
        let stock = [0, 12, 24].map(|left| RegionBox {
            left,
            right: left + 10,
            top: 10,
            bottom: 29,
        });
        let read = |top| {
            stock.map(|bounds| RegionWord {
                bounds: RegionBox {
                    top,
                    bottom: top + 10,
                    ..bounds
                },
                text: "word".to_owned(),
                confidence: 99.0,
            })
        };
        let primary = read(10);
        let aligned = read(15);
        let displaced = read(19);
        assert!(agree(&primary, &displaced));
        assert!(stock_owned_line_band(&stock, &primary).is_some());
        assert!(stock_owned_line_band(&stock, &displaced).is_some());
        assert!(full_line_pair_covers_stock(&stock, [&primary, &aligned]));
        assert!(!full_line_pair_covers_stock(&stock, [&primary, &displaced]));
    }

    #[test]
    fn full_line_read_declines_adjacent_overlap_without_common_band() {
        let stock = std::array::from_fn::<_, 3, _>(|i| RegionBox {
            left: i as u32 * 12,
            right: i as u32 * 12 + 10,
            top: i as u32 * 5,
            bottom: i as u32 * 5 + 10,
        });
        let read = stock.map(|bounds| RegionWord {
            bounds,
            text: "word".to_owned(),
            confidence: 99.0,
        });
        assert!(stock.windows(2).all(|pair| same_line(pair[0], pair[1])));
        assert!(stock_owned_line_band(&stock, &read).is_none());
    }

    #[test]
    fn full_line_read_declines_one_pixel_vertical_overlap() {
        let stock = [RegionBox {
            left: 10,
            right: 30,
            top: 20,
            bottom: 40,
        }];
        let read = |top, bottom| {
            [RegionWord {
                bounds: RegionBox {
                    top,
                    bottom,
                    ..stock[0]
                },
                text: "word".to_owned(),
                confidence: 99.0,
            }]
        };
        assert!(stock_owned_line_band(&stock, &read(26, 36)).is_some());
        assert!(stock_owned_line_band(&stock, &read(39, 49)).is_none());
    }

    #[test]
    fn larger_line_read_must_cover_the_last_stock_owner() {
        let bounds = |left, right| RegionBox {
            left,
            right,
            top: 10,
            bottom: 20,
        };
        let stock = [bounds(0, 20), bounds(24, 36), bounds(40, 52)];
        let words = |ranges: &[(u32, u32)]| {
            ranges
                .iter()
                .map(|&(left, right)| RegionWord {
                    bounds: bounds(left, right),
                    text: "word".to_owned(),
                    confidence: 99.0,
                })
                .collect::<Vec<_>>()
        };
        let complete = words(&[(0, 8), (9, 16), (17, 36), (40, 52)]);
        let missing_end = words(&[(0, 8), (9, 16), (17, 26), (27, 36)]);
        assert!(stock_owned_line_band(&stock, &complete).is_some());
        assert!(missing_end.len() > stock.len());
        assert!(stock_owned_line_band(&stock, &missing_end).is_none());
    }

    #[test]
    fn anchored_edge_ink_refuses_a_component_shared_by_two_stock_words() {
        let words = [20..30, 44..54, 64..74].map(|x| RegionBox {
            left: x.start,
            right: x.end,
            top: 10,
            bottom: 20,
        });
        assert!(anchored_ink_edge(&words, &[20..40, 44..54, 64..74]));
        assert!(!anchored_ink_edge(&words, &[20..45, 46..54, 64..74]));
        assert!(!anchored_ink_edge(&words, &[20..40, 44..48, 50..54, 64..74]));
        assert!(!anchored_ink_edge(&words[..2], &[20..40, 44..54]));
    }

    #[test]
    fn crop_rejects_gutters_oversize_and_padding_claims() {
        let column = RegionBox {
            left: 10,
            top: 10,
            right: 800,
            bottom: 500,
        };
        let region = RegionBox {
            left: 20,
            top: 20,
            right: 120,
            bottom: 60,
        };
        let crop = Crop::new(region, column).unwrap();
        assert_eq!(crop.dimensions, (132, 72));
        let outside = BoxPx {
            x0: 15,
            y0: 16,
            x1: 30,
            y1: 40,
        };
        assert!(crop.project(outside).is_none());
        assert!(Crop::new(RegionBox { right: 801, ..region }, column).is_none());
        assert!(Crop::new(column, column).is_none());
    }
}
