//! Regression test for https://github.com/xberg-io/xberg/issues/4429
//!
//! The default-feature CLI routes scanned PDFs through the mixed OCR route, which must publish
//! `document.nodes[].bbox` in page points for Markdown, Djot and HTML output, matching Plain.

#![cfg(all(feature = "pdf-surface", feature = "ocr"))]
#![allow(clippy::print_stdout, clippy::print_stderr)] // ~keep: test binaries print by design; org logging policy exempts tests

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

const LETTER_WIDTH_PT: f64 = 612.0;
const LETTER_HEIGHT_PT: f64 = 792.0;

fn scanned_hello() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../xberg/tests/fixtures/ocr/scanned_hello.pdf")
}

fn extract(content_format: Option<&str>) -> Value {
    let fixture = scanned_hello();
    assert!(
        fixture.is_file(),
        "tracked scanned fixture is missing at {}",
        fixture.display()
    );
    let mut args = vec![
        "extract",
        fixture.to_str().expect("fixture path is UTF-8"),
        "--no-config-discovery",
        "--format",
        "json",
        "--ocr",
        "true",
        "--ocr-backend",
        "tesseract",
        "--ocr-language",
        "eng",
        "--no-cache",
        "true",
        "--include-structure",
        "true",
    ];
    if let Some(format) = content_format {
        args.extend(["--content-format", format]);
    }
    let output = Command::new(env!("CARGO_BIN_EXE_xberg"))
        .args(&args)
        .env_remove("XBERG_EMIT_STAGE_TIMING")
        .output()
        .unwrap_or_else(|error| panic!("failed to run `xberg {}`: {error}", args.join(" ")));
    assert!(
        output.status.success(),
        "xberg extract failed for {content_format:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout was not JSON ({error}); stdout={:?} stderr={:?}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn node_boxes(envelope: &Value) -> Vec<(f64, f64, f64, f64)> {
    let nodes = envelope["result"]["document"]["nodes"]
        .as_array()
        .expect("result.document.nodes must be an array");
    nodes
        .iter()
        .filter_map(|node| {
            let bbox = node.get("bbox")?;
            Some((
                bbox["x0"].as_f64()?,
                bbox["y0"].as_f64()?,
                bbox["x1"].as_f64()?,
                bbox["y1"].as_f64()?,
            ))
        })
        .collect()
}

fn union(boxes: &[(f64, f64, f64, f64)]) -> (f64, f64, f64, f64) {
    boxes.iter().fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |acc, b| {
        (acc.0.min(b.0), acc.1.min(b.1), acc.2.max(b.2), acc.3.max(b.3))
    })
}

fn assert_page_points(label: &str, boxes: &[(f64, f64, f64, f64)]) {
    assert!(!boxes.is_empty(), "{label}: the OCR read must carry node boxes");
    for &(x0, y0, x1, y1) in boxes {
        assert!(
            x0 >= 0.0 && x0 < x1 && x1 <= LETTER_WIDTH_PT,
            "{label}: ({x0}, {y0})-({x1}, {y1}) must lie inside the {LETTER_WIDTH_PT}pt-wide page"
        );
        assert!(
            y0 >= 0.0 && y0 < y1 && y1 <= LETTER_HEIGHT_PT,
            "{label}: ({x0}, {y0})-({x1}, {y1}) must lie inside the {LETTER_HEIGHT_PT}pt-high page"
        );
        // The fixture's text is in the top half, which a bottom-left origin puts above the middle.
        assert!(
            y0 > LETTER_HEIGHT_PT / 2.0,
            "{label}: ({x0}, {y0})-({x1}, {y1}) is upside down"
        );
    }
}

#[test]
fn cli_scanned_page_node_boxes_are_in_page_points_for_every_structured_format() {
    let plain = extract(Some("plain"));
    let plain_boxes = node_boxes(&plain);
    assert_page_points("plain", &plain_boxes);
    let plain_union = union(&plain_boxes);

    for format in [None, Some("markdown"), Some("djot"), Some("html")] {
        let label = format.unwrap_or("default (markdown)");
        let envelope = extract(format);
        let boxes = node_boxes(&envelope);
        assert_page_points(label, &boxes);
        let structured_union = union(&boxes);
        for (name, expected, actual) in [
            ("x0", plain_union.0, structured_union.0),
            ("y0", plain_union.1, structured_union.1),
            ("x1", plain_union.2, structured_union.2),
            ("y1", plain_union.3, structured_union.3),
        ] {
            assert!(
                (expected - actual).abs() <= 1.0,
                "{label}: {name} union {structured_union:?} must match plain {plain_union:?}"
            );
        }
    }
}
