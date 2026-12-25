use super::*;

fn raw(width: u32, height: u32, cs: ColorSpace, bpc: u8, pixels: Vec<u8>, format: PixelFormat) -> PdfImage {
    PdfImage::new(width, height, cs, bpc, ImageData::Raw { pixels, format })
}

fn assert_same(img: PdfImage) {
    let borrowed = img.to_dynamic_image().expect("borrowed decode");
    let owned = img.into_dynamic_image().expect("owned decode");
    assert_eq!(borrowed.color(), owned.color());
    assert_eq!(borrowed.width(), owned.width());
    assert_eq!(borrowed.height(), owned.height());
    assert_eq!(borrowed.as_bytes(), owned.as_bytes());
}

#[test]
fn into_dynamic_image_matches_to_dynamic_image_for_every_raw_branch() {
    assert_same(raw(
        2,
        1,
        ColorSpace::DeviceRGB,
        8,
        vec![1, 2, 3, 4, 5, 6],
        PixelFormat::RGB,
    ));
    assert_same(raw(
        2,
        1,
        ColorSpace::DeviceGray,
        8,
        vec![9, 200],
        PixelFormat::Grayscale,
    ));
    assert_same(raw(
        2,
        1,
        ColorSpace::DeviceRGB,
        8,
        vec![10, 200],
        PixelFormat::Grayscale,
    ));
    assert_same(raw(
        1,
        1,
        ColorSpace::DeviceCMYK,
        8,
        vec![0, 128, 255, 10],
        PixelFormat::CMYK,
    ));
    assert_same(raw(
        2,
        1,
        ColorSpace::DeviceGray,
        8,
        vec![1, 2, 3, 4, 5, 6],
        PixelFormat::RGB,
    ));
    assert_same(raw(
        9,
        2,
        ColorSpace::DeviceGray,
        1,
        vec![0b1010_1010, 0x80, 0x55, 0x00],
        PixelFormat::Grayscale,
    ));
}

#[test]
fn into_dynamic_image_matches_to_dynamic_image_for_jpeg_data() {
    let mut jpeg = Vec::new();
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
        .expect("encode jpeg");
    assert_same(PdfImage::new(4, 4, ColorSpace::DeviceRGB, 8, ImageData::Jpeg(jpeg)));
}

#[test]
fn into_dynamic_image_reports_the_same_error_for_a_short_buffer() {
    let img = raw(4, 4, ColorSpace::DeviceRGB, 8, vec![0; 5], PixelFormat::RGB);
    let borrowed = img.to_dynamic_image().unwrap_err().to_string();
    let owned = img.into_dynamic_image().unwrap_err().to_string();
    assert_eq!(borrowed, owned);
}

#[test]
fn into_dynamic_image_moves_the_pixel_buffer() {
    let pixels = vec![7u8; 12];
    let ptr = pixels.as_ptr();
    let img = raw(2, 2, ColorSpace::DeviceRGB, 8, pixels, PixelFormat::RGB);
    let out = img.into_dynamic_image().expect("decode");
    assert_eq!(out.as_bytes().as_ptr(), ptr);
}

#[test]
fn into_dynamic_image_moves_gray_iccbased_without_widening() {
    let pixels = vec![10u8, 200, 30, 250];
    let ptr = pixels.as_ptr();
    let img = raw(2, 2, ColorSpace::ICCBased(1), 8, pixels, PixelFormat::Grayscale);
    let out = img.into_dynamic_image().expect("decode");
    assert!(matches!(out, image::DynamicImage::ImageLuma8(_)));
    assert_eq!(out.as_bytes().as_ptr(), ptr, "gray raster moved, not widened");
    assert_eq!(out.as_bytes(), &[10, 200, 30, 250]);
}

#[test]
fn into_dynamic_image_compacts_cmyk_in_place() {
    let pixels = vec![10u8, 20, 30, 40, 50, 60, 70, 80];
    let expected = raw(2, 1, ColorSpace::DeviceCMYK, 8, pixels.clone(), PixelFormat::CMYK)
        .to_dynamic_image()
        .expect("borrowed decode");
    let ptr = pixels.as_ptr();
    let img = raw(2, 1, ColorSpace::DeviceCMYK, 8, pixels, PixelFormat::CMYK);
    let out = img.into_dynamic_image().expect("owned decode");
    assert_eq!(out.as_bytes(), expected.as_bytes());
    assert_eq!(
        out.as_bytes().as_ptr(),
        ptr,
        "CMYK->RGB conversion must reuse the owned sample allocation"
    );
}

#[test]
fn owned_cmyk_conversion_matches_borrowed_for_every_remainder() {
    for len in [0usize, 1, 3, 4, 5, 7, 8, 9, 16, 31] {
        let input: Vec<u8> = (0..len).map(|i| (i * 37 % 251) as u8).collect();
        let expected = cmyk_to_rgb_with_transform(&input, None);
        assert_eq!(
            cmyk_to_rgb_owned_with_transform(input.clone(), None),
            expected,
            "owned transform, len {len}"
        );
        assert_eq!(cmyk_to_rgb_in_place(input), expected, "in-place transform, len {len}");
    }
}
