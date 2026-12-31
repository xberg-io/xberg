//! LZWDecode implementation for PDF.
//!
//! Decompresses data using the Lempel-Ziv-Welch (LZW) algorithm as specified
//! in the PDF Reference (Section 7.4.4).
//!
//! PDF's LZW implementation:
//! - Uses MSB-first bit ordering
//! - Starts with 9-bit codes
//! - Increases code size when table fills up
//! - Uses EarlyChange=1 (change code size one code earlier than GIF/TIFF)
//! - Clear code is 256, EOD code is 257
//! - First available code is 258

use crate::decoders::{StreamDecoder, check_output_cap, size_within_work};
use crate::error::{Error, Result};

/// LZWDecode filter implementation.
///
/// Decompresses data using the LZW algorithm.
pub struct LzwDecoder;

impl StreamDecoder for LzwDecoder {
    fn decode(&self, input: &[u8], max_output_bytes: usize) -> Result<Vec<u8>> {
        decode_attempts(input, &mut Output::up_to(max_output_bytes))
    }

    fn name(&self) -> &str {
        "LZWDecode"
    }
}

/// The limit of each decode attempt, and the work that all attempts of a stream share.
struct Output<'a> {
    max_bytes: usize,
    work_left: Option<&'a mut usize>,
}

impl Output<'_> {
    fn up_to(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            work_left: None,
        }
    }

    /// The most that an attempt may write now (`0` = unbounded). Fails when no work is left.
    fn limit(&self) -> Result<usize> {
        match self.work_left.as_deref() {
            Some(&left) => size_within_work(self.max_bytes, left),
            None => Ok(self.max_bytes),
        }
    }

    /// The most that the next `weezl` call may write after `written` bytes of an attempt limited to `max_bytes`.
    fn next_chunk(&self, written: usize, max_bytes: usize) -> usize {
        // One byte past the limit tells a stream that ends at the limit from one that goes on. It needs work too. ~keep
        let chunk = match max_bytes {
            0 => WEEZL_CHUNK_BYTES,
            max => WEEZL_CHUNK_BYTES.min(max.saturating_sub(written).saturating_add(1)),
        };
        self.work_left.as_deref().map_or(chunk, |&left| chunk.min(left))
    }

    fn charge(&mut self, bytes: usize) {
        if let Some(left) = self.work_left.as_deref_mut() {
            *left = left.saturating_sub(bytes);
        }
    }
}

/// Decodes a stream that declares `/EarlyChange 0`.
pub(super) fn decode_late_change(input: &[u8], max_output_bytes: usize) -> Result<Vec<u8>> {
    decode_declared_late_change(input, &mut Output::up_to(max_output_bytes))
}

/// Decodes a stream and takes what each attempt writes from `work_left`. No attempt writes more than is left, and none
/// starts when nothing is left.
pub(super) fn decode_within_work(
    input: &[u8],
    max_bytes: usize,
    declares_late_change: bool,
    work_left: &mut usize,
) -> Result<Vec<u8>> {
    let mut out = Output {
        max_bytes,
        work_left: Some(work_left),
    };
    if declares_late_change {
        decode_declared_late_change(input, &mut out)
    } else {
        decode_attempts(input, &mut out)
    }
}

fn decode_declared_late_change(input: &[u8], out: &mut Output<'_>) -> Result<Vec<u8>> {
    match decode_lzw_weezl(input, out, false, false) {
        WeezlAttempt::Recovered(data) => Ok(data),
        WeezlAttempt::CapExceeded(error) => Err(error),
        WeezlAttempt::Failed => decode_attempts(input, out),
    }
}

fn decode_attempts(input: &[u8], out: &mut Output<'_>) -> Result<Vec<u8>> {
    // `/EarlyChange 1` is the default (ISO 32000-1 Table 8), and a late-change decoder can accept
    // such a stream and return wrong bytes. The late-change attempt reads undeclared late-change
    // streams only when the early-change one rejects them; some decode to wrong bytes instead. ~keep
    // The expansion depends on the code-width mode, so data read in the wrong mode can cross the
    // cap while the other mode stays inside it. A cap error stands only when both fail. ~keep
    let cap_error = match decode_lzw_weezl(input, out, true, false) {
        WeezlAttempt::Recovered(data) => return Ok(data),
        WeezlAttempt::CapExceeded(err) => Some(err),
        WeezlAttempt::Failed => None,
    };
    // After a cap error the late-change result must use the whole input: early-change data read
    // this way tends to hit a spurious end-of-data code and would pass as a short stream. ~keep
    match decode_lzw_weezl(input, out, false, cap_error.is_some()) {
        WeezlAttempt::Recovered(data) => Ok(data),
        WeezlAttempt::CapExceeded(err) => Err(cap_error.unwrap_or(err)),
        WeezlAttempt::Failed => match cap_error {
            Some(err) => Err(err),
            None => decode_lzw_custom(input, out),
        },
    }
}

pub(super) fn decode_complete(input: &[u8], limit: usize, early_change: bool) -> Result<Vec<u8>> {
    match decode_lzw_weezl(input, &mut Output::up_to(limit), early_change, true) {
        WeezlAttempt::Recovered(data) => Ok(data),
        WeezlAttempt::CapExceeded(error) => Err(error),
        WeezlAttempt::Failed => Err(Error::Decode("LZWDecode: incomplete code stream".into())),
    }
}

/// Bytes decoded per `weezl` chunk before the output is re-checked against
/// `max_output_bytes`. Bounds how far a bounded decode can overshoot the cap. ~keep
const WEEZL_CHUNK_BYTES: usize = 8 * 1024;

/// Outcome of a weezl decode attempt: a clean decode, a decode that exceeded
/// `max_output_bytes`, or a genuine decode failure worth retrying with the custom decoder.
/// `Failed` carries no payload: the failure is already logged via `tracing::warn!` at the
/// point it occurs, and the caller retries with an independent decoder rather than
/// reporting this error, so keeping it around would just be dead weight. ~keep
enum WeezlAttempt {
    Recovered(Vec<u8>),
    CapExceeded(Error),
    Failed,
}

/// Decode using the weezl crate (well-tested LZW implementation), decoding in bounded
/// chunks via `decode_bytes` rather than `Decoder::decode`'s single unbounded call so a
/// dense LZW stream aborts mid-decode instead of materialising its full expansion before
/// anything checks it (GH#1764).
fn decode_lzw_weezl(input: &[u8], out: &mut Output<'_>, early_change: bool, complete: bool) -> WeezlAttempt {
    use weezl::{BitOrder, LzwStatus, decode::Decoder as WeezlDecoder};

    let max_output_bytes = match out.limit() {
        Ok(limit) => limit,
        Err(error) => return WeezlAttempt::CapExceeded(error),
    };

    // PDF uses MSB bit order, 8-bit minimum code size ~keep
    let mut decoder = if early_change {
        WeezlDecoder::with_tiff_size_switch(BitOrder::Msb, 8)
    } else {
        WeezlDecoder::new(BitOrder::Msb, 8)
    };
    let mut output = Vec::new();
    let mut chunk = vec![0u8; WEEZL_CHUNK_BYTES];
    let mut remaining = input;

    loop {
        let chunk_len = out.next_chunk(output.len(), max_output_bytes);
        let result = decoder.decode_bytes(remaining, &mut chunk[..chunk_len]);
        out.charge(result.consumed_out);
        // With no work left the call writes nothing. It still reads an end-of-data code, and stalls on data. ~keep
        let refused = usize::from(chunk_len == 0 && matches!(result.status, Ok(LzwStatus::NoProgress)));
        let size = output.len() + result.consumed_out + refused;
        if let Err(err) = check_output_cap("LZWDecode", size, max_output_bytes) {
            return WeezlAttempt::CapExceeded(err);
        }
        output.extend_from_slice(&chunk[..result.consumed_out]);
        remaining = &remaining[result.consumed_in..];

        match result.status {
            Ok(LzwStatus::Done) if !complete || remaining.is_empty() => return WeezlAttempt::Recovered(output),
            Ok(LzwStatus::Done) => return WeezlAttempt::Failed,
            Ok(LzwStatus::Ok) => continue,
            Ok(LzwStatus::NoProgress) | Err(_) if complete => return WeezlAttempt::Failed,
            Ok(LzwStatus::NoProgress) => {
                crate::diagnostics::diag_warn!(
                    filter = "LZWDecode",
                    "weezl decode stalled before an end-of-data marker, falling back to custom decoder"
                );
                return WeezlAttempt::Failed;
            }
            Err(e) => {
                crate::diagnostics::diag_warn!(filter = "LZWDecode", error = ?e, "weezl decode failed, falling back to custom decoder");
                return WeezlAttempt::Failed;
            }
        }
    }
}

/// EarlyChange=1: increase the code size one code earlier than GIF/TIFF would (before
/// reading, when `next_code` has just reached `2^code_bits - 1`), per the PDF spec.
fn maybe_increase_code_size(code_bits: &mut u8, next_code: u16, max_code_bits: u8) {
    if *code_bits < max_code_bits && next_code > 0 {
        let increase_at = (1 << *code_bits) - 1;
        if next_code == increase_at {
            *code_bits += 1;
        }
    }
}

/// LZW string table stored as prefix links: entry `code` is the string of entry `prefix[code]`
/// followed by the byte `suffix[code]`, so a new entry costs four small writes, not a string copy.
struct LzwTable {
    prefix: Vec<u16>,
    suffix: Vec<u8>,
    first: Vec<u8>,
    len: Vec<u16>,
}

impl LzwTable {
    const CAPACITY: usize = 4096;

    fn new() -> Self {
        let mut table = Self {
            prefix: vec![0; Self::CAPACITY],
            suffix: vec![0; Self::CAPACITY],
            first: vec![0; Self::CAPACITY],
            len: vec![0; Self::CAPACITY],
        };
        for i in 0..=255usize {
            table.suffix[i] = i as u8;
            table.first[i] = i as u8;
            table.len[i] = 1;
        }
        table
    }

    fn insert(&mut self, code: u16, prefix: u16, suffix: u8) {
        let code = usize::from(code);
        self.prefix[code] = prefix;
        self.suffix[code] = suffix;
        self.first[code] = self.first[usize::from(prefix)];
        self.len[code] = self.len[usize::from(prefix)] + 1;
    }

    /// Appends the string of `code` to `output`.
    fn append_to(&self, code: u16, output: &mut Vec<u8>) {
        let len = usize::from(self.len[usize::from(code)]);
        let start = output.len();
        output.resize(start + len, 0);
        let mut current = code;
        for slot in output[start..].iter_mut().rev() {
            *slot = self.suffix[usize::from(current)];
            current = self.prefix[usize::from(current)];
        }
    }
}

/// Custom LZW decoder for PDF (handles edge cases).
///
/// This implementation follows the PDF spec exactly, including EarlyChange behavior.
fn decode_lzw_custom(input: &[u8], out: &mut Output<'_>) -> Result<Vec<u8>> {
    const CLEAR_CODE: u16 = 256;
    const EOD_CODE: u16 = 257;
    const FIRST_CODE: u16 = 258;
    const MAX_CODE_BITS: u8 = 12;

    let max_output_bytes = out.limit()?;
    let mut output = Vec::new();
    let mut table = LzwTable::new();
    let mut code_bits = 9;
    let mut next_code = FIRST_CODE;
    let mut bit_reader = BitReader::new(input);
    let mut prev_code: Option<u16> = None;

    loop {
        maybe_increase_code_size(&mut code_bits, next_code, MAX_CODE_BITS);

        let code = match bit_reader.read_bits(code_bits) {
            Some(c) => c as u16,
            None => break,
        };

        if code == EOD_CODE {
            break;
        }

        if code == CLEAR_CODE {
            table = LzwTable::new();
            code_bits = 9;
            next_code = FIRST_CODE;
            prev_code = None;
            continue;
        }

        // A code past the table stands for the string before it and the first byte of that string. ~keep
        let (string, repeats_first) = match prev_code {
            _ if code < next_code => (code, false),
            Some(prev) if code == next_code => (prev, true),
            _ => {
                return Err(Error::Decode(format!(
                    "Invalid LZW code: {} (next_code={}, code_bits={})",
                    code, next_code, code_bits
                )));
            }
        };
        // GH#1764: checked before each string is written, so a bounded decode never passes the cap. ~keep
        let bytes = usize::from(table.len[usize::from(string)]) + usize::from(repeats_first);
        check_output_cap("LZWDecode", output.len() + bytes, max_output_bytes)?;
        out.charge(bytes);
        table.append_to(string, &mut output);
        let first_byte = table.first[usize::from(string)];
        if repeats_first {
            output.push(first_byte);
        }

        if let Some(prev) = prev_code
            && next_code < 4096
        {
            table.insert(next_code, prev, first_byte);
            next_code += 1;
        }

        prev_code = Some(code);
    }

    Ok(output)
}

/// Bit reader for MSB-first bit ordering.
struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_pos: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_pos: 0,
        }
    }

    fn read_bits(&mut self, n: u8) -> Option<u32> {
        if n == 0 || n > 16 {
            return None;
        }

        let mut result = 0u32;
        let mut remaining = n;

        while remaining > 0 {
            if self.byte_pos >= self.data.len() {
                return None;
            }

            let bits_in_current_byte = 8 - self.bit_pos;
            let bits_to_read = remaining.min(bits_in_current_byte);

            let byte = self.data[self.byte_pos];
            let shift_amount = bits_in_current_byte - bits_to_read;
            let mask = if bits_to_read == 8 {
                0xFF
            } else {
                ((1u8 << bits_to_read) - 1) << shift_amount
            };
            let bits = (byte & mask) >> shift_amount;

            result = (result << bits_to_read) | (bits as u32);

            self.bit_pos += bits_to_read;
            if self.bit_pos >= 8 {
                self.byte_pos += 1;
                self.bit_pos = 0;
            }

            remaining -= bits_to_read;
        }

        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::Object;
    use weezl::{BitOrder, encode::Encoder as LzwEncoder};

    fn reference_table() -> std::collections::HashMap<u16, Vec<u8>> {
        (0..=255u16).map(|i| (i, vec![i as u8])).collect()
    }

    /// The prior string-per-entry decoder, kept as the oracle for the prefix-table decoder.
    fn decode_lzw_reference(input: &[u8], max_output_bytes: usize) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        let mut table = reference_table();
        let mut code_bits = 9;
        let mut next_code = 258u16;
        let mut bit_reader = BitReader::new(input);
        let mut prev_code: Option<u16> = None;
        loop {
            maybe_increase_code_size(&mut code_bits, next_code, 12);
            let Some(code) = bit_reader.read_bits(code_bits).map(|c| c as u16) else {
                break;
            };
            if code == 257 {
                break;
            }
            if code == 256 {
                table = reference_table();
                code_bits = 9;
                next_code = 258;
                prev_code = None;
                continue;
            }
            let string = if code < next_code {
                table.get(&code).unwrap().clone()
            } else if code == next_code && prev_code.is_some() {
                let prev_string = table.get(&prev_code.unwrap()).unwrap();
                let mut s = prev_string.clone();
                s.push(prev_string[0]);
                s
            } else {
                return Err(Error::Decode("invalid".into()));
            };
            output.extend_from_slice(&string);
            check_output_cap("LZWDecode", output.len(), max_output_bytes)?;
            if let Some(prev) = prev_code
                && next_code < 4096
            {
                let mut new_string = table.get(&prev).unwrap().clone();
                new_string.push(string[0]);
                table.insert(next_code, new_string);
                next_code += 1;
            }
            prev_code = Some(code);
        }
        Ok(output)
    }

    #[test]
    fn custom_decoder_matches_the_string_table_reference() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut compared = 0;
        for round in 0..40 {
            let len = 1 + (next() % 20_000) as usize;
            let alphabet = [2u64, 4, 16, 256][round % 4];
            let data: Vec<u8> = (0..len).map(|_| (next() % alphabet) as u8).collect();
            let compressed = LzwEncoder::with_tiff_size_switch(BitOrder::Msb, 8)
                .encode(&data)
                .unwrap();
            let expected = decode_lzw_reference(&compressed, 0).unwrap();
            assert_eq!(
                decode_lzw_custom(&compressed, &mut Output::up_to(0)).unwrap(),
                expected,
                "round {round}"
            );
            compared += 1;
        }
        for round in 0..200 {
            let garbage: Vec<u8> = (0..(1 + next() % 600)).map(|_| next() as u8).collect();
            let reference = decode_lzw_reference(&garbage, 1 << 20);
            let custom = decode_lzw_custom(&garbage, &mut Output::up_to(1 << 20));
            match (reference, custom) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "garbage {round}"),
                (Err(_), Err(_)) => {}
                (a, b) => panic!("garbage {round}: reference {:?} vs custom {:?}", a.is_ok(), b.is_ok()),
            }
            compared += 1;
        }
        assert_eq!(compared, 240);
    }

    #[test]
    fn test_lzw_decode_simple() {
        let decoder = LzwDecoder;

        let original = b"ABCABCABCABC";
        let mut encoder = LzwEncoder::new(BitOrder::Msb, 8);
        let compressed = encoder.encode(original).unwrap();

        let decoded = decoder.decode(&compressed, 0).unwrap();
        assert_eq!(decoded, original);
    }

    #[test]
    fn test_lzw_decode_empty() {
        let decoder = LzwDecoder;

        let original = b"";
        let mut encoder = LzwEncoder::new(BitOrder::Msb, 8);
        let compressed = encoder.encode(original).unwrap();

        let decoded = decoder.decode(&compressed, 0).unwrap();
        assert_eq!(decoded, original);
    }

    #[test]
    fn test_lzw_decode_repeated_pattern() {
        let decoder = LzwDecoder;

        let original = b"The quick brown fox jumps over the lazy dog. ".repeat(10);
        let mut encoder = LzwEncoder::new(BitOrder::Msb, 8);
        let compressed = encoder.encode(&original).unwrap();

        let decoded = decoder.decode(&compressed, 0).unwrap();
        assert_eq!(decoded, original);
    }

    #[test]
    fn complete_decode_with_no_cap_does_not_underflow() {
        let original = b"The quick brown fox jumps over the lazy dog. ".repeat(10);
        let mut encoder = LzwEncoder::new(BitOrder::Msb, 8);
        let compressed = encoder.encode(&original).unwrap();
        assert_eq!(decode_complete(&compressed, 0, false).unwrap(), original);
    }

    #[test]
    fn test_lzw_decode_invalid_data() {
        let decoder = LzwDecoder;

        let invalid = b"This is not LZW compressed data";
        let result = decoder.decode(invalid, 0);
        assert!(result.is_err());
    }

    /// Pseudo-random bytes whose `/EarlyChange 1` encoding the late-change decoder accepts, returning
    /// a short result with no error.
    fn early_change_sample() -> Vec<u8> {
        let mut seed = 0x4993_41f0_a3a1_1fba_u64;
        (0..1187)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed % 16) as u8
            })
            .collect()
    }

    #[test]
    fn default_decoding_reads_early_change_data() {
        let data = early_change_sample();
        let encoded = LzwEncoder::with_tiff_size_switch(BitOrder::Msb, 8)
            .encode(&data)
            .unwrap();
        assert_eq!(LzwDecoder.decode(&encoded, 0).unwrap(), data);
    }

    #[test]
    fn early_change_data_over_the_cap_is_an_error_not_a_short_late_change_result() {
        let data = early_change_sample();
        let encoded = LzwEncoder::with_tiff_size_switch(BitOrder::Msb, 8)
            .encode(&data)
            .unwrap();
        let cap = data.len() - 1;

        let result = LzwDecoder.decode(&encoded, cap);

        let message = result.expect_err("data over the cap must be refused").to_string();
        assert!(message.contains("LZWDecode"), "{message}");
    }

    #[test]
    fn a_stream_declaring_early_change_zero_is_decoded_with_late_change() {
        let data = early_change_sample();
        let encoded = LzwEncoder::new(BitOrder::Msb, 8).encode(&data).unwrap();
        let params = std::collections::HashMap::from([("EarlyChange".to_string(), Object::Integer(0))]);
        let stream = Object::Stream {
            dict: std::collections::HashMap::from([
                ("Filter".to_string(), Object::Name("LZWDecode".to_string())),
                ("DecodeParms".to_string(), Object::Dictionary(params)),
            ]),
            data: encoded.into(),
        };
        assert_eq!(stream.decode_stream_data().unwrap(), data);
    }

    #[test]
    fn a_decode_within_work_stops_at_the_exact_limit() {
        let data = early_change_sample();
        for late in [false, true] {
            let mut encoder = if late {
                LzwEncoder::new(BitOrder::Msb, 8)
            } else {
                LzwEncoder::with_tiff_size_switch(BitOrder::Msb, 8)
            };
            let encoded = encoder.encode(&data).unwrap();
            let mut left = data.len();
            assert_eq!(
                decode_within_work(&encoded, 0, late, &mut left).unwrap(),
                data,
                "{late}"
            );
            assert_eq!(left, 0, "{late}");

            let mut left = data.len() - 1;
            let refused = decode_within_work(&encoded, 0, late, &mut left);
            assert!(
                matches!(refused, Err(Error::LimitExceeded { .. })),
                "{late}: {refused:?}"
            );
            assert_eq!(left, 0, "{late}");
        }
    }

    /// Both attempts stop one byte past the size limit, and both take what they wrote from the work.
    #[test]
    fn each_attempt_takes_its_output_from_the_work() {
        let encoded = LzwEncoder::with_tiff_size_switch(BitOrder::Msb, 8)
            .encode(&b"AB".repeat(5_000))
            .unwrap();
        let mut left = 100_000;
        assert!(decode_within_work(&encoded, 1_000, false, &mut left).is_err());
        assert_eq!(left, 100_000 - 2 * 1_001);

        // The first attempt takes all that is left, so no other one starts. ~keep
        let mut left = 1;
        let refused = decode_within_work(&encoded, 1_000, false, &mut left);
        assert!(
            matches!(refused, Err(Error::LimitExceeded { max: 1, .. })),
            "{refused:?}"
        );
        assert_eq!(left, 0);
    }

    #[test]
    fn the_byte_past_the_limit_is_taken_from_the_work() {
        let encoded = LzwEncoder::with_tiff_size_switch(BitOrder::Msb, 8)
            .encode(&b"AB".repeat(5_000))
            .unwrap();
        for (max_bytes, work, expected_left) in [(1_000, 5_000, 3_999), (1_000, 1_000, 0), (0, 1, 0), (1, 1, 0)] {
            let mut left = work;
            let mut out = Output {
                max_bytes,
                work_left: Some(&mut left),
            };
            let attempt = decode_lzw_weezl(&encoded, &mut out, true, false);
            assert!(matches!(attempt, WeezlAttempt::CapExceeded(_)), "{max_bytes} {work}");
            assert_eq!(left, expected_left, "{max_bytes} {work}");
        }

        // The first attempt takes 1,001 bytes, and the retry gets the one byte that is left. ~keep
        let mut left = 1_002;
        assert!(decode_within_work(&encoded, 1_000, false, &mut left).is_err());
        assert_eq!(left, 0);
    }

    #[test]
    fn no_chunk_is_longer_than_the_work_that_is_left() {
        for (work, written, max_bytes, expected) in [
            (1, 0, 1, 1),
            (0, 1, 1, 0),
            (1, 1_000, 1_000, 1),
            (500, 999, 1_000, 2),
            (100_000, 0, 50_000, WEEZL_CHUNK_BYTES),
        ] {
            let mut left = work;
            let out = Output {
                max_bytes,
                work_left: Some(&mut left),
            };
            assert_eq!(out.next_chunk(written, max_bytes), expected, "{work} {written}");
        }
        assert_eq!(Output::up_to(10).next_chunk(10, 10), 1);
    }

    #[test]
    fn test_lzw_decoder_name() {
        let decoder = LzwDecoder;
        assert_eq!(decoder.name(), "LZWDecode");
    }

    /// GH#1764: `decode` must abort once output crosses `max_output_bytes`, not after
    /// building the stream's full expansion. A 10,000,000 byte input built from a
    /// two-byte repeat compresses extremely well under LZW, so decoding it fully needs
    /// far more work and memory than a 100,000 byte cap should ever allow the decoder
    /// to reach. Proving `bytes_at_abort` stayed within a small multiple of the cap
    /// (and well under the full expansion) proves the decoder stopped early rather than
    /// building the whole 10 MB before the caller's post-hoc check would have rejected it.
    #[test]
    fn test_lzw_decode_aborts_before_building_full_expansion() {
        let decoder = LzwDecoder;
        let original = b"AB".repeat(5_000_000);
        let full_expansion = original.len();
        let mut encoder = LzwEncoder::new(BitOrder::Msb, 8);
        let compressed = encoder.encode(&original).unwrap();
        let cap = 100_000;

        let result = decoder.decode(&compressed, cap);

        let err = result.expect_err("decode must reject output exceeding the cap");
        let Error::LimitExceeded {
            limit: "decoded_bytes",
            value,
            max,
            filter: Some("LZWDecode"),
        } = err
        else {
            panic!("expected the output cap error, got: {err:?}");
        };
        assert_eq!(max, cap as u64);
        assert!(value > max, "reported {value} bytes, not past the {max} byte cap");
        let reported_bytes = value as usize;

        assert!(
            reported_bytes < cap + WEEZL_CHUNK_BYTES,
            "decode reported {reported_bytes} bytes at abort, more than one weezl chunk past \
             the {cap} byte cap; the decoder built more output than the cap allows before checking"
        );
        assert!(
            reported_bytes < full_expansion / 10,
            "decode reported {reported_bytes} bytes, within an order of magnitude of the full \
             {full_expansion} byte expansion; the abort did not happen early"
        );
    }
}
