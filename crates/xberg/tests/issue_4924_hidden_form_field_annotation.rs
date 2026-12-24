//! Issue #4924: a hidden form field widget (`/F` carrying Hidden or NoView, direct or indirect)
//! must not have its value printed in extracted content. `Invisible` does not hide a Widget,
//! which is a standard annotation type (issue #4998).

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::ExtractionConfig;
use xberg::core::config::OutputFormat;

const FORMATS: [OutputFormat; 4] = [
    OutputFormat::Plain,
    OutputFormat::Markdown,
    OutputFormat::Djot,
    OutputFormat::Html,
];

fn assemble_pdf(objects: &[String]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \r\n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \r\n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

fn page_objects(content: &str, annots: &str) -> Vec<String> {
    vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> /Annots [{annots}] >>"
        ),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
    ]
}

fn body_content(with_body: bool) -> &'static str {
    if with_body {
        "BT /F1 12 Tf 72 700 Td (BODYTEXT) Tj ET"
    } else {
        ""
    }
}

fn field_pdf(flags: &str, indirect: bool, with_body: bool) -> Vec<u8> {
    let content = body_content(with_body);
    let mut objects = page_objects(content, "6 0 R");
    let flag_entry = if indirect { "7 0 R" } else { flags };
    objects.push(format!(
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (SECRETVALUE) \
         /Rect [72 500 300 520] /F {flag_entry} /P 3 0 R >>"
    ));
    if indirect {
        objects.push(flags.to_string());
    }
    assemble_pdf(&objects)
}

fn kids_field_pdf(parent_flags: &str, first_flags: &str, second_flags: &str, with_body: bool) -> Vec<u8> {
    let content = body_content(with_body);
    let mut objects = page_objects(content, "7 0 R 8 0 R");
    objects.push(format!(
        "<< /Type /Annot /FT /Tx /T (name) /V (SECRETVALUE) /Kids [7 0 R 8 0 R] \
         /F {parent_flags} /P 3 0 R >>"
    ));
    objects.push(format!(
        "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /Rect [72 500 150 520] /F {first_flags} /P 3 0 R >>"
    ));
    objects.push(format!(
        "<< /Type /Annot /Subtype /Widget /Parent 6 0 R /Rect [160 500 300 520] /F {second_flags} /P 3 0 R >>"
    ));
    assemble_pdf(&objects)
}

fn extract(pdf: &[u8], output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        output_format,
        use_cache: false,
        ocr_mode: xberg::OcrMode::Disabled,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .expect("hidden form field PDF must extract")
        .content
}

#[test]
fn hidden_widget_value_is_not_printed_direct_or_indirect() {
    for flags in ["2", "32"] {
        for indirect in [false, true] {
            for with_body in [true, false] {
                for output_format in FORMATS {
                    let content = extract(&field_pdf(flags, indirect, with_body), output_format.clone());
                    assert!(
                        !content.contains("SECRETVALUE"),
                        "hidden field /F {flags} direct={}, body={with_body}, {output_format:?}: {content:?}",
                        !indirect
                    );
                    assert!(
                        !content.contains("name:"),
                        "hidden field label /F {flags} direct={}, body={with_body}, {output_format:?}: {content:?}",
                        !indirect
                    );
                    if with_body {
                        assert!(
                            content.contains("BODYTEXT"),
                            "body text lost for /F {flags} direct={}, {output_format:?}: {content:?}",
                            !indirect
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn invisible_flag_does_not_hide_a_widget() {
    for flags in ["1", "5"] {
        for indirect in [false, true] {
            for output_format in FORMATS {
                let content = extract(&field_pdf(flags, indirect, true), output_format.clone());
                assert!(
                    content.contains("SECRETVALUE"),
                    "Invisible-flagged widget /F {flags} direct={} value missing for {output_format:?}: {content:?}",
                    !indirect
                );
                assert!(
                    content.contains("BODYTEXT"),
                    "body text lost for /F {flags} direct={}, {output_format:?}: {content:?}",
                    !indirect
                );
            }
        }
    }
}

#[test]
fn invisible_with_hidden_or_noview_stays_hidden() {
    for flags in ["3", "33"] {
        for output_format in FORMATS {
            let content = extract(&field_pdf(flags, false, true), output_format.clone());
            assert!(
                !content.contains("SECRETVALUE"),
                "combined flag /F {flags} leaked value for {output_format:?}: {content:?}"
            );
        }
    }
}

#[test]
fn visible_widget_value_is_still_printed() {
    for flags in ["0", "4"] {
        for indirect in [false, true] {
            for output_format in FORMATS {
                let content = extract(&field_pdf(flags, indirect, true), output_format.clone());
                assert!(
                    content.contains("SECRETVALUE"),
                    "visible field /F {flags} direct={} value missing for {output_format:?}: {content:?}",
                    !indirect
                );
            }
        }
    }
}

#[test]
fn field_with_one_visible_kid_keeps_its_value() {
    for output_format in FORMATS {
        let pdf = kids_field_pdf("2", "2", "0", true);
        let content = extract(&pdf, output_format.clone());
        assert!(
            content.contains("SECRETVALUE"),
            "value with a visible kid missing for {output_format:?}: {content:?}"
        );
        assert!(
            content.contains("BODYTEXT"),
            "body text lost for {output_format:?}: {content:?}"
        );
    }
}

#[test]
fn field_with_all_hidden_kids_omits_its_value() {
    for output_format in FORMATS {
        let pdf = kids_field_pdf("0", "2", "32", true);
        let content = extract(&pdf, output_format.clone());
        assert!(
            !content.contains("SECRETVALUE"),
            "all-hidden kids leaked value for {output_format:?}: {content:?}"
        );
        assert!(
            !content.contains("name:"),
            "all-hidden kids leaked label for {output_format:?}: {content:?}"
        );
        assert!(
            content.contains("BODYTEXT"),
            "body text lost for {output_format:?}: {content:?}"
        );
    }
}
