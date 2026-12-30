//! Character encoding of Word 6/95 text.
//!
//! Word 6/95 stores its text in the Windows code page of its language, where
//! Word 97 and later use CP1252 or UTF-16.

use crate::extraction::ole::cp1252_to_char;
use crate::text::windows_codepage::encoding_for_windows_codepage;

/// `fExtChar` in the FIB flags at 0x0A: each character is stored in two bytes.
const FLAG_EXT_CHAR: u16 = 0x1000;

/// `wIdent` of the Japanese, Korean and Chinese versions of Word 6/95.
pub(super) const IDENT_JAPANESE: u16 = 0xA697;
pub(super) const IDENT_KOREAN: u16 = 0xA698;
pub(super) const IDENT_CHINESE: u16 = 0xA699;

/// Offset in a Word 6/95 FIB of `fcSttbfffn` and `lcbSttbfffn`, the font table.
const FC_FONT_TABLE: usize = 0xD0;

/// How a Word 6/95 document stores its text, read from its FIB.
pub(super) struct Word6Encoding {
    encoding: &'static encoding_rs::Encoding,
    two_byte: bool,
    japanese_kana: bool,
}

impl Word6Encoding {
    pub(super) fn from_fib(word_doc: &[u8]) -> Self {
        let field = |offset| read_u16(word_doc, offset).unwrap_or(0);
        let two_byte = field(0x0A) & FLAG_EXT_CHAR != 0;
        // The East Asian versions write English as the language, and Chinese
        // Word one wIdent for both scripts: their fonts tell the code page.
        let ident = field(0);
        let east_asian = match ident {
            IDENT_JAPANESE => Some(932),
            IDENT_KOREAN => Some(949),
            IDENT_CHINESE => Some(936),
            _ => None,
        };
        let codepage = match east_asian {
            Some(default) => east_asian_font_codepage(word_doc).unwrap_or(default),
            None => charset_codepage(field(0x14)).unwrap_or_else(|| ansi_codepage(field(0x06))),
        };
        Self {
            encoding: encoding_for_windows_codepage(codepage),
            two_byte,
            japanese_kana: ident == IDENT_JAPANESE && codepage == 932,
        }
    }

    /// Number of bytes that `characters` characters, as the FIB counts them, take.
    pub(super) fn byte_len(&self, characters: usize) -> Option<usize> {
        characters.checked_mul(if self.two_byte { 2 } else { 1 })
    }

    /// The legacy scan interprets each byte independently as Windows-1252.
    pub(super) fn supports_ansi_scan(&self) -> bool {
        !self.two_byte && std::ptr::eq(self.encoding, encoding_rs::WINDOWS_1252)
    }

    pub(super) fn decode(&self, text: &[u8]) -> String {
        if self.two_byte {
            self.decode_two_byte(text)
        } else {
            self.encoding.decode_without_bom_handling(text).0.into_owned()
        }
    }

    /// Decode little-endian two-byte units. A unit holds a double-byte
    /// character with its lead byte high, or a single-byte character in the
    /// low byte; the high byte is then no lead byte, and not always zero
    /// (Chinese Word writes curly quotes as 0x1093 and 0x1094). Recognize
    /// zero-padded CP932 half-width kana in Japanese Word documents.
    fn decode_two_byte(&self, text: &[u8]) -> String {
        let mut result = String::with_capacity(text.len());
        for &[low, high] in text.as_chunks::<2>().0 {
            if high > 0x80 {
                result.push_str(&self.encoding.decode_without_bom_handling(&[high, low]).0);
            } else if self.japanese_kana && high == 0 && (0xA1..=0xDF).contains(&low) {
                result.push_str(&self.encoding.decode_without_bom_handling(&[low]).0);
            } else {
                result.push(cp1252_to_char(low));
            }
        }
        result
    }
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(data: &[u8], offset: usize) -> Option<usize> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
}

/// The code page of the first font in the font table with an East Asian
/// character set. The table is its own size in two bytes and then one entry
/// per font: the entry's size less one, three bytes, and the `CHARSET`.
fn east_asian_font_codepage(word_doc: &[u8]) -> Option<u32> {
    let start = read_u32(word_doc, FC_FONT_TABLE)?;
    let size = read_u32(word_doc, FC_FONT_TABLE + 4)?;
    let table = word_doc.get(start..start.checked_add(size)?)?;
    let mut fonts = table.get(2..)?;
    while let Some(&size_minus_one) = fonts.first() {
        let (font, remaining) = fonts.split_at_checked(usize::from(size_minus_one) + 1)?;
        let &charset = font.get(4)?;
        if matches!(charset, 0x80 | 0x81 | 0x86 | 0x88) {
            return charset_codepage(u16::from(charset));
        }
        fonts = remaining;
    }
    None
}

/// The Windows code page for a `CHARSET` value, or for 0x100, which the FIB of
/// a file from Word for the Macintosh holds. `None` for `ANSI_CHARSET` (0),
/// which means the code page of the system's language, and unknown values.
fn charset_codepage(charset: u16) -> Option<u32> {
    Some(match charset {
        0x80 => 932,
        0x81 => 949,
        0x86 => 936,
        0x88 => 950,
        0xA1 => 1253,
        0xA2 => 1254,
        0xA3 => 1258,
        0xB1 => 1255,
        0xB2 => 1256,
        0xBA => 1257,
        0xCC => 1251,
        0xDE => 874,
        0xEE => 1250,
        0x100 => 10000,
        _ => return None,
    })
}

/// The ANSI code page Windows uses for a language ([MS-LCID]): the low ten
/// bits of `lid` are the primary language, the rest the sublanguage.
fn ansi_codepage(lid: u16) -> u32 {
    match lid {
        // Taiwan, Hong Kong and Macao; the other Chinese sublanguages are simplified.
        0x0404 | 0x0C04 | 0x1404 => return 950,
        // Cyrillic sublanguages of languages also written in Latin script.
        0x0C1A | 0x1C1A | 0x201A | 0x082C | 0x0843 => return 1251,
        _ => {}
    }
    match lid & 0x3FF {
        0x04 => 936,
        0x11 => 932,
        0x12 => 949,
        0x1E => 874,
        // Czech, Hungarian, Polish, Romanian, Croatian and Serbian, Slovak, Albanian, Slovenian
        0x05 | 0x0E | 0x15 | 0x18 | 0x1A | 0x1B | 0x1C | 0x24 => 1250,
        // Bulgarian, Russian, Ukrainian, Belarusian, Macedonian, Kazakh, Kyrgyz, Tatar, Mongolian
        0x02 | 0x19 | 0x22 | 0x23 | 0x2F | 0x3F | 0x40 | 0x44 | 0x50 => 1251,
        0x08 => 1253,
        // Turkish, Azerbaijani, Uzbek
        0x1F | 0x2C | 0x43 => 1254,
        0x0D => 1255,
        // Arabic, Urdu, Persian
        0x01 | 0x20 | 0x29 => 1256,
        // Estonian, Latvian, Lithuanian
        0x25..=0x27 => 1257,
        0x2A => 1258,
        _ => 1252,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_half_width_kana_requires_the_japanese_signature_and_cp932() {
        let text = [0xA1, 0x00, 0xB6, 0x00, 0xDE, 0x00, 0xDF, 0x00, 0xFA, 0x93, 0xA1, 0x10];
        for (ident, lid, expected) in [(IDENT_JAPANESE, 0x0409u16, "｡ｶﾞﾟ日¡"), (0xA5DC, 0x0411, "¡¶Þß日¡")]
        {
            let mut fib = [0; 0x16];
            fib[..2].copy_from_slice(&ident.to_le_bytes());
            fib[6..8].copy_from_slice(&lid.to_le_bytes());
            fib[0x0A..0x0C].copy_from_slice(&FLAG_EXT_CHAR.to_le_bytes());
            assert_eq!(Word6Encoding::from_fib(&fib).decode(&text), expected);
        }
    }

    #[test]
    fn padded_kana_does_not_override_the_font_codepage_or_chinese_quotes() {
        let mut fib = [0; FC_FONT_TABLE + 8 + 7];
        fib[..2].copy_from_slice(&IDENT_JAPANESE.to_le_bytes());
        fib[0x0A..0x0C].copy_from_slice(&FLAG_EXT_CHAR.to_le_bytes());
        let font_table = (FC_FONT_TABLE + 8) as u32;
        fib[FC_FONT_TABLE..FC_FONT_TABLE + 4].copy_from_slice(&font_table.to_le_bytes());
        fib[FC_FONT_TABLE + 4..FC_FONT_TABLE + 8].copy_from_slice(&7u32.to_le_bytes());
        fib[FC_FONT_TABLE + 8..].copy_from_slice(&[7, 0, 4, 0, 0, 0, 0x86]);
        assert_eq!(Word6Encoding::from_fib(&fib).decode(&[0xB6, 0]), "¶");

        fib[..2].copy_from_slice(&IDENT_CHINESE.to_le_bytes());
        assert_eq!(Word6Encoding::from_fib(&fib).decode(&[0x93, 0x10, 0x94, 0x10]), "“”");
    }

    #[test]
    fn legacy_byte_scan_requires_single_byte_windows_1252() {
        for (ident, flags, lid, supports_scan) in [
            (0xA5DC, 0, 0x0409, true),
            (0xA5DC, FLAG_EXT_CHAR, 0x0409, false),
            (0xA5DC, 0, 0x0419, false),
            (IDENT_JAPANESE, FLAG_EXT_CHAR, 0x0409, false),
        ] {
            let mut fib = [0; 0x16];
            fib[..2].copy_from_slice(&ident.to_le_bytes());
            fib[6..8].copy_from_slice(&u16::to_le_bytes(lid));
            fib[0x0A..0x0C].copy_from_slice(&flags.to_le_bytes());
            assert_eq!(Word6Encoding::from_fib(&fib).supports_ansi_scan(), supports_scan);
        }
    }
}
