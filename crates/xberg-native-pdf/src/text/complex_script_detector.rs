//! Complex Script Support
//!
//! This module provides comprehensive support for Devanagari, Thai, Khmer, and South Asian scripts,
//! including:
//! - Script detection for 15 complex script types
//! - Devanagari matras, virama, and conjunct consonant handling
//! - Thai tone marks and vowel modifiers
//! - Khmer COENG and subscript consonants
//! - Indic scripts (Tamil, Telugu, Kannada, Malayalam) diacritic preservation
//! - Complex script word boundary detection
//!
//! The implementation follows Unicode standards and common complex script processing rules.

use unicode_script::{Script, UnicodeScript};

use crate::text::CharacterInfo;

/// Detected complex script types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComplexScript {
    /// Devanagari (U+0900-U+097F) - Hindi, Sanskrit, Nepali, Marathi
    Devanagari,
    /// Bengali (U+0980-U+09FF)
    Bengali,
    /// Gurmukhi (U+0A00-U+0A7F) - Punjabi
    Gurmukhi,
    /// Gujarati (U+0A80-U+0AFF)
    Gujarati,
    /// Oriya (U+0B00-U+0B7F)
    Oriya,
    /// Tamil (U+0B80-U+0BFF)
    Tamil,
    /// Telugu (U+0C00-U+0C7F)
    Telugu,
    /// Kannada (U+0C80-U+0CFF)
    Kannada,
    /// Malayalam (U+0D00-U+0D7F)
    Malayalam,
    /// Sinhala (U+0D80-U+0DFF)
    Sinhala,
    /// Thai (U+0E00-U+0E7F)
    Thai,
    /// Lao (U+0E80-U+0EFF)
    Lao,
    /// Khmer (U+1780-U+17FF)
    Khmer,
    /// Burmese (U+1000-U+109F)
    Burmese,
    /// Mongolian (U+1800-U+18AF)
    Mongolian,
}

/// Detect complex script for a character code (O(1) complexity)
///
/// Returns the specific complex script type if the character belongs to a complex script,
/// or None if it's not a complex script character.
///
/// # Fast Path
/// The implementation checks the Devanagari range first as it's most common.
pub fn detect_complex_script(code: u32) -> Option<ComplexScript> {
    if matches!(code, 0x0900..=0x097F) {
        return Some(ComplexScript::Devanagari);
    }

    match code {
        0x0980..=0x09FF => Some(ComplexScript::Bengali),
        0x0A00..=0x0A7F => Some(ComplexScript::Gurmukhi),
        0x0A80..=0x0AFF => Some(ComplexScript::Gujarati),
        0x0B00..=0x0B7F => Some(ComplexScript::Oriya),
        0x0B80..=0x0BFF => Some(ComplexScript::Tamil),
        0x0C00..=0x0C7F => Some(ComplexScript::Telugu),
        0x0C80..=0x0CFF => Some(ComplexScript::Kannada),
        0x0D00..=0x0D7F => Some(ComplexScript::Malayalam),
        0x0D80..=0x0DFF => Some(ComplexScript::Sinhala),
        0x0E00..=0x0E7F => Some(ComplexScript::Thai),
        0x0E80..=0x0EFF => Some(ComplexScript::Lao),
        0x1780..=0x17FF => Some(ComplexScript::Khmer),
        0x1000..=0x109F => Some(ComplexScript::Burmese),
        0x1800..=0x18AF => Some(ComplexScript::Mongolian),
        _ => None,
    }
}

/// Whether a character is Han or kana, by its Unicode Script property: an ideograph of any block, a kana letter,
/// or a mark that only kana writes, as the prolonged sound mark. The katakana middle dot counts too, although
/// Unicode gives it to six scripts. A mark that Han and kana share with other scripts, as the ideographic full
/// stop, does not count. Han and kana write no space between words. ~keep
#[inline]
pub fn is_han_or_kana(c: char) -> bool {
    if matches!(c.script(), Script::Han | Script::Hiragana | Script::Katakana) || c == '\u{30FB}' {
        return true;
    }
    let scripts = c.script_extension();
    !scripts.is_common()
        && !scripts.is_inherited()
        && !scripts.is_empty()
        && scripts
            .iter()
            .all(|script| matches!(script, Script::Hiragana | Script::Katakana))
}

/// The scripts written without a space between words: Han, Hiragana, Katakana and Bopomofo, Yi, Tangut, Nushu and
/// Khitan; Thai, Lao, Khmer, Myanmar, the Tai scripts and Ahom; Tibetan; Javanese, Balinese and Buginese. ~keep
const SPACELESS_SCRIPTS: [Script; 21] = [
    Script::Han,
    Script::Hiragana,
    Script::Katakana,
    Script::Bopomofo,
    Script::Yi,
    Script::Tangut,
    Script::Nushu,
    Script::Khitan_Small_Script,
    Script::Thai,
    Script::Lao,
    Script::Khmer,
    Script::Myanmar,
    Script::Tai_Le,
    Script::New_Tai_Lue,
    Script::Tai_Tham,
    Script::Tai_Viet,
    Script::Ahom,
    Script::Tibetan,
    Script::Javanese,
    Script::Balinese,
    Script::Buginese,
];

/// Whether `text` holds a letter of a script written without a space between words, by its Unicode Script
/// Extensions property: a mark that such scripts share, as the ideographic full stop or the prolonged sound mark,
/// counts with them. A character of every script, as a digit or Latin punctuation, does not. A combining mark
/// (Script Inherited) is no letter, so the acute of a decomposed Latin `é` does not count although Tai Le also
/// writes it. ~keep
pub fn has_spaceless_script(text: &str) -> bool {
    let spaceless = |c: char| {
        let scripts = c.script_extension();
        !scripts.is_common() && SPACELESS_SCRIPTS.iter().any(|&script| scripts.contains_script(script))
    };
    text.chars().any(|c| c.script() != Script::Inherited && spaceless(c))
}

/// Check if a character code is any complex script
///
/// This is a convenience function that returns true if the character
/// belongs to any complex script.
#[inline]
pub fn is_complex_script(code: u32) -> bool {
    detect_complex_script(code).is_some()
}

/// Check if a code is a Devanagari diacritic (general category)
///
/// Includes matras, nukta, anusvara, visarga, and other combining marks.
pub fn is_devanagari_diacritic(code: u32) -> bool {
    matches!(code,
        0x0901..=0x0903 |
        0x093A..=0x093C |
        0x093E..=0x094C |
        0x094D |
        0x094E..=0x0950 |
        0x0951..=0x0957 |
        0x0962..=0x0963
    )
}

/// Check if a code is the Devanagari virama (halant)
///
/// Virama (्, U+094D) marks a dead consonant in conjunct consonants.
/// No word boundary should occur after virama.
pub fn is_devanagari_virama(code: u32) -> bool {
    code == 0x094D
}

/// Check if a code is a Devanagari consonant
///
/// Consonants: U+0915-U+0939 (KA through HA)
pub fn is_devanagari_consonant(code: u32) -> bool {
    matches!(code, 0x0915..=0x0939)
}

/// Check if a code is a Devanagari matra (dependent vowel sign)
///
/// Matras (vowel modifiers): U+093E-U+094C
/// These attach to consonants and should not create word boundaries.
pub fn is_devanagari_matra(code: u32) -> bool {
    matches!(code, 0x093E..=0x094C)
}

/// Check if a code is Devanagari anusvara or visarga
///
/// Anusvara (ं, U+0902): Nasalization mark
/// Visarga (ः, U+0903): Aspiration mark
pub fn is_devanagari_anusvar_visarga(code: u32) -> bool {
    matches!(code, 0x0902 | 0x0903)
}

/// Check if a code is Devanagari nukta
///
/// Nukta (़, U+093C): Modifies letter sounds
pub fn is_devanagari_nukta(code: u32) -> bool {
    code == 0x093C
}

/// Handle Devanagari-specific word boundary decisions
///
/// Returns:
/// - Some(true): Definitely create a boundary
/// - Some(false): Definitely do NOT create a boundary
/// - None: Not applicable (let other detectors handle)
///
/// # Boundary Rules (in priority order)
///
/// 1. **No boundary after virama**: Virama + consonant = conjunct
/// 2. **No boundary before matras**: Matras attach to base consonant
/// 3. **No boundary before nukta**: Nukta modifies preceding character
/// 4. **No boundary before anusvara/visarga**: These attach to syllables
/// 5. **No boundary between multiple diacritics**: Keep all marks together
pub fn handle_devanagari_boundary(prev_char: &CharacterInfo, curr_char: &CharacterInfo) -> Option<bool> {
    let prev_code = prev_char.code;
    let curr_code = curr_char.code;

    if is_devanagari_virama(prev_code) {
        return Some(false);
    }

    if is_devanagari_matra(curr_code) {
        return Some(false);
    }

    if is_devanagari_nukta(curr_code) {
        return Some(false);
    }

    if is_devanagari_anusvar_visarga(curr_code) {
        return Some(false);
    }

    if is_devanagari_diacritic(prev_code) && is_devanagari_diacritic(curr_code) {
        return Some(false);
    }

    // Rule 6: No boundary AFTER a matra / dependent sign when the next glyph is
    // another Devanagari character. matra→consonant is intra-word continuation;
    // real word breaks carry an explicit space glyph. Mirrors `handle_indic_
    // boundary` Rule 3 (the dominant spurious-space direction). ~keep
    if is_devanagari_diacritic(prev_code) && matches!(curr_code, 0x0900..=0x097F) {
        return Some(false);
    }

    None
}

/// Check if a code is a Thai tone mark
///
/// Thai has 4 tone marks: U+0E48-U+0E4B
/// - MAI EK (่)
/// - MAI THO (้)
/// - MAI TRI (๊)
/// - MAI CHATTAWA (๋)
pub fn is_thai_tone_mark(code: u32) -> bool {
    matches!(code, 0x0E48..=0x0E4B)
}

/// Check if a code is a Thai vowel modifier
///
/// Thai vowel modifiers include:
/// - U+0E31: SARA AM (ั)
/// - U+0E34-U+0E37: Above vowels
/// - U+0E39-U+0E3A: Below vowels
pub fn is_thai_vowel_modifier(code: u32) -> bool {
    matches!(code,
        0x0E31 |
        0x0E34..=0x0E37 |
        0x0E39..=0x0E3A
    )
}

/// Check if a code is a Thai digit (Thai or Western)
///
/// Thai digits: U+0E50-U+0E59 (๐-๙)
/// Western digits: U+0030-U+0039 (0-9)
pub fn is_thai_digit(code: u32) -> bool {
    matches!(code,
        0x0030..=0x0039 |
        0x0E50..=0x0E59
    )
}

/// Check if a code is Thai major punctuation
///
/// Major punctuation creates word boundaries:
/// - U+0E2F: PAIYANNOI (ฯ)
/// - U+0E46: MAIYAMOK (ๆ)
/// - U+0E4F: FONGMAN (๏)
pub fn is_thai_major_punctuation(code: u32) -> bool {
    matches!(code, 0x0E2F | 0x0E46 | 0x0E4F)
}

/// Handle Thai-specific word boundary decisions
///
/// Returns:
/// - Some(true): Definitely create a boundary
/// - Some(false): Definitely do NOT create a boundary
/// - None: Not applicable (let other detectors handle)
///
/// # Boundary Rules (in priority order)
///
/// 1. **No boundary before tone marks**: Tone marks attach to base character
/// 2. **No boundary before vowel modifiers**: Vowels attach to consonants
/// 3. **No boundary within digit sequences**: Keep numbers together
/// 4. **Boundary at major punctuation**: Sentence/phrase markers
pub fn handle_thai_boundary(prev_char: &CharacterInfo, curr_char: &CharacterInfo) -> Option<bool> {
    let prev_code = prev_char.code;
    let curr_code = curr_char.code;

    if is_thai_tone_mark(curr_code) {
        return Some(false);
    }

    if is_thai_vowel_modifier(curr_code) {
        return Some(false);
    }

    if is_thai_digit(prev_code) && is_thai_digit(curr_code) {
        return Some(false);
    }

    if is_thai_major_punctuation(curr_code) {
        return Some(true);
    }

    None
}

/// Check if a code is Khmer COENG (virama-equivalent)
///
/// COENG (◌្, U+17D2) marks a subscript consonant in Khmer.
/// No word boundary should occur after COENG.
pub fn is_khmer_coeng(code: u32) -> bool {
    code == 0x17D2
}

/// Check if a code is a Khmer vowel (inherent or dependent)
///
/// Khmer vowels include:
/// - U+17B4-U+17B5: Inherent vowels
/// - U+17B7-U+17BD: Vowel signs above
/// - U+17BE-U+17C5: Vowel signs below/around
/// - U+17C6: NIKAHIT (ំ)
pub fn is_khmer_vowel_inherent(code: u32) -> bool {
    matches!(code,
        0x17B4..=0x17B5 |
        0x17B7..=0x17BD |
        0x17BE..=0x17C5 |
        0x17C6
    )
}

/// Check if a code is a Khmer tone mark
///
/// Khmer tone marks: U+17C9-U+17CC
/// - MUUSIKATOAN (◌៉)
/// - TRIISAP (◌៊)
/// - BANTOC (◌់)
pub fn is_khmer_tone_mark(code: u32) -> bool {
    matches!(code, 0x17C9..=0x17CC)
}

/// Handle Khmer-specific word boundary decisions
///
/// Returns:
/// - Some(true): Definitely create a boundary
/// - Some(false): Definitely do NOT create a boundary
/// - None: Not applicable (let other detectors handle)
///
/// # Boundary Rules (in priority order)
///
/// 1. **No boundary after COENG**: COENG + consonant = subscript
/// 2. **No boundary before vowels**: Vowels attach to consonants
/// 3. **No boundary before tone marks**: Tone marks attach to syllables
pub fn handle_khmer_boundary(prev_char: &CharacterInfo, curr_char: &CharacterInfo) -> Option<bool> {
    let prev_code = prev_char.code;
    let curr_code = curr_char.code;

    if is_khmer_coeng(prev_code) {
        return Some(false);
    }

    if is_khmer_vowel_inherent(curr_code) {
        return Some(false);
    }

    if is_khmer_tone_mark(curr_code) {
        return Some(false);
    }

    None
}

/// Check if a code is an Indic diacritic (Bengali, Tamil, Telugu, Kannada, Malayalam)
///
/// This function uses the general pattern that diacritics in Indic scripts
/// typically occupy the upper portion of each script block.
pub fn is_indic_diacritic(code: u32) -> bool {
    match code {
        // Bengali diacritics ~keep
        0x0981..=0x0983 | 0x09BC | 0x09BE..=0x09CC | 0x09CD | 0x09D7 | 0x09E2..=0x09E3 => true,

        // Tamil diacritics ~keep
        0x0B82..=0x0B83 | 0x0BBE..=0x0BCC | 0x0BCD | 0x0BD7 => true,

        // Telugu diacritics ~keep
        0x0C01..=0x0C03 | 0x0C3E..=0x0C4C | 0x0C4D | 0x0C55..=0x0C56 | 0x0C62..=0x0C63 => true,

        // Kannada diacritics ~keep
        0x0C81..=0x0C83 | 0x0CBC | 0x0CBE..=0x0CCC | 0x0CCD | 0x0CD5..=0x0CD6 | 0x0CE2..=0x0CE3 => true,

        // Malayalam diacritics ~keep
        0x0D01..=0x0D03 | 0x0D3E..=0x0D4C | 0x0D4D | 0x0D57 | 0x0D62..=0x0D63 => true,

        _ => false,
    }
}

/// Handle Indic script (Tamil, Telugu, Kannada, Malayalam) boundary decisions
///
/// Returns:
/// - Some(true): Definitely create a boundary
/// - Some(false): Definitely do NOT create a boundary
/// - None: Not applicable (let other detectors handle)
///
/// # Boundary Rules
///
/// 1. **No boundary before diacritics**: All matras, viramas, and marks attach to base
/// 2. **No boundary between multiple marks**: Keep all diacritics together
pub fn handle_indic_boundary(prev_char: &CharacterInfo, curr_char: &CharacterInfo) -> Option<bool> {
    let prev_code = prev_char.code;
    let curr_code = curr_char.code;

    if is_indic_diacritic(curr_code) {
        return Some(false);
    }

    if is_indic_diacritic(prev_code) && is_indic_diacritic(curr_code) {
        return Some(false);
    }

    // Rule 3: No boundary AFTER a matra / dependent vowel sign / virama when the
    // next glyph is another character of the same Brahmic script. A dependent
    // vowel sign followed by a base consonant is always intra-word — real word
    // breaks carry an explicit space glyph (U+0020), handled upstream. This is
    // the dominant spurious-space direction (matra→consonant) that a purely
    // geometric gap test inserts because the matra carries its own advance. ~keep
    if is_indic_diacritic(prev_code) && detect_complex_script(curr_code).is_some() {
        return Some(false);
    }

    None
}

/// Check if a code is any complex script mark (combining character)
///
/// This is a convenience function that checks if a character is a diacritic
/// or mark in any complex script.
pub fn is_complex_script_mark(code: u32) -> bool {
    is_devanagari_diacritic(code)
        || is_indic_diacritic(code)
        || is_thai_tone_mark(code)
        || is_thai_vowel_modifier(code)
        || is_khmer_vowel_inherent(code)
        || is_khmer_tone_mark(code)
        || is_khmer_coeng(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_devanagari_range() {
        assert_eq!(detect_complex_script(0x0915), Some(ComplexScript::Devanagari));
        assert_eq!(detect_complex_script(0x0928), Some(ComplexScript::Devanagari));
        assert_eq!(detect_complex_script(0x0971), Some(ComplexScript::Devanagari));
    }

    #[test]
    fn test_detect_thai_range() {
        assert_eq!(detect_complex_script(0x0E01), Some(ComplexScript::Thai));
        assert_eq!(detect_complex_script(0x0E3F), Some(ComplexScript::Thai));
    }

    #[test]
    fn test_detect_khmer_range() {
        assert_eq!(detect_complex_script(0x1780), Some(ComplexScript::Khmer));
        assert_eq!(detect_complex_script(0x17FF), Some(ComplexScript::Khmer));
    }

    #[test]
    fn test_detect_tamil_range() {
        assert_eq!(detect_complex_script(0x0B85), Some(ComplexScript::Tamil));
        assert_eq!(detect_complex_script(0x0BBF), Some(ComplexScript::Tamil));
    }

    #[test]
    fn test_detect_non_complex_script() {
        assert_eq!(detect_complex_script(0x0041), None);
        assert_eq!(detect_complex_script(0x0020), None);
    }

    #[test]
    fn test_devanagari_virama_detection() {
        assert!(is_devanagari_virama(0x094D));
    }

    #[test]
    fn test_devanagari_matra_detection() {
        assert!(is_devanagari_matra(0x093F));
        assert!(is_devanagari_matra(0x0940));
        assert!(is_devanagari_matra(0x0947));
        assert!(!is_devanagari_matra(0x0915));
    }

    #[test]
    fn test_devanagari_consonant_detection() {
        assert!(is_devanagari_consonant(0x0915));
        assert!(is_devanagari_consonant(0x0928));
        assert!(!is_devanagari_consonant(0x0905));
    }

    #[test]
    fn test_thai_tone_mark_detection() {
        assert!(is_thai_tone_mark(0x0E48));
        assert!(is_thai_tone_mark(0x0E49));
        assert!(!is_thai_tone_mark(0x0E01));
    }

    #[test]
    fn test_thai_vowel_modifier_detection() {
        assert!(is_thai_vowel_modifier(0x0E31));
        assert!(is_thai_vowel_modifier(0x0E34));
        assert!(!is_thai_vowel_modifier(0x0E01));
    }

    #[test]
    fn test_thai_digit_detection() {
        assert!(is_thai_digit(0x0E50));
        assert!(is_thai_digit(0x0031));
        assert!(!is_thai_digit(0x0E01));
    }

    #[test]
    fn test_khmer_coeng_detection() {
        assert!(is_khmer_coeng(0x17D2));
        assert!(!is_khmer_coeng(0x1780));
    }

    #[test]
    fn test_khmer_vowel_detection() {
        assert!(is_khmer_vowel_inherent(0x17BE));
        assert!(is_khmer_vowel_inherent(0x17C6));
        assert!(!is_khmer_vowel_inherent(0x1780));
    }

    #[test]
    fn test_indic_diacritic_detection() {
        // Bengali ~keep
        assert!(is_indic_diacritic(0x09CD));
        // Tamil ~keep
        assert!(is_indic_diacritic(0x0BCD));
        // Telugu ~keep
        assert!(is_indic_diacritic(0x0C4D));
        // Kannada ~keep
        assert!(is_indic_diacritic(0x0CCD));
        // Malayalam ~keep
        assert!(is_indic_diacritic(0x0D4D));
    }

    /// Every script written without word spaces counts: halfwidth katakana, Han Extensions G, H and J,
    /// compatibility ideographs, the kana extension, the CJK marks, Bopomofo,
    /// Tibetan, Yi, Tangut, Javanese, Khmer Symbols and Myanmar Extended-A, Nushu, Khitan Small Script, New Tai Lue,
    /// Tai Tham, Tai Viet, Ahom, Balinese and Buginese. Latin, digits, Hangul, Devanagari and the ideographic space
    /// do not. ~keep
    #[test]
    fn test_spaceless_script_reads_the_script_property() {
        for c in [
            '\u{4E00}',
            '\u{3042}',
            '\u{30A2}',
            '\u{FF76}',
            '\u{30FC}',
            '\u{30000}',
            '\u{31350}',
            '\u{323B0}',
            '\u{F900}',
            '\u{31F0}',
            '\u{3001}',
            '\u{3002}',
            '\u{3105}',
            '\u{0F40}',
            '\u{A000}',
            '\u{17000}',
            '\u{A984}',
            '\u{0E01}',
            '\u{0E81}',
            '\u{1780}',
            '\u{19E0}',
            '\u{1000}',
            '\u{AA60}',
            '\u{1B170}',
            '\u{18B00}',
            '\u{1980}',
            '\u{1A20}',
            '\u{AA80}',
            '\u{11700}',
            '\u{1B05}',
            '\u{1A00}',
        ] {
            assert!(has_spaceless_script(&c.to_string()), "U+{:04X}", c as u32);
        }
        for c in [
            'a', 'Z', '7', '.', ' ', '\u{3000}', '\u{AC00}', '\u{0915}', '\u{0301}', '\u{FF21}',
        ] {
            assert!(!has_spaceless_script(&c.to_string()), "U+{:04X}", c as u32);
        }
    }

    /// A combining mark is no letter: the acute of a decomposed `é` does not count although Tai Le also writes it,
    /// a decomposed `が` counts by its kana letter, and a mark alone counts as no script. ~keep
    #[test]
    fn test_spaceless_script_skips_a_combining_mark() {
        assert!(!has_spaceless_script("cafe\u{0301}"));
        assert!(!has_spaceless_script("e\u{0301}\u{0308}"));
        assert!(has_spaceless_script("\u{304B}\u{3099}"));
        assert!(has_spaceless_script("\u{1950}\u{0301}"));
        assert!(!has_spaceless_script("\u{0301}"));
        assert!(!has_spaceless_script(""));
    }

    /// A letter of a script with no word spaces counts wherever it stands in the run: before Latin letters, a digit,
    /// a fullwidth mark or a zero width space, after Latin letters, and between them. A run with no such letter does
    /// not. ~keep
    #[test]
    fn test_spaceless_script_is_found_anywhere_in_the_run() {
        for text in [
            "ab\u{4E00}",
            "a\u{4E00}b",
            "\u{4E00}ab",
            "\u{4E00}\u{4E8C}3",
            "\u{4E00}\u{FF01}",
            "\u{4E00}\u{200B}",
            "\u{0E01}a",
        ] {
            assert!(has_spaceless_script(text), "{text:?}");
        }
        for text in ["ab", "ab3", "a\u{FF01}", "a\u{200B}", "\u{AC00}a"] {
            assert!(!has_spaceless_script(text), "{text:?}");
        }
    }

    /// Han and kana by the Script property: every ideograph block, Extensions G, H and J and the compatibility
    /// ideographs included, the kana letters and the marks only kana writes. The marks of the CJK symbols block that
    /// other scripts share, Bopomofo, Hangul, Thai, Latin and a code no character holds do not count. ~keep
    #[test]
    fn test_han_or_kana_reads_the_script_property() {
        for code in [
            0x3041, 0x309F, 0x30A1, 0x30FF, 0x30FC, 0x30FB, 0x3099, 0x3400, 0x4DBF, 0x4E00, 0x9FFF, 0x20000, 0x2A6DF,
            0x2A700, 0x2EBF0, 0x30000, 0x31350, 0x323B0, 0xF900, 0x3005, 0x3007, 0x31F0, 0xFF71,
        ] {
            assert!(
                is_han_or_kana(char::from_u32(code).expect("a scalar value")),
                "U+{code:04X}"
            );
        }
        for code in [
            0x3000, 0x3001, 0x3002, 0x3040, 0x3105, 0xAC00, 0x0E01, 0xFF21, 0x61, 0x37,
        ] {
            assert!(
                !is_han_or_kana(char::from_u32(code).expect("a scalar value")),
                "U+{code:04X}"
            );
        }
    }
}
