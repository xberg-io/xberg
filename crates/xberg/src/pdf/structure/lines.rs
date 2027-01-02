//! Character utilities for text assembly: CJK detection and spacing logic.

use crate::pdf::hierarchy::SegmentData;

/// Minimum horizontal gap between two same-line segments, expressed as a fraction of
/// the trailing segment's font size, that indicates a genuine word space rather than a
/// kerning-run split of a single word. This matches xberg_native_pdf's main span-joining
/// convention. Zero and negative gaps remain joined, preserving kerning-run repair.
const SEGMENT_GAP_SPACE_RATIO: f32 = 0.15;

/// Largest size or baseline difference, per larger font size, between runs of one line of text.
const SAME_RUN_TOLERANCE_RATIO: f32 = 0.1;

/// A turned run's word gap is measured in its own advance frame. Its producer often places two
/// adjacent labels a fraction of an em apart, narrower than the upright threshold; the rotated
/// kerning-fragment convention keeps 0.05 em. A one-glyph piece was placed glyph by glyph, not as a
/// label: the gap beside it is tracking and takes the upright threshold.
const ROTATED_SEGMENT_GAP_SPACE_RATIO: f32 = 0.05;

/// Maximum horizontal gap between two same-line, same-font-size segments, expressed as a
/// fraction of the larger segment's font size, that identifies two spans as one word split
/// across a font-resource change (xberg-io/xberg#1566) rather than a genuine inter-word
/// space. This guard can only ever JOIN two spans, never split them, so it cannot regress a
/// document that already renders correctly.
///
/// ~keep The value is chosen for HEADROOM ON BOTH SIDES, not to sit at either bound. The
/// reported defect measures 0.008 em, and `test_segments_need_space_style_change_inserts_space`
/// pins a gap the suite treats as a genuine word boundary at exactly 0.05 em. Setting this to
/// 0.05 would leave the outcome at that bound decided by f32 rounding of `font_size * ratio`:
/// at the test's 20 pt it rounds to exactly 1.0 and the strict `<` keeps the test passing, but
/// at 9 pt the same ratio rounds *above* 0.45 and the guard would fire on a gap the suite calls
/// a word boundary. A threshold that flips on font size is not a threshold. 0.025 em sits ~3x
/// above the observed defect and 2x below the suite's word-boundary bound at every font size.
const TOUCHING_SPAN_GAP_EM_RATIO: f32 = 0.025;

/// Maximum overlap, as a fraction of the larger font size, that still counts as touching at a
/// punctuation boundary. Italic and italic-monospace glyphs overhang the following run; the
/// reported `E(CA)T` overlaps 0.055 em, while a reordered fragment backtracks by more than a
/// whole em (`segments_need_space`'s severe-backtrack guard).
const TOUCHING_PUNCTUATION_OVERLAP_EM_RATIO: f32 = 0.1;

/// Maximum baseline difference, in points, for the "touching spans" guard in
/// [`segments_are_touching`]. Tighter than `segments_need_space`'s `eff_height`-scaled
/// same-line check (which must tolerate wrapped-line reflow noise), because this guard only
/// fires for spans painted on the exact same text line by adjacent PDF spans.
const TOUCHING_SPAN_BASELINE_TOLERANCE: f32 = 0.05;

/// Maximum font-size difference for the "touching spans" guard, expressed as a fraction of
/// the larger of the two font sizes.
const TOUCHING_SPAN_FONT_SIZE_TOLERANCE_RATIO: f32 = 0.01;

/// Maximum baseline difference, in points, for two runs to count as one visual line rather
/// than two lines split by a real line break.
///
/// ~keep Deliberately a second constant rather than an import of pipeline.rs's private
/// `INLINE_STYLE_BASELINE_TOLERANCE` (same value, 0.5pt): that const also drives unrelated
/// inline-style-grouping call sites in pipeline.rs, and coupling this module to it would let an
/// unrelated change there silently retune dehyphenation. xberg-io/xberg#1581 was caused by a
/// looser notion of "line break" at the dehyphenation call sites in assembly.rs (no geometry
/// check at all); every dehyphenation site now gates on [`crosses_visual_line_break`].
const LINE_BREAK_BASELINE_TOLERANCE: f32 = 0.5;

/// True when `trailing` and `leading` sit on genuinely different visual lines rather than
/// being two runs split mid-line by a style-run or font-resource boundary.
///
/// Gates hyphen-joining in `assembly.rs` and paragraph dehyphenation in `pipeline.rs`: a
/// suspended hyphen inside one line (`onderhouds- en`) must never be welded, while a hyphen
/// that really trails a wrapped line must still be.
pub(crate) fn crosses_visual_line_break(trailing: &SegmentData, leading: &SegmentData) -> bool {
    if !trailing.has_same_frame(leading) {
        return false;
    }
    let trailing_baseline = trailing.upright_baseline();
    let leading_baseline = leading.upright_baseline();
    trailing_baseline.is_finite()
        && leading_baseline.is_finite()
        && (trailing_baseline - leading_baseline).abs() > LINE_BREAK_BASELINE_TOLERANCE
}

/// Letters whose right side leaves room for the next lower-case letter, so fonts kern that pair by up to
/// [`MAX_KERNED_OVERLAP_EM`].
const KERNED_LEFT_LETTERS: [char; 7] = ['F', 'P', 'T', 'V', 'W', 'Y', 'f'];

/// Whole words that end in a kerning letter. A text layer placed word by word can overlap `of` and `the`
/// as deeply as kerning overlaps two letters. ~keep
const WORDS_ENDING_IN_A_KERNED_LETTER: [&str; 8] = ["of", "if", "off", "half", "self", "itself", "proof", "auf"];

/// Deepest overlap, in ems, that pair kerning sets between two letters of a word.
const MAX_KERNED_OVERLAP_EM: f32 = 0.12;

/// Returns true when `prev_seg`/`next_seg` are two halves of a single word split across a
/// mid-word font-resource change (xberg-io/xberg#1566): same rotation frame, same baseline,
/// same font size, a gap far below a genuine word space, and a word character immediately on
/// each side of the boundary. Checked before any bold/italic/monospace comparison because a
/// mid-word subset-font switch can flip those derived flags (see `SegmentData`) despite the
/// two spans being visually one continuous word.
pub(crate) fn segments_are_touching(
    prev_seg: &SegmentData,
    prev_word: &str,
    next_seg: &SegmentData,
    next_word: &str,
) -> bool {
    let (Some(prev_last_char), Some(next_first_char)) = (prev_word.chars().last(), next_word.chars().next()) else {
        return false;
    };
    if !prev_last_char.is_alphanumeric() || !next_first_char.is_alphanumeric() {
        return false;
    }
    same_line_gap_in_em(prev_seg, next_seg).is_some_and(|gap| gap.abs() < TOUCHING_SPAN_GAP_EM_RATIO)
        || is_kerned_pair(prev_seg, prev_word, next_seg, next_word)
}

/// A producer that starts a new run at each kerned pair, `T` + `o` or `Inf` + `ormation`, pulls the two
/// runs into each other, past the touching gap (#4623). ~keep
pub(crate) fn is_kerned_pair(prev_seg: &SegmentData, prev_word: &str, next_seg: &SegmentData, next_word: &str) -> bool {
    let is_whole_word = prev_word.split_whitespace().next_back().is_some_and(|last| {
        WORDS_ENDING_IN_A_KERNED_LETTER
            .iter()
            .any(|word| last.eq_ignore_ascii_case(word))
    });
    // Two styles are two words: an italic word can overlap an upright one that ends in `f`. ~keep
    let same_style = prev_seg.is_bold == next_seg.is_bold
        && prev_seg.is_italic == next_seg.is_italic
        && prev_seg.is_monospace == next_seg.is_monospace;
    prev_word.ends_with(KERNED_LEFT_LETTERS)
        && !is_whole_word
        && same_style
        && next_word.starts_with(char::is_lowercase)
        && same_line_gap_in_em(prev_seg, next_seg).is_some_and(|gap| (-MAX_KERNED_OVERLAP_EM..0.0).contains(&gap))
}

/// Touching geometry across a boundary with punctuation on one side: `CA` set in a monospace
/// font between `E(` and `)T`, or before `-satellite`. A style change alone must not open a
/// space the page does not draw. An italic run's glyphs overhang the next run (`A` into `)`
/// by 0.055 em in the reported page), so overlap up to
/// [`TOUCHING_PUNCTUATION_OVERLAP_EM_RATIO`] still touches. Kept out of
/// [`segments_are_touching`] because table word merging calls that guard before column
/// assignment, where joining `59` + `.804` merges real columns (GH#2122).
fn punctuation_boundary_touches(
    prev_seg: &SegmentData,
    prev_word: &str,
    next_seg: &SegmentData,
    next_word: &str,
) -> bool {
    let (Some(prev_last_char), Some(next_first_char)) = (prev_word.chars().last(), next_word.chars().next()) else {
        return false;
    };
    let is_punctuation = |character: char| !character.is_alphanumeric() && !character.is_whitespace();
    // ~keep An emphasis delimiter between punctuation and a letter is not flanking under
    // CommonMark (`x*(a)*`, `**Note.**Text`) and renders as literal asterisks, so a bold or
    // italic change keeps its space in exactly those shapes.
    let closes_after_prev = (prev_seg.is_bold && !next_seg.is_bold) || (prev_seg.is_italic && !next_seg.is_italic);
    let opens_before_next = (next_seg.is_bold && !prev_seg.is_bold) || (next_seg.is_italic && !prev_seg.is_italic);
    let breaks_flanking = (closes_after_prev && is_punctuation(prev_last_char) && next_first_char.is_alphanumeric())
        || (opens_before_next && prev_last_char.is_alphanumeric() && is_punctuation(next_first_char));
    if breaks_flanking {
        return false;
    }
    (is_punctuation(prev_last_char) || is_punctuation(next_first_char))
        && same_line_gap_in_em(prev_seg, next_seg)
            .is_some_and(|gap| gap > -TOUCHING_PUNCTUATION_OVERLAP_EM_RATIO && gap < TOUCHING_SPAN_GAP_EM_RATIO)
}

/// Highest a trailing marker's baseline may sit above the word it follows, in ems of that word's
/// font: a superscript footnote marker such as `(c)` is raised about a quarter em.
const TRAILING_MARKER_MAX_RAISE_EM_RATIO: f32 = 0.5;

/// A trailing comma, semicolon, colon, bracket or footnote marker printed against the word
/// before it, as in `38` + `(c)` (a smaller raised marker) or `SE` + `,`. Table word merging
/// runs before column assignment, so the marker must carry no digit: a digit-bearing run such
/// as `(1,234)` or `.804` can be the next column touching the last one (GH#2122), while a cell
/// never starts with a bare `,` or a letter marker in parentheses. ~keep
pub(crate) fn trailing_marker_touches(
    prev_seg: &SegmentData,
    prev_word: &str,
    next_seg: &SegmentData,
    next_word: &str,
) -> bool {
    let (Some(prev_last_char), Some(next_first_char)) = (prev_word.chars().last(), next_word.chars().next()) else {
        return false;
    };
    if !prev_last_char.is_alphanumeric()
        || !matches!(next_first_char, ',' | ';' | ':' | ')' | ']' | '(')
        || next_word.chars().any(|character| character.is_ascii_digit())
        || prev_seg.text.chars().last().is_some_and(char::is_whitespace)
        || next_seg.text.chars().next().is_some_and(char::is_whitespace)
        || !prev_seg.has_same_frame(next_seg)
    {
        return false;
    }
    let font_size = prev_seg.font_size.max(1.0);
    if next_seg.font_size > font_size * (1.0 + TOUCHING_SPAN_FONT_SIZE_TOLERANCE_RATIO) {
        return false;
    }
    let raise = next_seg.upright_baseline() - prev_seg.upright_baseline();
    if !(-TOUCHING_SPAN_BASELINE_TOLERANCE..=font_size * TRAILING_MARKER_MAX_RAISE_EM_RATIO).contains(&raise) {
        return false;
    }
    let (_, prev_end) = prev_seg.upright_advance_extent();
    let (next_start, _) = next_seg.upright_advance_extent();
    let gap = (next_start - prev_end) / font_size;
    gap > -TOUCHING_PUNCTUATION_OVERLAP_EM_RATIO && gap < TOUCHING_SPAN_GAP_EM_RATIO
}

/// The mirror of [`trailing_marker_touches`]: a lone opening bracket printed against the
/// word after it, as in `(` + `Ω` where the symbol comes from another font. The bracket ends
/// its word, so it is never a cell of its own column, and the two runs must share a baseline
/// and touch like any split word. ~keep
pub(crate) fn leading_opener_touches(
    prev_seg: &SegmentData,
    prev_word: &str,
    next_seg: &SegmentData,
    next_word: &str,
) -> bool {
    if prev_word.is_empty()
        || !prev_word.chars().all(|character| matches!(character, '(' | '['))
        || !next_word.chars().next().is_some_and(char::is_alphanumeric)
    {
        return false;
    }
    same_line_gap_in_em(prev_seg, next_seg)
        .is_some_and(|gap| gap > -TOUCHING_PUNCTUATION_OVERLAP_EM_RATIO && gap < TOUCHING_SPAN_GAP_EM_RATIO)
}

/// Signed advance-axis gap between two runs, in ems of the larger font, when they share a
/// rotation, baseline and font size and no explicit space separates them.
fn same_line_gap_in_em(prev_seg: &SegmentData, next_seg: &SegmentData) -> Option<f32> {
    // ~keep An explicitly drawn space at the boundary outranks any geometry. The producer
    // emitted a space glyph, and its advance is already inside `prev_seg`'s extent, so the
    // measured gap to the next segment collapses to ~0 and reads as "touching" — exactly the
    // shape this guard fires on. Words are whitespace-split, so `prev_word`/`next_word` never
    // carry that space and cannot reveal it; only the segment text can. Checking it here
    // rather than relying on `segments_need_space`'s own `has_explicit_boundary_space` is what
    // keeps `segments_to_words` (which calls this directly) from fusing `abc ` + `def` into
    // `abcdef`.
    if prev_seg.text.chars().last().is_some_and(char::is_whitespace)
        || next_seg.text.chars().next().is_some_and(char::is_whitespace)
    {
        return None;
    }

    if !prev_seg.has_same_frame(next_seg) {
        return None;
    }

    let baseline_gap = (prev_seg.upright_baseline() - next_seg.upright_baseline()).abs();
    if baseline_gap > TOUCHING_SPAN_BASELINE_TOLERANCE {
        return None;
    }

    let max_font_size = prev_seg.font_size.max(next_seg.font_size).max(1.0);
    if (prev_seg.font_size - next_seg.font_size).abs() > max_font_size * TOUCHING_SPAN_FONT_SIZE_TOLERANCE_RATIO {
        return None;
    }

    let (_, prev_end) = prev_seg.upright_advance_extent();
    let (next_start, _) = next_seg.upright_advance_extent();
    Some((next_start - prev_end) / max_font_size)
}

/// Whether two runs on one visual line sit within the word-space gap threshold, so no
/// space would be inserted between them by geometry alone. Callers that bypass normal word
/// spacing, such as a same-line hyphen join, use this to keep a literal hyphen only for runs
/// that actually abut; a visible horizontal gap stays with the spacing and merge rules.
pub(super) fn same_line_segments_are_adjacent(prev_seg: &SegmentData, next_seg: &SegmentData) -> bool {
    same_line_gap_in_em(prev_seg, next_seg).is_some_and(|gap| gap.abs() <= SEGMENT_GAP_SPACE_RATIO)
}

/// Whether two runs on one visual line abut horizontally within the word-space gap threshold,
/// measured against the trailing run's font size. Unlike geometry-only spacing checks this does
/// not require equal baselines or font sizes, so a style or size change and slight baseline
/// jitter still read as one run. `true` when either run has no measurable advance extent keeps
/// the text-only decision for synthetic positions.
pub(super) fn same_line_segments_abut(previous_seg: &SegmentData, next_seg: &SegmentData) -> bool {
    let (previous_left, previous_right) = previous_seg.upright_advance_extent();
    let (next_left, next_right) = next_seg.upright_advance_extent();
    if !(previous_left.is_finite()
        && previous_right.is_finite()
        && previous_right > previous_left
        && next_left.is_finite()
        && next_right.is_finite()
        && next_right > next_left)
    {
        return true;
    }
    let font_size = previous_seg.font_size;
    let font_size = if font_size.is_finite() && font_size > 0.0 {
        font_size
    } else {
        1.0
    };
    (next_left - previous_right).abs() <= font_size * SEGMENT_GAP_SPACE_RATIO
}

/// Returns true if the character is a CJK ideograph, Hiragana, Katakana, or Hangul.
pub(crate) fn is_cjk_char(c: char) -> bool {
    let cp = c as u32;
    matches!(cp,
        0x4E00..=0x9FFF
        | 0x3040..=0x309F
        | 0x30A0..=0x30FF
        | 0xAC00..=0xD7AF
        | 0x3400..=0x4DBF
        | 0xF900..=0xFAFF
        | 0x20000..=0x2A6DF
        | 0x2A700..=0x2B73F
        | 0x2B740..=0x2B81F
        | 0x2B820..=0x2CEAF
        | 0x2CEB0..=0x2EBEF
        | 0x30000..=0x3134F
        | 0x31350..=0x323AF
        | 0x2F800..=0x2FA1F
    )
}

/// Returns true for a Hangul syllable (U+AC00..=U+D7AF).
fn is_hangul_syllable(c: char) -> bool {
    matches!(c as u32, 0xAC00..=0xD7AF)
}

/// Han ideographs and kana: scripts written without spaces between words.
/// Hangul is excluded because Korean separates words with spaces.
fn is_unspaced_script_char(c: char) -> bool {
    is_cjk_char(c) && !is_hangul_syllable(c)
}

/// Returns true if a space should be inserted between two adjacent text chunks.
/// Han and kana text should not have spaces between them; Hangul keeps the
/// spaces the page draws.
pub(super) fn needs_space_between(prev: &str, next: &str) -> bool {
    let prev_ends_unspaced = prev.chars().last().is_some_and(is_unspaced_script_char);
    let next_starts_unspaced = next.chars().next().is_some_and(is_unspaced_script_char);
    !(prev_ends_unspaced && next_starts_unspaced)
}

/// A raised number at the start of a paragraph can label a note definition.
pub(super) fn raised_numeric_prefix_has_word_gap(marker: &SegmentData, body: &SegmentData) -> bool {
    const MAX_MARKER_DIGITS: usize = 3;
    let number = marker.text.trim();
    let (_, marker_end) = marker.upright_advance_extent();
    let (body_start, _) = body.upright_advance_extent();
    marker.font_size < body.font_size
        && marker.upright_baseline() > body.upright_baseline()
        && (1..=MAX_MARKER_DIGITS).contains(&number.len())
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && body.text.trim_start().starts_with(char::is_alphabetic)
        && body.text.split_whitespace().nth(1).is_some()
        && body_start - marker_end > body.font_size * SEGMENT_GAP_SPACE_RATIO
}

/// Returns true if a space should be inserted between the last word of `prev_seg`
/// and the first word of `next_seg`, using segment geometry to distinguish a real
/// word gap from a kerning-run split of one word across two spans.
///
/// xberg_native_pdf sometimes splits a single word into multiple text spans at kerning-run
/// boundaries (e.g. "elit" -> "eli" + "t"). Those spans are visually adjacent (or
/// overlapping) on the same baseline, unlike spans separated by an actual space
/// character. When the two segments sit on different lines (a wrapped-line reflow),
/// geometry is not meaningful and the break reads as a space. Only two characters of a script
/// written without word spaces join across a break ([`needs_space_between`]). Korean is written
/// with word spaces, and a break with no space drawn at it may fall between two words or inside
/// one, which the page does not tell apart, so a break between two Hangul syllables reads as a
/// space as well.
pub(super) fn segments_need_space(
    prev_seg: &SegmentData,
    prev_word: &str,
    next_seg: &SegmentData,
    next_word: &str,
) -> bool {
    segments_need_space_with(prev_seg, prev_word, next_seg, next_word, None)
}

/// Like [`segments_need_space`] for two segments on different visual lines. Overlapping OCR line
/// boxes whose baselines differ must not make the break read as one same-line kerning split, while
/// geometry-less same-baseline runs keep the text-only decision.
pub(super) fn segments_need_space_at_line_break(
    prev_seg: &SegmentData,
    prev_word: &str,
    next_seg: &SegmentData,
    next_word: &str,
) -> bool {
    if crosses_visual_line_break(prev_seg, next_seg)
        && !is_script_or_accent_pair(prev_seg, next_seg)
        && !continues_skewed_word(prev_seg, prev_word, next_seg, next_word)
    {
        segments_need_space_with(prev_seg, prev_word, next_seg, next_word, Some(false))
    } else {
        segments_need_space(prev_seg, prev_word, next_seg, next_word)
    }
}

/// Whether `next_seg` can be the rest of a word that a skewed row cut in two: it moves forward and steps
/// a quarter em at most, where a wrapped line steps about one em. Two digits that meet there are two
/// numbers printed close together: joined, they would read as one number the page does not hold. ~keep
fn continues_skewed_word(prev_seg: &SegmentData, prev_word: &str, next_seg: &SegmentData, next_word: &str) -> bool {
    let digits_meet = prev_word.ends_with(char::is_numeric) && next_word.starts_with(char::is_numeric);
    !digits_meet
        && next_seg.upright_advance_extent().0 > prev_seg.upright_advance_extent().0
        && (prev_seg.upright_baseline() - next_seg.upright_baseline()).abs() <= next_seg.font_size * 0.25
}

/// A spacing accent or a sub/superscript run sits on its own baseline slightly off its base.
/// Treating that offset as a visual line break would force a space between the accent or script
/// and the letter it belongs to.
fn is_script_or_accent_pair(prev_seg: &SegmentData, next_seg: &SegmentData) -> bool {
    is_spacing_accent_segment(prev_seg)
        || is_spacing_accent_segment(next_seg)
        || is_script_pair_geometry(prev_seg, next_seg)
}

fn is_spacing_accent_segment(seg: &SegmentData) -> bool {
    let mut chars = seg.text.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some(glyph), None) if xberg_native_pdf::text::spacing_accent_combining_mark(glyph).is_some()
    )
}

fn is_script_pair_geometry(first: &SegmentData, second: &SegmentData) -> bool {
    if !first.has_same_frame(second) {
        return false;
    }
    let (smaller, larger) = if first.font_size <= second.font_size {
        (first, second)
    } else {
        (second, first)
    };
    let font_size = larger.font_size;
    if !smaller.font_size.is_finite() || smaller.font_size <= 0.0 || !font_size.is_finite() || font_size <= 0.0 {
        return false;
    }
    let run_width = if smaller.text.chars().filter(|ch| !ch.is_whitespace()).count() > 1 {
        smaller.width
    } else {
        0.0
    };
    let baseline_delta = (first.upright_baseline() - second.upright_baseline()).abs();
    crate::script_run::is_script_run_baseline_offset_for_width(
        baseline_delta,
        font_size,
        smaller.font_size,
        run_width,
        smaller.font_size,
    )
}

/// The spacing between two pieces known to sit on the same visual line (two segments of one
/// [`PdfLine`]), including raised note numbers and superscripts. A raised piece changes the
/// baseline but not the line, so its geometry is still meaningful and it never reads as a line
/// wrap.
pub(super) fn same_line_segments_need_space(
    prev_seg: &SegmentData,
    prev_word: &str,
    next_seg: &SegmentData,
    next_word: &str,
) -> bool {
    segments_need_space_with(prev_seg, prev_word, next_seg, next_word, Some(true))
}

fn segments_need_space_with(
    prev_seg: &SegmentData,
    prev_word: &str,
    next_seg: &SegmentData,
    next_word: &str,
    same_line_override: Option<bool>,
) -> bool {
    if !needs_space_between(prev_word, next_word) {
        return false;
    }

    if segments_are_touching(prev_seg, prev_word, next_seg, next_word)
        || punctuation_boundary_touches(prev_seg, prev_word, next_seg, next_word)
    {
        return false;
    }

    let has_explicit_boundary_space = prev_seg.text.chars().last().is_some_and(char::is_whitespace)
        || next_seg.text.chars().next().is_some_and(char::is_whitespace);
    if has_explicit_boundary_space {
        return true;
    }

    if !prev_seg.has_same_frame(next_seg) {
        return true;
    }

    if prev_seg.is_bold != next_seg.is_bold
        || prev_seg.is_italic != next_seg.is_italic
        || prev_seg.is_monospace != next_seg.is_monospace
    {
        return true;
    }

    let same_line = same_line_override.unwrap_or_else(|| {
        let eff_height = next_seg.height.max(prev_seg.height).max(next_seg.font_size * 0.5);
        (prev_seg.upright_baseline() - next_seg.upright_baseline()).abs() < eff_height * 0.5
    });
    if !same_line {
        return true;
    }

    let (prev_start, prev_end) = prev_seg.upright_advance_extent();
    let (next_start, next_end) = next_seg.upright_advance_extent();
    let advance_gap = next_start - prev_end;

    // A fragment that jumps substantially backwards on the advance axis is a
    // reordered cell/field rather than a kerning-run continuation. Preserve a
    // word boundary so a bad upstream permutation cannot fuse identifiers
    // such as `700004` + `2` into `7000042`.
    // Leftward advance is normal for RTL text, so keep that case on the
    // existing bidi path. ~keep
    let font_size = prev_seg.font_size.max(next_seg.font_size).max(1.0);
    let has_rtl_text = prev_word
        .chars()
        .chain(next_word.chars())
        .any(|character| xberg_native_pdf::text::is_rtl_text(character as u32));
    let severe_backtrack = next_start <= prev_start + 0.5 && advance_gap < -font_size;
    if severe_backtrack && !has_rtl_text {
        return true;
    }

    if same_line_advance_forces_space(prev_seg, next_seg, next_word, advance_gap) {
        return true;
    }

    if numbers_cover_each_other(
        &prev_seg.text,
        &next_seg.text,
        prev_end.min(next_end) - prev_start.max(next_start),
        (prev_end - prev_start).min(next_end - next_start),
    ) {
        return true;
    }

    if numeric_ink_separates_runs(prev_seg, prev_word, next_seg, next_word, advance_gap) {
        return true;
    }

    let holds_one_glyph = |segment: &SegmentData| segment.text.trim().chars().nth(1).is_none();
    let gap_ratio = if !prev_seg.is_unrotated() && !holds_one_glyph(prev_seg) && !holds_one_glyph(next_seg) {
        ROTATED_SEGMENT_GAP_SPACE_RATIO
    } else {
        SEGMENT_GAP_SPACE_RATIO
    };
    advance_gap > next_seg.font_size * gap_ratio
}

/// Whether two runs are two numbers that stand on top of each other. The text layer of a scan can hold
/// the cells of neighbouring table rows so close together that they overlap. Two parts of one number
/// follow each other, so they never share half of the narrower run. A lone digit can be a script on its
/// base and does not count; with a decimal mark (`3.`) it is the whole part of a cell. ~keep
pub(crate) fn numbers_cover_each_other(previous: &str, next: &str, overlap: f32, narrower_width: f32) -> bool {
    let in_number = |c: char| c.is_ascii_digit() || matches!(c, '.' | ',');
    let is_cell = |text: &str| {
        text.contains(|c: char| c.is_ascii_digit()) && text.chars().filter(|&c| in_number(c)).nth(1).is_some()
    };
    narrower_width > 0.0
        && overlap >= 0.5 * narrower_width
        && previous.trim_end().ends_with(in_number)
        && next.trim_start().starts_with(in_number)
        && is_cell(previous)
        && is_cell(next)
}

/// Native ink can reveal separate numeric labels when padded advances overlap. ~keep
fn numeric_ink_separates_runs(
    previous: &SegmentData,
    previous_word: &str,
    next: &SegmentData,
    next_word: &str,
    advance_gap: f32,
) -> bool {
    let digits_only = |word: &str| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit());
    if previous.text != previous_word
        || next.text != next_word
        || !digits_only(previous_word)
        || !digits_only(next_word)
    {
        return false;
    }

    let font_size = previous.font_size.max(next.font_size).max(1.0);
    let (previous_start, _) = previous.upright_advance_extent();
    let (next_start, _) = next.upright_advance_extent();
    if next_start <= previous_start + 0.5
        || advance_gap >= -font_size * SEGMENT_GAP_SPACE_RATIO
        || advance_gap < -font_size
        || !same_line_gap_in_em(previous, next).is_some_and(|gap| gap < 0.0)
    {
        return false;
    }
    let (Some((previous_ink_start, previous_ink_end)), Some((next_ink_start, next_ink_end))) = (
        previous.measured_upright_ink_extent(),
        next.measured_upright_ink_extent(),
    ) else {
        return false;
    };
    previous_ink_start < previous_ink_end
        && next_ink_start < next_ink_end
        && next_ink_start - previous_ink_end > font_size * SEGMENT_GAP_SPACE_RATIO
}

/// Whether a full word starts inside the previous run as a separate label drawn over it. Shared by
/// the line-spacing and annotated-assembly paths so the two cannot drift. An accent or a mark before
/// a word overlaps too, but sits at the seam, keeps size and baseline and covers at most an em.
pub(super) fn is_overlapping_full_word(
    prev_seg: &SegmentData,
    next_seg: &SegmentData,
    next_word: &str,
    advance_gap: f32,
) -> bool {
    let next_letters = next_word.chars().filter(|character| character.is_alphabetic()).count();
    let em = next_seg.font_size;
    let larger_size = prev_seg.font_size.max(em);
    let is_mark = |c: char| !c.is_alphanumeric() || xberg_native_pdf::text::spacing_accent_combining_mark(c).is_some();
    let continues_line = (prev_seg.text.ends_with(is_mark) || next_word.starts_with(is_mark))
        && (prev_seg.font_size - em).abs() <= larger_size * SAME_RUN_TOLERANCE_RATIO
        && (prev_seg.upright_baseline() - next_seg.upright_baseline()).abs() <= larger_size * SAME_RUN_TOLERANCE_RATIO
        && advance_gap >= -em;
    !prev_seg.vertical_writing
        && !next_seg.vertical_writing
        && advance_gap < -em * SEGMENT_GAP_SPACE_RATIO
        && next_letters >= 4
        && !continues_line
}

/// Whether an advance-axis overlap or a vertical-writing boundary forces a word space on one
/// visual line, before the ordinary kerning threshold is consulted.
fn same_line_advance_forces_space(
    prev_seg: &SegmentData,
    next_seg: &SegmentData,
    next_word: &str,
    advance_gap: f32,
) -> bool {
    if is_overlapping_full_word(prev_seg, next_seg, next_word, advance_gap) {
        return true;
    }

    // Vertical-writing runs advance down their columns; separate runs in one column are separate
    // labels or words, and their stored advance extents can overlap when the producer places each
    // run from its own top. A script/accent-free boundary that needs a space keeps it.
    prev_seg.vertical_writing || next_seg.vertical_writing || is_stacked_pair(prev_seg, next_seg, next_word)
}

/// Whether two words are set one above the other: they share most of the narrower advance on
/// baselines too far apart for one run. The overlap leaves no gap to read a space from, and joining
/// the numerator and denominator of `4 1/2` would print the number `412`.
pub(super) fn is_stacked_pair(prev_seg: &SegmentData, next_seg: &SegmentData, next_word: &str) -> bool {
    if !(prev_seg.text.ends_with(char::is_alphanumeric) && next_word.starts_with(char::is_alphanumeric)) {
        return false;
    }
    let (prev_start, prev_end) = prev_seg.upright_advance_extent();
    let (next_start, next_end) = next_seg.upright_advance_extent();
    let overlap = prev_end.min(next_end) - prev_start.max(next_start);
    let narrower = (prev_end - prev_start).min(next_end - next_start);
    let height = next_seg.height.max(prev_seg.height).max(next_seg.font_size * 0.5);
    overlap > 0.0
        && overlap >= narrower * 0.5
        && (prev_seg.upright_baseline() - next_seg.upright_baseline()).abs() >= height * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_cjk_char_basic() {
        assert!(is_cjk_char('\u{4E00}'));
        assert!(is_cjk_char('\u{3042}'));
        assert!(is_cjk_char('\u{30A2}'));
        assert!(!is_cjk_char('A'));
        assert!(!is_cjk_char(' '));
    }

    #[test]
    fn test_needs_space_between() {
        assert!(needs_space_between("hello", "world"));
        assert!(!needs_space_between("\u{4E00}", "\u{4E01}"));
        assert!(needs_space_between("hello", "\u{4E00}"));
        assert!(needs_space_between("\u{4E00}", "hello"));
    }

    /// Each pair has a Han or Hangul character at the end the rule reads, so moving the end of the
    /// Hangul range, reading the wrong end of a word, or spacing the Han extension planes changes
    /// one answer. U+D7AF is unassigned but a valid scalar that the range still includes.
    #[test]
    fn test_needs_space_between_pins_every_hangul_clause() {
        let cases: [(&str, &str, bool); 12] = [
            ("\u{4E00}", "\u{AC00}", true),
            ("\u{4E00}", "\u{D7A3}", true),
            ("\u{4E00}", "\u{D7AF}", true),
            ("\u{4E00}\u{AC00}", "\u{4E01}", true),
            ("\u{AC00}\u{4E00}", "\u{4E01}", false),
            ("\u{4E00}", "\u{4E01}\u{AC00}", false),
            ("\u{4E00}", "\u{AC00}\u{4E01}", true),
            ("\u{20000}", "\u{4E00}", false),
            ("\u{4E00}", "\u{20000}", false),
            ("\u{20000}", "\u{2A700}", false),
            ("\u{3042}", "\u{AC00}", true),
            ("\u{30A2}", "\u{4E00}", false),
        ];
        for (prev, next, spaced) in cases {
            assert_eq!(needs_space_between(prev, next), spaced, "{prev:?} then {next:?}");
        }
        let reversed: [(&str, &str, bool); 3] = [
            ("\u{AC00}", "\u{4E00}", true),
            ("\u{D7A3}", "\u{4E00}", true),
            ("\u{D7AF}", "\u{4E00}", true),
        ];
        for (prev, next, spaced) in reversed {
            assert_eq!(needs_space_between(prev, next), spaced, "{prev:?} then {next:?}");
        }
    }

    fn segment(text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32) -> SegmentData {
        SegmentData {
            vertical_writing: false,
            text: text.to_string(),
            x,
            y: baseline_y,
            width,
            height: font_size,
            font_size,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            baseline_y,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            text_style: None,
            inferred_space_offsets: Vec::new(),
        }
    }

    #[test]
    fn test_line_break_keeps_a_spacing_accent_on_its_base() {
        let accent = segment("ˆ", 57.69, 4.98, 9.96, 343.23);
        let base = segment("β", 56.25, 5.63, 9.96, 340.59);
        assert!(
            !segments_need_space_at_line_break(&accent, "ˆ", &base, "β"),
            "an accent on its base must not get a word space at the line-break test"
        );
    }

    #[test]
    fn test_line_break_keeps_a_word_whole_across_a_skewed_row() {
        let prev = segment("orc", 100.0, 14.0, 8.0, 700.0);
        let next = segment("hard", 114.0, 17.0, 8.0, 701.0);
        assert!(!segments_need_space_at_line_break(&prev, "orc", &next, "hard"));
    }

    #[test]
    fn test_line_break_keeps_two_numbers_apart_across_a_skewed_row() {
        let prev = segment("2.872", 72.0, 25.02, 10.0, 700.0);
        for x in [98.22, 96.0] {
            let next = segment("2.860", x, 25.02, 10.0, 701.0);
            assert!(segments_need_space_at_line_break(&prev, "2.872", &next, "2.860"));
        }
    }

    #[test]
    fn test_line_break_keeps_a_subscript_on_its_base() {
        let base = segment("x", 56.25, 5.63, 9.96, 340.59);
        let script = segment("i", 61.89, 3.97, 6.97, 339.15);
        assert!(
            !segments_need_space_at_line_break(&base, "x", &script, "i"),
            "a subscript must stay attached across the line-break spacing test"
        );
    }

    #[test]
    fn script_pair_geometry_measures_the_font_not_the_stretched_box() {
        let mut tall = segment("x", 100.0, 10.0, 10.0, 700.0);
        tall.height = 100.0;
        let script = segment("i", 104.0, 3.0, 5.0, 704.0);
        assert!(
            !is_script_pair_geometry(&tall, &script),
            "a 0.4 em baseline offset is not a script even beside a tall box"
        );
    }

    #[test]

    fn test_full_word_over_a_larger_label_gets_a_space() {
        let label = segment("6502", 101.88, 19.17, 9.59, 545.87);
        let word = segment("SALLY", 113.38, 8.14, 2.53, 543.32);
        assert!(same_line_segments_need_space(&label, "6502", &word, "SALLY"));
    }

    /// The numerator and denominator of the `4 1/2` rates on gutenberg-36670 p. 169 are stacked.
    /// Runs that overlap on baselines under half a height apart, or that overlap by less than half
    /// the narrower advance, are not.
    #[test]
    fn test_stacked_words_get_a_space_on_one_line() {
        let numerator = segment("1", 30.36, 4.23, 7.97, 177.14);
        let denominator = segment("2", 30.36, 4.23, 7.97, 167.3);
        assert!(same_line_segments_need_space(&numerator, "1", &denominator, "2"));

        let near_baseline = segment("2", 30.36, 4.23, 7.97, 174.0);
        assert!(!same_line_segments_need_space(&numerator, "1", &near_baseline, "2"));

        let barely_over = segment("2", 33.0, 4.23, 7.97, 167.3);
        assert!(!same_line_segments_need_space(&numerator, "1", &barely_over, "2"));
    }

    #[test]
    fn test_rotated_label_with_a_small_positive_gap_gets_a_space() {
        let mut first = segment("VBCOMP", 220.51, 22.73, 5.25, 643.12);
        first.rotation_degrees = 90.0;
        let mut second = segment("GPIN4", 220.51, 15.73, 5.25, 666.13);
        second.rotation_degrees = 90.0;
        assert!(same_line_segments_need_space(&first, "VBCOMP", &second, "GPIN4"));
    }

    #[test]
    fn test_turned_digits_placed_one_at_a_time_stay_one_number() {
        let digits = [("2", 322.079), ("0", 325.919), ("2", 329.999), ("4", 333.959)].map(|(digit, y)| SegmentData {
            rotation_degrees: 90.0,
            ..segment(digit, 424.92, 3.686, 7.372, y)
        });
        let space = |p: &[SegmentData]| same_line_segments_need_space(&p[0], &p[0].text, &p[1], &p[1].text);
        assert_eq!(digits.windows(2).filter(|pair| space(pair)).count(), 0);
    }

    #[test]
    fn test_vertical_writing_runs_keep_a_word_boundary() {
        let mut first = segment("℃栲。z", 72.0, 34.68, 8.85, 305.25);
        first.vertical_writing = true;
        first.rotation_degrees = 90.0;
        let mut second = segment("乏一什j", 72.0, 25.68, 8.85, 332.25);
        second.vertical_writing = true;
        second.rotation_degrees = 90.0;
        assert!(segments_need_space(&first, "z", &second, "乏一什j"));
    }

    #[test]
    fn test_touching_mixed_writing_frames_keep_a_word_boundary() {
        let horizontal = segment("OS", 100.0, 12.0, 10.0, 700.0);
        let mut vertical = segment("layer", 112.0, 20.0, 10.0, 700.0);
        vertical.vertical_writing = true;
        assert!(same_line_segments_need_space(&horizontal, "OS", &vertical, "layer"));
    }

    #[test]

    fn test_segments_need_space_kerning_split_stays_joined() {
        let prev = segment("eli", 100.0, 15.0, 10.0, 700.0);
        let next = segment("t", 115.0, 5.0, 10.0, 700.0);
        assert!(!segments_need_space(&prev, "eli", &next, "t"));
    }

    #[test]
    fn same_line_segments_are_adjacent_only_inside_the_word_gap_threshold() {
        let prev = segment("Alt-", 100.0, 30.0, 10.0, 700.0);
        let abutting = segment("return", 130.0, 30.0, 10.0, 700.0);
        let within_threshold = segment("return", 131.4, 30.0, 10.0, 700.0);
        let gapped = segment("return", 131.6, 30.0, 10.0, 700.0);
        let spaced = segment(" return", 130.0, 36.0, 10.0, 700.0);

        assert!(same_line_segments_are_adjacent(&prev, &abutting));
        assert!(same_line_segments_are_adjacent(&prev, &within_threshold));
        assert!(!same_line_segments_are_adjacent(&prev, &gapped));
        assert!(!same_line_segments_are_adjacent(&prev, &spaced));
    }

    #[test]
    fn test_segments_need_space_explicit_whitespace_overrides_negative_overlap() {
        let prev = segment("infos. ", 100.0, 35.0, 10.0, 700.0);
        let next = segment("MongoKit", 133.5, 40.0, 10.0, 700.0);
        assert!(segments_need_space(&prev, "infos.", &next, "MongoKit"));
    }

    #[test]
    fn test_segments_need_space_negative_overlap_without_whitespace_stays_joined() {
        let prev = segment("Mongo", 100.0, 30.0, 10.0, 700.0);
        let next = segment("Kit", 129.0, 15.0, 10.0, 700.0);
        assert!(!segments_need_space(&prev, "Mongo", &next, "Kit"));
    }

    #[test]
    fn two_numbers_that_cover_each_other_are_two_words() {
        // The boxes of the NASA page of #6187: two cells of one column on one baseline, 1 pt apart.
        let upper = segment("64. 848", 330.0, 14.0, 4.0, 59.0);
        let lower = segment("576", 339.0, 6.0, 4.0, 59.0);
        assert!(segments_need_space(&upper, "848", &lower, "576"));
    }

    #[test]
    fn right_to_left_pieces_that_only_touch_stay_joined() {
        // Right-to-left text moves left, so the second piece ends where the first one starts.
        let first = segment("\u{5d0}\u{5d1}12", 100.0, 20.0, 10.0, 700.0);
        let second = segment("34\u{5d2}\u{5d3}", 80.0, 20.0, 10.0, 700.0);
        assert!(!segments_need_space(&first, &first.text, &second, &second.text));
    }

    #[test]
    fn the_parts_of_one_number_stay_joined() {
        // A script or a split number overlaps its neighbour by less than half of the narrower run.
        for (first, rest, x) in [("10", "24", 109.0), ("1024", "5", 119.0), ("3.", "562", 107.0)] {
            let start = segment(first, 100.0, 5.0 * first.len() as f32, 10.0, 700.0);
            let end = segment(rest, x, 5.0 * rest.len() as f32, 10.0, 700.0);
            assert!(!segments_need_space(&start, first, &end, rest), "{first} {rest}");
        }
    }

    #[test]
    fn test_segments_need_space_distinct_words_insert_space() {
        let prev = segment("office", 100.0, 30.0, 10.0, 700.0);
        let next = segment("is", 140.0, 8.0, 10.0, 700.0);
        assert!(segments_need_space(&prev, "office", &next, "is"));
    }

    #[test]
    fn test_segments_need_space_two_point_word_gap_inserts_space() {
        let prev = segment("MongoKit", 100.0, 40.0, 10.0, 700.0);
        let next = segment("is", 142.0, 8.0, 10.0, 700.0);
        assert!(segments_need_space(&prev, "MongoKit", &next, "is"));
    }

    #[test]
    fn test_segments_need_space_style_change_inserts_space() {
        let prev = segment("plain", 10.0, 20.0, 20.0, 100.0);
        let next = {
            let mut s = segment("bold", 31.0, 20.0, 20.0, 100.0);
            s.is_bold = true;
            s
        };
        assert!(segments_need_space(&prev, "plain", &next, "bold"));
    }

    #[test]
    fn test_segments_need_space_tower_kerning_split_joins() {
        let prev = segment("T", 100.0, 7.0, 10.0, 700.0);
        let next = segment("ower", 106.0, 22.0, 10.0, 700.0);
        assert!(!segments_need_space(&prev, "T", &next, "ower"));
    }

    #[test]
    fn test_segments_need_space_positive_kerning_gap_stays_joined() {
        let prev = segment("T", 100.0, 7.0, 10.0, 700.0);
        let below_threshold = segment("ower", 108.0, 22.0, 10.0, 700.0);
        let at_threshold = segment("ower", 108.5, 22.0, 10.0, 700.0);
        let above_threshold = segment("ower", 108.6, 22.0, 10.0, 700.0);

        assert!(!segments_need_space(&prev, "T", &below_threshold, "ower"));
        assert!(!segments_need_space(&prev, "T", &at_threshold, "ower"));
        assert!(segments_need_space(&prev, "T", &above_threshold, "ower"));
    }

    #[test]
    fn issue_1560_reordered_numeric_fragments_cannot_fuse() {
        let prev = segment("700004", 68.279, 35.0, 8.6, 623.481);
        let next = segment("2", 50.0, 5.0, 8.6, 622.401);
        let same_baseline_next = segment("2", 50.0, 5.0, 8.6, 623.481);

        assert!(segments_need_space(&prev, "700004", &next, "2"));
        assert!(segments_need_space(&prev, "700004", &same_baseline_next, "2"));
    }

    #[test]
    fn issue_1560_rtl_backtracking_keeps_existing_join_behavior() {
        let prev = segment("אבג", 68.279, 35.0, 8.6, 623.481);
        let next = segment("ד", 50.0, 5.0, 8.6, 622.401);

        assert!(!segments_need_space(&prev, "אבג", &next, "ד"));
    }

    #[test]
    fn test_segments_need_space_different_line_always_spaces() {
        let prev = segment("end", 500.0, 20.0, 10.0, 700.0);
        let next = segment("start", 40.0, 30.0, 10.0, 685.0);
        assert!(segments_need_space(&prev, "end", &next, "start"));
    }

    #[test]
    fn test_segments_need_space_cjk_adjacent_never_spaces() {
        let prev = segment("\u{4E00} ", 100.0, 12.0, 12.0, 700.0);
        let next = segment("\u{4E01}", 112.0, 12.0, 12.0, 700.0);
        assert!(!segments_need_space(&prev, "\u{4E00}", &next, "\u{4E01}"));
    }

    /// A line break with no space drawn at it reads as a space next to Hangul, as next to Latin:
    /// between two words (`시원했다` / `아이들은`), inside one (`집고양` / `이와`), which the page
    /// does not tell apart, across a style change, and between Hangul and Latin or Hanja.
    #[test]
    fn should_read_a_line_break_next_to_hangul_as_a_space() {
        let below = |text: &str, x: f32| segment(text, x, 48.0, 12.0, 683.0);
        for (prev_word, next_word) in [
            ("시원했다", "아이들은"),
            ("집고양", "이와"),
            ("시원했다", "Seoul"),
            ("Seoul", "아이들은"),
            ("大韓民國", "헌법"),
            ("헌법", "大韓民國"),
        ] {
            let line_end = segment(prev_word, 400.0, 48.0, 12.0, 700.0);
            assert!(
                segments_need_space(&line_end, prev_word, &below(next_word, 72.0), next_word),
                "{prev_word} / {next_word}"
            );
            // A continuation indented past the start of the line above, where the geometry
            // alone would join the two.
            let short_line = segment(prev_word, 72.0, 48.0, 12.0, 700.0);
            assert!(
                segments_need_space(&short_line, prev_word, &below(next_word, 96.0), next_word),
                "{prev_word} / {next_word}, indented"
            );
        }

        let mut bold = segment("시원했다", 400.0, 48.0, 12.0, 700.0);
        bold.is_bold = true;
        assert!(segments_need_space(
            &bold,
            "시원했다",
            &below("아이들은", 72.0),
            "아이들은"
        ));
    }

    /// Chinese and Japanese are written without word spaces, so their text joins across a line
    /// break with no space drawn at it.
    #[test]
    fn should_join_chinese_and_japanese_across_a_line_break() {
        for (prev_word, next_word) in [
            ("散步", "天气"),
            ("公園", "を散歩"),
            ("遊び", "大人"),
            ("天気が", "よくて"),
        ] {
            let line_end = segment(prev_word, 400.0, 48.0, 12.0, 700.0);
            let line_start = segment(next_word, 72.0, 48.0, 12.0, 683.0);
            assert!(
                !segments_need_space(&line_end, prev_word, &line_start, next_word),
                "{prev_word} / {next_word}"
            );
        }
    }

    #[test]
    fn overlapping_ocr_line_boxes_still_need_a_space_at_a_line_break() {
        let prev = segment("DER KOMMISSION", 623.0, 1233.0, 100.0, 100.0);
        let next = segment("from 21 June 2024", 1053.0, 372.0, 41.0, 56.0);
        assert!(
            !segments_need_space(&prev, "DER KOMMISSION", &next, "vom"),
            "overlapping OCR line boxes read as one same-line span without the line-break rule"
        );
        assert!(segments_need_space_at_line_break(&prev, "DER KOMMISSION", &next, "vom"));
    }

    #[test]
    fn test_needs_space_between_keeps_hangul_word_spaces() {
        assert!(needs_space_between("\u{C624}\u{B298}", "\u{C544}\u{CE68}"));
        assert!(needs_space_between("\u{C624}", "\u{4E00}"));
        assert!(needs_space_between("\u{4E00}", "\u{C624}"));
        assert!(needs_space_between("\u{AC00}", "\u{D7A3}"));
        assert!(!needs_space_between("\u{3042}", "\u{4E00}"));
    }

    #[test]
    fn test_segments_need_space_hangul_words_keep_drawn_space() {
        let prev = segment("\u{C624}\u{B298} ", 100.0, 24.0, 12.0, 700.0);
        let next = segment("\u{C544}\u{CE68}", 124.0, 24.0, 12.0, 700.0);
        assert!(segments_need_space(
            &prev,
            "\u{C624}\u{B298}",
            &next,
            "\u{C544}\u{CE68}"
        ));
    }

    #[test]
    fn test_segments_need_space_uses_rotated_advance_axis() {
        let mut prev = segment("Engine", 100.0, 20.0, 10.0, 100.0);
        prev.rotation_degrees = 90.0;
        let mut next = segment("oil", 100.0, 10.0, 10.0, 125.0);
        next.rotation_degrees = 90.0;

        assert!(segments_need_space(&prev, "Engine", &next, "oil"));
    }

    #[test]
    fn test_segments_need_space_separates_different_rotation_frames() {
        let prev = segment("body", 100.0, 20.0, 10.0, 100.0);
        let mut next = segment("footer", 120.0, 20.0, 10.0, 100.0);
        next.rotation_degrees = 90.0;

        assert!(segments_need_space(&prev, "body", &next, "footer"));
    }

    #[test]
    fn issue_1566_touching_spans_with_differing_style_stay_joined() {
        let mut prev = segment("2 per ketel, pri", 287.864, 46.631, 8.999996, 331.641);
        let mut next = segment("js per meter", 334.564, 41.161, 8.999996, 331.641);
        prev.is_bold = false;
        next.is_bold = true;

        assert!(!segments_need_space(&prev, "pri", &next, "js"));
    }

    /// `E(CA)T` and `CA-satellite` with `CA` in CMTT10 between CMR10 runs: the monospace switch
    /// sits on a punctuation boundary that touches, so no space may open there.
    #[test]
    fn should_join_touching_punctuation_across_a_monospace_switch() {
        let mut code = segment(" CA", 489.3, 13.3, 9.96264, 700.0);
        code.is_monospace = true;
        let compound = segment("-satellite", 502.7, 39.0, 9.96264, 700.0);
        assert!(!segments_need_space(&code, "CA", &compound, "-satellite"));

        // Measured on the page: `(` overhangs `C` by 0.11 pt and `A` overhangs `)` by 0.55 pt.
        let open = segment("E(", 333.72, 10.19, 9.96264, 238.32);
        let mut inner = segment("CA", 343.8, 10.51, 9.96264, 238.32);
        inner.is_monospace = true;
        let close = segment(")T", 353.76, 9.19, 9.96264, 238.32);
        assert!(!segments_need_space(&open, "E(", &inner, "CA"));
        assert!(!segments_need_space(&inner, "CA", &close, ")T"));
    }

    #[test]
    fn should_keep_the_space_where_joining_would_leave_emphasis_non_flanking() {
        let roman = segment("x", 100.0, 5.0, 10.0, 700.0);
        let mut italic_open = segment("(a)", 105.0, 12.0, 10.0, 700.0);
        italic_open.is_italic = true;
        assert!(segments_need_space(&roman, "x", &italic_open, "(a)"));

        let mut bold_note = segment("Note.", 100.0, 25.0, 10.0, 700.0);
        bold_note.is_bold = true;
        let body = segment("Text", 125.0, 20.0, 10.0, 700.0);
        assert!(segments_need_space(&bold_note, "Note.", &body, "Text"));

        let mut italic_word = segment("word", 100.0, 20.0, 10.0, 700.0);
        italic_word.is_italic = true;
        let comma = segment(",", 120.0, 3.0, 10.0, 700.0);
        assert!(
            !segments_need_space(&italic_word, "word", &comma, ","),
            "`*word*,` is flanking and joins"
        );
    }

    #[test]
    fn should_keep_the_style_change_space_at_a_punctuation_boundary_that_does_not_touch() {
        let mut code = segment("CA", 100.0, 10.0, 10.0, 700.0);
        code.is_monospace = true;
        let gapped = segment("-satellite", 110.5, 39.0, 10.0, 700.0);
        let spaced = segment(" -satellite", 110.0, 41.0, 10.0, 700.0);
        let raised = segment("-satellite", 110.0, 39.0, 10.0, 703.0);
        let smaller = segment("-satellite", 110.0, 39.0, 7.0, 700.0);
        let overlapping = segment("-satellite", 108.5, 39.0, 10.0, 700.0);

        assert!(segments_need_space(&code, "CA", &overlapping, "-satellite"));
        assert!(segments_need_space(&code, "CA", &gapped, "-satellite"));
        assert!(segments_need_space(&code, "CA", &spaced, "-satellite"));
        assert!(segments_need_space(&code, "CA", &raised, "-satellite"));
        assert!(segments_need_space(&code, "CA", &smaller, "-satellite"));
        assert!(
            !segments_are_touching(
                &segment("59", 100.0, 10.0, 10.0, 700.0),
                "59",
                &segment(".804", 110.0, 20.0, 10.0, 700.0),
                ".804"
            ),
            "table word merging keeps requiring a word character on both sides (GH#2122)"
        );
    }

    /// Xerox AltaLink user guide: `To` is kerned by 0.104 em on page 239, `Fa` by 0.064 em on page 314.
    #[test]
    fn should_read_a_kerned_pair_as_touching() {
        for (first, next, overlap) in [("T", "o", 1.04), ("F", "ax", 0.64), ("Inf", "ormation", 0.3)] {
            let prev_seg = segment(first, 100.0, 20.0, 10.0, 700.0);
            let next_seg = segment(next, 120.0 - overlap, 20.0, 10.0, 700.0);
            assert!(
                segments_are_touching(&prev_seg, first, &next_seg, next),
                "{first}|{next}"
            );
        }
    }

    #[test]
    fn should_keep_an_overlap_that_no_kerned_pair_explains_apart() {
        let touching = |first: &str, next: &str, overlap: f32, font_size: f32, baseline: f32| {
            let prev_seg = segment(first, 100.0, 20.0, 10.0, 700.0);
            let next_seg = segment(next, 120.0 - overlap, 20.0, font_size, baseline);
            segments_are_touching(&prev_seg, first.trim_end(), &next_seg, next)
        };
        assert!(!touching("T", "o", 2.0, 10.0, 700.0), "deeper than kerning");
        assert!(!touching("T", "o", -1.0, 10.0, 700.0), "a gap");
        assert!(!touching("T ", "o", 1.04, 10.0, 700.0), "a drawn space");
        assert!(!touching("plan", "area", 1.04, 10.0, 700.0), "no kerning letter");
        assert!(!touching("of", "the", 0.5, 10.0, 700.0), "two whole words");
        assert!(!touching("PDF", "File", 1.04, 10.0, 700.0), "an upper-case letter next");
        assert!(!touching("T", "o", 1.04, 7.0, 700.0), "another size");
        assert!(!touching("T", "o", 1.04, 10.0, 703.0), "another baseline");

        let upright = segment("brief", 100.0, 20.0, 10.0, 700.0);
        let mut other = segment("report", 119.0, 20.0, 10.0, 700.0);
        assert!(segments_are_touching(&upright, "brief", &other, "report"), "one style");
        other.is_italic = true;
        assert!(
            !segments_are_touching(&upright, "brief", &other, "report"),
            "another style"
        );
    }

    #[test]
    fn issue_1566_guard_never_swallows_an_explicitly_drawn_space() {
        // The space glyph's advance is inside `prev`'s width, so the segments measure as
        // touching -- but the producer drew that space and it must survive.
        let prev = segment("alpha ", 10.0, 30.0, 9.0, 100.0);
        let mut next = segment("beta", 40.0, 20.0, 9.0, 100.0);
        next.is_bold = true;

        assert!(!segments_are_touching(&prev, "alpha", &next, "beta"));
        assert!(segments_need_space(&prev, "alpha", &next, "beta"));
    }

    #[test]
    fn issue_1566_guard_stays_below_the_suites_word_boundary_gap_at_every_font_size() {
        // `test_segments_need_space_style_change_inserts_space` treats 0.05 em as a genuine
        // word boundary. A guard sitting at that bound would flip on f32 rounding of
        // `font_size * ratio`; assert the margin holds at a small font size too.
        for &font_size in &[9.0_f32, 20.0] {
            let gap = font_size * 0.05;
            let prev = segment("plain", 10.0, 20.0, font_size, 100.0);
            let mut next = segment("bold", 10.0 + 20.0 + gap, 20.0, font_size, 100.0);
            next.is_bold = true;

            assert!(
                !segments_are_touching(&prev, "plain", &next, "bold"),
                "a 0.05 em gap must not read as touching at font_size {font_size}"
            );
            assert!(segments_need_space(&prev, "plain", &next, "bold"));
        }
    }
}
