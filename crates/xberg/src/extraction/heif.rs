//! HEIF / HEIC / AVIF detection and decoding.
//!
//! The sniffer (`is_heif_container`) is always compiled — it's a 12-byte magic
//! check used by `extract_image_metadata` to dispatch. Actual pixel decoding
//! (`decode_heic_to_png`) lives behind the `heic` Cargo feature and uses the pure-Rust `heifer`
//! crate for HEIC, HEIF and AVIF. AVC-coded images (`.avcs`) go through the [`avc`] module.

#[cfg(feature = "heic")]
pub(crate) mod avc;

#[cfg(feature = "heic")]
use crate::error::{Result, XbergError};
#[cfg(all(
    feature = "heic",
    any(test, feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")
))]
use crate::extraction::image_decode::{ImageDecodeBudget, decoded_byte_count, image_dimension_error};
#[cfg(feature = "heic")]
use crate::security::SecurityLimits;

#[cfg(feature = "heic")]
const HEIF_TO_PNG_BUFFER_COUNT: u64 = 3;
/// heifer's decode options under `limits`: its pixel cap is the same budget of
/// `HEIF_TO_PNG_BUFFER_COUNT` RGBA buffers as `validate_heif_decode_budget`. heifer holds at most
/// three times that cap for derived images (`grid`, `iovl`), so they stay within it too.
#[cfg(feature = "heic")]
pub(crate) fn heifer_options(limits: &SecurityLimits) -> heifer::Options {
    let image_bytes = u64::from(image::ColorType::Rgba8.bytes_per_pixel()) * HEIF_TO_PNG_BUFFER_COUNT;
    let max_pixels = u64::try_from(limits.max_content_size).unwrap_or(u64::MAX) / image_bytes;
    // heifer reads 0 as "its default limit", so a budget under one pixel stays at one. ~keep
    heifer::Options::new().with_max_pixels(max_pixels.max(1))
}

/// The displayed size (after crop, rotation and mirror) of a HEIF file, from its headers.
#[cfg(all(
    feature = "heic",
    any(test, feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")
))]
pub(crate) fn heifer_image_size(bytes: &[u8]) -> Result<(u32, u32)> {
    if let Some(picture) = avc::primary_picture(bytes)? {
        return Ok(picture.displayed_size());
    }
    heifer_non_avc_size(bytes)
}

#[cfg(feature = "heic")]
pub(crate) fn heifer_non_avc_size(bytes: &[u8]) -> Result<(u32, u32)> {
    let info = heifer::read_info(bytes)
        .map_err(|error| XbergError::parsing(format!("Failed to read HEIF container: {error}")))?;
    Ok((info.width, info.height))
}

#[cfg(all(
    feature = "heic",
    any(test, feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")
))]
fn validate_heif_encoded_input_budget(bytes: &[u8], limits: &SecurityLimits) -> Result<()> {
    ImageDecodeBudget::from_security_limits(limits).validate(1, 1, u64::try_from(bytes.len()).unwrap_or(u64::MAX))
}

#[cfg(all(
    feature = "heic",
    any(test, feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")
))]
fn validate_heif_decode_budget(width: u32, height: u32, encoded_bytes: usize, limits: &SecurityLimits) -> Result<()> {
    let rgba_bytes = decoded_byte_count(width, height, u64::from(image::ColorType::Rgba8.bytes_per_pixel()))?;
    let peak_decoded_bytes = rgba_bytes
        .checked_mul(HEIF_TO_PNG_BUFFER_COUNT)
        .and_then(|bytes| bytes.checked_add(u64::try_from(encoded_bytes).unwrap_or(u64::MAX)))
        .ok_or_else(|| image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    ImageDecodeBudget::from_security_limits(limits).validate(width, height, peak_decoded_bytes)
}

/// Detect a HEIF-family container (HEIC / HEIF / AVIF / HEICS / AVCS) by
/// sniffing the `ftyp` box brand at offset 4..8 with one of the known major
/// brands at 8..12.
///
/// The function is always compiled (12-byte magic check, zero deps), but every
/// caller lives behind one of the OCR features. Reranker-only builds without
/// any OCR feature would surface this as `dead_code`; the `#[allow]` keeps the
/// unconditional definition stance documented in the module doc.
#[allow(dead_code)]
pub(crate) fn is_heif_container(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    matches!(
        &bytes[8..12],
        b"heic"
            | b"heix"
            | b"heim"
            | b"heis"
            | b"hevc"
            | b"hevx"
            | b"hevm"
            | b"hevs"
            | b"mif1"
            | b"msf1"
            | b"avif"
            | b"avis"
            | b"avci"
            | b"avcs"
    )
}

/// Decode any HEIF-family container to PNG bytes with heifer.
///
/// Decoded as interleaved sRGB RGBA (HDR is tone-mapped), then re-encoded as PNG so the
/// result can flow through the existing OCR / image pipeline without further special-casing.
/// Its only caller is the image extractor, compiled with the OCR features.
#[cfg(all(
    feature = "heic",
    any(test, feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")
))]
pub(crate) fn decode_heic_to_png(bytes: &[u8], limits: &SecurityLimits) -> Result<Vec<u8>> {
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};

    validate_heif_encoded_input_budget(bytes, limits)?;
    let avc = avc::primary_picture(bytes)?;
    let (width, height) = match &avc {
        Some(picture) => picture.displayed_size(),
        None => heifer_non_avc_size(bytes)?,
    };
    validate_heif_decode_budget(width, height, bytes.len(), limits)?;
    let (decoded_size, packed) = if let Some(picture) = avc {
        let decoded = picture.decode_rgba8(limits)?;
        (decoded.dimensions(), decoded.into_raw())
    } else {
        let decoded = heifer::decode_srgb_rgba8(bytes, &heifer_options(limits))
            .map_err(|error| XbergError::parsing(format!("Failed to decode HEIF image: {error}")))?;
        ((decoded.width, decoded.height), decoded.data)
    };
    if decoded_size != (width, height) {
        return Err(XbergError::parsing(format!(
            "HEIF decoded dimensions {}x{} do not match declared dimensions {width}x{height}",
            decoded_size.0, decoded_size.1,
        )));
    }

    let mut png_bytes = Vec::new();
    let packed_bytes = packed.len();
    png_bytes
        .try_reserve_exact(packed_bytes)
        .map_err(|error| XbergError::parsing(format!("Failed to reserve HEIF PNG output buffer: {error}")))?;
    // The PNG is a transient buffer decoded downstream, so compression ratio does not matter.
    PngEncoder::new_with_quality(&mut png_bytes, CompressionType::Fast, FilterType::NoFilter)
        .write_image(&packed, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| XbergError::parsing(format!("Failed to re-encode HEIF as PNG: {e}")))?;
    Ok(png_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_known_heif_brands() {
        let make = |brand: &[u8; 4]| {
            let mut buf = Vec::from(&b"\x00\x00\x00\x18"[..]);
            buf.extend_from_slice(b"ftyp");
            buf.extend_from_slice(brand);
            buf.extend_from_slice(&[0u8; 12]);
            buf
        };
        for brand in [
            b"heic", b"heix", b"hevc", b"hevx", b"avif", b"avci", b"avcs", b"mif1", b"avis",
        ] {
            assert!(
                is_heif_container(&make(brand)),
                "brand {:?} should sniff as HEIF",
                std::str::from_utf8(brand).unwrap()
            );
        }
    }

    #[test]
    fn rejects_non_heif() {
        assert!(!is_heif_container(b""));
        assert!(!is_heif_container(b"hello world"));
        assert!(!is_heif_container(&[0u8; 4]));
        assert!(!is_heif_container(b"\x89PNG\r\n\x1a\n0000"));
        assert!(!is_heif_container(b"\x00\x00\x00\x18ftypxxxxRESERVED___"));
    }

    #[cfg(feature = "heic")]
    #[test]
    fn decode_heic_to_png_produces_valid_png() {
        use image::ImageReader;
        use std::io::Cursor;

        let Some(heic) = crate::utils::read_test_fixture("images/test.heic") else {
            return;
        };
        let png = decode_heic_to_png(&heic, &SecurityLimits::default()).expect("decode_heic_to_png");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "output is not a PNG");

        let reader = ImageReader::new(Cursor::new(&png))
            .with_guessed_format()
            .expect("guess format on decoded PNG");
        let (w, h) = reader.into_dimensions().expect("PNG dimensions");
        assert!(w > 0 && h > 0);
    }

    #[cfg(feature = "heic")]
    #[test]
    fn decode_heic_to_png_pixels_match_heifer_rgba() {
        let Some(heic) = crate::utils::read_test_fixture("images/test.heic") else {
            return;
        };
        let limits = SecurityLimits::default();
        let png = decode_heic_to_png(&heic, &limits).expect("decode_heic_to_png");
        let expected = heifer::decode_srgb_rgba8(&heic, &heifer_options(&limits)).expect("heifer decode");
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .expect("decode PNG")
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (expected.width, expected.height));
        assert!(
            decoded.as_raw() == &expected.data,
            "PNG pixels differ from the HEIF decode"
        );
    }

    #[cfg(feature = "heic")]
    #[test]
    fn should_reject_oversized_heic_dimensions_before_pixel_decode() {
        let error = validate_heif_decode_budget(6_000, 6_000, 0, &SecurityLimits::default())
            .expect_err("oversized HEIC must fail at the decoded-image budget");

        assert!(
            error.to_string().contains("security_limits.max_content_size"),
            "unexpected error: {error}"
        );
    }

    #[cfg(feature = "heic")]
    #[test]
    fn should_count_encoded_heif_bytes_between_old_and_new_thresholds() {
        let limits = SecurityLimits {
            max_content_size: 1_250,
            ..Default::default()
        };

        let error = validate_heif_decode_budget(10, 10, 100, &limits)
            .expect_err("encoded HEIF bytes must remain live with decode and PNG buffers");

        assert!(matches!(error, XbergError::Validation { .. }));
    }

    #[cfg(feature = "heic")]
    #[test]
    fn heifer_pixel_cap_follows_the_content_budget() {
        let default = heifer_options(&SecurityLimits::default());
        assert_eq!(default.max_pixels, 100 * 1024 * 1024 / 12);
        assert!(
            !default.fallback_to_coded_color,
            "strict sRGB conversion must stay active"
        );
        let tiny = heifer_options(&SecurityLimits {
            max_content_size: 15,
            ..Default::default()
        });
        assert_eq!(tiny.max_pixels, 1, "0 would mean heifer's own default limit");
    }

    #[cfg(feature = "heic")]
    #[test]
    fn an_overlay_cannot_exceed_the_content_budget() {
        // 64x64 `iovl` images; the budget fits one such image: three RGBA buffers. ~keep
        let decode = |bytes: &[u8]| {
            let limits = SecurityLimits {
                max_content_size: 64 * 64 * 12 + bytes.len(),
                ..Default::default()
            };
            decode_heic_to_png(bytes, &limits)
        };
        decode(include_bytes!("../../tests/fixtures/heif_overlay/two_layers.heif"))
            .expect("the canvas and two layers fit the budget");
        let error = decode(include_bytes!("../../tests/fixtures/heif_overlay/three_layers.heif"))
            .expect_err("the canvas and three layers exceed the budget");
        assert!(
            matches!(error, XbergError::Parsing { .. }),
            "unexpected error: {error:?}"
        );
    }

    #[cfg(feature = "heic")]
    #[test]
    fn a_truncated_heic_is_a_parsing_error() {
        let Some(heic) = crate::utils::read_test_fixture("images/test.heic") else {
            return;
        };
        let error = decode_heic_to_png(&heic[..heic.len() / 2], &SecurityLimits::default())
            .expect_err("half a HEIC cannot decode");
        assert!(
            matches!(error, XbergError::Parsing { .. }),
            "unexpected error: {error:?}"
        );
    }

    #[cfg(feature = "heic")]
    #[test]
    fn an_image_within_the_rgba_budget_is_not_refused_by_the_heifer_cap() {
        // 7.84 Mpx: three RGBA buffers fit in the default 100 MiB budget. ~keep
        let (width, height) = (2800, 2800);
        let rgba = vec![128u8; width as usize * height as usize * 4];
        let heif = heifer::encode_rgba8(width, height, &rgba, &heifer::EncodeOptions::new()).expect("encode");
        decode_heic_to_png(&heif, &SecurityLimits::default()).expect("an 8 Mpx photo must decode");
    }

    #[cfg(feature = "heic")]
    #[test]
    fn pq_bt2020_pixels_are_converted_to_srgb() {
        let rgba = [110u8, 90, 80, 255].repeat(64 * 64);
        let options = heifer::EncodeOptions::new().with_quality(100);
        let mut heif = heifer::encode_rgba8(64, 64, &rgba, &options).expect("encode");
        // Relabel the pixels as BT.2020 primaries (9) with the PQ transfer (16). ~keep
        let nclx = heif.windows(4).position(|tag| tag == b"nclx").expect("nclx box");
        heif[nclx + 4..nclx + 8].copy_from_slice(&[0, 9, 0, 16]);

        let png = decode_heic_to_png(&heif, &SecurityLimits::default()).expect("decode PQ");
        let pixel = image::load_from_memory(&png)
            .expect("read PNG")
            .to_rgba8()
            .get_pixel(32, 32)
            .0;
        // ST 2084 to linear, BT.2020 to BT.709, then the sRGB curve; (130, 86, 69) without the gamut step. ~keep
        for (actual, expected) in pixel.into_iter().zip([152u8, 79, 65, 255]) {
            assert!(actual.abs_diff(expected) <= 5, "{pixel:?}");
        }
    }

    #[cfg(feature = "heic")]
    #[test]
    fn heic_and_avif_decode_with_heifer() {
        let limits = SecurityLimits::default();
        for name in ["images/test.heic", "images/test.avif"] {
            let Some(bytes) = crate::utils::read_test_fixture(name) else {
                continue;
            };
            let expected =
                heifer::decode_srgb_rgba8(&bytes, &heifer_options(&limits)).expect("heifer decodes the fixture");
            let png = decode_heic_to_png(&bytes, &limits).expect("decode the fixture");
            let decoded = image::load_from_memory(&png).expect("PNG output").to_rgba8();
            assert_eq!(decoded.dimensions(), (expected.width, expected.height), "{name}");
            assert_eq!(decoded.as_raw(), &expected.data, "{name} must be heifer's pixels");
        }
    }

    /// A grey-scale page makes a range-extensions HEVC sequence, whose major brand is `hevx`.
    #[cfg(feature = "heic")]
    #[test]
    fn a_grayscale_heif_sequence_decodes_to_its_page() {
        let bytes = include_bytes!("../../tests/fixtures/heif_sequence/grayscale.heifs");
        assert_eq!(&bytes[8..12], b"hevx");
        assert!(is_heif_container(bytes));

        let png = decode_heic_to_png(bytes, &SecurityLimits::default()).expect("decode the sequence");
        let page = image::load_from_memory(&png).expect("PNG output").to_rgba8();
        assert_eq!(page.dimensions(), (900, 300));
        assert!(
            page.pixels()
                .all(|pixel| pixel.0[0] == pixel.0[1] && pixel.0[1] == pixel.0[2]),
            "a grey-scale page must stay grey"
        );
        let has_ink = |top: u32, bottom: u32| (top..bottom).any(|y| (0..900).any(|x| page.get_pixel(x, y).0[0] < 64));
        assert!(has_ink(60, 110), "the first line is missing");
        assert!(has_ink(140, 190), "the second line is missing");
        assert!(!has_ink(0, 50) && !has_ink(220, 300), "the margins must be blank");
    }

    /// heifer's decode of a corpus file reduced by 8 (rounded mean of each 8x8 block, partial
    /// blocks at the edges) against the same reduction of libheif 1.23.7's decode, stored in
    /// `tests/fixtures/heif_parity`: (RGB PSNR in dB, largest alpha difference). Block means
    /// catch a wrong matrix, range, crop or orientation without depending on how each library
    /// upsamples 4:2:0 chroma. ~keep
    #[cfg(feature = "heic")]
    fn reduced_parity(bytes: &[u8], reference_png: &[u8]) -> (f64, u8) {
        const BLOCK: u32 = 8;
        let ours = heifer::decode_rgba8(bytes, &heifer_options(&SecurityLimits::default())).expect("heifer decodes");
        let reference = image::load_from_memory(reference_png)
            .expect("reference PNG")
            .to_rgba8();
        let (bw, bh) = (ours.width.div_ceil(BLOCK), ours.height.div_ceil(BLOCK));
        assert_eq!(reference.dimensions(), (bw, bh), "reduced sizes differ");
        let (mut squared, mut alpha) = (0f64, 0u8);
        for by in 0..bh {
            for bx in 0..bw {
                let (x0, y0) = (bx * BLOCK, by * BLOCK);
                let (x1, y1) = ((x0 + BLOCK).min(ours.width), (y0 + BLOCK).min(ours.height));
                let n = (x1 - x0) * (y1 - y0);
                let mut sum = [0u32; 4];
                for y in y0..y1 {
                    for x in x0..x1 {
                        let i = ((y * ours.width + x) * 4) as usize;
                        for (c, total) in sum.iter_mut().enumerate() {
                            *total += u32::from(ours.data[i + c]);
                        }
                    }
                }
                let expected = reference.get_pixel(bx, by).0;
                for c in 0..4 {
                    let mean = ((sum[c] + n / 2) / n) as u8;
                    if c == 3 {
                        alpha = alpha.max(mean.abs_diff(expected[c]));
                    } else {
                        squared += f64::from(mean.abs_diff(expected[c])).powi(2);
                    }
                }
            }
        }
        let mse = squared / (f64::from(bw) * f64::from(bh) * 3.0);
        let psnr = if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0 * 255.0 / mse).log10()
        };
        (psnr, alpha)
    }

    /// Lowest RGB PSNR accepted for each corpus file against libheif's reduced decode, a little
    /// under the measured value (63.8, 54.2, 63.8 and 44.8 dB). ~keep
    #[cfg(feature = "heic")]
    const CORPUS_PARITY: [(&str, &[u8], f64); 4] = [
        (
            "images/test.avif",
            include_bytes!("../../tests/fixtures/heif_parity/test.avif.png"),
            60.0,
        ),
        (
            "images/test.heic",
            include_bytes!("../../tests/fixtures/heif_parity/test.heic.png"),
            50.0,
        ),
        (
            "images/test.heif",
            include_bytes!("../../tests/fixtures/heif_parity/test.heif.png"),
            60.0,
        ),
        (
            "images/alpha.heif",
            include_bytes!("../../tests/fixtures/heif_parity/alpha.heif.png"),
            40.0,
        ),
    ];

    #[cfg(feature = "heic")]
    #[test]
    fn heifer_matches_libheif_reference_decodes() {
        for (name, reference, min_psnr) in CORPUS_PARITY {
            let Some(bytes) = crate::utils::read_test_fixture(name) else {
                continue;
            };
            let (psnr, alpha) = reduced_parity(&bytes, reference);
            eprintln!("{name}: reduced RGB PSNR {psnr:.2} dB, alpha max diff {alpha}");
            assert!(
                psnr >= min_psnr,
                "{name}: RGB PSNR {psnr:.2} dB, expected at least {min_psnr} dB"
            );
            assert_eq!(alpha, 0, "{name}: alpha differs");
        }
    }
}
