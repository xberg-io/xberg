use super::undo_upright_raster_correction;
use crate::extractors::pdf::ocr::document::{
    page_read_dimensions, processed_ocr_layout_dimensions, transform_ocr_elements_to_render_space,
};
use crate::ocr_metadata_keys::{
    OCR_AUTO_ROTATED_METADATA_KEY, OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY,
    OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
};
use crate::ocr_receipt::{OcrBackendRotation, OcrReadReceipt};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{BoundingBox, ExtractedDocument, Formula, OcrBoundingGeometry, OcrConfidence, OcrElement, Table};

const RENDER_DIMENSIONS: (u32, u32) = (100, 200);
const QUARTER_TURN_INPUT: (u32, u32) = (200, 100);
const SCALED_QUARTER_TURN: (u32, u32) = (400, 200);

fn rectangle(left: u32, top: u32, width: u32, height: u32) -> OcrBoundingGeometry {
    OcrBoundingGeometry::Rectangle {
        left,
        top,
        width,
        height,
    }
}

fn fixture(processed: Option<(u32, u32)>) -> ExtractedDocument {
    let bbox = BoundingBox {
        x0: 20.0,
        y0: 40.0,
        x1: 50.0,
        y1: 60.0,
    };
    let mut document = InternalDocument::new("ocr");
    let mut paragraph = InternalElement::text(ElementKind::Paragraph, "count 17", 0).with_page(1);
    paragraph.bbox = Some(bbox);
    document.push_element(paragraph);
    let mut result = ExtractedDocument {
        content: "count 17".to_owned(),
        ocr_internal_document: Some(document),
        tables: vec![std::sync::Arc::new(Table {
            bounding_box: Some(bbox),
            ..Default::default()
        })],
        formulas: vec![Formula {
            latex: "x=17".to_owned(),
            bbox: Some(bbox),
            page: Some(1),
        }],
        ocr_elements: vec![OcrElement {
            text: "count 17".to_owned(),
            geometry: rectangle(20, 40, 30, 20),
            confidence: OcrConfidence {
                detection: None,
                recognition: 0.97,
            },
            page_number: 1,
            ..Default::default()
        }],
        ..Default::default()
    };
    set_processed_dimensions(&mut result, processed);
    result
}

fn set_processed_dimensions(result: &mut ExtractedDocument, processed: Option<(u32, u32)>) {
    if let Some((width, height)) = processed {
        for (key, value) in [
            (OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY, width),
            (OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, height),
        ] {
            result.metadata.additional.insert(key.into(), value.into());
        }
    }
    result
        .metadata
        .additional
        .insert("backend_diagnostic".into(), serde_json::json!({"psm": 3}));
}

fn assert_geometry(result: &ExtractedDocument, expected: (u32, u32, u32, u32)) {
    let (left, top, width, height) = expected;
    let bbox = BoundingBox {
        x0: f64::from(left),
        y0: f64::from(top),
        x1: f64::from(left + width),
        y1: f64::from(top + height),
    };
    let elements = &result.ocr_elements;
    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].geometry, rectangle(left, top, width, height));
    assert_eq!(elements[0].text, "count 17");
    assert_eq!(elements[0].confidence.recognition, 0.97);
    assert_eq!(elements[0].page_number, 1);
    assert_eq!(
        result.ocr_internal_document.as_ref().unwrap().elements[0].bbox,
        Some(bbox)
    );
    assert_eq!(result.tables[0].bounding_box, Some(bbox));
    assert_eq!(result.formulas[0].bbox, Some(bbox));
    assert_eq!(
        result.metadata.additional["backend_diagnostic"],
        serde_json::json!({"psm": 3})
    );
}

fn assert_render_geometry(result: &ExtractedDocument, expected: (u32, u32, u32, u32)) {
    let elements =
        transform_ocr_elements_to_render_space(&result.ocr_elements, result, RENDER_DIMENSIONS.0, RENDER_DIMENSIONS.1)
            .expect("corrected processed geometry must map onto the original table raster");
    assert_eq!(elements.len(), 1);
    assert_eq!(
        elements[0].geometry,
        rectangle(expected.0, expected.1, expected.2, expected.3)
    );
    assert_eq!(elements[0].text, "count 17");
    assert_eq!(elements[0].confidence.recognition, 0.97);
}

#[test]
fn selected_native_rotation_ignores_public_conflicts_and_is_undone_once() {
    let mut legacy = fixture(Some(SCALED_QUARTER_TURN));
    legacy
        .metadata
        .additional
        .insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), true.into());
    legacy
        .metadata
        .additional
        .insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), 270.into());
    let mut native = legacy.clone();
    native.ocr_read_receipt = Some(OcrReadReceipt {
        processed_size: Some(SCALED_QUARTER_TURN),
        backend_rotation: OcrBackendRotation::Clockwise90,
        ..Default::default()
    });
    set_processed_dimensions(&mut native, Some((19, 23)));
    native
        .metadata
        .additional
        .insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), 90.into());
    native
        .metadata
        .additional
        .insert(OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY.into(), true.into());

    for read in [&legacy, &native] {
        assert_render_geometry(read, (20, 175, 10, 15));
    }

    for read in [&mut legacy, &mut native] {
        for _ in 0..2 {
            assert!(super::undo_backend_raster_correction(
                read,
                RENDER_DIMENSIONS.0,
                RENDER_DIMENSIONS.1
            ));
            assert_geometry(read, (40, 350, 20, 30));
            assert_eq!(page_read_dimensions(read), Some((200, 400)));
            assert_render_geometry(read, (20, 175, 10, 15));
        }
    }
    assert_eq!(
        native.ocr_read_receipt.unwrap().backend_rotation,
        OcrBackendRotation::Undone
    );
    assert_eq!(native.metadata.additional[OCR_ORIENTATION_DEGREES_METADATA_KEY], 90);
}

#[test]
fn a_selected_native_retry_does_not_inherit_the_replaced_reads_turn_or_size() {
    let mut retry = fixture(Some(SCALED_QUARTER_TURN));
    retry
        .metadata
        .additional
        .insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), true.into());
    retry
        .metadata
        .additional
        .insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), 270.into());
    retry.ocr_read_receipt = Some(OcrReadReceipt {
        processed_size: Some(RENDER_DIMENSIONS),
        ..Default::default()
    });
    assert!(super::undo_backend_raster_correction(
        &mut retry,
        RENDER_DIMENSIONS.0,
        RENDER_DIMENSIONS.1
    ));
    assert_geometry(&retry, (20, 40, 30, 20));
    assert_render_geometry(&retry, (20, 40, 30, 20));

    retry.ocr_read_receipt = Some(OcrReadReceipt {
        backend_rotation: OcrBackendRotation::Clockwise90,
        ..Default::default()
    });
    assert!(!super::undo_backend_raster_correction(
        &mut retry,
        RENDER_DIMENSIONS.0,
        RENDER_DIMENSIONS.1
    ));
    assert_geometry(&retry, (20, 40, 30, 20));
    assert!(transform_ocr_elements_to_render_space(&retry.ocr_elements, &retry, 100, 200).is_none());
}

#[test]
fn an_unmapped_rotated_read_keeps_values_and_omits_coordinates() {
    use crate::types::document_structure::{GridCell, TableGrid, decode_retained_grid};
    use crate::types::internal::NATIVE_TABLE_GRID_ATTRIBUTE;

    let mut read = fixture(Some(SCALED_QUARTER_TURN));
    std::sync::Arc::make_mut(&mut read.tables[0]).cells = vec![vec!["17".into()]];
    let document = read.ocr_internal_document.as_mut().unwrap();
    document.ocr_word_lines.push(vec![crate::types::internal::OcrWordBox {
        text: "count 17".into(),
        bounds: [0.1, 0.1, 0.2, 0.2],
    }]);
    document.elements[0].ocr_geometry = Some(rectangle(20, 40, 30, 20));
    let grid = TableGrid {
        rows: 1,
        cols: 1,
        cells: vec![GridCell {
            content: "17".into(),
            row: 0,
            col: 0,
            row_span: 1,
            col_span: 1,
            is_header: true,
            bbox: read.tables[0].bounding_box,
            heading_level: None,
            style_name: None,
        }],
    };
    let mut table = InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0);
    table.attributes.get_or_insert_with(Default::default).insert(
        NATIVE_TABLE_GRID_ATTRIBUTE.into(),
        serde_json::to_string(&grid).unwrap(),
    );
    document.push_element(table);
    read.ocr_read_receipt = Some(OcrReadReceipt {
        backend_rotation: OcrBackendRotation::Clockwise90,
        ..Default::default()
    });

    for _ in 0..2 {
        assert!(!undo_upright_raster_correction(&mut read, 270, 200, 100));
        assert_eq!(read.content, "count 17");
        assert_eq!(read.tables[0].cells, [vec!["17".to_string()]]);
        assert!(read.tables[0].bounding_box.is_none());
        assert_eq!(read.formulas[0].latex, "x=17");
        assert!(read.formulas[0].bbox.is_none());
        assert!(read.ocr_elements.is_empty());
        assert!(processed_ocr_layout_dimensions(&read.metadata).is_none());
        let document = read.ocr_internal_document.as_ref().unwrap();
        assert_eq!(document.elements[0].text, "count 17");
        assert!(document.elements[0].bbox.is_none());
        assert!(document.elements[0].ocr_geometry.is_none());
        assert!(document.ocr_word_lines.is_empty());
        let grid = decode_retained_grid(document.elements[1].attributes.as_ref()).unwrap();
        assert!(grid.cells[0].bbox.is_none());
        assert_eq!(grid.cells[0].content, "17");
        assert!(grid.cells[0].is_header);
        assert_eq!(read.processing_warnings.len(), 1);
        assert_eq!(
            read.ocr_read_receipt.unwrap().backend_rotation,
            OcrBackendRotation::Unmapped
        );
    }
}

#[test]
fn raw_workspace_rebase_transforms_geometry_once_after_a_quarter_turn() {
    let render = (160, 240);
    let mut result = fixture(Some((120, 80)));
    result.raw_ocr_source_frame = Some(crate::types::formats::RawOcrSourceFrame { dimensions: (240, 160) });
    let quad = |points: [(u32, u32); 4]| OcrBoundingGeometry::Quadrilateral {
        points: points.into_iter().map(Into::into).collect(),
    };
    result.ocr_internal_document.as_mut().unwrap().elements[0].ocr_geometry =
        Some(quad([(20, 40), (50, 40), (50, 60), (20, 60)]));

    undo_upright_raster_correction(&mut result, 90, 240, 160);
    assert_eq!(processed_ocr_layout_dimensions(&result.metadata), Some((80, 120)));
    assert!(super::raw_workspace_geometry::normalize(&mut result, render, true));
    assert_eq!(processed_ocr_layout_dimensions(&result.metadata), Some(render));
    assert_geometry(&result, (80, 140, 40, 60));
    assert_eq!(
        result.ocr_internal_document.as_ref().unwrap().elements[0].ocr_geometry,
        Some(quad([(80, 200), (80, 140), (120, 140), (120, 200)]))
    );

    assert!(!super::raw_workspace_geometry::normalize(&mut result, render, true));
    assert_geometry(&result, (80, 140, 40, 60));
    let assembled = super::super::document::build_pipeline_ocr_page_document(
        result.ocr_internal_document.take(),
        result.tables.iter().map(|table| table.as_ref().clone()).collect(),
        result.ocr_elements,
        "count 17",
        1,
        render,
        (80.0, 120.0),
    )
    .unwrap();
    let frame = assembled.ocr_coordinate_frame.unwrap();
    assert_eq!((frame.width, frame.height), render);
    assert_eq!(
        assembled.prebuilt_ocr_elements.as_ref().unwrap()[0].geometry,
        rectangle(80, 140, 40, 60)
    );
    assert_eq!(
        assembled.tables[0].bounding_box,
        Some(BoundingBox {
            x0: 40.0,
            y0: 20.0,
            x1: 60.0,
            y1: 50.0,
        })
    );

    let mut unrelated = fixture(Some((80, 120)));
    assert!(!super::raw_workspace_geometry::normalize(&mut unrelated, render, false));
    assert_geometry(&unrelated, (20, 40, 30, 20));
}

#[test]
fn should_map_scaled_ninety_degree_words_to_the_original_table_raster() {
    let mut result = fixture(Some(SCALED_QUARTER_TURN));
    let preprocessing = serde_json::json!({
        "original_dimensions": {"width": 200, "height": 100},
        "original_dpi": {"horizontal": 150.0, "vertical": 150.0},
        "target_dpi": 300, "scale_factor": 2.0, "auto_adjusted": false,
        "final_dpi": 300, "new_dimensions": {"width": 400, "height": 200},
        "resample_method": "CATMULLROM", "dimension_clamped": false,
        "calculated_dpi": 300, "skipped_resize": false, "resize_error": null,
    });
    result.metadata.image_preprocessing = Some(serde_json::from_value(preprocessing.clone()).unwrap());
    undo_upright_raster_correction(&mut result, 90, QUARTER_TURN_INPUT.0, QUARTER_TURN_INPUT.1);
    assert_eq!(
        serde_json::to_value(&result.metadata.image_preprocessing).unwrap(),
        preprocessing
    );
    assert_geometry(&result, (40, 350, 20, 30));
    assert_eq!(processed_ocr_layout_dimensions(&result.metadata), Some((200, 400)));
    assert_render_geometry(&result, (20, 175, 10, 15));
}

#[test]
fn should_map_scaled_two_seventy_degree_quadrilaterals_to_the_original_table_raster() {
    let mut result = fixture(Some(SCALED_QUARTER_TURN));
    let mut quadrilateral = result.ocr_elements[0].clone();
    quadrilateral.geometry = OcrBoundingGeometry::Quadrilateral {
        points: [(20, 40), (50, 40), (50, 60), (20, 60)]
            .into_iter()
            .map(Into::into)
            .collect(),
    };
    undo_upright_raster_correction(&mut result, 270, QUARTER_TURN_INPUT.0, QUARTER_TURN_INPUT.1);
    assert_geometry(&result, (140, 20, 20, 30));
    let mut quad_result = fixture(Some(SCALED_QUARTER_TURN));
    quad_result.ocr_elements = vec![quadrilateral];
    undo_upright_raster_correction(&mut quad_result, 270, QUARTER_TURN_INPUT.0, QUARTER_TURN_INPUT.1);
    let transformed = transform_ocr_elements_to_render_space(&quad_result.ocr_elements, &quad_result, 100, 200)
        .expect("quadrilateral words must retain the table's render frame");
    assert_eq!(
        transformed[0].geometry,
        OcrBoundingGeometry::Quadrilateral {
            points: [(80, 10), (80, 25), (70, 25), (70, 10)]
                .into_iter()
                .map(Into::into)
                .collect(),
        }
    );
    assert_eq!(processed_ocr_layout_dimensions(&result.metadata), Some((200, 400)));
    assert_render_geometry(&result, (70, 10, 10, 15));
}

#[test]
fn should_use_processed_translation_for_a_scaled_half_turn() {
    let mut result = fixture(Some((200, 400)));
    undo_upright_raster_correction(&mut result, 180, RENDER_DIMENSIONS.0, RENDER_DIMENSIONS.1);
    assert_geometry(&result, (150, 340, 30, 20));
    assert_eq!(processed_ocr_layout_dimensions(&result.metadata), Some((200, 400)));
    assert_render_geometry(&result, (75, 170, 15, 10));
}

#[test]
fn should_preserve_unscaled_legacy_geometry_without_inventing_processed_dimensions() {
    for (rotation, expected) in [(90, (40, 150, 20, 30)), (270, (40, 20, 20, 30))] {
        let mut result = fixture(None);
        undo_upright_raster_correction(&mut result, rotation, QUARTER_TURN_INPUT.0, QUARTER_TURN_INPUT.1);
        assert_geometry(&result, expected);
        assert_eq!(processed_ocr_layout_dimensions(&result.metadata), None);
        assert!(transform_ocr_elements_to_render_space(&result.ocr_elements, &result, 100, 200,).is_none());
    }
}

#[test]
fn should_leave_zero_correction_geometry_and_metadata_unchanged() {
    let mut result = fixture(Some((200, 400)));
    let before = serde_json::to_value(&result).unwrap();
    undo_upright_raster_correction(&mut result, 0, RENDER_DIMENSIONS.0, RENDER_DIMENSIONS.1);
    assert_eq!(serde_json::to_value(&result).unwrap(), before);
    assert_geometry(&result, (20, 40, 30, 20));
    assert_render_geometry(&result, (10, 20, 15, 10));
}

#[test]
fn should_reject_missing_invalid_or_unrelated_processed_metadata_for_table_mapping() {
    for dimensions in [None, Some((0, 200)), Some((200, 0)), Some((200, 200))] {
        let mut result = fixture(dimensions);
        undo_upright_raster_correction(&mut result, 90, QUARTER_TURN_INPUT.0, QUARTER_TURN_INPUT.1);
        assert!(
            transform_ocr_elements_to_render_space(&result.ocr_elements, &result, 100, 200,).is_none(),
            "untrustworthy dimensions {dimensions:?} must not become a valid table frame"
        );
    }
}

/// A read whose one table has a record of one word, and whose document has one line of word boxes.
fn read_with_a_table_record(processed: (u32, u32)) -> ExtractedDocument {
    let mut read = fixture(Some(processed));
    std::sync::Arc::make_mut(&mut read.tables[0]).ocr_read =
        crate::types::TableOcrRead(Some(std::sync::Arc::new(crate::types::OcrTableRead {
            cell_words: vec![crate::types::OcrCellWord {
                text: "17".to_owned(),
                bounds: [6553, 13107, 16383, 19660],
            }],
            cell_words_complete: true,
            ..Default::default()
        })));
    let document = read.ocr_internal_document.as_mut().unwrap();
    document.ocr_word_lines.push(vec![crate::types::internal::OcrWordBox {
        text: "17".into(),
        bounds: [0.1, 0.2, 0.25, 0.3],
    }]);
    read
}

/// Whether the table of `read` has no word in its record any more, and the document no word box.
fn has_forgotten_the_places_of_its_words(read: &ExtractedDocument) -> bool {
    let record = read.tables[0].ocr_read.0.as_deref().expect("the record stays");
    let lines = &read.ocr_internal_document.as_ref().unwrap().ocr_word_lines;
    record.cell_words.is_empty() && !record.cell_words_complete && lines.is_empty()
}

#[test]
fn a_read_that_is_turned_back_forgets_the_places_of_the_words_of_its_tables() {
    // The words of a table record and the word boxes are parts of the raster as it was read. Each
    // turn moves the elements and the table boxes, and would leave these at the places of other words.
    for (degrees, processed, input) in [
        (90, SCALED_QUARTER_TURN, QUARTER_TURN_INPUT),
        (180, (200, 400), RENDER_DIMENSIONS),
        (270, SCALED_QUARTER_TURN, QUARTER_TURN_INPUT),
    ] {
        let mut read = read_with_a_table_record(processed);
        assert!(undo_upright_raster_correction(&mut read, degrees, input.0, input.1));
        assert!(has_forgotten_the_places_of_its_words(&read), "a turn of {degrees}");
    }

    // A turn that the backend made itself.
    let mut read = read_with_a_table_record(SCALED_QUARTER_TURN);
    read.ocr_read_receipt = Some(OcrReadReceipt {
        processed_size: Some(SCALED_QUARTER_TURN),
        backend_rotation: OcrBackendRotation::Clockwise90,
        ..Default::default()
    });
    assert!(super::undo_backend_raster_correction(
        &mut read,
        RENDER_DIMENSIONS.0,
        RENDER_DIMENSIONS.1
    ));
    assert!(has_forgotten_the_places_of_its_words(&read));

    // A turned read whose frame is not known loses its places with its geometry.
    let mut read = read_with_a_table_record(SCALED_QUARTER_TURN);
    super::discard_unplaced_ocr_geometry(&mut read);
    assert!(has_forgotten_the_places_of_its_words(&read));
}

#[test]
fn a_read_that_is_not_turned_keeps_the_places_of_the_words_of_its_tables() {
    let mut read = read_with_a_table_record((200, 400));
    assert!(undo_upright_raster_correction(
        &mut read,
        0,
        RENDER_DIMENSIONS.0,
        RENDER_DIMENSIONS.1
    ));
    let record = read.tables[0].ocr_read.0.as_deref().unwrap();
    assert_eq!(record.cell_words.len(), 1);
    assert!(record.cell_words_complete);
    assert_eq!(read.ocr_internal_document.unwrap().ocr_word_lines.len(), 1);
}
