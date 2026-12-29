//! Unicode characters for the symbol fonts of Word documents: Symbol, Wingdings, Wingdings 2,
//! Wingdings 3 and Webdings.
//!
//! These fonts have glyphs of their own at the codes 0x20 to 0xFF, so a code means something
//! only together with its font: 0x6D is `μ` in Symbol and `❍` in Wingdings. Word writes such
//! a code as it is or in the Private Use Area (`U+F06D`), both in a `w:sym` and in the text of
//! a run set in the font. ~keep

use std::borrow::Cow;

use quick_xml::XmlVersion;
use quick_xml::events::BytesStart;

/// A code chart: rows of 16 characters from code 0x20 on. A space other than the first is a
/// code without a glyph.
type Chart = [&'static str; 14];

/// The Symbol set of ISO 32000-1, Annex D.5.
const SYMBOL: Chart = [
    " !∀#∃%&∋()∗+,−./",
    "0123456789:;<=>?",
    "≅ΑΒΧΔΕΦΓΗΙϑΚΛΜΝΟ",
    "ΠΘΡΣΤΥςΩΞΨΖ[∴]⊥_",
    "‾αβχδεφγηιϕκλμνο",
    "πθρστυϖωξψζ{|}∼ ",
    "                ",
    "                ",
    "€ϒ′≤⁄∞ƒ♣♦♥♠↔←↑→↓",
    "°±″≥×∝∂•÷≠≡≈…⏐⎯↵",
    "ℵℑℜ℘⊗⊕∅∩∪⊃⊇⊄⊂⊆∈∉",
    "∠∇®©™∏√⋅¬∧∨⇔⇐⇑⇒⇓",
    "◊〈®©™∑⎛⎜⎝⎡⎢⎣⎧⎨⎩⎪",
    " 〉∫⌠⎮⌡⎞⎟⎠⎤⎥⎦⎫⎬⎭ ",
];

/// The charts of the other four fonts are the ones Unicode added the missing characters for
/// (ISO/IEC JTC1/SC2/WG2 N4384).
const WINGDINGS: Chart = [
    " 🖉✂✁👓🕭🕮🕯🕿✆🖂🖃📪📫📬📭",
    "🗀🗁🗎🗏🗐🗄⏳🖮🖰🖲🖳🖴🖫🖬✇✍",
    "🖎✌🖏👍👎☜☞☝🖗🖐☺😐☹💣🕱🏳",
    "🏱✈☼🌢❄🕆✞🕈✠✡☪☯🕉☸♈♉",
    "♊♋♌♍♎♏♐♑♒♓🙰🙵⚫🔾◼🞏",
    "🞐❑❒🞟⧫◆❖🞙⌧⮹⌘🏵🏶🙶🙷 ",
    "🄋➀➁➂➃➄➅➆➇➈➉🄌➊➋➌➍",
    "➎➏➐➑➒➓🙢🙠🙡🙣🙞🙜🙝🙟∙•",
    "⬝⭘🞆🞈🞊🞋🔿▪🞎🟁🟅★🟋🟏🟓🟑",
    "⯐⌖⯎⯏⯑✪✰🕐🕑🕒🕓🕔🕕🕖🕗🕘",
    "🕙🕚🕛⮰⮱⮲⮳⮴⮵⮶⮷🙪🙫🙕🙔🙗",
    "🙖🙐🙑🙒🙓⌫⌦⮘⮚⮙⮛⮈⮊⮉⮋🡨",
    "🡪🡩🡫🡬🡭🡯🡮🡸🡺🡹🡻🡼🡽🡿🡾⇦",
    "⇨⇧⇩⬄⇳⬁⬀⬃⬂🢬🢭🗶✓🗷🗹 ",
];

const WINGDINGS_2: Chart = [
    " 🖊🖋🖌🖍✄✀🕾🕽🗅🗆🗇🗈🗉🗊🗋",
    "🗌🗍📋🗑🗔🖵🖶🖷🖸🖭🖯🖱🖒🖓🖘🖙",
    "🖚🖛👈👉🖜🖝🖞🖟🖠🖡👆👇🖢🖣🖑🗴",
    "🗸🗵☑⮽☒⮾⮿🛇⦸🙱🙴🙲🙳‽🙹🙺",
    "🙻🙦🙤🙥🙧🙚🙘🙙🙛⓪①②③④⑤⑥",
    "⑦⑧⑨⑩⓿❶❷❸❹❺❻❼❽❾❿ ",
    "☉🌕☽☾⸿✝🕇🕜🕝🕞🕟🕠🕡🕢🕣🕤",
    "🕥🕦🕧🙨🙩⋅🞄⦁●○🞅🞇🞉⊙⦿🞌",
    "🞍◾■□🞑🞒🞓🞔▣🞕🞖🞗🞘⬩⬥◇",
    "🞚◈🞛🞜🞝🞞⬪⬧◊🞠◖◗⯊⯋⯀⯁",
    "⬟⯂⬣⬢⯃⯄🞡🞢🞣🞤🞥🞦🞧🞨🞩🞪",
    "🞫🞬🞭🞮🞯🞰🞱🞲🞳🞴🞵🞶🞷🞸🞹🞺",
    "🞻🞼🞽🞾🞿🟀🟂🟄🟆🟉🟊✶🟌🟎🟐🟒",
    "✹🟃🟇✯🟍🟔⯌⯍※⁂      ",
];

const WINGDINGS_3: Chart = [
    " ⭠⭢⭡⭣⭦⭧⭩⭨⭰⭲⭱⭳⭶⭸⭻",
    "⭽⭤⭥⭪⭬⭫⭭⭍⮠⮡⮢⮣⮤⮥⮦⮧",
    "⮐⮑⮒⮓⮀⮃⭾⭿⮄⮆⮅⮇⮏⮍⮎⮌",
    "⭮⭯⎋⌤⌃⌥␣⍽⇪⮸🢠🢡🢢🢣🢤🢥",
    "🢦🢧🢨🢩🢪🢫🡐🡒🡑🡓🡔🡕🡗🡖🡘🡙",
    "▲▼△▽◀▶◁▷◣◢◤◥🞀🞂🞁 ",
    "🞃⯅⯆⯇⯈⮜⮞⮝⮟🠐🠒🠑🠓🠔🠖🠕",
    "🠗🠘🠚🠙🠛🠜🠞🠝🠟🠀🠂🠁🠃🠄🠆🠅",
    "🠇🠈🠊🠉🠋🠠🠢🠤🠦🠨🠪🠬🢜🢝🢞🢟",
    "🠮🠰🠲🠴🠶🠸🠺🠹🠻🢘🢚🢙🢛🠼🠾🠽",
    "🠿🡀🡂🡁🡃🡄🡆🡅🡇⮨⮩⮪⮫⮬⮭⮮",
    "⮯🡠🡢🡡🡣🡤🡥🡧🡦🡰🡲🡱🡳🡴🡵🡷",
    "🡶🢀🢂🢁🢃🢄🢅🢇🢆🢐🢒🢑🢓🢔🢖🢕",
    "🢗               ",
];

const WEBDINGS: Chart = [
    " 🕷🕸🕲🕶🏆🎖🖇🗨🗩🗰🗱🌶🎗🙾🙼",
    "🗕🗖🗗⏴⏵⏶⏷⏪⏩⏮⏭⏸⏹⏺🗚🗳",
    "🛠🏗🏘🏙🏚🏜🏭🏛🏠🏖🏝🛣🔍🏔👁👂",
    "🏞🏕🛤🏟🛳🕬🕫🕨🔈🎔🎕🗬🙽🗭🗪🗫",
    "⮔✔🚲⬜🛡📦🛱⬛🚑🛈🛩🛰🟈🕴⬤🛥",
    "🚔🗘🗙❓🛲🚇🚍⛳⦸⊖🚭🗮⏐🗯🗲 ",
    "🚹🚺🛉🛊🚼👽🏋⛷🏂🏌🏊🏄🏍🏎🚘🗠",
    "🛢💰🏷💳👪🗡🗢🗣✯🖄🖅🖃🖆🖹🖺🖻",
    "🕵🕰🖽🖾📋🗒🗓🕮📚🗞🗟🗃🗂🖼🎭🎜",
    "🎘🎙🎧💿🎞📷🎟🎬📽📹📾📻🎚🎛📺💻",
    "🖥🖦🖧🕹🎮🕻🕼📟🖁🖀🖨🖩🖿🖪🗜🔒",
    "🔓🗝📥📤🕳🌣🌤🌥🌦☁🌨🌧🌩🌪🌬🌫",
    "🌜🌡🛋🛏🍽🍸🛎🛍Ⓟ♿🛆🖈🎓🗤🗥🗦",
    "🗧🛪🐿🐦🐟🐕🐈🙬🙮🙭🙯🗺🌍🌏🌎🕊",
];

fn chart(font: &str) -> Option<&'static Chart> {
    const CHARTS: [(&str, &Chart); 5] = [
        ("Symbol", &SYMBOL),
        ("Wingdings", &WINGDINGS),
        ("Wingdings 2", &WINGDINGS_2),
        ("Wingdings 3", &WINGDINGS_3),
        ("Webdings", &WEBDINGS),
    ];
    CHARTS
        .iter()
        .find_map(|(name, chart)| name.eq_ignore_ascii_case(font).then_some(*chart))
}

/// The Unicode character `chart` has at `code`, or `None` when there is no glyph.
fn chart_character(chart: &Chart, code: char) -> Option<char> {
    let code = match u32::from(code) {
        code @ 0x20..=0xFF => code as usize,
        code @ 0xF020..=0xF0FF => (code - 0xF000) as usize,
        _ => return None,
    };
    chart
        .get((code - 0x20) / 16)?
        .chars()
        .nth(code % 16)
        .filter(|&character| character != ' ' || code == 0x20)
}

/// The value an XML reader gives attribute `key`: `Wingdings&#x20;2` is `Wingdings 2`.
fn attribute_value(e: &BytesStart, key: &str) -> Option<String> {
    let attribute = e.attributes().flatten().find(|attr| attr.key.as_ref() == key)?;
    attribute
        .normalized_value(XmlVersion::Explicit1_0)
        .ok()
        .map(Cow::into_owned)
}

/// The `w:font` and `w:char` of a `w:sym`.
pub(super) fn symbol_attributes(e: &BytesStart) -> (Option<String>, Option<String>) {
    (attribute_value(e, "w:font"), attribute_value(e, "w:char"))
}

/// The character of a `w:sym` with this `w:font` and `w:char` (#224), or `None` when `w:char`
/// is not a character code.
///
/// The code of a font without a chart is taken as the character itself.
pub(super) fn symbol_character(font: Option<&str>, code: Option<&str>) -> Option<char> {
    let code = code?.trim_start_matches("0x").trim_start_matches("0X");
    let code = u32::from_str_radix(code, 16).ok().and_then(char::from_u32)?;
    font.and_then(chart)
        .and_then(|chart| chart_character(chart, code))
        .or(Some(code))
}

/// A font of a run: `None` when the run does not name one, and `Some(None)` for one without a chart.
type RunFont = Option<Option<&'static Chart>>;

/// The fonts a run is set in, as far as they are symbol fonts.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct RunSymbolFonts {
    /// The font of the ASCII characters.
    ascii: RunFont,
    /// The font of the characters above them.
    high_ansi: RunFont,
    /// The font of the characters in [`follows_east_asian_hint`] when `w:hint` is `eastAsia`.
    east_asian: RunFont,
    has_east_asian_hint: bool,
    /// Whether the run's own `w:lang` is Chinese.
    is_chinese: bool,
    /// The font of every character when the run is complex script or right to left text.
    complex_script: RunFont,
    is_complex_script: bool,
    is_right_to_left: bool,
}

/// Whether Word shows `character` in the East Asian font of a run with `w:hint="eastAsia"`, by the
/// table of \[MS-OI29500\] 2.1.88. Only characters that a chart can have a code for are listed.
fn follows_east_asian_hint(character: char, is_chinese: bool) -> bool {
    match u32::from(character) {
        0xA1 | 0xA4 | 0xA7 | 0xA8 | 0xAA | 0xAD | 0xAF..=0xB4 | 0xB6..=0xBA | 0xBC..=0xBF | 0xD7 | 0xF7 => true,
        0xF020..=0xF0FF => true,
        // The accented letters of Pinyin.
        0xE0 | 0xE1 | 0xE8..=0xEA | 0xEC | 0xED | 0xF2 | 0xF3 | 0xF9 | 0xFA | 0xFC => is_chinese,
        _ => false,
    }
}

impl RunSymbolFonts {
    /// Record the `w:rFonts`, `w:cs`, `w:rtl` or `w:lang` of the run's own `w:rPr`. A theme font
    /// takes the place of a named one.
    pub(super) fn apply(&mut self, e: &BytesStart) {
        match e.name().as_ref() {
            "w:cs" => self.is_complex_script = super::parser::is_format_enabled(e),
            "w:rtl" => self.is_right_to_left = super::parser::is_format_enabled(e),
            "w:lang" => {
                self.is_chinese = ["w:val", "w:eastAsia"].into_iter().any(|key| {
                    attribute_value(e, key)
                        .and_then(|language| language.get(..2).map(|code| code.eq_ignore_ascii_case("zh")))
                        .unwrap_or_default()
                });
            }
            _ => {
                let named = |name: &str, theme: &str| {
                    if e.attributes().flatten().any(|attr| attr.key.as_ref() == theme) {
                        return Some(None);
                    }
                    attribute_value(e, name).map(|font| chart(&font))
                };
                self.ascii = named("w:ascii", "w:asciiTheme");
                self.high_ansi = named("w:hAnsi", "w:hAnsiTheme");
                self.east_asian = named("w:eastAsia", "w:eastAsiaTheme");
                // An East Asian Times New Roman gives way to a font that both other attributes name.
                let named_or_theme = |name: &str, theme: &str| {
                    let font = attribute_value(e, theme).or_else(|| attribute_value(e, name));
                    font.map(|font| font.to_ascii_lowercase())
                };
                let gives_way = named_or_theme("w:eastAsia", "w:eastAsiaTheme").as_deref() == Some("times new roman")
                    && named_or_theme("w:ascii", "w:asciiTheme") == named_or_theme("w:hAnsi", "w:hAnsiTheme");
                self.has_east_asian_hint = !gives_way && attribute_value(e, "w:hint").as_deref() == Some("eastAsia");
                self.complex_script = named("w:cs", "w:cstheme");
            }
        }
    }

    /// Replace the codes of the run's symbol fonts in `text` by their characters.
    pub(super) fn decode<'t>(self, text: impl Into<Cow<'t, str>>) -> Cow<'t, str> {
        let text = text.into();
        let (ascii, high_ansi, hinted) = if self.is_complex_script || self.is_right_to_left {
            (self.complex_script.flatten(), self.complex_script.flatten(), None)
        } else {
            let hinted = self.east_asian.filter(|_| self.has_east_asian_hint);
            (self.ascii.flatten(), self.high_ansi.flatten(), hinted)
        };
        if ascii.is_none() && high_ansi.is_none() && hinted.flatten().is_none() {
            return text;
        }
        // Word takes the font of the characters above ASCII for a private use one. A run that names
        // only one of the two means that one.
        let private_use = if self.high_ansi.is_some() { high_ansi } else { ascii };
        let decode = |character: char| {
            let chart = match (character, hinted) {
                // A no-break space stays one in every font.
                ('\u{A0}', _) => None,
                (_, Some(east_asian)) if follows_east_asian_hint(character, self.is_chinese) => east_asian,
                ('\u{F020}'..='\u{F0FF}', _) => private_use,
                _ if character.is_ascii() => ascii,
                _ => high_ansi,
            };
            chart
                .and_then(|chart| chart_character(chart, character))
                .unwrap_or(character)
        };
        Cow::Owned(text.chars().map(decode).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_chart_row_covers_sixteen_codes() {
        for chart in [&SYMBOL, &WINGDINGS, &WINGDINGS_2, &WINGDINGS_3, &WEBDINGS] {
            for row in chart {
                assert_eq!(row.chars().count(), 16, "{row}");
            }
        }
    }

    #[test]
    fn a_symbol_is_read_through_the_chart_of_its_font() {
        for (font, code, expected) in [
            ("Symbol", "F0B4", '×'),
            ("Wingdings", "F0FE", '🗹'),
            ("Wingdings 2", "F052", '☑'),
            ("Wingdings 3", "F075", '▶'),
            ("Webdings", "F061", '✔'),
            ("wingdings", "00fe", '🗹'),
            // No glyph at that code, and a font whose codes are Unicode already.
            ("Symbol", "F0F0", '\u{F0F0}'),
            ("Segoe UI Symbol", "2611", '☑'),
        ] {
            assert_eq!(
                symbol_character(Some(font), Some(code)),
                Some(expected),
                "{font} {code}"
            );
        }
    }
}
