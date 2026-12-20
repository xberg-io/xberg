//! A subset Symbol font whose `ToUnicode` map gives its glyphs the private-use code points
//! U+F8EB..U+F8ED (the pieces of a stretched bracket). Every output format shows the Unicode bracket
//! pieces, not the raw private-use characters.
#![cfg(feature = "pdf")]
mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

fn stream(data: &str) -> String {
    format!("<< /Length {} >>\nstream\n{}\nendstream", data.len(), data)
}

fn build_pdf() -> Vec<u8> {
    let content = "BT /F1 24 Tf 72 700 Td (keep these words) Tj ET\n\
                   BT /F2 24 Tf 72 650 Td <41204220 43> Tj ET\n\
                   BT /F1 24 Tf 72 600 Td (after words) Tj ET";
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
                /CMapName /Adobe-Identity-UCS def /CMapType 2 def\n\
                1 begincodespacerange <00> <FF> endcodespacerange\n\
                3 beginbfchar\n<41> <F8EB>\n<42> <F8EC>\n<43> <F8ED>\nendbfchar\n\
                endcmap CMapName currentdict /CMap defineresource pop end end";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>"
            .to_string(),
        stream(content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /FDXEPR+Symbol \
         /Encoding << /Type /Encoding /Differences [65 /parenlefttp /parenleftex /parenleftbt] >> \
         /ToUnicode 7 0 R >>"
            .to_string(),
        stream(cmap),
    ];
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{}\nendobj\n", index + 1, object));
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

fn extract(format: OutputFormat) -> String {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: format,
        ..Default::default()
    };
    extract_bytes_document_blocking(&build_pdf(), "application/pdf", &config)
        .expect("extract")
        .content
}

#[test]
fn symbol_bracket_pieces_decode_in_every_output_format() {
    for format in [
        OutputFormat::Plain,
        OutputFormat::Markdown,
        OutputFormat::Html,
        OutputFormat::Djot,
    ] {
        let content = extract(format.clone());
        assert!(
            !content.chars().any(|c| ('\u{F8EB}'..='\u{F8FE}').contains(&c)),
            "{format:?} still holds private-use pieces: {content:?}"
        );
        for piece in ['\u{239B}', '\u{239C}', '\u{239D}'] {
            assert!(content.contains(piece), "{format:?} has no {piece:?}: {content:?}");
        }
        assert!(content.contains("keep these words"), "{format:?}: {content:?}");
        assert!(content.contains("after words"), "{format:?}: {content:?}");
    }
}
