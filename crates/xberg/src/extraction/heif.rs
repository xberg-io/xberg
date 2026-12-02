//! HEIF / HEIC / AVIF detection and decoding.
//!
//! The sniffer (`is_heif_container`) is always compiled — it's a 12-byte magic
//! check used by `extract_image_metadata` to dispatch. Actual pixel decoding
//! (`decode_heic_to_png`) lives behind the `heic` Cargo feature and uses the pure-Rust `heifer`
//! crate for HEIC, HEIF and AVIF.

#[cfg(feature = "heic")]
use crate::error::{Result, XbergError};
#[cfg(feature = "heic")]
use crate::extraction::image_decode::{ImageDecodeBudget, decoded_byte_count, image_dimension_error};
#[cfg(feature = "heic")]
use crate::extractors::security::SecurityLimits;

#[cfg(feature = "heic")]
const HEIF_TO_PNG_BUFFER_COUNT: u64 = 3;

/// heifer's decode options under `limits`: its pixel cap covers every image it assembles,
/// including a grid canvas before its `clap` crop, so it is derived from the RGBA byte budget
/// rather than from the displayed size.
#[cfg(feature = "heic")]
pub(crate) fn heifer_options(limits: &SecurityLimits) -> heifer::Options {
    let rgba_bytes = u64::from(image::ColorType::Rgba8.bytes_per_pixel());
    let max_pixels = u64::try_from(limits.max_content_size).unwrap_or(u64::MAX) / rgba_bytes;
    // heifer reads 0 as "its default limit", so a budget under one pixel stays at one. ~keep
    let options = heifer::Options::new()
        .with_max_pixels(max_pixels.max(1))
        .with_fallback_to_coded_color(true);
    // heifer 0.10.2 spawns an AV1 alpha worker whenever `max_threads != 1`, which panics on
    // threadless WASM. Force sequential decoding on wasm32 while leaving native defaults alone. ~keep
    #[cfg(target_arch = "wasm32")]
    let options = options.with_max_threads(1);
    options
}

/// The displayed size (after crop, rotation and mirror) of a HEIF file, from its headers.
#[cfg(feature = "heic")]
pub(crate) fn heifer_image_size(bytes: &[u8]) -> Result<(u32, u32)> {
    let info = heifer::read_info(bytes)
        .map_err(|error| XbergError::parsing(format!("Failed to read HEIF container: {error}")))?;
    Ok((info.width, info.height))
}

#[cfg(feature = "heic")]
fn validate_heif_encoded_input_budget(bytes: &[u8], limits: &SecurityLimits) -> Result<()> {
    ImageDecodeBudget::from_security_limits(limits).validate(1, 1, u64::try_from(bytes.len()).unwrap_or(u64::MAX))
}

#[cfg(feature = "heic")]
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
            | b"hevm"
            | b"hevs"
            | b"mif1"
            | b"msf1"
            | b"avif"
            | b"avis"
            | b"avcs"
    )
}

/// Decode any HEIF-family container to PNG bytes with heifer.
///
/// Decoded as interleaved RGBA, then re-encoded as PNG so the result can flow
/// through the existing OCR / image pipeline without further special-casing.
#[cfg(feature = "heic")]
pub(crate) fn decode_heic_to_png(bytes: &[u8], limits: &SecurityLimits) -> Result<Vec<u8>> {
    use image::ImageEncoder;
    use image::codecs::png::PngEncoder;

    validate_heif_encoded_input_budget(bytes, limits)?;
    let (width, height) = heifer_image_size(bytes)?;
    validate_heif_decode_budget(width, height, bytes.len(), limits)?;
    let image = heifer::decode_srgb_rgba8(bytes, &heifer_options(limits))
        .map_err(|error| XbergError::parsing(format!("Failed to decode HEIF image: {error}")))?;
    if (image.width, image.height) != (width, height) {
        return Err(XbergError::parsing(format!(
            "HEIF decoded dimensions {}x{} do not match declared dimensions {width}x{height}",
            image.width, image.height
        )));
    }
    let packed = image.data;

    let mut png_bytes = Vec::new();
    let packed_bytes = packed.len();
    png_bytes
        .try_reserve_exact(packed_bytes)
        .map_err(|error| XbergError::parsing(format!("Failed to reserve HEIF PNG output buffer: {error}")))?;
    PngEncoder::new(&mut png_bytes)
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
        for brand in [b"heic", b"heix", b"avif", b"avcs", b"mif1", b"avis"] {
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
        assert_eq!(default.max_pixels, 100 * 1024 * 1024 / 4);
        let tiny = heifer_options(&SecurityLimits {
            max_content_size: 3,
            ..Default::default()
        });
        assert_eq!(tiny.max_pixels, 1, "0 would mean heifer's own default limit");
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
    fn heic_and_avif_decode_with_heifer() {
        let limits = SecurityLimits::default();
        for name in ["images/test.heic", "images/test.avif"] {
            let Some(bytes) = crate::utils::read_test_fixture(name) else {
                continue;
            };
            let image =
                heifer::decode_srgb_rgba8(&bytes, &heifer_options(&limits)).expect("heifer decodes the fixture");
            let png = decode_heic_to_png(&bytes, &limits).expect("decode the fixture");
            let decoded = image::load_from_memory(&png).expect("PNG output").to_rgba8();
            assert_eq!(decoded.dimensions(), (image.width, image.height), "{name}");
            assert_eq!(decoded.as_raw(), &image.data, "{name} must be heifer's pixels");
        }
    }

    /// heifer's decode of a corpus file reduced by 8 (rounded mean of each 8x8 block, partial
    /// blocks at the edges) against the same reduction of libheif 1.23.7's decode, stored in
    /// `tests/fixtures/heif_parity`: (RGB PSNR in dB, largest alpha difference). Block means
    /// catch a wrong matrix, range, crop or orientation without depending on how each library
    /// upsamples 4:2:0 chroma. ~keep
    #[cfg(feature = "heic")]
    fn reduced_parity(bytes: &[u8], reference_png: &[u8]) -> (f64, u8) {
        const BLOCK: u32 = 8;
        let ours =
            heifer::decode_srgb_rgba8(bytes, &heifer_options(&SecurityLimits::default())).expect("heifer decodes");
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
