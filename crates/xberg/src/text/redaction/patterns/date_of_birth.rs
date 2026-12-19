//! Date-of-birth detection.
//!
//! A date alone is not personal data, so a span is reported only when a
//! birth keyword in a supported language (`born`, `geboren am`, `né le`, `nato
//! il`, `生年月日`, ...) precedes it on the same line with nothing but filler
//! words between. Numeric dates (`12.03.1980`, `1980-03-12`), written dates
//! (`12 March 1980`, `March 12, 1980`) and CJK dates (`1990年1月2日`) are
//! recognised. `countries` narrows the keyword languages; English keywords are
//! always active and an empty list activates every language.

use super::BorrowedMatch;
use once_cell::sync::Lazy;
use regex::Regex;

/// Bytes before a date searched for a keyword.
const KEYWORD_WINDOW: usize = 48;

/// Every country that has a birth keyword table.
pub(crate) fn supported_countries() -> impl Iterator<Item = &'static str> {
    LANGS.iter().flat_map(|lang| lang.countries.iter().copied())
}

/// Longest run between a keyword and its date: a few filler words (`am`, `le`, `de`).
const MAX_GAP_CHARS: usize = 16;
const MAX_GAP_WORDS: usize = 3;

struct Lang {
    countries: &'static [&'static str],
    keywords: &'static [&'static str],
}

const LANGS: &[Lang] = &[
    Lang {
        countries: &[],
        keywords: &[
            "date of birth",
            "birth date",
            "birthdate",
            "birthday",
            "born",
            "dob",
            "d.o.b.",
        ],
    },
    Lang {
        countries: &["DE", "AT", "BE", "CH", "LU"],
        keywords: &["geburtsdatum", "geburtstag", "geboren", "geb."],
    },
    Lang {
        countries: &["FR", "BE", "CH", "LU"],
        keywords: &["date de naissance", "né(e) le", "née le", "né le", "naissance"],
    },
    Lang {
        countries: &["ES"],
        keywords: &[
            "fecha de nacimiento",
            "nacimiento",
            "nacido el",
            "nacida el",
            "nacido",
            "nacida",
        ],
    },
    Lang {
        countries: &["IT", "CH"],
        keywords: &["data di nascita", "nato/a il", "nato il", "nata il", "nascita"],
    },
    Lang {
        countries: &["NL", "BE"],
        keywords: &["geboortedatum", "geboren", "geb."],
    },
    Lang {
        countries: &["PL"],
        keywords: &["data urodzenia", "urodzony", "urodzona", "ur."],
    },
    Lang {
        countries: &["SE", "FI"],
        keywords: &["födelsedatum", "födelsedag", "född"],
    },
    Lang {
        countries: &["FI"],
        keywords: &["syntymäaika", "syntymäpäivä", "syntynyt"],
    },
    Lang {
        countries: &["PT", "BR"],
        keywords: &[
            "data de nascimento",
            "nascimento",
            "nascido em",
            "nascida em",
            "nascido",
            "nascida",
        ],
    },
    Lang {
        countries: &["RU"],
        keywords: &["дата рождения", "родилась", "родился", "д.р."],
    },
    Lang {
        countries: &["JP", "CN", "TW"],
        keywords: &["生年月日", "誕生日", "出生日期", "出生", "生日"],
    },
    Lang {
        countries: &["KR"],
        keywords: &["생년월일", "생일"],
    },
];

static KEYWORD_REGEXES: Lazy<Vec<Regex>> = Lazy::new(|| {
    LANGS
        .iter()
        .map(|lang| {
            let alternatives: Vec<String> = lang.keywords.iter().map(|k| regex::escape(k)).collect();
            Regex::new(&format!("(?i)(?:{})", alternatives.join("|"))).expect("date of birth keywords compile")
        })
        .collect()
});

const MONTHS: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    "jan",
    "feb",
    "mar",
    "apr",
    "jun",
    "jul",
    "aug",
    "sept",
    "sep",
    "oct",
    "nov",
    "dec",
    "januar",
    "februar",
    "märz",
    "maerz",
    "mai",
    "juni",
    "juli",
    "oktober",
    "dezember",
    "janvier",
    "février",
    "fevrier",
    "mars",
    "avril",
    "juin",
    "juillet",
    "août",
    "aout",
    "septembre",
    "octobre",
    "novembre",
    "décembre",
    "decembre",
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "setiembre",
    "octubre",
    "noviembre",
    "diciembre",
    "gennaio",
    "febbraio",
    "aprile",
    "maggio",
    "giugno",
    "luglio",
    "settembre",
    "ottobre",
    "dicembre",
    "januari",
    "februari",
    "maart",
    "mei",
    "augustus",
    "janeiro",
    "fevereiro",
    "março",
    "marco",
    "maio",
    "junho",
    "julho",
    "setembro",
    "outubro",
    "novembro",
    "dezembro",
    "stycznia",
    "lutego",
    "marca",
    "kwietnia",
    "maja",
    "czerwca",
    "lipca",
    "sierpnia",
    "września",
    "wrzesnia",
    "października",
    "pazdziernika",
    "listopada",
    "grudnia",
    "maj",
    "augusti",
    "tammikuuta",
    "helmikuuta",
    "maaliskuuta",
    "huhtikuuta",
    "toukokuuta",
    "kesäkuuta",
    "heinäkuuta",
    "elokuuta",
    "syyskuuta",
    "lokakuuta",
    "marraskuuta",
    "joulukuuta",
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];

/// Whitespace other than a line break.
const WS: &str = r"[^\S\n]";

fn month_alternation() -> String {
    let mut months: Vec<&str> = MONTHS.to_vec();
    months.sort_by_key(|m| std::cmp::Reverse(m.len()));
    months.dedup();
    months.iter().map(|m| regex::escape(m)).collect::<Vec<_>>().join("|")
}

static RE_NUMERIC: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"[0-9]{1,2}[./\-][0-9]{1,2}[./\-][0-9]{2,4}|[0-9]{4}[./\-][0-9]{1,2}[./\-][0-9]{1,2}")
        .expect("numeric date regex compiles")
});

static RE_CJK: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"[0-9]{4}\s?[年년]\s?[0-9]{1,2}\s?[月월]\s?[0-9]{1,2}\s?[日일]").expect("cjk date regex compiles")
});

static RE_DAY_FIRST: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(
        r"(?i)[0-9]{{1,2}}(?:st|nd|rd|th|er|º|\.)?(?:{ws}|-)+(?:de{ws}+|of{ws}+)?(?:{months})\.?,?{ws}+(?:de{ws}+)?[0-9]{{4}}",
        ws = WS,
        months = month_alternation(),
    ))
    .expect("day-first written date regex compiles")
});

static RE_MONTH_FIRST: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(
        r"(?i)(?:{months})\.?{ws}+[0-9]{{1,2}}(?:st|nd|rd|th)?,?{ws}+[0-9]{{4}}",
        ws = WS,
        months = month_alternation(),
    ))
    .expect("month-first written date regex compiles")
});

#[derive(Clone, Copy)]
enum Shape {
    Numeric,
    Cjk,
    Written,
}

pub(super) fn visit_matches<'s, E>(
    text: &'s str,
    countries: &[String],
    candidate: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
    eligible: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
) -> Result<(), E> {
    let active: Vec<&Regex> = LANGS
        .iter()
        .zip(KEYWORD_REGEXES.iter())
        .filter(|(lang, _)| {
            lang.countries.is_empty()
                || countries.is_empty()
                || lang.countries.iter().any(|c| countries.iter().any(|x| x == c))
        })
        .map(|(_, re)| re)
        .collect();
    let shapes: [(&Regex, Shape); 4] = [
        (&RE_NUMERIC, Shape::Numeric),
        (&RE_CJK, Shape::Cjk),
        (&RE_DAY_FIRST, Shape::Written),
        (&RE_MONTH_FIRST, Shape::Written),
    ];
    for (regex, shape) in shapes {
        for m in regex.find_iter(text) {
            let matched = BorrowedMatch {
                start: m.start(),
                end: m.end(),
                text: &text[m.start()..m.end()],
                detector: None,
            };
            candidate(matched)?;
            if standalone(text, m.start(), m.end(), shape)
                && plausible(m.as_str(), shape)
                && keyword_before(text, m.start(), &active)
            {
                eligible(matched)?;
            }
        }
    }
    Ok(())
}

fn standalone(text: &str, start: usize, end: usize, shape: Shape) -> bool {
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    if before.is_some_and(|c| c.is_ascii_alphanumeric()) || after.is_some_and(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    if matches!(shape, Shape::Numeric) {
        let separator = |c: char| matches!(c, '.' | '/' | '-');
        let mut back = text[..start].chars().rev();
        if back.next().is_some_and(separator) && back.next().is_some_and(|c| c.is_ascii_digit()) {
            return false;
        }
        let mut forward = text[end..].chars();
        if forward.next().is_some_and(separator) && forward.next().is_some_and(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    true
}

fn digit_runs(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_ascii_digit())
        .filter(|run| !run.is_empty())
        .collect()
}

fn plausible(span: &str, shape: Shape) -> bool {
    let runs = digit_runs(span);
    fn number(run: &str) -> u32 {
        run.parse().unwrap_or(0)
    }
    fn year_ok(run: &str) -> bool {
        run.len() == 4 && (1900..=2099).contains(&number(run))
    }
    match (shape, runs.as_slice()) {
        (Shape::Numeric, [a, b, c]) if a.len() == 4 => {
            year_ok(a) && (1..=12).contains(&number(b)) && (1..=31).contains(&number(c))
        }
        (Shape::Numeric, [a, b, c]) => {
            let (x, y) = (number(a), number(b));
            let year = if c.len() == 4 { year_ok(c) } else { c.len() == 2 };
            year && x >= 1 && y >= 1 && ((x <= 31 && y <= 12) || (x <= 12 && y <= 31))
        }
        (Shape::Cjk, [y, m, d]) => year_ok(y) && (1..=12).contains(&number(m)) && (1..=31).contains(&number(d)),
        (Shape::Written, [d, y]) => year_ok(y) && (1..=31).contains(&number(d)),
        _ => false,
    }
}

/// Whether a birth keyword ends within [`KEYWORD_WINDOW`] bytes before `start`
/// on the same line, with only filler words between it and the date.
fn keyword_before(text: &str, start: usize, active: &[&Regex]) -> bool {
    let mut from = start.saturating_sub(KEYWORD_WINDOW);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let window = &text[from..start];
    let line = window.rfind('\n').map_or(0, |i| i + 1);
    let base = from + line;
    let window = &window[line..];
    active.iter().any(|regex| {
        regex.find_iter(window).any(|hit| {
            let gap = &window[hit.end()..];
            let keyword = hit.as_str();
            let cjk = |c: char| c as u32 >= 0x2E80;
            let before = text[..base + hit.start()].chars().next_back();
            let leading_ok = keyword.chars().next().is_some_and(cjk) || !before.is_some_and(char::is_alphanumeric);
            let trailing_ok =
                keyword.chars().next_back().is_some_and(cjk) || !gap.chars().next().is_some_and(char::is_alphanumeric);
            leading_ok
                && trailing_ok
                && gap.chars().count() <= MAX_GAP_CHARS
                && gap.split_whitespace().count() <= MAX_GAP_WORDS
                && !gap
                    .chars()
                    .any(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '!' | '?' | ';'))
        })
    })
}

#[cfg(test)]
mod tests {
    use crate::text::redaction::patterns::{default_pattern_categories, scan_text, scan_text_in};
    use crate::types::redaction::PiiCategory;

    fn dobs(text: &str, countries: &[&str]) -> Vec<(usize, usize, String)> {
        let countries: Vec<String> = countries.iter().map(|c| (*c).to_string()).collect();
        scan_text_in(text, &[PiiCategory::DateOfBirth], &countries)
            .expect("supported countries")
            .into_iter()
            .map(|m| {
                assert_eq!(m.category, PiiCategory::DateOfBirth);
                (m.start, m.end, m.text)
            })
            .collect()
    }

    fn one(start: usize, end: usize, text: &str) -> Vec<(usize, usize, String)> {
        vec![(start, end, text.to_string())]
    }

    #[test]
    fn numeric_dates_after_a_keyword_in_each_language() {
        assert_eq!(dobs("geboren am 12.03.1980", &[]), one(11, 21, "12.03.1980"));
        assert_eq!(dobs("né le 12/03/1980", &[]), one(7, 17, "12/03/1980"));
        assert_eq!(dobs("nato il 12-03-1980", &[]), one(8, 18, "12-03-1980"));
        assert_eq!(dobs("Date of birth: 1980-03-12", &[]), one(15, 25, "1980-03-12"));
        assert_eq!(dobs("Geboortedatum: 12-03-1980", &[]), one(15, 25, "12-03-1980"));
    }

    #[test]
    fn written_dates_after_a_keyword() {
        assert_eq!(dobs("Date of birth: 12 March 1980", &[]), one(15, 28, "12 March 1980"));
        assert_eq!(dobs("born March 12, 1980", &[]), one(5, 19, "March 12, 1980"));
        assert_eq!(
            dobs("nacido el 12 de marzo de 1980", &[]),
            one(10, 29, "12 de marzo de 1980")
        );
        assert_eq!(dobs("дата рождения: 12 марта 1980", &[]), one(27, 45, "12 марта 1980"));
    }

    #[test]
    fn cjk_dates_after_a_keyword() {
        assert_eq!(dobs("生年月日：1990年1月2日", &[]), one(15, 30, "1990年1月2日"));
    }

    #[test]
    fn a_date_without_a_keyword_is_not_reported() {
        assert_eq!(dobs("Invoice dated 12.03.1980", &[]), vec![]);
        assert_eq!(dobs("Meeting on 12 March 1980", &[]), vec![]);
        assert_eq!(dobs("2020-03-12", &[]), vec![]);
    }

    #[test]
    fn a_keyword_does_not_reach_across_a_line_a_digit_or_a_sentence() {
        assert_eq!(dobs("born\n12.03.1980", &[]), vec![]);
        assert_eq!(dobs("born in 1950 and moved 12.03.1980", &[]), vec![]);
        assert_eq!(dobs("He was born. The invoice is dated 12.03.1980", &[]), vec![]);
        assert_eq!(dobs("unborn 12.03.1980", &[]), vec![]);
        assert_eq!(
            dobs("John was born in Boston, MA and signed on 12.03.1980", &[]),
            vec![]
        );
        assert_eq!(dobs("John was born in Boston and signed on 12.03.1980", &[]), vec![]);
    }

    #[test]
    fn impossible_dates_are_not_reported() {
        assert_eq!(dobs("born 32.13.1980", &[]), vec![]);
        assert_eq!(dobs("born 12.03.1850", &[]), vec![]);
        assert_eq!(dobs("born 1980-13-12", &[]), vec![]);
    }

    #[test]
    fn countries_narrow_the_keyword_languages_but_english_stays() {
        assert_eq!(dobs("geboren 12.03.1980", &["NL"]), one(8, 18, "12.03.1980"));
        assert_eq!(dobs("geboren 12.03.1980", &["FR"]), vec![]);
        assert_eq!(dobs("né le 12/03/1980", &["DE"]), vec![]);
        assert_eq!(dobs("born 12.03.1980", &["FR"]), one(5, 15, "12.03.1980"));
    }

    #[test]
    fn date_of_birth_is_not_a_default_category() {
        assert!(!default_pattern_categories().contains(&PiiCategory::DateOfBirth));
        let found = scan_text("born 12.03.1980", &[]);
        assert!(found.iter().all(|m| m.category != PiiCategory::DateOfBirth));
    }
}
