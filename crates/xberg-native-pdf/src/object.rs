//! PDF object types.

use crate::error::{Error, Result};
use crate::limits::ResourceLimits;
use std::borrow::Cow;

/// Borrows the caller's decryption callback for one stream.
pub(crate) type StreamDecryptor<'a> = &'a dyn Fn(&[u8]) -> Result<Vec<u8>>;

#[derive(Default)]
pub(crate) struct StreamFilterOptions {
    pub(crate) expected_filter_output_size: Option<usize>,
    pub(crate) image_stream: bool,
}

/// PDF object representation.
#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    /// Null object
    Null,
    /// Boolean value
    Boolean(bool),
    /// Integer value
    Integer(i64),
    /// Real (floating-point) value
    Real(f64),
    /// String (byte array)
    String(Vec<u8>),
    /// Name (starting with /)
    Name(String),
    /// Array of objects
    Array(Vec<Object>),
    /// Dictionary (key-value pairs)
    Dictionary(std::collections::HashMap<String, Object>),
    /// Stream (dictionary + data)
    Stream {
        /// Stream dictionary
        dict: std::collections::HashMap<String, Object>,
        /// Stream data
        data: bytes::Bytes,
    },
    /// Indirect object reference
    Reference(ObjectRef),
}

/// Reference to an indirect object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
pub struct ObjectRef {
    /// Object number
    pub id: u32,
    /// Generation number
    pub generation: u16,
}

impl ObjectRef {
    /// Create a new object reference.
    pub fn new(id: u32, generation: u16) -> Self {
        Self { id, generation }
    }
}

impl std::fmt::Display for ObjectRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} R", self.id, self.generation)
    }
}

/// Encode a Rust `&str` as a PDF text string byte sequence.
///
/// Uses PDFDocEncoding (direct code-point byte) for strings whose characters
/// all fall within U+0000–U+00FF.  Falls back to UTF-16BE with leading BOM
/// (`0xFE 0xFF`) for any string that contains a code point above U+00FF.
///
/// This is the encoding required by ISO 32000-2 §7.9.2 for all PDF text
/// strings (metadata fields, annotation text, bookmark titles, form field
/// values, page-label prefixes, etc.).
pub fn encode_pdf_text_string(s: &str) -> Vec<u8> {
    if s.chars().all(|c| (c as u32) <= 0x00FF) {
        s.chars().map(|c| c as u8).collect()
    } else {
        let mut buf = vec![0xFE_u8, 0xFF];
        for unit in s.encode_utf16() {
            buf.push((unit >> 8) as u8);
            buf.push((unit & 0xFF) as u8);
        }
        buf
    }
}

/// Decode a PDF text string byte sequence.
///
/// A text string is either PDFDocEncoding, UTF-16BE with a `FE FF` byte order
/// mark, or — in PDF 2.0 — UTF-8 with an `EF BB BF` byte order mark
/// (ISO 32000-1 §7.9.2.2, ISO 32000-2 §7.9.2.2). UTF-16LE with a `FF FE` BOM is
/// accepted leniently because producers emit it even though it is not the
/// specified form. Valid UTF-8 without a BOM is also accepted leniently.
///
/// Language-tag escape sequences (`ESC` … `ESC`, §7.9.2.2) are removed, as is
/// the trailing NUL terminator some producers append to C-string text.
pub fn decode_pdf_text_string(bytes: &[u8]) -> String {
    let decoded = if bytes.starts_with(&[0xFE, 0xFF]) {
        decode_utf16(&bytes[2..], u16::from_be_bytes)
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        decode_utf16(&bytes[2..], u16::from_le_bytes)
    } else if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&bytes[3..]).into_owned()
    } else {
        match std::str::from_utf8(bytes) {
            Ok(text) => text.to_string(),
            Err(_) => bytes
                .iter()
                .filter_map(|&b| crate::fonts::font_dict::pdfdoc_encoding_lookup(b))
                .collect(),
        }
    };
    strip_language_tags(&decoded).trim_end_matches('\0').to_string()
}

fn decode_utf16(bytes: &[u8], to_unit: fn([u8; 2]) -> u16) -> String {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|chunk| to_unit(*chunk)).collect();
    String::from_utf16_lossy(&units)
}

/// Remove `ESC`-delimited language identifiers (§7.9.2.2). An unterminated
/// escape sequence is kept as-is rather than swallowing the rest of the string.
fn strip_language_tags(text: &str) -> String {
    if !text.contains('\u{1B}') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('\u{1B}') {
        out.push_str(&rest[..start]);
        let after_escape = &rest[start + 1..];
        match after_escape.find('\u{1B}') {
            Some(end) => rest = &after_escape[end + 1..],
            None => {
                out.push_str(&rest[start..]);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

impl Object {
    /// Create a PDF text string object from a Rust string.
    ///
    /// Accepts `&str`, `String`, or any type that implements `AsRef<str>`.
    /// Encodes using PDFDocEncoding for characters within U+0000–U+00FF,
    /// or UTF-16BE with BOM for strings that contain characters above U+00FF.
    pub fn text_string(s: impl AsRef<str>) -> Self {
        Object::String(encode_pdf_text_string(s.as_ref()))
    }

    /// Get the type name of this object (without data).
    ///
    /// Returns a human-readable type name like "String", "Array", "Dictionary", etc.
    /// without including the actual data content.
    pub fn type_name(&self) -> &'static str {
        match self {
            Object::Null => "Null",
            Object::Boolean(_) => "Boolean",
            Object::Integer(_) => "Integer",
            Object::Real(_) => "Real",
            Object::String(_) => "String",
            Object::Name(_) => "Name",
            Object::Array(_) => "Array",
            Object::Dictionary(_) => "Dictionary",
            Object::Stream { .. } => "Stream",
            Object::Reference(_) => "Reference",
        }
    }

    /// Try to cast to integer.
    pub fn as_integer(&self) -> Option<i64> {
        match self {
            Object::Integer(i) => Some(*i),
            _ => None,
        }
    }

    /// Try to cast to name.
    pub fn as_name(&self) -> Option<&str> {
        match self {
            Object::Name(s) => Some(s),
            _ => None,
        }
    }

    /// Try to cast to dictionary. Works for both Dictionary and Stream objects.
    pub fn as_dict(&self) -> Option<&std::collections::HashMap<String, Object>> {
        match self {
            Object::Dictionary(d) => Some(d),
            Object::Stream { dict, .. } => Some(dict),
            _ => None,
        }
    }

    /// Try to cast to array.
    pub fn as_array(&self) -> Option<&Vec<Object>> {
        match self {
            Object::Array(arr) => Some(arr),
            _ => None,
        }
    }

    /// Try to cast to reference.
    pub fn as_reference(&self) -> Option<ObjectRef> {
        match self {
            Object::Reference(r) => Some(*r),
            _ => None,
        }
    }

    /// Try to cast to boolean.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Object::Boolean(b) => Some(*b),
            _ => None,
        }
    }

    /// Try to cast to real number.
    pub fn as_real(&self) -> Option<f64> {
        match self {
            Object::Real(r) => Some(*r),
            _ => None,
        }
    }

    /// Try to cast to string (bytes).
    pub fn as_string(&self) -> Option<&[u8]> {
        match self {
            Object::String(s) => Some(s),
            _ => None,
        }
    }

    /// Check if object is null.
    pub fn is_null(&self) -> bool {
        matches!(self, Object::Null)
    }

    /// Decode stream data using filters specified in the stream dictionary.
    ///
    /// This is a convenience method that calls `decode_stream_data_with_decryption`
    /// with no encryption parameters.
    ///
    /// # Returns
    ///
    /// The decoded stream data, or an error if this is not a stream object
    /// or if decoding fails.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// use xberg_native_pdf::object::Object;
    ///
    /// # fn example(stream_obj: Object) -> Result<(), Box<dyn std::error::Error>> {
    /// let decoded_data = stream_obj.decode_stream_data()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn decode_stream_data(&self) -> Result<Vec<u8>> {
        self.decode_stream_data_with_decryption(None, 0, 0)
    }

    /// [`Self::decode_stream_data`] under the given limits instead of the defaults.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] when the decoded data passes a limit, and the errors of
    /// [`Self::decode_stream_data`] otherwise.
    pub fn decode_stream_data_with_limits(&self, limits: &ResourceLimits) -> Result<Vec<u8>> {
        self.decode_stream_data_with_decryption_and_expected_size(
            None,
            0,
            0,
            StreamFilterOptions::default(),
            None,
            limits,
        )
    }

    /// [`Self::decode_stream_data_with_limits`] that also takes what it writes from `work_left`, and stops before it
    /// writes more than is left. A stream without a filter is copied only when its length is within both limits.
    ///
    /// A decode that fails takes the output of its earlier filters and the most that the failed one may have written.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] when the data passes a limit or the work that is left, and the errors of
    /// [`Self::decode_stream_data`] otherwise.
    #[doc(hidden)]
    pub fn decode_stream_data_within_work(&self, limits: &ResourceLimits, work_left: &mut usize) -> Result<Vec<u8>> {
        let Object::Stream { dict, data } = self else {
            return Err(Error::InvalidObjectType {
                expected: "Stream".to_string(),
                found: self.type_name().to_string(),
            });
        };
        let decode_parms = dict.get("DecodeParms");
        let mut filters = dict.get("Filter").map(extract_filter_names).unwrap_or_default();
        if filters.is_empty() {
            crate::decoders::spend_work(work_left, data.len())?;
            crate::decoders::check_output_cap("", data.len(), limits.max_decompressed_size)?;
            return Ok(data.to_vec());
        }
        mark_late_change_lzw(&mut filters, decode_parms);
        let params = extract_decode_params(decode_parms);
        crate::decoders::decode_stream_within_work(data, &filters, params.as_ref(), limits, work_left)
    }

    /// Decode a stream the reader parses as an object stream.
    ///
    /// A stream with `/Type /ObjStm` draws its inflate past 100:1 from the document's budget, because the
    /// packed dictionaries repeat their keys and a valid stream compresses past 100:1. A stream without
    /// that type keeps the check. Only the object stream parser calls this.
    pub(crate) fn decode_object_stream_data(
        &self,
        decryption_fn: Option<StreamDecryptor<'_>>,
        obj_num: u32,
        gen_num: u32,
        budget: &crate::objstm::ObjectStreamInflateBudget,
    ) -> Result<Vec<u8>> {
        let Object::Stream { dict, data } = self else {
            return Err(Error::InvalidObjectType {
                expected: "Stream".to_string(),
                found: self.type_name().to_string(),
            });
        };
        let decrypted_data = decrypt_stream_data(data, decryption_fn, obj_num, gen_num)?;
        let mut filters = dict.get("Filter").map(extract_filter_names).unwrap_or_default();
        if filters.is_empty() {
            return Ok(decrypted_data.into_owned());
        }
        mark_late_change_lzw(&mut filters, dict.get("DecodeParms"));
        let decode_params = extract_decode_params(dict.get("DecodeParms"));
        let typed = dict.get("Type").and_then(|t| t.as_name()) == Some("ObjStm");
        let options = if typed {
            budget.options_for(decrypted_data.len())
        } else {
            budget.limits().clone()
        };
        let decoded = crate::decoders::decode_stream_with_options(
            &decrypted_data,
            &filters,
            decode_params.as_ref(),
            Some(&options),
        )?;
        if typed {
            budget.charge(decrypted_data.len(), decoded.len());
        }
        Ok(decoded)
    }

    pub(crate) fn decode_image_stream_data(
        &self,
        expected_filter_output_size: Option<usize>,
        limits: &ResourceLimits,
    ) -> Result<Vec<u8>> {
        self.decode_stream_data_with_decryption_and_expected_size(
            None,
            0,
            0,
            StreamFilterOptions {
                expected_filter_output_size,
                image_stream: true,
            },
            None,
            limits,
        )
    }

    /// Decode stream data with optional decryption.
    ///
    /// PDF Spec: Section 7.6.2 - General Encryption Algorithm states that streams
    /// must be decrypted BEFORE applying filters (decompression).
    ///
    /// # Arguments
    ///
    /// * `decryption_fn` - Optional decryption function (from EncryptionHandler)
    /// * `obj_num` - Object number (for encryption key derivation)
    /// * `gen_num` - Generation number (for encryption key derivation)
    ///
    /// # Returns
    ///
    /// The decoded stream data, or an error if decoding/decryption fails.
    pub fn decode_stream_data_with_decryption(
        &self,
        decryption_fn: Option<StreamDecryptor<'_>>,
        obj_num: u32,
        gen_num: u32,
    ) -> Result<Vec<u8>> {
        self.decode_stream_data_with_decryption_and_expected_size(
            decryption_fn,
            obj_num,
            gen_num,
            StreamFilterOptions::default(),
            None,
            &ResourceLimits::default(),
        )
    }

    pub(crate) fn decode_stream_data_with_decryption_and_expected_size(
        &self,
        decryption_fn: Option<StreamDecryptor<'_>>,
        obj_num: u32,
        gen_num: u32,
        options: StreamFilterOptions,
        byte_limit: Option<usize>,
        limits: &ResourceLimits,
    ) -> Result<Vec<u8>> {
        let StreamFilterOptions {
            expected_filter_output_size,
            image_stream,
        } = options;
        match self {
            Object::Stream { dict, data } => {
                // Step 1: Decrypt stream data BEFORE applying filters
                // PDF Spec: Section 7.6.2 - Encryption must be applied before compression ~keep
                let decrypted_data = decrypt_stream_data(data, decryption_fn, obj_num, gen_num)?;

                // Step 2: Apply filters (decompression)
                // PDF Spec: ISO 32000-1:2008, Section 7.3.8.2 - Stream Objects ~keep
                let filter = dict.get("Filter");
                if byte_limit.is_some() && !valid_form_filter_entry(filter) {
                    return Err(Error::Decode("invalid Form filter entry".into()));
                }
                let mut filters = filter.map(extract_filter_names).unwrap_or_default();
                // The bounded Form decoder reads `/EarlyChange` itself. ~keep
                if byte_limit.is_none() {
                    mark_late_change_lzw(&mut filters, dict.get("DecodeParms"));
                }

                if filters.is_empty() {
                    if let Some(limit) = byte_limit
                        && decrypted_data.len() > limit
                    {
                        return Err(Error::Decode(format!("unfiltered stream exceeds {limit} bytes")));
                    }
                    Ok(decrypted_data.into_owned())
                } else {
                    // Get decode parameters if present
                    // PDF Spec: ISO 32000-1:2008, Section 7.4.2 - DecodeParms ~keep
                    if image_stream
                        && let Some(predictors) = filter_predictor_params(dict.get("Filter"), dict.get("DecodeParms"))
                    {
                        return crate::decoders::decode_stream_with_filter_predictors(
                            &decrypted_data,
                            &filters,
                            &predictors,
                            expected_filter_output_size,
                            limits,
                        );
                    }
                    let decode_parms = dict.get("DecodeParms");
                    if let Some(limit) = byte_limit {
                        return decode_bounded_form_filters(&decrypted_data, &filters, decode_parms, limit, limits);
                    }
                    let decode_params = extract_decode_params(decode_parms);

                    if let Some(expected_size) = expected_filter_output_size {
                        crate::decoders::decode_stream_with_params_and_expected_size(
                            &decrypted_data,
                            &filters,
                            decode_params.as_ref(),
                            expected_size,
                            limits,
                        )
                    } else {
                        crate::decoders::decode_stream_with_options(
                            &decrypted_data,
                            &filters,
                            decode_params.as_ref(),
                            Some(limits),
                        )
                    }
                }
            }
            Object::Dictionary(dict) if byte_limit.is_none() => {
                // Per ISO 32000, every stream is a dictionary. Some PDFs (e.g.,
                // SafeDocs Dialect-StreamIsDict.pdf) store objects as plain
                // dictionaries where a stream is expected. Treat as empty stream. ~keep
                crate::diagnostics::diag_warn!("dictionary used where stream expected; treating as empty stream");
                let filters = dict.get("Filter").map(extract_filter_names).unwrap_or_default();
                if filters.is_empty() {
                    Ok(Vec::new())
                } else {
                    let decode_params = extract_decode_params(dict.get("DecodeParms"));
                    crate::decoders::decode_stream_with_options(&[], &filters, decode_params.as_ref(), Some(limits))
                }
            }
            _ => Err(Error::InvalidObjectType {
                expected: "Stream".to_string(),
                found: self.type_name().to_string(),
            }),
        }
    }
}

fn valid_form_filter_entry(filter: Option<&Object>) -> bool {
    match filter {
        None | Some(Object::Null | Object::Name(_)) => true,
        Some(Object::Array(filters)) => filters.iter().all(|filter| filter.as_name().is_some()),
        _ => false,
    }
}

fn decode_bounded_form_filters(
    data: &[u8],
    filters: &[String],
    decode_parms: Option<&Object>,
    limit: usize,
    limits: &ResourceLimits,
) -> Result<Vec<u8>> {
    // The decoder API reserves zero for an unlimited cap.
    let cap = match limits.max_decompressed_size {
        0 => limit.max(1),
        size => size.min(limit.max(1)),
    };
    let options = limits.clone().with_max_decompressed_size(cap);
    let predictors = extract_decode_params(decode_parms);
    let early_changes = form_lzw_early_changes(filters, decode_parms)?;
    let decoded =
        crate::decoders::decode_complete_form_stream(data, filters, predictors.as_ref(), &options, &early_changes)?;
    if decoded.len() > limit {
        return Err(Error::Decode(format!("filtered stream exceeds {limit} bytes")));
    }
    Ok(decoded)
}

pub(crate) fn mark_late_change_lzw(filters: &mut [String], decode_parms: Option<&Object>) {
    for (index, filter) in filters.iter_mut().enumerate() {
        // The marker is this crate's own name: a file that spells it gets an unsupported filter. ~keep
        if filter == crate::decoders::LZW_LATE_CHANGE_FILTER {
            filter.insert(0, '/');
        }
        let parms = match decode_parms {
            Some(Object::Array(stages)) => stages.get(index).and_then(Object::as_dict),
            Some(Object::Dictionary(parms)) if index == 0 => Some(parms),
            _ => None,
        };
        if crate::decoders::is_lzw_filter(filter)
            && matches!(
                parms.and_then(|parms| parms.get("EarlyChange")),
                Some(Object::Integer(0))
            )
        {
            *filter = crate::decoders::LZW_LATE_CHANGE_FILTER.to_string();
        }
    }
}

fn form_lzw_early_changes(filters: &[String], decode_parms: Option<&Object>) -> Result<Vec<bool>> {
    filters
        .iter()
        .enumerate()
        .map(|(index, filter)| {
            if !crate::decoders::is_lzw_filter(filter) {
                return Ok(true);
            }
            let parms = match decode_parms {
                Some(Object::Array(stages)) => stages.get(index).and_then(Object::as_dict),
                Some(Object::Dictionary(parms)) if index == 0 => Some(parms),
                _ => None,
            };
            match parms.and_then(|parms| parms.get("EarlyChange")) {
                None | Some(Object::Null | Object::Integer(1)) => Ok(true),
                Some(Object::Integer(0)) => Ok(false),
                _ => Err(Error::Decode("LZWDecode: EarlyChange must be 0 or 1".into())),
            }
        })
        .collect()
}

/// Decrypts a stream's raw bytes before any filter is applied, or returns them unchanged
/// when there is no decryption function (per ISO 32000-1:2008 §7.6.2, decryption happens
/// before decompression).
///
/// IMPORTANT: for encrypted streams, whitespace must NOT be trimmed before decryption —
/// encrypted data is binary and trimming could corrupt it (especially for AES, where the
/// first 16 bytes are the IV). Unencrypted `data` is likewise returned untrimmed: the
/// parser's `parse_stream_data` already consumes exactly one EOL after the `stream`
/// keyword per §7.3.8.1, so `data` begins with the first byte of actual stream content —
/// re-trimming CR/LF here would corrupt binary streams that legitimately start with 0x0A
/// or 0x0D (e.g. an Indexed palette whose first CMYK byte is 0x0D). ~keep
///
/// Split out of [`Object::decode_stream_data_with_decryption_and_expected_size`] purely
/// to shorten that method.
fn decrypt_stream_data<'a>(
    data: &'a [u8],
    decryption_fn: Option<StreamDecryptor<'_>>,
    obj_num: u32,
    gen_num: u32,
) -> Result<Cow<'a, [u8]>> {
    let Some(decrypt) = decryption_fn else {
        return Ok(Cow::Borrowed(data));
    };

    tracing::debug!(
        object_id = obj_num,
        generation = gen_num,
        bytes = data.len(),
        "decrypting stream"
    );
    match decrypt(data) {
        Ok(data) => {
            tracing::debug!(bytes = data.len(), "decryption successful");
            Ok(Cow::Owned(data))
        }
        Err(error) => {
            crate::diagnostics::diag_error!(
                object_id = obj_num,
                generation = gen_num,
                error_code = error.telemetry_code(),
                error_offset = ?error.telemetry_offset(),
                "decryption failed"
            );
            Err(error)
        }
    }
}

/// Extract filter names from a Filter object.
///
/// The Filter entry can be either:
/// - A single Name (e.g., /FlateDecode)
/// - An Array of Names (e.g., [/ASCII85Decode /FlateDecode])
pub(crate) fn extract_filter_names(filter_obj: &Object) -> Vec<String> {
    match filter_obj {
        Object::Name(name) => vec![name.clone()],
        Object::Array(arr) => arr
            .iter()
            .filter_map(|obj| obj.as_name().map(|s| s.to_string()))
            .collect(),
        _ => vec![],
    }
}

pub(crate) fn filter_predictor_params(
    filters: Option<&Object>,
    params: Option<&Object>,
) -> Option<Vec<Option<crate::decoders::DecodeParams>>> {
    let (Object::Array(filters), Object::Array(params)) = (filters?, params?) else {
        return None;
    };
    if filters.iter().any(|filter| filter.as_name().is_none()) {
        return None;
    }
    Some(
        filters
            .iter()
            .enumerate()
            .map(|(index, filter)| {
                let name = filter.as_name()?;
                if !crate::decoders::supports_filter_predictor(name) {
                    return None;
                }
                let Object::Dictionary(dict) = params.get(index)? else {
                    return None;
                };
                Some(parse_predictor_params(dict))
            })
            .collect(),
    )
}

/// Extract decode parameters from a DecodeParms object.
///
/// PDF Spec: ISO 32000-1:2008, Section 7.4.2 - LZWDecode and FlateDecode Parameters
///
/// The DecodeParms entry can be:
/// - A dictionary (for single filter)
/// - An array of dictionaries (for multiple filters)
/// - Null or absent (no parameters)
///
/// This function extracts predictor parameters used for PNG/TIFF encoding.
pub(crate) fn extract_decode_params(params_obj: Option<&Object>) -> Option<crate::decoders::DecodeParams> {
    let dict = match params_obj? {
        Object::Dictionary(d) => d,
        Object::Array(arr) => arr.iter().filter_map(|obj| obj.as_dict()).next()?,
        _ => return None,
    };

    Some(parse_predictor_params(dict))
}

fn parse_predictor_params(dict: &std::collections::HashMap<String, Object>) -> crate::decoders::DecodeParams {
    // Extract predictor parameters per PDF Spec Table 3.7 ~keep
    let predictor = dict.get("Predictor").and_then(|obj| obj.as_integer()).unwrap_or(1); // Default: no prediction ~keep

    let columns = dict.get("Columns").and_then(|obj| obj.as_integer()).unwrap_or(1) as usize;

    let colors = dict.get("Colors").and_then(|obj| obj.as_integer()).unwrap_or(1) as usize;

    let bits_per_component = dict
        .get("BitsPerComponent")
        .and_then(|obj| obj.as_integer())
        .unwrap_or(8) as usize;

    crate::decoders::DecodeParams {
        predictor,
        columns,
        colors,
        bits_per_component,
    }
}

/// Extract CCITT-specific decode parameters from a DecodeParms object.
///
/// PDF Spec: ISO 32000-1:2008, Section 7.4.6 - CCITTFaxDecode Filter Parameters
///
/// The DecodeParms entry can be:
/// - A dictionary (for single filter)
/// - An array of dictionaries (for multiple filters)
/// - Null or absent (no parameters, use defaults)
///
/// CCITT parameters:
/// - /K: Group indicator (-1=Group 4, 0=Group 3 1-D, >0=Group 3 2-D)
/// - /Columns: Image width in pixels
/// - /Rows: Number of encoded rows (0 or absent leaves it unspecified)
/// - /BlackIs1: Pixel interpretation (false=white is 0, true=white is 1)
/// - /EndOfLine: Include EOL code (default false)
/// - /EncodedByteAlign: Byte-aligned encoding (default false)
/// - /EndOfBlock: Include RTC code (default true)
pub fn extract_ccitt_params(params_obj: Option<&Object>) -> Option<crate::decoders::CcittParams> {
    extract_ccitt_params_with_width(params_obj, None)
}

/// Extract CCITT decompression parameters from a PDF object with optional width override.
///
/// This function extracts CCITT Group 3 or Group 4 decompression parameters from a PDF
/// /DecodeParms dictionary. If image_width is provided, it will be used as the /Columns
/// parameter, overriding any value in the dictionary.
///
/// # Arguments
/// * `params_obj` - Optional PDF object containing CCITT parameters (Dictionary or Array)
/// * `image_width` - Optional width override to use as /Columns parameter
///
/// # Returns
/// Some(CcittParams) if valid parameters are found, None otherwise
pub fn extract_ccitt_params_with_width(
    params_obj: Option<&Object>,
    image_width: Option<u32>,
) -> Option<crate::decoders::CcittParams> {
    let dict = match params_obj? {
        Object::Dictionary(dict) => dict,
        Object::Array(params) => params.iter().find_map(Object::as_dict)?,
        _ => return None,
    };
    ccitt_params_from_dict(dict, image_width)
}

pub(crate) fn extract_ccitt_params_with_width_at_index(
    params_obj: Option<&Object>,
    filter_index: usize,
    image_width: Option<u32>,
) -> Option<crate::decoders::CcittParams> {
    let dict = match params_obj? {
        Object::Dictionary(d) => d,
        Object::Array(arr) => arr.get(filter_index)?.as_dict()?,
        _ => return None,
    };
    ccitt_params_from_dict(dict, image_width)
}

fn ccitt_params_from_dict(
    dict: &std::collections::HashMap<String, Object>,
    image_width: Option<u32>,
) -> Option<crate::decoders::CcittParams> {
    let k = dict.get("K").and_then(|obj| obj.as_integer()).unwrap_or(0);

    let columns = dict
        .get("Columns")
        .and_then(|obj| obj.as_integer())
        .map(|v| v as u32)
        .or(image_width)
        .unwrap_or(1);

    let rows = dict
        .get("Rows")
        .and_then(|obj| obj.as_integer())
        .and_then(|rows| u32::try_from(rows).ok())
        .filter(|&rows| rows > 0);

    let black_is_1 = dict.get("BlackIs1").and_then(|obj| obj.as_bool()).unwrap_or(false);

    let end_of_line = dict.get("EndOfLine").and_then(|obj| obj.as_bool()).unwrap_or(false);

    let encoded_byte_align = dict
        .get("EncodedByteAlign")
        .and_then(|obj| obj.as_bool())
        .unwrap_or(false);

    let end_of_block = dict.get("EndOfBlock").and_then(|obj| obj.as_bool()).unwrap_or(true);

    Some(crate::decoders::CcittParams {
        k,
        columns,
        rows,
        black_is_1,
        end_of_line,
        encoded_byte_align,
        end_of_block,
    })
}

#[cfg(test)]
mod tests;
