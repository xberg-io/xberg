//! Czech or Slovak: the rodné číslo has one format and one validity rule in both countries, so the
//! text around a candidate is the only evidence of which country issued it.

use super::KEYWORD_WINDOW;

/// Words found in Czech text and not in Slovak.
const CZECH: &[&str] = &[
    "příjmení",
    "jméno",
    "datum narození",
    "narozen",
    "občanský průkaz",
    "pojištěn",
    "česk",
];

/// Words found in Slovak text and not in Czech.
const SLOVAK: &[&str] = &[
    "priezvisko",
    "dátum narodenia",
    "narodený",
    "narodená",
    "občiansky preukaz",
    "poistenec",
    "slovensk",
];

/// 0 when the text around `start..end` does not point away from `country`, 1 when it contains
/// words of the other language only. Only `CZ` and `SK` are ranked; every other country is 0.
pub(super) fn mismatch(country: &str, text: &str, start: usize, end: usize) -> u8 {
    let (own, other) = match country {
        "CZ" => (CZECH, SLOVAK),
        "SK" => (SLOVAK, CZECH),
        _ => return 0,
    };
    let from = floor_boundary(text, start.saturating_sub(2 * KEYWORD_WINDOW));
    let to = ceil_boundary(text, end.saturating_add(2 * KEYWORD_WINDOW));
    let window = text[from..to].to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| window.contains(word));
    u8::from(has(other) && !has(own))
}

fn floor_boundary(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn ceil_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::mismatch;

    #[test]
    fn words_of_the_other_language_count_against_a_country() {
        let slovak = "Priezvisko Novák, RČ 850512/3451";
        assert_eq!(mismatch("CZ", slovak, 24, 35), 1);
        assert_eq!(mismatch("SK", slovak, 24, 35), 0);
        let czech = "Příjmení Novák, RČ 850512/3451";
        assert_eq!(mismatch("SK", czech, 22, 33), 1);
        assert_eq!(mismatch("CZ", czech, 22, 33), 0);
    }

    #[test]
    fn no_evidence_or_mixed_evidence_counts_against_neither() {
        assert_eq!(mismatch("CZ", "RČ 850512/3451", 3, 14), 0);
        assert_eq!(mismatch("SK", "RČ 850512/3451", 3, 14), 0);
        let mixed = "Příjmení / priezvisko RČ 850512/3451";
        assert_eq!(mismatch("CZ", mixed, 25, 36), 0);
        assert_eq!(mismatch("SK", mixed, 25, 36), 0);
        assert_eq!(mismatch("DE", "priezvisko", 0, 4), 0);
    }
}
