#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use std::path::PathBuf;

use sha2::{Digest, Sha256};
use xberg::core::config::{
    ExtractionConfig, OcrConfig, OcrMode, OcrQualityThresholds, OutputFormat, ocr::DEFAULT_SCANNED_MIN_CONFIDENCE,
};
use xberg::types::{ExtractedDocument, ExtractionMethod};

const FIXTURE: &str = "pdf/regression_pages/nasa-naca-report-1135-p25.pdf";
const PDF_SHA: &str = "1696465613177c9059fea2edd8a109c753c649fdfb80cf33712d9d890f0a3ed0";
const ENGLISH_SHA: &str = "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2";
const WITNESSES: [&str; 2] = ["7149", "7982"];

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn extract(pdf: &[u8], config: &ExtractionConfig, mode: OcrMode) -> ExtractedDocument {
    helpers::extract_bytes_document_blocking(
        pdf,
        "application/pdf",
        &ExtractionConfig {
            ocr_mode: mode,
            ..config.clone()
        },
    )
    .unwrap_or_else(|_| panic!("the pinned page must finish extraction"))
}

struct Receipt<'a> {
    numeric: Vec<&'a str>,
    anchors: [usize; 2],
}

impl<'a> Receipt<'a> {
    fn new(doc: &'a ExtractedDocument) -> Self {
        let numeric: Vec<_> = doc
            .content
            .split_whitespace()
            .map(|word| word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '-' | '+')))
            .filter(|word| word.bytes().any(|byte| byte.is_ascii_digit()))
            .collect();
        let anchors = WITNESSES.map(|anchor| numeric.iter().filter(|&&word| word == anchor).count());
        Self { numeric, anchors }
    }

    #[allow(clippy::print_stderr)]
    fn report(&self, format: &str, mode: &str, doc: &ExtractedDocument) {
        let fragmentation_warnings = doc
            .processing_warnings
            .iter()
            .filter(|warning| warning.message.contains("words are 1-2 characters"))
            .count();
        eprintln!(
            "proof5991 format={format} mode={mode} method={:?} words={} numbers={} anchors={:?} \
             fragmentation_warnings={fragmentation_warnings} tables={} rows={} text_sha={} number_order_sha={}",
            doc.extraction_method,
            doc.content.split_whitespace().count(),
            self.numeric.len(),
            self.anchors,
            doc.tables.len(),
            doc.tables.iter().map(|table| table.cells.len()).sum::<usize>(),
            sha256(doc.content.as_bytes()),
            sha256(self.numeric.join("\0").as_bytes()),
        );
    }
}

#[allow(clippy::print_stderr)]
fn same_numeric_read(format: &str, pdf: &[u8], config: &ExtractionConfig) -> (bool, bool, bool) {
    let scanned_mode = OcrMode::ScannedPages {
        min_confidence: DEFAULT_SCANNED_MIN_CONFIDENCE,
    };
    let mut without_fragmentation = config.clone();
    without_fragmentation
        .ocr
        .as_mut()
        .expect("pinned Tesseract")
        .quality_thresholds = Some(OcrQualityThresholds {
        max_ocr_output_fragmented_word_ratio: 1.0,
        ..Default::default()
    });

    let native = extract(pdf, config, OcrMode::Disabled);
    let force = extract(pdf, config, OcrMode::Force);
    let scanned = extract(pdf, config, scanned_mode.clone());
    let relaxed = extract(pdf, &without_fragmentation, scanned_mode);
    let native_read = Receipt::new(&native);
    let force_read = Receipt::new(&force);
    let scanned_read = Receipt::new(&scanned);
    let relaxed_read = Receipt::new(&relaxed);
    native_read.report(format, "native", &native);
    force_read.report(format, "force", &force);
    scanned_read.report(format, "scanned", &scanned);
    relaxed_read.report(format, "scanned_fragmentation_threshold_one", &relaxed);

    let native_prefix = scanned_read
        .numeric
        .iter()
        .zip(&native_read.numeric)
        .take_while(|(a, b)| a == b)
        .count();
    let force_suffix = scanned_read
        .numeric
        .iter()
        .rev()
        .zip(force_read.numeric.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let has_ocr = |doc: &ExtractedDocument| {
        matches!(
            doc.extraction_method,
            Some(ExtractionMethod::Ocr | ExtractionMethod::Mixed)
        )
    };
    let routes = native.extraction_method == Some(ExtractionMethod::Native)
        && !native_read.numeric.is_empty()
        && has_ocr(&force)
        && has_ocr(&scanned)
        && has_ocr(&relaxed)
        && force_read.anchors.iter().all(|count| *count > 0);
    let same_anchors = scanned_read.anchors == force_read.anchors;
    let same_order = scanned_read.numeric == force_read.numeric;
    eprintln!(
        "proof5991 format={format} routes={routes} same_anchors={same_anchors} same_number_order={same_order} \
         native_number_prefix={native_prefix} forced_number_suffix={force_suffix} same_full_text={} \
         relaxed_same_anchors={} relaxed_same_number_order={}",
        scanned.content == force.content,
        relaxed_read.anchors == force_read.anchors,
        relaxed_read.numeric == force_read.numeric,
    );
    (routes, same_anchors, same_order)
}

#[test]
#[ignore = "requires the pinned public NASA report page and stock English Tesseract model"]
fn scanned_pages_should_emit_one_ordered_numeric_read_on_the_pinned_nasa_page() {
    let path =
        std::env::var_os("XBERG_PROOF_5991_PDF").map_or_else(|| helpers::get_test_file_path(FIXTURE), PathBuf::from);
    let pdf = std::fs::read(path).expect("the pinned NASA PDF must be present");
    assert_eq!(sha256(&pdf), PDF_SHA);
    let tessdata =
        PathBuf::from(std::env::var_os("XBERG_PROOF_TESSDATA").expect("supply the pinned tessdata directory"));
    let english = std::fs::read(tessdata.join("eng.traineddata")).expect("the pinned English model must be present");
    assert_eq!(sha256(&english), ENGLISH_SHA);

    let outcomes =
        [("plain", OutputFormat::Plain), ("markdown", OutputFormat::Markdown)].map(|(format, output_format)| {
            let config = ExtractionConfig {
                use_cache: false,
                output_format,
                ocr: Some(OcrConfig {
                    backend: "tesseract".into(),
                    language: vec!["eng".into()],
                    tessdata_path: Some(tessdata.clone()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            same_numeric_read(format, &pdf, &config)
        });
    assert_eq!(
        outcomes,
        [(true, true, true); 2],
        "expected two real OCR routes with forced-read numeric counts and order"
    );
}
