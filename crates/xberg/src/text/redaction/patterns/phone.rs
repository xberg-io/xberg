//! Phone number detection.
//!
//! Matches international E.164 form and North American formats with
//! optional country code, area-code grouping, and common separators
//! (space, dot, hyphen). Length is constrained to 7–15 digits so that
//! generic 4-digit numbers and credit-card chunks are excluded.
//!
//! With `countries` set, each requested country adds its own shape, which
//! catches groupings the general pattern misses (French `01 23 45 67 89`,
//! German `030/12345678`) and checks the calling code and national number
//! length. A national (trunk-prefixed) form must contain a separator so a
//! bare ten-digit identifier is not read as a phone number. With no
//! `countries` nothing is added.

use super::{BorrowedMatch, PatternMatch};
use crate::types::redaction::PiiCategory;
use once_cell::sync::Lazy;
use regex::Regex;

/// A trunk-prefixed span shaped like `dd.mm.yyyy` is a date, not a phone number.
static RE_DATE_SHAPE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\d{2}[./\-]\d{2}[./\-]\d{2,4}$").expect("date shape regex compiles"));

static RE_PHONE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?x)
        \b
        (?:\+\d{1,3}[\s.\-]?)?       # optional country code
        (?:\(?\d{2,4}\)?[\s.\-]?)?   # optional area code (may be parenthesised)
        \d{3,4}[\s.\-]?\d{3,4}       # subscriber digits
        \b
        ",
    )
    .expect("phone regex compiles")
});

struct Country {
    code: &'static str,
    calling_code: &'static str,
    /// Digits of the national number, without trunk prefix.
    digits: (usize, usize),
    /// Whether numbers are dialled nationally behind a leading `0`.
    trunk: bool,
    /// Character class of the first national digit.
    first: &'static str,
}

const COUNTRIES: &[Country] = &[
    Country {
        code: "DE",
        calling_code: "49",
        digits: (7, 11),
        trunk: true,
        first: "1-9",
    },
    Country {
        code: "AT",
        calling_code: "43",
        digits: (7, 12),
        trunk: true,
        first: "1-9",
    },
    Country {
        code: "CH",
        calling_code: "41",
        digits: (9, 9),
        trunk: true,
        first: "1-9",
    },
    Country {
        code: "FR",
        calling_code: "33",
        digits: (9, 9),
        trunk: true,
        first: "1-9",
    },
    Country {
        code: "NL",
        calling_code: "31",
        digits: (9, 9),
        trunk: true,
        first: "1-9",
    },
    Country {
        code: "BE",
        calling_code: "32",
        digits: (8, 9),
        trunk: true,
        first: "1-9",
    },
    Country {
        code: "GB",
        calling_code: "44",
        digits: (9, 10),
        trunk: true,
        first: "1-9",
    },
    Country {
        code: "IE",
        calling_code: "353",
        digits: (7, 9),
        trunk: true,
        first: "1-9",
    },
    Country {
        code: "SE",
        calling_code: "46",
        digits: (7, 9),
        trunk: true,
        first: "1-9",
    },
    Country {
        code: "FI",
        calling_code: "358",
        digits: (6, 10),
        trunk: true,
        first: "1-9",
    },
    Country {
        code: "ES",
        calling_code: "34",
        digits: (9, 9),
        trunk: false,
        first: "5-9",
    },
    Country {
        code: "IT",
        calling_code: "39",
        digits: (6, 11),
        trunk: false,
        first: "0-9",
    },
    Country {
        code: "PL",
        calling_code: "48",
        digits: (9, 9),
        trunk: false,
        first: "1-9",
    },
    Country {
        code: "PT",
        calling_code: "351",
        digits: (9, 9),
        trunk: false,
        first: "2-9",
    },
    Country {
        code: "DK",
        calling_code: "45",
        digits: (8, 8),
        trunk: false,
        first: "2-9",
    },
    Country {
        code: "NO",
        calling_code: "47",
        digits: (8, 8),
        trunk: false,
        first: "2-9",
    },
];

/// One regex per [`COUNTRIES`] entry; group `n` is the national number.
static COUNTRY_REGEXES: Lazy<Vec<Regex>> = Lazy::new(|| {
    COUNTRIES
        .iter()
        .map(|country| {
            let international = format!(r"(?:\+|00){}[ .\-]?(?:\(0\)[ .\-]?)?", country.calling_code);
            let body = format!(
                r"(?P<n>[{}](?:[ .\-/]?[0-9]){{{},{}}})",
                country.first,
                country.digits.0 - 1,
                country.digits.1 - 1
            );
            let pattern = if country.trunk {
                format!(r"(?:{international}|0[ .\-/]?){body}")
            } else {
                format!("{international}{body}")
            };
            Regex::new(&pattern).expect("national phone regex compiles")
        })
        .collect()
});

fn national_number_ok(text: &str, m: &regex::Captures<'_>, country: &Country) -> bool {
    let whole = m.get(0).expect("group 0 always matches");
    let before = text[..whole.start()].chars().next_back();
    let after = text[whole.end()..].chars().next();
    if before.is_some_and(char::is_alphanumeric) || after.is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    let digits = m["n"].chars().filter(char::is_ascii_digit).count();
    if !(country.digits.0..=country.digits.1).contains(&digits) {
        return false;
    }
    let international = whole.as_str().starts_with('+') || whole.as_str().starts_with("00");
    if !international && RE_DATE_SHAPE.is_match(whole.as_str()) {
        return false;
    }
    international || whole.as_str().contains([' ', '.', '-', '/'])
}

/// Find all phone number spans in `text` (international E.164 and North American formats).
pub fn find_all(text: &str) -> Vec<PatternMatch> {
    super::collect_matches(text, &PiiCategory::Phone)
}

pub(super) fn visit_matches<'s, E>(
    text: &'s str,
    countries: &[String],
    candidate: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
    eligible: &mut impl FnMut(BorrowedMatch<'s>) -> Result<(), E>,
) -> Result<(), E> {
    for m in RE_PHONE.find_iter(text) {
        let matched = BorrowedMatch {
            start: m.start(),
            end: m.end(),
            text: &text[m.start()..m.end()],
            detector: None,
        };
        candidate(matched)?;
        let raw = m.as_str();
        let digit_count = raw.chars().filter(|c| c.is_ascii_digit()).count();
        if !(7..=15).contains(&digit_count) {
            continue;
        }
        eligible(matched)?;
    }
    if countries.is_empty() {
        return Ok(());
    }
    for (country, regex) in COUNTRIES.iter().zip(COUNTRY_REGEXES.iter()) {
        if !countries.iter().any(|c| c == country.code) {
            continue;
        }
        for caps in regex.captures_iter(text) {
            let m = caps.get(0).expect("group 0 always matches");
            let matched = BorrowedMatch {
                start: m.start(),
                end: m.end(),
                text: &text[m.start()..m.end()],
                detector: None,
            };
            candidate(matched)?;
            if !national_number_ok(text, &caps, country) {
                continue;
            }
            // The general pattern already reports this exact span.
            if RE_PHONE
                .find(m.as_str())
                .is_some_and(|g| g.start() == 0 && g.end() == m.len())
            {
                continue;
            }
            eligible(matched)?;
        }
    }
    Ok(())
}

/// Full-text passes the requested countries add on top of the general pattern.
pub(crate) fn extra_passes(countries: &[String]) -> usize {
    COUNTRIES
        .iter()
        .filter(|country| countries.iter().any(|c| c == country.code))
        .count()
}

/// Country codes that have a phone table.
pub(crate) fn supported_countries() -> impl Iterator<Item = &'static str> {
    COUNTRIES.iter().map(|c| c.code)
}

#[cfg(test)]
mod tests {
    use crate::text::redaction::patterns::{scan_text, scan_text_in};
    use crate::types::redaction::PiiCategory;

    fn phones(text: &str, countries: &[&str]) -> Vec<(usize, usize, String)> {
        let countries: Vec<String> = countries.iter().map(|c| (*c).to_string()).collect();
        scan_text_in(text, &[PiiCategory::Phone], &countries)
            .expect("supported countries")
            .into_iter()
            .map(|m| {
                assert_eq!(m.category, PiiCategory::Phone);
                (m.start, m.end, m.text)
            })
            .collect()
    }

    #[test]
    fn french_pairs_are_found_only_for_france() {
        let found = phones("Tel: 01 23 45 67 89", &["FR"]);
        assert!(found.contains(&(5, 19, "01 23 45 67 89".to_string())), "{found:?}");
        assert!(!phones("Tel: 01 23 45 67 89", &[]).iter().any(|m| m.0 == 5 && m.1 == 19));
        assert!(
            !phones("Tel: 01 23 45 67 89", &["ES"])
                .iter()
                .any(|m| m.0 == 5 && m.1 == 19)
        );
    }

    #[test]
    fn german_slash_form_is_found() {
        let found = phones("Tel. 030/12345678", &["DE"]);
        assert!(found.contains(&(5, 17, "030/12345678".to_string())), "{found:?}");
    }

    #[test]
    fn international_form_is_validated_against_the_country() {
        let found = phones("Call +33 1 23 45 67 89 now", &["FR"]);
        assert!(found.contains(&(5, 22, "+33 1 23 45 67 89".to_string())), "{found:?}");
        // Eight national digits are not a French number.
        assert!(
            !phones("Call +33 1 23 45 67 8 now", &["FR"])
                .iter()
                .any(|m| m.2.starts_with("+33"))
        );
    }

    #[test]
    fn digit_groups_that_are_not_a_trunk_number_are_not_added() {
        assert_eq!(phones("Ref 12 34 56 78 90", &["FR"]), vec![]);
    }

    #[test]
    fn a_country_code_the_general_pattern_truncates_is_kept_whole() {
        let text = "Call +49 30 12345678 today";
        assert!(!phones(text, &[]).iter().any(|m| m.0 == 5));
        assert!(phones(text, &["DE"]).contains(&(5, 20, "+49 30 12345678".to_string())));
    }

    #[test]
    fn countries_leave_matches_of_other_shapes_unchanged() {
        let text = "Call 555-123-4567 today";
        let plain = phones(text, &[]);
        assert_eq!(plain, vec![(5, 17, "555-123-4567".to_string())]);
        assert_eq!(phones(text, &["DE"]), plain);
    }

    #[test]
    fn trunk_shaped_dates_are_not_phone_numbers() {
        for date in ["01.02.2024", "03/04/2022", "01-01-2020", "01.02.24"] {
            let text = format!("Signed {date} here");
            for country in ["DE", "AT", "SE", "FI", "IE"] {
                assert_eq!(phones(&text, &[country]), vec![], "{date} {country}");
            }
        }
    }

    #[test]
    fn default_scan_has_no_country_specific_phone_matches() {
        let found = scan_text("Tel: 01 23 45 67 89", &[PiiCategory::Phone]);
        assert!(!found.iter().any(|m| m.start == 5 && m.end == 19));
    }
}
