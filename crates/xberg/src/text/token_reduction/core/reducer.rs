use crate::error::Result;
use crate::text::token_reduction::{
    config::{ReductionLevel, TokenReductionConfig},
    filters::{
        FilterPipeline, extract_and_preserve_code, is_markdown_header, is_markdown_list, restore_preserved_blocks,
    },
    semantic::SemanticAnalyzer,
    simd_text::SimdTextProcessor,
};
use ahash::AHashMap;
#[cfg(all(test, not(target_arch = "wasm32")))]
use rayon::prelude::*;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

use super::punctuation::PunctuationCleaner;
use super::sentence_selection::SentenceSelector;
use super::word_filtering::WordFilter;

/// Orchestrates the token-reduction pipeline: SIMD scanning, filter chain, and optional semantic clustering.
pub(crate) struct TokenReducer {
    config: Arc<TokenReductionConfig>,
    text_processor: SimdTextProcessor,
    filter_pipeline: FilterPipeline,
    semantic_analyzer: Option<SemanticAnalyzer>,
    word_filter: WordFilter,
}

impl TokenReducer {
    pub(crate) fn new(config: &TokenReductionConfig, language_hint: Option<&str>) -> Result<Self> {
        let config = Arc::new(config.clone());
        let language = language_hint
            .or(config.language_hint.as_deref())
            .unwrap_or("en")
            .to_string();

        let text_processor = SimdTextProcessor::new();
        let filter_pipeline = FilterPipeline::new(&config, &language)?;

        let semantic_analyzer = if matches!(config.level, ReductionLevel::Maximum) {
            Some(SemanticAnalyzer::new(&language).preserving_important_words(config.preserve_important_words))
        } else {
            None
        };

        let word_filter = WordFilter::new(config.preserve_important_words);

        Ok(Self {
            config,
            text_processor,
            filter_pipeline,
            semantic_analyzer,
            word_filter,
        })
    }

    pub(crate) fn reduce(&self, text: &str) -> String {
        if text.is_empty() || matches!(self.config.level, ReductionLevel::Off) {
            return text.to_string();
        }

        let nfc_string;
        let working_text = if text.is_ascii() {
            text
        } else {
            nfc_string = text.nfc().collect::<String>();
            &nfc_string
        };

        if self.config.preserve_markdown {
            self.reduce_prose_lines(working_text)
        } else {
            self.reduce_at_level(working_text)
        }
    }

    /// Reduce each prose line on its own and leave the structural ones, code blocks and display
    /// math as they are: the whole-text passes rejoin chunks, words and sentences without their newlines.
    fn reduce_prose_lines(&self, text: &str) -> String {
        let mut open_block: Option<&str> = None;
        let lines: Vec<String> = text
            .split('\n')
            .map(|line| {
                if let Some(delimiter) = open_block {
                    if closes_block(line, delimiter) {
                        open_block = None;
                    }
                    return line.to_string();
                }
                open_block = block_delimiter(line);
                if open_block.is_some() || is_structural_line(line) {
                    line.to_string()
                } else {
                    self.reduce_prose_line(line)
                }
            })
            .collect();
        lines.join("\n")
    }

    /// Reduce one prose line between its edges: the indent keeps a continuation line inside
    /// its list item, and two trailing spaces are a hard line break.
    fn reduce_prose_line(&self, line: &str) -> String {
        let body = line.trim_start();
        let indent = &line[..line.len() - body.len()];
        let prose = body.trim_end();
        let trailing = &body[prose.len()..];
        let hard_break = if trailing.trim_end_matches('\r').ends_with("  ") {
            trailing
        } else {
            ""
        };

        let reduced = self.reduce_at_level(prose);
        if reduced.is_empty() {
            reduced
        } else {
            format!("{indent}{reduced}{hard_break}")
        }
    }

    fn reduce_at_level(&self, working_text: &str) -> String {
        match self.config.level {
            ReductionLevel::Off => working_text.to_string(),
            ReductionLevel::Light => self.apply_light_reduction_optimized(working_text),
            ReductionLevel::Moderate => self.apply_moderate_reduction_optimized(working_text),
            ReductionLevel::Aggressive => self.apply_aggressive_reduction_optimized(working_text),
            ReductionLevel::Maximum => self.apply_maximum_reduction_optimized(working_text),
        }
    }

    #[cfg(test)]
    pub(crate) fn batch_reduce(&self, texts: &[String]) -> Vec<String> {
        if !self.config.enable_parallel || texts.len() < 2 {
            return texts.iter().map(|text| self.reduce(text)).collect();
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            texts.par_iter().map(|text| self.reduce(text.as_str())).collect()
        }
        #[cfg(target_arch = "wasm32")]
        {
            texts.iter().map(|text| self.reduce(text)).collect()
        }
    }

    fn apply_light_reduction_optimized(&self, text: &str) -> String {
        let mut code = AHashMap::new();
        let prose = if self.config.preserve_code {
            extract_and_preserve_code(text, &mut code)
        } else {
            text.to_string()
        };
        let cleaned = if self.config.use_simd {
            self.text_processor.clean_punctuation(&prose)
        } else {
            PunctuationCleaner::clean_punctuation_optimized(&prose)
        };

        let mut result = restore_preserved_blocks(&cleaned, &code);
        result = self.filter_pipeline.apply_light_filters(&result);
        result.trim().to_string()
    }

    fn apply_moderate_reduction_optimized(&self, text: &str) -> String {
        let result = self.apply_light_reduction_optimized(text);
        self.filter_pipeline.apply_moderate_filters(&result)
    }

    fn apply_aggressive_reduction_optimized(&self, text: &str) -> String {
        let mut result = self.apply_moderate_reduction_optimized(text);

        result = self.word_filter.remove_additional_common_words(&result);
        SentenceSelector::apply_sentence_selection(&result)
    }

    fn apply_maximum_reduction_optimized(&self, text: &str) -> String {
        let mut result = self.apply_aggressive_reduction_optimized(text);

        if let Some(ref analyzer) = self.semantic_analyzer
            && self.config.enable_semantic_clustering
        {
            result = analyzer.apply_hypernym_compression(&result, self.config.target_reduction);
        }

        result
    }
}

const DISPLAY_MATH_DELIMITER: &str = "$$";

/// The delimiter of the code or display math block that `line` opens, if it opens one, also
/// when the block is the first thing in a list item.
fn block_delimiter(line: &str) -> Option<&str> {
    let trimmed = strip_list_marker(line.trim_start());
    if trimmed.trim_end() == DISPLAY_MATH_DELIMITER {
        return Some(DISPLAY_MATH_DELIMITER);
    }
    let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = trimmed.len() - trimmed.trim_start_matches(marker).len();
    (length >= 3).then(|| &trimmed[..length])
}

fn closes_block(line: &str, delimiter: &str) -> bool {
    if delimiter == DISPLAY_MATH_DELIMITER {
        line.trim() == delimiter
    } else {
        line.trim_start().starts_with(delimiter)
    }
}

/// `trimmed` without its leading bullet or ordered-list marker.
fn strip_list_marker(trimmed: &str) -> &str {
    let after_digits = trimmed.trim_start_matches(|c: char| c.is_ascii_digit());
    let marker_end = if after_digits.len() < trimmed.len() {
        after_digits.strip_prefix(['.', ')'])
    } else {
        trimmed.strip_prefix(['-', '*', '+'])
    };
    marker_end
        .and_then(|rest| rest.strip_prefix(' '))
        .map_or(trimmed, str::trim_start)
}

/// Display math written as `$$tex$$` on one line.
fn is_one_line_display_math(line: &str) -> bool {
    line.len() > 2 * DISPLAY_MATH_DELIMITER.len()
        && line.starts_with(DISPLAY_MATH_DELIMITER)
        && line.ends_with(DISPLAY_MATH_DELIMITER)
}

/// Whether the line's markup or indentation carries structure that word removal would break.
fn is_structural_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    let after_digits = trimmed.trim_start_matches(|c: char| c.is_ascii_digit());
    let ordered_item =
        after_digits.len() < trimmed.len() && (after_digits.starts_with(". ") || after_digits.starts_with(") "));
    ordered_item
        || line.starts_with("    ")
        || line.starts_with('\t')
        || is_one_line_display_math(trimmed.trim_end())
        || trimmed.starts_with(['|', '>'])
        || trimmed.starts_with("<!--")
        || is_markdown_header(line)
        || is_markdown_list(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_leave_code_blocks_and_structural_lines_untouched_when_preserving_markdown() {
        let structural = "# The Title\n```\nthe code is here\n```\n1. the first\n> the quote\n    the block\n\
            $$\nthe sum of the terms\n$$\n- ```\n  the code in the item\n  ```\n\
            1. $$\n   the value of the item\n   $$\n$$a = i + the$$";
        let prose = "The quick brown fox is jumping over the lazy dog and running through the forest";
        let config = TokenReductionConfig {
            level: ReductionLevel::Maximum,
            preserve_markdown: true,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, Some("en")).unwrap();

        assert_eq!(reducer.reduce(structural), structural);
        // Prose after the last block is still reduced, so every block was closed.
        let followed = reducer.reduce(&format!("{structural}\n{prose}"));
        assert_eq!(followed, format!("{structural}\n{}", reducer.reduce(prose)));
        assert_ne!(reducer.reduce(prose), prose);
    }

    #[test]
    fn should_keep_the_indent_and_hard_break_of_a_prose_line_when_preserving_markdown() {
        let input = "- item\n\n  the continuation of the item  \n  the report";

        for (level, expected) in [
            (
                ReductionLevel::Light,
                "- item\n\n  the continuation of the item  \n  the report",
            ),
            (ReductionLevel::Moderate, "- item\n\n  continuation item  \n  report"),
        ] {
            let config = TokenReductionConfig {
                level,
                preserve_markdown: true,
                ..Default::default()
            };

            let reducer = TokenReducer::new(&config, Some("en")).unwrap();

            assert_eq!(reducer.reduce(input), expected, "{level:?}");
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn should_keep_all_of_a_long_text_for_any_worker_count() {
        let input = "中".repeat(400);
        let reducer = TokenReducer::new(&TokenReductionConfig::default(), Some("zh")).unwrap();

        for threads in [2, 3, 7, 12] {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();

            let reduced = pool.install(|| reducer.reduce(&input));

            assert_eq!(reduced.replace(' ', ""), input, "{threads} threads");
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn should_reduce_a_long_text_the_same_for_any_worker_count() {
        let input = "quarterly revenue 3.14 ".repeat(100);
        let reducer = TokenReducer::new(&TokenReductionConfig::default(), Some("en")).unwrap();

        for threads in [1, 2, 7, 12] {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();

            let reduced = pool.install(|| reducer.reduce(&input));

            assert_eq!(reduced, input.trim_end(), "{threads} threads");
        }
    }

    #[test]
    fn should_leave_inline_code_as_written() {
        let input = "Loop with `for i in 0.. {}` and `ok!!! ` here.";

        for use_simd in [true, false] {
            let config = TokenReductionConfig {
                level: ReductionLevel::Light,
                use_simd,
                ..Default::default()
            };

            let reducer = TokenReducer::new(&config, Some("en")).unwrap();

            assert_eq!(reducer.reduce(input), input, "use_simd: {use_simd}");
        }
    }

    #[test]
    fn test_light_reduction() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Light,
            use_simd: false,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        let input = "Hello   world!!!   How are you???";
        let result = reducer.reduce(input);

        assert!(result.len() < input.len());
        assert!(!result.contains("   "));
    }

    #[test]
    fn test_moderate_reduction() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Moderate,
            use_simd: false,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, Some("en")).unwrap();
        let input = "The quick brown fox is jumping over the lazy dog";
        let result = reducer.reduce(input);

        assert!(result.len() < input.len());
        assert!(result.contains("quick"));
        assert!(result.contains("brown"));
        assert!(result.contains("fox"));
    }

    #[test]
    fn test_batch_processing() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Light,
            enable_parallel: false,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        let inputs: Vec<String> = vec![
            "Hello  world!".to_string(),
            "How   are you?".to_string(),
            "Fine,  thanks!".to_string(),
        ];
        let results = reducer.batch_reduce(&inputs);

        assert_eq!(results.len(), inputs.len());
        for result in &results {
            assert!(!result.contains("  "));
        }
    }

    #[test]
    fn test_aggressive_reduction() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Aggressive,
            use_simd: false,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, Some("en")).unwrap();
        let input = "The quick brown fox is jumping over the lazy dog and running through the forest";
        let result = reducer.reduce(input);

        assert!(result.len() < input.len());
        assert!(!result.is_empty());
    }

    #[test]
    fn test_maximum_reduction() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Maximum,
            use_simd: false,
            enable_semantic_clustering: true,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, Some("en")).unwrap();
        let input = "The quick brown fox is jumping over the lazy dog and running through the forest";
        let result = reducer.reduce(input);

        assert!(result.len() < input.len());
        assert!(!result.is_empty());
    }

    #[test]
    fn test_empty_text_handling() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Moderate,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        assert_eq!(reducer.reduce(""), "");
        let result = reducer.reduce("   ");
        assert!(result == "   " || result.is_empty());
    }

    #[test]
    fn test_off_mode_preserves_text() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Off,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        let input = "Text   with    multiple   spaces!!!";
        assert_eq!(reducer.reduce(input), input);
    }

    #[test]
    fn test_parallel_batch_processing() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Light,
            enable_parallel: true,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        let inputs: Vec<String> = vec![
            "First text  with spaces".to_string(),
            "Second  text with  spaces".to_string(),
            "Third   text  with spaces".to_string(),
        ];
        let results = reducer.batch_reduce(&inputs);

        assert_eq!(results.len(), inputs.len());
        for result in &results {
            assert!(!result.contains("  "));
        }
    }

    #[test]
    fn test_cjk_text_handling() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Moderate,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, Some("zh")).unwrap();
        let input = "这是中文文本测试";
        let result = reducer.reduce(input);

        assert!(!result.is_empty());
    }

    #[test]
    fn test_mixed_language_text() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Moderate,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        let input = "This is English text 这是中文 and some more English";
        let result = reducer.reduce(input);

        assert!(!result.is_empty());
        assert!(result.contains("English") || result.contains("中"));
    }

    #[test]
    fn test_unicode_normalization_ascii() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Light,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        let input = "Pure ASCII text without special characters";
        let result = reducer.reduce(input);

        assert!(result.contains("ASCII"));
    }

    #[test]
    fn test_unicode_normalization_non_ascii() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Light,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        let input = "Café naïve résumé";
        let result = reducer.reduce(input);

        assert!(result.contains("Café") || result.contains("Cafe"));
    }

    #[test]
    fn test_single_text_vs_batch() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Moderate,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        let text = "The quick brown fox jumps over the lazy dog";

        let single_result = reducer.reduce(text);
        let batch_results = reducer.batch_reduce(&[text.to_string()]);

        assert_eq!(single_result, batch_results[0]);
    }

    #[test]
    fn test_important_word_preservation() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Aggressive,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        let input = "The IMPORTANT word COVID-19 and 12345 numbers should be preserved";
        let result = reducer.reduce(input);

        assert!(result.contains("IMPORTANT") || result.contains("COVID") || result.contains("12345"));
    }

    #[test]
    fn test_preserve_important_words_false_is_wired_through_to_the_word_filter() {
        // Same fixture shape as `word_filtering::tests::IMPORTANT_WORD_FIXTURE`:
        // enough unique long words to keep the primary filtering path active
        // (never falling back to "keep everything >= 3 chars"), plus a short,
        // thrice-repeated all-caps acronym that only the important-word guard
        // saves (#269). ~keep
        let input = "documentation implementation specification organization architecture \
             infrastructure optimization configuration authentication authorization synchronization \
             virtualization containerization orchestration serialization CEO CEO CEO";

        let preserving = TokenReductionConfig {
            level: ReductionLevel::Aggressive,
            preserve_important_words: true,
            ..Default::default()
        };
        let dropping = TokenReductionConfig {
            level: ReductionLevel::Aggressive,
            preserve_important_words: false,
            ..Default::default()
        };

        let preserving_result = TokenReducer::new(&preserving, Some("en")).unwrap().reduce(input);
        let dropping_result = TokenReducer::new(&dropping, Some("en")).unwrap().reduce(input);

        assert!(
            preserving_result.contains("CEO"),
            "preserve_important_words: true must keep CEO, got: {preserving_result}"
        );
        assert!(
            !dropping_result.contains("CEO"),
            "preserve_important_words: false must let CEO be removed, got: {dropping_result}"
        );
    }

    #[test]
    fn test_technical_terms_preservation() {
        let config = TokenReductionConfig {
            level: ReductionLevel::Aggressive,
            ..Default::default()
        };

        let reducer = TokenReducer::new(&config, None).unwrap();
        let input = "The implementation uses PyTorch and TensorFlow frameworks";
        let result = reducer.reduce(input);

        assert!(result.contains("PyTorch") || result.contains("TensorFlow"));
    }
}
