//! A `/Separation` JPEG decoded at a reduced scale or straight into the RGBA raster still paints
//! its samples through the tint transform. (GH#3972)

use super::*;
use crate::extractors::images::{ColorSpace, ImageData, PdfImage};
use crate::rendering::page_renderer::image_budget::{ImageBudget, JpegDecode};

const K_RAMP: &[u8] = b"<< /FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1 0 1] /Size [2] /BitsPerSample 8 \
      /Length 8 >>\nstream\n\x00\x00\x00\x00\x00\x00\x00\xff\nendstream";

/// A gray JPEG whose every sample is 255: full black ink as a `/Separation /Black` tint, white
/// if the samples were read as gray.
fn full_ink_scan(width: u32, height: u32) -> Vec<u8> {
    let pixels = vec![255u8; width as usize * height as usize];
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
        .encode(&pixels, width, height, image::ExtendedColorType::L8)
        .unwrap();
    bytes
}

fn separation_document(jpeg: &[u8], (width, height): (u32, u32), content: &[u8]) -> PdfDocument {
    source::from_objects(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 32 32] /Contents 4 0 R /Resources << /XObject << /Im0 5 0 R >> >> >>".to_vec(),
        source::stream("", content),
        source::stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width {width} /Height {height} \
                 /ColorSpace [/Separation /Black /DeviceCMYK 6 0 R] /BitsPerComponent 8 /Filter /DCTDecode"
            ),
            jpeg,
        ),
        K_RAMP.to_vec(),
    ])
}

fn render_with_limit(document: &PdfDocument, limit: usize) -> crate::rendering::RenderedImage {
    let budget = Some(PngRenderBudget {
        max_working_bytes: limit,
        minimum_dpi: 72,
    });
    renderer()
        .render_page_with_budget(0, document, budget)
        .expect("render page")
        .0
}

fn is_ink_everywhere(image: &crate::rendering::RenderedImage) -> bool {
    image
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .all(|pixel| pixel[..3].iter().all(|&channel| channel <= 64))
}

#[test]
fn a_reduced_separation_jpeg_decode_paints_full_ink_black() {
    let (width, height) = (1200, 1200);
    let jpeg = full_ink_scan(width, height);
    let image = PdfImage::new(width, height, ColorSpace::Separation, 8, ImageData::Jpeg(jpeg.clone()));
    let limit = 1_500_000;
    assert!(
        matches!(
            ImageBudget::new(limit).admit_jpeg_ladder(&image, 0, DEVICE, true),
            Ok(JpegDecode::Reduced(_))
        ),
        "the page must take the reduced decode"
    );
    let document = separation_document(&jpeg, (width, height), b"q 32 0 0 32 0 0 cm /Im0 Do Q");
    assert!(is_ink_everywhere(&render_with_limit(&document, limit)));
}

#[test]
fn an_in_place_separation_jpeg_decode_paints_full_ink_black() {
    let (width, height) = (600, 2400);
    let extent = (600.0, 2400.0);
    let jpeg = full_ink_scan(width, height);
    let image = PdfImage::new(width, height, ColorSpace::Separation, 8, ImageData::Jpeg(jpeg.clone()));
    let ladder = |limit: usize| ImageBudget::new(limit).admit_jpeg_ladder(&image, 0, extent, true).ok();
    let limit = (16..256)
        .map(|step| step * 64 * 1024)
        .find(|&limit| ladder(limit) == Some(JpegDecode::InPlace))
        .expect("some budget admits only the in-place decode")
        + 64 * 1024;
    assert_eq!(
        ladder(limit),
        Some(JpegDecode::InPlace),
        "the page must take the in-place decode"
    );
    let document = separation_document(&jpeg, (width, height), b"q 600 0 0 2400 0 0 cm /Im0 Do Q");
    assert!(is_ink_everywhere(&render_with_limit(&document, limit)));
}
