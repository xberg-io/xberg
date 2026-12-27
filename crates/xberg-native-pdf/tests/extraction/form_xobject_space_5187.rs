use xberg_native_pdf::PdfDocument;

fn formula_pdf(plus_x: f32, in_form: bool) -> Vec<u8> {
    let content = format!(
        "BT /F1 1 Tf 10 0 0 10 378 395 Tm (D =) Tj 10 0 0 10 401.4062 395 Tm 0 Tc \
         [(0) -250 (0044) -978.2 (0) -250 (018)] TJ 10 0 0 10 {plus_x:.4} 395 Tm (+) Tj ET"
    );
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>";
    let mut objects: [Option<String>; 7] = std::array::from_fn(|_| None);
    objects[1] = Some("<< /Type /Catalog /Pages 2 0 R >>".into());
    objects[2] = Some("<< /Type /Pages /Kids [6 0 R] /Count 1 >>".into());
    objects[3] = Some(font.into());
    let page_resources = if in_form {
        objects[4] = Some(format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 612 792] \
             /Resources << /Font << /F1 3 0 R >> >> /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
        objects[5] = Some("<< /Length 7 >>\nstream\n/Fm0 Do\nendstream".into());
        "/XObject << /Fm0 4 0 R >>"
    } else {
        objects[5] = Some(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
        "/Font << /F1 3 0 R >>"
    };
    objects[6] = Some(format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << {page_resources} >> /Contents 5 0 R >>"
    ));
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0usize; 7];
    for (number, body) in objects.iter().enumerate().skip(1) {
        if let Some(body) = body {
            offsets[number] = pdf.len();
            pdf.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
        }
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 7\n0000000000 65535 f \n").as_bytes());
    for offset in offsets.iter().skip(1) {
        let marker = if *offset == 0 { "f" } else { "n" };
        pdf.extend_from_slice(format!("{offset:010} 00000 {marker} \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

#[test]
fn form_xobject_keeps_the_space_after_plus_like_the_page() {
    for gap_tenths in 10..=34 {
        let gap = gap_tenths as f32 / 10.0;
        let plus_x = 438.68 - gap - 5.64;
        let page = PdfDocument::from_bytes(formula_pdf(plus_x, false))
            .unwrap()
            .extract_text(0)
            .unwrap();
        let form_doc = PdfDocument::from_bytes(formula_pdf(plus_x, true)).unwrap();
        let form = form_doc.extract_text(0).unwrap();
        let cached = form_doc.extract_text(0).unwrap();
        assert_eq!(cached, form, "gap {gap:.1}pt cached differs");
        assert_eq!(form, page, "gap {gap:.1}pt differs");
        if gap >= 1.3 {
            assert!(page.contains("+ 0 018"), "gap {gap:.1}pt page: {page:?}");
        }
    }
}
