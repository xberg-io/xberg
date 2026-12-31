//! Normalisation of document dates to RFC 3339.
//!
//! `Metadata::created_at` and `modified_at` hold a full RFC 3339 timestamp or nothing. Source
//! text that names no calendar day (a bare year, a month, `\today`, free text, an ambiguous
//! `01/02/2024`) is not a date here; callers keep it under
//! [`SOURCE_DATE`](crate::types::metadata_keys::SOURCE_DATE) or
//! [`SOURCE_MODIFIED_DATE`](crate::types::metadata_keys::SOURCE_MODIFIED_DATE).
//!
//! A date without a time is written as midnight, and a time without a zone is read as UTC.
//!
//! Dependency-free because every feature set compiles `utils`.

/// 100-nanosecond intervals between 1601-01-01 and the Unix epoch.
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

const MONTHS: [&str; 12] = [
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
];

const WEEKDAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

#[derive(Default)]
struct DateTime<'a> {
    year: u32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    fraction: &'a str,
    /// Minutes east of UTC; `None` is written as `Z`.
    offset: Option<i32>,
}

impl DateTime<'_> {
    fn to_rfc3339(&self) -> Option<String> {
        let Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
            fraction,
            offset,
        } = *self;
        let valid = (1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=days_in_month(year, month)).contains(&day)
            && hour <= 23
            && minute <= 59
            && second <= 60;
        if !valid {
            return None;
        }
        let mut text = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}");
        if !fraction.is_empty() {
            text.push('.');
            text.push_str(fraction);
        }
        match offset {
            None => text.push('Z'),
            Some(minutes) => {
                let sign = if minutes < 0 { '-' } else { '+' };
                let minutes = minutes.unsigned_abs();
                text.push_str(&format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60));
            }
        }
        Some(text)
    }
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => 29,
        2 => 28,
        _ => 31,
    }
}

/// The RFC 3339 form of a date written in a document, or `None` when `raw` is not a date.
///
/// Reads RFC 3339 and ISO 8601 calendar dates (also with `/` or EXIF `:` separators and the
/// compact `YYYYMMDD[.HHMMSS]` form), PDF `D:` dates, RFC 2822 and written-out English dates.
// Callers are feature-gated, so a narrow build compiles this with no users. ~keep
#[allow(dead_code)]
pub(crate) fn normalize_document_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Some(pdf) = raw.strip_prefix("D:") {
        return parse_pdf(pdf);
    }
    if raw.bytes().take(4).filter(u8::is_ascii_digit).count() == 4 {
        parse_year_first(raw)
    } else {
        parse_written(raw)
    }
}

/// A Windows `FILETIME` as an RFC 3339 UTC timestamp with its fractional seconds.
///
/// `None` for zero (unset), for a time before the Unix epoch and for a year past 9999.
#[allow(dead_code)]
pub(crate) fn filetime_to_rfc3339(filetime: u64) -> Option<String> {
    let since_epoch = filetime.checked_sub(FILETIME_UNIX_EPOCH)?;
    let seconds = since_epoch / 10_000_000;
    let (year, month, day) = civil_from_days(seconds / 86_400);
    let time = (seconds % 86_400) as u32;
    let remainder = since_epoch % 10_000_000;
    let mut fraction = format!("{remainder:07}");
    while fraction.ends_with('0') {
        fraction.pop();
    }
    DateTime {
        year: u32::try_from(year).ok()?,
        month,
        day,
        hour: time / 3600,
        minute: time % 3600 / 60,
        second: time % 60,
        fraction: &fraction,
        ..Default::default()
    }
    .to_rfc3339()
}

/// The year, month and day of a day on or after 1970-01-01.
fn civil_from_days(days: u64) -> (u64, u32, u32) {
    let (year, month, day) = civil_from_unix_days(days.cast_signed());
    (year.cast_unsigned(), month, day)
}

/// Howard Hinnant's `civil_from_days`, for days since 1970-01-01, which may be negative.
pub(crate) fn civil_from_unix_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Split `text` after exactly `count` leading ASCII digits.
fn digits(text: &str, count: usize) -> Option<(u32, &str)> {
    let head = text.get(..count)?;
    if !head.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((head.parse().ok()?, &text[count..]))
}

fn parse_pdf(text: &str) -> Option<String> {
    let (year, rest) = digits(text, 4)?;
    let (month, rest) = digits(rest, 2)?;
    let (day, mut rest) = digits(rest, 2)?;
    let mut date = DateTime {
        year,
        month,
        day,
        ..Default::default()
    };
    if let Some((hour, after)) = digits(rest, 2) {
        date.hour = hour;
        rest = after;
        if let Some((minute, after)) = digits(rest, 2) {
            date.minute = minute;
            rest = after;
            if let Some((second, after)) = digits(rest, 2) {
                date.second = second;
                rest = after;
            }
        }
    }
    let zone: String = rest.chars().filter(|c| *c != '\'').collect();
    // `Z00'00'` is a common spelling of UTC. ~keep
    if !matches!(zone.as_str(), "" | "Z" | "Z0000") {
        date.offset = Some(numeric_offset(&zone)?);
    }
    date.to_rfc3339()
}

fn parse_year_first(raw: &str) -> Option<String> {
    let (year, rest) = digits(raw, 4)?;
    let separator = rest.chars().next()?;
    let (month, day, mut rest) = if matches!(separator, '-' | '/' | ':') {
        let (month, rest) = one_or_two_digits(&rest[1..])?;
        let (day, rest) = one_or_two_digits(rest.strip_prefix(separator)?)?;
        (month, day, rest)
    } else {
        let (month, rest) = digits(rest, 2)?;
        let (day, rest) = digits(rest, 2)?;
        (month, day, rest)
    };
    let mut date = DateTime {
        year,
        month,
        day,
        ..Default::default()
    };
    if let Some(time) = rest.strip_prefix(['T', 't', ' ', '.'])
        && let Some((hour, after)) = digits(time.trim_start(), 2)
    {
        date.hour = hour;
        rest = if let Some(after) = after.strip_prefix(':') {
            let (minute, mut after) = digits(after, 2)?;
            date.minute = minute;
            if let Some(seconds) = after.strip_prefix(':') {
                let (second, tail) = digits(seconds, 2)?;
                date.second = second;
                after = tail;
            }
            after
        } else {
            let (minute, after) = digits(after, 2)?;
            date.minute = minute;
            match digits(after, 2) {
                Some((second, tail)) => {
                    date.second = second;
                    tail
                }
                None => after,
            }
        };
        if let Some(fraction) = rest.strip_prefix(['.', ',']) {
            let length = fraction.bytes().take_while(u8::is_ascii_digit).count();
            if length == 0 {
                return None;
            }
            (date.fraction, rest) = fraction.split_at(length);
        }
    }
    let zone = rest.trim();
    if !matches!(zone, "" | "Z" | "z") {
        date.offset = Some(named_or_numeric_offset(zone)?);
    }
    date.to_rfc3339()
}

fn one_or_two_digits(text: &str) -> Option<(u32, &str)> {
    digits(text, 2).or_else(|| digits(text, 1))
}

/// `+HH:MM`, `+HHMM` or `+HH`, as minutes east of UTC.
fn numeric_offset(zone: &str) -> Option<i32> {
    let (sign, rest) = match zone.split_at_checked(1)? {
        ("+", rest) => (1, rest),
        ("-", rest) => (-1, rest),
        _ => return None,
    };
    let (hours, rest) = digits(rest, 2)?;
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    let minutes = if rest.is_empty() {
        0
    } else {
        let (minutes, tail) = digits(rest, 2)?;
        if !tail.is_empty() {
            return None;
        }
        minutes
    };
    (hours <= 23 && minutes <= 59).then(|| sign * (hours * 60 + minutes) as i32)
}

/// A numeric offset or one of the RFC 2822 zone names.
fn named_or_numeric_offset(zone: &str) -> Option<i32> {
    let hours = match zone {
        "GMT" | "UT" | "UTC" => 0,
        "EDT" => -4,
        "EST" | "CDT" => -5,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        _ => return numeric_offset(zone),
    };
    Some(hours * 60)
}

/// The number of the month `word` names, in full or as its first three letters.
fn month_number(word: &str) -> Option<u32> {
    let word = word.trim_end_matches('.').to_ascii_lowercase();
    MONTHS
        .iter()
        .position(|month| {
            *month == word || month.get(..3) == Some(word.as_str()) || (word == "sept" && *month == "september")
        })
        .map(|index| index as u32 + 1)
}

fn day_number(word: &str) -> Option<u32> {
    let length = word.bytes().take_while(u8::is_ascii_digit).count();
    let (number, suffix) = word.split_at(length);
    if !(1..=2).contains(&length) || !matches!(suffix, "" | "." | "st" | "nd" | "rd" | "th") {
        return None;
    }
    number.parse().ok()
}

/// `text` without the parenthesised comment RFC 2822 allows after the zone, as in
/// `+0000 (UTC)`. Comments may nest; unbalanced parentheses are left in place.
fn without_trailing_comment(text: &str) -> &str {
    if !text.ends_with(')') {
        return text;
    }
    let mut depth = 0usize;
    for (index, byte) in text.bytes().enumerate().rev() {
        match byte {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    return &text[..index];
                }
            }
            _ => {}
        }
    }
    text
}

/// RFC 2822 (`Fri, 15 Mar 2024 10:30:00 +0100`) and `March 15, 2024`.
fn parse_written(raw: &str) -> Option<String> {
    let mut words = without_trailing_comment(raw)
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|word| !word.is_empty())
        .peekable();
    words.next_if(|word| {
        let word = word.trim_end_matches('.').to_ascii_lowercase();
        WEEKDAYS
            .iter()
            .any(|day| *day == word || day.get(..3) == Some(word.as_str()))
    });
    let first = words.next()?;
    let second = words.next()?;
    let (month, day) = match month_number(first) {
        Some(month) => (month, day_number(second)?),
        None => (month_number(second)?, day_number(first)?),
    };
    let (year, tail) = digits(words.next()?, 4)?;
    if !tail.is_empty() {
        return None;
    }
    let mut date = DateTime {
        year,
        month,
        day,
        ..Default::default()
    };
    if let Some(time) = words.next() {
        let fields = time
            .split(':')
            .map(|field| match one_or_two_digits(field)? {
                (value, "") => Some(value),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        (date.hour, date.minute, date.second) = match fields[..] {
            [hour, minute] => (hour, minute, 0),
            [hour, minute, second] => (hour, minute, second),
            _ => return None,
        };
    }
    if let Some(zone) = words.next() {
        date.offset = Some(named_or_numeric_offset(zone)?);
    }
    if words.next().is_some() {
        return None;
    }
    date.to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_normalize_each_date_spelling_to_rfc3339() {
        let cases = [
            ("2024-03-15T10:30:00Z", "2024-03-15T10:30:00Z"),
            ("2024-03-15t10:30:00z", "2024-03-15T10:30:00Z"),
            ("2024-03-15T10:30:00+05:30", "2024-03-15T10:30:00+05:30"),
            ("2024-03-15T10:30:00.123-08:00", "2024-03-15T10:30:00.123-08:00"),
            ("2024-03-15T10:30:00", "2024-03-15T10:30:00Z"),
            ("2024-03-15T10:30", "2024-03-15T10:30:00Z"),
            ("2024-03-15 10:30:00 +0100", "2024-03-15T10:30:00+01:00"),
            ("2024-03-15", "2024-03-15T00:00:00Z"),
            ("  2024-3-5  ", "2024-03-05T00:00:00Z"),
            ("2024/03/15", "2024-03-15T00:00:00Z"),
            ("2024:03:15 10:30:00", "2024-03-15T10:30:00Z"),
            ("20240315", "2024-03-15T00:00:00Z"),
            ("20240315.103000", "2024-03-15T10:30:00Z"),
            ("D:20240315", "2024-03-15T00:00:00Z"),
            ("D:2023011512", "2023-01-15T12:00:00Z"),
            ("D:2023011512+01'00'", "2023-01-15T12:00:00+01:00"),
            ("D:20240315103000Z", "2024-03-15T10:30:00Z"),
            ("D:20240315103000+01'00'", "2024-03-15T10:30:00+01:00"),
            ("D:202403151030-05'30'", "2024-03-15T10:30:00-05:30"),
            ("Fri, 15 Mar 2024 10:30:00 +0100", "2024-03-15T10:30:00+01:00"),
            ("15 Mar 2024 10:30 GMT", "2024-03-15T10:30:00+00:00"),
            ("Fri, 15 Mar 2024 10:30:00 +0000 (UTC)", "2024-03-15T10:30:00+00:00"),
            (
                "Fri, 15 Mar 2024 10:30:00 -0600 (Central Standard Time)",
                "2024-03-15T10:30:00-06:00",
            ),
            ("15 Mar 2024 10:30:00 +0100 (CET (winter))", "2024-03-15T10:30:00+01:00"),
            ("Tue, 1 Jul 2003 10:52:37 EST", "2003-07-01T10:52:37-05:00"),
            ("March 15, 2024", "2024-03-15T00:00:00Z"),
            ("Sept. 3rd, 2024", "2024-09-03T00:00:00Z"),
            ("15 March 2024", "2024-03-15T00:00:00Z"),
            ("2024-02-29", "2024-02-29T00:00:00Z"),
        ];
        for (raw, expected) in cases {
            assert_eq!(normalize_document_date(raw).as_deref(), Some(expected), "{raw:?}");
        }
    }

    #[test]
    fn should_reject_text_that_names_no_calendar_day() {
        for raw in [
            "",
            "2024",
            "2024-03",
            "March 2024",
            "\\today",
            "last Tuesday",
            "01/02/2024",
            "2023-02-29",
            "2024-13-01",
            "2024-03-15T25:00:00Z",
            "2024-03-15 draft",
            "15 March 2024 revision 2",
            "15 Mar 2024 10:30:00 +0000 UTC)",
            "D:2024",
            "D:20230115123",
            "0000-01-01",
        ] {
            assert_eq!(normalize_document_date(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn should_convert_filetime_to_utc_with_fractional_seconds() {
        assert_eq!(
            filetime_to_rfc3339(133_642_875_584_630_000).as_deref(),
            Some("2024-07-01T06:05:58.463Z")
        );
        assert_eq!(
            filetime_to_rfc3339(FILETIME_UNIX_EPOCH).as_deref(),
            Some("1970-01-01T00:00:00Z")
        );
        assert_eq!(
            filetime_to_rfc3339(FILETIME_UNIX_EPOCH + 9_980_000).as_deref(),
            Some("1970-01-01T00:00:00.998Z")
        );
    }

    #[test]
    fn should_reject_filetime_outside_the_supported_range() {
        for filetime in [0, FILETIME_UNIX_EPOCH - 1, u64::MAX] {
            assert_eq!(filetime_to_rfc3339(filetime), None, "{filetime}");
        }
    }
}
