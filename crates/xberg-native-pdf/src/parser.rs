//! PDF object parser.
//!
//! This module provides parsing of PDF objects by combining tokens from the lexer
//! into complete objects (arrays, dictionaries, indirect references, etc.).
//!
//! # Architecture
//!
//! The parser uses a recursive descent approach:
//! 1. Read token from lexer
//! 2. Based on token type, decide how to parse
//! 3. For composite types (arrays, dicts), recursively parse contents
//!
//! # Error Handling
//!
//! All parsing functions return `IResult` from nom. Parse errors contain
//! descriptive messages about what went wrong and where.

use crate::error::{Error, Result};
use crate::lexer::{Token, token, token_lenient};
use crate::object::{Object, ObjectRef};
use nom::IResult;
use std::collections::HashMap;

/// Maximum object nesting depth for `parse_object` <-> `parse_array` /
/// `parse_dictionary` mutual recursion.
///
/// Without this bound, an object body such as `[[[[[...` or
/// `<</A<</A<</A...` with tens of thousands of opening brackets recurses
/// `parse_object` -> `parse_array`/`parse_dictionary` -> `parse_object` with
/// no limit, which overflows the call stack. A stack overflow is a
/// SIGSEGV/abort, not a catchable panic, so it takes down the whole host
/// process — no `catch_unwind` at any extractor boundary can contain it.
const MAX_OBJECT_NESTING_DEPTH: usize = 100;
const MAX_CONTAINER_ENTRIES: usize = 1_000_000;

/// Decode escape sequences in PDF literal strings.
///
/// PDF literal strings (enclosed in parentheses) support escape sequences
/// per ISO 32000-1:2008, Section 7.3.4.2:
///
/// - `\n` → Line Feed (0x0A)
/// - `\r` → Carriage Return (0x0D)
/// - `\t` → Horizontal Tab (0x09)
/// - `\b` → Backspace (0x08)
/// - `\f` → Form Feed (0x0C)
/// - `\(` → Left Parenthesis
/// - `\)` → Right Parenthesis
/// - `\\` → Backslash
/// - `\ddd` → Character with octal code (1-3 digits)
/// - `\<newline>` → Line continuation (ignored)
///
/// # Examples
///
/// ```ignore
/// # // `parser` is a crate-internal module (see `src/lib.rs`), so this
/// # // example is illustrative only and does not compile as a doctest.
/// # use xberg_native_pdf::parser::decode_literal_string_escapes;
/// let input = b"Section \\247 71.01";
/// let decoded = decode_literal_string_escapes(input);
/// assert_eq!(decoded, b"Section \xa7 71.01"); // \247 = § (section sign)
/// ```
pub fn decode_literal_string_escapes(raw: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(raw.len());
    let mut i = 0;

    while i < raw.len() {
        if raw[i] == b'\\' && i + 1 < raw.len() {
            match raw[i + 1] {
                b'n' => {
                    result.push(b'\n');
                    i += 2;
                }
                b'r' => {
                    result.push(b'\r');
                    i += 2;
                }
                b't' => {
                    result.push(b'\t');
                    i += 2;
                }
                b'b' => {
                    result.push(8);
                    i += 2;
                }
                b'f' => {
                    result.push(12);
                    i += 2;
                }
                b'(' => {
                    result.push(b'(');
                    i += 2;
                }
                b')' => {
                    result.push(b')');
                    i += 2;
                }
                b'\\' => {
                    result.push(b'\\');
                    i += 2;
                }
                // Line continuation: \<newline> is ignored ~keep
                b'\n' => {
                    i += 2;
                }
                b'\r' => {
                    i += 2;
                    if i < raw.len() && raw[i] == b'\n' {
                        i += 1;
                    }
                }
                // Octal escape: \ddd (1-3 octal digits) ~keep
                c if c.is_ascii_digit() && c < b'8' => {
                    let start = i + 1;
                    let mut octal_value = 0u32;
                    let mut octal_len = 0;

                    for j in 0..3 {
                        if start + j < raw.len() {
                            let digit = raw[start + j];
                            if (b'0'..b'8').contains(&digit) {
                                octal_value = octal_value * 8 + (digit - b'0') as u32;
                                octal_len += 1;
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }

                    if octal_len > 0 {
                        // Octal value must fit in a byte ~keep
                        result.push((octal_value & 0xFF) as u8);
                        i += 1 + octal_len;
                    } else {
                        result.push(b'\\');
                        i += 1;
                    }
                }
                // ISO 32000-1 §7.3.4.2: the backslash of an undefined escape is ignored ~keep
                _ => {
                    i += 1;
                }
            }
        } else {
            result.push(raw[i]);
            i += 1;
        }
    }

    result
}

/// Parse a PDF object from input bytes.
///
/// This is the main entry point for parsing PDF objects. It handles all
/// PDF object types:
/// - Primitives: null, boolean, integer, real, string, name
/// - Composites: array, dictionary
/// - References: indirect object references (10 0 R)
///
/// # Example
///
/// ```ignore
/// // `parser` is a crate-internal module (see `src/lib.rs`), so this
/// // example is illustrative only and does not compile as a doctest.
/// use xberg_native_pdf::parser::parse_object;
///
/// let input = b"[ 1 2 /Name ]";
/// let (remaining, obj) = parse_object(input).unwrap();
/// ```
///
/// # Errors
///
/// Returns `Err` if:
/// - Input is not a valid PDF object
/// - Nested structures are malformed (unclosed arrays/dicts)
/// - Hex strings contain invalid hex digits
pub fn parse_object(input: &[u8]) -> IResult<&[u8], Object> {
    parse_object_at_depth(input, 0, false)
}

pub(crate) fn parse_strict_object(input: &[u8]) -> IResult<&[u8], Object> {
    parse_object_at_depth(input, 0, true)
}

fn checked_reference(id: i64, generation: i64) -> Option<ObjectRef> {
    Some(ObjectRef::new(u32::try_from(id).ok()?, u16::try_from(generation).ok()?))
}

/// Depth-tracking implementation behind [`parse_object`].
///
/// `depth` counts container nesting: it is 0 for a top-level object and
/// increases by 1 each time `parse_array`/`parse_dictionary` recurse back
/// into this function for an element/value. See [`MAX_OBJECT_NESTING_DEPTH`]
/// for why this exists.
fn parse_object_at_depth(input: &[u8], depth: usize, strict: bool) -> IResult<&[u8], Object> {
    parse_object_at_depth_with(input, depth, strict, None, None)
}

/// Reads the byte count held by the object an indirect stream `/Length` names.
pub(crate) type LengthOf<'f> = &'f dyn Fn(ObjectRef) -> Option<usize>;

/// Parse one lenient object whose stream payload, when `input` lies inside `source`, is a
/// zero-copy slice of `source` rather than a copy. Falls back to copying for any payload
/// outside `source`. `length_of` resolves an indirect `/Length`.
pub(crate) fn parse_object_shared<'a>(
    input: &'a [u8],
    source: &bytes::Bytes,
    length_of: LengthOf<'_>,
) -> IResult<&'a [u8], Object> {
    parse_object_at_depth_with(input, 0, false, Some(source), Some(length_of))
}

/// The bytes of `data`: a slice of `source` when `data` lies inside it, a copy otherwise.
pub(crate) fn shared_or_copied(source: Option<&bytes::Bytes>, data: &[u8]) -> bytes::Bytes {
    if let Some(source) = source {
        let base = source.as_ptr() as usize;
        let start = (data.as_ptr() as usize).wrapping_sub(base);
        if let Some(end) = start.checked_add(data.len())
            && start <= source.len()
            && end <= source.len()
        {
            return source.slice(start..end);
        }
    }
    bytes::Bytes::copy_from_slice(data)
}

fn parse_object_at_depth_with<'a>(
    input: &'a [u8],
    depth: usize,
    strict: bool,
    source: Option<&bytes::Bytes>,
    length_of: Option<LengthOf<'_>>,
) -> IResult<&'a [u8], Object> {
    let object_input = input;
    let (input, tok) = token(input)?;

    match tok {
        Token::Null => Ok((input, Object::Null)),
        Token::True => Ok((input, Object::Boolean(true))),
        Token::False => Ok((input, Object::Boolean(false))),

        Token::Integer(i) => {
            // Could be a plain integer OR the start of an indirect reference (obj_num gen R)
            // Try to parse as reference first ~keep

            if let Ok((input2, Token::Integer(generation))) = token(input)
                && let Ok((input3, Token::R)) = token(input2)
            {
                let reference = if strict {
                    checked_reference(i, generation).ok_or_else(|| {
                        nom::Err::Failure(nom::error::Error::new(object_input, nom::error::ErrorKind::Verify))
                    })?
                } else {
                    match checked_reference(i, generation) {
                        Some(reference) => reference,
                        None => return Ok((input3, Object::Null)),
                    }
                };
                return Ok((input3, Object::Reference(reference)));
            }

            Ok((input, Object::Integer(i)))
        }

        Token::Real(r) => Ok((input, Object::Real(r))),

        Token::LiteralString(bytes) => {
            // Decode escape sequences per ISO 32000-1:2008, Section 7.3.4.2 ~keep
            let decoded = decode_literal_string_escapes(bytes);
            Ok((input, Object::String(decoded)))
        }

        Token::HexString(hex_bytes) => match decode_hex(hex_bytes) {
            Ok(decoded) => Ok((input, Object::String(decoded))),
            Err(_) => Err(nom::Err::Failure(nom::error::Error::new(
                input,
                nom::error::ErrorKind::Fail,
            ))),
        },

        Token::Name(name) => Ok((input, Object::Name(name))),

        Token::ArrayStart => parse_array(input, depth, strict),

        Token::DictStart => {
            let (remaining, dict_obj) = parse_dictionary(input, depth, strict)?;

            if !strict && let Ok((stream_input, Token::StreamStart)) = token(remaining) {
                let dict = match dict_obj {
                    Object::Dictionary(d) => d,
                    _ => {
                        // parse_dictionary guarantees Dictionary return type
                        // This should never happen, but handle gracefully if it does ~keep
                        return Err(nom::Err::Error(nom::error::Error::new(
                            input,
                            nom::error::ErrorKind::Tag,
                        )));
                    }
                };

                let (final_input, stream_data) = parse_stream_data(stream_input, &dict, length_of)?;

                return Ok((
                    final_input,
                    Object::Stream {
                        dict,
                        data: shared_or_copied(source, stream_data),
                    },
                ));
            }

            Ok((remaining, dict_obj))
        }

        _ => Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Tag,
        ))),
    }
}

pub(crate) fn declared_stream_end_at(input: &[u8], length: usize) -> bool {
    let Some(remaining) = input.get(length..) else {
        return false;
    };
    let Ok((remaining, _)) = crate::lexer::skip_ws(remaining.trim_ascii_start()) else {
        return false;
    };
    remaining.starts_with(b"endstream") && matches!(token(remaining), Ok((_, Token::StreamEnd)))
}

/// How far past an `endobj` it skipped the scan still looks for another one. A string that never
/// closes hides every keyword after it, so the first one skipped then ends the object.
const MAX_SKIPPED_ENDOBJ_REACH: usize = 64 * 1024;

/// Finds the `endobj` that ends an object, passing over the ones inside literal strings and
/// comments. Past a `stream` keyword the bytes are payload, where the first match counts.
#[derive(Default)]
pub(crate) struct EndobjScanner {
    string_depth: usize,
    escaped: bool,
    in_comment: bool,
    in_stream: bool,
    /// The first `endobj` passed over, for an object that turns out to have no other.
    pub(crate) skipped: Option<usize>,
}

impl EndobjScanner {
    /// Scan the next `chunk` of the object, which starts at offset `base` and splits no keyword.
    /// Returns the offset of the object's end once it is known.
    pub(crate) fn scan(&mut self, chunk: &[u8], base: usize) -> Option<usize> {
        if self.in_stream {
            return memchr::memmem::find(chunk, b"endobj").map(|position| base + position);
        }
        for (i, &byte) in chunk.iter().enumerate() {
            if byte == b'e' && chunk[i..].starts_with(b"endobj") {
                if self.in_stream || (self.string_depth == 0 && !self.in_comment) {
                    return Some(base + i);
                }
                self.skipped.get_or_insert(base + i);
            }
            if self.in_stream {
                continue;
            }
            if self.in_comment {
                self.in_comment = !matches!(byte, b'\r' | b'\n');
            } else if self.string_depth > 0 {
                match byte {
                    _ if self.escaped => self.escaped = false,
                    b'\\' => self.escaped = true,
                    b'(' => self.string_depth += 1,
                    b')' => self.string_depth -= 1,
                    _ => {}
                }
            } else {
                match byte {
                    b'(' => self.string_depth = 1,
                    b'%' => self.in_comment = true,
                    b's' => self.in_stream = is_stream_keyword(chunk, i),
                    _ => {}
                }
            }
        }
        self.skipped
            .filter(|&skipped| base + chunk.len() - skipped > MAX_SKIPPED_ENDOBJ_REACH)
    }
}

/// Whether the `stream` keyword, not `endstream` or a name, starts at `chunk[at]`.
fn is_stream_keyword(chunk: &[u8], at: usize) -> bool {
    chunk[at..].starts_with(b"stream")
        && chunk[..at]
            .last()
            .is_none_or(|&byte| byte.is_ascii_whitespace() || byte == b'>')
        && chunk.get(at + 6).is_none_or(u8::is_ascii_whitespace)
}

/// Parse stream data after the `stream` keyword.
///
/// Stream data starts after a newline following `stream` and ends with `endstream`.
/// The Length entry in the dictionary tells us how many bytes to read.
///
/// PDF Spec: ISO 32000-1:2008, Section 7.3.8.1 - Stream Objects
/// The keyword stream must be followed by either a CRLF or LF sequence, but not CR alone.
fn parse_stream_data<'a>(
    input: &'a [u8],
    dict: &HashMap<String, Object>,
    length_of: Option<LengthOf<'_>>,
) -> IResult<&'a [u8], &'a [u8]> {
    let indirect_length = match dict.get("Length") {
        Some(Object::Reference(reference)) => length_of.and_then(|length_of| length_of(*reference)),
        _ => None,
    };
    let declared_length = indirect_length.or_else(|| {
        dict.get("Length")
            .and_then(Object::as_integer)
            .map(|length| length as usize)
    });

    // SPEC COMPLIANCE: PDF Spec ISO 32000-1:2008, Section 7.3.8.1 states that
    // the 'stream' keyword must be followed by either CRLF or LF, but NOT CR alone.
    //
    // We accept CR alone in lenient mode for compatibility with malformed PDFs,
    // but log a warning, although the spec allows neither. ~keep

    let padding = input.iter().take_while(|&&byte| matches!(byte, b' ' | b'\t')).count();
    let after_padding = &input[padding..];
    let payload = after_padding
        .strip_prefix(b"\r\n")
        .or_else(|| after_padding.strip_prefix(b"\n"));

    // A nonstandard header can also be a missing EOL followed by whitespace in the payload. ~keep
    let payload = payload.filter(|payload| {
        if padding == 0 {
            return true;
        }
        !declared_length
            .is_some_and(|length| !declared_stream_end_at(payload, length) && declared_stream_end_at(input, length))
    });

    let (input, warning) = match payload {
        Some(payload) if padding == 0 => (payload, None),
        Some(payload) => (
            payload,
            Some(
                "SPEC VIOLATION: Stream keyword followed by horizontal whitespace before its line ending \
                 (should be immediate CRLF or LF). Accepting in lenient mode for compatibility. \
                 PDF Spec: ISO 32000-1:2008, Section 7.3.8.1",
            ),
        ),
        None if input.starts_with(b"\r") => (
            &input[1..],
            Some(
                "SPEC VIOLATION: Stream keyword followed by CR alone (should be CRLF or LF). \
                 Accepting in lenient mode for compatibility. \
                 PDF Spec: ISO 32000-1:2008, Section 7.3.8.1",
            ),
        ),
        None => (
            input,
            Some(
                "SPEC VIOLATION: No newline after stream keyword (should be CRLF or LF). \
                 PDF Spec: ISO 32000-1:2008, Section 7.3.8.1",
            ),
        ),
    };

    if let Some(msg) = warning {
        crate::diagnostics::diag_warn!("{}", msg);
        crate::diagnostics::warnings::record_warning(crate::diagnostics::warnings::Warning {
            category: crate::diagnostics::warnings::WarningCategory::SpecViolation,
            page: None,
            message: msg.to_string(),
            spec_section: Some("7.3.8.1"),
        });
    }

    if let Some(length) = declared_length {
        // An indirect length that does not land on `endstream` is not trusted. ~keep
        if length <= input.len() && (indirect_length.is_none() || declared_stream_end_at(input, length)) {
            let stream_data = &input[..length];
            let remaining = &input[length..];

            let ws_result: nom::IResult<&[u8], &[u8]> =
                nom::bytes::complete::take_while(|c: u8| c.is_ascii_whitespace())(remaining);
            if let Ok((remaining, _)) = ws_result
                && let Ok((remaining, _)) = token(remaining)
            {
                return Ok((remaining, stream_data));
            }
        }

        // /Length was wrong — fall back to scanning for 'endstream' ~keep
        let msg = format!("Stream /Length {} is incorrect, falling back to endstream scan", length);
        crate::diagnostics::diag_warn!("{}", msg);
        crate::diagnostics::warnings::record_warning(crate::diagnostics::warnings::Warning {
            category: crate::diagnostics::warnings::WarningCategory::SpecViolation,
            page: None,
            message: msg,
            spec_section: Some("7.3.8.2"),
        });
        if let Some(pos) = find_endstream(input) {
            // Strip trailing CR/LF per PDF spec Section 7.3.8.1 ~keep
            let mut end = pos;
            if end > 0 && input[end - 1] == b'\n' {
                end -= 1;
            }
            if end > 0 && input[end - 1] == b'\r' {
                end -= 1;
            }
            let stream_data = &input[..end];
            let remaining = &input[pos..];
            let (remaining, _) = token(remaining)?;
            return Ok((remaining, stream_data));
        }
    }

    // SPEC DEVIATION (LOW PRIORITY): PDF Spec ISO 32000-1:2008, Section 7.3.8.1
    // requires stream dictionaries to have a /Length entry. This fallback scans for
    // 'endstream' keyword when /Length is missing or invalid.
    //
    // Rationale: Many malformed PDFs in the wild lack correct /Length values.
    // This heuristic makes parsing more robust at the cost of spec compliance.
    //
    // A strict reader would fail here instead when /Length is missing/invalid.
    //
    // If no Length or invalid Length, scan for 'endstream' keyword
    // This is less reliable but acts as fallback ~keep
    if let Some(pos) = find_endstream(input) {
        // Strip trailing CR/LF per PDF spec Section 7.3.8.1 ~keep
        let mut end = pos;
        if end > 0 && input[end - 1] == b'\n' {
            end -= 1;
        }
        if end > 0 && input[end - 1] == b'\r' {
            end -= 1;
        }
        let stream_data = &input[..end];
        let remaining = &input[pos..];

        let (remaining, _) = token(remaining)?;

        return Ok((remaining, stream_data));
    }

    Err(nom::Err::Error(nom::error::Error::new(
        input,
        nom::error::ErrorKind::Eof,
    )))
}

/// How far past `stream` the fallback looks for `endstream`. Without a bound, each object with a
/// missing or wrong /Length scans to end of file, which is quadratic across many such objects.
const MAX_ENDSTREAM_SCAN: usize = 16 * 1024 * 1024;

/// Find the position of 'endstream' keyword in input.
fn find_endstream(input: &[u8]) -> Option<usize> {
    let window = &input[..input.len().min(MAX_ENDSTREAM_SCAN)];
    memchr::memmem::find(window, b"endstream")
}

/// Parse a PDF array: `[ obj1 obj2 ... objN ]`
///
/// Arrays can contain any PDF objects, including nested arrays and dictionaries.
/// Empty arrays are valid: `[]`
///
/// # Example
///
/// ```ignore
/// // `parser` is a crate-internal module (see `src/lib.rs`), so this
/// // example is illustrative only and does not compile as a doctest.
/// use xberg_native_pdf::parser::parse_object;
///
/// let input = b"[ 1 2 /Name (string) [ 3 4 ] ]";
/// let (_, obj) = parse_object(input).unwrap();
/// assert!(obj.as_array().is_some());
/// ```
///
/// # Errors
///
/// Returns `Err` if:
/// - Array is not properly closed with `]`
/// - Array contains malformed objects
/// - Nesting depth exceeds [`MAX_OBJECT_NESTING_DEPTH`]
fn parse_array(input: &[u8], depth: usize, strict: bool) -> IResult<&[u8], Object> {
    if depth >= MAX_OBJECT_NESTING_DEPTH {
        return Err(nom::Err::Failure(nom::error::Error::new(
            input,
            nom::error::ErrorKind::TooLarge,
        )));
    }

    let mut objects = Vec::new();
    let mut remaining = input;

    loop {
        let token_result = token(remaining);

        match token_result {
            Ok((inp, tok)) => {
                if tok == Token::ArrayEnd {
                    return Ok((inp, Object::Array(objects)));
                }

                if objects.len() >= MAX_CONTAINER_ENTRIES {
                    return Err(nom::Err::Failure(nom::error::Error::new(
                        remaining,
                        nom::error::ErrorKind::TooLarge,
                    )));
                }

                // Otherwise, we need to parse this as an object
                // Put the token back by re-parsing from remaining ~keep
                match parse_object_at_depth(remaining, depth + 1, strict) {
                    Ok((inp, obj)) => {
                        objects.push(obj);
                        remaining = inp;
                    }
                    Err(e) => {
                        if !strict && remaining.is_empty() {
                            // Unclosed array, but return what we have ~keep
                            return Ok((remaining, Object::Array(objects)));
                        }
                        return Err(e);
                    }
                }
            }
            Err(nom::Err::Incomplete(_)) | Err(nom::Err::Error(_)) if !strict && remaining.is_empty() => {
                // Hit EOF before closing array - return what we have ~keep
                return Ok((remaining, Object::Array(objects)));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Parse a stream dictionary and leave its payload in the input slice.
pub(crate) fn parse_stream_header(input: &[u8]) -> Option<(&[u8], HashMap<String, Object>)> {
    let (input, Token::DictStart) = token(input).ok()? else {
        return None;
    };
    let (input, Object::Dictionary(dict)) = parse_dictionary(input, 0, true).ok()? else {
        return None;
    };
    let (input, Token::StreamStart) = token(input).ok()? else {
        return None;
    };
    let payload = input.strip_prefix(b"\r\n").or_else(|| input.strip_prefix(b"\n"))?;
    Some((payload, dict))
}

/// Marks a dictionary error that no enclosing dictionary may resume from: the input holds a string
/// that never closes, so there is no next key, and every level that tried would read it again. ~keep
const NO_NEXT_KEY: nom::error::ErrorKind = nom::error::ErrorKind::Not;

/// Tokens a lenient dictionary skips in search of the key after an unparsable value. The bound keeps a
/// stream of broken dictionaries from reading the rest of the data once for each of them. ~keep
const MAX_RESYNC_TOKENS: usize = 256;

fn no_next_key(input: &[u8]) -> nom::Err<nom::error::Error<&[u8]>> {
    nom::Err::Error(nom::error::Error::new(input, NO_NEXT_KEY))
}

fn is_no_next_key(error: &nom::Err<nom::error::Error<&[u8]>>) -> bool {
    matches!(error, nom::Err::Error(inner) if inner.code == NO_NEXT_KEY)
}

/// The search for the next key after a dictionary drops a value it cannot parse.
#[derive(Default)]
struct Resync {
    active: bool,
    /// The closer each container opened during the search still waits for.
    open: Vec<Token<'static>>,
    tokens: usize,
}

impl Resync {
    fn start(&mut self) {
        *self = Resync {
            active: true,
            ..Resync::default()
        };
    }

    /// Whether `token` is skipped. A container opened on the way is skipped whole, so its names are
    /// not read as keys. `None` once the search has read more than [`MAX_RESYNC_TOKENS`], at a `>>` inside an
    /// unclosed array, where which dictionary it ends cannot be told, and at a `]` the search did not see open,
    /// which closes an array around the dictionary. ~keep
    fn skips(&mut self, token: &Token) -> Option<bool> {
        // `endobj` or `stream` means the dictionary was never closed. ~keep
        let unclosed = matches!(token, Token::ObjEnd | Token::StreamStart);
        let next_key = self.open.is_empty() && matches!(token, Token::Name(_) | Token::DictEnd);
        if !self.active || unclosed || next_key {
            return Some(false);
        }
        match token {
            Token::ArrayStart => self.open.push(Token::ArrayEnd),
            Token::DictStart => self.open.push(Token::DictEnd),
            Token::ArrayEnd if self.open.pop() != Some(Token::ArrayEnd) => return None,
            Token::DictEnd if self.open.pop() != Some(Token::DictEnd) => return None,
            _ => {}
        }
        self.count().then_some(true)
    }

    /// Step over one byte that starts no token. `None` at an unclosed string, or past the bound. ~keep
    fn skip_byte<'a>(&mut self, input: &'a [u8]) -> Option<&'a [u8]> {
        // A commented delimiter is not one, so the comment goes whole. ~keep
        let (input, _) = crate::lexer::skip_ws(input).ok()?;
        match input {
            [] => None,
            [b'(', ..] => None,
            [_, rest @ ..] => self.count().then_some(rest),
        }
    }

    fn count(&mut self) -> bool {
        self.tokens += 1;
        self.tokens <= MAX_RESYNC_TOKENS
    }
}

/// Parse a PDF dictionary: `<< /Key1 value1 /Key2 value2 ... >>`
///
/// Dictionary keys must be names (starting with /). Values can be any PDF object.
/// Empty dictionaries are valid: `<< >>`
///
/// # Example
///
/// ```ignore
/// // `parser` is a crate-internal module (see `src/lib.rs`), so this
/// // example is illustrative only and does not compile as a doctest.
/// use xberg_native_pdf::parser::parse_object;
///
/// let input = b"<< /Type /Page /Count 3 >>";
/// let (_, obj) = parse_object(input).unwrap();
/// assert!(obj.as_dict().is_some());
/// ```
///
/// # Errors
///
/// Returns `Err` if:
/// - Dictionary is not properly closed with `>>`
/// - A key is not a name
/// - Values are malformed
/// - Nesting depth exceeds [`MAX_OBJECT_NESTING_DEPTH`]
fn parse_dictionary(input: &[u8], depth: usize, strict: bool) -> IResult<&[u8], Object> {
    if depth >= MAX_OBJECT_NESTING_DEPTH {
        return Err(nom::Err::Failure(nom::error::Error::new(
            input,
            nom::error::ErrorKind::TooLarge,
        )));
    }

    let mut dict = HashMap::new();
    let mut remaining = input;
    let mut resync = Resync::default();

    loop {
        let token_result = token(remaining);

        match token_result {
            Ok((inp, tok)) => {
                if resync.skips(&tok).ok_or_else(|| no_next_key(remaining))? {
                    remaining = inp;
                    continue;
                }
                if tok == Token::DictEnd {
                    return Ok((inp, Object::Dictionary(dict)));
                }

                if dict.len() >= MAX_CONTAINER_ENTRIES {
                    return Err(nom::Err::Failure(nom::error::Error::new(
                        remaining,
                        nom::error::ErrorKind::TooLarge,
                    )));
                }

                match tok {
                    Token::Name(key) => {
                        // Parse the value; fall back to lenient token for bare words
                        // (e.g. `OBJR` without a `/` prefix in malformed PDFs) ~keep
                        let value_result = parse_object_at_depth(inp, depth + 1, strict).or_else(|error| {
                            if strict || matches!(error, nom::Err::Failure(_)) || is_no_next_key(&error) {
                                return Err(error);
                            }
                            token_lenient(inp).and_then(|(inp2, tok)| {
                                if let Token::Name(name) = tok {
                                    Ok((inp2, Object::Name(name)))
                                } else {
                                    Err(nom::Err::Error(nom::error::Error::new(inp, nom::error::ErrorKind::Alt)))
                                }
                            })
                        });
                        match value_result {
                            Ok((inp, value)) => {
                                if dict.insert(key, value).is_some() && strict {
                                    return Err(nom::Err::Error(nom::error::Error::new(
                                        remaining,
                                        nom::error::ErrorKind::Verify,
                                    )));
                                }
                                remaining = inp;
                                resync.active = false;
                            }
                            Err(e) => {
                                if !strict && inp.is_empty() {
                                    // Incomplete dictionary, return what we have ~keep
                                    return Ok((inp, Object::Dictionary(dict)));
                                }
                                // A nesting or size limit is not an entry that can be dropped. ~keep
                                if strict || matches!(e, nom::Err::Failure(_)) || is_no_next_key(&e) {
                                    return Err(e);
                                }
                                // Without these a page reads as empty or wrong, so the object stays corrupt. ~keep
                                if matches!(
                                    key.as_str(),
                                    "Contents" | "DecodeParms" | "Filter" | "Kids" | "Resources"
                                ) {
                                    return Err(e);
                                }
                                // A value that opens a string fails only when the string never closes. ~keep
                                if inp.trim_ascii_start().first() == Some(&b'(') {
                                    return Err(no_next_key(inp));
                                }
                                crate::diagnostics::diag_warn!(key = %key, "dropping a dictionary entry whose value cannot be parsed");
                                remaining = inp;
                                resync.start();
                            }
                        }
                    }
                    _ => {
                        // Invalid dictionary - key must be a name
                        // But if we hit EOF, return what we have ~keep
                        if !strict && remaining.is_empty() {
                            return Ok((remaining, Object::Dictionary(dict)));
                        }
                        return Err(nom::Err::Error(nom::error::Error::new(
                            remaining,
                            nom::error::ErrorKind::Tag,
                        )));
                    }
                }
            }
            Err(nom::Err::Incomplete(_)) | Err(nom::Err::Error(_)) if !strict && remaining.is_empty() => {
                // Hit EOF before closing dictionary - return what we have ~keep
                return Ok((remaining, Object::Dictionary(dict)));
            }
            Err(_) if resync.active => remaining = resync.skip_byte(remaining).ok_or_else(|| no_next_key(remaining))?,
            Err(e) => return Err(e),
        }
    }
}

/// Decode a hex string to bytes.
///
/// PDF hex strings contain pairs of hexadecimal digits representing bytes.
/// Whitespace is ignored. If there's an odd number of hex digits, the last
/// digit is padded with 0.
///
/// # Example
///
/// ```ignore
/// // `parser` is a crate-internal module (see `src/lib.rs`), so this
/// // example is illustrative only and does not compile as a doctest.
/// use xberg_native_pdf::parser::decode_hex;
///
/// let decoded = decode_hex(b"48656C6C6F").unwrap();
/// assert_eq!(decoded, b"Hello");
/// ```
///
/// # Errors
///
/// Returns `Err` if:
/// - Input contains non-hex, non-whitespace characters
/// - Hex digit parsing fails
pub fn decode_hex(hex_bytes: &[u8]) -> Result<Vec<u8>> {
    let hex_str: Vec<u8> = hex_bytes
        .iter()
        // NUL is PDF white space too (ISO 32000-1 §7.2.2) ~keep
        .filter(|&&c| !c.is_ascii_whitespace() && c != 0)
        .copied()
        .collect();

    if hex_str.is_empty() {
        return Ok(Vec::new());
    }

    // Per PDF spec ISO 32000-1:2008 §7.3.4.3: non-hex characters are treated as 0 ~keep
    fn hex_val(b: u8) -> u8 {
        match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => 0,
        }
    }

    let mut result = Vec::with_capacity(hex_str.len() / 2 + 1);

    for chunk in hex_str.chunks(2) {
        match chunk.len() {
            2 => {
                let byte = (hex_val(chunk[0]) << 4) | hex_val(chunk[1]);
                result.push(byte);
            }
            1 => {
                // Odd number of hex digits - pad last digit with 0 ~keep
                let byte = hex_val(chunk[0]) << 4;
                result.push(byte);
            }
            _ => {
                // chunks(2) guarantees max 2 elements, this should never execute ~keep
                return Err(Error::ParseError {
                    offset: 0,
                    reason: "Invalid hex string chunk size".to_string(),
                });
            }
        }
    }

    Ok(result)
}

#[cfg(test)]
mod tests;
