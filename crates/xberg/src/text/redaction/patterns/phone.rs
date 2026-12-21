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

/// A national-form span that starts with `dd.mm.yyyy`, `dd.mm.yy` or `yyyy-mm-dd` is a date (possibly
/// followed by a time), not a phone number. A two-digit year must not run into another separated group,
/// so `01.23.45.67.89` stays a phone number.
static RE_DATE_SHAPE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        // A date anywhere in the span, day and month in either order (`07/22/2015`, `22.07.2015`,
        // `05/15/5016`).
        r"(?:^|[^0-9])\d{1,2}[./\-]\d{1,2}[./\-]\d{4}(?:[^0-9]|$)",
        // `yyyy-mm-dd` at the start, possibly followed by a time.
        r"|^\d{4}-\d{2}-\d{2}",
        // `dd.mm.yy` that does not run into another separated group.
        r"|^\d{2}[./\-]\d{2}[./\-]\d{2}(?:[^./\-0-9]|$)",
    ))
    .expect("date shape regex compiles")
});

/// `09/2018`, `08/2013 09/17`: a month and a four-digit year inside the span.
static RE_MONTH_YEAR: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?:^|[^0-9])\d{1,2}/(?:19|20)\d{2}(?:[^0-9]|$)").expect("month year regex compiles"));

/// The grouping of a North American national number: `(212) 555-1234`, `212-555-1234`,
/// optionally behind `1-`. Any other 10-digit run (a decimal list, an ISBN) is not a phone number.
static RE_NANP_SHAPE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(?:1[ .\-])?(?:\([2-9]\d{2}\)[ .\-]?|[2-9]\d{2}[ .\-])\d{3}[ .\-]\d{4}$")
        .expect("nanp shape regex compiles")
});

/// `(1975) 493-495` or `1975 493-495`: a year followed by a page range, not a phone number.
static RE_YEAR_PAGE_RANGE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\(?\d{4}\)?\s+\d{1,4}-\d{1,4}$").expect("year page range regex compiles"));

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
    /// Character class of the first national digit.
    first: &'static str,
    /// Regex that opens the national (non-international) form; empty when the
    /// country is matched in its international form only.
    national: &'static str,
    /// Whether the area code may be parenthesised.
    paren: bool,
    /// North American Numbering Plan: the exchange's first digit is 2-9 too.
    nanp: bool,
}

const TRUNK_0: &str = r"0[ .\-/]?";
const TRUNK_06: &str = r"06[ .\-/]?";
const PAREN_OPEN: &str = r"\(";
const NANP_OPEN: &str = r"(?:1[ .\-]?)?\(?";

const COUNTRIES: &[Country] = &[
    Country {
        code: "DE",
        calling_code: "49",
        digits: (7, 11),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "AT",
        calling_code: "43",
        digits: (7, 12),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "CH",
        calling_code: "41",
        digits: (9, 9),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "FR",
        calling_code: "33",
        digits: (9, 9),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "NL",
        calling_code: "31",
        digits: (9, 9),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "BE",
        calling_code: "32",
        digits: (8, 9),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "GB",
        calling_code: "44",
        digits: (9, 10),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "IE",
        calling_code: "353",
        digits: (7, 9),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "SE",
        calling_code: "46",
        digits: (7, 9),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "FI",
        calling_code: "358",
        digits: (6, 10),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "ES",
        calling_code: "34",
        digits: (9, 9),
        first: "5-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "IT",
        calling_code: "39",
        digits: (6, 11),
        first: "0-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "PL",
        calling_code: "48",
        digits: (9, 9),
        first: "1-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "PT",
        calling_code: "351",
        digits: (9, 9),
        first: "2-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "DK",
        calling_code: "45",
        digits: (8, 8),
        first: "2-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "NO",
        calling_code: "47",
        digits: (8, 8),
        first: "2-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "AR",
        calling_code: "54",
        digits: (10, 11),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "AU",
        calling_code: "61",
        digits: (9, 9),
        first: "2-478",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "BG",
        calling_code: "359",
        digits: (8, 9),
        first: "2-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "BR",
        calling_code: "55",
        digits: (10, 11),
        first: "1-9",
        national: PAREN_OPEN,
        paren: true,
        nanp: false,
    },
    Country {
        code: "CA",
        calling_code: "1",
        digits: (10, 10),
        first: "2-9",
        national: NANP_OPEN,
        paren: true,
        nanp: true,
    },
    Country {
        code: "CL",
        calling_code: "56",
        digits: (9, 9),
        first: "2-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "CN",
        calling_code: "86",
        digits: (10, 11),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "CO",
        calling_code: "57",
        digits: (10, 10),
        first: "36",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "CY",
        calling_code: "357",
        digits: (8, 8),
        first: "29",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "CZ",
        calling_code: "420",
        digits: (9, 9),
        first: "2-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "EE",
        calling_code: "372",
        digits: (7, 8),
        first: "3-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "GR",
        calling_code: "30",
        digits: (10, 10),
        first: "26",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "HK",
        calling_code: "852",
        digits: (8, 8),
        first: "2-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "HR",
        calling_code: "385",
        digits: (8, 9),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "HU",
        calling_code: "36",
        digits: (8, 9),
        first: "1-9",
        national: TRUNK_06,
        paren: false,
        nanp: false,
    },
    Country {
        code: "IL",
        calling_code: "972",
        digits: (8, 9),
        first: "2-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "IN",
        calling_code: "91",
        digits: (10, 10),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "JP",
        calling_code: "81",
        digits: (9, 10),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "KR",
        calling_code: "82",
        digits: (8, 10),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "LT",
        calling_code: "370",
        digits: (8, 8),
        first: "3-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "LU",
        calling_code: "352",
        digits: (6, 9),
        first: "2-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "LV",
        calling_code: "371",
        digits: (8, 8),
        first: "2-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "MT",
        calling_code: "356",
        digits: (8, 8),
        first: "279",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "MX",
        calling_code: "52",
        digits: (10, 10),
        first: "1-9",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "NZ",
        calling_code: "64",
        digits: (8, 10),
        first: "2-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "RO",
        calling_code: "40",
        digits: (9, 9),
        first: "237",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "SG",
        calling_code: "65",
        digits: (8, 8),
        first: "3689",
        national: "",
        paren: false,
        nanp: false,
    },
    Country {
        code: "SI",
        calling_code: "386",
        digits: (8, 8),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "SK",
        calling_code: "421",
        digits: (9, 9),
        first: "2-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "TR",
        calling_code: "90",
        digits: (10, 10),
        first: "2-5",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "TW",
        calling_code: "886",
        digits: (8, 9),
        first: "2-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
    Country {
        code: "US",
        calling_code: "1",
        digits: (10, 10),
        first: "2-9",
        national: NANP_OPEN,
        paren: true,
        nanp: true,
    },
    Country {
        code: "ZA",
        calling_code: "27",
        digits: (9, 9),
        first: "1-9",
        national: TRUNK_0,
        paren: false,
        nanp: false,
    },
];

/// One regex per [`COUNTRIES`] entry; group `n` is the national number.
static COUNTRY_REGEXES: Lazy<Vec<Regex>> = Lazy::new(|| {
    COUNTRIES
        .iter()
        .map(|country| {
            let sep = if country.paren { r"\)?[ .\-/]?" } else { r"[ .\-/]?" };
            let open = if country.paren { r"\(?" } else { "" };
            let international = format!(r"(?:\+|00){}[ .\-]?(?:\(0\)[ .\-]?)?{open}", country.calling_code);
            let body = format!(
                r"(?P<n>[{}](?:{sep}[0-9]){{{},{}}})",
                country.first,
                country.digits.0 - 1,
                country.digits.1 - 1
            );
            let pattern = if country.national.is_empty() {
                format!("{international}{body}")
            } else {
                format!(r"(?:{international}|{}){body}", country.national)
            };
            Regex::new(&pattern).expect("national phone regex compiles")
        })
        .collect()
});

/// `0.948921`: a leading zero, one dot and digits only.
fn is_decimal_fraction(span: &str) -> bool {
    span.strip_prefix("0.")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// A hyphen-grouped book number (`0-323-04404-2`, `020-03631-1`): three or more digit groups of
/// hyphens only, the last a single digit or `X` as an ISBN check character is.
fn is_isbn10(span: &str) -> bool {
    let groups: Vec<&str> = span.split('-').collect();
    let (Some(last), body) = (groups.last(), &groups[..groups.len() - 1]) else {
        return false;
    };
    groups.len() >= 3
        && !span.contains(' ')
        && last.len() == 1
        && last.bytes().all(|b| b.is_ascii_digit() || b == b'X')
        && body
            .iter()
            .all(|g| !g.is_empty() && g.bytes().all(|b| b.is_ascii_digit()))
}

/// A span that is only a piece of a larger numeric token: the tail of an ISBN, DOI or decimal,
/// an exponent tail, a single-digit list or a `(1975) 493-495` page range.
fn fragment_or_non_phone(text: &str, start: usize, end: usize, whole: &str, international: bool, nanp: bool) -> bool {
    if is_single_digit_list(whole) || RE_YEAR_PAGE_RANGE.is_match(whole) {
        return true;
    }
    let before: Vec<char> = text[..start].chars().rev().take(2).collect();
    let after: Vec<char> = text[end..].chars().take(2).collect();
    has_separator_digit_after(&after, whole)
        || is_exponent_tail(&before)
        || has_separator_digit_before(&before, whole)
        || (!international && !nanp && has_mixed_decimal_separators(whole))
}

fn has_separator_digit_after(after: &[char], whole: &str) -> bool {
    let separator = after.first().is_some_and(|c| matches!(c, '.' | '-' | '/'));
    let digit = after.get(1).is_some_and(|c| c.is_ascii_digit());
    // A North American number keeps its whole base span when a numeric extension follows it.
    separator && digit && !RE_NANP_SHAPE.is_match(whole)
}

fn is_exponent_tail(before: &[char]) -> bool {
    matches!(before, ['+' | '-', 'E' | 'e'])
}

fn has_separator_digit_before(before: &[char], whole: &str) -> bool {
    let [sep, digit] = before else {
        return false;
    };
    if !matches!(sep, '.' | '-' | '/') || !digit.is_ascii_digit() {
        return false;
    }
    // `1-800-690-6903` and `+1-539-402-0259` keep a one-digit `1-` prefix only when the
    // remaining span is a North American number, so an ISBN group `1-14-303595` is still rejected.
    !(*sep == '-' && *digit == '1' && RE_NANP_SHAPE.is_match(whole))
}

fn has_mixed_decimal_separators(whole: &str) -> bool {
    whole.contains('.') && whole.contains([' ', '-', '/'])
}

/// `(4) 3 2 1 1 2 1 1 1 1 1`: a list of single-digit numbers, not a phone number.
fn is_single_digit_list(span: &str) -> bool {
    let runs: Vec<&str> = span
        .split(|c: char| !c.is_ascii_digit())
        .filter(|run| !run.is_empty())
        .collect();
    runs.len() >= 5 && runs.iter().all(|run| run.len() == 1)
}

fn rejects_national_shape(span: &str) -> bool {
    RE_DATE_SHAPE.is_match(span) || is_decimal_fraction(span) || is_isbn10(span) || RE_MONTH_YEAR.is_match(span)
}

fn national_number_ok(text: &str, m: &regex::Captures<'_>, country: &Country) -> bool {
    let whole = m.get(0).expect("group 0 always matches");
    let before = text[..whole.start()].chars().next_back();
    let after = text[whole.end()..].chars().next();
    let international = whole.as_str().starts_with('+') || whole.as_str().starts_with("00");
    if before.is_some_and(char::is_alphanumeric)
        || after.is_some_and(|c| c.is_ascii_digit())
        || fragment_or_non_phone(
            text,
            whole.start(),
            whole.end(),
            whole.as_str(),
            international,
            country.nanp,
        )
    {
        return false;
    }
    let digits = m["n"].chars().filter(char::is_ascii_digit).count();
    if !(country.digits.0..=country.digits.1).contains(&digits) {
        return false;
    }
    if country.nanp
        && !m["n"]
            .chars()
            .filter(char::is_ascii_digit)
            .nth(3)
            .is_some_and(|d| d >= '2')
    {
        return false;
    }
    if country.nanp && !international && !RE_NANP_SHAPE.is_match(whole.as_str()) {
        return false;
    }
    if !international && rejects_national_shape(whole.as_str()) {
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
        let international = raw.starts_with('+') || raw.starts_with("00");
        let nanp = RE_NANP_SHAPE.is_match(raw);
        if !(7..=15).contains(&digit_count) || fragment_or_non_phone(text, m.start(), m.end(), raw, international, nanp)
        {
            continue;
        }
        eligible(matched)?;
    }
    if countries.is_empty() {
        return Ok(());
    }
    for index in requested_indices(countries) {
        let (country, regex) = (&COUNTRIES[index], &COUNTRY_REGEXES[index]);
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

/// Indices into [`COUNTRIES`] of the requested countries. The NANP entries (US, CA) share one
/// regex, so only the first requested one runs and a number is not reported twice.
fn requested_indices(countries: &[String]) -> impl Iterator<Item = usize> + '_ {
    let mut nanp_done = false;
    COUNTRIES.iter().enumerate().filter_map(move |(index, country)| {
        if !countries.iter().any(|c| c == country.code) {
            return None;
        }
        if country.nanp {
            if nanp_done {
                return None;
            }
            nanp_done = true;
        }
        Some(index)
    })
}

/// Full-text passes the requested countries add on top of the general pattern.
pub(crate) fn extra_passes(countries: &[String]) -> usize {
    requested_indices(countries).count()
}

/// Country codes that have a phone table.
pub(crate) fn supported_countries() -> impl Iterator<Item = &'static str> {
    COUNTRIES.iter().map(|c| c.code)
}

#[cfg(test)]
mod tests {
    use crate::text::redaction::patterns::{BorrowedMatch, scan_text, scan_text_in};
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
    fn dates_followed_by_a_time_are_not_phone_numbers() {
        for text in [
            "Signed 01.02.2024 12:30",
            "Signed 03/04/2022 14.30",
            "Logged 2024-05-27 13:00",
        ] {
            for country in ["DE", "AT", "US"] {
                assert_eq!(phones(text, &[country]), vec![], "{text} {country}");
            }
        }
    }

    #[test]
    fn dotted_french_numbers_are_not_mistaken_for_dates() {
        let found = phones("Tel: 01.23.45.67.89.", &["FR"]);
        assert!(found.contains(&(5, 19, "01.23.45.67.89".to_string())), "{found:?}");
    }

    fn eligible_spans(text: &str, countries: &[&str]) -> Vec<(usize, usize)> {
        let countries: Vec<String> = countries.iter().map(|c| (*c).to_string()).collect();
        let mut spans = Vec::new();
        super::visit_matches(
            text,
            &countries,
            &mut |_: BorrowedMatch<'_>| Ok::<(), ()>(()),
            &mut |m: BorrowedMatch<'_>| {
                spans.push((m.start, m.end));
                Ok::<(), ()>(())
            },
        )
        .expect("visitor never fails");
        spans
    }

    #[test]
    fn us_and_ca_together_report_a_number_once() {
        let text = "Tel: (416) 555-0199.";
        let both = eligible_spans(text, &["US", "CA"]);
        assert_eq!(both.iter().filter(|s| **s == (5, 19)).count(), 1, "{both:?}");
        assert_eq!(both, eligible_spans(text, &["US"]));
        assert_eq!(super::extra_passes(&["US".to_string(), "CA".to_string()]), 1);
        assert_eq!(super::extra_passes(&["CA".to_string()]), 1);
    }

    #[test]
    fn trunk_shaped_dates_are_not_phone_numbers() {
        for date in ["01.02.2024", "03/04/2022", "01-01-2020", "01.02.24 12"] {
            let text = format!("Signed {date} here");
            for country in ["DE", "AT", "SE", "FI", "IE"] {
                assert_eq!(phones(&text, &[country]), vec![], "{date} {country}");
            }
        }
    }

    #[test]
    fn day_and_month_ranges_keep_hyphenated_numbers_out_of_the_date_shape() {
        for text in ["p 0.99783631 x", "p 0.9978363 x", "p 0.997836312 x"] {
            for country in ["BG", "HR", "IL", "KR", "TW", "SI", "SK", "NZ", "ZA", "IN", "JP"] {
                let found = phones(text, &[country]);
                assert!(
                    found.iter().all(|m| !m.2.starts_with("0.")),
                    "{text} {country}: {found:?}"
                );
            }
        }
        for text in [
            "isbn 0-323-04404-2 x",
            "isbn 0-643-06511-6 x",
            "isbn 020-03631-1 x",
            "val 0.948921 x",
            "on 09/2018 10 x",
            "08/2013 09/17",
        ] {
            for country in ["DE", "AT", "FR", "GB", "IL", "IN", "JP", "NZ"] {
                assert_eq!(phones(text, &[country]), vec![], "{text} {country}");
            }
        }
        for text in [
            "x 0.2606 0.3528 y",
            "0.870 0.840 0.810",
            "06105/10.21105",
            "027 1.012 0.995 1",
        ] {
            for country in ["DE", "AT", "FR", "GB", "IL", "IN", "JP"] {
                assert_eq!(phones(text, &[country]), vec![], "{text} {country}");
            }
        }
        assert_eq!(phones("Filed 07/22/2015 here", &["DE"]), vec![]);
        assert_eq!(phones("Filed 09/16/2015 here", &["AT"]), vec![]);
        for text in [
            "x 590.89 460.25 y",
            "ISBN 978-84-87334",
            "ids 36640/36640 ok",
            "590.89 460.25",
        ] {
            assert_eq!(phones(text, &["US"]), vec![], "{text}");
            assert_eq!(phones(text, &["CA"]), vec![], "{text}");
        }
        assert!(!super::RE_DATE_SHAPE.is_match("06-30-1234567"));
        assert!(!super::RE_DATE_SHAPE.is_match("06-12-345678"));
        assert!(super::RE_DATE_SHAPE.is_match("01.23.4567"));
        assert!(super::RE_DATE_SHAPE.is_match("30.06.2024 12:00"));
        assert!(super::RE_DATE_SHAPE.is_match("07/22/2015"));
        assert!(super::RE_DATE_SHAPE.is_match("0 7/22/2015"));
    }

    /// `(country, international form, national form)`; an empty national form
    /// means the country is matched in its international form only.
    const POSITIVE: &[(&str, &str, &str)] = &[
        ("AR", "+54 11 4123-4567", "011 4123-4567"),
        ("AT", "+43 1 23456789", "01 23456789"),
        ("AU", "+61 2 1234 5678", "0412 345 678"),
        ("BE", "+32 2 123 45 67", "02 123 45 67"),
        ("BG", "+359 2 123 4567", "02 123 4567"),
        ("BR", "+55 11 91234-5678", "(11) 91234-5678"),
        ("CA", "+1 416-555-0199", "(416) 555-0199"),
        ("CH", "+41 44 123 45 67", "044 123 45 67"),
        ("CL", "+56 9 1234 5678", ""),
        ("CN", "+86 138 0013 8000", "010-12345678"),
        ("CO", "+57 301 234 5678", ""),
        ("CY", "+357 22 123456", ""),
        ("CZ", "+420 601 123 456", ""),
        ("DE", "+49 30 12345678", "030/12345678"),
        ("DK", "+45 32 12 34 56", ""),
        ("EE", "+372 5123 4567", ""),
        ("ES", "+34 612 345 678", ""),
        ("FI", "+358 9 1234 5678", "09 1234 5678"),
        ("FR", "+33 1 23 45 67 89", "01 23 45 67 89"),
        ("GB", "+44 20 7123 4567", "020 7123 4567"),
        ("GR", "+30 21 0123 4567", ""),
        ("HK", "+852 2123 4567", ""),
        ("HR", "+385 1 234 5678", "01 234 5678"),
        ("HU", "+36 20 123 4567", "06 20 123 4567"),
        ("IE", "+353 1 234 5678", "01 234 5678"),
        ("IL", "+972 2 123 4567", "02-123-4567"),
        ("IN", "+91 98765 43210", "098765 43210"),
        ("IT", "+39 06 1234 5678", ""),
        ("JP", "+81 3 1234 5678", "090-1234-5678"),
        ("KR", "+82 2 1234 5678", "02-1234-5678"),
        ("LT", "+370 612 34567", ""),
        ("LU", "+352 621 123 456", ""),
        ("LV", "+371 2123 4567", ""),
        ("MT", "+356 2123 4567", ""),
        ("MX", "+52 55 1234 5678", ""),
        ("NL", "+31 20 123 4567", "020 123 4567"),
        ("NO", "+47 22 12 34 56", ""),
        ("NZ", "+64 9 123 4567", "021 123 4567"),
        ("PL", "+48 123 456 789", ""),
        ("PT", "+351 912 345 678", ""),
        ("RO", "+40 21 123 4567", "021 123 4567"),
        ("SE", "+46 8 123 45 67", "08 123 45 67"),
        ("SG", "+65 6123 4567", ""),
        ("SI", "+386 1 234 5678", "01 234 5678"),
        ("SK", "+421 2 1234 5678", "02/1234 5678"),
        ("TR", "+90 212 345 6789", "0212 345 6789"),
        ("TW", "+886 2 1234 5678", "02-1234-5678"),
        ("US", "+1 212-555-1234", "1-212-555-1234"),
        ("ZA", "+27 21 123 4567", "021 123 4567"),
    ];

    fn assert_found(country: &str, number: &str) {
        let text = format!("Tel: {number}.");
        let found = phones(&text, &[country]);
        assert!(
            found.contains(&(5, 5 + number.len(), number.to_string())),
            "{country} {number}: {found:?}"
        );
    }

    /// The country adds nothing beyond the general pattern for `text`.
    fn assert_country_adds_nothing(country: &str, text: &str) {
        assert_eq!(phones(text, &[country]), phones(text, &[]), "{country}: {text}");
    }

    #[test]
    fn each_added_country_matches_its_international_and_national_forms() {
        for (country, international, national) in POSITIVE {
            assert_found(country, international);
            if !national.is_empty() {
                assert_found(country, national);
            }
        }
    }

    #[test]
    fn every_phone_country_has_a_positive_case() {
        let covered: Vec<&str> = POSITIVE.iter().map(|p| p.0).collect();
        for code in super::supported_countries() {
            assert!(covered.contains(&code), "{code} has no phone test");
        }
    }

    #[test]
    fn countries_without_a_national_form_only_match_behind_a_calling_code() {
        for (country, text) in [
            ("ES", "Tel: 6 12 34 56 78"),
            ("PL", "Tel: 512/345/678"),
            ("IT", "Tel: 612/345/678"),
            ("PT", "Tel: 612/345/678"),
        ] {
            assert_country_adds_nothing(country, text);
        }
    }

    #[test]
    fn a_number_one_digit_longer_than_its_country_allows_is_not_added() {
        for (country, text) in [
            ("BR", "Tel: +55 11 91234-56789"),
            ("HU", "Tel: +36 20 123 45678"),
            ("JP", "Tel: +81 3 1234 567890"),
        ] {
            assert_country_adds_nothing(country, text);
        }
    }

    #[test]
    fn international_numbers_of_the_wrong_length_or_with_adjacent_digits_are_not_added() {
        for (country, international, _) in POSITIVE {
            // One digit more than any national number of the country can carry.
            let too_long = format!("Tel: {international}1234567");
            assert_country_adds_nothing(country, &too_long);
            // A digit run glued to the end of the number.
            let glued = format!("Tel: {international}99999");
            assert_country_adds_nothing(country, &glued);
        }
    }

    #[test]
    fn national_forms_need_a_separator_and_reject_dates() {
        for (country, _, national) in POSITIVE.iter().filter(|p| !p.2.is_empty()) {
            let bare: String = national.chars().filter(char::is_ascii_digit).collect();
            assert_country_adds_nothing(country, &format!("Ref {bare}"));
            for date in ["01.02.2024", "03/04/2022", "01-01-2020", "2024-01-02"] {
                assert_country_adds_nothing(country, &format!("Signed {date} here"));
            }
        }
    }

    #[test]
    fn north_american_numbers_need_area_and_exchange_codes_starting_two_to_nine() {
        for country in ["US", "CA"] {
            for text in [
                "Tel: (123) 456-7890",
                "Tel: (212) 155-1234",
                "Tel: +1 012-555-1234",
                "Tel: +1 112-555-1234",
                "Tel: 212 555 123",
            ] {
                assert_country_adds_nothing(country, text);
            }
        }
    }

    #[test]
    fn a_calling_code_of_another_country_is_not_added() {
        assert_country_adds_nothing("JP", "Tel: +82 2 1234 5678");
        assert_country_adds_nothing("HU", "Tel: +385 1 234 5678");
    }

    #[test]
    fn default_scan_has_no_country_specific_phone_matches() {
        let found = scan_text("Tel: 01 23 45 67 89", &[PiiCategory::Phone]);
        assert!(!found.iter().any(|m| m.start == 5 && m.end == 19));
    }

    #[test]
    fn phone_spans_do_not_take_the_tail_of_an_isbn_doi_decimal_or_number_list() {
        let countries = ["DE", "AT", "US", "CA", "BR", "FR", "NL", "GB", "ES", "JP"];
        for text in [
            r#"href="/wiki/Special:BookSources/978-0-19-861009-0""#,
            "0-14-303595-9 LEONARDO DA VINCI",
            "DOI: 10.1186/s13100-019-0157-4",
            "array([0.34545455, 0.34545455])",
            "is~$0.6931472$.",
            "p 0.99783631 x",
            "GER 1010 (4) 3 2 1 1 2 1 1 1 1 1 Valentin Müller M 14 BYC 13,0",
            "10 0.0382 0.0086 −0.5356 1.24E-05 246.080 0.0919",
            "Pacific J. 59 (1975) 493-495.",
            "Pacific J. 59 1975 493-495.",
            "Signed 05/15/5016 here",
            "1-14-303595",
            "by mx.google.com with ESMTP id u26si1613471mug.4.2008.07.15.23.24.08;",
        ] {
            assert_eq!(phones(text, &countries), vec![], "{text}");
            for country in countries {
                assert_eq!(phones(text, &[country]), vec![], "{text} {country}");
            }
        }
    }

    #[test]
    fn real_north_american_numbers_still_match_whole() {
        for text in ["Tel: (516) 941-3737", "Tel: +1-539-402-0259", "Tel: 1-800-690-6903"] {
            let found = phones(text, &["US"]);
            let number = text.strip_prefix("Tel: ").expect("prefix");
            assert!(
                found.contains(&(5, 5 + number.len(), number.to_string())),
                "{text}: {found:?}"
            );
        }
    }

    #[test]
    fn international_numbers_with_mixed_dots_and_spaces_are_kept_whole() {
        assert_found("GB", "+44 20.7946.0958");
        assert_found("DE", "+49 30.1234567");
    }

    #[test]
    fn a_north_american_number_keeps_a_numeric_extension_suffix() {
        for (text, number) in [
            ("Tel: 212-555-1234-123", "212-555-1234"),
            ("Tel: (212) 555-1234-123", "(212) 555-1234"),
        ] {
            let found = phones(text, &["US"]);
            assert!(
                found.contains(&(5, 5 + number.len(), number.to_string())),
                "{text}: {found:?}"
            );
        }
    }
}
