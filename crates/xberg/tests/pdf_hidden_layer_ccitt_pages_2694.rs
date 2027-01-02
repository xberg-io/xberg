//! A multi-page scan with a junk invisible layer on every page (#2694). Each page is a 300 dpi
//! CCITT Group 4 picture costing about 30 million preview work units. `max_iterations` of 2.5
//! million buys 40 million per page, so a budget shared by the whole document recovered only the
//! first page and left the junk layer on the rest.
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "ocr-tesseract-bundled-eng"
))]
use sha2::{Digest, Sha256};
use xberg::{ExtractInput, ExtractionConfig, OcrConfig};

const PER_PAGE_ENOUGH: usize = 2_500_000;
const PER_PAGE_TOO_SMALL: usize = 1_000_000;
const SCAN_SHA256: &str = "1a50bafc441829efcfdde16a7deaa965f9eeccd526d77768344ae1ce89ebd6b2";
const SCAN: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_ccitt_2694/four-page-junk-layer.pdf");
const SEVEN_SCAN_SHA256: &str = "de8e63934387c8e66d72d487ddc919f25d7164bc866ba86c96e87a259ad2cdab";
const SEVEN_SCAN: &[u8] = include_bytes!("fixtures/ocr/hidden_layer_ccitt_2694/seven-page-junk-layer.pdf");
const SEVEN_PAGE_WORDS: [&str; 7] = [
    "lighthouse",
    "Volunteers",
    "Fishing",
    "evening",
    "Carpenters",
    "Children",
    "Orchard",
];
/// A page costs about 27 million units; this buys 30 million per page (16 units per iteration), so
/// the document ceiling of six per-page budgets covers six pages and leaves less than a seventh.
const PER_PAGE_ONE_SCAN_AND_A_BIT: usize = 1_875_000;
const PAGE_WORDS: [&str; 4] = ["lighthouse", "Volunteers", "Fishing", "evening"];
const JUNK: &str = "47110";

fn scan() -> Vec<u8> {
    assert_eq!(
        hex::encode(Sha256::digest(SCAN)),
        SCAN_SHA256,
        "regenerate with the fixture README"
    );
    SCAN.to_vec()
}

async fn read(security_limits: Option<xberg::extractors::security::SecurityLimits>) -> xberg::ExtractedDocument {
    read_bytes(scan(), security_limits).await
}

async fn read_bytes(
    bytes: Vec<u8>,
    security_limits: Option<xberg::extractors::security::SecurityLimits>,
) -> xberg::ExtractedDocument {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        security_limits,
        ..Default::default()
    };
    read_with(bytes, &config).await
}

async fn read_with(bytes: Vec<u8>, config: &ExtractionConfig) -> xberg::ExtractedDocument {
    let output = xberg::extract(ExtractInput::from_bytes(bytes, "application/pdf", None), config)
        .await
        .expect("extract the scan");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    output.results.into_iter().next().expect("one document")
}

#[tokio::test]
async fn every_page_of_a_multi_page_ccitt_scan_replaces_its_junk_layer() {
    let native = xberg::extract(
        ExtractInput::from_bytes(scan(), "application/pdf", None),
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            use_cache: false,
            ..Default::default()
        },
    )
    .await
    .expect("extract native layer")
    .results
    .remove(0);
    assert_eq!(
        native.content.matches(JUNK).count(),
        12,
        "three junk rows on each of four pages"
    );

    let document = read(Some(xberg::extractors::security::SecurityLimits {
        max_iterations: PER_PAGE_ENOUGH,
        ..Default::default()
    }))
    .await;
    assert!(document.metadata.ocr_used);
    for word in PAGE_WORDS {
        assert!(
            document.content.contains(word),
            "{word} missing from {:?}",
            document.content
        );
    }
    assert!(!document.content.contains(JUNK), "{:?}", document.content);
}

#[tokio::test]
async fn a_per_page_budget_below_one_scan_keeps_every_junk_layer() {
    let document = read(Some(xberg::extractors::security::SecurityLimits {
        max_iterations: PER_PAGE_TOO_SMALL,
        ..Default::default()
    }))
    .await;
    assert_eq!(document.content.matches(JUNK).count(), 12, "{:?}", document.content);
    for word in PAGE_WORDS {
        assert!(!document.content.contains(word), "{word}");
    }
}

#[tokio::test]
async fn the_document_ceiling_is_six_per_page_budgets() {
    assert_eq!(
        hex::encode(Sha256::digest(SEVEN_SCAN)),
        SEVEN_SCAN_SHA256,
        "regenerate with the fixture README"
    );
    let document = read_bytes(
        SEVEN_SCAN.to_vec(),
        Some(xberg::extractors::security::SecurityLimits {
            max_iterations: PER_PAGE_ONE_SCAN_AND_A_BIT,
            ..Default::default()
        }),
    )
    .await;
    for word in &SEVEN_PAGE_WORDS[..6] {
        assert!(
            document.content.contains(word),
            "{word} missing, the first six pages must be read: {:?}",
            document.content
        );
    }
    assert!(
        !document.content.contains(SEVEN_PAGE_WORDS[6]),
        "the seventh page is read: the ceiling is more than six per-page budgets"
    );
    assert_eq!(
        document.content.matches(JUNK).count(),
        3,
        "the seventh page keeps its junk layer: {:?}",
        document.content
    );
}

/// The first page keeps one of its three junk rows, so the check for unread text sends it to OCR. The probe skips a
/// page that OCR reads anyway, so the ceiling of six pages covers the other six. (#4790)
#[tokio::test]
async fn a_page_with_a_short_junk_layer_is_read_without_a_share_of_the_ceiling() {
    const ROW: &[u8] = b"(47110 20960 33850 18420 90210 55730 61240 70380)";
    let mut scan = SEVEN_SCAN.to_vec();
    let rows: Vec<usize> = (0..scan.len())
        .filter(|&at| scan[at..].starts_with(ROW))
        .take(3)
        .collect();
    assert_eq!(rows.len(), 3, "regenerate with the fixture README");
    for &row in &rows[1..] {
        scan[row + 1..row + ROW.len() - 1].fill(b' ');
    }
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        security_limits: Some(xberg::extractors::security::SecurityLimits {
            max_iterations: PER_PAGE_ONE_SCAN_AND_A_BIT,
            ..Default::default()
        }),
        // The first page is read after the other six are probed. A debug build uses more than half of the default
        // time limit by then, and the page would keep its layer for that reason. ~keep
        extraction_timeout_secs: 0,
        ..Default::default()
    };
    let document = read_with(scan, &config).await;
    for word in SEVEN_PAGE_WORDS {
        assert!(
            document.content.contains(word),
            "{word} missing from {:?}",
            document.content
        );
    }
}
