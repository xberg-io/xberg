#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use sha2::{Digest, Sha256};
use xberg::core::config::OcrQualityThresholds;
use xberg::{ExtractInput, ExtractionConfig, OcrConfig, OutputFormat, extract};

const TITLE: &str = "SECTION TITLE";
const PHOTO_PNG: &[u8] = include_bytes!("fixtures/ocr_photo_title_2312/title.png");
const PHOTO_PDF: &[u8] = include_bytes!("fixtures/pdf/discarded-noise-2312/photo-title.pdf");
const TABLE_PNG: &[u8] = include_bytes!("fixtures/ocr_photo_title_2312/table.png");
const PROSE_PNG: &[u8] = include_bytes!("fixtures/ocr_photo_noise_2312/prose.png");
const PHOTO_ONLY_PDF: &[u8] = include_bytes!("fixtures/ocr_photo_noise_2312/photo-only.pdf");
const MIXED_PDF: &[u8] = include_bytes!("fixtures/ocr_photo_noise_2312/prose-then-photo.pdf");
const PROSE_PDF: &[u8] = include_bytes!("fixtures/ocr_photo_noise_2312/prose.pdf");

/// Noise bytes measured before pruning, excluding the title.
const PNG_NOISE_BEFORE: usize = 840;
const PDF_NOISE_BEFORE: usize = 1056;
const PDF_PRUNED_LINES_MIN: usize = 150;

/// Markdown escaping and reflow still fit within the measured Markdown ceiling.
const PDF_NOISE_AFTER_MARKDOWN_MAX: usize = 255;

const PROSE: &str = "The committee met on Tuesday to review the annual budget.\n\n\
Members agreed that the library needs a new roof before winter.\n\n\
A short vote followed, and the motion passed with two objections.\n\n\
The treasurer will publish the final figures next month.\n\n\
Residents may send written comments to the town clerk.\n\n\
The meeting adjourned at nine in the evening.";

fn config(output_format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        output_format,
        ocr: Some(OcrConfig::default()),
        ..ExtractionConfig::default()
    }
}

async fn read(bytes: &[u8], mime: &str, output_format: OutputFormat) -> String {
    let mut batch = extract(
        ExtractInput::from_bytes(bytes.to_vec(), mime, None),
        &config(output_format),
    )
    .await
    .expect("extract");
    assert!(batch.errors.is_empty(), "{:?}", batch.errors);
    batch.results.remove(0).content
}

/// Bytes other than the real title, which is the only text the photographs carry.
fn noise_bytes(content: &str) -> usize {
    assert_eq!(content.matches(TITLE).count(), 1, "{content:?}");
    content.len() - TITLE.len()
}

#[tokio::test]
async fn photograph_png_keeps_at_most_a_quarter_of_its_symbol_noise() {
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let content = read(PHOTO_PNG, "image/png", format).await;
        assert!(noise_bytes(&content) * 4 <= PNG_NOISE_BEFORE, "{content:?}");
    }
}

#[tokio::test]
async fn photograph_pdf_keeps_at_most_a_quarter_of_its_symbol_noise() {
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let markdown = format == OutputFormat::Markdown;
        let result = document(PHOTO_PDF, "application/pdf", &config(format)).await;
        let noise = noise_bytes(&result.content);
        assert!(noise * 4 <= PDF_NOISE_BEFORE, "retained {noise} noise bytes");
        if markdown {
            assert!(
                noise <= PDF_NOISE_AFTER_MARKDOWN_MAX,
                "retained {noise} Markdown noise bytes"
            );
        }
        assert!(result.content.trim_start().starts_with(TITLE), "{:?}", result.content);
        let warnings = prune_warnings(&result);
        let [warning] = warnings.as_slice() else {
            panic!("expected one symbol-noise warning on the photographed page: {warnings:?}");
        };
        // Count actual pruning instead of pinning residual glyphs to one Tesseract version. ~keep
        let removed = warning
            .strip_prefix("Page 1: removed ")
            .and_then(|message| message.split_once(" symbol-noise line(s)"))
            .and_then(|(count, _)| count.parse::<usize>().ok())
            .expect("the warning must name page 1 and the number of pruned lines");
        assert!(removed >= PDF_PRUNED_LINES_MIN, "{removed} lines pruned");
    }
}

#[tokio::test]
async fn clean_prose_scan_and_native_prose_page_are_unchanged() {
    // The scan drops the full stop after "objections"; the native layer keeps it.
    let scan = read(PROSE_PNG, "image/png", OutputFormat::Plain).await;
    assert_eq!(scan, PROSE.replace("objections.", "objections"));
    let native = read(PROSE_PDF, "application/pdf", OutputFormat::Plain).await;
    assert_eq!(
        native.split_whitespace().collect::<Vec<_>>(),
        PROSE.split_whitespace().collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn short_table_scan_is_unchanged() {
    let content = read(TABLE_PNG, "image/png", OutputFormat::Plain).await;
    assert_eq!(
        hex::encode(Sha256::digest(content.as_bytes())),
        "ed4e234b633473533cc312128385515109a8fc261dfcc7c71a20afaf42d946bd"
    );
}

async fn document(bytes: &[u8], mime: &str, config: &ExtractionConfig) -> xberg::ExtractedDocument {
    let mut batch = extract(ExtractInput::from_bytes(bytes.to_vec(), mime, None), config)
        .await
        .expect("extract");
    assert!(batch.errors.is_empty(), "{:?}", batch.errors);
    batch.results.remove(0)
}

fn prune_warnings(document: &xberg::ExtractedDocument) -> Vec<String> {
    document
        .processing_warnings
        .iter()
        .map(|warning| warning.message.to_string())
        .filter(|message| message.contains("symbol-noise line(s)"))
        .collect()
}

fn non_blank_lines(text: &str) -> usize {
    text.lines().filter(|line| !line.trim().is_empty()).count()
}

/// A photograph page that follows a native-text page is read page by page like a PDF of its own,
/// so it is pruned the same way and its warning names its own page number.
#[tokio::test]
async fn a_photograph_page_after_native_text_is_pruned_like_the_pdf_route() {
    let config = config(OutputFormat::Plain);
    let mixed = document(MIXED_PDF, "application/pdf", &config).await;
    let warnings = prune_warnings(&mixed);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("Page 2: removed "), "{}", warnings[0]);
    let (prose, photo) = mixed.content.split_once("next month.").expect("prose page");
    assert!(prose.contains("annual budget"));

    let control = document(PHOTO_ONLY_PDF, "application/pdf", &config).await;
    let control_warnings = prune_warnings(&control);
    assert_eq!(control_warnings.len(), 1, "{control_warnings:?}");
    assert!(
        control_warnings[0].starts_with("Page 1: removed "),
        "{}",
        control_warnings[0]
    );
    assert!(
        non_blank_lines(photo) < 60 && non_blank_lines(&control.content) < 60,
        "{photo:?}"
    );
}

#[tokio::test]
async fn a_pruned_pdf_page_carries_a_warning_naming_the_page_and_the_line_count() {
    let pruned = document(PHOTO_PDF, "application/pdf", &config(OutputFormat::Plain)).await;
    let mut keep_config = config(OutputFormat::Plain);
    keep_config.ocr.as_mut().unwrap().quality_thresholds = Some(OcrQualityThresholds {
        prune_symbol_noise_lines: false,
        ..OcrQualityThresholds::default()
    });
    let kept = document(PHOTO_PDF, "application/pdf", &keep_config).await;
    // How many lines a photograph reads as depends on the engine build: 204 on macOS and 208-209
    // on Linux (Tesseract 5.5.5, same models). The warning must name exactly the lines that
    // pruning took out of the same read, whatever that number is.
    let removed = non_blank_lines(&kept.content) - non_blank_lines(&pruned.content);
    assert!(removed >= PDF_PRUNED_LINES_MIN, "{removed} lines pruned");
    let warnings = prune_warnings(&pruned);
    assert_eq!(
        warnings,
        [format!(
            "Page 1: removed {removed} symbol-noise line(s) from suspected OCR recognition noise; set prune_symbol_noise_lines to false to keep them."
        )]
    );
}

#[tokio::test]
async fn the_flag_off_keeps_every_line_of_the_photograph() {
    let mut config = config(OutputFormat::Plain);
    config.ocr.as_mut().unwrap().quality_thresholds = Some(OcrQualityThresholds {
        prune_symbol_noise_lines: false,
        ..OcrQualityThresholds::default()
    });
    let document = document(PHOTO_PDF, "application/pdf", &config).await;
    assert!(
        noise_bytes(&document.content) * 10 >= PDF_NOISE_BEFORE * 9,
        "{:?}",
        document.content
    );
    assert!(prune_warnings(&document).is_empty());
}

/// Symbol-noise pruning reads how the raster was preprocessed, on the PDF route and on the mixed
/// route, so a read taken from the OCR cache must report the same facts as the read that filled it.
#[tokio::test]
async fn pruned_pages_are_identical_with_the_caches_cold_warm_and_off() {
    const CASE: &str = "pruned_pages_are_identical_with_the_caches_cold_warm_and_off";
    if !helpers::is_private_cache_child(CASE) {
        helpers::run_with_private_cache(CASE);
        return;
    }
    let trace = helpers::OcrCacheTrace::install();
    // No extraction cache backend, so the second cached run reaches the warm OCR cache. ~keep
    let engine = xberg::engine::Engine::builder()
        .with_cache_backend(std::sync::Arc::new(xberg::engine::seams::NoopCache))
        .build();
    for (pdf, page) in [(PHOTO_PDF, 1), (MIXED_PDF, 2)] {
        let read = async |use_cache: bool| {
            let config = ExtractionConfig {
                use_cache,
                ..config(OutputFormat::Plain)
            };
            let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
            let mut batch = engine
                .extract(input, &config, &Default::default())
                .await
                .expect("extract");
            assert!(batch.errors.is_empty(), "{:?}", batch.errors);
            let document = batch.results.remove(0);
            let warnings = prune_warnings(&document);
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert!(
                warnings[0].starts_with(&format!("Page {page}: removed ")),
                "{}",
                warnings[0]
            );
            (document.content, warnings)
        };
        trace.assert_identical_cold_warm_and_off(read).await;
    }
}
