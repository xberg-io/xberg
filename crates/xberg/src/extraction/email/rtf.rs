use crate::text::windows_codepage::encoding_for_windows_codepage;

/// Maximum capacity pre-allocated for a decompressed RTF body (16 MiB).
///
/// `raw_size` in the OXRTFCP header is attacker-controlled; using it directly
/// as a `Vec::with_capacity` argument lets a crafted `.msg` file trigger a 4 GiB
/// allocation.  This constant caps the hint — the `Vec` grows freely beyond it if
/// the actual decompressed content is larger, so correctness is unaffected.
const MAX_RTF_DECOMPRESSED_CAPACITY: usize = 16 * 1024 * 1024;

/// Pre-filled dictionary used by the MS-OXRTFCP compressed RTF format.
///
/// See [MS-OXRTFCP] section 2.1.3.1.
const COMPRESSED_RTF_PREBUF: &[u8] = b"{\\rtf1\\ansi\\mac\\deff0\\deftab720{\\fonttbl;}\
{\\f0\\fnil \\froman \\fswiss \\fmodern \\fscript \\fdecor MS Sans SerifSymbolArialTimes New Roman\
Courier{\\colortbl\\red0\\green0\\blue0\r\n\\par \\pard\\plain\\f0\\fs20\\b\\i\\ul\\ob\\strike\
\\scaps\\outline\\shadow\\imprint\\emboss\\lang1024\\sbasedon1033\\fcharset0 {\\*\\cs10 \\additive \
Default Paragraph Font}";

/// Decompress a PR_RTF_COMPRESSED stream per the MS-OXRTFCP specification.
///
/// Returns `None` when the data is too short, has a bad magic number, or
/// the decompression runs past declared bounds.
pub(crate) fn decompress_rtf_compressed(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 16 {
        return None;
    }

    let comp_size = u32::from_le_bytes(data[0..4].try_into().ok()?) as usize;
    let raw_size = u32::from_le_bytes(data[4..8].try_into().ok()?);
    let magic = u32::from_le_bytes(data[8..12].try_into().ok()?);

    if magic == 0x414c_454d {
        return Some(data.get(16..16 + comp_size.saturating_sub(12))?.to_vec());
    }
    if magic != 0x75465a4c {
        return None;
    }

    let mut dict = [0u8; 4096];
    let prebuf_len = COMPRESSED_RTF_PREBUF.len();
    dict[..prebuf_len].copy_from_slice(COMPRESSED_RTF_PREBUF);
    let mut dict_write = prebuf_len;

    let input = data.get(16..)?;
    let end = (comp_size.saturating_sub(12)).min(input.len());

    let mut output = Vec::with_capacity((raw_size as usize).min(MAX_RTF_DECOMPRESSED_CAPACITY));
    let mut pos = 0usize;

    while pos < end {
        let control = *input.get(pos)?;
        pos += 1;

        for bit in (0..8).rev() {
            if pos >= end {
                return Some(output);
            }

            if control & (1 << bit) != 0 {
                let hi = *input.get(pos)? as u16;
                let lo = *input.get(pos + 1)? as u16;
                pos += 2;

                let offset = ((hi << 4) | (lo >> 4)) as usize;
                let length = (lo & 0x0F) as usize + 2;

                for i in 0..length {
                    let byte = dict[(offset + i) & 0xFFF];
                    output.push(byte);
                    dict[dict_write & 0xFFF] = byte;
                    dict_write += 1;
                }
            } else {
                let byte = *input.get(pos)?;
                pos += 1;
                output.push(byte);
                dict[dict_write & 0xFFF] = byte;
                dict_write += 1;
            }
        }
    }

    Some(output)
}

/// Groups whose content is data about the document, not text. `\*` marks further ones.
const SKIPPED_DESTINATIONS: &[&str] = &["fonttbl", "colortbl", "stylesheet", "info", "pict", "objdata"];

/// What a group inherits from the group around it.
#[derive(Clone, Copy, PartialEq)]
struct RtfGroup {
    /// `\ucN`: how many fallback characters follow each `\u` escape.
    fallback_length: usize,
    skipped: bool,
}

struct RtfTextReader {
    output: String,
    group: RtfGroup,
    /// The states of the enclosing groups, each with how many times in a row it occurs.
    enclosing: Vec<(RtfGroup, usize)>,
    /// `\ansicpgN`, the code page of raw and `\'hh` bytes.
    codepage: u32,
    /// Bytes not decoded yet: a double-byte character spans two of them.
    pending: Vec<u8>,
    /// The first half of a surrogate pair written as two `\u` escapes.
    high_surrogate: Option<u16>,
    /// Fallback characters of the last `\u` escape still to be passed over.
    fallback_left: usize,
}

impl RtfTextReader {
    fn flush(&mut self) {
        if !self.pending.is_empty() {
            let (text, _, _) = encoding_for_windows_codepage(self.codepage).decode(&self.pending);
            self.output.push_str(&text);
            self.pending.clear();
        }
    }

    /// Whether the character about to be read is one to leave out as a `\u` fallback.
    fn take_fallback(&mut self) -> bool {
        let is_fallback = self.fallback_left > 0;
        self.fallback_left = self.fallback_left.saturating_sub(1);
        is_fallback
    }

    fn byte(&mut self, byte: u8) {
        if !self.take_fallback() && !self.group.skipped {
            self.pending.push(byte);
        }
    }

    fn character(&mut self, character: char) {
        if !self.take_fallback() && !self.group.skipped {
            self.flush();
            self.output.push(character);
        }
    }

    fn open_group(&mut self) {
        self.flush();
        self.fallback_left = 0;
        match self.enclosing.last_mut() {
            Some((group, count)) if *group == self.group => *count += 1,
            _ => self.enclosing.push((self.group, 1)),
        }
    }

    fn close_group(&mut self) {
        self.flush();
        self.fallback_left = 0;
        if let Some((group, count)) = self.enclosing.last_mut() {
            self.group = *group;
            *count -= 1;
            if *count == 0 {
                self.enclosing.pop();
            }
        }
    }

    fn unicode_escape(&mut self, code: i32) {
        // RTF writes a UTF-16 code unit as a signed 16-bit number.
        let unit = if code < 0 { code.wrapping_add(65536) } else { code };
        if !self.group.skipped {
            self.flush();
            let high = self.high_surrogate.take();
            let character = match (high, u32::try_from(unit)) {
                (Some(high), Ok(low @ 0xDC00..=0xDFFF)) => {
                    char::from_u32(0x10000 + ((u32::from(high) - 0xD800) << 10) + (low - 0xDC00))
                }
                (_, Ok(high @ 0xD800..=0xDBFF)) => {
                    self.high_surrogate = u16::try_from(high).ok();
                    None
                }
                (_, Ok(unit)) => char::from_u32(unit),
                (_, Err(_)) => None,
            };
            self.output.extend(character);
        }
        self.fallback_left = self.group.fallback_length;
    }

    fn control_word(&mut self, word: &[u8], parameter: Option<i32>) {
        if self.take_fallback() {
            return;
        }
        match (word, parameter) {
            (b"u", Some(code)) => self.unicode_escape(code),
            (b"uc", Some(length)) => self.group.fallback_length = usize::try_from(length).unwrap_or(0),
            (b"ansicpg", Some(codepage)) => {
                self.flush();
                self.codepage = u32::try_from(codepage).unwrap_or(self.codepage);
            }
            (b"par" | b"line", _) => self.character('\n'),
            (b"tab", _) => self.character('\t'),
            (b"emdash", _) => self.character('\u{2014}'),
            (b"endash", _) => self.character('\u{2013}'),
            (b"lquote", _) => self.character('\u{2018}'),
            (b"rquote", _) => self.character('\u{2019}'),
            (b"ldblquote", _) => self.character('\u{201C}'),
            (b"rdblquote", _) => self.character('\u{201D}'),
            (b"bullet", _) => self.character('\u{2022}'),
            _ if SKIPPED_DESTINATIONS.iter().any(|name| name.as_bytes() == word) => {
                self.flush();
                self.group.skipped = true;
            }
            _ => {}
        }
    }

    /// Read the control word or symbol that follows a backslash at `rtf[start]`, returning the
    /// index just past it.
    fn control(&mut self, rtf: &[u8], start: usize) -> usize {
        let Some(&first) = rtf.get(start) else {
            return start;
        };
        if !first.is_ascii_alphabetic() {
            match first {
                b'\\' | b'{' | b'}' => self.byte(first),
                b'\'' => {
                    let value = rtf
                        .get(start + 1..start + 3)
                        .and_then(|digits| std::str::from_utf8(digits).ok())
                        .and_then(|digits| u8::from_str_radix(digits, 16).ok());
                    if let Some(value) = value {
                        self.byte(value);
                    }
                    return (start + 3).min(rtf.len());
                }
                b'*' => {
                    self.flush();
                    self.group.skipped = true;
                }
                b'~' => self.character('\u{a0}'),
                b'_' => self.character('\u{2011}'),
                b'\r' | b'\n' => self.character('\n'),
                _ => {}
            }
            return start + 1;
        }

        let mut i = start;
        while rtf.get(i).is_some_and(u8::is_ascii_alphabetic) {
            i += 1;
        }
        let word = &rtf[start..i];
        let digits_start = i;
        if rtf.get(i) == Some(&b'-') {
            i += 1;
        }
        while rtf.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let parameter = std::str::from_utf8(&rtf[digits_start..i])
            .ok()
            .and_then(|digits| digits.parse::<i32>().ok());
        if rtf.get(i) == Some(&b' ') {
            i += 1;
        }
        // `\binN` is followed by N bytes of data, which may hold braces and backslashes.
        if word == b"bin" {
            self.take_fallback();
            let length = parameter.and_then(|length| usize::try_from(length).ok()).unwrap_or(0);
            return i.saturating_add(length).min(rtf.len());
        }
        self.control_word(word, parameter);
        i
    }
}

/// Collapse RTF's over-eager paragraph/line-break output down to at most two consecutive
/// newlines (one blank line).
fn collapse_rtf_newlines(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut prev_newline_count = 0u32;
    for ch in input.chars() {
        if ch == '\n' {
            prev_newline_count += 1;
            if prev_newline_count <= 2 {
                result.push('\n');
            }
        } else {
            prev_newline_count = 0;
            result.push(ch);
        }
    }
    result
}

/// Strip RTF control sequences and extract plain text.
///
/// Reads `\par`, `\tab` and the punctuation words, `\uN` escapes with their `\ucN` fallbacks,
/// and raw and `\'hh` bytes in the `\ansicpg` code page. Data destinations are left out and
/// other control words are dropped. Per-font charsets are not read.
pub(crate) fn strip_rtf_to_plain_text(rtf: &[u8]) -> String {
    let mut reader = RtfTextReader {
        output: String::with_capacity(rtf.len() / 2),
        group: RtfGroup {
            fallback_length: 1,
            skipped: false,
        },
        enclosing: Vec::new(),
        codepage: 1252,
        pending: Vec::new(),
        high_surrogate: None,
        fallback_left: 0,
    };
    let mut i = 0;
    while let Some(&byte) = rtf.get(i) {
        i += 1;
        match byte {
            b'{' => reader.open_group(),
            b'}' => reader.close_group(),
            b'\\' => i = reader.control(rtf, i),
            b'\r' | b'\n' => {}
            _ => reader.byte(byte),
        }
    }
    reader.flush();

    collapse_rtf_newlines(&reader.output).trim().to_string()
}
