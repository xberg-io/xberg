use super::super::{
    extract_pages_with_per_page_pipeline, recover_pipeline_document_from_image_xobjects,
    recover_pipeline_page_from_image_xobjects, run_ocr_pipeline,
};
use super::support::{BACKEND, LIST_PAGE_TEXT, Reply, TABLE_PAGE_TEXT, TEXT, complete_fixture, config, observer};
use lopdf::{Document, Stream, dictionary};

/// Two progressive label scans: at 80 MiB each page render is refused (the renderer decodes a
/// progressive JPEG only at full size, 92 857 078 bytes), so both pages reach the embedded-image
/// recovery. The baseline two-page scan now renders at that budget.
const TWO_SCANS: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/repros/label-scan-over-image-budget/label-scan-two-pages-progressive.pdf"
));

#[tokio::test]
async fn a_rejected_read_records_its_page_failure_beside_a_retained_read() {
    use crate::core::config::{OcrQualityThresholds, OutputFormat};
    use crate::extraction::derive::derive_extraction_result;

    let floor = super::super::super::rendering::MIN_LEGIBLE_PROVEN_DPI;
    let mut page_failures = Vec::new();
    for (discard, final_dpi) in [(true, 300), (false, floor - 1)] {
        let (plugins, calls) = observer(Reply::TextThenNoise { final_dpi });
        let (config, mut ocr) = config(80 * 1024 * 1024, 80 * 1024 * 1024);
        let mut config = config.with_plugin_set(plugins);
        ocr.quality_thresholds = Some(OcrQualityThresholds {
            discard_suspected_ocr_noise: discard,
            ..Default::default()
        });
        let pipeline = serde_json::from_value(serde_json::json!({"stages":[{"backend":BACKEND}]})).unwrap();
        ocr.pipeline = Some(pipeline);
        config.ocr = Some(ocr);
        let output = run_ocr_pipeline(
            Some(&bytes::Bytes::copy_from_slice(TWO_SCANS)),
            None,
            #[cfg(feature = "layout-detection")]
            None,
            &config,
            config.ocr.as_ref().unwrap().pipeline.as_ref().unwrap(),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(calls.lock().unwrap().len(), 2);
        assert_eq!(output.5, [TEXT, ""]);
        let document = derive_extraction_result(output.3.unwrap(), false, OutputFormat::Plain);
        assert_eq!(document.content, TEXT);
        page_failures.push(
            document
                .ocr_page_failures
                .unwrap_or_default()
                .into_iter()
                .map(|failure| (failure.page, failure.recovered, failure.error))
                .collect::<Vec<_>>(),
        );
    }
    let expected = vec![(
        2,
        false,
        "Embedded-image retry recovered no text (the retry read was rejected as noise)".to_owned(),
    )];
    assert_eq!(page_failures, [expected.clone(), expected]);
}

#[tokio::test]
async fn a_table_on_one_recovered_page_preserves_plain_list_spacing_on_the_other() {
    use crate::core::config::OutputFormat;
    use crate::extraction::derive::derive_extraction_result;

    let (plugins, calls) = observer(Reply::TableThenList);
    let (config, mut ocr) = config(80 * 1024 * 1024, 80 * 1024 * 1024);
    let mut config = config.with_plugin_set(plugins);
    config.output_format = OutputFormat::Plain;
    let default = extract_pages_with_per_page_pipeline(
        &bytes::Bytes::copy_from_slice(TWO_SCANS),
        &config,
        None,
        None,
        #[cfg(feature = "layout-detection")]
        None,
    )
    .await
    .unwrap();
    assert_eq!(calls.lock().unwrap().len(), 2);
    calls.lock().unwrap().clear();

    let pipeline = serde_json::from_value(serde_json::json!({"stages":[{"backend":BACKEND}]})).unwrap();
    ocr.pipeline = Some(pipeline);
    config.ocr = Some(ocr);
    let explicit = run_ocr_pipeline(
        Some(&bytes::Bytes::copy_from_slice(TWO_SCANS)),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        config.ocr.as_ref().unwrap().pipeline.as_ref().unwrap(),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(calls.lock().unwrap().len(), 2);
    assert_eq!(default.5, [TABLE_PAGE_TEXT, LIST_PAGE_TEXT]);
    assert_eq!(explicit.5, default.5);

    let default = derive_extraction_result(default.3.unwrap(), false, OutputFormat::Plain);
    let explicit = derive_extraction_result(explicit.3.unwrap(), false, OutputFormat::Plain);
    assert_eq!(explicit.content, default.content);
    assert!(explicit.content.ends_with("Notes\n\n1. Check the first label\nNorth"));
    for output in [&default, &explicit] {
        assert_eq!(output.tables.len(), 1);
        assert_eq!(output.tables[0].page_number, 1);
        let pages = output.pages.as_ref().unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].tables.len(), 1);
        assert_eq!(pages[0].tables[0].cells, output.tables[0].cells);
        assert!(pages[1].tables.is_empty());
    }
    for (default, explicit) in default.pages.unwrap().iter().zip(explicit.pages.unwrap()) {
        assert_eq!(explicit.page_number, default.page_number);
        assert_eq!(explicit.content, default.content);
    }
}

fn modified_source(rotation: bool) -> (Vec<u8>, xberg_native_pdf::PdfDocument) {
    let source = complete_fixture();
    let mut pdf = Document::load_mem(&source.bytes).unwrap();
    let page = pdf.get_pages()[&1];
    if rotation {
        pdf.get_object_mut(page)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("Rotate", 90);
    } else {
        let content = pdf.add_object(Stream::new(dictionary! {}, b"q 16 0 0 12 4 4 cm /Im0 Do Q\n".to_vec()));
        pdf.get_object_mut(page)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("Contents", content);
    }
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).unwrap();
    assert_eq!(doc.page_image_handles(0).unwrap().len(), 1);
    (bytes, doc)
}

#[tokio::test]
async fn complete_page_adoption_abstains_from_unmapped_insets_and_rotations() {
    let (plugins, calls) = observer(Reply::Text);
    let (config, ocr) = config(16_384, 16_384);
    let config = config.with_plugin_set(plugins);
    for rotation in [false, true] {
        let (bytes, doc) = modified_source(rotation);
        assert!(
            recover_pipeline_document_from_image_xobjects(
                Some(&bytes::Bytes::copy_from_slice(&bytes)),
                &config,
                &ocr,
                BACKEND
            )
            .await
            .unwrap()
            .is_none()
        );
        assert!(
            recover_pipeline_page_from_image_xobjects(&doc, 0, &config, &ocr, BACKEND)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            calls.lock().unwrap().is_empty(),
            "no backend can claim this unqualified projection"
        );
    }
}

fn mixed_document() -> Vec<u8> {
    let source = complete_fixture();
    let mut pdf = Document::load_mem(&source.bytes).unwrap();
    let first = pdf.get_pages()[&1];
    let mut second = pdf.get_object(first).unwrap().as_dict().unwrap().clone();
    second.set(
        "Annots",
        vec![dictionary! {"Type"=>"Annot","Subtype"=>"Stamp","Rect"=>vec![0.into(),0.into(),8.into(),8.into()]}.into()],
    );
    let second = pdf.add_object(second);
    let pages = pdf
        .get_object(first)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Parent")
        .unwrap()
        .as_reference()
        .unwrap();
    let pages = pdf.get_object_mut(pages).unwrap().as_dict_mut().unwrap();
    pages.set("Count", 2);
    pages.set("Kids", vec![first.into(), second.into()]);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

#[tokio::test]
async fn a_partial_stored_jpeg_recovery_records_the_unprojected_physical_page() {
    let (plugins, calls) = observer(Reply::Text);
    let (config, ocr) = config(16_384, 16_384);
    let config = config.with_plugin_set(plugins);
    let bytes = mixed_document();
    let result = recover_pipeline_document_from_image_xobjects(
        Some(&bytes::Bytes::copy_from_slice(&bytes)),
        &config,
        &ocr,
        BACKEND,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.page_texts, vec![TEXT.to_owned(), String::new()]);
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert_eq!(result.page_failures.len(), 1);
    assert_eq!(
        (result.page_failures[0].page, result.page_failures[0].recovered),
        (2, false)
    );
    assert!(
        result.page_failures[0]
            .error
            .contains("complete visible page composition")
    );
}

#[tokio::test]
async fn a_public_partial_recovery_exposes_the_unrecovered_page_record() {
    let (plugins, calls) = observer(Reply::Text);
    let cap = usize::try_from(super::super::estimate_png_encode_page_peak_bytes(1, 1).unwrap()).unwrap() - 1;
    let (config, mut ocr) = config(cap, cap);
    let mut config = config.with_plugin_set(plugins);
    ocr.backend_options = Some(serde_json::json!({"source_dpi":600}));
    ocr.pipeline = Some(
        serde_json::from_value(serde_json::json!({
            "stages":[{"backend":BACKEND,"priority":1}],"quality_thresholds":{"pipeline_min_quality":0.0}
        }))
        .unwrap(),
    );
    config.ocr = Some(ocr);
    config.ocr_mode = crate::OcrMode::Force;
    config.enable_quality_processing = false;
    let result = crate::extract(
        crate::ExtractInput::from_bytes(mixed_document(), "application/pdf", None),
        &config,
    )
    .await
    .unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.results.len(), 1);
    assert!(result.results[0].content.contains(TEXT));
    assert_eq!(
        result.results[0].content.matches(TEXT).count(),
        1,
        "unprojected page words are not adopted"
    );
    assert!(!calls.lock().unwrap().is_empty(), "actual backend transport must fire");
    let failures = result.results[0]
        .ocr_page_failures
        .as_ref()
        .expect("public typed failure surface");
    assert_eq!(failures.len(), 1);
    assert_eq!((failures[0].page, failures[0].recovered), (2, false));
}

#[tokio::test]
async fn complete_page_adoption_never_discards_a_jpeg_mask() {
    let (plugins, calls) = observer(Reply::Text);
    let (config, ocr) = config(32 * 1024, 32 * 1024);
    let config = config.with_plugin_set(plugins);
    let mut pdf = Document::load_mem(&complete_fixture().bytes).unwrap();
    let mask = pdf.add_object(Stream::new(
        dictionary! {
            "Type"=>"XObject","Subtype"=>"Image","Width"=>32,"Height"=>24,
            "ColorSpace"=>"DeviceGray","BitsPerComponent"=>8
        },
        vec![0; 32 * 24],
    ));
    let mut changed = 0;
    for object in pdf.objects.values_mut() {
        if let lopdf::Object::Stream(stream) = object
            && stream
                .dict
                .get(b"Filter")
                .is_ok_and(|value| value.as_name().is_ok_and(|name| name == b"DCTDecode"))
        {
            stream.dict.set("SMask", mask);
            changed += 1;
        }
    }
    assert_eq!(changed, 1);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).unwrap();
    assert!(
        recover_pipeline_page_from_image_xobjects(&doc, 0, &config, &ocr, BACKEND)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        recover_pipeline_document_from_image_xobjects(
            Some(&bytes::Bytes::copy_from_slice(&bytes)),
            &config,
            &ocr,
            BACKEND
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(calls.lock().unwrap().is_empty());
}
