//! An upright initial beside a curved run keeps its own line (#5949).
#![cfg(feature = "pdf")]

use xberg::types::ResultFormat;
use xberg::{ExtractInput, ExtractionConfig, OcrMode, OutputFormat, extract};
use xberg_native_pdf::PdfDocument;

fn pdf(content: &str, font: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Type /Font /Subtype /Type1 /BaseFont /{font} >>"),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

fn reviewer_arc() -> (String, f64) {
    let sentence = "north gate opens toward the market square";
    let radius = 150.0_f64;
    let step = 12.0 * 0.52;
    let mut theta = std::f64::consts::FRAC_PI_2 + sentence.len() as f64 * step / (2.0 * radius);
    let mut ops = String::new();
    let mut left = f64::INFINITY;
    for ch in sentence.chars() {
        if ch != ' ' {
            let (sin, cos) = (theta - std::f64::consts::FRAC_PI_2).sin_cos();
            let x = 306.0 + radius * theta.cos();
            let y = 80.0 + radius * theta.sin();
            left = left.min((x * 100.0).round() / 100.0);
            ops.push_str(&format!(
                "BT /F1 12 Tf {cos:.4} {sin:.4} {:.4} {cos:.4} {x:.2} {y:.2} Tm ({ch}) Tj ET\n",
                -sin,
            ));
        }
        theta -= step / radius;
    }
    (ops, left)
}

fn straight_text(x: f64, y: f64, size: u32, text: &str) -> String {
    format!("BT /F1 {size} Tf 1 0 0 1 {x:.2} {y:.2} Tm ({text}) Tj ET\n")
}

fn standalone_initial(text: &str) -> usize {
    text.lines().filter(|line| line.trim() == "A").count()
}

#[tokio::test]
async fn upright_initial_keeps_its_own_line_beside_rotated_glyphs() {
    let (arc, left) = reviewer_arc();
    let initial_x = left - 0.5 - 0.667 * 24.0;
    let initial = straight_text(initial_x, 211.62, 24, "A");
    let marked = format!("/Span << /MCID 0 >> BDC\n{arc}EMC\n");
    let drop_cap = format!(
        "{}{}",
        straight_text(130.0, 211.62, 24, "A"),
        straight_text(130.0 + 0.667 * 24.0, 211.62, 12, "rchive"),
    );
    for (case, stream) in [
        ("marked-arc", format!("{initial}{marked}")),
        ("no-arc", initial.clone()),
        ("drop-cap", drop_cap),
        ("arc", format!("{initial}{arc}")),
    ] {
        let bytes = pdf(&stream, "Helvetica");
        let native = PdfDocument::from_bytes(bytes.clone()).expect("synthetic PDF");
        let native_text = native.extract_text(0).expect("native text");
        if case == "drop-cap" {
            assert!(native_text.split_whitespace().any(|word| word == "Archive"));
        } else {
            assert_eq!(standalone_initial(&native_text), 1);
        }
        for (route, output_format, result_format) in [
            ("plain", OutputFormat::Plain, ResultFormat::Unified),
            ("markdown", OutputFormat::Markdown, ResultFormat::Unified),
            ("elements", OutputFormat::Plain, ResultFormat::ElementBased),
        ] {
            let config = ExtractionConfig {
                use_cache: false,
                ocr_mode: OcrMode::Disabled,
                enable_quality_processing: false,
                output_format,
                result_format,
                ..Default::default()
            };
            let batch = extract(
                ExtractInput::from_bytes(bytes.clone(), "application/pdf", None),
                &config,
            )
            .await
            .expect("extract synthetic page");
            assert!(batch.errors.is_empty());
            let [doc] = batch.results.as_slice() else {
                panic!("expected exactly one synthetic document");
            };
            assert_eq!(doc.content.matches('A').count(), 1, "{case} {route}");
            if case == "drop-cap" {
                assert_eq!(
                    doc.content.split_whitespace().filter(|word| *word == "Archive").count(),
                    1,
                    "{case} {route}"
                );
                assert_eq!(standalone_initial(&doc.content), 0, "{case} {route}");
            } else {
                assert_eq!(standalone_initial(&doc.content), 1, "{case} {route}");
            }
        }
    }
}
