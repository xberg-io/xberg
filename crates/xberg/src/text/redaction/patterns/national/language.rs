//! Czech or Slovak: the rodné číslo has one format and one validity rule in both countries, so the
//! text around a candidate is the only evidence of which country issued it.

use super::KEYWORD_WINDOW;

/// Words found in Czech text and not in Slovak: surname, birth and document labels, never a
/// country name, which a text of either language mentions.
const CZECH: &[&str] = &[
    "příjmení",
    "jméno",
    "datum narození",
    "narozen",
    "občanský průkaz",
    "pojištěn",
];

/// Words found in Slovak text and not in Czech.
const SLOVAK: &[&str] = &[
    "priezvisko",
    "dátum narodenia",
    "narodený",
    "narodená",
    "občiansky preukaz",
    "poistenec",
];

/// 0 when the text around `start..end` does not point away from `country`, 1 when it contains
/// words of the other language only. Only `CZ` and `SK` are ranked; every other country is 0.
pub(super) fn mismatch(country: &str, text: &str, start: usize, end: usize) -> u8 {
    let (own, other) = match country {
        "CZ" => (CZECH, SLOVAK),
        "SK" => (SLOVAK, CZECH),
        _ => return 0,
    };
    let from = ceil_boundary(text, start.saturating_sub(2 * KEYWORD_WINDOW));
    let to = floor_boundary(text, end.saturating_add(2 * KEYWORD_WINDOW));
    let window = text[from..to].to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| window.contains(word));
    u8::from(has(other) && !has(own))
}

/// The window shrinks to whole characters, so a keyword straddling its edge is not seen.
fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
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
    use super::KEYWORD_WINDOW;
    use super::mismatch;

    const NUMBER: &str = "850512/3451";

    fn span(text: &str) -> (usize, usize) {
        let start = text.find(NUMBER).expect("text holds the number");
        (start, start + NUMBER.len())
    }

    fn rank(country: &str, text: &str) -> u8 {
        let (start, end) = span(text);
        mismatch(country, text, start, end)
    }

    #[test]
    fn words_of_the_other_language_count_against_a_country() {
        let slovak = "Priezvisko Novák, RČ 850512/3451";
        assert_eq!(span(slovak), (23, 34));
        assert_eq!(rank("CZ", slovak), 1);
        assert_eq!(rank("SK", slovak), 0);
        let czech = "Příjmení Novák, RČ 850512/3451";
        assert_eq!(span(czech), (24, 35));
        assert_eq!(rank("SK", czech), 1);
        assert_eq!(rank("CZ", czech), 0);
    }

    #[test]
    fn no_evidence_or_mixed_evidence_counts_against_neither() {
        assert_eq!(rank("CZ", "RČ 850512/3451"), 0);
        assert_eq!(rank("SK", "RČ 850512/3451"), 0);
        let mixed = "Příjmení / priezvisko RČ 850512/3451";
        assert_eq!(rank("CZ", mixed), 0);
        assert_eq!(rank("SK", mixed), 0);
        assert_eq!(mismatch("DE", "priezvisko", 0, 4), 0);
    }

    #[test]
    fn a_country_name_is_not_evidence_of_the_language() {
        for text in [
            "Česká republika, RČ 850512/3451",
            "Slovensko, RČ 850512/3451",
            "Slovenská republika, RČ 850512/3451",
            "Czech Republic česk, RČ 850512/3451",
        ] {
            assert_eq!(rank("CZ", text), 0, "{text}");
            assert_eq!(rank("SK", text), 0, "{text}");
        }
        let slovak_surname = "Slovensko, Priezvisko Novák, RČ 850512/3451";
        assert_eq!(rank("CZ", slovak_surname), 1);
        assert_eq!(rank("SK", slovak_surname), 0);
    }

    #[test]
    fn evidence_beyond_twice_the_keyword_window_is_ignored_and_nearer_evidence_counts() {
        let reach = 2 * KEYWORD_WINDOW;
        let label = "Priezvisko";
        let near = format!("{label}{}{NUMBER}", " ".repeat(reach - label.len()));
        let far = format!("{label}{}{NUMBER}", " ".repeat(reach - label.len() + 1));
        assert_eq!(rank("CZ", &near), 1);
        assert_eq!(rank("CZ", &far), 0);
        let near_after = format!("{NUMBER}{}{label}", " ".repeat(reach - label.len()));
        let far_after = format!("{NUMBER}{}{label}", " ".repeat(reach - label.len() + 1));
        assert_eq!(rank("CZ", &near_after), 1);
        assert_eq!(rank("CZ", &far_after), 0);
    }

    #[test]
    fn a_window_edge_inside_a_multibyte_character_neither_panics_nor_sees_the_keyword() {
        let reach = 2 * KEYWORD_WINDOW;
        // The label's last character, `á`, spans the window end exactly.
        let label = "narodená";
        let pad = reach - label.len() + 1;
        let straddling = format!("{NUMBER}{}{label}", " ".repeat(pad));
        let inside = format!("{NUMBER}{}{label}", " ".repeat(pad - 1));
        assert_eq!(rank("CZ", &straddling), 0);
        assert_eq!(rank("CZ", &inside), 1);
        // A two-byte filler puts the start edge inside a character.
        let filler = "ž".repeat(reach / 2 + 1);
        let leading = format!("Priezvisko {filler} {NUMBER}");
        assert_eq!(rank("CZ", &leading), 0);
        let leading_near = format!("{filler} Priezvisko {NUMBER}");
        assert_eq!(rank("CZ", &leading_near), 1);
    }
}
