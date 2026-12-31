#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "layout-detection",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use sha2::{Digest, Sha256};
use xberg::core::config::layout::LayoutDetectionConfig;
use xberg::{ExtractionConfig, OcrConfig, OcrMode, OutputFormat};

#[test]
fn forced_ocr_markdown_preserves_five_display_equations_from_layout() {
    let path = helpers::get_test_file_path("pdf/regression_pages/gutenberg-38769-p74.pdf");
    let bytes = std::fs::read(path).expect("pinned public Hardy page 74 must be provisioned");
    assert_eq!(
        hex::encode(Sha256::digest(&bytes)),
        "8843c419ae6e36aa019af4b6a1155bf798fd589463df572b188f88bc402f6b77"
    );

    let config = ExtractionConfig {
        ocr_mode: OcrMode::Force,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        layout: Some(LayoutDetectionConfig::default()),
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &config)
        .expect("forced Tesseract OCR with layout detection must succeed");
    let prose = result.content.contains("Each of these equations may be expressed");
    let (mut blocks, mut empty_blocks, mut headings, mut math_headings, mut unwrapped_math_lines) = (0, 0, 0, 0, 0);
    let mut in_math = false;
    let mut has_body = false;
    for line in result.content.lines().map(str::trim) {
        if line == "$$" {
            if in_math {
                blocks += 1;
                empty_blocks += usize::from(!has_body);
            }
            in_math = !in_math;
            has_body = false;
        } else if in_math {
            has_body |= !line.is_empty();
        } else {
            let atx_heading = line
                .split_once(' ')
                .is_some_and(|(prefix, _)| (1..=6).contains(&prefix.len()) && prefix.bytes().all(|byte| byte == b'#'));
            let has_math_marker = line.chars().any(|c| matches!(c, '=' | '≡' | '∑' | '∫' | '∏' | '√'))
                || ["\\equiv", "\\frac", "\\sum", "\\int", "\\prod"]
                    .into_iter()
                    .any(|marker| line.contains(marker));
            headings += usize::from(atx_heading);
            math_headings += usize::from(atx_heading && has_math_marker);
            unwrapped_math_lines += usize::from(!atx_heading && has_math_marker);
        }
    }
    let method = result.extraction_method.map_or("unknown", |method| method.as_str());
    println!(
        "display_math_receipt blocks={blocks} empty_blocks={empty_blocks} unclosed={} headings={headings} math_like_headings={math_headings} unwrapped_math_like_lines={unwrapped_math_lines} prose_present={} method={method}",
        usize::from(in_math),
        usize::from(prose),
    );
    assert!(prose);
    assert_eq!(empty_blocks, 0, "a display math block must contain recognized text");
    assert!(!in_math, "unclosed display math block");
    assert_eq!(
        blocks, 5,
        "the five detected display formulas must be Markdown math blocks"
    );
}
