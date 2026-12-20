//! Separator between two recognized words on one line.
//!
//! Chinese and Japanese are written without spaces between words, yet Tesseract's hOCR and TSV split
//! a CJK line into one word per character or short run. Joining those words with a space turns
//! `安徽省建设用地` into `安徽 省 建设 用 地`. Hangul is excluded: Korean separates words with spaces.

/// Gap, in multiples of the taller word's height, from which two adjacent CJK words keep a space.
/// Tesseract chi_sim words inside a run sit at most 0.65 of a glyph height apart on clean 300 dpi
/// pages; a column or field gap measures two heights or more. ~keep
const CJK_GAP_SPACE_RATIO: f64 = 1.0;

/// Whether `character` belongs to a script written without spaces between words: Han ideographs,
/// kana, Bopomofo, CJK punctuation and the full-width forms used beside them.
pub(crate) fn is_unspaced_script_char(character: char) -> bool {
    matches!(
        character as u32,
        0x2E80..=0x2FDF
            | 0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3100..=0x312F
            | 0x31A0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE1F
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
            | 0x20000..=0x323AF
    )
}

/// Whether two words read on one line, `previous` then `next`, are joined without a space.
///
/// `gap` is the horizontal distance from `previous`'s right edge to `next`'s left edge, and `height`
/// the taller of the two words, both in pixels; `None` when either word has no geometry. Two CJK
/// words join unless they sit a glyph height or more apart; a space next to Latin, digits or any
/// other script is kept.
pub(crate) fn joins_without_space(previous: &str, next: &str, gap: Option<(f64, f64)>) -> bool {
    previous
        .trim_end()
        .chars()
        .next_back()
        .is_some_and(is_unspaced_script_char)
        && next.trim_start().chars().next().is_some_and(is_unspaced_script_char)
        && gap.is_none_or(|(gap, height)| height <= 0.0 || gap < height * CJK_GAP_SPACE_RATIO)
}

// The pitch measure serves only Tesseract reads (`ocr`); a `pdf`-only build compiles it unused. ~keep

/// Words a read needs, of [`MIN_PITCH_GLYPHS`] glyphs or more, before its glyph pitch is measured.
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
const MIN_PITCH_WORDS: usize = 8;
/// Glyphs a word needs before its width per glyph counts towards the pitch.
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
const MIN_PITCH_GLYPHS: usize = 3;
/// Share of measured words whose width per glyph lies within [`PITCH_TOLERANCE`] of the median.
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
const MIN_UNIFORM_PITCH_SHARE: f64 = 0.8;
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
const PITCH_TOLERANCE: f64 = 0.2;
/// Word gaps wider than this many glyphs separate columns or fields, not words.
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
const MAX_WORD_GAP_GLYPHS: f64 = 3.0;
/// Lower quartile of the word gaps, in glyphs, from which a fixed-pitch read is letter-spaced.
///
/// The quartile leaves room for the few gaps a split inside a word adds. Tesseract reads of the
/// letter-spaced EvalMatch memo, receipt and lease at 300 dpi measure 1.48 to 1.57 glyphs. Reads
/// whose words merely have uniform widths measure less: a justified two-column page 1.1 to 1.2, a
/// faxed lab report 1.07, a freight bill 1.2. ~keep
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
const MIN_LETTER_SPACED_WORD_GAP_GLYPHS: f64 = 1.35;

/// Glyph pitch of a letter-spaced, fixed-pitch read, or `None` for any other read.
///
/// `lines` yields each text line's words in reading order as `(left, right, glyphs)`, in pixels.
/// The read qualifies when the widths per glyph of its words agree and the gaps between its words
/// are, all but a few, well over one glyph wide. Tesseract splits words of such text inside a word too, where the
/// letter spacing reads as a word gap; see [`joins_letter_spaced`].
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
pub(crate) fn letter_spaced_pitch<L>(lines: impl IntoIterator<Item = L>) -> Option<f64>
where
    L: IntoIterator<Item = (f64, f64, usize)>,
{
    let mut pitches = Vec::new();
    let mut gaps = Vec::new();
    for line in lines {
        let mut previous_right = None;
        for (left, right, glyphs) in line {
            if glyphs >= MIN_PITCH_GLYPHS && right > left {
                pitches.push((right - left) / glyphs as f64);
            }
            if let Some(previous_right) = previous_right {
                gaps.push(left - previous_right);
            }
            previous_right = Some(right);
        }
    }
    if pitches.len() < MIN_PITCH_WORDS {
        return None;
    }
    let pitch = quantile(&mut pitches, 2)?;
    let uniform = pitches
        .iter()
        .filter(|width| (*width - pitch).abs() <= pitch * PITCH_TOLERANCE)
        .count();
    if (uniform as f64) < pitches.len() as f64 * MIN_UNIFORM_PITCH_SHARE {
        return None;
    }
    gaps.retain(|gap| *gap <= pitch * MAX_WORD_GAP_GLYPHS);
    if gaps.len() < MIN_PITCH_WORDS {
        return None;
    }
    (quantile(&mut gaps, 4)? >= pitch * MIN_LETTER_SPACED_WORD_GAP_GLYPHS).then_some(pitch)
}

/// Whether two words of a letter-spaced, fixed-pitch read sit closer than a whole glyph apart, which
/// on such a read is the letter spacing inside one word: a space spans at least one glyph cell.
/// `pitch` is the read's [`letter_spaced_pitch`].
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
pub(crate) fn joins_letter_spaced(gap: Option<(f64, f64)>, pitch: Option<f64>) -> bool {
    matches!((gap, pitch), (Some((gap, _)), Some(pitch)) if (0.0..pitch).contains(&gap))
}

/// `pitch` for one line of a letter-spaced read, or `None` when the line's own words of
/// [`MIN_PITCH_GLYPHS`] glyphs or more are set at another pitch.
///
/// `line` yields the line's words as `(left, right, glyphs)`. A page set mostly letter-spaced can
/// hold a line of ordinary text (`Total due`), whose word gaps fall under the page's pitch; such a
/// line keeps its spaces. A line with no word long enough to measure takes the page's pitch only
/// when its two-glyph words, if any, are set at it too: a split inside a letter-spaced word leaves
/// pieces as wide per glyph as the page (`42`), where ordinary short words (`of it`) are narrower. ~keep
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
pub(crate) fn line_letter_spaced_pitch(
    line: impl IntoIterator<Item = (f64, f64, usize)>,
    pitch: Option<f64>,
) -> Option<f64> {
    let pitch = pitch?;
    let line: Vec<(f64, f64, usize)> = line.into_iter().collect();
    let line_short: Vec<(f64, f64, usize)> = line
        .iter()
        .copied()
        .filter(|(left, right, glyphs)| *glyphs == 2 && right > left)
        .collect();
    let mut widths: Vec<f64> = line
        .into_iter()
        .filter(|(left, right, glyphs)| *glyphs >= MIN_PITCH_GLYPHS && right > left)
        .map(|(left, right, glyphs)| (right - left) / glyphs as f64)
        .collect();
    let Some(line_pitch) = quantile(&mut widths, 2) else {
        let mut short: Vec<f64> = line_short
            .into_iter()
            .map(|(left, right, glyphs)| (right - left) / glyphs as f64)
            .collect();
        return match quantile(&mut short, 2) {
            Some(short_pitch) => ((short_pitch - pitch).abs() <= pitch * PITCH_TOLERANCE).then_some(pitch),
            None => Some(pitch),
        };
    };
    ((line_pitch - pitch).abs() <= pitch * PITCH_TOLERANCE).then_some(pitch)
}

/// The value a `1 / parts` share of `values` lies below: the median for 2, the lower quartile for 4.
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
fn quantile(values: &mut [f64], parts: usize) -> Option<f64> {
    values.sort_unstable_by(f64::total_cmp);
    values.get(values.len() / parts).copied()
}

/// Gap and taller height of two axis-aligned word boxes given as `(left, top, width, height)`.
pub(crate) fn box_gap(previous: (u32, u32, u32, u32), next: (u32, u32, u32, u32)) -> (f64, f64) {
    let previous_right = f64::from(previous.0) + f64::from(previous.2);
    (f64::from(next.0) - previous_right, f64::from(previous.3.max(next.3)))
}

/// [`joins_without_space`] for two Tesseract words on one line, measured from their boxes.
pub(crate) fn hocr_words_join_without_space(previous: &super::HocrWord, next: &super::HocrWord) -> bool {
    let gap = box_gap(
        (previous.left, previous.top, previous.width, previous.height),
        (next.left, next.top, next.width, next.height),
    );
    joins_without_space(&previous.text, &next.text, Some(gap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_cjk_words_join_without_a_space() {
        let cases = [
            ("安徽", "省", true),
            ("建设", "用", true),
            ("同时", "，", true),
            ("（", "公", true),
            ("停车", "区", true),
            ("ひら", "カタ", true),
            ("〈2020", "年", false),
            ("年", "2020", false),
            ("表", "7.5", false),
            ("Q_", "(peu/d", false),
            ("Hello", "World", false),
            ("한국어", "문장", false),
            ("中文", "Latin", false),
        ];
        for (previous, next, expected) in cases {
            assert_eq!(
                joins_without_space(previous, next, None),
                expected,
                "{previous:?} then {next:?}"
            );
        }
    }

    #[test]
    fn cjk_words_a_glyph_height_apart_keep_their_space() {
        assert!(joins_without_space("公", "路", Some((30.0, 46.0))));
        assert!(!joins_without_space("公路", "六", Some((46.0, 46.0))));
        assert!(!joins_without_space("基准值", "编制", Some((447.0, 41.0))));
        assert!(joins_without_space("车", "比例", Some((-17.0, 57.0))));
        assert!(joins_without_space("车", "道", Some((5.0, 0.0))));
    }

    /// Words of `glyphs` glyphs, `pitch` pixels per glyph, laid out with the given gaps after each.
    fn line(pitch: f64, words: &[(usize, f64)]) -> Vec<(f64, f64, usize)> {
        let mut left = 100.0;
        words
            .iter()
            .map(|&(glyphs, gap)| {
                let right = left + pitch * glyphs as f64;
                let word = (left, right, glyphs);
                left = right + gap;
                word
            })
            .collect()
    }

    #[test]
    fn letter_spaced_fixed_pitch_read_has_a_pitch() {
        let lines = [
            line(24.0, &[(7, 38.0), (2, 40.0), (5, 34.0), (9, 22.0), (4, 37.0), (3, 0.0)]),
            line(24.0, &[(8, 40.0), (5, 39.0), (6, 41.0), (3, 0.0)]),
        ];
        assert_eq!(letter_spaced_pitch(lines), Some(24.0));
    }

    #[test]
    fn proportional_read_has_no_pitch() {
        let lines = [
            line(12.0, &[(7, 6.0), (4, 5.0), (5, 7.0), (9, 6.0), (4, 6.0), (3, 0.0)]),
            line(12.0, &[(8, 6.0), (5, 5.0), (6, 8.0), (3, 0.0)]),
        ];
        assert_eq!(letter_spaced_pitch(lines), None);
    }

    #[test]
    fn justified_read_with_many_narrow_spaces_has_no_pitch() {
        let lines = [
            line(24.0, &[(7, 22.0), (4, 23.0), (5, 27.0), (9, 29.0), (4, 0.0)]),
            line(24.0, &[(8, 34.0), (5, 38.0), (6, 40.0), (3, 42.0), (5, 45.0), (4, 0.0)]),
        ];
        assert_eq!(letter_spaced_pitch(lines), None);
    }

    #[test]
    fn uneven_glyph_widths_have_no_pitch() {
        let mut lines = vec![
            line(24.0, &[(7, 38.0), (4, 40.0), (5, 34.0), (9, 40.0), (4, 37.0), (3, 0.0)]),
            line(10.0, &[(8, 40.0), (5, 39.0), (6, 41.0), (3, 0.0)]),
        ];
        assert_eq!(letter_spaced_pitch(lines.clone()), None);
        lines[1] = line(24.0, &[(8, 40.0), (5, 39.0), (6, 41.0), (3, 0.0)]);
        assert_eq!(letter_spaced_pitch(lines), Some(24.0));
    }

    #[test]
    fn few_words_have_no_pitch() {
        let lines = [line(24.0, &[(7, 38.0), (4, 40.0), (5, 34.0), (9, 0.0)])];
        assert_eq!(letter_spaced_pitch(lines), None);
    }

    #[test]
    fn column_gaps_do_not_make_a_read_letter_spaced() {
        let columns = line(12.0, &[(5, 6.0), (5, 300.0), (5, 6.0), (5, 300.0), (5, 0.0)]);
        assert_eq!(letter_spaced_pitch(vec![columns; 4]), None);
    }

    #[test]
    fn letter_spaced_words_closer_than_a_glyph_join() {
        assert!(joins_letter_spaced(Some((22.0, 30.0)), Some(24.0)));
        assert!(!joins_letter_spaced(Some((28.0, 30.0)), Some(24.0)));
        assert!(!joins_letter_spaced(Some((-40.0, 30.0)), Some(24.0)));
        assert!(!joins_letter_spaced(Some((22.0, 30.0)), None));
        assert!(!joins_letter_spaced(None, Some(24.0)));
    }

    /// A line keeps the page's pitch when its own long words are set at it, within a fifth, or when
    /// it has no word long enough to measure; a line of ordinary text keeps its spaces.
    #[test]
    fn a_line_takes_the_page_pitch_only_when_it_is_set_at_it() {
        let page = Some(24.0);
        let long = |pitch: f64| line(pitch, &[(5, 30.0), (6, 0.0)]);
        assert_eq!(line_letter_spaced_pitch(long(24.0), page), page);
        assert_eq!(line_letter_spaced_pitch(long(28.0), page), page);
        assert_eq!(line_letter_spaced_pitch(long(20.0), page), page);
        assert_eq!(line_letter_spaced_pitch(long(29.0), page), None);
        assert_eq!(line_letter_spaced_pitch(long(19.0), page), None);
        assert_eq!(line_letter_spaced_pitch(line(24.0, &[(2, 5.0), (2, 0.0)]), page), page);
        assert_eq!(line_letter_spaced_pitch(line(12.0, &[(2, 5.0), (2, 0.0)]), page), None);
        assert_eq!(line_letter_spaced_pitch(line(24.0, &[(1, 5.0), (1, 0.0)]), page), page);
        assert_eq!(line_letter_spaced_pitch(long(24.0), None), None);
    }

    #[test]
    fn box_gap_measures_from_the_right_edge_to_the_next_left_edge() {
        assert_eq!(box_gap((100, 10, 40, 30), (150, 12, 20, 45)), (10.0, 45.0));
        assert_eq!(box_gap((100, 10, 40, 30), (120, 12, 20, 25)), (-20.0, 30.0));
    }
}
