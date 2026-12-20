//! EU VAT identification number validators, one per member state, written from the formats the
//! European Commission lists in "VAT identification numbers" and from each tax authority's published
//! check rule. Every validator takes the number as matched, country prefix included, and ignores the
//! spaces, dots and hyphens in it.

use super::checksum::iso7064_mod_11_10;
use super::helpers_e1::{compact_digits, lt_ee_check_digit, luhn_valid, pair, valid_date, weighted_sum};

/// The characters after the first matching prefix of `prefixes`, without spaces, dots and hyphens.
fn body(raw: &str, prefixes: &[&str]) -> Option<String> {
    let rest = prefixes.iter().find_map(|prefix| raw.strip_prefix(prefix))?;
    Some(rest.chars().filter(|c| !matches!(c, ' ' | '.' | '-')).collect())
}

fn digits_after(raw: &str, prefixes: &[&str]) -> Option<Vec<u32>> {
    compact_digits(&body(raw, prefixes)?)
}

fn number(digits: &[u32]) -> u64 {
    digits.iter().fold(0, |n, &d| n * 10 + u64::from(d))
}

/// Germany: nine digits, the first not 0, the last an ISO 7064 MOD 11,10 check digit.
pub(crate) fn de(raw: &str) -> bool {
    digits_after(raw, &["DE"]).is_some_and(|d| d.len() == 9 && d[0] != 0 && iso7064_mod_11_10(&d[..8]) == d[8])
}

/// France: a two-digit key and the nine-digit SIREN; the key is `(12 + 3 * (SIREN mod 97)) mod 97`.
/// Keys that contain a letter, issued from 2013, have no published rule and are not accepted.
pub(crate) fn fr(raw: &str) -> bool {
    digits_after(raw, &["FR"])
        .is_some_and(|d| d.len() == 11 && u64::from(d[0] * 10 + d[1]) == (12 + 3 * (number(&d[2..]) % 97)) % 97)
}

/// Italy: the eleven-digit partita IVA, whose last digit is the Luhn check digit of the first ten and
/// whose digits 8-10 are the province code 001-100, 120 or 121.
pub(crate) fn it(raw: &str) -> bool {
    digits_after(raw, &["IT"]).is_some_and(|d| {
        let province = d.get(7..10).map_or(0, number);
        d.len() == 11 && matches!(province, 1..=100 | 120 | 121) && luhn_valid(&d)
    })
}

const CIF_LETTERS: &[u8; 10] = b"JABCDEFGHI";

/// Control digit of the seven digits of a CIF: even positions count as they are, odd positions are
/// doubled and cross-summed; the control is the complement of the sum to ten.
fn cif_control(digits: &[u8]) -> u8 {
    let sum: u32 = digits
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let digit = u32::from(b - b'0');
            if i % 2 == 0 {
                digit * 2 / 10 + digit * 2 % 10
            } else {
                digit
            }
        })
        .sum();
    ((10 - sum % 10) % 10) as u8
}

/// Spain: a NIF (DNI or NIE, control letter by the remainder modulo 23) or a CIF, a letter, seven
/// digits and a control that is a digit, a letter or either by the type letter. The special NIF types
/// `K`, `L` and `M` are not accepted.
pub(crate) fn es(raw: &str) -> bool {
    let Some(body) = body(raw, &["ES"]) else {
        return false;
    };
    let bytes = body.as_bytes();
    if bytes.len() != 9 {
        return false;
    }
    match bytes[0] {
        b'0'..=b'9' => super::es::dni(&body),
        b'X' | b'Y' | b'Z' => super::es::nie(&body),
        b'A'..=b'H' | b'J' | b'N' | b'P' | b'Q' | b'R' | b'S' | b'U' | b'V' | b'W' => {
            if !bytes[1..8].iter().all(u8::is_ascii_digit) {
                return false;
            }
            let control = cif_control(&bytes[1..8]);
            let digit = bytes[8] == b'0' + control;
            let letter = bytes[8] == CIF_LETTERS[usize::from(control)];
            match bytes[0] {
                b'N' | b'P' | b'Q' | b'R' | b'S' | b'W' => letter,
                b'A' | b'B' | b'E' | b'H' => digit,
                _ => digit || letter,
            }
        }
        _ => false,
    }
}

/// Netherlands: nine digits, the letter `B` and a two-digit sequence. The nine digits pass the
/// 11-test (weights 9 down to 2 and -1), or, for the sole-proprietor numbers issued from 2020, the
/// whole `NL` number read as ISO 7064 MOD 97-10 (letters `A`=10 to `Z`=35) leaves remainder 1.
pub(crate) fn nl(raw: &str) -> bool {
    let Some(body) = body(raw, &["NL"]) else {
        return false;
    };
    let bytes = body.as_bytes();
    if bytes.len() != 12 || bytes[9] != b'B' || !bytes[10..].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let Some(digits) = compact_digits(&body[..9]) else {
        return false;
    };
    if digits.len() != 9 {
        return false;
    }
    let sum = i64::from(weighted_sum(&digits[..8], &[9, 8, 7, 6, 5, 4, 3, 2]));
    digits.iter().any(|&d| d != 0) && ((sum - i64::from(digits[8])) % 11 == 0 || nl_mod_97(&body))
}

/// Whether `NL` followed by `body` read as an integer, letters mapped to 10-35, leaves remainder 1
/// modulo 97.
fn nl_mod_97(body: &str) -> bool {
    "NL".chars().chain(body.chars()).try_fold(0u32, |rest, c| {
        let value = c.to_digit(36)?;
        let shifted = if value < 10 {
            rest * 10 + value
        } else {
            rest * 100 + value
        };
        Some(shifted % 97)
    }) == Some(1)
}

/// Belgium: ten digits starting with 0 or 1 whose last two are 97 minus the first eight modulo 97.
pub(crate) fn be(raw: &str) -> bool {
    digits_after(raw, &["BE"])
        .is_some_and(|d| d.len() == 10 && d[0] <= 1 && 97 - number(&d[..8]) % 97 == number(&d[8..]))
}

/// Austria: `U` and eight digits; the last digit is `(96 - S) mod 10` where `S` sums the first seven
/// digits, every second one doubled and cross-summed.
pub(crate) fn at(raw: &str) -> bool {
    let Some(body) = body(raw, &["AT"]) else {
        return false;
    };
    let Some(rest) = body.strip_prefix('U') else {
        return false;
    };
    let Some(d) = compact_digits(rest) else {
        return false;
    };
    if d.len() != 8 {
        return false;
    }
    let sum: u32 = d[..7]
        .iter()
        .enumerate()
        .map(|(i, &digit)| {
            let product = digit * if i % 2 == 0 { 1 } else { 2 };
            product / 10 + product % 10
        })
        .sum();
    (96 - sum) % 10 == d[7]
}

/// Poland: the NIP, ten digits weighted 6 5 7 2 3 4 5 6 7, whose sum modulo 11 is the last digit.
pub(crate) fn pl(raw: &str) -> bool {
    digits_after(raw, &["PL"]).is_some_and(|d| {
        let remainder = weighted_sum(d.get(..9).unwrap_or(&[]), &[6, 5, 7, 2, 3, 4, 5, 6, 7]) % 11;
        d.len() == 10 && remainder != 10 && remainder == d[9]
    })
}

/// Portugal: the NIF.
pub(crate) fn pt(raw: &str) -> bool {
    body(raw, &["PT"]).is_some_and(|b| super::pt::nif(&b))
}

/// Denmark: eight digits, the first not 0, whose sum weighted 2 7 6 5 4 3 2 1 is divisible by 11.
pub(crate) fn dk(raw: &str) -> bool {
    digits_after(raw, &["DK"])
        .is_some_and(|d| d.len() == 8 && d[0] != 0 && weighted_sum(&d, &[2, 7, 6, 5, 4, 3, 2, 1]).is_multiple_of(11))
}

/// Finland: eight digits whose last is 11 minus the first seven weighted 7 9 10 5 8 4 2 modulo 11,
/// with 11 read as 0; 10 is never issued.
pub(crate) fn fi(raw: &str) -> bool {
    digits_after(raw, &["FI"]).is_some_and(|d| {
        d.len() == 8
            && match 11 - weighted_sum(&d[..7], &[7, 9, 10, 5, 8, 4, 2]) % 11 {
                11 => d[7] == 0,
                10 => false,
                check => d[7] == check,
            }
    })
}

/// Sweden: twelve digits, the first ten with a Luhn check digit and the last two `01`.
pub(crate) fn se(raw: &str) -> bool {
    digits_after(raw, &["SE"]).is_some_and(|d| d.len() == 12 && d[10] == 0 && d[11] == 1 && luhn_valid(&d[..10]))
}

/// Ireland: seven digits, a check letter and optionally `A` or `H`, as for the PPS number; or the
/// layout before 2013, a digit, a letter (or `+`, `*`) and five digits followed by the check
/// letter, which is the new layout with the first digit moved behind the five: `0` + the five
/// digits + the first digit.
pub(crate) fn ie(raw: &str) -> bool {
    let Some(b) = body(raw, &["IE"]) else {
        return false;
    };
    let bytes = b.as_bytes();
    if b.is_ascii() && bytes.len() == 8 && bytes[0].is_ascii_digit() && matches!(bytes[1], b'A'..=b'Z' | b'+' | b'*') {
        return super::ie::pps(&format!("0{}{}{}", &b[2..7], &b[..1], &b[7..]));
    }
    super::ie::pps(&b)
}

/// Luxembourg: eight digits whose last two are the first six modulo 89.
pub(crate) fn lu(raw: &str) -> bool {
    digits_after(raw, &["LU"]).is_some_and(|d| d.len() == 8 && number(&d[..6]) % 89 == number(&d[6..]))
}

/// Greece: the AFM, written with the prefix `EL` (or `GR`).
pub(crate) fn gr(raw: &str) -> bool {
    body(raw, &["EL", "GR"]).is_some_and(|b| super::gr::afm(&b))
}

/// Croatia: the OIB.
pub(crate) fn hr(raw: &str) -> bool {
    body(raw, &["HR"]).is_some_and(|b| super::hr::oib(&b))
}

/// Czech Republic: eight digits (a legal entity, the first not 9) whose last is derived from the
/// first seven weighted 8 down to 2 modulo 11, or nine or ten digits (a person) that are a birth
/// number.
pub(crate) fn cz(raw: &str) -> bool {
    digits_after(raw, &["CZ"]).is_some_and(|d| match d.len() {
        8 => {
            let check = match weighted_sum(&d[..7], &[8, 7, 6, 5, 4, 3, 2]) % 11 {
                0 => 1,
                1 => 0,
                remainder => 11 - remainder,
            };
            d[0] != 9 && d[7] == check
        }
        9 | 10 => super::cz::birth_number(&body(raw, &["CZ"]).unwrap_or_default()),
        _ => false,
    })
}

/// Slovakia: ten digits divisible by 11, the first not 0 and the third one of 2, 3, 4, 7, 8, 9.
pub(crate) fn sk(raw: &str) -> bool {
    digits_after(raw, &["SK"])
        .is_some_and(|d| d.len() == 10 && d[0] != 0 && matches!(d[2], 2..=4 | 7..=9) && number(&d).is_multiple_of(11))
}

/// Hungary: eight digits whose sum weighted 9 7 3 1 9 7 3 1 is divisible by 10.
pub(crate) fn hu(raw: &str) -> bool {
    digits_after(raw, &["HU"])
        .is_some_and(|d| d.len() == 8 && weighted_sum(&d, &[9, 7, 3, 1, 9, 7, 3, 1]).is_multiple_of(10))
}

/// Slovenia: the tax number.
pub(crate) fn si(raw: &str) -> bool {
    body(raw, &["SI"]).is_some_and(|b| super::si::tax_number(&b))
}

/// Bulgaria: nine digits (a legal entity) whose last is the sum weighted 1-8 modulo 11, redone with
/// 3-10 when that is 10 (a second 10 reads as 0); or ten digits that are an EGN.
///
/// Sources: Registry Agency BULSTAT technical page (archived 16 April 2015),
/// <https://web.archive.org/web/20150416055434/http://bulstat.registryagency.bg/About.html>:
/// "Контролното число за деветцифровия Единен идентификационен код се изчислява по следния начин:
/// изчислява се сумата: 1а1+2а2+3а3+4а4+5а5+6а6+7а7+8а8... остатъкът по модул 11... ако остатъкът е
/// 10, се изчислява сумата…". For a ten-digit EGN, Наредба № РД-02-20-9 от 21.05.2012, чл. 104,
/// <https://www.grao.bg/normact/NaredbaFunkcESGR.pdf>: "Единният граждански номер се състои от десет
/// цифри... десетата цифра е контролна... На всяка от деветте цифри от ЕГН... се определят следните
/// коефициенти: 2, 4, 8, 5, 10, 9, 7, 3 и 6... Полученият остатък е контролна цифра, която е нула
/// при остатък 0 или 10." The ten-digit foreigner and "other" algorithms have no public
/// specification and are not accepted.
pub(crate) fn bg(raw: &str) -> bool {
    digits_after(raw, &["BG"]).is_some_and(|d| match d.len() {
        9 => {
            let check = match weighted_sum(&d[..8], &[1, 2, 3, 4, 5, 6, 7, 8]) % 11 {
                10 => match weighted_sum(&d[..8], &[3, 4, 5, 6, 7, 8, 9, 10]) % 11 {
                    10 => 0,
                    check => check,
                },
                check => check,
            };
            d[8] == check
        }
        10 => super::bg::egn(&body(raw, &["BG"]).unwrap_or_default()),
        _ => false,
    })
}

/// Romania: two to ten digits, the first not 0, padded on the left to nine; the last digit is
/// `(10 * S) mod 11 mod 10` where `S` sums the padded body weighted 7 5 3 2 1 7 5 3 2.
pub(crate) fn ro(raw: &str) -> bool {
    digits_after(raw, &["RO"]).is_some_and(|d| {
        if !(2..=10).contains(&d.len()) || d[0] == 0 {
            return false;
        }
        let (body, check) = d.split_at(d.len() - 1);
        let mut padded = vec![0; 9 - body.len()];
        padded.extend_from_slice(body);
        weighted_sum(&padded, &[7, 5, 3, 2, 1, 7, 5, 3, 2]) * 10 % 11 % 10 == check[0]
    })
}

/// Lithuania: nine digits (a legal entity, the eighth being 1) or twelve digits (a temporary
/// taxpayer, the eleventh being 1); the last digit is the 1-9 weighted sum modulo 11, redone with
/// weights shifted by two when that is 10.
pub(crate) fn lt(raw: &str) -> bool {
    digits_after(raw, &["LT"]).is_some_and(|d| match d.len() {
        9 => d[7] == 1 && lt_ee_check_digit(&d[..8]) == d[8],
        12 => d[10] == 1 && lt_ee_check_digit(&d[..11]) == d[11],
        _ => false,
    })
}

/// Latvia: eleven digits. A first digit above 3 is a legal-entity registration number; the OECD
/// "TIN for individuals and entities consists of 11 digits" sheet gives the entity prefixes
/// `4xxxxxxxxxx` and `5xxxxxxxxxx` (Register of Enterprises) and `9xxxxxxxxxx` (State Revenue
/// Service): <https://www.oecd.org/content/dam/oecd/en/topics/policy-issue-focus/aeoi/latvia-tin.pdf>.
/// No public specification found states the enterprise check-digit algorithm, so the shape is
/// accepted and a mistyped final digit is not rejected.
///
/// Otherwise a natural person's personal code, per Section 6(2) and Transitional Provisions 4 of
/// the Law on the Register of Natural Persons, <https://likumi.lv/ta/en/en/id/296185>:
/// "The personal identity number shall consist of eleven digits... The first digit of the personal
/// identity number is "3", the second digit is a random digit between "2" and "9"..."; for codes
/// assigned until 30 June 2017 "the first six digits shall indicate the day, month, and year of
/// birth... and the seventh digit shall indicate the century: the digit "0" shall represent the 19th
/// century, the digit "1" - the 20th century, and the digit "2" - the 21st century." No check digit
/// is published (Cabinet Regulation No. 98 of 2009 kept the algorithm restricted), so a personal
/// code is checked for shape and date only; a wrong final digit is accepted.
pub(crate) fn lv(raw: &str) -> bool {
    digits_after(raw, &["LV"]).is_some_and(|d| {
        if d.len() != 11 {
            return false;
        }
        if matches!(d[0], 4 | 5 | 9) {
            return true;
        }
        if d[0] == 3 && (2..=9).contains(&d[1]) {
            return true;
        }
        let Some(century) = lv_century(d[6]) else {
            return false;
        };
        valid_date(century + pair(&d, 4), pair(&d, 2), pair(&d, 0))
    })
}

/// Start year of the century encoded by a Latvian personal code's seventh digit.
fn lv_century(digit: u32) -> Option<u32> {
    Some(match digit {
        0 => 1800,
        1 => 1900,
        2 => 2000,
        _ => return None,
    })
}

/// Estonia: nine digits starting with 10 whose last is the complement to ten of the first eight
/// weighted 3 7 1 3 7 1 3 7.
pub(crate) fn ee(raw: &str) -> bool {
    digits_after(raw, &["EE"]).is_some_and(|d| {
        d.len() == 9
            && d[0] == 1
            && d[1] == 0
            && (10 - weighted_sum(&d[..8], &[3, 7, 1, 3, 7, 1, 3, 7]) % 10) % 10 == d[8]
    })
}

/// Malta: eight digits, the first not 0, whose last two are 37 minus the first six weighted
/// 3 4 6 7 8 9 modulo 37.
pub(crate) fn mt(raw: &str) -> bool {
    digits_after(raw, &["MT"]).is_some_and(|d| {
        d.len() == 8 && d[0] != 0 && 37 - weighted_sum(&d[..6], &[3, 4, 6, 7, 8, 9]) % 37 == d[6] * 10 + d[7]
    })
}

/// Cyprus: the TIC, whose first digit is 0, 1, 3, 4, 5 or 9 for a VAT number.
pub(crate) fn cy(raw: &str) -> bool {
    body(raw, &["CY"]).is_some_and(|b| {
        matches!(b.as_bytes().first(), Some(b'0' | b'1' | b'3' | b'4' | b'5' | b'9')) && super::cy::tax_id(&b)
    })
}

/// United Kingdom: nine digits (optionally followed by a three-digit branch), the first seven
/// weighted 8 down to 2 plus the last two digits being divisible by 97, or by 97 after adding 55.
pub(crate) fn gb(raw: &str) -> bool {
    digits_after(raw, &["GB"]).is_some_and(|d| {
        if d.len() != 9 && d.len() != 12 {
            return false;
        }
        let total = weighted_sum(&d[..7], &[8, 7, 6, 5, 4, 3, 2]) + d[7] * 10 + d[8];
        total.is_multiple_of(97) || (total + 55).is_multiple_of(97)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type Validator = fn(&str) -> bool;

    /// Numbers published by the national tax authorities and the Commission as examples, or whose
    /// check digits were computed with the published rule.
    const VALID: &[(&str, Validator)] = &[
        ("DE136695976", de),
        ("DE 136 695 976", de),
        ("FR40303265045", fr),
        ("FR 40 303 265 045", fr),
        ("IT00743110157", it),
        ("ESA58818501", es),
        ("ESG58818501", es),
        ("ESG5881850A", es),
        ("ESQ5881850A", es),
        ("ES12345678Z", es),
        ("NL111222333B01", nl),
        ("NL100000024B01", nl),
        ("BE0123456749", be),
        ("ATU13585627", at),
        ("PL5260250274", pl),
        ("PT501964843", pt),
        ("DK13585628", dk),
        ("FI20774740", fi),
        ("SE556188840401", se),
        ("IE6433435F", ie),
        ("IE1234567FA", ie),
        ("IE8Z49389K", ie),
        ("IE8+49389K", ie),
        ("IE8*49389K", ie),
        ("IE5+12345F", ie),
        ("IE5*12345F", ie),
        ("LU15027442", lu),
        ("EL094259216", gr),
        ("HR33392005961", hr),
        ("CZ25123891", cz),
        ("CZ8505123451", cz),
        ("CZ530101123", cz),
        ("SK2022749619", sk),
        ("HU12892312", hu),
        ("SI15012557", si),
        ("BG175074752", bg),
        ("BG7512310019", bg),
        ("BG0001012346", bg),
        ("RO18547290", ro),
        ("LT119511515", lt),
        ("LV40003521600", lv),
        ("LV90000050138", lv),
        ("LV01019012345", lv),
        ("LV01010021234", lv),
        ("LV29020021234", lv),
        ("LV32123456789", lv),
        ("LV39123456789", lv),
        ("EE100931558", ee),
        ("MT11679112", mt),
        ("CY10259033P", cy),
        ("GB980780684", gb),
        ("GB980780684001", gb),
    ];

    const INVALID: &[(&str, Validator)] = &[
        ("DE136695977", de),
        ("DE036695976", de),
        ("FR41303265045", fr),
        ("IT00743110158", it),
        ("IT00743110009", it),
        ("IT00743119992", it),
        ("ESA58818502", es),
        ("ESQ58818501", es),
        ("ES12345678A", es),
        ("NL111222334B01", nl),
        ("NL111222333C01", nl),
        ("NL100000025B01", nl),
        ("BE0123456748", be),
        ("ATU13585628", at),
        ("PL5260250275", pl),
        ("PT501964842", pt),
        ("DK13585629", dk),
        ("FI20774741", fi),
        ("SE556188840501", se),
        ("IE6433435G", ie),
        ("IE8Z49389F", ie),
        ("IE8+49389F", ie),
        ("IE8*49389F", ie),
        ("IE5+12345G", ie),
        ("IE5*12345G", ie),
        ("LU15027443", lu),
        ("EL094259217", gr),
        ("HR33392005962", hr),
        ("CZ25123892", cz),
        ("CZ540101123", cz),
        ("CZ610101123", cz),
        ("SK2022749618", sk),
        ("HU12892313", hu),
        ("SI15012558", si),
        ("BG175074753", bg),
        ("BG1234567891", bg),
        ("BG1234567893", bg),
        ("BG0000012346", bg),
        ("BG0000812340", bg),
        ("RO18547291", ro),
        ("LT119511516", lt),
        ("LV31139012345", lv),
        ("LV01019032345", lv),
        ("LV29020011234", lv),
        ("EE100931559", ee),
        ("MT11679113", mt),
        ("CY10259033Q", cy),
        ("GB980780685", gb),
    ];

    #[test]
    fn each_country_accepts_its_example_number() {
        for (number, validate) in VALID {
            assert!(validate(number), "{number}");
        }
    }

    #[test]
    fn each_country_rejects_a_number_with_a_wrong_check() {
        for (number, validate) in INVALID {
            assert!(!validate(number), "{number}");
        }
    }

    #[test]
    fn a_number_is_rejected_by_another_country_prefix() {
        assert!(!de("FR40303265045"));
        assert!(!fr("DE136695976"));
        assert!(!de("136695976"));
    }

    #[test]
    fn greece_accepts_both_prefixes() {
        assert!(gr("EL094259216"));
        assert!(gr("GR094259216"));
    }

    #[test]
    fn a_pre_2013_irish_number_rebuilds_the_new_layout_for_either_special_character() {
        // `d S nnnnn L` is checked as `0 nnnnn d L`; the second character is a letter, `+` or `*`.
        for second in ['A', 'Z', '+', '*'] {
            assert!(ie(&format!("IE8{second}49389K")), "{second}");
            assert!(!ie(&format!("IE8{second}49389L")), "{second}");
        }
        assert!(!ie("IE8+4938K"));
        assert!(!ie("IE8-49389K"));
    }

    #[test]
    fn latvia_reads_the_century_digit_and_the_leap_year_of_the_birth_date() {
        assert_eq!(lv_century(0), Some(1800));
        assert_eq!(lv_century(1), Some(1900));
        assert_eq!(lv_century(2), Some(2000));
        assert_eq!(lv_century(3), None);
        assert!(lv("LV01010021234"));
        assert!(lv("LV29020021234"));
        assert!(!lv("LV29020011234"));
        assert!(!lv("LV01010031234"));
    }

    #[test]
    fn latvia_accepts_the_legal_entity_and_new_personal_code_shapes_without_an_unpublished_check_digit() {
        assert!(lv("LV40003521600"));
        assert!(lv("LV40003521601"));
        assert!(lv("LV32123456789"));
        assert!(lv("LV39123456789"));
        assert!(!lv("LV31139012345"));
    }

    #[test]
    fn a_nine_digit_czech_number_starting_with_six_is_not_a_birth_number() {
        assert!(cz("CZ530101123"));
        assert!(!cz("CZ610101123"));
    }

    #[test]
    fn bulgaria_accepts_only_the_sourced_nine_digit_and_egn_forms() {
        assert!(bg("BG175074752"), "legal entity");
        assert!(bg("BG0001012346"), "EGN");
        assert!(!bg("BG0001012345"), "EGN with wrong check digit");
        // The ten-digit foreigner and other schemes have no public specification and are removed.
        assert!(!bg("BG0000012346"), "unsourced foreign-person rule");
        assert!(!bg("BG0000012343"), "unsourced other rule");
        assert!(!bg("BG0000812340"));
        assert!(!bg("BG0000412341"));
        assert!(!bg("BG0000612340"));
    }
}
