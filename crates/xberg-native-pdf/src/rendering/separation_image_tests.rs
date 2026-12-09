//! A `/Separation` image paints its samples through the tint transform (ISO 32000-1 §8.6.6.4):
//! sample 0 is no ink and shows the paper, sample 1 is full ink. (GH#3972)

use super::render_rgb8_page_with_dpi_budget;
use crate::document::PdfDocument;

/// `[/Separation /Black /DeviceCMYK 6 0 R]` with a sampled K-only ramp, as some distillers write a
/// black-only scan.
const BLACK_OVER_CMYK: &str = "[/Separation /Black /DeviceCMYK 6 0 R]";
pub(super) const K_RAMP: &[u8] =
    b"<< /FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1 0 1] /Size [2] /BitsPerSample 8 \
      /Length 8 >>\nstream\n\x00\x00\x00\x00\x00\x00\x00\xff\nendstream";
const BLACK_OVER_GRAY: &str = "[/Separation /Black /DeviceGray 6 0 R]";
const GRAY_RAMP: &[u8] = b"<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>";
const BLUE_OVER_RGB: &str = "[/Separation /Blue /DeviceRGB 6 0 R]";
pub(super) const BLUE_RAMP: &[u8] = b"<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0 0 1] /N 1 >>";
/// A Pantone-style spot red over `/Lab`: tint 0 is L* 100 (paper), tint 1 a saturated red.
const SPOT_OVER_LAB: &str =
    "[/Separation /SpotRed [/Lab << /WhitePoint [0.9505 1 1.089] /Range [-128 127 -128 127] >>] 6 0 R]";
const SPOT_RAMP: &[u8] = b"<< /FunctionType 2 /Domain [0 1] /C0 [100 0 0] /C1 [48 70 50] /N 1 >>";

/// A 20 x 10 pt page painted edge to edge by image `5 0 R`, whose dictionary entries beyond the
/// image basics are `image_entries` and whose data is `samples`; `function` is object 6.
pub(super) fn page_with_image(image_entries: &str, samples: &[u8], function: &[u8]) -> PdfDocument {
    let content = b"q 20 0 0 10 0 0 cm /Im0 Do Q";
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 20 10] /Contents 4 0 R \
           /Resources << /XObject << /Im0 5 0 R >> >> >>"
            .to_vec(),
    ];
    let mut stream = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
    stream.extend_from_slice(content);
    stream.extend_from_slice(b"\nendstream");
    objects.push(stream);
    let mut image = format!(
        "<< /Type /XObject /Subtype /Image {image_entries} /Length {} >>\nstream\n",
        samples.len()
    )
    .into_bytes();
    image.extend_from_slice(samples);
    image.extend_from_slice(b"\nendstream");
    objects.push(image);
    objects.push(function.to_vec());
    document_of(&objects)
}

/// A document of `objects`, numbered from 1, with the first as its catalog.
pub(super) fn document_of(objects: &[Vec<u8>]) -> PdfDocument {
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    PdfDocument::from_bytes(bytes).expect("open fixture PDF")
}

/// An 8 x 8 image of 8-bit samples, 0 on the left half and 255 on the right, in `color_space`. Image
/// extraction skips images under 8 x 8.
fn two_sample_page(color_space: &str, extra: &str, function: &[u8]) -> PdfDocument {
    let samples = [[0u8, 0, 0, 0, 255, 255, 255, 255]; 8].concat();
    page_with_image(
        &format!("/Width 8 /Height 8 /BitsPerComponent 8 /ColorSpace {color_space} {extra}"),
        &samples,
        function,
    )
}

/// A 16 x 8 gray JPEG, samples 0 on the left half and 255 on the right.
fn half_and_half_jpeg() -> Vec<u8> {
    let mut samples = Vec::new();
    for _ in 0..8 {
        samples.extend(std::iter::repeat_n(0u8, 8));
        samples.extend(std::iter::repeat_n(255u8, 8));
    }
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 100)
        .encode(&samples, 16, 8, jpeg_encoder::ColorType::Luma)
        .expect("encode JPEG");
    jpeg
}

/// The RGB of the rendered page inside its left and right halves, clear of the resampled seam, at
/// 72 dpi.
pub(super) fn left_and_right(doc: &PdfDocument) -> ([u8; 3], [u8; 3]) {
    let (raster, dpi) = render_rgb8_page_with_dpi_budget(doc, 0, 72, 72, 1 << 28).expect("render page");
    assert_eq!((dpi, raster.width, raster.height), (72, 20, 10));
    let pixel = |x: usize| {
        let at = (5 * raster.width as usize + x) * 3;
        [raster.data[at], raster.data[at + 1], raster.data[at + 2]]
    };
    (pixel(2), pixel(17))
}

/// The decoded image of the page, as luma samples at its left and right edges.
fn decoded_left_and_right(doc: &PdfDocument) -> (u8, u8) {
    let images = doc.extract_images(0).expect("extract images");
    assert_eq!(images.len(), 1);
    let gray = images[0].to_dynamic_image().expect("decode image").to_luma8();
    (gray.get_pixel(0, 0)[0], gray.get_pixel(gray.width() - 1, 0)[0])
}

pub(super) fn is_paper(rgb: [u8; 3]) -> bool {
    rgb.iter().all(|&channel| channel >= 250)
}

pub(super) fn is_ink(rgb: [u8; 3]) -> bool {
    rgb.iter().all(|&channel| channel <= 64)
}

#[test]
fn a_black_separation_image_over_cmyk_renders_tint_zero_as_paper_and_tint_one_as_ink() {
    let doc = two_sample_page(BLACK_OVER_CMYK, "", K_RAMP);
    let (left, right) = left_and_right(&doc);
    assert!(is_paper(left), "tint 0 is no ink, got {left:?}");
    assert!(is_ink(right), "tint 1 is full black ink, got {right:?}");
}

#[test]
fn a_black_separation_jpeg_over_cmyk_renders_tint_zero_as_paper() {
    let doc = page_with_image(
        &format!("/Width 16 /Height 8 /BitsPerComponent 8 /ColorSpace {BLACK_OVER_CMYK} /Filter /DCTDecode"),
        &half_and_half_jpeg(),
        K_RAMP,
    );
    let (left, right) = left_and_right(&doc);
    assert!(is_paper(left), "tint 0 is no ink, got {left:?}");
    assert!(is_ink(right), "tint 1 is full black ink, got {right:?}");
}

#[test]
fn a_decoded_black_separation_image_reads_tint_zero_as_paper() {
    let doc = two_sample_page(BLACK_OVER_CMYK, "", K_RAMP);
    let (left, right) = decoded_left_and_right(&doc);
    assert!(left >= 250, "tint 0 is no ink, got {left}");
    assert!(right <= 64, "tint 1 is full black ink, got {right}");
}

#[test]
fn a_decoded_black_separation_jpeg_reads_tint_zero_as_paper() {
    let doc = page_with_image(
        &format!("/Width 16 /Height 8 /BitsPerComponent 8 /ColorSpace {BLACK_OVER_CMYK} /Filter /DCTDecode"),
        &half_and_half_jpeg(),
        K_RAMP,
    );
    let (left, right) = decoded_left_and_right(&doc);
    assert!(left >= 250, "tint 0 is no ink, got {left}");
    assert!(right <= 64, "tint 1 is full black ink, got {right}");
}

#[test]
fn a_decode_array_reverses_the_tints_before_the_tint_transform() {
    let doc = two_sample_page(BLACK_OVER_CMYK, "/Decode [1 0]", K_RAMP);
    let (left, right) = left_and_right(&doc);
    assert!(is_ink(left), "sample 0 decodes to tint 1, got {left:?}");
    assert!(is_paper(right), "sample 255 decodes to tint 0, got {right:?}");
}

#[test]
fn a_decode_array_reverses_the_tints_of_a_separation_jpeg() {
    let doc = page_with_image(
        &format!(
            "/Width 16 /Height 8 /BitsPerComponent 8 /ColorSpace {BLACK_OVER_CMYK} /Filter /DCTDecode /Decode [1 0]"
        ),
        &half_and_half_jpeg(),
        K_RAMP,
    );
    let (left, right) = left_and_right(&doc);
    assert!(is_ink(left), "sample 0 decodes to tint 1, got {left:?}");
    assert!(is_paper(right), "sample 255 decodes to tint 0, got {right:?}");
}

#[test]
fn a_separation_image_over_lab_paints_the_alternate_colour() {
    let doc = two_sample_page(SPOT_OVER_LAB, "", SPOT_RAMP);
    let (left, right) = left_and_right(&doc);
    assert!(is_paper(left), "tint 0 is no ink, got {left:?}");
    let [r, g, b] = right;
    assert!(
        r >= 150 && g <= 80 && b <= 80,
        "tint 1 is the red spot colour, got {right:?}"
    );
}

#[test]
fn a_separation_image_over_gray_follows_its_tint_transform() {
    let doc = two_sample_page(BLACK_OVER_GRAY, "", GRAY_RAMP);
    let (left, right) = left_and_right(&doc);
    assert_eq!(left, [255, 255, 255]);
    assert_eq!(right, [0, 0, 0]);
}

#[test]
fn a_separation_image_over_rgb_paints_the_alternate_colour() {
    let doc = two_sample_page(BLUE_OVER_RGB, "", BLUE_RAMP);
    let (left, right) = left_and_right(&doc);
    assert_eq!(left, [255, 255, 255]);
    assert_eq!(right, [0, 0, 255]);
}

#[test]
fn a_device_gray_image_still_renders_sample_zero_as_black() {
    let doc = two_sample_page("/DeviceGray", "", GRAY_RAMP);
    let (left, right) = left_and_right(&doc);
    assert_eq!(left, [0, 0, 0]);
    assert_eq!(right, [255, 255, 255]);
    assert_eq!(decoded_left_and_right(&doc), (0, 255));
}
