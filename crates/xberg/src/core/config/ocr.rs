//! OCR configuration.
//!
//! Defines OCR-specific configuration including backend selection, language settings,
//! Tesseract-specific parameters, quality thresholds, and multi-backend pipeline config.

use serde::{Deserialize, Deserializer, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

use super::formats::OutputFormat;
use crate::core::config_validation::validate_ocr_backend_in;
use crate::error::XbergError;
use crate::plugins::registry::TESSERACT;
#[cfg(all(paddle_ocr, any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
use crate::plugins::registry::backend_is;
use crate::plugins::set::{PluginSet, default_plugin_set};
use crate::types::OcrElementConfig;

mod context;
pub use context::OcrCallContext;
#[cfg(any(feature = "pdf", paddle_ocr, all(sceptre_ocr, not(target_arch = "wasm32"))))]
pub(crate) mod deskew_request;
pub(crate) mod options;
mod wire;

/// Deserialize a language field that accepts either a string or a list of strings.
///
/// This helper enables backward compatibility: old configs with `language: "eng"`
/// deserialize to `Vec<String>` via coercion, while new configs with
/// `language: ["eng", "deu"]` deserialize directly.
fn deserialize_languages<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    use serde::de::Error;

    let value: serde_json::Value = serde_json::Value::deserialize(deserializer)?;

    match value {
        serde_json::Value::String(s) => {
            if s.contains('+') {
                Ok(s.split('+').map(|l| l.to_string()).collect())
            } else {
                Ok(vec![s])
            }
        }
        serde_json::Value::Array(arr) => arr
            .into_iter()
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .ok_or_else(|| Error::custom("each language must be a string"))
            })
            .collect(),
        _ => Err(Error::custom(
            "language must be a string (e.g., \"eng\") or an array of strings (e.g., [\"eng\", \"deu\"])",
        )),
    }
}

/// Deserialize an optional language field (for pipeline stages).
fn deserialize_optional_languages<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    use serde::de::Error;

    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;

    match value {
        None => Ok(None),
        Some(serde_json::Value::String(s)) => {
            if s.contains('+') {
                Ok(Some(s.split('+').map(|l| l.to_string()).collect()))
            } else {
                Ok(Some(vec![s]))
            }
        }
        Some(serde_json::Value::Array(arr)) => {
            let langs: Result<Vec<String>, D::Error> = arr
                .into_iter()
                .map(|v| {
                    v.as_str()
                        .map(String::from)
                        .ok_or_else(|| Error::custom("each language must be a string"))
                })
                .collect();
            langs.map(Some)
        }
        Some(_) => Err(Error::custom("language must be a string or an array of strings")),
    }
}

/// Quality thresholds for OCR fallback decisions and pipeline quality gating.
///
/// Fields default to conservative extraction behavior. Suspected OCR recognition noise is
/// reported but retained unless destructive filtering is explicitly enabled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OcrQualityThresholds {
    /// Minimum total non-whitespace characters to consider text substantive.
    #[serde(default = "default_min_total_non_whitespace")]
    pub min_total_non_whitespace: usize,

    /// Minimum non-whitespace characters per page on average.
    #[serde(default = "default_min_non_whitespace_per_page")]
    pub min_non_whitespace_per_page: f64,

    /// Minimum character count for a word to be "meaningful".
    #[serde(default = "default_min_meaningful_word_len")]
    pub min_meaningful_word_len: usize,

    /// Minimum count of meaningful words before text is accepted.
    #[serde(default = "default_min_meaningful_words")]
    pub min_meaningful_words: usize,

    /// Minimum alphanumeric ratio (non-whitespace chars that are alphanumeric).
    #[serde(default = "default_min_alnum_ratio")]
    pub min_alnum_ratio: f64,

    /// Minimum Unicode replacement characters (U+FFFD) to trigger OCR fallback.
    #[serde(default = "default_min_garbage_chars")]
    pub min_garbage_chars: usize,

    /// Maximum fraction of short (1-2 char) words before text is considered fragmented.
    #[serde(default = "default_max_fragmented_word_ratio")]
    pub max_fragmented_word_ratio: f64,

    /// Critical fragmentation threshold — triggers OCR regardless of meaningful words.
    /// Normal English text has ~20-30% short words. 80%+ is definitive garbage.
    #[serde(default = "default_critical_fragmented_word_ratio")]
    pub critical_fragmented_word_ratio: f64,

    /// Maximum fraction of short (1-2 char) words an *OCR result* may carry before the page
    /// is reported as suspected recognition noise.
    ///
    /// This is a different decision, and a different operating point, from
    /// [`Self::max_fragmented_word_ratio`] / [`Self::critical_fragmented_word_ratio`]: those
    /// ask "is the native text bad enough that we should OCR this page?", and are tuned to
    /// only fire on text that is already definitively broken (0.6 / 0.8). Here we are judging
    /// what OCR *produced*, where the failure mode is an engine run over line art — a scanned
    /// plat, an engineering drawing, a signature flourish — returning confident-looking
    /// strings that are not words.
    ///
    /// Measured over the 16 pages of a recorded municipal ordinance (13 prose pages, 3 scanned
    /// survey drawings): prose ran 0.04-0.28, the drawings 0.42-0.47. The default sits in that
    /// gap with margin on both sides. By default, crossing the threshold emits a processing
    /// warning and retains the recognized text, except for the symbol-noise lines that
    /// [`Self::prune_symbol_noise_lines`] removes. Set [`Self::discard_suspected_ocr_noise`] to
    /// `true` to restore destructive filtering of the whole page.
    #[serde(default = "default_max_ocr_output_fragmented_word_ratio")]
    pub max_ocr_output_fragmented_word_ratio: f64,

    /// Minimum mean OCR confidence (0-100) below which a page is reported as suspected noise.
    ///
    /// This is the engine's own uncertainty about what it read, and it is a far sharper
    /// instrument than any statistic derived from the output text. Measured per page over a
    /// recorded municipal ordinance (10 prose pages, 6 scanned survey/architectural drawings)
    /// with Tesseract 5.5.3:
    ///
    /// ```text
    /// prose      86.3 - 95.3
    /// drawings   18.5 - 64.3
    /// ```
    ///
    /// The default sits in that gap with ~11 points of margin on each side. Compare the
    /// short-word ratio, which separated the same two groups by 0.09 on a 0-1 scale.
    ///
    /// A backend that reports no confidence (no `mean_text_conf` in its result metadata)
    /// skips this check entirely and falls back to
    /// [`Self::max_ocr_output_fragmented_word_ratio`]. By default, the signal emits a warning
    /// without discarding content. Set to 0.0 to disable the signal.
    #[serde(default = "default_min_ocr_mean_confidence")]
    pub min_ocr_mean_confidence: f64,

    /// Minimum word count before [`Self::max_ocr_output_fragmented_word_ratio`] may report a
    /// page. Short pages (a signature block, an exhibit title) are legitimately dominated by
    /// short words, so the ratio is not meaningful on them and the signal stays disabled.
    #[serde(default = "default_min_words_for_ocr_output_check")]
    pub min_words_for_ocr_output_check: usize,

    /// Maximum fraction of a Tesseract page's dictionary-checkable words that
    /// `TesseractAPI::is_valid_word` may reject before the page is treated as recognition
    /// noise, supplementing (never replacing) [`Self::max_ocr_output_fragmented_word_ratio`].
    ///
    /// Tesseract-only: other backends never report this ratio (see
    /// `dictionary_invalid_word_ratio` in `ocr::processor::execution`), so this threshold is
    /// simply never consulted for them.
    ///
    /// Calibration owed, same as `ocr::types::TesseractConfig::min_confidence`:
    /// unlike [`Self::max_ocr_output_fragmented_word_ratio`] (measured across a recorded
    /// ordinance's prose vs. drawing pages), this ratio has not yet had a page-level
    /// measurement run over a labeled corpus. The default therefore disables the check
    /// entirely (`1.01`, above the `[0.0, 1.0]` range a ratio can reach) rather than guess an
    /// operating point. Do not lower this without running that measurement first.
    #[serde(default = "default_max_ocr_output_dict_invalid_word_ratio")]
    pub max_ocr_output_dict_invalid_word_ratio: f64,

    /// Discard non-empty OCR text when any configured recognition-noise signal fires.
    ///
    /// Defaults to `false`: suspected noise is retained and surfaced through
    /// `processing_warnings`, minus the symbol-noise lines [`Self::prune_symbol_noise_lines`]
    /// removes. Set to `true` to preserve the legacy destructive behavior.
    #[serde(default)]
    pub discard_suspected_ocr_noise: bool,

    /// Remove symbol-noise lines from a page flagged as suspected recognition noise but retained.
    ///
    /// Applies to any such page, not only photographs, when it has at least 8 non-blank lines
    /// and at least half of them are symbol noise. A lone capitalized 3-letter token (`Tee`) is
    /// pruned from such a page but does not count toward that half. A line is kept when it reads
    /// as text and is pruned only when it is made of symbols and fragments:
    ///
    /// - a line with a digit is kept, unless every token that holds a digit pairs it with a
    ///   stray quotation mark or a trailing section mark (`"9`, `5§`) and no other token is
    ///   plausible text; a closed quote (`"9"`, `‘9’`), `§12` and `"5 items` stay;
    /// - a line with a character of a script written without spaces (CJK ideographs, Kana,
    ///   Hangul, Thai, Lao, Khmer, Myanmar) or a token with a letter outside the Latin script
    ///   (Arabic, Cyrillic, Greek, ...) is kept;
    /// - an equation or assignment is kept, spaced or not: an `=`, `+`, `<`, `>` or
    ///   comparison/multiplication sign with operands (a word of 3 or more letters, one letter
    ///   other than `i`, `l`, `j`, `o`, or a call such as `f(x)`) on its sides (`x = y`, `X= Y`,
    ///   `x=y`, `a=`, `f(x) = x`); `oe = ie` and `i - l` are pruned;
    /// - a single token is kept when it has 4 or more letters, is a contraction, is a run of
    ///   consecutive letters (`ABC`, `pqr`), is a capitalized word of 2 or 3 letters ending in a
    ///   full stop, `!` or `?` (`No.`, `Yes.`), or is a capitalized 3-letter word with a letter
    ///   outside ASCII (`Été`); `mal`, `Ne`, `Tee`, `CAS` and `a` are pruned;
    /// - a line of several tokens is kept when at least two tokens and at least half of the
    ///   line are word-like (`Annual report q z`). Latin words need 3 letters and may contain
    ///   an apostrophe, hyphen or dot. Contractions, non-Latin word shapes, and short function
    ///   words also qualify (`Go to q z`). A line needs a word-shaped token or a function word
    ///   with at least two letters. `were ee` and tokens split by stray symbols fail this rule;
    /// - a line of several tokens is also kept when at least two thirds of its tokens are plausible
    ///   text and it holds a word of 3 or more letters or two function words (`Go to Al`,
    ///   `b) to go`, `Mr X Is In`, `de la gare`, `Mairie du I`). A token is plausible text when it
    ///   is a word of 3 or more letters, an English or common Romance/German function word, a
    ///   capitalized initial or abbreviation of 1 or 2 letters, a list label such as `b)`, or a
    ///   contraction; `ee so`, `we SY` and `a a` are pruned. Two lowercase 3-letter tokens
    ///   together count as plausible, so `mal cad` is kept while a lone `mal` is pruned.
    ///
    /// A page that is mostly photograph noise keeps the capitalized fragments and digit-bearing
    /// lines that read as text, so pruning shrinks the noise rather than clearing it.
    ///
    /// Pages with tables and pages discarded by [`Self::discard_suspected_ocr_noise`] are not
    /// pruned. Stage scoring in a multi-stage OCR pipeline and the single-page first-pass
    /// quality gate read the text before pruning. Each pruned page adds a processing warning
    /// naming the page and the number of lines removed. Set to `false` to keep every
    /// recognized line.
    #[serde(default = "default_prune_symbol_noise_lines")]
    pub prune_symbol_noise_lines: bool,

    /// Minimum average word length. Below this with enough words indicates garbled extraction.
    #[serde(default = "default_min_avg_word_length")]
    pub min_avg_word_length: f64,

    /// Minimum word count before average word length check applies.
    #[serde(default = "default_min_words_for_avg_length_check")]
    pub min_words_for_avg_length_check: usize,

    /// Minimum consecutive word repetition ratio to detect column scrambling.
    #[serde(default = "default_min_consecutive_repeat_ratio")]
    pub min_consecutive_repeat_ratio: f64,

    /// Minimum word count before consecutive repetition check is applied.
    #[serde(default = "default_min_words_for_repeat_check")]
    pub min_words_for_repeat_check: usize,

    /// Minimum character count for "substantive markdown" OCR skip gate.
    #[serde(default = "default_substantive_min_chars")]
    pub substantive_min_chars: usize,

    /// Minimum character count for "non-text content" OCR skip gate.
    #[serde(default = "default_non_text_min_chars")]
    pub non_text_min_chars: usize,

    /// Alphanumeric+whitespace ratio threshold for skip decisions.
    #[serde(default = "default_alnum_ws_ratio_threshold")]
    pub alnum_ws_ratio_threshold: f64,

    /// Minimum quality score (0.0-1.0) for a pipeline stage result to be accepted.
    /// If the result from a backend scores below this, try the next backend.
    #[serde(default = "default_pipeline_min_quality")]
    pub pipeline_min_quality: f64,

    /// Minimum fraction of non-whitespace characters that are undecodable
    /// (Unicode Private Use Area, replacement characters, or non-whitespace
    /// control characters) before a page's text layer is treated as
    /// unreadable and routed to OCR (issue #1254). Gated by
    /// `min_total_non_whitespace` so short snippets with a stray symbol or
    /// two do not trip this check.
    #[serde(default = "default_min_undecodable_ratio")]
    pub min_undecodable_ratio: f64,

    /// Whether to route a page to OCR when xberg_native_pdf reports that a high
    /// fraction of its text was fabricated rather than read from the file
    /// (`MappingProvenance::Fallback`, xberg_native_pdf 0.3.75+, issue #1254). This is
    /// a direct fact from the extractor's ISO 32000-1 §9.10.2 mapping cascade,
    /// distinct from the character-heuristic proxy behind `min_undecodable_ratio`.
    /// Defaults to `true`.
    #[serde(default = "default_enable_provenance_ocr_routing")]
    pub enable_provenance_ocr_routing: bool,

    /// Minimum fraction of a page's non-whitespace characters with
    /// `MappingProvenance::Fallback` provenance before the page is treated as
    /// having a fabricated text layer and routed to OCR (issue #1254). Gated by
    /// `min_total_non_whitespace` so a short page with a stray fallback
    /// character cannot trip it. Only used when `enable_provenance_ocr_routing`
    /// is `true`.
    #[serde(default = "default_min_provenance_fallback_ratio")]
    pub min_provenance_fallback_ratio: f64,

    /// Whether to route a page to OCR when its decoded text does not read as any real,
    /// detectable language (issue #1696). Unlike `enable_provenance_ocr_routing`, this
    /// catches a `/ToUnicode` CMap that resolves every glyph to *a* character, but
    /// consistently the WRONG one (e.g. a ROT-shifted mapping) -- text that is structurally
    /// indistinguishable from real prose to every character-shape check, including the
    /// provenance signal, because the mapping tier really is file-backed. Defaults to `true`.
    #[serde(default = "default_enable_plausibility_ocr_routing")]
    pub enable_plausibility_ocr_routing: bool,

    /// Minimum fraction of a page's language-detection chunks that whatlang classifies as
    /// reliable (`Info::is_reliable()`) before the page is trusted as legible (issue #1696).
    /// Below this AND below the mean-confidence guard together, the page's text layer is
    /// treated as implausible and routed to OCR. Only used when
    /// `enable_plausibility_ocr_routing` is `true`.
    #[serde(default = "default_min_reliable_language_chunk_ratio")]
    pub min_reliable_language_chunk_ratio: f64,
}

const DISABLED_DICTIONARY_INVALID_WORD_RATIO: f64 = 1.01;

impl OcrQualityThresholds {
    fn validate(&self, path: &str) -> Result<(), XbergError> {
        let unit_ratios = [
            ("min_alnum_ratio", self.min_alnum_ratio),
            ("max_fragmented_word_ratio", self.max_fragmented_word_ratio),
            ("critical_fragmented_word_ratio", self.critical_fragmented_word_ratio),
            (
                "max_ocr_output_fragmented_word_ratio",
                self.max_ocr_output_fragmented_word_ratio,
            ),
            ("min_consecutive_repeat_ratio", self.min_consecutive_repeat_ratio),
            ("alnum_ws_ratio_threshold", self.alnum_ws_ratio_threshold),
            ("pipeline_min_quality", self.pipeline_min_quality),
            ("min_undecodable_ratio", self.min_undecodable_ratio),
            ("min_provenance_fallback_ratio", self.min_provenance_fallback_ratio),
            (
                "min_reliable_language_chunk_ratio",
                self.min_reliable_language_chunk_ratio,
            ),
        ];
        for (field, value) in unit_ratios {
            validate_quality_value(path, field, value, 0.0, 1.0)?;
        }

        validate_quality_value(
            path,
            "min_ocr_mean_confidence",
            self.min_ocr_mean_confidence,
            0.0,
            100.0,
        )?;
        validate_nonnegative_quality_value(path, "min_non_whitespace_per_page", self.min_non_whitespace_per_page)?;
        validate_nonnegative_quality_value(path, "min_avg_word_length", self.min_avg_word_length)?;

        if self.max_ocr_output_dict_invalid_word_ratio != DISABLED_DICTIONARY_INVALID_WORD_RATIO {
            validate_quality_value(
                path,
                "max_ocr_output_dict_invalid_word_ratio",
                self.max_ocr_output_dict_invalid_word_ratio,
                0.0,
                1.0,
            )?;
        }
        Ok(())
    }
}

fn validate_quality_value(path: &str, field: &str, value: f64, min: f64, max: f64) -> Result<(), XbergError> {
    if value.is_finite() && (min..=max).contains(&value) {
        return Ok(());
    }
    Err(XbergError::validation(format!(
        "{path}.{field} must be a finite value between {min} and {max}, got {value}"
    )))
}

fn validate_nonnegative_quality_value(path: &str, field: &str, value: f64) -> Result<(), XbergError> {
    if value.is_finite() && value >= 0.0 {
        return Ok(());
    }
    Err(XbergError::validation(format!(
        "{path}.{field} must be a finite nonnegative value, got {value}"
    )))
}

impl Default for OcrQualityThresholds {
    fn default() -> Self {
        Self {
            min_total_non_whitespace: 64,
            min_non_whitespace_per_page: 32.0,
            min_meaningful_word_len: 4,
            min_meaningful_words: 3,
            min_alnum_ratio: 0.3,
            min_garbage_chars: 5,
            max_fragmented_word_ratio: 0.6,
            critical_fragmented_word_ratio: 0.80,
            min_ocr_mean_confidence: default_min_ocr_mean_confidence(),
            max_ocr_output_fragmented_word_ratio: default_max_ocr_output_fragmented_word_ratio(),
            min_words_for_ocr_output_check: default_min_words_for_ocr_output_check(),
            max_ocr_output_dict_invalid_word_ratio: default_max_ocr_output_dict_invalid_word_ratio(),
            discard_suspected_ocr_noise: false,
            prune_symbol_noise_lines: default_prune_symbol_noise_lines(),
            min_avg_word_length: 2.0,
            min_words_for_avg_length_check: 50,
            min_consecutive_repeat_ratio: 0.08,
            min_words_for_repeat_check: 50,
            substantive_min_chars: 100,
            non_text_min_chars: 20,
            alnum_ws_ratio_threshold: 0.4,
            pipeline_min_quality: 0.5,
            min_undecodable_ratio: default_min_undecodable_ratio(),
            enable_provenance_ocr_routing: default_enable_provenance_ocr_routing(),
            min_provenance_fallback_ratio: default_min_provenance_fallback_ratio(),
            enable_plausibility_ocr_routing: default_enable_plausibility_ocr_routing(),
            min_reliable_language_chunk_ratio: default_min_reliable_language_chunk_ratio(),
        }
    }
}

fn default_min_total_non_whitespace() -> usize {
    64
}
fn default_min_non_whitespace_per_page() -> f64 {
    32.0
}
fn default_min_meaningful_word_len() -> usize {
    4
}
fn default_min_meaningful_words() -> usize {
    3
}
fn default_min_alnum_ratio() -> f64 {
    0.3
}
fn default_min_garbage_chars() -> usize {
    5
}
fn default_max_fragmented_word_ratio() -> f64 {
    0.6
}
fn default_critical_fragmented_word_ratio() -> f64 {
    0.80
}
fn default_min_ocr_mean_confidence() -> f64 {
    75.0
}
fn default_max_ocr_output_fragmented_word_ratio() -> f64 {
    0.35
}
fn default_min_words_for_ocr_output_check() -> usize {
    20
}
/// Disables the dictionary-invalid-word-ratio veto by default: `1.01` is above `[0.0, 1.0]`,
/// the range the ratio can actually reach, so it can never fire until calibrated and lowered.
fn default_max_ocr_output_dict_invalid_word_ratio() -> f64 {
    DISABLED_DICTIONARY_INVALID_WORD_RATIO
}
fn default_min_avg_word_length() -> f64 {
    2.0
}
fn default_min_words_for_avg_length_check() -> usize {
    50
}
fn default_min_consecutive_repeat_ratio() -> f64 {
    0.08
}
fn default_min_words_for_repeat_check() -> usize {
    50
}
fn default_substantive_min_chars() -> usize {
    100
}
fn default_non_text_min_chars() -> usize {
    20
}
fn default_alnum_ws_ratio_threshold() -> f64 {
    0.4
}
fn default_pipeline_min_quality() -> f64 {
    0.5
}
/// Pages at or above this fraction of undecodable (PUA/replacement/control-garbage)
/// characters are treated as having an unreadable text layer (issue #1254).
fn default_min_undecodable_ratio() -> f64 {
    0.5
}
/// Provenance-based fabricated-text OCR routing is on by default: it is a
/// direct fact from xberg_native_pdf 0.3.75+, not a heuristic, so false positives are
/// rare (issue #1254).
fn default_prune_symbol_noise_lines() -> bool {
    true
}

fn default_enable_provenance_ocr_routing() -> bool {
    true
}
/// Pages at or above this fraction of `MappingProvenance::Fallback` characters
/// are treated as having a fabricated text layer (issue #1254).
fn default_min_provenance_fallback_ratio() -> f64 {
    0.5
}
/// Language/dictionary-plausibility OCR routing is on by default: false positives are rare
/// because the check abstains (`NotEvaluated`) on any page without enough prose to judge, and
/// requires both a low reliable-chunk ratio AND a low mean confidence to flag one (issue
/// #1696).
fn default_enable_plausibility_ocr_routing() -> bool {
    true
}
/// Calibrated in `tools/benchmark-harness/scripts/plausibility_calibrate.py` against the
/// `wrong_mapping` corpus (100% recall target) and the `native-clean`/table/formula cohorts
/// (false-positive ceilings); see that script's own doc comment for the measured numbers
/// (issue #1696).
fn default_min_reliable_language_chunk_ratio() -> f64 {
    0.10
}

/// A single backend stage in the OCR pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "wire::OcrPipelineStageWire")]
pub struct OcrPipelineStage {
    /// Backend name: "tesseract", "paddleocr", "paddle-ocr", "sceptre", "vlm", or a custom registered name.
    /// Sceptre uses ONNX Runtime on desktop/server and tract on Android/iOS; browser WebAssembly has a separate
    /// byte-fed engine because the normal async OCR registry assumes native model storage.
    pub backend: String,

    /// Priority weight (higher = tried first). Stages are sorted by priority descending.
    #[serde(default = "default_priority")]
    pub priority: u32,

    /// Language override for this stage (None = use parent OcrConfig.language).
    ///
    /// A list is the canonical form and the only form accepted by the binding
    /// object APIs: `["eng", "deu"]`. When deserializing from a config file,
    /// JSON body, or the REST/MCP API, a single string is also accepted,
    /// either as one code ("eng") or "+"-joined ("eng+deu").
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_languages"
    )]
    pub language: Option<Vec<String>>,

    /// Tesseract-specific config override for this stage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tesseract_config: Option<crate::types::TesseractConfig>,

    /// Image preprocessing for this stage (None = use parent
    /// [`OcrConfig::preprocessing`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preprocessing: Option<crate::types::ImagePreprocessingConfig>,

    /// Typed PaddleOCR config for this stage.
    ///
    /// The 1.x key `paddle_ocr_config` is still read from JSON, TOML and YAML input and sets this
    /// field; when both keys are present, `paddle_ocr_settings` wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paddle_ocr_settings: Option<crate::paddle_ocr::PaddleOcrConfig>,

    /// VLM config override for this pipeline stage.
    ///
    /// When `None` and the stage backend is `vlm`, the stage inherits the parent
    /// [`OcrConfig::vlm_config`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlm_config: Option<super::llm::LlmConfig>,

    /// Per-call options for this stage's backend.
    ///
    /// A built-in backend accepts a closed set of keys: an unknown or wrongly
    /// typed key is a validation error. Every built-in accepts `use_cache` and
    /// `source_dpi`; `tesseract` adds `source_region_reconciliation`,
    /// `source_region_recovery`; `paddle-ocr` adds
    /// `deskew`, `paddle_ruled_punctuation`, `paddle_ruled_row_recovery` and
    /// `paddle_ruled_word_recovery`; `sceptre` adds `deskew`, `detection`,
    /// `recognition`, `concurrency` and `model`; the candle backends have their
    /// own typed options. A registered custom backend receives the object
    /// unchanged.
    ///
    /// Set the `source_region_max_calls` key in the document-level OCR backend
    /// options to limit source-region calls across the document. An explicit
    /// Tesseract stage rejects a non-null value for this key.
    ///
    /// Example (custom backend):
    /// ```json
    /// { "mode": "fast", "enable_layout": true }
    /// ```
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_options: Option<serde_json::Value>,
}

/// [`OcrConfig::backend_options`] key for the resolution of the raster in this one call, in DPI.
///
/// A caller may state it for any backend. The routes record a resolution they can prove in
/// [`OcrCallContext`], which wins over the caller's, and write it under this key only for a
/// backend that is not built in. A route leaves it unset when it does not know the resolution, so
/// the resample is sized from the text in the raster (`image::preprocessing::unknown_raster_dpi`).
///
/// Both users are feature-gated (`ocr`/`ocr-pipeline`, and `pdf` for the producer), so builds
/// that compile neither leave this unreferenced rather than unused-by-mistake.
#[allow(dead_code)]
pub(crate) const SOURCE_DPI_BACKEND_OPTION: &str = "source_dpi";

/// [`OcrConfig::backend_options`] key under which a backend that is not built in receives a
/// page's PDF `/Rotate` value, in degrees.
#[allow(dead_code)]
pub(crate) const PAGE_ROTATION_DEGREES_BACKEND_OPTION: &str = "page_rotation_degrees";

/// [`OcrConfig::backend_options`] key under which a backend that is not built in receives the
/// true, 1-indexed page number of the raster in this one call.
#[allow(dead_code)]
pub(crate) const PAGE_NUMBER_BACKEND_OPTION: &str = "page_number";

/// `config` carrying `dpi` as its `source_dpi`, unless the caller already set one or no
/// resolution is proven, in which case `config` is returned as is.
///
/// Both routes that read a picture the PDF places on a page use it: the page-render route for a
/// page-covering scan, and the embedded-picture route for every placed picture.
#[cfg(any(
    all(feature = "ocr", feature = "tokio-runtime"),
    all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
))]
pub(crate) fn with_source_dpi<'a>(
    plugins: &crate::plugins::set::PluginSet,
    config: &'a OcrConfig,
    dpi: Option<f64>,
) -> std::borrow::Cow<'a, OcrConfig> {
    use std::borrow::Cow;
    let already_stated = config.call_context.source_dpi.is_some()
        || config
            .backend_options
            .as_ref()
            .and_then(|options| options.get(SOURCE_DPI_BACKEND_OPTION))
            .is_some();
    let opaque_options = config
        .backend_options
        .as_ref()
        .is_some_and(|options| !options.is_object());
    let Some(dpi) = dpi.filter(|_| !already_stated && !opaque_options) else {
        return Cow::Borrowed(config);
    };
    let mut config = config.clone();
    config.call_context.source_dpi = Some(dpi);
    config.publish_call_hint(plugins, SOURCE_DPI_BACKEND_OPTION, serde_json::json!(dpi));
    Cow::Owned(config)
}

/// Record the true document page number on `config`, for the routes that know which page of a
/// multi-page document they are reading. Page 1 stays unset because it is the default
/// `TesseractConfig::page_number`.
#[cfg(any(
    all(feature = "ocr", feature = "tokio-runtime"),
    all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
))]
pub(crate) fn stamp_page_number_hint(
    plugins: &crate::plugins::set::PluginSet,
    config: &mut OcrConfig,
    page_number: u32,
) {
    if page_number <= 1 {
        return;
    }
    config.call_context.page_number = Some(page_number);
    config.publish_call_hint(plugins, PAGE_NUMBER_BACKEND_OPTION, serde_json::json!(page_number));
}

/// `config` carrying `page_number` as its per-call page-number hint, or borrowed unchanged when
/// the page has nothing beyond the default to report.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
pub(crate) fn with_page_number_hint<'a>(
    plugins: &crate::plugins::set::PluginSet,
    config: &'a OcrConfig,
    page_number: u32,
) -> std::borrow::Cow<'a, OcrConfig> {
    if page_number <= 1 {
        return std::borrow::Cow::Borrowed(config);
    }
    let mut config = config.clone();
    stamp_page_number_hint(plugins, &mut config, page_number);
    std::borrow::Cow::Owned(config)
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")
))]
pub(crate) fn is_strong_rtl_tesseract_language(language: &str) -> bool {
    language.split('+').any(|language| {
        matches!(
            language.trim().to_ascii_lowercase().as_str(),
            "ara"
                | "aze_ara"
                | "ckb"
                | "div"
                | "fas"
                | "heb"
                | "kir_ara"
                | "pus"
                | "snd"
                | "uig"
                | "urd"
                | "uzb_ara"
                | "yid"
        )
    })
}

fn default_priority() -> u32 {
    100
}

impl Default for OcrPipelineStage {
    /// A Tesseract stage with the default priority and no overrides.
    fn default() -> Self {
        Self {
            backend: default_tesseract_backend(),
            priority: default_priority(),
            language: None,
            tesseract_config: None,
            preprocessing: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        }
    }
}

/// Selection policy for a pipeline's best-effort fallback: which stage's result to
/// return when no stage clears `quality_thresholds.pipeline_min_quality`.
///
/// Internal (`pub(crate)`) rather than a field on [`OcrPipelineConfig`]: it is derived
/// from the [`OcrConfig`] that produced the pipeline (see [`OcrConfig::pipeline_selection`]),
/// so keeping it off the binding-facing config avoids a public API break and a full
/// binding regeneration for a behavior-only fix (#1341).
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum OcrPipelineSelection {
    /// Return the highest-scoring stage result (default).
    ///
    /// Correct for pipelines where every stage is an independent attempt at the
    /// same OCR problem, so the surface quality score is a reasonable proxy for
    /// which result to keep.
    #[default]
    HighestScore,

    /// Return the last stage that produced non-empty text, regardless of score.
    ///
    /// Intended for fallback pipelines (e.g. `vlm_fallback`) where a later stage
    /// only runs because the earlier stage(s) were judged inadequate — so a later
    /// non-empty result is a deliberate override, not noise, even when it scores
    /// lower than an earlier stage's output (#1341). An empty result never
    /// overwrites a prior non-empty one, nor does a non-empty result that is a
    /// materially worse replacement for an already-dense incumbent — a one-sided
    /// quality guard, not a reversion to score-based selection (F46; see
    /// `should_replace_best_effort_result` in `extractors::pdf::ocr`).
    PreferLastNonEmpty,
}

/// Multi-backend OCR pipeline with quality-based fallback.
///
/// Backends are tried in priority order (highest first). After each backend
/// produces output, quality is evaluated. If it meets `quality_thresholds.pipeline_min_quality`,
/// the result is accepted. Otherwise the next backend is tried; if none clears the
/// threshold, an internal selection policy derived from the `OcrConfig` decides which
/// stage's result is returned as the best effort (`vlm_fallback` pipelines prefer their
/// last non-empty stage; explicit and classical pipelines stay score-based).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OcrPipelineConfig {
    /// Ordered list of backends to try. Sorted by priority (descending) at runtime.
    pub stages: Vec<OcrPipelineStage>,

    /// Quality thresholds for deciding whether to accept a result or try the next backend.
    #[serde(default)]
    pub quality_thresholds: OcrQualityThresholds,
}

/// Policy controlling when VLM (Vision Language Model) OCR is used as a fallback.
///
/// This knob is syntactic sugar over the explicit [`OcrPipelineConfig`] stage
/// ordering. When `vlm_fallback` is set and `pipeline` is `None`, an equivalent
/// pipeline is synthesised at extraction time:
///
/// - [`VlmFallbackPolicy::Disabled`] — no synthesis; single-backend mode (default).
/// - [`VlmFallbackPolicy::OnLowQuality`] — tries the classical backend first; if the
///   result scores below `quality_threshold`, tries VLM.
/// - [`VlmFallbackPolicy::Always`] — skips the classical backend and sends every page
///   to the VLM.
///
/// Beside an explicit [`OcrConfig::pipeline`], page OCR runs the pipeline's stages alone and no
/// stage is synthesised from this policy; add a `vlm` stage to send pages to a VLM. The policy
/// still applies to PDF layout regions: other than `Disabled`, with [`OcrConfig::vlm_config`] set,
/// layout detection on and `layout.vlm_regions` unset, it sends picture, table and unclassified
/// regions to the VLM.
///
/// # Errors
///
/// Both `OnLowQuality` and `Always` require [`OcrConfig::vlm_config`] to be `Some`.
/// Constructing an [`OcrConfig`] with one of these policies but no `vlm_config` is
/// detected by `OcrConfig::validate` and will surface as a
/// [`crate::XbergError::Validation`] error at extraction time, not a panic.
///
/// # Example
///
/// ```rust
/// use xberg::{OcrConfig, VlmFallbackPolicy, LlmConfig};
///
/// # fn example() -> xberg::Result<()> {
/// let config = OcrConfig {
///     vlm_fallback: VlmFallbackPolicy::OnLowQuality { quality_threshold: 0.6 },
///     vlm_config: Some(LlmConfig {
///         model: "openai/gpt-4o-mini".to_string(),
///         ..Default::default()
///     }),
///     ..Default::default()
/// };
///
/// // Threshold calibration is deferred to the Stage 0 benchmark harness.
/// assert!(matches!(config.vlm_fallback, VlmFallbackPolicy::OnLowQuality { .. }));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VlmFallbackPolicy {
    /// No VLM fallback (default). Behaves identically to the pre-policy single-backend mode.
    #[default]
    Disabled,

    /// Try the classical OCR backend first. If the quality score is below
    /// `quality_threshold`, send the page to the VLM.
    ///
    /// `quality_threshold` is in the `[0.0, 1.0]` range, but it is **not** the same
    /// quantity reported on [`crate::types::page::PageOcrConfidence::score`] (GH#1584).
    /// The accept decision blends text-shape quality with confidence, weighted 0.7/0.3
    /// (`extractors::pdf::ocr::pipeline_stage_score`) -- when the backend's confidence is on
    /// a known scale it contributes only 30% of the compared score, so a page can clear this
    /// threshold on clean-looking text even while its own `PageOcrConfidence.score` reads
    /// below it. Do not calibrate this value by reading `PageOcrConfidence.score` off a
    /// sample page and expecting an equal `quality_threshold` to reproduce the same
    /// accept/reject outcome. A value of `0.5` is a reasonable starting point; calibrate with
    /// the Stage 0 benchmark harness.
    OnLowQuality {
        /// Minimum acceptable quality score from the classical backend. Pages scoring below
        /// this are retried with VLM -- see this variant's doc comment for what "scoring"
        /// means here.
        quality_threshold: f64,
    },

    /// Skip the classical OCR backend entirely. Every page is sent to the VLM.
    Always,
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum VlmFallbackPolicyWire {
    Disabled {},
    OnLowQuality { quality_threshold: f64 },
    Always {},
}

impl<'de> Deserialize<'de> for VlmFallbackPolicy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Ok(match VlmFallbackPolicyWire::deserialize(deserializer)? {
            VlmFallbackPolicyWire::Disabled {} => Self::Disabled,
            VlmFallbackPolicyWire::OnLowQuality { quality_threshold } => Self::OnLowQuality { quality_threshold },
            VlmFallbackPolicyWire::Always {} => Self::Always,
        })
    }
}

/// Default confidence a page must reach before [`OcrMode::ScannedPages`] OCRs it.
///
/// A slide with a full-bleed background image scores `0.50`, so a threshold of
/// `0.50` or lower also sends such slides to OCR.
pub const DEFAULT_SCANNED_MIN_CONFIDENCE: f64 = 0.70;

/// Which pages of a document get OCR'd, and whether OCR runs at all.
///
/// One value replaces the four 1.x switches (`force_ocr`, `force_ocr_pages`,
/// `disable_ocr`, `ocr_strategy`), so `ocr_mode` itself cannot hold a contradiction.
/// The 1.x keys are still read from config files and other input that the Rust core parses, and
/// folded through [`OcrMode::from_switches`]; config types of other languages do not read them. Output
/// carries `ocr_mode`, plus an internal `ocr_switches` only when 1.x input set a switch the mode
/// cannot express (one a stronger switch shadows, or one that contradicts another layer).
///
/// # Examples
///
/// ```
/// use xberg::{ExtractionConfig, OcrMode};
///
/// // OCR pages that look like scans; keep native text everywhere else.
/// let config = ExtractionConfig {
///     ocr_mode: OcrMode::ScannedPages { min_confidence: 0.7 },
///     ..Default::default()
/// };
/// assert_eq!(config.ocr_mode.scanned_min_confidence(), Some(0.7));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum OcrMode {
    /// OCR only when the native text layer fails a quality check (default).
    ///
    /// A scanner's invisible OCR sidecar passes that check, so scanned pages
    /// carrying one are extracted natively. Use [`OcrMode::ScannedPages`]
    /// to OCR them instead.
    #[default]
    Auto,

    /// Additionally OCR every page that looks like a scan.
    ///
    /// Pages are graded on raster coverage, whether the text layer is invisible
    /// or absent, the image codec, and the producer. Pages at or above
    /// `min_confidence` are OCR'd; the rest keep native text and still go through
    /// the `Auto` quality check.
    ///
    /// Detects that a text layer came from a scanner, not whether it is accurate,
    /// so a page carrying a good sidecar is OCR'd too.
    ScannedPages {
        /// Minimum scan confidence, in `[0.0, 1.0]`. Configuration validation rejects
        /// non-finite or out-of-range values. See [`DEFAULT_SCANNED_MIN_CONFIDENCE`]
        /// for how to pick one.
        min_confidence: f64,
    },

    /// OCR exactly these pages regardless of text-layer quality; other pages keep native text.
    ///
    /// Page numbers are 1-indexed, must be at least 1 and are deduplicated. Only applies to
    /// PDF documents.
    ForcePages {
        /// The 1-indexed pages to OCR.
        pages: Vec<u32>,
    },

    /// OCR every page even when the document has a searchable text layer.
    Force,

    /// Skip OCR for every document type. Images return metadata only and PDFs use native
    /// text extraction without an OCR fallback.
    Disabled,
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum OcrModeWire {
    Auto {},
    ScannedPages { min_confidence: f64 },
    ForcePages { pages: Vec<u32> },
    Force {},
    Disabled {},
}

impl<'de> Deserialize<'de> for OcrMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Ok(match OcrModeWire::deserialize(deserializer)? {
            OcrModeWire::Auto {} => Self::Auto,
            OcrModeWire::ScannedPages { min_confidence } => Self::ScannedPages { min_confidence },
            OcrModeWire::ForcePages { pages } => Self::ForcePages {
                pages: dedupe_pages(pages),
            },
            OcrModeWire::Force {} => Self::Force,
            OcrModeWire::Disabled {} => Self::Disabled,
        })
    }
}

fn dedupe_pages(pages: Vec<u32>) -> Vec<u32> {
    let mut seen = std::collections::HashSet::with_capacity(pages.len());
    pages.into_iter().filter(|page| seen.insert(*page)).collect()
}

impl OcrMode {
    /// Fold the four 1.x OCR switches into one mode.
    ///
    /// Precedence matches the 1.x runtime: `disable_ocr` over `force_ocr` over `force_ocr_pages`
    /// over `strategy`. An empty `force_ocr_pages` list selects no pages: PDFs keep their native
    /// text while images are still OCR'd.
    ///
    /// # Errors
    ///
    /// Returns [`XbergError::Validation`] when `disable_ocr` is combined with `force_ocr` or with
    /// a scanned-pages strategy, or when `force_ocr_pages` lists page `0`.
    #[allow(deprecated)]
    pub fn from_switches(
        force_ocr: bool,
        force_ocr_pages: Option<Vec<u32>>,
        disable_ocr: bool,
        strategy: OcrStrategy,
    ) -> Result<Self, XbergError> {
        if disable_ocr && force_ocr {
            return Err(XbergError::validation("force_ocr and disable_ocr cannot both be true"));
        }
        if disable_ocr && matches!(strategy, OcrStrategy::ScannedPages { .. }) {
            return Err(XbergError::validation(
                "ocr_strategy selects scanned pages for OCR, but disable_ocr is true",
            ));
        }
        if disable_ocr {
            return Ok(Self::Disabled);
        }
        if force_ocr {
            return Ok(Self::Force);
        }
        if let Some(pages) = force_ocr_pages {
            if pages.contains(&0) {
                return Err(XbergError::validation(
                    "force_ocr_pages is 1-indexed: page 0 is not a valid page",
                ));
            }
            return Ok(Self::ForcePages {
                pages: dedupe_pages(pages),
            });
        }
        Ok(match strategy {
            OcrStrategy::Auto => Self::Auto,
            OcrStrategy::ScannedPages { min_confidence } => Self::ScannedPages { min_confidence },
        })
    }

    pub(crate) fn validate(&self) -> Result<(), XbergError> {
        match self {
            Self::ScannedPages { min_confidence } => {
                validate_quality_value("ocr_mode", "min_confidence", *min_confidence, 0.0, 1.0)
            }
            Self::ForcePages { pages } if pages.contains(&0) => Err(XbergError::validation(
                "ocr_mode force_pages is 1-indexed: page 0 is not a valid page",
            )),
            _ => Ok(()),
        }
    }

    /// Whether every page is OCR'd ([`OcrMode::Force`]).
    #[must_use]
    pub fn forces_all(&self) -> bool {
        matches!(self, Self::Force)
    }

    /// The pages [`OcrMode::ForcePages`] selects, or `None` for every other mode and for an
    /// empty page list. An empty list is valid: it selects no page, so PDFs keep their native
    /// text while images are still OCR'd.
    #[must_use]
    pub fn forced_pages(&self) -> Option<&[u32]> {
        match self {
            Self::ForcePages { pages } if !pages.is_empty() => Some(pages),
            _ => None,
        }
    }

    /// Whether OCR is switched off ([`OcrMode::Disabled`]).
    #[must_use]
    pub fn is_disabled(&self) -> bool {
        matches!(self, Self::Disabled)
    }

    /// The configured scan-confidence threshold of [`OcrMode::ScannedPages`], unclamped.
    #[must_use]
    pub fn scanned_min_confidence(&self) -> Option<f64> {
        match self {
            Self::ScannedPages { min_confidence } => Some(*min_confidence),
            _ => None,
        }
    }

    /// Whether this mode selects pages by scan detection ([`OcrMode::ScannedPages`]).
    #[must_use]
    pub fn selects_scanned_pages(&self) -> bool {
        matches!(self, Self::ScannedPages { .. })
    }

    /// Confidence a page must reach to count as a scan.
    ///
    /// Modes other than [`OcrMode::ScannedPages`] use the default: they do not select pages by
    /// scan confidence, but `scanned_pages` metadata still needs a threshold. Finite direct
    /// values are defensively clamped to `[0.0, 1.0]`; non-finite values use the default.
    #[must_use]
    pub fn effective_min_confidence(&self) -> f64 {
        match self {
            Self::ScannedPages { min_confidence } if min_confidence.is_finite() => min_confidence.clamp(0.0, 1.0),
            _ => DEFAULT_SCANNED_MIN_CONFIDENCE,
        }
    }
}

/// The 1.x page-selection strategy, kept so [`OcrMode::from_switches`] can fold 1.x configuration.
///
/// Superseded by [`OcrMode`]; removed in v3.
#[deprecated(
    since = "2.0.0",
    note = "use `OcrMode`; `OcrStrategy` remains only for `OcrMode::from_switches`"
)]
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum OcrStrategy {
    /// OCR only when the native text layer fails a quality check (default).
    #[default]
    Auto,

    /// Additionally OCR every page that looks like a scan.
    ScannedPages {
        /// Minimum scan confidence, in `[0.0, 1.0]`.
        min_confidence: f64,
    },
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum OcrStrategyWire {
    Auto {},
    ScannedPages { min_confidence: f64 },
}

#[allow(deprecated)]
impl<'de> Deserialize<'de> for OcrStrategy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Ok(match OcrStrategyWire::deserialize(deserializer)? {
            OcrStrategyWire::Auto {} => Self::Auto,
            OcrStrategyWire::ScannedPages { min_confidence } => Self::ScannedPages { min_confidence },
        })
    }
}

/// Caller-supplied Tesseract `traineddata` per language: a shared, immutable map that remembers
/// its content digest.
///
/// Cloning shares the map and the memoised digest. It dereferences to the underlying
/// `HashMap<String, bytes::Bytes>`; build one with `TessdataBytes::from(map)` or `map.into()`.
#[derive(Clone, Default)]
#[cfg_attr(alef, alef(skip))]
pub struct TessdataBytes(std::sync::Arc<TessdataBytesInner>);

#[derive(Default)]
struct TessdataBytesInner {
    models: std::collections::HashMap<String, bytes::Bytes>,
    digest: std::sync::OnceLock<[u8; 32]>,
    #[cfg(test)]
    digests_computed: std::sync::atomic::AtomicUsize,
}

impl TessdataBytes {
    /// Content digest over the keys, lengths and bytes of every model, computed on first use and
    /// then reused by every clone of this value.
    pub(crate) fn digest(&self) -> [u8; 32] {
        *self.0.digest.get_or_init(|| {
            #[cfg(test)]
            self.0
                .digests_computed
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut hasher = blake3::Hasher::new();
            let mut keys: Vec<&String> = self.0.models.keys().collect();
            keys.sort();
            for key in keys {
                hasher.update(key.as_bytes());
                hasher.update(&(self.0.models[key].len() as u64).to_le_bytes());
                hasher.update(&self.0.models[key]);
            }
            *hasher.finalize().as_bytes()
        })
    }

    /// How many times this map's digest has been computed (tests only).
    #[cfg(test)]
    pub(crate) fn digests_computed(&self) -> usize {
        self.0.digests_computed.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl std::ops::Deref for TessdataBytes {
    type Target = std::collections::HashMap<String, bytes::Bytes>;

    fn deref(&self) -> &Self::Target {
        &self.0.models
    }
}

impl From<std::collections::HashMap<String, bytes::Bytes>> for TessdataBytes {
    fn from(models: std::collections::HashMap<String, bytes::Bytes>) -> Self {
        Self(std::sync::Arc::new(TessdataBytesInner {
            models,
            ..Default::default()
        }))
    }
}

#[cfg_attr(alef, alef(skip))]
impl<const N: usize> From<[(String, bytes::Bytes); N]> for TessdataBytes {
    fn from(models: [(String, bytes::Bytes); N]) -> Self {
        std::collections::HashMap::from(models).into()
    }
}

impl std::fmt::Debug for TessdataBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut lengths: Vec<(&String, usize)> = self.0.models.iter().map(|(k, v)| (k, v.len())).collect();
        lengths.sort();
        f.debug_struct("TessdataBytes")
            .field("model_lengths", &lengths)
            .finish()
    }
}

impl PartialEq for TessdataBytes {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0) || self.0.models == other.0.models
    }
}

/// Which upstream Tesseract model set (`tessdata_fast` or `tessdata_best`) xberg resolves and
/// downloads language data from.
///
/// The set only selects among the directories xberg manages: an explicit
/// [`OcrConfig::tessdata_path`] or the `TESSDATA_PREFIX` environment variable is used as given,
/// whatever this says. Each set has its own cache directory (`<cache>/tessdata/fast`,
/// `<cache>/tessdata/best`), so a request for one set never reads the other's files. System
/// tessdata directories (apt, Homebrew) ship `tessdata_fast` and are searched only for
/// [`TessdataModel::Fast`]; [`TessdataModel::Best`] also reads the read-only
/// `/usr/share/xberg/tessdata/best` an image can provide.
///
/// Values are lowercase in every form (config files, JSON, environment, CLI).
///
/// WebAssembly does not bundle or download `tessdata_best`: it refuses `Best` unless the caller
/// supplies the model bytes in `tessdata_bytes`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TessdataModel {
    /// `tessdata_fast`: integer LSTM models, the smallest and fastest set.
    // ~keep Changing the default also changes DEFAULT_TESSDATA_MODEL, needs a binding regeneration,
    // and WebAssembly and mobile then need an explicit fast default (see the assert below).
    #[default]
    Fast,
    /// `tessdata_best`: float LSTM models, about three times larger and slower than `fast`.
    Best,
}

/// The model set used when a config does not name one: [`TessdataModel::default`].
pub const DEFAULT_TESSDATA_MODEL: TessdataModel = TessdataModel::Fast;

// ~keep WebAssembly bundles tessdata_fast English, and a bundled tessdata_best model would push the
// published module over the npm/jsDelivr size caps, so a wasm build must never default to best.
#[cfg(target_arch = "wasm32")]
const _: () = assert!(matches!(DEFAULT_TESSDATA_MODEL, TessdataModel::Fast));

impl TessdataModel {
    /// The wire name: `"fast"` or `"best"`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Best => "best",
        }
    }

    /// The upstream `tesseract-ocr` repository this set is downloaded from.
    #[must_use]
    pub fn repository(self) -> &'static str {
        match self {
            Self::Fast => "tessdata_fast",
            Self::Best => "tessdata_best",
        }
    }
}

impl std::fmt::Display for TessdataModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for TessdataModel {
    type Err = XbergError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        crate::core::config::formats::parse_serde_name(value, || {
            format!("Invalid tessdata model '{value}'. Must be 'fast' or 'best'")
        })
    }
}

/// OCR configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "wire::OcrConfigWire")]
pub struct OcrConfig {
    /// Whether OCR is enabled.
    ///
    /// Setting `enabled: false` is a shorthand for [`OcrMode::Disabled`] on the parent
    /// [`ExtractionConfig`](crate::core::config::ExtractionConfig). Images return
    /// metadata only; PDFs use native text extraction without OCR fallback.
    ///
    /// Defaults to `true`. When `false`, all other OCR settings are ignored.
    #[serde(default = "default_ocr_enabled")]
    pub enabled: bool,

    /// OCR backend: tesseract, paddleocr, paddle-ocr, sceptre, or vlm.
    /// Sceptre uses ONNX Runtime on desktop/server and tract on supported mobile builds.
    /// Browser WebAssembly uses the separate byte-fed Sceptre worker API.
    #[serde(default = "default_tesseract_backend")]
    pub backend: String,

    /// Language code(s) for OCR recognition. Defaults to `["eng"]`. For Tesseract,
    /// languages are joined with "+".
    ///
    /// A list is the canonical form and the only form accepted by the binding
    /// object APIs (Python, Node, PHP, WASM, etc.): `["eng", "deu"]`. When
    /// deserializing from a config file, JSON body, or the REST/MCP API, a
    /// single string is also accepted, either as one code ("eng") or
    /// "+"-joined ("eng+deu").
    ///
    /// Every backend reads one vocabulary: Tesseract model names ("eng", "chi_sim"), with ISO 639
    /// codes ("en", "zh") and English names ("german") as aliases. A language the backend cannot
    /// read is a validation error. Tesseract also accepts a model name of your own when you supply
    /// the models (`tessdata_path`, `tessdata_bytes` or `TESSDATA_PREFIX`).
    ///
    /// The four candle-based backends also use this list to decide which scripts are
    /// plausible in their output, dropping a line written in an unconfigured script.
    #[serde(default = "default_eng", deserialize_with = "deserialize_languages")]
    pub language: Vec<String>,

    /// Tesseract-specific configuration (optional)
    #[serde(default)]
    pub tesseract_config: Option<crate::types::TesseractConfig>,

    /// How images are preprocessed before recognition. `None` (the default) leaves each
    /// backend's own handling in place.
    ///
    /// Tesseract applies every setting. PaddleOCR and Sceptre read `deskew` on image input.
    ///
    /// The 1.x key `tesseract_config.preprocessing` is still read from JSON, TOML and YAML input
    /// and sets this field; when both keys are present, `preprocessing` wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preprocessing: Option<crate::types::ImagePreprocessingConfig>,

    /// Output format for OCR results (optional, for format conversion)
    #[serde(default)]
    pub output_format: Option<OutputFormat>,

    /// Typed PaddleOCR-specific configuration (optional).
    ///
    /// Any `PaddleOcrConfig` field can be set here; unset fields keep their defaults. In a config
    /// file, a JSON config, or a REST or MCP request body, an unknown key is a configuration error.
    /// A typed object built in a binding has only the fields it declares, so it ignores any other
    /// property, as every other typed config does. The most common overrides are `model_version`
    /// (`"pp-ocrv6"` default / `"pp-ocrv5"`) and `model_tier`. In TOML:
    ///
    /// ```toml
    /// [ocr.paddle_ocr_settings]
    /// model_version = "pp-ocrv5"
    /// model_tier = "server"
    /// ```
    ///
    /// The 1.x key `paddle_ocr_config` is still read from JSON, TOML and YAML input and sets this
    /// field, with camelCase keys accepted and unknown keys ignored; when both keys are present,
    /// `paddle_ocr_settings` wins.
    ///
    /// The `XBERG_OCR_MODEL_VERSION` / `XBERG_OCR_MODEL_TIER` environment variables set the same two
    /// keys for env-configured servers (issue #1279).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paddle_ocr_settings: Option<crate::paddle_ocr::PaddleOcrConfig>,

    /// Per-call options for [`OcrConfig::backend`].
    ///
    /// A built-in backend accepts a closed set of keys, listed on
    /// [`OcrPipelineStage::backend_options`]: an unknown or wrongly typed key is
    /// a validation error. A registered custom backend receives the object
    /// unchanged, which makes this the extension point for its own parameters.
    ///
    /// **Scope:** when `pipeline` is `None`, this value is propagated to the
    /// primary stage of the auto-constructed pipeline. Next to an explicit
    /// `pipeline`, only the document-level keys `source_dpi` and
    /// `source_region_max_calls` are accepted; set every other key in
    /// `OcrPipelineStage.backend_options` on the relevant stage(s).
    ///
    /// Example (custom backend):
    /// ```json
    /// { "mode": "fast", "enable_layout": true, "timeout_ms": 5000 }
    /// ```
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_options: Option<serde_json::Value>,

    /// OCR element extraction configuration
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_config: Option<OcrElementConfig>,

    /// Quality thresholds for the native-text-to-OCR fallback decision.
    /// When None, uses compiled defaults (matching previous hardcoded behavior).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_thresholds: Option<OcrQualityThresholds>,

    /// Multi-backend OCR pipeline configuration. When set, enables weighted
    /// fallback across multiple OCR backends based on output quality.
    /// When None, uses the single `backend` field (same as today).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<OcrPipelineConfig>,

    /// Page rotation policy based on orientation detection.
    ///
    /// - `Some(true)`: always detect the page orientation (0/90/180/270 degrees) with an
    ///   ONNX PP-LCNet document-orientation classifier -- NOT Tesseract's own
    ///   `DetectOrientationScript()`/OSD, which this crate does not call -- and correct a
    ///   confidently rotated page before recognition. Applies to every OCR backend.
    /// - `Some(false)`: never rotate and never run the orientation retry.
    /// - `None` (omitted): the default. Pages are read as-is, and a low-confidence whole-page
    ///   read of a plain Tesseract block is retried with the orientation recovery that
    ///   extraction without an `ocr` block uses (cached OSD when present, the ONNX classifier
    ///   otherwise).
    ///
    /// Independent of a page's PDF `/Rotate` entry, which is handled separately
    /// on every OCR route regardless of this setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_rotate: Option<bool>,

    /// Ergonomic VLM fallback policy.
    ///
    /// When set to anything other than [`VlmFallbackPolicy::Disabled`] and
    /// [`OcrConfig::pipeline`] is `None`, a multi-stage pipeline is synthesised
    /// automatically:
    ///
    /// - [`VlmFallbackPolicy::OnLowQuality`] → `[classical_stage, vlm_stage]` with the
    ///   `quality_threshold` mapped onto [`OcrQualityThresholds::pipeline_min_quality`].
    /// - [`VlmFallbackPolicy::Always`] → `[vlm_stage]` only.
    ///
    /// Without a pipeline, a policy other than `Disabled` requires [`OcrConfig::vlm_config`].
    /// Beside an explicit [`OcrConfig::pipeline`], page OCR ignores it (add a `vlm` stage
    /// instead), but it still selects PDF layout regions for the VLM.
    #[serde(default)]
    pub vlm_fallback: VlmFallbackPolicy,

    /// Maximum distinct source pages admitted to automatic VLM escalation in one PDF.
    ///
    /// An explicit [`OcrConfig::pipeline`] determines which stage is primary. The highest
    /// priority is first, with ties resolved by declaration order. A VLM stage after an earlier
    /// requested stage is escalation even if that earlier stage is unavailable. Enabled PDF
    /// layout-region reads follow the same primary-stage decision.
    ///
    /// Without an explicit pipeline, [`VlmFallbackPolicy::OnLowQuality`] after a local backend
    /// is escalation. [`VlmFallbackPolicy::Always`] or a directly selected `vlm` backend makes
    /// VLM primary. The allowance applies only to escalation.
    ///
    /// Page OCR, whole-document OCR, retries and region reads share the allowance. A page takes
    /// its slot when it is admitted, before the provider call, and keeps it if that call fails.
    /// Later reads of an admitted page reuse its slot. Has no effect on wasm32, which has no VLM
    /// route. A multi-page read proceeds only when every page fits.
    /// On refusal, extraction retains usable local OCR or native text when available and records
    /// an `ocr_pipeline` warning. `Some(0)` disables escalation and `None` leaves it unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlm_escalation_max_pages: Option<usize>,

    /// VLM (Vision Language Model) OCR configuration.
    ///
    /// Required when `backend` is `"vlm"` or when `vlm_fallback` is not
    /// [`VlmFallbackPolicy::Disabled`]. Uses liter-llm to send page images to a
    /// vision model for text extraction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlm_config: Option<super::llm::LlmConfig>,

    /// Custom Jinja2 prompt template for VLM OCR.
    ///
    /// When `None`, uses the default template. Available variables:
    /// - `{{ language }}` — The document language code (e.g., "eng", "deu").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlm_prompt: Option<String>,

    /// Hardware acceleration for ONNX Runtime models (e.g. PaddleOCR, layout detection).
    ///
    /// Not user-configurable via config files — injected at runtime from
    /// `ExtractionConfig::acceleration` before each `process_image` call.
    #[serde(skip)]
    pub acceleration: Option<super::acceleration::AccelerationConfig>,

    /// Security limits applied when decoding raw image bytes for OCR (GH#1554).
    ///
    /// Not user-configurable via config files — injected at runtime from
    /// `ExtractionConfig::security_limits` before each `process_image` call, the same
    /// pattern [`Self::acceleration`] uses. `ExtractionConfig::security_limits` remains the
    /// source of truth and overwrites this field whenever it carries a value; a value set
    /// here directly is honoured only when `ExtractionConfig` carries none, so the two
    /// cannot drift while a directly-set limit is no longer silently discarded (GH#1651).
    /// Backends fall back
    /// to `SecurityLimits::default()` only when this field is unset. `None` means "use `SecurityLimits::default()`", never
    /// "disable the check". ~keep
    #[serde(skip)]
    pub security_limits: Option<crate::extractors::security::SecurityLimits>,

    /// Caller-supplied Tesseract `traineddata` bytes per language code.
    ///
    /// Primary use case is the WASM build, which has no filesystem and cannot
    /// download tessdata at runtime. Native builds typically rely on
    /// `TessdataManager` and ignore this field. When present, the WASM
    /// Tesseract backend prefers these bytes over its compile-time-bundled
    /// English data. Keys are Tesseract model names (`deu`); a key that is an alias of the
    /// model (`de`) is read when the model name has no entry.
    ///
    /// The map is behind an `Arc` and the values are `bytes::Bytes`, so cloning a
    /// config (which happens several times per request) neither copies the model
    /// data nor the map. [`TessdataBytes`] also remembers the map's content digest,
    /// so the extraction cache key hashes the models once per map, not per request.
    ///
    /// Skipped by serde to keep config files small — supply via the typed API
    /// at runtime.
    #[serde(skip)]
    #[cfg_attr(alef, alef(skip))]
    pub tessdata_bytes: Option<TessdataBytes>,

    /// Runtime override for tessdata directory path.
    ///
    /// When set, uses this path as the highest-priority tessdata location,
    /// bypassing environment variables and cache directories. Useful for
    /// embedding pre-installed tessdata in applications. When `None`, uses
    /// the standard resolution chain: TESSDATA_PREFIX env, cache dir, system paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tessdata_path: Option<PathBuf>,

    /// Tesseract model set for this OCR section: `"fast"` or `"best"`. `None` (the default)
    /// inherits `ExtractionConfig::tessdata_model`, else `fast`.
    ///
    /// Applies only to the directories xberg manages. An explicit `tessdata_path` or
    /// `TESSDATA_PREFIX` that holds every requested language is used as given, whichever set it
    /// contains (a `best` request logs a warning then). Otherwise `fast` searches the older flat
    /// `<cache>/tessdata`, `<cache>/tessdata/fast` and the system tessdata directories, and
    /// downloads into `<cache>/tessdata/fast` (or into the flat cache when it already holds some
    /// of the requested languages); `best` searches `<cache>/tessdata/best` and, on Unix,
    /// `/usr/share/xberg/tessdata/best`, and downloads into `<cache>/tessdata/best`, because
    /// system packages ship `tessdata_fast`. Every download is pinned and SHA-256 verified. With
    /// `best`, OSD and the script retries (Han, Khmer, vertical Japanese) use only models in the
    /// `best` directories. REST and MCP callers cannot change it. WebAssembly refuses `best`
    /// unless the model bytes come in `tessdata_bytes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tessdata_model: Option<TessdataModel>,

    /// Repair OCR tokens that are clearly numeric but mis-punctuated: a dropped thousands
    /// separator, a decimal point misread for a grouping comma, or one number split into two
    /// tokens at a rendering gap (GH#1789).
    ///
    /// Defaults to `false`. Unlike the always-on list-marker repair
    /// (`crate::extractors::pdf::ocr::scoring::repair_ocr_list_markers`), this repair has no
    /// table-column context available at the point OCR text comes back as a flat string, so it
    /// cannot tell `"1.234,56"` (European) from `"1,234.56"` (US) apart on its own -- it always
    /// assumes the US/UK convention (comma groups, period decimals).
    ///
    /// The rules read only the punctuation and digit counts, never whether a token is an amount,
    /// so each of these is rewritten too (GH#1836). Enable it only for documents whose numbers are
    /// amounts, and which use that convention:
    ///
    /// - A bare 4-9 digit integer becomes grouped, whatever it denotes: `"Year 2019"` ->
    ///   `"Year 2,019"`, and likewise a ZIP code, a page number or a part number. Only a literal
    ///   `"FY "` prefix is exempt.
    /// - A US-convention decimal with exactly three fraction digits and at most three integer
    ///   digits becomes an amount: `"0.125"` -> `"0,125"`. Four fraction digits (`"0.7906"`) or a
    ///   trailing `%` are left alone.
    /// - A lone digit followed by a single space and an already-grouped number is joined, which is
    ///   indistinguishable from two adjacent table cells: `"5 12,000"` -> `"512,000"`.
    ///
    /// The repair is skipped entirely when `tesseract_config.output_format` is `"hocr"` or
    /// `"tsv"`, because it would re-punctuate the bare coordinate integers in that markup.
    #[serde(default)]
    pub numeric_repair: bool,

    /// Read a standalone camera photo again with the built-in PaddleOCR backend when the default
    /// Tesseract read of it is sparse and unreliable, and keep the PaddleOCR read when its text
    /// keeps at least the word- and number-shaped tokens Tesseract read with confidence (and at
    /// least four), is about as word-like as Tesseract's read, and passes the OCR quality gate.
    ///
    /// Defaults to `true`. It applies only to a JPEG or WebP whose pixel size is not a standard
    /// page at a scan resolution (PNG, BMP, GIF and TIFF images, and HEIC, which reaches OCR as
    /// PNG, never qualify). The request must use `backend = "tesseract"` and leave every other
    /// OCR choice unset: no `tesseract_config` (even a default one), `element_config`,
    /// `paddle_ocr_settings`, `tessdata_path`, `tessdata_bytes`,
    /// `numeric_repair`, backend tuning, `pipeline`, `vlm_fallback`, layout detection or
    /// `include_document_structure`, and one Latin-script language. Tesseract must have read
    /// between 1 and 80 words with word confidences that fail the sparse-text robustness check.
    /// It needs a build with PaddleOCR and models already in the local cache: this re-read never
    /// downloads a model, so the output for such a photo depends on whether the models are
    /// cached, and the extraction cache keys on their state. An explicit `backend = "tesseract"`
    /// with no other setting cannot be told apart from the default, so set this to `false` to
    /// keep Tesseract's read on every image. A backend other than `tesseract` is never replaced.
    #[serde(default = "default_image_paddle_fallback")]
    pub image_paddle_fallback: bool,

    /// What the extraction route knows about this one call. Set by the crate, never by a
    /// config file or request. Public only so that struct update syntax works outside the crate.
    #[doc(hidden)]
    #[serde(skip)]
    #[cfg_attr(alef, alef(skip))]
    pub call_context: OcrCallContext,

    /// What the extraction route tracks for, or asks of, the reads made with this config. Set by
    /// the crate, never by a config file or request. Public only so that struct update syntax works outside the crate.
    #[doc(hidden)]
    #[serde(skip)]
    #[cfg_attr(alef, alef(skip))]
    pub read_runtime: OcrReadRuntime,
}

/// What an extraction route tracks for, or asks of, the reads made with one config, carried in
/// [`OcrConfig::read_runtime`]. A clone of the config carries it too.
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
#[cfg_attr(alef, alef(skip))]
pub struct OcrReadRuntime {
    /// The page whose optional reads this config's retries count against.
    #[cfg_attr(
        not(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")),
        allow(dead_code)
    )]
    pub(crate) call_allowance: Option<crate::extractors::security::OcrCallAllowance>,
    /// A mixed PDF page whose script retry may add Khmer words from a second model.
    #[cfg(feature = "ocr")]
    pub(crate) khmer_retry: bool,
    /// The orientation retry's recognition read, which keeps the page-orientation markers.
    #[cfg(feature = "ocr")]
    pub(crate) page_down: bool,
    /// The orientation retry's use of this read, whose word evidence it takes.
    #[cfg(all(auto_rotate, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    pub(crate) orientation_capture: Option<crate::ocr::tesseract_backend::orientation_evidence::Capture>,
    /// Whether a merged second read keeps the page as its first read left it, for a caller that
    /// checks a turned page against it. The copy is as large as the page.
    #[cfg(all(auto_rotate, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    pub(crate) keep_first_read: bool,
    /// Where this read reports what it observed about its raster.
    #[cfg(all(
        any(feature = "ocr", feature = "ocr-wasm"),
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    pub(crate) geometry: Option<crate::ocr::preprocessing::geometry_evidence::GeometryEvidence>,
}

impl Default for OcrConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: default_tesseract_backend(),
            language: vec!["eng".to_string()],
            tesseract_config: None,
            preprocessing: None,
            output_format: None,
            paddle_ocr_settings: None,
            backend_options: None,
            element_config: None,
            quality_thresholds: None,
            pipeline: None,
            auto_rotate: None,
            vlm_fallback: VlmFallbackPolicy::Disabled,
            vlm_escalation_max_pages: None,
            vlm_config: None,
            vlm_prompt: None,
            acceleration: None,
            security_limits: None,
            tessdata_bytes: None,
            tessdata_path: None,
            tessdata_model: None,
            numeric_repair: false,
            image_paddle_fallback: default_image_paddle_fallback(),
            call_context: OcrCallContext::default(),
            read_runtime: OcrReadRuntime::default(),
        }
    }
}

impl OcrConfig {
    /// Whether a retry may read with this config, taking one of its page's optional reads. A
    /// page's first read never asks.
    #[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
    // ~keep A wasm32 build without `pdf` compiles out every retry that asks.
    #[cfg_attr(all(target_arch = "wasm32", not(feature = "pdf")), allow(dead_code))]
    pub(crate) fn admit_optional_read(&self) -> bool {
        self.read_runtime
            .call_allowance
            .as_ref()
            .is_none_or(crate::extractors::security::OcrCallAllowance::admit)
    }

    /// The model set this section resolves: its own, else `fast`. An `OcrConfig` taken from an
    /// `ExtractionConfig` carries the inherited top-level set once
    /// `ExtractionConfig::resolve_tessdata_model` or `ExtractionConfig::ocr_or_default` ran.
    #[must_use]
    pub fn effective_tessdata_model(&self) -> TessdataModel {
        self.tessdata_model.unwrap_or_default()
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
    pub(crate) fn select_public_elements(
        &self,
        elements: Vec<crate::types::OcrElement>,
    ) -> Vec<crate::types::OcrElement> {
        self.element_config
            .as_ref()
            .map_or_else(Vec::new, |element_config| element_config.select_elements(&elements))
    }

    /// Hands an image route's backend the extraction's `output_format`, except that a caller-set
    /// `output_format` is kept for a backend that answers in Markdown, as on the PDF page routes (#3503).
    #[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
    pub(crate) fn inherit_output_format(&mut self, output_format: &OutputFormat) {
        if self.output_format.is_none() || !crate::plugins::registry::ocr_backend_answers_in_markdown(&self.backend) {
            self.output_format = Some(output_format.clone());
        }
    }

    #[cfg(any(feature = "ocr", all(feature = "pdf", feature = "ocr-pipeline")))]
    pub(crate) fn apply_public_element_policy(&self, document: &mut crate::types::ExtractedDocument) {
        document.ocr_elements = self.select_public_elements(std::mem::take(&mut document.ocr_elements));
    }

    fn validate_quality_thresholds(&self) -> Result<(), XbergError> {
        if let Some(thresholds) = self.quality_thresholds.as_ref() {
            thresholds.validate("ocr.quality_thresholds")?;
        }
        if let Some(pipeline) = self.pipeline.as_ref() {
            pipeline
                .quality_thresholds
                .validate("ocr.pipeline.quality_thresholds")?;
        }
        Ok(())
    }

    fn reject_options_a_pipeline_ignores(&self) -> Result<(), XbergError> {
        // The image and PDF routes read these from the document config, not from a stage.
        const DOCUMENT_LEVEL_OPTIONS: [&str; 2] = [SOURCE_DPI_BACKEND_OPTION, "source_region_max_calls"];
        let only_document_level = |options: &serde_json::Value| {
            options
                .as_object()
                .is_some_and(|fields| fields.keys().all(|key| DOCUMENT_LEVEL_OPTIONS.contains(&key.as_str())))
        };
        if self
            .backend_options
            .as_ref()
            .is_some_and(|options| !only_document_level(options))
        {
            return Err(XbergError::validation(
                "ocr.backend_options is ignored when ocr.pipeline is set; set ocr.pipeline.stages[].backend_options",
            ));
        }
        Ok(())
    }

    /// Validates that the configured backend is supported.
    ///
    /// This method checks that the backend name is one of the supported OCR backends:
    /// - tesseract
    /// - paddleocr
    /// - paddle-ocr
    /// - sceptre
    /// - vlm
    ///
    /// Typos in backend names are caught at configuration validation time, not at runtime.
    /// Also validates pipeline stage backends when a pipeline is configured.
    ///
    /// Also validates, for the backend and each pipeline stage, the `backend_options` of a
    /// built-in backend against the closed set of keys it reads, naming an unknown or wrongly
    /// typed one.
    ///
    /// Also validates every non-blank entry of `language` (and, per pipeline stage, its
    /// `language` override) against the backend that reads it, and the `vlm_fallback` quality threshold as a
    /// `[0.0, 1.0]` confidence value. OCR quality thresholds are validated against their
    /// documented numeric domains. Blank language entries are tolerated here (they are
    /// filtered out and fall back to the default language), but a language that the backend of
    /// its stage cannot read is rejected.
    ///
    /// When `vlm_fallback` is not `Disabled` and no explicit `pipeline` is set,
    /// `vlm_config` must be `Some`. A missing `vlm_config` in that case is a
    /// configuration error detected here, not at runtime.
    ///
    /// With an explicit `pipeline`, a top-level `backend_options` that is not an object of
    /// document-level keys (`source_dpi`, `source_region_max_calls`) is an error, because
    /// nothing reads the rest. `vlm_fallback` is accepted: page OCR ignores it there, but it
    /// still selects PDF layout regions.
    ///
    /// A backend name that is not built in must be registered in the default plugin set, the one
    /// `register_ocr_backend` fills.
    ///
    /// # Errors
    ///
    /// Returns a validation error naming the first setting that fails one of these checks.
    #[cfg_attr(alef, alef(skip))]
    pub fn validate(&self) -> Result<(), XbergError> {
        self.validate_in(default_plugin_set())
    }

    /// [`OcrConfig::validate`] against the backends of `plugins`.
    pub(crate) fn validate_in(&self, plugins: &Arc<PluginSet>) -> Result<(), XbergError> {
        validate_ocr_backend_in(&self.backend, plugins)?;
        crate::core::config_validation::validate_vlm_backend_config(&self.backend, self.vlm_config.as_ref())?;
        let has_tessdata_override = self.has_tessdata_override();
        // ~keep Each stage of an explicit pipeline checks the languages it reads against its own backend.
        if self.pipeline.is_none() {
            crate::ocr_language::check_for_backend(&self.backend, &self.language, has_tessdata_override)?;
        } else {
            crate::ocr_language::check_known(&self.language, has_tessdata_override)?;
        }
        if let VlmFallbackPolicy::OnLowQuality { quality_threshold } = &self.vlm_fallback {
            crate::core::config_validation::validate_confidence(*quality_threshold)?;
        }
        if let Some(element_config) = self.element_config.as_ref()
            && (!element_config.min_confidence.is_finite() || !(0.0..=1.0).contains(&element_config.min_confidence))
        {
            return Err(XbergError::validation(format!(
                "ocr.element_config.min_confidence must be a finite value between 0.0 and 1.0, got {}",
                element_config.min_confidence
            )));
        }
        self.validate_quality_thresholds()?;
        validate_tesseract_tuning(self.tesseract_config.as_ref())?;
        validate_preprocessing(self.preprocessing.as_ref())?;
        if self.pipeline.is_none() {
            validate_backend_owned_options(&self.backend, self.backend_options.as_ref(), self.call_context)?;
        }
        if let Some(ref pipeline) = self.pipeline {
            self.reject_options_a_pipeline_ignores()?;
            options::parse_caller_options::<options::DocumentOptions>(
                "ocr",
                self.backend_options.as_ref(),
                self.call_context,
            )?;
            for stage in &pipeline.stages {
                validate_ocr_backend_in(&stage.backend, plugins)?;
                // A VLM pipeline stage falls back to the parent `ocr.vlm_config` when it carries no
                // override of its own, matching `OcrPipelineStage::vlm_config`'s documented override
                // semantics.
                crate::core::config_validation::validate_vlm_backend_config(
                    &stage.backend,
                    stage.vlm_config.as_ref().or(self.vlm_config.as_ref()),
                )?;
                crate::ocr_language::check_for_backend(
                    &stage.backend,
                    stage.language.as_deref().unwrap_or(&self.language),
                    has_tessdata_override,
                )?;
                validate_tesseract_tuning(stage.tesseract_config.as_ref())?;
                validate_preprocessing(stage.preprocessing.as_ref())?;
                validate_stage_backend_options(stage, self.call_context)?;
            }
        } else if self.vlm_fallback != VlmFallbackPolicy::Disabled && self.vlm_config.is_none() {
            return Err(XbergError::validation(
                "vlm_fallback is set but vlm_config is missing; \
                 provide an LlmConfig with the model and API key"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// Whether the caller supplies Tesseract models, which may carry names of their own.
    fn has_tessdata_override(&self) -> bool {
        self.tessdata_path.is_some()
            || self.tessdata_bytes.is_some()
            || std::env::var_os("TESSDATA_PREFIX").is_some_and(|prefix| !prefix.is_empty())
    }

    /// Effective OCR languages, with the documented default applied.
    ///
    /// Blank entries are dropped and an empty list falls back to
    /// [`DEFAULT_OCR_LANGUAGE`]. OCR backends call this instead of reading
    /// [`language`](Self::language) directly so an unset language never reaches
    /// an engine as an empty language string — which Tesseract would otherwise
    /// try to load as a language pack named `""`, surfacing as a confusing
    /// "Failed to download language pack ''" error.
    #[cfg(any(
        all(test, feature = "ocr"),
        paddle_ocr,
        all(feature = "liter-llm", not(target_arch = "wasm32"))
    ))]
    pub(crate) fn effective_languages(&self) -> Vec<String> {
        effective_languages_for(&self.language)
    }

    /// [`language`](Self::language) as the Tesseract model names the engine loads, with the
    /// documented default applied and aliases mapped. Native and WebAssembly Tesseract read
    /// the same list.
    #[cfg(any(
        feature = "ocr",
        feature = "ocr-wasm",
        feature = "ocr-pipeline",
        paddle_ocr,
        all(feature = "liter-llm", not(target_arch = "wasm32")),
    ))]
    pub(crate) fn tesseract_languages(&self) -> Vec<String> {
        tesseract_languages(&self.language)
    }

    /// Write a per-call hint into [`OcrConfig::backend_options`] for a backend that is not built
    /// in, which receives its hints there. A registered backend that stands in for a built-in
    /// one is not built in. Options that are not a JSON object are the caller's to keep.
    ///
    /// Reads the OCR backend registry, so the caller must not hold its lock.
    #[cfg(any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    ))]
    pub(crate) fn publish_call_hint(
        &mut self,
        plugins: &crate::plugins::set::PluginSet,
        key: &str,
        value: serde_json::Value,
    ) {
        let registry = plugins.ocr();
        if registry.read().reaches_builtin(&self.backend) {
            return;
        }
        let options = self
            .backend_options
            .get_or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if let Some(options) = options.as_object_mut() {
            options.insert(key.to_owned(), value);
        }
    }

    /// Publish the recorded hints again, after [`Self::backend_options`] has been replaced. A
    /// `source_dpi` that the new options state is kept.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    pub(crate) fn republish_call_hints(&mut self, plugins: &crate::plugins::set::PluginSet) {
        let context = self.call_context;
        let states_source_dpi = self
            .backend_options
            .as_ref()
            .is_some_and(|options| options.get(SOURCE_DPI_BACKEND_OPTION).is_some());
        if let Some(dpi) = context.source_dpi.filter(|_| !states_source_dpi) {
            self.publish_call_hint(plugins, SOURCE_DPI_BACKEND_OPTION, serde_json::json!(dpi));
        }
        if let Some(degrees) = context.page_rotation_degrees {
            self.publish_call_hint(
                plugins,
                PAGE_ROTATION_DEGREES_BACKEND_OPTION,
                serde_json::json!(degrees),
            );
        }
        if let Some(page_number) = context.page_number {
            self.publish_call_hint(plugins, PAGE_NUMBER_BACKEND_OPTION, serde_json::json!(page_number));
        }
    }

    /// Whether [`OcrConfig::backend_options`] tunes the backend: any key besides the result-cache
    /// switch (`use_cache`) and the per-call hints this crate also writes there. The
    /// stock-profile recovery lanes opt out of caller tuning, but turning the cache off for a
    /// cold read (as `use_cache: false` requests and benchmarks do), naming the source page or
    /// resolution, or flagging a known scan changes no caller choice, so none of them may move a
    /// request off the default route.
    #[cfg(feature = "ocr")]
    pub(crate) fn has_tuning_backend_options(&self) -> bool {
        const PER_CALL_OPTIONS: [&str; 3] = [
            PAGE_NUMBER_BACKEND_OPTION,
            SOURCE_DPI_BACKEND_OPTION,
            PAGE_ROTATION_DEGREES_BACKEND_OPTION,
        ];
        self.backend_options.as_ref().is_some_and(|options| {
            options.as_object().is_none_or(|fields| {
                fields
                    .keys()
                    .any(|key| key != "use_cache" && !PER_CALL_OPTIONS.contains(&key.as_str()))
            })
        })
    }

    /// Returns the effective quality thresholds, using configured values or defaults.
    ///
    /// The native Tesseract backend reads the noise threshold of the script retry from it, so
    /// the method exists under `ocr` alone as well as on the PDF route.
    #[cfg(any(feature = "ocr", all(feature = "ocr-pipeline", feature = "pdf")))]
    pub(crate) fn effective_thresholds(&self) -> OcrQualityThresholds {
        self.quality_thresholds.clone().unwrap_or_default()
    }

    /// Returns the effective pipeline config.
    ///
    /// Priority order:
    /// 1. If `pipeline` is explicitly set, return it unchanged.
    /// 2. If `vlm_fallback` is `OnLowQuality` or `Always` (and `pipeline` is
    ///    `None`), synthesise a pipeline from the policy:
    ///    - `OnLowQuality { quality_threshold }` → `[classical_stage @ 100, vlm_stage @ 50]`
    ///      with `quality_thresholds.pipeline_min_quality = quality_threshold`.
    ///    - `Always` → `[vlm_stage @ 100]` only (no classical stage).
    ///      Returns `None` if `vlm_config` is not set (misconfiguration; surfaces at
    ///      call-time as a logged warning rather than a panic — [`validate`] catches it
    ///      at config-load time).
    /// 3. If `paddle-ocr` is compiled in and the backend is the default (tesseract),
    ///    auto-constructs `[tesseract @ 100, paddleocr @ 50]`.
    /// 4. Otherwise returns `None` (single-backend mode).
    ///
    /// Explicit non-default backend selections are honored as-is — a silent
    /// paddleocr fallback would mask errors from the chosen backend.
    #[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
    pub(crate) fn effective_pipeline(&self) -> Option<OcrPipelineConfig> {
        if self.pipeline.is_some() {
            return self.pipeline.clone();
        }

        match &self.vlm_fallback {
            VlmFallbackPolicy::OnLowQuality { quality_threshold } => {
                let Some(vlm_cfg) = self.vlm_config.clone() else {
                    tracing::warn!(
                        "vlm_fallback=OnLowQuality is set but vlm_config is missing; \
                         falling through to single-backend mode"
                    );
                    return self.effective_pipeline_classical();
                };
                let mut thresholds = self.effective_thresholds();
                thresholds.pipeline_min_quality = *quality_threshold;
                let classical_stage = OcrPipelineStage {
                    backend: crate::plugins::registry::canonical_builtin_name(&self.backend)
                        .map_or_else(|| self.backend.clone(), str::to_string),
                    priority: 100,
                    language: if crate::ocr_language::is_default_language(&self.language) {
                        None
                    } else {
                        Some(self.language.clone())
                    },
                    tesseract_config: self.tesseract_config.clone(),
                    preprocessing: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: self.backend_options.clone(),
                };
                let vlm_stage = OcrPipelineStage {
                    backend: "vlm".to_string(),
                    priority: 50,
                    language: None,
                    tesseract_config: None,
                    preprocessing: None,
                    paddle_ocr_settings: None,
                    vlm_config: Some(vlm_cfg),
                    backend_options: None,
                };
                return Some(OcrPipelineConfig {
                    stages: vec![classical_stage, vlm_stage],
                    quality_thresholds: thresholds,
                });
            }
            VlmFallbackPolicy::Always => {
                let Some(vlm_cfg) = self.vlm_config.clone() else {
                    tracing::warn!(
                        "vlm_fallback=Always is set but vlm_config is missing; \
                         falling through to single-backend mode"
                    );
                    return self.effective_pipeline_classical();
                };
                let vlm_stage = OcrPipelineStage {
                    backend: "vlm".to_string(),
                    priority: 100,
                    language: None,
                    tesseract_config: None,
                    preprocessing: None,
                    paddle_ocr_settings: None,
                    vlm_config: Some(vlm_cfg),
                    backend_options: None,
                };
                return Some(OcrPipelineConfig {
                    stages: vec![vlm_stage],
                    quality_thresholds: self.effective_thresholds(),
                });
            }
            VlmFallbackPolicy::Disabled => {}
        }

        self.effective_pipeline_classical()
    }

    /// Classical pipeline synthesis: paddle-ocr auto-fallback or `None`.
    ///
    /// Extracted so the vlm_fallback paths can fall through cleanly without
    /// duplicating the paddle-ocr conditional compilation block.
    #[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
    fn effective_pipeline_classical(&self) -> Option<OcrPipelineConfig> {
        #[cfg(paddle_ocr)]
        {
            if !backend_is(&self.backend, TESSERACT) {
                return None;
            }

            let mut stages = vec![
                OcrPipelineStage {
                    backend: TESSERACT.to_string(),
                    priority: 100,
                    language: if crate::ocr_language::is_default_language(&self.language) {
                        None
                    } else {
                        Some(self.language.clone())
                    },
                    tesseract_config: self.tesseract_config.clone(),
                    preprocessing: None,
                    paddle_ocr_settings: None,
                    vlm_config: self.vlm_config.clone(),
                    backend_options: self.backend_options.clone(),
                },
                OcrPipelineStage {
                    backend: crate::plugins::registry::PADDLE_OCR.to_string(),
                    priority: 50,
                    language: None,
                    tesseract_config: None,
                    preprocessing: None,
                    paddle_ocr_settings: self.paddle_ocr_settings.clone(),
                    vlm_config: None,
                    backend_options: None,
                },
            ];
            let paddle = crate::plugins::registry::PADDLE_OCR;
            if crate::ocr_language::check_for_backend(paddle, &self.effective_languages(), false).is_err() {
                stages.retain(|stage| stage.backend != paddle);
            }
            Some(OcrPipelineConfig {
                stages,
                quality_thresholds: self.effective_thresholds(),
            })
        }

        #[cfg(not(paddle_ocr))]
        {
            None
        }
    }

    /// Best-effort selection policy for the pipeline this config produces.
    ///
    /// A `vlm_fallback` policy synthesises a fallback pipeline whose later VLM stage
    /// is a deliberate override of an inadequate earlier stage, so its best-effort
    /// result should be the last non-empty stage rather than the highest-scoring one
    /// (#1341). Explicit pipelines and the classical paddle auto-fallback keep the
    /// score-based selection. Mirrors the branch structure of [`Self::effective_pipeline`].
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    pub(crate) fn pipeline_selection(&self) -> OcrPipelineSelection {
        // Explicit pipelines keep score-based selection regardless of vlm_fallback
        // (they take precedence in `effective_pipeline`).
        if self.pipeline.is_some() {
            return OcrPipelineSelection::HighestScore;
        }
        // A synthesised vlm_fallback pipeline only adds its VLM stage when `vlm_config`
        // is present; without it, `effective_pipeline` falls through to the classical
        // (score-based) pipeline, so match that outcome here.
        if self.vlm_fallback != VlmFallbackPolicy::Disabled && self.vlm_config.is_some() {
            OcrPipelineSelection::PreferLastNonEmpty
        } else {
            OcrPipelineSelection::HighestScore
        }
    }
}

/// Whether `name` can name a Tesseract model: one or two `/`-separated components of ASCII
/// letters, digits, `_` and `-`, none starting with `-` (`eng`, `chi_sim`, `jpn_vert`, a
/// user-trained `my_font`, upstream's `script/Latin`), or the `*` wildcard.
///
/// The name is joined onto a tessdata directory as `<name>.traineddata`, so `..`, an absolute
/// path, a drive prefix or a backslash must never reach that join. ~keep
pub(crate) fn is_tesseract_language_name(name: &str) -> bool {
    name == "*"
        || (name.split('/').count() <= 2
            && name.split('/').all(|component| {
                !component.is_empty()
                    && !component.starts_with('-')
                    && component
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            }))
}

/// Validate the Tesseract tuning knobs that are plain integers rather than enums.
///
/// `psm`, `oem` and `thresholding_method` are not constrained by their types at
/// deserialization time, so an out-of-range mode reaches the backend and fails there, far from
/// the config that caused it. Validating here keeps the error next to the input.
fn validate_tesseract_tuning(tesseract_config: Option<&crate::types::TesseractConfig>) -> Result<(), XbergError> {
    let Some(tesseract_config) = tesseract_config else {
        return Ok(());
    };
    if let Some(psm) = tesseract_config.psm {
        crate::core::config_validation::validate_tesseract_psm(psm)?;
    }
    crate::core::config_validation::validate_tesseract_oem(tesseract_config.oem)?;
    crate::core::config_validation::validate_tesseract_thresholding_method(tesseract_config.thresholding_method)
}

fn validate_preprocessing(preprocessing: Option<&crate::types::ImagePreprocessingConfig>) -> Result<(), XbergError> {
    preprocessing.map_or(
        Ok(()),
        crate::core::config_validation::validate_image_preprocessing_config,
    )
}

/// Reject a stage-level document budget before validating the backend's own options.
fn validate_stage_backend_options(stage: &OcrPipelineStage, call_context: OcrCallContext) -> Result<(), XbergError> {
    if stage.backend.eq_ignore_ascii_case(TESSERACT)
        && stage
            .backend_options
            .as_ref()
            .and_then(|options| options.get("source_region_max_calls"))
            .is_some_and(|value| !value.is_null())
    {
        return Err(XbergError::validation(
            "ocr.pipeline.stages[].backend_options.source_region_max_calls is a document-wide setting. \
             Set ocr.backend_options.source_region_max_calls instead.",
        ));
    }
    validate_backend_owned_options(&stage.backend, stage.backend_options.as_ref(), call_context)
}

/// Check the options of a built-in backend against the closed set it reads. A backend that is not
/// built in receives its options as they are.
fn validate_backend_owned_options(
    backend: &str,
    backend_options: Option<&serde_json::Value>,
    call_context: OcrCallContext,
) -> Result<(), XbergError> {
    use crate::plugins::registry::{PADDLE_OCR, SCEPTRE, VLM, canonical_builtin_name};
    use options::parse_caller_options;

    match canonical_builtin_name(backend) {
        Some(TESSERACT) => {
            parse_caller_options::<options::TesseractOptions>(TESSERACT, backend_options, call_context).map(drop)
        }
        Some(PADDLE_OCR) => {
            parse_caller_options::<options::PaddleOptions>(PADDLE_OCR, backend_options, call_context).map(drop)
        }
        Some(SCEPTRE) => {
            let options = parse_caller_options::<options::SceptreOptions>(SCEPTRE, backend_options, call_context)?;
            #[cfg(all(sceptre_ocr, not(target_arch = "wasm32")))]
            crate::sceptre_ocr::parse_sceptre_sections(&options).map_err(XbergError::validation)?;
            #[cfg(not(all(sceptre_ocr, not(target_arch = "wasm32"))))]
            drop(options);
            Ok(())
        }
        Some(VLM) => parse_caller_options::<options::VlmOptions>(VLM, backend_options, call_context).map(drop),
        // The candle backends own their option types, which exist only in builds that compile them.
        Some(_) => {
            #[cfg(any(
                feature = "candle-trocr",
                feature = "candle-paddleocr-vl",
                all(
                    not(target_arch = "wasm32"),
                    any(feature = "candle-glm-ocr", feature = "candle-deepseek-ocr")
                )
            ))]
            crate::candle_ocr::validate_backend_options(backend, backend_options)?;
            Ok(())
        }
        None => Ok(()),
    }
}

fn default_ocr_enabled() -> bool {
    true
}

fn default_tesseract_backend() -> String {
    "tesseract".to_string()
}

fn default_image_paddle_fallback() -> bool {
    true
}

/// Default OCR language (Tesseract/ISO 639 naming): English.
///
/// Use the effective language resolver for the active backend when a defaulted
/// language list is needed.
pub(crate) const DEFAULT_OCR_LANGUAGE: &str = "eng";

#[cfg(any(
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline",
    paddle_ocr,
    all(feature = "liter-llm", not(target_arch = "wasm32"))
))]
fn effective_languages_for(language: &[String]) -> Vec<String> {
    split_tesseract_names(language)
}

/// The Tesseract model names of a configured language list, the default applied.
#[cfg(any(
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline",
    paddle_ocr,
    all(feature = "liter-llm", not(target_arch = "wasm32"))
))]
pub(crate) fn tesseract_languages(languages: &[String]) -> Vec<String> {
    effective_languages_for(languages)
        .iter()
        .map(|name| crate::ocr_language::tesseract_name(name).to_owned())
        .collect()
}

/// One trimmed model name per entry of `languages`, splitting the `+`-joined form Tesseract
/// accepts (`eng+deu`) so the resolver and the WASM byte lookup never see a joined name.
#[cfg(any(
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline",
    paddle_ocr,
    all(feature = "liter-llm", not(target_arch = "wasm32"))
))]
fn split_tesseract_names(languages: &[String]) -> Vec<String> {
    let names: Vec<String> = languages
        .iter()
        .flat_map(|entry| entry.split('+'))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    if names.is_empty() {
        vec![DEFAULT_OCR_LANGUAGE.to_string()]
    } else {
        names
    }
}

fn default_eng() -> Vec<String> {
    vec![DEFAULT_OCR_LANGUAGE.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    ))]
    fn config_with_options(options: Option<serde_json::Value>) -> OcrConfig {
        OcrConfig {
            backend_options: options,
            ..Default::default()
        }
    }

    // The set holds no backend: other tests hold public backends named `tesseract` in the default one. ~keep
    #[cfg(any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    ))]
    #[test]
    fn a_proven_resolution_reaches_a_built_in_backend_through_the_call_context() {
        let plugins = crate::plugins::set::PluginSet::without_ocr_backends();
        let base = config_with_options(Some(serde_json::json!({ "use_cache": false })));
        let stamped = with_source_dpi(&plugins, &base, Some(150.0));
        assert_eq!(stamped.call_context.source_dpi, Some(150.0));
        assert_eq!(stamped.backend_options, Some(serde_json::json!({ "use_cache": false })));
        let bare = config_with_options(None);
        let from_none = with_source_dpi(&plugins, &bare, Some(150.0));
        assert_eq!(from_none.call_context.source_dpi, Some(150.0));
        assert_eq!(from_none.backend_options, None);
    }

    #[cfg(any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    ))]
    #[test]
    fn a_custom_backend_also_receives_the_proven_resolution_in_its_options() {
        let base = OcrConfig {
            backend: "my-backend".to_string(),
            ..config_with_options(Some(serde_json::json!({ "use_cache": false })))
        };
        let mut stamped = with_source_dpi(crate::plugins::set::default_plugin_set(), &base, Some(150.0)).into_owned();
        stamp_page_number_hint(crate::plugins::set::default_plugin_set(), &mut stamped, 2);
        assert_eq!(stamped.call_context.source_dpi, Some(150.0));
        assert_eq!(stamped.call_context.page_number, Some(2));
        assert_eq!(
            stamped.backend_options,
            Some(serde_json::json!({ "use_cache": false, "source_dpi": 150.0, "page_number": 2 }))
        );
    }

    #[cfg(all(feature = "pdf", feature = "ocr-pipeline"))]
    struct StandInBackend;

    #[cfg(all(feature = "pdf", feature = "ocr-pipeline"))]
    impl crate::plugins::Plugin for StandInBackend {
        fn name(&self) -> &str {
            "paddle-ocr"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(all(feature = "pdf", feature = "ocr-pipeline"))]
    #[async_trait::async_trait]
    impl crate::plugins::OcrBackend for StandInBackend {
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::types::ExtractedDocument> {
            Ok(Default::default())
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
    }

    #[cfg(all(feature = "pdf", feature = "ocr-pipeline"))]
    #[test]
    fn a_backend_standing_in_for_a_built_in_one_receives_the_hints_in_its_options() {
        let plugins = crate::plugins::set::PluginSet::with_only_ocr_backend(std::sync::Arc::new(StandInBackend));
        for spelling in ["paddle-ocr", "paddleocr"] {
            let base = OcrConfig {
                backend: spelling.to_string(),
                ..config_with_options(None)
            };
            let mut stamped = with_source_dpi(&plugins, &base, Some(150.0)).into_owned();
            stamp_page_number_hint(&plugins, &mut stamped, 2);
            assert_eq!(
                stamped.backend_options,
                Some(serde_json::json!({ "source_dpi": 150.0, "page_number": 2 })),
                "{spelling}"
            );
        }
    }

    #[cfg(all(feature = "pdf", feature = "ocr-pipeline"))]
    #[test]
    fn replaced_options_get_the_recorded_hints_and_keep_a_stated_resolution() {
        let mut config = OcrConfig {
            backend: "my-backend".to_string(),
            ..Default::default()
        };
        config.call_context.source_dpi = Some(150.0);
        config.call_context.page_rotation_degrees = Some(90);
        config.call_context.page_number = Some(2);
        config.backend_options = Some(serde_json::json!({ "custom": 7 }));
        config.republish_call_hints(crate::plugins::set::default_plugin_set());
        assert_eq!(
            config.backend_options,
            Some(serde_json::json!({
                "custom": 7, "source_dpi": 150.0, "page_rotation_degrees": 90, "page_number": 2
            }))
        );
        config.backend_options = Some(serde_json::json!({ "source_dpi": 96.0 }));
        config.republish_call_hints(crate::plugins::set::default_plugin_set());
        assert_eq!(
            config.backend_options,
            Some(serde_json::json!({ "source_dpi": 96.0, "page_rotation_degrees": 90, "page_number": 2 }))
        );
    }

    #[cfg(any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    ))]
    #[test]
    fn a_caller_set_resolution_or_no_proof_leaves_the_config_alone() {
        use std::borrow::Cow;
        let explicit = config_with_options(Some(serde_json::json!({ "source_dpi": 96.0 })));
        assert!(matches!(
            with_source_dpi(crate::plugins::set::default_plugin_set(), &explicit, Some(150.0)),
            Cow::Borrowed(_)
        ));
        assert!(matches!(
            with_source_dpi(
                crate::plugins::set::default_plugin_set(),
                &config_with_options(None),
                None
            ),
            Cow::Borrowed(_)
        ));
        let mut recorded = config_with_options(None);
        recorded.call_context.source_dpi = Some(200.0);
        assert!(matches!(
            with_source_dpi(crate::plugins::set::default_plugin_set(), &recorded, Some(150.0)),
            Cow::Borrowed(_)
        ));
    }

    #[cfg(any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    ))]
    #[test]
    fn options_that_are_not_an_object_are_kept() {
        let base = config_with_options(Some(serde_json::json!("opaque")));
        let stamped = with_source_dpi(crate::plugins::set::default_plugin_set(), &base, Some(150.0));
        assert_eq!(stamped.backend_options, Some(serde_json::json!("opaque")));
        assert_eq!(stamped.call_context.source_dpi, None);
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn per_call_backend_options_are_not_caller_tuning() {
        let stock = OcrConfig::default();
        assert!(!stock.has_tuning_backend_options());
        let hinted = OcrConfig {
            backend_options: Some(serde_json::json!({
                "use_cache": false,
                "page_number": 2,
                "source_dpi": 150.0,
                "page_rotation_degrees": 90,
            })),
            ..stock.clone()
        };
        assert!(
            !hinted.has_tuning_backend_options(),
            "per-call hints must not look like caller tuning"
        );
        for key in ["mode", "known_full_page_scan", "automatic_segmentation_retry"] {
            let tuned = OcrConfig {
                backend_options: Some(serde_json::json!({ "use_cache": false, (key): true })),
                ..stock.clone()
            };
            assert!(tuned.has_tuning_backend_options(), "{key}");
        }
    }

    #[test]
    fn should_parse_both_tessdata_models_and_default_to_fast() {
        let parse = |json: &str| serde_json::from_str::<OcrConfig>(json).map(|config| config.tessdata_model);

        assert_eq!(
            parse(r#"{"tessdata_model":"fast"}"#).unwrap(),
            Some(TessdataModel::Fast)
        );
        assert_eq!(
            parse(r#"{"tessdata_model":"best"}"#).unwrap(),
            Some(TessdataModel::Best)
        );
        assert_eq!(parse("{}").unwrap(), None, "an unset section inherits");
        assert_eq!(OcrConfig::default().effective_tessdata_model(), DEFAULT_TESSDATA_MODEL);
        assert_eq!(TessdataModel::default(), DEFAULT_TESSDATA_MODEL);
        assert_eq!(DEFAULT_TESSDATA_MODEL, TessdataModel::Fast);
        assert!(parse(r#"{"tessdata_model":"medium"}"#).is_err());
    }

    #[test]
    fn should_parse_tessdata_model_from_toml_and_round_trip_through_json() {
        let config: OcrConfig = toml::from_str("tessdata_model = \"best\"").unwrap();
        assert_eq!(config.tessdata_model, Some(TessdataModel::Best));

        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(json["tessdata_model"], "best");
        let default_json = serde_json::to_value(OcrConfig::default()).unwrap();
        assert!(
            default_json.get("tessdata_model").is_none(),
            "an unset set is not serialized"
        );
        let round_trip: OcrConfig = serde_json::from_value(default_json).unwrap();
        assert_eq!(round_trip.tessdata_model, None);
        assert_eq!(round_trip.effective_tessdata_model(), TessdataModel::Fast);
        assert_eq!("best".parse::<TessdataModel>().unwrap(), TessdataModel::Best);
        assert_eq!("fast".parse::<TessdataModel>().unwrap(), TessdataModel::Fast);
        crate::core::config::formats::assert_parse_matches_serde::<TessdataModel>(
            &["fast", "best"],
            &["Best", "medium"],
        );
        assert!(
            "Best".parse::<TessdataModel>().is_err(),
            "values are lowercase everywhere"
        );
        assert!(serde_json::from_str::<TessdataModel>(r#""Best""#).is_err());
        assert!("medium".parse::<TessdataModel>().is_err());
        assert_eq!(TessdataModel::Best.to_string(), "best");
        assert_eq!(TessdataModel::Best.repository(), "tessdata_best");
    }

    fn tesseract_config_with(psm: i32, oem: i32) -> crate::types::TesseractConfig {
        crate::types::TesseractConfig {
            psm: Some(psm),
            oem,
            ..Default::default()
        }
    }

    #[test]
    fn should_accept_ocr_config_when_tesseract_psm_and_oem_are_in_range() {
        let config = OcrConfig {
            tesseract_config: Some(tesseract_config_with(6, 1)),
            ..Default::default()
        };

        assert!(config.validate().is_ok());
    }

    #[test]
    fn should_reject_tesseract_languages_that_are_paths() {
        // ~keep A tessdata override admits user-trained model names, the widest set a language can take.
        let with_language = |language: &str| OcrConfig {
            tessdata_path: Some(std::path::PathBuf::from("/tessdata")),
            language: vec![language.to_string()],
            ..Default::default()
        };

        for language in [
            "../x",
            "/etc/passwd",
            "eng/../../x",
            "eng+../x",
            r"..\x",
            r"C:\tessdata\eng",
            "eng.traineddata",
            "/eng",
            "eng/",
            "-eng",
            "script/-Latin",
            "script/Latin/x",
        ] {
            let message = with_language(language)
                .validate()
                .expect_err("a path must not be accepted as a Tesseract language")
                .to_string();
            assert!(
                message.contains("cannot be read by backend 'tesseract'"),
                "{language}: {message}"
            );
        }
        for language in [
            "eng",
            "eng+deu",
            " eng + deu ",
            "chi_sim",
            "jpn_vert",
            "deu_latf",
            "my_custom-font2",
            "script/Latin",
            "all",
            "*",
            "",
        ] {
            assert!(with_language(language).validate().is_ok(), "{language}");
        }
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn should_split_joined_and_padded_tesseract_languages() {
        let split = |language: &str| tesseract_languages(&[language.to_owned()]);

        assert_eq!(split(" deu + fra "), ["deu", "fra"]);
        assert_eq!(split("deu+fra+"), ["deu", "fra"]);
        assert_eq!(split(" + "), ["eng"]);
    }

    #[test]
    fn should_validate_tesseract_tuning_for_every_backend() {
        let tuned: OcrConfig = serde_json::from_value(serde_json::json!({
            "backend": "paddleocr",
            "tesseract_config": {"psm": 99}
        }))
        .unwrap();

        assert!(tuned.validate().is_err(), "tuning checks stay on for every backend");
    }

    /// Run the calling test again in a process without `TESSDATA_PREFIX`, which widens the
    /// language names Tesseract accepts. Returns whether the caller is in such a process.
    fn without_tessdata_prefix(name: &str) -> bool {
        if std::env::var_os("TESSDATA_PREFIX").is_none() {
            return true;
        }
        let module = module_path!().strip_prefix("xberg::").expect("crate module prefix");
        let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", &format!("{module}::{name}"), "--nocapture"])
            .env_remove("TESSDATA_PREFIX")
            .output()
            .expect("isolated test process");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("running 1 test"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    #[test]
    fn should_check_inherited_languages_against_the_tesseract_stage() {
        if !without_tessdata_prefix("should_check_inherited_languages_against_the_tesseract_stage") {
            return;
        }
        let config: OcrConfig = serde_json::from_value(serde_json::json!({
            "language": ["latin"],
            "pipeline": {"stages": [{"backend": "tesseract"}]}
        }))
        .unwrap();

        let message = config
            .validate()
            .expect_err("the stage reads the parent's languages")
            .to_string();
        assert_eq!(
            message,
            "Validation error: OCR language 'latin' cannot be read by backend 'tesseract'"
        );
    }

    fn from_json(value: serde_json::Value) -> OcrConfig {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn should_keep_1x_rotation_for_a_tesseract_stage_that_inherits_the_section() {
        let rotation = |stage: serde_json::Value, explicit: Option<bool>| {
            from_json(serde_json::json!({
                "backend": "paddle-ocr",
                "auto_rotate": explicit,
                "tesseract_config": {"preprocessing": {"auto_rotate": true}},
                "pipeline": {"stages": [stage]}
            }))
            .auto_rotate
        };

        let inheriting = serde_json::json!({"backend": "tesseract"});
        assert_eq!(rotation(inheriting.clone(), None), Some(true));
        assert_eq!(rotation(inheriting, Some(false)), Some(false));
        let own_config = serde_json::json!({"backend": "tesseract", "tesseract_config": {"psm": 6}});
        assert_eq!(rotation(own_config, None), None);
        assert_eq!(rotation(serde_json::json!({"backend": "paddle-ocr"}), None), None);
    }

    fn legacy_preprocessing() -> crate::types::ImagePreprocessingConfig {
        crate::types::ImagePreprocessingConfig {
            target_dpi: 450,
            deskew: false,
            ..Default::default()
        }
    }

    #[test]
    fn should_read_preprocessing_from_the_1x_tesseract_block() {
        let expected = OcrConfig {
            tesseract_config: Some(crate::types::TesseractConfig {
                psm: Some(6),
                ..Default::default()
            }),
            preprocessing: Some(legacy_preprocessing()),
            ..Default::default()
        };

        let json = from_json(serde_json::json!({
            "tesseract_config": {"psm": 6, "preprocessing": {"target_dpi": 450, "deskew": false}}
        }));
        let toml: OcrConfig = toml::from_str(
            "[tesseract_config]\npsm = 6\n[tesseract_config.preprocessing]\ntarget_dpi = 450\ndeskew = false\n",
        )
        .unwrap();

        for loaded in [json, toml] {
            assert_eq!(
                serde_json::to_value(&loaded).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
        }
    }

    #[test]
    fn should_prefer_ocr_preprocessing_over_the_1x_block() {
        let loaded = from_json(serde_json::json!({
            "preprocessing": {"target_dpi": 450, "deskew": false},
            "tesseract_config": {"preprocessing": {"target_dpi": 600}}
        }));

        assert_eq!(
            serde_json::to_value(&loaded.preprocessing).unwrap(),
            serde_json::to_value(Some(legacy_preprocessing())).unwrap()
        );
    }

    #[test]
    fn should_fold_a_1x_preprocessing_rotation_into_auto_rotate() {
        let block = serde_json::json!({"preprocessing": {"auto_rotate": true}});

        let folded = from_json(serde_json::json!({"tesseract_config": block}));
        let explicit = from_json(serde_json::json!({"auto_rotate": false, "tesseract_config": block}));

        assert_eq!(folded.auto_rotate, Some(true));
        assert_eq!(explicit.auto_rotate, Some(false));
    }

    #[test]
    fn should_refuse_settings_that_exist_only_outside_their_old_place() {
        for rejected in [
            serde_json::json!({"preprocessing": {"auto_rotate": true}}),
            serde_json::json!({"tesseract_config": {"language": "deu"}}),
            serde_json::json!({"tesseract_config": {"use_cache": false}}),
            serde_json::json!({"pipeline": {"stages": [
                {"backend": "tesseract", "tesseract_config": {"preprocessing": {"auto_rotate": true}}}
            ]}}),
        ] {
            assert!(
                serde_json::from_value::<OcrConfig>(rejected.clone()).is_err(),
                "{rejected}"
            );
        }
    }

    #[test]
    fn should_check_each_language_against_the_backend_that_reads_it() {
        for accepted in [
            serde_json::json!({"language": ["en", "German", "zh"]}),
            serde_json::json!({"backend": "paddleocr", "language": "ara"}),
            serde_json::json!({"language": "latin", "pipeline": {"stages": [{"backend": "paddleocr"}]}}),
            serde_json::json!({"language": "cat", "pipeline": {"stages": [
                {"backend": "paddleocr", "language": "eng"}
            ]}}),
        ] {
            let config = from_json(accepted.clone());
            assert!(config.validate().is_ok(), "{accepted}");
        }
        for rejected in [
            serde_json::json!({"backend": "paddleocr", "language": "cat"}),
            serde_json::json!({"language": "cat", "pipeline": {"stages": [{"backend": "paddleocr"}]}}),
            serde_json::json!({"pipeline": {"stages": [{"backend": "paddleocr", "language": "cat"}]}}),
        ] {
            let message = from_json(rejected.clone())
                .validate()
                .expect_err("paddle-ocr has no Catalan model")
                .to_string();
            assert_eq!(
                message, "Validation error: OCR language 'cat' cannot be read by backend 'paddle-ocr'",
                "{rejected}"
            );
        }
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
    #[test]
    fn should_give_tesseract_the_model_name_of_an_alias() {
        let aliases = from_json(serde_json::json!({"language": "de+zh"}));
        assert_eq!(aliases.tesseract_languages(), ["deu", "chi_sim"]);

        let french = from_json(serde_json::json!({"language": "fr"}));
        assert_eq!(french.tesseract_languages(), ["fra"]);
    }

    #[cfg(all(paddle_ocr, feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    #[test]
    fn should_not_add_a_paddle_fallback_stage_for_a_language_paddle_cannot_read() {
        let pipeline = from_json(serde_json::json!({"language": "cat"}))
            .effective_pipeline()
            .expect("the Tesseract stage stays");
        let backends: Vec<&str> = pipeline.stages.iter().map(|stage| stage.backend.as_str()).collect();
        assert_eq!(backends, ["tesseract"]);
    }

    #[test]
    fn should_reject_a_path_as_a_pipeline_stage_tesseract_language() {
        let config: OcrConfig = serde_json::from_value(serde_json::json!({
            "pipeline": {"stages": [
                {"backend": "tesseract", "language": ["../x"]}
            ]}
        }))
        .unwrap();

        let message = config
            .validate()
            .expect_err("stage languages are validated too")
            .to_string();
        assert!(message.contains("'../x'"), "{message}");
    }

    #[test]
    fn should_accept_ocr_config_when_tesseract_psm_is_unset() {
        let config = OcrConfig {
            tesseract_config: Some(crate::types::TesseractConfig {
                psm: None,
                oem: 1,
                ..Default::default()
            }),
            ..Default::default()
        };

        assert!(config.validate().is_ok());
    }

    #[test]
    fn should_reject_ocr_config_when_tesseract_psm_is_above_range() {
        let config = OcrConfig {
            tesseract_config: Some(tesseract_config_with(14, 1)),
            ..Default::default()
        };

        let message = config
            .validate()
            .expect_err("psm 14 is out of the 1-13 range")
            .to_string();
        assert!(
            message.contains("PSM"),
            "error should name the PSM field; got: {message}"
        );
    }

    /// GH#1586: PSM 0 is `PSM_OSD_ONLY`, so Tesseract recognises no characters and the
    /// extraction completed successfully with an empty document. Rejecting it here is the
    /// only place a caller finds out before losing the content. ~keep
    #[test]
    fn should_reject_ocr_config_when_tesseract_psm_is_osd_only() {
        let config = OcrConfig {
            tesseract_config: Some(tesseract_config_with(0, 1)),
            ..Default::default()
        };

        let message = config
            .validate()
            .expect_err("psm 0 recognises no text and must not be accepted")
            .to_string();
        assert!(
            message.contains("PSM 0") || message.contains("PSM value '0'"),
            "error should name PSM 0 specifically; got: {message}"
        );
        assert!(
            message.contains("orientation"),
            "error should explain that PSM 0 is orientation detection only; got: {message}"
        );
    }

    #[test]
    fn should_reject_ocr_config_when_tesseract_oem_is_above_range() {
        let config = OcrConfig {
            tesseract_config: Some(tesseract_config_with(6, 4)),
            ..Default::default()
        };

        let message = config
            .validate()
            .expect_err("oem 4 is out of the 0-3 range")
            .to_string();
        assert!(
            message.contains("OEM"),
            "error should name the OEM field; got: {message}"
        );
    }

    #[test]
    fn should_reject_ocr_config_when_binarization_method_is_unknown() {
        let preprocessing = Some(crate::types::ImagePreprocessingConfig {
            binarization_method: "not-a-method".to_string(),
            ..Default::default()
        });
        let config = OcrConfig {
            preprocessing,
            ..Default::default()
        };

        let message = config
            .validate()
            .expect_err("an unknown binarization method must be rejected")
            .to_string();
        assert!(
            message.contains("binarization"),
            "error should name the binarization method; got: {message}"
        );
    }

    #[test]
    fn should_reject_ocr_config_when_deskew_has_no_binarization() {
        let preprocessing = Some(crate::types::ImagePreprocessingConfig {
            deskew: true,
            binarization_method: "none".to_string(),
            ..Default::default()
        });
        let config = OcrConfig {
            preprocessing,
            ..Default::default()
        };

        let message = config
            .validate()
            .expect_err("grayscale-preserving deskew is unavailable")
            .to_string();

        assert_eq!(
            message,
            "Validation error: deskew must be false when binarization_method is none or off"
        );
    }

    #[test]
    fn test_ocr_config_default() {
        let config = OcrConfig::default();
        assert_eq!(config.backend, "tesseract");
        assert_eq!(config.language, vec!["eng".to_string()]);
        assert!(config.tesseract_config.is_none());
        assert!(config.output_format.is_none());
    }

    #[test]
    fn test_ocr_config_with_tesseract() {
        let config = OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["fra".to_string()],
            ..Default::default()
        };
        assert_eq!(config.backend, "tesseract");
        assert_eq!(config.language, vec!["fra".to_string()]);
    }

    #[test]
    fn test_ocr_config_with_multiple_languages() {
        let config = OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string(), "deu".to_string()],
            ..Default::default()
        };
        assert_eq!(config.backend, "tesseract");
        assert_eq!(config.language, vec!["eng".to_string(), "deu".to_string()]);
    }

    /// GH#1621: `fao` (Faroese) is a real Tesseract-supported ISO 639-3 code, but
    /// `OcrConfig::validate` rejected it because the general validator's allowlist omitted it
    /// while the Tesseract-specific list already carried it. ~keep
    #[test]
    fn should_accept_fao_for_tesseract_backend_regression_gh_1621() {
        let config = OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["fao".to_string()],
            ..Default::default()
        };
        let result = config.validate();
        assert!(
            result.is_ok(),
            "expected 'fao' to be accepted as a valid Tesseract language code, got {:?}",
            result
        );
    }

    #[test]
    fn test_language_deserialization_single_string() {
        let json = r#"{"language": "eng"}"#;
        let config: OcrConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.language, vec!["eng".to_string()]);
    }

    #[test]
    fn test_language_deserialization_array() {
        let json = r#"{"language": ["eng", "deu", "fra"]}"#;
        let config: OcrConfig = serde_json::from_str(json).unwrap();
        assert_eq!(
            config.language,
            vec!["eng".to_string(), "deu".to_string(), "fra".to_string()]
        );
    }

    #[test]
    fn test_language_deserialization_tesseract_format() {
        let json = r#"{"language": "eng+deu"}"#;
        let config: OcrConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.language, vec!["eng".to_string(), "deu".to_string()]);
    }

    #[test]
    fn test_validate_tesseract_backend() {
        let config = OcrConfig {
            backend: "tesseract".to_string(),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_validate_unknown_backend_rejected() {
        let config = OcrConfig {
            backend: "unsupported-ocr".to_string(),
            ..Default::default()
        };
        let result = config.validate();
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Invalid OCR backend"));
    }

    #[test]
    fn test_validate_paddleocr_backend() {
        let config = OcrConfig {
            backend: "paddleocr".to_string(),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_paddle_ocr_settings_deserializes_to_typed_struct() {
        let config: OcrConfig = serde_json::from_value(serde_json::json!({
            "backend": "paddle-ocr",
            "paddle_ocr_settings": {"use_angle_cls": true, "enable_table_detection": true},
        }))
        .unwrap();
        let paddle = config
            .paddle_ocr_settings
            .expect("paddle_ocr_settings must deserialize");
        assert!(paddle.use_angle_cls);
        assert!(paddle.enable_table_detection);
        let defaults = crate::paddle_ocr::PaddleOcrConfig::default();
        assert_eq!(paddle.model_tier, defaults.model_tier);
        assert_eq!(paddle.model_version, defaults.model_version);
        assert_eq!(paddle.det_db_box_thresh, defaults.det_db_box_thresh);
    }

    /// The config and a pipeline stage read from the same engine keys.
    fn engines_from(engine: serde_json::Value) -> (OcrConfig, OcrPipelineStage) {
        (
            serde_json::from_value(engine.clone()).expect("the config must deserialize"),
            serde_json::from_value(engine).expect("the stage must deserialize"),
        )
    }

    #[test]
    fn the_1x_paddle_ocr_config_key_maps_to_paddle_ocr_settings_and_is_never_written() {
        let (config, stage) = engines_from(serde_json::json!({
            "backend": "paddleocr",
            "paddle_ocr_config": {
                "modelTier": "server",
                "detDbBoxThresh": 0.97,
                "use_angle_cls": true,
                "vendor_extension": {"enabled": true},
            },
        }));
        let expected = crate::paddle_ocr::PaddleOcrConfig {
            det_db_box_thresh: 0.97,
            use_angle_cls: true,
            ..crate::paddle_ocr::PaddleOcrConfig::default().with_model_tier("server")
        };

        assert_eq!(config.paddle_ocr_settings.as_ref(), Some(&expected));
        assert_eq!(stage.paddle_ocr_settings.as_ref(), Some(&expected));
        for written in [
            serde_json::to_value(&config).unwrap(),
            serde_json::to_value(&stage).unwrap(),
        ] {
            assert_eq!(written["paddle_ocr_settings"]["model_tier"], "server");
            assert!(written.get("paddle_ocr_config").is_none(), "{written}");
        }
    }

    #[test]
    fn paddle_ocr_settings_win_over_the_1x_key_even_when_that_is_invalid() {
        let (config, stage) = engines_from(serde_json::json!({
            "backend": "paddleocr",
            "paddle_ocr_settings": {"model_tier": "tiny"},
            "paddle_ocr_config": {"model_tier": 42},
        }));

        assert_eq!(config.paddle_ocr_settings.unwrap().model_tier, "tiny");
        assert_eq!(stage.paddle_ocr_settings.unwrap().model_tier, "tiny");
    }

    #[test]
    fn a_null_paddle_key_counts_as_absent() {
        let (config, stage) = engines_from(serde_json::json!({
            "backend": "paddleocr",
            "paddle_ocr_settings": null,
            "paddle_ocr_config": {"model_tier": "server"},
        }));
        assert_eq!(config.paddle_ocr_settings.unwrap().model_tier, "server");
        assert_eq!(stage.paddle_ocr_settings.unwrap().model_tier, "server");

        let (config, stage) = engines_from(serde_json::json!({"backend": "paddleocr", "paddle_ocr_config": null}));
        assert_eq!(config.paddle_ocr_settings, None);
        assert_eq!(stage.paddle_ocr_settings, None);
    }

    #[test]
    fn an_invalid_known_value_under_the_1x_paddle_key_names_the_key() {
        let engine = serde_json::json!({"backend": "paddleocr", "paddle_ocr_config": {"det_db_thresh": "high"}});
        let errors = [
            serde_json::from_value::<OcrConfig>(engine.clone())
                .expect_err("config")
                .to_string(),
            serde_json::from_value::<OcrPipelineStage>(engine)
                .expect_err("stage")
                .to_string(),
        ];
        for error in errors {
            assert!(
                error.contains("paddle_ocr_config") && error.contains("expected f32"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_1x_config_file_sets_paddle_ocr_settings() {
        let config: crate::ExtractionConfig = toml::from_str(
            r#"
[ocr]
backend = "paddleocr"
paddle_ocr_config = { modelTier = "server" }

[[ocr.pipeline.stages]]
backend = "paddleocr"
paddle_ocr_config = { enable_table_detection = true }
"#,
        )
        .expect("a 1.x TOML config must load");
        let ocr = config.ocr.expect("an ocr block");

        assert_eq!(ocr.paddle_ocr_settings.unwrap().model_tier, "server");
        let stage = &ocr.pipeline.unwrap().stages[0];
        assert!(stage.paddle_ocr_settings.as_ref().unwrap().enable_table_detection);
    }

    #[test]
    fn tessdata_bytes_is_serde_skipped_and_clones_share_the_model_buffer() {
        let model = bytes::Bytes::from_static(&[1, 2, 3]);
        let config = OcrConfig {
            tessdata_bytes: Some(std::collections::HashMap::from([("eng".to_string(), model.clone())]).into()),
            ..Default::default()
        };
        assert_eq!(
            config.tessdata_bytes.as_ref().unwrap()["eng"].as_ptr(),
            model.as_ptr(),
            "cloning a Bytes entry must not copy the model"
        );
        let written = serde_json::to_value(&config).expect("serialize OCR config");
        assert!(
            written.get("tessdata_bytes").is_none(),
            "serde must skip tessdata_bytes"
        );
        let parsed: OcrConfig = serde_json::from_value(written).expect("read OCR config");
        assert!(parsed.tessdata_bytes.is_none());
    }

    #[test]
    fn an_unknown_ocr_key_is_still_rejected_on_the_config_and_on_a_stage() {
        let engine = serde_json::json!({"backend": "paddleocr", "paddle_ocr_unknown": {}});
        let config = serde_json::from_value::<OcrConfig>(engine.clone()).expect_err("config");
        let stage = serde_json::from_value::<OcrPipelineStage>(engine).expect_err("stage");
        assert!(config.to_string().contains("paddle_ocr_unknown"), "{config}");
        assert!(stage.to_string().contains("paddle_ocr_unknown"), "{stage}");
    }

    #[test]
    fn test_paddle_ocr_settings_unknown_key_fails_deserialization() {
        let err = serde_json::from_value::<OcrConfig>(serde_json::json!({
            "paddle_ocr_settings": {"useAngleCls": true},
        }))
        .expect_err("an unknown paddle_ocr_settings key must fail deserialization");
        assert!(err.to_string().contains("useAngleCls"), "{err}");
    }

    #[test]
    fn test_pipeline_stage_paddle_ocr_settings_unknown_key_fails_deserialization() {
        let err = serde_json::from_value::<OcrPipelineStage>(serde_json::json!({
            "backend": "paddleocr",
            "paddle_ocr_settings": {"bogus": 1},
        }))
        .expect_err("an unknown pipeline-stage paddle_ocr_settings key must fail deserialization");
        assert!(err.to_string().contains("bogus"), "{err}");
    }

    #[test]
    fn auto_rotate_is_tri_state_and_omitted_means_unset() {
        let omitted: OcrConfig = serde_json::from_value(serde_json::json!({"backend": "tesseract"})).unwrap();
        assert_eq!(omitted.auto_rotate, None);
        assert_eq!(OcrConfig::default().auto_rotate, None);
        for (json, expected) in [(true, Some(true)), (false, Some(false))] {
            let parsed: OcrConfig = serde_json::from_value(serde_json::json!({"auto_rotate": json})).unwrap();
            assert_eq!(parsed.auto_rotate, expected);
        }
        let unset = serde_json::to_value(OcrConfig::default()).unwrap();
        assert!(
            unset.get("auto_rotate").is_none(),
            "an unset policy must not serialize as false"
        );
    }

    #[test]
    fn auto_rotate_round_trips_through_json_and_toml() {
        for value in [None, Some(true), Some(false)] {
            let config = OcrConfig {
                auto_rotate: value,
                ..Default::default()
            };
            let json: OcrConfig = serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
            assert_eq!(json.auto_rotate, value);
            let toml: OcrConfig = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
            assert_eq!(toml.auto_rotate, value);
        }
        let parsed: OcrConfig = toml::from_str("auto_rotate = false\n").unwrap();
        assert_eq!(parsed.auto_rotate, Some(false));
        let parsed: OcrConfig = toml::from_str("backend = \"tesseract\"\n").unwrap();
        assert_eq!(parsed.auto_rotate, None);
    }

    #[test]
    fn test_paddle_ocr_settings_deserializes_from_toml() {
        let config: OcrConfig = toml::from_str(
            r#"
backend = "paddle-ocr"

[paddle_ocr_settings]
model_version = "pp-ocrv5"
model_tier = "server"
"#,
        )
        .unwrap();
        let paddle = config
            .paddle_ocr_settings
            .expect("paddle_ocr_settings must deserialize");
        assert_eq!(paddle.model_version, "pp-ocrv5");
        assert_eq!(paddle.model_tier, "server");
        assert!(!paddle.enable_table_detection);
    }

    #[test]
    fn test_validate_invalid_backend_typo() {
        let config = OcrConfig {
            backend: "tesseract_typo".to_string(),
            ..Default::default()
        };
        let result = config.validate();
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("Invalid OCR backend"));
    }

    #[test]
    fn test_validate_invalid_backend_completely_wrong() {
        let config = OcrConfig {
            backend: "ocr_lib".to_string(),
            ..Default::default()
        };
        let result = config.validate();
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("Invalid OCR backend") || err_msg.contains("Valid options are"));
    }

    #[test]
    fn test_validate_default_backend() {
        let config = OcrConfig::default();
        assert!(config.validate().is_ok());
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn test_effective_languages_defaults_and_filters() {
        if !without_tessdata_prefix("test_effective_languages_defaults_and_filters") {
            return;
        }
        let empty = OcrConfig {
            language: vec![],
            ..Default::default()
        };
        assert_eq!(empty.effective_languages(), vec!["eng".to_string()]);

        let blank = OcrConfig {
            language: vec![String::new(), "   ".to_string()],
            ..Default::default()
        };
        assert_eq!(blank.effective_languages(), vec!["eng".to_string()]);

        let mixed = OcrConfig {
            language: vec!["eng".to_string(), " ".to_string(), " deu".to_string()],
            ..Default::default()
        };
        assert_eq!(mixed.effective_languages(), vec!["eng".to_string(), "deu".to_string()]);

        let joined = OcrConfig {
            language: vec!["eng+kor".to_string(), "deu".to_string()],
            ..Default::default()
        };
        assert!(joined.validate().is_ok());
        assert_eq!(joined.effective_languages(), ["eng", "kor", "deu"]);

        for invalid in ["eng+invalid", "eng+"] {
            let config = OcrConfig {
                language: vec![invalid.to_string()],
                ..Default::default()
            };
            assert!(config.validate().is_err(), "{invalid}");
        }
    }

    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_effective_pipeline_explicit_pipeline_returned_unchanged() {
        let explicit_pipeline = OcrPipelineConfig {
            stages: vec![OcrPipelineStage {
                backend: "paddleocr".to_string(),
                priority: 200,
                language: Some(vec!["fra".to_string()]),
                tesseract_config: None,
                preprocessing: None,
                paddle_ocr_settings: None,
                vlm_config: None,
                backend_options: None,
            }],
            quality_thresholds: OcrQualityThresholds::default(),
        };
        let config = OcrConfig {
            pipeline: Some(explicit_pipeline.clone()),
            ..Default::default()
        };
        let result = config.effective_pipeline().unwrap();
        assert_eq!(result.stages.len(), 1);
        assert_eq!(result.stages[0].backend, "paddleocr");
        assert_eq!(result.stages[0].priority, 200);
        assert_eq!(result.stages[0].language, Some(vec!["fra".to_string()]));
        assert_eq!(
            config.pipeline_selection(),
            OcrPipelineSelection::HighestScore,
            "an explicit pipeline must keep score-based selection"
        );
    }

    #[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
    #[test]
    fn should_leave_the_stage_language_unset_for_an_english_alias() {
        let config = OcrConfig {
            language: vec!["en".to_string()],
            vlm_config: Some(crate::core::config::LlmConfig::default()),
            vlm_fallback: VlmFallbackPolicy::OnLowQuality { quality_threshold: 0.5 },
            ..OcrConfig::default()
        };
        let pipeline = config.effective_pipeline().expect("must synthesise a pipeline");
        assert_eq!(pipeline.stages[0].language, None);
    }

    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_effective_pipeline_explicit_paddleocr_no_autofallback() {
        let config = OcrConfig {
            backend: "paddleocr".to_string(),
            ..Default::default()
        };
        assert!(config.effective_pipeline().is_none());
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn test_effective_pipeline_unknown_backend_rejected_by_validation() {
        let config = OcrConfig {
            backend: "unsupported-ocr".to_string(),
            ..Default::default()
        };
        let result = config.validate();
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Invalid OCR backend"));
    }

    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_effective_pipeline_default_tesseract_backend() {
        let config = OcrConfig::default();
        let result = config.effective_pipeline();
        #[cfg(paddle_ocr)]
        {
            let pipeline = result.unwrap();
            assert_eq!(pipeline.stages.len(), 2);
            assert_eq!(pipeline.stages[0].backend, "tesseract");
            assert_eq!(pipeline.stages[0].priority, 100);
            assert_eq!(pipeline.stages[1].backend, "paddle-ocr");
            assert_eq!(pipeline.stages[1].priority, 50);
        }
        #[cfg(not(paddle_ocr))]
        {
            assert!(result.is_none());
        }
    }

    #[cfg(all(feature = "ocr", paddle_ocr, feature = "pdf"))]
    #[test]
    fn should_keep_synthesized_paddle_fallback_on_its_safe_table_default() {
        let pipeline = OcrConfig::default()
            .effective_pipeline()
            .expect("paddle-ocr feature must produce a pipeline");
        assert!(pipeline.stages[1].paddle_ocr_settings.is_none());
    }

    #[cfg(all(feature = "ocr", paddle_ocr, feature = "pdf"))]
    #[test]
    fn should_not_copy_tesseract_table_intent_into_synthesized_paddle_fallback() {
        let config = OcrConfig {
            tesseract_config: Some(crate::types::TesseractConfig {
                enable_table_detection: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        let pipeline = config
            .effective_pipeline()
            .expect("paddle-ocr feature must produce a pipeline");
        assert_eq!(pipeline.stages[1].paddle_ocr_settings, None);
    }

    #[cfg(all(feature = "ocr", paddle_ocr, feature = "pdf"))]
    #[test]
    fn should_preserve_typed_paddle_model_settings_without_enabling_tables() {
        let paddle_ocr_settings = crate::paddle_ocr::PaddleOcrConfig::default().with_model_tier("server");
        let config = OcrConfig {
            paddle_ocr_settings: Some(paddle_ocr_settings.clone()),
            ..Default::default()
        };
        let pipeline = config
            .effective_pipeline()
            .expect("paddle-ocr feature must produce a pipeline");
        assert_eq!(pipeline.stages[1].paddle_ocr_settings, Some(paddle_ocr_settings));
        assert!(
            !pipeline.stages[1]
                .paddle_ocr_settings
                .as_ref()
                .expect("typed settings must remain present")
                .enable_table_detection
        );
    }

    #[cfg(all(feature = "ocr", paddle_ocr, feature = "pdf"))]
    #[test]
    fn should_preserve_explicit_typed_paddle_table_setting_in_synthesized_fallback() {
        let paddle_ocr_settings = crate::paddle_ocr::PaddleOcrConfig::default().with_table_detection(true);
        let config = OcrConfig {
            paddle_ocr_settings: Some(paddle_ocr_settings.clone()),
            ..Default::default()
        };
        let pipeline = config
            .effective_pipeline()
            .expect("paddle-ocr feature must produce a pipeline");
        assert_eq!(pipeline.stages[1].paddle_ocr_settings, Some(paddle_ocr_settings));
    }

    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_effective_thresholds_custom_vs_default() {
        let custom = OcrQualityThresholds {
            min_total_non_whitespace: 128,
            min_meaningful_words: 10,
            ..Default::default()
        };
        let config_custom = OcrConfig {
            quality_thresholds: Some(custom.clone()),
            ..Default::default()
        };
        let eff = config_custom.effective_thresholds();
        assert_eq!(eff.min_total_non_whitespace, 128);
        assert_eq!(eff.min_meaningful_words, 10);

        let config_default = OcrConfig::default();
        let eff_default = config_default.effective_thresholds();
        assert_eq!(eff_default.min_total_non_whitespace, 64);
        assert_eq!(eff_default.min_meaningful_words, 3);
    }

    #[test]
    fn vlm_escalation_max_pages_is_unset_by_default() {
        assert_eq!(OcrConfig::default().vlm_escalation_max_pages, None);
    }

    #[test]
    fn vlm_escalation_max_pages_round_trips_and_keeps_zero() {
        let config: OcrConfig = serde_json::from_str(r#"{"vlm_escalation_max_pages": 0}"#).unwrap();
        assert_eq!(config.vlm_escalation_max_pages, Some(0));
        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(json["vlm_escalation_max_pages"], 0);
        let unset = serde_json::to_value(OcrConfig::default()).unwrap();
        assert!(unset.get("vlm_escalation_max_pages").is_none());
    }

    #[test]
    fn test_vlm_fallback_policy_default_is_disabled() {
        let config = OcrConfig::default();
        assert_eq!(config.vlm_fallback, VlmFallbackPolicy::Disabled);
    }

    #[test]
    fn auto_strategy_reports_the_default_scan_threshold() {
        assert_eq!(OcrMode::Auto.effective_min_confidence(), DEFAULT_SCANNED_MIN_CONFIDENCE);
    }

    #[test]
    fn scanned_pages_strategy_clamps_its_threshold_into_the_unit_interval() {
        assert_eq!(
            OcrMode::ScannedPages { min_confidence: -0.5 }.effective_min_confidence(),
            0.0
        );
        assert_eq!(
            OcrMode::ScannedPages { min_confidence: 1.5 }.effective_min_confidence(),
            1.0
        );
        assert_eq!(
            OcrMode::ScannedPages { min_confidence: 0.42 }.effective_min_confidence(),
            0.42
        );
    }

    #[test]
    fn scanned_pages_strategy_uses_the_default_for_non_finite_direct_values() {
        for min_confidence in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                OcrMode::ScannedPages { min_confidence }.effective_min_confidence(),
                DEFAULT_SCANNED_MIN_CONFIDENCE
            );
        }
    }

    #[test]
    fn should_reject_invalid_typed_scanned_pages_confidence_at_the_public_boundary() {
        for min_confidence in [-0.1, 1.1, f64::NAN, f64::INFINITY] {
            let config = crate::ExtractionConfig {
                ocr_mode: OcrMode::ScannedPages { min_confidence },
                ..Default::default()
            };
            let error = config.validate().unwrap_err();
            assert!(
                error.to_string().contains("ocr_mode.min_confidence"),
                "unexpected error for {min_confidence}: {error}"
            );
        }
    }

    #[test]
    fn should_reject_invalid_json_scanned_pages_confidence_at_the_public_boundary() {
        let json = r#"{"ocr_mode":{"mode":"scanned_pages","min_confidence":1.1}}"#;
        let config: crate::ExtractionConfig = serde_json::from_str(json).unwrap();
        let error = config.validate().unwrap_err();
        assert!(error.to_string().contains("ocr_mode.min_confidence"));
    }

    #[test]
    fn test_vlm_fallback_disabled_validate_ok_without_vlm_config() {
        let config = OcrConfig {
            vlm_fallback: VlmFallbackPolicy::Disabled,
            vlm_config: None,
            ..Default::default()
        };
        assert!(config.validate().is_ok());
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn explicit_vlm_pipeline_stage_inherits_parent_vlm_config_for_validation() {
        let stage = OcrPipelineStage {
            backend: "vlm".to_string(),
            priority: 100,
            language: None,
            tesseract_config: None,
            preprocessing: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        };
        let pipeline = OcrPipelineConfig {
            stages: vec![OcrPipelineStage {
                backend: stage.backend.clone(),
                ..stage.clone()
            }],
            quality_thresholds: OcrQualityThresholds::default(),
        };
        let inherited = OcrConfig {
            pipeline: Some(pipeline.clone()),
            vlm_config: Some(super::super::llm::LlmConfig {
                model: "openai/gpt-4o".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(
            inherited.validate().is_ok(),
            "a vlm pipeline stage without its own override reads the parent ocr.vlm_config"
        );
        let missing = OcrConfig {
            pipeline: Some(pipeline),
            ..Default::default()
        };
        let error = missing.validate().expect_err("no vlm_config anywhere must still fail");
        assert!(error.to_string().contains("vlm_config"), "{error}");
    }

    #[test]
    fn test_vlm_fallback_on_low_quality_missing_vlm_config_validate_err() {
        let config = OcrConfig {
            vlm_fallback: VlmFallbackPolicy::OnLowQuality { quality_threshold: 0.6 },
            vlm_config: None,
            ..Default::default()
        };
        let result = config.validate();
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("vlm_config"),
            "error must mention vlm_config; got: {err_msg}"
        );
    }

    #[test]
    fn test_vlm_fallback_always_missing_vlm_config_validate_err() {
        let config = OcrConfig {
            vlm_fallback: VlmFallbackPolicy::Always,
            vlm_config: None,
            ..Default::default()
        };
        let result = config.validate();
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("vlm_config"),
            "error must mention vlm_config; got: {err_msg}"
        );
    }

    #[cfg(all(feature = "ocr", feature = "pdf"))]
    fn explicit_low_quality_vlm_config(vlm_cfg: super::super::llm::LlmConfig) -> OcrConfig {
        OcrConfig {
            pipeline: Some(OcrPipelineConfig {
                stages: vec![
                    OcrPipelineStage {
                        backend: "tesseract".to_string(),
                        priority: 100,
                        language: None,
                        tesseract_config: None,
                        preprocessing: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    },
                    OcrPipelineStage {
                        backend: "vlm".to_string(),
                        priority: 50,
                        language: None,
                        tesseract_config: None,
                        preprocessing: None,
                        paddle_ocr_settings: None,
                        vlm_config: Some(vlm_cfg),
                        backend_options: None,
                    },
                ],
                quality_thresholds: OcrQualityThresholds {
                    pipeline_min_quality: 0.6,
                    ..Default::default()
                },
            }),
            ..Default::default()
        }
    }

    #[cfg(all(feature = "ocr", feature = "pdf"))]
    fn assert_vlm_pipeline_stages_match(synthesised: &OcrPipelineConfig, hand_written: &OcrPipelineConfig) {
        assert_eq!(
            synthesised.stages.len(),
            hand_written.stages.len(),
            "stage count mismatch"
        );

        assert_eq!(synthesised.stages[0].backend, hand_written.stages[0].backend);
        assert_eq!(synthesised.stages[0].priority, hand_written.stages[0].priority);

        assert_eq!(synthesised.stages[1].backend, hand_written.stages[1].backend);
        assert_eq!(synthesised.stages[1].priority, hand_written.stages[1].priority);
        let s_vlm = synthesised.stages[1]
            .vlm_config
            .as_ref()
            .expect("synthesised stage 1 must have vlm_config");
        let h_vlm = hand_written.stages[1]
            .vlm_config
            .as_ref()
            .expect("hand-written stage 1 must have vlm_config");
        assert_eq!(s_vlm.model, h_vlm.model);
    }

    /// `OnLowQuality` synthesises a two-stage pipeline equivalent to what a caller
    /// would write by hand with an explicit `OcrPipelineConfig`.
    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_vlm_fallback_on_low_quality_synthesises_two_stage_pipeline() {
        use super::super::llm::LlmConfig;

        let vlm_cfg = LlmConfig {
            model: "openai/gpt-4o-mini".to_string(),
            base_url: Some("http://localhost:9999".to_string()),
            ..Default::default()
        };

        let config = OcrConfig {
            backend: "tesseract".to_string(),
            vlm_fallback: VlmFallbackPolicy::OnLowQuality { quality_threshold: 0.6 },
            vlm_config: Some(vlm_cfg.clone()),
            ..Default::default()
        };

        let explicit = explicit_low_quality_vlm_config(vlm_cfg);

        let synthesised = config.effective_pipeline().expect("must synthesise a pipeline");
        let hand_written = explicit
            .effective_pipeline()
            .expect("explicit pipeline must be returned");

        assert_vlm_pipeline_stages_match(&synthesised, &hand_written);

        assert!(
            (synthesised.quality_thresholds.pipeline_min_quality - 0.6).abs() < f64::EPSILON,
            "threshold must be 0.6, got {}",
            synthesised.quality_thresholds.pipeline_min_quality
        );
        assert!((hand_written.quality_thresholds.pipeline_min_quality - 0.6).abs() < f64::EPSILON,);
        assert_eq!(
            config.pipeline_selection(),
            OcrPipelineSelection::PreferLastNonEmpty,
            "OnLowQuality synthesis must prefer the last non-empty stage as its best-effort fallback"
        );
    }

    /// `Always` synthesises a single-stage VLM-only pipeline.
    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_vlm_fallback_always_synthesises_single_stage_vlm_pipeline() {
        use super::super::llm::LlmConfig;

        let vlm_cfg = LlmConfig {
            model: "anthropic/claude-sonnet-4-20250514".to_string(),
            ..Default::default()
        };
        let config = OcrConfig {
            vlm_fallback: VlmFallbackPolicy::Always,
            vlm_config: Some(vlm_cfg),
            ..Default::default()
        };

        let pipeline = config.effective_pipeline().expect("Always must produce a pipeline");
        assert_eq!(pipeline.stages.len(), 1, "Always must produce exactly one stage");
        assert_eq!(pipeline.stages[0].backend, "vlm");
        assert_eq!(pipeline.stages[0].priority, 100);
        assert!(pipeline.stages[0].vlm_config.is_some());
        assert_eq!(
            config.pipeline_selection(),
            OcrPipelineSelection::PreferLastNonEmpty,
            "Always synthesis must prefer the last non-empty stage as its best-effort fallback"
        );
    }

    /// `Disabled` with no explicit pipeline produces no synthesised pipeline
    /// (consistent with pre-policy single-backend mode).
    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_vlm_fallback_disabled_no_synthesis() {
        let config = OcrConfig {
            backend: "paddleocr".to_string(),
            vlm_fallback: VlmFallbackPolicy::Disabled,
            vlm_config: None,
            ..Default::default()
        };
        assert!(config.effective_pipeline().is_none());
    }

    /// Explicit pipeline always wins over vlm_fallback (regression guard).
    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_explicit_pipeline_wins_over_vlm_fallback() {
        use super::super::llm::LlmConfig;

        let explicit = OcrPipelineConfig {
            stages: vec![OcrPipelineStage {
                backend: "paddleocr".to_string(),
                priority: 99,
                language: None,
                tesseract_config: None,
                preprocessing: None,
                paddle_ocr_settings: None,
                vlm_config: None,
                backend_options: None,
            }],
            quality_thresholds: OcrQualityThresholds::default(),
        };
        let config = OcrConfig {
            pipeline: Some(explicit),
            vlm_fallback: VlmFallbackPolicy::Always,
            vlm_config: Some(LlmConfig {
                model: "openai/gpt-4o".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };

        let pipeline = config.effective_pipeline().expect("explicit pipeline must be returned");
        assert_eq!(pipeline.stages.len(), 1, "explicit pipeline must win");
        assert_eq!(pipeline.stages[0].backend, "paddleocr", "explicit pipeline must win");
    }

    #[test]
    fn test_vlm_fallback_policy_serde_roundtrip_disabled() {
        let policy = VlmFallbackPolicy::Disabled;
        let json = serde_json::to_string(&policy).unwrap();
        let deserialized: VlmFallbackPolicy = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized, VlmFallbackPolicy::Disabled);
    }

    #[test]
    fn test_vlm_fallback_policy_serde_roundtrip_on_low_quality() {
        let policy = VlmFallbackPolicy::OnLowQuality {
            quality_threshold: 0.42,
        };
        let json = serde_json::to_string(&policy).unwrap();
        let deserialized: VlmFallbackPolicy = serde_json::from_str(&json).unwrap();
        match deserialized {
            VlmFallbackPolicy::OnLowQuality { quality_threshold } => {
                assert!((quality_threshold - 0.42).abs() < f64::EPSILON);
            }
            other => panic!("expected OnLowQuality, got {other:?}"),
        }
    }

    #[test]
    fn test_vlm_fallback_policy_serde_roundtrip_always() {
        let policy = VlmFallbackPolicy::Always;
        let json = serde_json::to_string(&policy).unwrap();
        let deserialized: VlmFallbackPolicy = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized, VlmFallbackPolicy::Always);
    }

    #[test]
    fn test_ocr_config_vlm_fallback_omitted_when_disabled_default() {
        let config = OcrConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: OcrConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.vlm_fallback, VlmFallbackPolicy::Disabled);
    }

    #[test]
    fn test_pipeline_config_serde_roundtrip() {
        let pipeline = OcrPipelineConfig {
            stages: vec![
                OcrPipelineStage {
                    backend: "tesseract".to_string(),
                    priority: 100,
                    language: Some(vec!["eng".to_string()]),
                    tesseract_config: None,
                    preprocessing: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: None,
                },
                OcrPipelineStage {
                    backend: "paddleocr".to_string(),
                    priority: 50,
                    language: None,
                    tesseract_config: None,
                    preprocessing: None,
                    paddle_ocr_settings: Some(crate::paddle_ocr::PaddleOcrConfig::new("en").with_model_tier("server")),
                    vlm_config: None,
                    backend_options: None,
                },
            ],
            quality_thresholds: OcrQualityThresholds::default(),
        };
        let json = serde_json::to_string(&pipeline).unwrap();
        let deserialized: OcrPipelineConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.stages.len(), 2);
        assert_eq!(deserialized.stages[0].backend, "tesseract");
        assert_eq!(deserialized.stages[0].priority, 100);
        assert_eq!(deserialized.stages[1].backend, "paddle-ocr");
        assert_eq!(deserialized.stages[1].priority, 50);
        assert_eq!(
            deserialized.stages[1].paddle_ocr_settings, pipeline.stages[1].paddle_ocr_settings,
            "typed paddle_ocr_settings must survive a JSON round trip"
        );
    }

    /// `pipeline_selection` derives the best-effort policy from the `OcrConfig` rather
    /// than a serialized pipeline field (#1341): score-based by default and for explicit
    /// pipelines, last-non-empty only for a genuinely-synthesised vlm_fallback pipeline.
    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_pipeline_selection_derivation() {
        use super::super::llm::LlmConfig;

        // Default (classical / no fallback): score-based.
        assert_eq!(
            OcrConfig::default().pipeline_selection(),
            OcrPipelineSelection::HighestScore
        );

        // vlm_fallback requested but no vlm_config: falls through to classical, score-based.
        let missing_vlm = OcrConfig {
            vlm_fallback: VlmFallbackPolicy::Always,
            vlm_config: None,
            ..Default::default()
        };
        assert_eq!(missing_vlm.pipeline_selection(), OcrPipelineSelection::HighestScore);

        // vlm_fallback with vlm_config present: synthesised fallback prefers last non-empty.
        let with_vlm = OcrConfig {
            vlm_fallback: VlmFallbackPolicy::Always,
            vlm_config: Some(LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(with_vlm.pipeline_selection(), OcrPipelineSelection::PreferLastNonEmpty);
    }

    #[test]
    fn test_pipeline_stage_deserialization_missing_optional_fields() {
        let json = r#"{"backend": "tesseract"}"#;
        let stage: OcrPipelineStage = serde_json::from_str(json).unwrap();
        assert_eq!(stage.backend, "tesseract");
        assert_eq!(stage.priority, 100);
        assert!(stage.language.is_none());
        assert!(stage.tesseract_config.is_none());
        assert!(stage.paddle_ocr_settings.is_none());
    }

    #[test]
    fn test_pipeline_stage_language_deserialization_single() {
        let json = r#"{"backend": "tesseract", "language": "eng"}"#;
        let stage: OcrPipelineStage = serde_json::from_str(json).unwrap();
        assert_eq!(stage.language, Some(vec!["eng".to_string()]));
    }

    #[test]
    fn test_pipeline_stage_language_deserialization_array() {
        let json = r#"{"backend": "tesseract", "language": ["eng", "deu"]}"#;
        let stage: OcrPipelineStage = serde_json::from_str(json).unwrap();
        assert_eq!(stage.language, Some(vec!["eng".to_string(), "deu".to_string()]));
    }

    #[test]
    fn test_pipeline_stage_default_priority_is_100() {
        let json = r#"{"backend": "paddleocr"}"#;
        let stage: OcrPipelineStage = serde_json::from_str(json).unwrap();
        assert_eq!(stage.priority, 100);
    }

    #[test]
    fn test_ocr_config_deserialization_missing_optional_fields() {
        let json = r#"{}"#;
        let config: OcrConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.backend, "tesseract");
        assert_eq!(config.language, vec!["eng".to_string()]);
        assert!(config.pipeline.is_none());
        assert!(config.quality_thresholds.is_none());
        assert!(config.element_config.is_none());
    }

    #[test]
    fn test_quality_thresholds_deserialization_partial() {
        let json = r#"{"min_total_non_whitespace": 256}"#;
        let thresholds: OcrQualityThresholds = serde_json::from_str(json).unwrap();
        assert_eq!(thresholds.min_total_non_whitespace, 256);
        assert_eq!(thresholds.min_meaningful_words, 3);
        assert_eq!(thresholds.min_garbage_chars, 5);
        assert!((thresholds.pipeline_min_quality - 0.5).abs() < f64::EPSILON);
        assert!(!thresholds.discard_suspected_ocr_noise);
    }

    #[test]
    fn destructive_ocr_noise_filter_defaults_disabled() {
        assert!(!OcrQualityThresholds::default().discard_suspected_ocr_noise);
    }

    #[test]
    fn symbol_noise_line_pruning_defaults_on_and_can_be_switched_off() {
        assert!(OcrQualityThresholds::default().prune_symbol_noise_lines);
        let thresholds: OcrQualityThresholds = serde_json::from_str(r#"{"prune_symbol_noise_lines":false}"#).unwrap();
        assert!(!thresholds.prune_symbol_noise_lines);
        let partial: OcrQualityThresholds = serde_json::from_str(r#"{"min_total_non_whitespace": 256}"#).unwrap();
        assert!(partial.prune_symbol_noise_lines);
    }

    #[test]
    fn should_roundtrip_destructive_ocr_noise_filter_opt_in() {
        let thresholds: OcrQualityThresholds = serde_json::from_str(r#"{"discard_suspected_ocr_noise":true}"#).unwrap();
        assert!(thresholds.discard_suspected_ocr_noise);

        let serialized = serde_json::to_string(&thresholds).unwrap();
        let roundtripped: OcrQualityThresholds = serde_json::from_str(&serialized).unwrap();
        assert!(roundtripped.discard_suspected_ocr_noise);
    }

    fn config_with_quality_thresholds(thresholds: OcrQualityThresholds) -> crate::ExtractionConfig {
        crate::ExtractionConfig {
            ocr: Some(OcrConfig {
                quality_thresholds: Some(thresholds),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn assert_invalid_quality_ratio(field: &str, mutate: fn(&mut OcrQualityThresholds)) {
        let mut thresholds = OcrQualityThresholds::default();
        mutate(&mut thresholds);
        let error = config_with_quality_thresholds(thresholds).validate().unwrap_err();
        assert!(
            error.to_string().contains(field),
            "unexpected error for {field}: {error}"
        );
    }

    #[test]
    fn should_reject_invalid_typed_ocr_quality_ratios() {
        assert_invalid_quality_ratio("min_alnum_ratio", |value| value.min_alnum_ratio = -0.1);
        assert_invalid_quality_ratio("max_fragmented_word_ratio", |value| {
            value.max_fragmented_word_ratio = 1.1;
        });
        assert_invalid_quality_ratio("critical_fragmented_word_ratio", |value| {
            value.critical_fragmented_word_ratio = f64::NAN;
        });
        assert_invalid_quality_ratio("max_ocr_output_fragmented_word_ratio", |value| {
            value.max_ocr_output_fragmented_word_ratio = f64::INFINITY;
        });
        assert_invalid_quality_ratio("min_consecutive_repeat_ratio", |value| {
            value.min_consecutive_repeat_ratio = -0.1;
        });
        assert_invalid_quality_ratio("alnum_ws_ratio_threshold", |value| {
            value.alnum_ws_ratio_threshold = 1.1;
        });
        assert_invalid_quality_ratio("min_undecodable_ratio", |value| {
            value.min_undecodable_ratio = -0.1;
        });
        assert_invalid_quality_ratio("min_provenance_fallback_ratio", |value| {
            value.min_provenance_fallback_ratio = 1.1;
        });
    }

    #[test]
    fn should_reject_invalid_typed_ocr_quality_scalars() {
        let mut thresholds = OcrQualityThresholds {
            min_non_whitespace_per_page: -0.1,
            ..Default::default()
        };
        assert!(config_with_quality_thresholds(thresholds.clone()).validate().is_err());

        thresholds.min_non_whitespace_per_page = 1.0;
        thresholds.min_avg_word_length = f64::INFINITY;
        assert!(config_with_quality_thresholds(thresholds.clone()).validate().is_err());

        thresholds.min_avg_word_length = 1.0;
        thresholds.min_ocr_mean_confidence = 100.1;
        assert!(config_with_quality_thresholds(thresholds.clone()).validate().is_err());

        thresholds.min_ocr_mean_confidence = 50.0;
        thresholds.pipeline_min_quality = f64::NAN;
        assert!(config_with_quality_thresholds(thresholds).validate().is_err());
    }

    #[test]
    fn should_validate_json_ocr_quality_thresholds_at_the_public_config_boundary() {
        let invalid_json = r#"{"ocr":{"quality_thresholds":{"pipeline_min_quality":1.1}}}"#;
        let invalid: crate::ExtractionConfig = serde_json::from_str(invalid_json).unwrap();
        let error = invalid.validate().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("ocr.quality_thresholds.pipeline_min_quality")
        );

        let sentinel_json = r#"{"ocr":{"quality_thresholds":{"max_ocr_output_dict_invalid_word_ratio":1.01}}}"#;
        let sentinel: crate::ExtractionConfig = serde_json::from_str(sentinel_json).unwrap();
        sentinel.validate().unwrap();

        let negative_count = r#"{"ocr":{"quality_thresholds":{"min_meaningful_words":-1}}}"#;
        assert!(serde_json::from_str::<crate::ExtractionConfig>(negative_count).is_err());
    }

    #[test]
    fn should_reject_invalid_explicit_pipeline_quality_thresholds() {
        let json = r#"{
            "ocr": {
                "pipeline": {
                    "stages": [],
                    "quality_thresholds": {"max_ocr_output_dict_invalid_word_ratio": 1.001}
                }
            }
        }"#;
        let config: crate::ExtractionConfig = serde_json::from_str(json).unwrap();
        let error = config.validate().unwrap_err();
        assert!(error.to_string().contains("max_ocr_output_dict_invalid_word_ratio"));
    }

    #[test]
    fn test_provenance_ocr_routing_defaults_enabled_with_half_ratio() {
        let thresholds = OcrQualityThresholds::default();
        assert!(thresholds.enable_provenance_ocr_routing);
        assert!((thresholds.min_provenance_fallback_ratio - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn test_provenance_ocr_routing_deserializes_overrides() {
        let json = r#"{"enable_provenance_ocr_routing": false, "min_provenance_fallback_ratio": 0.75}"#;
        let thresholds: OcrQualityThresholds = serde_json::from_str(json).unwrap();
        assert!(!thresholds.enable_provenance_ocr_routing);
        assert!((thresholds.min_provenance_fallback_ratio - 0.75).abs() < f64::EPSILON);
    }

    #[test]
    fn test_plausibility_ocr_routing_defaults_enabled_with_tenth_ratio() {
        let thresholds = OcrQualityThresholds::default();
        assert!(thresholds.enable_plausibility_ocr_routing);
        assert!((thresholds.min_reliable_language_chunk_ratio - 0.10).abs() < f64::EPSILON);
    }

    #[test]
    fn test_plausibility_ocr_routing_deserializes_overrides() {
        let json = r#"{"enable_plausibility_ocr_routing": false, "min_reliable_language_chunk_ratio": 0.25}"#;
        let thresholds: OcrQualityThresholds = serde_json::from_str(json).unwrap();
        assert!(!thresholds.enable_plausibility_ocr_routing);
        assert!((thresholds.min_reliable_language_chunk_ratio - 0.25).abs() < f64::EPSILON);
    }

    #[test]
    fn should_reject_out_of_range_min_reliable_language_chunk_ratio() {
        let json = r#"{"ocr": {"quality_thresholds": {"min_reliable_language_chunk_ratio": 1.5}}}"#;
        let config: crate::ExtractionConfig = serde_json::from_str(json).unwrap();
        let error = config.validate().unwrap_err();
        assert!(error.to_string().contains("min_reliable_language_chunk_ratio"));
    }

    #[test]
    fn test_validate_catches_invalid_pipeline_stage_backend() {
        let config = OcrConfig {
            pipeline: Some(OcrPipelineConfig {
                stages: vec![
                    OcrPipelineStage {
                        backend: "tesseract".to_string(),
                        priority: 100,
                        language: None,
                        tesseract_config: None,
                        preprocessing: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    },
                    OcrPipelineStage {
                        backend: "invalid_backend".to_string(),
                        priority: 50,
                        language: None,
                        tesseract_config: None,
                        preprocessing: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    },
                ],
                quality_thresholds: OcrQualityThresholds::default(),
            }),
            ..Default::default()
        };
        let result = config.validate();
        assert!(result.is_err(), "Should catch invalid backend in pipeline stages");
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("Invalid OCR backend") || err_msg.contains("invalid_backend"));
    }

    #[test]
    fn validate_rejects_a_document_budget_on_an_explicit_tesseract_stage() {
        for value in [serde_json::json!(0), serde_json::json!(2), serde_json::json!("2")] {
            let config: OcrConfig = serde_json::from_value(serde_json::json!({
                "pipeline": { "stages": [{
                    "backend": "TESSERACT",
                    "backend_options": { "source_region_max_calls": value }
                }] }
            }))
            .unwrap();
            let error = config.validate().expect_err("stage cannot set the document budget");
            assert!(
                error
                    .to_string()
                    .contains("ocr.backend_options.source_region_max_calls"),
                "{error}"
            );
        }

        for options in [
            serde_json::json!({}),
            serde_json::json!({ "source_region_max_calls": null }),
        ] {
            let config: OcrConfig = serde_json::from_value(serde_json::json!({
                "pipeline": { "stages": [{ "backend": "tesseract", "backend_options": options }] }
            }))
            .unwrap();
            config.validate().expect("an unset stage budget is accepted");
        }

        let custom: OcrPipelineStage = serde_json::from_value(serde_json::json!({
            "backend": "custom", "backend_options": { "source_region_max_calls": 2 }
        }))
        .unwrap();
        validate_stage_backend_options(&custom, OcrCallContext::default())
            .expect("custom backend options remain untouched");

        let document: OcrConfig = serde_json::from_value(serde_json::json!({
            "backend": "tesseract", "backend_options": { "source_region_max_calls": 2 }
        }))
        .unwrap();
        document.validate().expect("document-level budget remains accepted");
    }

    #[test]
    fn validate_accepts_document_level_backend_options_next_to_a_pipeline() {
        let pipeline: OcrPipelineConfig =
            serde_json::from_value(serde_json::json!({"stages": [{"backend": "tesseract"}]})).unwrap();
        let with_options = |options: serde_json::Value| OcrConfig {
            pipeline: Some(pipeline.clone()),
            backend_options: Some(options),
            ..Default::default()
        };

        with_options(serde_json::json!({"source_dpi": 600, "source_region_max_calls": 2}))
            .validate()
            .unwrap();
        for options in [
            serde_json::json!({"source_dpi": 600, "use_cache": false}),
            serde_json::json!({"source_region_recovery": true}),
            serde_json::json!("source_dpi"),
        ] {
            let error = with_options(options.clone()).validate().expect_err("ignored options");
            assert_eq!(
                error.to_string(),
                "Validation error: ocr.backend_options is ignored when ocr.pipeline is set; \
                 set ocr.pipeline.stages[].backend_options",
                "{options}"
            );
        }
    }

    #[test]
    fn validate_rejects_top_level_options_an_explicit_pipeline_ignores() {
        let config = OcrConfig {
            pipeline: Some(serde_json::from_value(serde_json::json!({"stages": [{"backend": "tesseract"}]})).unwrap()),
            backend_options: Some(serde_json::json!({"a": 1})),
            ..Default::default()
        };

        let error = config.validate().expect_err("ignored options");
        assert_eq!(
            error.to_string(),
            "Validation error: ocr.backend_options is ignored when ocr.pipeline is set; \
             set ocr.pipeline.stages[].backend_options"
        );
    }

    #[cfg(feature = "layout-types")]
    #[test]
    fn validate_accepts_a_vlm_fallback_selecting_layout_regions_next_to_a_pipeline() {
        let config = crate::core::config::ExtractionConfig {
            ocr: Some(OcrConfig {
                pipeline: Some(
                    serde_json::from_value(serde_json::json!({"stages": [{"backend": "tesseract"}]})).unwrap(),
                ),
                vlm_fallback: VlmFallbackPolicy::OnLowQuality { quality_threshold: 0.5 },
                vlm_config: Some(crate::LlmConfig {
                    model: "openai/gpt-4o-mini".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            layout: Some(Default::default()),
            ..Default::default()
        };

        config.validate().unwrap();
    }

    #[test]
    fn test_validate_passes_with_valid_pipeline_stages() {
        let config = OcrConfig {
            pipeline: Some(OcrPipelineConfig {
                stages: vec![
                    OcrPipelineStage {
                        backend: "tesseract".to_string(),
                        priority: 100,
                        language: None,
                        tesseract_config: None,
                        preprocessing: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    },
                    OcrPipelineStage {
                        backend: "paddleocr".to_string(),
                        priority: 50,
                        language: None,
                        tesseract_config: None,
                        preprocessing: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    },
                ],
                quality_thresholds: OcrQualityThresholds::default(),
            }),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_ocr_config_backend_options_default_is_none() {
        let config = OcrConfig::default();
        assert!(config.backend_options.is_none());
    }

    #[test]
    fn test_ocr_config_backend_options_serde_roundtrip() {
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({"mode": "fast", "threshold": 0.8, "enable_layout": true})),
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: OcrConfig = serde_json::from_str(&json).unwrap();
        let opts = deserialized.backend_options.unwrap();
        assert_eq!(opts["mode"], "fast");
        assert!((opts["threshold"].as_f64().unwrap() - 0.8).abs() < f64::EPSILON);
        assert_eq!(opts["enable_layout"], true);
    }

    #[test]
    fn test_ocr_config_backend_options_omitted_when_none() {
        let config = OcrConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        assert!(
            !json.contains("backend_options"),
            "backend_options must be omitted when None"
        );
    }

    #[test]
    fn default_pipeline_stage_is_tesseract_without_overrides() {
        let stage = OcrPipelineStage::default();

        assert_eq!(stage.backend, "tesseract");
        assert_eq!(stage.backend, OcrConfig::default().backend);
        assert_eq!(
            serde_json::to_value(&stage).expect("a stage serializes"),
            serde_json::json!({ "backend": "tesseract", "priority": 100 })
        );
    }

    #[test]
    fn test_pipeline_stage_backend_options_serde_roundtrip() {
        let stage = OcrPipelineStage {
            backend: "custom".to_string(),
            priority: 80,
            language: None,
            tesseract_config: None,
            preprocessing: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: Some(serde_json::json!({"batch_size": 4, "device": "cpu"})),
        };
        let json = serde_json::to_string(&stage).unwrap();
        let deserialized: OcrPipelineStage = serde_json::from_str(&json).unwrap();
        let opts = deserialized.backend_options.unwrap();
        assert_eq!(opts["batch_size"], 4);
        assert_eq!(opts["device"], "cpu");
    }

    #[test]
    fn test_pipeline_stage_backend_options_omitted_when_none() {
        let stage = OcrPipelineStage {
            backend: "tesseract".to_string(),
            priority: 100,
            language: None,
            tesseract_config: None,
            preprocessing: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        };
        let json = serde_json::to_string(&stage).unwrap();
        assert!(
            !json.contains("backend_options"),
            "backend_options must be omitted when None"
        );
    }

    #[cfg(all(feature = "ocr", paddle_ocr, feature = "pdf"))]
    #[test]
    fn test_effective_pipeline_propagates_backend_options_to_primary_stage() {
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({"mode": "fast"})),
            ..Default::default()
        };
        let pipeline = config
            .effective_pipeline()
            .expect("paddle-ocr feature must produce a pipeline");
        assert_eq!(pipeline.stages.len(), 2);

        let primary = &pipeline.stages[0];
        assert_eq!(primary.backend, "tesseract");
        let opts = primary
            .backend_options
            .as_ref()
            .expect("primary stage must carry backend_options");
        assert_eq!(opts["mode"], "fast");

        let fallback = &pipeline.stages[1];
        assert_eq!(fallback.backend, "paddle-ocr");
        assert!(
            fallback.backend_options.is_none(),
            "paddleocr stage must not inherit backend_options"
        );
    }

    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_explicit_pipeline_ignores_top_level_backend_options() {
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({"mode": "fast"})),
            pipeline: Some(OcrPipelineConfig {
                stages: vec![OcrPipelineStage {
                    backend: "tesseract".to_string(),
                    priority: 100,
                    language: None,
                    tesseract_config: None,
                    preprocessing: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: None,
                }],
                quality_thresholds: OcrQualityThresholds::default(),
            }),
            ..Default::default()
        };
        let pipeline = config
            .effective_pipeline()
            .expect("explicit pipeline must be returned as-is");
        assert_eq!(pipeline.stages.len(), 1);
        assert!(
            pipeline.stages[0].backend_options.is_none(),
            "top-level backend_options must not be injected into an explicit pipeline stage"
        );
    }

    #[cfg(all(feature = "ocr", feature = "pdf"))]
    #[test]
    fn test_stage_level_backend_options_preserved_in_explicit_pipeline() {
        let stage_opts = serde_json::json!({"device": "gpu", "batch": 8});
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({"mode": "fast"})),
            pipeline: Some(OcrPipelineConfig {
                stages: vec![OcrPipelineStage {
                    backend: "custom".to_string(),
                    priority: 100,
                    language: None,
                    tesseract_config: None,
                    preprocessing: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: Some(stage_opts.clone()),
                }],
                quality_thresholds: OcrQualityThresholds::default(),
            }),
            ..Default::default()
        };
        let pipeline = config
            .effective_pipeline()
            .expect("explicit pipeline must be returned as-is");
        let returned_opts = pipeline.stages[0]
            .backend_options
            .as_ref()
            .expect("stage-level backend_options must be preserved");
        assert_eq!(returned_opts["device"], "gpu");
        assert_eq!(returned_opts["batch"], 8);
    }

    #[test]
    fn every_built_in_spelling_deserializes_to_the_canonical_name() {
        for (written, stored) in [
            ("Tesseract", "tesseract"),
            ("TESSERACT", "tesseract"),
            ("paddleocr", "paddle-ocr"),
            ("PaddleOCR", "paddle-ocr"),
            ("paddle-ocr", "paddle-ocr"),
            ("MyBackend", "MyBackend"),
        ] {
            let config: OcrConfig = serde_json::from_value(serde_json::json!({"backend": written})).unwrap();
            assert_eq!(config.backend, stored, "{written}");
            let stage: OcrPipelineStage = serde_json::from_value(serde_json::json!({"backend": written})).unwrap();
            assert_eq!(stage.backend, stored, "{written}");
        }
    }

    #[cfg(all(paddle_ocr, feature = "ocr", feature = "pdf"))]
    #[test]
    fn a_struct_literal_spelling_synthesizes_the_same_pipeline() {
        let names = |backend: &str| {
            OcrConfig {
                backend: backend.to_string(),
                ..Default::default()
            }
            .effective_pipeline()
            .map(|pipeline| {
                pipeline
                    .stages
                    .into_iter()
                    .map(|stage| stage.backend)
                    .collect::<Vec<_>>()
            })
        };
        let synthesized = Some(vec!["tesseract".to_string(), "paddle-ocr".to_string()]);
        assert_eq!(names("Tesseract"), synthesized);
        assert_eq!(names("tesseract"), synthesized);
        assert_eq!(names("PaddleOCR"), None);
        assert_eq!(names("paddle-ocr"), None);
    }

    #[test]
    fn validate_names_an_unknown_option_of_a_built_in_backend() {
        for backend in ["tesseract", "paddle-ocr", "paddleocr", "sceptre", "vlm"] {
            let options = serde_json::json!({ "use_cahce": false });
            let error = validate_backend_owned_options(backend, Some(&options), OcrCallContext::default())
                .expect_err("an unknown option must not be ignored");
            assert!(error.to_string().contains("use_cahce"), "{backend}: {error}");

            let common = serde_json::json!({ "use_cache": false, "source_dpi": 150 });
            validate_backend_owned_options(backend, Some(&common), OcrCallContext::default())
                .expect("every built-in accepts the common options");

            let array = serde_json::json!([false]);
            let error = validate_backend_owned_options(backend, Some(&array), OcrCallContext::default())
                .expect_err("options must be an object");
            assert!(
                error.to_string().contains("expected a JSON object"),
                "{backend}: {error}"
            );
        }
        validate_backend_owned_options(
            "my-backend",
            Some(&serde_json::json!({ "anything": 1 })),
            OcrCallContext::default(),
        )
        .expect("a custom backend receives its options as they are");
    }

    #[test]
    fn validate_rejects_an_unknown_option_at_the_top_level_and_on_a_stage() {
        for value in [
            serde_json::json!({ "backend": "tesseract", "backend_options": { "use_cahce": false } }),
            serde_json::json!({ "pipeline": { "stages": [
                { "backend": "tesseract", "backend_options": { "use_cahce": false } }
            ]}}),
        ] {
            let config: OcrConfig = serde_json::from_value(value).unwrap();
            let error = config.validate().expect_err("an unknown option must not be ignored");
            assert!(error.to_string().contains("use_cahce"), "{error}");
        }
    }

    #[cfg(all(sceptre_ocr, not(target_arch = "wasm32")))]
    #[test]
    fn validate_checks_nested_sceptre_options_at_the_top_level_and_on_a_stage() {
        for (section, value, invalid_field) in [
            ("detection", serde_json::json!({"canvas_size": "large"}), None),
            ("recognition", serde_json::json!({"typo": true}), Some("typo")),
            ("concurrency", serde_json::json!({"max_threads": -1}), None),
            ("model", serde_json::json!({"backend": "unknown"}), Some("unknown")),
        ] {
            let backend = serde_json::json!({
                "backend": "sceptre",
                "backend_options": { (section): value },
            });
            for input in [
                backend.clone(),
                serde_json::json!({ "pipeline": { "stages": [backend] } }),
            ] {
                let config: OcrConfig = serde_json::from_value(input).expect("options parse from JSON");
                let error = config.validate().expect_err("invalid nested Sceptre options");
                let XbergError::Validation { message, .. } = error else {
                    panic!("expected a validation error, got {error}");
                };
                assert!(message.contains(&format!("backend_options.{section}")), "{message}");
                if let Some(invalid_field) = invalid_field {
                    assert!(message.contains(invalid_field), "{message}");
                }
            }
        }

        let config: OcrConfig = serde_json::from_value(serde_json::json!({
            "backend": "sceptre",
            "backend_options": {
                "detection": {"canvas_size": 1024},
                "recognition": null,
                "concurrency": {},
                "model": {"detector_path": "detector.onnx", "recognizer_path": "recognizer.onnx"}
            }
        }))
        .expect("options parse from JSON");
        config.validate().expect("valid nested Sceptre options");
    }

    #[test]
    fn a_recorded_page_hint_is_not_an_unknown_option() {
        let options = serde_json::json!({ "page_number": 2 });
        let recorded = OcrCallContext {
            page_number: Some(2),
            ..Default::default()
        };

        validate_backend_owned_options("tesseract", Some(&options), recorded)
            .expect("a hint the route wrote is accepted");
        validate_backend_owned_options("tesseract", Some(&options), OcrCallContext::default())
            .expect_err("a caller cannot state it");
    }

    #[test]
    fn the_layout_route_chart_flag_is_read_past_but_refused_from_a_caller() {
        let options = serde_json::json!({ "enable_chart_understanding": false });

        for backend in ["tesseract", "paddle-ocr", "sceptre", "vlm"] {
            options::parse_backend_options::<options::VlmOptions>(backend, Some(&options), OcrCallContext::default())
                .expect("a backend reads past the flag the route wrote");
            let error = validate_backend_owned_options(backend, Some(&options), OcrCallContext::default())
                .expect_err("a caller cannot state it");
            assert!(
                error.to_string().contains("enable_chart_understanding"),
                "{backend}: {error}"
            );
        }
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn a_struct_literal_spelling_is_refused_for_pdf_deskew_like_the_canonical_one() {
        for backend in ["PaddleOCR", "paddle-ocr"] {
            let config = OcrConfig {
                backend: backend.to_string(),
                backend_options: Some(serde_json::json!({"deskew": true})),
                ..Default::default()
            };
            assert!(
                deskew_request::reject_for_pdf(crate::plugins::set::default_plugin_set(), &config).is_err(),
                "{backend}"
            );
        }
    }
}
#[test]
fn tagged_ocr_policies_reject_fields_for_unit_variants() {
    let mode = r#"{"mode":"auto","min_confidence":0.95}"#;
    assert!(serde_json::from_str::<OcrMode>(mode).is_err());

    let fallback = r#"{"mode":"disabled","quality_threshold":0.8}"#;
    assert!(serde_json::from_str::<VlmFallbackPolicy>(fallback).is_err());
}
