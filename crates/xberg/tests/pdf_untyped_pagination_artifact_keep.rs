#![cfg(feature = "pdf")]

//! A footer tagged `/Artifact << /Type /Pagination >>` with no subtype follows the header and footer
//! settings of the content filter, like a footer tagged with `/Subtype /Footer`. The pages are built
//! from scratch: one body line and one tagged footer. A footer tagged as layout stays dropped.

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ContentFilterConfig, ExtractionConfig, OutputFormat};

const BODY: &str = "Orchard keepers record every harvest before the frost arrives";
const FOOTER: &str = "Lantern society yearbook";

const UNTYPED: &str = "/Type /Pagination";
const TYPED_FOOTER: &str = "/Type /Pagination /Subtype /Footer";
const LAYOUT: &str = "/Type /Layout";

fn page(tag: &str, pad_bytes: usize) -> Vec<u8> {
    let mut content = String::new();
    while content.len() < pad_bytes {
        content.push_str("q Q\n");
    }
    content.push_str(&format!(
        "BT /F1 11 Tf 72 700 Td ({BODY}) Tj ET\n/Artifact << {tag} >> BDC\nBT /F1 9 Tf 72 28 Td ({FOOTER}) Tj ET\nEMC\n"
    ));
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = pdf.len();
    pdf.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    pdf.into_bytes()
}

fn extract(pdf: &[u8], include_headers: bool, include_footers: bool) -> String {
    let config = ExtractionConfig {
        disable_ocr: true,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        content_filter: Some(ContentFilterConfig {
            include_headers,
            include_footers,
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .unwrap()
        .content
}

fn assert_footer(tag: &str, pad_bytes: usize, include_headers: bool, include_footers: bool, kept: bool) {
    let content = extract(&page(tag, pad_bytes), include_headers, include_footers);
    assert!(content.contains(BODY), "body lost for {tag}: {content}");
    assert_eq!(
        content.contains(FOOTER),
        kept,
        "footer kept={kept} expected for {tag} with headers={include_headers} footers={include_footers}: {content}"
    );
}

#[test]
fn untyped_pagination_footer_is_dropped_with_both_settings_off() {
    assert_footer(UNTYPED, 0, false, false, false);
}

#[test]
fn untyped_pagination_footer_is_kept_with_either_setting_on() {
    for (headers, footers) in [(true, false), (false, true), (true, true)] {
        assert_footer(UNTYPED, 0, headers, footers, true);
    }
}

#[test]
fn untyped_pagination_footer_is_kept_on_a_page_above_256_kib() {
    assert!(page(UNTYPED, 300 * 1024).len() > 256 * 1024);
    assert_footer(UNTYPED, 300 * 1024, true, true, true);
    assert_footer(UNTYPED, 300 * 1024, false, false, false);
}

#[test]
fn footer_subtype_control_follows_only_the_footer_setting() {
    assert_footer(TYPED_FOOTER, 0, false, false, false);
    assert_footer(TYPED_FOOTER, 0, true, false, false);
    assert_footer(TYPED_FOOTER, 0, false, true, true);
    assert_footer(TYPED_FOOTER, 0, true, true, true);
}

#[test]
fn layout_artifact_is_dropped_even_with_both_settings_on() {
    assert_footer(LAYOUT, 0, true, true, false);
}
