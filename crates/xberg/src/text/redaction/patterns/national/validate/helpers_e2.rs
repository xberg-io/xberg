//! Check-digit helpers shared by the Americas validators.

/// Whether `digits` pass the Luhn check (ISO/IEC 7812-1, annex B).
pub(crate) fn luhn_valid(digits: &[u32]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| if i % 2 == 1 { cross(d * 2) } else { d })
        .sum();
    sum.is_multiple_of(10)
}

fn cross(n: u32) -> u32 {
    n / 10 + n % 10
}

/// Sum of each digit times the weight at the same position; extra digits or weights are ignored.
pub(crate) fn weighted_sum(digits: &[u32], weights: &[u32]) -> u32 {
    digits.iter().zip(weights).map(|(d, w)| d * w).sum()
}

/// Whether every digit equals the first.
pub(crate) fn all_same(digits: &[u32]) -> bool {
    digits.windows(2).all(|pair| pair[0] == pair[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luhn_accepts_the_canadian_specimen_and_rejects_a_changed_digit() {
        assert!(luhn_valid(&[0, 4, 6, 4, 5, 4, 2, 8, 6]));
        assert!(!luhn_valid(&[0, 4, 6, 4, 5, 4, 2, 8, 7]));
    }

    #[test]
    fn all_same_detects_repeated_digits() {
        assert!(all_same(&[1, 1, 1]));
        assert!(!all_same(&[1, 1, 2]));
    }

    #[test]
    fn weighted_sum_pairs_digits_with_weights() {
        assert_eq!(weighted_sum(&[1, 2, 3], &[4, 5, 6]), 32);
    }
}
