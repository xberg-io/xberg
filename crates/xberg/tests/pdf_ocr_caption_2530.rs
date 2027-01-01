#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng",
    paddle_ocr
))]

mod helpers;

use sha2::{Digest, Sha256};
use xberg::types::formats::OcrTable;
use xberg::types::{NodeContent, OcrElementConfig};
use xberg::{ExtractionConfig, OcrConfig, PageConfig};

const SCAN_SHA256: &str = "874bada67b7bf700d42df25265823799955ae37ba3ec0e283747d1f2cd5d94f7";
const ENGLISH_SHA256: &str = "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2";
// ~keep Tesseract 5.5.6 reads page nine with 522 words (5.5.5: 521, 5.5.4: 520) and changes the
// prefix. Against `pdftotext` of `pdf/docling.pdf`, 5.5.5 matches 737, 778 and 350 words on pages
// 7, 8 and 9 (5.5.4: 726, 781 and 355); the page-nine loss is inside the Figure 4 table image.
const PAGE_PREFIX_SHA256: &str = "bdfa470cedbc17fd703a36120f7c9e58ca3dc75d66937ffd83cc8bcad9fd5003";
const CAPTION_START: &str = "Figure 4:";
/// The Figure 4 caption as the stored-scan read of page nine (#2578) spells it, one wrapped line
/// per line. Since 0d73a7dc33 rejects the false caption grid, that read replaces the rendered read
/// the grid used to keep, and it spells 355 of the digital `pdf/docling.pdf` page's words against
/// the rendered read's 291. ~keep
const CAPTION: &str = "Figure 4: Table 1 from the DocLayNet paper in the original PDF (A), as rendered Markdown (B)
and in JSON representation (C). Spanning table cells, such as the multi-column header triple inter-
annotator mAP@0.5-0.95 (%)\u{201d}, is repeated for each column in the Markdown representation (B),
which guarantees that every data point can be traced back to row and column headings only by its
grid coordinates in the table. In the JSON representation, the span information is reflected in the
fields of each table cell (C).";

#[derive(serde::Deserialize)]
struct SourceCaption {
    table: OcrTable,
}

#[test]
fn preserves_the_full_docling_caption_as_prose_on_page_nine_and_in_structure() {
    let path = helpers::get_test_file_path("pdf_scanned/docling_scanned.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("required scan {}: {error}", path.display()));
    assert_eq!(hex::encode(Sha256::digest(&bytes)), SCAN_SHA256);
    let source: SourceCaption = serde_json::from_str(include_str!("fixtures/ocr_caption_2530/p9-iterator.json"))
        .expect("the false caption grid of the rendered read");
    let models = tempfile::tempdir().expect("private test model directory");
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(hex::encode(Sha256::digest(english)), ENGLISH_SHA256);
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        // The prefix digest and the six caption lines are the Plain rendering, not the Markdown default. ~keep
        output_format: xberg::OutputFormat::Plain,
        include_document_structure: true,
        ocr: Some(OcrConfig {
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let document = helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &config).unwrap();
    let pages = &document.pages;
    assert_eq!(pages.len(), 9);
    let page = &pages[8];
    assert_eq!(page.page_number, 9);
    let confidence = page.ocr_confidence.as_ref().expect("accepted page OCR");
    assert_eq!(confidence.backend, "tesseract");
    assert_eq!(confidence.word_count, 522);
    assert!(document.ocr_elements.is_empty(), "internal evidence must stay private");

    assert_eq!(document.content.matches(CAPTION_START).count(), 1);
    assert_eq!(page.content.matches(CAPTION_START).count(), 1);
    assert!(
        !page.content.contains(source.table.markdown.trim()),
        "Figure 4 is still emitted as the exact false caption grid on page nine"
    );
    assert!(
        document.content.ends_with(&page.content),
        "page nine is the plain rendering that ends the document"
    );
    let preserved_prefix = page
        .content
        .strip_suffix(CAPTION)
        .expect("render the six caption lines as one prose block on page nine");
    assert!(preserved_prefix.ends_with("\n\n"), "the caption is its own paragraph");
    assert_eq!(hex::encode(Sha256::digest(preserved_prefix)), PAGE_PREFIX_SHA256);

    assert!(page.tables.is_empty());
    assert!(
        document.tables.is_empty(),
        "the page-one abstract is prose, not the false grid the rendered read made of it"
    );

    let mut control_config = config;
    control_config.ocr.as_mut().unwrap().element_config = Some(OcrElementConfig::default());
    let control = helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &control_config).unwrap();
    let original_pages = &control.pages;
    assert_eq!(original_pages.len(), 9);
    assert_eq!(control.content, document.content, "Plain document text is unchanged");
    assert_eq!(
        serde_json::to_value(&original_pages[..8]).unwrap(),
        serde_json::to_value(&pages[..8]).unwrap()
    );
    assert!(control.tables.is_empty());
    assert_eq!(original_pages[8].content, page.content);

    let structure = document.document.expect("requested document structure");
    let node = structure.nodes.last().expect("the caption is the last node");
    assert_eq!(node.page, Some(9));
    assert!(matches!(&node.content, NodeContent::Paragraph { text } if text == CAPTION));
}

#[tokio::test]
async fn caption_prose_is_identical_with_the_caches_cold_warm_and_off() {
    const CASE: &str = "caption_prose_is_identical_with_the_caches_cold_warm_and_off";
    if !helpers::is_private_cache_child(CASE) {
        helpers::run_with_private_cache(CASE);
        return;
    }
    let trace = helpers::OcrCacheTrace::install();
    let path = helpers::get_test_file_path("pdf_scanned/docling_scanned.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("required scan {}: {error}", path.display()));
    assert_eq!(hex::encode(Sha256::digest(&bytes)), SCAN_SHA256);
    let models = tempfile::tempdir().expect("private test model directory");
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    let english_sha = hex::encode(Sha256::digest(english));
    assert_eq!(
        english_sha,
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    // No extraction cache backend, so the second cached run reaches the warm OCR cache. ~keep
    let engine = xberg::engine::Engine::builder()
        .with_cache_backend(std::sync::Arc::new(xberg::engine::seams::NoopCache))
        .build();
    // The second read, which the default limit refuses on this page, adds the opening quote. ~keep
    let caption = CAPTION.replace("header triple", "header \"triple");
    let joined_line_caption = caption.replace("inter-\nannotator", "inter-annotator");
    let proof_cache = std::env::var_os("XBERG_PROOF_5725_CACHE").is_some();
    let caption_only = std::env::var_os("XBERG_PROOF_5725_CAPTION_ONLY").is_some();
    let read = async |use_cache: bool| {
        let config = ExtractionConfig {
            use_cache,
            include_document_structure: true,
            output_format: xberg::OutputFormat::Plain,
            // The default limit refuses the second read of three pages, and a refused read has no
            // result that the cache could hold. ~keep
            security_limits: Some(xberg::extractors::security::SecurityLimits {
                max_content_size: 512 * 1024 * 1024,
                ..Default::default()
            }),
            ocr: Some(OcrConfig {
                tessdata_path: Some(models.path().to_path_buf()),
                ..Default::default()
            }),
            pages: Some(PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let output = engine
            .extract(
                xberg::ExtractInput::from_bytes(bytes.clone(), "application/pdf", None),
                &config,
                &Default::default(),
            )
            .await
            .expect("extract the pinned scan");
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        let [document] = <[_; 1]>::try_from(output.results).unwrap();
        if proof_cache {
            let payload =
                serde_json::to_vec(&(&document.content, &document.tables, &document.pages, &document.document))
                    .unwrap();
            let suffix = if document.content.ends_with(&caption) {
                "wrapped"
            } else if document.content.ends_with(&joined_line_caption) {
                "joined"
            } else {
                "unmatched"
            };
            eprintln!(
                "proof5725 payload bytes={} sha256={} suffix={suffix}",
                payload.len(),
                hex::encode(Sha256::digest(&payload)),
            );
        }
        let suffix_matches = [&caption, &joined_line_caption]
            .into_iter()
            .any(|expected| document.content.ends_with(expected));
        if caption_only {
            let tail = document
                .content
                .rfind(CAPTION_START)
                .map(|start| &document.content[start..]);
            let first_diff = |expected: &str| {
                tail.map_or(0, |actual| {
                    actual.bytes().zip(expected.bytes()).take_while(|(a, b)| a == b).count()
                })
            };
            eprintln!(
                "proof5725 caption match={} starts={} tail_bytes={} wrapped_first_diff={} joined_first_diff={}",
                u8::from(suffix_matches),
                document.content.matches(CAPTION_START).count(),
                tail.map_or(0, str::len),
                first_diff(&caption),
                first_diff(&joined_line_caption),
            );
        }
        if caption_only || !proof_cache {
            assert!(suffix_matches, "the caption is one prose block");
        }
        serde_json::to_value((&document.content, &document.tables, &document.pages, &document.document)).unwrap()
    };
    if caption_only {
        eprintln!("proof5725 round=off");
        let _ = read(false).await;
    } else {
        trace.assert_identical_cold_warm_and_off(read).await;
    }
}

#[tokio::test]
async fn ordinary_png_ocr_renames_a_cold_entry_and_reads_it_warm() {
    const CASE: &str = "ordinary_png_ocr_renames_a_cold_entry_and_reads_it_warm";
    if !helpers::is_private_cache_child(CASE) {
        helpers::run_with_private_cache(CASE);
        return;
    }
    let bytes = include_bytes!("../../../fixtures/images/test_hello_world.png");
    assert_eq!(
        hex::encode(Sha256::digest(bytes)),
        "c26eac5214c6b9c6e99ab3d5d5d4640e97d1a8ab2eaebe8194efbb61327aa9c8",
    );
    let models = tempfile::tempdir().expect("private test model directory");
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(hex::encode(Sha256::digest(english)), ENGLISH_SHA256);
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    let engine = xberg::engine::Engine::builder()
        .with_cache_backend(std::sync::Arc::new(xberg::engine::seams::NoopCache))
        .build();
    let trace = helpers::OcrCacheTrace::install();
    let read = async |use_cache| {
        let config = ExtractionConfig {
            use_cache,
            ocr_mode: xberg::OcrMode::Force,
            include_document_structure: true,
            output_format: xberg::OutputFormat::Plain,
            ocr: Some(OcrConfig {
                backend: "tesseract".into(),
                language: vec!["eng".into()],
                auto_rotate: Some(false),
                tessdata_path: Some(models.path().to_path_buf()),
                tesseract_config: Some(xberg::types::formats::TesseractConfig {
                    psm: Some(7),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            pages: Some(PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let output = engine
            .extract(
                xberg::ExtractInput::from_bytes(bytes.to_vec(), "image/png", None),
                &config,
                &Default::default(),
            )
            .await
            .expect("extract the ordinary PNG");
        if std::env::var_os("XBERG_PROOF_5725_CACHE").is_some() {
            eprintln!(
                "proof5725 positive_extract errors={} documents={}",
                output.errors.len(),
                output.results.len()
            );
        }
        assert!(output.errors.is_empty());
        let [document] = <[_; 1]>::try_from(output.results).unwrap();
        assert_eq!(document.mime_type, "image/png");
        let text_matches = document.content.split_whitespace().eq(["Hello", "World"]);
        let exact_psm = document
            .metadata
            .additional
            .get("psm")
            .and_then(serde_json::Value::as_str)
            == Some("7");
        if std::env::var_os("XBERG_PROOF_5725_CACHE").is_some() {
            eprintln!(
                "proof5725 positive_payload ocr={} words={} anchors={} psm7={}",
                u8::from(document.metadata.ocr_used),
                document.content.split_whitespace().count(),
                u8::from(text_matches),
                u8::from(exact_psm),
            );
        }
        assert!(document.metadata.ocr_used);
        assert!(text_matches);
        assert!(exact_psm);
        let payload = serde_json::to_value((
            &document.content,
            &document.tables,
            &document.pages,
            &document.document,
        ))
        .unwrap();
        if std::env::var_os("XBERG_PROOF_5725_CACHE").is_some() {
            let serialized = serde_json::to_vec(&payload).unwrap();
            eprintln!(
                "proof5725 payload bytes={} sha256={} suffix=unmatched",
                serialized.len(),
                hex::encode(Sha256::digest(&serialized)),
            );
        }
        payload
    };
    trace.assert_identical_cold_warm_and_off(read).await;
}
