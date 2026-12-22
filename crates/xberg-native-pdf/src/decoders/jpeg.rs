//! JPEG header inspection and full-frame decoding through `zune-jpeg`.
//!
//! Reduced-IDCT scaling (1/2, 1/4, 1/8) and lossless JPEG are not implemented by
//! `zune-jpeg` 0.5.15; the image budget's reduced decode and legacy-process
//! fallbacks still use `jpeg-decoder` where that coverage is required.

use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

/// JPEG frame process, from the SOF marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodingProcess {
    Baseline,
    ExtendedSequential,
    Progressive,
    Lossless,
    Other,
}

impl CodingProcess {
    /// Whether the frame uses a coding process only `jpeg-decoder` covers.
    pub(crate) fn needs_legacy_decoder(self) -> bool {
        matches!(self, Self::Lossless | Self::Other)
    }
}

/// The SOF fields JPEG decoding and image-budget admission need.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) precision: u8,
    pub(crate) components: usize,
    pub(crate) process: CodingProcess,
}

/// Read the first SOF marker without decoding tables or scan data.
pub(crate) fn frame(bytes: &[u8]) -> Option<Frame> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut position = 2;
    loop {
        if *bytes.get(position)? != 0xff {
            return None;
        }
        while bytes.get(position) == Some(&0xff) {
            position += 1;
        }
        let marker = *bytes.get(position)?;
        position += 1;
        if matches!(marker, 0x01 | 0xd0..=0xd7) {
            continue;
        }
        if matches!(marker, 0xd9 | 0xda) {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([*bytes.get(position)?, *bytes.get(position + 1)?]));
        if length < 2 {
            return None;
        }
        let payload = bytes.get(position + 2..position.checked_add(length)?)?;
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            let precision = *payload.first()?;
            let height = u32::from(u16::from_be_bytes([*payload.get(1)?, *payload.get(2)?]));
            let width = u32::from(u16::from_be_bytes([*payload.get(3)?, *payload.get(4)?]));
            let components = usize::from(*payload.get(5)?);
            if width == 0 || height == 0 || !(1..=4).contains(&components) {
                return None;
            }
            for index in 0..components {
                let factors = *payload.get(7 + index * 3)?;
                let (horizontal, vertical) = (factors >> 4, factors & 0x0f);
                if !(1..=4).contains(&horizontal) || !(1..=4).contains(&vertical) {
                    return None;
                }
            }
            let process = match marker {
                0xc0 => CodingProcess::Baseline,
                0xc1 => CodingProcess::ExtendedSequential,
                0xc2 => CodingProcess::Progressive,
                0xc3 | 0xc7 | 0xcb | 0xcf => CodingProcess::Lossless,
                _ => CodingProcess::Other,
            };
            return Some(Frame {
                width,
                height,
                precision,
                components,
                process,
            });
        }
        position = position.checked_add(length)?;
    }
}

/// The zune decoder options for one packed output colorspace.
pub(crate) fn decoder_options(output: ColorSpace) -> DecoderOptions {
    DecoderOptions::default()
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX))
        .jpeg_set_out_colorspace(output)
}

/// Decode this 8-bit DCT JPEG into `output`, matching the output component layout.
pub(crate) fn decode(bytes: &[u8], output: ColorSpace) -> Result<Vec<u8>, String> {
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), decoder_options(output));
    decoder.decode().map_err(|error| error.to_string())
}

/// Decode a grayscale frame to one native sample per pixel.
pub(crate) fn decode_grayscale(bytes: &[u8]) -> Result<Vec<u8>, String> {
    decode(bytes, ColorSpace::Luma)
}

/// Decode a color frame to interleaved RGB samples.
pub(crate) fn decode_rgb(bytes: &[u8]) -> Result<Vec<u8>, String> {
    decode(bytes, ColorSpace::RGB)
}

/// Decode a four-component frame to its raw C, M, Y, K DCT samples.
pub(crate) fn decode_cmyk_raw(bytes: &[u8]) -> Result<Vec<u8>, String> {
    decode(bytes, ColorSpace::CMYK)
}

/// Decode an Adobe YCCK JPEG's raw components and turn them into straight CMYK ink samples.
pub(crate) fn decode_ycck_to_straight_cmyk(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut samples = decode(bytes, ColorSpace::YCCK)?;
    if !samples.len().is_multiple_of(4) {
        return Err("YCCK JPEG decoded to a partial pixel".to_string());
    }
    let (pixels, _) = samples.as_chunks_mut::<4>();
    for chunk in pixels {
        let (red, green, blue) = ycbcr_to_rgb(chunk[0], chunk[1], chunk[2]);
        chunk[0] = 255 - red;
        chunk[1] = 255 - green;
        chunk[2] = 255 - blue;
    }
    Ok(samples)
}

/// Decode a frame `zune-jpeg` does not cover (lossless or another legacy process) with `jpeg-decoder`.
pub(crate) fn decode_legacy(bytes: &[u8]) -> Result<Vec<u8>, String> {
    jpeg_decoder::Decoder::new(bytes)
        .decode()
        .map_err(|error| error.to_string())
}

const FIXED_POINT_OFFSET: i32 = 20;
const HALF: i32 = (1 << FIXED_POINT_OFFSET) / 2;

/// ITU-R BT.601 conversion matching the fixed-point values `jpeg-decoder` used, so a YCCK
/// frame's straight CMYK samples keep the same rounding.
fn ycbcr_to_rgb(y: u8, cb: u8, cr: u8) -> (u8, u8, u8) {
    let y = i32::from(y) * (1 << FIXED_POINT_OFFSET) + HALF;
    let cb = i32::from(cb) - 128;
    let cr = i32::from(cr) - 128;
    let r = clamp_fixed_point(y + stbi_f2f(1.40200) * cr);
    let g = clamp_fixed_point(y - stbi_f2f(0.34414) * cb - stbi_f2f(0.71414) * cr);
    let b = clamp_fixed_point(y + stbi_f2f(1.77200) * cb);
    (r, g, b)
}

fn stbi_f2f(x: f32) -> i32 {
    (x * ((1 << FIXED_POINT_OFFSET) as f32) + 0.5) as i32
}

fn clamp_fixed_point(value: i32) -> u8 {
    (value >> FIXED_POINT_OFFSET).clamp(0, 255) as u8
}
