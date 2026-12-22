//! National identifier validators, each written from the issuing authority's
//! published specification.

pub(crate) mod ar;
pub(crate) mod at;
pub(crate) mod au;
pub(crate) mod be;
pub(crate) mod bg;
pub(crate) mod br;
pub(crate) mod ca;
pub(crate) mod checksum;
pub(crate) mod cl;
pub(crate) mod cn;
pub(crate) mod co;
pub(crate) mod cy;
pub(crate) mod cz;
pub(crate) mod de;
pub(crate) mod dk;
pub(crate) mod ee;
pub(crate) mod es;
pub(crate) mod fi;
pub(crate) mod fr;
pub(crate) mod gb;
pub(crate) mod gr;
pub(crate) mod helpers_e1;
pub(crate) mod helpers_e2;
pub(crate) mod helpers_e3;
pub(crate) mod hk;
pub(crate) mod hr;
pub(crate) mod hu;
pub(crate) mod ie;
pub(crate) mod il;
pub(crate) mod in_;
pub(crate) mod it;
pub(crate) mod jp;
pub(crate) mod kr;
pub(crate) mod lt;
pub(crate) mod lu;
pub(crate) mod lv;
pub(crate) mod mrz;
pub(crate) mod mt;
pub(crate) mod mx;
pub(crate) mod nl;
pub(crate) mod nz;
pub(crate) mod pl;
pub(crate) mod pt;
pub(crate) mod ro;
pub(crate) mod se;
pub(crate) mod sg;
pub(crate) mod si;
pub(crate) mod sk;
pub(crate) mod tr;
pub(crate) mod tw;
pub(crate) mod us;
pub(crate) mod vat;
pub(crate) mod za;

/// Days of `month` (1-12) in the Gregorian `year`.
pub(crate) fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}
