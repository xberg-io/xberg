//! Shared types for keyword extraction.

use serde::{Deserialize, Serialize};

/// Keyword algorithm selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum KeywordAlgorithm {
    /// YAKE (Yet Another Keyword Extractor) - statistical approach
    #[cfg(feature = "keywords-yake")]
    Yake,

    /// RAKE (Rapid Automatic Keyword Extraction) - co-occurrence based
    #[cfg(feature = "keywords-rake")]
    Rake,
}

impl Default for KeywordAlgorithm {
    fn default() -> Self {
        #[cfg(feature = "keywords-yake")]
        return Self::Yake;

        #[cfg(all(feature = "keywords-rake", not(feature = "keywords-yake")))]
        return Self::Rake;

        #[cfg(not(any(feature = "keywords-yake", feature = "keywords-rake")))]
        compile_error!("At least one keyword extraction feature must be enabled");
    }
}

/// Extracted keyword with metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct Keyword {
    /// The keyword text.
    pub text: String,

    /// Relevance score (higher is better, algorithm-specific range).
    pub score: f32,

    /// Algorithm that extracted this keyword.
    pub algorithm: KeywordAlgorithm,

    /// Optional positions where keyword appears in text (character offsets).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub positions: Option<Vec<usize>>,
}

impl Keyword {
    /// Populate `positions` with every character offset at which `text`
    /// occurs (case-insensitively) in `source` (#266).
    ///
    /// `positions` is `None` when `text` cannot be located in `source` at
    /// all — e.g. an algorithm normalised or stemmed the keyword text before
    /// returning it — rather than a misleading empty list.
    pub(crate) fn locate_in(&mut self, source: &str) {
        self.positions = find_positions(source, &self.text);
    }
}

/// Find every character offset at which `needle` occurs in `haystack`,
/// comparing ASCII case-insensitively (matches typical keyword casing
/// normalisation without corrupting offsets via full Unicode case-folding,
/// which can change a match's character count for some scripts).
///
/// Returns `None` when there is no match, and `Some` with one entry per
/// (possibly overlapping) occurrence otherwise, in ascending order.
pub(crate) fn find_positions(haystack: &str, needle: &str) -> Option<Vec<usize>> {
    let needle = needle.as_bytes();
    let haystack = haystack.as_bytes();
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }

    // Matching on UTF-8 bytes is exact for non-ASCII and case-insensitive for ASCII, and a valid
    // needle can only match at a character boundary, so the running counter yields char offsets.
    let mut positions = Vec::new();
    let mut char_index = 0usize;
    for start in 0..=(haystack.len() - needle.len()) {
        if (haystack[start] as i8) < -64 {
            continue;
        }
        if haystack[start..start + needle.len()].eq_ignore_ascii_case(needle) {
            positions.push(char_index);
        }
        char_index += 1;
    }

    if positions.is_empty() { None } else { Some(positions) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_find_positions_returns_none_for_empty_needle() {
        assert_eq!(find_positions("hello world", ""), None);
    }

    #[test]
    fn should_find_positions_returns_none_when_absent() {
        assert_eq!(find_positions("hello world", "xyz"), None);
    }

    #[test]
    fn should_find_positions_locates_single_occurrence() {
        assert_eq!(find_positions("machine learning is great", "learning"), Some(vec![8]));
    }

    #[test]
    fn should_find_positions_is_case_insensitive() {
        assert_eq!(find_positions("Machine Learning", "learning"), Some(vec![8]));
    }

    #[test]
    fn should_find_positions_locates_every_occurrence() {
        assert_eq!(
            find_positions("rust is rust, and rust rocks", "rust"),
            Some(vec![0, 8, 18])
        );
    }

    #[test]
    fn should_find_positions_counts_characters_not_bytes() {
        assert_eq!(find_positions("héllo ✓ Wörld ✓ wörld", "wörld"), Some(vec![8, 16]));
        assert_eq!(find_positions("日本語 日本", "日本"), Some(vec![0, 4]));
        assert_eq!(find_positions("aé", "é"), Some(vec![1]));
        assert_eq!(find_positions("é", "éé"), None);
    }

    #[test]
    fn should_locate_in_populates_offsets() {
        let mut keyword = Keyword {
            text: "learning".to_string(),
            score: 0.5,
            // Both variants are feature-gated, so naming one breaks any build without it;
            // these tests are about position offsets, not which algorithm produced them. ~keep
            algorithm: KeywordAlgorithm::default(),
            positions: None,
        };
        keyword.locate_in("machine learning is great");
        assert_eq!(keyword.positions, Some(vec![8]));
    }

    #[test]
    fn should_locate_in_is_none_when_keyword_not_found_verbatim() {
        let mut keyword = Keyword {
            text: "learn*".to_string(),
            score: 0.5,
            // Both variants are feature-gated, so naming one breaks any build without it;
            // these tests are about position offsets, not which algorithm produced them. ~keep
            algorithm: KeywordAlgorithm::default(),
            positions: None,
        };
        keyword.locate_in("machine learning is great");
        assert_eq!(keyword.positions, None);
    }
}
