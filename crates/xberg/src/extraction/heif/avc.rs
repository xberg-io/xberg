//! HEIF images coded with AVC (H.264): the `avc1` items of `.avcs` and other HEIF files.
//!
//! heifer reads the container but decodes only HEVC, AV1 and uncompressed items, so this module
//! takes an `avc1` primary item, decodes its picture with the pure-Rust `rust_h264`, and
//! applies the colour matrix and the crop, rotation and mirror properties of the item.
//!
//! The decoder reads 8- and 10-bit monochrome, 4:2:0 and 4:2:2 pictures. Alpha items are not read,
//! and PQ and HLG pictures are refused because they would need tone mapping.

use heifer_isobmff::boxes::{ColorInfo, ConstructionMethod, Property};
use heifer_isobmff::{FourCC, HeifFile};
use image::{RgbaImage, imageops};
use rust_h264::decoder::{ChromaFormat, Decoder, Frame};
use rust_h264::nal::{NalUnit, NalUnitType, SpsInfo, parse_avcc, parse_avcc_config, parse_sps_info};

use crate::error::{Result, XbergError};
use crate::extraction::image_decode::{ImageDecodeBudget, decoded_byte_count, image_dimension_error};
use crate::security::SecurityLimits;

/// The RGBA image, its copy for a transform and the decoder's planes, as RGBA buffers.
const AVC_DECODE_BUFFER_COUNT: u64 = 3;
/// MIAF allows one `clap`, one `irot` and one `imir` per item. Each one copies the image.
const MAX_TRANSFORMS: usize = 3;
/// `matrix_coefficients` of a bitstream that does not name its matrix.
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
    /// Colour description of the container (`nclx`), which overrides that of the bitstream.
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
        // Input, retained avcC property, parameter sets, and one sample NAL at a time.
        let config_bytes = (config_len as u64)
            .checked_mul(2)
            .ok_or_else(|| invalid("AVC configuration size overflow"))?;
        let nal_index_bytes = (31 + 255 + 4) * std::mem::size_of::<NalUnit<'_>>() as u64;
        [
            config_bytes,
            nal_index_bytes,
            concat_bytes,
            payload_size.max(extent_bytes),
        ]
        .into_iter()
        .try_fold(file_size, u64::checked_add)
        .ok_or_else(|| invalid("AVC encoded size overflow"))
    }

    fn payload(&self, encoded_bytes: u64, limits: &SecurityLimits) -> Result<std::borrow::Cow<'_, [u8]>> {
        ImageDecodeBudget::from_security_limits(limits).validate(self.size.0, self.size.1, encoded_bytes)?;
        self.file.item_data(self.file.primary_id).map_err(container_error)
    }

    /// Decode to opaque RGBA8 pixels after bounding known encoded and pixel buffers.
    pub(crate) fn decode_rgba8(&self, limits: &SecurityLimits) -> Result<RgbaImage> {
        if let Some(coding) = self.coding {
            ycbcr_matrix(Some(coding))?;
        }
        let config_bytes = self.config()?;
        let encoded_bytes = self.encoded_charge(config_bytes.len())?;
        let payload = self.payload(encoded_bytes, limits)?;
        let config = parse_avcc_config(config_bytes).map_err(invalid)?;
        let mut bitstream_color = None;
        let mut decoder = Decoder::new();
        let mut frame = None;
        let mut feed = |unit: &NalUnit<'_>| {
            if unit.nal_unit_type == NalUnitType::Sps {
                let info = parse_sps_info(unit).map_err(invalid)?;
                validate_coded_size(&info, encoded_bytes, limits)?;
                if self.coding.is_none() {
                    retain_consistent_bitstream_coding(&mut bitstream_color, &info)?;
                }
            }
            retain_primary_frame(&mut frame, decoder.decode_nal(unit).map_err(invalid)?)
        };
        for unit in config.sps_nals.iter().chain(&config.pps_nals) {
            feed(unit)?;
        }
        let mut rest = payload.as_ref();
        while !rest.is_empty() {
            let (framed, next) = next_avcc_unit(rest, config.length_size)?;
            for unit in parse_avcc(framed, config.length_size) {
                feed(&unit)?;
            }
            rest = next;
        }
        retain_primary_frame(&mut frame, decoder.flush())?;
        let frame = frame.ok_or_else(|| invalid("the item holds no picture"))?;
        let mut image = frame_to_rgba(&frame, self.size, ycbcr_matrix(self.coding.or(bitstream_color))?)?;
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

fn retain_primary_frame(frame: &mut Option<Frame>, decoded: Option<Frame>) -> Result<()> {
    if let Some(decoded) = decoded {
        if frame.is_some() {
            return Err(invalid("the primary item holds more than one picture"));
        }
        *frame = Some(decoded);
    }
    Ok(())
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
    let start = (center - (span - 1.0) / 2.0).round().max(0.0) as u32;
    let length = (span.round() as u32).min(size.saturating_sub(start));
    if length == 0 {
        return Err(invalid("clean aperture leaves no pixels"));
    }
    Ok((start, length))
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

/// Check the coded size, before the bitstream's own crop, that the decoder allocates.
fn validate_coded_size(sps: &SpsInfo, encoded_bytes: u64, limits: &SecurityLimits) -> Result<()> {
    let (width, height) = (sps.coded_width, sps.coded_height);
    let bytes = decoded_byte_count(width, height, u64::from(image::ColorType::Rgba8.bytes_per_pixel()))?
        .checked_mul(AVC_DECODE_BUFFER_COUNT)
        .and_then(|pixel_bytes| pixel_bytes.checked_add(encoded_bytes))
        .ok_or_else(|| image_dimension_error(width, height, u64::MAX, limits.max_content_size as u64))?;
    ImageDecodeBudget::from_security_limits(limits).validate(width, height, bytes)
}

/// Range and transfer are independent of whether the bitstream names a colour matrix.
fn bitstream_coding(sps: &SpsInfo) -> Coding {
    Coding {
        transfer: u16::from(sps.transfer),
        matrix: u16::from(sps.matrix),
        full_range: sps.full_range,
    }
}

/// The decoder does not expose a frame's active SPS, so all candidates need to agree.
fn retain_consistent_bitstream_coding(current: &mut Option<Coding>, sps: &SpsInfo) -> Result<()> {
    let candidate = bitstream_coding(sps);
    ycbcr_matrix(Some(candidate))?;
    if current.is_some_and(|existing| existing != candidate) {
        return Err(invalid("the primary picture has ambiguous AVC colour descriptions"));
    }
    *current = Some(candidate);
    Ok(())
}

/// The matrix of a colour description, or the MIAF default (full-range BT.601) without one.
fn ycbcr_matrix(coding: Option<Coding>) -> Result<YcbcrMatrix> {
    let Coding {
        transfer,
        matrix,
        full_range,
    } = coding.unwrap_or(Coding {
        transfer: UNSPECIFIED,
        matrix: 6,
        full_range: true,
    });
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
        || chroma_bytes == 0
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
        let above = (y / row_step) * chroma_width;
        let below = y.div_ceil(row_step).min(chroma_height - 1) * chroma_width;
        for x in 0..w {
            let (left, right) = (x / 2, x.div_ceil(2).min(chroma_width - 1));
            let chroma = |plane: &[u8]| {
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
