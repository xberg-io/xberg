//! National identifier validators, each written from the issuing authority's
//! published specification.

pub(crate) mod at;
pub(crate) mod be;
pub(crate) mod checksum;
pub(crate) mod de;
pub(crate) mod es;
pub(crate) mod fi;
pub(crate) mod fr;
pub(crate) mod it;
pub(crate) mod nl;
pub(crate) mod pl;
pub(crate) mod se;

/// Days of `month` (1-12) in the Gregorian `year`.
pub(crate) fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}
