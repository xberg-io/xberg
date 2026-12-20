//! `backend_options.deskew` levels the raster PaddleOCR and Sceptre read (#4259).
//!
//! The fixture is a camera photo skewed by about one degree. The baselines the engine reports
//! show which raster it read. Both tests need ONNX Runtime and downloaded models.

#![allow(clippy::print_stdout)] // ~keep: test binaries print by design
#![cfg(any(paddle_ocr, sceptre_ocr))]

use xberg::core::config::{ExtractInput, OcrConfig};
use xberg::types::{OcrBoundingGeometry, OcrElement, OcrElementConfig, OcrElementLevel};
use xberg::{ExtractionConfig, extract};

const SKEWED_PHOTO: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../test_documents/images/evalmatch_danfe_brazil_nfe_photo.jpg"
);

/// The line elements `backend` reports for the photo.
async fn read_lines(backend: &str, deskew: bool) -> Vec<OcrElement> {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: backend.to_string(),
            language: vec!["eng".to_string()],
            backend_options: Some(serde_json::json!({ "deskew": deskew })),
            element_config: Some(OcrElementConfig {
                include_elements: true,
                min_level: OcrElementLevel::Line,
                ..OcrElementConfig::default()
            }),
            ..OcrConfig::default()
        }),
        ..ExtractionConfig::default()
    };
    let result = extract(ExtractInput::from_uri(SKEWED_PHOTO), &config)
        .await
        .expect("extraction");
    result.results[0].ocr_elements.clone().expect("OCR elements")
}

/// Median slope, in degrees, of the top edges of the wide detected lines.
#[cfg(paddle_ocr)]
async fn median_baseline_slope(backend: &str, deskew: bool) -> f64 {
    let mut slopes: Vec<f64> = read_lines(backend, deskew)
        .await
        .iter()
        .filter_map(|element| match &element.geometry {
            OcrBoundingGeometry::Quadrilateral { points } => {
                let dx = f64::from(points[1].x) - f64::from(points[0].x);
                let dy = f64::from(points[1].y) - f64::from(points[0].y);
                (dx >= 150.0).then(|| dy.atan2(dx).to_degrees())
            }
            OcrBoundingGeometry::Rectangle { .. } => None,
        })
        .collect();
    assert!(slopes.len() >= 3, "too few wide lines: {}", slopes.len());
    slopes.sort_by(f64::total_cmp);
    let median = slopes[slopes.len() / 2];
    println!(
        "{backend} deskew={deskew}: median slope {median:.2} over {} lines",
        slopes.len()
    );
    median
}

#[cfg(paddle_ocr)]
#[tokio::test]
#[ignore = "requires ONNX Runtime and downloaded models"]
async fn paddle_ocr_reads_a_leveled_raster_only_when_asked() {
    let skewed = median_baseline_slope("paddle-ocr", false).await;
    let leveled = median_baseline_slope("paddle-ocr", true).await;

    assert!(skewed.abs() >= 0.6, "the fixture is no longer skewed: {skewed}");
    // Detector slopes differ by host and model build (-0.81 to 0.49 on one, near 0 on another),
    // so only the direction is asserted: leveling must move the median towards flat.
    assert!(
        leveled.abs() < skewed.abs(),
        "the raster was not leveled: {skewed} became {leveled}"
    );
}

/// Sceptre reports upright boxes below about six degrees, so slopes cannot show the leveling;
/// the lines it reads differ instead.
#[cfg(sceptre_ocr)]
#[tokio::test]
#[ignore = "requires ONNX Runtime and downloaded models"]
async fn sceptre_reads_a_leveled_raster_only_when_asked() {
    let lines = |elements: Vec<OcrElement>| -> Vec<(String, OcrBoundingGeometry)> {
        elements
            .into_iter()
            .map(|element| (element.text, element.geometry))
            .collect()
    };

    let skewed = lines(read_lines("sceptre", false).await);
    let leveled = lines(read_lines("sceptre", true).await);

    assert!(!skewed.is_empty());
    assert_ne!(skewed, leveled, "the option did not change the raster Sceptre read");
}
