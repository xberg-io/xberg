//! Tolerance for slightly invalid graphics input: opacity outside 0..1 (ISO 32000-1 §11.3.7.2),
//! odd-length dash arrays (§8.4.3.6), one-element colour space arrays (§8.6.4) and a
//! predictor-coded stream whose last row is cut short (§7.4.4.4).

use xberg_native_pdf::decoders::{DecodeParams, decode_stream_with_params};
use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::rendering::{RenderOptions, render_page};

const SIDE: u32 = 40;

/// A one-page `SIDE` x `SIDE` PDF. Object 5, when given, is an image XObject `/Im1`.
fn pdf(content: &str, resources: &str, image: Option<(&str, &[u8])>) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {SIDE} {SIDE}] /Contents 4 0 R /Resources << {resources} >> >>"
        )
        .into_bytes(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
    ];
    if let Some((color_space, samples)) = image {
        // Image extraction skips anything under 8 x 8. ~keep
        let side = if samples.len() >= 64 { 8 } else { 1 };
        let mut object = format!(
            "<< /Type /XObject /Subtype /Image /Width {side} /Height {side} /BitsPerComponent 8 /ColorSpace {color_space} \
             /Length {} >>\nstream\n",
            samples.len()
        )
        .into_bytes();
        object.extend_from_slice(samples);
        object.extend_from_slice(b"\nendstream");
        objects.push(object);
    }
    let mut buf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(buf.len());
        buf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        buf.extend_from_slice(object);
        buf.extend_from_slice(b"\nendobj\n");
    }
    let xref = buf.len();
    let size = offsets.len() + 1;
    buf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    buf
}

/// The rendered RGB at pixel (`x`, `y`) of the page at 72 dpi.
fn pixel(pdf: Vec<u8>, x: u32, y: u32) -> [u8; 3] {
    let doc = PdfDocument::from_bytes(pdf).expect("fixture parses");
    let page = render_page(&doc, 0, &RenderOptions::with_dpi(72).as_raw()).expect("render page 0");
    let i = ((y * page.width + x) * 4) as usize;
    [page.data[i], page.data[i + 1], page.data[i + 2]]
}

#[test]
fn opacity_outside_the_unit_range_is_clamped() {
    for (alpha, expected) in [("1.5", [255, 0, 0]), ("-0.5", [255, 255, 255])] {
        let resources = format!("/ExtGState << /G << /ca {alpha} /CA {alpha} >> >>");
        let fill = pdf("/G gs 1 0 0 rg 0 0 40 40 re f", &resources, None);
        assert_eq!(pixel(fill, 20, 20), expected, "fill, alpha {alpha}");
        let stroke = pdf("/G gs 1 0 0 RG 40 w 0 20 m 40 20 l S", &resources, None);
        assert_eq!(pixel(stroke, 20, 20), expected, "stroke, alpha {alpha}");
    }
}

#[test]
fn odd_length_dash_array_is_dashed() {
    // `[10] 0 d` is 10 units on, 10 units off.
    let page = || pdf("0 0 0 RG 10 w [10] 0 d 0 20 m 40 20 l S", "", None);

    assert_eq!(pixel(page(), 5, 20), [0, 0, 0]);
    assert_eq!(pixel(page(), 15, 20), [255, 255, 255]);
}

#[test]
fn one_element_color_space_array_draws_the_image() {
    for (color_space, samples, expected) in [
        ("[/DeviceRGB]", &[255u8, 0, 0][..], [255, 0, 0]),
        ("[/DeviceGray]", &[0u8][..], [0, 0, 0]),
    ] {
        let page = pdf(
            "q 40 0 0 40 0 0 cm /Im1 Do Q",
            "/XObject << /Im1 5 0 R >>",
            Some((color_space, samples)),
        );
        assert_eq!(pixel(page, 20, 20), expected, "{color_space}");
    }
    let doc = PdfDocument::from_bytes(pdf(
        "q 40 0 0 40 0 0 cm /Im1 Do Q",
        "/XObject << /Im1 5 0 R >>",
        Some(("[/DeviceCMYK]", &[0; 8 * 8 * 4])),
    ))
    .expect("fixture parses");
    assert_eq!(doc.extract_images(0).expect("extract images").len(), 1);
}

#[test]
fn predictor_data_with_a_partial_last_row_keeps_what_it_holds() {
    let params = DecodeParams {
        predictor: 12,
        columns: 4,
        colors: 1,
        bits_per_component: 8,
    };
    // Two whole rows with PNG "Up", then a third cut after its second byte.
    let data = [2, 1, 2, 3, 4, 2, 1, 1, 1, 1, 2, 1, 1];

    let hex: String = data.iter().map(|b| format!("{b:02X}")).collect();
    let decoded = decode_stream_with_params(hex.as_bytes(), &["ASCIIHexDecode".to_string()], Some(&params));

    assert_eq!(decoded.expect("decode"), vec![1, 2, 3, 4, 2, 3, 4, 5, 3, 4]);
}

#[test]
fn predictor_data_shorter_than_one_row_is_refused() {
    let params = DecodeParams {
        predictor: 12,
        columns: 999_999_999_999,
        colors: 1,
        bits_per_component: 8,
    };

    let decoded = decode_stream_with_params(b"02010203>", &["ASCIIHexDecode".to_string()], Some(&params));

    assert!(decoded.is_err(), "{decoded:?}");
}
