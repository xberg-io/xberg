//! Cell text for decoded values.

use super::encoding::Value;
use super::metadata::{Column, Logical, TimeUnit};
use super::{malformed, unsupported};
use crate::Result;
use crate::security::SecurityBudget;
use crate::utils::datetime::civil_from_unix_days;

const NANOS_PER_SECOND: u64 = 1_000_000_000;
const SECONDS_PER_DAY: i64 = 86_400;
/// Julian day number of 1970-01-01.
const UNIX_EPOCH_JULIAN_DAY: i64 = 2_440_588;
/// Widest decimal, in bytes (256 bits).
const MAX_DECIMAL_BYTES: usize = 32;
const DECIMAL_CHUNK_DIGITS: usize = 9;

impl TimeUnit {
    fn per_second(self) -> i64 {
        match self {
            Self::Millis => 1_000,
            Self::Micros => 1_000_000,
            Self::Nanos => 1_000_000_000,
        }
    }

    fn digits(self) -> usize {
        match self {
            Self::Millis => 3,
            Self::Micros => 6,
            Self::Nanos => 9,
        }
    }
}

/// Renders the values of one column.
#[derive(Debug)]
pub(super) struct CellText {
    logical: Logical,
    /// The first row whose value in an unannotated byte column was not text. From there on the
    /// whole column is binary.
    binary_from: Option<usize>,
    /// The rows of an unannotated byte column with an empty value, whose cells look like nulls.
    empty_rows: Vec<usize>,
    replaced_bytes: bool,
}

impl CellText {
    pub(super) fn new(column: &Column<'_>) -> Self {
        Self {
            logical: column.logical,
            binary_from: (column.logical == Logical::Binary).then_some(0),
            empty_rows: Vec::new(),
            replaced_bytes: false,
        }
    }

    /// Whether a text value had bytes that are not UTF-8.
    pub(super) fn replaced_bytes(&self) -> bool {
        self.replaced_bytes
    }

    /// The cell text of `value`, charged to `budget`. `row` counts from the first data row.
    pub(super) fn render(&mut self, value: Value<'_>, row: usize, budget: &mut SecurityBudget) -> Result<String> {
        let text = match (self.logical, value) {
            (Logical::Decimal { scale }, Value::Int32(value)) => decimal(&value.to_be_bytes(), scale)?,
            (Logical::Decimal { scale }, Value::Int64(value)) => decimal(&value.to_be_bytes(), scale)?,
            (Logical::Decimal { scale }, Value::Bytes(bytes)) => decimal(bytes, scale)?,
            (Logical::Unsigned, Value::Int32(value)) => value.cast_unsigned().to_string(),
            (Logical::Unsigned, Value::Int64(value)) => value.cast_unsigned().to_string(),
            (Logical::Date, Value::Int32(days)) => date(i64::from(days)),
            (Logical::Time { unit }, Value::Int32(value)) => time(i64::from(value), unit),
            (Logical::Time { unit }, Value::Int64(value)) => time(value, unit),
            (Logical::Timestamp { unit, utc }, Value::Int64(value)) => timestamp(value, unit, utc),
            (Logical::Uuid, Value::Bytes(bytes)) => match <[u8; 16]>::try_from(bytes) {
                Ok(bytes) => uuid(bytes),
                Err(_) => return Err(malformed("a UUID is not 16 bytes long")),
            },
            (Logical::Float16, Value::Bytes(bytes)) => match <[u8; 2]>::try_from(bytes) {
                Ok(bytes) => half::f16::from_le_bytes(bytes).to_string(),
                Err(_) => return Err(malformed("a 16-bit float is not 2 bytes long")),
            },
            (Logical::Interval, Value::Bytes(bytes)) => match <[u8; 12]>::try_from(bytes) {
                Ok(bytes) => interval(bytes),
                Err(_) => return Err(malformed("an interval is not 12 bytes long")),
            },
            (Logical::Text, Value::Bytes(bytes)) => {
                charge_text(bytes.len(), budget)?;
                let text = String::from_utf8_lossy(bytes);
                self.replaced_bytes |= matches!(text, std::borrow::Cow::Owned(_));
                budget.account_text(text.len() - bytes.len().min(text.len()))?;
                return Ok(text.into_owned());
            }
            (_, Value::Bytes(bytes)) => match self.unannotated_text(bytes, row, budget) {
                Some(text) => {
                    charge_text(text.len(), budget)?;
                    return Ok(text.to_owned());
                }
                None => blob(bytes.len()),
            },
            (_, Value::Bool(value)) => value.to_string(),
            (_, Value::Int32(value)) => value.to_string(),
            (_, Value::Int64(value)) => value.to_string(),
            (_, Value::Int96(bytes)) => int96_timestamp(bytes),
            (_, Value::Float(value)) => value.to_string(),
            (_, Value::Double(value)) => value.to_string(),
        };
        budget.account_text(text.len())?;
        Ok(text)
    }

    /// Text in a byte column that does not say whether it holds text; older writers leave that out.
    ///
    /// The first value that is not text settles the column, so invalid values are scanned once.
    fn unannotated_text<'v>(&mut self, bytes: &'v [u8], row: usize, budget: &SecurityBudget) -> Option<&'v str> {
        if self.binary_from.is_some() {
            return None;
        }
        let text = Some(bytes)
            .filter(|bytes| bytes.len() <= budget.entity.max_length())
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .filter(|text| !text.chars().any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r')));
        match text {
            None => self.binary_from = Some(row),
            Some("") => self.empty_rows.push(row),
            Some(_) => {}
        }
        text
    }

    /// Rewrite the cells that were taken for text before the column turned out to be binary.
    pub(super) fn finish(&self, rows: &mut [Vec<String>], column: usize) {
        let Some(end) = self.binary_from else {
            return;
        };
        for row in &mut rows[..end] {
            let cell = &mut row[column];
            if !cell.is_empty() {
                *cell = blob(cell.len());
            }
        }
        for row in &self.empty_rows {
            rows[*row][column] = blob(0);
        }
    }
}

/// Charges text before it is copied.
fn charge_text(len: usize, budget: &mut SecurityBudget) -> Result<()> {
    if len > budget.entity.max_length() {
        return Err(crate::security::SecurityError::EntityTooLong {
            length: len,
            max: budget.entity.max_length(),
        }
        .into());
    }
    budget.account_text(len)?;
    Ok(())
}

fn blob(len: usize) -> String {
    format!("[BLOB: {len} bytes]")
}

/// A big-endian two's-complement integer divided by `10^scale`, exactly.
fn decimal(bytes: &[u8], scale: usize) -> Result<String> {
    if bytes.is_empty() || bytes.len() > MAX_DECIMAL_BYTES {
        return Err(unsupported(format!("a decimal is {} bytes long", bytes.len())));
    }
    let negative = bytes[0] & 0x80 != 0;
    let mut magnitude = bytes.to_vec();
    if negative {
        let mut carry = true;
        for byte in magnitude.iter_mut().rev() {
            (*byte, carry) = (!*byte).overflowing_add(u8::from(carry));
        }
    }
    // Divide by 10^9 until nothing is left, collecting the remainders from the lowest digits up.
    let mut chunks = Vec::new();
    while magnitude.iter().any(|byte| *byte != 0) {
        let mut remainder = 0_u64;
        for byte in &mut magnitude {
            let value = (remainder << 8) | u64::from(*byte);
            *byte = (value / NANOS_PER_SECOND) as u8;
            remainder = value % NANOS_PER_SECOND;
        }
        chunks.push(remainder);
    }
    let digits: String = chunks
        .iter()
        .rev()
        .map(|chunk| format!("{chunk:0DECIMAL_CHUNK_DIGITS$}"))
        .collect();
    let digits = format!("{:0>width$}", digits.trim_start_matches('0'), width = scale + 1);
    let (whole, fraction) = digits.split_at(digits.len() - scale);
    let sign = if negative { "-" } else { "" };
    Ok(if fraction.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    })
}

fn date(days: i64) -> String {
    let (year, month, day) = civil_from_unix_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `HH:MM:SS`, with the fraction in the unit's precision when there is one.
fn clock(seconds: i64, fraction: i64, digits: usize) -> String {
    let (hour, minute, second) = (seconds / 3_600, seconds % 3_600 / 60, seconds % 60);
    let whole = format!("{hour:02}:{minute:02}:{second:02}");
    if fraction == 0 {
        whole
    } else {
        format!("{whole}.{fraction:0digits$}")
    }
}

fn time(value: i64, unit: TimeUnit) -> String {
    let per_second = unit.per_second();
    let seconds = value.div_euclid(per_second);
    if !(0..SECONDS_PER_DAY).contains(&seconds) {
        // Not a time of day; keep what is stored.
        return value.to_string();
    }
    clock(seconds, value.rem_euclid(per_second), unit.digits())
}

fn timestamp(value: i64, unit: TimeUnit, utc: bool) -> String {
    let per_second = unit.per_second();
    let seconds = value.div_euclid(per_second);
    let clock = clock(
        seconds.rem_euclid(SECONDS_PER_DAY),
        value.rem_euclid(per_second),
        unit.digits(),
    );
    let zone = if utc { "Z" } else { "" };
    format!("{}T{clock}{zone}", date(seconds.div_euclid(SECONDS_PER_DAY)))
}

/// The deprecated 96-bit timestamp: nanoseconds of the day, then the Julian day number.
fn int96_timestamp(bytes: [u8; 12]) -> String {
    let (nanos, day) = bytes.split_at(size_of::<u64>());
    let little_endian = |bytes: &[u8]| {
        bytes
            .iter()
            .rev()
            .fold(0_u64, |value, byte| (value << 8) | u64::from(*byte))
    };
    let nanos = little_endian(nanos).cast_signed();
    let day = i64::from(little_endian(day) as u32 as i32) - UNIX_EPOCH_JULIAN_DAY;
    let per_second = TimeUnit::Nanos.per_second();
    let seconds = nanos.div_euclid(per_second);
    let clock = clock(
        seconds.rem_euclid(SECONDS_PER_DAY),
        nanos.rem_euclid(per_second),
        TimeUnit::Nanos.digits(),
    );
    format!("{}T{clock}", date(day + seconds.div_euclid(SECONDS_PER_DAY)))
}

fn uuid(bytes: [u8; 16]) -> String {
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// Months, days and milliseconds as an ISO 8601 duration.
fn interval(bytes: [u8; 12]) -> String {
    let part = |index: usize| {
        let start = index * size_of::<u32>();
        bytes[start..start + size_of::<u32>()]
            .iter()
            .rev()
            .fold(0_u32, |value, byte| (value << 8) | u32::from(*byte))
    };
    let (months, days, millis) = (part(0), part(1), part(2));
    format!("P{months}M{days}DT{}.{:03}S", millis / 1_000, millis % 1_000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extractors::parquet::metadata::Physical;

    #[test]
    fn decimals_are_exact_at_every_width() {
        assert_eq!(decimal(&12_345_i32.to_be_bytes(), 2).unwrap(), "123.45");
        assert_eq!(decimal(&(-5_i64).to_be_bytes(), 3).unwrap(), "-0.005");
        assert_eq!(decimal(&[0], 0).unwrap(), "0");
        assert_eq!(decimal(&[0], 2).unwrap(), "0.00");
        assert_eq!(decimal(&i128::MIN.to_be_bytes(), 0).unwrap(), i128::MIN.to_string());
        assert_eq!(
            decimal(&1_000_000_000_000_000_001_i64.to_be_bytes(), 0).unwrap(),
            "1000000000000000001"
        );
        assert!(decimal(&[], 0).is_err());
        assert!(decimal(&[1; MAX_DECIMAL_BYTES + 1], 0).is_err());
    }

    #[test]
    fn dates_and_times_cover_the_range_of_their_storage() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(-1), "1969-12-31");
        assert_eq!(timestamp(-1, TimeUnit::Millis, true), "1969-12-31T23:59:59.999Z");
        assert_eq!(timestamp(0, TimeUnit::Nanos, false), "1970-01-01T00:00:00");
        for value in [i64::MIN, i64::MAX] {
            for unit in [TimeUnit::Millis, TimeUnit::Micros, TimeUnit::Nanos] {
                assert!(timestamp(value, unit, true).ends_with('Z'));
                assert_eq!(time(value, unit), value.to_string());
            }
        }
        assert_eq!(time(3_723_004, TimeUnit::Millis), "01:02:03.004");
        int96_timestamp([0xff; 12]);
        int96_timestamp([0x7f; 12]);
    }

    #[test]
    fn intervals_are_iso_durations() {
        let mut bytes = [0; 12];
        bytes[0] = 14;
        bytes[4] = 3;
        bytes[8..].copy_from_slice(&1_500_u32.to_le_bytes());
        assert_eq!(interval(bytes), "P14M3DT1.500S");
    }

    #[test]
    fn an_empty_value_of_a_binary_column_is_not_a_null() {
        let mut text = CellText::new(&Column {
            name: "value",
            physical: Physical::ByteArray,
            logical: Logical::None,
            optional: true,
        });
        let mut budget = SecurityBudget::from_limits(&crate::security::SecurityLimits::default());
        // The first row is a null, which is never rendered.
        let mut rows = vec![vec![String::new()]; 4];
        for (row, value) in [(1, &b""[..]), (2, b"\xff"), (3, b"")] {
            rows[row][0] = text.render(Value::Bytes(value), row, &mut budget).unwrap();
        }
        text.finish(&mut rows, 0);
        assert_eq!(
            rows.concat(),
            ["", "[BLOB: 0 bytes]", "[BLOB: 1 bytes]", "[BLOB: 0 bytes]"]
        );
    }
}
