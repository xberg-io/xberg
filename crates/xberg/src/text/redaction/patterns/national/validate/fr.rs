//! French identifier validators.

/// Numéro d'inscription au répertoire (NIR) with its two-digit key, per the INSEE schema `nir`:
/// sex `1` or `2`, two-digit birth year, birth month `01`-`12`, a five-character place code whose
/// department may be `2A` or `2B`, a three-digit order number and the key. The key is 97 minus the
/// remainder of the 13-digit NIR divided by 97; for a Corsican department the letter is replaced by
/// `0` and 1,000,000 (`2A`) or 2,000,000 (`2B`) is subtracted first.
///
/// Birth months other than `01`-`12`, which INSEE reserves for unknown months, are not matched.
pub(crate) fn nir(raw: &str) -> bool {
    let compact: String = raw.chars().filter(|c| *c != ' ').collect();
    if compact.len() != 15 || !compact.is_ascii() {
        return false;
    }
    let bytes = compact.as_bytes();
    if !matches!(bytes[0], b'1' | b'2') {
        return false;
    }
    let Ok(month) = compact[3..5].parse::<u32>() else {
        return false;
    };
    if !(1..=12).contains(&month) {
        return false;
    }
    let corsica = match &compact[5..7] {
        "2A" => 1_000_000,
        "2B" => 2_000_000,
        _ => 0,
    };
    let body = if corsica == 0 {
        compact[..13].to_string()
    } else {
        format!("{}0{}", &compact[..6], &compact[7..13])
    };
    if !body.bytes().all(|b| b.is_ascii_digit()) || !compact[13..].bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let (Ok(number), Ok(key)) = (body.parse::<u64>(), compact[13..].parse::<u64>()) else {
        return false;
    };
    number.checked_sub(corsica).is_some_and(|n| 97 - n % 97 == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nir_checks_the_key_modulo_97() {
        assert!(nir("185057800608491"));
        assert!(nir("1 85 05 78 006 084 91"));
        assert!(nir("255081416802538"));
        assert!(!nir("185057800608492"));
        assert!(!nir("185057800608400"));
    }

    #[test]
    fn nir_subtracts_the_corsican_offset_before_taking_the_key() {
        assert!(nir("184122A00407175"));
        assert!(nir("291032B01102679"));
        assert!(!nir("184122B00407175"));
        assert!(!nir("291032A01102679"));
        assert!(!nir("184122A00407176"));
    }

    #[test]
    fn nir_requires_a_known_sex_and_a_calendar_month() {
        // Keys are valid for each vector, so only the structure rule decides. ~keep
        assert!(!nir("385057800608488"));
        assert!(!nir("185137800608425"));
        assert!(!nir("185007800608411"));
    }

    #[test]
    fn nir_rejects_letters_outside_the_department() {
        assert!(!nir("18412AA00407175"));
        assert!(!nir("184122C00407175"));
    }
}
