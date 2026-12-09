//! Hard damage in a page's text: glyphs plain text cannot have meant.

use super::text_signals::{FontClass, is_private_use_mark};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct TextDamage {
    pub junk_glyphs: usize,
    pub stacked_brackets: usize,
    pub detached_accents: usize,
    pub empty_brackets: usize,
}

/// Whitespace, and the information separators U+001C to U+001F, which some
/// producers emit between words.
pub(super) fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1C}'..='\u{1F}').contains(&c)
}

/// The glyphs a MathPi font with no usable encoding maps `= ( ) +` and friends to.
pub(super) fn is_mathpi_glyph(c: char) -> bool {
    matches!(c, '\u{BC}' | '\u{F0}' | '\u{DE}' | '\u{FE}' | '\u{A2}' | '\u{BF}')
}

/// Text no font meant: U+FFFD, private-use glyphs other than bullets and
/// dingbats, controls other than spaces, and the MathPi stand-ins when set in
/// a maths or Symbol font or in a span of their own. Inside a span of a text
/// font the stand-ins are Spanish, Icelandic or price text.
fn is_junk(c: char, font: FontClass) -> bool {
    let u = c as u32;
    c == '\u{FFFD}'
        || ((0xE000..=0xF8FF).contains(&u) && !is_private_use_mark(c, font))
        || u >= 0xF0000
        || (is_mathpi_glyph(c) && (font.math || font.symbol || font.mathpi_span))
        || (c.is_control() && !is_space(c))
}

/// How far apart, in characters, an eth (U+00F0) and the thorn (U+00DE) closing it may be.
const MATHPI_PAIR_SPAN: usize = 16;

/// The MathPi stand-ins read by their shape, in any font, since a MathPi font
/// often has a name that says nothing. Eth and capital thorn stand for `(` and
/// `)`, so an eth with a thorn shortly after it on its line, closing a term, is
/// a bracketed term, and on such a line U+00BC and U+00FE are `=` and `+`.
/// Icelandic sets a capital thorn only at the start of a word, and a small
/// thorn never as a word of its own, so a thorn after a space closes a term
/// only when an operator stands between it and the eth.
fn mathpi_in_context(text: &[(char, FontClass)]) -> Vec<bool> {
    let operator = |k: usize| match text[k].0 {
        '+' | '=' | '<' | '>' => true,
        '\u{BC}' | '\u{FE}' => is_space(text[k - 1].0) && text.get(k + 1).is_some_and(|&(c, _)| is_space(c)),
        _ => false,
    };
    let closing_thorn = |i: usize, j: usize| {
        let before = text[j - 1].0;
        text[j].0 == '\u{DE}'
            && (before.is_alphanumeric() || is_mathpi_glyph(before) || (is_space(before) && (i + 1..j).any(operator)))
    };
    let mut marked = vec![false; text.len()];
    let mut start = 0;
    while start < text.len() {
        let end = (start..text.len()).find(|&k| text[k].0 == '\n').unwrap_or(text.len());
        let mut paired = false;
        for i in start..end {
            if text[i].0 != '\u{F0}' {
                continue;
            }
            if let Some(j) = (i + 1..end.min(i + 1 + MATHPI_PAIR_SPAN)).find(|&j| closing_thorn(i, j)) {
                marked[i] = true;
                marked[j] = true;
                paired = true;
            }
        }
        if paired {
            for (mark, &(c, _)) in marked[start..end].iter_mut().zip(&text[start..end]) {
                *mark |= matches!(c, '\u{BC}' | '\u{FE}');
            }
        }
        start = end + 1;
    }
    marked
}

/// Bracket extension pieces: a matrix or cases block split one row per line.
fn is_stack_piece(c: char) -> bool {
    ('\u{239B}'..='\u{23AD}').contains(&c)
}

fn is_spacing_accent(c: char) -> bool {
    ('\u{02C6}'..='\u{02DD}').contains(&c) || matches!(c, '\u{A8}' | '\u{B4}')
}

/// Spacing accents with space, or the text's start or end, on both sides: a
/// dot or hat stripped off its variable.
fn count_detached_accents(chars: &[char]) -> usize {
    (0..chars.len())
        .filter(|&i| {
            is_spacing_accent(chars[i])
                && (i == 0 || is_space(chars[i - 1]))
                && chars.get(i + 1).is_none_or(|&next| is_space(next))
        })
        .count()
}

fn nearest_on_line(text: &[(char, FontClass)], mut range: impl Iterator<Item = usize>) -> Option<usize> {
    range
        .find(|&k| text[k].0 == '\n' || !is_space(text[k].0))
        .filter(|&k| text[k].0 != '\n')
}

/// Non-overlapping `( )`, `[ ]` and `{ }` holding only space, set in a maths
/// font or with a maths-font glyph next to them on their line (`f( )` with
/// `f` from a maths font): the maths inside was dropped. Any other empty pair
/// is a call `f()`, a checkbox `[ ]` or a form blank.
fn count_empty_brackets(text: &[(char, FontClass)]) -> usize {
    let maths = |k: Option<usize>| k.is_some_and(|k| text[k].1.math);
    let mut count = 0;
    let mut i = 0;
    while i < text.len() {
        let close = match text[i].0 {
            '(' => ')',
            '[' => ']',
            '{' => '}',
            _ => {
                i += 1;
                continue;
            }
        };
        let mut j = i + 1;
        while j < text.len() && is_space(text[j].0) {
            j += 1;
        }
        if text.get(j).map(|&(c, _)| c) != Some(close) {
            // Nothing between i and j is a bracket, so each character is scanned once. ~keep
            i = j;
            continue;
        }
        let before = nearest_on_line(text, (0..i).rev());
        let after = nearest_on_line(text, j + 1..text.len());
        if maths(Some(i)) || maths(Some(j)) || maths(before) || maths(after) {
            count += 1;
        }
        i = j + 1;
    }
    count
}

/// Hard-damage counts over `text`, each character with its span's font.
pub(super) fn text_damage(text: &[(char, FontClass)]) -> TextDamage {
    let chars: Vec<char> = text.iter().map(|&(c, _)| c).collect();
    TextDamage {
        junk_glyphs: text
            .iter()
            .zip(mathpi_in_context(text))
            .filter(|&(&(c, font), in_context)| in_context || is_junk(c, font))
            .count(),
        stacked_brackets: chars.iter().filter(|&&c| is_stack_piece(c)).count(),
        detached_accents: count_detached_accents(&chars),
        empty_brackets: count_empty_brackets(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_in(text: &str, font_name: &str) -> Vec<(char, FontClass)> {
        let font = FontClass::of(font_name);
        text.chars().map(|c| (c, font)).collect()
    }

    fn span(text: &str, font_name: &str) -> Vec<(char, FontClass)> {
        let font = FontClass::of_span(font_name, text);
        text.chars().map(|c| (c, font)).collect()
    }

    fn damage(text: &str) -> TextDamage {
        text_damage(&set_in(text, "Times-Roman"))
    }

    #[test]
    fn junk_counts_replacement_private_use_control_and_mathpi() {
        assert_eq!(damage("a\u{FFFD}b\u{E000}c\u{F8FF}").junk_glyphs, 3);
        let mathpi = set_in("F \u{BC} ma \u{F0}1\u{DE} \u{FE} \u{A2} \u{BF}", "ABCDEF+MathPi-One");
        assert_eq!(text_damage(&mathpi).junk_glyphs, 6);
        assert_eq!(damage("x\u{0B}y\u{0C}z\u{7F}\u{1}").junk_glyphs, 2);
        assert_eq!(damage("line\nnext\tcol\r\n").junk_glyphs, 0);
        assert_eq!(damage("\u{F900}\u{D7FF}").junk_glyphs, 0);
        assert_eq!(damage("\u{F0001} and \u{10FFFD}").junk_glyphs, 2);
        assert_eq!(damage("a\u{1C}b\u{1D}c\u{1E}d\u{1F}").junk_glyphs, 0);
    }

    #[test]
    fn junk_skips_bullets_dingbats_and_text_font_latin() {
        assert_eq!(damage("\u{F0B7} one \u{F0A7} two \u{F0D8} three").junk_glyphs, 0);
        assert_eq!(text_damage(&set_in("\u{F0B7} a \u{F0A7} b", "Symbol")).junk_glyphs, 0);
        assert_eq!(
            text_damage(&set_in("\u{F06C}\u{F06E}\u{F071}", "Wingdings")).junk_glyphs,
            0
        );
        // Spanish, Icelandic and price text in a text font.
        assert_eq!(
            damage("\u{BF}Qu\u{E9}? \u{DE}\u{F3}r, \u{F0}, \u{BD} \u{BC} \u{A2}").junk_glyphs,
            0
        );
    }

    #[test]
    fn junk_counts_symbol_maths_and_mathpi_by_context() {
        // Maths set in Symbol's private use: less-or-equal, greater-or-equal, a sum.
        assert_eq!(
            text_damage(&set_in("x \u{F0A3} y \u{F0B3} \u{F0E5}", "Symbol")).junk_glyphs,
            3
        );
        // MathPi under a name that says nothing: a bracketed term and the `=` on its line.
        let unnamed = text_damage(&set_in(
            "F \u{BC} ma \u{F0}1\u{DE}\nnext \u{BC} line",
            "ABCDEF+AdvP4C4E74",
        ));
        assert_eq!(unnamed.junk_glyphs, 3);
        // A closing thorn after a space, with an operator inside the brackets.
        let spaced = |text: &str| text_damage(&set_in(text, "ABCDEF+AdvP4C4E74")).junk_glyphs;
        assert_eq!(spaced("F \u{BC} ma \u{F0}x + y \u{FE} z \u{DE}"), 4);
        assert_eq!(spaced("\u{F0}x + y \u{DE}"), 2);
        assert_eq!(spaced("\u{F0}x \u{FE} y \u{DE}"), 3);
        // An eth with its thorn too far after it, or before it, is text.
        assert_eq!(damage("\u{F0} is not closed by this far away \u{DE}").junk_glyphs, 0);
        assert_eq!(damage("\u{DE}\u{F3}r og \u{F0}").junk_glyphs, 0);
        // Icelandic with a word-initial thorn shortly after an eth, and a thorn
        // after them on the line.
        assert_eq!(
            damage("\u{DE}a\u{F0} er gott. \u{DE}\u{FA} \u{FE}ekkir \u{FE}a\u{F0}").junk_glyphs,
            0
        );
        assert_eq!(damage("\u{DE}a\u{F0} \u{FE}arf. \u{DE}\u{FA}").junk_glyphs, 0);
    }

    #[test]
    fn mathpi_glyphs_count_in_a_span_of_their_own_in_any_font() {
        // A prime and a Delta, each a span of its own in a font no name gives away.
        let text = [
            span("x", "ABCDEF+Times-Italic"),
            span("\u{BF}", "ABCDEF+Optr2k"),
            set_in(" = ", "Times-Roman"),
            span("\u{A2} ", "ABCDEF+Optr2k"),
            span("t", "ABCDEF+Times-Italic"),
        ]
        .concat();
        assert_eq!(text_damage(&text).junk_glyphs, 2);
        // Inside a span of words or numbers they are text.
        let text = [
            span("\u{BF}Qu\u{E9}? ", "Times-Roman"),
            span("$5 \u{A2}", "Times-Roman"),
        ]
        .concat();
        assert_eq!(text_damage(&text).junk_glyphs, 0);
    }

    #[test]
    fn stacked_brackets_count_extension_pieces() {
        let matrix = "A =\n\u{239B} 1 0 \u{239E}\n\u{239C} 0 1 \u{239F}\n\u{239D} 1 1 \u{23A0}";
        assert_eq!(damage(matrix).stacked_brackets, 6);
        assert_eq!(
            damage("\u{23A1}x\u{23A4} \u{23A3}y\u{23A6} \u{23AD}").stacked_brackets,
            5
        );
        assert_eq!(damage("(a) [b] {c} \u{239A} \u{23AE}").stacked_brackets, 0);
    }

    #[test]
    fn detached_accents_need_whitespace_on_both_sides() {
        assert_eq!(damage("\u{2D9} x = v \u{2C6}").detached_accents, 2);
        assert_eq!(damage("a \u{A8} b \u{B4}\nc\n\u{2DC} d").detached_accents, 3);
        // Attached to a letter, or next to another accent, is not detached.
        assert_eq!(damage("x\u{2D9} \u{2C6}y \u{2D9}\u{2D9} \u{E9}").detached_accents, 0);
        assert_eq!(damage("\u{1C}\u{2D9}\u{1F}").detached_accents, 1);
        assert_eq!(damage("a\u{A0}\u{2DD}\u{3000}b").detached_accents, 1);
    }

    #[test]
    fn empty_brackets_count_non_overlapping_pairs() {
        let maths = |text| text_damage(&set_in(text, "CMMI10")).empty_brackets;
        assert_eq!(maths("f( ) and g[] and h{\n}"), 3);
        assert_eq!(maths("(()"), 1);
        assert_eq!(maths("(x) [ y ] { ) ( ]"), 0);
        assert_eq!(maths("()()"), 2);
        assert_eq!(maths("(  ( )"), 1);
    }

    #[test]
    fn empty_brackets_need_a_maths_font_beside_them() {
        // A call, a checkbox and a form blank in text fonts.
        assert_eq!(damage("call f() then [ ] Yes ( ) No").empty_brackets, 0);
        // A maths-font `f` before the pair, `+` after it, or the pair itself.
        let text = [
            set_in("f", "CMMI10"),
            set_in("( ) = 0\n( )", "Times-Roman"),
            set_in("+", "CMSY10"),
            set_in(" x\n", "Times-Roman"),
            set_in("[ ]", "CMEX10"),
        ]
        .concat();
        assert_eq!(text_damage(&text).empty_brackets, 3);
        // A maths glyph on the line above is not beside the pair.
        let above = [set_in("x", "CMMI10"), set_in("\n( )", "Times-Roman")].concat();
        assert_eq!(text_damage(&above).empty_brackets, 0);
    }
}
