use super::{place_table_in_render, stock_mixed_read, tests::two_table_frame};

#[test]
fn detached_mixed_gate_uses_selected_rotation_and_legacy_fallback() {
    use crate::ocr_metadata_keys::{
        OCR_AUTO_ROTATED_METADATA_KEY, OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY,
    };
    use crate::ocr_receipt::{OcrBackendRotation, OcrReadReceipt};

    let mut reference = two_table_frame();
    let geometry = ((400, 800), (200., 400.));
    assert_eq!(
        place_table_in_render(&mut reference, geometry.0, geometry.1),
        Some((1., 1.))
    );

    for (rotation, size, orientation, public_undone, expected) in [
        (Some(OcrBackendRotation::Unturned), Some((200, 400)), 90, false, true),
        (Some(OcrBackendRotation::Clockwise90), Some((200, 400)), 0, true, false),
        (Some(OcrBackendRotation::HalfTurn), Some((200, 400)), 0, false, false),
        (
            Some(OcrBackendRotation::Clockwise270),
            Some((200, 400)),
            0,
            false,
            false,
        ),
        (Some(OcrBackendRotation::Unmapped), Some((200, 400)), 0, true, false),
        (Some(OcrBackendRotation::Undone), Some((200, 400)), 90, false, true),
        (Some(OcrBackendRotation::Undone), Some((400, 200)), 0, true, false),
        (Some(OcrBackendRotation::Undone), None, 0, true, false),
        (Some(OcrBackendRotation::Unrecorded), Some((200, 400)), 90, false, false),
        (Some(OcrBackendRotation::Unrecorded), Some((200, 400)), 90, true, true),
        (None, None, 90, false, false),
        (None, None, 90, true, true),
    ] {
        let mut read = two_table_frame();
        read.ocr_read_receipt = rotation.map(|backend_rotation| OcrReadReceipt {
            processed_size: size,
            backend_rotation,
            ..Default::default()
        });
        read.metadata
            .additional
            .insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), true.into());
        read.metadata
            .additional
            .insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), orientation.into());
        read.metadata
            .additional
            .insert(OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY.into(), public_undone.into());
        let metadata = serde_json::to_value(&read.metadata).unwrap();
        let receipt = read.ocr_read_receipt;
        let prose_box = read.ocr_internal_document.as_ref().unwrap().elements[0].bbox;
        assert_eq!(
            stock_mixed_read(&read),
            expected,
            "{rotation:?} {size:?} {orientation} {public_undone}"
        );
        if expected {
            assert_eq!(place_table_in_render(&mut read, geometry.0, geometry.1), Some((1., 1.)));
            assert_eq!(read.tables, reference.tables);
            assert_eq!(read.ocr_internal_document.as_ref().unwrap().elements[0].bbox, prose_box);
            assert_eq!(serde_json::to_value(&read.metadata).unwrap(), metadata);
            assert_eq!(read.ocr_read_receipt, receipt);
        }
    }
}
