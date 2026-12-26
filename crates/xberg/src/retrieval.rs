//! Combining ranked result lists. Retrieval itself is the caller's: xberg holds no index.

use std::collections::{BTreeMap, HashSet};

use crate::{Result, XbergError};

/// Merge ranked lists that the caller produced with Reciprocal Rank Fusion.
///
/// This function searches nothing: the caller runs each search and passes the rankings. Each list
/// in `ranked` holds item indices, best first, such as the order a BM25 search and a vector search
/// returned the same chunks in. An item scores `1 / (k + rank + 1)` in each list that holds it,
/// `rank` counting from zero, and its scores are summed. An index repeated within one list counts
/// once, at its first rank. `k` damps the weight of the top ranks; 60 is customary.
///
/// Returns `(index, score)` pairs, highest score first and ties by ascending index.
///
/// # Errors
///
/// [`XbergError::Validation`] when `k` is negative or not finite.
///
/// # Examples
///
/// ```
/// let fused = xberg::rrf_fuse(&[&[0, 1], &[1, 2]], 60.0)?;
/// let order: Vec<usize> = fused.iter().map(|(index, _)| *index).collect();
/// assert_eq!(order, [1, 0, 2]);
/// # Ok::<(), xberg::XbergError>(())
/// ```
#[cfg_attr(alef, alef(skip))]
pub fn rrf_fuse(ranked: &[&[usize]], k: f64) -> Result<Vec<(usize, f64)>> {
    if !k.is_finite() || k < 0.0 {
        return Err(XbergError::validation(format!(
            "rrf_fuse: k must be a finite number of at least 0, got {k}"
        )));
    }

    let mut scores: BTreeMap<usize, f64> = BTreeMap::new();
    for list in ranked {
        let mut seen = HashSet::new();
        for (rank, &index) in list.iter().enumerate() {
            if seen.insert(index) {
                *scores.entry(index).or_default() += 1.0 / (k + rank as f64 + 1.0);
            }
        }
    }

    let mut fused: Vec<(usize, f64)> = scores.into_iter().collect();
    // Stable, so equal scores keep the map's ascending index order. ~keep
    fused.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(fused)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_reciprocal_ranks_across_lists() {
        let fused = rrf_fuse(&[&[0, 1], &[1, 2]], 60.0).expect("fuses");
        assert_eq!(
            fused,
            vec![(1, 1.0 / 62.0 + 1.0 / 61.0), (0, 1.0 / 61.0), (2, 1.0 / 62.0)]
        );
    }

    #[test]
    fn no_lists_and_empty_lists_fuse_to_nothing() {
        assert_eq!(rrf_fuse(&[], 60.0).expect("fuses"), Vec::new());
        assert_eq!(rrf_fuse(&[&[], &[]], 60.0).expect("fuses"), Vec::new());
    }

    #[test]
    fn a_repeated_index_counts_once_at_its_first_rank() {
        let fused = rrf_fuse(&[&[3, 3, 4]], 60.0).expect("fuses");
        assert_eq!(fused, vec![(3, 1.0 / 61.0), (4, 1.0 / 63.0)]);
    }

    #[test]
    fn equal_scores_are_ordered_by_index() {
        let fused = rrf_fuse(&[&[5, 2], &[2, 5]], 0.0).expect("fuses");
        assert_eq!(fused, vec![(2, 1.5), (5, 1.5)]);
    }

    #[test]
    fn a_negative_or_non_finite_k_is_rejected() {
        for k in [-1.0, f64::NAN, f64::INFINITY] {
            let error = rrf_fuse(&[&[0]], k).expect_err("invalid k");
            assert!(matches!(error, XbergError::Validation { .. }), "k={k}: {error}");
        }
    }
}
