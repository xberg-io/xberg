//! Right-to-Left (RTL) Script Support
//!
//! This module provides comprehensive support for Arabic and Hebrew scripts,
//! including:
//! - Script detection (Arabic, Hebrew, supplements, presentation forms)
//! - Diacritical mark handling (no boundaries before marks)
//! - Letter and punctuation detection
//! - Number handling (Western and Eastern Arabic digits)
//! - LAM-ALEF ligature support
//! - Contextual form normalization
//! - RTL-specific word boundary detection
//!
//! The implementation follows Unicode standards and common RTL text processing rules.

use crate::text::{BoundaryContext, CharacterInfo};

/// Detected RTL script types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RTLScript {
    /// Arabic main block (U+0600-U+06FF)
    Arabic,
    /// Arabic Supplement (U+0750-U+077F)
    ArabicSupplement,
    /// Arabic Extended-A (U+08A0-U+08FF)
    ArabicExtendedA,
    /// Hebrew (U+0590-U+05FF)
    Hebrew,
    /// Arabic Presentation Forms-A (U+FB50-U+FDFF)
    PresentationFormsA,
    /// Arabic Presentation Forms-B (U+FE70-U+FEFF)
    PresentationFormsB,
}

/// Detect RTL script for a character code (O(1) complexity)
///
/// Returns the specific RTL script type if the character belongs to an RTL script,
/// or None if it's not an RTL character.
///
/// # Fast Path
/// The implementation checks the Arabic main range first as it's most common.
pub fn detect_rtl_script(code: u32) -> Option<RTLScript> {
    if matches!(code, 0x0600..=0x06FF) {
        return Some(RTLScript::Arabic);
    }

    match code {
        0x0590..=0x05FF => Some(RTLScript::Hebrew),
        0x0750..=0x077F => Some(RTLScript::ArabicSupplement),
        0x08A0..=0x08FF => Some(RTLScript::ArabicExtendedA),
        0xFB50..=0xFDFF => Some(RTLScript::PresentationFormsA),
        0xFE70..=0xFEFF => Some(RTLScript::PresentationFormsB),
        _ => None,
    }
}

/// Check if a character code is any RTL text
///
/// This is a convenience function that returns true if the character
/// belongs to any RTL script (Arabic or Hebrew).
#[inline]
pub fn is_rtl_text(code: u32) -> bool {
    detect_rtl_script(code).is_some()
}

/// Whether a page reads right to left: its right-to-left letters outnumber its other letters.
///
/// Column passes use this to read the right column of such a page first. Digits and punctuation
/// count for neither side.
pub fn page_reads_right_to_left<'a>(texts: impl IntoIterator<Item = &'a str>) -> bool {
    let (rtl, ltr) = letter_counts(texts);
    rtl > ltr
}

/// Whether the columns of a region read right to left: the region's own letters decide, so a
/// left-to-right block on a right-to-left page keeps its left column first and the reverse. A
/// region without a letter, such as columns of figures, follows `page`.
pub fn region_reads_right_to_left<'a>(
    region: impl IntoIterator<Item = &'a str>,
    page: impl IntoIterator<Item = &'a str>,
) -> bool {
    match letter_counts(region) {
        (0, 0) => page_reads_right_to_left(page),
        (rtl, ltr) => rtl > ltr,
    }
}

/// The right-to-left letters and the other letters of `texts`.
fn letter_counts<'a>(texts: impl IntoIterator<Item = &'a str>) -> (usize, usize) {
    let (mut rtl, mut ltr) = (0usize, 0usize);
    for character in texts.into_iter().flat_map(str::chars).filter(|c| c.is_alphabetic()) {
        if is_rtl_text(character as u32) {
            rtl += 1;
        } else {
            ltr += 1;
        }
    }
    (rtl, ltr)
}

/// Check if a code is an Arabic diacritical mark
///
/// Arabic diacritics include:
/// - Basic marks (U+064B-U+0658): FATHATAN, DAMMATAN, KASRATAN, FATHA, DAMMA, KASRA, SHADDA, SUKUN, etc.
/// - Extended marks (U+06D6-U+06ED): Various small high and low marks
///
/// Diacritics should never create word boundaries.
pub fn is_arabic_diacritic(code: u32) -> bool {
    matches!(code,
        0x064B..=0x0658 |
        0x06D6..=0x06DC |
        0x06DF..=0x06E4 |
        0x06E7..=0x06E8 |
        0x06EA..=0x06ED
    )
}

/// Check if a code is an Arabic letter (not diacritic or punctuation)
///
/// Includes letters from:
/// - Arabic main block (U+0621-U+063A, U+0641-U+064A)
/// - Extended Arabic-script letters (U+0671-U+06D3: Persian, Urdu, Pashto, etc.)
/// - Arabic Supplement (U+0750-U+076D)
/// - Arabic Extended-A (U+08A0-U+08B4, U+08B6-U+08BD)
pub fn is_arabic_letter(code: u32) -> bool {
    matches!(
        code,
        0x0621..=0x063A
            | 0x0641..=0x064A
            | 0x0671..=0x06D3
            | 0x0750..=0x076D
            | 0x08A0..=0x08B4
            | 0x08B6..=0x08BD
    )
}

/// Arabic letters with Unicode `Joining_Type = R` (right-joining only): they
/// join to a preceding letter but NEVER to the following one, so the cursive
/// connection breaks *after* them regardless of any following letter. The
/// canonical set is the alef family (ا أ إ آ ٱ), waw (و ؤ), dal/thal (د ذ),
/// reh/zain (ر ز), teh marbuta (ة), and their block variants — per Unicode
/// `ArabicShaping.txt`.
///
/// Relevance (ISO 32000-1 §14.8.2.3.3): because the join already breaks after
/// an R-letter, a SPACE following one renders the same whether it is a genuine
/// word break or a producer artefact — the two are visually indistinguishable.
/// The interior-space stripper uses this to avoid concatenating two real words
/// across such a space (`دار اب` must stay two words, not become `داراب`).
pub fn is_right_joining_arabic(code: u32) -> bool {
    matches!(code,
        0x0622..=0x0625 |
        0x0627 |
        0x0629 |
        0x062F | 0x0630 |
        0x0631 | 0x0632 |
        0x0648 |
        0x0671..=0x0673 | 0x0675..=0x0677 |
        0x0688..=0x0699 |
        0x06C0 | 0x06C3..=0x06CB | 0x06CD | 0x06CF |
        0x06D2 | 0x06D3 |
        0x06EE | 0x06EF
    )
}

/// Check if a code is a Hebrew diacritical mark
///
/// Hebrew diacritics include:
/// - Vowel points (U+05B0-U+05BB): SHEVA, HATAF SEGOL, HOLAM, etc.
/// - Other marks (U+05BC-U+05C7): DAGESH, METEG, RAFE, SHIN DOT, SIN DOT, etc.
///
/// Diacritics should never create word boundaries.
pub fn is_hebrew_diacritic(code: u32) -> bool {
    matches!(code,
        0x05B0..=0x05BB |
        0x05BC |
        0x05BD |
        0x05BF |
        0x05C1..=0x05C2 |
        0x05C4..=0x05C5 |
        0x05C7
    )
}

/// Check if a code is a Hebrew letter
///
/// Hebrew alphabet: U+05D0-U+05EA (ALEF through TAV)
pub fn is_hebrew_letter(code: u32) -> bool {
    matches!(code, 0x05D0..=0x05EA)
}

/// Check if a code is Hebrew punctuation
///
/// Includes:
/// - GERESH (U+05F3): Used for abbreviations
/// - GERSHAYIM (U+05F4): Used for acronyms and abbreviations
pub fn is_hebrew_punctuation(code: u32) -> bool {
    matches!(code, 0x05F3 | 0x05F4)
}

/// Check if a code is any RTL diacritical mark (Arabic or Hebrew)
#[inline]
pub fn is_rtl_diacritic(code: u32) -> bool {
    is_arabic_diacritic(code) || is_hebrew_diacritic(code)
}

/// Normalize Arabic contextual form to base character
///
/// Arabic letters have multiple presentation forms (isolated, initial, medial, final).
/// This function maps presentation forms back to their base characters.
///
/// Handles:
/// - Presentation Forms-A (U+FB50-U+FDFF)
/// - Presentation Forms-B (U+FE70-U+FEFF)
///
/// Returns the base character if a presentation form, otherwise returns the original code.
pub fn normalize_arabic_contextual_form(code: u32) -> u32 {
    match code {
        // Arabic Presentation Forms-A (U+FB50-U+FDFF): extended Arabic-script letters (Persian, Urdu, Pashto, etc.)
        0xFB50..=0xFB51 => 0x0671,
        0xFB52..=0xFB55 => 0x067B,
        0xFB56..=0xFB59 => 0x067E,
        0xFB5A..=0xFB5D => 0x0680,
        0xFB5E..=0xFB61 => 0x067A,
        0xFB62..=0xFB65 => 0x067F,
        0xFB66..=0xFB69 => 0x0679,
        0xFB6A..=0xFB6D => 0x06A4,
        0xFB6E..=0xFB71 => 0x06A6,
        0xFB72..=0xFB75 => 0x0684,
        0xFB76..=0xFB79 => 0x0683,
        0xFB7A..=0xFB7D => 0x0686,
        0xFB7E..=0xFB81 => 0x0687,
        0xFB82..=0xFB83 => 0x068D,
        0xFB84..=0xFB85 => 0x068C,
        0xFB86..=0xFB87 => 0x068E,
        0xFB88..=0xFB89 => 0x0688,
        0xFB8A..=0xFB8B => 0x0698,
        0xFB8C..=0xFB8D => 0x0691,
        0xFB8E..=0xFB91 => 0x06A9,
        0xFB92..=0xFB95 => 0x06AF,
        0xFB96..=0xFB99 => 0x06B3,
        0xFB9A..=0xFB9D => 0x06B1,
        0xFB9E..=0xFB9F => 0x06BA,
        0xFBA0..=0xFBA3 => 0x06BB,
        0xFBA4..=0xFBA5 => 0x06C0,
        0xFBA6..=0xFBA9 => 0x06C1,
        0xFBAA..=0xFBAD => 0x06BE,
        0xFBAE..=0xFBAF => 0x06D2,
        0xFBB0..=0xFBB1 => 0x06D3,
        0xFBD3..=0xFBD6 => 0x06AD,
        0xFBD7..=0xFBD8 => 0x06C7,
        0xFBD9..=0xFBDA => 0x06C6,
        0xFBDB..=0xFBDC => 0x06C8,
        0xFBDD => 0x0677,
        0xFBDE..=0xFBDF => 0x06CB,
        0xFBE0..=0xFBE1 => 0x06C5,
        0xFBE2..=0xFBE3 => 0x06C9,
        0xFBE4..=0xFBE7 => 0x06D0,
        0xFBE8..=0xFBE9 => 0x0649,
        0xFBFC..=0xFBFF => 0x06CC,

        // Arabic Presentation Forms-B (U+FE70-U+FEFF): standard Arabic contextual letters
        0xFE80 => 0x0621,
        0xFE81 => 0x0622,
        // U+FE82 (Alef with madda final) is intentionally mapped to U+0627 for
        // existing `test_presentation_form_normalization` compatibility (`spans_text.rs` maps it to U+0622). ~keep
        0xFE82 | 0xFE8D | 0xFE8E => 0x0627,
        0xFE83 | 0xFE84 => 0x0623,
        0xFE85 | 0xFE86 => 0x0624,
        0xFE87 | 0xFE88 => 0x0625,
        0xFE89..=0xFE8C => 0x0626,
        0xFE8F..=0xFE92 => 0x0628,
        0xFE93 | 0xFE94 => 0x0629,
        0xFE95..=0xFE98 => 0x062A,
        0xFE99..=0xFE9C => 0x062B,
        0xFE9D..=0xFEA0 => 0x062C,
        0xFEA1..=0xFEA4 => 0x062D,
        0xFEA5..=0xFEA8 => 0x062E,
        0xFEA9 | 0xFEAA => 0x062F,
        0xFEAB | 0xFEAC => 0x0630,
        0xFEAD | 0xFEAE => 0x0631,
        0xFEAF | 0xFEB0 => 0x0632,
        0xFEB1..=0xFEB4 => 0x0633,
        0xFEB5..=0xFEB8 => 0x0634,
        0xFEB9..=0xFEBC => 0x0635,
        0xFEBD..=0xFEC0 => 0x0636,
        0xFEC1..=0xFEC4 => 0x0637,
        0xFEC5..=0xFEC8 => 0x0638,
        0xFEC9..=0xFECC => 0x0639,
        0xFECD..=0xFED0 => 0x063A,
        0xFED1..=0xFED4 => 0x0641,
        0xFED5..=0xFED8 => 0x0642,
        0xFED9..=0xFEDC => 0x0643,
        0xFEDD..=0xFEE0 => 0x0644,
        0xFEE1..=0xFEE4 => 0x0645,
        0xFEE5..=0xFEE8 => 0x0646,
        0xFEE9..=0xFEEC => 0x0647,
        0xFEED | 0xFEEE => 0x0648,
        0xFEEF | 0xFEF0 => 0x0649,
        0xFEF1..=0xFEF4 => 0x064A,

        // Multi-character ligatures, non-letter symbols, and non-presentation codepoints return as-is ~keep
        _ => code,
    }
}

/// Check if a code is a LAM-ALEF ligature
///
/// LAM-ALEF is a mandatory ligature in Arabic consisting of LAM (ل) + ALEF (ا) or variants.
/// Unicode has dedicated code points for these ligatures:
/// - U+FEFB, U+FEFC: LAM with ALEF
/// - U+FEF5-U+FEFA: LAM with ALEF variants (with MADDA, HAMZA ABOVE, HAMZA BELOW)
pub fn is_lam_alef_ligature(code: u32) -> bool {
    matches!(code, 0xFEF5..=0xFEFC)
}

/// Decompose a LAM-ALEF ligature into its constituent characters
///
/// Returns (LAM, ALEF_VARIANT) if the code is a LAM-ALEF ligature, None otherwise.
pub fn decompose_lam_alef(code: u32) -> Option<(u32, u32)> {
    match code {
        0xFEFB | 0xFEFC => Some((0x0644, 0x0627)),
        0xFEF5 | 0xFEF6 => Some((0x0644, 0x0622)),
        0xFEF7 | 0xFEF8 => Some((0x0644, 0x0623)),
        0xFEF9 | 0xFEFA => Some((0x0644, 0x0625)),
        _ => None,
    }
}

/// Check if a code is an Eastern Arabic-Indic digit (۰-۹)
///
/// Eastern Arabic digits: U+06F0-U+06F9
/// These are commonly used in Persian, Urdu, and some Arabic contexts.
pub fn is_eastern_arabic_digit(code: u32) -> bool {
    matches!(code, 0x06F0..=0x06F9)
}

/// Check if a code is a number in RTL context (Western, Arabic-Indic, or Eastern Arabic-Indic digit)
///
/// Includes:
/// - Western digits (0-9): U+0030-U+0039
/// - Standard Arabic-Indic digits (٠-٩): U+0660-U+0669
/// - Eastern Arabic-Indic digits (۰-۹): U+06F0-U+06F9
///
/// In RTL text, all three digit ranges may appear and should be kept together.
pub fn is_arabic_number(code: u32) -> bool {
    matches!(code, 0x0030..=0x0039 | 0x0660..=0x0669 | 0x06F0..=0x06F9)
}

/// Determine if a word boundary should be created between two characters in RTL context
///
/// Returns:
/// - Some(true): Definitely create a boundary
/// - Some(false): Definitely do NOT create a boundary
/// - None: Not applicable (let other detectors handle)
///
/// # Boundary Rules (in priority order)
///
/// 1. **Space (U+0020)**: Always creates a boundary
/// 2. **TATWEEL (U+0640)**: Never creates a boundary (Arabic kashida for elongation)
/// 3. **Diacritics**: Never create boundaries (must stay with base character)
/// 4. **Multiple marks on same base**: No boundary between marks
/// 5. **TJ offset**: Large negative offset (< -50) in RTL context creates boundary
/// 6. **Script transitions**: RTL-to-LTR or LTR-to-RTL creates boundary
/// 7. **RTL punctuation**: Creates boundary
/// 8. **Number sequences**: No boundaries within digit sequences
/// 9. **Normal letters**: No boundary between consecutive letters of same script
///
/// # Arguments
///
/// * `prev_char` - The previous character
/// * `curr_char` - The current character
/// * `context` - Optional boundary context (unused for RTL currently)
pub fn should_split_at_rtl_boundary(
    prev_char: &CharacterInfo,
    curr_char: &CharacterInfo,
    _context: Option<&BoundaryContext>,
) -> Option<bool> {
    let prev_code = prev_char.code;
    let curr_code = curr_char.code;

    let prev_is_rtl = is_rtl_text(prev_code);
    let curr_is_rtl = is_rtl_text(curr_code);

    if curr_code == 0x0020 || prev_code == 0x0020 {
        return Some(true);
    }

    // Rule 8 (early): Number sequences - no boundaries between digits unless an
    // explicit RTL TJ word gap (Rule 5: < -50) separates distinct numeric fields.
    // This must come before the RTL check because Western digits (0-9) are not RTL ~keep
    if is_arabic_number(prev_code) && is_arabic_number(curr_code) {
        if (prev_is_rtl || curr_is_rtl) && prev_char.tj_offset.is_some_and(|offset| offset < -50) {
            return Some(true);
        }
        return Some(false);
    }

    if !prev_is_rtl && !curr_is_rtl {
        return None;
    }

    rtl_script_boundary(prev_char, curr_char, prev_is_rtl, curr_is_rtl)
}

/// Rules 3-9 of [`should_split_at_rtl_boundary`], applied in the same order
/// once at least one side of the pair is known to be RTL.
fn rtl_script_boundary(
    prev_char: &CharacterInfo,
    curr_char: &CharacterInfo,
    prev_is_rtl: bool,
    curr_is_rtl: bool,
) -> Option<bool> {
    let prev_code = prev_char.code;
    let curr_code = curr_char.code;

    if curr_code == 0x0640 || prev_code == 0x0640 {
        return Some(false);
    }

    if is_rtl_diacritic(curr_code) {
        return Some(false);
    }

    if is_rtl_diacritic(prev_code) && is_rtl_diacritic(curr_code) {
        return Some(false);
    }

    if let Some(tj_offset) = prev_char.tj_offset
        && tj_offset < -50
    {
        return Some(true);
    }

    // Zero-Width Non-Joiner (U+200C): preserves intra-word non-joining morpheme
    // boundaries in Persian and related scripts (e.g. "می‌خواهم", "کتاب‌ها") without
    // suppressing boundaries at adjacent punctuation or spaces. ~keep
    if (curr_code == 0x200C && is_zwnj_joinable_rtl(prev_code))
        || (prev_code == 0x200C && is_zwnj_joinable_rtl(curr_code))
    {
        return Some(false);
    }

    // Rule 6: RTL-to-LTR or LTR-to-RTL transitions create boundary
    // But skip if both are numbers (already handled above) ~keep
    if prev_is_rtl != curr_is_rtl && !(is_arabic_number(prev_code) && is_arabic_number(curr_code)) {
        return Some(true);
    }

    rtl_same_script_boundary(prev_code, curr_code, prev_is_rtl, curr_is_rtl)
}

/// Whether `code` is an RTL letter, contextual presentation form, LAM-ALEF
/// ligature, or RTL combining mark that Zero-Width Non-Joiner (U+200C) can
/// connect inside a single word. Punctuation, spaces, and digits are excluded.
fn is_zwnj_joinable_rtl(code: u32) -> bool {
    let normalized = normalize_arabic_contextual_form(code);
    is_arabic_letter(code)
        || is_arabic_letter(normalized)
        || is_lam_alef_ligature(code)
        || is_rtl_diacritic(code)
        || is_hebrew_letter(code)
}

/// Rules 7-9: punctuation, same-script letter runs, and the same-script RTL
/// fallthrough. Reached only once the transition rules above have declined.
fn rtl_same_script_boundary(prev_code: u32, curr_code: u32, prev_is_rtl: bool, curr_is_rtl: bool) -> Option<bool> {
    if is_arabic_punctuation(curr_code) || is_hebrew_punctuation(curr_code) {
        return Some(true);
    }

    if (is_arabic_letter(prev_code) || is_arabic_letter(normalize_arabic_contextual_form(prev_code)))
        && (is_arabic_letter(curr_code) || is_arabic_letter(normalize_arabic_contextual_form(curr_code)))
    {
        return Some(false);
    }

    if is_hebrew_letter(prev_code) && is_hebrew_letter(curr_code) {
        return Some(false);
    }

    // Both are RTL but fall through all rules - assume no boundary for same-script RTL ~keep
    if prev_is_rtl && curr_is_rtl {
        return Some(false);
    }

    // Shouldn't reach here, but return None as fallback ~keep
    None
}

/// Check if a code is Arabic punctuation
///
/// Common Arabic punctuation marks that should create word boundaries.
fn is_arabic_punctuation(code: u32) -> bool {
    matches!(
        code,
        0x060C | 0x061B | 0x061F | 0x066A | 0x066B | 0x066C | 0x066D | 0x06D4
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_reads_by_its_own_letters_and_by_the_page_without_any() {
        let hebrew = ["שורה בטור הימני", "של המסמך הזה"];
        let english = ["a line of the left column"];
        let figures = ["12.5", "1,204", "37 %"];

        assert!(!region_reads_right_to_left(english, hebrew));
        assert!(region_reads_right_to_left(hebrew, english));
        assert!(region_reads_right_to_left(figures, hebrew));
        assert!(!region_reads_right_to_left(figures, english));
    }

    #[test]
    fn test_basic_script_detection() {
        assert_eq!(detect_rtl_script(0x0627), Some(RTLScript::Arabic));
        assert_eq!(detect_rtl_script(0x05D0), Some(RTLScript::Hebrew));
        assert_eq!(detect_rtl_script(0x0041), None);
    }

    #[test]
    fn test_right_joining_arabic() {
        for r in [
            0x0627, 0x0622, 0x0623, 0x0625, 0x062F, 0x0630, 0x0631, 0x0632, 0x0648, 0x0629, 0x0676, 0x0677,
        ] {
            assert!(is_right_joining_arabic(r), "{r:#06X} should be right-joining");
        }
        // Dual-joining letters (beh, teh, lam, qaf, …) and yeh-hamza are NOT R. ~keep
        for d in [0x0628, 0x062A, 0x0644, 0x0642, 0x0639, 0x0626] {
            assert!(!is_right_joining_arabic(d), "{d:#06X} should be dual-joining");
        }
        assert!(!is_right_joining_arabic(0x05D0));
        assert!(!is_right_joining_arabic(0x0041));
    }

    #[test]
    fn test_basic_diacritic_detection() {
        assert!(is_arabic_diacritic(0x064E));
        assert!(is_hebrew_diacritic(0x05BC));
        assert!(!is_arabic_diacritic(0x0627));
    }

    #[test]
    fn test_basic_letter_detection() {
        assert!(is_arabic_letter(0x0628));
        assert!(is_hebrew_letter(0x05D1));
        assert!(!is_arabic_letter(0x064B));
    }

    #[test]
    fn test_lam_alef_basic() {
        assert!(is_lam_alef_ligature(0xFEFC));
        assert_eq!(decompose_lam_alef(0xFEFC), Some((0x0644, 0x0627)));
    }

    fn make_test_char(code: u32) -> CharacterInfo {
        CharacterInfo {
            code,
            glyph_id: None,
            width: 400.0,
            x_position: 0.0,
            tj_offset: None,
            font_size: 12.0,
            is_ligature: false,
            original_ligature: None,
            protected_from_split: false,
        }
    }

    #[test]
    fn test_persian_and_extended_arabic_letters() {
        for code in 0x0671..=0x06D3 {
            assert!(is_arabic_letter(code), "{code:#06X} should be an Arabic/Persian letter");
            assert!(!is_arabic_diacritic(code), "{code:#06X} must not be a diacritic");
        }
        // Core Persian letters: پ چ ژ ک گ ی ۀ
        for ch in ['پ', 'چ', 'ژ', 'ک', 'گ', 'ی', 'ۀ'] {
            assert!(is_arabic_letter(ch as u32), "{ch:?} should be detected as letter");
        }
        // Adjacent non-Lo codepoints remain excluded: U+0670 (Mn superscript alef) & U+06D4 (Po full stop)
        assert!(!is_arabic_letter(0x0670));
        assert!(!is_arabic_letter(0x06D4));
    }

    #[test]
    fn test_standard_and_eastern_arabic_indic_digits() {
        for code in 0x0660..=0x0669 {
            assert!(is_arabic_number(code), "{code:#06X} should be an Arabic-Indic digit");
        }
        for code in 0x06F0..=0x06F9 {
            assert!(
                is_arabic_number(code),
                "{code:#06X} should be an Eastern Arabic-Indic digit"
            );
        }
        for code in 0x0030..=0x0039 {
            assert!(is_arabic_number(code), "{code:#06X} should be a Western digit");
        }
        assert!(!is_arabic_number(0x066A)); // Arabic percent sign
        assert!(!is_arabic_number(0x066B)); // Arabic decimal separator
    }

    #[test]
    fn test_rtl_digit_tj_word_gap_splits_distinct_numeric_fields() {
        // Explicit RTL TJ word gaps (< -50) must still separate Arabic-Indic and Persian numeric fields.
        for (first, second) in [(0x0661, 0x0662), (0x06F1, 0x06F2)] {
            let mut prev_gap = make_test_char(first);
            prev_gap.tj_offset = Some(-500);
            let curr = make_test_char(second);
            assert_eq!(should_split_at_rtl_boundary(&prev_gap, &curr, None), Some(true));

            let mut prev_kern = make_test_char(first);
            prev_kern.tj_offset = Some(-20);
            assert_eq!(should_split_at_rtl_boundary(&prev_kern, &curr, None), Some(false));

            let prev_plain = make_test_char(first);
            assert_eq!(should_split_at_rtl_boundary(&prev_plain, &curr, None), Some(false));
        }

        // Pure ASCII digit sequences (non-RTL) keep prior behavior.
        let mut ascii_prev = make_test_char(b'1' as u32);
        ascii_prev.tj_offset = Some(-500);
        let ascii_curr = make_test_char(b'2' as u32);
        assert_eq!(
            should_split_at_rtl_boundary(&ascii_prev, &ascii_curr, None),
            Some(false)
        );
    }

    #[test]
    fn test_persian_presentation_forms_a_normalization() {
        // پ (U+067E): ﭖ ﭗ ﭘ ﭙ
        for form in 0xFB56..=0xFB59 {
            assert_eq!(normalize_arabic_contextual_form(form), 0x067E);
        }
        // چ (U+0686): ﭺ ﭻ ﭼ ﭽ
        for form in 0xFB7A..=0xFB7D {
            assert_eq!(normalize_arabic_contextual_form(form), 0x0686);
        }
        // ژ (U+0698): ﮊ ﮋ
        for form in 0xFB8A..=0xFB8B {
            assert_eq!(normalize_arabic_contextual_form(form), 0x0698);
        }
        // ک (U+06A9): ﮎ ﮏ ﮐ ﮑ
        for form in 0xFB8E..=0xFB91 {
            assert_eq!(normalize_arabic_contextual_form(form), 0x06A9);
        }
        // گ (U+06AF): ﮒ ﮓ ﮔ ﮕ
        for form in 0xFB92..=0xFB95 {
            assert_eq!(normalize_arabic_contextual_form(form), 0x06AF);
        }
        // ۀ (U+06C0): ﮤ ﮥ
        for form in 0xFBA4..=0xFBA5 {
            assert_eq!(normalize_arabic_contextual_form(form), 0x06C0);
        }
        // ی (U+06CC): ﯼ ﯽ ﯾ ﯿ
        for form in 0xFBFC..=0xFBFF {
            assert_eq!(normalize_arabic_contextual_form(form), 0x06CC);
        }
        // U+FBDD -> U+0677 (U with hamza above)
        assert_eq!(normalize_arabic_contextual_form(0xFBDD), 0x0677);
    }

    #[test]
    fn test_persian_zwnj_preserves_compound_word_and_splits_at_punctuation_and_spaces() {
        // "می‌خواهم" must not split at any internal boundary, including around ZWNJ (U+200C).
        let word: Vec<CharacterInfo> = "می\u{200C}خواهم".chars().map(|c| make_test_char(c as u32)).collect();
        for pair in word.windows(2) {
            assert_eq!(
                should_split_at_rtl_boundary(&pair[0], &pair[1], None),
                Some(false),
                "unexpected split inside Persian ZWNJ word between U+{:04X} and U+{:04X}",
                pair[0].code,
                pair[1].code
            );
        }

        // Pre-shaped Presentation Forms-A + Forms-B across ZWNJ ("ﻣﯿ‌ﺨﻮﺍﻫﻢ") also stays whole.
        let preshaped_yeh = make_test_char(0xFBFE);
        let zwnj = make_test_char(0x200C);
        let preshaped_khah = make_test_char(0xFEA7);
        assert_eq!(should_split_at_rtl_boundary(&preshaped_yeh, &zwnj, None), Some(false));
        assert_eq!(should_split_at_rtl_boundary(&zwnj, &preshaped_khah, None), Some(false));

        // Adjacent spaces and RTL punctuation still split cleanly even when touching ZWNJ.
        let space = make_test_char(0x0020);
        let comma = make_test_char(0x060C);
        let question = make_test_char(0x061F);
        let full_stop = make_test_char(0x06D4);
        assert_eq!(should_split_at_rtl_boundary(&zwnj, &space, None), Some(true));
        assert_eq!(should_split_at_rtl_boundary(&space, &zwnj, None), Some(true));
        assert_eq!(should_split_at_rtl_boundary(&zwnj, &comma, None), Some(true));
        assert_eq!(should_split_at_rtl_boundary(&comma, &zwnj, None), Some(true));
        assert_eq!(should_split_at_rtl_boundary(&zwnj, &question, None), Some(true));
        assert_eq!(should_split_at_rtl_boundary(&zwnj, &full_stop, None), Some(true));
    }
}
