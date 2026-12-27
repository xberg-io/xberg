use crate::rendering::{PageRenderer, RenderOptions};

/// Two pages that each fill in, and draw an image in, one shared `/ICCBased` CMYK space.
fn two_page_document() -> crate::document::PdfDocument {
    let mut profile = vec![0u8; 128];
    profile[8..12].copy_from_slice(&0x0400_0000u32.to_be_bytes());
    profile[12..16].copy_from_slice(b"prtr");
    profile[16..20].copy_from_slice(b"CMYK");
    profile[20..24].copy_from_slice(b"Lab ");
    profile[36..40].copy_from_slice(b"acsp");
    let stream = |dict: &str, data: &[u8]| {
        let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        body
    };
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 5 0 R \
                    /Resources << /ColorSpace << /CS0 [/ICCBased 6 0 R] >> /XObject << /Im0 7 0 R >> >> >>";
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        page.as_bytes().to_vec(),
        page.as_bytes().to_vec(),
        stream(
            "",
            b"/CS0 cs 0.2 0.4 0.6 0.1 sc 0 0 20 20 re f q 16 0 0 16 20 20 cm /Im0 Do Q",
        ),
        stream("/N 4", &profile),
        stream(
            "/Type /XObject /Subtype /Image /Width 16 /Height 16 /BitsPerComponent 8 \
                 /ColorSpace [/ICCBased 6 0 R]",
            &[64u8; 16 * 16 * 4],
        ),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let trailer = format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    );
    pdf.extend_from_slice(trailer.as_bytes());
    crate::document::PdfDocument::from_bytes(pdf).expect("open")
}

#[test]
fn extracted_images_of_one_document_share_one_compiled_transform() {
    let doc = two_page_document();
    let first = doc.extract_images(0).expect("page 1").remove(0);
    let second = doc.extract_images(1).expect("page 2").remove(0);
    let first = first.build_icc_transform().expect("ICC image");
    let second = second.build_icc_transform().expect("ICC image");
    assert!(std::sync::Arc::ptr_eq(&first, &second));
}

#[test]
fn a_second_page_compiles_no_new_transform() {
    let doc = two_page_document();
    let mut renderer = PageRenderer::new(RenderOptions::default());
    renderer.render_page(&doc, 0).expect("page 1");
    assert!(renderer.icc_transform_cache_build_count() > 0);
    renderer.render_page(&doc, 1).expect("page 2");
    assert_eq!(renderer.icc_transform_cache_build_count(), 0);
}
