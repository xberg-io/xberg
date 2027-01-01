use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};
use xberg::types::ExtractionMethod;
use xberg::{ExtractedDocument, OcrMode};

const AMOUNTS: usize = 276;
const ORACLE: &str = include_str!("../fixtures/ocr/detached_heading_frame_2497/cells.json");

fn is_amount(word: &str) -> bool {
    let bytes = word.as_bytes();
    bytes.len() == 6 && bytes[2] == b',' && bytes[..2].iter().chain(&bytes[3..]).all(u8::is_ascii_digit)
}

fn amount_counts(text: &str) -> BTreeMap<&str, usize> {
    let mut counts = BTreeMap::new();
    for word in text.split_whitespace().filter(|word| is_amount(word)) {
        *counts.entry(word).or_default() += 1;
    }
    counts
}

#[allow(clippy::print_stderr)]
fn qualifies(
    angle: u16,
    mode: &str,
    actual: &ExtractedDocument,
    grid: &[Vec<String>],
    expected_amounts: &BTreeSet<&str>,
) -> bool {
    let counts = amount_counts(&actual.content);
    let matched = expected_amounts
        .iter()
        .filter(|amount| counts.contains_key(**amount))
        .count();
    let repeated: usize = counts.values().map(|count| count.saturating_sub(1)).sum();
    let unexpected = counts
        .keys()
        .filter(|amount| !expected_amounts.contains(**amount))
        .count();
    let grid_matches =
        matches!(actual.tables.as_slice(), [table] if table.cells.as_slice() == grid && table.page_number == 1);
    let page_matches = matches!(
        (actual.pages.as_slice(), actual.tables.as_slice()),
        ([page], [table]) if matches!(page.tables.as_slice(), [page_table] if
            page_table.cells == table.cells && page_table.bounding_box == table.bounding_box)
    );
    let used_ocr = matches!(
        actual.extraction_method,
        Some(ExtractionMethod::Ocr | ExtractionMethod::Mixed)
    );
    eprintln!(
        "proof5986 angle={angle} mode={mode} method={:?} amounts_matched={matched}/{AMOUNTS} \
         amounts_missing={} amounts_repeated={repeated} amounts_unexpected={unexpected} tables={} \
         exact_grid={grid_matches} page_table_parity={page_matches} warnings={} body_sha={}",
        actual.extraction_method,
        AMOUNTS - matched,
        actual.tables.len(),
        actual.processing_warnings.len(),
        hex::encode(Sha256::digest(actual.content.as_bytes()))
    );
    used_ocr && matched == AMOUNTS && repeated == 0 && unexpected == 0 && grid_matches && page_matches
}

#[tokio::test]
async fn heading_table_keeps_all_276_amounts_on_sideways_scans_without_a_rotation_model() {
    assert_eq!(
        hex::encode(Sha256::digest(ORACLE.as_bytes())),
        "ce985518670991fe66b42096cce756e7b7bd4372522039f3b03d78ae30039367"
    );
    let grid: Vec<Vec<String>> = serde_json::from_str(ORACLE).expect("read the independent source grid");
    assert_eq!(grid.len(), 46);
    assert!(grid.iter().all(|row| row.len() == 8));
    let amounts: Vec<_> = grid
        .iter()
        .flatten()
        .map(String::as_str)
        .filter(|word| is_amount(word))
        .collect();
    assert_eq!(amounts.len(), AMOUNTS);
    let expected_amounts: BTreeSet<_> = amounts.into_iter().collect();
    assert_eq!(expected_amounts.len(), AMOUNTS);

    let models = tempfile::tempdir().expect("private pinned English model directory");
    let base = super::plain_config(models.path());
    let fixtures: [(u16, &[u8], &str); 2] = [
        (
            0,
            include_bytes!("../fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf"),
            "0007e630efa28f59639975016a8a2560729af47a696f137920557d8bed16344f",
        ),
        (
            90,
            include_bytes!("../fixtures/ocr/detached_heading_frame_2497/heading-table-90.pdf"),
            "1128fc7e3586699c33b14372e71265e2cec284311c493a7a85ac1c0ac30073a0",
        ),
    ];
    let mut passed = Vec::new();
    for (angle, bytes, sha) in fixtures {
        assert_eq!(hex::encode(Sha256::digest(bytes)), sha);
        for (mode, ocr_mode) in [
            ("auto", OcrMode::Auto),
            ("force", OcrMode::Force),
            ("scanned_pages", OcrMode::ScannedPages { min_confidence: 0.9 }),
        ] {
            let config = xberg::ExtractionConfig {
                ocr_mode,
                ..base.clone()
            };
            let actual = super::helpers::extract_bytes_document(bytes, "application/pdf", &config)
                .await
                .unwrap_or_else(|_| panic!("the pinned page must finish extraction: {angle} degrees, {mode}"));
            passed.push((angle, mode, qualifies(angle, mode, &actual, &grid, &expected_amounts)));
        }
    }
    assert_eq!(passed.len(), 6);
    assert!(
        passed.iter().all(|(_, _, qualifies)| *qualifies),
        "each reported mode must keep all source amounts and the exact table in both page orientations: {passed:?}"
    );
}

#[tokio::test]
async fn explicit_auto_rotate_false_keeps_the_sideways_scan_unrotated() {
    let oracle: Vec<Vec<String>> = serde_json::from_str(ORACLE).expect("read the independent source grid");
    let expected_amounts: BTreeSet<_> = oracle
        .iter()
        .flatten()
        .map(String::as_str)
        .filter(|word| is_amount(word))
        .collect();
    let models = tempfile::tempdir().expect("private pinned English model directory");
    let mut config = super::plain_config(models.path());
    config.ocr.as_mut().expect("OCR is enabled").auto_rotate = Some(false);
    let bytes = include_bytes!("../fixtures/ocr/detached_heading_frame_2497/heading-table-90.pdf");
    let actual = super::helpers::extract_bytes_document(bytes, "application/pdf", &config)
        .await
        .expect("the pinned page must finish extraction with auto rotation disabled");
    let matched = expected_amounts
        .iter()
        .filter(|amount| amount_counts(&actual.content).contains_key(**amount))
        .count();
    assert_eq!(matched, 237, "explicit false must preserve the baseline no-retry read");
    assert!(
        actual.tables.is_empty(),
        "explicit false must not retry the sideways raster"
    );
}
