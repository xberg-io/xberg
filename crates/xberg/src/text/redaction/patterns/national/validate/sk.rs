//! Slovak identifier validators.

/// Rodné číslo, issued under the same rules as the Czech birth number (Act 301/1995 Coll. of the
/// Slovak Republic).
pub(crate) fn birth_number(raw: &str) -> bool {
    super::cz::birth_number(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn birth_number_follows_the_czech_rules() {
        assert!(birth_number("850512/3451"));
        assert!(!birth_number("850512/3452"));
    }
}
