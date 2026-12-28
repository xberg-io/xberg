//! Multi-frame TIFF OCR: every frame is read on its own and becomes one page (#3447).

use super::ImageExtractor;
use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extraction::image_tiff::{SingleFrameScratch, TiffIfdWalk, TiffWalkEnd};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, InternalElementId, RelationshipTarget};
use crate::types::metadata_keys::{MEAN_TEXT_CONF, OCR_FRAMES_READ, WORD_COUNT};
use crate::types::page::{PageStructure, PageUnitType};
use crate::types::{ExtractedImage, OcrPageFailure, ProcessingWarning};

const WARNING_SOURCE: &str = "tiff_frames";

/// Whether the file is read frame by frame: it holds several frames, or one frame followed by a
/// directory that could not be read (which must be reported rather than dropped).
pub(super) fn reads_by_frame(walk: &TiffIfdWalk) -> bool {
    walk.offsets.len() > 1 || (walk.offsets.len() == 1 && matches!(walk.end, TiffWalkEnd::Broken(_)))
}

/// The warning for a frame chain that ends at an unreadable directory.
pub(super) fn walk_warning(walk: &TiffIfdWalk) -> Option<ProcessingWarning> {
    let TiffWalkEnd::Broken(reason) = &walk.end else {
        return None;
    };
    Some(ProcessingWarning {
        source: std::borrow::Cow::Borrowed(WARNING_SOURCE),
        message: std::borrow::Cow::Owned(format!(
            "TIFF frame {} and any frames after it were not read: {reason}; {} frames were read",
            walk.offsets.len() + 1,
            walk.offsets.len()
        )),
    })
}

/// A page count without byte ranges, for a document whose units are all pages.
pub(super) fn page_count_metadata(total: usize) -> PageStructure {
    PageStructure {
        total_count: u32::try_from(total).unwrap_or(u32::MAX),
        unit_type: PageUnitType::Page,
        boundaries: Vec::new(),
        pages: Vec::new(),
    }
}

/// The document-level properties every frame image shares.
pub(super) struct FrameImageSpec<'a> {
    pub format: &'a str,
    pub dimensions: (u32, u32),
    pub image_kind: Option<crate::types::ImageKind>,
    pub kind_confidence: Option<f32>,
    pub limits: &'a crate::extractors::security::SecurityLimits,
}

/// One compact image per frame of a multi-frame TIFF (#3669).
///
/// A multi-frame TIFF returned whole is read as only its first frame by most consumers. Each
/// frame is isolated with the same single-frame slice `ocr_tiff_frames` builds and re-encoded
/// into its own buffer, so every page gets its own image with its `page_number` set, as a PDF's
/// per-page images do, without retaining a copy of the whole file per frame.
pub(super) fn frame_images(content: &[u8], walk: &TiffIfdWalk, spec: &FrameImageSpec<'_>) -> Vec<ExtractedImage> {
    let Some(mut scratch) = SingleFrameScratch::new(content) else {
        return Vec::new();
    };
    walk.offsets
        .iter()
        .enumerate()
        .filter_map(|(index, offset)| {
            let frame = scratch.select(*offset)?;
            let (width, height) = frame_dimensions(frame).unwrap_or(spec.dimensions);
            let (data, format) = compact_frame(frame, index, spec.limits);
            Some(ExtractedImage {
                data,
                format: std::borrow::Cow::Owned(format.unwrap_or(spec.format).to_string()),
                image_index: u32::try_from(index).unwrap_or(u32::MAX),
                page_number: Some(u32::try_from(index + 1).unwrap_or(u32::MAX)),
                width: Some(width),
                height: Some(height),
                colorspace: None,
                bits_per_component: None,
                is_mask: false,
                description: None,
                ocr_result: None,
                bounding_box: None,
                source_path: None,
                image_kind: spec.image_kind,
                kind_confidence: spec.kind_confidence,
                cluster_id: None,
                caption: None,
                qr_codes: Vec::new(),
            })
        })
        .collect()
}

/// Re-encode a frame into its own compact buffer so holding every frame in the result does not
/// retain one full copy of the source file per frame. A frame that cannot be re-encoded keeps its
/// image entry and placeholder but drops its bytes: retaining its single-frame slice would hold a
/// copy of the whole source file per failed frame.
fn compact_frame(
    frame: &[u8],
    index: usize,
    limits: &crate::extractors::security::SecurityLimits,
) -> (bytes::Bytes, Option<&'static str>) {
    match crate::core::image_encode::transcode(
        frame,
        "tiff",
        crate::core::config::extraction::ImageOutputFormat::Png,
        limits,
    ) {
        Ok((data, format)) => (bytes::Bytes::from(data), Some(format)),
        Err(error) => {
            tracing::warn!(
                page = index + 1,
                %error,
                "TIFF frame could not be re-encoded; dropping its bytes and keeping its page placeholder"
            );
            (bytes::Bytes::new(), None)
        }
    }
}

/// The frame's pixel dimensions from its directory, without decoding the raster.
fn frame_dimensions(frame: &[u8]) -> Option<(u32, u32)> {
    let mut decoder = tiff::decoder::Decoder::new(std::io::Cursor::new(frame)).ok()?;
    decoder.dimensions().ok()
}

/// Give every frame image its element on its own page, and list the pages so the renderer
/// emits a page marker for each. Images already on the document keep their indices.
pub(super) fn attach_frame_images(target: &mut InternalDocument, images: Vec<ExtractedImage>) {
    if images.is_empty() {
        return;
    }
    let dropped = images.iter().filter(|image| image.data.is_empty()).count();
    if dropped > 0 {
        target.processing_warnings.push(ProcessingWarning {
            source: std::borrow::Cow::Borrowed(WARNING_SOURCE),
            message: std::borrow::Cow::Owned(format!(
                "{dropped} TIFF frames could not be re-encoded; their image bytes were dropped and their page placeholders kept"
            )),
        });
    }
    let mut last_page = 0;
    for (offset, mut image) in images.into_iter().enumerate() {
        let page_number = image
            .page_number
            .unwrap_or_else(|| u32::try_from(offset + 1).unwrap_or(u32::MAX));
        let image_index = target.images.len() as u32;
        image.image_index = image_index;
        image.page_number = Some(page_number);
        target.images.push(image);
        // Keep the placeholder with its page's content rather than after every later page.
        let placeholder = InternalElement::text(ElementKind::Image { image_index }, "", 0).with_page(page_number);
        let insert_at = target
            .elements
            .iter()
            .rposition(|element| element.page == Some(page_number))
            .map(|index| index + 1)
            .or_else(|| {
                target
                    .elements
                    .iter()
                    .position(|element| element.page.is_some_and(|page| page > page_number))
            })
            .unwrap_or(target.elements.len());
        target.elements.insert(insert_at, placeholder);
        shift_relationship_indices(&mut target.relationships, insert_at);
        if let Some(page) = target
            .prebuilt_pages
            .as_mut()
            .and_then(|pages| pages.iter_mut().find(|page| page.page_number == page_number))
        {
            page.image_indices.push(image_index);
        }
        last_page = last_page.max(page_number);
    }
    if target.page_numbers.is_empty() {
        target.page_numbers = (1..=last_page).collect();
    }
}

/// Move every relationship endpoint at or after `insert_at` one element later.
fn shift_relationship_indices(relationships: &mut [crate::types::internal::Relationship], insert_at: usize) {
    for relationship in relationships {
        if relationship.source as usize >= insert_at {
            relationship.source += 1;
        }
        if let RelationshipTarget::Index(target) = &mut relationship.target
            && *target as usize >= insert_at
        {
            *target += 1;
        }
    }
}

/// Drop image elements that point at no image, so a frame's placeholder can be replaced by its
/// own frame image without leaving a second reference behind.
///
/// Removing elements shifts the indices of every element after them, so surviving relationships
/// are remapped through the old-to-new index map. A relationship whose source or index target is
/// removed goes with it, as the PDF OCR path's `remap_relationships` does.
fn drop_unbacked_image_elements(doc: &mut InternalDocument) {
    let image_count = doc.images.len() as u32;
    let mut next = 0u32;
    let old_to_new: Vec<Option<u32>> = doc
        .elements
        .iter()
        .map(|element| {
            let removed = matches!(element.kind, ElementKind::Image { image_index } if image_index >= image_count);
            if removed {
                None
            } else {
                let index = next;
                next += 1;
                Some(index)
            }
        })
        .collect();
    let mut flags = old_to_new.iter().map(Option::is_none);
    doc.elements.retain(|_| !flags.next().unwrap_or(false));
    doc.relationships.retain_mut(|relationship| {
        let Some(source) = old_to_new.get(relationship.source as usize).copied().flatten() else {
            return false;
        };
        relationship.source = source;
        if let RelationshipTarget::Index(target) = &mut relationship.target {
            let Some(remapped) = old_to_new.get(*target as usize).copied().flatten() else {
                return false;
            };
            *target = remapped;
        }
        true
    });
}

impl ImageExtractor {
    /// OCR each frame as its own single-frame TIFF and join the results in frame order, tagging
    /// every element, table, page and OCR element with its frame number.
    ///
    /// Frames are read one at a time: each holds a full copy of the file and a decoded raster,
    /// so reading them concurrently would multiply the peak by the thread budget. A frame whose
    /// OCR fails is recorded in `ocr_page_failures` and leaves a blank page; the remaining
    /// frames are still read. When every frame fails, the last error is returned.
    pub(super) async fn ocr_tiff_frames(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
        walk: &TiffIfdWalk,
        images: Vec<ExtractedImage>,
    ) -> Result<InternalDocument> {
        let mut doc = InternalDocument::new("image");
        let mut pages = Vec::with_capacity(walk.offsets.len());
        let mut text_pages = Vec::new();
        let mut ocr_elements = Vec::new();
        let mut stats = OcrStats::default();
        let mut last_error = None;
        let mut scratch = SingleFrameScratch::new(content);
        for (index, offset) in walk.offsets.iter().enumerate() {
            let page_number = u32::try_from(index + 1).unwrap_or(u32::MAX);
            let read = match scratch.as_mut().and_then(|scratch| scratch.select_shared(*offset)) {
                Some(frame_bytes) => {
                    #[cfg(feature = "pdf")]
                    let frame_config = crate::extractors::pdf::ocr::for_frame(config, index);
                    #[cfg(feature = "pdf")]
                    let frame_config = frame_config.as_ref();
                    #[cfg(not(feature = "pdf"))]
                    let frame_config = config;
                    let frame_config = frame_config_for_page(frame_config, page_number);
                    Box::pin(self.ocr_one_image(&frame_bytes, mime_type, &frame_config)).await
                }
                None => Err(crate::XbergError::parsing(format!(
                    "TIFF frame {page_number} has an unreadable directory"
                ))),
            };
            let frame = match read {
                Ok(frame) => frame,
                Err(error @ (crate::XbergError::Cancelled | crate::XbergError::Io(_))) => return Err(error),
                Err(error) => {
                    tracing::warn!(page = page_number, %error, "TIFF frame OCR failed; continuing with the next frame");
                    doc.ocr_page_failures.push(OcrPageFailure {
                        page: page_number,
                        error: error.to_string(),
                        recovered: false,
                    });
                    doc.processing_warnings.push(ProcessingWarning {
                        source: std::borrow::Cow::Borrowed(WARNING_SOURCE),
                        message: std::borrow::Cow::Owned(format!(
                            "TIFF frame {page_number} could not be read: {error}"
                        )),
                    });
                    last_error = Some(error);
                    pages.push(blank_page(page_number));
                    continue;
                }
            };
            stats.add(&frame.metadata);
            if stats.frames == 1 {
                adopt_first_frame(&mut doc, &frame);
            }
            let mut page = append_frame(&mut doc, frame, page_number, &mut ocr_elements);
            page.page_number = page_number;
            if !page.content.trim().is_empty() {
                text_pages.push(page_number);
            }
            pages.push(page);
        }
        if stats.frames == 0
            && let Some(error) = last_error
        {
            return Err(error);
        }

        stats.write_into(&mut doc.metadata);
        doc.processing_warnings.extend(walk_warning(walk));
        doc.metadata.pages = Some(page_count_metadata(pages.len()));
        doc.page_numbers = (1..=u32::try_from(pages.len()).unwrap_or(u32::MAX)).collect();
        doc.prebuilt_pages = Some(pages);
        doc.ocr_text_pages = text_pages;
        doc.prebuilt_ocr_elements = (!ocr_elements.is_empty()).then_some(ocr_elements);
        if !images.is_empty() {
            drop_unbacked_image_elements(&mut doc);
            attach_frame_images(&mut doc, images);
        }
        doc.mime_type = mime_type.to_string();
        Ok(doc)
    }
}

/// The frame's extraction config with its true page number stamped into the OCR options, so a
/// frame after the first reports its own page on timeout warnings and OCR elements.
fn frame_config_for_page<'a>(
    config: &'a crate::core::config::ExtractionConfig,
    page_number: u32,
) -> std::borrow::Cow<'a, crate::core::config::ExtractionConfig> {
    if page_number <= 1 {
        return std::borrow::Cow::Borrowed(config);
    }
    let plugins = std::sync::Arc::clone(config.plugins());
    let mut config = config.clone();
    let ocr = config.ocr.get_or_insert_with(Default::default);
    crate::core::config::ocr::stamp_page_number_hint(&plugins, ocr, page_number);
    let frame = page_number as usize - 1;
    config.runtime.ocr_call_budget = config.runtime.ocr_call_budget.map(|budget| budget.starting_at(frame));
    std::borrow::Cow::Owned(config)
}

/// Word-weighted OCR figures across the frames that were read.
#[derive(Default)]
struct OcrStats {
    frames: usize,
    words: u64,
    confidence_weight: f64,
    confidence_sum: f64,
}

impl OcrStats {
    fn add(&mut self, metadata: &crate::types::Metadata) {
        self.frames += 1;
        let words = metadata.additional.get(WORD_COUNT).and_then(serde_json::Value::as_u64);
        self.words += words.unwrap_or(0);
        // -1 is Tesseract's "no confidence available" sentinel.
        let confidence = metadata
            .additional
            .get(MEAN_TEXT_CONF)
            .and_then(serde_json::Value::as_f64)
            .filter(|confidence| *confidence >= 0.0);
        if let Some(confidence) = confidence {
            let weight = words.unwrap_or(1).max(1) as f64;
            self.confidence_weight += weight;
            self.confidence_sum += confidence * weight;
        }
    }

    /// Replace the first frame's word count and mean confidence with the whole document's.
    fn write_into(&self, metadata: &mut crate::types::Metadata) {
        if metadata.additional.contains_key(WORD_COUNT) {
            metadata
                .additional
                .insert(WORD_COUNT.into(), serde_json::Value::from(self.words));
        }
        if self.confidence_weight > 0.0 && metadata.additional.contains_key(MEAN_TEXT_CONF) {
            metadata.additional.insert(
                MEAN_TEXT_CONF.into(),
                serde_json::Value::from(self.confidence_sum / self.confidence_weight),
            );
        }
        metadata
            .additional
            .insert(OCR_FRAMES_READ.into(), serde_json::Value::from(self.frames as u64));
    }
}

/// The document takes what describes it as a whole from the first frame that was read.
fn adopt_first_frame(target: &mut InternalDocument, frame: &InternalDocument) {
    target.metadata = frame.metadata.clone();
    target.adopted_ocr_document = frame.adopted_ocr_document;
}

/// Appends one frame's content to `target`, tagged with its page number, and returns its page.
fn append_frame(
    target: &mut InternalDocument,
    mut frame: InternalDocument,
    page_number: u32,
    ocr_elements: &mut Vec<crate::types::ocr_elements::OcrElement>,
) -> crate::types::PageContent {
    let element_base = target.elements.len() as u32;
    let table_base = target.tables.len() as u32;
    let image_base = target.images.len() as u32;
    let frame_has_images = !frame.images.is_empty();
    // Region-only layout OCR frames carry text elements but no prebuilt page.
    let fallback_content = frame
        .prebuilt_pages
        .is_none()
        .then(|| crate::rendering::render_plain(&frame));

    for mut element in frame.elements {
        element.page = Some(page_number);
        match &mut element.kind {
            ElementKind::Table { table_index } => *table_index += table_base,
            ElementKind::Image { image_index } if frame_has_images => *image_index += image_base,
            _ => {}
        }
        let merged_index = target.elements.len() as u32;
        element.id =
            InternalElementId::generate(element.kind.discriminant(), &element.text, element.page, merged_index);
        target.push_element(element);
    }
    for mut relationship in frame.relationships {
        relationship.source += element_base;
        if let RelationshipTarget::Index(target_index) = &mut relationship.target {
            *target_index += element_base;
        }
        target.push_relationship(relationship);
    }
    let table_ids = renumber_tables(&mut frame.tables, page_number, target.tables.len());
    target.tables.append(&mut frame.tables);
    target.images.append(&mut frame.images);
    for formula in &mut frame.formulas {
        formula.page = Some(page_number);
    }
    target.formulas.append(&mut frame.formulas);
    target.processing_warnings.append(&mut frame.processing_warnings);
    for mut failure in frame.ocr_page_failures {
        failure.page = page_number;
        target.ocr_page_failures.push(failure);
    }
    if let Some(usage) = frame.llm_usage {
        target.llm_usage.get_or_insert_with(Vec::new).extend(usage);
    }
    for mut element in frame.prebuilt_ocr_elements.into_iter().flatten() {
        element.page_number = page_number;
        ocr_elements.push(element);
    }

    let frame_page = frame
        .prebuilt_pages
        .and_then(|frame_pages| frame_pages.into_iter().next());
    let image_offset = if frame_has_images { image_base } else { 0 };
    finish_page(frame_page, fallback_content, (page_number, image_offset), &table_ids)
}

/// Moves a frame's tables onto its page and gives them document-wide ids in merged order, since
/// each frame numbers its own tables from `table-1`. Returns the frame's old id to new id map.
fn renumber_tables(
    tables: &mut [crate::types::Table],
    page_number: u32,
    tables_before: usize,
) -> std::collections::HashMap<String, String> {
    let mut ids = std::collections::HashMap::new();
    for table in tables {
        table.page_number = page_number;
        if let Some(old) = table.table_id.take() {
            let next = format!("table-{}", tables_before + ids.len() + 1);
            table.table_id = Some(ids.entry(old).or_insert(next).clone());
        }
    }
    ids
}

/// The frame's page: its own prebuilt page, or one rendered from its elements, with its tables
/// and image indices moved to their merged positions.
fn finish_page(
    frame_page: Option<crate::types::PageContent>,
    fallback_content: Option<String>,
    (page_number, image_offset): (u32, u32),
    table_ids: &std::collections::HashMap<String, String>,
) -> crate::types::PageContent {
    let mut page = match (frame_page, fallback_content) {
        (Some(page), _) => page,
        (None, Some(content)) => {
            let mut page = blank_page(page_number);
            page.is_blank = Some(content.trim().is_empty());
            page.content = content;
            page
        }
        (None, None) => blank_page(page_number),
    };
    page.tables = page
        .tables
        .iter()
        .map(|table| {
            let mut table = crate::types::Table::clone(table);
            table.page_number = page_number;
            table.table_id = table.table_id.as_ref().and_then(|id| table_ids.get(id).cloned());
            std::sync::Arc::new(table)
        })
        .collect();
    for index in &mut page.image_indices {
        *index += image_offset;
    }
    page
}

fn blank_page(page_number: u32) -> crate::types::PageContent {
    crate::types::PageContent {
        page_number,
        content: String::new(),
        tables: vec![],
        image_indices: vec![],
        image_preprocessing: None,
        hierarchy: None,
        is_blank: Some(true),
        layout_regions: Vec::new(),
        speaker_notes: None,
        section_name: None,
        sheet_name: None,
        ocr_confidence: None,
        native_content: None,
        geometry: None,
        viewports: Vec::new(),
    }
}

#[cfg(test)]
#[path = "image_tiff_frames_tests.rs"]
mod tests;
