//! Add independently ordered source occurrences only at certified projection cuts.

use super::indexed::IndexedSource;
use super::ordered::{BoxPx, SourceColumn, right_column};
use super::{Attempt, MAX_TILE_SIDE, STRIP_OCR, StripReader, wait_for_cancel};
use crate::core::config::{ExtractionConfig, OcrConfig};
use crate::ocr_receipt::{is_sparse_text_read, selected_processed_size};
use crate::plugins::OcrBackend;
use crate::table_core::HocrWord;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{ExtractedDocument, OcrElementLevel, OcrTable, OcrTableBoundingBox};
use std::ops::Range;
use std::sync::Arc;
use xberg_native_pdf::PdfDocument;

const MAX_ATTEMPTS: usize = 4;
/// Strips of a merged page, where a strip that already holds words counts as well.
const MAX_MERGED_ATTEMPTS: usize = 8;
const MAX_OWNERS: usize = 1024;
const MAX_PRIMARY_BYTES: usize = 16 * 1024;

pub(in super::super) fn supports_run(height: u32) -> bool {
    height > MAX_TILE_SIDE
}

#[derive(Clone, Copy)]
struct Band {
    top: u32,
    bottom: u32,
}

struct Owner {
    bytes: Range<usize>,
    band: Band,
}

pub(in super::super) struct PrimaryProof {
    frame: (u32, u32),
    raster: (u32, u32, usize),
    protected: Vec<Band>,
    /// The pixel rows that own each part of the page, or `None` when the page is two reads merged,
    /// whose lines follow no single order.
    page_owners: Option<Vec<Owner>>,
    words: Vec<HocrWord>,
    original_page: String,
    original_table: crate::types::Table,
    table: Band,
}

fn metadata_u32(result: &ExtractedDocument, key: &str) -> Option<u32> {
    u32::try_from(result.metadata.additional.get(key)?.as_u64()?).ok()
}

fn clean_raw_read(result: &ExtractedDocument) -> bool {
    crate::ocr_metadata_keys::is_clean_read(&result.processing_warnings)
        && result.formulas.is_empty()
        && result.document.is_none()
        && result
            .metadata
            .additional
            .get("word_iterator_skipped_count")
            .is_none_or(|count| count.as_u64() == Some(0))
}

fn accepted_raw_read(result: &ExtractedDocument) -> bool {
    is_sparse_text_read(result) && clean_raw_read(result)
}

fn accepted_tile_read(read: &crate::plugins::OcrPageRead, builtin_tesseract: bool) -> bool {
    // The native read carries the engine's mode. Other backends retain the exact
    // published-string check used by the legacy document route.
    let sparse = if builtin_tesseract {
        read.psm == Some(11)
    } else {
        crate::ocr_receipt::psm_text(&read.document.metadata) == Some("11")
    };
    sparse && clean_raw_read(&read.document)
}

impl PrimaryProof {
    pub(in super::super) fn capture(
        primary: &ExtractedDocument,
        elements: &[crate::types::OcrElement],
        raster: (u32, u32, usize),
    ) -> Option<Self> {
        if !accepted_raw_read(primary) || primary.content.len() > MAX_PRIMARY_BYTES {
            return None;
        }
        let [table] = primary.tables.as_slice() else {
            return None;
        };
        let frame = selected_processed_size(primary)?;
        let bounds = table.bounding_box?;
        let bounds = OcrTableBoundingBox {
            left: exact_pixel(bounds.x0, frame.0)?,
            top: exact_pixel(bounds.y0, frame.1)?,
            right: exact_pixel(bounds.x1, frame.0)?,
            bottom: exact_pixel(bounds.y1, frame.1)?,
        };
        let band = Band {
            top: bounds.top,
            bottom: bounds.bottom,
        };
        if bounds.left >= bounds.right
            || bounds.top >= bounds.bottom
            || crate::table_to_markdown(table).len() > MAX_PRIMARY_BYTES
            || table.cells.len() > MAX_OWNERS
            || table.cells.iter().map(Vec::len).sum::<usize>() > MAX_OWNERS
            || table.cells.iter().flatten().map(String::len).sum::<usize>() > MAX_PRIMARY_BYTES
        {
            return None;
        }
        let mut protected = vec![band];
        let raw = primary.ocr_internal_document.as_ref()?;
        if elements.len().checked_add(raw.elements.len())? > MAX_OWNERS || !raw.relationships.is_empty() {
            return None;
        }
        let words = capture_words(elements, frame, &mut protected)?;
        // The count is of the first pass alone, and an additive second read appends words to both the
        // text and the elements. `page_owners` or `holds_printed_words` proves that the words held are
        // the words printed. ~keep
        if words.len() < metadata_u32(primary, "word_count")? as usize {
            return None;
        }
        for block in &raw.elements {
            let bounds = block.bbox?;
            protected.push(covering_band(bounds.y0, bounds.y1, frame.1)?);
        }
        let markdown = crate::table_to_markdown(table);
        let page_owners = page_owners(primary, markdown.clone(), bounds, &words);
        if page_owners.is_none() && !holds_printed_words(&primary.content, markdown.trim(), &words) {
            return None;
        }
        Some(Self {
            frame,
            raster,
            protected,
            page_owners,
            words,
            original_page: primary.content.clone(),
            original_table: table.as_ref().clone(),
            table: band,
        })
    }
    pub(in super::super) fn matches(&self, selected: &ExtractedDocument) -> bool {
        selected.content == self.original_page
            && selected_processed_size(selected) == Some(self.frame)
            && accepted_raw_read(selected)
            && matches!(selected.tables.as_slice(), [table]
                if table.bounding_box == self.original_table.bounding_box
                    && crate::table_to_markdown(table) == crate::table_to_markdown(&self.original_table)
                    && table.cells == self.original_table.cells)
    }
}

/// The whole pixel rows that a block covers. Its box can lie between rows when a second read merged into it.
fn covering_band(top: f64, bottom: f64, height: u32) -> Option<Band> {
    (top >= 0.0 && top <= bottom && bottom <= f64::from(height)).then_some(Band {
        top: top.floor() as u32,
        bottom: bottom.ceil() as u32,
    })
}

/// Whether the rows of every word printed outside the table are known. Two merged reads can print one
/// reading of a word and hold the other at its place, so the words are counted and not compared.
fn holds_printed_words(page: &str, table_text: &str, words: &[HocrWord]) -> bool {
    page.split_once(table_text).is_some_and(|(before, after)| {
        before.split_whitespace().count() + after.split_whitespace().count() <= words.len()
    })
}

fn exact_pixel(value: f64, max: u32) -> Option<u32> {
    (value >= 0.0 && value <= f64::from(max) && value == f64::from(value as u32)).then_some(value as u32)
}

fn capture_words(
    elements: &[crate::types::OcrElement],
    frame: (u32, u32),
    protected: &mut Vec<Band>,
) -> Option<Vec<HocrWord>> {
    let mut words = Vec::new();
    let mut text_bytes = 0usize;
    for element in elements {
        let bounds = BoxPx::read(element, frame)?;
        protected.push(Band {
            top: bounds.y0,
            bottom: bounds.y1,
        });
        if element.level == OcrElementLevel::Word {
            text_bytes = text_bytes.checked_add(element.text.len())?;
            if text_bytes > MAX_PRIMARY_BYTES || element.text.split_whitespace().next() != Some(&element.text) {
                return None;
            }
            words.push(HocrWord {
                text: element.text.clone(),
                left: bounds.x0,
                top: bounds.y0,
                width: bounds.x1 - bounds.x0,
                height: bounds.y1 - bounds.y0,
                confidence: element.confidence.recognition * 100.0,
            });
        }
    }
    Some(words)
}

fn page_owners(
    primary: &ExtractedDocument,
    markdown: String,
    bounds: OcrTableBoundingBox,
    words: &[HocrWord],
) -> Option<Vec<Owner>> {
    let table = OcrTable {
        markdown,
        cells: Vec::new(),
        page_number: 1,
        bounding_box: Some(bounds),
    };
    let mut owners = Vec::new();
    let mut complete = true;
    let replay = crate::ocr::processor::render_inline_ocr_table_content(
        words,
        &[table],
        Some(&mut |bytes, band| {
            if let Some((top, bottom)) = band {
                owners.push(Owner {
                    bytes,
                    band: Band { top, bottom },
                });
            } else {
                complete = false;
            }
        }),
    );
    (complete && replay == primary.content && owners.len() >= 2).then_some(owners)
}

fn projection_cut(
    bands: impl Iterator<Item = Band>,
    tile: &Range<u32>,
    source_y: impl Fn(u32) -> Option<f64>,
) -> Option<usize> {
    let mut before = 0;
    let mut after = false;
    for band in bands {
        if band.top >= band.bottom {
            return None;
        }
        let top = source_y(band.top)?;
        let bottom = source_y(band.bottom)?;
        if bottom < f64::from(tile.start) && !after {
            before += 1;
        } else if top > f64::from(tile.end) {
            after = true;
        } else {
            return None;
        }
    }
    (before > 0 && after).then_some(before)
}

fn raw_tile_is_empty(proof: &PrimaryProof, source: &IndexedSource, rows: &Range<u32>) -> bool {
    proof.protected.iter().all(|band| {
        band.top < band.bottom
            && (source
                .source_y(band.bottom, proof.frame.1)
                .is_some_and(|y| y < f64::from(rows.start))
                || source
                    .source_y(band.top, proof.frame.1)
                    .is_some_and(|y| y > f64::from(rows.end)))
    })
}

/// The words that the page holds in these rows of the source.
fn words_in_rows<'a>(proof: &'a PrimaryProof, source: &IndexedSource, rows: &Range<u32>) -> Vec<&'a str> {
    let below_top = |y| {
        source
            .source_y(y, proof.frame.1)
            .is_none_or(|y| y >= f64::from(rows.start))
    };
    let above_end = |y| {
        source
            .source_y(y, proof.frame.1)
            .is_none_or(|y| y <= f64::from(rows.end))
    };
    proof
        .words
        .iter()
        .filter(|word| below_top(word.top + word.height) && above_end(word.top))
        .map(|word| word.text.as_str())
        .collect()
}

/// Whether the page reads these lines already: it holds at least half of their words. A second read
/// can fill the place of an unread column with noise, which holds next to none of them.
fn already_read(held: &[&str], lines: &[String]) -> bool {
    let key = |word: &str| {
        word.chars()
            .filter(|letter| letter.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let mut counts = ahash::AHashMap::<String, usize>::new();
    for word in held {
        *counts.entry(key(word)).or_default() += 1;
    }
    let (mut total, mut found) = (0usize, 0usize);
    for word in lines.iter().flat_map(|line| line.split_whitespace()).map(key) {
        if word.is_empty() {
            continue;
        }
        total += 1;
        if let Some(count) = counts.get_mut(&word).filter(|count| **count > 0) {
            *count -= 1;
            found += 1;
        }
    }
    found * 2 >= total
}

fn source_tiles(
    proof: &PrimaryProof,
    source: &IndexedSource,
    max_attempts: usize,
    cancel: impl Fn() -> bool,
) -> Option<Vec<(Range<u32>, SourceColumn)>> {
    let seams = source.seams(&cancel)?;
    let mut candidates = Vec::new();
    for pair in seams.windows(2) {
        if cancel() {
            return None;
        }
        let rows = pair[0]..pair[1];
        if rows.len() <= source.max_tile_rows()
            && (proof.page_owners.is_none() || raw_tile_is_empty(proof, source, &rows))
            && let Some(column) = source.right_column(rows.clone())
        {
            if candidates.len() == max_attempts {
                return None;
            }
            candidates.push((rows, column));
        }
    }
    Some(candidates)
}

pub(super) fn tile_config(plugins: &crate::plugins::set::PluginSet, config: &OcrConfig, dpi: f64) -> OcrConfig {
    let mut config =
        super::ocr_config_with_page_rotation_hint(plugins, config, 0, Some(dpi), true, false, false).into_owned();
    config.element_config = Some(crate::types::OcrElementConfig {
        include_elements: true,
        min_level: OcrElementLevel::Word,
        ..Default::default()
    });
    if config.tesseract_config.is_some() || config.preprocessing.is_some() {
        config.preprocessing = Some(crate::types::ImagePreprocessingConfig {
            target_dpi: dpi as i32,
            deskew: false,
            ..Default::default()
        });
    }
    let options = config.backend_options.get_or_insert_with(|| serde_json::json!({}));
    if let Some(options) = options.as_object_mut() {
        options.insert("use_cache".into(), false.into());
    }
    config
}

struct TileRead {
    rows: Range<u32>,
    lines: Option<Vec<String>>,
}

fn select_complete_run(mut reads: Vec<TileRead>) -> Option<(Range<u32>, Vec<String>)> {
    let mut complete = reads
        .chunk_by_mut(|left, right| left.rows.end == right.rows.start)
        .filter(|run| run.iter().all(|tile| tile.lines.is_some()));
    let run = complete.next()?;
    if complete.next().is_some() {
        return None;
    }
    let rows = run.first()?.rows.start..run.last()?.rows.end;
    let mut text = Vec::new();
    for tile in run {
        text.extend(tile.lines.take()?);
    }
    Some((rows, text))
}

async fn read_tiles(
    plugins: &crate::plugins::set::PluginSet,
    proof: &PrimaryProof,
    source: &IndexedSource,
    backend: &Arc<dyn OcrBackend>,
    config: &OcrConfig,
    attempts: usize,
    cancel: impl Fn() -> bool,
) -> Option<crate::Result<(Range<u32>, Vec<String>)>> {
    let mut config = tile_config(plugins, config, source.dpi);
    let reader = StripReader::new(backend, plugins);
    let mut reads = Vec::new();
    let mut text_bytes = 0usize;
    for (rows, column) in source_tiles(proof, source, attempts, &cancel)? {
        if cancel() {
            return None;
        }
        let png = source.encode(rows.clone())?;
        config.security_limits.get_or_insert_default().max_content_size = source.backend_limit(png.capacity())?;
        if !config.admit_optional_read() {
            return None;
        }
        let read = match reader.read(png, &config).await {
            Ok(read) => read,
            Err(error) => return Some(Err(error)),
        };
        let accepted = accepted_tile_read(&read, reader.builtin_tesseract);
        let result = read.document;
        let frame = (source.width, rows.end - rows.start);
        if !accepted || read.processed_size != Some(frame) || !result.tables.is_empty() {
            return None;
        }
        let elements = Some(result.ocr_elements.as_slice()).filter(|items| !items.is_empty())?;
        if metadata_u32(&result, "word_count")? as usize
            != elements
                .iter()
                .filter(|element| element.level == OcrElementLevel::Word)
                .count()
        {
            return None;
        }
        let lines = if let Some(lines) = right_column(elements, frame, &column) {
            let mut text = Vec::new();
            for (line, _) in lines {
                text_bytes = text_bytes.checked_add(line.len())?;
                if text_bytes > MAX_PRIMARY_BYTES {
                    return None;
                }
                text.push(line.to_owned());
            }
            Some(text)
        } else {
            None
        };
        let lines = lines
            .filter(|lines| proof.page_owners.is_some() || !already_read(&words_in_rows(proof, source, &rows), lines));
        // Strips next to the column that hold words of their own must not refuse it. ~keep
        if lines.is_none() && proof.page_owners.is_none() && !raw_tile_is_empty(proof, source, &rows) {
            continue;
        }
        reads.push(TileRead { rows, lines });
    }
    select_complete_run(reads).map(Ok)
}

fn typed_bands(doc: &InternalDocument, proof: &PrimaryProof) -> Option<Vec<(usize, Band)>> {
    if doc.elements.len() > MAX_OWNERS
        || !doc.relationships.is_empty()
        || doc.tables.len() != 1
        || !doc.images.is_empty()
        || !doc.formulas.is_empty()
        || !doc.form_fields.is_empty()
        || doc.annotations.as_ref().is_some_and(|entries| !entries.is_empty())
    {
        return None;
    }
    let mut owners = Vec::new();
    let mut containers = 0usize;
    let mut saw_table = false;
    for (index, element) in doc.elements.iter().enumerate() {
        if element.anchor.is_some() || !element.annotations.is_empty() {
            return None;
        }
        let band = match element.kind {
            ElementKind::ListStart { .. } => {
                containers += 1;
                continue;
            }
            ElementKind::ListEnd => {
                containers = containers.checked_sub(1)?;
                continue;
            }
            ElementKind::Table { table_index: 0 } if !saw_table => {
                saw_table = true;
                proof.table
            }
            ElementKind::Heading { .. } | ElementKind::Paragraph | ElementKind::ListItem { .. } => {
                let bounds = element.bbox?;
                Band {
                    top: proof.frame.1 - exact_pixel(bounds.y1, proof.frame.1)?,
                    bottom: proof.frame.1 - exact_pixel(bounds.y0, proof.frame.1)?,
                }
            }
            _ => return None,
        };
        if element.page != Some(1) {
            return None;
        }
        owners.push((index, band));
    }
    (containers == 0 && saw_table).then_some(owners)
}

/// Prints the recovered lines after the page. The page is refused when it already prints one of them,
/// or when its text would change in any other way.
fn append(doc: &mut InternalDocument, page: &mut String, lines: &[String]) -> Option<()> {
    let printed = page.split_whitespace().collect::<Vec<_>>().join(" ");
    if lines.iter().any(|line| printed.contains(line.as_str())) {
        return None;
    }
    let text = lines.join("\n");
    let inserted = format!("\n\n{text}");
    let old = crate::rendering::render_plain(doc);
    let element = InternalElement::text(ElementKind::Paragraph, text, 0)
        .with_page(1)
        .with_index(u32::try_from(doc.elements.len()).ok()?);
    doc.elements.push(element);
    let new = crate::rendering::render_plain(doc);
    if new.trim_end().strip_prefix(old.trim_end()) != Some(&inserted) {
        doc.elements.pop();
        return None;
    }
    page.insert_str(page.trim_end().len(), &inserted);
    Some(())
}

fn apply(
    proof: &PrimaryProof,
    source: &IndexedSource,
    doc: &mut InternalDocument,
    page: &mut String,
    rows: Range<u32>,
    lines: Vec<String>,
) -> Option<()> {
    if *page != proof.original_page {
        return None;
    }
    let Some(page_owners) = &proof.page_owners else {
        return append(doc, page, &lines);
    };
    let source_y = |y| source.source_y(y, proof.frame.1);
    let page_owner = projection_cut(page_owners.iter().map(|owner| owner.band), &rows, source_y)?;
    let page_at = page_owners.get(page_owner - 1)?.bytes.end;
    if page.get(page_at..page_at.checked_add(2)?)? != "\n\n" {
        return None;
    }
    let owners = typed_bands(doc, proof)?;
    let typed_owner = projection_cut(owners.iter().map(|(_, band)| *band), &rows, source_y)?;
    let element_at = owners.get(typed_owner)?.0;
    let mut suffix = String::new();
    for element in doc.elements.get(element_at..)? {
        if element.kind != ElementKind::Paragraph || element.depth != 0 || element.text.is_empty() {
            return None;
        }
        suffix.push_str("\n\n");
        suffix.push_str(&element.text);
    }
    let old = crate::rendering::render_plain(doc);
    let byte_at = old.strip_suffix(&suffix)?.len();
    let inserted = format!("\n\n{}", lines.join("\n"));
    let element = InternalElement::text(ElementKind::Paragraph, lines.join("\n"), 0)
        .with_page(1)
        .with_index(u32::try_from(doc.elements.len()).ok()?);
    doc.elements.insert(element_at, element);
    let new = crate::rendering::render_plain(doc);
    let end = byte_at + inserted.len();
    if new.get(..byte_at) != old.get(..byte_at)
        || new.get(byte_at..end) != Some(&inserted)
        || new.get(end..) != old.get(byte_at..)
    {
        doc.elements.remove(element_at);
        return None;
    }
    page.insert_str(page_at, &inserted);
    Some(())
}

pub(in super::super) async fn augment(
    proof: PrimaryProof,
    (doc, page): (&mut InternalDocument, &mut String),
    backend: &Arc<dyn OcrBackend>,
    config: &ExtractionConfig,
    ocr: &OcrConfig,
    pdf: &PdfDocument,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<bool> {
    let attempt = Attempt::new(pdf, 0, Some(proof.raster), config, ocr);
    let cancel = || attempt.cancel.is_some_and(|token| token.is_cancelled());
    let _permit = tokio::select! {
        permit = STRIP_OCR.acquire() => permit.expect("strip semaphore never closes"),
        () = wait_for_cancel(attempt.cancel) => return Err(crate::XbergError::Cancelled),
    };
    if cancel() {
        return Err(crate::XbergError::Cancelled);
    }
    let Some(source) = IndexedSource::load(&attempt) else {
        return Ok(false);
    };
    let attempts = if proof.page_owners.is_some() {
        MAX_ATTEMPTS
    } else {
        MAX_MERGED_ATTEMPTS
    };
    let result = read_tiles(
        config.plugins(),
        &proof,
        &source,
        backend,
        ocr,
        attempts.min(attempt.max_strips),
        cancel,
    )
    .await;
    if cancel() {
        return Err(crate::XbergError::Cancelled);
    }
    let result = match result {
        Some(Err(error @ crate::XbergError::Cancelled)) => return Err(error),
        Some(Err(error)) => {
            tracing::debug!(%error, "optional ordered source-strip OCR failed");
            crate::extractors::image::optional_read_failed(warnings, "source strips", &error);
            return Ok(false);
        }
        Some(Ok(read)) => Some(read),
        None => None,
    };
    Ok(result
        .and_then(|(rows, text)| apply(&proof, &source, doc, page, rows, text))
        .is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(rows: Range<u32>, line: Option<&str>) -> TileRead {
        TileRead {
            rows,
            lines: line.map(|line| vec![line.to_owned()]),
        }
    }

    #[test]
    fn replay_words_keep_measured_recognition_confidence() {
        use crate::types::{OcrBoundingGeometry, OcrConfidence, OcrElement};

        let elements = [("weak", 0.0), ("clear", 87.5)].map(|(text, confidence)| {
            OcrElement::new(
                text.to_owned(),
                OcrBoundingGeometry::Rectangle {
                    left: 10,
                    top: 20,
                    width: 30,
                    height: 15,
                },
                OcrConfidence::from_tesseract(confidence),
            )
            .with_level(OcrElementLevel::Word)
        });
        let words = capture_words(&elements, (80, 80), &mut Vec::new()).expect("words fit the replay frame");
        assert_eq!([words[0].confidence, words[1].confidence], [0.0, 87.5]);
    }

    #[test]
    fn tile_reads_use_native_mode_without_changing_legacy_backend_checks() {
        let mut read = crate::plugins::OcrPageRead {
            document: ExtractedDocument::default(),
            processed_size: Some((100, 100)),
            psm: Some(11),
        };
        read.document.metadata.additional.insert("psm".into(), "3".into());
        assert!(accepted_tile_read(&read, true));
        assert!(!accepted_tile_read(&read, false));

        read.psm = Some(3);
        read.document.metadata.additional.insert("psm".into(), "11".into());
        assert!(!accepted_tile_read(&read, true));
        assert!(accepted_tile_read(&read, false));

        read.document.metadata.additional.insert("psm".into(), "011".into());
        assert!(!accepted_tile_read(&read, false));
        read.psm = Some(11);
        read.document
            .metadata
            .additional
            .insert("word_iterator_skipped_count".into(), 1.into());
        assert!(!accepted_tile_read(&read, true));
    }

    #[test]
    fn only_a_raster_taller_than_one_tile_is_read_in_strips() {
        assert!(supports_run(MAX_TILE_SIDE + 1));
        assert!(!supports_run(MAX_TILE_SIDE));
    }

    #[test]
    fn a_page_merged_from_two_reads_is_held_only_when_the_rows_of_all_its_words_are() {
        for (extra, reading, captured) in [("", "alpha", true), ("", "alpna", true), ("\nunplaced", "alpha", false)] {
            let (mut read, elements) = read_of_two_words_and_a_table(2);
            let table = crate::table_to_markdown(&read.tables[0]);
            read.content = format!("omega\n\n{}\n\n{reading}{extra}", table.trim());
            let proof = PrimaryProof::capture(&read, &elements, (100, 100, 0));
            assert_eq!(proof.is_some(), captured, "{reading:?} {extra:?}");
            assert!(proof.is_none_or(|proof| proof.page_owners.is_none()));
        }
    }

    #[test]
    fn a_strip_of_noise_words_is_unread_and_a_strip_that_holds_the_text_is_read() {
        let lines = ["1. Lorem Ipsum is simply".to_owned(), "dummy text".to_owned()];
        for (held, read) in [
            (&[][..], false),
            (&["entar", "oars", "is", "seal", "vs", "roe"][..], false),
            (&["lorem", "Ipsum", "simply", "text."][..], true),
            (&["text", "text", "text", "text"][..], false),
        ] {
            assert_eq!(already_read(held, &lines), read, "{held:?}");
        }
    }

    #[test]
    fn recovered_lines_follow_a_merged_page_and_change_nothing_else() {
        let mut doc = InternalDocument::new("pdf");
        doc.elements = vec![InternalElement::text(ElementKind::Paragraph, "omega", 0).with_page(1)];
        let mut page = "omega\n".to_owned();
        append(&mut doc, &mut page, &["first".into(), "second".into()]).expect("a plain page takes the lines");
        assert_eq!(page, "omega\n\nfirst\nsecond\n");
        assert_eq!(crate::rendering::render_plain(&doc).trim_end(), page.trim_end());

        let printed = page.clone();
        assert!(append(&mut doc, &mut page, &["new".into(), "first".into()]).is_none());
        assert_eq!((page, doc.elements.len()), (printed, 2));
    }

    #[test]
    fn a_heading_above_the_cut_owns_its_band() {
        let proof = PrimaryProof {
            frame: (100, 100),
            raster: (100, 100, 0),
            protected: Vec::new(),
            page_owners: Some(Vec::new()),
            words: Vec::new(),
            original_page: String::new(),
            original_table: crate::types::Table::default(),
            table: Band { top: 30, bottom: 40 },
        };
        let placed = |kind, top: f64| {
            let mut element = InternalElement::text(kind, "text", 0).with_page(1);
            element.bbox = Some(crate::types::BoundingBox {
                x0: 0.0,
                y0: 90.0 - top,
                x1: 50.0,
                y1: 100.0 - top,
            });
            element
        };
        let mut doc = InternalDocument::new("pdf");
        doc.elements = vec![
            placed(ElementKind::Heading { level: 2 }, 10.0),
            InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1),
            placed(ElementKind::Paragraph, 80.0),
        ];
        doc.tables.push(crate::types::Table::default());

        let bands: Vec<_> = typed_bands(&doc, &proof)
            .expect("a heading is a text owner")
            .into_iter()
            .map(|(index, band)| (index, band.top, band.bottom))
            .collect();
        assert_eq!(bands, [(0, 10, 20), (1, 30, 40), (2, 80, 90)]);
    }

    fn read_of_two_words_and_a_table(counted: u32) -> (ExtractedDocument, Vec<crate::types::OcrElement>) {
        use crate::ocr_metadata_keys::{
            OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
        };

        let table = crate::types::Table {
            cells: vec![vec!["a".into(), "b".into()]],
            page_number: 1,
            bounding_box: Some(crate::types::BoundingBox {
                x0: 0.0,
                y0: 40.0,
                x1: 100.0,
                y1: 60.0,
            }),
            ..Default::default()
        };
        let elements = [("alpha", 10), ("omega", 80)]
            .map(|(text, top)| crate::types::OcrElement {
                text: text.to_owned(),
                geometry: crate::types::OcrBoundingGeometry::Rectangle {
                    left: 0,
                    top,
                    width: 40,
                    height: 10,
                },
                level: OcrElementLevel::Word,
                ..Default::default()
            })
            .to_vec();
        let mut read = ExtractedDocument {
            content: format!("alpha\n\n{}\n\nomega", crate::table_to_markdown(&table).trim()),
            ocr_internal_document: Some(InternalDocument::new("ocr")),
            tables: vec![Arc::new(table)],
            ..Default::default()
        };
        for (key, value) in [
            ("psm", serde_json::json!("11")),
            ("word_count", serde_json::json!(counted)),
            (OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY, serde_json::json!(100)),
            (OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, serde_json::json!(100)),
        ] {
            read.metadata.additional.insert(key.into(), value);
        }
        (read, elements)
    }

    #[test]
    fn a_read_holding_more_printed_words_than_its_first_pass_counted_is_captured() {
        for (counted, captured) in [(1, true), (2, true), (3, false)] {
            let (read, elements) = read_of_two_words_and_a_table(counted);
            let proof = PrimaryProof::capture(&read, &elements, (100, 100, 0));
            assert_eq!(proof.is_some(), captured, "{counted}");
        }
    }

    #[test]
    fn primary_strip_proof_uses_the_selected_native_mode_and_frame() {
        let (mut read, elements) = read_of_two_words_and_a_table(2);
        let proof = PrimaryProof::capture(&read, &elements, (100, 100, 0)).expect("legacy sparse read");
        read.metadata.additional.insert("psm".into(), "011".into());
        assert!(
            !proof.matches(&read),
            "legacy recognition requires the canonical PSM string"
        );
        crate::ocr_receipt::set_processed_size(&mut read.metadata.additional, 80, 80);
        read.ocr_read_receipt = Some(crate::ocr_receipt::OcrReadReceipt {
            processed_size: Some((100, 100)),
            psm: Some(11),
            ..Default::default()
        });
        let native = PrimaryProof::capture(&read, &elements, (100, 100, 0)).expect("native sparse read");
        assert_eq!(native.frame, proof.frame);
        assert!(proof.matches(&read));

        crate::ocr_receipt::set_psm(&mut read.metadata.additional, 11);
        crate::ocr_receipt::set_processed_size(&mut read.metadata.additional, 100, 100);
        for receipt in [
            crate::ocr_receipt::OcrReadReceipt {
                processed_size: Some((80, 80)),
                psm: Some(11),
                ..Default::default()
            },
            crate::ocr_receipt::OcrReadReceipt {
                processed_size: Some((100, 100)),
                psm: Some(3),
                ..Default::default()
            },
            crate::ocr_receipt::OcrReadReceipt::default(),
        ] {
            read.ocr_read_receipt = Some(receipt);
            assert!(!proof.matches(&read), "selected read changed");
            assert!(PrimaryProof::capture(&read, &elements, (100, 100, 0)).is_none());
        }
    }

    #[test]
    fn a_refused_first_or_last_strip_refuses_the_whole_contiguous_run() {
        for (first, last) in [(None, Some("last")), (Some("first"), None)] {
            assert!(select_complete_run(vec![tile(10..20, first), tile(20..30, last)]).is_none());
        }
    }

    #[test]
    fn a_refused_run_cannot_displace_one_complete_run() {
        for (first, last) in [(None, Some("last")), (Some("first"), None)] {
            let selected = select_complete_run(vec![
                tile(10..20, first),
                tile(20..30, last),
                tile(40..50, Some("kept first")),
                tile(50..60, Some("kept last")),
            ]);
            assert_eq!(selected, Some((40..60, vec!["kept first".into(), "kept last".into()])));
        }
    }

    #[test]
    fn two_complete_disjoint_runs_are_ambiguous() {
        assert!(select_complete_run(vec![tile(10..20, Some("first")), tile(30..40, Some("second"))]).is_none());
    }

    #[test]
    fn tile_recognition_never_reads_the_ocr_cache() {
        for backend_options in [None, Some(serde_json::json!({"use_cache": true}))] {
            let config = OcrConfig {
                backend_options,
                ..Default::default()
            };
            let options = tile_config(crate::plugins::set::default_plugin_set(), &config, 72.0)
                .backend_options
                .unwrap();
            assert_eq!(options["use_cache"], serde_json::Value::Bool(false));
        }
    }

    #[test]
    fn tile_recognition_never_applies_deskew_or_auto_rotation() {
        let config = OcrConfig {
            backend: "tesseract".into(),
            ..Default::default()
        };
        let tile = tile_config(crate::plugins::set::default_plugin_set(), &config, 72.0);
        let preprocessing = tile.preprocessing.unwrap();
        assert_eq!(preprocessing.target_dpi, 72);
        assert!(!preprocessing.deskew);
    }

    #[test]
    fn both_cut_neighbors_must_be_wholly_outside_the_inserted_source_band() {
        let body = Band { top: 12, bottom: 20 };
        let table = Band { top: 25, bottom: 30 };
        let after = Band { top: 90, bottom: 99 };
        let cut = |owners: [Band; 3]| projection_cut(owners.into_iter(), &(40..80), |y| Some(f64::from(y)));
        assert_eq!(cut([table, body, after]), Some(2));
        let crossing = Band { top: 25, bottom: 45 };
        assert_eq!(cut([crossing, body, after]), None);
        let touching = Band { top: 80, bottom: 99 };
        assert_eq!(cut([table, body, touching]), None);
        assert_eq!(cut([table, after, body]), None);
    }
}
