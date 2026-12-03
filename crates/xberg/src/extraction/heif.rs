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
/// `heifer::check_derived_graph` admits derived images (`grid`/`iovl`) up to 4× `max_pixels`,
/// so scaling the RGBA pixel budget by this factor keeps the worst-case derived decode within
/// `SecurityLimits::max_content_size`. ~keep
#[cfg(feature = "heic")]
const HEIFER_DERIVED_PIXEL_MULTIPLIER: u64 = 4;

/// heifer's decode options under `limits`: its pixel cap covers every image it assembles,
/// including a grid canvas before its `clap` crop, divided by `HEIFER_DERIVED_PIXEL_MULTIPLIER`
/// so derived graphs stay within the RGBA byte budget. Strict sRGB conversion stays enabled so
/// unconvertible ICC/PQ/HLG profiles surface as `Unsupported` instead of entering PNG untagged.
#[cfg(feature = "heic")]
pub(crate) fn heifer_options(limits: &SecurityLimits) -> heifer::Options {
    let rgba_bytes = u64::from(image::ColorType::Rgba8.bytes_per_pixel());
    let max_pixels =
        u64::try_from(limits.max_content_size).unwrap_or(u64::MAX) / rgba_bytes / HEIFER_DERIVED_PIXEL_MULTIPLIER;
    // heifer reads 0 as "its default limit", so a budget under one pixel stays at one. ~keep
    let options = heifer::Options::new().with_max_pixels(max_pixels.max(1));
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

/// Linearises sRGB transfer for tone-mapped linear highlights above `0.5` BT.2408 reference white.
#[cfg(feature = "heic")]
fn tone_map_shoulder(largest: f32, peak: f32) -> f32 {
    const KNEE: f32 = 0.5;
    if peak <= 1.0 || largest <= KNEE {
        largest
    } else {
        let slope = (peak - KNEE) / (1.0 - KNEE);
        let t = (largest - KNEE) / (peak - KNEE);
        KNEE + (1.0 - KNEE) * slope * t / (1.0 + (slope - 1.0) * t)
    }
}

#[cfg(feature = "heic")]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn linear_to_srgb_u8(linear: f32) -> u8 {
    let clamped = linear.clamp(0.0, 1.0);
    let srgb = if clamped <= 0.003_130_8 {
        12.92 * clamped
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Headroom cap matching Apple's ImageIO default passed to `heifer::decode_hdr_with_options`.
#[cfg(feature = "heic")]
pub(crate) const HDR_MAX_HEADROOM: f32 = 4.0;

/// Returns whether `decode_srgb_rgba8` refused an HDR (PQ/HLG) transfer function that `heifer 0.10.2`
/// exposes through `decode_hdr_with_options`.
#[cfg(feature = "heic")]
pub(crate) fn is_hdr_transfer_error(error: &heifer::Error) -> bool {
    matches!(error, heifer::Error::Unsupported(message) if message.contains("HDR"))
}

/// Converts linear HDR pixels from `heifer::decode_hdr_with_options` into SDR sRGB RGBA8.
/// Used only when `decode_srgb_rgba8` reports a PQ/HLG transfer on `heifer 0.10.2`.
#[cfg(feature = "heic")]
pub(crate) fn hdr_to_srgb_rgba8(hdr: &heifer::HdrImage) -> Vec<u8> {
    let (pixels, _) = hdr.data.as_chunks::<3>();
    let peak = pixels
        .iter()
        .map(|px| px[0].max(px[1]).max(px[2]))
        .fold(0.0f32, f32::max);
    let mut rgba = Vec::with_capacity(hdr.width as usize * hdr.height as usize * 4);
    for px in pixels {
        let largest = px[0].max(px[1]).max(px[2]);
        let scale = if largest > 0.0 {
            tone_map_shoulder(largest, peak) / largest
        } else {
            0.0
        };
        rgba.push(linear_to_srgb_u8(px[0] * scale));
        rgba.push(linear_to_srgb_u8(px[1] * scale));
        rgba.push(linear_to_srgb_u8(px[2] * scale));
        rgba.push(255);
    }
    rgba
}

/// Decode any HEIF-family container to PNG bytes with heifer.
///
/// Decoded as interleaved sRGB RGBA (or tone-mapped from linear HDR on PQ/HLG),
/// then re-encoded as PNG so the result can flow through the existing OCR / image
/// pipeline without further special-casing.
#[cfg(feature = "heic")]
pub(crate) fn decode_heic_to_png(bytes: &[u8], limits: &SecurityLimits) -> Result<Vec<u8>> {
    use image::ImageEncoder;
    use image::codecs::png::PngEncoder;

    validate_heif_encoded_input_budget(bytes, limits)?;
    let (width, height) = heifer_image_size(bytes)?;
    validate_heif_decode_budget(width, height, bytes.len(), limits)?;
    let options = heifer_options(limits);
    let (decoded_width, decoded_height, packed) = match heifer::decode_srgb_rgba8(bytes, &options) {
        Ok(image) => (image.width, image.height, image.data),
        Err(ref err) if is_hdr_transfer_error(err) => {
            let hdr = heifer::decode_hdr_with_options(bytes, &options, HDR_MAX_HEADROOM)
                .map_err(|error| XbergError::parsing(format!("Failed to decode HDR HEIF image: {error}")))?;
            (hdr.width, hdr.height, hdr_to_srgb_rgba8(&hdr))
        }
        Err(error) => return Err(XbergError::parsing(format!("Failed to decode HEIF image: {error}"))),
    };
    if (decoded_width, decoded_height) != (width, height) {
        return Err(XbergError::parsing(format!(
            "HEIF decoded dimensions {decoded_width}x{decoded_height} do not match declared dimensions {width}x{height}",
        )));
    }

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
        assert_eq!(default.max_pixels, 100 * 1024 * 1024 / 4 / 4);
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
    fn heifer_rejects_image_exceeding_derived_pixel_budget() {
        let rgba = vec![128u8; 64 * 64 * 4];
        let encoded =
            heifer::encode_rgba8(64, 64, &rgba, &heifer::EncodeOptions::new()).expect("encode 64x64 synthetic HEIF");
        let min_decode_budget = 64 * 64 * 4 * 3 + encoded.len();
        let bounded = SecurityLimits {
            max_content_size: min_decode_budget + 1024,
            ..Default::default()
        };
        assert!(validate_heif_decode_budget(64, 64, encoded.len(), &bounded).is_ok());
        assert!(heifer_options(&bounded).max_pixels < 64 * 64);
        let error = decode_heic_to_png(&encoded, &bounded)
            .expect_err("heifer pixel cap must reject images exceeding max_content_size / 16");
        assert!(
            matches!(error, XbergError::Parsing { .. }),
            "unexpected error: {error:?}"
        );
        assert!(
            decode_heic_to_png(&encoded, &SecurityLimits::default()).is_ok(),
            "exact same HEIF must decode under default limits"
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
    fn heic_and_avif_decode_with_heifer() {
        let limits = SecurityLimits::default();
        for name in ["images/test.heic", "images/test.avif"] {
            let Some(bytes) = crate::utils::read_test_fixture(name) else {
                continue;
            };
            let options = heifer_options(&limits);
            let (exp_w, exp_h, exp_data) = match heifer::decode_srgb_rgba8(&bytes, &options) {
                Ok(image) => (image.width, image.height, image.data),
                Err(ref err) if is_hdr_transfer_error(err) => {
                    let hdr = heifer::decode_hdr_with_options(&bytes, &options, HDR_MAX_HEADROOM)
                        .expect("heifer decodes HDR fixture");
                    (hdr.width, hdr.height, hdr_to_srgb_rgba8(&hdr))
                }
                Err(error) => panic!("heifer decodes the fixture: {error}"),
            };
            let png = decode_heic_to_png(&bytes, &limits).expect("decode the fixture");
            let decoded = image::load_from_memory(&png).expect("PNG output").to_rgba8();
            assert_eq!(decoded.dimensions(), (exp_w, exp_h), "{name}");
            assert_eq!(decoded.as_raw(), &exp_data, "{name} must be heifer's pixels");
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
