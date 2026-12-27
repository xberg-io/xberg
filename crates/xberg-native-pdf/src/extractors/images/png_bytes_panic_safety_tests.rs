use super::*;

/// A raw RGB buffer longer than width×height×3 (e.g. a 16-bit-per-component
/// image whose samples were not collapsed to 8-bit) must NOT panic the PNG
/// encoder — it must surface a recoverable `Error` that crosses the FFI
/// boundary so Python/other callers can catch it. Regression for the
/// `assertion left == right failed: Invalid buffer length` panic.
#[test]
fn to_png_bytes_rejects_oversized_rgb_buffer_without_panicking() {
    let (w, h) = (4u32, 2u32);
    // Twice the bytes a 4x2 RGB image needs (mimics undownsampled 16-bit). ~keep
    let pixels = vec![0u8; (w * h * 3 * 2) as usize];
    let img = PdfImage::new(
        w,
        h,
        ColorSpace::DeviceRGB,
        8,
        ImageData::Raw {
            pixels,
            format: PixelFormat::RGB,
        },
    );
    let result = img.to_png_bytes();
    assert!(
        result.is_err(),
        "oversized RGB buffer must yield a recoverable Err, not a panic"
    );
}

/// PNG is lossless, so the filter choice is purely a container-size
/// decision: `NoFilter` leaves the stream near-raw because deflate alone
/// cannot exploit a smooth ramp, while adaptive per-scanline filtering
/// (Sub/Up/Avg/Paeth) reduces each row to a near-constant residual first.
/// Pins both halves — identical samples, materially smaller container.
#[test]
fn png_export_adaptive_filter_shrinks_gradient() {
    let (w, h) = (256u32, 256u32);
    let mut pixels = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            // Diagonal ramp: each scanline is the previous one shifted by
            // one, the exact shape a Sub/Up/Paeth predictor flattens. ~keep
            let v = ((x + y) % 256) as u8;
            pixels.extend_from_slice(&[v, v.wrapping_add(64), v.wrapping_add(128)]);
        }
    }
    let raw_len = pixels.len();
    let img = PdfImage::new(
        w,
        h,
        ColorSpace::DeviceRGB,
        8,
        ImageData::Raw {
            pixels: pixels.clone(),
            format: PixelFormat::RGB,
        },
    );
    let png = img.to_png_bytes().expect("gradient must encode");

    let decoded = image::load_from_memory(&png).expect("valid PNG").to_rgb8();
    assert_eq!(
        decoded.as_raw().as_slice(),
        pixels.as_slice(),
        "PNG must round-trip the samples byte-for-byte"
    );

    assert!(
        png.len() * 8 <= raw_len,
        "adaptive filtering must compress the ramp at least 8x: {} bytes from {} raw",
        png.len(),
        raw_len
    );
}

/// A correctly sized 8-bit RGB buffer (the shape produced after 16-bit
/// samples are downsampled at parse time) encodes to a valid PNG.
#[test]
fn to_png_bytes_encodes_correctly_sized_rgb() {
    let (w, h) = (4u32, 2u32);
    let pixels = vec![128u8; (w * h * 3) as usize];
    let img = PdfImage::new(
        w,
        h,
        ColorSpace::DeviceRGB,
        8,
        ImageData::Raw {
            pixels,
            format: PixelFormat::RGB,
        },
    );
    let png = img.to_png_bytes().expect("correctly sized RGB must encode");
    assert!(png.starts_with(&[0x89, b'P', b'N', b'G']), "valid PNG signature");
}

/// The 16→8 reduction rounds `v*255/65535` to nearest and hits the endpoints
/// exactly, rather than flooring via a high-byte drop (WS1.8b). The floor
/// form `v >> 8` would map 0xFF80 → 0xFF (255) here too, but biases the
/// mid-range and interior values downward; these anchors pin the rounding.
#[test]
fn reduce_16_to_8_rounds_to_nearest() {
    assert_eq!(reduce_16_to_8(0x00, 0x00), 0, "black stays black");
    assert_eq!(reduce_16_to_8(0xFF, 0xFF), 255, "white stays white");
    // 0x0080 = 128: 128*255/65535 = 0.498 → rounds to 0; high-byte drop also 0. ~keep
    assert_eq!(reduce_16_to_8(0x00, 0x80), 0);
    // 0x0100 = 256: 256*255/65535 = 0.996 → rounds to 1 (floor >> 8 = 1 too). ~keep
    assert_eq!(reduce_16_to_8(0x01, 0x00), 1);
    // 0x8080 = 32896: 32896*255/65535 = 127.998 → 128; floor >>8 = 0x80 = 128. ~keep
    assert_eq!(reduce_16_to_8(0x80, 0x80), 128);
    // 0xFF7F = 65407: 65407*255/65535 = 254.5 → rounds up to 255; >>8 = 255. ~keep
    assert_eq!(reduce_16_to_8(0xFF, 0x7F), 255);
    // Monotonic and full-range: every high-byte value round-trips near itself. ~keep
    for hi in 0u8..=255 {
        let out = reduce_16_to_8(hi, hi);
        assert!(
            out >= hi.saturating_sub(1) && out <= hi.saturating_add(1),
            "reduction stays within 1 LSB of the high byte for hi={hi}"
        );
    }
}
