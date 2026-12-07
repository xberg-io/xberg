#![cfg(feature = "pdf")]

//! A line tagged `/Artifact << /Type /Pagination >>` behind a `cm` split over two lines comes out the same
//! whatever the size of the content stream. A stream above 256 KiB takes the prescan path, which
//! starts each text region at the first operand of the marked-content operator before it; a stream below it is
//! parsed whole. The pages are built from scratch.

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

const ABOVE: &str = "Orchard keepers record every harvest before the frost arrives";
const BELOW: &str = "Beekeepers count their hives again when the meadows bloom";
const MIDDLE: &str = "Lantern society yearbook";
const LARGE: usize = 300 * 1024;

/// The height of the tagged line in the bottom band of the page, where an untyped pagination tag is a footer.
const FOOTER_Y: i32 = 28;
/// A `cm` that wraps inside its operands and moves the line 4.29 points up, still in the bottom band.
const CM_IN_BAND: &str = "1 0 0 1\n4 4.29 cm";
/// A `cm` whose operator opens the tag line and lifts the line from the bottom band into the page body, where
/// an untyped pagination tag is ordinary text. Without this `cm` the line stays in the band and is a footer.
const CM_TO_BODY: &str = "1 0 0 1 4 372\ncm";

/// The tag dictionary of the tagged line.
const TAG: &str = "/Type /Pagination ";
/// The same tag with a literal string property that holds a closing dictionary delimiter `>>`.
const TAG_WITH_DELIMITERS: &str = "/Type /Pagination /Alt (page 1 >> 9)\n";

/// A one-page PDF with `ABOVE` near the top, `BELOW` near the bottom and the pagination artifact `MIDDLE` at
/// height `FOOTER_Y` behind the `cm` text `cm`, with the tag dictionary entries `tag`, behind `pad_bytes` of
/// path padding. A `q`/`Q` pair holds the `cm` to the tagged line.
fn page(pad_bytes: usize, cm: &str, tag: &str) -> Vec<u8> {
    let mut content = String::new();
    while content.len() < pad_bytes {
        content.push_str("0 0 m 1 1 l S\n");
    }
    content.push_str(&format!(
        "/P << /MCID 0 >> BDC\nBT /F1 11 Tf 1 0 0 1 72 700 Tm ({ABOVE}) Tj ET\nEMC\n"
    ));
    content.push_str(&format!(
        "q {cm} /Artifact << {tag}>> BDC\n\
         BT /F1 11 Tf 1 0 0 1 72 {FOOTER_Y} Tm ({MIDDLE}) Tj ET\nEMC\nQ\n"
    ));
    content.push_str(&format!(
        "/P << /MCID 2 >> BDC\nBT /F1 11 Tf 1 0 0 1 72 100 Tm ({BELOW}) Tj ET\nEMC\n"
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
    let pdf = pdf.into_bytes();
    assert_eq!(pdf.len() > 256 * 1024, pad_bytes >= LARGE);
    pdf
}

fn extract(pdf: &[u8]) -> String {
    let config = ExtractionConfig {
        disable_ocr: true,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .unwrap()
        .content
}

/// Check that the small and the large stream of the page give exactly `expected`.
fn assert_both_streams(cm: &str, tag: &str, expected: &str) {
    for (pad_bytes, stream) in [(0, "small"), (LARGE, "large")] {
        assert_eq!(
            extract(&page(pad_bytes, cm, tag)).trim(),
            expected,
            "the {stream} stream, cm {cm:?}, tag {tag:?}"
        );
    }
}

#[test]
fn large_stream_lifts_a_tagged_line_out_of_the_footer_band_by_a_cm_whose_operator_opens_its_line() {
    assert_both_streams(CM_TO_BODY, TAG, &format!("{ABOVE}\n\n{MIDDLE}\n\n{BELOW}"));
}

#[test]
fn large_stream_keeps_the_tag_of_a_footer_line_whose_tag_holds_a_closing_delimiter_in_a_string() {
    assert_both_streams(CM_IN_BAND, TAG_WITH_DELIMITERS, &format!("{ABOVE}\n\n{BELOW}"));
}
