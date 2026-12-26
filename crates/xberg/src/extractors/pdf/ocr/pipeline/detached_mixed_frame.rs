use super::RunPageParagraphs;

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
use crate::types::{BoundingBox, ExtractedDocument};

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) fn supports(config: &crate::core::config::ExtractionConfig, page_count: Option<usize>) -> bool {
    #[cfg(feature = "layout-types")]
    if config.layout.is_some() {
        return false;
    }
    page_count == Some(1)
        && config.ocr.as_ref().is_none_or(|ocr| ocr.auto_rotate.is_none())
        // This moves boxes into page points and changes no text. A structured format assembles
        // headings and tables from the raster-frame boxes, so the move is verified for Plain
        // output only. ~keep
        && config.output_format == crate::core::config::OutputFormat::Plain
        && config.content_filter.is_none()
        && !crate::image::dpi::images_block_is_set(config.images.as_ref())
        && config.redaction.is_none()
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) fn stock_mixed_read(read: &ExtractedDocument) -> bool {
    read.document.is_none()
        && read.raw_ocr_source_frame.is_none()
        && read.formulas.is_empty()
        && read.form_fields.is_empty()
        && read.annotations.is_empty()
        && read.images.is_empty()
        && matches!(read.tables.len(), 1 | 2)
        && read.ocr_internal_document.as_ref().is_some_and(plain_text_block)
        && super::super::document::resolved_ocr_correction_degrees(&read.metadata).unwrap_or(0) == 0
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn plain_text_block(doc: &crate::types::internal::InternalDocument) -> bool {
    use crate::types::{ContentLayer, internal::ElementKind, ocr_elements::OcrElementLevel};

    let [element] = doc.elements.as_slice() else {
        return false;
    };
    let text = element.text.trim();
    matches!(
        element.kind,
        ElementKind::OcrText {
            level: OcrElementLevel::Block
        }
    ) && element.depth == 0
        && element.layer == ContentLayer::Body
        && element.anchor.is_none()
        && element.annotations.is_empty()
        && element
            .attributes
            .as_ref()
            .is_none_or(|attrs| attrs.keys().all(|key| stock_block_attribute(key)))
        && !text.is_empty()
        && text.lines().count() == 1
        && !crate::pdf::structure::pipeline::looks_like_list_item(text)
        && !doc.ocr_text_claimed_by_tables
        && doc.relationships.is_empty()
        && doc.images.is_empty()
        && doc.tables.is_empty()
        && doc.diagrams.is_empty()
        && doc.uris.is_empty()
        && doc.annotations.as_ref().is_none_or(Vec::is_empty)
        && doc.form_fields.is_empty()
        && doc.formulas.is_empty()
        && doc.recorded_formulas.is_empty()
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn stock_block_attribute(key: &str) -> bool {
    use crate::ocr::hocr_parser::{
        HOCR_BASELINE_CONST_ATTRIBUTE, HOCR_BASELINE_SLOPE_ATTRIBUTE, HOCR_BLOCK_ID_ATTRIBUTE,
        HOCR_BOLD_FRACTION_ATTRIBUTE, HOCR_FONT_SIZE_ATTRIBUTE, HOCR_ITALIC_FRACTION_ATTRIBUTE,
        HOCR_LINE_FONT_SIZES_ATTRIBUTE, HOCR_LINE_X_HEIGHTS_ATTRIBUTE, HOCR_X_ASCENDERS_ATTRIBUTE,
        HOCR_X_DESCENDERS_ATTRIBUTE, HOCR_X_HEIGHT_ATTRIBUTE,
    };

    matches!(
        key,
        HOCR_BASELINE_CONST_ATTRIBUTE
            | HOCR_BASELINE_SLOPE_ATTRIBUTE
            | HOCR_BLOCK_ID_ATTRIBUTE
            | HOCR_BOLD_FRACTION_ATTRIBUTE
            | HOCR_FONT_SIZE_ATTRIBUTE
            | HOCR_ITALIC_FRACTION_ATTRIBUTE
            | HOCR_LINE_FONT_SIZES_ATTRIBUTE
            | HOCR_LINE_X_HEIGHTS_ATTRIBUTE
            | HOCR_X_ASCENDERS_ATTRIBUTE
            | HOCR_X_DESCENDERS_ATTRIBUTE
            | HOCR_X_HEIGHT_ATTRIBUTE
    )
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) fn place_table_in_render(
    read: &mut ExtractedDocument,
    render: (u32, u32),
    points: (f32, f32),
) -> Option<(f32, f32)> {
    let preprocessing = read.metadata.image_preprocessing.as_ref()?;
    let processed = super::super::document::processed_ocr_layout_dimensions(&read.metadata)?;
    let resized = preprocessing.new_dimensions?;
    let original = preprocessing.original_dimensions;
    if render.0 == 0
        || render.1 == 0
        || (original.width, original.height) != (render.0 as usize, render.1 as usize)
        || (resized.width, resized.height) != (processed.0 as usize, processed.1 as usize)
        || processed == render
        || ![points.0, points.1]
            .into_iter()
            .all(|value| value.is_finite() && value > 0.0)
    {
        return None;
    }
    let text_bbox = read.ocr_internal_document.as_ref()?.elements.first()?.bbox?;
    let boxes = read
        .tables
        .iter()
        .map(|table| table.bounding_box)
        .collect::<Option<Vec<_>>>()?;
    if !matches!(boxes.len(), 1 | 2)
        || !in_frame(text_bbox, processed)
        || boxes.iter().any(|bbox| !in_frame(*bbox, processed))
        || boxes.windows(2).any(|pair| pair[0].y1 >= pair[1].y0)
        || text_bbox.y1 > boxes.first()?.y0
    {
        return None;
    }
    let sx = f64::from(render.0) / f64::from(processed.0);
    let sy = f64::from(render.1) / f64::from(processed.1);
    for (table, bbox) in read.tables.iter_mut().zip(boxes) {
        let table = std::sync::Arc::make_mut(table);
        table.bounding_box = Some(BoundingBox {
            x0: bbox.x0 * sx,
            x1: bbox.x1 * sx,
            y0: bbox.y0 * sy,
            y1: bbox.y1 * sy,
        });
    }
    Some((points.0 / processed.0 as f32, points.1 / processed.1 as f32))
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn in_frame(bbox: BoundingBox, (width, height): (u32, u32)) -> bool {
    0.0 <= bbox.x0
        && bbox.x0 < bbox.x1
        && bbox.x1 <= f64::from(width)
        && 0.0 <= bbox.y0
        && bbox.y0 < bbox.y1
        && bbox.y1 <= f64::from(height)
}

impl RunPageParagraphs {
    /// Detached paragraph geometry is carried separately from the already assembled document.
    pub(super) fn place_detached_in_points(&mut self) -> bool {
        let Some(scale) = self.detached_ocr_scale.take() else {
            return false;
        };
        scale_paragraph_geometry(&mut self.paragraphs, scale);
        true
    }
}

/// Scale top-left table rectangles from the frame recognition read (`processed`) into the
/// render raster. Returns whether anything was scaled; a degenerate or identical frame is left
/// alone.
pub(super) fn scale_tables_into_render(
    tables: &mut [crate::types::Table],
    processed: (u32, u32),
    render: (u32, u32),
) -> bool {
    if processed == render || [processed.0, processed.1, render.0, render.1].contains(&0) {
        return false;
    }
    let scale = (
        f64::from(render.0) / f64::from(processed.0),
        f64::from(render.1) / f64::from(processed.1),
    );
    move_table_rects(
        tables,
        TableFrame {
            origin: (0.0, 0.0),
            scale,
        },
    );
    true
}

/// A move of table rectangles into another frame: the point `origin` becomes zero, then each axis
/// is scaled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TableFrame {
    origin: (f64, f64),
    scale: (f64, f64),
}

impl TableFrame {
    fn apply(self, bbox: crate::types::BoundingBox) -> crate::types::BoundingBox {
        let ((x, y), (sx, sy)) = (self.origin, self.scale);
        crate::types::BoundingBox {
            x0: (bbox.x0 - x) * sx,
            x1: (bbox.x1 - x) * sx,
            y0: (bbox.y0 - y) * sy,
            y1: (bbox.y1 - y) * sy,
        }
    }
}

/// The frame of a page whose paragraphs are in points counted from the MediaBox corner `(x, y)`.
pub(super) fn points_from_corner((x, y): (f32, f32)) -> TableFrame {
    TableFrame {
        origin: (f64::from(x), f64::from(y)),
        scale: (1.0, 1.0),
    }
}

/// Move the rectangle of each table into `frame`.
pub(super) fn move_table_rects(tables: &mut [crate::types::Table], frame: TableFrame) {
    for bbox in tables.iter_mut().filter_map(|table| table.bounding_box.as_mut()) {
        *bbox = frame.apply(*bbox);
    }
}

/// The frame that carries a page's table rectangles from PDF user space into the raster pixels
/// that its paragraphs are read in, counted from the MediaBox corner `origin`. A page read sideways
/// keeps its rectangles, as its paragraphs do.
pub(super) fn table_scale_into_raster(
    (width_px, height_px): (u32, u32),
    (width_pt, height_pt): (f32, f32),
    (x, y): (f32, f32),
    sideways: bool,
) -> Option<TableFrame> {
    if sideways || width_px == 0 || height_px == 0 || width_pt <= 0.0 || height_pt <= 0.0 {
        return None;
    }
    Some(TableFrame {
        origin: (f64::from(x), f64::from(y)),
        scale: (
            f64::from(width_px) / f64::from(width_pt),
            f64::from(height_px) / f64::from(height_pt),
        ),
    })
}

/// Put the table rectangles of a page document back where [`move_table_rects`] moved them from. A
/// rectangle that is none of the moved originals is left alone.
pub(super) fn restore_table_rects(
    document: &mut crate::types::internal::InternalDocument,
    originals: &[crate::types::Table],
    frame: TableFrame,
) {
    use crate::types::internal::ElementKind;
    let original_of = |moved: crate::types::BoundingBox| {
        originals
            .iter()
            .filter_map(|table| table.bounding_box)
            .find(|bbox| frame.apply(*bbox) == moved)
    };
    for table in &mut document.tables {
        if let Some(original) = table.bounding_box.and_then(original_of) {
            table.bounding_box = Some(original);
        }
    }
    for element in &mut document.elements {
        if matches!(element.kind, ElementKind::Table { .. })
            && let Some(original) = element.bbox.and_then(original_of)
        {
            element.bbox = Some(original);
        }
    }
}

/// The tables of a whole document, the rectangle of each moved into the frame of its page. A page
/// with no entry in `frames` keeps its rectangles.
pub(super) fn move_page_table_rects(
    tables: &[crate::types::Table],
    frames: &ahash::AHashMap<u32, TableFrame>,
) -> Vec<crate::types::Table> {
    let mut moved = tables.to_vec();
    for table in &mut moved {
        if let Some(&frame) = frames.get(&table.page_number) {
            move_table_rects(std::slice::from_mut(table), frame);
        }
    }
    moved
}

/// Undo [`move_page_table_rects`] on the document assembled from its tables. Each rectangle is matched
/// on its own page only, because two pages can differ in frame.
pub(super) fn restore_page_table_rects(
    document: &mut crate::types::internal::InternalDocument,
    originals: &[crate::types::Table],
    frames: &ahash::AHashMap<u32, TableFrame>,
) {
    use crate::types::internal::ElementKind;
    let original_of = |page: u32, moved: crate::types::BoundingBox| {
        let frame = *frames.get(&page)?;
        originals
            .iter()
            .filter(|table| table.page_number == page)
            .filter_map(|table| table.bounding_box)
            .find(|bbox| frame.apply(*bbox) == moved)
    };
    for table in &mut document.tables {
        if let Some(original) = table.bounding_box.and_then(|bbox| original_of(table.page_number, bbox)) {
            table.bounding_box = Some(original);
        }
    }
    for element in &mut document.elements {
        if matches!(element.kind, ElementKind::Table { .. })
            && let Some(page) = element.page
            && let Some(original) = element.bbox.and_then(|bbox| original_of(page, bbox))
        {
            element.bbox = Some(original);
        }
    }
}

/// Assemble the page document of paragraphs in points from the MediaBox corner. The tables, in user
/// space, are placed among them from that corner and keep their own rectangles. `corner` is `None`
/// for a page whose paragraphs are not in points, which is assembled as given.
pub(super) fn assemble_rebuilt_page(
    paragraphs: Vec<crate::pdf::structure::types::PdfParagraph>,
    tables: &[crate::types::Table],
    images: &[crate::types::ExtractedImage],
    corner: Option<(f32, f32)>,
) -> crate::types::internal::InternalDocument {
    let Some(corner) = corner else {
        return crate::pdf::structure::assemble_single_page_document(paragraphs, tables, Some(images));
    };
    let frame = points_from_corner(corner);
    let mut moved = tables.to_vec();
    move_table_rects(&mut moved, frame);
    let mut document = crate::pdf::structure::assemble_single_page_document(paragraphs, &moved, Some(images));
    restore_table_rects(&mut document, tables, frame);
    document
}

/// The correction that brings the text of a page [`read_sideways`] upright from its raster.
#[cfg(feature = "pdf")]
pub(super) fn sideways_correction(metadata: &crate::types::Metadata) -> Option<u16> {
    quarter_turn(metadata).map(|degrees| 360 - degrees)
}

/// Whether recognition certified this page as read sideways (90 or 270 degrees) by auto-rotate.
pub(super) fn read_sideways(metadata: &crate::types::Metadata) -> bool {
    quarter_turn(metadata).is_some()
}

/// How far the text of an auto-rotated page lies from upright in its raster, when that is a quarter
/// turn. The backend read the raster as the page route had turned it, so both turns count: a page
/// whose detected turn only takes back the route's own is upright.
fn quarter_turn(metadata: &crate::types::Metadata) -> Option<u16> {
    use crate::ocr_metadata_keys::{
        OCR_AUTO_ROTATED_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY, OCR_PAGE_CORRECTION_METADATA_KEY,
    };
    let value = |key: &str| metadata.additional.get(key);
    if !value(OCR_AUTO_ROTATED_METADATA_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let detected = value(OCR_ORIENTATION_DEGREES_METADATA_KEY).and_then(serde_json::Value::as_u64)?;
    let route = value(OCR_PAGE_CORRECTION_METADATA_KEY)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let degrees = (detected % 360 + 360 - route % 360) % 360;
    matches!(degrees, 90 | 270).then_some(degrees as u16)
}

/// Scale bottom-left paragraph geometry per axis, e.g. from a raster's pixels to PDF points.
pub(super) fn scale_paragraph_geometry(
    paragraphs: &mut [crate::pdf::structure::types::PdfParagraph],
    (sx, sy): (f32, f32),
) {
    for paragraph in paragraphs {
        if let Some((left, bottom, right, top)) = paragraph.block_bbox {
            paragraph.block_bbox = Some((left * sx, bottom * sy, right * sx, top * sy));
        }
        for line in &mut paragraph.lines {
            if let Some(baseline) = line.baseline_y.as_mut() {
                *baseline *= sy;
            }
            for segment in &mut line.segments {
                segment.x *= sx;
                segment.width *= sx;
                segment.y *= sy;
                segment.height *= sy;
                segment.baseline_y *= sy;
            }
        }
    }
}

#[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::core::config::{ExtractionConfig, OutputFormat};
    use crate::types::{
        Table,
        internal::{ElementKind, InternalDocument, InternalElement},
        ocr_elements::OcrElementLevel,
    };

    #[test]
    fn only_single_page_plain_structure_is_supported() {
        let mut config = ExtractionConfig {
            use_cache: false,
            include_document_structure: true,
            output_format: OutputFormat::Plain,
            ..Default::default()
        };
        assert!(supports(&config, Some(1)));
        assert!(!supports(&config, Some(2)));
        assert!(!supports(&config, None));
        config.use_cache = true;
        assert!(supports(&config, Some(1)), "caching must not change the route");
        config.output_format = OutputFormat::Markdown;
        assert!(!supports(&config, Some(1)));
    }

    #[test]
    fn default_plain_detached_mixed_read_also_owns_its_frames() {
        let config = ExtractionConfig {
            use_cache: false,
            output_format: OutputFormat::Plain,
            ..Default::default()
        };
        assert!(!config.include_document_structure);
        assert!(supports(&config, Some(1)));
        for (ocr, expected) in [
            (crate::core::config::OcrConfig::default(), true),
            (serde_json::from_str("{}").unwrap(), true),
            (serde_json::from_str(r#"{"auto_rotate":false}"#).unwrap(), false),
            (serde_json::from_str(r#"{"auto_rotate":true}"#).unwrap(), false),
        ] {
            let mut explicit = config.clone();
            explicit.ocr = Some(ocr);
            assert_eq!(supports(&explicit, Some(1)), expected, "policy {:?}", explicit.ocr);
        }
    }

    #[test]
    fn explicit_redaction_or_image_extraction_disables_detached_placement() {
        let mut config = ExtractionConfig {
            use_cache: false,
            include_document_structure: true,
            output_format: OutputFormat::Plain,
            ..Default::default()
        };
        assert!(supports(&config, Some(1)));
        config.redaction = Some(Default::default());
        assert!(!supports(&config, Some(1)));
        config.redaction = None;
        config.images = Some(crate::core::config::ImageExtractionConfig {
            include_page_rasters: true,
            ..Default::default()
        });
        assert!(!supports(&config, Some(1)));
        config.images = Some(crate::core::config::ImageExtractionConfig {
            max_dpi: Some(600),
            ..Default::default()
        });
        assert!(!supports(&config, Some(1)));
    }

    /// An `images` block with every field unset is the same request as no block (#4346). ~keep
    #[test]
    fn an_images_block_with_every_field_unset_does_not_disable_detached_placement() {
        let config = ExtractionConfig {
            use_cache: false,
            include_document_structure: true,
            output_format: OutputFormat::Plain,
            images: Some(Default::default()),
            ..Default::default()
        };
        assert!(supports(&config, Some(1)));
    }

    #[test]
    fn non_stock_block_attributes_cannot_claim_detached_geometry() {
        let mut doc = InternalDocument::new("ocr");
        let block = ElementKind::OcrText {
            level: OcrElementLevel::Block,
        };
        let mut text = InternalElement::text(block, "Ledger summary", 0);
        let attrs = text.attributes.get_or_insert_with(Default::default);
        attrs.insert(
            crate::ocr::hocr_parser::HOCR_X_HEIGHT_ATTRIBUTE.to_owned(),
            "12".to_owned(),
        );
        doc.push_element(text);
        assert!(plain_text_block(&doc));
        let attrs = doc.elements[0].attributes.as_mut().unwrap();
        attrs.insert("image_ref".to_owned(), "figure.png".to_owned());
        assert!(!plain_text_block(&doc));
    }

    #[test]
    fn single_rich_block_cannot_claim_detached_geometry() {
        let mut doc = InternalDocument::new("ocr");
        let block = ElementKind::OcrText {
            level: OcrElementLevel::Block,
        };
        doc.push_element(InternalElement::text(block, "Ledger summary", 0));
        let mut read = ExtractedDocument {
            ocr_internal_document: Some(doc),
            tables: vec![std::sync::Arc::new(Table::default())],
            ..Default::default()
        };
        assert!(stock_mixed_read(&read));
        let element = &mut read.ocr_internal_document.as_mut().unwrap().elements[0];
        element.anchor = Some("ledger".to_string());
        assert!(!stock_mixed_read(&read));
        let element = &mut read.ocr_internal_document.as_mut().unwrap().elements[0];
        element.anchor = None;
        element.kind = ElementKind::Heading { level: 1 };
        assert!(!stock_mixed_read(&read));
        let element = &mut read.ocr_internal_document.as_mut().unwrap().elements[0];
        element.kind = block;
        element.text = "1. Listed item".to_string();
        assert!(!stock_mixed_read(&read));
    }

    fn two_table_frame() -> ExtractedDocument {
        let mut document = InternalDocument::new("ocr");
        let mut text = InternalElement::text(
            ElementKind::OcrText {
                level: OcrElementLevel::Block,
            },
            "Ledger summary",
            0,
        );
        text.bbox = Some(BoundingBox {
            x0: 20.,
            y0: 10.,
            x1: 180.,
            y1: 30.,
        });
        document.push_element(text);
        let mut read = ExtractedDocument {
            ocr_internal_document: Some(document),
            ..Default::default()
        };
        for top in [60., 220.] {
            read.tables.push(std::sync::Arc::new(Table {
                bounding_box: Some(BoundingBox {
                    x0: 20.,
                    y0: top,
                    x1: 180.,
                    y1: top + 100.,
                }),
                ..Default::default()
            }));
        }
        read.metadata.additional.insert(
            crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
            200.into(),
        );
        read.metadata.additional.insert(
            crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
            400.into(),
        );
        read.metadata.image_preprocessing = Some(crate::types::ImagePreprocessingMetadata {
            original_dimensions: (400, 800).into(),
            original_dpi: (150., 150.).into(),
            target_dpi: 75,
            scale_factor: 0.5,
            auto_adjusted: false,
            final_dpi: 75,
            new_dimensions: Some((200, 400).into()),
            resample_method: "test".into(),
            dimension_clamped: false,
            calculated_dpi: None,
            skipped_resize: false,
            resize_error: None,
        });
        read
    }

    #[test]
    fn both_detached_table_boxes_use_the_processed_frame_once() {
        let mut read = two_table_frame();
        assert!(stock_mixed_read(&read));
        assert_eq!(
            place_table_in_render(&mut read, (400, 800), (200., 400.)),
            Some((1., 1.))
        );
        let bounds: Vec<_> = read.tables.iter().map(|table| table.bounding_box.unwrap()).collect();
        assert_eq!(
            bounds,
            [
                BoundingBox {
                    x0: 40.,
                    y0: 120.,
                    x1: 360.,
                    y1: 320.
                },
                BoundingBox {
                    x0: 40.,
                    y0: 440.,
                    x1: 360.,
                    y1: 640.
                },
            ]
        );
    }

    #[test]
    fn prose_between_or_below_tables_keeps_the_existing_frame() {
        for top in [180., 340.] {
            let mut read = two_table_frame();
            let text = &mut read.ocr_internal_document.as_mut().unwrap().elements[0];
            text.bbox.as_mut().unwrap().y0 = top;
            text.bbox.as_mut().unwrap().y1 = top + 20.;
            let before = read.clone();
            assert!(stock_mixed_read(&read));
            assert_eq!(place_table_in_render(&mut read, (400, 800), (200., 400.)), None);
            assert_eq!(
                serde_json::to_value(&read).unwrap(),
                serde_json::to_value(&before).unwrap()
            );
        }
    }

    #[test]
    fn an_invalid_second_table_never_partially_rescales_the_first() {
        let mut read = two_table_frame();
        std::sync::Arc::make_mut(&mut read.tables[1])
            .bounding_box
            .as_mut()
            .unwrap()
            .x1 = 201.;
        let before = read.tables.iter().map(|table| table.bounding_box).collect::<Vec<_>>();
        assert!(place_table_in_render(&mut read, (400, 800), (200., 400.)).is_none());
        assert_eq!(
            read.tables.iter().map(|table| table.bounding_box).collect::<Vec<_>>(),
            before
        );
    }

    #[test]
    fn detached_point_placement_never_consumes_the_lazy_pdf_scale() {
        let mut page = RunPageParagraphs {
            ocr_scale: Some((0.24, 0.24)),
            ..Default::default()
        };
        assert!(!page.place_detached_in_points());
        assert_eq!(page.ocr_scale, Some((0.24, 0.24)));
        page.detached_ocr_scale = Some((0.24, 0.24));
        assert!(page.place_detached_in_points());
        assert!(!page.place_detached_in_points());
    }

    /// Only the zero render size guard refuses these placements: the preprocessing block agrees
    /// with the processed frame and the boxes, so a zero render dimension is the only refusal.
    #[test]
    fn a_zero_render_dimension_refuses_detached_table_placement() {
        let mut read = two_table_frame();
        assert_eq!(
            place_table_in_render(&mut read, (400, 800), (200., 400.)),
            Some((1., 1.)),
            "the matching render must place the tables"
        );
        for (original, render) in [
            ((0usize, 800usize), (0u32, 800u32)),
            ((400usize, 0usize), (400u32, 0u32)),
        ] {
            let mut read = two_table_frame();
            read.metadata.image_preprocessing.as_mut().unwrap().original_dimensions = original.into();
            let before = read.clone();
            assert_eq!(
                place_table_in_render(&mut read, render, (200., 400.)),
                None,
                "a zero render dimension must refuse placement"
            );
            assert_eq!(
                serde_json::to_value(&read).unwrap(),
                serde_json::to_value(&before).unwrap(),
                "a refused placement must not rescale any table"
            );
        }
    }

    /// Only the table order guard refuses this placement: both boxes sit inside the processed
    /// frame, the text is above both, and the refused placement leaves the read untouched.
    #[test]
    fn reversed_table_order_refuses_detached_table_placement() {
        let mut read = two_table_frame();
        read.tables.reverse();
        let before = read.clone();
        assert_eq!(
            place_table_in_render(&mut read, (400, 800), (200., 400.)),
            None,
            "tables must be placed in vertical reading order"
        );
        assert_eq!(
            serde_json::to_value(&read).unwrap(),
            serde_json::to_value(&before).unwrap(),
            "a refused placement must not rescale any table"
        );
    }

    #[test]
    fn general_detached_tables_move_from_the_recognition_frame_into_the_render() {
        let table = || Table {
            bounding_box: Some(BoundingBox {
                x0: 273.0,
                y0: 267.0,
                x1: 2237.0,
                y1: 1450.0,
            }),
            ..Default::default()
        };
        let boxes = |tables: &[Table]| tables.iter().map(|table| table.bounding_box).collect::<Vec<_>>();
        // A 196 dpi render that preprocessing resampled to 300 dpi before recognition; three
        // tables are outside every shape-specific normalizer. ~keep
        let mut tables = vec![table(), table(), table()];
        assert!(scale_tables_into_render(&mut tables, (2550, 3298), (1667, 2156)));
        for bbox in boxes(&tables).into_iter().flatten() {
            let expected = [
                273.0 * 1667.0 / 2550.0,
                267.0 * 2156.0 / 3298.0,
                2237.0 * 1667.0 / 2550.0,
                1450.0 * 2156.0 / 3298.0,
            ];
            for (actual, expected) in [bbox.x0, bbox.y0, bbox.x1, bbox.y1].into_iter().zip(expected) {
                assert!((actual - expected).abs() < 1e-9, "{bbox:?}");
            }
            assert!(bbox.x1 <= 1667.0 && bbox.y1 <= 2156.0);
        }

        let placed = boxes(&tables);
        assert!(!scale_tables_into_render(&mut tables, (1667, 2156), (1667, 2156)));
        assert!(!scale_tables_into_render(&mut tables, (2550, 3298), (0, 2156)));
        assert!(!scale_tables_into_render(&mut tables, (0, 3298), (1667, 2156)));
        assert_eq!(boxes(&tables), placed);
    }

    #[test]
    fn table_rectangles_scale_into_the_raster_and_back_exactly() {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
        let bbox = BoundingBox {
            x0: 43.5,
            y0: 51.25,
            x1: 568.0,
            y1: 300.1,
        };
        let originals = vec![
            Table {
                bounding_box: Some(bbox),
                ..Default::default()
            },
            Table::default(),
        ];
        let scale = table_scale_into_raster((2550, 3300), (612.0, 792.0), (0.0, 0.0), false).unwrap();
        let mut scaled = originals.clone();
        move_table_rects(&mut scaled, scale);
        let moved = scaled[0].bounding_box.unwrap();
        assert!((moved.x1 - 568.0 * 2550.0 / 612.0).abs() < 1e-9, "{moved:?}");
        assert_eq!(scaled[1].bounding_box, None);

        let mut document = InternalDocument::new("pdf");
        document.tables = scaled;
        let mut element = InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0);
        element.bbox = Some(moved);
        let mut paragraph = InternalElement::text(ElementKind::Paragraph, "text", 0);
        paragraph.bbox = Some(moved);
        document.elements = vec![element, paragraph];
        restore_table_rects(&mut document, &originals, scale);
        assert_eq!(document.tables[0].bounding_box, Some(bbox));
        assert_eq!(document.elements[0].bbox, Some(bbox), "a table element is put back");
        assert_eq!(document.elements[1].bbox, Some(moved), "a paragraph is not a table");
    }

    /// A rectangle that differs from a scaled original on one side only is some other rectangle,
    /// so each of the four sides decides the match alone.
    #[test]
    fn a_rectangle_that_differs_on_one_side_is_not_put_back() {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
        let bbox = BoundingBox {
            x0: 43.5,
            y0: 51.25,
            x1: 568.0,
            y1: 300.1,
        };
        let originals = vec![Table {
            bounding_box: Some(bbox),
            ..Default::default()
        }];
        let scale = TableFrame {
            origin: (0.0, 0.0),
            scale: (2.0, 4.0),
        };
        for side in 0..4 {
            let mut other = BoundingBox {
                x0: bbox.x0 * 2.0,
                y0: bbox.y0 * 4.0,
                x1: bbox.x1 * 2.0,
                y1: bbox.y1 * 4.0,
            };
            match side {
                0 => other.x0 += 1.0,
                1 => other.y0 += 1.0,
                2 => other.x1 += 1.0,
                _ => other.y1 += 1.0,
            }
            let mut document = InternalDocument::new("pdf");
            document.tables = vec![Table {
                bounding_box: Some(other),
                ..Default::default()
            }];
            let mut element = InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0);
            element.bbox = Some(other);
            document.elements = vec![element];
            restore_table_rects(&mut document, &originals, scale);
            assert_eq!(document.tables[0].bounding_box, Some(other), "side {side}");
            assert_eq!(document.elements[0].bbox, Some(other), "side {side}");
        }
    }

    #[test]
    fn a_sideways_or_degenerate_page_has_no_table_scale() {
        assert!(table_scale_into_raster((2550, 3300), (612.0, 792.0), (0.0, 0.0), false).is_some());
        assert!(table_scale_into_raster((2550, 3300), (612.0, 792.0), (0.0, 0.0), true).is_none());
        assert!(table_scale_into_raster((0, 3300), (612.0, 792.0), (0.0, 0.0), false).is_none());
        assert!(table_scale_into_raster((2550, 0), (612.0, 792.0), (0.0, 0.0), false).is_none());
        assert!(table_scale_into_raster((2550, 3300), (0.0, 792.0), (0.0, 0.0), false).is_none());
        assert!(table_scale_into_raster((2550, 3300), (612.0, 0.0), (0.0, 0.0), false).is_none());
        assert!(table_scale_into_raster((2550, 3300), (-612.0, 792.0), (0.0, 0.0), false).is_none());
        assert!(table_scale_into_raster((2550, 3300), (612.0, -792.0), (0.0, 0.0), false).is_none());
    }

    #[test]
    fn only_an_auto_rotated_quarter_turn_reads_sideways() {
        let metadata = |auto: bool, degrees: i64| {
            let mut metadata = crate::types::Metadata::default();
            metadata.additional.insert("auto_rotated".into(), auto.into());
            metadata.additional.insert("orientation_degrees".into(), degrees.into());
            metadata
        };
        assert!(read_sideways(&metadata(true, 90)));
        assert!(read_sideways(&metadata(true, 270)));
        assert!(!read_sideways(&metadata(true, 180)));
        assert!(!read_sideways(&metadata(true, 0)));
        assert!(!read_sideways(&metadata(false, 90)));
        assert!(!read_sideways(&crate::types::Metadata::default()));
    }

    fn user_table(bottom: f64) -> Table {
        Table {
            cells: vec![
                vec!["Item".to_string(), "Count".to_string()],
                vec!["Crate".to_string(), "17".to_string()],
            ],
            bounding_box: Some(BoundingBox {
                x0: 50.0,
                y0: bottom + 300.0,
                x1: 500.0,
                y1: bottom + 500.0,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn table_rectangles_are_counted_from_the_media_box_corner() {
        for bottom in [0.0_f32, 100.0] {
            let originals = vec![user_table(f64::from(bottom))];
            let frame = table_scale_into_raster((1224, 1584), (612.0, 792.0), (0.0, bottom), false).unwrap();
            let mut moved = originals.clone();
            move_table_rects(&mut moved, frame);
            let expected = BoundingBox {
                x0: 100.0,
                y0: 600.0,
                x1: 1000.0,
                y1: 1000.0,
            };
            assert_eq!(moved[0].bounding_box, Some(expected), "bottom {bottom}");

            let mut document = InternalDocument::new("pdf");
            document.tables = moved;
            restore_table_rects(&mut document, &originals, frame);
            assert_eq!(
                document.tables[0].bounding_box, originals[0].bounding_box,
                "bottom {bottom}"
            );
        }
    }

    #[test]
    fn a_page_in_points_counts_its_tables_from_the_media_box_corner() {
        for bottom in [0.0_f32, 100.0] {
            let mut tables = vec![user_table(f64::from(bottom))];
            move_table_rects(&mut tables, points_from_corner((0.0, bottom)));
            assert_eq!(tables[0].bounding_box, user_table(0.0).bounding_box, "bottom {bottom}");
        }
    }

    #[test]
    fn a_rebuilt_page_places_its_table_from_the_media_box_corner() {
        let paragraph = |text: &str, top: f32| crate::pdf::structure::types::PdfParagraph {
            text: text.to_string(),
            lines: Vec::new(),
            dominant_font_size: 12.0,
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
            block_bbox: Some((50.0, top - 12.0, 500.0, top)),
            word_count: text.split_whitespace().count(),
        };
        for bottom in [0.0_f32, 100.0] {
            let tables = vec![user_table(f64::from(bottom))];
            let paragraphs = vec![paragraph("Above the table", 550.0), paragraph("Below the table", 100.0)];

            let document = assemble_rebuilt_page(paragraphs, &tables, &[], Some((0.0, bottom)));

            let kinds: Vec<_> = document.elements.iter().map(|element| element.kind).collect();
            assert_eq!(
                kinds,
                [
                    ElementKind::Paragraph,
                    ElementKind::Table { table_index: 0 },
                    ElementKind::Paragraph
                ],
                "bottom {bottom}"
            );
            assert_eq!(document.elements[1].bbox, tables[0].bounding_box, "bottom {bottom}");
            assert_eq!(
                document.tables[0].bounding_box, tables[0].bounding_box,
                "bottom {bottom}"
            );
        }
    }

    #[test]
    fn a_raster_page_drops_only_the_lines_its_table_carries() {
        let paragraph = |text: &str, bottom: f32| crate::pdf::structure::types::PdfParagraph {
            text: text.to_string(),
            lines: Vec::new(),
            dominant_font_size: 24.0,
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
            block_bbox: Some((200.0, bottom, 600.0, bottom + 24.0)),
            word_count: text.split_whitespace().count(),
        };
        let tables = vec![Table {
            page_number: 1,
            ..user_table(0.0)
        }];
        let frame = table_scale_into_raster((1224, 1584), (612.0, 792.0), (0.0, 0.0), false).unwrap();
        let frames = ahash::AHashMap::from_iter([(1, frame)]);
        let paragraphs = vec![
            paragraph("Above the table", 1100.0),
            paragraph("Crate 17", 800.0),
            paragraph("Crate 17 spare", 700.0),
        ];

        let moved = move_page_table_rects(&tables, &frames);
        let mut document =
            crate::pdf::structure::assemble_internal_document(vec![paragraphs], &moved, None, &[], &Default::default());
        restore_page_table_rects(&mut document, &tables, &frames);

        let mut texts: Vec<_> = document
            .elements
            .iter()
            .filter(|element| element.kind == ElementKind::Paragraph)
            .map(|element| element.text.as_str())
            .collect();
        texts.sort_unstable();
        assert_eq!(texts, ["Above the table", "Crate 17 spare"]);
        assert_eq!(document.tables[0].bounding_box, tables[0].bounding_box);
        let placed = document
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::Table { .. }))
            .expect("the table element");
        assert_eq!(placed.bbox, tables[0].bounding_box);
    }

    #[test]
    fn the_turn_of_the_page_route_counts_towards_a_sideways_read() {
        let correction = |detected: i64, route: i64| {
            let mut metadata = crate::types::Metadata::default();
            metadata.additional.insert("auto_rotated".into(), true.into());
            metadata
                .additional
                .insert("orientation_degrees".into(), detected.into());
            metadata
                .additional
                .insert("ocr_page_correction_degrees".into(), route.into());
            sideways_correction(&metadata)
        };
        assert_eq!(correction(270, 0), Some(90));
        assert_eq!(correction(90, 0), Some(270));
        assert_eq!(correction(270, 270), None);
        assert_eq!(correction(90, 90), None);
        assert_eq!(correction(90, 270), None);
        assert_eq!(correction(180, 90), Some(270));
        assert_eq!(correction(180, 270), Some(90));
    }
}
