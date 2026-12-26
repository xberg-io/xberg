use super::*;

const SOURCE_PROSE: &str =
    "Docling bundles PDF document conversion to JSON and Markdown in an easy self contained package";

#[test]
#[ignore = "Run mise run rust:test:explicit-sideways with verified cached models"]
fn explicit_language_block_recovers_the_sideways_source_paragraph() {
    const CASE: &str = "prose::explicit_language_block_recovers_the_sideways_source_paragraph";
    if std::env::var(CHILD).as_deref() != Ok(CASE) {
        run_private_child(CASE);
        return;
    }
    recovers_the_sideways_source_paragraph_case();
}

fn recovers_the_sideways_source_paragraph_case() {
    let pdf = prose_source();
    let native = PdfDocument::from_bytes(pdf.clone()).unwrap();
    assert_eq!(native.page_count().unwrap(), 1);
    assert!(
        native
            .extract_page_text_with_options(0, xberg_native_pdf::document::ReadingOrder::TopToBottom)
            .unwrap()
            .spans
            .is_empty()
    );
    let mut config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        use_cache: false,
        include_document_structure: true,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    config
        .ocr
        .as_mut()
        .unwrap()
        .tesseract_config
        .get_or_insert_default()
        .psm = Some(1);
    let forced = extract("prose-source-psm1", &pdf, &config);
    assert_eq!(
        forced.content.split_whitespace().collect::<Vec<_>>(),
        SOURCE_PROSE.split_whitespace().collect::<Vec<_>>()
    );
    assert!(forced.tables.is_empty());
    config.ocr.as_mut().unwrap().tesseract_config.as_mut().unwrap().psm = Some(11);
    let sparse = extract("prose-source-psm11", &pdf, &config);
    assert_eq!(sparse.content.split_whitespace().count(), 3);
    config.ocr.as_mut().unwrap().tesseract_config = None;
    let actual = extract("prose-source-language-only", &pdf, &config);
    assert!(actual.tables.is_empty());
    assert!(actual.ocr_elements.is_none());
    assert!(!actual.metadata.additional.contains_key("auto_rotated"));
    // Correct behavior in every build: the language-only read recovers the source paragraph.
    assert_eq!(
        actual.content.split_whitespace().collect::<Vec<_>>(),
        SOURCE_PROSE.split_whitespace().collect::<Vec<_>>()
    );
    let actual_document = actual.document.as_ref().unwrap();
    let forced_document = forced.document.as_ref().unwrap();
    assert_eq!(actual_document.nodes.len(), 1);
    assert_eq!(actual_document.nodes[0].bbox, forced_document.nodes[0].bbox);
    assert_eq!(
        actual_document.nodes[0].content.text(),
        Some("Docling bundles PDF document conversion to\nJSON and Markdown in an easy self contained\npackage")
    );

    let mut upright = Document::load_mem(&pdf).unwrap();
    let page = upright.get_pages()[&1];
    upright
        .get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Rotate", 0);
    let mut bytes = Vec::new();
    upright.save_to(&mut bytes).unwrap();
    let upright = extract("prose-source-upright", &bytes, &config);
    assert_eq!(
        upright.content.split_whitespace().collect::<Vec<_>>(),
        SOURCE_PROSE.split_whitespace().collect::<Vec<_>>()
    );
    assert_psm(&upright, "11");
}

fn prose_source() -> Vec<u8> {
    let path = std::env::var_os("XBERG_2496_PROSE_SOURCE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| helpers::get_test_documents_dir().join("pdf/ocr_test_rotated_90.pdf"));
    let pdf = std::fs::read(&path).unwrap_or_else(|error| panic!("required source {}: {error}", path.display()));
    assert_eq!(
        hex::encode(Sha256::digest(&pdf)),
        "39d7fab939f52c2e88a0f51d6ae7ae5e83ece0576f6ec00860fef325ca6e6c5e"
    );
    pdf
}

#[test]
#[ignore = "Run mise run rust:test:explicit-sideways with verified cached models"]
fn explicit_language_block_abstains_on_extra_prose_regions() {
    const CASE: &str = "prose::explicit_language_block_abstains_on_extra_prose_regions";
    if std::env::var(CHILD).as_deref() != Ok(CASE) {
        run_private_child(CASE);
        return;
    }
    let pdf = prose_source();
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        use_cache: false,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            element_config: Some(xberg::types::OcrElementConfig {
                include_elements: true,
                min_level: xberg::types::OcrElementLevel::Word,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    for (protected, label) in [(false, "package"), (true, "Docling")] {
        let source = prose_with_extra_region(&pdf, protected);
        let mut explicit = config.clone();
        explicit
            .ocr
            .as_mut()
            .unwrap()
            .tesseract_config
            .get_or_insert_default()
            .psm = Some(1);
        let candidate = extract(&format!("prose-extra-{label}-psm1"), &source, &explicit);
        assert_eq!(
            candidate
                .content
                .split_whitespace()
                .filter(|word| *word == label)
                .count(),
            2
        );
        assert!(candidate.tables.is_empty());
        explicit.ocr.as_mut().unwrap().tesseract_config.as_mut().unwrap().psm = Some(11);
        let sparse = extract(&format!("prose-extra-{label}-psm11"), &source, &explicit);
        if protected {
            assert!(
                sparse.ocr_elements.as_ref().unwrap().iter().any(|word| {
                    word.level == xberg::types::OcrElementLevel::Word
                        && word.text == label
                        && word.confidence.recognition >= 0.75
                }),
                "sparse primary has a high-confidence standalone occurrence"
            );
        }
        let actual = extract(&format!("prose-extra-{label}-language-only"), &source, &config);
        assert_eq!(actual.content, sparse.content);
        assert_eq!(
            serde_json::to_value(actual.ocr_elements).unwrap(),
            serde_json::to_value(sparse.ocr_elements).unwrap()
        );
        assert!(actual.tables.is_empty());
    }
}

fn prose_with_extra_region(pdf: &[u8], protected: bool) -> Vec<u8> {
    let native = PdfDocument::from_bytes(pdf.to_vec()).unwrap();
    let handles = native.page_image_handles(0).unwrap();
    let [handle] = handles.as_slice() else {
        panic!("expected one full-page image")
    };
    let mut raster = handle.decode().unwrap().into_dynamic_image().unwrap().to_luma8();
    assert_eq!(raster.dimensions(), (4960, 7016));
    let mark = if protected {
        let word = image::imageops::crop_imm(&raster, 590, 642, 660, 170).to_image();
        image::imageops::rotate90(&word)
    } else {
        image::imageops::crop_imm(&raster, 580, 1070, 730, 210).to_image()
    };
    image::imageops::overlay(&mut raster, &mark, 2300, 3040);
    let mut document = Document::load_mem(pdf).unwrap();
    let mut images = document
        .objects
        .values_mut()
        .filter_map(|object| object.as_stream_mut().ok())
        .filter(|stream| stream.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image"));
    let stream = images.next().expect("sole source scan");
    assert!(images.next().is_none());
    stream.set_plain_content(raster.into_raw());
    stream.compress().unwrap();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
#[ignore = "Run mise run rust:test:explicit-sideways with verified cached models"]
fn mixed_document_reads_a_sideways_prose_scan_page_alike_in_every_build() {
    const CASE: &str = "prose::mixed_document_reads_a_sideways_prose_scan_page_alike_in_every_build";
    if std::env::var(CHILD).as_deref() != Ok(CASE) {
        run_private_child(CASE);
        return;
    }
    let scan = prose_source();
    let (mixed, config) = extract_mixed_prose_page("mixed-prose-source", &scan);
    let page = &mixed.pages.as_ref().unwrap()[1];
    #[cfg(auto_rotate)]
    assert_eq!(
        page.content.split_whitespace().collect::<Vec<_>>(),
        SOURCE_PROSE.split_whitespace().collect::<Vec<_>>()
    );
    #[cfg(not(auto_rotate))]
    assert_sparse_scan(&page.content, "mixed-prose-source", &scan, config);
    #[cfg(auto_rotate)]
    let _ = config;
    assert!(mixed.tables.is_empty());
}

#[test]
#[ignore = "Run mise run rust:test:explicit-sideways with verified cached models"]
fn mixed_document_abstains_on_extra_prose_regions_alike_in_every_build() {
    const CASE: &str = "prose::mixed_document_abstains_on_extra_prose_regions_alike_in_every_build";
    if std::env::var(CHILD).as_deref() != Ok(CASE) {
        run_private_child(CASE);
        return;
    }
    let pdf = prose_source();
    for (protected, label) in [(false, "package"), (true, "Docling")] {
        let scan = prose_with_extra_region(&pdf, protected);
        let name = format!("mixed-prose-extra-{label}");
        let (mixed, config) = extract_mixed_prose_page(&name, &scan);
        let mut explicit = config.clone();
        explicit.ocr_mode = xberg::OcrMode::Force;
        explicit
            .ocr
            .as_mut()
            .unwrap()
            .tesseract_config
            .get_or_insert_default()
            .psm = Some(1);
        let candidate = extract(&format!("{name}-psm1"), &scan, &explicit);
        assert_eq!(
            candidate
                .content
                .split_whitespace()
                .filter(|word| *word == label)
                .count(),
            2
        );
        assert_sparse_scan(&mixed.pages.as_ref().unwrap()[1].content, &name, &scan, config);
    }
}

#[test]
#[ignore = "Run mise run rust:test:explicit-sideways with verified cached models"]
fn mixed_document_withholds_prose_retry_from_a_scan_with_native_text() {
    const CASE: &str = "prose::mixed_document_withholds_prose_retry_from_a_scan_with_native_text";
    if std::env::var(CHILD).as_deref() != Ok(CASE) {
        run_private_child(CASE);
        return;
    }

    let scan = prose_source();
    let mut config = mixed_prose_config();
    let pdf = with_hybrid_scan(&scan);
    let mut native_config = config.clone();
    native_config.ocr_mode = xberg::OcrMode::Disabled;
    let native = helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &native_config).unwrap();
    const SIDECAR: &str = "! ! ! ! ! ! ! ! ! ! ! !";
    assert_eq!(
        native.pages.as_ref().unwrap()[2].content.trim(),
        SIDECAR,
        "the hybrid scan has a native layer that fails the alphanumeric quality gate"
    );

    let (automatic, ocr_pages) = read_with_ocr_progress(&pdf, &config);
    assert_eq!(ocr_pages, [2, 3], "both scans must enter automatic OCR");
    config.ocr.as_mut().unwrap().auto_rotate = Some(false);
    let (control, ocr_pages) = read_with_ocr_progress(&pdf, &config);
    assert_eq!(ocr_pages, [2, 3], "both scans must enter the control OCR route");
    assert_eq!(automatic.extraction_method, Some(ExtractionMethod::Mixed));
    let pages = automatic.pages.as_ref().unwrap();
    assert_eq!(pages.len(), 3);
    assert_eq!(pages[0].content, native.pages.as_ref().unwrap()[0].content);
    assert!(!pages[2].content.split_whitespace().eq(SOURCE_PROSE.split_whitespace()));
    assert_eq!(pages[2].content, control.pages.as_ref().unwrap()[2].content);
    #[cfg(auto_rotate)]
    assert!(pages[1].content.split_whitespace().eq(SOURCE_PROSE.split_whitespace()));
}

#[derive(Default)]
struct OcrPages(std::sync::Mutex<Vec<usize>>);

impl xberg::engine::seams::ProgressSink for OcrPages {
    fn emit(&self, _: xberg::engine::seams::ProgressEvent) {}

    fn emit_ocr_page(&self, page: usize, _: usize, _: usize, _: &str, _: Option<usize>) {
        self.0.lock().unwrap().push(page);
    }
}

fn read_with_ocr_progress(pdf: &[u8], config: &ExtractionConfig) -> (ExtractedDocument, Vec<usize>) {
    let progress = std::sync::Arc::new(OcrPages::default());
    let engine = xberg::engine::Engine::builder()
        .with_progress_sink(progress.clone())
        .build();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime
        .block_on(engine.extract(
            xberg::ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None),
            config,
            &Default::default(),
        ))
        .unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let [document]: [ExtractedDocument; 1] = result.results.try_into().expect("one PDF result");
    let mut pages = progress.0.lock().unwrap().clone();
    pages.sort_unstable();
    (document, pages)
}

#[test]
#[ignore = "Run mise run rust:test:explicit-sideways with verified cached models"]
fn mixed_document_keeps_sparse_prose_without_osd() {
    const CASE: &str = "prose::mixed_document_keeps_sparse_prose_without_osd";
    if std::env::var(CHILD).as_deref() != Ok(CASE) {
        run_private_child(CASE);
        return;
    }
    let models = tempfile::tempdir().unwrap();
    seed_english(models.path());
    let scan = prose_source();
    let mut config = mixed_prose_config();
    config.ocr.as_mut().unwrap().tessdata_path = Some(models.path().into());
    let mixed = read_mixed_prose_page("mixed-prose-without-osd", &scan, &config);
    assert_sparse_scan(
        &mixed.pages.as_ref().unwrap()[1].content,
        "mixed-prose-without-osd",
        &scan,
        config,
    );
}

fn with_hybrid_scan(scan: &[u8]) -> Vec<u8> {
    let mut document = Document::load_mem(&with_native_first_page(scan)).unwrap();
    let scan_id = document.get_pages()[&2];
    let mut hybrid = document.get_dictionary(scan_id).unwrap().clone();
    let parent = hybrid.get(b"Parent").unwrap().as_reference().unwrap();
    let mut resources = match hybrid.get(b"Resources").unwrap() {
        Object::Reference(id) => document.get_dictionary(*id).unwrap().clone(),
        Object::Dictionary(resources) => resources.clone(),
        other => panic!("unexpected scan resources: {other:?}"),
    };
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    resources.set("Font", dictionary! { "ReviewFont" => font });
    hybrid.set("Resources", resources);
    let hybrid_id = document.add_object(hybrid);
    document
        .add_page_contents(
            hybrid_id,
            b"BT /ReviewFont 10 Tf 3 Tr 40 40 Td (! ! ! ! ! ! ! ! ! ! ! !) Tj ET".to_vec(),
        )
        .unwrap();
    let root = document.get_dictionary_mut(parent).unwrap();
    root.get_mut(b"Kids")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(hybrid_id.into());
    root.set("Count", 3);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
#[ignore = "Run mise run rust:test:explicit-sideways with verified cached models"]
fn partial_ocr_selection_on_a_scanned_document_reads_alike_in_every_build() {
    const CASE: &str = "prose::partial_ocr_selection_on_a_scanned_document_reads_alike_in_every_build";
    if std::env::var(CHILD).as_deref() != Ok(CASE) {
        run_private_child(CASE);
        return;
    }
    // Choosing pages with `force_ocr_pages` makes the output a mixed one even when every page is a scan:
    // the unlisted pages come from the native layer. Recovery belongs to a read of every page, so the
    // listed scan page keeps the sparse read in both builds. ~keep
    let scan = prose_source();
    let two_scans = with_second_scan_page(&scan);
    let mut config = ExtractionConfig {
        use_cache: false,
        ocr_mode: xberg::OcrMode::ForcePages { pages: vec![1] },
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    let selected = helpers::extract_bytes_document_blocking(&two_scans, "application/pdf", &config)
        .expect("actual public partial-selection extraction");
    record_result("partial-selection", &selected);
    let pages = selected.pages.as_ref().expect("requested pages");
    assert_eq!(pages.len(), 2);
    assert!(
        pages[1].content.trim().is_empty(),
        "the unlisted scan page has no native text"
    );

    config.ocr_mode = xberg::OcrMode::Auto;
    config.ocr_mode = xberg::OcrMode::Force;
    config
        .ocr
        .as_mut()
        .unwrap()
        .tesseract_config
        .get_or_insert_default()
        .psm = Some(11);
    let sparse = extract("partial-selection-sparse", &scan, &config);
    assert_eq!(
        pages[0].content.split_whitespace().collect::<Vec<_>>(),
        sparse.content.split_whitespace().collect::<Vec<_>>(),
        "the listed scan page must read as the sparse read, in every build"
    );
}

#[cfg(paddle_ocr)]
#[test]
#[ignore = "Run mise run rust:test:explicit-sideways with verified cached models"]
fn paddle_backend_is_compiled_and_registered() {
    // Compiled and registered only: construction loads no ONNX Runtime or models, and the parity cases
    // never reach the Paddle stage (their Tesseract read is accepted), so this guards that the paddle
    // profile was built with Paddle OCR at all. ~keep
    let registered = xberg::plugins::registry::get_ocr_backend_registry().read().list();
    assert!(
        registered.iter().any(|name| name == "paddle-ocr"),
        "paddle-ocr is not registered; registered backends: {registered:?}"
    );
}

fn with_second_scan_page(scan: &[u8]) -> Vec<u8> {
    let mut document = Document::load_mem(scan).unwrap();
    let first = document.get_pages()[&1];
    let page = document.get_object(first).unwrap().as_dict().unwrap().clone();
    let parent = page.get(b"Parent").unwrap().as_reference().unwrap();
    let second = document.add_object(page);
    let root = document.get_object_mut(parent).unwrap().as_dict_mut().unwrap();
    root.set("Kids", vec![first.into(), second.into()]);
    root.set("Count", 2);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

fn mixed_prose_config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    }
}

fn extract_mixed_prose_page(name: &str, scan: &[u8]) -> (ExtractedDocument, ExtractionConfig) {
    let config = mixed_prose_config();
    (read_mixed_prose_page(name, scan, &config), config)
}

fn read_mixed_prose_page(name: &str, scan: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    let mixed = helpers::extract_bytes_document_blocking(&with_native_first_page(scan), "application/pdf", config)
        .expect("actual public mixed PDF extraction");
    record_result(name, &mixed);
    let pages = mixed.pages.as_ref().expect("requested pages");
    assert_eq!(pages.len(), 2);
    assert_eq!(
        pages[0].content.split_whitespace().collect::<Vec<_>>(),
        NATIVE_LINES
            .iter()
            .flat_map(|line| line.split_whitespace())
            .collect::<Vec<_>>(),
        "{name}: the native page keeps its text layer"
    );
    assert_eq!(mixed.extraction_method, Some(ExtractionMethod::Mixed), "{name}");
    assert!(!mixed.metadata.additional.contains_key("auto_rotated"), "{name}");
    mixed
}

fn assert_sparse_scan(text: &str, name: &str, scan: &[u8], mut config: ExtractionConfig) {
    config.ocr_mode = xberg::OcrMode::Force;
    config
        .ocr
        .as_mut()
        .unwrap()
        .tesseract_config
        .get_or_insert_default()
        .psm = Some(11);
    let sparse = extract(&format!("{name}-sparse"), scan, &config);
    assert_eq!(
        text.split_whitespace().collect::<Vec<_>>(),
        sparse.content.split_whitespace().collect::<Vec<_>>(),
        "{name}: the scan page must retain its sparse read"
    );
}

fn with_native_first_page(scan: &[u8]) -> Vec<u8> {
    let mut document = Document::load_mem(scan).unwrap();
    let scan_page = document.get_pages()[&1];
    let pages_root = document
        .get_object(scan_page)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Parent")
        .unwrap()
        .as_reference()
        .unwrap();
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let mut text = String::from("BT /F1 12 Tf 72 720 Td 14 TL\n");
    for line in NATIVE_LINES {
        text.push_str(&format!("({line}) Tj T*\n"));
    }
    text.push_str("ET");
    let contents = document.add_object(Stream::new(dictionary! {}, text.into_bytes()));
    let native_page = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_root,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        "Contents" => contents,
    });
    let root = document.get_object_mut(pages_root).unwrap().as_dict_mut().unwrap();
    root.set("Kids", vec![native_page.into(), scan_page.into()]);
    root.set("Count", 2);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

const NATIVE_LINES: [&str; 4] = [
    "This first page carries a real text layer written directly into the document.",
    "It holds enough ordinary English prose that no scan classification applies to it.",
    "The second page of the same file is a photographed scan turned onto its side.",
    "Only that scan needs optical character recognition to be read at all.",
];
