//! HEIF images coded with AVC (H.264): the `avc1` items of `.avcs` and other HEIF files.
//!
//! heifer reads the container but decodes only HEVC, AV1 and uncompressed items, so this module
//! takes an `avc1` primary item, decodes its progressive IDR picture with the pure-Rust `rust_h264`, and
//! applies the colour matrix and the crop, rotation and mirror properties of the item.
//!
//! The decoder reads 8- and 10-bit monochrome, 4:2:0 and 4:2:2 pictures. Alpha items are not read,
//! and PQ and HLG pictures are refused because they would need tone mapping. Interlaced pictures are
//! refused too: a still image has no use for fields, and they need more reference storage.

use heifer_isobmff::boxes::{ColorInfo, ConstructionMethod, Property};
use heifer_isobmff::{FourCC, HeifFile};
use image::{RgbaImage, imageops};
use rust_h264::decoder::{
    ChromaFormat, Frame, InputLimitedDecodeError, MacroblockDecodeError, PictureLimitedDecodeError,
    ProgressiveIdrDecodeError, ProgressiveIdrDecoder,
};
use rust_h264::nal::{AvccConfig, NalUnit, NalUnitType, SpsInfo, parse_avcc, parse_avcc_config, parse_sps_info};

use crate::error::{Result, XbergError};
use crate::extraction::image_decode::{ImageDecodeBudget, image_dimension_error};
use crate::security::{SecurityError, SecurityLimits};

/// Pixels of a macroblock, which is 16 pixels wide and high.
const MACROBLOCK_PIXELS: u64 = 256;
/// An 8K picture with one slice per macroblock row holds about 270 slices.
const MAX_SLICES: usize = 512;
/// Keep the existing HEIF preflight ceiling on the repeated picture traversals of continuations.
const MAX_CONTINUATION_MACROBLOCKS: u64 = 1 << 20;
/// Includes non-picture sample units and the separate SPS and PPS lists in avcC.
const MAX_SAMPLE_NALS: usize = 1024;
const MAX_CONFIG_NALS: usize = 31 + 255;
/// The pinned decoder's SPS metadata probe pads its reader by 128 bytes and can retain up to
/// 255 signed picture-order offsets. Round the offset vector reservation to 256 elements.
const SPS_PROBE_OVERHEAD: u64 = 128 + 256 * std::mem::size_of::<i32>() as u64;
/// MIAF allows one `clap`, one `irot` and one `imir` per item. Each one copies the image.
const MAX_TRANSFORMS: usize = 3;
/// `transfer_characteristics` or `matrix_coefficients` of a file that does not name them.
const UNSPECIFIED: u16 = 2;

fn invalid(reason: impl std::fmt::Display) -> XbergError {
    XbergError::parsing(format!("Failed to decode AVC image in HEIF container: {reason}"))
}

fn container_error(error: heifer_isobmff::Error) -> XbergError {
    invalid(error)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transform {
    Crop {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    /// Quarter turns, anti-clockwise.
    Rotate(u8),
    FlipVertical,
    FlipHorizontal,
}

/// The part of a colour description (H.273) that the conversion reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Coding {
    transfer: u16,
    matrix: u16,
    full_range: bool,
}

/// How to turn YCbCr samples into RGB.
#[derive(Debug, Clone, Copy, PartialEq)]
struct YcbcrMatrix {
    kr: f32,
    kb: f32,
    full_range: bool,
}

/// The AVC-coded primary image of a HEIF file.
#[derive(Debug)]
pub(crate) struct AvcPicture<'a> {
    file: HeifFile<'a>,
    config_index: usize,
    /// Size before the transforms (`ispe`).
    size: (u32, u32),
    displayed_size: (u32, u32),
    transforms: Vec<Transform>,
    /// Colour description of the container (`nclx`).
    coding: Option<Coding>,
}

impl AvcPicture<'_> {
    /// The size after crop, rotation and mirror.
    pub(crate) fn displayed_size(&self) -> (u32, u32) {
        self.displayed_size
    }

    fn config(&self) -> Result<&[u8]> {
        match self.file.properties.get(self.config_index) {
            Some(Property::Unknown(_, bytes)) => Ok(bytes),
            _ => Err(invalid("missing `avcC` property")),
        }
    }

    /// Bound direct extents before asking the parser to borrow or concatenate them.
    fn encoded_charge(&self, config_len: usize) -> Result<u64> {
        let file_size = self.file.file_size();
        let loc = self
            .file
            .primary_item()
            .map_err(container_error)?
            .location
            .as_ref()
            .ok_or_else(|| invalid("the image has no data location"))?;
        if !matches!(
            loc.construction_method,
            ConstructionMethod::File | ConstructionMethod::Idat
        ) {
            return Err(invalid("AVC item data must use direct extents"));
        }
        let payload_size = loc
            .extents
            .iter()
            .try_fold(0u64, |total, extent| {
                // For idat the full file is an upper bound; item_data checks the actual box.
                let available = file_size.checked_sub(extent.offset)?;
                let length = if extent.length == 0 { available } else { extent.length };
                (length <= available).then_some(())?;
                total.checked_add(length)
            })
            .filter(|&total| total != 0 && total <= file_size)
            .ok_or_else(|| invalid("invalid AVC image data extents"))?;
        let concat_bytes = if loc.extents.len() > 1 { payload_size } else { 0 };
        let extent_bytes = if loc.extents.len() > 1 {
            (loc.extents.len() as u64)
                .checked_mul(std::mem::size_of::<&[u8]>() as u64)
                .ok_or_else(|| invalid("AVC extent size overflow"))?
        } else {
            0
        };
        // The parser copies every property that it does not know, used by an item or not. ~keep
        let properties = &self.file.properties;
        let config_bytes = properties
            .iter()
            .map(|property| match property {
                Property::Unknown(_, bytes) | Property::Color(ColorInfo::Icc(bytes)) => bytes.len(),
                _ => 0,
            })
            .chain([std::mem::size_of_val(properties.as_slice())])
            .try_fold(config_len as u64, |total, bytes| total.checked_add(bytes as u64))
            .ok_or_else(|| invalid("AVC configuration size overflow"))?;
        let nal_index_bytes = (MAX_CONFIG_NALS + 4) as u64 * std::mem::size_of::<NalUnit<'_>>() as u64;
        // AVCC owns at most one sample RBSP at a time. The SPS metadata probe is called outside
        // decoder admission, so its temporary reader and offsets need a separate reservation.
        let codec_input_bytes = payload_size
            .checked_add(payload_size.max(config_len as u64))
            .and_then(|bytes| bytes.checked_add(SPS_PROBE_OVERHEAD))
            .and_then(|bytes| bytes.checked_add(nal_index_bytes))
            .ok_or_else(|| invalid("AVC encoded size overflow"))?;
        [config_bytes, concat_bytes, codec_input_bytes.max(extent_bytes)]
            .into_iter()
            .try_fold(file_size, u64::checked_add)
            .ok_or_else(|| invalid("AVC encoded size overflow"))
    }

    fn payload(&self, encoded_bytes: u64, limits: &SecurityLimits) -> Result<std::borrow::Cow<'_, [u8]>> {
        ImageDecodeBudget::from_security_limits(limits).validate(self.size.0, self.size.1, encoded_bytes)?;
        self.file.item_data(self.file.primary_id).map_err(container_error)
    }

    /// Decode to opaque RGBA8 pixels. The budget covers the encoded material, and with it the
    /// coded size that the bitstream declares, which can be larger than the size in the container.
    pub(crate) fn decode_rgba8(&self, limits: &SecurityLimits) -> Result<RgbaImage> {
        if let Some(coding) = self.coding {
            ycbcr_matrix(coding)?;
        }
        let config_bytes = self.config()?;
        let encoded_bytes = self.encoded_charge(config_bytes.len())?;
        let payload = self.payload(encoded_bytes, limits)?;
        let config = parse_avcc_config(config_bytes).map_err(invalid)?;
        let sps = sequence_parameters(&config)?;
        validate_conversion_budget(&sps, encoded_bytes, limits)?;
        let frame = decode_picture(&config, &sps, &payload, encoded_bytes, limits)?;
        drop(payload);
        let matrix = ycbcr_matrix(resolve_coding(self.coding, &sps))?;
        let mut image = frame_to_rgba(&frame, self.size, matrix)?;
        drop(frame);
        for transform in &self.transforms {
            image = match *transform {
                Transform::Crop { x, y, width, height } => imageops::crop_imm(&image, x, y, width, height).to_image(),
                Transform::Rotate(1) => imageops::rotate270(&image),
                Transform::Rotate(2) => imageops::rotate180(&image),
                Transform::Rotate(3) => imageops::rotate90(&image),
                Transform::Rotate(_) => image,
                Transform::FlipVertical => imageops::flip_vertical(&image),
                Transform::FlipHorizontal => imageops::flip_horizontal(&image),
            };
        }
        Ok(image)
    }
}

/// The sequence parameters of an item. An item is one picture, so all its sets must agree.
fn sequence_parameters(config: &AvccConfig<'_>) -> Result<SpsInfo> {
    let mut sets = config.sps_nals.iter().map(|unit| parse_sps_info(unit).map_err(invalid));
    let first = sets.next().ok_or_else(|| invalid("missing sequence parameter set"))??;
    for other in sets {
        if other? != first {
            return Err(invalid("the sequence parameter sets differ"));
        }
    }
    if !first.progressive {
        return Err(invalid("interlaced pictures are not supported"));
    }
    Ok(first)
}

/// Decode the only picture of an item.
fn decode_picture(
    config: &AvccConfig<'_>,
    sps: &SpsInfo,
    data: &[u8],
    encoded_bytes: u64,
    limits: &SecurityLimits,
) -> Result<Frame> {
    let (width, height) = (sps.coded_width, sps.coded_height);
    ImageDecodeBudget::from_security_limits(limits).validate(width, height, encoded_bytes)?;
    let outside = usize::try_from(encoded_bytes).map_err(invalid)?;
    let storage = limits
        .max_content_size
        .checked_sub(outside)
        .ok_or_else(|| image_dimension_error(width, height, encoded_bytes, limits.max_content_size as u64))?;
    validate_single_picture(data, config.length_size, macroblocks(sps))?;

    let rbsp_bytes = config
        .sps_nals
        .iter()
        .chain(&config.pps_nals)
        .try_fold(data.len(), |bytes, unit| bytes.checked_add(unit.rbsp.len()))
        .ok_or_else(|| invalid("AVC RBSP size overflow"))?;
    let mut decoder = ProgressiveIdrDecoder::new(
        limits.max_iterations,
        storage,
        MAX_CONFIG_NALS + MAX_SAMPLE_NALS,
        rbsp_bytes,
    );
    let decode_error = |error| map_decoder_error(error, sps, encoded_bytes, limits);
    for unit in config.sps_nals.iter().chain(&config.pps_nals) {
        decoder.decode_nal(unit).map_err(decode_error)?;
    }
    let mut rest = data;
    while !rest.is_empty() {
        let (framed, next) = next_avcc_unit(rest, config.length_size)?;
        rest = next;
        for unit in parse_avcc(framed, config.length_size) {
            if unit.nal_unit_type == NalUnitType::Sps && parse_sps_info(&unit).map_err(invalid)? != *sps {
                return Err(invalid("the sequence parameter sets differ"));
            }
            decoder.decode_nal(&unit).map_err(decode_error)?;
        }
    }
    decoder.flush().map_err(decode_error)?.ok_or_else(no_picture)
}

fn map_decoder_error(
    error: ProgressiveIdrDecodeError,
    sps: &SpsInfo,
    outside: u64,
    limits: &SecurityLimits,
) -> XbergError {
    use InputLimitedDecodeError as Input;
    use PictureLimitedDecodeError as Picture;
    match error {
        ProgressiveIdrDecodeError::Decode(Input::Decode(Picture::PictureStorage(storage))) => {
            let required = storage
                .required
                .and_then(|bytes| outside.checked_add(bytes as u64))
                .unwrap_or(u64::MAX);
            XbergError::Validation {
                message: format!(
                    "AVC picture {}x{} requires {required} live image-processing bytes, exceeding security_limits.max_content_size ({} bytes)",
                    sps.coded_width, sps.coded_height, limits.max_content_size
                ),
                source: Some(Box::new(storage)),
            }
        }
        ProgressiveIdrDecodeError::Decode(Input::Decode(Picture::Decode(MacroblockDecodeError::Limit(work)))) => {
            SecurityError::TooManyIterations {
                count: limits
                    .max_iterations
                    .saturating_sub(work.remaining)
                    .saturating_add(work.required),
                max: limits.max_iterations,
            }
            .into()
        }
        ProgressiveIdrDecodeError::Decode(Input::Input(input)) => XbergError::Validation {
            message: format!("AVC decoder input exceeds its configured limits: {input}"),
            source: Some(Box::new(input)),
        },
        other => invalid(other),
    }
}

fn no_picture() -> XbergError {
    invalid("the item holds no picture")
}

fn several_pictures() -> XbergError {
    invalid("the item holds more than one picture")
}

/// Check that the slices of an item form one picture, before any is decoded.
fn validate_single_picture(data: &[u8], nal_length_size: usize, macroblocks: u64) -> Result<()> {
    let (mut slices, mut pictures, mut sample_nals) = (0usize, 0, 0);
    let mut rest = data;
    while !rest.is_empty() {
        let (framed, next) = next_avcc_unit(rest, nal_length_size)?;
        rest = next;
        sample_nals += 1;
        if sample_nals > MAX_SAMPLE_NALS {
            return Err(XbergError::Validation {
                message: format!("AVC item exceeds the {MAX_SAMPLE_NALS} sample NAL limit"),
                source: None,
            });
        }
        let [header, first, ..] = &framed[nal_length_size..] else {
            continue;
        };
        if !matches!(
            NalUnitType::from(header & 0x1f),
            NalUnitType::Slice | NalUnitType::SliceIdr
        ) {
            continue;
        }
        slices += 1;
        // A slice starts with `first_mb_in_slice` in Exp-Golomb code: 0, the start of a picture,
        // is a single 1 bit. ~keep
        pictures += usize::from(first & 0x80 != 0);
    }
    let continuations = (slices.saturating_sub(1) as u64).saturating_mul(macroblocks);
    match pictures {
        0 => Err(no_picture()),
        1 if slices <= MAX_SLICES && continuations <= MAX_CONTINUATION_MACROBLOCKS => Ok(()),
        1 => Err(invalid("too many slices")),
        _ => Err(several_pictures()),
    }
}

/// The primary image of a HEIF file if it is an `avc1` item. `None` leaves the file, and any
/// container error, to heifer.
pub(crate) fn primary_picture(bytes: &[u8]) -> Result<Option<AvcPicture<'_>>> {
    let Ok(file) = HeifFile::parse(bytes) else {
        return Ok(None);
    };
    match file.primary_item() {
        Ok(item) if item.item_type == FourCC(*b"avc1") => {}
        _ => return Ok(None),
    }
    let id = file.primary_id;
    let size = file
        .image_size(id)
        .map_err(container_error)?
        .filter(|&(width, height)| width > 0 && height > 0)
        .ok_or_else(|| invalid("the image has no size"))?;

    let mut config = None;
    let mut coding = None;
    let mut transforms = Vec::new();
    let mut displayed_size = size;
    for property in file.item_properties(id).map_err(container_error)? {
        let transform = match property {
            Property::Unknown(kind, _) if *kind == FourCC(*b"avcC") => {
                if config.replace(property).is_some() {
                    return Err(invalid("more than one `avcC` property"));
                }
                continue;
            }
            Property::Color(ColorInfo::Nclx {
                transfer,
                matrix,
                full_range,
                ..
            }) => {
                coding = Some(Coding {
                    transfer: *transfer,
                    matrix: *matrix,
                    full_range: *full_range,
                });
                continue;
            }
            Property::CleanAperture {
                width,
                height,
                horiz_offset,
                vert_offset,
            } => {
                let (x, width) = clean_aperture_span(displayed_size.0, *width, *horiz_offset)?;
                let (y, height) = clean_aperture_span(displayed_size.1, *height, *vert_offset)?;
                displayed_size = (width, height);
                Transform::Crop { x, y, width, height }
            }
            Property::Rotation(turns) => {
                if turns % 2 == 1 {
                    displayed_size = (displayed_size.1, displayed_size.0);
                }
                Transform::Rotate(*turns)
            }
            Property::Mirror(true) => Transform::FlipVertical,
            Property::Mirror(false) => Transform::FlipHorizontal,
            _ => continue,
        };
        if transforms.len() == MAX_TRANSFORMS {
            return Err(invalid("too many transforms"));
        }
        transforms.push(transform);
    }

    let config_index = config
        .and_then(|config| {
            file.properties
                .iter()
                .position(|property| std::ptr::eq(property, config))
        })
        .ok_or_else(|| invalid("missing `avcC` property"))?;
    Ok(Some(AvcPicture {
        file,
        config_index,
        size,
        displayed_size,
        transforms,
        coding,
    }))
}

/// Start and length of a `clap` crop along one axis of `size` pixels.
fn clean_aperture_span(size: u32, length: (u32, u32), offset: (i32, u32)) -> Result<(u32, u32)> {
    if length.1 == 0 || offset.1 == 0 {
        return Err(invalid("clean aperture with a zero denominator"));
    }
    let span = f64::from(length.0) / f64::from(length.1);
    let center = f64::from(offset.0) / f64::from(offset.1) + (f64::from(size) - 1.0) / 2.0;
    let start = center - (span - 1.0) / 2.0;
    let size = f64::from(size);
    if start >= size || start + span <= 0.0 {
        return Err(invalid("clean aperture leaves no pixels"));
    }
    // Clip both edges of the same rounded interval so an overhang does not shift the crop inward. ~keep
    let rounded_start = start.round();
    let end = (rounded_start + span.round()).min(size);
    let start = rounded_start.max(0.0);
    if end <= start {
        return Err(invalid("clean aperture leaves no pixels"));
    }
    Ok((start as u32, (end - start) as u32))
}

/// Return one length-prefixed unit, rejecting incomplete prefixes or units before parsing.
fn next_avcc_unit(data: &[u8], length_size: usize) -> Result<(&[u8], &[u8])> {
    if !matches!(length_size, 1 | 2 | 4) {
        return Err(invalid("invalid AVC unit length size"));
    }
    let truncated = || invalid("truncated picture data");
    let prefix = data.get(..length_size).ok_or_else(truncated)?;
    let len = prefix.iter().fold(0usize, |acc, &byte| (acc << 8) | usize::from(byte));
    let end = length_size.checked_add(len).ok_or_else(truncated)?;
    data.split_at_checked(end).ok_or_else(truncated)
}

/// Check the output stages separately from bounded decoder storage.
fn validate_conversion_budget(sps: &SpsInfo, encoded_bytes: u64, limits: &SecurityLimits) -> Result<()> {
    let (width, height) = (sps.coded_width, sps.coded_height);
    let bytes = conversion_live_bytes(sps, encoded_bytes)
        .ok_or_else(|| image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    ImageDecodeBudget::from_security_limits(limits).validate(width, height, bytes)
}

fn macroblocks(sps: &SpsInfo) -> u64 {
    u64::from(sps.coded_width / 16) * u64::from(sps.coded_height / 16)
}

/// Bound the output planes and RGBA buffers at the coded extent, before any crop.
fn conversion_live_bytes(sps: &SpsInfo, encoded_bytes: u64) -> Option<u64> {
    let sample_bytes = if sps.bit_depth_luma > 8 { 2 } else { 1 };
    // The decoder gives a monochrome picture 4:2:0 chroma planes. ~keep
    let samples = if sps.chroma_format == 2 {
        2 * MACROBLOCK_PIXELS
    } else {
        MACROBLOCK_PIXELS + MACROBLOCK_PIXELS / 2
    };
    let planes = samples * sample_bytes;
    let conversion = planes + 2 * 4 * MACROBLOCK_PIXELS;
    macroblocks(sps).checked_mul(conversion)?.checked_add(encoded_bytes)
}

/// The colour description of the container, with what it leaves unspecified, or all of it
/// without an `nclx` property, taken from the bitstream. heifer reads HEVC items the same way.
fn resolve_coding(container: Option<Coding>, sps: &SpsInfo) -> Coding {
    let (transfer, matrix) = (u16::from(sps.transfer), u16::from(sps.matrix));
    match container {
        Some(coding) => Coding {
            transfer: if coding.transfer == UNSPECIFIED {
                transfer
            } else {
                coding.transfer
            },
            matrix: if coding.matrix == UNSPECIFIED {
                matrix
            } else {
                coding.matrix
            },
            full_range: coding.full_range,
        },
        None => Coding {
            transfer,
            matrix,
            full_range: sps.full_range,
        },
    }
}

/// The matrix of a colour description. An unspecified matrix is BT.601.
fn ycbcr_matrix(coding: Coding) -> Result<YcbcrMatrix> {
    let Coding {
        transfer,
        matrix,
        full_range,
    } = coding;
    if matches!(transfer, 16 | 18) {
        return Err(invalid("HDR pictures are not supported"));
    }
    let (kr, kb) = match matrix {
        1 => (0.2126, 0.0722),
        UNSPECIFIED | 5 | 6 => (0.299, 0.114),
        4 => (0.30, 0.11),
        7 => (0.212, 0.087),
        9 => (0.2627, 0.0593),
        _ => return Err(invalid(format!("colour matrix {matrix} is not supported"))),
    };
    Ok(YcbcrMatrix { kr, kb, full_range })
}

/// Convert the top-left `width`×`height` pixels of a frame. Subsampled chroma sits on the even
/// luma rows and columns, and is interpolated between them, as heifer does.
fn frame_to_rgba(frame: &Frame, (width, height): (u32, u32), matrix: YcbcrMatrix) -> Result<RgbaImage> {
    let (w, h) = (width as usize, height as usize);
    let stride = frame.width as usize;
    let (chroma_width, chroma_height) = (frame.chroma_width() as usize, frame.chroma_height() as usize);
    let chroma_bytes = chroma_width * chroma_height * frame.bytes_per_sample();
    if width > frame.width
        || height > frame.height
        || frame.y.len() < stride * frame.height as usize * frame.bytes_per_sample()
        || frame.u.len() < chroma_bytes
        || frame.v.len() < chroma_bytes
    {
        return Err(invalid("the picture is smaller than its declared size"));
    }
    let YcbcrMatrix { kr, kb, full_range } = matrix;
    let kg = 1.0 - kr - kb;
    let (luma_offset, luma_scale, chroma_scale) = if full_range {
        (0.0, 1.0, 1.0)
    } else {
        (16.0, 255.0 / 219.0, 255.0 / 224.0)
    };

    // Samples above 8 bits are scaled down to the 8-bit range. ~keep
    let depth_scale = 1.0 / f32::from(1u16 << (frame.bit_depth - 8));
    let row_step = if frame.chroma_format == ChromaFormat::Yuv420 {
        2
    } else {
        1
    };

    let mut rgba = Vec::new();
    rgba.try_reserve_exact(w * h * 4)
        .map_err(|error| invalid(format!("no memory for the pixels: {error}")))?;
    for y in 0..h {
        // A monochrome picture can have an odd size, for which the decoder rounds its neutral
        // chroma planes down, to nothing at one pixel. ~keep
        let last_row = chroma_height.saturating_sub(1);
        let above = (y / row_step).min(last_row) * chroma_width;
        let below = y.div_ceil(row_step).min(last_row) * chroma_width;
        for x in 0..w {
            let last_column = chroma_width.saturating_sub(1);
            let (left, right) = ((x / 2).min(last_column), x.div_ceil(2).min(last_column));
            let chroma = |plane: &[u8]| {
                if chroma_bytes == 0 {
                    return 0.0;
                }
                let sum = [above + left, above + right, below + left, below + right]
                    .into_iter()
                    .map(|index| f32::from(frame.sample(plane, index)))
                    .sum::<f32>();
                (sum / 4.0 * depth_scale - 128.0) * chroma_scale
            };
            let luma = (f32::from(frame.sample(&frame.y, y * stride + x)) * depth_scale - luma_offset) * luma_scale;
            let (cb, cr) = (chroma(&frame.u), chroma(&frame.v));
            let red = luma + 2.0 * (1.0 - kr) * cr;
            let blue = luma + 2.0 * (1.0 - kb) * cb;
            let green = luma - (2.0 * kb * (1.0 - kb) * cb + 2.0 * kr * (1.0 - kr) * cr) / kg;
            // `as u8` saturates. ~keep
            rgba.extend_from_slice(&[red.round() as u8, green.round() as u8, blue.round() as u8, 255]);
        }
    }
    RgbaImage::from_raw(width, height, rgba).ok_or_else(|| invalid("the pixels do not fit the image size"))
}

#[cfg(test)]
mod tests;
