//! Postal-code detection for US ZIP, UK postcode, German PLZ, French CP,
//! and Canadian FSA+LDU.
//!
//! These countries cover the majority of corpora we expect to encounter and
//! have well-defined shapes that survive regex extraction without a country
//! code in scope. Additional locales can be added without breaking changes.
//!
//! With `countries` set, the formats of those countries that the shapes above
//! miss are added: unmistakable ones (Dutch `1234 AB`, Brazilian CEP, Irish
//! Eircode with its space, `〒`-prefixed Japanese codes, `CH-8001` style prefixed
//! codes whose prefix is the conventional postal form) stand alone, while `IN-`/`NO-` style prefixes,
//! the unspaced Eircode and bare digit shapes (four-, six- and seven-digit codes, Polish
//! `00-950`, Swedish/Czech/Slovak/Greek `113 52`, Taiwanese `100-001`, Maltese
//! `VLT 1117`) need a postal-code keyword directly before them. Five-digit
//! codes (EE, HR, KR, LT, MX, TR) are already caught by the US ZIP shape, so
//! only their `XX-12345` form is registered. Hong Kong has no postal codes.
//! With no `countries` nothing is added.

use super::{BorrowedMatch, PatternMatch};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

static RE_US: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b\d{5}(?:-\d{4})?\b").expect("us zip regex compiles"));

static RE_UK: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[A-Z]{1,2}[0-9][0-9A-Z]?\s?[0-9][A-Z]{2}\b").expect("uk postcode regex compiles"));

static RE_CA: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b[A-Z][0-9][A-Z]\s?[0-9][A-Z][0-9]\b").expect("ca postal regex compiles"));

/// Whether a postal-code keyword of a requested country must directly precede the span.
#[derive(Clone, Copy)]
enum Gate {
    Never,
    Always,
    /// A keyword is required unless the predicate recognises the span as unmistakable.
    Unless(fn(&str) -> bool),
}

struct Format {
    countries: &'static [&'static str],
    regex: &'static Lazy<Regex>,
    gate: Gate,
    accept: fn(&str, &[String]) -> bool,
}

fn any(_: &str, _: &[String]) -> bool {
    true
}

fn dutch(span: &str, _: &[String]) -> bool {
    let letters = &span[span.len() - 2..];
    // Letters the Dutch system never issues.
    !letters.contains(['F', 'I', 'O', 'Q', 'U', 'Y']) && !matches!(letters, "SA" | "SD" | "SS")
}

/// A Dutch span that cannot be read as a unit (`2048 MB`) or a year (`1066 AD`); those need a keyword.
fn dutch_unmistakable(span: &str) -> bool {
    let letters = &span[span.len() - 2..];
    let number: u32 = span[..4].parse().unwrap_or(0);
    !matches!(
        letters,
        "KB" | "MB" | "GB" | "TB" | "PB" | "HZ" | "PX" | "KG" | "KM" | "ML" | "HP" | "CM" | "MM" | "MG" | "KW" | "MW"
    ) && !(matches!(letters, "AD" | "BC" | "CE") && number <= 2100)
}

/// Country prefixes that are the conventional postal form (`CH-8001`); `IN-`, `NO-`, `ES-`
/// and the like also read as ordinary words or abbreviations, so they need a keyword.
fn conventional_prefix(span: &str) -> bool {
    matches!(
        &span[..2],
        "CH" | "AT" | "LU" | "BE" | "DK" | "LV" | "LT" | "EE" | "SI" | "HR" | "FI" | "BG" | "CY" | "CZ" | "SK" | "GR"
    )
}

/// An Eircode is written with a space after its routing key; the unspaced form is `P123456`-shaped.
fn spaced(span: &str) -> bool {
    span.contains(' ')
}

fn leading_pair(span: &str) -> u32 {
    span[..2].parse().unwrap_or(0)
}

fn six_digit(span: &str, countries: &[String]) -> bool {
    let lead = leading_pair(span);
    countries.iter().any(|code| match code.as_str() {
        "CN" => (1..=86).contains(&lead),
        "CO" => lead >= 5,
        "IN" => !span.starts_with('0'),
        "RO" => lead != 0,
        "SG" => (1..=82).contains(&lead),
        _ => false,
    })
}

fn prefixed(span: &str, countries: &[String]) -> bool {
    countries.iter().any(|code| span.starts_with(code.as_str()))
}

static RE_NL: Lazy<Regex> = Lazy::new(|| Regex::new(r"[1-9][0-9]{3} ?[A-Z]{2}").expect("nl postcode regex compiles"));
static RE_PREFIXED: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        r"(?:AT|BE|CH|DK|LU|NO|BG|CY|LV|SI)-[0-9]{4}",
        r"|(?:DE|FR|ES|IT|FI|EE|HR|KR|LT|MX|TR)-[0-9]{5}",
        r"|(?:SE|CZ|SK|GR)-[0-9]{3} ?[0-9]{2}",
        r"|(?:CN|CO|IN|RO|SG)-[0-9]{6}"
    ))
    .expect("prefixed postal regex compiles")
});
static RE_AR_CPA: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[A-HJ-NP-Z][0-9]{4}[A-Z]{3}").expect("ar cpa regex compiles"));
static RE_SIX_DIGIT: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9]{6}").expect("six digit postal regex compiles"));
static RE_SEVEN_DIGIT: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9]{7}").expect("seven digit postal regex compiles"));
static RE_TW: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9]{3}(?:-?[0-9]{2,3})?").expect("tw postal regex compiles"));
static RE_MT: Lazy<Regex> = Lazy::new(|| Regex::new(r"[A-Z]{3} ?[0-9]{4}").expect("mt postal regex compiles"));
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
        gate: Gate::Unless(dutch_unmistakable),
        accept: dutch,
    },
    Format {
        countries: &[
            "AT", "BE", "CH", "DK", "LU", "NO", "DE", "FR", "ES", "IT", "FI", "SE", "BG", "CY", "LV", "SI", "EE", "HR",
            "KR", "LT", "MX", "TR", "CZ", "SK", "GR", "CN", "CO", "IN", "RO", "SG",
        ],
        regex: &RE_PREFIXED,
        gate: Gate::Unless(conventional_prefix),
        accept: prefixed,
    },
    Format {
        countries: &[
            "AT", "BE", "CH", "DK", "LU", "NO", "AU", "HU", "AR", "BG", "CY", "LV", "NZ", "SI", "ZA",
        ],
        regex: &RE_FOUR_DIGIT,
        gate: Gate::Always,
        accept: any,
    },
    Format {
        countries: &["PL"],
        regex: &RE_PL,
        gate: Gate::Always,
        accept: any,
    },
    Format {
        countries: &["PT"],
        regex: &RE_PT,
        gate: Gate::Always,
        accept: any,
    },
    Format {
        countries: &["SE", "CZ", "SK", "GR"],
        regex: &RE_SE,
        gate: Gate::Always,
        accept: any,
    },
    Format {
        countries: &["AR"],
        regex: &RE_AR_CPA,
        gate: Gate::Never,
        accept: any,
    },
    Format {
        countries: &["CN", "CO", "IN", "RO", "SG"],
        regex: &RE_SIX_DIGIT,
        gate: Gate::Always,
        accept: six_digit,
    },
    Format {
        countries: &["CL", "IL"],
        regex: &RE_SEVEN_DIGIT,
        gate: Gate::Always,
        accept: any,
    },
    Format {
        countries: &["TW"],
        regex: &RE_TW,
        gate: Gate::Always,
        accept: any,
    },
    Format {
        countries: &["MT"],
        regex: &RE_MT,
        gate: Gate::Always,
        accept: any,
    },
    Format {
        countries: &["JP"],
        regex: &RE_JP_MARK,
        gate: Gate::Never,
        accept: any,
    },
    Format {
        countries: &["JP"],
        regex: &RE_JP,
        gate: Gate::Always,
        accept: any,
    },
    Format {
        countries: &["BR"],
        regex: &RE_BR,
        gate: Gate::Never,
        accept: any,
    },
    Format {
        countries: &["BR"],
        regex: &RE_BR_PLAIN,
        gate: Gate::Always,
        accept: any,
    },
    Format {
        countries: &["IE"],
        regex: &RE_IE,
        gate: Gate::Unless(spaced),
        accept: any,
    },
];

const GENERIC_KEYWORDS: &str = r"postal\s+code|post\s+code|postcode|zip\s+code|zip";

/// Per-country keywords (Latin and RTL words, then CJK words); a country absent here has only the
/// generic English ones.
const COUNTRY_KEYWORDS: &[(&str, &str, &str)] = &[
    ("AT", r"plz|postleitzahl", ""),
    ("BE", r"code\s+postal", ""),
    ("CH", r"plz|postleitzahl|npa|code\s+postal|codice\s+postale", ""),
    ("LU", r"plz|postleitzahl|code\s+postal", ""),
    ("DK", r"postnummer|postnr", ""),
    ("NO", r"postnummer|postnr", ""),
    ("SE", r"postnummer|postnr", ""),
    ("DE", r"plz|postleitzahl", ""),
    ("FR", r"code\s+postal", ""),
    ("ES", r"c[oó]digo\s+postal|c\.?p\.?", ""),
    ("MX", r"c[oó]digo\s+postal|c\.?p\.?", ""),
    ("CO", r"c[oó]digo\s+postal", ""),
    ("CL", r"c[oó]digo\s+postal", ""),
    ("PT", r"c[oó]digo\s+postal|c\.?p\.?", ""),
    ("AR", r"c[oó]digo\s+postal|c\.?p\.?a?", ""),
    ("BR", r"cep|c[oó]digo\s+postal", ""),
    ("IT", r"codice\s+postale", ""),
    ("FI", r"postinumero", ""),
    ("PL", r"kod\s+pocztowy", ""),
    ("BG", r"пощенски\s+код", ""),
    ("CY", r"ταχυδρομικ[όο]ς\s+κ[ώοω]δικας|τ\.?\s?κ", ""),
    ("GR", r"ταχυδρομικ[όο]ς\s+κ[ώοω]δικας|τ\.?\s?κ", ""),
    ("LV", r"pasta\s+indeks\w*", ""),
    ("SI", r"po[sš]tna\s+[sš]tevilka", ""),
    ("CZ", r"ps[cč]|po[sš]tovn[ií]\s+sm[eě]rovac[ií]\s+[cč][ií]slo", ""),
    ("SK", r"ps[cč]|po[sš]tov[eé]\s+smerovacie\s+[cč][ií]slo", ""),
    ("EE", r"sihtnumber|postiindeks", ""),
    ("HR", r"po[sš]tanski\s+(?:broj|br\.?)|pbr", ""),
    ("LT", r"pa[sš]to\s+kodas", ""),
    ("TR", r"posta\s+kod\w*", ""),
    ("MT", r"kodi[cċ]i\s+postali", ""),
    ("RO", r"cod\s+po[sșş]tal", ""),
    ("IN", r"pin\s?code|pin", ""),
    ("SG", r"singapore", ""),
    ("IL", r"מיקוד", ""),
    ("IE", r"eircode", ""),
    ("CN", "", r"邮政编码|邮编"),
    ("TW", "", r"郵遞區號|郵遞區|郵政編碼|郵區"),
    ("JP", "", r"郵便番号"),
    ("KR", "", r"우편번호"),
];

fn keyword_regex(latin: &str, cjk: &str) -> Regex {
    let words = if latin.is_empty() {
        GENERIC_KEYWORDS.to_string()
    } else {
        format!("{GENERIC_KEYWORDS}|{latin}")
    };
    let cjk = if cjk.is_empty() {
        String::new()
    } else {
        format!("|{cjk}")
    };
    Regex::new(&format!(r"(?i)(?:\b(?:{words}){cjk})[\s:：.#\-–、，,]{{0,4}}$")).expect("postal keyword regex compiles")
}

static RE_GENERIC_KEYWORD: Lazy<Regex> = Lazy::new(|| keyword_regex("", ""));
static COUNTRY_KEYWORD_RES: Lazy<Vec<(&'static str, Regex)>> = Lazy::new(|| {
    COUNTRY_KEYWORDS
        .iter()
        .map(|(code, latin, cjk)| (*code, keyword_regex(latin, cjk)))
        .collect()
});

fn country_keyword(code: &str) -> &'static Regex {
    COUNTRY_KEYWORD_RES
        .iter()
        .find(|(c, _)| *c == code)
        .map_or(&*RE_GENERIC_KEYWORD, |(_, re)| re)
}

/// A postal-code keyword of one of the requested countries of `format` directly precedes `start`.
fn keyword_before(text: &str, start: usize, format: &Format, countries: &[String]) -> bool {
    let mut from = start.saturating_sub(48);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let window = &text[from..start];
    let window = &window[window.rfind('\n').map_or(0, |i| i + 1)..];
    format
        .countries
        .iter()
        .filter(|code| countries.iter().any(|c| c == **code))
        .any(|code| country_keyword(code).is_match(window))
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
            let keyword_needed = match format.gate {
                Gate::Never => false,
                Gate::Always => true,
                Gate::Unless(unmistakable) => !unmistakable(m.as_str()),
            };
            if standalone(text, m.start(), m.end())
                && (!keyword_needed || keyword_before(text, m.start(), format, countries))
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
        assert_eq!(postal("우편번호：123-4567", &["JP"]), vec![]);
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

    #[test]
    fn every_added_country_is_supported() {
        let supported: Vec<&str> = super::supported_countries().collect();
        for code in [
            "AR", "BG", "CL", "CN", "CO", "CY", "CZ", "EE", "GR", "HR", "IL", "IN", "KR", "LT", "LV", "MT", "MX", "NZ",
            "RO", "SG", "SI", "SK", "TR", "TW", "ZA",
        ] {
            assert!(supported.contains(&code), "{code}");
        }
        assert!(!supported.contains(&"HK"));
    }

    #[test]
    fn argentine_cpa_stands_alone_and_legacy_code_needs_a_keyword() {
        assert_eq!(postal("CPA C1425BHS Buenos Aires", &["AR"]), one(4, 12, "C1425BHS"));
        assert_eq!(postal("CPA C1425BHS Buenos Aires", &["NZ"]), vec![]);
        assert_eq!(postal("CP 1425 Buenos Aires", &["AR"]), one(3, 7, "1425"));
        assert_eq!(postal("Seite 1425 Buenos Aires", &["AR"]), vec![]);
        assert_eq!(postal("CPA I1425BHS", &["AR"]), vec![]);
    }

    #[test]
    fn four_digit_codes_of_the_added_countries_need_a_keyword() {
        assert_eq!(postal("пощенски код 1000 София", &["BG"]), one(24, 28, "1000"));
        assert_eq!(postal("София 1000", &["BG"]), vec![]);
        assert_eq!(postal("ΤΚ 1010 Λευκωσία", &["CY"]), one(5, 9, "1010"));
        assert_eq!(postal("1010 Λευκωσία", &["CY"]), vec![]);
        assert_eq!(postal("Postcode 6011 Wellington", &["NZ"]), one(9, 13, "6011"));
        assert_eq!(postal("Page 6011", &["NZ"]), vec![]);
        assert_eq!(postal("poštna številka 1000 Ljubljana", &["SI"]), one(18, 22, "1000"));
        assert_eq!(postal("Postal code: 0001 Pretoria", &["ZA"]), one(13, 17, "0001"));
        assert_eq!(postal("Page 0001", &["ZA"]), vec![]);
        assert_eq!(postal("Pasta indekss 1050 Rīga", &["LV"]), one(14, 18, "1050"));
        assert_eq!(postal("Postal code: 600123", &["ZA"]), vec![]);
    }

    #[test]
    fn six_digit_codes_need_a_keyword_and_a_valid_lead() {
        assert_eq!(postal("邮编 100000", &["CN"]), one(7, 13, "100000"));
        assert_eq!(postal("邮编 900000", &["CN"]), vec![]);
        assert_eq!(postal("código postal 110111 Bogotá", &["CO"]), one(15, 21, "110111"));
        assert_eq!(postal("código postal 040000", &["CO"]), vec![]);
        assert_eq!(postal("PIN 110001", &["IN"]), one(4, 10, "110001"));
        assert_eq!(postal("PIN 010001", &["IN"]), vec![]);
        assert_eq!(postal("cod poștal 010011 București", &["RO"]), one(12, 18, "010011"));
        assert_eq!(postal("Singapore 018956", &["SG"]), one(10, 16, "018956"));
        assert_eq!(postal("Singapore 918956", &["SG"]), vec![]);
        for country in ["CN", "CO", "IN", "RO", "SG"] {
            assert_eq!(postal("ref 110001", &[country]), vec![], "{country}");
            assert_eq!(postal("PIN 1100011", &[country]), vec![], "{country}");
        }
    }

    #[test]
    fn seven_digit_codes_need_a_keyword() {
        assert_eq!(
            postal("Código postal 8320000 Santiago", &["CL"]),
            one(15, 22, "8320000")
        );
        assert_eq!(postal("מיקוד 1234567", &["IL"]), one(11, 18, "1234567"));
        for country in ["CL", "IL"] {
            assert_eq!(postal("Folio 8320000", &[country]), vec![], "{country}");
            assert_eq!(postal("Código postal 83200000", &[country]), vec![], "{country}");
            assert_eq!(postal("Código postal 832000", &[country]), vec![], "{country}");
        }
    }

    #[test]
    fn three_digit_codes_of_czechia_slovakia_and_greece_need_a_keyword() {
        assert_eq!(postal("PSČ 110 00 Praha", &["CZ"]), one(5, 11, "110 00"));
        assert_eq!(postal("PSČ 811 01 Bratislava", &["SK"]), one(5, 11, "811 01"));
        assert_eq!(postal("ΤΚ 546 22 Θεσσαλονίκη", &["GR"]), one(5, 11, "546 22"));
        assert_eq!(postal("CZ-110 00 Praha", &["CZ"]), one(0, 9, "CZ-110 00"));
        for country in ["CZ", "SK", "GR"] {
            assert_eq!(postal("ref 110 00", &[country]), vec![], "{country}");
            assert_eq!(postal("PSČ 110 000", &[country]), vec![], "{country}");
        }
    }

    #[test]
    fn taiwanese_codes_need_a_keyword() {
        assert_eq!(postal("郵遞區號 100", &["TW"]), one(13, 16, "100"));
        assert_eq!(postal("郵遞區號 100-001", &["TW"]), one(13, 20, "100-001"));
        assert_eq!(postal("100 Taipei", &["TW"]), vec![]);
        assert_eq!(postal("郵遞區號 1000", &["TW"]), vec![]);
    }

    #[test]
    fn maltese_codes_need_a_keyword() {
        assert_eq!(postal("Postcode: VLT 1117 Valletta", &["MT"]), one(10, 18, "VLT 1117"));
        assert_eq!(postal("ISO 9001", &["MT"]), vec![]);
        let found = postal("Postcode: VLT 11170", &["MT"]);
        assert!(found.iter().all(|(_, _, text)| !text.starts_with("VLT")), "{found:?}");
    }

    #[test]
    fn prefixed_five_digit_codes_of_the_added_countries_stand_alone() {
        for (text, code) in [
            ("EE-10111 Tallinn", "EE"),
            ("HR-10000 Zagreb", "HR"),
            ("LT-01100 Vilnius", "LT"),
        ] {
            let span = text.split(' ').next().unwrap();
            let found = postal(text, &[code]);
            assert!(found.contains(&(0, span.len(), span.to_string())), "{text}: {found:?}");
        }
        assert_eq!(postal("LV-1050 Rīga", &["LV"]), one(0, 7, "LV-1050"));
        assert_eq!(postal("LV-1050 Rīga", &["LT"]), vec![]);
    }

    #[test]
    fn ambiguous_prefixes_need_a_keyword() {
        let full = |text: &str, code: &str, span: &str| postal(text, &[code]).iter().any(|m| m.2 == span);
        assert!(!full("IN-110001 Delhi", "IN", "IN-110001"));
        assert!(full("Postal code: IN-110001", "IN", "IN-110001"));
        assert_eq!(postal("Postal code: IN-110001", &["IN"]), one(13, 22, "IN-110001"));
        assert_eq!(postal("NO-0150 Oslo", &["NO"]), vec![]);
        assert_eq!(postal("Postnummer NO-0150", &["NO"]), one(11, 18, "NO-0150"));
        assert_eq!(postal("SE-113 52 Stockholm", &["SE"]), vec![]);
        assert!(!full("ES-28013 Madrid", "ES", "ES-28013"));
        assert!(!full("DE-10115 Berlin", "DE", "DE-10115"));
        assert!(!full("KR-04524 Seoul", "KR", "KR-04524"));
        assert!(full("Postal code: KR-04524 Seoul", "KR", "KR-04524"));
        assert_eq!(postal("AT-1010 Wien", &["AT"]), one(0, 7, "AT-1010"));
    }

    #[test]
    fn keywords_unlock_only_the_requested_countries_of_a_format() {
        assert_eq!(postal("Your PIN 1234", &["AT"]), vec![]);
        assert_eq!(postal("Singapore 2024", &["BE"]), vec![]);
        assert_eq!(postal("Singapore 2024", &["BE", "SG"]), vec![]);
        assert_eq!(postal("CP 1234", &["AT"]), vec![]);
        assert_eq!(postal("CPA 1234", &["AT"]), vec![]);
        assert_eq!(postal("cep 1234", &["AT"]), vec![]);
        assert_eq!(postal("NPA 1234", &["AT"]), vec![]);
        assert_eq!(postal("NPA 1234", &["CH"]), one(4, 8, "1234"));
        assert_eq!(postal("Postcode 1234", &["AT"]), one(9, 13, "1234"));
        assert_eq!(postal("PIN 110001", &["CN"]), vec![]);
        assert_eq!(postal("Singapore 018956", &["IN"]), vec![]);
        assert_eq!(postal("邮编 100000", &["IN"]), vec![]);
    }

    #[test]
    fn dutch_postcode_rejects_units() {
        for text in [
            "Download 2048 MB",
            "Size 4096 KB",
            "Disk 1000 GB",
            "Clock 1200 HZ",
            "Mass 2000 KG",
        ] {
            assert_eq!(postal(text, &["NL"]), vec![], "{text}");
        }
        assert_eq!(postal("Home: 1234 AB", &["NL"]), one(6, 13, "1234 AB"));
    }

    #[test]
    fn dutch_codes_that_read_as_units_or_years_need_a_keyword() {
        assert_eq!(postal("1012 KM Amsterdam", &["NL"]), vec![]);
        assert_eq!(postal("Postcode: 1012 KM", &["NL"]), one(10, 17, "1012 KM"));
        assert_eq!(postal("postcode 1011 CE", &["NL"]), one(9, 16, "1011 CE"));
    }

    #[test]
    fn eircode_without_a_space_needs_a_keyword() {
        assert_eq!(postal("Ref P123456", &["IE"]), vec![]);
        assert_eq!(postal("Ref D02X285", &["IE"]), vec![]);
        assert_eq!(postal("Dublin D02 X285", &["IE"]), one(7, 15, "D02 X285"));
        assert_eq!(postal("Eircode D02X285", &["IE"]), one(8, 15, "D02X285"));
    }

    #[test]
    fn dutch_year_suffixes_need_a_keyword_up_to_the_year_2100() {
        for text in [
            "1999 CE",
            "2100 CE",
            "Home: 1999 CE",
            "Home: 2100 CE",
            "Home: 1200 BC",
            "Home: 2100 AD",
        ] {
            assert_eq!(postal(text, &["NL"]), vec![], "{text}");
        }
        assert_eq!(postal("postcode 1999 CE", &["NL"]), one(9, 16, "1999 CE"));
        assert_eq!(postal("postcode 1200 BC", &["NL"]), one(9, 16, "1200 BC"));
        assert_eq!(postal("Home: 2101 CE", &["NL"]), one(6, 13, "2101 CE"));
        assert_eq!(postal("Home: 2101 BC", &["NL"]), one(6, 13, "2101 BC"));
    }

    #[test]
    fn slovak_prefixed_codes_stand_alone_and_only_for_slovakia() {
        assert_eq!(postal("SK-811 01 Bratislava", &["SK"]), one(0, 9, "SK-811 01"));
        // The bare five digits also read as a ZIP-shaped code; the prefixed span is what matters here.
        assert!(postal("SK-81101 Bratislava", &["SK"]).contains(&(0, 8, "SK-81101".to_string())));
        assert_eq!(postal("SK-811 01 Bratislava", &["CZ"]), vec![]);
        assert_eq!(postal("GR-811 01 Bratislava", &["SK"]), vec![]);
        assert_eq!(postal("CZ-110 00 Praha", &["SK"]), vec![]);
    }
}
