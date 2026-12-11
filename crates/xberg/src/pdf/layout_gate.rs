//! Per-page pre-screen for adaptive layout detection ([`LayoutStrategy::Auto`]).
//!
//! Selects a page by what plain text extraction visibly gets wrong there.
//! Maths fonts, Greek letters and script spans alone do not select a page:
//! they mark inline maths, which plain text reads well enough.
//!
//! [`LayoutStrategy::Auto`]: crate::core::config::layout::LayoutStrategy::Auto

mod damage;
mod text_signals;

use crate::core::config::concurrency::ForkSafeCollect as _;
use rayon::prelude::*;
use xberg_native_pdf::PdfDocument;

use text_signals::{TextGateSignals, page_signals};

/// Equation numbers like `(8)` at the right end of a line with other text.
const EQUATION_NUMBERS_MIN: usize = 2;

/// Lines where maths glyphs and scripts are a large share of the line, or a
/// short line with maths centred in its column.
const DISPLAY_LINES_MIN: usize = 5;

/// Right-aligned columns of numeric spans, each on [`TABLE_COLUMN_MIN_ROWS`] rows.
const NUMERIC_COLUMNS_MIN: usize = 4;

const TABLE_COLUMN_MIN_ROWS: usize = 3;

/// Thin horizontal paths. A table ruled row by row draws dozens; a page's
/// dividers, underlines and form lines come to a handful.
const HORIZONTAL_RULES_MIN: usize = 40;

const JUNK_GLYPHS_MIN: usize = 3;
const STACKED_BRACKETS_MIN: usize = 1;
const DETACHED_ACCENTS_MIN: usize = 2;
const EMPTY_BRACKETS_MIN: usize = 1;

/// Fewer characters than this is no usable text layer.
const TEXT_LAYER_MIN_CHARS: usize = 40;

const SCAN_MIN_IMAGE_COVERAGE: f32 = 0.5;

/// A page with a text layer is still a scan when images cover at least this
/// fraction of it, its text boxes at most [`SCAN_MAX_TEXT_COVERAGE`] of it, and
/// at least [`SCAN_MIN_TEXT_ON_IMAGE`] of the text area lies on the images: the
/// text layer is a stamp, a fax header or a Bates number on a full-page image.
/// Looser bounds read a photo with its caption, a cover on a background image
/// or a letterhead as a scan, whose text would then be read twice.
const SCAN_OVERLAY_MIN_IMAGE_COVERAGE: f32 = 0.9;
const SCAN_MAX_TEXT_COVERAGE: f32 = 0.01;
const SCAN_MIN_TEXT_ON_IMAGE: f32 = 0.5;

/// Curved or filled paths on a page with no text layer: outlined text, not a blank page.
const OUTLINED_TEXT_MIN_PATHS: usize = 100;

const GRAPHICS_COVERAGE_MIN: f32 = 0.15;

/// Why the gate selected or skipped a page, recorded in extraction metadata.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GateReason {
    /// No usable text layer, and enough drawn paths to be outlined text.
    NoTextLayer,
    /// A raster image under no text layer, or under one too sparse to be the page's text.
    ScannedPage,
    MathText,
    TableText,
    TextDamage,
    GraphicsHeavy,
    /// A signal could not be gathered; the gate must not guess.
    SignalsUnavailable,
    PlainText,
    /// No text layer, no large image and no drawing.
    BlankPage,
    /// Explicit request selection overrides automatic heuristics. ~keep
    ExplicitSelection,
    /// The caller explicitly excluded this page. ~keep
    ExplicitExclusion,
}

impl GateReason {
    pub(crate) fn wire_name(self) -> &'static str {
        match self {
            Self::NoTextLayer => "no_text_layer",
            Self::ScannedPage => "scanned_page",
            Self::MathText => "math_text",
            Self::TableText => "table_text",
            Self::TextDamage => "text_damage",
            Self::GraphicsHeavy => "graphics_heavy",
            Self::SignalsUnavailable => "signals_unavailable",
            Self::PlainText => "plain_text",
            Self::BlankPage => "blank_page",
            Self::ExplicitSelection => "explicit_selection",
            Self::ExplicitExclusion => "explicit_exclusion",
        }
    }
}

#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PageGateDecision {
    pub run_layout: bool,
    pub reason: GateReason,
}

impl PageGateDecision {
    fn run(reason: GateReason) -> Self {
        Self {
            run_layout: true,
            reason,
        }
    }

    fn skip(reason: GateReason) -> Self {
        Self {
            run_layout: false,
            reason,
        }
    }
}

/// The decision for a page whose text layer is not its text, or `None`: a
/// scan, or a textless page of outlined text. Decided before any text count,
/// so a scan whose few text-layer glyphs look damaged still reads as a scan.
fn no_text_layer_decision(s: &TextGateSignals) -> Option<PageGateDecision> {
    let textless = s.text_chars < TEXT_LAYER_MIN_CHARS;
    let stamped = s.image_coverage >= SCAN_OVERLAY_MIN_IMAGE_COVERAGE
        && s.text_coverage <= SCAN_MAX_TEXT_COVERAGE
        && s.text_on_image >= SCAN_MIN_TEXT_ON_IMAGE;
    if (textless && s.image_coverage >= SCAN_MIN_IMAGE_COVERAGE) || stamped {
        return Some(PageGateDecision::run(GateReason::ScannedPage));
    }
    (textless && s.vector_paths >= OUTLINED_TEXT_MIN_PATHS).then(|| PageGateDecision::run(GateReason::NoTextLayer))
}

fn has_text_damage(s: &TextGateSignals) -> bool {
    s.damage.junk_glyphs >= JUNK_GLYPHS_MIN
        || s.damage.stacked_brackets >= STACKED_BRACKETS_MIN
        || s.damage.detached_accents >= DETACHED_ACCENTS_MIN
        || s.damage.empty_brackets >= EMPTY_BRACKETS_MIN
}

fn decide_page(s: &TextGateSignals, graphics_pages: bool) -> PageGateDecision {
    if let Some(decision) = no_text_layer_decision(s) {
        return decision;
    }
    let reason = if s.equation_numbers >= EQUATION_NUMBERS_MIN || s.display_lines >= DISPLAY_LINES_MIN {
        Some(GateReason::MathText)
    } else if s.numeric_columns >= NUMERIC_COLUMNS_MIN || s.horizontal_rules >= HORIZONTAL_RULES_MIN {
        Some(GateReason::TableText)
    } else if has_text_damage(s) {
        Some(GateReason::TextDamage)
    } else if graphics_pages && s.image_coverage + s.vector_coverage >= GRAPHICS_COVERAGE_MIN {
        Some(GateReason::GraphicsHeavy)
    } else {
        None
    };
    match reason {
        Some(reason) => PageGateDecision::run(reason),
        None if s.text_chars < TEXT_LAYER_MIN_CHARS => PageGateDecision::skip(GateReason::BlankPage),
        None => PageGateDecision::skip(GateReason::PlainText),
    }
}

/// Decide every page of `doc`; `graphics_pages` is
/// [`LayoutDetectionConfig::auto_graphics_pages`].
///
/// Infallible: a page whose signals cannot be gathered runs the model with
/// [`GateReason::SignalsUnavailable`] rather than failing extraction.
///
/// [`LayoutDetectionConfig::auto_graphics_pages`]: crate::core::config::layout::LayoutDetectionConfig::auto_graphics_pages
pub(crate) fn decide_pages(doc: &PdfDocument, page_count: usize, graphics_pages: bool) -> Vec<PageGateDecision> {
    (0..page_count)
        .into_par_iter()
        .map(|page_index| match page_signals(doc, page_index) {
            Some(signals) => decide_page(&signals, graphics_pages),
            None => PageGateDecision::run(GateReason::SignalsUnavailable),
        })
        .fork_safe_collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> TextGateSignals {
        TextGateSignals {
            text_chars: 2_000,
            ..Default::default()
        }
    }

    fn reason(s: &TextGateSignals) -> GateReason {
        decide_page(s, true).reason
    }

    #[test]
    fn each_signal_selects_at_its_threshold_only() {
        type Set = fn(&mut TextGateSignals, usize);
        let cases: [(&str, usize, Set); 8] = [
            ("equation_numbers", 2, |s, n| s.equation_numbers = n),
            ("display_lines", 5, |s, n| s.display_lines = n),
            ("numeric_columns", 4, |s, n| s.numeric_columns = n),
            ("horizontal_rules", 40, |s, n| s.horizontal_rules = n),
            ("junk_glyphs", 3, |s, n| s.damage.junk_glyphs = n),
            ("stacked_brackets", 1, |s, n| s.damage.stacked_brackets = n),
            ("detached_accents", 2, |s, n| s.damage.detached_accents = n),
            ("empty_brackets", 1, |s, n| s.damage.empty_brackets = n),
        ];
        for (name, threshold, set) in cases {
            let mut at = plain();
            set(&mut at, threshold);
            assert!(decide_page(&at, false).run_layout, "{name} at {threshold} must select");
            let mut below = plain();
            set(&mut below, threshold - 1);
            assert!(
                !decide_page(&below, true).run_layout,
                "{name} below {threshold} must skip"
            );
        }
    }

    #[test]
    fn reasons_follow_the_signal_family() {
        let mut maths = TextGateSignals {
            equation_numbers: 2,
            numeric_columns: 4,
            ..plain()
        };
        maths.damage.junk_glyphs = 3;
        assert_eq!(reason(&maths), GateReason::MathText);
        let display = TextGateSignals {
            display_lines: 5,
            ..plain()
        };
        assert_eq!(reason(&display), GateReason::MathText);
        let mut table = TextGateSignals {
            horizontal_rules: 40,
            ..plain()
        };
        table.damage.junk_glyphs = 3;
        assert_eq!(reason(&table), GateReason::TableText);
        let mut damaged = plain();
        damaged.damage.stacked_brackets = 1;
        assert_eq!(reason(&damaged), GateReason::TextDamage);
        assert_eq!(
            decide_page(&plain(), true),
            PageGateDecision::skip(GateReason::PlainText)
        );
    }

    #[test]
    fn maths_and_tables_below_every_threshold_do_not_select() {
        let inline_maths = TextGateSignals {
            equation_numbers: 1,
            display_lines: 4,
            numeric_columns: 3,
            horizontal_rules: 39,
            ..plain()
        };
        assert!(!decide_page(&inline_maths, true).run_layout);
    }

    #[test]
    fn graphics_rule_selects_covered_pages_unless_turned_off() {
        let raster = TextGateSignals {
            image_coverage: 0.15,
            ..plain()
        };
        assert_eq!(
            decide_page(&raster, true),
            PageGateDecision::run(GateReason::GraphicsHeavy)
        );
        assert_eq!(
            decide_page(&raster, false),
            PageGateDecision::skip(GateReason::PlainText)
        );
        let mixed = TextGateSignals {
            image_coverage: 0.1,
            vector_coverage: 0.1,
            ..plain()
        };
        assert_eq!(reason(&mixed), GateReason::GraphicsHeavy);
        let light = TextGateSignals {
            image_coverage: 0.1,
            ..plain()
        };
        assert!(!decide_page(&light, true).run_layout);
        // A figure alone on a page, too small to be a scan.
        let figure_only = TextGateSignals {
            image_coverage: 0.3,
            ..Default::default()
        };
        assert_eq!(reason(&figure_only), GateReason::GraphicsHeavy);
        assert_eq!(
            decide_page(&figure_only, false),
            PageGateDecision::skip(GateReason::BlankPage)
        );
        let table = TextGateSignals {
            numeric_columns: 4,
            image_coverage: 0.4,
            ..plain()
        };
        assert_eq!(reason(&table), GateReason::TableText);
    }

    #[test]
    fn textless_pages_run_when_scanned_or_damaged_and_skip_when_blank() {
        let scan = TextGateSignals {
            text_chars: 39,
            image_coverage: 0.5,
            ..Default::default()
        };
        assert_eq!(
            decide_page(&scan, false),
            PageGateDecision::run(GateReason::ScannedPage)
        );
        let captioned = TextGateSignals { text_chars: 40, ..scan };
        assert_eq!(decide_page(&captioned, false).reason, GateReason::PlainText);
        let short_junk = TextGateSignals {
            text_chars: 10,
            damage: damage::TextDamage {
                junk_glyphs: 4,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(reason(&short_junk), GateReason::TextDamage);
        // A scan whose few text-layer glyphs look damaged is still a scan.
        let scan_with_junk = TextGateSignals {
            image_coverage: 0.9,
            ..short_junk.clone()
        };
        assert_eq!(reason(&scan_with_junk), GateReason::ScannedPage);
        assert_eq!(
            decide_page(&TextGateSignals::default(), true),
            PageGateDecision::skip(GateReason::BlankPage)
        );
        let figure_under_scan_bar = TextGateSignals {
            image_coverage: 0.49,
            ..Default::default()
        };
        assert_eq!(decide_page(&figure_under_scan_bar, false).reason, GateReason::BlankPage);
    }

    #[test]
    fn outlined_text_runs_and_a_few_panels_do_not() {
        let outlined = TextGateSignals {
            vector_paths: 100,
            ..Default::default()
        };
        assert_eq!(
            decide_page(&outlined, false),
            PageGateDecision::run(GateReason::NoTextLayer)
        );
        let panels = TextGateSignals {
            vector_paths: 99,
            ..Default::default()
        };
        assert_eq!(decide_page(&panels, false).reason, GateReason::BlankPage);
        // With a text layer the text decides, not the drawing.
        let drawn_text_page = TextGateSignals {
            vector_paths: 500,
            text_coverage: 0.3,
            ..plain()
        };
        assert_eq!(decide_page(&drawn_text_page, false).reason, GateReason::PlainText);
    }

    #[test]
    fn a_stamp_on_a_full_page_image_is_a_scan() {
        // A Bates stamp or fax header in the text layer of a full-bleed scan,
        // reading as equation numbers.
        let stamped = TextGateSignals {
            text_chars: 80,
            text_coverage: 0.004,
            text_on_image: 1.0,
            image_coverage: 1.0,
            equation_numbers: 2,
            ..Default::default()
        };
        assert_eq!(reason(&stamped), GateReason::ScannedPage);
        for (text_coverage, text_on_image, image_coverage) in
            [(0.03, 1.0, 1.0), (0.005, 1.0, 0.89), (0.008, 0.49, 0.95)]
        {
            // A cover title on a background image, a caption on a large photo, a letterhead.
            let not_a_scan = TextGateSignals {
                text_coverage,
                text_on_image,
                image_coverage,
                ..TextGateSignals {
                    text_chars: 80,
                    ..Default::default()
                }
            };
            assert_ne!(decide_page(&not_a_scan, false).reason, GateReason::ScannedPage);
        }
        // An OCR text layer over a scan is the page's text.
        let ocr = TextGateSignals {
            text_coverage: 0.3,
            text_on_image: 1.0,
            image_coverage: 0.95,
            ..plain()
        };
        assert_eq!(decide_page(&ocr, false).reason, GateReason::PlainText);
    }
}
