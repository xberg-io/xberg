//! A DCT-coded `/DeviceN` image is decoded only when it is painted, under the image budget.
//! (GH#3975)

use super::*;

/// Four inks, Black first, over DeviceCMYK.
const K_FIRST_DEVICEN: &str = "[/DeviceN [/Black /Cyan /Magenta /Yellow] /DeviceCMYK 6 0 R]";

fn k_first_function() -> Vec<u8> {
    let program = "{ 4 -1 roll }";
    format!(
        "<< /FunctionType 4 /Domain [0 1 0 1 0 1 0 1] /Range [0 1 0 1 0 1 0 1] /Length {} >>\nstream\n{program}\nendstream",
        program.len()
    )
    .into_bytes()
}

/// A `size` x `size` CMYK JPEG of full first ink, with jpeg-encoder's Adobe APP14 inversion.
fn full_first_ink(size: u16) -> Vec<u8> {
    let inverted = [0u8, 255, 255, 255].repeat(usize::from(size) * usize::from(size));
    let mut bytes = Vec::new();
    jpeg_encoder::Encoder::new(&mut bytes, 90)
        .encode(&inverted, size, size, jpeg_encoder::ColorType::Cmyk)
        .expect("encode CMYK JPEG");
    bytes
}

fn devicen_document(jpeg: &[u8], size: u32) -> PdfDocument {
    source::from_objects(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 32 32] /Contents 4 0 R /Resources << /XObject << /Im0 5 0 R >> >> >>".to_vec(),
        source::stream("", b"q 32 0 0 32 0 0 cm /Im0 Do Q"),
        source::stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width {size} /Height {size} \
                 /ColorSpace {K_FIRST_DEVICEN} /BitsPerComponent 8 /Filter /DCTDecode"
            ),
            jpeg,
        ),
        k_first_function(),
    ])
}

#[test]
fn a_devicen_jpeg_past_the_budget_is_refused_not_decoded_outside_it() {
    let document = devicen_document(&full_first_ink(2048), 2048);
    let (_, exceeded) = crate::rendering::render_png_page_with_budget_evidence(&document, 0, 72, 72, LIMIT)
        .err()
        .expect("a 2048 px four-ink JPEG must not fit an 8 MiB budget");
    assert!(exceeded);
}

#[test]
fn a_devicen_jpeg_within_the_budget_paints_its_tint_transform() {
    let document = devicen_document(&full_first_ink(64), 64);
    let (image, _, exceeded) =
        crate::rendering::render_png_page_with_budget_evidence(&document, 0, 72, 72, LIMIT).expect("render page");
    assert!(!exceeded);
    let pixel = image::load_from_memory(&image.data)
        .expect("decode PNG")
        .to_rgb8()
        .get_pixel(16, 16)
        .0;
    assert!(
        pixel.iter().all(|&channel| channel <= 64),
        "full Black ink, got {pixel:?}"
    );
}
