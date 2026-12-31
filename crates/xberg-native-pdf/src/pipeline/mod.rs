//! PDF text extraction pipeline with clean abstraction layers.
//!
//! This module provides a PDF-spec-compliant pipeline for text extraction:
//!
//! ```text
//! PDF File
//!     ↓
//! [TextExtractor] (content stream → TextSpan[])
//!     ↓
//! TextSpan[] (single intermediate representation)
//!     ↓
//! [ReadingOrderStrategy] (pluggable ordering)
//!     ↓
//! OrderedTextSpan[]
//!     ↓
//! [OutputConverter] (Markdown/HTML/Text)
//!     ↓
//! Output String
//! ```
//!
//! # Key Design Principles
//!
//! 1. **Single Intermediate Representation**: TextSpan is the only representation
//!    between PDF parsing and output conversion.
//!
//! 2. **PDF Spec Compliance**: Per ISO 32000-1:2008, text strings from Tj/TJ
//!    operators are preserved as-is. No linguistic heuristics for word segmentation.
//!
//! 3. **Pluggable Strategies**: Reading order and output conversion are trait-based
//!    for extensibility.
//!
//! 4. **Unified Configuration**: All settings in TextPipelineConfig.

pub mod config;
pub mod logging;
pub mod metrics;
pub mod ordered_span;
pub mod page_order;
pub mod reading_order;
pub mod text_processing;

pub use config::{
    BoldMarkerBehavior, LogLevel, OutputConfig, ReadingOrderConfig, ReadingOrderStrategyType, SpacingConfig,
    TextPipelineConfig, TjThresholdConfig, WordBoundaryMode,
};
pub use logging::{extract_log_debug, extract_log_error, extract_log_info, extract_log_trace, extract_log_warn};
pub use metrics::{BatchMetrics, ExtractionMetrics};
pub use ordered_span::{OrderedSpans, OrderedTextSpan, ReadingOrderInfo, ReadingOrderSource, StructRole};
pub use page_order::{order_page_spans, page_reading_order, page_reading_order_no_artifacts};
pub use reading_order::{ReadingOrderContext, ReadingOrderStrategy, TategakiStrategy, XYCutStrategy};
pub use text_processing::WhitespaceNormalizer;

use crate::error::Result;
use crate::layout::TextSpan;
use reading_order::create_strategy;

/// The text extraction pipeline - orchestrates the full flow.
///
/// This is the main entry point for the new pipeline architecture.
/// It processes TextSpans through reading order determination and
/// prepares them for output conversion.
pub struct TextPipeline {
    config: TextPipelineConfig,
    reading_order_strategy: Box<dyn ReadingOrderStrategy>,
}

impl TextPipeline {
    /// Create a new pipeline with default configuration.
    pub fn new() -> Self {
        Self::with_config(TextPipelineConfig::default())
    }

    /// Create a pipeline with custom configuration.
    pub fn with_config(config: TextPipelineConfig) -> Self {
        let strategy = create_strategy(&config.reading_order);
        Self {
            config,
            reading_order_strategy: strategy,
        }
    }

    /// Process spans through the pipeline.
    ///
    /// 1. Detect vertical-majority (tategaki) pages from the per-span
    ///    `wmode` tag and route them through [`TategakiStrategy`]. The
    ///    four horizontal LTR strategies (Simple, Geometric, XYCut,
    ///    StructureTree) are unchanged; tategaki always wins when the
    ///    page is vertical because none of the LTR strategies can
    ///    produce right-to-left column ordering correctly.
    /// 2. Otherwise apply the configured reading-order strategy.
    /// 3. Reverse RTL word runs and return ordered spans.
    pub fn process(&self, spans: Vec<TextSpan>, context: ReadingOrderContext) -> Result<Vec<OrderedTextSpan>> {
        let mut ordered = if context.preserve_input_order && context.mcid_order.is_none() {
            // The caller already established a non-geometric reading order the
            // strategies cannot reproduce (two-column-prose column-major order):
            // wrap the spans in their current order without re-sorting, so the
            // geometric XY-cut fallback does not re-derive a row-major order and
            // interleave the columns. ~keep
            tracing::debug!(
                count = spans.len(),
                "preserving caller-supplied order (reading-order strategy skipped)"
            );
            spans
                .into_iter()
                .enumerate()
                .map(|(order, span)| OrderedTextSpan::with_info(span, order, ReadingOrderInfo::simple()))
                .collect()
        } else if is_vertical_majority(&spans) {
            let (vertical_count, count) = crate::layout::writing_mode_counts(&spans);
            tracing::debug!(
                vertical_count,
                count,
                "vertical-majority page detected — routing through TategakiStrategy regardless of \
                 configured strategy"
            );
            reading_order::TategakiStrategy.apply(spans, &context)?
        } else {
            self.reading_order_strategy.apply(spans, &context)?
        };
        reorder_rtl_word_runs(&mut ordered);
        Ok(ordered)
    }

    /// Get the current configuration.
    pub fn config(&self) -> &TextPipelineConfig {
        &self.config
    }
}

impl Default for TextPipeline {
    fn default() -> Self {
        Self::new()
    }
}

/// Vertical-majority detection: at least half the source spans carry
/// `wmode == 1`. Mixed-mode pages with a horizontal majority keep their
/// configured strategy; the rare pure-vertical mixed-page case stays
/// governed by the dominant mode here. Per-span wmode is preserved on
/// every span either way, so downstream consumers (export, search) can
/// still distinguish them.
fn is_vertical_majority(spans: &[TextSpan]) -> bool {
    let (vertical, total) = crate::layout::writing_mode_counts(spans);
    total > 0 && vertical * 2 >= total
}

/// Right-to-left scripts read their words in the opposite direction
/// from the left-to-right reading order the strategies assign. For each
/// maximal run of consecutive same-line spans that is purely RTL (every
/// non-space span holds RTL letters and no Latin letters), reverse the run's
/// order so md/html/plain-text emit logical word order — matching the
/// `extract_text` path's `reverse_rtl_visual_order_runs`. Each word's
/// characters are left untouched (they are already logical).
fn reorder_rtl_word_runs(ordered: &mut [OrderedTextSpan]) {
    use crate::text::rtl_detector::is_rtl_text;
    ordered.sort_by_key(|o| o.reading_order);

    let is_space = |o: &OrderedTextSpan| o.span.text.trim().is_empty();
    let is_rtl_word = |o: &OrderedTextSpan| {
        let mut has_rtl = false;
        for c in o.span.text.chars() {
            if c.is_ascii_alphabetic() {
                return false; // Latin letter → not a pure-RTL word ~keep
            }
            if is_rtl_text(c as u32) {
                has_rtl = true;
            }
        }
        has_rtl
    };

    let mut i = 0;
    let mut changed = false;
    while i < ordered.len() {
        if !is_rtl_word(&ordered[i]) {
            i += 1;
            continue;
        }
        let y = ordered[i].span.bbox.y;
        let start = i;
        let mut end = i + 1;
        while end < ordered.len()
            && (ordered[end].span.bbox.y - y).abs() < 2.0
            && (is_rtl_word(&ordered[end]) || is_space(&ordered[end]))
        {
            end += 1;
        }
        // Keep trailing space spans as separators outside the reversed run. ~keep
        let mut last = end;
        while last > start + 1 && is_space(&ordered[last - 1]) {
            last -= 1;
        }
        let first_word_x = ordered[start..last]
            .iter()
            .find(|span| !is_space(span))
            .map(|span| span.span.bbox.x);
        let last_word_x = ordered[start..last]
            .iter()
            .rfind(|span| !is_space(span))
            .map(|span| span.span.bbox.x);
        if last - start >= 2 && first_word_x.zip(last_word_x).is_some_and(|(first, last)| first < last) {
            ordered[start..last].reverse();
            changed = true;
        }
        i = end;
    }

    if changed {
        // Re-number reading order to match the new sequence so downstream
        // converters (which may re-sort by reading_order) stay consistent. ~keep
        for (idx, o) in ordered.iter_mut().enumerate() {
            o.reading_order = idx;
        }
    }
}

#[cfg(test)]
mod rtl_reorder_tests {
    use super::*;
    use crate::geometry::Rect;
    use crate::layout::TextSpan;

    fn ordered(text: &str, x: f32, y: f32, order: usize) -> OrderedTextSpan {
        let span = TextSpan {
            text: text.to_string(),
            bbox: Rect::new(x, y, 10.0, 12.0),
            font_size: 12.0,
            ..TextSpan::default()
        };
        OrderedTextSpan::new(span, order)
    }

    fn structure_ordered(text: &str, x: f32, order: usize, mcid: u32) -> OrderedTextSpan {
        let mut span = ordered(text, x, 700.0, order).span;
        span.mcid = Some(mcid);
        OrderedTextSpan::with_info(span, order, ReadingOrderInfo::structure_tree())
    }

    // Per-word RTL spans arrive in left-to-right reading order
    // (x ascending). The pipeline must reverse the WORD order so md/html/
    // plain-text read right-to-left, without char-flipping each word. ~keep
    #[test]
    fn reorder_rtl_word_runs_reverses_word_order() {
        // "اﻧﻮاع اﳋﻄﻮط اﻟﻌﺮﺑﻴﺔ": logical-first word "اﻧﻮاع" is rightmost.
        // ~keep
        let mut v = vec![
            ordered("اﻟﻌﺮﺑﻴﺔ", 160.0, 700.0, 0),
            ordered(" ", 277.0, 700.0, 1),
            ordered("اﳋﻄﻮط", 288.0, 700.0, 2),
            ordered(" ", 409.0, 700.0, 3),
            ordered("اﻧﻮاع", 420.0, 700.0, 4),
        ];
        reorder_rtl_word_runs(&mut v);
        let texts: Vec<&str> = v.iter().map(|o| o.span.text.as_str()).collect();
        assert_eq!(texts, vec!["اﻧﻮاع", " ", "اﳋﻄﻮط", " ", "اﻟﻌﺮﺑﻴﺔ"]);
        assert!(v.iter().enumerate().all(|(i, o)| o.reading_order == i));
    }

    #[test]
    fn reorder_rtl_word_runs_leaves_ltr_alone() {
        let mut v = vec![
            ordered("The", 10.0, 700.0, 0),
            ordered(" ", 30.0, 700.0, 1),
            ordered("quick", 40.0, 700.0, 2),
        ];
        reorder_rtl_word_runs(&mut v);
        let texts: Vec<&str> = v.iter().map(|o| o.span.text.as_str()).collect();
        assert_eq!(texts, vec!["The", " ", "quick"]);
    }

    #[test]
    fn reorder_rtl_word_runs_preserves_distinct_structure_mcids() {
        let mut spans = vec![
            structure_ordered("الحالة", 500.0, 0, 24),
            structure_ordered("الرمز", 300.0, 1, 25),
            structure_ordered("العدد", 100.0, 2, 26),
        ];

        reorder_rtl_word_runs(&mut spans);

        let texts: Vec<&str> = spans.iter().map(|span| span.span.text.as_str()).collect();
        assert_eq!(texts, ["الحالة", "الرمز", "العدد"]);
    }

    #[test]
    fn reorder_rtl_word_runs_reverses_fragments_within_one_structure_mcid() {
        let mut spans = vec![
            structure_ordered("הבדיקה", 100.0, 0, 14),
            structure_ordered("שלבי", 300.0, 1, 14),
        ];

        reorder_rtl_word_runs(&mut spans);

        let texts: Vec<&str> = spans.iter().map(|span| span.span.text.as_str()).collect();
        assert_eq!(texts, ["שלבי", "הבדיקה"]);
    }
}

#[cfg(test)]
mod writing_mode_tests {
    use super::*;
    use crate::geometry::Rect;

    #[test]
    fn recovered_curved_glyphs_keep_their_source_weight_for_vertical_routing() {
        let bbox = Rect::new(0.0, 0.0, 10.0, 12.0);
        let curved = TextSpan {
            text: "abcdef ghijkl mnopqr stuvwx".into(),
            glyph_geometry: Some(vec![(bbox, 0.0); 27]),
            inferred_space_offsets: vec![6, 13, 20],
            ..Default::default()
        };
        let vertical = TextSpan {
            text: "vertical".into(),
            wmode: 1,
            ..Default::default()
        };
        let spans = [curved, vertical.clone(), vertical.clone()];
        assert_eq!(crate::layout::writing_mode_counts(&spans), (2, 26));
        assert!(!is_vertical_majority(&spans));

        let horizontal = TextSpan {
            text: "horizontal".into(),
            ..Default::default()
        };
        assert!(is_vertical_majority(&[horizontal, vertical.clone()]));
        assert!(is_vertical_majority(&[vertical]));
        assert!(!is_vertical_majority(&[]));
    }
}
