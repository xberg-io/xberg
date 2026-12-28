//! Page text with OCR tables inlined, retained-word receipts and hOCR table-row publication.

use super::fragmented_tables::{
    FragmentedTablePolicy, RetainedTableLeaders, apply_fragmented_reconciliation, reconcile_fragmented_hocr_table_rows,
    reconcile_retained_table_leaders,
};
use super::sort_ocr_line_word_refs;
use crate::extractors::security::SecurityLimits;
#[cfg(all(test, feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
use crate::ocr::hocr_parser::DictionaryLineFilter;
use crate::ocr::hocr_parser::parse_hocr_without_claimed_table_rows;
use crate::ocr::processor::ImageOcrPolicy;
use crate::ocr::table::{
    drop_document_elements_claimed_by_tables, drop_document_elements_matching_table_rows, element_center_within_table,
    extract_words_from_tsv, table_retains_region_words,
};
use crate::ocr::types::TesseractConfig;
use crate::table_core::HocrWord;
use crate::types::OcrTable;
use crate::types::extraction::BoundingBox;
use crate::types::internal::{ElementKind, InternalDocument};
use xberg_tesseract::TessPageSegMode;

/// Build content with OCR tables inlined at their correct vertical positions.
///
/// Parses TSV word positions to separate table words from non-table words,
/// groups non-table words into lines and paragraphs, then interleaves
/// paragraphs and table markdown sorted by Y-position.
pub(super) fn build_content_with_inline_tables(tsv_data: &str, tables: &[OcrTable], min_confidence: f64) -> String {
    let words = match extract_words_from_tsv(tsv_data, min_confidence) {
        Ok(w) => w,
        Err(_) => return String::new(),
    };

    render_inline_ocr_table_content(&words, tables, None)
}

pub(super) fn inline_hocr_receipt(
    tsv: &str,
    tables: &[OcrTable],
    min_confidence: f64,
    read: &crate::types::formats::RetainedHocrRead,
) -> Option<crate::types::formats::RetainedHocrProjection> {
    let words = extract_words_from_tsv(tsv, min_confidence).ok()?;
    if words.len() > 1024 {
        return None;
    }
    let mut emitted = Vec::new();
    let text = render_inline_ocr_table_content_impl(
        &words,
        tables,
        None,
        Some(&mut |id, range| {
            emitted.push((id, range));
        }),
    );
    if text.len() > 16 * 1024 {
        return None;
    }
    let key = |word: &HocrWord| {
        Some([
            word.left,
            word.top,
            word.left.checked_add(word.width)?,
            word.top.checked_add(word.height)?,
        ])
    };
    let mut ranges = Vec::new();
    for occurrence in &read.occurrences {
        let Some(token) = read.transcript.get(occurrence.transcript_bytes.clone()) else {
            continue;
        };
        let matches = |word: &HocrWord| word.text == token && key(word) == Some(occurrence.bounds);
        let mut candidates = words.iter().enumerate().filter(|(_, word)| matches(word));
        let Some((id, _)) = candidates.next() else { continue };
        if candidates.next().is_some()
            || read.occurrences.iter().any(|other| {
                other.id != occurrence.id
                    && other.bounds == occurrence.bounds
                    && read.transcript.get(other.transcript_bytes.clone()) == Some(token)
            })
        {
            continue;
        }
        let mut projections = emitted.iter().filter(|(word, _)| *word == id);
        if let Some((_, range)) = projections.next()
            && projections.next().is_none()
            && text.get(range.clone()) == Some(token)
        {
            ranges.push((occurrence.id, range.clone()));
        }
    }
    (!ranges.is_empty()).then_some(crate::types::formats::RetainedHocrProjection { text, ranges })
}

type InlineOcrOwner<'a> = &'a mut dyn FnMut(std::ops::Range<usize>, Option<(u32, u32)>);

pub(crate) fn render_inline_ocr_table_content(
    words: &[HocrWord],
    tables: &[OcrTable],
    observe: Option<InlineOcrOwner<'_>>,
) -> String {
    render_inline_ocr_table_content_impl(words, tables, observe, None)
}

type InlineOcrOccurrence<'a> = &'a mut dyn FnMut(usize, std::ops::Range<usize>);

#[cfg(all(test, feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn render_inline_ocr_table_content_with_occurrences(
    words: &[HocrWord],
    tables: &[OcrTable],
    observe: InlineOcrOccurrence<'_>,
) -> String {
    render_inline_ocr_table_content_impl(words, tables, None, Some(observe))
}

fn observe_inline_word_occurrences<'a>(
    mut offset: usize,
    lines: impl Iterator<Item = &'a [&'a HocrWord]>,
    ids: &std::collections::HashMap<*const HocrWord, usize>,
    observer: &mut dyn FnMut(usize, std::ops::Range<usize>),
) {
    for (line_index, words) in lines.enumerate() {
        offset += usize::from(line_index != 0);
        for (word_index, &word) in words.iter().enumerate() {
            offset += usize::from(
                word_index != 0
                    && !crate::table_core::word_spacing::hocr_words_join_without_space(words[word_index - 1], word),
            );
            let end = offset + word.text.len();
            if let Some(&id) = ids.get(&std::ptr::from_ref(word)) {
                observer(id, offset..end);
            }
            offset = end;
        }
    }
}

/// Separators here must match the offsets [`observe_inline_word_occurrences`] reports. ~keep
fn join_inline_line_words(words: &[&HocrWord]) -> String {
    let mut text = String::new();
    for (index, word) in words.iter().enumerate() {
        if index != 0 && !crate::table_core::word_spacing::hocr_words_join_without_space(words[index - 1], word) {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    text
}

fn render_inline_ocr_table_content_impl(
    words: &[HocrWord],
    tables: &[OcrTable],
    mut observe: Option<InlineOcrOwner<'_>>,
    mut observe_occurrence: Option<InlineOcrOccurrence<'_>>,
) -> String {
    if words.is_empty() {
        return String::new();
    }

    let occurrence_ids = observe_occurrence.as_ref().map(|_| {
        words
            .iter()
            .enumerate()
            .map(|(id, word)| (std::ptr::from_ref(word), id))
            .collect::<std::collections::HashMap<_, _>>()
    });
    let table_bboxes: Vec<_> = tables.iter().filter_map(|t| t.bounding_box.as_ref()).collect();

    let mut non_table_words = Vec::new();
    for word in words {
        let in_table = table_bboxes.iter().any(|bbox| {
            let word_cx = word.mid_x();
            let word_cy = word.mid_y();
            word_cx >= bbox.left && word_cx <= bbox.right && word_cy >= bbox.top && word_cy <= bbox.bottom
        });
        if !in_table {
            non_table_words.push(word);
        }
    }

    if non_table_words.is_empty() && tables.is_empty() {
        return String::new();
    }

    let mut sorted_words = non_table_words;
    sorted_words.sort_by_key(|word| word.mid_y());

    let avg_height = if sorted_words.is_empty() {
        20
    } else {
        let total_h: u64 = sorted_words.iter().map(|w| u64::from(w.height)).sum();
        u32::try_from(total_h / sorted_words.len() as u64).map_or(u32::MAX, |mean| mean.max(1))
    };
    let line_threshold = avg_height / 2;

    struct TextLine<'a> {
        y_center: u32,
        y_sum: u64,
        words: Vec<&'a HocrWord>,
    }

    let mut lines: Vec<TextLine> = Vec::new();
    for word in sorted_words {
        let word_y = word.mid_y();
        if let Some(last_line) = lines.last_mut()
            && word_y.abs_diff(last_line.y_center) <= line_threshold
        {
            last_line.words.push(word);
            last_line.y_sum += word_y as u64;
            last_line.y_center = (last_line.y_sum / last_line.words.len() as u64) as u32;
            continue;
        }
        lines.push(TextLine {
            y_center: word_y,
            y_sum: word_y as u64,
            words: vec![word],
        });
    }
    for line in &mut lines {
        sort_ocr_line_word_refs(&mut line.words);
    }

    let paragraph_gap = avg_height.saturating_mul(2);

    struct Paragraph {
        y_start: u32,
        text: String,
        source_lines: std::ops::Range<usize>,
    }

    let mut paragraphs: Vec<Paragraph> = Vec::new();
    for (source_index, line) in lines.iter().enumerate() {
        if let Some(last_para) = paragraphs.last_mut() {
            let last_y = last_para.y_start;
            if line.y_center.saturating_sub(last_y) <= paragraph_gap {
                last_para.text.push('\n');
                last_para.text.push_str(&join_inline_line_words(&line.words));
                last_para.y_start = line.y_center;
                last_para.source_lines.end = source_index + 1;
                continue;
            }
        }
        paragraphs.push(Paragraph {
            y_start: line.y_center,
            source_lines: source_index..source_index + 1,
            text: join_inline_line_words(&line.words),
        });
    }

    enum ContentElement<'a> {
        Paragraph {
            y: u32,
            text: String,
            lines: std::ops::Range<usize>,
            source_lines: std::ops::Range<usize>,
        },
        Table {
            y: u32,
            markdown: &'a str,
            bottom: Option<u32>,
        },
    }

    let mut elements: Vec<ContentElement> = Vec::new();

    {
        let mut para_idx = 0;
        let mut line_idx = 0;
        for para in &paragraphs {
            let line_count = para.text.matches('\n').count() + 1;
            let first_y = if line_idx < lines.len() {
                lines[line_idx].y_center
            } else {
                para.y_start
            };
            elements.push(ContentElement::Paragraph {
                y: first_y,
                text: para.text.clone(),
                lines: line_idx..line_idx + line_count,
                source_lines: para.source_lines.clone(),
            });
            line_idx += line_count;
            para_idx += 1;
        }
        let _ = para_idx;
    }

    for table in tables {
        if let Some(ref bbox) = table.bounding_box {
            elements.push(ContentElement::Table {
                y: bbox.top,
                bottom: Some(bbox.bottom),
                markdown: &table.markdown,
            });
        } else {
            elements.push(ContentElement::Table {
                y: u32::MAX,
                bottom: None,
                markdown: &table.markdown,
            });
        }
    }

    elements.sort_by_key(|e| match e {
        ContentElement::Paragraph { y, .. } => *y,
        ContentElement::Table { y, .. } => *y,
    });

    let mut output = String::new();
    for elem in &elements {
        let text = match elem {
            ContentElement::Paragraph { text, .. } => text.as_str(),
            ContentElement::Table { markdown, .. } => markdown,
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !output.is_empty() {
            output.push_str("\n\n");
        }
        let start = output.len();
        output.push_str(trimmed);
        if let (Some(observer), Some(ids), ContentElement::Paragraph { source_lines, .. }) =
            (observe_occurrence.as_mut(), &occurrence_ids, elem)
            && let Some(source) = lines.get(source_lines.clone())
            && trimmed == text
            && source
                .iter()
                .flat_map(|line| &line.words)
                .all(|word| !word.text.is_empty() && !word.text.chars().any(char::is_whitespace))
        {
            observe_inline_word_occurrences(
                start,
                source.iter().map(|line| line.words.as_slice()),
                ids,
                &mut **observer,
            );
        }
        if let Some(observer) = observe.as_mut() {
            let band = match elem {
                ContentElement::Paragraph { lines: owned, .. } => lines.get(owned.clone()).and_then(|owned_lines| {
                    let mut words = owned_lines.iter().flat_map(|line| line.words.iter());
                    let first = words.next()?;
                    words.try_fold(
                        (first.top, first.top.checked_add(first.height)?),
                        |(top, bottom), word| Some((top.min(word.top), bottom.max(word.top.checked_add(word.height)?))),
                    )
                }),
                ContentElement::Table { y, bottom, .. } => bottom.map(|bottom| (*y, bottom)),
            };
            observer(start..output.len(), band);
        }
    }

    output
}

/// Flatten hOCR-derived paragraph elements to unformatted text, joined by
/// blank lines (#185).
///
/// This used to also promote large-font, short, single-line paragraphs to
/// `## ` markdown headings using the average `x_fsize` captured per
/// paragraph by `hocr_parser::parse_hocr_to_internal_document`. That baked
/// markdown syntax directly into `OcrExtractionResult::content`, which is
/// consumed unrendered by callers that expect `Plain` output (e.g. the
/// `flat_ocr_page_document` fallback in `extractors/pdf/ocr.rs`), leaking
/// `## ` into supposedly-plain text. It also duplicated the document-global
/// structure pipeline, which classifies headings from the same `x_fsize`
/// attribute across the whole document and is strictly better informed than
/// a single page's local heuristic. That pipeline (driven by
/// `hocr_document`/`internal_document`, not this string) is now the sole
/// owner of heading detection for routes that have it; this function only
/// flattens text. The standalone-image path, which has no structure
/// pipeline behind it, keeps its own font-size-based heading promotion in
/// `extractors/image.rs`, expressed as real `Heading` elements rather than
/// pre-escaped markdown text.
pub(super) fn flatten_hocr_elements_to_text(elements: &[crate::types::internal::InternalElement]) -> String {
    serialize_hocr_elements(elements, |_, _| {})
}

fn serialize_hocr_elements(
    elements: &[crate::types::internal::InternalElement],
    mut observe: impl FnMut(usize, usize),
) -> String {
    let mut output = String::new();
    for (index, element) in elements.iter().enumerate() {
        if matches!(element.kind, ElementKind::PageBreak) || element.text.is_empty() {
            continue;
        }
        if !output.is_empty() {
            output.push_str("\n\n");
        }
        observe(index, output.len());
        output.push_str(&element.text);
    }
    output
}

pub(super) fn capture_retained_hocr_read(
    elements: &[crate::types::internal::InternalElement],
    occurrences: Vec<crate::ocr::hocr_parser::HocrWordOccurrence>,
    dimensions: (u32, u32),
) -> Option<crate::types::formats::RetainedHocrRead> {
    use crate::types::formats::{RetainedHocrOccurrence, RetainedHocrRead};
    if occurrences.is_empty() || dimensions.0 == 0 || dimensions.1 == 0 {
        return None;
    }
    let mut starts = vec![None; elements.len()];
    let transcript = serialize_hocr_elements(elements, |index, start| starts[index] = Some(start));
    if transcript.len() > 16 * 1024 {
        return None;
    }
    let occurrences = occurrences
        .into_iter()
        .map(|word| {
            let index = usize::try_from(word.element).ok()?;
            let start = starts.get(index).copied().flatten()?;
            let element = elements.get(index)?;
            let transcript_bytes = start.checked_add(word.bytes.start)?..start.checked_add(word.bytes.end)?;
            let [left, top, right, bottom] = word.bounds;
            if left >= right
                || top >= bottom
                || right > dimensions.0
                || bottom > dimensions.1
                || transcript.get(transcript_bytes.clone())? != element.text.get(word.bytes.clone())?
            {
                return None;
            }
            Some(RetainedHocrOccurrence {
                id: word.id,
                element: element.id.clone(),
                element_bytes: word.bytes,
                owner_bytes: start..start.checked_add(element.text.len())?,
                owner_bounds: element.bbox,
                transcript_bytes,
                bounds: word.bounds,
            })
        })
        .collect::<Option<_>>()?;
    Some(RetainedHocrRead {
        transcript,
        dimensions,
        occurrences,
        inline_page: None,
        plain_document: None,
    })
}

pub(super) fn document_hocr_receipt(
    read: &crate::types::formats::RetainedHocrRead,
    doc: &mut InternalDocument,
) -> Option<crate::types::formats::RetainedHocrProjection> {
    let page = read.inline_page.as_ref();
    let rendering = crate::rendering::render_plain_with_spans(doc);
    if rendering.text.len() > 16 * 1024 || doc.elements.len() > 1024 {
        return None;
    }
    let mut ranges = Vec::new();
    for occurrence in &read.occurrences {
        if page.is_some_and(|page| !page.ranges.iter().any(|(id, _)| *id == occurrence.id)) {
            continue;
        }
        let Some(bounds) = occurrence.owner_bounds.as_ref() else {
            continue;
        };
        let owner = read.transcript.get(occurrence.owner_bytes.clone())?;
        let matches = |index: usize| {
            let element = &doc.elements[index];
            element.bbox.as_ref().is_some_and(|actual| {
                (actual.x0, actual.y0, actual.x1, actual.y1) == (bounds.x0, bounds.y0, bounds.x1, bounds.y1)
            }) && element.text == owner
        };
        let mut owners = (0..doc.elements.len()).filter(|&index| matches(index));
        let Some(index) = owners.next() else { continue };
        if owners.next().is_some()
            || read.occurrences.iter().any(|other| {
                other.owner_bytes != occurrence.owner_bytes
                    && read.transcript.get(other.owner_bytes.clone()) == Some(owner)
                    && other.owner_bounds.as_ref().is_some_and(|other| {
                        (other.x0, other.y0, other.x1, other.y1) == (bounds.x0, bounds.y0, bounds.x1, bounds.y1)
                    })
            })
        {
            continue;
        }
        let Some((start, end)) = rendering.spans.by_element[index] else {
            continue;
        };
        let end = end.min(rendering.spans.body_end);
        if rendering.text.get(start..end).map(str::trim_end) != Some(owner) {
            continue;
        }
        let range =
            start.checked_add(occurrence.element_bytes.start)?..start.checked_add(occurrence.element_bytes.end)?;
        if range.end <= end && rendering.text.get(range.clone()) == owner.get(occurrence.element_bytes.clone()) {
            ranges.push((occurrence.id, range));
            doc.elements[index]
                .ocr_source_spans
                .push(crate::types::internal::OcrSourceSpan {
                    owner: occurrence.element.clone(),
                    occurrence: occurrence.id,
                    replacement: None,
                    insertion: None,
                    panel_order: None,
                    source: occurrence.element_bytes.clone(),
                    destination: occurrence.element_bytes.start,
                });
        }
    }
    (!ranges.is_empty()).then_some(crate::types::formats::RetainedHocrProjection {
        text: rendering.text,
        ranges,
    })
}

#[cfg(all(test, feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn serialize_hocr_occurrences(
    hocr: &str,
    dictionary_filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
    expected: &str,
) -> Option<Vec<crate::ocr::hocr_parser::HocrWordOccurrence>> {
    let (parsed, receipts) = crate::ocr::hocr_parser::parse_hocr_with_occurrences(hocr, dictionary_filter, page_offset);
    let mut starts = vec![None; parsed.document.elements.len()];
    let replay = serialize_hocr_elements(&parsed.document.elements, |index, start| starts[index] = Some(start));
    if replay != expected {
        return None;
    }
    let mut receipts = receipts?;
    for receipt in &mut receipts {
        let index = usize::try_from(receipt.element).ok()?;
        let offset = starts.get(index).copied().flatten()?;
        let element = parsed.document.elements.get(index)?;
        let local = element.text.get(receipt.bytes.clone())?;
        let bytes = offset.checked_add(receipt.bytes.start)?..offset.checked_add(receipt.bytes.end)?;
        if replay.get(bytes.clone())? != local {
            return None;
        }
        receipt.bytes = bytes;
    }
    Some(receipts)
}

/// Tesseract's call into [`drop_document_elements_claimed_by_tables`] (#1571). `hocr_document` is parsed from the raw
/// hOCR before table detection runs, and `build_content_with_inline_tables` repairs only the `content`
/// string (and is skipped for Plain/Djot output), so the element tree needs this regardless of
/// `output_format`. ~keep
pub(super) fn filter_elements_covered_by_tables(
    document: &mut InternalDocument,
    tables: &[OcrTable],
    ignore_marks: bool,
    mark_words: &[HocrWord],
) {
    drop_document_elements_claimed_by_tables(
        document,
        tables
            .iter()
            .filter_map(|table| Some((ocr_table_bbox(table)?, table.cells.as_slice()))),
        ignore_marks,
        mark_words,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn publish_hocr_table_rows(
    document: &mut InternalDocument,
    tables: &mut [OcrTable],
    hocr: Option<&str>,
    tsv: Option<&str>,
    mark_words: &[HocrWord],
    config: &TesseractConfig,
    policy: ImageOcrPolicy,
    limits: &SecurityLimits,
) {
    let leader_aware = matches!(
        policy,
        ImageOcrPolicy::StandaloneAutoTableRows | ImageOcrPolicy::StandaloneDotLeaderRows
    ) || (config.known_full_page_scan && config.psm == TessPageSegMode::PSM_SINGLE_BLOCK as u8);
    if let Some(leaders) = hocr
        .zip(tsv)
        .filter(|_| leader_aware)
        .and_then(|(hocr, tsv)| reconcile_retained_table_leaders(hocr, document, tables, tsv, config, limits))
    {
        // An exact-only match cannot resolve which physical row owned the table slot.
        if let RetainedTableLeaders::Reconciled(reconciled) = leaders {
            *document = *reconciled;
            claim_rows_left_by_proof(document, tables, mark_words);
        }
        return;
    }

    let allow_dot_leader = policy == ImageOcrPolicy::StandaloneDotLeaderRows;
    let reconciled = hocr.and_then(|hocr| {
        tsv.and_then(|tsv| {
            reconcile_fragmented_hocr_table_rows(
                hocr,
                document,
                tables,
                tsv,
                FragmentedTablePolicy {
                    config,
                    allow_dot_leader,
                },
                limits,
            )
        })
        .or_else(|| {
            reconcile_grouped_hocr_table_rows(hocr, document, tables, mark_words, config.page_number, allow_dot_leader)
                .map(|document| (document, Vec::new()))
        })
    });
    if let Some((reconciled, bounds)) = reconciled {
        if apply_fragmented_reconciliation(document, tables, reconciled, bounds) && leader_aware {
            claim_rows_left_by_proof(document, tables, mark_words);
        }
    } else {
        filter_elements_covered_by_tables(document, tables, leader_aware, mark_words);
    }
}

/// Claim the rows a leader-aware proof could not match out of the document it returned. The proof
/// leaves those lines deliberately, so only a row match may remove one; the table's rectangle must
/// not claim every line its centre falls in (#2503).
fn claim_rows_left_by_proof(document: &mut InternalDocument, tables: &[OcrTable], mark_words: &[HocrWord]) {
    if !document.elements.iter().any(|element| !element.text.trim().is_empty()) {
        return;
    }
    drop_document_elements_matching_table_rows(
        document,
        tables
            .iter()
            .filter_map(|table| Some((ocr_table_bbox(table)?, table.cells.as_slice()))),
        true,
        mark_words,
    );
}

pub(super) fn ocr_table_bbox(table: &OcrTable) -> Option<BoundingBox> {
    let bbox = table.bounding_box.as_ref()?;
    Some(BoundingBox {
        x0: f64::from(bbox.left),
        y0: f64::from(bbox.top),
        x1: f64::from(bbox.right),
        y1: f64::from(bbox.bottom),
    })
}

fn reconcile_grouped_hocr_table_rows(
    hocr: &str,
    document: &InternalDocument,
    tables: &[OcrTable],
    mark_words: &[HocrWord],
    page_number: u32,
    ignore_marks: bool,
) -> Option<InternalDocument> {
    let [table] = tables else {
        return None;
    };
    let bbox = ocr_table_bbox(table)?;
    let groups_table_lines = document
        .elements
        .iter()
        .any(|element| element.text.trim().contains('\n') && element_center_within_table(element, &bbox));
    if !groups_table_lines || table_retains_region_words(&document.elements, &bbox, &table.cells, mark_words) {
        return None;
    }
    let mut reconciled = parse_hocr_without_claimed_table_rows(hocr, page_number, &bbox, &table.cells, ignore_marks);
    // The lines of the read stay with the page: a claimed row left the text, not the read. ~keep
    reconciled.ocr_word_lines.clone_from(&document.ocr_word_lines);
    Some(reconciled)
}
