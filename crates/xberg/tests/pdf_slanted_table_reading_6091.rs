#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

use sha2::{Digest, Sha256};
use xberg::types::ExtractionMethod;
use xberg::{ExtractInput, ExtractionConfig, OcrMode, OutputFormat};

const SOURCE_SHA256: &str = "b435283ac8dc917c237bd1030668ca0b68416d3a4234257afa9399607ab064d9";
const ROWS: [(&str, [&str; 4]); 3] = [
    ("Front Current", ["0.8", "1.58", "2.13", "2.38"]),
    ("Center Current", ["1.0", "1.58", "3.37", "4.42"]),
    ("Rear Current", ["0.5", "1.02", "1.58", "2.12"]),
];

async fn furnace_settings() -> String {
    let path = std::env::var_os("XBERG_6091_NIST_PDF").expect("set XBERG_6091_NIST_PDF to the pinned NIST report");
    let bytes = std::fs::read(path).expect("read the pinned NIST report");
    assert_eq!(hex::encode(Sha256::digest(&bytes)), SOURCE_SHA256);
    let response = xberg::extract(
        ExtractInput::from_bytes(bytes, "application/pdf", None),
        &ExtractionConfig {
            ocr_mode: OcrMode::Disabled,
            output_format: OutputFormat::Plain,
            pages: Some(Default::default()),
            use_cache: false,
            ..Default::default()
        },
    )
    .await
    .expect("extract the report as native Plain text");
    assert!(response.errors.is_empty());
    let [document] = response.results.as_slice() else {
        panic!("expected exactly one extracted report");
    };
    assert_eq!(document.extraction_method, Some(ExtractionMethod::Native));
    assert!(
        document.pages.is_empty(),
        "only document byte boundaries were requested"
    );
    let pages = document.metadata.pages.as_ref().expect("native Plain page metadata");
    assert_eq!(pages.total_count, 22);
    let page = pages
        .boundaries
        .iter()
        .find(|boundary| boundary.page_number == 15)
        .expect("page 15 has a native Plain boundary");
    let text = document
        .content
        .get(page.byte_start..page.byte_end)
        .expect("valid page 15 byte range");
    let (_, settings) = text
        .split_once("TABLE 1. FURNACE SETTINGS")
        .expect("furnace settings on page 15");
    settings.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn current_cells(settings: &str) -> (&str, &str) {
    let (first, _) = settings.split_once("BLACKBODY 0").expect("second furnace setting");
    first
        .split_once("Variac Setting")
        .expect("end of the first current-cell block")
}

fn decimal_tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split_whitespace()
        .filter(|token| {
            token.starts_with(|ch: char| ch.is_ascii_digit())
                && token.ends_with(|ch: char| ch.is_ascii_digit())
                && token.chars().all(|ch| ch.is_ascii_digit() || matches!(ch, '.' | ','))
        })
        .map(|token| token.replace(',', "."))
}

#[tokio::test]
#[ignore = "requires the SHA-pinned public NIST report via XBERG_6091_NIST_PDF"]
async fn slanted_furnace_cells_keep_distinct_number_tokens() {
    let settings = furnace_settings().await;
    let (current, temperatures) = current_cells(&settings);
    let (_, current_values) = current.split_once("Current").expect("first current heading");
    let mut actual: Vec<_> = decimal_tokens(current_values).collect();
    let mut expected = ROWS
        .into_iter()
        .flat_map(|(_, values)| values.map(str::to_owned))
        .collect::<Vec<_>>();
    actual.sort_unstable();
    expected.sort_unstable();

    let temperature_values: Vec<_> = decimal_tokens(temperatures).collect();
    let separate_temperatures =
        ["496.5", "502.1", "503.7"].map(|value| temperature_values.iter().any(|token| token == value));
    assert_eq!(
        (actual, separate_temperatures),
        (expected, [true; 3]),
        "current values and the selected temperature values must be independently readable"
    );
}

#[tokio::test]
#[ignore = "requires the SHA-pinned public NIST report via XBERG_6091_NIST_PDF"]
async fn slanted_furnace_rows_keep_their_header_order_and_values() {
    let settings = furnace_settings().await;
    let (current, _) = current_cells(&settings);
    let [Some(front), Some(center), Some(rear)] = ROWS.map(|(header, _)| current.find(header)) else {
        panic!("Front Current, Center Current and Rear Current must be complete headers");
    };
    assert!(
        front < center && center < rear,
        "the current rows read front, center, then rear"
    );

    for ((header, expected), (start, end)) in
        ROWS.into_iter()
            .zip([(front, center), (center, rear), (rear, current.len())])
    {
        let values = &current[start + header.len()..end];
        let compact = values.split_whitespace().collect::<String>().replace(',', ".");
        assert_eq!(
            compact,
            expected.concat(),
            "{header} owns its source values in column order"
        );
    }
}
