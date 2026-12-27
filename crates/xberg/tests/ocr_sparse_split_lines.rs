#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

//! Letter-spaced monospace scans that sparse segmentation (PSM 11) cut into one block per word
//! group: every printed line came back split into separate paragraphs, labels after their values,
//! pieces promoted to headings and amounts misread (`99.75` as `99` and `J75`).

mod helpers;

use xberg::{ExtractInput, ExtractionConfig, OcrConfig, OutputFormat, extract};

const LEASE: &str = "pdf/evalmatch/scanned_lease_agreement.pdf";
const LEASE_LINES: [&str; 8] = [
    "Landlord: Brazos Industrial Partners LP, Austin TX",
    "Tenant: Lone Star Cold Chain Logistics LLC",
    "Premises: Building C, Suite 400 (18,500 Rentable Sq Ft)",
    "Lease Term: 60 Months commencing January 1, 2027",
    "SECTION 3. BASE RENT SCHEDULE",
    "Year 1 Monthly Base Rent: $14,250.00 due on the",
    "Annual Escalation: 3.25 percent fixed on each anniversary.",
    "Security Deposit Held: $28,500.00 (2 months base rent).",
];

const MEMO: &str = "images/evalmatch_scanned_site_memo.png";
const MEMO_LINES: [&str; 5] = [
    "Project: Hutto Substation Pad Grading | Date: 2026-12-08",
    "Inspector: R. Alvarez, PE | Permit:",
    "Subgrade compaction tests passed 98 percent Standard Proctor.",
    "Storm drain bedding trench verified at 48 inches depth.",
    "Concrete pour cleared for Thursday morning batch delivery.",
];

const RECEIPT: &str = "images/evalmatch_northstar_scanned_receipt.png";
const RECEIPT_LINES: [&str; 6] = [
    "3/4 in Galvanized Anchor Bolts (Box) 7 14.25 99.75",
    "Epoxy Structural Adhesive Tube 4 18.50 74.00",
    "Laser Grade Rod Calibration Fee 3 8.41 25.24",
    "SUBTOTAL: 198.99",
    "GRAND TOTAL DUE (USD): 215.41",
    "Remit Net 30 to Northstar Industrial Supply LLC, Austin TX",
];

/// Drops Markdown escapes and table pipes, and collapses runs of whitespace.
fn normalize(text: &str) -> String {
    text.replace('\\', "")
        .replace('|', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

async fn markdown(relative: &str, mime_type: &str) -> Option<String> {
    if helpers::skip_if_missing(relative) {
        return None;
    }
    let bytes = std::fs::read(helpers::get_test_file_path(relative)).expect("read the corpus scan");
    let tessdata = tempfile::tempdir().expect("private tessdata");
    let model = xberg_tesseract::bundled_eng_traineddata().expect("bundled English model");
    std::fs::write(tessdata.path().join("eng.traineddata"), model).expect("write the English model");
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            tessdata_path: Some(tessdata.path().to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut output = extract(ExtractInput::from_bytes(bytes, mime_type, None), &config)
        .await
        .expect("extract the scan");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    assert_eq!(output.results.len(), 1);
    let document = output.results.remove(0);
    assert!(document.metadata.ocr_used);
    assert_eq!(
        document.metadata.additional["psm"], "4",
        "the split sparse read must be replaced by the single-column read"
    );
    Some(document.content)
}

/// Each expected line sits whole on one output line, in order, and no heading is a piece of one.
fn assert_lines_intact(markdown: &str, expected: &[&str]) {
    let text = markdown.lines().map(normalize).collect::<Vec<_>>().join("\n");
    let mut from = 0;
    for line in expected {
        let line = normalize(line);
        let at = text[from..]
            .find(&line)
            .unwrap_or_else(|| panic!("{line:?} is not whole on one line after byte {from}:\n{markdown}"));
        from += at + line.len();
    }
    for heading in markdown.lines().filter(|line| line.trim_start().starts_with('#')) {
        let heading = normalize(heading.trim_start().trim_start_matches('#'));
        assert!(
            !expected
                .iter()
                .map(|line| normalize(line))
                .any(|line| line != heading && line.contains(&heading)),
            "heading {heading:?} is a piece of a line:\n{markdown}"
        );
    }
}

#[tokio::test]
async fn scanned_lease_keeps_each_line_whole_and_in_order() {
    if let Some(markdown) = markdown(LEASE, "application/pdf").await {
        assert_lines_intact(&markdown, &LEASE_LINES);
    }
}

#[tokio::test]
async fn scanned_memo_keeps_each_line_whole_and_in_order() {
    if let Some(markdown) = markdown(MEMO, "image/png").await {
        assert_lines_intact(&markdown, &MEMO_LINES);
    }
}

#[tokio::test]
async fn scanned_receipt_keeps_each_row_whole_with_its_amounts() {
    if let Some(markdown) = markdown(RECEIPT, "image/png").await {
        assert_lines_intact(&markdown, &RECEIPT_LINES);
    }
}
