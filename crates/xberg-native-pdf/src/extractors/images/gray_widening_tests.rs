use super::*;

#[test]
fn gray_to_rgb_repeats_each_sample_across_the_three_channels() {
    assert_eq!(gray_to_rgb(&[0, 7, 255]), [0, 0, 0, 7, 7, 7, 255, 255, 255]);
    assert!(gray_to_rgb(&[]).is_empty());
}

#[test]
fn a_raw_gray_image_in_a_non_gray_color_space_widens_to_rgb() {
    let img = PdfImage::new(
        2,
        1,
        ColorSpace::DeviceRGB,
        8,
        ImageData::Raw {
            pixels: vec![10, 200],
            format: PixelFormat::Grayscale,
        },
    );

    let rgb = img.to_dynamic_image().expect("decodes").into_rgb8();

    assert_eq!(rgb.as_raw().as_slice(), [10, 10, 10, 200, 200, 200]);
}
