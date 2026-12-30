//! The byte-to-character tables of the encodings PDF names.

use std::collections::HashMap;

/// Expand a Unicode ligature character code to its ASCII equivalent.
///
/// This function handles the Unicode ligature character codes (U+FB00 to U+FB04)
/// and expands them to their multi-character ASCII equivalents.
///
/// This is the u16 character code variant, used in the character mapping priority chain
/// where character codes come as u16 values directly from the PDF.
///
/// # Arguments
///
/// * `char_code` - The character code (as u16) to potentially expand
///
/// # Returns
///
/// The expanded string if `char_code` is a ligature, None otherwise.
///
/// # Examples
/// Look up a character in the Adobe Symbol font encoding.
///
/// This function implements the Symbol font encoding table as defined in
/// PDF Specification Annex D.5 (ISO 32000-1:2008).
///
/// Symbol font is used extensively in mathematical and scientific documents
/// for Greek letters, mathematical operators, and special symbols.
///
/// # Arguments
///
/// * `code` - The character code (0-255)
///
/// # Returns
///
/// The corresponding Unicode character, or None if not in the encoding.
///
/// # References
///
/// - PDF 32000-1:2008, Annex D.5 - Symbol Set and Encoding
///
/// # Examples
///
/// ```ignore
/// # use xberg_native_pdf::fonts::font_dict::symbol_encoding_lookup;
/// assert_eq!(symbol_encoding_lookup(0x72), Some('ρ')); // rho
/// assert_eq!(symbol_encoding_lookup(0x61), Some('α')); // alpha
/// assert_eq!(symbol_encoding_lookup(0xF2), Some('∫')); // integral
/// ```ignore
pub(super) fn symbol_encoding_lookup(code: u8) -> Option<char> {
    match code {
        0x61 => Some('α'),
        0x62 => Some('β'),
        0x63 => Some('χ'),
        0x64 => Some('δ'),
        0x65 => Some('ε'),
        0x66 => Some('φ'),
        0x67 => Some('γ'),
        0x68 => Some('η'),
        0x69 => Some('ι'),
        0x6A => Some('ϕ'),
        0x6B => Some('κ'),
        0x6C => Some('λ'),
        0x6D => Some('μ'),
        0x6E => Some('ν'),
        0x6F => Some('ο'),
        0x70 => Some('π'),
        0x71 => Some('θ'),
        0x72 => Some('ρ'),
        0x73 => Some('σ'),
        0x74 => Some('τ'),
        0x75 => Some('υ'),
        0x76 => Some('ϖ'),
        0x77 => Some('ω'),
        0x78 => Some('ξ'),
        0x79 => Some('ψ'),
        0x7A => Some('ζ'),

        0x41 => Some('Α'),
        0x42 => Some('Β'),
        0x43 => Some('Χ'),
        0x44 => Some('Δ'),
        0x45 => Some('Ε'),
        0x46 => Some('Φ'),
        0x47 => Some('Γ'),
        0x48 => Some('Η'),
        0x49 => Some('Ι'),
        0x4A => Some('ϑ'),
        0x4B => Some('Κ'),
        0x4C => Some('Λ'),
        0x4D => Some('Μ'),
        0x4E => Some('Ν'),
        0x4F => Some('Ο'),
        0x50 => Some('Π'),
        0x51 => Some('Θ'),
        0x52 => Some('Ρ'),
        0x53 => Some('Σ'),
        0x54 => Some('Τ'),
        0x55 => Some('Υ'),
        0x56 => Some('ς'),
        0x57 => Some('Ω'),
        0x58 => Some('Ξ'),
        0x59 => Some('Ψ'),
        0x5A => Some('Ζ'),

        0xA0 => Some('€'),
        0xA1 => Some('ϒ'),
        0xA2 => Some('′'),
        0xA3 => Some('≤'),
        0xA4 => Some('⁄'),
        0xA5 => Some('∞'),
        0xA6 => Some('ƒ'),
        0xA7 => Some('♣'),
        0xA8 => Some('♦'),
        0xA9 => Some('♥'),
        0xAA => Some('♠'),
        0xAB => Some('↔'),
        0xAC => Some('←'),
        0xAD => Some('↑'),
        0xAE => Some('→'),
        0xAF => Some('↓'),

        0xB0 => Some('°'),
        0xB1 => Some('±'),
        0xB2 => Some('″'),
        0xB3 => Some('≥'),
        0xB4 => Some('×'),
        0xB5 => Some('∝'),
        0xB6 => Some('∂'),
        0xB7 => Some('•'),
        0xB8 => Some('÷'),
        0xB9 => Some('≠'),
        0xBA => Some('≡'),
        0xBB => Some('≈'),
        0xBC => Some('…'),
        0xBD => Some('\u{23D0}'), // arrowvertex
        0xBE => Some('\u{23AF}'), // arrowhorizex
        0xBF => Some('↵'),

        0xC0 => Some('ℵ'),
        0xC1 => Some('ℑ'),
        0xC2 => Some('ℜ'),
        0xC3 => Some('℘'),
        0xC4 => Some('⊗'),
        0xC5 => Some('⊕'),
        0xC6 => Some('∅'),
        0xC7 => Some('∩'),
        0xC8 => Some('∪'),
        0xC9 => Some('⊃'),
        0xCA => Some('⊇'),
        0xCB => Some('⊄'),
        0xCC => Some('⊂'),
        0xCD => Some('⊆'),
        0xCE => Some('∈'),
        0xCF => Some('∉'),

        0xD0 => Some('∠'),
        0xD1 => Some('∇'),
        0xD2 => Some('®'),
        0xD3 => Some('©'),
        0xD4 => Some('™'),
        0xD5 => Some('∏'),
        0xD6 => Some('√'),
        0xD7 => Some('⋅'),
        0xD8 => Some('¬'),
        0xD9 => Some('∧'),
        0xDA => Some('∨'),
        0xDB => Some('⇔'),
        0xDC => Some('⇐'),
        0xDD => Some('⇑'),
        0xDE => Some('⇒'),
        0xDF => Some('⇓'),

        // The second ®, © and ™ are the sans-serif ones.
        0xE0 => Some('◊'),
        0xE1 => Some('〈'),
        0xE2 => Some('®'),
        0xE3 => Some('©'),
        0xE4 => Some('™'),
        0xE5 => Some('∑'),
        // Pieces of tall brackets, as in `symbol_bracket`.
        0xE6 => Some('\u{239B}'),
        0xE7 => Some('\u{239C}'),
        0xE8 => Some('\u{239D}'),
        0xE9 => Some('\u{23A1}'),
        0xEA => Some('\u{23A2}'),
        0xEB => Some('\u{23A3}'),
        0xEC => Some('\u{23A7}'),
        0xED => Some('\u{23A8}'),
        0xEE => Some('\u{23A9}'),
        0xEF => Some('\u{23AA}'),

        0xF1 => Some('〉'),
        0xF2 => Some('∫'),
        0xF3 => Some('⌠'),
        0xF4 => Some('\u{23AE}'), // integralex
        0xF5 => Some('⌡'),
        0xF6 => Some('\u{239E}'),
        0xF7 => Some('\u{239F}'),
        0xF8 => Some('\u{23A0}'),
        0xF9 => Some('\u{23A4}'),
        0xFA => Some('\u{23A5}'),
        0xFB => Some('\u{23A6}'),
        0xFC => Some('\u{23AB}'),
        0xFD => Some('\u{23AC}'),
        0xFE => Some('\u{23AD}'),

        0x20 => Some(' '),
        0x21 => Some('!'),
        0x22 => Some('∀'),
        0x23 => Some('#'),
        0x24 => Some('∃'),
        0x25 => Some('%'),
        0x26 => Some('&'),
        0x27 => Some('∋'),
        0x28 => Some('('),
        0x29 => Some(')'),
        0x2A => Some('∗'),
        0x2B => Some('+'),
        0x2C => Some(','),
        0x2D => Some('−'),
        0x2E => Some('.'),
        0x2F => Some('/'),

        0x30..=0x39 => Some(code as char),

        0x3A => Some(':'),
        0x3B => Some(';'),
        0x3C => Some('<'),
        0x3D => Some('='),
        0x3E => Some('>'),
        0x3F => Some('?'),

        0x40 => Some('≅'),

        0x5B => Some('['),
        0x5C => Some('∴'),
        0x5D => Some(']'),
        0x5E => Some('⊥'),
        0x5F => Some('_'),
        0x60 => Some('\u{203E}'), // radicalex

        0x7B => Some('{'),
        0x7C => Some('|'),
        0x7D => Some('}'),
        0x7E => Some('∼'),

        _ => None,
    }
}

/// Look up a character in the Adobe ZapfDingbats font encoding.
///
/// This function implements a subset of the ZapfDingbats font encoding table
/// as defined in PDF Specification Annex D.6 (ISO 32000-1:2008).
///
/// ZapfDingbats font is used for ornamental symbols, arrows, and decorative characters.
///
/// # Arguments
///
/// * `code` - The character code (0-255)
///
/// # Returns
///
/// The corresponding Unicode character, or None if not in the encoding.
///
/// # References
///
/// - PDF 32000-1:2008, Annex D.6 - ZapfDingbats Set and Encoding
pub(super) fn zapf_dingbats_encoding_lookup(code: u8) -> Option<char> {
    match code {
        0x20 => Some(' '),
        0x21 => Some('✁'),
        0x22 => Some('✂'),
        0x23 => Some('✃'),
        0x24 => Some('✄'),
        0x25 => Some('☎'),
        0x26 => Some('✆'),
        0x27 => Some('✇'),
        0x28 => Some('✈'),
        0x29 => Some('✉'),
        0x2A => Some('☛'),
        0x2B => Some('☞'),
        0x2C => Some('✌'),
        0x2D => Some('✍'),
        0x2E => Some('✎'),
        0x2F => Some('✏'),

        0x30 => Some('✐'),
        0x31 => Some('✑'),
        0x32 => Some('✒'),
        0x33 => Some('✓'),
        0x34 => Some('✔'),
        0x35 => Some('✕'),
        0x36 => Some('✖'),
        0x37 => Some('✗'),
        0x38 => Some('✘'),
        0x39 => Some('✙'),
        0x3A => Some('✚'),
        0x3B => Some('✛'),
        0x3C => Some('✜'),
        0x3D => Some('✝'),
        0x3E => Some('✞'),
        0x3F => Some('✟'),

        0x40 => Some('✠'),
        0x41 => Some('✡'),
        0x42 => Some('✢'),
        0x43 => Some('✣'),
        0x44 => Some('✤'),
        0x45 => Some('✥'),
        0x46 => Some('✦'),
        0x47 => Some('✧'),
        0x48 => Some('★'),
        0x49 => Some('✩'),
        0x4A => Some('✪'),
        0x4B => Some('✫'),
        0x4C => Some('✬'),
        0x4D => Some('✭'),
        0x4E => Some('✮'),
        0x4F => Some('✯'),

        0x50 => Some('✰'),
        0x51 => Some('✱'),
        0x52 => Some('✲'),
        0x53 => Some('✳'),
        0x54 => Some('✴'),
        0x55 => Some('✵'),
        0x56 => Some('✶'),
        0x57 => Some('✷'),
        0x58 => Some('✸'),
        0x59 => Some('✹'),
        0x5A => Some('✺'),
        0x5B => Some('✻'),
        0x5C => Some('✼'),
        0x5D => Some('✽'),
        0x5E => Some('✾'),
        0x5F => Some('✿'),

        0x60 => Some('❀'),
        0x61 => Some('❁'),
        0x62 => Some('❂'),
        0x63 => Some('❃'),
        0x64 => Some('❄'),
        0x65 => Some('❅'),
        0x66 => Some('❆'),
        0x67 => Some('❇'),
        0x68 => Some('❈'),
        0x69 => Some('❉'),
        0x6A => Some('❊'),
        0x6B => Some('❋'),

        0x6C => Some('●'),
        0x6D => Some('❍'),
        0x6E => Some('■'),
        0x6F => Some('❏'),
        0x70 => Some('❐'),
        0x71 => Some('❑'),
        0x72 => Some('❒'),
        0x73 => Some('▲'),
        0x74 => Some('▼'),
        0x75 => Some('◆'),
        0x76 => Some('❖'),
        0x77 => Some('◗'),
        0x78 => Some('❘'),
        0x79 => Some('❙'),
        0x7A => Some('❚'),
        0x7B => Some('❛'),
        0x7C => Some('❜'),
        0x7D => Some('❝'),
        0x7E => Some('❞'),

        // Ornamental brackets, in Unicode in the same order.
        0x80..=0x8D => char::from_u32(0x2768 + (code as u32 - 0x80)),

        0xA1..=0xA7 => char::from_u32(0x2761 + (code as u32 - 0xA1)),
        0xA8 => Some('♣'),
        0xA9 => Some('♦'),
        0xAA => Some('♥'),
        0xAB => Some('♠'),

        // Circled digits (Annex D.6, octal 254–323), previously dropped. Codes
        // are the spec's octal CODE in hex; each range is contiguous in Unicode. ~keep
        0xAC..=0xB5 => char::from_u32(0x2460 + (code as u32 - 0xAC)),
        0xB6..=0xBF => char::from_u32(0x2776 + (code as u32 - 0xB6)),
        0xC0..=0xC9 => char::from_u32(0x2780 + (code as u32 - 0xC0)),
        0xCA..=0xD3 => char::from_u32(0x278A + (code as u32 - 0xCA)),

        // Arrows (Annex D.6, octal 324–376): four singletons, then two runs. ~keep
        0xD4 => Some('\u{2794}'),
        0xD5 => Some('\u{2192}'),
        0xD6 => Some('\u{2194}'),
        0xD7 => Some('\u{2195}'),
        0xD8..=0xEF => char::from_u32(0x2798 + (code as u32 - 0xD8)),
        0xF1..=0xFE => char::from_u32(0x27B1 + (code as u32 - 0xF1)),

        _ => None,
    }
}

/// Look up a character in PDFDocEncoding.
///
/// PDFDocEncoding is a superset of ISO Latin-1 used as the default encoding
/// for PDF text strings and metadata (bookmarks, annotations, document info).
///
/// Codes 0-127 are identical to ASCII.
/// Codes 128-159 have special mappings (different from ISO Latin-1).
/// Codes 160-255 are identical to ISO Latin-1.
///
/// # PDF Spec Reference
///
/// ISO 32000-1:2008, Appendix D.2, Table D.2, page 994
///
/// # Arguments
///
/// * `code` - The byte code to look up (0-255)
///
/// # Returns
///
/// The Unicode character for this code, or None for undefined codes
pub fn pdfdoc_encoding_lookup(code: u8) -> Option<char> {
    match code {
        0x00..=0x17 | 0x20..=0x7F => Some(code as char),
        0x18 => Some('\u{02D8}'),
        0x19 => Some('\u{02C7}'),
        0x1A => Some('\u{02C6}'),
        0x1B => Some('\u{02D9}'),
        0x1C => Some('\u{02DD}'),
        0x1D => Some('\u{02DB}'),
        0x1E => Some('\u{02DA}'),
        0x1F => Some('\u{02DC}'),

        0x80 => Some('•'),
        0x81 => Some('†'),
        0x82 => Some('‡'),
        0x83 => Some('…'),
        0x84 => Some('—'),
        0x85 => Some('–'),
        0x86 => Some('ƒ'),
        0x87 => Some('⁄'),
        0x88 => Some('‹'),
        0x89 => Some('›'),
        0x8A => Some('−'),
        0x8B => Some('‰'),
        0x8C => Some('„'),
        0x8D => Some('\u{201C}'),
        0x8E => Some('\u{201D}'),
        0x8F => Some('\u{2018}'),
        0x90 => Some('\u{2019}'),
        0x91 => Some('‚'),
        0x92 => Some('™'),
        0x93 => Some('ﬁ'),
        0x94 => Some('ﬂ'),
        0x95 => Some('Ł'),
        0x96 => Some('Œ'),
        0x97 => Some('Š'),
        0x98 => Some('Ÿ'),
        0x99 => Some('Ž'),
        0x9A => Some('ı'),
        0x9B => Some('ł'),
        0x9C => Some('œ'),
        0x9D => Some('š'),
        0x9E => Some('ž'),
        0x9F => None,

        0xA0 => Some('\u{20AC}'),
        0xA1..=0xFF => Some(code as char),
    }
}

/// Look up a character in a standard PDF encoding.
///
/// This function provides support for standard PDF encodings including
/// PDFDocEncoding, WinAnsiEncoding, StandardEncoding, and MacRomanEncoding.
///
/// # Arguments
///
/// * `encoding` - The encoding name (e.g., "WinAnsiEncoding", "PDFDocEncoding")
/// * `code` - The character code (0-255)
///
/// # Returns
///
/// Whether an embedded font program's built-in `/Encoding` (`prog_enc`,
/// code→char) looks like a re-indexed subset **cipher** rather than a
/// meaningful text encoding to overlay on the producer-declared named base
/// `std_name`.
///
/// A real encoding (a few non-standard slots over a named base, e.g. space at
/// 0xCA) agrees with the named base on most of the codes they share; a subset
/// cipher — the font's own arbitrary glyph ordering — agrees on almost none,
/// and overlaying it would rewrite every mapped code into mojibake. Decide by
/// agreement: of the codes present in both, fewer than half resolving to the
/// same character means cipher. Empty overlap is treated as NOT a cipher (no
/// evidence either way; keep the prior overlay behaviour).
pub(super) fn builtin_encoding_looks_like_cipher(prog_enc: &HashMap<u8, char>, std_name: &str) -> bool {
    let (mut agree, mut overlap) = (0u32, 0u32);
    for (&code, &ch) in prog_enc {
        if let Some(us) = standard_encoding_lookup(std_name, code)
            && let Some(sc) = us.chars().next()
        {
            overlap += 1;
            if sc == ch {
                agree += 1;
            }
        }
    }
    overlap > 0 && (agree as f32 / overlap as f32) < 0.5
}

/// The Unicode string for this character, or None if not in the encoding.
pub(in crate::fonts) fn standard_encoding_lookup(encoding: &str, code: u8) -> Option<String> {
    match encoding {
        "PDFDocEncoding" => pdfdoc_encoding_lookup(code).map(|c| c.to_string()),
        "WinAnsiEncoding" => {
            if (32..=126).contains(&code) {
                return Some((code as char).to_string());
            }

            // WinAnsiEncoding extended range (128-255)
            // Based on Windows-1252 encoding ~keep
            let unicode = match code {
                0x80 => '\u{20AC}',
                0x82 => '\u{201A}',
                0x83 => '\u{0192}',
                0x84 => '\u{201E}',
                0x85 => '\u{2026}',
                0x86 => '\u{2020}',
                0x87 => '\u{2021}',
                0x88 => '\u{02C6}',
                0x89 => '\u{2030}',
                0x8A => '\u{0160}',
                0x8B => '\u{2039}',
                0x8C => '\u{0152}',
                0x8E => '\u{017D}',
                0x91 => '\u{2018}',
                0x92 => '\u{2019}',
                0x93 => '\u{201C}',
                0x94 => '\u{201D}',
                0x95 => '\u{2022}',
                0x96 => '\u{2013}',
                0x97 => '\u{2014}',
                0x98 => '\u{02DC}',
                0x99 => '\u{2122}',
                0x9A => '\u{0161}',
                0x9B => '\u{203A}',
                0x9C => '\u{0153}',
                0x9E => '\u{017E}',
                0x9F => '\u{0178}',
                _ if code >= 0xA0 => char::from_u32(code as u32)?,
                _ => return None,
            };
            Some(unicode.to_string())
        }
        "StandardEncoding" => {
            // PostScript StandardEncoding per PDF Spec ISO 32000-1:2008, Annex D, Table D.1
            // NOTE: StandardEncoding differs significantly from ISO-8859-1 in the 0xA0-0xFF range.
            // Using ISO-8859-1 fallback here would produce wrong characters for ligatures,
            // smart quotes, accents, and other typographic characters. ~keep
            if (32..=126).contains(&code) {
                // Most codes in 32–126 match ASCII, with two exceptions:
                // 0x27 = "quoteright" → U+2019 (RIGHT SINGLE QUOTATION MARK)
                // 0x60 = "quoteleft" → U+2018 (LEFT SINGLE QUOTATION MARK)
                // All other printable ASCII codes are identity-mapped. ~keep
                let ch = match code {
                    0x27 => '\u{2019}',
                    0x60 => '\u{2018}',
                    _ => code as char,
                };
                Some(ch.to_string())
            } else {
                let unicode = match code {
                    0xA1 => '\u{00A1}',
                    0xA2 => '\u{00A2}',
                    0xA3 => '\u{00A3}',
                    0xA4 => '\u{2044}',
                    0xA5 => '\u{00A5}',
                    0xA6 => '\u{0192}',
                    0xA7 => '\u{00A7}',
                    0xA8 => '\u{00A4}',
                    0xA9 => '\u{0027}', // quotesingle (NOT copyright)
                    0xAA => '\u{201C}',
                    0xAB => '\u{00AB}',
                    0xAC => '\u{2039}',
                    0xAD => '\u{203A}',
                    0xAE => '\u{FB01}',
                    0xAF => '\u{FB02}',
                    0xB1 => '\u{2013}',
                    0xB2 => '\u{2020}',
                    0xB3 => '\u{2021}',
                    0xB4 => '\u{00B7}',
                    0xB6 => '\u{00B6}',
                    0xB7 => '\u{2022}',
                    0xB8 => '\u{201A}',
                    0xB9 => '\u{201E}',
                    0xBA => '\u{201D}',
                    0xBB => '\u{00BB}',
                    0xBC => '\u{2026}',
                    0xBD => '\u{2030}',
                    0xBF => '\u{00BF}',
                    0xC1 => '\u{0060}',
                    0xC2 => '\u{00B4}',
                    0xC3 => '\u{02C6}',
                    0xC4 => '\u{02DC}',
                    0xC5 => '\u{00AF}',
                    0xC6 => '\u{02D8}',
                    0xC7 => '\u{02D9}',
                    0xC8 => '\u{00A8}',
                    0xCA => '\u{02DA}',
                    0xCB => '\u{00B8}',
                    0xCD => '\u{02DD}',
                    0xCE => '\u{02DB}',
                    0xCF => '\u{02C7}',
                    0xD0 => '\u{2014}',
                    0xE1 => '\u{00C6}',
                    0xE3 => '\u{00AA}',
                    0xE8 => '\u{0141}',
                    0xE9 => '\u{00D8}',
                    0xEA => '\u{0152}',
                    0xEB => '\u{00BA}',
                    0xF1 => '\u{00E6}',
                    0xF5 => '\u{0131}',
                    0xF8 => '\u{0142}',
                    0xF9 => '\u{00F8}',
                    0xFA => '\u{0153}',
                    0xFB => '\u{00DF}',
                    _ => return None,
                };
                Some(unicode.to_string())
            }
        }
        "MacRomanEncoding" => {
            if (32..=126).contains(&code) {
                Some((code as char).to_string())
            } else {
                // Complete Mac OS Roman encoding per PDF Spec ISO 32000-1:2008, Annex D, Table D.2
                // ~keep
                let unicode = match code {
                    0x80 => '\u{00C4}',
                    0x81 => '\u{00C5}',
                    0x82 => '\u{00C7}',
                    0x83 => '\u{00C9}',
                    0x84 => '\u{00D1}',
                    0x85 => '\u{00D6}',
                    0x86 => '\u{00DC}',
                    0x87 => '\u{00E1}',
                    0x88 => '\u{00E0}',
                    0x89 => '\u{00E2}',
                    0x8A => '\u{00E4}',
                    0x8B => '\u{00E3}',
                    0x8C => '\u{00E5}',
                    0x8D => '\u{00E7}',
                    0x8E => '\u{00E9}',
                    0x8F => '\u{00E8}',
                    0x90 => '\u{00EA}',
                    0x91 => '\u{00EB}',
                    0x92 => '\u{00ED}',
                    0x93 => '\u{00EC}',
                    0x94 => '\u{00EE}',
                    0x95 => '\u{00EF}',
                    0x96 => '\u{00F1}',
                    0x97 => '\u{00F3}',
                    0x98 => '\u{00F2}',
                    0x99 => '\u{00F4}',
                    0x9A => '\u{00F6}',
                    0x9B => '\u{00F5}',
                    0x9C => '\u{00FA}',
                    0x9D => '\u{00F9}',
                    0x9E => '\u{00FB}',
                    0x9F => '\u{00FC}',
                    // 0xA0-0xBF: Symbols and punctuation (NOT Latin-1!) ~keep
                    0xA0 => '\u{2020}',
                    0xA1 => '\u{00B0}',
                    0xA2 => '\u{00A2}',
                    0xA3 => '\u{00A3}',
                    0xA4 => '\u{00A7}',
                    0xA5 => '\u{2022}',
                    0xA6 => '\u{00B6}',
                    0xA7 => '\u{00DF}',
                    0xA8 => '\u{00AE}',
                    0xA9 => '\u{00A9}', // copyright
                    0xAA => '\u{2122}',
                    0xAB => '\u{00B4}',
                    0xAC => '\u{00A8}',
                    0xAD => '\u{2260}',
                    0xAE => '\u{00C6}',
                    0xAF => '\u{00D8}',
                    0xB0 => '\u{221E}',
                    0xB1 => '\u{00B1}',
                    0xB2 => '\u{2264}',
                    0xB3 => '\u{2265}',
                    0xB4 => '\u{00A5}',
                    0xB5 => '\u{00B5}',
                    0xB6 => '\u{2202}',
                    0xB7 => '\u{2211}',
                    0xB8 => '\u{220F}',
                    0xB9 => '\u{03C0}',
                    0xBA => '\u{222B}',
                    0xBB => '\u{00AA}',
                    0xBC => '\u{00BA}',
                    0xBD => '\u{2126}',
                    0xBE => '\u{00E6}',
                    0xBF => '\u{00F8}',
                    0xC0 => '\u{00BF}',
                    0xC1 => '\u{00A1}',
                    0xC2 => '\u{00AC}',
                    0xC3 => '\u{221A}',
                    0xC4 => '\u{0192}',
                    0xC5 => '\u{2248}',
                    0xC6 => '\u{2206}',
                    0xC7 => '\u{00AB}',
                    0xC8 => '\u{00BB}',
                    0xC9 => '\u{2026}',
                    0xCA => '\u{00A0}',
                    0xCB => '\u{00C0}',
                    0xCC => '\u{00C3}',
                    0xCD => '\u{00D5}',
                    0xCE => '\u{0152}',
                    0xCF => '\u{0153}',
                    0xD0 => '\u{2013}',
                    0xD1 => '\u{2014}',
                    0xD2 => '\u{201C}',
                    0xD3 => '\u{201D}',
                    0xD4 => '\u{2018}',
                    0xD5 => '\u{2019}',
                    0xD6 => '\u{00F7}',
                    0xD7 => '\u{25CA}',
                    0xD8 => '\u{00FF}',
                    0xD9 => '\u{0178}',
                    0xDA => '\u{2044}',
                    0xDB => '\u{20AC}',
                    0xDC => '\u{2039}',
                    0xDD => '\u{203A}',
                    0xDE => '\u{FB01}',
                    0xDF => '\u{FB02}',
                    0xE0 => '\u{2021}',
                    0xE1 => '\u{00B7}',
                    0xE2 => '\u{201A}',
                    0xE3 => '\u{201E}',
                    0xE4 => '\u{2030}',
                    0xE5 => '\u{00C2}',
                    0xE6 => '\u{00CA}',
                    0xE7 => '\u{00C1}',
                    0xE8 => '\u{00CB}',
                    0xE9 => '\u{00C8}',
                    0xEA => '\u{00CD}',
                    0xEB => '\u{00CE}',
                    0xEC => '\u{00CF}',
                    0xED => '\u{00CC}',
                    0xEE => '\u{00D3}',
                    0xEF => '\u{00D4}',
                    0xF0 => '\u{F8FF}',
                    0xF1 => '\u{00D2}',
                    0xF2 => '\u{00DA}',
                    0xF3 => '\u{00DB}',
                    0xF4 => '\u{00D9}',
                    0xF5 => '\u{0131}',
                    0xF6 => '\u{02C6}',
                    0xF7 => '\u{02DC}',
                    0xF8 => '\u{00AF}',
                    0xF9 => '\u{02D8}',
                    0xFA => '\u{02D9}',
                    0xFB => '\u{02DA}',
                    0xFC => '\u{00B8}',
                    0xFD => '\u{02DD}',
                    0xFE => '\u{02DB}',
                    0xFF => '\u{02C7}',
                    _ => return None,
                };
                Some(unicode.to_string())
            }
        }
        _ => {
            if code.is_ascii() && code >= 32 {
                Some((code as char).to_string())
            } else {
                None
            }
        }
    }
}
