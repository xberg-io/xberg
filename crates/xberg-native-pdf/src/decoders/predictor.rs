//! PNG predictor implementations for PDF stream decoding.
//!
//! PDF streams can use PNG predictors (algorithms 10-15) to improve compression.
//! These predictors encode differences between adjacent pixels, which are then
//! reversed during decoding.

use crate::error::{Error, Result};

/// PNG predictor algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PngPredictor {
    /// No prediction (predictor 10)
    None = 10,
    /// Sub: each byte is the difference from the byte to its left (predictor 11)
    Sub = 11,
    /// Up: each byte is the difference from the byte above (predictor 12)
    Up = 12,
    /// Average: each byte is the difference from the average of left and above (predictor 13)
    Average = 13,
    /// Paeth: uses a complex predictor function (predictor 14)
    Paeth = 14,
    /// Optimum: PNG allows different predictor per row (predictor 15)
    Optimum = 15,
}

/// Decode parameters for stream decoders.
#[derive(Debug, Clone)]
pub struct DecodeParams {
    /// Predictor algorithm (1 = none, 2 = TIFF, 10-15 = PNG)
    pub predictor: i64,
    /// Number of columns (width in samples)
    pub columns: usize,
    /// Number of color components per sample (default 1)
    pub colors: usize,
    /// Bits per component (default 8)
    pub bits_per_component: usize,
}

impl Default for DecodeParams {
    fn default() -> Self {
        Self {
            predictor: 1,
            columns: 1,
            colors: 1,
            bits_per_component: 8,
        }
    }
}

impl DecodeParams {
    /// Calculate the number of bytes per row.
    pub fn bytes_per_row(&self) -> usize {
        // Each row has: 1 byte for predictor tag + (columns * colors * bits_per_component) / 8
        // For PNG predictors (10-15), we need to add 1 for the predictor byte ~keep
        let pixel_bytes = (self.columns * self.colors * self.bits_per_component).div_ceil(8);

        if self.predictor >= 10 {
            pixel_bytes + 1
        } else {
            pixel_bytes
        }
    }

    /// Calculate the number of bytes of actual pixel data per row (without predictor tag).
    pub fn pixel_bytes_per_row(&self) -> usize {
        (self.columns * self.colors * self.bits_per_component).div_ceil(8)
    }

    /// Calculate the number of bytes of actual pixel data per row, validating
    /// the dimensions first.
    ///
    /// `Columns`, `Colors`, and `BitsPerComponent` come straight from an
    /// attacker-controlled `/DecodeParms` dictionary (see
    /// `object.rs::extract_decode_params` and
    /// `xref.rs::extract_decode_params`), which cast `as_integer().unwrap_or(n)
    /// as usize` with no range checks — a declared `-1` silently becomes
    /// `usize::MAX`. This is the single point both construction sites funnel
    /// through before any row-sized `Vec` indexing or `chunks()` call, so it
    /// is where the guard belongs.
    ///
    /// Rejects:
    /// - any of the three fields being zero (a zero row size makes
    ///   `data.chunks(0)` panic downstream, since `usize::is_multiple_of(0)`
    ///   is vacuously true for empty data and so does not catch it)
    /// - a product that overflows `usize` (the `-1 as usize` case above, and
    ///   any other combination large enough to wrap)
    pub fn checked_pixel_bytes_per_row(&self) -> Result<usize> {
        if self.columns == 0 {
            return Err(Error::Decode("Predictor /Columns must be non-zero".to_string()));
        }
        if self.colors == 0 {
            return Err(Error::Decode("Predictor /Colors must be non-zero".to_string()));
        }
        if self.bits_per_component == 0 {
            return Err(Error::Decode(
                "Predictor /BitsPerComponent must be non-zero".to_string(),
            ));
        }

        let sample_bits = self
            .columns
            .checked_mul(self.colors)
            .and_then(|v| v.checked_mul(self.bits_per_component))
            .ok_or_else(|| {
                Error::Decode(format!(
                    "Predictor row size overflow: Columns={} * Colors={} * BitsPerComponent={} exceeds platform limits",
                    self.columns, self.colors, self.bits_per_component
                ))
            })?;

        Ok(sample_bits.div_ceil(8))
    }

    /// Calculate the total bytes per row (including the PNG predictor tag byte
    /// when `predictor >= 10`), validating the dimensions first.
    ///
    /// See [`DecodeParams::checked_pixel_bytes_per_row`] for what is rejected
    /// and why.
    pub fn checked_bytes_per_row(&self) -> Result<usize> {
        let pixel_bytes = self.checked_pixel_bytes_per_row()?;

        if self.predictor >= 10 {
            pixel_bytes
                .checked_add(1)
                .ok_or_else(|| Error::Decode("Predictor row size overflow: PNG tag byte".to_string()))
        } else {
            Ok(pixel_bytes)
        }
    }
}

/// CCITT Group 3/4 Fax decode parameters.
///
/// PDF Spec: ISO 32000-1:2008, Section 7.4.6 - CCITTFaxDecode Filter Parameters
#[derive(Debug, Clone, PartialEq)]
pub struct CcittParams {
    /// Group indicator:
    ///  <0 = Group 4 (pure 2D)
    ///  0 = Group 3 (1-D)
    ///  >0 = Group 3 (2-D with specified K)
    pub k: i64,
    /// Image width in pixels (must match /Columns in DecodeParms)
    pub columns: u32,
    /// Image height in pixels (optional)
    pub rows: Option<u32>,
    /// Pixel interpretation:
    /// false = white is 0, black is 1 (PDF default)
    /// true = white is 1, black is 0 (inverted)
    pub black_is_1: bool,
    /// Include End-of-Line code
    pub end_of_line: bool,
    /// Align compressed data to byte boundaries
    pub encoded_byte_align: bool,
    /// Include Return-to-Control (RTC) code
    /// true = RTC code at end (default)
    /// false = no RTC code
    pub end_of_block: bool,
}

impl Default for CcittParams {
    fn default() -> Self {
        Self {
            k: 0,
            columns: 1,
            rows: None,
            black_is_1: false,
            end_of_line: false,
            encoded_byte_align: false,
            end_of_block: true,
        }
    }
}

impl CcittParams {
    /// Check if this is Group 4 encoding (`K < 0`).
    pub fn is_group_4(&self) -> bool {
        self.k < 0
    }

    /// Check if this is Group 3 encoding
    pub fn is_group_3(&self) -> bool {
        self.k >= 0
    }
}

/// Apply PNG predictor decoding to data.
///
/// PNG predictors encode differences between pixels. This function reverses
/// the prediction to restore the original data.
///
/// # Arguments
///
/// * `data` - The predictor-encoded data
/// * `params` - Decode parameters specifying predictor type and dimensions
///
/// # Returns
///
/// The decoded data with predictors reversed, or an error if decoding fails.
pub fn decode_predictor(data: &[u8], params: &DecodeParams) -> Result<Vec<u8>> {
    decode_predictor_owned(data.to_vec(), params)
}

/// [`decode_predictor`] over a buffer the caller no longer needs, decoding in place.
pub(crate) fn decode_predictor_owned(data: Vec<u8>, params: &DecodeParams) -> Result<Vec<u8>> {
    match params.predictor {
        1 => Ok(data),
        2 => decode_tiff_predictor(data, params),
        10..=15 => decode_png_predictor(data, params),
        _ => Err(Error::Decode(format!("Unsupported predictor: {}", params.predictor))),
    }
}

/// Decode TIFF Predictor 2.
///
/// Each sample is the difference from the same component of the previous pixel in its row
/// (ISO 32000-1 §7.4.4.3, TIFF 6.0 §14). Arithmetic runs at the real bit depth: bytes for 8-bit
/// components, big-endian 16-bit values for 16-bit components, and packed samples modulo
/// 2^bits for 1, 2 and 4-bit components. Rows are independent; padding bits at the end of a
/// sub-byte row are kept as they are.
fn decode_tiff_predictor(mut output: Vec<u8>, params: &DecodeParams) -> Result<Vec<u8>> {
    let bytes_per_row = params.checked_pixel_bytes_per_row()?;
    let colors = params.colors;
    let bits = params.bits_per_component;

    if !matches!(bits, 1 | 2 | 4 | 8 | 16) {
        return Err(Error::Decode(format!(
            "TIFF predictor does not support /BitsPerComponent {bits}"
        )));
    }

    if !output.len().is_multiple_of(bytes_per_row) {
        return Err(Error::Decode(format!(
            "Data length {} is not a multiple of row size {}",
            output.len(),
            bytes_per_row
        )));
    }

    // `checked_pixel_bytes_per_row` proved columns * colors does not overflow.
    let samples_per_row = params.columns * colors;

    for row in output.chunks_exact_mut(bytes_per_row) {
        match bits {
            8 => {
                for i in colors..samples_per_row {
                    row[i] = row[i].wrapping_add(row[i - colors]);
                }
            }
            16 => {
                for i in colors..samples_per_row {
                    let left = u16::from_be_bytes([row[2 * (i - colors)], row[2 * (i - colors) + 1]]);
                    let delta = u16::from_be_bytes([row[2 * i], row[2 * i + 1]]);
                    row[2 * i..2 * i + 2].copy_from_slice(&delta.wrapping_add(left).to_be_bytes());
                }
            }
            _ => {
                let mask = (1u8 << bits) - 1;
                let sample = |row: &[u8], index: usize| {
                    let bit = index * bits;
                    (row[bit / 8] >> (8 - bits - bit % 8)) & mask
                };
                for i in colors..samples_per_row {
                    let sum = sample(row, i).wrapping_add(sample(row, i - colors)) & mask;
                    let bit = i * bits;
                    let shift = 8 - bits - bit % 8;
                    row[bit / 8] = (row[bit / 8] & !(mask << shift)) | (sum << shift);
                }
            }
        }
    }

    Ok(output)
}

/// Decode PNG predictors (10-15) in place.
///
/// PNG predictors can vary per row (when using predictor 15).
/// Each row starts with a predictor tag byte indicating which algorithm to use.
///
/// Row `r` is read from `r * bytes_per_row + 1` and written to `r * pixel_bytes`; the write
/// offset never passes the read offset, so the decoded raster compacts into the input buffer and
/// the previous decoded row stays addressable for the Up, Average and Paeth filters.
fn decode_png_predictor(mut data: Vec<u8>, params: &DecodeParams) -> Result<Vec<u8>> {
    let bytes_per_row = params.checked_bytes_per_row()?;
    let pixel_bytes = params.checked_pixel_bytes_per_row()?;

    // A truncated stream ends in a partial row: keep the samples it holds, as pdfium and pdf.js do.
    // A lone tag byte holds none. ~keep
    let full_rows = data.len() / bytes_per_row;
    // With no full row, nothing shows that the declared width is the real one. ~keep
    if full_rows == 0 && !data.is_empty() {
        return Err(Error::Decode(format!(
            "PNG predictor data is shorter than one row of {bytes_per_row} bytes"
        )));
    }
    let tail_samples = (data.len() % bytes_per_row).saturating_sub(1);
    let row_count = full_rows + usize::from(tail_samples > 0);
    // Bytes per complete pixel, at least one (PNG spec, filter algorithms). ~keep
    let bpp = params
        .colors
        .saturating_mul(params.bits_per_component)
        .div_ceil(8)
        .max(1);

    for row_idx in 0..row_count {
        let read_start = row_idx * bytes_per_row;
        let write_start = row_idx * pixel_bytes;
        let up_start = write_start.wrapping_sub(pixel_bytes);

        // PDF 32000-1:2008 §7.4.4.4: when PNG predictors (10-15) are used on
        // encoding, every row of the filtered data carries an explicit tag
        // byte identifying the per-row algorithm. For decoding, that per-row
        // tag is authoritative regardless of whether /Predictor is 10, 11,
        // 12, 13, 14, or 15 — the numeric /Predictor only signals encoder
        // intent. Honouring the declared predictor instead of the per-row
        // tag byte produces cascade noise on producers that emit tag 0
        // (None) under a non-10 /Predictor value, which the spec permits. ~keep
        let predictor_tag = data[read_start];
        if predictor_tag > 4 {
            return Err(Error::Decode(format!("Invalid PNG predictor tag: {}", predictor_tag)));
        }

        let row_len = if row_idx < full_rows { pixel_bytes } else { tail_samples };
        for i in 0..row_len {
            let byte = data[read_start + 1 + i];
            let left = if i >= bpp { data[write_start + i - bpp] } else { 0 };
            let up = if row_idx > 0 { data[up_start + i] } else { 0 };
            let decoded = match predictor_tag {
                0 => byte,
                1 => byte.wrapping_add(left),
                2 => byte.wrapping_add(up),
                3 => byte.wrapping_add(((left as u16 + up as u16) / 2) as u8),
                _ => {
                    let up_left = if row_idx > 0 && i >= bpp {
                        data[up_start + i - bpp]
                    } else {
                        0
                    };
                    byte.wrapping_add(paeth_predictor(left as i16, up as i16, up_left as i16) as u8)
                }
            };
            data[write_start + i] = decoded;
        }
    }

    data.truncate(full_rows * pixel_bytes + tail_samples);
    Ok(data)
}

/// Paeth predictor function from PNG specification.
fn paeth_predictor(a: i16, b: i16, c: i16) -> i16 {
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();

    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_no_predictor() {
        let data = b"Hello, World!";
        let params = DecodeParams {
            predictor: 1,
            ..Default::default()
        };

        let result = decode_predictor(data, &params).unwrap();
        assert_eq!(result, data);
    }

    #[test]
    fn test_png_up_predictor() {
        let params = DecodeParams {
            predictor: 12,
            columns: 5,
            colors: 1,
            bits_per_component: 8,
        };

        // Encoded data: predictor tag (2 for Up) + encoded bytes ~keep
        let encoded = vec![2, 10, 20, 30, 40, 50, 2, 5, 5, 5, 5, 5];

        let result = decode_predictor(&encoded, &params).unwrap();

        assert_eq!(result, vec![10, 20, 30, 40, 50, 15, 25, 35, 45, 55]);
    }

    #[test]
    fn test_bytes_per_row_calculation() {
        let params = DecodeParams {
            predictor: 12,
            columns: 5,
            colors: 1,
            bits_per_component: 8,
        };

        assert_eq!(params.bytes_per_row(), 6);
        assert_eq!(params.pixel_bytes_per_row(), 5);
    }

    #[test]
    fn test_decode_params_default() {
        let params = DecodeParams::default();
        assert_eq!(params.predictor, 1);
        assert_eq!(params.columns, 1);
        assert_eq!(params.colors, 1);
        assert_eq!(params.bits_per_component, 8);
    }

    #[test]
    fn negative_k_values_select_group_4() {
        let params = CcittParams {
            k: -2,
            ..Default::default()
        };
        assert!(params.is_group_4());
        assert!(!params.is_group_3());
    }

    /// A producer may declare `/Predictor 12` and still write tag 0 (None)
    /// on every row. The per-row tag is authoritative for decoding, so
    /// rows must be copied verbatim even when the declared /Predictor
    /// nominally says Up.
    #[test]
    fn test_png_predictor_12_respects_per_row_tag_none() {
        let params = DecodeParams {
            predictor: 12,
            columns: 5,
            colors: 1,
            bits_per_component: 8,
        };
        let encoded = vec![0, 10, 20, 30, 40, 50, 0, 11, 21, 31, 41, 51];
        let result = decode_predictor(&encoded, &params).unwrap();
        assert_eq!(result, vec![10, 20, 30, 40, 50, 11, 21, 31, 41, 51]);
    }

    /// Straightforward two-buffer PNG decode, the oracle for the in-place decoder.
    fn reference_png_decode(data: &[u8], row_len: usize, pixel_bytes: usize, bpp: usize) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        for (row, chunk) in data.chunks(row_len).enumerate() {
            let start = out.len();
            for (i, &byte) in chunk[1..].iter().enumerate() {
                let left = if i >= bpp { out[start + i - bpp] as i16 } else { 0 };
                let up = if row > 0 {
                    out[start - pixel_bytes + i] as i16
                } else {
                    0
                };
                let up_left = if row > 0 && i >= bpp {
                    out[start - pixel_bytes + i - bpp] as i16
                } else {
                    0
                };
                let add = match chunk[0] {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => (left + up) / 2,
                    _ => paeth_predictor(left, up, up_left),
                };
                out.push(byte.wrapping_add(add as u8));
            }
        }
        out
    }

    #[test]
    fn png_predictor_in_place_matches_two_buffer_reference() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for (columns, colors, bits) in [(7usize, 1usize, 8usize), (5, 3, 8), (6, 4, 8), (9, 1, 4), (4, 3, 16)] {
            let params = DecodeParams {
                predictor: 15,
                columns,
                colors,
                bits_per_component: bits,
            };
            let pixel_bytes = params.pixel_bytes_per_row();
            let row_len = pixel_bytes + 1;
            let bpp = (colors * bits).div_ceil(8).max(1);
            let rows = 13;
            let mut encoded = Vec::new();
            for row in 0..rows {
                encoded.push((row % 5) as u8);
                encoded.extend((0..pixel_bytes).map(|_| next() as u8));
            }
            let expected = reference_png_decode(&encoded, row_len, pixel_bytes, bpp);
            assert_eq!(expected.len(), rows * pixel_bytes);
            assert_eq!(
                decode_predictor(&encoded, &params).unwrap(),
                expected,
                "{columns}x{colors}x{bits}"
            );
        }
    }

    /// Mixed per-row tags (None on row 0, Up on row 1) under a single
    /// declared /Predictor 12 must still decode correctly. The PDF spec
    /// allows the encoder to pick a different PNG filter per row.
    #[test]
    fn test_png_predictor_12_mixed_per_row_tags() {
        let params = DecodeParams {
            predictor: 12,
            columns: 5,
            colors: 1,
            bits_per_component: 8,
        };
        let encoded = vec![0, 10, 20, 30, 40, 50, 2, 5, 5, 5, 5, 5];
        let result = decode_predictor(&encoded, &params).unwrap();
        assert_eq!(result, vec![10, 20, 30, 40, 50, 15, 25, 35, 45, 55]);
    }

    /// 4-bit-per-component indexed image row decodes by byte; predictor
    /// framing operates at byte granularity regardless of sub-byte sample
    /// packing. Two 710-pixel 4bpc rows → 355 bytes each + 1 tag byte.
    #[test]
    fn test_png_predictor_12_4bpc_tag_none() {
        let params = DecodeParams {
            predictor: 12,
            columns: 710,
            colors: 1,
            bits_per_component: 4,
        };
        assert_eq!(params.pixel_bytes_per_row(), 355);
        assert_eq!(params.bytes_per_row(), 356);

        let mut encoded = Vec::with_capacity(356 * 2);
        encoded.push(0);
        encoded.extend(std::iter::repeat_n(0xFFu8, 355));
        encoded.push(0);
        encoded.extend(std::iter::repeat_n(0xFFu8, 355));

        let result = decode_predictor(&encoded, &params).unwrap();
        // Both rows are pure 0xFF; an Up-cascade on row 1 would wrap to
        // 0xFE (0xFF + 0xFF). The per-row tag=None must suppress that. ~keep
        assert_eq!(result.len(), 710);
        assert!(result.iter().all(|&b| b == 0xFF));
    }

    /// PNG filters predict from the corresponding byte of the previous pixel, which for 16-bit
    /// samples is two bytes back (RFC 2083 §6: bpp = ceil(colors * bits / 8)), not `colors`.
    #[test]
    fn test_png_sub_predictor_16bpc_uses_two_byte_pixels() {
        let params = DecodeParams {
            predictor: 11,
            columns: 2,
            colors: 1,
            bits_per_component: 16,
        };
        // Samples 0x0102, 0x0304 Sub-filtered against the previous pixel's bytes. ~keep
        let encoded = vec![1, 0x01, 0x02, 0x02, 0x02];
        assert_eq!(decode_predictor(&encoded, &params).unwrap(), vec![1, 2, 3, 4]);
    }

    /// Three 4-bit components pack one pixel into 1.5 bytes, so the filter distance rounds up to
    /// two bytes rather than the three `colors` would give.
    #[test]
    fn test_png_sub_predictor_sub_byte_rgb_rounds_bpp_up() {
        let params = DecodeParams {
            predictor: 11,
            columns: 2,
            colors: 3,
            bits_per_component: 4,
        };
        let encoded = vec![1, 0x10, 0x20, 0x30];
        assert_eq!(decode_predictor(&encoded, &params).unwrap(), vec![0x10, 0x20, 0x40]);
    }

    /// One- and two-bit samples with several colors still pack a pixel into under a byte, so the
    /// filter distance is one byte, not `colors`.
    #[test]
    fn test_png_sub_predictor_sub_byte_multi_color_uses_one_byte_pixels() {
        let one_bit_rgb = DecodeParams {
            predictor: 11,
            columns: 8,
            colors: 3,
            bits_per_component: 1,
        };
        // Each byte adds the decoded byte before it: 0x10, 0x10 + 0x20, 0x30 + 0x30. ~keep
        let encoded = vec![1, 0x10, 0x20, 0x30];
        assert_eq!(
            decode_predictor(&encoded, &one_bit_rgb).unwrap(),
            vec![0x10, 0x30, 0x60]
        );

        let two_bit_pairs = DecodeParams {
            predictor: 11,
            columns: 4,
            colors: 2,
            bits_per_component: 2,
        };
        let encoded = vec![1, 0x05, 0x07];
        assert_eq!(decode_predictor(&encoded, &two_bit_pairs).unwrap(), vec![0x05, 0x0C]);
    }

    /// Average over 16-bit samples takes the left byte two bytes back. Row 1, bytes 2 and 3:
    /// 3 + (6 + 30) / 2 = 21 and 4 + (12 + 40) / 2 = 30.
    #[test]
    fn test_png_average_predictor_16bpc_uses_two_byte_pixels() {
        let params = DecodeParams {
            predictor: 15,
            columns: 2,
            colors: 1,
            bits_per_component: 16,
        };
        let encoded = vec![0, 10, 20, 30, 40, 3, 1, 2, 3, 4];
        assert_eq!(
            decode_predictor(&encoded, &params).unwrap(),
            vec![10, 20, 30, 40, 6, 12, 21, 30]
        );
    }

    /// Paeth over 16-bit samples reads left and upper-left two bytes back. Row 1, byte 2: left 11,
    /// up 10, upper-left 10 give p = 11, nearest the left, so 3 + 11 = 14.
    #[test]
    fn test_png_paeth_predictor_16bpc_uses_two_byte_pixels() {
        let params = DecodeParams {
            predictor: 15,
            columns: 2,
            colors: 1,
            bits_per_component: 16,
        };
        let encoded = vec![0, 10, 20, 10, 20, 4, 1, 2, 3, 4];
        assert_eq!(
            decode_predictor(&encoded, &params).unwrap(),
            vec![10, 20, 10, 20, 11, 22, 14, 26]
        );
    }

    fn tiff_params(columns: usize, colors: usize, bits_per_component: usize) -> DecodeParams {
        DecodeParams {
            predictor: 2,
            columns,
            colors,
            bits_per_component,
        }
    }

    #[test]
    fn test_tiff_predictor_8bit_rgb_steps_by_component() {
        // Row 1: (10,20,30) then +(1,2,3), +(255,255,255) wraps. Row 2 starts fresh.
        let encoded = [10, 20, 30, 1, 2, 3, 255, 255, 255, 5, 6, 7, 1, 1, 1, 1, 1, 1];
        assert_eq!(
            decode_predictor(&encoded, &tiff_params(3, 3, 8)).unwrap(),
            vec![10, 20, 30, 11, 22, 33, 10, 21, 32, 5, 6, 7, 6, 7, 8, 7, 8, 9]
        );
    }

    #[test]
    fn test_tiff_predictor_16bit_gray_carries_across_byte_pair() {
        // 0x00FF + 0x0001 = 0x0100 (carry into the high byte); 0x0100 + 0xFFFF wraps to 0x00FF.
        let encoded = [0x00, 0xFF, 0x00, 0x01, 0xFF, 0xFF];
        assert_eq!(
            decode_predictor(&encoded, &tiff_params(3, 1, 16)).unwrap(),
            vec![0x00, 0xFF, 0x01, 0x00, 0x00, 0xFF]
        );
    }

    #[test]
    fn test_tiff_predictor_16bit_rgb_steps_by_component() {
        let encoded = [
            0x01, 0x00, 0x02, 0x00, 0x03, 0x00, // pixel 0
            0x00, 0xFF, 0x00, 0x01, 0xFF, 0xFF, // deltas
        ];
        assert_eq!(
            decode_predictor(&encoded, &tiff_params(2, 3, 16)).unwrap(),
            vec![0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x01, 0xFF, 0x02, 0x01, 0x02, 0xFF]
        );
    }

    #[test]
    fn test_tiff_predictor_1bit_gray_accumulates_modulo_two() {
        // Samples 1,1,0,1,1,1,0,1 become running XOR 1,0,0,1,0,1,1,0.
        assert_eq!(
            decode_predictor(&[0b1101_1101], &tiff_params(8, 1, 1)).unwrap(),
            vec![0b1001_0110]
        );
    }

    #[test]
    fn test_tiff_predictor_2bit_gray_accumulates_modulo_four() {
        // 1,3,2,3 -> 1, (3+1)%4=0, (2+0)%4=2, (3+2)%4=1. ~keep
        assert_eq!(
            decode_predictor(&[0b01_11_10_11], &tiff_params(4, 1, 2)).unwrap(),
            vec![0b01_00_10_01]
        );
    }

    #[test]
    fn test_tiff_predictor_4bit_gray_accumulates_modulo_sixteen() {
        // 0xF,0x2,0x3 -> 0xF, (2+F)%16=1, (3+1)=4; the padding nibble stays 0. ~keep
        assert_eq!(
            decode_predictor(&[0xF2, 0x30], &tiff_params(3, 1, 4)).unwrap(),
            vec![0xF1, 0x40]
        );
    }

    #[test]
    fn test_tiff_predictor_4bit_two_components_step_by_component() {
        // Pixels (1,2) (3,4) (F,F): components accumulate independently -> (1,2) (4,6) (3,5). ~keep
        assert_eq!(
            decode_predictor(&[0x12, 0x34, 0xFF], &tiff_params(3, 2, 4)).unwrap(),
            vec![0x12, 0x46, 0x35]
        );
    }

    #[test]
    fn test_tiff_predictor_sub_byte_rows_are_independent() {
        // 3 columns of 2-bit gray = 6 bits, 2 padding bits per row.
        assert_eq!(
            decode_predictor(&[0b01_01_01_00, 0b10_10_10_11], &tiff_params(3, 1, 2)).unwrap(),
            vec![0b01_10_11_00, 0b10_00_10_11]
        );
    }

    #[test]
    fn test_tiff_predictor_truncated_final_row_fails_closed_without_panic() {
        for params in [tiff_params(3, 3, 8), tiff_params(2, 1, 16), tiff_params(8, 1, 4)] {
            let row = params.checked_pixel_bytes_per_row().unwrap();
            let data = vec![1u8; row + row - 1];
            assert!(decode_predictor(&data, &params).is_err());
            assert!(decode_predictor(&data[..1], &params).is_err());
        }
    }

    #[test]
    fn test_tiff_predictor_rejects_degenerate_and_unsupported_params() {
        assert!(decode_predictor(&[0; 4], &tiff_params(0, 1, 8)).is_err());
        assert!(decode_predictor(&[0; 4], &tiff_params(4, 0, 8)).is_err());
        assert!(decode_predictor(&[0; 4], &tiff_params(4, 1, 0)).is_err());
        assert!(decode_predictor(&[0; 4], &tiff_params(usize::MAX, 2, 8)).is_err());
        assert!(decode_predictor(&[0; 4], &tiff_params(4, 1, 3)).is_err());
    }
}
