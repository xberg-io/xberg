//! Postal-code detection for US ZIP, UK postcode, German PLZ, French CP,
//! and Canadian FSA+LDU.
//!
//! These countries cover the majority of corpora we expect to encounter and
//! have well-defined shapes that survive regex extraction without a country
//! code in scope. Additional locales can be added without breaking changes.
//!
//! With `countries` set, the formats of those countries that the shapes above
//! miss are added: unmistakable ones (Dutch `1234 AB`, Brazilian CEP, Irish
//! Eircode, `〒`-prefixed Japanese codes, `CH-8001` style prefixed codes) stand
//! alone, while bare digit shapes (four-digit codes, Polish `00-950`, Swedish
//! `113 52`) need a postal-code keyword directly before them. With no
//! `countries` nothing is added.

use super::{BorrowedMatch, PatternMatch};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_US: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b\d{5}(?:-\d{4})?\b").expect("us zip regex compiles"));

static RE_UK: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[A-Z]{1,2}[0-9][0-9A-Z]?\s?[0-9][A-Z]{2}\b").expect("uk postcode regex compiles"));

static RE_CA: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[A-Z][0-9][A-Z]\s?[0-9][A-Z][0-9]\b").expect("ca postal regex compiles"));

struct Format {
    countries: &'static [&'static str],
    regex: &'static Lazy<Regex>,
    /// A postal-code keyword must directly precede the span.
    gated: bool,
    accept: fn(&str, &[String]) -> bool,
}

fn any(_: &str, _: &[String]) -> bool {
    true
}

fn dutch(span: &str, _: &[String]) -> bool {
    let letters = &span[span.len() - 2..];
    let number: u32 = span[..4].parse().unwrap_or(0);
    // Letters the Dutch system never issues, and years written `1066 AD`.
    !letters.contains(['F', 'I', 'O', 'Q', 'U', 'Y'])
        && !matches!(letters, "SA" | "SD" | "SS")
        && !(matches!(letters, "AD" | "BC" | "CE") && number <= 2100)
}

fn prefixed(span: &str, countries: &[String]) -> bool {
    countries.iter().any(|code| span.starts_with(code.as_str()))
}

static RE_NL: Lazy<Regex> = Lazy::new(|| Regex::new(r"[1-9][0-9]{3} ?[A-Z]{2}").expect("nl postcode regex compiles"));
static RE_PREFIXED: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?:AT|BE|CH|DK|LU|NO)-[0-9]{4}|(?:DE|FR|ES|IT|FI)-[0-9]{5}|SE-[0-9]{3} ?[0-9]{2}")
        .expect("prefixed postal regex compiles")
});
static RE_FOUR_DIGIT: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9]{4}").expect("four digit postal regex compiles"));
static RE_PL: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9]{2}-[0-9]{3}").expect("pl postal regex compiles"));
static RE_PT: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9]{4}-[0-9]{3}").expect("pt postal regex compiles"));
static RE_SE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9]{3} [0-9]{2}").expect("se postal regex compiles"));
static RE_JP_MARK: Lazy<Regex> = Lazy::new(|| Regex::new(r"〒 ?[0-9]{3}-?[0-9]{4}").expect("jp postal regex compiles"));
static RE_JP: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9]{3}-[0-9]{4}").expect("jp postal regex compiles"));
static RE_BR: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9]{5}-[0-9]{3}").expect("br cep regex compiles"));
static RE_BR_PLAIN: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9]{8}").expect("br cep regex compiles"));
static RE_IE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?:[AC-FHKNPRTV-Y][0-9]{2}|D6W) ?[0-9AC-FHKNPRTV-Y]{4}").expect("eircode regex compiles")
});

static FORMATS: &[Format] = &[
    Format {
        countries: &["NL"],
        regex: &RE_NL,
        gated: false,
        accept: dutch,
    },
    Format {
        countries: &["AT", "BE", "CH", "DK", "LU", "NO", "DE", "FR", "ES", "IT", "FI", "SE"],
        regex: &RE_PREFIXED,
        gated: false,
        accept: prefixed,
    },
    Format {
        countries: &["AT", "BE", "CH", "DK", "LU", "NO", "AU", "HU"],
        regex: &RE_FOUR_DIGIT,
        gated: true,
        accept: any,
    },
    Format {
        countries: &["PL"],
        regex: &RE_PL,
        gated: true,
        accept: any,
    },
    Format {
        countries: &["PT"],
        regex: &RE_PT,
        gated: true,
        accept: any,
    },
    Format {
        countries: &["SE"],
        regex: &RE_SE,
        gated: true,
        accept: any,
    },
    Format {
        countries: &["JP"],
        regex: &RE_JP_MARK,
        gated: false,
        accept: any,
    },
    Format {
        countries: &["JP"],
        regex: &RE_JP,
        gated: true,
        accept: any,
    },
    Format {
        countries: &["BR"],
        regex: &RE_BR,
        gated: false,
        accept: any,
    },
    Format {
        countries: &["BR"],
        regex: &RE_BR_PLAIN,
        gated: true,
        accept: any,
    },
    Format {
        countries: &["IE"],
        regex: &RE_IE,
        gated: false,
        accept: any,
    },
];

static RE_KEYWORD: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        r"(?i)(?:\b(?:postal\s+code|post\s+code|postcode|zip\s+code|zip|plz|postleitzahl|code\s+postal",
        r"|c[oó]digo\s+postal|codice\s+postale|kod\s+pocztowy|postnummer|postnr|postinumero|npa|cep",
        r"|почтовый\s+индекс|индекс)|郵便番号|邮政编码|邮编|우편번호)[\s:：.#\-–、，,]{0,4}$"
    ))
    .expect("postal keyword regex compiles")
});

fn keyword_before(text: &str, start: usize) -> bool {
    let mut from = start.saturating_sub(32);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let window = &text[from..start];
    let window = &window[window.rfind('\n').map_or(0, |i| i + 1)..];
    RE_KEYWORD.is_match(window)
}

fn standalone(text: &str, start: usize, end: usize) -> bool {
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    if before.is_some_and(|c| c.is_ascii_alphanumeric()) || after.is_some_and(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let joined = |c: Option<char>, neighbour: Option<char>| {
        matches!(c, Some('-' | '/')) && neighbour.is_some_and(|n| n.is_ascii_alphanumeric())
    };
    let mut back = text[..start].chars().rev();
    let mut forward = text[end..].chars();
    !(joined(back.next(), back.next()) || joined(forward.next(), forward.next()))
}

/// Full-text passes the requested countries add on top of the general patterns.
pub(crate) fn extra_passes(countries: &[String]) -> usize {
    FORMATS
        .iter()
        .filter(|f| f.countries.iter().any(|code| countries.iter().any(|c| c == code)))
        .count()
}

/// Country codes that have a postal-code table.
pub(crate) fn supported_countries() -> impl Iterator<Item = &'static str> {
    FORMATS.iter().flat_map(|f| f.countries.iter().copied())
}

/// Find all postal code spans in `text` (US ZIP, UK postcode, German PLZ, Canadian FSA, and more).
pub fn find_all(text: &str) -> Vec<PatternMatch> {
    super::collect_matches(text, &PiiCategory::PostalCode)
}

pub(super) fn visit_matches<'s, E>(
    text: &'s str,
    countries: &[String],
    candidate: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
    eligible: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
) -> Result<(), E> {
    let upper = text.to_ascii_uppercase();
    for m in RE_UK.find_iter(&upper) {
        let matched = BorrowedMatch {
            start: m.start(),
            end: m.end(),
            text: &text[m.start()..m.end()],
            detector: None,
        };
        candidate(matched)?;
        eligible(matched)?;
    }
    for m in RE_CA.find_iter(&upper) {
        let matched = BorrowedMatch {
            start: m.start(),
            end: m.end(),
            text: &text[m.start()..m.end()],
            detector: None,
        };
        candidate(matched)?;
        eligible(matched)?;
    }
    for m in RE_US.find_iter(text) {
        let matched = BorrowedMatch {
            start: m.start(),
            end: m.end(),
            text: &text[m.start()..m.end()],
            detector: None,
        };
        candidate(matched)?;
        eligible(matched)?;
    }
    if countries.is_empty() {
        return Ok(());
    }
    for format in FORMATS {
        if !format.countries.iter().any(|code| countries.iter().any(|c| c == code)) {
            continue;
        }
        for m in format.regex.find_iter(text) {
            let matched = BorrowedMatch {
                start: m.start(),
                end: m.end(),
                text: &text[m.start()..m.end()],
                detector: None,
            };
            candidate(matched)?;
            if standalone(text, m.start(), m.end())
                && (!format.gated || keyword_before(text, m.start()))
                && (format.accept)(m.as_str(), countries)
            {
                eligible(matched)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::text::redaction::patterns::scan_text_in;
    use crate::types::redaction::PiiCategory;

    fn postal(text: &str, countries: &[&str]) -> Vec<(usize, usize, String)> {
        let countries: Vec<String> = countries.iter().map(|c| (*c).to_string()).collect();
        scan_text_in(text, &[PiiCategory::PostalCode], &countries)
            .expect("supported countries")
            .into_iter()
            .map(|m| (m.start, m.end, m.text))
            .collect()
    }

    fn one(start: usize, end: usize, text: &str) -> Vec<(usize, usize, String)> {
        vec![(start, end, text.to_string())]
    }

    #[test]
    fn dutch_postcode_needs_the_country() {
        assert_eq!(postal("Home: 1234 AB Utrecht", &["NL"]), one(6, 13, "1234 AB"));
        assert_eq!(postal("Home: 1234 AB Utrecht", &[]), vec![]);
        assert_eq!(postal("Home: 1234 AB Utrecht", &["DE"]), vec![]);
    }

    #[test]
    fn dutch_postcode_rejects_unissued_letters_and_years() {
        assert_eq!(postal("code 1234 SS", &["NL"]), vec![]);
        assert_eq!(postal("in 1066 AD the", &["NL"]), vec![]);
        for text in ["code 1999 UK", "code 2020 EU", "code 2020 FY"] {
            assert_eq!(postal(text, &["NL"]), vec![], "{text}");
        }
    }

    #[test]
    fn fullwidth_colon_after_a_cjk_keyword_is_accepted() {
        assert_eq!(postal("郵便番号：123-4567", &["JP"]), one(15, 23, "123-4567"));
        assert_eq!(postal("우편번호：123-4567", &["JP"]), one(15, 23, "123-4567"));
    }

    #[test]
    fn four_digit_codes_need_a_keyword() {
        assert_eq!(postal("PLZ 1010 Wien", &["AT"]), one(4, 8, "1010"));
        assert_eq!(postal("Postcode: 1000 Brussel", &["BE"]), one(10, 14, "1000"));
        assert_eq!(postal("Seite 1010 Wien", &["AT"]), vec![]);
        assert_eq!(postal("PLZ 1010 Wien", &[]), vec![]);
    }

    #[test]
    fn polish_and_swedish_codes_need_a_keyword() {
        assert_eq!(postal("kod pocztowy 00-950", &["PL"]), one(13, 19, "00-950"));
        assert_eq!(postal("pages 10-100", &["PL"]), vec![]);
        assert_eq!(postal("postnummer 113 52", &["SE"]), one(11, 17, "113 52"));
        assert_eq!(postal("ref 113 52", &["SE"]), vec![]);
    }

    #[test]
    fn country_prefixed_codes_stand_alone_for_the_requested_country() {
        assert_eq!(
            postal("CH-8001 Zürich", &["CH"]).first().cloned(),
            Some((0, 7, "CH-8001".to_string()))
        );
        assert_eq!(postal("CH-8001 Zürich", &["AT"]), vec![]);
    }
}
