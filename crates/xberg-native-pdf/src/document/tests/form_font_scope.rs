use super::super::PdfDocument;

fn stream(body: &str, extra: &str) -> String {
    format!("<< {extra} /Length {} >>\nstream\n{body}\nendstream", body.len())
}

fn font(base: &str) -> String {
    format!("<< /Font << /F2 << /Type /Font /Subtype /Type1 /BaseFont /{base} /Encoding /WinAnsiEncoding >> >> >>")
}

fn row(i: usize) -> String {
    let (gap, y) = (0.4 + 0.3 * i as f32, 600 - 16 * i);
    format!(
        "BT /F2 10 Tf 1 0 0 1 72 {y} Tm ({:03}) Tj 1 0 0 1 {:.2} {y} Tm (+) Tj 1 0 0 1 {:.2} {y} Tm ({:03}) Tj ET",
        100 + i,
        88.68 + gap,
        94.52 + 2.0 * gap,
        200 + i
    )
}

fn pdf(forms: &[(&str, &str)]) -> Vec<u8> {
    let refs: Vec<String> = (0..forms.len()).map(|i| format!("/X{i} {} 0 R", 5 + i)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << {} >> >> /Contents 4 0 R >>",
            refs.join(" ")
        ),
        stream(
            &(0..forms.len())
                .map(|i| format!("/X{i} Do"))
                .collect::<Vec<_>>()
                .join(" "),
            "",
        ),
    ];
    for (base, body) in forms {
        objects.push(stream(
            body,
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources {}",
                font(base)
            ),
        ));
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let start = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn two_forms_that_share_a_font_name_with_different_fonts_keep_the_second_font() {
    let rows = (0..14).map(row).collect::<Vec<_>>().join("\n");
    let heading = "BT /F2 10 Tf 72 700 Td (Heading of the first block) Tj ET";
    let two = PdfDocument::from_bytes(pdf(&[("Courier", heading), ("Times-Roman", &rows)])).unwrap();
    let one = PdfDocument::from_bytes(pdf(&[("Times-Roman", &rows)])).unwrap();
    let two_text = two.extract_text(0).unwrap();
    let one_text = one.extract_text(0).unwrap();
    assert_eq!(
        two_text.replace("Heading of the first block", "").trim(),
        one_text.trim()
    );
    assert!(two_text.contains("102 +202"), "{two_text}");
    assert!(two_text.contains("103 +203"), "{two_text}");
}
