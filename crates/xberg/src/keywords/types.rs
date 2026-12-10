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

/// Populate `positions` on every keyword with each character offset at which its
/// text occurs (case-insensitively, ASCII folding only) in `source` (#266).
///
/// One Aho-Corasick pass over `source` serves all keywords instead of one scan per
/// keyword. `positions` is `None` when a keyword cannot be located verbatim (an
/// algorithm may have normalised or stemmed it), never a misleading empty list.
pub(crate) fn locate_all(keywords: &mut [Keyword], source: &str) {
    use aho_corasick::{AhoCorasick, MatchKind};

    let mut per_keyword: Vec<Vec<usize>> = vec![Vec::new(); keywords.len()];
    let searchable: Vec<usize> = (0..keywords.len()).filter(|&i| !keywords[i].text.is_empty()).collect();

    if !searchable.is_empty()
        && let Ok(automaton) = AhoCorasick::builder()
            .ascii_case_insensitive(true)
            .match_kind(MatchKind::Standard)
            .build(searchable.iter().map(|&i| keywords[i].text.as_bytes()))
    {
        // Overlapping matches arrive ordered by end offset, so sort by start to let one
        // running character counter convert every byte offset. A valid UTF-8 needle only
        // matches at a character boundary.
        let mut hits: Vec<(usize, usize)> = automaton
            .find_overlapping_iter(source.as_bytes())
            .map(|m| (m.start(), searchable[m.pattern().as_usize()]))
            .collect();
        hits.sort_unstable();

        let bytes = source.as_bytes();
        let mut byte_cursor = 0usize;
        let mut char_index = 0usize;
        for (start, keyword_idx) in hits {
            char_index += bytes[byte_cursor..start].iter().filter(|&&b| (b as i8) >= -64).count();
            byte_cursor = start;
            per_keyword[keyword_idx].push(char_index);
        }
    }

    for (keyword, positions) in keywords.iter_mut().zip(per_keyword) {
        keyword.positions = if positions.is_empty() { None } else { Some(positions) };
    }
}

/// Find every character offset at which `needle` occurs in `haystack`,
/// comparing ASCII case-insensitively (matches typical keyword casing
/// normalisation without corrupting offsets via full Unicode case-folding,
/// which can change a match's character count for some scripts).
///
/// Returns `None` when there is no match, and `Some` with one entry per
/// (possibly overlapping) occurrence otherwise, in ascending order. Reference
/// implementation that [`locate_all`] must agree with.
#[cfg(test)]
pub(crate) fn find_positions(haystack: &str, needle: &str) -> Option<Vec<usize>> {
    let needle = needle.as_bytes();
    let haystack = haystack.as_bytes();
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }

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
    fn should_locate_all_populates_offsets() {
        let mut keyword = Keyword {
            text: "learning".to_string(),
            score: 0.5,
            // Both variants are feature-gated, so naming one breaks any build without it;
            // these tests are about position offsets, not which algorithm produced them. ~keep
            algorithm: KeywordAlgorithm::default(),
            positions: None,
        };
        locate_all(std::slice::from_mut(&mut keyword), "machine learning is great");
        assert_eq!(keyword.positions, Some(vec![8]));
    }

    #[test]
    fn should_locate_all_is_none_when_keyword_not_found_verbatim() {
        let mut keyword = Keyword {
            text: "learn*".to_string(),
            score: 0.5,
            // Both variants are feature-gated, so naming one breaks any build without it;
            // these tests are about position offsets, not which algorithm produced them. ~keep
            algorithm: KeywordAlgorithm::default(),
            positions: None,
        };
        locate_all(std::slice::from_mut(&mut keyword), "machine learning is great");
        assert_eq!(keyword.positions, None);
    }

    #[test]
    fn should_locate_all_agree_with_per_keyword_scan_on_multibyte_text() {
        let source = "Héllo wörld ✓ 日本語 日本 rust Rust RUST, aaa aaaa éé É wörld";
        let texts = [
            "wörld", "日本", "rust", "aa", "aaa", "é", "éé", "", "absent", "ö", "✓ 日",
        ];
        let mut keywords: Vec<Keyword> = texts
            .iter()
            .map(|t| Keyword {
                text: (*t).to_string(),
                score: 0.0,
                algorithm: KeywordAlgorithm::default(),
                positions: None,
            })
            .collect();
        locate_all(&mut keywords, source);
        for keyword in &keywords {
            assert_eq!(
                keyword.positions,
                find_positions(source, &keyword.text),
                "{:?}",
                keyword.text
            );
        }
        assert!(
            keywords
                .iter()
                .any(|k| k.positions.as_ref().is_some_and(|p| p.len() > 1))
        );
    }
}
