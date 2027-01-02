//! Text extraction from PDF content streams.
//!
//! This module executes content stream operators to extract positioned
//! text characters with their Unicode mappings, font information,
//! bounding boxes.

#![forbid(unsafe_code)]

use crate::color::cmyk_to_rgb;
use crate::config::ExtractionProfile;
use crate::content::graphics_state::{GraphicsStateStack, Matrix};
use crate::content::operators::{Operator, TextElement};
use crate::content::parser::parse_and_execute_text_only_with_fonts;
use crate::content::parser::parse_operators;
use crate::error::{Error, Result};
use crate::extract_log_debug;
use crate::fonts::FontInfo;
#[cfg(test)]
use crate::fonts::unicode_decode::fallback_char_to_unicode;
use crate::fonts::unicode_decode::{
    DecodePolicy, TextCharIter, decode_text_to_unicode, marks_symbol_font_losses, strip_subset_prefix,
    with_fallback_extraction_char_to_unicode, without_symbol_marker,
};
use crate::geometry::Rect;
use crate::layout::font_name::intern_font_name;
use crate::layout::{Color, FontName, FontWeight, TextChar, TextSpan};
use crate::limits::{Interrupt, check_interrupt_at};
use crate::object::{Object, ObjectRef};
use crate::pipeline::config::WordBoundaryMode;
use crate::text::{BoundaryContext, CharacterInfo, DocumentScript, WordBoundaryDetector};
use ahash::{AHashMap, AHashSet};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Global flag controlling whether glyph-decode sites emit `U+FFFD`
/// (REPLACEMENT CHARACTER) into `extract_text` / `extract_words` /
/// `extract_spans` output.
///
/// Simple fonts retain the historical default of dropping `U+FFFD`.
/// Type0 extraction always keeps one marker per unmapped glyph so OCR
/// routing can detect the loss. Setting `true` makes the
/// high-level accessors consistent with `extract_chars` (which
/// always preserves FFFD) so callers can detect unmapped-glyph
/// pages without diffing the two accessors' outputs.
///
/// `Ordering::Relaxed` is sufficient because every read is gated on
/// `Acquire`-style writes from the setter, and the flag is a single
/// boolean with no other state dependencies.
static PRESERVE_UNMAPPED_GLYPHS: AtomicBool = AtomicBool::new(false);

/// Set the global U+FFFD preservation flag. When `true`, the high-level
/// text accessors (`extract_text` / `extract_words` / `extract_spans`)
/// emit U+FFFD chars for glyphs that map to the REPLACEMENT
/// CHARACTER, matching the behaviour of `extract_chars` which has
/// always preserved them. Returns the previous flag value.
///
/// Resolves the filter divergence where the high-level accessors
/// silently drop FFFD while `extract_chars` keeps them, producing
/// empty `extract_text` output on pages whose visible glyphs all
/// map to FFFD (e.g. the MSAM10 math-symbol font).
///
/// The default is `false` to preserve historical fixture output
/// byte-identical for the no-FFFD-glyph case; downstream callers
/// that want to surface unmapped glyphs to the user opt in by
/// setting `true`.
pub fn set_preserve_unmapped_glyphs(preserve: bool) -> bool {
    PRESERVE_UNMAPPED_GLYPHS.swap(preserve, Ordering::SeqCst)
}

/// True if the high-level accessors should preserve `U+FFFD` glyphs.
#[inline]
pub(crate) fn preserve_unmapped_glyphs() -> bool {
    PRESERVE_UNMAPPED_GLYPHS.load(Ordering::Relaxed)
}

/// Appends the decode of byte `code` of a simple font the byte-to-char table does not map: the
/// font's own mapping, else the shared fallback. A preserved loss of a symbol font is marked the
/// way the Type0 decoder marks it (`marks_symbol_font_losses` decides); control characters other than tab, LF and CR are dropped. Nothing is allocated
/// per glyph. ~keep
fn push_unmapped_simple_glyph(out: &mut String, font: &FontInfo, code: u32, unmapped_type3: bool) {
    let preserve = preserve_unmapped_glyphs();
    let mut push = |text: &str| {
        if text == "\u{FFFD}" && !preserve {
            return;
        }
        let policy = DecodePolicy {
            preserve_unmapped: preserve,
            ..DecodePolicy::default()
        };
        let mark_loss = marks_symbol_font_losses(text, Some(font), policy);
        for ch in text.chars() {
            let ch = if mark_loss && ch == '\u{FFFD}' {
                crate::LOST_SYMBOL_GLYPH_MARKER
            } else {
                ch
            };
            if ch >= '\x20' || ch == '\t' || ch == '\n' || ch == '\r' {
                out.push(ch);
            }
        }
    };
    font.with_char_to_unicode(code, |mapped| match mapped {
        Some(text) => push(text),
        None => with_fallback_extraction_char_to_unicode(unmapped_type3, code, push),
    });
}

/// Source of a space decision in the unified pipeline.
///
/// This enum tracks why a space was inserted (or not), which helps with
/// debugging and understanding the text extraction behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceSource {
    /// Space triggered by TJ offset value (negative offset > threshold)
    /// Confidence: 0.95 (explicit PDF positioning signal)
    TjOffset,

    /// Space triggered by geometric gap between spans
    /// Confidence: 0.8 (heuristic based on font metrics)
    GeometricGap,

    /// Space triggered by character transition heuristic (e.g., CamelCase, number->letter)
    /// Confidence: 0.6 (pattern-based heuristic)
    CharacterHeuristic,

    /// Space already present in boundary (no insertion needed)
    /// Confidence: 1.0 (deterministic)
    AlreadyPresent,

    /// No space inserted
    /// Confidence: varies (default when no rule matches)
    NoSpace,

    /// No space: suppressed specifically by the intra-word kerning guard
    /// (a lowercase↔lowercase gap below 0.75× the space-glyph advance). Kept
    /// distinct from `NoSpace` so the per-line bimodal rescue can override
    /// ONLY this purely-geometric suppression, never the semantic ones
    /// (complex-script, CJK, ligature) that also return no-space.
    IntraWordKerning,

    /// Space triggered by WordBoundaryDetector analysis
    /// Confidence: 0.85 (combines TJ offset, geometric, and CJK signals per PDF Spec 9.4.4)
    WordBoundaryAnalysis,
}

/// Result of unified space decision process.
///
/// This struct is the single source of truth for whether a space should be inserted
/// between two text spans. It combines all available signals:
/// - TJ offset values from PDF content stream
/// - Geometric gaps between spans
/// - Character transition heuristics
/// - Existing boundary whitespace
///
/// Per PDF Spec ISO 32000-1:2008, Section 9.4.4 NOTE 6:
/// "The identification of what constitutes a word is unrelated to how the text
/// happens to be grouped into show strings... text strings should be as long as possible."
#[derive(Debug, Clone)]
pub struct SpaceDecision {
    /// Whether a space should be inserted
    pub insert_space: bool,

    /// Source/reason for this decision
    pub source: SpaceSource,

    /// Confidence score (0.0-1.0) indicating certainty
    pub confidence: f32,
}

impl SpaceDecision {
    /// Create a decision to insert a space from a specific source.
    pub fn insert(source: SpaceSource, confidence: f32) -> Self {
        Self {
            insert_space: true,
            source,
            confidence: confidence.clamp(0.0, 1.0),
        }
    }

    /// Create a decision to not insert a space.
    pub fn no_space(source: SpaceSource, confidence: f32) -> Self {
        Self {
            insert_space: false,
            source,
            confidence: confidence.clamp(0.0, 1.0),
        }
    }
}

/// Configuration for text extraction heuristics.
///
/// PDF spec does not define explicit rules for many spacing scenarios.
/// These configurable thresholds allow tuning extraction behavior.
///
/// # PDF Spec Reference
///
/// ISO 32000-1:2008, Section 9.4.4 - Text Positioning operators (TJ, Tj)
/// The spec defines how positioning works but NOT when a position offset
/// represents a word boundary vs. tight kerning.
#[derive(Debug, Clone)]
pub struct TextExtractionConfig {
    /// Extraction profile with document-type-specific thresholds
    ///
    /// When set, this profile overrides individual threshold settings and provides
    /// pre-tuned parameters optimized for specific document types (Academic, Policy,
    /// Government, Form, ScannedOCR, etc.).
    ///
    /// **Default**: None (uses legacy individual thresholds for backward compatibility)
    pub profile: Option<ExtractionProfile>,

    /// Threshold for inserting space characters in TJ arrays.
    ///
    /// Prefer `profile` with an `ExtractionProfile`, or `word_margin_ratio` with
    /// `use_adaptive_tj_threshold` enabled, for geometry-based adaptive thresholds.
    /// This field remains the live fallback used when font metrics are unavailable,
    /// when adaptive thresholds are disabled, or when `profile` is not set.
    ///
    /// **HEURISTIC**: When a TJ array contains a negative offset (in text space units),
    /// and that offset exceeds this threshold, a space character is inserted.
    ///
    /// **Default**: -120.0 units ≈ 0.12em
    /// - Typical word space: 0.25-0.33em (250-330 units)
    /// - Typical letter kerning: <0.1em (<100 units)
    ///
    /// **Lower values** (e.g., -80): More sensitive, inserts more spaces (may add spurious spaces)
    /// **Higher values** (e.g., -200): Less sensitive, inserts fewer spaces (may miss word boundaries)
    ///
    /// Set to `f32::NEG_INFINITY` to disable space insertion entirely.
    pub space_insertion_threshold: f32,

    /// Word margin ratio for geometry-based adaptive TJ threshold.
    ///
    /// When `use_adaptive_tj_threshold` is true and font metrics are available,
    /// the TJ offset threshold is calculated as:
    /// ```text
    /// adaptive_threshold = -(average_glyph_width * word_margin_ratio)
    /// ```
    ///
    /// This approach adapts to different font sizes and families by using the
    /// actual glyph metrics instead of a static value. This matches pdfplumber's
    /// `word_margin` parameter (default 0.1).
    ///
    /// **Default**: 0.1 (10% of average glyph width)
    ///
    /// **Typical values**:
    /// - 0.05: Tighter spacing (fewer spaces inserted, better for narrow fonts)
    /// - 0.1: Standard word spacing (default, matches pdfplumber)
    /// - 0.15: Looser spacing (more spaces inserted, better for wide fonts)
    ///
    /// **Note**: If font metrics are unavailable, falls back to `space_insertion_threshold`.
    ///
    /// # PDF Spec Reference
    ///
    /// ISO 32000-1:2008, Section 9.4.4 - TJ offsets are in thousandths of em.
    /// Average glyph width is also in thousandths of em, making this ratio
    /// dimensionally correct.
    pub word_margin_ratio: f32,

    /// Enable adaptive TJ threshold based on font geometry.
    ///
    /// When true, uses font metrics to calculate the TJ offset threshold dynamically:
    /// `adaptive_threshold = -(average_glyph_width * word_margin_ratio)`
    ///
    /// This replaces the static `space_insertion_threshold` with a value that adapts
    /// to different font sizes, families, and document layouts.
    ///
    /// **Default**: true (adaptive approach enabled)
    ///
    /// Set to `false` for backward compatibility with legacy behavior, which
    /// uses only the static `space_insertion_threshold`.
    ///
    /// # Benefits
    ///
    /// - Handles font size variations (8pt vs 24pt documents)
    /// - Adapts to different character widths (serif vs sans-serif, monospace vs proportional)
    /// - Reduces spurious spaces in policy documents with tight kerning
    /// - Maintains word boundary detection in academic documents
    pub use_adaptive_tj_threshold: bool,

    /// Word boundary detection mode for TJ array processing
    ///
    /// Controls whether WordBoundaryDetector is used as:
    /// - Tiebreaker: Only when TJ and geometric signals conflict (default)
    /// - Primary: Judges the TJ offsets between an array's glyphs
    ///
    /// **Default**: WordBoundaryMode::Tiebreaker (backward compatible)
    pub word_boundary_mode: WordBoundaryMode,
}

impl Default for TextExtractionConfig {
    fn default() -> Self {
        Self {
            profile: None,
            // Default -120.0 (conservative; matches existing
            // ExtractionProfile::CONSERVATIVE for byte-identical
            // back-compat). Callers handling TJ-heavy PDFs that
            // produce `Loremipsumdolorsitamet`-style merged
            // paragraphs can override via
            // `TextExtractionConfig::with_space_threshold(-100.0)` or
            // via the `TJ_HEAVY` extraction profile (see
            // config/extraction_profiles.rs). The default stays at
            // -120 to preserve byte-identical fixture output for the
            // 75-PDF regression sweep.
            //
            // Per-document calibration via gap_statistics is the
            // ideal root-cause fix; it requires a calibration corpus
            // to validate the threshold against without regressing
            // other inputs. ~keep
            space_insertion_threshold: -120.0,
            word_margin_ratio: 0.1,
            use_adaptive_tj_threshold: false,
            word_boundary_mode: WordBoundaryMode::default(),
        }
    }
}

impl TextExtractionConfig {
    /// Create a new configuration with default values.
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::TextExtractionConfig;
    ///
    /// let config = TextExtractionConfig::new();
    /// assert_eq!(config.space_insertion_threshold, -120.0);
    /// ```
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a configuration with custom space insertion threshold.
    ///
    /// # Arguments
    ///
    /// * `threshold` - Negative offset threshold for space insertion (in text space units)
    ///
    /// **Note**: This uses the static threshold. For better results, consider using
    /// `with_word_margin_ratio()` with adaptive thresholds enabled.
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::TextExtractionConfig;
    ///
    /// // More aggressive space insertion
    /// let config = TextExtractionConfig::with_space_threshold(-80.0);
    ///
    /// // Disable space insertion entirely
    /// let no_spaces = TextExtractionConfig::with_space_threshold(f32::NEG_INFINITY);
    /// ```
    pub fn with_space_threshold(threshold: f32) -> Self {
        Self {
            profile: None,
            space_insertion_threshold: threshold,
            word_margin_ratio: 0.1,
            use_adaptive_tj_threshold: false,
            word_boundary_mode: WordBoundaryMode::default(),
        }
    }

    /// Create a configuration with custom word margin ratio for adaptive TJ thresholds.
    ///
    /// # Arguments
    ///
    /// * `ratio` - Word margin ratio as fraction of average glyph width (typically 0.05-0.15)
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::TextExtractionConfig;
    ///
    /// // Standard adaptive thresholds (matches pdfplumber)
    /// let config = TextExtractionConfig::with_word_margin_ratio(0.1);
    ///
    /// // More aggressive (wider thresholds, more spaces)
    /// let aggressive = TextExtractionConfig::with_word_margin_ratio(0.15);
    ///
    /// // More conservative (narrower thresholds, fewer spaces)
    /// let conservative = TextExtractionConfig::with_word_margin_ratio(0.05);
    /// ```
    pub fn with_word_margin_ratio(ratio: f32) -> Self {
        Self {
            profile: None,
            space_insertion_threshold: -120.0,
            word_margin_ratio: ratio,
            use_adaptive_tj_threshold: true,
            word_boundary_mode: WordBoundaryMode::default(),
        }
    }

    /// Set the word margin ratio on an existing configuration (builder pattern).
    ///
    /// # Arguments
    ///
    /// * `ratio` - Word margin ratio as fraction of average glyph width
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::TextExtractionConfig;
    ///
    /// let config = TextExtractionConfig::new()
    ///     .set_word_margin_ratio(0.15);
    /// ```
    pub fn set_word_margin_ratio(mut self, ratio: f32) -> Self {
        self.word_margin_ratio = ratio;
        self.use_adaptive_tj_threshold = true;
        self
    }

    /// Enable or disable adaptive TJ thresholds (builder pattern).
    ///
    /// # Arguments
    ///
    /// * `enabled` - Whether to use adaptive thresholds based on font metrics
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::TextExtractionConfig;
    ///
    /// // Use static threshold only
    /// let config = TextExtractionConfig::new()
    ///     .set_adaptive_tj_threshold(false);
    /// ```
    pub fn set_adaptive_tj_threshold(mut self, enabled: bool) -> Self {
        self.use_adaptive_tj_threshold = enabled;
        self
    }

    /// Set the extraction profile and apply its threshold configuration (builder pattern).
    ///
    /// This applies the profile's thresholds to the configuration, selecting document-type-specific
    /// parameters for better text extraction quality.
    ///
    /// # Arguments
    ///
    /// * `profile` - An extraction profile (e.g., ACADEMIC, POLICY, FORM)
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::TextExtractionConfig;
    /// use xberg_native_pdf::ExtractionProfile;
    ///
    /// // Use ACADEMIC profile for research papers
    /// let config = TextExtractionConfig::new()
    ///     .with_profile(ExtractionProfile::ACADEMIC);
    /// ```
    pub fn with_profile(mut self, profile: ExtractionProfile) -> Self {
        let tj_offset = profile.tj_offset_threshold;
        let word_margin = profile.word_margin_ratio;
        let use_adaptive = profile.use_adaptive_threshold;

        self.profile = Some(profile);
        self.space_insertion_threshold = tj_offset;
        self.word_margin_ratio = word_margin;
        self.use_adaptive_tj_threshold = use_adaptive;
        self
    }
}

/// Configuration for span merging behavior.
///
/// These thresholds control how adjacent text spans are merged together and when
/// spaces are inserted between them. All thresholds are in PDF points (1/72 inch).
///
/// # Rationale
///
/// PDF content streams don't explicitly mark word boundaries - text can be rendered
/// with arbitrary gaps. These configurable thresholds allow tuning extraction to
/// different document types:
/// - Academic papers: tight column spacing, small gaps between words
/// - Documents with tables: larger gaps to preserve structure
/// - Dense grids (author lists): very small gaps that are still word boundaries
///
/// # References
///
/// Typography standards: word spacing typically 0.25-0.33em (25-33% of font size)
#[derive(Clone, Debug, PartialEq)]
pub struct SpanMergingConfig {
    /// Minimum gap (in multiples of font size) to trigger space insertion.
    ///
    /// When the gap between two spans exceeds this threshold, a space is inserted.
    /// Expressed as a ratio of font size (em).
    ///
    /// **Default**: 0.25
    /// - Based on typography standards: typical word spacing is 0.25-0.33em
    /// - For 12pt font: 0.25em * 12pt = 3pt
    /// - For 10pt font: 0.25em * 10pt = 2.5pt
    ///
    /// **Tuning guidance**:
    /// - Lower values (0.15-0.20): More aggressive space insertion, catches dense layouts
    /// - Higher values (0.33-0.50): Conservative, only clear word boundaries
    pub space_threshold_em_ratio: f32,

    /// Conservative threshold for font transitions (in points).
    ///
    /// Below this gap, don't insert a space even if gap > 0, to avoid spurious spaces
    /// from font metric changes or very tight kerning.
    ///
    /// **Default**: 0.1
    /// - Avoids spaces from font metric alignment issues (very tight threshold)
    /// - Smaller than typical letter spacing in justified text
    /// - Catches actual overlaps/reversals while preserving character adjacency
    ///
    /// **Note**: Changed from 0.3 to 0.1 after regression testing revealed
    /// that 0.3pt was too conservative for policy documents (0.1-0.3pt word spacing),
    /// causing word fusion. Adaptive threshold analysis recommended for future improvement.
    ///
    /// **Tuning guidance**:
    /// - Lower values (0.1-0.2): More aggressive, inserts more spaces
    /// - Higher values (0.5-1.0): Conservative, only clear separations
    pub conservative_threshold_pt: f32,

    /// Column boundary threshold (in points).
    ///
    /// Gaps larger than this indicate column separation and prevent span merging.
    /// Used to preserve document structure (e.g., multi-column layouts, tables).
    ///
    /// **Default**: 5.0
    /// - Typical character width for 10-12pt font: 4-6pt
    /// - Word spacing: 2-4pt
    /// - Column gaps in academic papers: 5-15pt
    /// - Table column gaps: 10-50pt
    ///
    /// **Tuning guidance**:
    /// - Lower values (3.0-4.0): Merge more spans, risk merging across columns
    /// - Higher values (8.0-10.0): Keep columns separate, preserve structure
    pub column_boundary_threshold_pt: f32,

    /// Negative gap threshold for severe overlaps (in points).
    ///
    /// When gaps are negative (spans overlap), values more severe than this
    /// indicate genuine overlap and should prevent merging.
    ///
    /// **Default**: -0.5
    /// - Typical font metric variations: 0 to -0.3pt
    /// - Small overlaps from kerning: -0.3 to -0.5pt
    /// - Real overlap errors: worse than -0.5pt
    ///
    /// **Tuning guidance**:
    /// - Less negative (-0.2, -0.1): More conservative on overlaps
    /// - More negative (-1.0, -2.0): Allow some overlap to merge adjacent text
    pub severe_overlap_threshold_pt: f32,

    /// Enable adaptive threshold analysis (default: true).
    ///
    /// When true, the `conservative_threshold_pt` is automatically calculated
    /// based on the gap distribution within the document. This overrides the fixed
    /// threshold value and adapts to different document types.
    ///
    /// **Default**: true (adaptive enabled)
    /// Enabled by default to improve extraction quality across document types.
    /// Use `SpanMergingConfig::legacy()` for the old fixed-threshold behavior.
    ///
    /// # Performance
    ///
    /// Adaptive analysis adds minimal overhead (O(n log n) for gap analysis where n = spans).
    /// Expected overhead: <5% of total extraction time.
    pub use_adaptive_threshold: bool,

    /// Configuration for adaptive threshold analysis.
    ///
    /// Only used when `use_adaptive_threshold` is true.
    /// If None, uses `AdaptiveThresholdConfig::default()`.
    ///
    /// Allows fine-tuning the adaptive analysis for specific document types:
    /// - `AdaptiveThresholdConfig::policy_documents()` - For tight spacing
    /// - `AdaptiveThresholdConfig::academic()` - For standard spacing
    /// - `AdaptiveThresholdConfig::aggressive()` - For dense layouts
    /// - `AdaptiveThresholdConfig::conservative()` - For formal documents
    pub adaptive_config: Option<crate::extractors::gap_statistics::AdaptiveThresholdConfig>,

    /// Enable email pattern detection for spacing decisions.
    ///
    /// When true, detects email-like patterns in surrounding text
    /// (e.g., "user@domain" separated by spaces) and applies special spacing rules
    /// to preserve email addresses.
    ///
    /// Per PDF Spec ISO 32000-1:2008 Section 9.10, only extracted text patterns
    /// are used - no domain-specific semantics.
    ///
    /// **Default**: false
    pub detect_email_patterns: bool,

    /// Multiplier for email pattern threshold detection.
    ///
    /// Controls how aggressively email patterns are detected by adjusting the gap threshold.
    /// A multiplier > 1.0 makes detection more lenient (allows larger gaps to be considered email context).
    /// A multiplier < 1.0 makes detection stricter.
    ///
    /// Calculated as: `email_threshold = geometric_threshold * email_threshold_multiplier`
    ///
    /// **Default**: 2.5
    /// - At 2.5×, handles typical email address separations with spaces
    /// - Typical gap between email parts: 4-8pt (after @, before TLD)
    pub email_threshold_multiplier: f32,

    /// Enable citation marker detection for spacing decisions.
    ///
    /// When true, detects superscript citation markers (typically smaller font size)
    /// and adjusts spacing rules to preserve citation formatting.
    ///
    /// Per PDF Spec ISO 32000-1:2008 Section 9.10, font size ratios from extracted content
    /// are used for detection.
    ///
    /// **Default**: false
    pub detect_citation_markers: bool,

    /// Font size ratio for citation marker detection.
    ///
    /// Citation markers typically have font size between this ratio and 1.0 of the base text.
    /// Values below this ratio are considered citation markers.
    ///
    /// **Default**: 0.75
    /// - Typical citation markers: 70-80% of text font size
    /// - Superscript usually: 50-80% of base font
    pub citation_font_size_ratio: f32,

    /// When `false`, each `Tm` operator starts a fresh span regardless of position.
    /// Use this to preserve column boundaries for callers that need per-positioned-run spans
    /// (e.g. pdftotext `-bbox-layout` parity).
    ///
    /// # Warning
    /// Disabling this on character-by-character-positioned PDFs (common in academic typesetting)
    /// can produce very large span counts per page (100× or more).
    ///
    /// Default: `true` (existing behaviour preserved).
    ///
    /// Reference: ISO 32000-1 §9.4.2 / §9.4.4 NOTE 6.
    pub merge_tm_tj_runs: bool,
}

impl Default for SpanMergingConfig {
    fn default() -> Self {
        Self {
            space_threshold_em_ratio: 0.25,
            conservative_threshold_pt: 0.1, // Reverted from 0.3 after regression testing ~keep
            column_boundary_threshold_pt: 5.0,
            severe_overlap_threshold_pt: -0.5,
            use_adaptive_threshold: true,
            adaptive_config: None,
            detect_email_patterns: false,
            email_threshold_multiplier: 2.5,
            detect_citation_markers: false,
            citation_font_size_ratio: 0.75,
            merge_tm_tj_runs: true,
        }
    }
}

impl SpanMergingConfig {
    /// Create a new configuration with default values.
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::SpanMergingConfig;
    ///
    /// let config = SpanMergingConfig::new();
    /// assert_eq!(config.space_threshold_em_ratio, 0.25);
    /// ```
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a configuration with aggressive space insertion (for dense layouts).
    ///
    /// Uses lower thresholds to insert spaces more readily:
    /// - space_threshold_em_ratio: 0.15 (instead of 0.25)
    /// - conservative_threshold_pt: 0.1 (instead of 0.3)
    ///
    /// Good for documents with many short words close together (author lists, grids).
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::SpanMergingConfig;
    ///
    /// let config = SpanMergingConfig::aggressive();
    /// ```
    pub fn aggressive() -> Self {
        Self {
            space_threshold_em_ratio: 0.15,
            conservative_threshold_pt: 0.1,
            column_boundary_threshold_pt: 5.0,
            severe_overlap_threshold_pt: -0.5,
            use_adaptive_threshold: false,
            adaptive_config: None,
            detect_email_patterns: false,
            email_threshold_multiplier: 2.5,
            detect_citation_markers: false,
            citation_font_size_ratio: 0.75,
            merge_tm_tj_runs: true,
        }
    }

    /// Create a configuration with conservative space insertion (for formal documents).
    ///
    /// Uses higher thresholds to insert spaces less readily:
    /// - space_threshold_em_ratio: 0.33 (instead of 0.25)
    /// - conservative_threshold_pt: 0.3 (instead of 0.1)
    ///
    /// Good for formal documents where spacing is reliable.
    ///
    /// **Note**: After regression testing, 0.5pt threshold was found to cause
    /// excessive word fusion in policy documents. Reduced to 0.3pt.
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::SpanMergingConfig;
    ///
    /// let config = SpanMergingConfig::conservative();
    /// ```
    pub fn conservative() -> Self {
        Self {
            space_threshold_em_ratio: 0.33,
            conservative_threshold_pt: 0.3,
            // ~keep
            column_boundary_threshold_pt: 5.0,
            severe_overlap_threshold_pt: -0.5,
            use_adaptive_threshold: false,
            adaptive_config: None,
            detect_email_patterns: false,
            email_threshold_multiplier: 2.5,
            detect_citation_markers: false,
            citation_font_size_ratio: 0.75,
            merge_tm_tj_runs: true,
        }
    }

    /// Create a configuration with custom thresholds.
    ///
    /// # Arguments
    ///
    /// * `space_threshold_em` - Space threshold as em ratio
    /// * `conservative_pt` - Conservative gap threshold in points
    /// * `column_boundary_pt` - Column boundary threshold in points
    /// * `overlap_pt` - Severe overlap threshold in points
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::SpanMergingConfig;
    ///
    /// let config = SpanMergingConfig::custom(0.2, 0.2, 6.0, -0.3);
    /// ```
    pub fn custom(space_threshold_em: f32, conservative_pt: f32, column_boundary_pt: f32, overlap_pt: f32) -> Self {
        Self {
            space_threshold_em_ratio: space_threshold_em,
            conservative_threshold_pt: conservative_pt,
            column_boundary_threshold_pt: column_boundary_pt,
            severe_overlap_threshold_pt: overlap_pt,
            use_adaptive_threshold: false,
            adaptive_config: None,
            detect_email_patterns: false,
            email_threshold_multiplier: 2.5,
            detect_citation_markers: false,
            citation_font_size_ratio: 0.75,
            merge_tm_tj_runs: true,
        }
    }

    /// Create a configuration with adaptive threshold enabled (default settings).
    ///
    /// This enables automatic threshold calculation based on the document's gap
    /// distribution. Uses conservative base settings for reliable defaults:
    /// - space_threshold_em_ratio: 0.25
    /// - conservative_threshold_pt: 0.1 (overridden by adaptive calculation)
    /// - column_boundary_threshold_pt: 5.0
    /// - severe_overlap_threshold_pt: -0.5
    /// - adaptive_config: AdaptiveThresholdConfig::default()
    ///
    /// The adaptive threshold is computed as: median_gap * 1.5, clamped to [0.05, 1.0] points.
    ///
    /// # Benefits
    ///
    /// - Automatically adapts to different document types
    /// - Reduces word fusion in policy documents with tight spacing
    /// - Minimizes spurious spaces in other document types
    /// - Maintains backward compatibility (disabled by default)
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::SpanMergingConfig;
    ///
    /// let config = SpanMergingConfig::adaptive();
    /// assert!(config.use_adaptive_threshold);
    /// ```
    pub fn adaptive() -> Self {
        Self {
            space_threshold_em_ratio: 0.25,
            conservative_threshold_pt: 0.1,
            column_boundary_threshold_pt: 5.0,
            severe_overlap_threshold_pt: -0.5,
            use_adaptive_threshold: true,
            adaptive_config: Some(crate::extractors::gap_statistics::AdaptiveThresholdConfig::default()),
            detect_email_patterns: false,
            email_threshold_multiplier: 2.5,
            detect_citation_markers: false,
            citation_font_size_ratio: 0.75,
            merge_tm_tj_runs: true,
        }
    }

    /// Create a configuration with adaptive threshold and custom settings.
    ///
    /// # Arguments
    ///
    /// * `adaptive_config` - Custom adaptive threshold configuration
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::{SpanMergingConfig, AdaptiveThresholdConfig};
    ///
    /// let config = SpanMergingConfig::adaptive_with_config(
    ///     AdaptiveThresholdConfig::policy_documents()
    /// );
    /// assert!(config.use_adaptive_threshold);
    /// ```
    pub fn adaptive_with_config(adaptive_config: crate::extractors::gap_statistics::AdaptiveThresholdConfig) -> Self {
        Self {
            space_threshold_em_ratio: 0.25,
            conservative_threshold_pt: 0.1,
            column_boundary_threshold_pt: 5.0,
            severe_overlap_threshold_pt: -0.5,
            use_adaptive_threshold: true,
            adaptive_config: Some(adaptive_config),
            detect_email_patterns: false,
            email_threshold_multiplier: 2.5,
            detect_citation_markers: false,
            citation_font_size_ratio: 0.75,
            merge_tm_tj_runs: true,
        }
    }

    /// Create a configuration using the legacy fixed-threshold approach.
    ///
    /// This provides backward compatibility with legacy behavior where
    /// adaptive threshold was disabled by default. All thresholds are fixed values.
    ///
    /// **Default values**:
    /// - space_threshold_em_ratio: 0.25 (standard word spacing)
    /// - conservative_threshold_pt: 0.1 (tight font metric threshold)
    /// - column_boundary_threshold_pt: 5.0 (standard column separation)
    /// - severe_overlap_threshold_pt: -0.5 (standard overlap tolerance)
    /// - use_adaptive_threshold: false (no automatic adjustment)
    ///
    /// # When to Use
    ///
    /// Use this when you need the fixed-threshold behavior:
    /// - Testing regression against old baselines
    /// - Documents with known quirks that required specific thresholds
    /// - Performance-critical applications where adaptive overhead is unacceptable
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::SpanMergingConfig;
    ///
    /// let config = SpanMergingConfig::legacy();
    /// assert!(!config.use_adaptive_threshold);
    /// assert_eq!(config.conservative_threshold_pt, 0.1);
    /// ```
    pub fn legacy() -> Self {
        Self {
            space_threshold_em_ratio: 0.25,
            conservative_threshold_pt: 0.1,
            column_boundary_threshold_pt: 5.0,
            severe_overlap_threshold_pt: -0.5,
            use_adaptive_threshold: false,
            adaptive_config: None,
            detect_email_patterns: false,
            email_threshold_multiplier: 2.5,
            detect_citation_markers: false,
            citation_font_size_ratio: 0.75,
            merge_tm_tj_runs: true,
        }
    }
}

/// Unified space decision function - SINGLE SOURCE OF TRUTH for space insertion.
///
/// This function consolidates all space insertion logic into one place per the
/// design principle in the comprehensive plan. It evaluates multiple signals
/// returns a definitive decision about whether to insert a space between spans.
///
/// # Rules (in priority order)
///
/// **Rule 0**: Check if boundary space already exists (from trailing/leading whitespace)
/// - If preceding text ends with space OR following text starts with space, don't insert
/// - Confidence: 1.0 (deterministic)
///
/// **Rule 1**: TJ offset triggered flag
/// - If the TJ processor set the flag due to negative offset > threshold, insert space
/// - This is explicit PDF positioning information
/// - Confidence: 0.95 (highest, explicit signal)
///
/// **Rule 2**: Dual threshold (PDFBox pattern) with document-type adjustment
/// - Calculate both space-width-based and char-width-based thresholds
/// - Adjust thresholds based on document type (Academic/Policy/Mixed)
/// - Use MINIMUM of the two for robustness
/// - If gap exceeds this threshold, insert space
/// - Confidence: 0.8 (geometric measurement)
///
/// **Rule 3**: Character heuristic (CamelCase, number->letter, etc.)
/// - Detect character transitions indicating word boundaries
/// - If heuristic fires, insert space
/// - Confidence: 0.6 (pattern-based)
///
/// **Rule 4**: Conservative threshold (document-type aware)
/// - If gap exceeds conservative threshold (very small), insert space
/// - Catches small intentional gaps that are still word boundaries
/// - Adaptive to document type (Policy uses lower threshold, Academic uses higher)
/// - Confidence: 0.5 (conservative)
///
/// **Default**: No space inserted
///
/// # Document Type Adjustment
///
/// When document_type is provided, thresholds are adjusted:
/// - **Academic** (1.4x multiplier): Higher thresholds for loose spacing
/// - **Policy** (0.6x multiplier): Lower thresholds for tight justified text
/// - **Mixed** (1.0x multiplier): Default/balanced approach
///
/// This matches research findings from LA-PDFText, pdfminer.six, PDFBox, and iText
/// that adaptive thresholds provide better results than fixed values.
///
/// # PDF Spec Reference
///
/// ISO 32000-1:2008, Section 9.4.4 NOTE 6:
/// "The identification of what constitutes a word is unrelated to how the text
/// happens to be grouped into show strings... text strings should be as long as possible."
/// Recover an honest inter-glyph gap for the space-insertion decision.
///
/// Per ISO 32000-1:2008 §9.4.4, the spacing between two glyphs is the
/// text-space displacement between their origins; a word space exists when
/// that displacement reaches the font's space advance. We measure it from
/// the bounding boxes (`raw_gap = next.x − prev.right_edge`).
///
/// When the previous span's font has no explicit `/Widths` array,
/// `FontInfo` substitutes a fixed fallback advance (~0.55 em) that
/// systematically OVER-reports proportional Latin glyphs. That inflates
/// `bbox.width`, pushing `prev.right_edge` past the real glyph end so it can
/// swallow a true word gap and drive `raw_gap` NEGATIVE — glyphs that do not
/// actually overlap appear to. Only in that overlap case do we
/// divide out the fallback inflation (0.55 em ÷ 0.45 em ≈ 1.22) to restore a
/// believable gap.
///
/// Crucially, the correction is applied ONLY when `raw_gap < 0`. When the
/// glyphs do not overlap (`raw_gap ≥ 0`) the layout is already honest
/// must not be second-guessed: inflating a non-overlapping gap manufactures
/// a phantom word space and splits single words that were positioned
/// edge-to-edge — e.g. a CamelCase brand "SalesForce" emitted as
/// "SalesF" + "orce" with `raw_gap == 0` would otherwise be torn into
/// "SalesF orce". (`bbox.width × (1 − 1/1.22)` is the algebraic form of
/// `next.x − (prev.x + width/1.22)` once `raw_gap` is substituted in.)
fn corrected_space_gap(
    raw_gap: f32,
    reliable_widths: bool,
    bbox_width: f32,
    text_empty: bool,
    position_magnitude: f32,
) -> f32 {
    // Two rounded edge coordinates can differ by a couple of ULPs even when
    // source glyph advances touch. Do not amplify that uncertainty into a word gap. ~keep
    let rounding_error = edge_rounding_error(position_magnitude);
    if !reliable_widths && raw_gap < -rounding_error && bbox_width > 0.0 && !text_empty {
        raw_gap + bbox_width * (1.0 - 1.0 / 1.22)
    } else {
        raw_gap
    }
}

/// Whether the text is one ligature code point of the Latin Ligatures block
/// (U+FB00..U+FB06), such as `ﬀ` or `ﬁ`. The space-emission heuristic inflates its
/// threshold at the boundary of such a run, because the small intra-word kerning
/// around the glyph would otherwise produce `di ff cult` for `difficult`.
///
/// The test reads the code point only. A ligature that the font decoded to letters
/// (`ff`, `fi`) is not recognised by its text, since real words contain those
/// letters; the decoder marks such a span with `TextSpan::ligature_glyph` and the
/// callers read that mark. A multi-character run that merely starts with a ligature
/// (`ﬂuid`) is a full word whose boundary with the previous span is a legitimate
/// space, so it returns false.
#[inline]
pub(crate) fn starts_with_agl_ligature(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|first| ('\u{FB00}'..='\u{FB06}').contains(&first) && chars.next().is_none())
}

/// Whether the text is the letters that one ligature code point of the Latin Ligatures block
/// (U+FB00..U+FB06) stands for under Unicode compatibility decomposition: `ff`, `fi`, `fl`, `ffi`,
/// `ffl` or `st`. A short word that a font draws as one glyph (`to`, `of`) is not a ligature.
pub(crate) fn is_ligature_expansion(text: &str) -> bool {
    use unicode_normalization::UnicodeNormalization;
    ('\u{FB00}'..='\u{FB06}').any(|ligature| ligature.nfkd().eq(text.chars()))
}

/// How much wider a gap must be to separate words when one side is a ligature glyph.
pub(crate) const LIGATURE_BOUNDARY_GAP_FACTOR: f32 = 1.5;

/// Whether the boundary between two adjacent runs touches a ligature glyph: the
/// following run is a bare ligature, or the preceding run ends in one.
/// `expanded_edge` is true when the preceding run ends in, or the following run is, a
/// ligature that the decoder expanded to letters (`TextSpan::ligature_glyph`).
#[inline]
pub(crate) fn is_ligature_boundary(preceding: &str, following: &str, expanded_edge: bool) -> bool {
    expanded_edge
        || starts_with_agl_ligature(following)
        || preceding
            .chars()
            .next_back()
            .is_some_and(|c| ('\u{FB00}'..='\u{FB06}').contains(&c))
}

/// detect monospace fonts by name.
/// Monospace fonts emit one show-text op per glyph with one-em
/// advance positioning, which triggers the proportional-font space-
/// emission heuristic to fire inside ordinary tokens. Bumping the
/// threshold for these fonts closes the `function add (a , b )` repro
/// for monospace-font code listings. Used by
/// [`should_insert_space`] to switch its `word_margin_ratio` to
/// `1.2` for monospace.
///
/// Names matched case-insensitively. Covers the major monospace
/// families on macOS / Linux / Windows + the pdfTeX-emitted
/// Computer Modern Typewriter (CMTT*) and Latin Modern Mono
/// (LMMono*) families that frequently appear in academic PDFs.
pub(crate) fn is_monospace_font(font_name: &str) -> bool {
    let lower = font_name.to_lowercase();
    // "Monotype" is a type-foundry name, not a monospace indicator. A bare substring
    // match on "mono" would otherwise misclassify script/display faces sold under that
    // foundry name (e.g. Monotype Corsiva) as monospace, so it is excluded explicitly
    // rather than folded into the marker list below. Genuinely monospace faces that
    // happen to be Monotype-branded (e.g. "Monotype Consolas") still match via their
    // own marker ("consolas") below, and ordinary "*mono*"-named families (PT Mono,
    // Roboto Mono, Nimbus Mono, DejaVu Sans Mono, Fira Mono, LMMono, ...) are unaffected
    // since none of them contain "monotype". ~keep
    if lower.contains("mono") && !lower.contains("monotype") {
        return true;
    }
    const MONO_MARKERS: &[&str] = &[
        "courier",
        "consolas",
        "menlo",
        "fira code", // does NOT match "Fira Sans" (proportional) ~keep
        "firacode",
        "source code",
        "sourcecode",
        "inconsolata",
        "cmtt", // pdfTeX Computer Modern Typewriter ~keep
        "texgyrecursor",
        "tex gyre cursor",
        "monaco",
        "lucidaconsole",
        "lucida console",
        "lucidasanstypewriter",
        "lucida sans typewriter",
        "letter gothic",
        "ocr ", // OCR-A, OCR-B ~keep
        "fixedsys",
        "terminal",
    ];
    MONO_MARKERS.iter().any(|m| lower.contains(m)) || is_ec_typewriter(&lower)
}

/// Whether `lower`, a lowercased base font name, is an EC typewriter face: cm-super's `SFTT1000`
/// or the EC fonts' `ECTT1000`, after an optional `ABCDEF+` subset tag. The prefix and the digit
/// after it are anchored, since `sftt` and `ectt` also occur inside words (`ProjectTitle`).
fn is_ec_typewriter(lower: &str) -> bool {
    let base = match lower.split_once('+') {
        Some((tag, base)) if tag.len() == 6 && tag.chars().all(|ch| ch.is_ascii_alphabetic()) => base,
        _ => lower,
    };
    ["sftt", "ectt"].iter().any(|family| {
        base.strip_prefix(family)
            .is_some_and(|size| size.starts_with(|ch: char| ch.is_ascii_digit()))
    })
}

/// True for codepoints in the main emoji / pictographic blocks.
///
/// Used only as a word-spacing hint — ISO 32000-1:2008 §9.10 leaves word
/// segmentation to the reader. Deliberately **excludes** arrows
/// (U+2190–U+21FF) and the math-operator blocks so symbolic/technical text is
/// unaffected; restricted to clearly pictographic ranges plus the VS16 emoji
/// presentation selector.
pub(crate) fn is_pictographic(c: char) -> bool {
    matches!(c as u32,
        0x1F300..=0x1FAFF   // Misc & Supplemental Symbols and Pictographs, Ext-A ~keep
        | 0x1F000..=0x1F0FF // Mahjong / Dominoes / Playing cards ~keep
        | 0x2600..=0x27BF   // Misc Symbols + Dingbats ~keep
        | 0xFE0F) // VS16 emoji presentation selector ~keep
}

/// Remove an ASCII space sitting directly between a CJK ideograph/kana and an
/// ASCII digit (either direction). In Chinese and Japanese an embedded number
/// attaches to the surrounding ideographs with no space (e.g. "公元前1000年",
/// "10,000年"); some producers — notably headless-browser print-to-PDF — emit a
/// stray space glyph at that script transition. CJK↔CJK and CJK↔letter spacing
/// is left untouched, so genuine word/term spacing is preserved.
///
/// Hangul is deliberately EXCLUDED: Korean, unlike Chinese/Japanese, is written
/// with inter-word spaces, so a space between a Korean syllable and a number is
/// a real word boundary (e.g. "14 예" = "14 cases", "7 예중") — stripping it
/// corrupts the text. Only the space-less scripts (CJK ideographs + kana) are
/// treated as number-adjacent.
pub(crate) fn strip_cjk_digit_boundary_spaces(text: &str) -> String {
    if !text.contains(' ') {
        return text.to_string();
    }
    let is_cjk = |c: char| {
        matches!(c as u32,
            0x3040..=0x30FF      // Hiragana + Katakana ~keep
            | 0x3400..=0x4DBF    // CJK Ext A ~keep
            | 0x4E00..=0x9FFF    // CJK Unified ~keep
            | 0x20000..=0x2A6DF  // CJK Ext B ~keep
            | 0xFF66..=0xFF9F    // Halfwidth Katakana ~keep
        )
    };
    let is_cjk_or_hangul = |c: char| {
        is_cjk(c)
            || matches!(c as u32,
                0xAC00..=0xD7A3   // Hangul syllables ~keep
                | 0x1100..=0x11FF // Hangul Jamo ~keep
                | 0x3130..=0x318F // Hangul Compatibility Jamo ~keep
            )
    };
    let is_hug_bracket = |c: char| matches!(c, '(' | ')' | '[' | ']' | '{' | '}');
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == ' ' && i > 0 && i + 1 < chars.len() {
            let (p, n) = (chars[i - 1], chars[i + 1]);
            if (is_cjk(p) && n.is_ascii_digit()) || (p.is_ascii_digit() && is_cjk(n)) {
                i += 1;
                continue;
            }
            if (is_cjk_or_hangul(p) && is_hug_bracket(n)) || (is_hug_bracket(p) && is_cjk_or_hangul(n)) {
                i += 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Remove an ASCII space that the geometric word-break heuristic injected inside
/// a prime-notation number, e.g. `0′′.28` → `0′′ .28` or `0′′. 28`.
///
/// Arc-second / arc-minute values attach their decimal fraction to the prime
/// without a break (`0′′.28`, `1′′.47`). A prime glyph's metric advance (w0,
/// ISO 32000-1 §9.4.4) is narrow relative to its inked form, so the gap to the
/// following `.NN` reads as wider than a space and the heuristic splits the
/// token. Two artifact positions are repaired:
///   • prime → `.`   (`′ .` → `′.`)
///   • `.` → digit, when the `.` directly follows a prime (`′. 2` → `′.2`)
///
/// Feet-and-inches like `5′ 6″` are left untouched: the space there sits between
/// a prime and a *digit* (not a `.`), which is a genuine measurement boundary.
pub(crate) fn strip_prime_decimal_boundary_spaces(text: &str) -> String {
    if !text.contains(' ') {
        return text.to_string();
    }
    let is_prime = |c: char| matches!(c, '\u{2032}' | '\u{2033}' | '\u{2034}');
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == ' ' && i > 0 && i + 1 < chars.len() {
            let (p, n) = (chars[i - 1], chars[i + 1]);
            if is_prime(p) && n == '.' {
                i += 1;
                continue;
            }
            if p == '.' && n.is_ascii_digit() && i >= 2 && is_prime(chars[i - 2]) {
                i += 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

struct SpaceBoundary<'a> {
    gap_pt: f32,
    font_size: f32,
    tj_offset_triggered: bool,
    prev_bbox: Option<&'a crate::geometry::Rect>,
    next_bbox: Option<&'a crate::geometry::Rect>,
    prev_font_size: f32,
    next_font_size: f32,
    ligature_edge: bool,
}

fn should_insert_space(
    preceding_text: &str,
    following_text: &str,
    font_name: &str,
    fonts: &std::collections::HashMap<String, std::sync::Arc<crate::fonts::FontInfo>>,
    config: &SpanMergingConfig,
    boundary: SpaceBoundary<'_>,
) -> SpaceDecision {
    let SpaceBoundary {
        gap_pt,
        font_size,
        tj_offset_triggered,
        prev_bbox,
        next_bbox,
        prev_font_size,
        next_font_size,
        ligature_edge,
    } = boundary;
    if has_boundary_space(preceding_text, following_text) {
        return SpaceDecision::no_space(SpaceSource::AlreadyPresent, 1.0);
    }

    if let (Some(pc), Some(nc)) = (preceding_text.chars().next_back(), following_text.chars().next()) {
        use crate::text::complex_script_detector::{detect_complex_script, is_complex_script_mark};
        if is_complex_script_mark(pc as u32) && detect_complex_script(nc as u32).is_some() {
            return SpaceDecision::no_space(SpaceSource::NoSpace, 0.9);
        }
    }

    if gap_pt >= 0.0
        && preceding_text.chars().next_back().is_some_and(is_pictographic)
        && following_text.chars().next().is_some_and(char::is_alphabetic)
    {
        return SpaceDecision::insert(SpaceSource::GeometricGap, 0.85);
    }

    // An opening bracket's side bearing is not a word gap: `(Continued)` is one token even when
    // the producer positions `(` and `Continued` as separate spans. ~keep
    if preceding_text
        .chars()
        .next_back()
        .is_some_and(|ch| matches!(ch, '(' | '[' | '{'))
        && following_text
            .chars()
            .next()
            .is_some_and(|ch| ch.is_alphanumeric() || ch == '\u{FFFD}')
    {
        return SpaceDecision::no_space(SpaceSource::NoSpace, 0.95);
    }

    if config.detect_email_patterns && is_email_context(preceding_text, following_text) {
        let geometric_threshold = if let Some(font_info) = fonts.get(font_name) {
            let space_width_units = font_info.get_space_glyph_width();
            let space_width_pt = (space_width_units / 1000.0) * font_size;
            let word_margin_ratio = 0.5;
            space_width_pt * word_margin_ratio
        } else {
            font_size * 0.25
        };

        let email_threshold = geometric_threshold * config.email_threshold_multiplier;

        if gap_pt > email_threshold {
            tracing::trace!(
                "Email context detected: gap={:.2}pt > {:.2}pt email threshold - inserting space",
                gap_pt,
                email_threshold
            );
            return SpaceDecision::insert(SpaceSource::GeometricGap, 0.85);
        }

        tracing::trace!(
            "Email context detected: gap={:.2}pt <= {:.2}pt email threshold - suppressing space",
            gap_pt,
            email_threshold
        );
        return SpaceDecision::no_space(SpaceSource::NoSpace, 1.0);
    }

    // Line Break Handling
    // ==============================================================================
    // Per ISO 32000-1:2008 Section 5.2 (geometric positioning):
    // Line breaks are detected using bbox Y-coordinates (vertical positioning).
    // Words split across lines need special handling:
    // - Soft hyphen breaks: Previous text ends with '-' → NO space (word continuation)
    // - Hard line breaks: Normal breaks → INSERT space (new word on next line)
    //
    // Spec Reference: Section 5.2 states coordinates are in user space units.
    // Font size is used as reference for vertical gap detection threshold. ~keep

    if let (Some(prev_box), Some(next_box)) = (prev_bbox, next_bbox) {
        // Calculate vertical positioning for line break detection.
        // Use Y-coordinate difference (not bottom-to-top gap) to detect actual line breaks.
        // Two spans on the same line have nearly identical Y positions regardless of height. ~keep
        let y_diff = (prev_box.y - next_box.y).abs();

        // Line break threshold: if Y positions differ by more than 0.5× font size ~keep
        let line_break_threshold = font_size * 0.5;
        let is_line_break = y_diff > line_break_threshold;

        if is_line_break {
            let same_column = (prev_box.left() - next_box.left()).abs() < (font_size * 2.0);

            if same_column {
                tracing::trace!(
                    "Detected line break: y_diff={:.2}pt > {:.2}pt threshold, same_column=true",
                    y_diff,
                    line_break_threshold
                );

                if preceding_text.ends_with('-') {
                    tracing::trace!(
                        "Soft hyphen detected: '{}' ends with '-', suppressing space insertion",
                        preceding_text
                    );
                    return SpaceDecision::no_space(SpaceSource::NoSpace, 1.0);
                } else {
                    tracing::trace!("Hard line break detected: inserting space for word continuation");
                    return SpaceDecision::insert(SpaceSource::GeometricGap, 0.9);
                }
            }
        }
    }

    if config.detect_citation_markers
        && is_citation_context(prev_bbox, next_bbox, font_size, prev_font_size, next_font_size)
    {
        // For citations, use single-signal detection (don't require consensus)
        // Compute geometric threshold for citation context ~keep
        let citation_geometric_threshold = if let Some(font_info) = fonts.get(font_name) {
            let space_width_units = font_info.get_space_glyph_width();
            let space_width_pt = (space_width_units / 1000.0) * font_size;
            space_width_pt * 0.5
        } else {
            font_size * 0.25
        };

        if tj_offset_triggered || gap_pt > citation_geometric_threshold {
            tracing::trace!(
                "Citation context detected: using relaxed spacing rules (gap={:.2}pt, tj={})",
                gap_pt,
                tj_offset_triggered
            );
            return SpaceDecision::insert(SpaceSource::TjOffset, 0.90);
        }
    }

    // Consensus-Based Spacing Logic
    // ==============================================================================
    // Per ISO 32000-1:2008 Section 9.4.4 and 9.10:
    // "Determining word boundaries is not specified by PDF."
    // TJ offsets are typographic hints only, not definitive word boundaries.
    //
    // Solution: Require CONSENSUS between multiple PDF-spec-defined signals:
    // - TJ offset signal (explicit typography positioning)
    // - Geometric signal (bounding box analysis)
    // - Strong geometric signal alone is sufficient (gap > 2× threshold) ~keep

    // Rule 1: TJ Offset Signal (Section 9.4.3) - PDF-spec explicit signal
    // Calculate font-aware geometric threshold for consensus checking ~keep
    let geometric_threshold = if let Some(font_info) = fonts.get(font_name) {
        let space_width_units = font_info.get_space_glyph_width(); // in 1000ths of em ~keep
        let space_width_pt = (space_width_units / 1000.0) * font_size;
        // monospace fonts emit one show-text
        // op per glyph at one-em-advance positioning, so the gap
        // between glyphs in normal tokens briefly exceeds the
        // proportional-font threshold. Use a 1.2× ratio for monospace
        // so spurious spaces around punctuation in code listings
        // (`function add (a , b )` → `function add(a, b)`) don't fire. ~keep
        let mut word_margin_ratio = if is_monospace_font(font_name) {
            1.2
        } else {
            0.5 // 50% of space width (proportional default) ~keep
        };
        // when prev_font_size
        // next_font_size differ significantly, we're at a font-run
        // boundary (italic → roman, bold → regular, or a font-family
        // switch). PdfTeX-typeset titles like
        // `Astronomy & Astrophysicsmanuscript no.` exhibit this when
        // the writer doesn't emit an explicit space-glyph at the font
        // switch. Reduce the threshold by 30% at boundaries so a
        // smaller gap suffices to trigger space insertion. The full
        // fix (font-name plumbing for italic→roman within same size)
        // is tracked in — many italic transitions
        // share font_size, so this only catches the size-changing
        // subset. ~keep
        if (prev_font_size - next_font_size).abs() > 0.5 {
            word_margin_ratio *= 0.7;
        }
        let threshold = space_width_pt * word_margin_ratio;

        tracing::trace!(
            "Font-aware spacing for '{}' @ {:.1}pt: space_width={:.1}pt, threshold={:.1}pt (mono={})",
            font_name,
            font_size,
            space_width_pt,
            threshold,
            is_monospace_font(font_name),
        );

        threshold
    } else {
        tracing::trace!(
            "Font '{}' not found in font map, using default 0.25em threshold for {:.1}pt",
            font_name,
            font_size
        );
        font_size * 0.25
    };

    // The small kerning gap around a ligature glyph is an intra-word position artefact
    // of pdfTeX-style ligature emission, not a word boundary (`di ff cult`). ~keep
    let geometric_threshold = if is_ligature_boundary(preceding_text, following_text, ligature_edge) {
        geometric_threshold * LIGATURE_BOUNDARY_GAP_FACTOR
    } else {
        geometric_threshold
    };

    let geometric_suggests_space = gap_pt > geometric_threshold;

    // Intra-word kerning guard (letter-letter branch).
    //
    // On TJ-heavy producers (LaTeX, MS Word → PDF) the Primary
    // word-boundary detector hands `should_insert_space` two adjacent
    // clusters like "cha"→"nge", "diffe"→"rent", "equivalen"→"t"
    // whose gap sits just above `geometric_threshold` (= 0.5 ×
    // space-glyph width) but well below a real word gap. The
    // consensus rule below would then emit a spurious space mid-word.
    // Real word gaps in real producers reach one full space-glyph
    // width or sit next to punctuation/digits, both of which fall
    // through this guard.
    //
    // The guard fires regardless of `tj_offset_triggered` because the
    // gap can also be geometric-only (when WordBoundaryDetector splits
    // the cluster but no explicit TJ offset crossed the threshold).
    // See the sibling guard in `process_tj_array_tiebreaker` for the
    // upstream space-as-span insertion path.
    //
    // Ceiling = 1.5 × `geometric_threshold` (= 0.75 × space-glyph width,
    // ≈ 0.2 em for a typical 0.25-em space). Inter-letter kerning is a
    // property of font size — realistic microtype / Word letter-spacing
    // is a few percent of the em and sits just above the 0.5-space-width
    // threshold, never far beyond it. The previous 2.4× ceiling
    // (≈ 1.2 × a full space-glyph advance, ≈ 0.33 em for Helvetica) was
    // far wider than any real kerning and swallowed genuine *tight* word
    // gaps between lowercase words — the dominant cause of
    // "MasterofScience" / "Resultsdriven" gluing on resume-style PDFs
    // that position words via small Td offsets. 1.5× still clears
    // worst-case ~0.19-em intra-word kerning (including the ~0.15-em
    // LaTeX/microtype letter-spacing case) while letting a
    // 0.2-em-and-wider word gap through to the consensus path — the same
    // ~0.18-0.2-em word-break point PyMuPDF / poppler use. Gaps in the
    // overlap zone (wide letter-tracking in titles, ~0.28 em) are not
    // separable from real word gaps by magnitude alone and fall through.
    //
    // Only fires when the font is available so the threshold is
    // computed from the font's own space-glyph advance — the no-font
    // fallback (`font_size * 0.25`) is a wider, deliberately
    // conservative value that already separates real word gaps from
    // kerning at the consensus level. ~keep
    let kerning_guard_threshold = if fonts.contains_key(font_name) {
        Some(geometric_threshold * 1.5)
    } else {
        None
    };
    if let Some(thr) = kerning_guard_threshold
        && gap_pt < thr
    {
        let prev_last = preceding_text.chars().last();
        let next_first = following_text.chars().next();
        if let (Some(pc), Some(nc)) = (prev_last, next_first) {
            // Use is_lowercase on both sides: LaTeX/microtype intra-word kerning
            // occurs within lowercase letter runs. Real word boundaries in
            // professional PDFs frequently involve uppercase letters (headings,
            // abbreviations, proper nouns) — those fall through to the consensus
            // path, avoiding word-gluing like "APPENDIXA" or "OLIVERA.". ~keep
            if pc.is_lowercase() && nc.is_lowercase() {
                tracing::trace!(
                    "intra-word kerning guard: suppressing space between '{pc}' and '{nc}' (gap={gap_pt:.2}pt < {thr:.2}pt, threshold = 0.75× space-glyph width)"
                );
                return SpaceDecision::no_space(SpaceSource::IntraWordKerning, 0.9);
            }
        }
    }

    if tj_offset_triggered && geometric_suggests_space {
        tracing::trace!(
            "Space decision: CONSENSUS - both TJ and geometric signals triggered (gap={:.2}pt > {:.2}pt) - inserting space",
            gap_pt,
            geometric_threshold
        );
        return SpaceDecision::insert(SpaceSource::TjOffset, 1.0);
    }

    // TJ offset with relaxed geometric confirmation
    // In tight typesetting (e.g., LaTeX academic papers), word gaps are narrower than
    // the standard 50% space-width threshold. When the PDF producer explicitly encoded
    // a TJ offset, accept a lower geometric bar (25% of space width). ~keep
    if tj_offset_triggered && gap_pt > geometric_threshold * 0.5 {
        tracing::trace!(
            "Space decision: TJ + relaxed geometric (gap={:.2}pt > {:.2}pt relaxed threshold) - inserting space",
            gap_pt,
            geometric_threshold * 0.5
        );
        return SpaceDecision::insert(SpaceSource::TjOffset, 0.9);
    }

    // WordBoundaryDetector tiebreaker when TJ and geometric signals conflict
    // Per ISO 32000-1:2008 Section 9.4.4, use multiple signals to determine word boundaries ~keep
    if tj_offset_triggered != geometric_suggests_space
        && let (Some(prev_box), Some(next_box)) = (prev_bbox, next_bbox)
    {
        let (characters, context) = build_boundary_characters(
            preceding_text,
            following_text,
            prev_box,
            next_box,
            font_size,
            tj_offset_triggered,
        );

        // Use WordBoundaryDetector with geometric gap ratio matching our threshold
        // OPTIMIZATION: Detect document script profile to skip unnecessary detectors ~keep
        let script = DocumentScript::detect_from_characters(&characters);
        let detector = WordBoundaryDetector::new()
            .with_document_script(script)
            .with_geometric_gap_ratio(0.5);
        let boundaries = detector.detect_word_boundaries(&characters, &context);

        if !boundaries.is_empty() {
            tracing::trace!(
                "Space decision: WordBoundaryDetector resolved conflict (TJ={}, geo={}) - inserting space",
                tj_offset_triggered,
                geometric_suggests_space
            );
            return SpaceDecision::insert(SpaceSource::WordBoundaryAnalysis, 0.85);
        }
    }

    // Strong geometric signal alone.
    //
    // `geometric_threshold` is already `space_width_pt * 0.5`. A gap that
    // clears this threshold is >= 50 % of the font's own space-glyph
    // advance, which is what pdfium (Chrome/pypdfium2) uses as the
    // word-break heuristic in its default text-extraction path —
    // the reason xberg-native-pdf was glueing adjacent words like
    // "atBirmingham", "LIFESCIENCESRESEARCH", "STATIONFREEDOM",
    // "proteincrystals" before this change. The previous 2× multiplier
    // required gaps >= 100 % of a full space glyph, which is stricter
    // than the gaps modern tightly-kerned typesetters emit between
    // real words (often 60-80 % of a space glyph).
    //
    // Intra-word kerning and letter-spacing adjustments are well below
    // 50 % of a space glyph (typically under 5 % of font-size), so
    // lowering this threshold does not produce false word breaks
    // inside words. Pure digit-digit sequences are separately protected
    // in the value/token branch below via `digit_digit_gap_ok`.
    //
    // A corpus-wide measurement motivated this change (NASA Apollo 11
    // jaccard 0.449 → target >= 0.90 vs pypdfium2 on a 60-PDF regression
    // corpus). ~keep
    if gap_pt > geometric_threshold {
        tracing::trace!(
            "Space decision: STRONG GEOMETRIC - gap={:.2}pt > {:.2}pt threshold - inserting space",
            gap_pt,
            geometric_threshold
        );
        return SpaceDecision::insert(SpaceSource::GeometricGap, 0.95);
    }

    // Separate token detection: when two spans have a positive gap and look like
    // distinct values (not fragments of the same word), insert a space.
    //
    // This catches adjacent table cell values like "$0.00" "$0.00" that have small
    // gaps (1-2pt) which fall below the standard geometric threshold but are clearly
    // separate tokens. Word fragments within the same word have zero or near-zero
    // gaps; any meaningful positive gap between non-fragment tokens indicates a
    // word boundary.
    //
    // Heuristic: gap > 0 AND spans look like separate tokens based on boundary characters.
    // Use near-zero threshold for currency boundaries (any positive gap = separate) ~keep
    let min_token_gap = 0.01; // Essentially any positive gap triggers token check ~keep
    if gap_pt > min_token_gap {
        let prev_last = preceding_text.chars().last();
        let next_first = following_text.chars().next();

        if let (Some(pc), Some(nc)) = (prev_last, next_first) {
            // Separate value tokens: digit/currency/punctuation boundaries that
            // indicate two distinct values rather than fragments of one word.
            // Examples: "$0.00" + "$0.00", "100" + "200", "Subtotal" + "$500.00" ~keep
            let prev_is_value_end = pc.is_ascii_digit() || pc == '%' || pc == ')' || pc == ']';

            // Pure digit→digit boundaries require a larger gap than the
            // global `min_token_gap`: a long number emitted as multiple
            // spans (e.g. due to glyph-level kerning or TJ positioning
            // rounding) can have a tiny positive gap between adjacent
            // digit spans, which must NOT become "123 456". Anything less
            // than half the font-aware geometric threshold is treated as
            // intra-number kerning, not a token boundary. ~keep
            let digit_digit = nc.is_ascii_digit() && pc.is_ascii_digit();
            let digit_digit_gap_ok = !digit_digit || gap_pt > geometric_threshold * 0.5;

            let next_is_value_start = nc == '$'
                || nc == '('
                || nc == '['
                || (nc == '-' && following_text.len() > 1)
                || (nc.is_ascii_digit() && prev_is_value_end && digit_digit_gap_ok);

            let text_then_currency =
                (pc.is_ascii_alphabetic() || pc.is_ascii_digit()) && (nc == '$' || nc == '€' || nc == '£');

            if (prev_is_value_end && next_is_value_start) || text_then_currency {
                tracing::trace!(
                    "Space decision: SEPARATE VALUES - gap={:.2}pt > {:.2}pt min, prev='{}', next='{}' - inserting space",
                    gap_pt,
                    min_token_gap,
                    crate::utils::safe_suffix(preceding_text, 5),
                    crate::utils::safe_prefix(following_text, 5),
                );
                return SpaceDecision::insert(SpaceSource::GeometricGap, 0.85);
            }
        }
    }

    // Default: No space
    // Per ISO 32000-1:2008 Section 9.10, when PDF doesn't encode a clear word boundary,
    // we cannot reliably recover it. Requiring consensus prevents false positives in justified text.
    // ~keep
    tracing::trace!(
        "Space decision: Insufficient consensus (TJ={}, gap={:.2}pt <= {:.2}pt) - no space",
        tj_offset_triggered,
        gap_pt,
        geometric_threshold
    );
    SpaceDecision::no_space(SpaceSource::NoSpace, 1.0)
}

/// Check if a boundary between spans already has whitespace.
///
/// Returns true if:
/// - The preceding text ends with whitespace, OR
/// - The following text starts with whitespace
///
/// This prevents double-spacing when text already contains space characters.
fn has_boundary_space(preceding: &str, following: &str) -> bool {
    // Use ends_with/starts_with patterns instead of .chars().last() to avoid
    // O(n) iteration over the entire accumulated text ~keep
    let has_trailing_space = preceding.ends_with(|c: char| c.is_whitespace());
    let has_leading_space = following.starts_with(|c: char| c.is_whitespace());

    has_trailing_space || has_leading_space
}

/// Build CharacterInfo for word boundary analysis between two text segments.
///
/// Creates minimal character info for the last character of the preceding text
/// and the first character of the following text. This allows WordBoundaryDetector
/// to determine if a word boundary exists between two spans.
///
/// Per ISO 32000-1:2008 Section 9.4.4, word boundaries can be identified through:
/// - TJ array offsets (passed via tj_offset_triggered)
/// - Geometric gaps between glyphs (calculated from bbox positions)
/// - Space characters in the text stream
/// - CJK character transitions
fn build_boundary_characters(
    prev_text: &str,
    next_text: &str,
    prev_bbox: &Rect,
    next_bbox: &Rect,
    font_size: f32,
    tj_offset_triggered: bool,
) -> (Vec<CharacterInfo>, BoundaryContext) {
    let prev_last_char = prev_text.chars().last().unwrap_or(' ');
    let next_first_char = next_text.chars().next().unwrap_or(' ');

    // Estimate character widths from bbox and character count
    // Use byte length as fast O(1) approximation (accurate for ASCII, close for UTF-8)
    // to avoid O(n) char counting on the accumulated merge text ~keep
    let prev_char_count = prev_text.len().max(1) as f32;
    let prev_char_width = prev_bbox.width / prev_char_count;
    let prev_last_x = prev_bbox.x + prev_bbox.width - prev_char_width;

    let next_char_count = next_text.len().max(1) as f32;
    let next_char_width = next_bbox.width / next_char_count;

    let characters = vec![
        CharacterInfo {
            code: prev_last_char as u32,
            glyph_id: None,
            width: prev_char_width,
            x_position: prev_last_x,
            // Convert TJ trigger to offset value: -200 indicates word boundary ~keep
            tj_offset: if tj_offset_triggered { Some(-200) } else { None },
            font_size,
            is_ligature: false, // Not relevant for tiebreaker mode ~keep
            original_ligature: None,
            protected_from_split: false,
        },
        CharacterInfo {
            code: next_first_char as u32,
            glyph_id: None,
            width: next_char_width,
            x_position: next_bbox.x,
            tj_offset: None,
            font_size,
            is_ligature: false, // Not relevant for tiebreaker mode ~keep
            original_ligature: None,
            protected_from_split: false,
        },
    ];

    let context = BoundaryContext {
        font_size,
        horizontal_scaling: 100.0, // Default; actual value not available at span level ~keep
        word_spacing: 0.0,
        char_spacing: 0.0,
    };

    (characters, context)
}

/// Check if surrounding text forms an email-like pattern.
/// Per PDF spec, uses only extracted text pattern matching.
///
/// Patterns detected:
/// - "user@outlook" + "." + "com" (space before TLD)
/// - "user@" + "domain.com" (space after @)
fn is_email_context(preceding_text: &str, following_text: &str) -> bool {
    // Only check the last ~64 bytes for email patterns to avoid O(n) scan
    // of the entire accumulated text (which would cause O(n²) in merge loop) ~keep
    let prev_start = preceding_text.len().saturating_sub(64);
    // Round up to the next UTF-8 char boundary. `str::ceil_char_boundary`
    // would do this in one line but it's only stable since Rust 1.91,
    // above our MSRV (1.88 — pinned by transitive deps). ~keep
    let prev_start = {
        let mut i = prev_start;
        while i < preceding_text.len() && !preceding_text.is_char_boundary(i) {
            i += 1;
        }
        i
    };
    let prev = preceding_text[prev_start..].trim_end();
    let next = following_text.trim_start();

    if prev.contains('@') {
        let after_at = prev.split('@').next_back().unwrap_or("");

        if !after_at.is_empty() && next.starts_with('.') {
            return true;
        }

        if after_at.ends_with('.') && next.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            return true;
        }
    }

    prev.ends_with('@') && next.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
}

/// Detect if bounding boxes indicate citation marker context.
/// Per PDF spec Section 9.3, citation markers have distinct visual properties:
/// - Smaller font size (typically 50-75% of body text)
/// - Raised position (superscript)
fn is_citation_context(
    prev_bbox: Option<&crate::geometry::Rect>,
    next_bbox: Option<&crate::geometry::Rect>,
    current_font_size: f32,
    prev_font_size: f32,
    next_font_size: f32,
) -> bool {
    let prev_ratio = prev_font_size / current_font_size;
    let next_ratio = next_font_size / current_font_size;

    // Superscript range: 50-75% of body text size ~keep
    const SUPERSCRIPT_MIN: f32 = 0.5;
    const SUPERSCRIPT_MAX: f32 = 0.75;

    let prev_is_superscript = (SUPERSCRIPT_MIN..=SUPERSCRIPT_MAX).contains(&prev_ratio);
    let next_is_superscript = (SUPERSCRIPT_MIN..=SUPERSCRIPT_MAX).contains(&next_ratio);

    if let (Some(prev_box), Some(next_box)) = (prev_bbox, next_bbox) {
        let vertical_offset = (prev_box.y - next_box.y).abs();
        let is_raised = vertical_offset > (current_font_size * 0.2);

        if (prev_is_superscript || next_is_superscript) && is_raised {
            return true;
        }
    }

    prev_is_superscript || next_is_superscript
}

/// Buffer for accumulating text from TJ array elements into a single span.
///
/// Per PDF Spec ISO 32000-1:2008, Section 9.4.4 NOTE 6:
/// "The performance of text searching (and other text extraction operations) is
/// significantly better if the text strings are as long as possible."
///
/// This buffer accumulates consecutive string elements from TJ arrays into
/// a single logical text span, only breaking on explicit word boundaries.
#[derive(Debug)]
struct TjBuffer {
    cmsy_v_slot: bool,
    form_glyph_source: Option<placed_paint::FormGlyphSource>,
    /// Accumulated Unicode text
    unicode: String,
    /// Byte offsets in `unicode` of spaces synthesized from positioning rather than decoded.
    inferred_space_offsets: Vec<usize>,
    /// Text matrix at the start of this buffer
    start_matrix: Matrix,
    /// Font name when buffer started
    font_name: Option<String>,
    /// Fill color RGB when buffer started
    fill_color_rgb: (f32, f32, f32),
    /// Whether the fill was the default black of its colour space when the buffer started
    fill_default_black: bool,
    /// The characters at which the fill changed after the buffer started: the character index, the
    /// colour and whether it is the default black. Empty unless the caller reads styles.
    fill_marks: Vec<(usize, (f32, f32, f32), bool)>,
    /// Character spacing (Tc) when buffer started
    char_space: f32,
    /// Word spacing (Tw) when buffer started
    word_space: f32,
    /// Horizontal scaling (Th) when buffer started
    horizontal_scaling: f32,
    /// MCID when buffer started
    mcid: Option<u32>,
    /// Accumulated width from advance_position_for_string calls.
    /// Avoids redundant per-byte width recalculation in flush.
    accumulated_width: f32,
    /// Cached font reference — avoids per-Tj HashMap lookup in append.
    /// Set once at buffer creation, never changes (font change flushes buffer).
    cached_font: Option<Arc<FontInfo>>,
    unmapped_type3: bool,
    /// Pre-computed effective font size (T_m × CTM scaling × font_size).
    /// Computed once at buffer creation to avoid matrix multiply + sqrt per flush.
    effective_font_size: f32,
    /// Pre-computed font weight from cached font reference.
    font_weight: FontWeight,
    /// Pre-computed italic flag from cached font reference.
    is_italic: bool,
    /// Whether the font is monospaced (from FixedPitch flag or name heuristic).
    is_monospace: bool,
    /// Per-character advance widths in text-space units (before user_h_scale).
    char_widths: Vec<f32>,
    /// The `TJ` offsets folded into the last of `char_widths`, and the count of widths then.
    trailing_offset: (usize, f32),
    /// Per-character glyph widths without `Tc`, `Tw` or `TJ` adjustments, in the same units.
    glyph_widths: Vec<f32>,
    /// Pre-computed user-space position (CTM applied to text matrix origin).
    /// Avoids two transform_point calls per flush.
    user_pos_x: f32,
    user_pos_y: f32,
    /// Pre-computed horizontal scale factor (T_m × CTM).
    /// Used to convert accumulated_width from text space to user space for bbox.
    user_h_scale: f32,
    /// `Tm × CTM` at the start of the run, for where its glyphs lie on the page.
    rendering: Matrix,
    /// Page-space image of the text-space y unit vector under `Tm × CTM`.
    /// A vertical-writing run advances along this axis with `accumulated_width`
    /// (ISO 32000-1 §9.4.4), so its bbox must be built from this image instead
    /// of the horizontal x-axis scale. ~keep
    user_v_axis: (f32, f32),
    /// Page-space across-line vector of a vertical-writing run: the text-space
    /// x em extent mapped by `Tm × CTM`, including the horizontal scaling `Tz`.
    /// A collapsed x axis gives `(0, 0)`, not an invented width. ~keep
    user_across: (f32, f32),
    /// The run keeps a horizontal baseline and slants its glyphs (see `Matrix::shears_upright_run`).
    sheared: bool,
    /// Display rotation of this run in degrees, snapped to a quadrant when near
    /// one; `0.0` for ordinary horizontal text (see `snap_run_rotation`).
    rotation_degrees: f32,
    /// Negative determinant of the composed matrix — mirrored text (see
    /// `run_is_mirrored`), carried onto the emitted span so `page_bbox`
    /// reflects rather than rotates its across-axis.
    mirrored: bool,
    /// Writing mode (0 = horizontal, 1 = vertical) captured from the
    /// graphics state when the buffer started, so each emitted span
    /// carries the wmode it was rendered under. A font change flushes the
    /// buffer, so a single buffer never spans mixed writing modes.
    wmode: u8,
    /// Baseline shift as a ratio of font size (`Ts ÷ Tf size`, ISO 32000-1
    /// §9.3.7), captured from the graphics state when the buffer started.
    /// `> 0` superscript, `< 0` subscript, `0.0` on-baseline. Stored as a
    /// ratio so it is text/CTM-scale-independent and directly comparable to a
    /// font-size fraction by the sub/superscript rejoin.
    text_rise: f32,
    /// Text render mode (`Tr`, ISO 32000-1 §9.3.6), captured from the
    /// graphics state when the buffer started. `3`/`7` (invisible — neither
    /// filled nor stroked) means this run has no rendering-correctness
    /// pressure: an OCR-sandwich producer has no visual reason to mirror
    /// already-logical RTL glyph positions the way a *visible*-text
    /// producer would, so the geometric visual/logical detector's ascending-
    /// x signal is uninformative here — see `bidi::apply_rtl_verdict`.
    render_mode: u8,
    /// Whether the run is white text ([`paints_invisible_text`]).
    invisible: bool,
    /// How far, in text-space units, the pen sits left of the right edge of the last glyph
    /// because a `TJ` offset pulled it back. A glyph that starts here has no room of its own.
    pullback: f32,
    /// The pen and the end of the own width of the last visible glyph, in the text-space units of
    /// `accumulated_width`. Read by `note_ink` to see the room before the next glyph.
    last_ink: Option<(f32, f32)>,
    /// The rooms the pen left free between visible glyphs of a run with `Tc` spacing: the pen of the
    /// glyph before, the end of its own width and the pen of the glyph after, in the same units.
    /// Read by `user_ink_rooms`.
    rooms: Vec<(f32, f32, f32)>,
    /// Set by a `Tm` after which a place in the widths can name another pair of glyphs than the one
    /// the pen drew: it set the pen back, or it restated the run under a stretched matrix. `note_ink`
    /// notes no room from then on.
    rooms_closed: bool,
    /// The width before the first continuing `Tm` since the last visible glyph.
    width_before_tms: Option<f32>,
    /// Whether the last glyph stood for more than one letter (a ligature). Only such a glyph has a
    /// box that a space can start inside of.
    ligature_tail: bool,
    /// Whether this run starts where the previous `TJ` array left the pen (see [`PenSeam`]). The span
    /// it flushes to is recorded in `TextExtractor::pen_continuations`.
    pen_continuation: bool,
    /// The length of `unicode` after its first decode when that decode was one character code that
    /// the font expanded to a ligature's letters, else 0. The buffer is a lone ligature while its
    /// length still equals this: any later text ends the mark. Read by `is_lone_ligature`.
    ligature_len: usize,
    /// Set by a `Tm` that continues the run past its last glyph: the length of `unicode` and the width
    /// the run had before it. Read by `ends_at_continuing_tm`; `add_width` ends it.
    tm_extension: Option<TmExtension>,
    /// Where the run's visible glyphs lie along its pen, in the text-space units of
    /// `accumulated_width`. Read by `user_ink_range`.
    ink: PenInk,
    /// How many `Tm` jumps continued the run, and the sum of their gaps past the pen, in the text-space
    /// units of `accumulated_width`. Read by `tm_parts_words`. ~keep
    tm_jumps: u32,
    tm_gap_sum: f32,
    /// Character spacing after the previous glyph of this run, used to see a tracking word gap (#4004).
    last_glyph_tracking: Option<GlyphTracking>,
    /// The spacing that `take_back_unshown_tracking` took back, until a show after it draws something.
    taken_back_tracking: Option<GlyphTracking>,
    /// One mark for each continuing `Tm`, read at flush by `drop_redrawn_draws`.
    draws: Vec<redraw::DrawMark>,
    /// A matrix that restates the run's unit (GH#2664) makes the marks unreadable.
    draws_ruled_out: bool,
}

/// Character spacing (`Tc`) after one glyph of a run, in em and in the run's text-space units, and
/// whether that glyph opens a two-letter show after differently tracked text (#4004). ~keep
#[derive(Clone, Copy, Debug)]
struct GlyphTracking {
    em: f32,
    advance: f32,
    /// The letters that the glyph stands for, each with an equal share of its width and of `advance`.
    letters: usize,
    two_letter_show_start: bool,
}

impl GlyphTracking {
    /// The spacing `em` after a glyph that leaves no room to split at. ~keep
    fn untracked(em: f32) -> Self {
        Self {
            em,
            advance: 0.0,
            letters: 1,
            two_letter_show_start: false,
        }
    }
}

/// Where the last flushed run ended and the character spacing after its last glyph, so that a run that
/// continues its word can compare its own spacing with it (#6194). The matrix is read under the CTM the
/// run was drawn under, as `drawn_end` is. ~keep
#[derive(Clone, Debug)]
struct TrackingSeam {
    start_matrix: Matrix,
    /// The end of the last glyph's own width, from `start_matrix` in text-space units.
    ink_end: f32,
    /// The horizontal em of the run in user space.
    em: f32,
    /// The spacing to compare with, in em, for a run that starts at `ink_end`.
    tracking_em: f32,
    /// The text rise of the run, in em.
    text_rise: f32,
    /// The word-gap-wide spacing after the last glyph in text-space units, else 0. A run that starts at
    /// `ink_end` shows that the page has no gap there.
    unshown: f32,
    /// The letters that the last glyph stands for.
    letters: usize,
    /// The sequence of the span the run flushed to.
    sequence: usize,
    font_name: Option<String>,
}

/// The pen range of a run's visible glyphs: none drawn yet, the range from the first one's origin to
/// the end of the last one's own width, or not known because a glyph was shown on a path that does
/// not measure it. ~keep
#[derive(Clone, Copy, Debug, PartialEq)]
enum PenInk {
    Blank,
    Spans(f32, f32),
    Unknown,
}

/// The pen move of a `Tm` that continues a run, kept until the next show that moves the pen. A show
/// adds its width through `add_width`, which ends the record, text or not: a later show inside an
/// `ActualText` scope and a glyph with no text end it as a glyph with text does; an empty show does
/// not. A `Tm` that restates the run under a new horizontal scale rescales it; a `TJ` lead that marks
/// the gap clears it. ~keep
#[derive(Clone, Copy, Debug)]
struct TmExtension {
    text_len: usize,
    width_before: f32,
}

/// The seam between a `TJ` array and the text after it, kept for one operator only (GH#2664).
///
/// A producer that marks its word spaces with `TJ` offsets writes a long line as several arrays, each
/// placed by a `Td` with no line move back to the pen the previous array left. The merge would read
/// that seam through the fallback-width correction and tear the word. The `TJ` arm sets
/// `TjArrayEnd` when the array flushed a word boundary and the font gives its glyph widths; the
/// `Td` or `TD` arm with `ty == 0` turns it into `ContinuesPen`; the next `TJ` arm consumes it. Any
/// other operator in between drops it, so a `BT`, a `Tj` or a line move ends the chain. ~keep
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PenSeam {
    TjArrayEnd,
    ContinuesPen,
}

/// The identity of a span before the merge: its sequence number and the bits of its x and y coordinates.
///
/// Cached Forms rebase the sequence in this key along with the span. The script snap moves the mark
/// of a span it rewrites to the span's snapped y. ~keep
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SpanKey {
    sequence: usize,
    x_bits: u32,
    y_bits: u32,
}

impl SpanKey {
    fn at(sequence: usize, x: f32, y: f32) -> Self {
        SpanKey {
            sequence,
            x_bits: x.to_bits(),
            y_bits: y.to_bits(),
        }
    }

    pub(crate) fn shift_sequence(self, from: usize, to: usize) -> Self {
        Self {
            sequence: self.sequence - from + to,
            ..self
        }
    }

    fn of(span: &TextSpan) -> Self {
        Self::at(span.sequence, span.bbox.x, span.bbox.y)
    }
}

/// How far two rounded edge coordinates of size `coordinate` can differ when the source glyph
/// advances touch: two ULPs at that magnitude. Gaps inside this error are no gap at all. ~keep
fn edge_rounding_error(coordinate: f32) -> f32 {
    const EDGE_ROUNDING_ULPS: f32 = 2.0;
    let coordinate = coordinate.abs();
    EDGE_ROUNDING_ULPS * (coordinate.next_up() - coordinate)
}

/// The share of a space glyph that must lie inside the previous glyph's box before the space
/// takes no room. The value is chosen, not measured: a producer that joins a ligature pulls the pen
/// back by the whole space, and a pull-back of half the space leaves a word gap. Tests pin 60% (kept)
/// and 96% (dropped). ~keep
const ROOMLESS_SPACE_OVERLAP: f32 = 0.9;

/// The share of the last glyph's width that a continuing `Tm` may set the pen back without ending
/// the room notes of the run. ~keep
const SET_BACK_SLACK: f32 = 0.05;

/// Narrowest positive `Tc`, in em, that a word gap between two simple-font glyphs can be (#4004). ~keep
const TRACKING_WORD_GAP_EM: f32 = 0.25;

/// Difference in `Tc`, in em, above which two glyphs count as differently tracked (#4004). ~keep
const TRACKING_CHANGE_EM: f32 = 0.01;

/// How far from the end of the run before, in em, a run can start and still continue its word (#6194).
/// The value is chosen, not measured: it allows for kerning and rounded coordinates and stays under a
/// narrow word space. ~keep
const TRACKING_SEAM_EM: f32 = 0.1;

/// The share of a glyph's character spacing by which the pen after it may differ from the end of its
/// own width plus that spacing, for the pen to be that glyph's (#6194). ~keep
const TRACKING_PEN_SLACK: f32 = 0.01;

/// `char_space` in em, or `None` when the font size gives no usable em. ~keep
fn tracking_em(char_space: f32, font_size: f32) -> Option<f32> {
    if font_size <= 0.0 || !char_space.is_finite() {
        return None;
    }
    let em = char_space / font_size;
    em.is_finite().then_some(em)
}

/// The text rise (`Ts`) in em, or 0 when the font size gives no usable em. ~keep
fn text_rise_em(state: &crate::content::graphics_state::GraphicsState) -> f32 {
    if state.font_size > 0.0 {
        state.text_rise / state.font_size
    } else {
        0.0
    }
}

/// Widen the last glyph by `advance`, which the `letters` it stands for share. ~keep
fn widen_last_glyph(char_widths: &mut [f32], advance: f32, letters: usize) {
    for width in char_widths.iter_mut().rev().take(letters) {
        *width = (*width + advance / letters as f32).max(0.0);
    }
}

const SNAP_RUN_ROTATION_TOL_DEG: f32 = 5.0;

/// Snap a run's display rotation (from the composed `T_m × CTM` rotation block,
/// `θ = atan2(b, a)`) to the nearest quadrant within the snap tolerance.
/// Mirrored text retains its raw angle except near horizontal.
fn snap_run_rotation(combined: &Matrix) -> f32 {
    let (a, b, c, d) = (combined.a, combined.b, combined.c, combined.d);
    // Pure horizontal/180° fast path: b and c ~ 0 covers both 0° (a,d > 0)
    // and 180° (a,d < 0) — sin(0°) and sin(180°) are both 0, so the
    // off-diagonal terms alone can't tell them apart. Check the sign of
    // `a` (cos(0°)=1, cos(180°)=-1) to disambiguate. ~keep
    if b.abs() < 1e-4 && c.abs() < 1e-4 {
        return if a < 0.0 { 180.0 } else { 0.0 };
    }
    let mut deg = b.atan2(a).to_degrees();
    while deg > 180.0 {
        deg -= 360.0;
    }
    while deg <= -180.0 {
        deg += 360.0;
    }
    // Mirror (det < 0): leave the raw angle; the reading-order path treats any
    // non-zero rotation as a separate block regardless, and snapping a mirror to
    // a quadrant would misrepresent it. ~keep
    let det = a * d - b * c;
    if det < 0.0 {
        return if deg.abs() < SNAP_RUN_ROTATION_TOL_DEG {
            0.0
        } else {
            deg
        };
    }
    snap_run_angle(deg)
}

/// Snap an unmirrored text angle using the same tolerance as span extraction.
pub(crate) fn snap_run_angle(deg: f32) -> f32 {
    for &q in &[0.0_f32, 90.0, 180.0, -90.0] {
        if (deg - q).abs() <= SNAP_RUN_ROTATION_TOL_DEG {
            return q;
        }
    }
    deg
}

/// Negative determinant of the composed text rendering matrix: the run is
/// mirrored, so `rotation_degrees` alone cannot describe its frame (a mirrored
/// 90° run and a clean 90° run carry the same angle but opposite across-axes).
fn run_is_mirrored(combined: &Matrix) -> bool {
    combined.a * combined.d - combined.b * combined.c < 0.0
}

impl TjBuffer {
    #[cfg(test)]
    fn new(
        state: &crate::content::graphics_state::GraphicsState,
        mcid: Option<u32>,
        cached_font: Option<Arc<FontInfo>>,
    ) -> Self {
        Self::new_with_provenance_cache(state, mcid, cached_font, &Default::default())
    }

    /// Create a new empty buffer with current state.
    fn new_with_provenance_cache(
        state: &crate::content::graphics_state::GraphicsState,
        mcid: Option<u32>,
        cached_font: Option<Arc<FontInfo>>,
        provenance_cache: &font_provenance::FontProvenanceCache,
    ) -> Self {
        let unmapped_type3 = cached_font.as_ref().is_some_and(|font| {
            font.subtype == "Type3" && provenance_cache.resolve(font) == crate::fonts::MappingProvenance::Fallback
        });
        let combined = state.text_matrix.multiply(&state.ctm);
        let (user_h_scale, size_scale) = (combined.advance_scale(), combined.cross_scale());
        let user_v_axis = (combined.c, combined.d);
        let across_scale = state.font_size * state.horizontal_scaling / 100.0;
        let user_across = (across_scale * combined.a, across_scale * combined.b);
        let effective_font_size = state.font_size * size_scale;

        let font_weight = match &cached_font {
            Some(f) if f.is_bold() => FontWeight::Bold,
            _ => FontWeight::Normal,
        };
        let is_italic = cached_font.as_ref().map(|f| f.is_italic()).unwrap_or(false);
        // Invisible text (Tr 3/7, ISO 32000-1 §9.3.6) is never real visible
        // monospace content — it's an OCR text-sandwich layer sitting under
        // a scanned page image, or deliberately hidden text. Such layers
        // commonly use a synthetic font (conventionally named
        // "GlyphLessFont" by ocrmypdf/Tesseract and similar tools) whose
        // FontDescriptor sets the FixedPitch flag purely for positioning
        // simplicity — the glyphs are never rendered, so "monospace" has no
        // visual meaning to categorize by. Downstream markdown conversion
        // uses `is_monospace` to fence a line/paragraph as a code block; an
        // OCR'd scanned novel's dialogue tripping this on FixedPitch alone
        // fences narrative prose as code. ~keep
        let is_invisible_or_glyphless = state.render_mode == 3
            || state.render_mode == 7
            || cached_font
                .as_ref()
                .is_some_and(|f| provenance_cache.name_traits(f).glyphless);
        let is_monospace = !is_invisible_or_glyphless
            && cached_font.as_ref().is_some_and(|f| {
                f.flags.is_some_and(|flags| flags & 1 != 0) || provenance_cache.name_traits(f).monospace
            });
        let rotation_degrees = snap_run_rotation(&combined);
        let text_pos = state.text_matrix.transform_point(0.0, 0.0);
        let user_pos = state.ctm.transform_point(text_pos.x, text_pos.y);
        Self {
            cmsy_v_slot: false,
            form_glyph_source: None,
            unicode: String::new(),
            inferred_space_offsets: Vec::new(),
            start_matrix: state.text_matrix,
            font_name: state.font_name.clone(),
            fill_color_rgb: state.fill_color_rgb,
            fill_default_black: state.fills_default_black(),
            fill_marks: Vec::new(),
            char_space: state.char_space,
            word_space: state.word_space,
            horizontal_scaling: state.horizontal_scaling,
            mcid,
            accumulated_width: 0.0,
            cached_font,
            unmapped_type3,
            effective_font_size,
            font_weight,
            is_italic,
            is_monospace,
            char_widths: Vec::new(),
            trailing_offset: (0, 0.0),
            glyph_widths: Vec::new(),
            user_pos_x: user_pos.x,
            user_pos_y: user_pos.y,
            user_h_scale,
            rendering: state.text_matrix.multiply(&state.ctm),
            user_v_axis,
            user_across,
            sheared: Matrix::shears_upright_run(&state.text_matrix, &state.ctm),
            rotation_degrees,
            mirrored: run_is_mirrored(&combined),
            wmode: state.text_wmode,
            text_rise: text_rise_em(state),
            render_mode: state.render_mode,
            invisible: paints_invisible_text(state),
            pullback: 0.0,
            last_ink: None,
            rooms: Vec::new(),
            rooms_closed: false,
            width_before_tms: None,
            ligature_tail: false,
            pen_continuation: false,
            ligature_len: 0,
            tm_extension: None,
            ink: PenInk::Blank,
            tm_jumps: 0,
            tm_gap_sum: 0.0,
            last_glyph_tracking: None,
            taken_back_tracking: None,
            draws: Vec::new(),
            draws_ruled_out: false,
        }
    }

    /// The scale of the glyphs along the baseline over their scale across it, where it is above 1.
    fn stretch(&self) -> Option<f32> {
        let stretch = self.user_across.0.hypot(self.user_across.1) / self.effective_font_size.abs();
        (stretch.is_finite() && stretch > 1.0).then_some(stretch)
    }

    /// User-space scale along the active writing axis: the x axis for horizontal text, the y axis for
    /// vertical writing. ~keep
    fn advance_scale(&self) -> f32 {
        if self.wmode == 0 {
            self.user_h_scale
        } else {
            self.user_v_axis.0.hypot(self.user_v_axis.1)
        }
    }

    /// The span's user-space bbox for a run whose signed text-space advance is `advance`.
    ///
    /// Horizontal runs keep the historical run-frame box (advance along x, font size high). A vertical
    /// run advances down the text y axis instead, so its box must cover that physical column; treating
    /// the signed vertical advance as a width puts the box to the left of the start and drops columns
    /// near the page edge (#4866). ~keep
    fn span_bbox(&self, advance: f32, effective_font_size: f32) -> Rect {
        if self.wmode == 0 {
            return Rect {
                x: self.user_pos_x,
                y: self.user_pos_y,
                width: advance * self.user_h_scale,
                height: effective_font_size,
            };
        }
        let (vx, vy) = self.user_v_axis;
        let (ax, ay) = (advance * vx, advance * vy);
        let (bx, by) = self.user_across;
        let xs = [
            self.user_pos_x,
            self.user_pos_x + ax,
            self.user_pos_x + bx,
            self.user_pos_x + ax + bx,
        ];
        let ys = [
            self.user_pos_y,
            self.user_pos_y + ay,
            self.user_pos_y + by,
            self.user_pos_y + ay + by,
        ];
        let min_x = xs.iter().copied().fold(f32::INFINITY, f32::min);
        let max_x = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let min_y = ys.iter().copied().fold(f32::INFINITY, f32::min);
        let max_y = ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        Rect {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        }
    }

    /// Notes a visible glyph drawn at pen `pen` with its own width `glyph_width`, both in text space.
    /// In a run with `Tc` spacing it also notes the room between the glyph before and this one. Here
    /// the pen and the width are the drawn ones, whatever moved the pen in between; a glyph with no
    /// width of its own bounds no room. ~keep
    fn note_ink(&mut self, pen: f32, glyph_width: f32) {
        let end = pen + glyph_width.max(0.0);
        if self.char_space > 0.0
            && !self.rooms_closed
            && let Some((before, from)) = self.last_ink
            && from > before
            && pen > from
        {
            self.rooms.push((before, from, pen));
        }
        self.last_ink = Some((pen, end));
        self.taken_back_tracking = None;
        self.width_before_tms = None;
        self.ink = match self.ink {
            PenInk::Blank => PenInk::Spans(pen, end),
            PenInk::Spans(start, last) => PenInk::Spans(start.min(pen), last.max(end)),
            PenInk::Unknown => PenInk::Unknown,
        };
    }

    /// Notes a glyph shown on a path that does not measure its ink.
    fn ink_unknown(&mut self) {
        self.taken_back_tracking = None;
        self.ink = PenInk::Unknown;
    }

    /// The user-space x range of the run's visible glyphs, in the frame of the flushed span's bbox
    /// (`user_pos_x` plus the pen scaled by `user_h_scale`). `None` when the run drew none or a
    /// glyph's ink was not measured.
    fn user_ink_range(&self) -> Option<(f32, f32)> {
        match self.ink {
            PenInk::Spans(start, end) => Some((
                self.user_pos_x + start * self.user_h_scale,
                self.user_pos_x + end * self.user_h_scale,
            )),
            PenInk::Blank | PenInk::Unknown => None,
        }
    }

    /// The rooms the pen left free, in the frame of `user_ink_range`.
    fn user_ink_rooms(&mut self) -> Vec<crate::layout::InkRoom> {
        let (origin, scale) = (self.user_pos_x, self.user_h_scale);
        let user = |pen: f32| origin + pen * scale;
        std::mem::take(&mut self.rooms)
            .into_iter()
            .map(|(before, from, to)| crate::layout::InkRoom {
                before: user(before),
                from: user(from),
                to: user(to),
            })
            .collect()
    }

    /// Decide whether a space glyph of advance `width` takes no room on the line: it follows a
    /// ligature and the pen was pulled back over at least `ROOMLESS_SPACE_OVERLAP` of the space.
    /// If so, the space stays out of the text and its advance goes to the previous glyph, so the
    /// gap test between the real neighbours decides. A smaller pull-back keeps the space, because
    /// part of the space then stands between the two words. A glyph of one letter keeps its space
    /// too, because a producer may pull the pen back there to place a word gap. ~keep
    fn absorb_roomless_space(&mut self, width: f32) -> bool {
        if !self.ligature_tail || self.pullback < width * ROOMLESS_SPACE_OVERLAP {
            return false;
        }
        let Some(last) = self.char_widths.last_mut() else {
            return false;
        };
        *last += width;
        self.pullback = (self.pullback - width).max(0.0);
        true
    }

    /// Note the fill of the text about to join the buffer: a change of colour starts a style run at
    /// the next character.
    fn note_fill(&mut self, state: &crate::content::graphics_state::GraphicsState) {
        let black = state.fills_default_black();
        let (rgb, was_black) = self
            .fill_marks
            .last()
            .map_or((self.fill_color_rgb, self.fill_default_black), |&(_, rgb, black)| {
                (rgb, black)
            });
        if rgb != state.fill_color_rgb || was_black != black {
            self.fill_marks
                .push((self.unicode.chars().count(), state.fill_color_rgb, black));
        }
    }

    /// The style runs of the span made of this buffer, with the text `text` it ends as. `None` when the
    /// text is not the characters the runs were noted against: the text was reordered or thinned
    /// (`intact` is false), or a run starts past its end.
    fn text_styles(&self, text: &str, intact: bool) -> Option<crate::layout::TextStyles> {
        let chars = text.chars().count();
        let fill = |(r, g, b): (f32, f32, f32), black| crate::layout::TextStyle::of_fill(Color::new(r, g, b), black);
        let mut styles = crate::layout::TextStyles::new(fill(self.fill_color_rgb, self.fill_default_black), chars);
        if self.fill_marks.is_empty() {
            return Some(styles);
        }
        if !intact || self.fill_marks.iter().any(|&(start, ..)| start >= chars) {
            return None;
        }
        for &(start, rgb, black) in &self.fill_marks {
            styles.restyle(start, fill(rgb, black));
        }
        Some(styles)
    }

    /// Whether the text of a span still has the characters its style runs were noted against: no word
    /// was dropped as a redraw (`redrawn`) and no right-to-left text was put in reading order.
    fn styles_fit(redrawn: usize, text: &str) -> bool {
        redrawn == 0 && !text.chars().any(|c| crate::text::rtl_detector::is_rtl_text(c as u32))
    }

    /// Whether text shown under `state` continues this run: every setting the buffer captured at its
    /// start is unchanged, so the run can go on without a span of its own. The font and the writing mode
    /// need no comparison: `Tf` and `Q` flush the run before they change either. ~keep
    fn continues_under(&self, state: &crate::content::graphics_state::GraphicsState) -> bool {
        self.fill_color_rgb == state.fill_color_rgb
            && self.char_space == state.char_space
            && self.word_space == state.word_space
            && self.horizontal_scaling == state.horizontal_scaling
            && self.render_mode == state.render_mode
            && self.invisible == paints_invisible_text(state)
            && self.text_rise == text_rise_em(state)
    }

    /// Push one width for each output letter of a code, so `char_widths` and the text stay equal in length.
    fn push_letter_widths(&mut self, letter_count: usize, width: f32) {
        for _ in 0..letter_count {
            self.char_widths.push(width / letter_count as f32);
        }
    }

    /// Record one glyph's own width per output letter it decodes to.
    fn push_glyph_widths(&mut self, letter_count: usize, width: f32) {
        for _ in 0..letter_count {
            self.glyph_widths.push(width / letter_count as f32);
        }
    }

    /// Note a decode into the buffer: when the buffer was empty, the string held one character code,
    /// and that code gave a ligature's letters, the buffer is a lone ligature until more text follows.
    /// A path that cannot give such letters (the UTF-8 repair keeps a code point above U+00FF) skips it.
    fn record_decode(&mut self, len_before: usize, single_code: impl FnOnce() -> bool) {
        Self::note_decode(&self.unicode, &mut self.ligature_len, len_before, single_code);
    }

    /// The field-wise form of `record_decode`, for a caller that holds a borrow of `cached_font`. ~keep
    fn note_decode(unicode: &str, ligature_len: &mut usize, len_before: usize, single_code: impl FnOnce() -> bool) {
        if len_before == 0 && single_code() && is_ligature_expansion(unicode) {
            *ligature_len = unicode.len();
        }
    }

    /// Push the `/ActualText` that replaces a marked-content sequence. Replacement text that is a
    /// ligature's letters stands for one ligature glyph, so an empty buffer becomes a lone ligature.
    fn push_actual_text(&mut self, actual_text: &str) {
        let len_before = self.unicode.len();
        self.unicode.push_str(&without_symbol_marker(actual_text));
        self.record_decode(len_before, || true);
    }

    /// Whether the whole buffer is still the one ligature glyph that `record_decode` noted.
    fn is_lone_ligature(&self) -> bool {
        self.ligature_len != 0 && self.ligature_len == self.unicode.len()
    }

    /// Moves the run's width to the pen of a continuing `Tm` and, when that pen lies past the run's last
    /// glyph, records the width before it. `text_len` is the length of `unicode` before the `Tm` added
    /// anything, so a space the `Tm` inserted ends the record. A second continuing `Tm` with no glyph in
    /// between keeps the first record, so the run still ends at its last glyph. A `Tm` set back into the
    /// run records nothing: the run keeps the pen move as its width (GH#2690).
    fn extend_to_continuing_tm(&mut self, advance: f32, text_len: usize) {
        let before = self.ends_at_continuing_tm().unwrap_or(self.accumulated_width);
        self.accumulated_width = advance;
        // A step back far under a glyph's width cannot bring a glyph onto an earlier one. ~keep
        let slack = self.last_ink.map_or(0.0, |(pen, end)| SET_BACK_SLACK * (end - pen));
        // Measured from before the first `Tm` of a row, so that small steps back add up. ~keep
        let from = *self.width_before_tms.get_or_insert(before);
        self.rooms_closed |= from - advance > slack;
        self.tm_extension = (advance > before).then_some(TmExtension {
            text_len,
            width_before: before,
        });
    }

    /// The part of the last width that a `TJ` offset after its glyph added, in text space.
    fn offset_after_last_glyph(&self) -> f32 {
        let (count, offset) = self.trailing_offset;
        if count == self.char_widths.len() { offset } else { 0.0 }
    }

    /// Adds the width of a show to the run and, when the show moved the pen, ends the record a
    /// continuing `Tm` left: the run reaches the pen again. Every show adds its width here, with text
    /// (a glyph) or without (a later show inside an `ActualText` scope, a glyph the font gives no
    /// text, an offset in a `TJ` array). A show of no width, an empty string, draws nothing and moves
    /// nothing, so the record stays.
    fn add_width(&mut self, width: f32) {
        self.accumulated_width += width;
        if width != 0.0 {
            self.taken_back_tracking = None;
            self.tm_extension = None;
        }
    }

    /// Keeps the width that a continuing `Tm` set, for a `TJ` whose leading offset marks the word gap
    /// at that pen: the offset, not the run's width, then carries the gap.
    fn keep_continuing_tm_width(&mut self) {
        self.tm_extension = None;
    }

    /// Restates the run under a stretched `Tm` (GH#2664): the run's width becomes `pen`, the pen read
    /// under the new matrix, and the record a continuing `Tm` left and the ink range scale by `ratio`, the
    /// same ratio as the glyph widths, so the run still ends at its last glyph in the new unit.
    fn restate_width_under_stretched_tm(&mut self, ratio: f32, pen: f32) {
        self.accumulated_width = pen;
        if let PenInk::Spans(start, end) = &mut self.ink {
            *start *= ratio;
            *end *= ratio;
        }
        if let Some((pen, end)) = &mut self.last_ink {
            *pen *= ratio;
            *end *= ratio;
        }
        // The rooms noted so far are in the old unit. The run keeps none of them and notes no more. ~keep
        self.rooms.clear();
        self.rooms_closed = true;
        if let Some(mark) = &mut self.tm_extension {
            mark.width_before *= ratio;
        }
    }

    /// The width at the run's last glyph when a continuing `Tm` moved the pen and no show came after
    /// it. That `Tm`'s width covers the gap to the next show, which is not the run's. A show ends the
    /// record in `add_width`; a space the `Tm` inserted ends it here, by the text length.
    fn ends_at_continuing_tm(&self) -> Option<f32> {
        self.tm_extension
            .filter(|mark| mark.text_len == self.unicode.len())
            .map(|mark| mark.width_before)
    }

    /// Push a space the extractor inferred from positioning, recording its provenance.
    fn push_inferred_space(&mut self) {
        let offset = self.unicode.len();
        self.unicode.push(' ');
        if let Err(index) = self.inferred_space_offsets.binary_search(&offset) {
            self.inferred_space_offsets.insert(index, offset);
        }
    }

    /// Record the character spacing after the glyph just appended, in text-space `advance` units.
    /// `two_letter_show_start` marks the first glyph of a two-letter show, which can carry a word
    /// gap inside the string when it starts after differently tracked text (#4004). ~keep
    fn record_glyph_tracking(
        &mut self,
        char_space: f32,
        font_size: f32,
        advance: f32,
        letters: usize,
        two_letter_show_start: bool,
    ) {
        let Some(em) = tracking_em(char_space, font_size) else {
            self.last_glyph_tracking = None;
            return;
        };
        let starts_after_change = self
            .last_glyph_tracking
            .is_some_and(|previous| (previous.em - em).abs() > TRACKING_CHANGE_EM);
        self.last_glyph_tracking = Some(GlyphTracking {
            em,
            advance,
            letters,
            two_letter_show_start: two_letter_show_start && starts_after_change,
        });
    }

    /// Whether the gap after the last glyph is a word gap from character spacing alone (#4004): the
    /// glyph was shown under tracking of at least [`TRACKING_WORD_GAP_EM`] em, and either the tracking
    /// changed or that glyph opens a two-letter show after differently tracked text. Uniform letter
    /// spacing stays inside its word. ~keep
    fn opens_tracking_word_gap(&self, char_space: f32, font_size: f32) -> bool {
        let Some(last) = self.last_glyph_tracking else {
            return false;
        };
        let Some(current_em) = tracking_em(char_space, font_size) else {
            return false;
        };
        if !(last.em.is_finite() && last.em >= TRACKING_WORD_GAP_EM) {
            return false;
        }
        (last.em - current_em).abs() > TRACKING_CHANGE_EM || last.two_letter_show_start
    }

    /// Split before the next simple-font glyph when the gap after the last glyph is a tracking word
    /// gap (#4004), moving the tracking width from the previous glyph into an inferred space. Returns
    /// whether a space was inserted. ~keep
    fn split_before_tracking_word_gap(&mut self, char_space: f32, font_size: f32, current_is_text: bool) -> bool {
        if !current_is_text
            || !self.opens_tracking_word_gap(char_space, font_size)
            || !self.unicode.chars().next_back().is_some_and(|c| !c.is_whitespace())
        {
            return false;
        }
        let Some(last) = self.last_glyph_tracking else {
            return false;
        };
        let gap = last.advance;
        if !(gap.is_finite() && gap > 0.0) {
            return false;
        }
        let Some(width) = self.char_widths.last_mut() else {
            return false;
        };
        let removed = gap.min(*width);
        if !(removed.is_finite() && removed > 0.0) {
            return false;
        }
        *width -= removed;
        self.char_widths.push(removed);
        self.glyph_widths.push(0.0);
        self.push_inferred_space();
        true
    }

    /// Take back the character spacing after the last glyph when a `Tm` puts the next string `pen` from
    /// the run's start, closer to the end of that glyph than to the pen its spacing left: the page has no
    /// gap there, so the run ends at the glyph and its spacing counts as zero (#6194). Spacing too narrow
    /// for a word gap is left alone. ~keep
    fn take_back_unshown_tracking(&mut self, pen: f32) {
        let (Some((gap, ink_end)), Some(tracking)) = (self.word_gap_after_last_glyph(), self.last_glyph_tracking)
        else {
            return;
        };
        if (pen - ink_end).abs() >= 0.5 * gap {
            return;
        }
        widen_last_glyph(&mut self.char_widths, -gap, tracking.letters);
        self.accumulated_width = ink_end;
        self.taken_back_tracking = Some(tracking);
        self.last_glyph_tracking = Some(GlyphTracking::untracked(self.tracking_em_once_taken_back()));
    }

    /// Put back a spacing that a `Tm` took back when no show drew anything after that `Tm`: the page does
    /// not show that the next string starts there. The run ends at its pen again. ~keep
    fn restore_taken_back_tracking(&mut self) {
        let (Some(tracking), Some((_, ink_end))) = (self.taken_back_tracking.take(), self.last_ink) else {
            return;
        };
        widen_last_glyph(&mut self.char_widths, tracking.advance, tracking.letters);
        self.accumulated_width = ink_end + tracking.advance;
        self.tm_extension = None;
        self.last_glyph_tracking = Some(tracking);
    }

    /// Settle a spacing that a `Tm` took back, now that a show draws its first glyph `pen` from the run's
    /// start: an offset before that glyph can move it back to the pen that the spacing left, and then the
    /// page does have the gap. ~keep
    fn settle_taken_back_tracking(&mut self, pen: f32) {
        let shown_at_the_glyph = self
            .taken_back_tracking
            .zip(self.last_ink)
            .is_some_and(|(tracking, (_, ink_end))| (pen - ink_end).abs() < 0.5 * tracking.advance);
        if shown_at_the_glyph {
            self.taken_back_tracking = None;
        } else {
            self.restore_taken_back_tracking();
        }
    }

    /// The character spacing after the last glyph, when it is as wide as a word gap and the run's pen
    /// stands right after it, and the end of that glyph's own width, in text-space units. ~keep
    fn word_gap_after_last_glyph(&self) -> Option<(f32, f32)> {
        let (last, (_, ink_end)) = self.last_glyph_tracking.zip(self.last_ink)?;
        let gap = last.advance;
        let pen_follows_gap = (self.accumulated_width - ink_end - gap).abs() <= TRACKING_PEN_SLACK * gap;
        (last.em >= TRACKING_WORD_GAP_EM && gap > 0.0 && pen_follows_gap).then_some((gap, ink_end))
    }

    /// The spacing that the next show compares with once the page shows none after the last glyph. When
    /// that glyph follows a word gap, its show held the gap and the glyph itself has no spacing. Else the
    /// run may be letter-spaced text that the producer placed back, so its spacing stays. ~keep
    fn tracking_em_once_taken_back(&self) -> f32 {
        let follows_word_gap = self
            .unicode
            .char_indices()
            .next_back()
            .zip(self.inferred_space_offsets.last())
            .is_some_and(|((last, _), space)| space + 1 == last);
        if follows_word_gap {
            0.0
        } else {
            self.last_glyph_tracking.map_or(0.0, |last| last.em)
        }
    }

    /// The seam this run, flushed to the span `sequence`, leaves for the next one, or `None` when its last
    /// glyph has no known spacing or end. ~keep
    fn tracking_seam(&self, sequence: usize) -> Option<TrackingSeam> {
        let (tracking, (_, ink_end)) = self.last_glyph_tracking.zip(self.last_ink)?;
        let unshown = self.word_gap_after_last_glyph().map(|(gap, _)| gap);
        (self.wmode == 0).then(|| TrackingSeam {
            start_matrix: self.start_matrix,
            ink_end,
            em: self.user_across.0.hypot(self.user_across.1),
            tracking_em: unshown.map_or(tracking.em, |_| self.tracking_em_once_taken_back()),
            text_rise: self.text_rise,
            unshown: unshown.unwrap_or(0.0),
            letters: tracking.letters,
            sequence,
            font_name: self.font_name.clone(),
        })
    }

    /// End the tracking-gap history: a `TJ` offset or a bulk decode moved the pen by more than the
    /// glyph's character spacing, so the next boundary is judged without it. ~keep
    fn clear_glyph_tracking(&mut self) {
        self.last_glyph_tracking = None;
    }

    /// Check if the buffer is empty.
    fn is_empty(&self) -> bool {
        self.unicode.is_empty()
    }

    /// Append a text string to the buffer.
    fn note_cmsy_slot(&mut self, bytes: &[u8]) {
        if self.unicode.is_empty() && bytes == b"V" {
            self.cmsy_v_slot = true;
        } else if !bytes.is_empty() {
            self.cmsy_v_slot = false;
        }
    }

    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        self.note_cmsy_slot(bytes);
        let font = self.cached_font.as_deref();
        let len_before = self.unicode.len();

        // Fast path: OneByte fonts push chars directly into buffer via lookup table.
        // Avoids String allocation in decode_text_to_unicode (2 allocations per call). ~keep
        if let Some(font) = font
            && font.subtype != "Type0"
        {
            // UTF-8-in-simple-font detection — see long comment in
            // `append_advance_buffer`. Some producers emit UTF-8 byte
            // sequences inside PDF string literals for fonts that only
            // declare a Latin encoding with no ToUnicode CMap. When the
            // entire byte slice is valid UTF-8 whose decoded chars
            // include at least one non-Latin-1 codepoint, treat it as
            // UTF-8 so we recover Cyrillic / Greek / CJK instead of
            // Latin-1 mojibake. ~keep
            if font.to_unicode.is_none() && bytes.len() >= 2 {
                let has_high = bytes.iter().any(|&b| b >= 0x80);
                if has_high
                    && let Ok(decoded) = std::str::from_utf8(bytes)
                    && decoded.chars().any(|c| c as u32 > 0xFF)
                {
                    self.unicode.push_str(&without_symbol_marker(decoded));
                    return Ok(());
                }
            }

            let table = font.get_byte_to_char_table();
            for &byte in bytes {
                let c = table[byte as usize];
                if c != '\0' {
                    self.unicode.push(c);
                } else {
                    push_unmapped_simple_glyph(&mut self.unicode, font, byte as u32, self.unmapped_type3);
                }
            }
            self.record_decode(len_before, || bytes.len() == 1);
            return Ok(());
        }

        let unicode_text = decode_text_to_unicode(
            bytes,
            font,
            DecodePolicy {
                // A Type0 glyph with no Unicode value stays as U+FFFD, so the routing gates
                // that count U+FFFD see the loss. A simple font keeps its historical drop. ~keep
                preserve_unmapped: preserve_unmapped_glyphs() || font.is_some_and(|f| f.subtype == "Type0"),
                decompose_ligatures: false,
                question_mark_for_invalid: true,
            },
            None,
        );
        self.unicode.push_str(&unicode_text);
        Self::note_decode(&self.unicode, &mut self.ligature_len, len_before, || {
            advance::shown_codes(bytes, font).take(2).count() == 1
        });

        Ok(())
    }
}

/// Artifact type classification per PDF Spec Section 14.8.2.2
///
/// Artifacts are content that is not part of the document's logical structure,
/// such as headers, footers, page numbers, and decorative elements.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum ArtifactType {
    /// Pagination artifacts (headers, footers, page numbers)
    Pagination(PaginationSubtype),
    /// Layout artifacts: ruled lines, borders and decoration. Some producers also put real text under this tag.
    Layout,
    /// Page artifacts (full-page backgrounds, watermarks)
    Page,
    /// Background graphics or decorations
    Background,
    /// `/Layout` text that its render mode leaves unpainted. No tag in a file names this type.
    UnpaintedLayout,
}

/// Pagination artifact subtypes per PDF Spec Section 14.8.2.2.1
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum PaginationSubtype {
    /// Page header content
    Header,
    /// Page footer content
    Footer,
    /// Watermark overlay
    Watermark,
    /// Page number
    PageNumber,
    /// Other pagination element
    Other,
}

/// Context for marked content sequences (per PDF Spec Section 14.6)
///
/// Tracks nested marked content tags to implement artifact filtering.
/// When content is marked as `/Artifact`, it should be excluded from text extraction.
#[derive(Debug, Clone, Default)]
struct MarkedContentContext {
    /// Never read back — classification (`is_artifact`, `is_placed_pdf`, OCG checks) is
    /// derived from the BMC/BDC operator's local `tag` binding, not this stored copy.
    #[allow(dead_code)]
    tag: String,
    is_artifact: bool,
    /// Artifact type classification for filtered content (PDF Spec Section 14.8.2.2)
    artifact_type: Option<ArtifactType>,
    /// ActualText for marked content (PDF Spec Section 14.9.4)
    /// Used to replace extracted text with correct representation
    /// e.g., ligatures (fi, fl, ffi, ffl), decorated glyphs
    actual_text: Option<String>,
    /// True once an ActualText replacement has been emitted from this
    /// MC scope. Per ISO 32000-1:2008 §14.9.4 the `/ActualText` of a
    /// marked-content sequence is the replacement for the ENTIRE
    /// sequence — even if it contains multiple `Tj` / `TJ` operators
    /// the replacement is emitted ONCE. The first Tj inside a scope
    /// flips this flag; subsequent Tj operators see it and skip the
    /// replacement path.
    actual_text_emitted: bool,
    /// Expansion text for abbreviations (PDF Spec Section 14.9.5)
    /// The /E entry provides the expansion of an abbreviation or acronym.
    /// e.g., "PDF" might expand to "Portable Document Format"
    ///
    /// Only ever read back from unit tests that inspect the stored context directly;
    /// production code never consumes it after storing it here.
    #[allow(dead_code)]
    expansion: Option<String>,
    /// Whether this marked content context is an excluded Optional Content Group (layer).
    ///
    /// Set when tag is "OC" and the OCG /Name matches one of the excluded layers.
    is_excluded_layer: bool,
    /// Whether this marked content context is an InDesign "placed PDF" figure.
    ///
    /// Set when the tag is `/PlacedPDF` — an Adobe InDesign-specific
    /// marked-content tag that wraps an imported/placed PDF rendered AS a
    /// figure (always nested inside a `/Figure` structure element). Its text
    /// content is the placed artwork's own glyphs (e.g. a draft galley of the
    /// manuscript with line numbers), NOT the document's logical text — the
    /// authoritative copy is re-typeset outside the placed region. Treating it
    /// as a figure (suppressing its text) matches what pdftotext/PyMuPDF do
    /// and removes duplicated / mojibake overlay text. See `is_content_suppressed`.
    is_placed_pdf: bool,
    /// MCID declared by this BDC (only BDC; BMC carries no /MCID).
    ///
    /// Stored here so EMC can restore the outer scope's MCID instead
    /// of blanking `current_mcid` unconditionally. A `Tj` issued
    /// AFTER an inner EMC must still attribute to its enclosing
    /// MCID-bearing scope (the PDF spec specifies marked-content
    /// nesting at §14.6).
    ///
    /// Kept with the content stream that opened the sequence: a Form XObject drawn inside it
    /// inherits the id, which still belongs to the outer stream (ISO 32000-1 §14.7.4.3). ~keep
    own_mcid: Option<(u32, crate::structure::McidScope)>,
}

/// Text extractor that processes content streams.
///
/// This structure maintains the graphics state stack and font information
/// while processing operators to extract positioned text.
///
/// The extractor can work in two modes:
/// - **Span mode** (default): Extracts complete text strings as PDF provides them (PDF spec compliant)
/// - **Character mode**: Extracts individual characters (for special use cases)
#[derive(Debug)]
pub struct TextExtractor<'doc> {
    pub(crate) cmsy_witnesses: Option<Vec<TextSpan>>,
    /// Starting sequences of folded spans whose contributors cannot prove contiguous source order.
    /// None means the optional receipt is disabled or has exhausted its budget.
    pub(crate) unordered_fold_sequences: Option<Vec<usize>>,
    /// `(origin x, font size, snapped baseline, raw baseline)` of each script span a flattened-geometry read
    /// snapped onto its base's baseline.
    pub(crate) raw_script_baselines: Vec<(f32, f32, f32, f32)>,
    cmsy_proof_budget: usize,
    /// Graphics state stack for handling q/Q operators
    state_stack: GraphicsStateStack,
    /// Loaded fonts (name -> FontInfo). Arc-wrapped to avoid deep cloning across pages.
    fonts: HashMap<String, Arc<FontInfo>>,
    font_provenance_cache: font_provenance::FontProvenanceCache,
    /// Extracted text spans (complete strings from Tj/TJ operators)
    spans: Vec<TextSpan>,
    pub(crate) preserve_script_baselines: bool,
    /// Stamp each span with the style runs of its characters: fill colour and font.
    pub(crate) read_styles: bool,
    pub(crate) skip_nonpainting_text: bool,
    /// The page whose white text ([`paints_invisible_text`]) is dropped unless painted content lies
    /// under it; `None` keeps all text.
    pub(crate) invisible_text_page: Option<usize>,
    /// Sequence number and bounds of each emitted white span.
    invisible_spans: Vec<(usize, Rect)>,
    /// The paths, clips and fills that decide which `/PlacedPDF` text the page shows.
    placed_paint: PlacedPaint,
    /// Painted regions of `invisible_text_page`, read at the first white glyph of a char run
    /// (`None` until then).
    char_painted_regions: Option<Option<Arc<Vec<Rect>>>>,
    /// Extracted characters (for backward compatibility)
    chars: Vec<TextChar>,
    /// Whether the last glyph that was not a space stood for more than one letter (a ligature).
    after_ligature: bool,
    /// Resources dictionary (for accessing XObjects and fonts)
    resources: Option<Arc<Object>>,
    /// Reference to the document (for loading XObjects)
    document: Option<&'doc crate::document::PdfDocument>,
    /// Set of processed XObject references to avoid duplicates.
    /// The key includes the object, the filtered nonpainting state, and the CTM at the time of
    /// the `Do` operator call, encoded as 6 millipoint-rounded i64 values.
    /// Using the CTM as part of the key allows the same Form XObject to be
    /// processed multiple times when invoked with different transformation
    /// matrices (e.g., the same XObject stamped at different positions on a page),
    /// while still preventing infinite recursion (same ref + same CTM).
    processed_xobjects: HashSet<crate::document::XObjectPlacement>,
    // Only Forms whose tracked operator walk cannot emit text or invoke another Form.
    paint_only_forms: HashSet<ObjectRef>,
    /// Certified direct leaf Forms whose shown source spans can be reused on a replay.
    mixed_form_replays: HashMap<crate::document::XObjectPlacement, form_replay::MixedFormReplay>,
    /// Placements visited below the current top-level invocation, in walk order.
    nested_xobject_placements: Vec<crate::document::XObjectPlacement>,
    /// Cached XObject name → ObjectRef mapping for current resources context.
    /// Avoids expensive repeated resolution of the resources/XObject dict chain.
    cached_xobject_refs: HashMap<String, Option<ObjectRef>>,
    /// Current XObject recursion depth (0 = page level)
    xobject_depth: u32,
    /// Required nesting below this scope; None means a descendant hit the depth limit.
    xobject_subtree_depth: Option<u32>,
    /// Form content bytes charged against [`crate::ResourceLimits::max_form_content_bytes`].
    form_content_bytes: usize,
    /// Set once a Form did not fit that budget; no further Form is walked.
    form_content_spent: bool,
    /// Configuration for text extraction heuristics
    config: TextExtractionConfig,
    /// Configuration for span merging behavior
    merging_config: SpanMergingConfig,
    /// Current marked content ID (for Tagged PDFs)
    ///
    /// Tracks the MCID of the currently active marked content sequence.
    /// Used to associate extracted text with structure tree elements.
    current_mcid: Option<u32>,
    /// Set of MCIDs whose BDC carried inline `/ActualText` on this
    /// page.
    ///
    /// Populated by the BDC handler whenever it observes
    /// `/ActualText` on the properties dictionary. The struct-tree-
    /// scope ActualText applier (in `document.rs`) uses this set to
    /// honour MC-scope-wins precedence: an ancestor StructElem's
    /// `/ActualText` must NOT override an MCID whose in-stream
    /// /ActualText has already been applied at extraction time
    /// (ISO 32000-1:2008 §14.6, §14.9.4).
    mc_actualtext_mcids: HashSet<u32>,
    /// Stack of marked content contexts (per PDF Spec Section 14.6)
    ///
    /// Tracks nested marked content tags to enable artifact filtering.
    /// When content is marked as `/Artifact`, it should be excluded from text extraction.
    marked_content_stack: Vec<MarkedContentContext>,
    /// Entries of `marked_content_stack` below this belong to an enclosing content stream, so
    /// `EMC` does not pop them. ~keep
    marked_content_floor: usize,
    /// True once a `/ReversedChars` marked-content sequence (ISO 32000-1
    /// §14.8.2.3.3) has been seen on this page. Such producers draw RTL glyphs
    /// individually with explicit positioning and mark real word boundaries with
    /// explicit space glyphs — so oxide must NOT additionally insert geometric
    /// word spaces between cursively-adjacent Arabic letters (which would shatter
    /// words, e.g. `إسبريسو` → `إس بر يسو`).
    saw_reversed_chars: bool,
    /// Whether we're currently inside an /Artifact marked content context
    ///
    /// Per PDF Spec Section 14.6, artifact content should be excluded from text extraction.
    /// This flag is true when any ancestor in the marked_content_stack has is_artifact=true.
    inside_artifact: bool,
    /// Optional-content layers to exclude from extraction.
    ///
    /// When a BDC operator with tag "OC" references an excluded OCG (by object
    /// identity or caller-supplied name), all content within that marked content
    /// scope is suppressed.
    excluded_layers: crate::optional_content::ExcludedLayers,
    /// Whether we're currently inside an excluded OCG layer.
    ///
    /// True when any ancestor in the marked_content_stack has is_excluded_layer=true.
    inside_excluded_layer: bool,
    /// Whether we're currently inside an InDesign `/PlacedPDF` figure region.
    ///
    /// True when any ancestor in the marked_content_stack has is_placed_pdf=true.
    /// Text inside a placed-PDF figure is the placed artwork's own glyphs and is
    /// suppressed (it is a figure, not logical text). See `MarkedContentContext::is_placed_pdf`.
    inside_placed_pdf: bool,
    /// When true, `/PlacedPDF` text is KEPT instead of suppressed for this page.
    ///
    /// The placed-PDF suppression assumes the placed region is a *decorative
    /// figure overlay* whose glyphs duplicate logical text that lives OUTSIDE it
    /// (the PMC8100493 draft-galley case). But some publishers (e.g. MATEC Web of
    /// Conferences) place the ENTIRE article body inside a single `/PlacedPDF`
    /// region, leaving almost nothing outside — there the placed text IS the
    /// page's logical content and suppressing it drops the whole page. Set by a
    /// cheap page-content-stream pre-scan (`placed_pdf_text_dominates`) that
    /// flips this on only when the placed text dominates and the non-placed text
    /// is negligible. pymupdf/pdftotext likewise extract the body in that case.
    placed_pdf_keep: bool,
    /// Group of the form that holds `/PlacedPDF` text back now, or 0. When the
    /// page verdict drops placed text, a form with its own `/PlacedPDF` tag holds
    /// its placed text instead, and the page judges the group once it is done.
    placed_hold: u32,
    /// First marked-content stack entry belonging to the form that opened the hold.
    placed_hold_scope_start: usize,
    /// Number of hold groups opened on this page.
    placed_hold_groups: u32,
    /// Group that holds the page's own `/PlacedPDF` text, or 0. Opened when the
    /// page scan finds no ASCII word in the placed operands, so the decoded text
    /// decides whether the region copies the text beside it.
    placed_page_group: u32,
    /// This span run only reads verdicts for a char run: it skips the form span
    /// cache, so it opens the groups of the char run, which has no cache.
    verdict_run: bool,
    /// Hold group of each entry in `spans`, or 0 for text that is not held.
    /// Empty while the page holds nothing.
    span_holds: Vec<u32>,
    /// Hold group of each entry in `chars`, as `span_holds` is for `spans`.
    char_holds: Vec<u32>,
    /// Count of form paints whose result depends on the page that painted them: a
    /// form that carries a `/PlacedPDF` tag, or a form that the processed guard
    /// skipped. A form whose run moved this count is not cached.
    page_bound_forms: u32,
    /// Ink / separation names to exclude from extraction.
    ///
    /// When a `cs` operator sets a Separation or DeviceN color space whose ink name(s)
    /// match one of these entries, subsequent text is suppressed until the color space changes.
    excluded_inks: HashSet<String>,
    /// Whether the current fill color space is an excluded ink.
    ///
    /// Set when SetFillColorSpace resolves to a Separation or DeviceN color space
    /// whose ink name(s) intersect with `excluded_inks`.
    inside_excluded_ink: bool,
    /// Extraction mode: true for spans, false for characters
    extract_spans: bool,
    /// Buffer for accumulating consecutive Tj operators into single spans
    ///
    /// Per PDF Spec ISO 32000-1:2008 Section 9.4.4 NOTE 6, text strings should
    /// be as long as possible. This buffer accumulates consecutive Tj operators
    /// until a positioning command or state change is encountered.
    tj_span_buffer: Option<TjBuffer>,
    /// Sequence counter for TextSpan ordering
    ///
    /// Used as a tie-breaker when sorting spans by Y-coordinate. Ensures
    /// that spans with identical Y-coordinates maintain extraction order.
    span_sequence_counter: usize,
    /// Sequence numbers of the `Tj` spans drawn under a positive word spacing. Their `word_spacing`
    /// field stays zero, which reading order relies on. ~keep
    word_spaced_spans: std::collections::HashSet<usize>,
    /// How much wider than high the glyphs of a span are drawn, by sequence number, where `Tz` or the
    /// text rendering matrix stretches them. The font size does not show it. ~keep
    stretched_spans: std::collections::HashMap<usize, f32>,
    /// The seam the last operator left, if it was a `TJ` array or a `Td` right after one.
    pen_seam: Option<PenSeam>,
    tex_negation: tex_operators::TexNegation,
    /// The spans that start where the previous `TJ` array left the pen. The merge reads their gap
    /// raw, without the fallback-width correction. Reset with `span_sequence_counter`. ~keep
    pen_continuations: AHashSet<SpanKey>,
    /// The page-level spans drawn in render mode 3, the invisible text an OCR layer is drawn in. The
    /// merge breaks words between such spans (see `merge_adjacent_spans`), and a layer that sizes its
    /// words by their boxes is leveled per line first (`level_ocr_layer_rows`). Form XObject text is not
    /// noted, so a cached form replays the same merge as its first walk. Reset with
    /// `span_sequence_counter`. ~keep
    ocr_layer_spans: AHashSet<SpanKey>,
    /// Form text drawn in render mode 3 or 7, keyed by sequence.
    nonpainting_form_spans: AHashSet<usize>,
    /// History of TJ array offsets for statistical analysis
    ///
    /// Tracks TJ offset values to detect justified vs. normal text through
    /// statistical distribution analysis (coefficient of variation).
    /// Used to dynamically adjust spacing thresholds per ISO 32000-1:2008 Section 9.4.4.
    tj_offset_history: Vec<f32>,
    /// Running sum / sum-of-squares so `analyze_tj_distribution` is O(1) rather
    /// than re-scanning the offset history (called once per TJ offset → O(n²)
    /// per page). `tj_stats_len` is the history length they cover; if the
    /// history is replaced wholesale, `analyze` recomputes once. f64 for precision.
    tj_sum: f64,
    tj_sum_sq: f64,
    tj_stats_len: usize,
    /// Character-level tracking for word boundary detection
    ///
    /// Collects CharacterInfo for each character during TJ array processing.
    /// This provides character-level positioning, width, and TJ offset data
    /// to WordBoundaryDetector for primary word boundary detection.
    /// Per ISO 32000-1:2008 Section 9.4.4, character-level analysis improves accuracy.
    tj_character_array: Vec<CharacterInfo>,
    /// Whether the `TJ` gaps recorded in `tj_character_array` took back the pull of a negative `Tc`. ~keep
    tj_character_pull_taken_back: bool,
    /// Current X position in text space for character tracking
    ///
    /// Updated as each character in a TJ array is processed. Used to calculate
    /// x_position for CharacterInfo entries (not used after character collection).
    current_x_position: f32,
    /// The text matrix that the last `BT`, `Tm`, `Td`, `TD` or `T*` set. While the current text matrix
    /// still equals it, no glyph and no offset has moved the pen since that operator. ~keep
    positioned_pen: Option<Matrix>,
    /// The text matrix where the pen stood when a positioning operator moved it away from a place that a
    /// glyph or an offset reached: the end of what the content stream drew last. ~keep
    drawn_end: Option<Matrix>,
    /// The end of the last flushed `Tj` run. Forgotten with `drawn_end`, when the CTM changes. ~keep
    tracking_seam: Option<TrackingSeam>,
    /// The word-boundary threshold that classified the lead of the `TJ` array in progress, so that the run
    /// truncation and the offset handling read the same value. ~keep
    lead_threshold: Option<f32>,
    /// The negative-`Tc` pull the last `TJ` array of the current `BT` took back, with the text state it
    /// was taken back under (#3967). ~keep
    tj_pull_carry: Option<adaptive_spacing::TjPullCarry>,
    /// The text matrix right after the last glyph a `Tj` or `TJ` drew, when no offset followed it, and
    /// the `Tc` that glyph moved the pen by. ~keep
    glyph_pen: Option<(Matrix, f32)>,
    /// Word boundary detection mode
    ///
    /// Controls whether WordBoundaryDetector is used as:
    /// - Tiebreaker: Only when TJ and geometric signals conflict (default)
    /// - Primary: Judges the TJ offsets between an array's glyphs
    word_boundary_mode: WordBoundaryMode,
    /// Cached current font (updated on Tf). Avoids per-Tj HashMap lookup
    /// in advance_position_for_string.
    cached_current_font: Option<Arc<FontInfo>>,
    /// `/BaseFont` of `cached_current_font`, shared by every glyph drawn in it. ~keep
    glyph_font_name: FontName,
    /// Font names this extractor handed out, so glyphs and spans of one font share an allocation. ~keep
    font_names: AHashSet<FontName>,
    /// Extraction-only simple-font width tables, keyed by stable `Arc` identity.
    /// Each embedded font is parsed at most once per extractor. ~keep
    extraction_width_tables: AHashMap<usize, (Arc<FontInfo>, Arc<[f32; 256]>)>,
    /// Width table paired with `cached_current_font` for the text hot path. ~keep
    cached_extraction_widths: Option<Arc<[f32; 256]>>,
    /// Stack of MCID content-stream scopes (ISO 32000-1:2008 §14.7.4.3).
    ///
    /// Bottom of the stack is the page's own content-stream scope
    /// (`McidScope::Page(page_index)`). Each entry into a Form XObject
    /// via `Do` pushes a `McidScope::Form(form_ref)`; the matching
    /// pop restores the outer scope. The top of the stack stamps every
    /// `TextSpan` emitted while it is active. Tiling-Pattern walks are
    /// not currently traversed by the extractor (patterns rasterize
    /// independently); the spec-strict three-variant scope still
    /// covers `Pattern(_)` in the data model so future pattern-content
    /// walks can populate it.
    mcid_scope_stack: Vec<crate::structure::McidScope>,
    /// Page index and media-box area of the last page a Form XObject `Do` asked about. The page
    /// lookup behind it copies the page dictionary, and a page paints many forms. ~keep
    page_area: Option<(usize, Option<f32>)>,
    /// The `(left, right, bottom, top)` a span must overlap to be on the page being read, as
    /// `PdfDocument::offpage_span_bounds` gives it; `None` keeps every span. The fold of a turned
    /// run reads it to judge each piece before the pieces join. ~keep
    offpage_bounds: Option<(f32, f32, f32, f32)>,
}

/// Tracing target for every event raised under `extractors::text`, pinned to the
/// parent module path.
///
/// Targets are public API in this workspace and semver-relevant. Without this, each
/// child module would inherit its own `module_path!()` and every call site would
/// silently move from `xberg_native_pdf::extractors::text` to
/// `…::text::<child>`, breaking consumer `EnvFilter`s that name the old target. ~keep
pub(super) const LOG_TARGET: &str = module_path!();

/// Largest CMYK component of a white fill.
const WHITE_CMYK_MAX: f32 = 0.001;

/// Whether text shown under `state` is filled white in a device or calibrated colour space with a
/// fill-only render mode, so it paints no ink on a white page. White in another space (ICCBased,
/// Indexed, Separation, DeviceN, a named resource) is not resolved here and never counts. Render
/// modes 3 and 7 do not count either: an OCR text layer is drawn that way and is the page's text
/// even where its scan is drawn by means this check cannot see. ~keep
pub(super) fn paints_invisible_text(state: &crate::content::graphics_state::GraphicsState) -> bool {
    if !matches!(state.render_mode, 0 | 4) {
        return false;
    }
    let (r, g, b) = state.fill_color_rgb;
    match state.fill_color_space.as_str() {
        "DeviceCMYK" => state
            .fill_color_cmyk
            .is_some_and(|(c, m, y, k)| [c, m, y, k].iter().all(|component| *component <= WHITE_CMYK_MAX)),
        space if crate::document::painted::is_resolved_colour_space(space) => [r, g, b]
            .iter()
            .all(|channel| *channel >= crate::document::painted::WHITE_PAINT_MIN),
        _ => false,
    }
}

impl<'doc> TextExtractor<'doc> {
    fn capture_cmsy_witness(&mut self, span: &TextSpan, buffer: &TjBuffer, resource: Option<&str>) {
        if self.cmsy_witnesses.as_ref().is_none_or(|items| items.len() >= 32)
            || self.cmsy_proof_budget == 0
            || !buffer.cmsy_v_slot
            || span.text != "V"
            || buffer.render_mode != 0
            || !matches!(self.current_mcid_scope(), crate::structure::McidScope::Page(_))
        {
            return;
        }
        let Some(font) = buffer.cached_font.as_ref() else {
            return;
        };
        let base = font.base_font.as_str();
        let cmsy = base == "CMSY10"
            || base.split_once('+').is_some_and(|(tag, name)| {
                tag.len() == 6 && tag.bytes().all(|byte| byte.is_ascii_uppercase()) && name == "CMSY10"
            });
        if cmsy {
            tracing::trace!(target: "xberg::pdf::cmsy", sequence = span.sequence, "checking source font");
        }
        if !cmsy || font.subtype != "Type1" {
            return;
        }
        self.cmsy_proof_budget -= 1;
        let Some((doc, resources, resource)) = self
            .document
            .zip(self.resources.as_deref())
            .zip(resource)
            .map(|((doc, resources), resource)| (doc, resources, resource))
        else {
            return;
        };
        let resolve = |object: &Object| {
            doc.resolve_object_for_proof(object, 64 * 1024)
                .ok()
                .flatten()
                .map(|(object, _)| object)
        };
        let Some(raw) = (|| {
            let resources = resolve(resources)?;
            let fonts = resolve(resources.as_dict()?.get("Font")?)?;
            resolve(fonts.as_dict()?.get(resource)?)
        })() else {
            tracing::trace!(target: "xberg::pdf::cmsy", sequence = span.sequence, "bounded resource proof unavailable");

            return;
        };
        let Some(dict) = raw.as_dict() else { return };
        if dict.contains_key("Encoding")
            || dict.get("BaseFont").and_then(Object::as_name) != Some(base)
            || dict.get("Subtype").and_then(Object::as_name) != Some("Type1")
            || (dict.contains_key("ToUnicode")
                && font
                    .to_unicode
                    .as_ref()
                    .and_then(|map| map.get())
                    .is_none_or(|map| map.get(&0x56).as_deref() != Some("V")))
        {
            return;
        }
        tracing::trace!(target: "xberg::pdf::cmsy", sequence = span.sequence, "captured glyph witness");
        if let Some(witnesses) = &mut self.cmsy_witnesses {
            let mut witness = span.clone();
            // Retained spans resolve the resource alias to /BaseFont after merging. ~keep
            witness.font_name = base.into();
            witnesses.push(witness);
        }
    }

    /// Fraction of a glyph's advance width considered "overlap" for
    /// duplicate detection. Used by both `deduplicate_overlapping_chars`
    /// and `deduplicate_overlapping_spans`.
    ///
    /// 0.30 comfortably catches real render-pass duplicates
    /// (stroke+fill, bold shadow, outline+fill) which sit well under
    /// 5 % of one advance apart, while staying below typical heaviest
    /// kerning (≤ 20 % of advance) so legitimate narrow-glyph
    /// neighbours (`ll`, `rr`, `II`, `ii`) are preserved.
    const DEDUP_OVERLAP_RATIO: f32 = 0.30;

    /// Absolute cap on the overlap window (in PDF points).
    ///
    /// Preserves the earlier ratio-only behaviour for pathologically
    /// oversized advance values (drop-caps, large display text) where
    /// 30 % of the advance would swallow legitimate neighbours.
    const DEDUP_OVERLAP_CAP_PT: f32 = 2.0;

    /// Whether two glyphs of one character on one line, `dx` points apart along it, are one glyph drawn
    /// twice: closer than the overlap bar of the glyph's advance `advance`. The character-level dedup and
    /// the second-draw drop of a run both ask this. ~keep
    pub(super) fn overlaps_as_one_glyph(advance: f32, dx: f32) -> bool {
        dx.abs() < (advance * Self::DEDUP_OVERLAP_RATIO).min(Self::DEDUP_OVERLAP_CAP_PT)
    }

    // ========================================================================
    // Debug/profiling helpers — exposed for examples/debug_katalog.rs
    // ======================================================================== ~keep

    /// The interrupt of the document being read.
    fn interrupt(&self) -> Option<&'doc Interrupt> {
        self.document.and_then(|document| document.limits().interrupt())
    }

    /// The operator cap of the document being read, or the default without one.
    fn max_operators(&self) -> usize {
        self.document.map_or(crate::limits::DEFAULT_MAX_OPERATORS, |document| {
            document.limits().max_operators
        })
    }

    /// The Form nesting depth of the document being read, or the default without one.
    fn max_form_depth(&self) -> u32 {
        self.document.map_or_else(
            || crate::limits::ResourceLimits::default().max_form_depth,
            |document| document.limits().max_form_depth,
        )
    }
}

impl<'doc> Default for TextExtractor<'doc> {
    fn default() -> Self {
        Self::new()
    }
}

// Helper function to determine if a space should be inserted between two text spans
// based on character transition heuristics.
//
// This complements gap-based space detection by catching cases where the geometric
// gap is small but a space is semantically needed based on character patterns.
//
// # Detected Patterns
//
// - **CamelCase transitions**: `thenThe` → `then The` (lowercase followed by uppercase)
// - **Number-letter transitions**: `Figure1` → `Figure 1` (digit followed by letter)
// - **Letter-number transitions**: `page3` → `page 3` (letter followed by digit)
//
// # Arguments
//
// * `current_text` - The text of the current span
// * `next_text` - The text of the next span to be merged
//
// # Returns
//
// `true` if a space should be inserted based on character transitions,
// `false` if no space is needed
//
// # Preserves
//
// - Acronyms like "HTML", "PDF", "API" (all uppercase)
// - Normal word boundaries (already handled by gap detection)
// - Intentional concatenations within words
// DELETED: should_insert_space_heuristic()
// Character pattern heuristics (CamelCase detection, number-letter transitions)
// are not defined in ISO 32000-1:2008 PDF spec. Per spec-compliance refactoring,
// only spec-defined signals (TJ offsets, geometric gaps, boundary whitespace)
// are used for space insertion decisions. ~keep

#[cfg(test)]
mod tests;

#[cfg(test)]
mod config_tests;

mod adaptive_spacing;
mod advance;
mod clustering;
mod font_provenance;
mod form_bbox_clip;
mod marked_content;
mod ocr_layer_rows;
mod operators;
pub(crate) use operators::ext_g_state_font;
mod form_replay;
mod letter_spacing;
mod ordering_snap;
mod placed_paint;
use placed_paint::PlacedPaint;
mod redraw;
mod run;
mod script_stack;
mod setup;
mod span_gaps;

/// Longest run of tracked text that is split into words. Every word costs later assembly time that
/// grows with the run, quadratic in all for one long string, so a longer run stays one word. ~keep
const MAX_WORD_SPLIT_BYTES: usize = 32_767;
mod span_merging;
mod span_ordering;
pub use ordering_snap::script_stacks;
pub(crate) use ordering_snap::{OrderingSpan, ordering_script_bases};
pub use script_stack::{MAX_STACK_MEMBERS, StackSpan, script_stack, stack_parents, stack_reading_order};
mod tex_operators;
mod tj_arrays;
mod turned_runs;
mod xobjects;
