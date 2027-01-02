#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime"
))]

use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use xberg::types::{ExtractedDocument, ExtractionMethod};
use xberg::{ExtractInput, ExtractionConfig, OcrConfig, OcrMode, OutputFormat, PageConfig};

const LABELS: [&str; 10] = [
    "Harbour Street",
    "Mill Lane",
    "Chapel Road",
    "Station Avenue",
    "Orchard Close",
    "Bridge Terrace",
    "Castle Hill",
    "Market Square",
    "Garden Walk",
    "Forest Drive",
];

fn map_pdf(colour: Option<&str>) -> Vec<u8> {
    let mut body = String::from("0.6 G 0.6 w\n");
    for row in 0..6 {
        for mark in 0..40 {
            let (x, y) = (60 + mark * 8, 120 + row * 16);
            writeln!(
                body,
                "{x} {y} m {x} {} l {} {} l S {x} {} m {} {} l S",
                y + 7,
                x + 5,
                y + 7,
                y + 4,
                x + 4,
                y + 4
            )
            .unwrap();
        }
    }
    if let Some(colour) = colour {
        for (index, label) in LABELS.iter().enumerate() {
            let (x, y) = (70 + index % 2 * 240, 680 - index / 2 * 80);
            writeln!(
                body,
                "BT /F1 8 Tf {colour} rg 0.8660 0.5000 -0.5000 0.8660 {x} {y} Tm ({label}) Tj ET"
            )
            .unwrap();
        }
    }

    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".into(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>".into(),
        format!("<</Length {}>>stream\n{body}endstream", body.len()),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".into(),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj{object}endobj", index + 1).unwrap();
    }
    let xref = pdf.len();
    pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    write!(pdf, "trailer<</Size 6/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF").unwrap();
    pdf.into_bytes()
}

#[test]
fn the_synthetic_yellow_labels_paint_on_white() {
    use xberg_native_pdf::rendering::{RenderOptions, render_page};

    let render = |pdf| {
        let pdf = xberg_native_pdf::PdfDocument::from_bytes(pdf).unwrap();
        let image = render_page(&pdf, 0, &RenderOptions::with_dpi(100)).unwrap();
        image::load_from_memory(&image.data).unwrap().to_rgb8()
    };
    let drawn = render(map_pdf(None));
    let yellow = render(map_pdf(Some("1 1 0")));
    assert_eq!(drawn.dimensions(), yellow.dimensions());
    let yellow_ink = yellow
        .pixels()
        .zip(drawn.pixels())
        .filter(|(painted, backdrop)| {
            backdrop.0 == [255; 3] && painted[0] >= 240 && painted[1] >= 240 && painted[2] <= 128
        })
        .count();
    assert!(yellow_ink > 100, "yellow ink pixels on white: {yellow_ink}");
}

async fn extract(pdf: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let response = xberg::extract(input, config).await.unwrap();
    assert!(response.errors.is_empty(), "expected one successful PDF page");
    let [document]: [ExtractedDocument; 1] = response.results.try_into().expect("one PDF");
    document
}

fn assert_labels(document: &ExtractedDocument, case: &str, format: &OutputFormat) {
    let [page] = document.pages.as_slice() else {
        panic!("{case} {format:?}: expected the one source page");
    };
    for (surface, content) in [("document", document.content.as_str()), ("page", page.content.as_str())] {
        let text = content.split_whitespace().collect::<Vec<_>>().join(" ");
        let count = LABELS.iter().filter(|label| text.matches(**label).count() == 1).count();
        assert_eq!(
            count,
            LABELS.len(),
            "{case} {format:?} {surface}: all distinct map labels must survive; method={:?}, page_confidence_backend={:?}, failures={}",
            document.extraction_method,
            page.ocr_confidence.as_ref().map(|read| read.backend.as_str()),
            document.ocr_page_failures.len(),
        );
    }
}

#[tokio::test]
async fn automatic_stock_ocr_preserves_all_visible_rotated_map_labels() {
    let tessdata = tempfile::tempdir().expect("isolated tessdata directory");
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(
        hex::encode(Sha256::digest(english)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(tessdata.path().join("eng.traineddata"), english).expect("stage bundled English");
    let mut config = ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::Disabled,
        ocr: Some(OcrConfig {
            enabled: true,
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(tessdata.path().to_path_buf()),
            backend_options: Some(serde_json::json!({"use_cache": false})),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    let yellow = map_pdf(Some("1 1 0"));
    let black = map_pdf(Some("0 0 0"));
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        config.output_format = format.clone();
        config.ocr_mode = OcrMode::Disabled;
        let native = extract(&yellow, &config).await;
        assert_eq!(native.extraction_method, Some(ExtractionMethod::Native));
        assert_labels(&native, "yellow native control", &format);
        config.ocr_mode = OcrMode::Auto;
        assert_labels(&extract(&black, &config).await, "black Auto control", &format);
        assert_labels(&extract(&yellow, &config).await, "yellow Auto", &format);
    }
}
