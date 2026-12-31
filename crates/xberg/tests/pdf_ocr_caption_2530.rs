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

fn caption_receipt(route: &str, content: &str, paragraph: Option<&str>, table_count: usize) {
    let markers = content.matches(CAPTION_START).count();
    let Some((prefix, tail)) = content.rsplit_once(CAPTION_START) else {
        eprintln!("\ncaption route={route} markers={markers} tables={table_count}");
        return;
    };
    let actual = format!("{CAPTION_START}{tail}");
    let comparable = |text: &str| {
        text.chars()
            .filter(|&ch| !ch.is_whitespace() && !matches!(ch, '"' | '”' | '’' | '“'))
            .collect::<String>()
    };
    let compared = comparable(&actual);
    let expected = comparable(CAPTION);
    let prefix_sha = hex::encode(Sha256::digest(prefix));
    let structure_matches = paragraph.is_some_and(|text| comparable(text) == compared);
    eprintln!(
        "\ncaption route={route} markers={markers} words={} expected_words={} paragraphs={} trailing_lf={} \
         tables={table_count} node_is_paragraph={} node_matches_caption={structure_matches} \
         exact_prefix={} whitespace_quote_equivalent={}",
        actual.split_whitespace().count(),
        CAPTION.split_whitespace().count(),
        actual.split("\n\n").filter(|piece| !piece.trim().is_empty()).count(),
        actual.len() - actual.trim_end_matches('\n').len(),
        paragraph.is_some(),
        prefix_sha == PAGE_PREFIX_SHA256,
        compared == expected,
    );
    let comparable_words = |text: &str| {
        text.replace("inter-\nannotator", "inter-annotator")
            .split_whitespace()
            .map(|word| {
                word.chars()
                    .filter(|&ch| !matches!(ch, '"' | '”' | '’' | '“'))
                    .collect::<String>()
            })
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
    };
    let (observed, expected) = (comparable_words(&actual), comparable_words(CAPTION));
    if observed.len() <= 256 {
        let mut lengths = vec![0; expected.len() + 1];
        for word in &observed {
            let mut diagonal = 0;
            for (index, expected_word) in expected.iter().enumerate() {
                let up = lengths[index + 1];
                lengths[index + 1] = if word == expected_word {
                    diagonal + 1
                } else {
                    lengths[index].max(up)
                };
                diagonal = up;
            }
        }
        let matched = lengths[expected.len()];
        eprintln!(
            "caption route={route} ordered_exact_words={matched} missing_words={} additional_words={}",
            expected.len() - matched,
            observed.len() - matched
        );
    }
}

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
    let paragraph = document
        .document
        .as_ref()
        .and_then(|structure| structure.nodes.last())
        .and_then(|node| match &node.content {
            NodeContent::Paragraph { text } if node.page == Some(9) => Some(text.as_str()),
            _ => None,
        });
    caption_receipt("page_nine", &page.content, paragraph, page.tables.len());
    let unwrapped_caption = CAPTION.replace("inter-\nannotator", "inter-annotator");
    let caption = if page.content.ends_with(&unwrapped_caption) {
        unwrapped_caption.as_str()
    } else {
        CAPTION
    };
    let preserved_prefix = page
        .content
        .strip_suffix(caption)
        .expect("render the full caption as one prose block on page nine");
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
    assert!(matches!(&node.content, NodeContent::Paragraph { text } if text == caption));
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
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    // No extraction cache backend, so the second cached run reaches the warm OCR cache. ~keep
    let engine = xberg::engine::Engine::builder()
        .with_cache_backend(std::sync::Arc::new(xberg::engine::seams::NoopCache))
        .build();
    // The second read, which the default limit refuses on this page, adds the opening quote. ~keep
    let caption = CAPTION.replace("header triple", "header \"triple");
    // The pinned second read can recognize this one closing quote as a right single quote. ~keep
    let closing_quote = "(%)\u{201d}";
    assert_eq!(caption.matches(closing_quote).count(), 1);
    let alternate_caption = caption.replacen(closing_quote, "(%)\u{2019}", 1);
    let unwrapped_caption = caption.replace("inter-\nannotator", "inter-annotator");
    let unwrapped_alternate_caption = alternate_caption.replace("inter-\nannotator", "inter-annotator");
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
        let paragraph = document
            .document
            .as_ref()
            .and_then(|structure| structure.nodes.last())
            .and_then(|node| match &node.content {
                NodeContent::Paragraph { text } if node.page == Some(9) => Some(text.as_str()),
                _ => None,
            });
        caption_receipt(
            if use_cache { "cache_on" } else { "cache_off" },
            &document.content,
            paragraph,
            document.tables.len(),
        );
        assert!(
            [
                &caption,
                &alternate_caption,
                &unwrapped_caption,
                &unwrapped_alternate_caption
            ]
            .into_iter()
            .any(|expected| document.content.ends_with(expected.as_str())),
            "the caption is one prose block with the expected words"
        );
        serde_json::to_value((&document.content, &document.tables, &document.pages, &document.document)).unwrap()
    };
    trace.assert_identical_cold_warm_and_off(read).await;
}
