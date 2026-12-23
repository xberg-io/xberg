#![cfg(feature = "pdf")]

//! GH#4811: a repeated title that straddles the lower edge of the top margin is still a
//! removable margin line by default, but `include_headers` keeps every copy. The bottom margin
//! follows the same rule for `include_footers`.

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ContentFilterConfig, ExtractionConfig, OutputFormat};

const TITLE: &str = "Northwind Harbour Limited";
const TOPICS: [&str; 5] = ["glass", "paper", "timber", "copper", "cotton"];

fn title_pdf(title_y: i32, footer_y: Option<i32>) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut kids = Vec::new();
    for (page, topic) in TOPICS.iter().enumerate() {
        let page = page + 1;
        let mut text = format!("BT /F1 18 Tf 60 {title_y} Td ({TITLE}) Tj ET\n");
        if let Some(footer_y) = footer_y {
            text.push_str(&format!(
                "BT /F1 10 Tf 60 {footer_y} Td (Internal circulation only) Tj ET\n"
            ));
        }
        for week in 1..=20 {
            let row = format!(
                "In week {week} the depot sorted {} tonnes of {topic} and sent the rest to the yard.",
                week * 7 + page
            );
            text.push_str(&format!("BT /F1 10 Tf 60 {} Td ({row}) Tj ET\n", 680 - (week - 1) * 16));
        }
        objects.push(format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()));
        let content_number = objects.len();
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents {content_number} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>"
        ));
        kids.push(format!("{} 0 R", objects.len()));
    }
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), kids.len());
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

fn extract(pdf: &[u8], include_headers: bool, include_footers: bool) -> String {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Plain,
        content_filter: Some(ContentFilterConfig {
            include_headers,
            include_footers,
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .expect("synthetic PDF extraction")
        .content
}

#[test]
fn repeated_title_across_the_top_margin_edge_follows_include_headers() {
    // A4 MediaBox height 842; top margin ends at 84.2pt from the top. A baseline 86pt from
    // the top puts the 18pt title across that lower edge.
    let pdf = title_pdf(842 - 86, None);

    let default_content = extract(&pdf, false, false);
    assert_eq!(
        default_content.matches(TITLE).count(),
        1,
        "the default keeps the first copy and removes the repeated ones"
    );

    let kept_content = extract(&pdf, true, false);
    assert_eq!(
        kept_content.matches(TITLE).count(),
        TOPICS.len(),
        "include_headers keeps every copy of the title"
    );
}

#[test]
fn repeated_footer_across_the_bottom_margin_edge_follows_include_footers() {
    // Bottom margin ends at 84.2pt from the bottom; baseline 80pt with a 10pt face straddles it.
    let pdf = title_pdf(842 - 40, Some(80));

    let default_content = extract(&pdf, false, false);
    assert_eq!(
        default_content.matches("Internal circulation only").count(),
        1,
        "the default keeps the first footer copy"
    );

    let kept_content = extract(&pdf, false, true);
    assert_eq!(
        kept_content.matches("Internal circulation only").count(),
        TOPICS.len(),
        "include_footers keeps every footer copy"
    );
}
