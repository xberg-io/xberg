//! GH #4890: a PDF naming `CNS-EUC-H` or `CNS-EUC-V` must decode its codes
//! through Adobe-CNS1, not Big5. `41 C4 E3 32` is ASCII `A`, CNS plane-1
//! `中`, ASCII `2`.

use xberg_native_pdf::PdfDocument;

fn cns_euc_pdf(encoding: &str, content_hex: &str) -> Vec<u8> {
    let content = format!("BT /F1 24 Tf 20 40 Td <{content_hex}> Tj ET\n");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /MSung-Light /Encoding /{encoding} \
             /DescendantFonts [6 0 R] >>"
        ),
        "<< /Type /Font /Subtype /CIDFontType0 /BaseFont /MSung-Light \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (CNS1) /Supplement 0 >> /DW 1000 >>"
            .to_string(),
    ];

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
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

fn extract(pdf: Vec<u8>) -> String {
    let doc = PdfDocument::from_bytes(pdf).expect("synthetic PDF parses");
    doc.extract_text(0).expect("page extracts").trim().to_string()
}

#[test]
fn cns_euc_decodes_through_adobe_cns1_not_big5() {
    for encoding in ["CNS-EUC-H", "CNS-EUC-V"] {
        assert_eq!(
            extract(cns_euc_pdf(encoding, "41C4E332")),
            "A中2",
            "{encoding} must split ASCII and CNS-EUC codes and decode C4E3 as U+4E2D"
        );
    }
}

#[test]
fn cns_euc_consumes_four_byte_plane_code() {
    // EUC-TW `8E A1 A1 A1` is U+3000 (IDEOGRAPHIC SPACE); iconv -f EUC-TW agrees.
    for encoding in ["CNS-EUC-H", "CNS-EUC-V"] {
        assert_eq!(
            extract(cns_euc_pdf(encoding, "418EA1A1A132")),
            "A\u{3000}2",
            "{encoding} must consume 8EA1A1A1 as one four-byte CNS 11643 plane code"
        );
    }
}

#[test]
fn cns_euc_unmapped_code_prints_replacement_not_raw_value() {
    for encoding in ["CNS-EUC-H", "CNS-EUC-V"] {
        assert_eq!(
            extract(cns_euc_pdf(encoding, "41FEFE44454647")),
            "A\u{FFFD}DEFG",
            "{encoding} must replace unmapped FEFE and keep the remaining codes in order"
        );
        assert_eq!(
            extract(cns_euc_pdf(encoding, "41A1804445")),
            "A\u{FFFD}DE",
            "{encoding} must replace an unmapped two-byte plane code and keep the rest"
        );
    }
}

#[test]
fn cns_euc_damaged_four_byte_code_prints_replacement() {
    for encoding in ["CNS-EUC-H", "CNS-EUC-V"] {
        assert_eq!(
            extract(cns_euc_pdf(encoding, "418E4144454647")),
            "A\u{FFFD}FG",
            "{encoding} must consume a broken four-byte code and keep the codes after it"
        );
        assert_eq!(
            extract(cns_euc_pdf(encoding, "418E4144458EA1A1A14647")),
            "A\u{FFFD}\u{3000}FG",
            "{encoding} must recover a valid plane code after a broken one"
        );
    }
}

#[test]
fn cns_euc_truncated_four_byte_code_is_one_replacement() {
    for encoding in ["CNS-EUC-H", "CNS-EUC-V"] {
        assert_eq!(
            extract(cns_euc_pdf(encoding, "418EA1A1")),
            "A\u{FFFD}",
            "{encoding} must consume a truncated 0x8E tail as one damaged code"
        );
        assert_eq!(
            extract(cns_euc_pdf(encoding, "418E41")),
            "A\u{FFFD}",
            "{encoding} must consume a truncated 0x8E tail without re-splitting it"
        );
    }
}
