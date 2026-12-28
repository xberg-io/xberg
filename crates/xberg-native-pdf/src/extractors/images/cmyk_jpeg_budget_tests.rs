use super::{
    decode_cmyk_jpeg_to_raw_cmyk, decode_cmyk_jpeg_to_rgb_with_profile, decode_devicen_jpeg, jpeg_tuple_frame,
};

fn jpeg_with_oversized_cmyk_frame() -> Vec<u8> {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x14, 8, 0xFF, 0xFF, 0xFF, 0xFF, 4];
    for id in 1..=4u8 {
        jpeg.extend_from_slice(&[id, 0x11, 0]);
    }
    jpeg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x0E, 4]);
    for id in 1..=4u8 {
        jpeg.extend_from_slice(&[id, 0x00]);
    }
    jpeg.extend_from_slice(&[0, 63, 0, 0xFF, 0xD9]);
    jpeg
}

#[test]
fn lossless_devicen_jpeg_keeps_the_legacy_decoder_coverage() {
    const GRAY: &[u8] = include_bytes!("../../../tests/fixtures/tiny_lossless_gray.jpg");
    let gray = decode_devicen_jpeg(GRAY, 1, (4, 4)).expect("lossless grayscale DeviceN JPEG decodes");
    let expected_gray: Vec<u8> = (0..4u8).flat_map(|y| (0..4u8).map(move |x| x * 20 + y * 30)).collect();
    assert_eq!(gray, expected_gray);

    const RGB: &[u8] = include_bytes!("../../../tests/fixtures/tiny_lossless_rgb.jpg");
    let rgb = decode_devicen_jpeg(RGB, 3, (4, 4)).expect("lossless RGB DeviceN JPEG decodes");
    let mut expected_rgb = Vec::new();
    for y in 0..4u8 {
        for x in 0..4u8 {
            expected_rgb.extend_from_slice(&[x * 40 + y * 10, y * 30 + x * 20, x * y * 17]);
        }
    }
    assert_eq!(rgb, expected_rgb);
}

#[test]
fn dct_devicen_jpeg_paths_decode_through_zune_jpeg() {
    let mut gray = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut gray)
        .encode(&[128u8; 8 * 8], 8, 8, image::ExtendedColorType::L8)
        .unwrap();
    let decoded = decode_devicen_jpeg(&gray, 1, (8, 8)).expect("grayscale DeviceN JPEG decodes");
    assert_eq!(decoded.len(), 8 * 8);
    assert!(decoded.iter().all(|&sample| sample.abs_diff(128) <= 4), "{decoded:?}");

    let mut rgb = Vec::new();
    let pixels: Vec<u8> = [200u8, 100, 50].repeat(8 * 8);
    image::codecs::jpeg::JpegEncoder::new(&mut rgb)
        .encode(&pixels, 8, 8, image::ExtendedColorType::Rgb8)
        .unwrap();
    let decoded = decode_devicen_jpeg(&rgb, 3, (8, 8)).expect("RGB DeviceN JPEG decodes");
    assert_eq!(decoded.len(), 8 * 8 * 3);
    for pixel in decoded.as_chunks::<3>().0 {
        assert!(pixel[0].abs_diff(200) <= 8 && pixel[1].abs_diff(100) <= 8 && pixel[2].abs_diff(50) <= 8);
    }
}

#[test]
fn oversized_cmyk_frame_is_rejected_before_decoding_scan_data() {
    let jpeg = jpeg_with_oversized_cmyk_frame();

    for error in [
        decode_cmyk_jpeg_to_raw_cmyk(&jpeg).unwrap_err().to_string(),
        decode_cmyk_jpeg_to_rgb_with_profile(&jpeg, None)
            .unwrap_err()
            .to_string(),
    ] {
        assert!(error.contains("pixel bytes"), "{error}");
    }
}

#[test]
fn sampling_factor_three_devicen_jpeg_falls_back_to_legacy_decoder() {
    const JPEG: &[u8] = include_bytes!("../../../tests/fixtures/sampling_h3_rgb_16x8.jpg");
    assert_eq!(jpeg_tuple_frame(JPEG), Some((16, 8, 3)));
    let decoded = decode_devicen_jpeg(JPEG, 3, (16, 8)).expect("4:1:1 RGB DeviceN JPEG decodes");
    assert_eq!(decoded.len(), 16 * 8 * 3);
    let sample = |x: usize, y: usize| {
        let start = (y * 16 + x) * 3;
        [decoded[start], decoded[start + 1], decoded[start + 2]]
    };
    let left = sample(2, 2);
    let right = sample(13, 2);
    assert!(left[0] > 180 && left[1] > 150 && left[2] < 100, "left sample {left:?}");
    assert!(
        right[0] < 80 && right[1] > 150 && right[2] < 100,
        "right sample {right:?}"
    );
}

#[test]
fn devicen_jpeg_header_skips_extraneous_bytes_between_markers() {
    let mut rgb = Vec::new();
    let pixels: Vec<u8> = [200u8, 100, 50].repeat(8 * 8);
    image::codecs::jpeg::JpegEncoder::new(&mut rgb)
        .encode(&pixels, 8, 8, image::ExtendedColorType::Rgb8)
        .unwrap();
    let sof = rgb.windows(2).position(|pair| pair == [0xFF, 0xC0]).unwrap();
    let mut with_extraneous = Vec::with_capacity(rgb.len() + 5);
    with_extraneous.extend_from_slice(&rgb[..sof]);
    with_extraneous.extend_from_slice(b"junk!");
    with_extraneous.extend_from_slice(&rgb[sof..]);

    let decoded = decode_devicen_jpeg(&with_extraneous, 3, (8, 8))
        .expect("RGB DeviceN JPEG with extraneous header bytes decodes");
    assert_eq!(decoded.len(), 8 * 8 * 3);
}
