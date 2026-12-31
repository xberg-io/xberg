//! Stream decoder implementations for PDF filters.
//!
//! This module provides decoders for various PDF compression and encoding filters:
//! - FlateDecode (zlib/deflate) - most common
//! - ASCIIHexDecode - hexadecimal encoding
//! - ASCII85Decode - base85 encoding
//! - LZWDecode - LZW compression
//! - RunLengthDecode - run-length encoding
//! - DCTDecode - JPEG (pass-through)
//! - CCITTFaxDecode - CCITT Fax compression (pass-through)
//! - JBIG2Decode - JBIG2 compression (pass-through)
//!
//! Decoders can be chained together in a filter pipeline.

use crate::error::{Error, Result};
use crate::limits::{DEFAULT_MAX_DECOMPRESSION_RATIO, ResourceLimits};
use crate::object::Object;
use std::borrow::Cow;

mod ascii85;
mod ascii_hex;
mod brotli;
pub(crate) mod ccitt;
mod ccitt_tables;
mod dct;
mod flate;
mod jbig2;
pub(crate) mod jpeg;
pub(crate) mod jpx;
mod lzw;
mod predictor;
mod runlength;

pub use ascii_hex::AsciiHexDecoder;
pub use ascii85::Ascii85Decoder;
pub use brotli::BrotliDecoder;
pub use ccitt::{CcittFaxDecoder, decode_complete_group4};
pub use dct::DctDecoder;
pub use flate::FlateDecoder;
pub use jbig2::Jbig2Decoder;
pub use lzw::LzwDecoder;
pub use predictor::{CcittParams, DecodeParams, PngPredictor, decode_predictor};
pub use runlength::RunLengthDecoder;

/// Absolute output cap applied when a caller passes no [`ResourceLimits`].
///
/// This is deliberately the SAME number `FlateDecoder` already enforces on its own
/// output rather than a second, lower one. A separate 100 MB cap here rejected
/// streams the flate stage had just produced and accepted, which discarded a real
/// page's entire text layer with nothing but a warning (GH#1754): one page of a
/// statistics textbook is a 24 MB compressed content stream that decodes to 194 MB
/// at a ratio of 8:1 — nothing like a bomb, and well inside the flate stage's 256 MB
/// ceiling. Deriving it from `flate::effective_limit()` also makes
/// `XBERG_NATIVE_PDF_MAX_DECOMPRESS_MB` mean what it says: one knob for the crate's
/// decompression ceiling, not one that governs the flate stage while a hardcoded
/// second limit silently overrides it downward.
///
/// Bomb protection is unchanged in kind, but be exact about which guard covers what.
/// The 100:1 ratio check below is what separates a bomb from a merely large stream
/// for flate. It cannot fire on a pure RunLength stream at all: the densest encoding
/// that filter permits is a `[129, byte]` pair — 2 input bytes for 128 output bytes —
/// so 64:1 is the most it can achieve and it never reaches the threshold. This
/// absolute cap is therefore RunLength's only guard. `StreamDecoder::decode` carries
/// the resolved cap (GH#1764) so `RunLengthDecoder` and `LzwDecoder` — the two filters
/// that can expand output far beyond their input — abort mid-decode once output
/// crosses it, instead of building the full expansion and only then having it
/// rejected here. ~keep
pub(crate) fn default_max_decompressed_size() -> usize {
    usize::try_from(flate::effective_limit()).unwrap_or(usize::MAX)
}

/// Shared mid-decode bound check for decoders that can expand output far beyond their
/// input (`RunLengthDecoder`, `LzwDecoder`). Returns an error carrying both the observed
/// size and the limit as soon as `output_len` crosses `max_output_bytes`; `0` disables
/// the check. Called after every decoded unit rather than once at the end, so the
/// decoder can never build more than one unit past the cap (GH#1764). ~keep
pub(crate) fn check_output_cap(filter_name: &str, output_len: usize, max_output_bytes: usize) -> Result<()> {
    if max_output_bytes > 0 && output_len > max_output_bytes {
        tracing::debug!(filter = filter_name, "decoded output exceeds the byte limit");
        return Err(Error::LimitExceeded {
            limit: "decoded_bytes",
            value: output_len as u64,
            max: max_output_bytes as u64,
            filter: stage_filter(filter_name),
        });
    }
    Ok(())
}

/// PDF stream filter types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// FlateDecode (deflate/zlib compression)
    FlateDecode,
    /// ASCIIHexDecode (hexadecimal encoding)
    ASCIIHexDecode,
    /// ASCII85Decode (base-85 encoding)
    ASCII85Decode,
    /// LZWDecode (Lempel-Ziv-Welch compression)
    LZWDecode,
    /// RunLengthDecode (run-length encoding)
    RunLengthDecode,
    /// DCTDecode (JPEG compression)
    DCTDecode,
    /// CCITTFaxDecode (CCITT Fax compression)
    CCITTFaxDecode,
    /// JBIG2Decode (JBIG2 compression)
    JBIG2Decode,
    /// JPXDecode (JPEG 2000 compression)
    JPXDecode,
    /// BrotliDecode (Brotli compression, PDF 2.0)
    BrotliDecode,
}

/// Trait for PDF stream decoders.
///
/// Each decoder implements a specific PDF filter algorithm and can decode
/// compressed or encoded stream data.
pub trait StreamDecoder {
    /// Decode the input data, aborting once decoded output would exceed `max_output_bytes`.
    ///
    /// # Arguments
    ///
    /// * `input` - The encoded/compressed data
    /// * `max_output_bytes` - Upper bound on decoded output size, in bytes. `0` disables
    ///   the check, matching [`ResourceLimits::max_decompressed_size`]'s
    ///   convention. Decoders whose output cannot exceed their input (pass-through filters,
    ///   the ASCII encodings) may ignore this parameter. `FlateDecoder` enforces its own,
    ///   independently configured cap instead. `RunLengthDecoder` and `LzwDecoder` must honor
    ///   it: both can expand output far beyond their input, and previously built their entire
    ///   output before any caller checked it against a limit (GH#1764).
    ///
    /// # Returns
    ///
    /// The decoded data, or an error if decoding fails or `max_output_bytes` is exceeded
    /// before decoding completes.
    fn decode(&self, input: &[u8], max_output_bytes: usize) -> Result<Vec<u8>>;

    /// Get the name of this decoder (e.g., "FlateDecode").
    fn name(&self) -> &str;
}

/// Normalize a PDF filter name, handling spec abbreviations and case variations.
///
/// PDF Spec: ISO 32000-1:2008, Table 6 — Standard filter abbreviations.
pub(crate) fn normalize_filter_name(name: &str) -> Result<&'static str> {
    match name {
        "FlateDecode" => return Ok("FlateDecode"),
        "ASCIIHexDecode" => return Ok("ASCIIHexDecode"),
        "ASCII85Decode" => return Ok("ASCII85Decode"),
        "LZWDecode" => return Ok("LZWDecode"),
        "RunLengthDecode" => return Ok("RunLengthDecode"),
        "DCTDecode" => return Ok("DCTDecode"),
        "CCITTFaxDecode" => return Ok("CCITTFaxDecode"),
        "JBIG2Decode" => return Ok("JBIG2Decode"),
        "JPXDecode" => return Ok("JPXDecode"),
        "BrotliDecode" => return Ok("BrotliDecode"),
        "Crypt" => return Ok("Crypt"),
        _ => {}
    }

    // PDF spec abbreviations (Table 6) ~keep
    match name {
        "Fl" => return Ok("FlateDecode"),
        "AHx" => return Ok("ASCIIHexDecode"),
        "A85" => return Ok("ASCII85Decode"),
        "LZW" => return Ok("LZWDecode"),
        "RL" => return Ok("RunLengthDecode"),
        "DCT" => return Ok("DCTDecode"),
        "CCF" => return Ok("CCITTFaxDecode"),
        _ => {}
    }

    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "flatedecode" => Ok("FlateDecode"),
        "asciihexdecode" => Ok("ASCIIHexDecode"),
        "ascii85decode" => Ok("ASCII85Decode"),
        "lzwdecode" => Ok("LZWDecode"),
        "runlengthdecode" => Ok("RunLengthDecode"),
        "dctdecode" => Ok("DCTDecode"),
        "ccittfaxdecode" => Ok("CCITTFaxDecode"),
        "jbig2decode" => Ok("JBIG2Decode"),
        "jpxdecode" => Ok("JPXDecode"),
        "brotlidecode" => Ok("BrotliDecode"),
        _ => Err(Error::UnsupportedFilter(name.to_string())),
    }
}

/// The Crypt filter only selects which crypt filter decrypts the stream; the data is already decrypted (or
/// is /Identity) by the time the filter chain runs. ~keep
struct CryptDecoder;

impl StreamDecoder for CryptDecoder {
    fn decode(&self, input: &[u8], max_output_bytes: usize) -> Result<Vec<u8>> {
        check_output_cap(self.name(), input.len(), max_output_bytes)?;
        Ok(input.to_vec())
    }

    fn name(&self) -> &str {
        "Crypt"
    }
}

/// The first filter's `/DecodeParms` entry (unresolved) when the stream's first filter is `/Crypt`; the outer
/// `None` means the first filter is not `/Crypt`.
pub(crate) fn first_crypt_decode_parms(dict: &std::collections::HashMap<String, Object>) -> Option<Option<&Object>> {
    let first_filter = match dict.get("Filter") {
        Some(Object::Name(name)) => Some(name.as_str()),
        Some(Object::Array(filters)) => filters.first().and_then(Object::as_name),
        _ => None,
    };
    if first_filter != Some("Crypt") {
        return None;
    }
    Some(match dict.get("DecodeParms").or_else(|| dict.get("DP")) {
        Some(Object::Array(params)) => params.first(),
        other => other,
    })
}

/// True when resolved `/Crypt` parameters name the `/Identity` filter; an absent or null `/Name` defaults to it,
/// so the stream is stored unencrypted even in an encrypted document (ISO 32000-1 §7.4.10).
pub(crate) fn names_identity_crypt_filter(params: Option<&Object>) -> bool {
    match params.and_then(Object::as_dict).and_then(|params| params.get("Name")) {
        None | Some(Object::Null) => true,
        Some(name) => name.as_name() == Some("Identity"),
    }
}

fn create_decoder(filter_name: &str) -> Result<Box<dyn StreamDecoder>> {
    let canonical = normalize_filter_name(filter_name)?;
    Ok(match canonical {
        "FlateDecode" => Box::new(FlateDecoder::default()),
        "ASCIIHexDecode" => Box::new(AsciiHexDecoder),
        "ASCII85Decode" => Box::new(Ascii85Decoder),
        "LZWDecode" => Box::new(LzwDecoder),
        "RunLengthDecode" => Box::new(RunLengthDecoder),
        "DCTDecode" => Box::new(DctDecoder),
        "CCITTFaxDecode" => Box::new(CcittFaxDecoder),
        "JBIG2Decode" => Box::new(Jbig2Decoder),
        "JPXDecode" => Box::new(jpx::JpxDecoder),
        "BrotliDecode" => Box::new(BrotliDecoder),
        "Crypt" => Box::new(CryptDecoder),
        // normalize_filter_name already returns Err for unknown filters ~keep
        _ => unreachable!(),
    })
}

/// Decode stream data using a filter pipeline.
///
/// PDF streams can have multiple filters applied in sequence. This function
/// applies each filter in order to decode the data.
///
/// # Arguments
///
/// * `data` - The raw stream data
/// * `filters` - List of filter names to apply in order
///
/// # Returns
///
/// The fully decoded data or an error if any filter fails.
///
/// # Examples
///
/// ```rust,no_run
/// use xberg_native_pdf::decoders::decode_stream;
///
/// let compressed_data = vec![/* compressed bytes */];
/// let filters = vec!["FlateDecode".to_string()];
/// let decoded = decode_stream(&compressed_data, &filters).unwrap();
/// ```
pub fn decode_stream(data: &[u8], filters: &[String]) -> Result<Vec<u8>> {
    decode_stream_with_params(data, filters, None)
}

/// Decode stream data under the given limits.
///
/// This function extends `decode_stream` with caller-chosen resource limits.
///
/// # Arguments
///
/// * `data` - The raw stream data
/// * `filters` - List of filter names to apply in order
/// * `params` - Optional decode parameters (for predictors, etc.)
/// * `limits` - Decompression limits
///
/// # Returns
///
/// The fully decoded data or an error if any filter fails or security limits are exceeded.
///
/// # Security
///
/// This function includes decompression bomb protection:
/// - Checks decompression ratio after each filter
/// - Checks the absolute output size limit after decompression, unconditionally
/// - Uses `limits`, or the defaults if None
pub fn decode_stream_with_options(
    data: &[u8],
    filters: &[String],
    params: Option<&DecodeParams>,
    limits: Option<&ResourceLimits>,
) -> Result<Vec<u8>> {
    decode_stream_with_options_and_expected_size(
        data,
        filters,
        PredictorPlacement::AfterFilters(params),
        limits,
        None,
        None,
        None,
    )
}

pub(crate) fn decode_complete_form_stream(
    data: &[u8],
    filters: &[String],
    params: Option<&DecodeParams>,
    limits: &ResourceLimits,
    lzw_early_changes: &[bool],
) -> Result<Vec<u8>> {
    decode_stream_with_options_and_expected_size(
        data,
        filters,
        PredictorPlacement::AfterFilters(params),
        Some(limits),
        None,
        Some(lzw_early_changes),
        None,
    )
}

fn decode_complete_form_filter(filter: &str, input: &[u8], limit: usize, lzw_early_change: bool) -> Result<Vec<u8>> {
    let canonical = normalize_filter_name(filter)?;
    match canonical {
        "FlateDecode" => flate_decoder(limit).decode_complete(input, limit),
        "LZWDecode" => lzw::decode_complete(input, limit, lzw_early_change),
        "RunLengthDecode" => runlength::decode(input, limit, true),
        "ASCIIHexDecode" | "ASCII85Decode" => {
            let end: &[u8] = if canonical == "ASCIIHexDecode" { b">" } else { b"~>" };
            let payload = input
                .trim_ascii_end()
                .strip_suffix(end)
                .ok_or_else(|| Error::Decode(format!("{canonical}: missing end-of-data marker")))?;
            if payload.contains(&end[0]) {
                return Err(Error::Decode(format!("{canonical}: data after end-of-data marker")));
            }
            create_decoder(canonical)?.decode(payload, limit)
        }
        "BrotliDecode" => brotli::decode(input, limit, true),
        "Crypt" => create_decoder(canonical)?.decode(input, limit),
        _ => Err(Error::UnsupportedFilter(format!("{canonical} in Form content"))),
    }
}

/// The size limit of one output under the limit `max_size` (`0` = unbounded) and the work that is left. Fails when no
/// work is left: the decoders read a limit of `0` as none.
fn size_within_work(max_size: usize, work_left: usize) -> Result<usize> {
    match (max_size, work_left) {
        (_, 0) => Err(Error::LimitExceeded {
            limit: "decode_work",
            value: 1,
            max: 0,
            filter: None,
        }),
        (0, left) => Ok(left),
        (size, left) => Ok(size.min(left)),
    }
}

/// Takes `bytes` from the work that is left. When less is left, takes all of it and fails.
pub(crate) fn spend_work(work_left: &mut usize, bytes: usize) -> Result<()> {
    let before = *work_left;
    *work_left = before.saturating_sub(bytes);
    if bytes > before {
        return Err(Error::LimitExceeded {
            limit: "decode_work",
            value: bytes as u64,
            max: before as u64,
            filter: None,
        });
    }
    Ok(())
}

/// [`decode_stream_with_options`] that also takes the output of each filter from `work_left`, and stops when a filter
/// would write more than is left.
pub(crate) fn decode_stream_within_work(
    data: &[u8],
    filters: &[String],
    params: Option<&DecodeParams>,
    limits: &ResourceLimits,
    work_left: &mut usize,
) -> Result<Vec<u8>> {
    decode_stream_with_options_and_expected_size(
        data,
        filters,
        PredictorPlacement::AfterFilters(params),
        Some(limits),
        None,
        None,
        Some(work_left),
    )
}

/// Largest output a filter may produce before the ratio or size check would reject it (`0` = unbounded).
fn filter_output_limit(max_size: usize, max_ratio: u32, compressed_size: usize, exempt_size: Option<usize>) -> usize {
    if max_ratio == 0 || compressed_size == 0 {
        return max_size;
    }
    let ratio_limit = compressed_size
        .saturating_mul((max_ratio as usize).saturating_add(1))
        .saturating_sub(1)
        .max(exempt_size.unwrap_or(0));
    if max_size == 0 {
        ratio_limit
    } else {
        max_size.min(ratio_limit)
    }
}

enum PredictorPlacement<'a> {
    AfterFilters(Option<&'a DecodeParams>),
    PerFilter(&'a [Option<DecodeParams>]),
}

/// Name the object layer gives an LZW stage declaring `/EarlyChange 0`: the general pipeline takes
/// filter names, not their parameters. ~keep
pub(crate) const LZW_LATE_CHANGE_FILTER: &str = "LZWDecode/LateChange";

/// The name a limit error gives the filter stage `name`.
fn stage_filter(name: &str) -> Option<&'static str> {
    match name {
        LZW_LATE_CHANGE_FILTER => Some("LZWDecode"),
        _ => normalize_filter_name(name).ok(),
    }
}

pub(crate) fn is_lzw_filter(filter: &str) -> bool {
    matches!(normalize_filter_name(filter), Ok("LZWDecode"))
}

pub(crate) fn supports_filter_predictor(filter: &str) -> bool {
    matches!(normalize_filter_name(filter), Ok("FlateDecode" | "LZWDecode"))
}

/// A `FlateDecoder` whose own ceiling follows the caller's limit, so a limit above the default is
/// honoured and an unbounded call (`0`) has no ceiling.
fn flate_decoder(output_limit: usize) -> FlateDecoder {
    match output_limit {
        0 => FlateDecoder::with_limit(u64::MAX),
        limit => FlateDecoder::with_limit((limit as u64).saturating_add(1)),
    }
}

/// Decode `input` through one filter. A final filter that knows the size its image dictionary
/// implies (`expected_size`) lets Flate reserve that output up front instead of growing it.
fn decode_filter(
    filter_name: &str,
    input: &[u8],
    output_limit: usize,
    expected_size: Option<usize>,
) -> Result<Vec<u8>> {
    if filter_name == LZW_LATE_CHANGE_FILTER {
        return lzw::decode_late_change(input, output_limit);
    }
    match expected_size {
        Some(expected) if matches!(normalize_filter_name(filter_name), Ok("FlateDecode")) => {
            flate_decoder(output_limit).decode_presized(input, output_limit, expected)
        }
        _ if matches!(normalize_filter_name(filter_name), Ok("FlateDecode")) => {
            flate_decoder(output_limit).decode(input, output_limit)
        }
        _ => create_decoder(filter_name).and_then(|decoder| decoder.decode(input, output_limit)),
    }
}

/// [`decode_filter`] that takes what the filter writes from `work_left`. The caller keeps `output_limit` within it.
fn decode_filter_within_work(
    filter_name: &str,
    input: &[u8],
    output_limit: usize,
    work_left: &mut usize,
) -> Result<Vec<u8>> {
    // LZW may read a stream more than once, so it counts each attempt itself. ~keep
    let declares_late_change = filter_name == LZW_LATE_CHANGE_FILTER;
    if declares_late_change || is_lzw_filter(filter_name) {
        return lzw::decode_within_work(input, output_limit, declares_late_change, work_left);
    }
    let decoded = decode_filter(filter_name, input, output_limit, None);
    // Another filter that fails does not say what it wrote, so it costs the most that it may have written. ~keep
    spend_work(work_left, decoded.as_ref().map_or(output_limit, Vec::len))?;
    decoded
}

fn decode_stream_with_options_and_expected_size(
    data: &[u8],
    filters: &[String],
    predictors: PredictorPlacement<'_>,
    limits: Option<&ResourceLimits>,
    expected_filter_output_size: Option<usize>,
    form_lzw_early_changes: Option<&[bool]>,
    mut work_left: Option<&mut usize>,
) -> Result<Vec<u8>> {
    let max_ratio = limits
        .map(|l| l.max_decompression_ratio)
        .unwrap_or(DEFAULT_MAX_DECOMPRESSION_RATIO);
    let max_stream_size = limits
        .map(|l| l.max_decompressed_size)
        .unwrap_or_else(default_max_decompressed_size);

    let compressed_size = data.len();
    let mut current = Cow::Borrowed(data);

    for (filter_index, filter_name) in filters.iter().enumerate() {
        let max_size = work_left
            .as_deref()
            .map_or(Ok(max_stream_size), |&left| size_within_work(max_stream_size, left))?;
        // Hand the decoder the ratio bound too so a bomb aborts at ratio * len instead of after full inflation. ~keep
        let exempt_size = if filter_index + 1 == filters.len() {
            expected_filter_output_size
        } else {
            None
        };
        let output_limit = filter_output_limit(max_size, max_ratio, compressed_size, exempt_size);
        let decoded = if let Some(early_changes) = form_lzw_early_changes {
            let early_change = early_changes.get(filter_index).copied().unwrap_or(true);
            decode_complete_form_filter(filter_name, &current, output_limit, early_change)
        } else if let Some(left) = work_left.as_deref_mut() {
            decode_filter_within_work(filter_name, &current, output_limit, left)
        } else {
            decode_filter(filter_name, &current, output_limit, exempt_size)
        };
        current = Cow::Owned(decoded.map_err(|error| match error {
            // The crossed byte bound is the one derived from the ratio, so report it as a ratio. A
            // decoder's own lower cap carries a different `max` and stays a byte limit. ~keep
            Error::LimitExceeded { value, max, filter, .. }
                if max_ratio > 0
                    && compressed_size > 0
                    && max == output_limit as u64
                    && (max_size == 0 || output_limit < max_size) =>
            {
                Error::LimitExceeded {
                    limit: "decompression_ratio",
                    value: value / compressed_size as u64,
                    max: u64::from(max_ratio),
                    filter,
                }
            }
            other => other,
        })?);

        // SECURITY: Check decompression ratio after each filter. Image callers may
        // provide the exact byte count implied by Width x Height x components x bpc
        // (including predictor framing). A matching raster expansion is bounded by
        // document dimensions and the absolute cap below, so ratio alone is not a
        // useful bomb signal for it. Arbitrary streams receive no exception.
        // PDF Spec: ISO 32000-1:2008 does not specify limits, but this is a
        // critical security measure to prevent decompression bomb attacks. ~keep
        let is_final_filter = filter_index + 1 == filters.len();
        let matches_expected_size = is_final_filter && expected_filter_output_size == Some(current.len());
        if max_ratio > 0 && compressed_size > 0 && !matches_expected_size {
            let ratio = current.len() as u64 / compressed_size.max(1) as u64;
            if ratio > max_ratio as u64 {
                return Err(Error::LimitExceeded {
                    limit: "decompression_ratio",
                    value: ratio,
                    max: u64::from(max_ratio),
                    filter: stage_filter(filter_name),
                });
            }
        }

        // SECURITY: Check maximum decompressed size ~keep
        if max_size > 0 && current.len() > max_size {
            return Err(Error::LimitExceeded {
                limit: "decoded_bytes",
                value: current.len() as u64,
                max: max_size as u64,
                filter: stage_filter(filter_name),
            });
        }
        if let PredictorPlacement::PerFilter(stages) = predictors
            && let Some(Some(params)) = stages.get(filter_index)
            && params.predictor != 1
        {
            current = Cow::Owned(predictor::decode_predictor_owned(
                std::mem::take(&mut current).into_owned(),
                params,
            )?);
        }
    }

    if let PredictorPlacement::AfterFilters(Some(params)) = predictors
        && params.predictor != 1
    {
        // A complete decode is evidence that all the content is there, so a partial row is not salvaged. ~keep
        if form_lzw_early_changes.is_some()
            && params.predictor >= 10
            && !current.len().is_multiple_of(params.checked_bytes_per_row()?)
        {
            return Err(Error::Decode("PNG predictor data ends inside a row".to_string()));
        }
        current = Cow::Owned(predictor::decode_predictor_owned(
            std::mem::take(&mut current).into_owned(),
            params,
        )?);
    }

    Ok(current.into_owned())
}

/// Decode stream data using a filter pipeline with optional decode parameters.
///
/// This function extends `decode_stream` by supporting decode parameters
/// (e.g., PNG predictors) that are applied after the main filters.
///
/// This is the entry point for a stream whose caller has no [`ResourceLimits`] to thread
/// through and no exact decoded size to state. It delegates to [`decode_stream_with_options`] with `limits:
/// None` so those callers still get the default decompression-bomb guard
/// (100:1 ratio, 256 MB output cap by default — overridable via
/// `XBERG_NATIVE_PDF_MAX_DECOMPRESS_MB`) rather than none at all — without that,
/// chained filters like `RunLengthDecode` or `LZWDecode` have no cap of their
/// own and a few KB of input can expand by orders of magnitude before this
/// function ever returns.
///
/// # Arguments
///
/// * `data` - The raw stream data
/// * `filters` - List of filter names to apply in order
/// * `params` - Optional decode parameters (for predictors, etc.)
///
/// # Returns
///
/// The fully decoded data or an error if any filter fails or the default
/// decompression-bomb limits are exceeded.
pub fn decode_stream_with_params(data: &[u8], filters: &[String], params: Option<&DecodeParams>) -> Result<Vec<u8>> {
    decode_stream_with_options(data, filters, params, None)
}

/// Decode a stream while allowing a high-ratio expansion only when it exactly matches
/// the byte count its dictionary implies: an image raster, or the rows of an xref stream.
pub(crate) fn decode_stream_with_params_and_expected_size(
    data: &[u8],
    filters: &[String],
    params: Option<&DecodeParams>,
    expected_filter_output_size: usize,
    limits: &ResourceLimits,
) -> Result<Vec<u8>> {
    decode_stream_with_options_and_expected_size(
        data,
        filters,
        PredictorPlacement::AfterFilters(params),
        Some(limits),
        Some(expected_filter_output_size),
        None,
        None,
    )
}

pub(crate) fn decode_stream_with_filter_predictors(
    data: &[u8],
    filters: &[String],
    predictors: &[Option<DecodeParams>],
    expected_filter_output_size: Option<usize>,
    limits: &ResourceLimits,
) -> Result<Vec<u8>> {
    decode_stream_with_options_and_expected_size(
        data,
        filters,
        PredictorPlacement::PerFilter(predictors),
        Some(limits),
        expected_filter_output_size,
        None,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    #[test]
    fn output_limit_does_not_wrap_for_the_largest_ratio() {
        #[cfg(target_pointer_width = "64")]
        let expected = 10 * (u32::MAX as usize + 1) - 1;
        #[cfg(not(target_pointer_width = "64"))]
        let expected = usize::MAX - 1;
        assert_eq!(filter_output_limit(0, u32::MAX, 10, None), expected);
        assert_eq!(filter_output_limit(100, u32::MAX, 10, None), 100);
    }

    #[test]
    fn form_decoder_propagates_zlib_checksum_and_completion_errors() {
        let content = b"0 0 10 10 re f";
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(content).unwrap();
        let compressed = encoder.finish().unwrap();
        let filters = ["FlateDecode".to_string()];
        let options = ResourceLimits::default().with_max_decompressed_size(content.len());
        let strict = |data| decode_complete_form_stream(data, &filters, None, &options, &[]);
        assert_eq!(strict(&compressed).unwrap(), content);

        let mut bad_checksum = compressed.clone();
        *bad_checksum.last_mut().unwrap() ^= 1;
        assert_eq!(decode_stream(&bad_checksum, &filters).unwrap(), content);
        for incomplete in [&bad_checksum[..], &compressed[..compressed.len() - 1]] {
            let error = strict(incomplete).unwrap_err();
            assert!(matches!(error, Error::Decode(message) if message.starts_with("FlateDecode:")));
        }
    }

    #[test]
    fn form_decoder_refuses_a_partial_predictor_row() {
        let filters = ["ASCIIHexDecode".to_string()];
        let params = DecodeParams {
            predictor: 12,
            columns: 2,
            colors: 1,
            bits_per_component: 8,
        };
        let options = ResourceLimits::default();
        let decode = |data: &[u8]| decode_complete_form_stream(data, &filters, Some(&params), &options, &[]);
        assert_eq!(decode(b"004142>").unwrap(), b"AB");
        assert!(decode(b"0041420043>").is_err());
    }

    #[test]
    fn form_decoder_requires_filter_end_markers() {
        let lzw = weezl::encode::Encoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8)
            .encode(b"q Q")
            .unwrap();
        assert_eq!(decode_complete_form_filter("LZW", &lzw, 3, true).unwrap(), b"q Q");
        assert!(decode_complete_form_filter("LZW", &lzw[..lzw.len() - 1], 3, true).is_err());
        assert_eq!(
            decode_complete_form_filter("RL", b"\x02q Q\x80", 3, true).unwrap(),
            b"q Q"
        );
        assert!(decode_complete_form_filter("RL", b"\x02q Q", 3, true).is_err());
        assert_eq!(decode_complete_form_filter("AHx", b"712051>", 3, true).unwrap(), b"q Q");
        assert!(decode_complete_form_filter("AHx", b"712051", 3, true).is_err());
    }

    #[test]
    fn flate_ceiling_follows_a_limit_above_the_default() {
        let above_default = flate::DEFAULT_MAX_DECOMPRESSED_BYTES as usize * 4;
        assert_eq!(
            flate_decoder(above_default).max_decompressed_bytes,
            above_default as u64 + 1
        );
        assert_eq!(flate_decoder(0).max_decompressed_bytes, u64::MAX);
    }

    #[test]
    fn test_decode_stream_no_filters() {
        let data = b"Hello, World!";
        let result = decode_stream(data, &[]).unwrap();
        assert_eq!(result, data);
    }

    #[test]
    fn test_decode_stream_unsupported_filter() {
        let data = b"test";
        let filters = vec!["UnsupportedFilter".to_string()];
        let result = decode_stream(data, &filters);
        assert!(result.is_err());
        match result {
            Err(crate::error::Error::UnsupportedFilter(name)) => {
                assert_eq!(name, "UnsupportedFilter");
            }
            _ => panic!("Expected UnsupportedFilter error"),
        }
    }

    #[test]
    fn test_decode_stream_pipeline() {
        let data = b"48656C6C6F";
        let filters = vec!["ASCIIHexDecode".to_string()];
        let result = decode_stream(data, &filters).unwrap();
        assert_eq!(result, b"Hello");
    }

    #[test]
    fn test_normalize_filter_abbreviations() {
        assert_eq!(normalize_filter_name("A85").unwrap(), "ASCII85Decode");
        assert_eq!(normalize_filter_name("AHx").unwrap(), "ASCIIHexDecode");
        assert_eq!(normalize_filter_name("LZW").unwrap(), "LZWDecode");
        assert_eq!(normalize_filter_name("Fl").unwrap(), "FlateDecode");
        assert_eq!(normalize_filter_name("RL").unwrap(), "RunLengthDecode");
        assert_eq!(normalize_filter_name("CCF").unwrap(), "CCITTFaxDecode");
        assert_eq!(normalize_filter_name("DCT").unwrap(), "DCTDecode");
    }

    #[test]
    fn test_normalize_filter_case_insensitive() {
        assert_eq!(normalize_filter_name("Flatedecode").unwrap(), "FlateDecode");
        assert_eq!(normalize_filter_name("FLATEDECODE").unwrap(), "FlateDecode");
        assert_eq!(normalize_filter_name("flatedecode").unwrap(), "FlateDecode");
        assert_eq!(normalize_filter_name("ascii85decode").unwrap(), "ASCII85Decode");
        assert_eq!(normalize_filter_name("ASCIIHEXDECODE").unwrap(), "ASCIIHexDecode");
    }

    #[test]
    fn test_normalize_filter_unknown() {
        let result = normalize_filter_name("BogusFilter");
        assert!(result.is_err());
        match result {
            Err(crate::error::Error::UnsupportedFilter(name)) => {
                assert_eq!(name, "BogusFilter");
            }
            _ => panic!("Expected UnsupportedFilter error"),
        }
    }

    #[test]
    fn test_decode_stream_with_abbreviation() {
        let data = b"48656C6C6F";
        let filters = vec!["AHx".to_string()];
        let result = decode_stream(data, &filters).unwrap();
        assert_eq!(result, b"Hello");
    }

    /// GH: this crate's `crates/xberg/tests/fixtures/ocr/scanned_hello.pdf` is a plain,
    /// mostly-white scanned page whose ASCII85+Flate image stream decodes to exactly
    /// 4,200,000 bytes — a 1000x1400 RGB raster — at a cumulative ratio of 170:1 and a
    /// Flate-stage ratio of 182:1, both well past the 100:1 `DEFAULT_MAX_DECOMPRESSION_RATIO`.
    /// Before gating the ratio check on `MIN_SIZE_FOR_RATIO_CHECK`, this
    /// stream was rejected outright as a "decompression bomb", silently
    /// blanking the rendered page (`render_image` returns `Err`, the page
    /// renders all-white, OCR correctly finds no text on a blank page). A
    /// solid-colour 4.2 MB payload compresses to a tiny fraction of its size
    /// too, so this reproduces the same "small absolute output, high ratio"
    /// shape without needing the real fixture bytes.
    #[test]
    fn small_high_ratio_image_stream_decodes_despite_ratio_over_limit() {
        const DECOMPRESSED_LEN: usize = 4_200_000; // 1000 * 1400 * 3, matching the RGB fixture

        let original = vec![0xFFu8; DECOMPRESSED_LEN];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).unwrap();
        let compressed = encoder.finish().unwrap();

        // Sanity-check the test setup: a solid-colour payload must compress well past the
        // 100:1 default ratio limit, otherwise this test would not exercise the guard at all.
        let ratio = DECOMPRESSED_LEN as u64 / compressed.len().max(1) as u64;
        assert!(
            ratio > DEFAULT_MAX_DECOMPRESSION_RATIO as u64,
            "test setup must produce a ratio over the default limit to be meaningful, got {ratio}:1"
        );

        let filters = vec!["FlateDecode".to_string()];
        let result = decode_stream_with_params_and_expected_size(
            &compressed,
            &filters,
            None,
            DECOMPRESSED_LEN,
            &ResourceLimits::default(),
        )
        .expect("a 4.2 MB image stream must decode despite exceeding the ratio limit");
        assert_eq!(
            result.len(),
            DECOMPRESSED_LEN,
            "decoded output must be the full 4,200,000-byte raster, not truncated or rejected"
        );
    }

    #[test]
    fn high_ratio_stream_with_mismatched_image_size_is_rejected() {
        const DECOMPRESSED_LEN: usize = 4_200_000;

        let original = vec![0xFFu8; DECOMPRESSED_LEN];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).unwrap();
        let compressed = encoder.finish().unwrap();
        let filters = vec!["FlateDecode".to_string()];

        let error = decode_stream_with_params_and_expected_size(
            &compressed,
            &filters,
            None,
            DECOMPRESSED_LEN + 1,
            &ResourceLimits::default(),
        )
        .expect_err("a high-ratio stream that does not match the raster dimensions must be rejected");
        assert!(
            matches!(
                error,
                Error::LimitExceeded {
                    limit: "decompression_ratio",
                    ..
                }
            ),
            "{error:?}"
        );
    }

    /// A 2480 x 3506 RGB raster is an A4 page at roughly 300 dpi. Mostly-white
    /// scans of this size legitimately exceed the default 100:1 ratio, but the
    /// decoded allocation is bounded and must not be mistaken for a bomb.
    #[test]
    fn a4_rgb_scan_decodes_despite_ratio_over_limit() {
        const WIDTH: usize = 2480;
        const HEIGHT: usize = 3506;
        const RGB_COMPONENTS: usize = 3;
        const DECOMPRESSED_LEN: usize = WIDTH * HEIGHT * RGB_COMPONENTS;
        let original = vec![0xFFu8; DECOMPRESSED_LEN];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).unwrap();
        let compressed = encoder.finish().unwrap();
        let ratio = DECOMPRESSED_LEN as u64 / compressed.len().max(1) as u64;
        assert!(ratio > DEFAULT_MAX_DECOMPRESSION_RATIO as u64);

        let filters = vec!["FlateDecode".to_string()];
        let result = decode_stream_with_params_and_expected_size(
            &compressed,
            &filters,
            None,
            DECOMPRESSED_LEN,
            &ResourceLimits::default(),
        )
        .expect("a bounded 300-dpi RGB scan must not be rejected as a decompression bomb");
        assert_eq!(result.len(), DECOMPRESSED_LEN);
    }

    /// A genuine decompression bomb — high ratio AND an absolute output large enough to
    /// matter — must still be rejected. This is the guardrail test: a fix that merely
    /// raised or removed the ratio limit would pass the test above while leaving actual
    /// bombs unguarded. The output here (64 MB) sits below the absolute cap
    /// [`default_max_decompressed_size`] resolves to, so rejection can only come from the
    /// ratio check — proving the ratio guard itself still fires once output clears the
    /// floor, rather than having been disabled altogether.
    #[test]
    fn generic_bomb_below_absolute_cap_is_rejected_by_ratio_check() {
        const DECOMPRESSED_LEN: usize = 64 * 1024 * 1024;
        assert!(DECOMPRESSED_LEN < default_max_decompressed_size());

        let original = vec![0u8; DECOMPRESSED_LEN];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).unwrap();
        let compressed = encoder.finish().unwrap();

        let filters = vec!["FlateDecode".to_string()];
        let result = decode_stream_with_options(&compressed, &filters, None, None);

        match result {
            Err(Error::LimitExceeded { limit, .. }) => assert_eq!(
                limit, "decompression_ratio",
                "a bomb above the floor and below the absolute cap must be caught by the ratio check"
            ),
            other => panic!("expected a ratio limit error, got: {other:?}"),
        }
    }

    #[test]
    fn capped_decode_reports_the_cap() {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::none());
        encoder.write_all(&[0u8; 1000]).unwrap();
        let compressed = encoder.finish().unwrap();
        let options = ResourceLimits::default().with_max_decompressed_size(64);

        let result = decode_stream_with_options(&compressed, &["FlateDecode".to_string()], None, Some(&options));

        assert!(
            matches!(
                result,
                Err(Error::LimitExceeded {
                    limit: "decoded_bytes",
                    value: 65,
                    max: 64,
                    filter: Some("FlateDecode"),
                })
            ),
            "{result:?}"
        );
    }

    #[test]
    fn ratio_capped_decode_names_the_ratio() {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&[0u8; 64 * 1024]).unwrap();
        let compressed = encoder.finish().unwrap();
        let options = ResourceLimits::default().with_max_decompression_ratio(2);
        let result = decode_stream_with_options(&compressed, &["FlateDecode".to_string()], None, Some(&options));

        match result {
            Err(Error::LimitExceeded {
                limit,
                value,
                max,
                filter,
            }) => {
                assert_eq!(
                    (limit, value, max, filter),
                    ("decompression_ratio", 3, 2, Some("FlateDecode"))
                );
            }
            other => panic!("expected a ratio limit error, got: {other:?}"),
        }
    }

    /// GH#1754. The pipeline's implicit absolute cap (the one used when a caller passes
    /// no `ResourceLimits`, which every page-content decode does) was a hardcoded 100 MB
    /// while `FlateDecoder`'s own ceiling is 256 MB. A stream the flate stage had just
    /// produced and accepted was therefore rejected one line later, and the caller —
    /// per-page text extraction — turned that `Err` into an empty page with nothing but
    /// a warning. The carrier was page 574 of a statistics textbook: a 24 MB content
    /// stream decoding to 194 MB at a ratio of 8:1, which is nothing like a bomb.
    ///
    /// This reproduces the shape at the smallest size that crosses the old boundary:
    /// output just past 100 MB at a ratio far under the 100:1 bomb threshold.
    /// `Compression::none()` gives that ratio for free — stored deflate blocks, so
    /// both the encode and the decode run at memcpy speed — and the payload is fed in
    /// chunks so no third copy of it is ever materialised.
    #[test]
    fn should_accept_a_large_low_ratio_stream_the_flate_stage_itself_allows() {
        const OLD_PIPELINE_CAP: usize = 100 * 1024 * 1024;
        const CHUNK: usize = 1024 * 1024;
        const CHUNKS: usize = OLD_PIPELINE_CAP / CHUNK + 1;
        const DECOMPRESSED_LEN: usize = CHUNK * CHUNKS;

        const {
            assert!(
                DECOMPRESSED_LEN > OLD_PIPELINE_CAP,
                "the fixture must cross the cap it exists to test"
            )
        };
        assert!(
            DECOMPRESSED_LEN < default_max_decompressed_size(),
            "the default cap must be the flate stage's own ceiling, not a second lower one"
        );

        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::none());
        let chunk = vec![0u8; CHUNK];
        for _ in 0..CHUNKS {
            encoder.write_all(&chunk).unwrap();
        }
        drop(chunk);
        let compressed = encoder.finish().unwrap();

        let ratio = DECOMPRESSED_LEN as u64 / compressed.len().max(1) as u64;
        assert!(
            ratio <= DEFAULT_MAX_DECOMPRESSION_RATIO as u64,
            "the fixture must be rejectable only by the absolute cap, not the ratio check; ratio was {ratio}:1"
        );

        let filters = vec!["FlateDecode".to_string()];
        let decoded = decode_stream_with_options(&compressed, &filters, None, None)
            .expect("a large, low-ratio stream inside the flate ceiling must not be read as a bomb");
        assert_eq!(decoded.len(), DECOMPRESSED_LEN);
    }

    /// 1,000 bytes as 8 run-length codes of two bytes, written as hexadecimal digits.
    fn hexadecimal_runs(end: &str) -> Vec<u8> {
        // 7 runs of 128 bytes and one of 104. ~keep
        format!("{}9920{end}", "8120".repeat(7)).into_bytes()
    }

    #[test]
    fn work_counts_the_output_of_each_filter() {
        let filters = ["ASCIIHexDecode", "RunLengthDecode"].map(String::from);
        let data = hexadecimal_runs(">");
        let decode = |max_size, mut left| {
            let limits = ResourceLimits::default().with_max_decompressed_size(max_size);
            let decoded = decode_stream_within_work(&data, &filters, None, &limits, &mut left);
            (decoded.map(|decoded| decoded.len()).ok(), left)
        };
        assert_eq!(decode(0, 2_000), (Some(1_000), 984), "16 bytes and 1,000 bytes");
        assert_eq!(decode(1_000, 2_000), (Some(1_000), 984));
        assert_eq!(decode(999, 2_000), (None, 985));
        assert_eq!(decode(0, 1_016), (Some(1_000), 0));
        assert_eq!(decode(0, 1_015), (None, 0));
        assert_eq!(decode(0, 0), (None, 0));
    }

    #[test]
    fn the_crypt_filter_checks_the_limit_before_it_copies() {
        for (limit, fits) in [(0, true), (4, true), (3, false)] {
            assert_eq!(CryptDecoder.decode(b"q Q ", limit).is_ok(), fits, "{limit}");
            let complete = decode_complete_form_filter("Crypt", b"q Q ", limit, true);
            assert_eq!(complete.is_ok(), fits, "{limit}");
        }
        let form = |limit| {
            let limits = ResourceLimits::default().with_max_decompressed_size(limit);
            decode_complete_form_stream(b"q Q ", &["Crypt".to_string()], None, &limits, &[true])
        };
        assert_eq!(form(4).unwrap(), b"q Q ");
        assert!(matches!(form(3), Err(Error::LimitExceeded { max: 3, .. })));
    }

    /// Each last filter here writes nothing, so a decode that runs it succeeds.
    #[test]
    fn no_filter_runs_when_no_work_is_left() {
        let limits = ResourceLimits::default();
        for (filters, data, enough) in [
            (&["ASCIIHexDecode"][..], ">", 0),
            (&["ASCIIHexDecode", "RunLengthDecode"], "80>", 1),
        ] {
            let filters: Vec<String> = filters.iter().map(ToString::to_string).collect();
            let decode = |mut left| decode_stream_within_work(data.as_bytes(), &filters, None, &limits, &mut left);
            let refused = decode(enough);
            assert!(
                matches!(
                    refused,
                    Err(Error::LimitExceeded {
                        limit: "decode_work",
                        ..
                    })
                ),
                "{filters:?}: {refused:?}"
            );
            assert_eq!(decode(enough + 1).unwrap(), b"", "{filters:?}");
        }
    }

    /// The last code lacks its byte, so the second filter fails after the first one wrote 17 bytes.
    #[test]
    fn work_counts_the_filters_of_a_decode_that_fails() {
        let filters = ["ASCIIHexDecode", "RunLengthDecode"].map(String::from);
        let limits = ResourceLimits::default().with_max_decompressed_size(1_500);
        let mut left = 5_000;
        let decoded = decode_stream_within_work(&hexadecimal_runs("81>"), &filters, None, &limits, &mut left);
        assert!(matches!(decoded, Err(Error::Decode(_))), "{decoded:?}");
        assert_eq!(left, 5_000 - 17 - 1_500);
    }
}
