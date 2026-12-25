//! Keyword extraction module.
//!
//! Provides unified keyword extraction interface supporting multiple algorithms:
//! - YAKE (Yet Another Keyword Extractor) - statistical approach
//! - RAKE (Rapid Automatic Keyword Extraction) - co-occurrence based
//!
//! # Feature Flags
//!
//! - `keywords-yake`: Enable YAKE algorithm
//! - `keywords-rake`: Enable RAKE algorithm
//! - `keywords`: Enable both algorithms (default in `full` feature)
//!
//! # Examples
//!
//! ```rust,no_run
//! # #[cfg(feature = "keywords")]
//! # {
//! # use xberg::keywords::{extract_keywords, KeywordConfig};
//! let text = "Rust is a systems programming language focused on safety and performance.";
//!
//! // Use default algorithm (YAKE if available)
//! let config = KeywordConfig::default();
//! let keywords = extract_keywords(text, &config).unwrap();
//!
//! for keyword in keywords {
//!     println!("{}: {:.3}", keyword.text, keyword.score);
//! }
//! # }
//! ```
//!
//! ```rust,no_run
//! # #[cfg(feature = "keywords-rake")]
//! # {
//! # use xberg::keywords::{extract_keywords, KeywordAlgorithm, KeywordConfig};
//! // Use RAKE algorithm explicitly
//! let text = "Machine learning models require large datasets.";
//! let config = KeywordConfig {
//!     algorithm: KeywordAlgorithm::Rake,
//!     max_keywords: 5,
//!     min_score: 0.3,
//!     ..Default::default()
//! };
//!
//! let keywords = extract_keywords(text, &config).unwrap();
//! # }
//! ```

use crate::Result;
#[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
use crate::plugins::registry::get_post_processor_registry;
#[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
use once_cell::sync::OnceCell;
#[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
use std::sync::Arc;

pub use crate::core::config::keywords as config;
pub mod processor;
pub mod types;

#[cfg(feature = "keywords-yake")]
mod yake;

#[cfg(feature = "keywords-rake")]
mod rake;

pub use config::{KeywordConfig, NgramRange};
pub use processor::KeywordExtractor;

#[cfg(feature = "keywords-rake")]
pub use config::RakeParams;

#[cfg(feature = "keywords-yake")]
pub use config::YakeParams;
pub use types::{Keyword, KeywordAlgorithm};

/// Extract keywords from text using the specified algorithm.
///
/// This is the unified entry point for keyword extraction. The algorithm
/// used is determined by `config.algorithm`.
///
/// Stopwords are those of `config.language`; a `language` of `None` means English, as does
/// a code with no stopword list.
///
/// # Arguments
///
/// * `text` - The text to extract keywords from
/// * `config` - Keyword extraction configuration
///
/// # Returns
///
/// A vector of keywords sorted by relevance (highest score first).
///
/// # Errors
///
/// Returns an error if:
/// - The n-gram range is invalid
/// - The specified algorithm feature is not enabled
/// - Keyword extraction fails
///
/// # Examples
///
/// ```rust,no_run
/// # use xberg::keywords::{extract_keywords, KeywordConfig};
/// let text = "Document intelligence with Rust provides memory safety.";
/// let config = KeywordConfig {
///     max_keywords: 10,
///     language: Some("en".to_string()),
///     ..Default::default()
/// };
///
/// let keywords = extract_keywords(text, &config)?;
///
/// for keyword in keywords {
///     println!("{}: {:.3}", keyword.text, keyword.score);
/// }
/// # Ok::<(), xberg::XbergError>(())
/// ```
pub fn extract_keywords(text: &str, config: &KeywordConfig) -> Result<Vec<Keyword>> {
    extract_keywords_with_coverage(text, config).map(|(keywords, _)| keywords)
}

/// Number of evenly spaced windows scored when the text exceeds `max_input_bytes`.
const SAMPLE_WINDOWS: usize = 32;

/// Build the text to score: `text` itself within the budget, otherwise
/// `SAMPLE_WINDOWS` evenly spaced windows snapped to line breaks, joined by `\n`.
/// Returns the covered fraction when it sampled.
fn sample_text(text: &str, budget: usize) -> (std::borrow::Cow<'_, str>, Option<f64>) {
    if text.len() <= budget {
        return (std::borrow::Cow::Borrowed(text), None);
    }
    let window = (budget.saturating_sub(SAMPLE_WINDOWS - 1) / SAMPLE_WINDOWS).max(1);
    let span = text.len() - window;
    let mut sampled = String::with_capacity(budget);
    for i in 0..SAMPLE_WINDOWS {
        let raw_start = span * i / (SAMPLE_WINDOWS - 1);
        let raw_end = raw_start + window;
        let bytes = text.as_bytes();
        let start = if raw_start == 0 {
            0
        } else {
            match bytes[raw_start..raw_end].iter().position(|&b| b == b'\n') {
                Some(offset) => raw_start + offset + 1,
                None => text.ceil_char_boundary(raw_start),
            }
        };
        let end = if raw_end == text.len() {
            raw_end
        } else {
            match bytes[raw_start..raw_end].iter().rposition(|&b| b == b'\n') {
                Some(offset) => raw_start + offset,
                None => text.floor_char_boundary(raw_end),
            }
        };
        if start >= end {
            continue;
        }
        if !sampled.is_empty() {
            sampled.push('\n');
        }
        sampled.push_str(&text[start..end]);
    }
    let covered = sampled.len() as f64 / text.len() as f64;
    (std::borrow::Cow::Owned(sampled), Some(covered))
}

/// [`extract_keywords`] that also returns the fraction of `text` scored when it
/// was sampled down to `max_input_bytes` (`None` when the whole text was scored).
pub(crate) fn extract_keywords_with_coverage(
    text: &str,
    config: &KeywordConfig,
) -> Result<(Vec<Keyword>, Option<f64>)> {
    config.validate()?;

    let (scored, coverage) = sample_text(text, config.max_input_bytes);
    let sampled = coverage.is_some();
    let scored = scored.as_ref();

    let keywords = match config.algorithm {
        #[cfg(feature = "keywords-yake")]
        KeywordAlgorithm::Yake => yake::extract_keywords_yake(scored, config),

        #[cfg(not(feature = "keywords-yake"))]
        KeywordAlgorithm::Yake => Err(crate::XbergError::validation(
            "the `yake` keyword algorithm requires a build with the `keywords-yake` feature",
        )),

        #[cfg(feature = "keywords-rake")]
        KeywordAlgorithm::Rake => rake::extract_keywords_rake(scored, config),

        #[cfg(not(feature = "keywords-rake"))]
        KeywordAlgorithm::Rake => Err(crate::XbergError::validation(
            "the `rake` keyword algorithm requires a build with the `keywords-rake` feature",
        )),
    };

    let mut keywords = keywords?;
    if sampled {
        for keyword in &mut keywords {
            keyword.positions = None;
        }
        types::locate_all(&mut keywords, text);
    }
    Ok((keywords, coverage))
}

/// One-time initialization guard for the keyword extraction processor registry.
///
/// Set to `()` once registration succeeds. If registration fails the cell remains
/// empty, allowing the next call to retry.
#[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
static PROCESSOR_INITIALIZED: OnceCell<()> = OnceCell::new();

/// Ensure the keyword processor is registered.
///
/// This function is called automatically when needed.
/// It's safe to call multiple times - registration only happens once, unless
/// the global post-processor registry was cleared (e.g. by test teardown, see
/// #317), in which case the keyword processor is re-registered.
///
/// The `OnceCell` alone is not enough: `get_or_try_init` never re-runs its
/// closure once the cell is filled, so anything that later wipes the global
/// post-processor registry (such as
/// `plugins::registry::test_support::PostProcessorRegistryGuard`, whose
/// `acquire`/`drop` both call `clear_post_processors`) would otherwise leave
/// the keyword processor permanently missing for the rest of the process.
/// Checking the registry directly and re-registering when the entry is gone
/// makes this self-healing, mirroring `extractors::ensure_initialized`.
#[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
pub(crate) fn ensure_initialized() -> Result<()> {
    PROCESSOR_INITIALIZED.get_or_try_init(register_keyword_processor)?;

    let registry = get_post_processor_registry();
    let already_registered = registry
        .read()
        .list()
        .iter()
        .any(|name| name == processor::KEYWORD_PROCESSOR_NAME);

    if !already_registered {
        register_keyword_processor()?;
    }

    Ok(())
}

/// Register the keyword extraction processor with the global registry.
///
/// This function should be called once at application startup to register
/// the keyword extraction post-processor.
///
/// **Note:** This is called automatically on first use.
/// Explicit calling is optional.
///
/// # Example
///
/// Not run as a doctest: registration is `pub(crate)` and happens automatically on
/// first use, so there is no public call for this example to make. It documents the
/// in-crate call shape.
///
/// ```ignore
/// use xberg::keywords::register_keyword_processor;
///
/// # fn main() -> xberg::Result<()> {
/// register_keyword_processor()?;
/// # Ok(())
/// # }
/// ```
#[cfg_attr(alef, alef(skip))]
#[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
pub(crate) fn register_keyword_processor() -> Result<()> {
    crate::plugins::processor::register_post_processor_if_absent(Arc::new(KeywordExtractor)).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    fn post_processor_registry_lists(name: &str) -> bool {
        get_post_processor_registry()
            .read()
            .list()
            .iter()
            .any(|registered| registered == name)
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    const GLOBAL_REGISTRY_CHILD_ROOT: &str = "XBERG_KEYWORDS_GLOBAL_REGISTRY_CHILD";

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    fn run_global_registry_child(child: &str) {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let qualified = format!("{module}::{child}");
        crate::utils::test_support::run_child_test(&qualified, GLOBAL_REGISTRY_CHILD_ROOT, child, |_| {});
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    #[test]
    fn keyword_processor_recovers_after_a_post_processor_registry_guard_cycle() {
        run_global_registry_child("keyword_processor_recovers_after_a_post_processor_registry_guard_cycle_child");
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    #[test]
    #[ignore = "run in an isolated subprocess by the registry guard cycle test"]
    fn keyword_processor_recovers_after_a_post_processor_registry_guard_cycle_child() {
        if crate::utils::test_support::child_test_root(GLOBAL_REGISTRY_CHILD_ROOT).is_none() {
            return;
        }
        ensure_initialized().expect("first call must register the keyword processor");
        assert!(
            post_processor_registry_lists("keyword-extraction"),
            "keyword processor must be present immediately after ensure_initialized"
        );

        {
            use crate::plugins::registry::test_support::PostProcessorRegistryGuard;
            let _guard = PostProcessorRegistryGuard::acquire();
        }

        ensure_initialized().expect("ensure_initialized must remain Ok once already initialized");

        assert!(
            post_processor_registry_lists("keyword-extraction"),
            "keyword processor must still be registered after a PostProcessorRegistryGuard cycle"
        );
    }

    #[test]
    fn test_extract_keywords_default_algorithm() {
        let text = "Rust programming language provides memory safety and performance.";
        let config = KeywordConfig::default();

        let keywords = extract_keywords(text, &config).unwrap();

        assert!(!keywords.is_empty(), "Should extract keywords");
        assert!(keywords.len() <= config.max_keywords);
    }

    #[cfg(feature = "keywords-yake")]
    #[test]
    fn test_extract_keywords_yake() {
        let text = "Natural language processing using Rust is efficient and safe.";
        let config = KeywordConfig::yake();

        let keywords = extract_keywords(text, &config).unwrap();

        assert!(!keywords.is_empty());
        assert_eq!(keywords[0].algorithm, KeywordAlgorithm::Yake);
    }

    #[cfg(feature = "keywords-rake")]
    #[test]
    fn test_extract_keywords_rake() {
        let text = "Natural language processing using Rust is efficient and safe.";
        let config = KeywordConfig::rake();

        let keywords = extract_keywords(text, &config).unwrap();

        assert!(!keywords.is_empty());
        assert_eq!(keywords[0].algorithm, KeywordAlgorithm::Rake);
    }

    #[cfg(feature = "keywords-rake")]
    #[test]
    fn should_reject_directly_constructed_invalid_ngram_range() {
        let config = KeywordConfig {
            ngram_range: NgramRange { min: 0, max: 0 },
            ..KeywordConfig::rake()
        };

        let error = extract_keywords("Rust keyword extraction", &config).expect_err("invalid range must fail");

        match error {
            crate::XbergError::Validation { message, .. } => {
                assert_eq!(message, "ngram range minimum must be at least 1, got 0");
            }
            other => panic!("expected validation error, got {other:?}"),
        }
    }

    #[test]
    fn should_reject_ngram_max_above_limit_and_max_keywords_above_limit() {
        for config in [
            KeywordConfig {
                ngram_range: NgramRange { min: 1, max: 6 },
                ..Default::default()
            },
            KeywordConfig {
                max_keywords: 1001,
                ..Default::default()
            },
            KeywordConfig {
                max_input_bytes: 0,
                ..Default::default()
            },
        ] {
            assert!(
                matches!(
                    extract_keywords("some text", &config),
                    Err(crate::XbergError::Validation { .. })
                ),
                "{config:?} must be rejected"
            );
        }
        let at_limit = KeywordConfig {
            ngram_range: NgramRange { min: 1, max: 5 },
            max_keywords: 1000,
            ..Default::default()
        };
        assert!(extract_keywords("some text here", &at_limit).is_ok());
    }

    #[test]
    fn should_not_sample_text_within_the_budget() {
        let text = "alpha beta\ngamma delta\n".repeat(50);
        let (scored, coverage) = sample_text(&text, text.len());
        assert!(matches!(scored, std::borrow::Cow::Borrowed(_)));
        assert_eq!(coverage, None);
    }

    #[test]
    fn should_sample_windows_on_char_boundaries_within_budget() {
        let text = "héllo wörld ✓ 日本語\nsecond line ✓\n".repeat(2000);
        for budget in [1usize, 40, 500, 4096] {
            let (scored, coverage) = sample_text(&text, budget);
            let covered = coverage.expect("must sample");
            assert!(covered < 1.0);
            assert!(
                scored.len() <= budget.max(SAMPLE_WINDOWS * 2),
                "budget {budget}: {}",
                scored.len()
            );
        }
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    fn multi_part_text() -> (String, String) {
        let part_a = "The committee reviewed budget forecasts and staffing schedules every quarter.\n".repeat(1500);
        let part_b = "Photosynthesis in the chloroplast and the thylakoid of a leaf.\n".repeat(4000);
        let mixed = format!("{part_a}{part_b}");
        (mixed, part_b)
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    fn budget_configs() -> Vec<KeywordConfig> {
        let configs = vec![
            #[cfg(feature = "keywords-yake")]
            KeywordConfig::yake(),
            #[cfg(feature = "keywords-rake")]
            KeywordConfig::rake(),
        ];
        configs
    }

    /// Sorted by text, so that only the keywords and their scores are compared.
    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    fn by_text(mut keywords: Vec<Keyword>) -> Vec<Keyword> {
        keywords.sort_by(|a, b| a.text.cmp(&b.text));
        keywords
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    #[test]
    fn should_read_an_unset_language_as_english() {
        let (text, _) = multi_part_text();
        for config in budget_configs() {
            let unset = KeywordConfig {
                language: None,
                ..config.clone()
            };
            let english = KeywordConfig {
                language: Some("en".to_string()),
                ..config
            };

            assert_eq!(
                by_text(extract_keywords(&text, &unset).unwrap()),
                by_text(extract_keywords(&text, &english).unwrap())
            );
        }
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    #[test]
    fn should_return_identical_keywords_when_text_fits_the_budget() {
        let (text, _) = multi_part_text();
        for config in budget_configs() {
            let config = KeywordConfig {
                max_keywords: 1000,
                ..config
            };
            let default_budget = by_text(extract_keywords(&text, &config).unwrap());
            let generous = KeywordConfig {
                max_input_bytes: text.len() * 4,
                ..config.clone()
            };
            let (keywords, coverage) = extract_keywords_with_coverage(&text, &generous).unwrap();
            assert_eq!(coverage, None);
            assert_eq!(by_text(keywords), default_budget);
        }
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    #[test]
    fn should_sample_across_the_document_deterministically_with_valid_positions() {
        let (text, _) = multi_part_text();
        for config in budget_configs() {
            let config = KeywordConfig {
                max_input_bytes: text.len() / 4,
                max_keywords: 1000,
                ..config
            };
            let (first, coverage) = extract_keywords_with_coverage(&text, &config).unwrap();
            let (second, _) = extract_keywords_with_coverage(&text, &config).unwrap();
            assert_eq!(
                by_text(first.clone()),
                by_text(second),
                "{:?} sampling must be deterministic",
                config.algorithm
            );

            let covered = coverage.expect("text above the budget must report coverage");
            assert!(covered > 0.0 && covered <= 0.25, "covered {covered}");

            let top = extract_keywords(
                &text,
                &KeywordConfig {
                    max_keywords: 10,
                    ..config.clone()
                },
            )
            .unwrap();
            assert!(
                top.iter().any(|k| k.text.to_lowercase().contains("photosynthesis")
                    || k.text.to_lowercase().contains("chloroplast")
                    || k.text.to_lowercase().contains("thylakoid")),
                "{:?}: a part-B term must reach the top keywords, got {:?}",
                config.algorithm,
                top.iter().map(|k| &k.text).collect::<Vec<_>>()
            );

            let chars: Vec<char> = text.chars().collect();
            for keyword in &first {
                let positions = keyword.positions.as_ref().expect("sampled keyword must be located");
                let needle: Vec<char> = keyword.text.to_lowercase().chars().collect();
                for &position in positions {
                    let found: String = chars[position..position + needle.len()].iter().collect();
                    assert_eq!(found.to_lowercase(), keyword.text.to_lowercase());
                }
            }
        }
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    #[tokio::test]
    async fn should_warn_when_the_processor_samples() {
        use crate::plugins::PostProcessor;
        let (text, _) = multi_part_text();
        let mut result = crate::types::ExtractedDocument {
            content: text.clone(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        let config = crate::ExtractionConfig {
            keywords: Some(KeywordConfig {
                max_input_bytes: text.len() / 4,
                ..budget_configs().remove(0)
            }),
            ..Default::default()
        };
        KeywordExtractor.process(&mut result, &config).await.unwrap();
        assert!(result.extracted_keywords.is_some());
        let warning = result
            .processing_warnings
            .iter()
            .find(|w| w.source == "keyword_extraction")
            .expect("sampling must push a warning");
        assert!(warning.message.contains("max_input_bytes"), "{}", warning.message);
        assert!(warning.message.contains('%'), "{}", warning.message);
    }

    #[cfg(all(feature = "keywords-yake", feature = "keywords-rake"))]
    #[test]
    fn test_compare_algorithms() {
        let text = "Machine learning and artificial intelligence are transforming technology. \
                    Deep learning models require substantial computational resources.";

        let yake_config = KeywordConfig::yake().with_max_keywords(5);
        let yake_keywords = extract_keywords(text, &yake_config).unwrap();

        let rake_config = KeywordConfig::rake().with_max_keywords(5);
        let rake_keywords = extract_keywords(text, &rake_config).unwrap();

        assert!(!yake_keywords.is_empty());
        assert!(!rake_keywords.is_empty());

        assert!(yake_keywords.iter().all(|k| k.algorithm == KeywordAlgorithm::Yake));
        assert!(rake_keywords.iter().all(|k| k.algorithm == KeywordAlgorithm::Rake));

        println!(
            "YAKE keywords: {:?}",
            yake_keywords.iter().map(|k| &k.text).collect::<Vec<_>>()
        );
        println!(
            "RAKE keywords: {:?}",
            rake_keywords.iter().map(|k| &k.text).collect::<Vec<_>>()
        );
    }
}
