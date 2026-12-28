//! Pins the CMYK contract xberg-native-pdf depends on from `zune-jpeg`.
//!
//! `jpeg-encoder`'s `ColorType::Cmyk` writes an Adobe APP14 marker with
//! `color_transform = 0` and stores the inverted samples (`255 - param`) in the
//! entropy stream. `zune-jpeg` returns a CMYK frame's raw stored samples when
//! asked for CMYK output, while a YCCK frame returns raw YCbCrK. The extractor
//! treats plain CMYK samples as straight ink and converts YCCK to the same
//! straight CMYK space before any CMYK -> RGB conversion.
//!
//! If a zune-jpeg release changes the raw CMYK output convention, this test
//! fails before real CMYK fixtures regress.

use jpeg_encoder::{ColorType, Encoder};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

fn zune_cmyk(jpeg: &[u8], output: ColorSpace) -> Vec<u8> {
    let options = DecoderOptions::default()
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX))
        .jpeg_set_out_colorspace(output);
    JpegDecoder::new_with_options(ZCursor::new(jpeg), options)
        .decode()
        .expect("decode CMYK JPEG")
}

/// Encode an 8x8 CMYK image with `ColorType::Cmyk`; `zune-jpeg` returns the
/// stored DCT samples unchanged, which are the per-channel complement of the
/// encoder's input.
#[test]
fn zune_jpeg_returns_raw_stored_cmyk_samples_for_app14_transform0() {
    let mut cmyk = Vec::with_capacity(8 * 8 * 4);
    for _ in 0..(8 * 8) {
        cmyk.extend_from_slice(&[255, 0, 0, 0]);
    }
    let mut jpeg = Vec::new();
    Encoder::new(&mut jpeg, 95)
        .encode(&cmyk, 8, 8, ColorType::Cmyk)
        .expect("encode CMYK JPEG");

    let decoded = zune_cmyk(&jpeg, ColorSpace::CMYK);
    assert_eq!(decoded.len(), 8 * 8 * 4);
    for (i, chunk) in decoded.as_chunks::<4>().0.iter().enumerate() {
        assert_eq!(
            chunk,
            &[0, 255, 255, 255],
            "pixel {i}: zune-jpeg must return raw stored samples, not encoder input"
        );
    }
}

/// The Adobe YCCK fixture's raw YCbCrK samples convert to bright RGB through
/// the extractor's straight-CMYK conversion.
#[test]
fn ycck_fixture_raw_samples_convert_to_straight_white() {
    const JPEG: &[u8] = include_bytes!("../fixtures/adobe_cmyk_10x11_white.jpg");
    let decoded = zune_cmyk(JPEG, ColorSpace::YCCK);
    assert_eq!(decoded.len(), 10 * 11 * 4);
    assert!(
        decoded[..4] == [241, 113, 135, 5],
        "fixture raw YCCK sample changed: {:?}",
        &decoded[..4]
    );
}

/// A CMYK JPEG decode with an ICC transform routes the same straight CMYK samples
/// through the given transform; with the header-only profile the transform falls
/// back to the same §10.3.5 conversion as the profile-less path.
#[test]
fn cmyk_jpeg_icc_transform_preserves_the_decoded_color() {
    use std::sync::Arc;
    use xberg_native_pdf::color::{IccProfile, RenderingIntent, Transform};
    use xberg_native_pdf::extractors::images::{decode_cmyk_jpeg_to_rgb, decode_cmyk_jpeg_to_rgb_with_profile};

    const JPEG: &[u8] = include_bytes!("../fixtures/adobe_cmyk_10x11_white.jpg");
    let mut profile = vec![0u8; 128];
    profile[8..12].copy_from_slice(&0x04000000u32.to_be_bytes());
    profile[12..16].copy_from_slice(b"prtr");
    profile[16..20].copy_from_slice(b"CMYK");
    profile[20..24].copy_from_slice(b"Lab ");
    profile[36..40].copy_from_slice(b"acsp");
    let profile = Arc::new(IccProfile::parse(profile, 4).expect("header-only CMYK profile parses"));
    let transform = Transform::new_srgb_target(profile, RenderingIntent::RelativeColorimetric);
    let plain = decode_cmyk_jpeg_to_rgb(JPEG).expect("CMYK JPEG decodes");
    let through_profile = decode_cmyk_jpeg_to_rgb_with_profile(JPEG, Some(&transform)).expect("ICC CMYK JPEG decodes");
    assert_eq!(through_profile.len(), plain.len());
    for (left, right) in through_profile.iter().zip(&plain) {
        assert!(
            left.abs_diff(*right) <= 1,
            "ICC fallback differs by more than rounding: {left} vs {right}"
        );
    }
}

/// JPEG decoders skip extraneous bytes between marker segments; the frame header scan
/// must do the same so CMYK images with such bytes still decode.
#[test]
fn cmyk_jpeg_with_extraneous_bytes_between_markers_decodes() {
    use xberg_native_pdf::extractors::images::decode_cmyk_jpeg_to_rgb;

    let mut cmyk = Vec::with_capacity(8 * 8 * 4);
    for _ in 0..(8 * 8) {
        cmyk.extend_from_slice(&[255, 0, 0, 0]);
    }
    let mut jpeg = Vec::new();
    Encoder::new(&mut jpeg, 95)
        .encode(&cmyk, 8, 8, ColorType::Cmyk)
        .expect("encode CMYK JPEG");
    let sof = jpeg
        .windows(2)
        .position(|pair| pair == [0xFF, 0xC0])
        .expect("baseline JPEG has an SOF0 marker");
    let mut with_extraneous = Vec::with_capacity(jpeg.len() + 7);
    with_extraneous.extend_from_slice(&jpeg[..sof]);
    with_extraneous.extend_from_slice(b"junk!#?");
    with_extraneous.extend_from_slice(&jpeg[sof..]);

    let expected = decode_cmyk_jpeg_to_rgb(&jpeg).expect("plain CMYK JPEG decodes");
    let decoded = decode_cmyk_jpeg_to_rgb(&with_extraneous).expect("CMYK JPEG with extraneous bytes decodes");
    assert_eq!(decoded, expected);
}
