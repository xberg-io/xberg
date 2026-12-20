//! ICAO Doc 9303 machine-readable zone validators, country independent.
//!
//! Each validator receives the candidate span of its layout (the second line of a TD3 or TD2 zone,
//! or the three lines of a TD1 zone) and verifies every check digit with the 7-3-1 weighting of
//! Part 3 section 4.9: the document number, the birth date, the expiry date, the optional data
//! (TD3 personal number) and the composite digit. Dates must be plausible calendar days.

use super::checksum::icao9303;

fn check_digit(field: &str, digit: u8) -> bool {
    digit.is_ascii_digit() && icao9303(field) == Some(u32::from(digit - b'0'))
}

fn calendar_date(field: &str) -> bool {
    let b = field.as_bytes();
    if b.len() != 6 || !b.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let month = (b[2] - b'0') * 10 + (b[3] - b'0');
    let day = (b[4] - b'0') * 10 + (b[5] - b'0');
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 29,
        _ => return false,
    };
    (1..=days).contains(&day)
}

fn composite(parts: &[&str], digit: u8) -> bool {
    check_digit(&parts.concat(), digit)
}

fn dated_field(line: &str, range: std::ops::Range<usize>, digit: u8) -> bool {
    let date = &line[range];
    calendar_date(date) && check_digit(date, digit)
}

/// Second line of a TD3 zone (passport, 44 characters): document number, nationality, birth date,
/// sex, expiry date, personal number and composite digit. An empty personal number carries `<`
/// or `0` as its check digit.
pub(crate) fn td3_line_2(raw: &str) -> bool {
    let line = raw.trim_end();
    if line.len() != 44 || !line.is_ascii() {
        return false;
    }
    let b = line.as_bytes();
    let personal = &line[28..42];
    let personal_ok = if personal.bytes().all(|c| c == b'<') {
        matches!(b[42], b'<' | b'0')
    } else {
        check_digit(personal, b[42])
    };
    check_digit(&line[..9], b[9])
        && dated_field(line, 13..19, b[19])
        && dated_field(line, 21..27, b[27])
        && personal_ok
        && composite(&[&line[..10], &line[13..20], &line[21..43]], b[43])
}

/// Second line of a TD2 zone (36 characters): as TD3 with seven optional-data characters and the
/// composite digit last.
pub(crate) fn td2_line_2(raw: &str) -> bool {
    let line = raw.trim_end();
    if line.len() != 36 || !line.is_ascii() {
        return false;
    }
    let b = line.as_bytes();
    check_digit(&line[..9], b[9])
        && dated_field(line, 13..19, b[19])
        && dated_field(line, 21..27, b[27])
        && composite(&[&line[..10], &line[13..20], &line[21..35]], b[35])
}

/// A TD1 zone (identity card): three lines of 30 characters.
pub(crate) fn td1(raw: &str) -> bool {
    let mut lines = raw.split('\n').map(str::trim_end);
    let (Some(l1), Some(l2), Some(l3), None) = (lines.next(), lines.next(), lines.next(), lines.next()) else {
        return false;
    };
    if [l1, l2, l3].iter().any(|line| line.len() != 30 || !line.is_ascii()) {
        return false;
    }
    let (b1, b2) = (l1.as_bytes(), l2.as_bytes());
    check_digit(&l1[5..14], b1[14])
        && dated_field(l2, 0..6, b2[6])
        && dated_field(l2, 8..14, b2[14])
        && composite(&[&l1[5..30], &l2[..7], &l2[8..15], &l2[18..29]], b2[29])
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPECIMEN_TD3: &str = "L898902C36UTO7408122F1204159ZE184226B<<<<<10";
    const TD3_EMPTY_PERSONAL: &str = "AB12345671UTO8501019M3001019<<<<<<<<<<<<<<<0";
    const TD3_PERSONAL_ZERO: &str = "AB12345671UTO8501019M3001019<<<<<<<<<<<<<<00";
    const TD1_OPT: &str =
        "I<UTOD231458907ABC123456789012\n7408122F1204159UTOXYZ987654323\nERIKSSON<<ANNA<MARIA<<<<<<<<<<";
    const TD2: &str = "D231458907UTO7408122F1204159<<<<<<<6";
    const TD1: &str = "I<UTOD231458907<<<<<<<<<<<<<<<\n7408122F1204159UTO<<<<<<<<<<<6\nERIKSSON<<ANNA<MARIA<<<<<<<<<<";

    #[test]
    fn td3_accepts_the_doc_9303_specimen_and_an_empty_personal_number() {
        assert!(td3_line_2(SPECIMEN_TD3));
        assert!(td3_line_2(TD3_EMPTY_PERSONAL));
        assert!(td3_line_2(&format!("{SPECIMEN_TD3}  ")));
    }

    #[test]
    fn td3_rejects_a_wrong_digit_in_each_checked_field() {
        for (from, to) in [
            ("L898902C36", "L898902C37"),
            ("7408122F", "7408123F"),
            ("1204159Z", "1204158Z"),
            ("ZE184226B<<<<<1", "ZE184226B<<<<<2"),
            ("<<<<<10", "<<<<<11"),
        ] {
            assert!(!td3_line_2(&SPECIMEN_TD3.replacen(from, to, 1)), "{from}");
        }
    }

    #[test]
    fn td3_rejects_an_implausible_calendar_date_despite_a_valid_check_digit() {
        assert!(!td3_line_2("X9Z8Y7W6V1UTO9102309M3001019<<<<<<<<<<<<<<<8"));
    }

    #[test]
    fn td3_rejects_a_wrong_length() {
        assert!(!td3_line_2(&SPECIMEN_TD3[..43]));
        assert!(!td3_line_2(&format!("{SPECIMEN_TD3}<")));
    }

    #[test]
    fn td3_empty_personal_number_needs_a_filler_or_zero_check_digit() {
        assert!(!td3_line_2(&TD3_EMPTY_PERSONAL.replacen(
            "<<<<<<<<<<<<<<<0",
            "<<<<<<<<<<<<<<5<",
            1
        )));
    }

    // Each variant changes one field's check digit and recomputes the composite over the changed
    // line, so only that single check fails. Vectors computed with an independent 7-3-1 script. ~keep
    #[test]
    fn td3_rejects_a_single_wrong_check_digit_with_a_matching_composite() {
        for line in [
            "L898902C37UTO7408122F1204159ZE184226B<<<<<17",
            "L898902C36UTO7408123F1204159ZE184226B<<<<<13",
            "L898902C36UTO7408122F1204150ZE184226B<<<<<11",
            "L898902C36UTO7408122F1204159ZE184226B<<<<<21",
            "AB12345671UTO8501019M3001019<<<<<<<<<<<<<<55",
        ] {
            assert!(!td3_line_2(line), "{line}");
        }
    }

    #[test]
    fn td3_empty_personal_number_accepts_a_zero_check_digit() {
        assert!(td3_line_2(TD3_PERSONAL_ZERO));
    }

    #[test]
    fn td1_with_optional_data_in_both_lines_is_checked_by_the_composite() {
        assert!(td1(TD1_OPT));
        assert!(!td1(&TD1_OPT.replacen("ABC1234", "ABD1234", 1)));
        assert!(!td1(&TD1_OPT.replacen("XYZ9876", "XYZ9877", 1)));
    }

    #[test]
    fn td1_rejects_an_impossible_expiry_date_despite_valid_check_digits() {
        let line = "I<UTOD231458907<<<<<<<<<<<<<<<\n7408122F1213153UTO<<<<<<<<<<<2\nERIKSSON<<ANNA<MARIA<<<<<<<<<<";
        assert!(!td1(line));
    }

    #[test]
    fn td2_checks_every_field() {
        assert!(td2_line_2(TD2));
        assert!(td2_line_2("D231458907UTO7408122F1204159ABC12345"));
        assert!(!td2_line_2(&TD2.replacen("D231458907", "D231458906", 1)));
        assert!(!td2_line_2(&TD2.replacen("7408122", "7408123", 1)));
        assert!(!td2_line_2(&TD2.replacen("1204159", "1204158", 1)));
        assert!(!td2_line_2(&TD2.replacen("<<<<<<<6", "<<<<<<<7", 1)));
        assert!(!td2_line_2(&TD2[..35]));
    }

    #[test]
    fn td1_checks_every_field_and_the_line_structure() {
        assert!(td1(TD1));
        assert!(td1(&TD1.replace('\n', "\r\n")));
        assert!(!td1(&TD1.replacen("D231458907", "D231458906", 1)));
        assert!(!td1(&TD1.replacen("7408122F", "7408123F", 1)));
        assert!(!td1(&TD1.replacen("1204159UTO", "1204158UTO", 1)));
        assert!(!td1(&TD1.replacen("UTO<<<<<<<<<<<6", "UTO<<<<<<<<<<<7", 1)));
        assert!(!td1(&format!("{TD1}\nextra")));
        assert!(!td1(TD1.rsplit_once('\n').expect("three lines").0));
    }

    #[test]
    fn td3_rejects_a_birth_date_with_day_zero_despite_valid_check_digits() {
        assert!(!td3_line_2("L898902C36UTO7408007F1204159ZE184226B<<<<<10"));
    }

    #[test]
    fn td1_rejects_a_wrong_document_number_check_digit_with_a_matching_composite() {
        let line = "I<UTOD231458908<<<<<<<<<<<<<<<\n7408122F1204159UTO<<<<<<<<<<<3\nERIKSSON<<ANNA<MARIA<<<<<<<<<<";
        assert!(!td1(line));
    }
}
