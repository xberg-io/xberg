//! Private-use glyphs a Word Symbol-font subset uses to draw a stretchy bracket.
//!
//! Word sets a bracket tall enough to span a fraction as a run of bracket pieces, and the
//! producer's `ToUnicode` map gives each piece a private-use code point instead of a character:
//! U+F8EB..U+F8FE on NIST SP 800-22 p. 74. The pieces carry no Unicode meaning of their own, so
//! they decode as tofu and break every math run they touch. Each piece maps to the Unicode
//! bracket piece it draws, which the text layer already reads as a large delimiter rather than a
//! script (`pdf::structure::pipeline::stray_scripts`).

/// The Unicode bracket piece `ch` draws, or `None` for a character outside the Symbol-font
/// bracket range.
pub(crate) fn symbol_bracket(ch: char) -> Option<char> {
    Some(match ch {
        '\u{F8EB}' => '\u{239B}',
        '\u{F8EC}' => '\u{239C}',
        '\u{F8ED}' => '\u{239D}',
        '\u{F8EE}' => '\u{23A1}',
        '\u{F8EF}' => '\u{23A2}',
        '\u{F8F0}' => '\u{23A3}',
        '\u{F8F1}' => '\u{23A7}',
        '\u{F8F2}' => '\u{23A8}',
        '\u{F8F3}' => '\u{23A9}',
        '\u{F8F4}' => '\u{23AA}',
        '\u{F8F6}' => '\u{239E}',
        '\u{F8F7}' => '\u{239F}',
        '\u{F8F8}' => '\u{23A0}',
        '\u{F8F9}' => '\u{23A4}',
        '\u{F8FA}' => '\u{23A5}',
        '\u{F8FB}' => '\u{23A6}',
        '\u{F8FC}' => '\u{23AB}',
        '\u{F8FD}' => '\u{23AC}',
        '\u{F8FE}' => '\u{23AD}',
        _ => return None,
    })
}

/// Whether `font_name` names a Symbol font. A subset name carries the base font after its tag
/// (`FDXEPR+Symbol`), and the Microsoft variants add a suffix (`SymbolMT`, `Symbol,Bold`). The
/// name must be one of them, not merely start with `Symbol`: `SymbolicMath` shares the private-use
/// range without being a Symbol font.
pub(crate) fn is_symbol_font(font_name: &str) -> bool {
    font_name.rsplit('+').next().is_some_and(|base| {
        ["symbol", "symbolmt", "symbol,bold"]
            .iter()
            .any(|variant| base.eq_ignore_ascii_case(variant))
    })
}

/// `text` with every Symbol-font bracket piece replaced by the piece it draws.
pub(crate) fn normalize_brackets(text: &str) -> String {
    if !text.chars().any(|ch| symbol_bracket(ch).is_some()) {
        return text.to_owned();
    }
    text.chars().map(|ch| symbol_bracket(ch).unwrap_or(ch)).collect()
}

#[cfg(test)]
mod tests {
    use super::{is_symbol_font, normalize_brackets, symbol_bracket};

    #[test]
    fn should_recognize_symbol_fonts_by_their_subset_base_name() {
        for font in [
            "Symbol",
            "FDXEPR+Symbol",
            "SymbolMT",
            "Symbol,Bold",
            "symbol",
            "symbol,bold",
        ] {
            assert!(is_symbol_font(font), "{font}");
        }
        for font in [
            "HIOWEK+TimesNewRomanPSMT",
            "Arial",
            "BVNBEP+ArialMT",
            "",
            "SymbolicMath",
            "SymbolSomething",
            "FDXEPR+SymbolicMath",
        ] {
            assert!(!is_symbol_font(font), "{font}");
        }
    }

    #[test]
    fn should_map_every_piece_of_a_stretchy_bracket_to_the_piece_it_draws() {
        assert_eq!(
            [
                '\u{F8EB}', '\u{F8EC}', '\u{F8ED}', '\u{F8EE}', '\u{F8EF}', '\u{F8F0}', '\u{F8F1}', '\u{F8F2}',
                '\u{F8F3}', '\u{F8F4}', '\u{F8F6}', '\u{F8F7}', '\u{F8F8}', '\u{F8F9}', '\u{F8FA}', '\u{F8FB}',
                '\u{F8FC}', '\u{F8FD}', '\u{F8FE}',
            ]
            .map(symbol_bracket),
            [
                Some('\u{239B}'),
                Some('\u{239C}'),
                Some('\u{239D}'),
                Some('\u{23A1}'),
                Some('\u{23A2}'),
                Some('\u{23A3}'),
                Some('\u{23A7}'),
                Some('\u{23A8}'),
                Some('\u{23A9}'),
                Some('\u{23AA}'),
                Some('\u{239E}'),
                Some('\u{239F}'),
                Some('\u{23A0}'),
                Some('\u{23A4}'),
                Some('\u{23A5}'),
                Some('\u{23A6}'),
                Some('\u{23AB}'),
                Some('\u{23AC}'),
                Some('\u{23AD}'),
            ]
        );
    }

    #[test]
    fn should_keep_the_pieces_of_a_brace_around_its_content() {
        assert_eq!(
            normalize_brackets("\u{F8F1}\u{F8F4}\u{F8F3} x \u{F8FC}\u{F8F4}\u{F8FE}"),
            "\u{23A7}\u{23AA}\u{23A9} x \u{23AB}\u{23AA}\u{23AD}"
        );
    }

    #[test]
    fn should_leave_other_private_use_and_ascii_text_alone() {
        assert_eq!(symbol_bracket('\u{F8E5}'), None);
        assert_eq!(symbol_bracket('('), None);
        assert_eq!(normalize_brackets("a \u{E000} b"), "a \u{E000} b");
    }
}
