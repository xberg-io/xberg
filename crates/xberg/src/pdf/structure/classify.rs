//! Heading classification for paragraphs using font-size clustering.

use crate::rendering::arxiv_stamp::{is_partial_stamp, trailing_stamp_start};

use super::constants::{
    MAX_BOLD_HEADING_WORD_COUNT, MAX_HEADING_DISTANCE_MULTIPLIER, MAX_HEADING_WORD_COUNT, MAX_TITLE_WORD_COUNT,
    MIN_BLOCKS_FOR_FONT_HEADING, MIN_HEADING_FONT_GAP, MIN_HEADING_FONT_RATIO, MIN_TABULAR_NUMERIC_TOKENS,
    TABULAR_NUMERIC_TOKEN_DIVISOR,
};
use super::regions::{looks_like_bare_url, looks_like_figure_label};
use super::types::{LayoutHintClass, PdfParagraph};
use crate::pdf::hierarchy::SegmentData;

const SAL_DIRECTION_PREFIXES: [&str; 6] = [
    "__deref__inout",
    "__deref__out",
    "__deref__in",
    "__inout",
    "__out",
    "__in",
];
const SAL_DIRECTION_MODIFIERS: [&str; 7] = ["opt", "ecount", "bcount", "full", "part", "z", "nz"];
const CHANGELOG_VERSION_MAX_LEFT_OFFSET_RATIO: f32 = 0.75;
const CHANGELOG_VERSION_MAX_VERTICAL_GAP_RATIO: f32 = 2.0;
const CHANGELOG_VERSION_MAX_VERTICAL_OVERLAP_RATIO: f32 = 0.25;
const CHANGELOG_COMBINED_MIN_HEIGHT_RATIO: f32 = 1.5;
const CHANGELOG_COMBINED_MIN_BASELINE_GAP_RATIO: f32 = 0.5;
const SPARSE_PEER_HEADING_MIN_PAGES: usize = 2;
const SPARSE_PEER_HEADING_FONT_TOLERANCE: f32 = 0.5;
type ParagraphBbox = (f32, f32, f32, f32);

/// Demote structure-tree heading tags attached to standalone SAL annotations.
///
/// Tagged API references sometimes expose direction annotations such as `__in`
/// as headings. These are parameter metadata, not document structure. Keep the
/// guard deliberately narrow, and retain headings backed by a layout heading
/// class or code-block classification.
pub(super) fn demote_structure_annotation_headings(paragraphs: &mut [PdfParagraph]) {
    for para in paragraphs {
        if para.heading_level.is_none()
            || para.is_code_block
            || matches!(
                para.layout_class,
                Some(LayoutHintClass::Title | LayoutHintClass::SectionHeader)
            )
        {
            continue;
        }

        let text = paragraph_plain_text(para);
        if is_sal_direction_annotation(text.trim()) {
            para.heading_level = None;
        }
    }
}

fn is_sal_direction_annotation(text: &str) -> bool {
    let base = if let Some((base, arguments)) = text.split_once('(') {
        let Some(arguments) = arguments.strip_suffix(')') else {
            return false;
        };
        if arguments.is_empty()
            || !arguments
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ','))
        {
            return false;
        }
        base
    } else {
        text
    };

    SAL_DIRECTION_PREFIXES.iter().any(|prefix| {
        let Some(suffix) = base.strip_prefix(prefix) else {
            return false;
        };
        suffix.is_empty()
            || suffix.strip_prefix('_').is_some_and(|modifiers| {
                !modifiers.is_empty()
                    && modifiers
                        .split('_')
                        .all(|modifier| SAL_DIRECTION_MODIFIERS.contains(&modifier))
            })
    })
}

/// Classify paragraphs as headings or body using the global heading map and bold heuristic.
pub(super) fn classify_paragraphs(paragraphs: &mut [PdfParagraph], heading_map: &[(f32, Option<u8>)]) {
    tracing::debug!(
        paragraph_count = paragraphs.len(),
        heading_clusters = heading_map.len(),
        body_font = heading_map
            .iter()
            .find(|(_, l)| l.is_none())
            .map(|(c, _)| *c)
            .unwrap_or(0.0),
        "classify_paragraphs: start"
    );
    let gap_info = precompute_gap_info(heading_map);
    let body_font_size = heading_map
        .iter()
        .find(|(_, level)| level.is_none())
        .map(|(centroid, _)| *centroid)
        .unwrap_or(0.0);
    let assigned_heading_levels = paragraphs
        .iter()
        .map(|paragraph| paragraph.heading_level)
        .collect::<Vec<_>>();
    for (para, assigned_heading_level) in paragraphs.iter_mut().zip(&assigned_heading_levels) {
        if assigned_heading_level.is_some() {
            continue;
        }
        let word_count = para.word_count;

        let layout_says_text = para.layout_class == Some(super::types::LayoutHintClass::Text);
        let heading_level = find_heading_level(para.dominant_font_size, heading_map, &gap_info);
        let heading_level = if layout_says_text {
            if para.is_bold && heading_level.is_some() {
                heading_level
            } else {
                None
            }
        } else {
            heading_level
        };

        let para_text: String = if !para.text.is_empty() {
            para.text.clone()
        } else {
            para.lines
                .iter()
                .flat_map(|l| l.segments.iter())
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };

        if let Some(level) = heading_level
            && word_count <= MAX_HEADING_WORD_COUNT
            && !super::layout_classify::is_separator_text(&para_text)
            && !looks_like_bare_url(&para_text)
            && !reads_as_body_content(&para_text, word_count)
        {
            para.heading_level = Some(level);
            continue;
        }

        let is_italic = if !para.text.is_empty() {
            para.lines
                .first()
                .and_then(|l| l.segments.first())
                .is_some_and(|s| s.is_italic)
        } else {
            !para.lines.is_empty() && para.lines.iter().all(|l| l.segments.iter().all(|s| s.is_italic))
        };
        let layout_text_overridable = if layout_says_text {
            body_font_size > 0.0 && para.dominant_font_size > body_font_size + 1.0
        } else {
            true
        };
        if (para.is_bold || is_italic)
            && !para.is_list_item
            && layout_text_overridable
            && word_count <= MAX_BOLD_HEADING_WORD_COUNT
        {
            let t = para_text.trim();
            let italic_ok = if is_italic && !para.is_bold {
                !t.contains('@') && !t.contains(',') && t.chars().next().is_some_and(|c| c.is_uppercase())
            } else {
                true
            };
            let too_short_at_body =
                word_count <= 2 && body_font_size > 0.0 && para.dominant_font_size <= body_font_size + 0.5;
            let period_ok = !ends_with_sentence_period(t) || is_section_pattern(t);
            let colon_ok = !t.ends_with(':') || is_all_caps_text(t);
            if italic_ok
                && !too_short_at_body
                && period_ok
                && colon_ok
                && !looks_like_figure_label(t)
                && !looks_like_bare_url(t)
                && !super::layout_classify::is_separator_text(t)
            {
                let level = infer_bold_heading_level(para.dominant_font_size, body_font_size, t);
                para.heading_level = Some(level);
            }
        }

        if para.heading_level.is_none()
            && !para.is_list_item
            && !para.is_code_block
            && (2..=MAX_HEADING_WORD_COUNT).contains(&word_count)
        {
            let t = para_text.trim();
            if starts_with_section_number(t)
                && !t.ends_with(':')
                && !looks_like_figure_label(t)
                && !super::layout_classify::is_separator_text(t)
            {
                let at_or_above_body = body_font_size <= 0.0 || para.dominant_font_size >= body_font_size - 0.5;
                let layout_ok = !layout_says_text
                    || (body_font_size > 0.0 && para.dominant_font_size > body_font_size + 1.0)
                    || para.is_bold;
                if at_or_above_body && layout_ok {
                    let level = infer_section_level(t);
                    para.heading_level = Some(level);
                }
            }
        }

        if para.is_code_block {
            para.heading_level = None;
        }

        if para.heading_level.is_none()
            && !para.is_list_item
            && !para.is_code_block
            && !para.is_formula
            && word_count <= FORMULA_MAX_WORDS
            && reads_as_formula(&para_text)
        {
            para.is_formula = true;
            para.heading_level = None;
        }

        if para.heading_level.is_none()
            && !para.is_list_item
            && !para.is_code_block
            && !para.is_page_furniture
            && body_font_size > 0.0
            && para.dominant_font_size >= body_font_size + 1.0
        {
            let rescue_text = para_text.trim();
            let rescue_wc = rescue_text.split_whitespace().count();
            let rescue_colon_ok = !rescue_text.ends_with(':') || is_all_caps_text(rescue_text);
            if (1..=8).contains(&rescue_wc)
                && !ends_with_sentence_period(rescue_text)
                && rescue_colon_ok
                && !looks_like_figure_label(rescue_text)
                && !super::layout_classify::is_separator_text(rescue_text)
                && !starts_with_lowercase_or_continuation(rescue_text)
            {
                let ratio = para.dominant_font_size / body_font_size;
                let rescue_level = if ratio > 1.6 {
                    1
                } else if ratio > 1.3 {
                    2
                } else {
                    3
                };
                para.heading_level = Some(rescue_level);
            }
        }
    }

    demote_continuation_headings(paragraphs);
    for (paragraph, assigned_heading_level) in paragraphs.iter_mut().zip(assigned_heading_levels) {
        if assigned_heading_level.is_some() {
            paragraph.heading_level = assigned_heading_level;
        }
    }

    for para in paragraphs.iter_mut() {
        if para.heading_level.is_some()
            || para.is_list_item
            || para.is_code_block
            || para.is_formula
            || para.is_page_furniture
        {
            continue;
        }

        let text: String = if !para.text.is_empty() {
            para.text.clone()
        } else {
            para.lines
                .iter()
                .flat_map(|l| l.segments.iter())
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let t = text.trim();
        let wc = t.split_whitespace().count();
        if wc == 0 || wc > 15 {
            continue;
        }

        if wc == 1 && !t.ends_with(':') {
            continue;
        }

        if !is_all_caps_text(t) {
            continue;
        }

        if looks_like_figure_label(t) || super::layout_classify::is_separator_text(t) {
            continue;
        }

        let level = if body_font_size > 0.0 {
            let ratio = para.dominant_font_size / body_font_size;
            if ratio > 1.4 {
                1
            } else if ratio > 1.2 || wc <= 5 {
                2
            } else {
                3
            }
        } else if wc <= 5 {
            2
        } else {
            3
        };
        para.heading_level = Some(level);
    }

    demote_matrix_fragment_headings(paragraphs);
    detect_indentation_based_lists(paragraphs);

    detect_monospace_code_blocks(paragraphs);
}

/// Clear a heading level from a column fragment of a matrix: two or three separated capital
/// letters (`V I`, `I V I`) that a two-column display split out of a bracketed block. It clusters
/// into a heading font and reads as an all-caps title, but it names no section.
fn demote_matrix_fragment_headings(paragraphs: &mut [PdfParagraph]) {
    // A matrix is a stack of rows, so more than one fragment must show the display that split
    // them. A lone `U S` is a title, and demoting it loses a real heading.
    let fragments = paragraphs
        .iter()
        .filter(|para| is_matrix_fragment(effective_text_cow(para).trim()))
        .count();
    if fragments < 2 {
        return;
    }
    for para in paragraphs {
        if para.heading_level.is_some() && is_matrix_fragment(effective_text_cow(para).trim()) {
            para.heading_level = None;
        }
    }
}

/// Whether `text` is a column fragment of a matrix: two or three separated capital letters
/// (`V I`, `I V I`). A section title set in spaced capitals runs to more letters, and a real
/// heading carries a word.
pub(super) fn is_matrix_fragment(text: &str) -> bool {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    (2..=3).contains(&tokens.len())
        && tokens
            .iter()
            .all(|token| token.len() == 1 && token.as_bytes()[0].is_ascii_uppercase())
}

/// Whether `text` is a piece of an equation rather than a heading: it carries a math operator and
/// either opens with one, holds no word of two or more letters, or is mostly operators and
/// brackets. A display formula sets its large glyphs (a big `∑`, `Φ =`) above the body size, so a
/// line of them clusters into a heading font; each false heading then adds a font tier that
/// demotes the real headings by a level. Text with no operator is left alone, so a year or a
/// chapter number set as a heading is unaffected. ~keep
pub(super) fn reads_as_math_fragment(text: &str) -> bool {
    let text = text.trim();
    let mut operators = 0usize;
    let mut symbols = 0usize;
    let mut visible = 0usize;
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        visible += 1;
        if is_math_operator(c) {
            operators += 1;
            symbols += 1;
        } else if matches!(c, '(' | ')' | '[' | ']' | '{' | '}') {
            symbols += 1;
        }
    }
    if operators == 0 {
        return false;
    }
    let opens_with_operator = text.chars().next().is_some_and(is_math_operator);
    let has_word = text
        .split_whitespace()
        .any(|word| word.chars().filter(|c| c.is_alphabetic()).count() >= 2);
    opens_with_operator || !has_word || symbols.saturating_mul(2) >= visible
}

/// An arithmetic, relation or n-ary operator: ASCII `+ < = >`, `± × ÷` and the Mathematical
/// Operators blocks (`∑ − ≤ ∫` and the rest).
pub(crate) fn is_math_operator(c: char) -> bool {
    matches!(
        c,
        '+' | '<'
            | '='
            | '>'
            | '\u{00B1}'
            | '\u{00D7}'
            | '\u{00F7}'
            | '\u{2200}'..='\u{22FF}'
            | '\u{2A00}'..='\u{2AFF}'
    )
}

/// Longest text that may read as an equation rather than as prose carrying symbols.
const FORMULA_MAX_WORDS: usize = 30;
/// Share of math characters above which a short line is an equation.
const FORMULA_MIN_MATH_DENSITY: f64 = 0.15;
/// Math characters a line needs before its length is considered.
const FORMULA_MIN_MATH_CHARS: usize = 3;

/// Mark paragraphs whose text reads as a standalone equation.
///
/// A fragment of an equation, a legend or a row of numbers carries math characters without
/// a relation joining two operands; only a line with one is written as display math.
///
/// This is the font-independent half of `classify_paragraphs`, split out so the
/// heuristic extraction path — which has no structure tree and therefore never
/// runs `classify_paragraphs` — classifies an equation line the same way. Without
/// it a born-digital equation stays an ordinary paragraph, so Markdown has no
/// `Formula` element to write as display math.
pub(super) fn classify_formula_paragraphs(paragraphs: &mut [PdfParagraph]) {
    for para in paragraphs {
        if para.is_formula
            || para.heading_level.is_some()
            || para.is_list_item
            || para.is_code_block
            || para.is_page_furniture
        {
            continue;
        }
        if para.word_count > FORMULA_MAX_WORDS {
            continue;
        }
        let text = if !para.text.is_empty() {
            std::borrow::Cow::Borrowed(para.text.as_str())
        } else {
            std::borrow::Cow::Owned(
                para.lines
                    .iter()
                    .flat_map(|line| line.segments.iter())
                    .map(|segment| segment.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        };
        if reads_as_formula(&text) {
            para.is_formula = true;
        }
    }
}

/// Whether `text` carries enough math characters to be an equation line.
fn reads_as_formula(text: &str) -> bool {
    let total_chars = text.chars().count();
    if total_chars == 0 {
        return false;
    }
    let math_char_count = text.chars().filter(|c| is_math_character(*c)).count();
    (math_char_count >= FORMULA_MIN_MATH_CHARS
        || (math_char_count as f64 / total_chars as f64) >= FORMULA_MIN_MATH_DENSITY)
        && reads_as_equation_structure(text)
        && super::math_inline::relations_join_operands(text)
        && !super::math_inline::relations_side_by_side(text)
}

/// Whether `text` is structured as an equation line rather than a sentence.
///
/// A symbol count alone cannot separate `x = y + 1` from `We use x = y + z^2 here.`:
/// both carry math characters. An equation line holds only operands (`x`, `H2O`,
/// `mc^2`), function names (`sin`, `lim`) and operators, so an ordinary lowercase word
/// keeps the line prose and lets the inline-math pass annotate the expression in place.
fn reads_as_equation_structure(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .all(|word| {
            let letters = word.chars().filter(|c| c.is_alphabetic()).count();
            let digits = word.chars().filter(|c| c.is_numeric()).count();
            // Two letters tolerate short variables (`xy`); all-caps names are variables.
            letters <= 2
                || digits > 0
                || super::math_inline::is_math_name(word)
                || !word.chars().any(char::is_lowercase)
        })
}

/// Most common left edge, bucketed to 0.1pt. Ties go to the smallest x so the
/// result does not depend on hash iteration order.
fn modal_left_position(left_positions: &[f32]) -> f32 {
    let mut freq_map: std::collections::BTreeMap<i32, usize> = std::collections::BTreeMap::new();
    for &pos in left_positions {
        *freq_map.entry((pos * 10.0) as i32).or_default() += 1;
    }
    let bucket = freq_map
        .into_iter()
        .fold(None, |best: Option<(i32, usize)>, (bucket, count)| match best {
            Some((_, best_count)) if best_count >= count => best,
            _ => Some((bucket, count)),
        })
        .map_or(0, |(bucket, _)| bucket);
    bucket as f32 / 10.0
}

/// W2.B: Detect indentation-based lists (unordered by indent level).
///
/// Paragraphs that are horizontally shifted right relative to surrounding paragraphs
/// are often list items. This pass identifies them by:
/// 1. Computing the modal left X across all paragraphs on each page
/// 2. Finding paragraphs indented >= 12 points right of the modal
/// 3. Requiring they follow or precede another short paragraph at the same indent
fn detect_indentation_based_lists(paragraphs: &mut [PdfParagraph]) {
    if paragraphs.len() < 2 {
        return;
    }

    const INDENT_THRESHOLD: f32 = 12.0;

    let mut left_positions: Vec<f32> = paragraphs
        .iter()
        .filter_map(|p| p.block_bbox.map(|(left, _, _, _)| left))
        .collect();

    if left_positions.is_empty() {
        return;
    }

    left_positions.sort_by(|a, b| a.total_cmp(b));
    let modal_left = modal_left_position(&left_positions);

    for i in 0..paragraphs.len() {
        let para = &paragraphs[i];

        if para.is_list_item
            || para.is_code_block
            || para.is_formula
            || para.heading_level.is_some()
            || is_matrix_fragment(effective_text_cow(para).trim())
        {
            continue;
        }

        let left_x = para.block_bbox.map(|(left, _, _, _)| left).unwrap_or(0.0);
        let is_indented = left_x >= modal_left + INDENT_THRESHOLD;

        if !is_indented {
            continue;
        }

        let para_text = if !para.text.is_empty() {
            para.text.clone()
        } else {
            para.lines
                .iter()
                .flat_map(|l| l.segments.iter())
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let word_count = para_text.split_whitespace().count();

        if super::pipeline::is_probable_author_byline(&para_text) || is_numeric_prose_continuation(&para_text) {
            continue;
        }

        let has_context = if i > 0 {
            let prev_text = if !paragraphs[i - 1].text.is_empty() {
                paragraphs[i - 1].text.clone()
            } else {
                paragraphs[i - 1]
                    .lines
                    .iter()
                    .flat_map(|l| l.segments.iter())
                    .map(|s| s.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let prev_wc = prev_text.split_whitespace().count();
            prev_wc <= 20
        } else {
            false
        };

        let followed_by_context = if i + 1 < paragraphs.len() {
            let next_text = if !paragraphs[i + 1].text.is_empty() {
                paragraphs[i + 1].text.clone()
            } else {
                paragraphs[i + 1]
                    .lines
                    .iter()
                    .flat_map(|l| l.segments.iter())
                    .map(|s| s.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let next_wc = next_text.split_whitespace().count();
            next_wc <= 20
        } else {
            false
        };

        if (word_count <= 30) && (has_context || followed_by_context) {
            paragraphs[i].is_list_item = true;
            paragraphs[i].layout_class = Some(LayoutHintClass::ListItem);
        }
    }
}

fn is_numeric_prose_continuation(text: &str) -> bool {
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    if first.is_empty() || !first.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    words
        .next()
        .is_none_or(|word| word.chars().next().is_some_and(char::is_lowercase))
}

/// W2.C: Detect monospace code-block sequences.
///
/// Multiple consecutive paragraphs where all lines are monospace should be
/// marked as code blocks. This handles code snippets that don't have explicit
/// code block markers.
fn detect_monospace_code_blocks(paragraphs: &mut [PdfParagraph]) {
    if paragraphs.is_empty() {
        return;
    }

    let mut i = 0;
    while i < paragraphs.len() {
        let para = &paragraphs[i];

        if para.is_code_block || para.is_list_item || para.is_formula || para.heading_level.is_some() {
            i += 1;
            continue;
        }

        let is_all_monospace = !para.lines.is_empty() && para.lines.iter().all(|l| l.is_monospace);

        if !is_all_monospace {
            i += 1;
            continue;
        }

        // A lone paragraph that already carries two or more monospace lines is a
        // complete multi-line code listing by itself — it does not need a consecutive
        // monospace neighbor to qualify, unlike the one-monospace-line-per-paragraph
        // case merged below (common when code line-leading splits each line into its
        // own paragraph). This purely font-based signal cannot distinguish a genuine
        // code listing from a document set entirely in a monospace face, or from a
        // 2-line caption/table cell that happens to share that font — both are
        // accepted, pre-existing limitations of this heuristic (unchanged by this
        // addition, which only mirrors pipeline.rs's identical paragraph-level gate),
        // not something overlooked here. ~keep
        if para.lines.len() >= 2 {
            paragraphs[i].is_code_block = true;
            paragraphs[i].layout_class = Some(LayoutHintClass::Code);
            i += 1;
            continue;
        }

        if i + 1 < paragraphs.len() {
            let next_para = &paragraphs[i + 1];
            let next_is_monospace = !next_para.lines.is_empty()
                && next_para.lines.iter().all(|l| l.is_monospace)
                && !next_para.is_list_item
                && !next_para.is_formula
                && next_para.heading_level.is_none();

            if next_is_monospace {
                paragraphs[i].is_code_block = true;
                paragraphs[i].layout_class = Some(LayoutHintClass::Code);
                paragraphs[i + 1].is_code_block = true;
                paragraphs[i + 1].layout_class = Some(LayoutHintClass::Code);

                let mut j = i + 2;
                while j < paragraphs.len() {
                    let para_j = &paragraphs[j];
                    let is_monospace_j = !para_j.lines.is_empty()
                        && para_j.lines.iter().all(|l| l.is_monospace)
                        && !para_j.is_list_item
                        && !para_j.is_formula
                        && para_j.heading_level.is_none();

                    if is_monospace_j {
                        paragraphs[j].is_code_block = true;
                        paragraphs[j].layout_class = Some(LayoutHintClass::Code);
                        j += 1;
                    } else {
                        break;
                    }
                }

                i = j;
                continue;
            }
        }

        i += 1;
    }
}

/// Check if text starts with a lowercase letter or a common sentence-continuation word.
///
/// Mid-sentence fragments from column breaks often start with lowercase words or
/// common continuation words. Real headings typically start with uppercase letters,
/// numbers, or section markers.
pub(super) fn starts_with_lowercase_or_continuation(text: &str) -> bool {
    let first_char = text.chars().next();
    if first_char.is_some_and(|c| c.is_lowercase()) {
        return true;
    }

    let first_word = text.split_whitespace().next().unwrap_or("");
    let lower = first_word.to_lowercase();
    matches!(
        lower.as_str(),
        "is" | "are"
            | "was"
            | "were"
            | "to"
            | "of"
            | "in"
            | "on"
            | "for"
            | "and"
            | "or"
            | "but"
            | "the"
            | "a"
            | "an"
            | "that"
            | "which"
            | "with"
    )
}

/// Check if text is ALL-CAPS (>80% of alphabetic characters are uppercase).
///
/// Used to identify label-headings like "AGENCY:", "DEPARTMENT OF TRANSPORTATION",
/// "SUMMARY:" that are common in government and legal documents.
fn is_all_caps_text(text: &str) -> bool {
    let alpha_chars: Vec<char> = text.chars().filter(|c| c.is_alphabetic()).collect();
    if alpha_chars.len() < 2 {
        return false;
    }
    let upper_count = alpha_chars.iter().filter(|c| c.is_uppercase()).count();
    (upper_count as f64 / alpha_chars.len() as f64) > 0.8
}

/// Demote headings that follow paragraphs ending without sentence-terminating punctuation.
///
/// When a paragraph doesn't end with `.`, `?`, `!`, `:`, or `;`, the next paragraph
/// is likely a continuation (e.g., from a multi-column layout split). Headings
/// promoted by the rescue pass in this position are demoted back to body text.
///
/// Only demotes headings that were NOT confirmed by font-size clustering (i.e.,
/// headings at levels that could have come from the rescue pass).
fn demote_continuation_headings(paragraphs: &mut [PdfParagraph]) {
    if paragraphs.len() < 2 {
        return;
    }

    for i in 1..paragraphs.len() {
        if paragraphs[i].heading_level.is_none() {
            continue;
        }

        let prev = &paragraphs[i - 1];
        if prev.heading_level.is_some()
            || prev.is_list_item
            || prev.is_code_block
            || prev.is_formula
            || prev.is_page_furniture
        {
            continue;
        }

        let prev_text = if !prev.text.is_empty() {
            prev.text.clone()
        } else {
            prev.lines
                .iter()
                .flat_map(|l| l.segments.iter())
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let prev_trimmed = prev_text.trim_end();
        let ends_with_terminator = matches!(prev_trimmed.chars().last(), Some('.' | '?' | '!' | ':' | ';'));

        if !ends_with_terminator && !prev_trimmed.is_empty() {
            paragraphs[i].heading_level = None;
        }
    }
}

/// Find the heading level for a given font size by matching against the cluster centroids.
pub(super) fn find_heading_level(font_size: f32, heading_map: &[(f32, Option<u8>)], gap_info: &GapInfo) -> Option<u8> {
    if heading_map.is_empty() {
        return None;
    }
    if heading_map.len() == 1 {
        return heading_map[0].1;
    }

    let mut best_distance = f32::INFINITY;
    let mut best_level: Option<u8> = None;
    for &(centroid, level) in heading_map {
        let dist = (font_size - centroid).abs();
        if dist < best_distance {
            best_distance = dist;
            best_level = level;
        }
    }

    if best_distance > MAX_HEADING_DISTANCE_MULTIPLIER * gap_info.avg_gap {
        return None;
    }

    best_level
}

pub(super) struct GapInfo {
    avg_gap: f32,
}

pub(super) fn precompute_gap_info(heading_map: &[(f32, Option<u8>)]) -> GapInfo {
    if heading_map.len() <= 1 {
        return GapInfo { avg_gap: f32::INFINITY };
    }

    let mut centroids: Vec<f32> = heading_map.iter().map(|(c, _)| *c).collect();
    centroids.sort_by(|a, b| a.total_cmp(b));
    let gaps: Vec<f32> = centroids.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let avg_gap = if gaps.is_empty() {
        f32::INFINITY
    } else {
        gaps.iter().sum::<f32>() / gaps.len() as f32
    };

    GapInfo { avg_gap }
}

/// Refine heading levels across the entire document.
///
/// 1. Promotes the first heading to H1 when no H1 exists (title inference),
///    unless a sparse document repeats the same H2 tier at the start of pages.
/// 2. Merges consecutive H1 headings at the same font size into one title (any page).
/// 3. Demotes numbered section headings from H1 to H2 when a non-numbered title H1 exists.
/// 4. Preserves changelog section/version hierarchy where geometry confirms adjacency.
pub(super) fn refine_heading_hierarchy(all_pages: &mut [Vec<PdfParagraph>]) {
    split_combined_changelog_version_headings(all_pages);
    refine_heading_hierarchy_inner(all_pages);
    promote_changelog_version_headings(all_pages);
}

fn refine_heading_hierarchy_inner(all_pages: &mut [Vec<PdfParagraph>]) {
    let h1_count: usize = all_pages
        .iter()
        .flat_map(|page| page.iter())
        .filter(|p| p.heading_level == Some(1))
        .count();

    if h1_count == 0 {
        let has_any_heading = all_pages
            .iter()
            .flat_map(|page| page.iter())
            .any(|p| p.heading_level.is_some());
        if has_any_heading && !has_repeated_sparse_peer_heading_tier(all_pages) {
            promote_title_heading(all_pages);
        }

        let still_no_h1 = !all_pages
            .iter()
            .flat_map(|page| page.iter())
            .any(|p| p.heading_level == Some(1));
        if still_no_h1 && !all_pages.is_empty() && !all_pages[0].is_empty() {
            let total_paragraphs: usize = all_pages.iter().map(|page| page.len()).sum();
            let page0 = &all_pages[0];
            let max_font_on_page = page0.iter().map(|p| p.dominant_font_size).fold(0.0f32, f32::max);
            let first = &page0[0];
            let first_text = paragraph_plain_text(first);
            let first_wc = first_text.split_whitespace().count();
            let rest_font_size = other_paragraphs_font_size(all_pages, 0, 0);
            let clears_font_gate = rest_font_size.is_none_or(|body_font| {
                body_font <= 0.0
                    || (first.dominant_font_size >= body_font * MIN_HEADING_FONT_RATIO
                        && first.dominant_font_size >= body_font + MIN_HEADING_FONT_GAP)
            });
            if total_paragraphs >= MIN_BLOCKS_FOR_FONT_HEADING
                && clears_font_gate
                && first.dominant_font_size >= max_font_on_page
                && first_wc <= 10
                && first_wc > 0
                && !first.is_page_furniture
                && !looks_like_bare_url(&first_text)
                && !is_changelog_hierarchy_member(page0, 0)
            {
                all_pages[0][0].heading_level = Some(1);
            }
        }
    }

    let h1_count: usize = all_pages
        .iter()
        .flat_map(|page| page.iter())
        .filter(|p| p.heading_level == Some(1))
        .count();

    if h1_count <= 1 {
        return;
    }

    for page in all_pages.iter_mut() {
        merge_consecutive_h1s(page);
    }

    let h1_count: usize = all_pages
        .iter()
        .flat_map(|page| page.iter())
        .filter(|p| p.heading_level == Some(1))
        .count();

    if h1_count <= 1 {
        return;
    }

    let first_h1_is_title = all_pages
        .iter()
        .flat_map(|page| page.iter())
        .find(|p| p.heading_level == Some(1))
        .is_some_and(|p| !starts_with_section_number(&paragraph_plain_text(p)));

    if !first_h1_is_title {
        return;
    }

    let mut found_first = false;
    for page in all_pages.iter_mut() {
        for para in page.iter_mut() {
            if para.heading_level == Some(1) {
                if !found_first {
                    found_first = true;
                    continue;
                }
                if starts_with_section_number(&paragraph_plain_text(para)) {
                    para.heading_level = Some(2);
                }
            }
        }
    }
}

fn split_combined_changelog_version_headings(all_pages: &mut [Vec<PdfParagraph>]) {
    for page in all_pages {
        let mut index = 0;
        while index < page.len() {
            let Some(version) = combined_changelog_version(&page[index]) else {
                index += 1;
                continue;
            };
            if !page[index].is_bold
                || page[index].is_list_item
                || page[index].is_code_block
                || page[index].is_formula
                || page[index].is_page_furniture
            {
                index += 1;
                continue;
            }
            let Some((parent_bbox, version_bbox)) = combined_changelog_split_bboxes(&page[index]) else {
                index += 1;
                continue;
            };

            let mut version_paragraph = page[index].clone();
            page[index].text = "Recent Change Log".to_string();
            page[index].lines.clear();
            page[index].heading_level = Some(2);
            page[index].block_bbox = Some(parent_bbox);
            page[index].word_count = 3;

            version_paragraph.text = version;
            version_paragraph.lines.clear();
            version_paragraph.heading_level = Some(3);
            version_paragraph.is_list_item = false;
            version_paragraph.is_code_block = false;
            version_paragraph.is_formula = false;
            version_paragraph.is_page_furniture = false;
            version_paragraph.block_bbox = Some(version_bbox);
            version_paragraph.word_count = 1;
            page.insert(index + 1, version_paragraph);
            index += 2;
        }
    }
}

fn combined_changelog_version(paragraph: &PdfParagraph) -> Option<String> {
    let text = effective_text_cow(paragraph);
    let text = text.trim();
    let version = if let Some(version) = text.strip_prefix("Recent Change Log\n") {
        version
    } else {
        if !combined_changelog_has_multiline_geometry(paragraph) {
            return None;
        }
        text.strip_prefix("Recent Change Log ")?
    }
    .trim();
    (!version.contains(char::is_whitespace) && is_semantic_version(version)).then(|| version.to_string())
}

fn combined_changelog_has_multiline_geometry(paragraph: &PdfParagraph) -> bool {
    let baseline_gap = paragraph
        .lines
        .iter()
        .map(|line| line.baseline_or_zero())
        .fold(None, |bounds, baseline| match bounds {
            None => Some((baseline, baseline)),
            Some((minimum, maximum)) => Some((minimum.min(baseline), maximum.max(baseline))),
        })
        .is_some_and(|(minimum, maximum)| {
            maximum - minimum >= paragraph.dominant_font_size * CHANGELOG_COMBINED_MIN_BASELINE_GAP_RATIO
        });
    let tall_bbox = paragraph.block_bbox.is_some_and(|(_, bottom, _, top)| {
        top - bottom >= paragraph.dominant_font_size * CHANGELOG_COMBINED_MIN_HEIGHT_RATIO
    });

    baseline_gap || tall_bbox
}

fn combined_changelog_split_bboxes(paragraph: &PdfParagraph) -> Option<(ParagraphBbox, ParagraphBbox)> {
    let (left, bottom, right, top) = paragraph.block_bbox.or_else(|| {
        let mut segments = paragraph.lines.iter().flat_map(|line| line.segments.iter());
        let first = segments.next()?;
        Some(segments.fold(
            (first.x, first.y, first.x + first.width, first.y + first.height),
            |(left, bottom, right, top), segment| {
                (
                    left.min(segment.x),
                    bottom.min(segment.y),
                    right.max(segment.x + segment.width),
                    top.max(segment.y + segment.height),
                )
            },
        ))
    })?;
    let midpoint = bottom + (top - bottom) / 2.0;
    Some(((left, midpoint, right, top), (left, bottom, right, midpoint)))
}

fn promote_changelog_version_headings(all_pages: &mut [Vec<PdfParagraph>]) {
    for page in all_pages {
        for index in 0..page.len().saturating_sub(1) {
            let (before, after) = page.split_at_mut(index + 1);
            let parent = &mut before[index];
            let version = &mut after[0];

            if !is_changelog_version_pair(parent, version) {
                continue;
            }

            parent.heading_level = Some(2);
            version.heading_level = Some(3);
        }
    }
}

fn is_changelog_version_pair(parent: &PdfParagraph, version: &PdfParagraph) -> bool {
    parent.heading_level.is_some()
        && effective_text_cow(parent).trim() == "Recent Change Log"
        && version.is_bold
        && is_semantic_version(effective_text_cow(version).trim())
        && !version.is_list_item
        && !version.is_code_block
        && !version.is_formula
        && !version.is_page_furniture
        && changelog_version_is_near_and_aligned(parent, version)
}

fn is_semantic_version(text: &str) -> bool {
    let version = text.strip_prefix('v').unwrap_or(text);
    let mut parts = version.split('.');
    let first = parts.next();
    let second = parts.next();
    let third = parts.next();
    let has_extra = parts.next().is_some();

    !has_extra
        && first.is_some_and(is_ascii_digits)
        && second.is_some_and(is_ascii_digits)
        && third.is_none_or(is_ascii_digits)
}

fn is_ascii_digits(part: &str) -> bool {
    !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
}

fn changelog_version_is_near_and_aligned(parent: &PdfParagraph, version: &PdfParagraph) -> bool {
    let (Some((parent_left, parent_bottom, _, _)), Some((version_left, _, _, version_top))) =
        (parent.block_bbox, version.block_bbox)
    else {
        return false;
    };

    let reference_size = parent.dominant_font_size.max(version.dominant_font_size);
    let left_offset = (parent_left - version_left).abs();
    let vertical_gap = parent_bottom - version_top;

    left_offset <= reference_size * CHANGELOG_VERSION_MAX_LEFT_OFFSET_RATIO
        && vertical_gap >= -reference_size * CHANGELOG_VERSION_MAX_VERTICAL_OVERLAP_RATIO
        && vertical_gap <= reference_size * CHANGELOG_VERSION_MAX_VERTICAL_GAP_RATIO
}

/// Determine heading level for a bold/italic paragraph based on font-size ratio to body.
///
/// - Font size > 1.2× body → H2 (clearly larger sub-heading)
/// - Font size at body size but bold → H3 (same-size bold sub-heading)
/// - Section numbering overrides: uses dot count for depth (e.g., "3.2" → H3)
fn infer_bold_heading_level(font_size: f32, body_font_size: f32, text: &str) -> u8 {
    if starts_with_section_number(text) {
        return infer_section_level(text);
    }

    if body_font_size > 0.0 {
        let ratio = font_size / body_font_size;
        if ratio > 1.2 {
            return 2;
        }
        return 3;
    }

    2
}

/// Infer heading level from section numbering in text.
///
/// Determines depth from the numbering pattern:
/// - "1 Introduction" or "I. INTRO" or "A. Proofs" → H2 (top-level section)
/// - "1.1 Details" or "A.1 Sub" → H3 (sub-section)
/// - "1.1.1 Deep" → H4 (sub-sub-section)
pub(super) fn infer_section_level(text: &str) -> u8 {
    let trimmed = text.trim();

    let first_char = trimmed.chars().next().unwrap_or(' ');
    let is_alpha_prefix = first_char.is_ascii_alphabetic()
        && trimmed.len() >= 2
        && matches!(trimmed.as_bytes().get(1), Some(b'.' | b')' | b' '));

    let numbering_end = if is_alpha_prefix {
        let after_letter = &trimmed[1..];
        let rest_end = after_letter
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(0);
        1 + rest_end
    } else {
        let roman_chars: &[u8] = b"IVXLCDM";
        let bytes = trimmed.as_bytes();
        let roman_end = bytes.iter().position(|b| !roman_chars.contains(b)).unwrap_or(0);
        if roman_end > 0 && roman_end <= 5 && roman_end < bytes.len() {
            let next = bytes[roman_end];
            if (next == b'.' || next == b' ' || next == b')') && is_valid_roman(&trimmed[..roman_end]) {
                return 2;
            }
        }
        trimmed.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(0)
    };

    if numbering_end == 0 {
        return 2;
    }

    let numbering = &trimmed[..numbering_end];
    let dot_count = numbering.chars().filter(|&c| c == '.').count();
    let effective_dots = if numbering.ends_with('.') {
        dot_count.saturating_sub(1)
    } else {
        dot_count
    };

    match effective_dots {
        0 => 2,
        1 => 3,
        _ => 4,
    }
}

/// Check whether text ends with a genuine sentence-terminating period.
///
/// A trailing ellipsis (`...` or the `…` glyph) is a truncation marker — common
/// in headings and truncated titles ("Impaired Glucose Tolerance ...") — not a
/// sentence terminator, so it does not disqualify a line from being a heading.
/// Whether `text` reads as body content rather than a heading.
///
/// Two signals, both of which the heading gates previously lacked entirely.
///
/// A leading list bullet disqualifies outright: a heading is not a bullet. On the Intel SDM this
/// alone accounts for 1231 blocks that were emitted as `# ` headings -- every one of them a
/// sentence in a bulleted list, and 1199 of them ending in a full stop.
///
/// Beyond [`MAX_TITLE_WORD_COUNT`] words, a sentence shape disqualifies too: the block either closes
/// a sentence or runs on past an interior one. The word floor is what keeps a genuine title that
/// happens to end in a period ("TableFormer: Table Structure Understanding with Transformers.") --
/// titles are short, and the prose that was being promoted is not. An interior boundary counts only
/// when a capital follows it, so a decimal, an abbreviation or a numbered prefix does not trip it,
/// and [`is_section_pattern`] keeps "ARTICLE IV." and "3.2. Methods" exactly as it does for the bold
/// branch. GH#1599. ~keep
///
/// Past the same word floor, a run of bare numerals disqualifies as well: that is an OCR'd table
/// flattened onto one line, which no sentence-shape test objects to. See
/// [`reads_as_tabular_row`]. ~keep
pub(super) fn reads_as_body_content(text: &str, word_count: usize) -> bool {
    let trimmed = text.trim();
    if trimmed.starts_with(super::list_marker::BULLET_GLYPHS) {
        return true;
    }
    if is_section_pattern(trimmed) || word_count <= MAX_TITLE_WORD_COUNT {
        return false;
    }
    ends_with_sentence_period(trimmed) || crosses_interior_sentence_boundary(trimmed) || reads_as_tabular_row(trimmed)
}

/// Whether one sentence ends inside `text` and another begins after it.
///
/// The separator is any whitespace, not a literal space. `pipeline::paragraph_text` joins a
/// block's physical lines with `\n`, so on a scanned page the boundary that matters most -- a
/// sentence ending at the end of a line -- arrives here as `".\nAttempted"`. A scan for `". A"`
/// saw none of those, while the renderer went on to join the same lines with a space, so the
/// emitted heading displayed the very boundary the gate could not see. Measured on GH#1599's
/// reproducer: `"...county rd 12.\nAttempted alternate route via ridge trail - impassable"`, 18
/// words, promoted to `##`.
///
/// A trailing ellipsis does not open a new sentence, for the reason
/// [`ends_with_sentence_period`] documents at the end of a line -- it is a truncation marker, and
/// a truncated title followed by a capitalised word is still a title. ~keep
fn crosses_interior_sentence_boundary(text: &str) -> bool {
    let mut previous_token_ends_sentence = false;
    for token in text.split_whitespace() {
        if previous_token_ends_sentence && token.chars().next().is_some_and(char::is_uppercase) {
            return true;
        }
        previous_token_ends_sentence = ends_with_sentence_period(token);
    }
    false
}

/// Whether `text` reads as a table row flattened onto one line rather than a heading.
///
/// An OCR'd table reaches the heading gate as a single line of joined cells -- on GH#1599's
/// reproducer, `"Samples Status\no 6 Complete\n02 6 Complete\n03 4 Partial\no7 0 N/A - blocked"`,
/// promoted to `##`. Every sentence-shape signal is absent from it, because it is not a sentence;
/// what it has instead is bare numerals, which a heading does not. A heading names something, a
/// row carries counts.
///
/// Deliberately strict about what counts: every character of the token must be an ASCII digit, so
/// `3.2`, `92%`, `B-114` and `o7` are all prose here. Both the count and the share must clear
/// their thresholds, so a long title mentioning a couple of years stays a title. ~keep
fn reads_as_tabular_row(text: &str) -> bool {
    let mut token_count = 0usize;
    let mut numeric_token_count = 0usize;
    for token in text.split_whitespace() {
        token_count += 1;
        if !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_digit()) {
            numeric_token_count += 1;
        }
    }
    numeric_token_count >= MIN_TABULAR_NUMERIC_TOKENS
        && numeric_token_count * TABULAR_NUMERIC_TOKEN_DIVISOR >= token_count
}

pub(super) fn ends_with_sentence_period(text: &str) -> bool {
    let t = text.trim_end();
    t.ends_with('.') && !t.ends_with("..")
}

/// Check if text looks like a section/legal heading that legitimately ends with a period.
/// Uses language-agnostic structural signals only:
/// - Starts with § (universal section symbol)
/// - All-caps short text (e.g., "ARTICLE IV.", "CHAPITRE 3.")
/// - Starts with a section number (e.g., "3.2. Methods")
pub(super) fn is_section_pattern(text: &str) -> bool {
    let t = text.trim();
    if t.starts_with('§') {
        return true;
    }
    let words = t.split_whitespace().count();
    if words <= 6 && t.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_uppercase()) {
        return true;
    }
    starts_with_section_number(t)
}

/// Check if text starts like a numbered SECTION HEADING as opposed to a list item.
///
/// `is_section_pattern` treats ANY leading number as a section marker, which
/// makes numbered list items ("1. First point") unclassifiable as lists. This
/// tighter predicate only flags patterns that are reliably headings:
/// - multi-level numbering: "3.2 Methods", "3.2.1 Details"
/// - roman-numeral markers: "IV. Results", "II) Scope"
/// - single number with an ALL-CAPS remainder: "1. INTRODUCTION"
///
/// A single-level number followed by mixed-case text ("1. Énumération") is a
/// list item and returns `false`.
///
/// A heading may also put a keyword in front of its number -- "ARTIKEL 1.
/// TOEPASSELIJKHEID", "Appendix 1 Product list", "Exhibit A PRODUCT LIST". That
/// form is recognised by shape rather than by a keyword list; see
/// [`section_keyword_prefix`]. Behind a keyword the remainder need only be
/// capitalised, which is what keeps "Artikel 12 van de wet is van toepassing."
/// classified as the prose it is. See #1608.
pub(super) fn is_numbered_section_heading(text: &str) -> bool {
    let t = text.trim();
    if is_bare_numbered_section_heading(t) {
        return true;
    }
    section_keyword_prefix(t).is_some_and(is_keyword_numbered_section_heading)
}

/// A leading enumerator: a roman numeral or a (multi-level) number, and where it ends.
struct BareEnumerator {
    end: usize,
    roman: bool,
    levels: usize,
}

/// Scan the enumerator that opens `t`, if it has one.
fn scan_bare_enumerator(t: &str) -> Option<BareEnumerator> {
    let bytes = t.as_bytes();
    if bytes.is_empty() {
        return None;
    }

    let roman_chars: &[u8] = b"IVXLCDM";
    let roman_end = bytes.iter().position(|b| !roman_chars.contains(b)).unwrap_or(0);
    if roman_end > 0
        && roman_end < bytes.len()
        && matches!(bytes[roman_end], b'.' | b' ' | b')')
        && is_valid_roman(&t[..roman_end])
    {
        return Some(BareEnumerator {
            end: roman_end,
            roman: true,
            levels: 1,
        });
    }

    let mut levels = 0usize;
    let mut idx = 0usize;
    loop {
        let digit_len = bytes[idx..]
            .iter()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(bytes.len() - idx);
        if digit_len == 0 {
            break;
        }
        levels += 1;
        idx += digit_len;
        if bytes.get(idx) == Some(&b'.') && bytes.get(idx + 1).is_some_and(|b| b.is_ascii_digit()) {
            idx += 1;
        } else {
            break;
        }
    }
    (levels > 0).then_some(BareEnumerator {
        end: idx,
        roman: false,
        levels,
    })
}

/// The enumerator-first half of [`is_numbered_section_heading`]: the number,
/// or the roman numeral, is the line's own first token.
fn is_bare_numbered_section_heading(t: &str) -> bool {
    let Some(enumerator) = scan_bare_enumerator(t) else {
        return false;
    };
    if starts_with_math_operator(&t[enumerator.end..]) {
        return false;
    }
    if enumerator.roman || enumerator.levels >= 2 {
        return true;
    }

    let bytes = t.as_bytes();
    let mut idx = enumerator.end;
    if matches!(bytes.get(idx), Some(b'.') | Some(b')')) {
        idx += 1;
    }
    let remainder = t[idx..].trim_start();
    remainder.chars().any(|c| c.is_alphabetic())
        && remainder
            .chars()
            .filter(|c| c.is_alphabetic())
            .all(|c| c.is_uppercase())
}

/// Whether `text` opens with a formula: an enumerator or a capital letter, then a math operator
/// (`X = Y`, `Y = A B`, `Z + W`, `1.5 = x`). The enumerator lines are the ones the numbered-heading
/// rule rejects as formulas; a capital that is no roman numeral (`Y`, `A`, `Z`) is a variable.
pub(super) fn is_formula_line(text: &str) -> bool {
    let t = text.trim();
    let opening_end = scan_bare_enumerator(t).map(|enumerator| enumerator.end).or_else(|| {
        t.chars()
            .next()
            .filter(|first| first.is_uppercase())
            .map(char::len_utf8)
    });
    opening_end.is_some_and(|end| starts_with_math_operator(&t[end..]))
}

/// Whether `rest`, the text right after an enumerator, opens with a math
/// operator (`X = Y`, `V + W`, `I < N`, `1.5 = x`). An enumerator is followed by
/// a title, never by an operator, so such a line is a formula.
///
/// `/` and `*` also appear as ordinary punctuation after a numbered title
/// (`1/ INTRODUCTION`, `IV * Results`), so they count only when an operand follows
/// with no space, as in `12/1996`. A hyphen or en dash never counts: `IV - Results`
/// is a heading. See #2688.
fn starts_with_math_operator(rest: &str) -> bool {
    let after = rest.trim_start_matches(['.', ')']);
    let mut chars = after.chars();
    match chars.next() {
        Some('/' | '*') => chars.next().is_some_and(|c| !c.is_whitespace()),
        Some(c) => {
            let c = if c.is_whitespace() {
                after.trim_start().chars().next().unwrap_or(' ')
            } else {
                c
            };
            (is_math_character(c) && !is_greek_letter(c)) || matches!(c, '<' | '>' | '\u{2212}')
        }
        None => false,
    }
}

/// A leading section keyword is a word, not a preposition. Without a floor,
/// `Op 3 MAART` and `In 5 STAPPEN` read as section numbering, because an
/// all-caps remainder satisfies every other term. See #1608. ~keep
const MIN_SECTION_KEYWORD_CHARS: usize = 3;

/// Split a leading section keyword (`ARTIKEL`, `Appendix`, `Annex`, `Chapter`,
/// `Artículo`, ...) off `t` and return what follows it.
///
/// Deliberately NOT a keyword list: enumerating them is endless and
/// language-bound, and measured on GH#1608's reproducer a list would still have
/// missed two of the five shapes. What identifies the form is its shape -- one
/// capitalised alphabetic word standing in front of an enumerator -- while the
/// enumerator and the case of the remainder do the discriminating. See #1608. ~keep
fn section_keyword_prefix(t: &str) -> Option<&str> {
    if !t.chars().next()?.is_uppercase() {
        return None;
    }
    let word_end = t.find(char::is_whitespace)?;
    let word = &t[..word_end];
    if !word.chars().all(char::is_alphabetic) || word.chars().count() < MIN_SECTION_KEYWORD_CHARS {
        return None;
    }
    Some(t[word_end..].trim_start())
}

/// Whether `rest` -- a line with its leading section keyword removed -- reads as
/// a numbered section heading.
fn is_keyword_numbered_section_heading(rest: &str) -> bool {
    let Some(after_enumerator) = section_enumerator_end(rest) else {
        return false;
    };
    let remainder = rest[after_enumerator..].trim_start_matches(['.', ')']).trim_start();
    // `Artikel 12 van de wet is van toepassing.` is prose and must stay prose;
    // `Appendix 1 Product list` is a heading. Keyword and enumerator are the same
    // shape in both, so the case of the first letter after the enumerator is the
    // only thing separating them. A bare enumerator keeps the stricter all-caps
    // rule -- there the keyword is not there to vouch for it. See #1608. ~keep
    match remainder.chars().find(|c| c.is_alphabetic()) {
        None => true,
        Some(first) => first.is_uppercase(),
    }
}

/// Byte offset just past a leading enumerator in `rest`: arabic digits with
/// optional `.`-separated levels, a roman numeral, or a single uppercase letter.
///
/// The enumerator must be terminated by end of line, `.`, `)` or a space, so
/// `Article 7a` and `Annex IVX` do not read as enumerated. The single-letter arm
/// exists for `Exhibit A` / `Annex B`, and is reachable only behind a keyword --
/// a bare `A.` is far more often a list marker than a section number. ~keep
fn section_enumerator_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let terminated = |end: usize| matches!(bytes.get(end), None | Some(b'.' | b')' | b' '));

    let mut end = 0usize;
    loop {
        let digit_len = bytes[end..]
            .iter()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(bytes.len() - end);
        if digit_len == 0 {
            break;
        }
        end += digit_len;
        if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
            end += 1;
        } else {
            break;
        }
    }
    if end > 0 {
        return terminated(end).then_some(end);
    }

    let roman_chars: &[u8] = b"IVXLCDM";
    let roman_end = bytes
        .iter()
        .position(|b| !roman_chars.contains(b))
        .unwrap_or(bytes.len());
    if roman_end > 0 && terminated(roman_end) && is_valid_roman(&rest[..roman_end]) {
        return Some(roman_end);
    }

    (bytes[0].is_ascii_uppercase() && terminated(1)).then_some(1)
}

/// Check if text starts with a section number pattern (e.g., "1 ", "2.1 ", "A.", "III.").
pub(super) fn starts_with_section_number(text: &str) -> bool {
    let trimmed = text.trim();
    let bytes = trimmed.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let digit_end = bytes.iter().position(|&b| !b.is_ascii_digit()).unwrap_or(0);
    if digit_end > 0 && digit_end < bytes.len() {
        let next = bytes[digit_end];
        if next == b' ' || next == b'.' || next == b')' {
            return true;
        }
    }
    let roman_chars: &[u8] = b"IVXLCDM";
    let roman_end = bytes.iter().position(|b| !roman_chars.contains(b)).unwrap_or(0);
    if roman_end > 0 && roman_end <= 5 && roman_end < bytes.len() {
        let next = bytes[roman_end];
        if next == b'.' || next == b' ' || next == b')' {
            let prefix = &trimmed[..roman_end];
            if is_valid_roman(prefix) {
                return true;
            }
        }
    }
    false
}

/// Check if a string is a valid roman numeral (I-XX range, covers most section numbering).
pub(super) fn is_valid_roman(s: &str) -> bool {
    matches!(
        s,
        "I" | "II"
            | "III"
            | "IV"
            | "V"
            | "VI"
            | "VII"
            | "VIII"
            | "IX"
            | "X"
            | "XI"
            | "XII"
            | "XIII"
            | "XIV"
            | "XV"
            | "XVI"
            | "XVII"
            | "XVIII"
            | "XIX"
            | "XX"
    )
}

/// Demote unnumbered H2 headings to H3 when they appear between numbered H2 sections.
///
/// In documents with numbered sections (e.g., "1 INTRODUCTION", "5 EXPERIMENTS"),
/// unnumbered headings between consecutive numbered H2s are typically sub-sections.
/// For example, "Baselines for Object Detection" between "5 EXPERIMENTS" and
/// "6 CONCLUSION" should be H3, not H2.
///
/// Only applies when the document has at least 3 numbered H2 headings, indicating
/// a consistent numbering scheme.
pub(super) fn demote_unnumbered_subsections(all_pages: &mut [Vec<PdfParagraph>]) {
    let mut h2_info: Vec<(usize, usize, bool)> = Vec::new();
    for (page_idx, page) in all_pages.iter().enumerate() {
        for (para_idx, para) in page.iter().enumerate() {
            if para.heading_level == Some(2) {
                let text = paragraph_plain_text(para);
                h2_info.push((page_idx, para_idx, starts_with_section_number(&text)));
            }
        }
    }

    let numbered_count = h2_info.iter().filter(|(_, _, numbered)| *numbered).count();
    if numbered_count < 3 {
        return;
    }

    let numbered_positions: Vec<usize> = h2_info
        .iter()
        .enumerate()
        .filter(|(_, (_, _, numbered))| *numbered)
        .map(|(idx, _)| idx)
        .collect();

    for window in numbered_positions.windows(2) {
        let start = window[0];
        let end = window[1];
        for &(page_idx, para_idx, is_numbered) in &h2_info[start + 1..end] {
            if !is_numbered {
                let layout_confirmed = matches!(
                    all_pages[page_idx][para_idx].layout_class,
                    Some(super::types::LayoutHintClass::SectionHeader | super::types::LayoutHintClass::Title)
                );
                if !layout_confirmed {
                    all_pages[page_idx][para_idx].heading_level = Some(3);
                }
            }
        }
    }
}

/// A document numbers its sections when at least this many headings carry a
/// top-level section number (`1 Introduction`, `2 Data`, `3 Model`). ~keep
const MIN_TOP_LEVEL_NUMBERED_HEADINGS: usize = 3;

/// Level of a top-level numbered section: H1 is left to the document title. ~keep
const TOP_LEVEL_SECTION_HEADING_LEVEL: usize = 2;

/// A section-number component has at most three digits (`101. Definitions`, `229.2 Scope`),
/// so a leading year (`2026 Annual Report`) is not section numbering. Shared by every
/// section-number reader so they agree on what a number is. ~keep
pub(super) const MAX_SECTION_NUMBER_COMPONENT_DIGITS: usize = 3;

/// Depth of the section number opening a heading: `2 Data` is 1, `2.1 Data
/// description` is 2, `A.1 Proof of Theorem 2` is 2. The number must be followed by
/// whitespace and a word. A bare letter is no section number (`A quick example`).
fn section_number_depth(text: &str) -> Option<usize> {
    let text = text.trim();
    let bytes = text.as_bytes();
    let letter_led = bytes.first().is_some_and(u8::is_ascii_uppercase)
        && bytes.get(1) == Some(&b'.')
        && bytes.get(2).is_some_and(u8::is_ascii_digit);
    let (mut index, mut depth) = if letter_led { (1, 1) } else { (0, 0) };
    loop {
        if depth > 0 {
            if bytes.get(index) == Some(&b'.') && bytes.get(index + 1).is_some_and(u8::is_ascii_digit) {
                index += 1;
            } else {
                break;
            }
        }
        let digits = bytes[index..].iter().take_while(|byte| byte.is_ascii_digit()).count();
        if !(1..=MAX_SECTION_NUMBER_COMPONENT_DIGITS).contains(&digits) {
            return None;
        }
        index += digits;
        depth += 1;
    }
    let rest = &text[index..];
    let rest = rest.strip_prefix('.').unwrap_or(rest);
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    rest.trim_start()
        .chars()
        .next()
        .filter(|character| character.is_alphabetic())
        .map(|_| depth)
}

/// Set each numbered heading's level from the depth of its section number, when the
/// document numbers its sections.
///
/// Font tiers do not track numbering: 2310.02163 set `2.1` subsections in the same
/// tier as `2` sections (both H2), and 1710.02091 put its top-level sections at H1.
/// A numbered section's depth is its level below the title: depth 1 is H2, `x.y` H3,
/// `x.y.z` H4. Unnumbered back matter that shared the top-level sections' former
/// level (`Acknowledgements`, `References` at H1) moves with them. ~keep
pub(super) fn level_numbered_headings_by_depth(all_pages: &mut [Vec<PdfParagraph>]) {
    let headings: Vec<(usize, usize, u8, Option<usize>)> = all_pages
        .iter()
        .enumerate()
        .flat_map(|(page_index, page)| {
            page.iter().enumerate().filter_map(move |(index, paragraph)| {
                paragraph.heading_level.map(|level| {
                    (
                        page_index,
                        index,
                        level,
                        section_number_depth(&paragraph_plain_text(paragraph)),
                    )
                })
            })
        })
        .collect();

    let Some(first_top_level) = headings.iter().position(|&(_, _, _, depth)| depth == Some(1)) else {
        return;
    };
    let mut former_top_levels = [0usize; 7];
    for &(_, _, level, depth) in &headings {
        if depth == Some(1) {
            former_top_levels[usize::from(level).min(6)] += 1;
        }
    }
    if former_top_levels.iter().sum::<usize>() < MIN_TOP_LEVEL_NUMBERED_HEADINGS {
        return;
    }
    let former_top_level = (1..former_top_levels.len())
        .max_by_key(|&level| (former_top_levels[level], std::cmp::Reverse(level)))
        .unwrap_or(TOP_LEVEL_SECTION_HEADING_LEVEL);

    for (position, &(page_index, index, level, depth)) in headings.iter().enumerate() {
        let new_level = match depth {
            Some(depth) => (depth + 1).min(6),
            None if position > first_top_level
                && usize::from(level) == former_top_level
                && former_top_level != TOP_LEVEL_SECTION_HEADING_LEVEL =>
            {
                TOP_LEVEL_SECTION_HEADING_LEVEL
            }
            None => continue,
        };
        all_pages[page_index][index].heading_level = u8::try_from(new_level).ok();
    }
}

/// A roman numeral opening an outline heading has at most this many letters (`XVIII.`,
/// the longest [`is_valid_roman`] reads); a longer capitalised run is a word. ~keep
const MAX_OUTLINE_MARKER_CHARS: usize = 5;

/// An emphasized outline heading wraps onto at most this many lines: the Federal
/// Register's three-column pages set `B. Summary of Changes to Budgets and the EPA's
/// Analysis of the State's Submittal` on three. ~keep
const MAX_OUTLINE_HEADING_LINES: usize = 3;

/// Deepest markdown heading level. ~keep
const MAX_OUTLINE_HEADING_LEVEL: u8 = 6;

/// Points below the body size within which an outline heading is still set at body size. ~keep
const OUTLINE_HEADING_FONT_TOLERANCE: f32 = 0.5;

/// The enumerator of a government or legal outline: roman sections (`IV. Results`) with
/// lettered subsections (`B. Scope`) beneath them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OutlineEnumerator {
    Roman,
    Letter,
}

/// The outline enumerator opening `text`: an upper-case roman numeral or a single capital,
/// closed by `.` or `)` and followed by whitespace and a capitalised word.
///
/// A lone `I`, `V` or `X` reads as roman; any other lone capital, `C.` and `D.` included,
/// as a letter, since a lettered run reaches C long before a roman one reaches 100. ~keep
pub(super) fn outline_enumerator(text: &str) -> Option<OutlineEnumerator> {
    let text = text.trim_start();
    let marker_end = text.find(|character: char| !character.is_ascii_uppercase())?;
    if marker_end == 0 || marker_end > MAX_OUTLINE_MARKER_CHARS {
        return None;
    }
    let rest = text[marker_end..].strip_prefix(['.', ')'])?;
    if !rest.starts_with(char::is_whitespace) || !rest.trim_start().starts_with(char::is_uppercase) {
        return None;
    }
    let marker = &text[..marker_end];
    if marker_end == 1 && !matches!(marker, "I" | "V" | "X") {
        return Some(OutlineEnumerator::Letter);
    }
    is_valid_roman(marker).then_some(OutlineEnumerator::Roman)
}

/// Whether `text` is nothing but an outline marker (`A.`, `IV)`), which a producer may
/// set apart from, and in another style than, the title it opens.
fn is_outline_marker_only(text: &str) -> bool {
    let text = text.trim();
    let Some(marker) = text.strip_suffix(['.', ')']) else {
        return false;
    };
    (marker.len() == 1 && marker.bytes().all(|byte| byte.is_ascii_uppercase())) || is_valid_roman(marker)
}

/// Whether every segment carrying text, leaving out a bare outline marker, satisfies
/// `is_emphasized`, and at least one does.
pub(super) fn segments_all_emphasized<'a>(
    segments: impl IntoIterator<Item = &'a SegmentData>,
    is_emphasized: impl Fn(&SegmentData) -> bool,
) -> bool {
    let mut any = false;
    for segment in segments {
        let text = segment.text.trim();
        if text.is_empty() || is_outline_marker_only(text) {
            continue;
        }
        if !is_emphasized(segment) {
            return false;
        }
        any = true;
    }
    any
}

/// Whether a list item is an outline heading set entirely in italic or in bold: a short,
/// unterminated title of at most three lines, at body size or larger, opened by an
/// outline enumerator.
fn reads_as_emphasized_outline_heading(para: &PdfParagraph, body_font_size: Option<f32>) -> bool {
    if !para.is_list_item
        || para.heading_level.is_some()
        || para.is_page_furniture
        || para.is_code_block
        || para.is_formula
        || para.lines.len() > MAX_OUTLINE_HEADING_LINES
        || para.word_count > MAX_HEADING_WORD_COUNT
        || body_font_size.is_some_and(|body| para.dominant_font_size < body - OUTLINE_HEADING_FONT_TOLERANCE)
    {
        return false;
    }
    let segments = || para.lines.iter().flat_map(|line| line.segments.iter());
    if !segments_all_emphasized(segments(), |segment| segment.is_italic)
        && !segments_all_emphasized(segments(), |segment| segment.is_bold)
    {
        return false;
    }
    let text = paragraph_plain_text(para);
    let trimmed = text.trim();
    outline_enumerator(trimmed).is_some() && !ends_with_sentence_period(trimmed) && !trimmed.ends_with(':')
}

/// Level a document's roman and lettered outline headings, and promote the emphasized
/// outline list items among them to headings.
///
/// Government and legal documents number sections `I.`, `II.` and subsections `A.`, `B.`
/// at body size: 2026-13845 sets its roman sections in bold and its lettered subsections
/// in italic. The list grouper took `A. Standard and Geographic Area Applicable to This
/// Action` for a list item and the body-size bold pass put every section at H3. A roman
/// section is a top-level section like `2 Data`, and a lettered heading sits one level
/// under the numbered section it follows; after an unnumbered top-level heading
/// (`References`) a lettered heading is an appendix at the top level.
///
/// Only a document whose headings number at least three top-level sections, roman or
/// arabic, has such an outline. ~keep
pub(super) fn level_outline_enumerated_headings(all_pages: &mut [Vec<PdfParagraph>], body_font_size: Option<f32>) {
    let top_level = TOP_LEVEL_SECTION_HEADING_LEVEL as u8;
    let (mut roman_sections, mut numbered_sections) = (0usize, 0usize);
    for paragraph in all_pages
        .iter()
        .flatten()
        .filter(|paragraph| paragraph.heading_level.is_some() && !paragraph.is_page_furniture)
    {
        let text = paragraph_plain_text(paragraph);
        if outline_enumerator(&text) == Some(OutlineEnumerator::Roman) {
            roman_sections += 1;
        } else if section_number_depth(&text) == Some(1) {
            numbered_sections += 1;
        }
    }
    let roman_outline =
        roman_sections >= MIN_TOP_LEVEL_NUMBERED_HEADINGS && numbered_sections < MIN_TOP_LEVEL_NUMBERED_HEADINGS;
    if !roman_outline && numbered_sections < MIN_TOP_LEVEL_NUMBERED_HEADINGS {
        return;
    }

    let mut section_level: Option<u8> = None;
    for paragraph in all_pages.iter_mut().flatten() {
        if paragraph.is_page_furniture {
            continue;
        }
        let text = paragraph_plain_text(paragraph).into_owned();
        let enumerator = outline_enumerator(&text);
        let promotable = match enumerator {
            Some(OutlineEnumerator::Letter) => true,
            Some(OutlineEnumerator::Roman) => roman_outline,
            None => false,
        };
        if promotable && reads_as_emphasized_outline_heading(paragraph, body_font_size) {
            paragraph.is_list_item = false;
            paragraph.heading_level = Some(top_level);
        }
        let Some(level) = paragraph.heading_level else {
            continue;
        };
        match enumerator {
            Some(OutlineEnumerator::Roman) if roman_outline => {
                paragraph.heading_level = Some(top_level);
                section_level = Some(top_level);
            }
            Some(OutlineEnumerator::Letter) if level >= top_level => {
                paragraph.heading_level =
                    Some(section_level.map_or(top_level, |section| (section + 1).min(MAX_OUTLINE_HEADING_LEVEL)));
            }
            _ if section_number_depth(&text).is_some() => section_level = Some(level),
            _ if level <= top_level => section_level = None,
            _ => {}
        }
    }
}

/// Paragraphs of running text that show a font size is a text size on its page. ~keep
const MIN_RUNNING_PARAGRAPHS_AT_SIZE: usize = 3;

/// Words that make a paragraph running text rather than a label or a symbol. ~keep
const MIN_RUNNING_PARAGRAPH_WORDS: usize = 5;

/// Points within which two paragraphs are set at one size. ~keep
const RUNNING_TEXT_SIZE_TOLERANCE_PT: f32 = 0.5;

/// Whether `para` is body text that goes on in lowercase, as a definition or the second line of an entry does.
fn reads_as_running_text(para: &PdfParagraph) -> bool {
    para.heading_level.is_none()
        && !para.is_list_item
        && !para.is_code_block
        && !para.is_formula
        && !para.is_page_furniture
        && para.word_count >= MIN_RUNNING_PARAGRAPH_WORDS
        && paragraph_plain_text(para)
            .chars()
            .find(|character| character.is_alphabetic())
            .is_some_and(char::is_lowercase)
}

/// Clear the heading level of lines larger than the body size whose size also sets running text on their page.
///
/// Heading tiers come from font sizes above the body size, and the body size is the one with the most
/// characters. On a page that is mostly a table in small type (NACA report 1135 page 40) the running text of
/// the notation list is then "larger than body", and each of its lines that opens with a capital became a
/// heading. A heading that is bold throughout, all capitals, numbered with digits or an outline marker, or
/// confirmed by the layout model keeps its level. So does a line at the body size: such a heading did not get
/// its level from its size. ~keep
pub(super) fn demote_running_text_size_headings(all_pages: &mut [Vec<PdfParagraph>], body_font_size: Option<f32>) {
    let Some(body_font_size) = body_font_size else {
        return;
    };
    let above_body = |para: &PdfParagraph| para.dominant_font_size > body_font_size + RUNNING_TEXT_SIZE_TOLERANCE_PT;
    for page in all_pages {
        let running_sizes: Vec<f32> = page
            .iter()
            .filter(|para| reads_as_running_text(para))
            .map(|para| para.dominant_font_size)
            .collect();
        if running_sizes.len() < MIN_RUNNING_PARAGRAPHS_AT_SIZE {
            continue;
        }
        for para in page
            .iter_mut()
            .filter(|para| para.heading_level.is_some() && above_body(para))
        {
            let at_size = running_sizes
                .iter()
                .filter(|size| (**size - para.dominant_font_size).abs() <= RUNNING_TEXT_SIZE_TOLERANCE_PT)
                .count();
            let layout_confirmed = matches!(
                para.layout_class,
                Some(super::types::LayoutHintClass::SectionHeader | super::types::LayoutHintClass::Title)
            );
            let all_bold = segments_all_emphasized(para.lines.iter().flat_map(|line| &line.segments), |segment| {
                segment.is_bold
            });
            let set_apart_by_text = {
                let text = paragraph_plain_text(para);
                is_all_caps_text(&text) || section_number_depth(&text).is_some() || outline_enumerator(&text).is_some()
            };
            if at_size >= MIN_RUNNING_PARAGRAPHS_AT_SIZE && !layout_confirmed && !all_bold && !set_apart_by_text {
                para.heading_level = None;
            }
        }
    }
}

/// Demote long runs of consecutive same-level headings to body text.
///
/// When the layout model (or font-size classification) produces 4+ consecutive
/// headings at the same level with no intervening body text, they're likely
/// misclassified (e.g., song lyrics, list items, short centered paragraphs).
/// Real documents rarely have more than 3 consecutive headings.
pub(super) fn demote_heading_runs(all_pages: &mut [Vec<PdfParagraph>]) {
    const MAX_CONSECUTIVE: usize = 3;

    for page in all_pages.iter_mut() {
        let mut run_start = 0;
        while run_start < page.len() {
            let Some(level) = page[run_start].heading_level else {
                run_start += 1;
                continue;
            };

            let mut run_end = run_start + 1;
            while run_end < page.len()
                && page[run_end].heading_level == Some(level)
                && page[run_end].layout_region_path == page[run_start].layout_region_path
            {
                run_end += 1;
            }

            let run_len = run_end - run_start;
            if run_len > MAX_CONSECUTIVE {
                for para in &mut page[run_start + 1..run_end] {
                    let layout_confirmed = matches!(
                        para.layout_class,
                        Some(super::types::LayoutHintClass::SectionHeader | super::types::LayoutHintClass::Title)
                    );
                    if !layout_confirmed {
                        para.heading_level = None;
                    }
                }
            }

            run_start = run_end;
        }
    }
}

/// Char-weighted dominant font size of every paragraph in the document except
/// the one at `(exclude_page, exclude_index)`.
///
/// Used to gate the "no heading anywhere" title-promotion fallback: the
/// excluded paragraph is the force-promotion candidate, so this answers "how
/// much larger is the candidate than the rest of the document's text", the
/// same ratio/gap test `assign_heading_levels_smart` applies to font-size
/// clusters. Returns `None` when there is no other text to compare against.
fn other_paragraphs_font_size(
    all_pages: &[Vec<PdfParagraph>],
    exclude_page: usize,
    exclude_index: usize,
) -> Option<f32> {
    let mut weighted_sum = 0.0f64;
    let mut total_chars = 0usize;
    for (page_idx, page) in all_pages.iter().enumerate() {
        for (para_idx, para) in page.iter().enumerate() {
            if page_idx == exclude_page && para_idx == exclude_index {
                continue;
            }
            let char_count = paragraph_plain_text(para).chars().count();
            if char_count == 0 {
                continue;
            }
            weighted_sum += f64::from(para.dominant_font_size) * char_count as f64;
            total_chars += char_count;
        }
    }
    if total_chars == 0 {
        None
    } else {
        Some((weighted_sum / total_chars as f64) as f32)
    }
}

/// A paragraph's segments joined by single spaces, ignoring any recorded `text`.
///
/// Borrows when the paragraph holds at most one segment, the common case.
pub(super) fn paragraph_plain_text(para: &PdfParagraph) -> std::borrow::Cow<'_, str> {
    let mut segments = para.lines.iter().flat_map(|l| l.segments.iter());
    let Some(first) = segments.next() else {
        return std::borrow::Cow::Borrowed("");
    };
    let Some(second) = segments.next() else {
        return std::borrow::Cow::Borrowed(first.text.as_str());
    };
    let mut text = String::with_capacity(first.text.len() + second.text.len() + 1);
    text.push_str(&first.text);
    for segment in std::iter::once(second).chain(segments) {
        text.push(' ');
        text.push_str(&segment.text);
    }
    std::borrow::Cow::Owned(text)
}

/// A body-size bold title wraps in a narrow column: the Federal Register's three-column
/// pages set `Summary of Major Provisions Within` / `the Rule` and four more titles of
/// 2026-14578 on two lines, and 2026-13845's `III. Revised Motor Vehicle Emissions` /
/// `Budgets for the 2008 8-Hour Ozone` / `Standard` on three, which a one-line test never
/// admitted. [`reads_as_one_title_block`] keeps a multi-line candidate to one column. ~keep
const MAX_BODY_SIZE_BOLD_HEADING_LINES: usize = 4;

/// Left-edge drift, in multiples of the body font size, within which a second line is the
/// wrap of the first rather than a label from another column.
const WRAPPED_TITLE_LEFT_EDGE_EM: f32 = 1.0;

/// Whether a multi-line bold paragraph is one title wrapped in its column: every line
/// starts under the first and no line has a gutter-wide gap. pdfa_001's form joins bold
/// column labels from two rows (`Pediatric  intensive Care Newborn  Intermediate Card` /
/// `Nursery`, and `McAuley Wing` above `Type of Service Provided`), and they were promoted
/// as headings once two lines were admitted. A single line is unaffected. ~keep
pub(super) fn reads_as_one_title_block(para: &PdfParagraph, body_font_size: f32) -> bool {
    let Some(first) = para.lines.first() else {
        return false;
    };
    let left_edge = |line: &super::types::PdfLine| {
        line.segments
            .iter()
            .map(|segment| segment.x)
            .fold(f32::INFINITY, f32::min)
    };
    let has_gutter_gap = para.lines.iter().any(|line| {
        line.segments
            .windows(2)
            .any(|pair| pair[1].x - (pair[0].x + pair[0].width) > body_font_size * SHORT_TITLE_MAX_SEGMENT_GAP_EM)
    });
    let first_left = left_edge(first);
    !has_gutter_gap
        && para.lines[1..]
            .iter()
            .all(|line| (left_edge(line) - first_left).abs() <= body_font_size * WRAPPED_TITLE_LEFT_EDGE_EM)
}

/// Word cap for a body-size bold title: a wrapped title may run to a heading's length,
/// a single bold line stays below it, where it is more often a run-in lead.
/// 2026-13845's `II. Clean Air Act Procedural and Administrative Requirements for SIP
/// Submittals and Criteria for Approval of Revised Budgets` is sixteen words on four lines.
fn body_size_bold_title_word_cap(para: &PdfParagraph) -> usize {
    if para.lines.len() > 1 {
        MAX_HEADING_WORD_COUNT
    } else {
        MAX_BOLD_HEADING_WORD_COUNT
    }
}

/// Size drop below the body, as a fraction of the body size, within which a bold line opening
/// with `§` still titles a section. Regulatory text sets its section headings a point under
/// the body (2026-14578's `§ 217.91 Effective dates.` is 8pt bold over a 9pt body); `§`
/// itself is the evidence a smaller bold line needs. ~keep
const SECTION_SYMBOL_TITLE_SIZE_DROP: f32 = 0.15;

fn is_set_in_body_title_type(para: &PdfParagraph, body_font_size: f32) -> bool {
    let drop = body_font_size - para.dominant_font_size;
    drop.abs() <= 0.5
        || (drop > 0.0
            && drop <= SECTION_SYMBOL_TITLE_SIZE_DROP * body_font_size
            && paragraph_plain_text(para).trim_start().starts_with('§'))
}

pub(super) fn is_body_size_bold_signal(para: &PdfParagraph, body_font_size: f32) -> bool {
    body_size_bold_signal_text(para, body_font_size).is_some()
}

/// The plain text of a body-size bold signal paragraph (see [`is_body_size_bold_signal`]),
/// or `None` when the paragraph is not one, so callers judging the text further join it once.
pub(super) fn body_size_bold_signal_text(para: &PdfParagraph, body_font_size: f32) -> Option<String> {
    if para.heading_level.is_some()
        || !para.is_bold
        || para.is_list_item
        || para.is_code_block
        || para.is_formula
        || para.is_page_furniture
        || !(1..=MAX_BODY_SIZE_BOLD_HEADING_LINES).contains(&para.lines.len())
        || !body_font_size.is_finite()
        || body_font_size <= 0.0
        || !is_set_in_body_title_type(para, body_font_size)
        || para.word_count > body_size_bold_title_word_cap(para)
        || !reads_as_one_title_block(para, body_font_size)
    {
        return None;
    }

    let text = paragraph_plain_text(para);
    let trimmed = text.trim();
    let is_signal = !trimmed.is_empty()
        && (!ends_with_sentence_period(trimmed) || is_section_pattern(trimmed))
        && (!trimmed.ends_with(':') || is_all_caps_text(trimmed))
        && !looks_like_figure_label(trimmed)
        && !looks_like_bare_url(trimmed)
        && !super::layout_classify::is_separator_text(trimmed);
    is_signal.then(|| text.into_owned())
}

/// On typography alone a bold body-size line needs at least this many words to read
/// as a heading -- shorter bold fragments are far more often emphasis, a label, or a
/// run-in lead. See [`is_body_size_bold_heading_candidate`] for the exemption. ~keep
const MIN_BOLD_HEADING_WORD_COUNT: usize = 3;

#[cfg(test)]
pub(super) fn is_body_size_bold_heading_candidate(para: &PdfParagraph, body_font_size: f32) -> bool {
    body_size_bold_signal_text(para, body_font_size)
        .is_some_and(|text| reads_as_body_size_bold_heading(para, text.trim()))
}

/// Whether a body-size bold signal paragraph with plain text `trimmed` is a heading candidate.
pub(super) fn reads_as_body_size_bold_heading(para: &PdfParagraph, trimmed: &str) -> bool {
    // A numbered section heading carries its own evidence and does not need to clear
    // the word-count floor. Requiring three words silently excluded every two-word
    // numbered title -- `3. PRIJZEN`, `1. INTRODUCTION` -- from heading promotion, so
    // it stayed a plain bold paragraph and a RUN of them coalesced into a single bold
    // line in the rendered output while the element stream still showed them apart.
    // Measured on GH#1611: `ARTIKEL 1. TOEPASSELIJKHEID` (3 words) was promoted and
    // `1. TOEPASSELIJKHEID` (2 words) was not, at identical font, weight and body
    // size -- the keyword contributed nothing but the third word. See #1611. ~keep
    !is_matrix_fragment(trimmed)
        && (para.word_count >= MIN_BOLD_HEADING_WORD_COUNT || is_numbered_section_heading(trimmed))
}

/// A one- or two-word section title must carry a word of at least this many letters:
/// figure-panel labels (`C)`, `E)`) and initials are bold, body-size lines too. ~keep
const MIN_SHORT_TITLE_WORD_LETTERS: usize = 3;

/// Bold body-size gap between two segments of one line that reads as a column gutter,
/// in multiples of the body font size: a bold table header row (`Name    Value`) is
/// two short words on one line as well. ~keep
pub(super) const SHORT_TITLE_MAX_SEGMENT_GAP_EM: f32 = 2.0;

/// Whether a one- or two-word body-size bold signal paragraph, with plain text `trimmed`,
/// reads as a section title (`Introduction`, `Background`, `Small Numbers`) rather than a
/// label.
///
/// Below [`MIN_BOLD_HEADING_WORD_COUNT`] typography alone cannot tell a title from
/// emphasis, so callers admit these only where bold body-size lines are the
/// document's sole heading convention. The text guards reject the label shapes that
/// convention still contains: `Note:` and `Total: 5` (a colon), `C)` (a panel
/// label) and `Rauch III,` (a signature); a bold table header row (a gutter-wide gap
/// between its segments) is no signal at all (see [`reads_as_one_title_block`]).
pub(super) fn reads_as_short_section_title(para: &PdfParagraph, trimmed: &str) -> bool {
    (1..MIN_BOLD_HEADING_WORD_COUNT).contains(&para.word_count)
        && trimmed.chars().next().is_some_and(char::is_uppercase)
        && !is_matrix_fragment(trimmed)
        && !trimmed.contains(':')
        && !trimmed.ends_with([')', ',', ';', '.'])
        && trimmed
            .split_whitespace()
            .any(|word| word.chars().filter(|c| c.is_alphabetic()).count() >= MIN_SHORT_TITLE_WORD_LETTERS)
}

/// Preserve peer H2 sections when a sparse document repeats their font tier at
/// the start of multiple pages. This prevents generic title inference from
/// arbitrarily promoting only the first peer section. ~keep
fn has_repeated_sparse_peer_heading_tier(all_pages: &[Vec<PdfParagraph>]) -> bool {
    let paragraph_count: usize = all_pages.iter().map(Vec::len).sum();
    if paragraph_count >= MIN_BLOCKS_FOR_FONT_HEADING {
        return false;
    }

    let has_explicit_title = all_pages
        .iter()
        .flat_map(|page| page.iter())
        .any(|paragraph| paragraph.heading_level.is_some() && paragraph.layout_class == Some(LayoutHintClass::Title));
    if has_explicit_title {
        return false;
    }

    let leading_h2_fonts: Vec<f32> = all_pages
        .iter()
        .filter_map(|page| {
            page.iter()
                .find(|paragraph| !paragraph.is_page_furniture && !paragraph_plain_text(paragraph).trim().is_empty())
                .filter(|paragraph| paragraph.heading_level == Some(2) && paragraph.dominant_font_size.is_finite())
                .map(|paragraph| paragraph.dominant_font_size)
        })
        .collect();

    leading_h2_fonts.iter().any(|candidate| {
        leading_h2_fonts
            .iter()
            .filter(|font_size| (**font_size - *candidate).abs() <= SPARSE_PEER_HEADING_FONT_TOLERANCE)
            .count()
            >= SPARSE_PEER_HEADING_MIN_PAGES
    })
}

/// Promote the most likely title heading to H1 when no H1 exists.
///
/// Strategy:
/// 1. If any heading has layout_class == Title, promote it to H1.
/// 2. Otherwise, on the first page only, promote the heading with the largest
///    font size IF it's clearly larger than other headings (at least 1.5pt gap).
fn promote_title_heading(all_pages: &mut [Vec<PdfParagraph>]) {
    for page in all_pages.iter_mut() {
        for index in 0..page.len() {
            if is_changelog_hierarchy_member(page, index) {
                continue;
            }
            let para = &mut page[index];
            if para.heading_level.is_some() && para.layout_class == Some(super::types::LayoutHintClass::Title) {
                para.heading_level = Some(1);
                return;
            }
        }
    }

    if all_pages.is_empty() {
        return;
    }
    let page = &all_pages[0];
    let headings: Vec<(usize, f32)> = page
        .iter()
        .enumerate()
        .filter(|(index, p)| p.heading_level.is_some() && !is_changelog_hierarchy_member(page, *index))
        .map(|(i, p)| (i, p.dominant_font_size))
        .collect();

    if headings.is_empty() {
        return;
    }

    if headings.len() == 1 {
        all_pages[0][headings[0].0].heading_level = Some(1);
        return;
    }

    let max_size = headings.iter().map(|(_, s)| *s).fold(0.0f32, f32::max);
    let second_max = headings
        .iter()
        .map(|(_, s)| *s)
        .filter(|s| *s < max_size)
        .fold(0.0f32, f32::max);

    if max_size - second_max >= 1.5
        && let Some(&(idx, _)) = headings.iter().find(|(_, s)| *s == max_size)
    {
        all_pages[0][idx].heading_level = Some(1);
    }
}

fn is_changelog_hierarchy_member(page: &[PdfParagraph], index: usize) -> bool {
    (index + 1 < page.len() && is_changelog_version_pair(&page[index], &page[index + 1]))
        || (index > 0 && is_changelog_version_pair(&page[index - 1], &page[index]))
}

/// Merge consecutive H1 paragraphs at the same font size into a single heading.
///
/// Split titles (e.g., "KAISUN HOLDINGS" on one line, "LIMITED" on the next)
/// often produce separate H1 paragraphs. When they share the same font size
/// and look like grammatical continuations they should be a single heading.
///
/// Product model codes ("HR 22", "HR 28") at the same font size are NOT merged —
/// each is a distinct item, not a split title.
fn merge_consecutive_h1s(page: &mut Vec<PdfParagraph>) {
    let mut i = 0;
    while i < page.len() {
        if page[i].heading_level != Some(1) {
            i += 1;
            continue;
        }
        let base_fs = page[i].dominant_font_size;
        let mut run_end = i + 1;
        while run_end < page.len()
            && page[run_end].heading_level == Some(1)
            && page[run_end].layout_region_path == page[i].layout_region_path
            && (page[run_end].dominant_font_size - base_fs).abs() < 0.5
            && looks_like_title_continuation(&page[run_end - 1], &page[run_end])
        {
            run_end += 1;
        }
        if run_end - i > 1 {
            let mut merged_lines = std::mem::take(&mut page[i].lines);
            let mut merged_text_parts: Vec<String> = if page[i].text.is_empty() {
                Vec::new()
            } else {
                vec![std::mem::take(&mut page[i].text)]
            };
            for para in &page[i + 1..run_end] {
                merged_lines.extend(para.lines.clone());
                if !para.text.is_empty() {
                    merged_text_parts.push(para.text.clone());
                }
            }
            page[i].lines = merged_lines;
            if !merged_text_parts.is_empty() {
                page[i].text = merged_text_parts.join(" ");
            }
            page.drain(i + 1..run_end);
        }
        i += 1;
    }
}

/// True when `next` looks like a grammatical continuation of `prev` (split title).
///
/// Returns false for product-code-style lines ("HR 22", "HR 28/24") and numbered
/// items — those are standalone headings, not continuations of the previous line.
///
/// The 4-word limit is conservative by design: real split titles ("KAISUN HOLDINGS" /
/// "LIMITED", "BANCO CENTRAL" / "DO BRASIL") are invariably short. Longer first lines
/// are more likely lists or section labels than wrapped titles. Trades occasional
/// under-merging of unusually long company names for zero false merges on cover-page
/// model-code lists — the class of bug this function was introduced to fix.
fn looks_like_title_continuation(prev: &PdfParagraph, next: &PdfParagraph) -> bool {
    let next_text = effective_text_cow(next);
    if looks_like_standalone_heading_text(&next_text) {
        return false;
    }
    let prev_text = effective_text_cow(prev);
    if prev_text.trim_end().ends_with(['.', '!', '?', ':']) {
        return false;
    }
    let prev_wc = prev_text.split_whitespace().count();
    let next_wc = next_text.split_whitespace().count();
    (prev_wc <= 4 && next_wc <= 4) || wraps_onto_next_line(prev, next, prev_wc + next_wc)
}

/// Baseline pitch, in multiples of the font size, up to which two stacked title-size
/// lines are one wrapped title. Display titles are set with loose leading: 1602.03238
/// wraps its 17pt title at a 1.66 pitch, and its two halves were emitted as two H1s. ~keep
const WRAPPED_TITLE_MAX_PITCH_EM: f32 = 2.0;

/// Whether `next` is the following physical line of a title that ran out of room:
/// it sits directly below `prev`, within a line pitch, and the two together stay
/// heading-sized. Longer first lines are only admitted on this geometric evidence;
/// lines sharing a baseline or set far apart keep the four-word rule.
fn wraps_onto_next_line(prev: &PdfParagraph, next: &PdfParagraph, word_count: usize) -> bool {
    let (Some(prev_baseline), Some(next_baseline)) = (
        prev.lines.last().and_then(|line| line.baseline_y),
        next.lines.first().and_then(|line| line.baseline_y),
    ) else {
        return false;
    };
    let pitch = prev_baseline - next_baseline;
    word_count <= MAX_HEADING_WORD_COUNT
        && pitch > 0.0
        && pitch <= prev.dominant_font_size.max(1.0) * WRAPPED_TITLE_MAX_PITCH_EM
}

/// Return the effective plain text for a paragraph, preferring `para.text` (the
/// full-text heuristic path) over segment-joined `para.lines` (structure-tree path).
///
/// Mirrors the `get_text` closure in `assembly::push_paragraph_element` so that
/// classification helpers and rendering always agree on what a paragraph says.
pub(super) fn effective_text(para: &PdfParagraph) -> String {
    effective_text_cow(para).into_owned()
}

/// [`effective_text`] borrowing `para.text` when it is populated.
fn effective_text_cow(para: &PdfParagraph) -> std::borrow::Cow<'_, str> {
    if !para.text.is_empty() {
        std::borrow::Cow::Borrowed(para.text.as_str())
    } else {
        paragraph_plain_text(para)
    }
}

/// True when text looks like a standalone heading rather than a title continuation.
///
/// Matches product model codes ("HR 22", "HR 28/24"), mixed alphanumeric tokens
/// ("A4", "HR28"), and lines that start with a digit. A bare number followed by a
/// lowercase word is mid-phrase rather than an enumerator: medium.pdf wraps its title
/// as `... hepatitis C virus genotype` / `1 infection`.
fn looks_like_standalone_heading_text(text: &str) -> bool {
    let trimmed = text.trim();
    let mut words = trimmed.splitn(3, ' ');
    let first = words.next().unwrap_or("");
    let second = words.next().unwrap_or("");

    if first.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        let number_before_lowercase_word =
            first.chars().all(|c| c.is_ascii_digit()) && second.chars().next().is_some_and(char::is_lowercase);
        return !number_before_lowercase_word;
    }
    let first_has_alpha = first.chars().any(|c| c.is_ascii_alphabetic());
    let first_has_digit = first.chars().any(|c| c.is_ascii_digit());
    if first_has_alpha && first_has_digit {
        return true;
    }
    if !second.is_empty()
        && first.chars().all(|c| c.is_ascii_alphabetic())
        && second.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return true;
    }
    false
}

/// Keys that identify one piece of margin text across pages.
///
/// The first key ignores spacing and punctuation, so "All rights reserved" and
/// "Allrightsreserved" match. The second key is the sorted list of words, so the same words
/// joined in a different order match: a stamp whose values join as "A B" on some pages and "B A"
/// on others is one repeated line, not two lines that each fall under the page threshold.
/// The third key masks plain integers, so a running line that carries a per-page counter
/// ("45209 Federal Register / Vol. 91", "Frm 00030") still repeats, including against
/// its pages that print no counter. The fourth drops a `Page N of M` counter from the
/// masked key, so a running head that the counter joins on some pages and stands apart
/// from on others is still one line (medium.pdf: `... 2011, 11:124 Page 3 of 7 http://...`
/// against `... 2011, 11:124 http://...`).
fn margin_text_keys(normalized: &str) -> Vec<String> {
    let alphanum_key: String = normalized.chars().filter(|c| c.is_alphanumeric()).collect();
    if alphanum_key.is_empty() {
        return Vec::new();
    }
    let mut words: Vec<String> = normalized
        .split_whitespace()
        .map(|w| w.chars().filter(|c| c.is_alphanumeric()).collect::<String>())
        .filter(|w| !w.is_empty())
        .collect();
    words.sort_unstable();
    let word_set_key = format!("words|{}", words.join(" "));
    let mut keys = vec![alphanum_key, word_set_key];
    if let Some((masked, _)) = digit_masked_margin_key(normalized) {
        let without_counter = masked.replace(PAGE_COUNTER_MASK, "");
        if without_counter != masked {
            keys.push(without_counter);
        }
        keys.push(masked);
    }
    keys
}

/// A `Page N of M` counter inside a line, as [`digit_masked_margin_key`] spells it.
const PAGE_COUNTER_MASK: &str = "page#of#";

/// Letters a margin line must keep once its digits are masked: rows of figures, bare
/// page counters and numbered markers carry too few to tell one line from another. ~keep
const MIN_MASKED_MARGIN_KEY_LETTERS: usize = 8;

const MASKED_KEY_PREFIX: &str = "masked|";

/// The margin line's alphanumerics with each plain integer replaced by `#` and leading or
/// trailing masked numbers dropped, for lines with enough letters to identify them without
/// their numbers, and the figures the mask hides. Dropping the edge runs matches a running head
/// whose page number sits on alternate sides, or is absent on some pages, against itself.
fn digit_masked_margin_key(normalized: &str) -> Option<(String, Vec<u128>)> {
    let line = super::margin_figures::margin_line(normalized, true);
    let letters = line.key.chars().filter(|c| *c != '#' && !c.is_ascii_digit()).count();
    (letters >= MIN_MASKED_MARGIN_KEY_LETTERS).then(|| {
        (
            format!("{MASKED_KEY_PREFIX}{}", line.key.trim_matches('#')),
            line.figures,
        )
    })
}

pub(super) fn reads_vertically(para: &PdfParagraph) -> bool {
    let mut text_segments = para
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .filter(|segment| !segment.text.trim().is_empty())
        .peekable();
    text_segments.peek().is_some() && text_segments.all(|segment| reads_up_or_down(segment.rotation_degrees))
}

/// Which margin band a paragraph reaches, as a candidate for cross-page repeated-text removal:
/// `Some(true)` top, `Some(false)` bottom, `None` when it is not a margin candidate.
pub(super) fn margin_candidate_band(para: &PdfParagraph, frame: super::pipeline::PageBandFrame) -> Option<bool> {
    if para.is_page_furniture
        || reads_vertically(para)
        || matches!(
            para.layout_class,
            Some(LayoutHintClass::PageHeader | LayoutHintClass::PageFooter)
        )
    {
        return None;
    }
    let (_, bottom, _, top) = para.block_bbox?;
    super::pipeline::margin_band_reached_by_extent(bottom, top, frame)
}

/// The frame of page `page_idx`, or a page that starts at zero with the fallback height when
/// `page_frames` has no entry for it.
fn page_frame_or_fallback(
    page_frames: &[super::pipeline::PageBandFrame],
    page_idx: usize,
) -> super::pipeline::PageBandFrame {
    page_frames
        .get(page_idx)
        .copied()
        .unwrap_or_else(|| super::pipeline::PageBandFrame::from_height(super::pipeline::FALLBACK_PAGE_HEIGHT_PTS))
}

/// Detect paragraphs in page margins that repeat across pages.
///
/// Only considers paragraphs whose bounding box falls in the page margins
/// (top or bottom 10%) and reads across the page. If the same text appears
/// there on >50% of pages, it's running furniture. Text matches when its characters
/// match, or when its words match in any order (see `margin_text_keys`).
///
/// A line in the band `classify_running_margin_regions` treats as a header or footer is
/// left alone when the caller asked to keep that band: this pass catches lines repeated on
/// most but not every page, which that classifier never marks.
///
/// `page_frames` provides the visible vertical extent of each page for margin
/// calculation, in the same user space as paragraph boxes.
pub(super) fn mark_cross_page_repeating_text(
    all_pages: &mut [Vec<PdfParagraph>],
    page_frames: &[super::pipeline::PageBandFrame],
    include_headers: bool,
    include_footers: bool,
) {
    if all_pages.len() < 4 {
        return;
    }

    let mut key_page_count: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
    let mut first_seen_page: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
    let mut masked_figures: ahash::AHashMap<String, std::collections::BTreeMap<usize, Vec<u128>>> =
        ahash::AHashMap::new();

    for (page_idx, page) in all_pages.iter().enumerate() {
        let frame = page_frame_or_fallback(page_frames, page_idx);

        let mut seen: ahash::AHashSet<String> = ahash::AHashSet::new();
        for para in page {
            if margin_candidate_band(para, frame).is_none() {
                continue;
            }
            let normalized = paragraph_plain_text(para).trim().to_lowercase();
            let figures = digit_masked_margin_key(&normalized).map_or_else(Vec::new, |(_, figures)| figures);
            for key in margin_text_keys(&normalized) {
                if key.starts_with(MASKED_KEY_PREFIX) && !figures.is_empty() {
                    masked_figures
                        .entry(key.clone())
                        .or_default()
                        .entry(page_idx)
                        .or_default()
                        .extend(figures.iter().copied());
                }
                if seen.insert(key.clone()) {
                    let count = key_page_count.entry(key.clone()).or_insert(0);
                    if *count == 0 {
                        first_seen_page.insert(key, page_idx);
                    }
                    *count += 1;
                }
            }
        }
    }

    let threshold = all_pages.len() / 2;

    let repeating: ahash::AHashSet<&String> = key_page_count
        .iter()
        .filter(|(_, count)| **count > threshold)
        .map(|(key, _)| key)
        .filter(|key| {
            masked_figures
                .get(*key)
                .is_none_or(super::margin_figures::figures_follow_pages)
        })
        .collect();

    if repeating.is_empty() {
        return;
    }

    tracing::debug!(
        repeating_count = repeating.len(),
        threshold,
        total_pages = all_pages.len(),
        "cross-page margin repeating text detected"
    );

    for (page_idx, page) in all_pages.iter_mut().enumerate() {
        let frame = page_frame_or_fallback(page_frames, page_idx);

        for para in page.iter_mut() {
            let Some(header) = margin_candidate_band(para, frame) else {
                continue;
            };
            // The inclusion flags are decided by the same margin test as the candidate pass, so
            // `include_headers` / `include_footers` keeps every line the filter would remove as
            // that band's furniture, including one straddling the band edge.
            let keeps_band = if header { include_headers } else { include_footers };
            if keeps_band {
                continue;
            }
            let normalized = paragraph_plain_text(para).trim().to_lowercase();
            let matched: Vec<String> = margin_text_keys(&normalized)
                .into_iter()
                .filter(|key| repeating.contains(key))
                .collect();
            let Some(earliest) = matched.iter().filter_map(|key| first_seen_page.get(key).copied()).min() else {
                continue;
            };
            if earliest == page_idx {
                continue;
            }
            tracing::trace!(
                text = %normalized.chars().take(60).collect::<String>(),
                was_heading = ?para.heading_level,
                "marking margin text as furniture"
            );
            para.is_page_furniture = true;
            para.heading_level = None;
        }
    }
}

/// Check if a character is a math/formula character.
///
/// Includes common math operators, Greek letters, set theory symbols,
/// and other characters commonly found in mathematical formulas.
fn is_math_character(c: char) -> bool {
    matches!(
        c,
        '\u{2200}'
            | '\u{2203}'
            | '\u{2208}'
            | '\u{2209}'
            | '\u{2282}'
            | '\u{2283}'
            | '\u{222A}'
            | '\u{2229}'
            | '\u{2211}'
            | '\u{222B}'
            | '\u{220F}'
            | '\u{2202}'
            | '\u{2207}'
            | '\u{2264}'
            | '\u{2265}'
            | '\u{2260}'
            | '\u{2248}'
            | '\u{00B1}'
            | '\u{221E}'
            | '\u{221A}'
            | '\u{2192}'
            | '\u{2190}'
            | '\u{2194}'
            | '\u{21D2}'
            | '\u{21D0}'
            | '\u{27E8}'
            | '\u{27E9}'
            | '\u{00D7}'
            | '\u{00F7}'
            | '+'
            | '='
            | '^'
            | '\u{00B9}'
            | '\u{00B2}'
            | '\u{00B3}'
            | '\u{2070}'..='\u{209F}'
    ) || is_greek_letter(c)
}

/// Check if a character is a Greek letter (lowercase α-ω or uppercase Α-Ω).
fn is_greek_letter(c: char) -> bool {
    matches!(c, '\u{0391}'..='\u{03A9}' | '\u{03B1}'..='\u{03C9}')
}

/// Remove the arXiv margin stamp from paragraphs on the first pages.
///
/// A paragraph that is only the stamp becomes page furniture. A paragraph that ends with the stamp
/// (the extractor concatenated the rotated margin text with body text) loses the stamp and keeps
/// every body word. A citation that names an identifier is body text: the stamp rule in
/// `rendering::arxiv_stamp` needs the version, the category and the date, and the Markdown renderer
/// calls the same rule. A stamp drawn in parts that each became a paragraph is handled by
/// `mark_split_arxiv_stamp`.
pub(super) fn mark_arxiv_noise(all_pages: &mut [Vec<PdfParagraph>]) {
    for page in all_pages.iter_mut().take(2) {
        mark_split_arxiv_stamp(page);
        for para in page.iter_mut() {
            if para.is_page_furniture {
                continue;
            }
            let text = paragraph_plain_text(para);
            let trimmed = text.trim();
            let Some(start) = trailing_stamp_start(trimmed) else {
                continue;
            };
            if trimmed[..start].is_empty() {
                tracing::trace!(text = %trimmed, "marking arXiv stamp as furniture");
                para.is_page_furniture = true;
                para.heading_level = None;
            } else {
                let stamp = &trimmed[start..];
                tracing::trace!(stripped = %stamp, "stripping trailing arXiv stamp from paragraph");
                drop_trailing_words_from_paragraph(para, stamp.split_whitespace().count());
            }
        }
    }
}

/// Mark as furniture the paragraphs of a page that each hold only part of an arXiv stamp, when
/// together they make one whole stamp and sit in one margin. The parts are joined in reading order
/// and reversed, because the rotated stamp reads from the bottom of the page up. Only the order
/// identifier, category, date (or its reverse) makes a stamp, so a page that reads category,
/// identifier, date keeps its parts. A stamp holds three components and each part holds at least
/// one, so the joined parts make a whole stamp only for two or three parts. With any other count
/// nothing is marked, and no count check is needed.
fn mark_split_arxiv_stamp(page: &mut [PdfParagraph]) {
    let parts: Vec<(usize, String)> = page
        .iter()
        .enumerate()
        .filter(|(_, para)| !para.is_page_furniture)
        .filter_map(|(index, para)| {
            let text = paragraph_plain_text(para);
            is_partial_stamp(&text).then(|| (index, text.trim().to_string()))
        })
        .collect();
    let forward = parts
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let reversed = parts
        .iter()
        .rev()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if trailing_stamp_start(&forward) != Some(0) && trailing_stamp_start(&reversed) != Some(0) {
        return;
    }
    let part_paragraphs: Vec<&PdfParagraph> = parts.iter().map(|(index, _)| &page[*index]).collect();
    if !share_one_margin(&part_paragraphs, page_extent(page)) {
        return;
    }
    tracing::trace!(stamp = %forward, "marking a split arXiv stamp as furniture");
    for (index, _) in parts {
        page[index].is_page_furniture = true;
        page[index].heading_level = None;
    }
}

/// Whether text with this rotation reads up or down the page: a rotation nearer 90 or 270 degrees
/// than 0 or 180.
fn reads_up_or_down(rotation_degrees: f32) -> bool {
    (rotation_degrees.rem_euclid(180.0) - 90.0).abs() < 45.0
}

/// The extent of a segment across its reading direction. `x` and `y` are the run's baseline origin and
/// `height` extends perpendicular to the baseline (the extractor sizes a run turned up or down by its
/// length in `width`), so the thickness is the height, or the font size where that is larger. The glyphs
/// stand on the side of the baseline that the axis of `reads_up_or_down` leaves open: left of it below 180
/// degrees and right of it above for text read up or down (matrix `0 1 -1 0 x y` is 90 degrees), below it
/// from 90 to 270 degrees and above it elsewhere for text read across.
fn across_extent(segment: &SegmentData) -> (f32, f32) {
    let thickness = segment.height.max(segment.font_size);
    let degrees = segment.rotation_degrees.rem_euclid(360.0);
    let up_or_down = reads_up_or_down(degrees);
    let (origin, flipped) = if up_or_down {
        (segment.x, degrees < 180.0)
    } else {
        (segment.y, (90.0..270.0).contains(&degrees))
    };
    if flipped {
        (origin - thickness, origin)
    } else {
        (origin, origin + thickness)
    }
}

/// The right and top edge of a page, read from its text as the structure pipeline reads page heights:
/// the far side of the text, and at least a US Letter page. The left and bottom edge are at zero. A run
/// turned up or down reaches right by its thickness, not by its length. Text turned 180 degrees still
/// reaches right by its width from `x`.
fn page_extent(page: &[PdfParagraph]) -> (f32, f32) {
    use super::pipeline::{FALLBACK_PAGE_HEIGHT_PTS, FALLBACK_PAGE_WIDTH_PTS};
    let segments = page
        .iter()
        .flat_map(|para| para.lines.iter().flat_map(|line| line.segments.iter()));
    segments.fold(
        (FALLBACK_PAGE_WIDTH_PTS, FALLBACK_PAGE_HEIGHT_PTS),
        |(right, top), s| {
            let reach = if reads_up_or_down(s.rotation_degrees) {
                across_extent(s).1
            } else {
                s.x + s.width
            };
            (right.max(reach), top.max(s.y + s.height))
        },
    )
}

/// Whether the paragraphs are the parts of one margin stamp. All parts are drawn with one rotation and
/// sit on one line in their reading direction: text read up or down shares a band of x values, text read
/// across shares a band of y values, each band measured by the thickness of the text. That line lies in
/// a margin: the parts' extent across it lies within a tenth of the page from one page edge. Rotations
/// are compared modulo 360 degrees, so 90 and -270 are one rotation.
fn share_one_margin(parts: &[&PdfParagraph], (page_right, page_top): (f32, f32)) -> bool {
    /// Rotations closer than this many degrees are one rotation.
    const SAME_ROTATION_DEGREES: f32 = 0.5;
    /// The share of the page, from each edge, that counts as a margin.
    const MARGIN_ZONE: f32 = 0.1;
    let mut rotation: Option<f32> = None;
    // (lowest, highest) across the reading direction: the shared band, and the extent of all parts.
    let mut band = (f32::NEG_INFINITY, f32::INFINITY);
    let mut extent = (f32::INFINITY, f32::NEG_INFINITY);
    let mut up_or_down = false;
    for paragraph in parts {
        let segments: Vec<_> = paragraph.lines.iter().flat_map(|line| line.segments.iter()).collect();
        if segments.is_empty() {
            return false;
        }
        for segment in &segments {
            let degrees = segment.rotation_degrees.rem_euclid(360.0);
            if let Some(known) = rotation {
                let apart = (known - degrees).abs();
                if apart.min(360.0 - apart) > SAME_ROTATION_DEGREES {
                    return false;
                }
            } else {
                rotation = Some(degrees);
                up_or_down = reads_up_or_down(degrees);
            }
        }
        let (low, high) = segments
            .iter()
            .map(|s| across_extent(s))
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), (l, h)| {
                (low.min(l), high.max(h))
            });
        band = (band.0.max(low), band.1.min(high));
        extent = (extent.0.min(low), extent.1.max(high));
    }
    if band.0 > band.1 {
        return false;
    }
    let page_across = if up_or_down { page_right } else { page_top };
    let zone = page_across * MARGIN_ZONE;
    extent.0 <= zone || page_across - extent.1 <= zone
}

/// Remove the last `count` white-space separated words from the text of a paragraph.
fn drop_trailing_words_from_paragraph(para: &mut PdfParagraph, mut count: usize) {
    for seg in para
        .lines
        .iter_mut()
        .rev()
        .flat_map(|line| line.segments.iter_mut().rev())
    {
        if count == 0 {
            return;
        }
        let words = seg.text.split_whitespace().count();
        if words <= count {
            count -= words;
            seg.text.clear();
            continue;
        }
        let mut kept = seg.text.trim_end();
        for _ in 0..count {
            kept = kept.trim_end_matches(|c: char| !c.is_whitespace()).trim_end();
        }
        seg.text.truncate(kept.len());
        return;
    }
}

/// Second-tier cross-page repeating text detection.
///
/// Supplements `mark_cross_page_repeating_text` by scanning ALL paragraphs
/// (not just margin-positioned ones) for short text that repeats on a
/// supermajority of pages. Catches inline conference headers, journal running
/// titles, and similar repeated boilerplate that appears outside the margin zone.
pub(super) fn mark_cross_page_repeating_short_text(all_pages: &mut [Vec<PdfParagraph>]) {
    if all_pages.len() < 5 {
        return;
    }

    let max_words = 20;
    let threshold = (all_pages.len() as f64 * 0.7).ceil() as usize;

    let mut text_page_count: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
    let mut first_seen_page: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
    for (page_idx, page) in all_pages.iter().enumerate() {
        let mut seen: ahash::AHashSet<String> = ahash::AHashSet::new();
        for para in page {
            // Positioned paragraphs are handled by the margin-aware first tier.
            // Restrict this broad fallback to unpositioned structure-tree text so
            // repeated semantic form fields in the page body are not discarded.
            if para.is_page_furniture
                || para.block_bbox.is_some()
                || matches!(
                    para.layout_class,
                    Some(LayoutHintClass::PageHeader | LayoutHintClass::PageFooter)
                )
            {
                continue;
            }
            let text = paragraph_plain_text(para);
            let normalized = text.trim().to_lowercase();
            if normalized.is_empty() {
                continue;
            }
            let word_count = normalized.split_whitespace().count();
            if word_count > max_words {
                continue;
            }
            let alphanum_key: String = normalized.chars().filter(|c| c.is_alphanumeric()).collect();
            if alphanum_key.is_empty() {
                continue;
            }
            if seen.insert(alphanum_key.clone()) {
                let count = text_page_count.entry(alphanum_key.clone()).or_insert(0);
                if *count == 0 {
                    first_seen_page.insert(alphanum_key, page_idx);
                }
                *count += 1;
            }
        }
    }

    let repeating: ahash::AHashSet<String> = text_page_count
        .into_iter()
        .filter(|(_, count)| *count >= threshold)
        .map(|(key, _)| key)
        .collect();

    if repeating.is_empty() {
        return;
    }

    tracing::debug!(
        repeating_count = repeating.len(),
        threshold,
        total_pages = all_pages.len(),
        "cross-page short-text repeating detection (tier 2)"
    );

    for (page_idx, page) in all_pages.iter_mut().enumerate() {
        for para in page.iter_mut() {
            if para.is_page_furniture || para.block_bbox.is_some() {
                continue;
            }
            let text = paragraph_plain_text(para);
            let normalized = text.trim().to_lowercase();
            let word_count = normalized.split_whitespace().count();
            if word_count > max_words {
                continue;
            }
            let alphanum_key: String = normalized.chars().filter(|c| c.is_alphanumeric()).collect();
            if repeating.contains(&alphanum_key) {
                if first_seen_page.get(&alphanum_key).copied() == Some(page_idx) {
                    continue;
                }
                tracing::trace!(
                    text = %normalized.chars().take(60).collect::<String>(),
                    "marking repeating short text as furniture (tier 2)"
                );
                para.is_page_furniture = true;
                para.heading_level = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PdfParagraph;
    use super::{effective_text, effective_text_cow, reads_as_body_content};

    fn plain_paragraph(text: &str) -> PdfParagraph {
        PdfParagraph {
            text: text.to_string(),
            lines: Vec::new(),
            dominant_font_size: 12.0,
            heading_level: None,
            is_bold: false,
            is_list_item: false,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: None,
            word_count: 0,
        }
    }

    #[test]
    fn effective_text_cow_borrows_populated_text_and_matches_the_owned_form() {
        let populated = plain_paragraph("Recent Change Log");
        let borrowed = effective_text_cow(&populated);
        assert!(matches!(borrowed, std::borrow::Cow::Borrowed(_)));
        assert_eq!(borrowed, effective_text(&populated));

        let empty = plain_paragraph("");
        assert_eq!(effective_text_cow(&empty), effective_text(&empty));
    }

    /// GH#1599: the font-size heading gates had no shape test, so a block whose cluster landed above
    /// the body font became a heading on word count alone. On the Intel SDM that promoted 1852
    /// bulleted sentences to `# ` headings.
    #[test]
    fn should_treat_a_bulleted_line_as_body_content() {
        assert!(reads_as_body_content(
            "\u{00B7} Streaming loads must be 16-byte aligned.",
            6
        ));
        assert!(reads_as_body_content(
            "\u{2022} PCD and PWT pins (Pentium processor)",
            6
        ));
    }

    /// A block that runs on past an interior full stop is prose, however its font clustered.
    #[test]
    fn should_treat_a_line_running_past_a_sentence_boundary_as_body_content() {
        assert!(reads_as_body_content(
            "Site 07 access blocked by washout on county rd 12. Attempted alternate route via ridge trail",
            15,
        ));
    }

    /// The other side, and the reason the period test alone was not enough: a real title may end in
    /// a full stop. Dropping this one cost a paper its `# ` title in the corpus measurement.
    #[test]
    fn should_keep_a_short_title_that_ends_in_a_period() {
        assert!(!reads_as_body_content(
            "TableFormer: Table Structure Understanding with Transformers.",
            7,
        ));
    }

    /// Section patterns legitimately end in a period at any length.
    #[test]
    fn should_keep_a_numbered_section_heading_that_ends_in_a_period() {
        assert!(!reads_as_body_content(
            "3.2. Methods and Materials Used Throughout This Study.",
            8
        ));
        assert!(!reads_as_body_content("ARTICLE IV.", 2));
    }

    /// A long heading with no sentence shape at all is still a heading.
    #[test]
    fn should_keep_a_long_heading_with_no_sentence_shape() {
        assert!(!reads_as_body_content(
            "Determining an Access Sub Page Write Permission For Extended Page Tables",
            11,
        ));
    }

    /// GH#1599 residue: the block reaching the gate joins its physical lines with `\n`, so the
    /// sentence boundary that promoted this line to `##` was `".\nAttempted"`, not `". Attempted"`.
    /// This is the reproducer's text verbatim, at the word count the gate is handed.
    #[test]
    fn should_treat_a_sentence_boundary_at_a_line_break_as_body_content() {
        assert!(reads_as_body_content(
            "Site 07 access blocked by washout on county rd 12.\nAttempted alternate route via ridge trail - impassable",
            18,
        ));
    }

    /// The boundary must be a sentence boundary, not merely a line break: a title that wraps mid
    /// phrase stays a title however many lines it takes.
    #[test]
    fn should_keep_a_wrapped_title_whose_line_break_is_not_a_sentence_boundary() {
        assert!(!reads_as_body_content(
            "Determining an Access Sub Page Write\nPermission For Extended Page Tables In Long Mode",
            14,
        ));
    }

    /// A trailing ellipsis is a truncation marker, not a sentence terminator -- the same judgement
    /// [`ends_with_sentence_period`] makes at the end of a line, applied mid line.
    #[test]
    fn should_keep_a_truncated_title_followed_by_a_capitalised_word() {
        assert!(!reads_as_body_content(
            "Impaired Glucose Tolerance and Cardiovascular Risk Across Northern Regions ... Continued Analysis Here",
            13,
        ));
    }

    /// GH#1599 residue: an OCR'd table arrives as one line of joined cells and has no sentence
    /// shape to object to, because it is not a sentence. The reproducer's table verbatim.
    #[test]
    fn should_treat_a_flattened_table_row_as_body_content() {
        assert!(reads_as_body_content(
            "Samples Status\no 6 Complete\n02 6 Complete\n03 4 Partial\no7 0 N/A - blocked",
            16,
        ));
    }

    /// The share threshold, not just the count: a title may name several years without becoming a
    /// table. Three bare numerals clear [`MIN_TABULAR_NUMERIC_TOKENS`]; three of fourteen tokens
    /// does not clear the share.
    #[test]
    fn should_keep_a_long_heading_that_merely_mentions_several_numbers() {
        assert!(!reads_as_body_content(
            "Quarterly Site Inspection Results for 2019 2020 and 2021 Across the Northern Basin Region",
            14,
        ));
    }

    /// Only a bare numeral counts. Measurements, percentages and part numbers are prose tokens, so
    /// a line full of them is judged on its sentence shape like any other.
    #[test]
    fn should_not_count_measurements_or_part_numbers_as_tabular_numerals() {
        assert!(!reads_as_body_content(
            "Average turnaround 3.2 days data completeness 92% sensor B-114 drift o7 across every northern site",
            15,
        ));
    }

    use super::*;
    use crate::pdf::hierarchy::SegmentData;

    fn make_paragraph(font_size: f32, segment_count: usize) -> PdfParagraph {
        let segments: Vec<SegmentData> = (0..segment_count)
            .map(|i| SegmentData {
                vertical_writing: false,
                text: format!("word{}", i),
                x: i as f32 * 50.0,
                y: 700.0,
                width: 40.0,
                height: font_size,
                font_size,
                is_bold: false,
                is_italic: false,
                is_monospace: false,
                baseline_y: 700.0,
                rotation_degrees: 0.0,
                assigned_role: None,
                ocr_heading_spans: None,
                heading_text: None,
                ink_extent: None,
                text_style: None,
                inferred_space_offsets: Vec::new(),
            })
            .collect();

        let lines = vec![super::super::types::PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(700.0),
            dominant_font_size: font_size,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        }];
        let word_count = PdfParagraph::compute_word_count("", &lines);

        PdfParagraph {
            text: String::new(),
            lines,
            dominant_font_size: font_size,
            heading_level: None,
            is_bold: false,
            is_list_item: false,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: None,
            word_count,
        }
    }

    fn paragraph_with_text(text: &str) -> PdfParagraph {
        let mut paragraph = make_paragraph(10.0, 1);
        paragraph.lines[0].segments[0].text = text.to_string();
        paragraph
    }

    fn paragraph_of_segments(texts: &[&str]) -> PdfParagraph {
        let mut paragraph = make_paragraph(10.0, texts.len());
        for (segment, text) in paragraph.lines[0].segments.iter_mut().zip(texts) {
            segment.text = (*text).to_string();
        }
        paragraph
    }

    fn sized_line(text: &str, font_size: f32, heading_level: Option<u8>) -> PdfParagraph {
        let mut paragraph = make_paragraph(font_size, 1);
        paragraph.lines[0].segments[0].text = text.to_string();
        paragraph.word_count = text.split_whitespace().count();
        paragraph.heading_level = heading_level;
        paragraph
    }

    fn notation_page() -> Vec<PdfParagraph> {
        vec![
            sized_line("P ratio of static pressure to total pressure", 9.0, Some(1)),
            sized_line("ratio of static density to total density", 9.0, None),
            sized_line("V ratio of local speed to speed of sound", 9.0, Some(2)),
            sized_line("sonic stream is turned to expand", 9.0, None),
            sized_line("T2", 9.0, Some(1)),
            sized_line("static density ratio across a normal shock wave", 9.0, None),
        ]
    }

    fn levels_after_demotion(page: Vec<PdfParagraph>) -> Vec<Option<u8>> {
        let mut pages = vec![page];
        super::demote_running_text_size_headings(&mut pages, Some(4.0));
        pages[0].iter().map(|paragraph| paragraph.heading_level).collect()
    }

    #[test]
    fn should_demote_headings_set_in_the_size_of_the_pages_running_text() {
        assert_eq!(levels_after_demotion(notation_page()), [None; 6]);
    }

    #[test]
    fn should_keep_headings_that_their_type_or_number_sets_apart_from_running_text() {
        let mut page = notation_page();
        page[0].dominant_font_size = 12.0;
        page[2].lines[0].segments[0].is_bold = true;
        page[4].lines[0].segments[0].text = "2.1 Data description".to_string();
        assert_eq!(
            levels_after_demotion(page),
            [Some(1), None, Some(2), None, Some(1), None]
        );

        let mut page = notation_page();
        page[0].layout_class = Some(crate::pdf::structure::types::LayoutHintClass::SectionHeader);
        assert_eq!(levels_after_demotion(page), [Some(1), None, None, None, None, None]);
    }

    #[test]
    fn should_keep_headings_in_capitals_or_with_an_outline_marker() {
        let mut page = notation_page();
        page[0].lines[0].segments[0].text = "MATERIALS AND METHODS".to_string();
        page[2].lines[0].segments[0].text = "IV. Results".to_string();
        assert_eq!(levels_after_demotion(page), [Some(1), None, Some(2), None, None, None]);
    }

    #[test]
    fn should_keep_headings_set_at_the_body_size() {
        let mut pages = vec![notation_page()];
        super::demote_running_text_size_headings(&mut pages, Some(9.0));
        let levels: Vec<_> = pages[0].iter().map(|paragraph| paragraph.heading_level).collect();
        assert_eq!(levels, [Some(1), None, Some(2), None, Some(1), None]);
    }

    #[test]
    fn should_keep_headings_on_a_page_with_fewer_than_three_running_paragraphs_at_their_size() {
        let mut page = notation_page();
        page[5].lines[0].segments[0].text = "Static density ratio across a normal shock wave".to_string();
        assert_eq!(
            levels_after_demotion(page),
            [Some(1), None, Some(2), None, Some(1), None]
        );
    }

    fn marked_text(text: &str) -> (bool, String) {
        let mut pages = vec![vec![paragraph_with_text(text)]];
        mark_arxiv_noise(&mut pages);
        (
            pages[0][0].is_page_furniture,
            paragraph_plain_text(&pages[0][0]).into_owned(),
        )
    }

    #[test]
    fn paragraph_plain_text_joins_every_segment_with_one_space() {
        assert_eq!(paragraph_plain_text(&paragraph_of_segments(&["a", "", "b"])), "a  b");
        assert_eq!(paragraph_plain_text(&paragraph_of_segments(&["", ""])), " ");
        assert_eq!(paragraph_plain_text(&paragraph_of_segments(&["solo"])), "solo");
        assert_eq!(paragraph_plain_text(&make_paragraph(10.0, 0)), "");
    }

    #[test]
    fn arxiv_noise_marks_the_real_stamp_as_furniture() {
        let (furniture, _) = marked_text("arXiv:2312.13591v2 [hep-ph] 6 Dec 2023");
        assert!(furniture);
    }

    #[test]
    fn arxiv_noise_keeps_a_short_versioned_citation() {
        let text = "[12] A. Author, A title, arXiv:2107.09275v2 [hep-ph].";
        assert_eq!(marked_text(text), (false, text.to_string()));
    }

    #[test]
    fn arxiv_noise_keeps_a_short_unversioned_citation() {
        let text = "[11] J. Doe, A short title, arXiv:2107.09275 [hep-ph].";
        assert_eq!(marked_text(text), (false, text.to_string()));
    }

    #[test]
    fn arxiv_noise_keeps_a_citation_that_ends_at_the_bare_identifier() {
        let text = "The earlier study by Doe and Smith, Journal of Examples 12, 345 (2021), arXiv:2107.09275";
        assert_eq!(marked_text(text), (false, text.to_string()));
    }

    #[test]
    fn arxiv_noise_keeps_a_long_citation_that_ends_in_an_unversioned_identifier() {
        let text = "[95] X. Liu, Y. Tan, X. Chen, D. Chen, H. Huang, and J. Ping, Investigation of the analog of the \
                    states, the doubly charmed molecular pentaquarks of strange quarks, mass spectra, radiative \
                    decays and magnetic moments, (2023), arXiv:2312.04390 [hep-ph].";
        assert!(text.split_whitespace().count() > 25);
        assert_eq!(marked_text(text), (false, text.to_string()));
    }

    #[test]
    fn arxiv_noise_strips_only_the_stamp_from_the_end_of_a_longer_paragraph() {
        let body = "One two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen \
                    seventeen eighteen nineteen twenty twenty-one twenty-two twenty-three twenty-four twenty-five";
        let (furniture, kept) = marked_text(&format!("{body} arXiv:2312.13591v2 [hep-ph] 6 Dec 2023"));
        assert!(!furniture);
        assert_eq!(kept, body);
    }

    #[test]
    fn arxiv_noise_strips_a_versioned_stamp_appended_to_a_longer_paragraph() {
        let body = "One two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen \
                    seventeen eighteen nineteen twenty twenty-one twenty-two twenty-three twenty-four twenty-five \
                    twenty-six";
        let (furniture, kept) = marked_text(&format!("{body} arXiv:2312.13591v2 [hep-ph] 6 Dec 2023"));
        assert!(!furniture);
        assert_eq!(kept, body);
    }

    #[test]
    fn arxiv_noise_strips_a_stamp_that_the_extractor_split_into_segments() {
        let mut pages = vec![vec![paragraph_of_segments(&[
            "Body",
            "words",
            "stay",
            "arXiv:2312.13591v2",
            "[hep-ph]",
            "6",
            "Dec",
            "2023",
        ])]];
        mark_arxiv_noise(&mut pages);
        assert!(!pages[0][0].is_page_furniture);
        assert_eq!(paragraph_plain_text(&pages[0][0]).trim(), "Body words stay");
    }

    /// A paragraph drawn as a stamp part is: turned 90 degrees in the left margin.
    fn margin_paragraph(text: &str) -> PdfParagraph {
        let mut paragraph = paragraph_with_text(text);
        let segment = &mut paragraph.lines[0].segments[0];
        (segment.x, segment.rotation_degrees) = (20.0, 90.0);
        paragraph
    }

    fn furniture_of(texts: &[&str]) -> Vec<bool> {
        let mut pages = vec![texts.iter().map(|text| margin_paragraph(text)).collect::<Vec<_>>()];
        mark_arxiv_noise(&mut pages);
        pages[0].iter().map(|para| para.is_page_furniture).collect()
    }

    #[test]
    fn arxiv_noise_marks_a_stamp_whose_parts_are_paragraphs_in_reading_order() {
        let texts = [
            "Body words stay",
            "arXiv:2312.13591v2",
            "[hep-ph]",
            "6 Dec 2023",
            "More",
        ];
        assert_eq!(furniture_of(&texts), [false, true, true, true, false]);
    }

    #[test]
    fn arxiv_noise_marks_a_stamp_whose_parts_read_bottom_to_top_between_body_paragraphs() {
        let texts = [
            "6 Dec 2023",
            "Body words stay",
            "[hep-ph]",
            "More body words",
            "arXiv:2312.13591v2",
        ];
        assert_eq!(furniture_of(&texts), [true, false, true, false, true]);
    }

    #[test]
    fn arxiv_noise_keeps_a_date_paragraph_after_a_citation() {
        let texts = ["[12] A. Author, A title, arXiv:2107.09275v2 [hep-ph]", "6 Dec 2023"];
        assert_eq!(furniture_of(&texts), [false, false]);
    }

    #[test]
    fn arxiv_noise_keeps_parts_that_do_not_make_one_stamp() {
        assert_eq!(
            furniture_of(&["arXiv:2312.13591v2", "Body words stay", "[hep-ph]"]),
            [false; 3]
        );
        assert_eq!(
            furniture_of(&["6 Dec 2023", "[hep-ph]", "7 Dec 2023", "arXiv:2312.13591v2"]),
            [false; 4]
        );
    }

    #[test]
    fn arxiv_noise_keeps_a_stamp_page_with_one_more_date_paragraph() {
        let texts = [
            "arXiv:2312.13591v2",
            "[hep-ph]",
            "6 Dec 2023",
            "7 Dec 2023",
            "Body words stay",
        ];
        assert_eq!(furniture_of(&texts), [false; 5]);
    }

    /// The three parts of a stamp with a position and a rotation for each: `(x, y, rotation)`.
    fn placed_stamp_parts(places: [(f32, f32, f32); 3]) -> Vec<bool> {
        placed_stamp_parts_of_width(places, 40.0)
    }

    /// The same, with every part as long as `width`: the extractor sizes a run turned up or down by its length.
    fn placed_stamp_parts_of_width(places: [(f32, f32, f32); 3], width: f32) -> Vec<bool> {
        let texts = ["arXiv:2312.13591v2", "[hep-ph]", "6 Dec 2023"];
        let mut page: Vec<PdfParagraph> = texts.iter().map(|text| paragraph_with_text(text)).collect();
        for (para, (x, y, rotation)) in page.iter_mut().zip(places) {
            let segment = &mut para.lines[0].segments[0];
            (segment.x, segment.y, segment.rotation_degrees) = (x, y, rotation);
            segment.width = width;
            segment.height = 20.0;
            segment.font_size = 20.0;
        }
        let mut pages = vec![page];
        mark_arxiv_noise(&mut pages);
        pages[0].iter().map(|para| para.is_page_furniture).collect()
    }

    #[test]
    fn arxiv_noise_keeps_long_rotated_stamp_parts_in_the_middle_of_the_page() {
        let at = |x: f32| [(x, 600.0, 90.0), (x, 400.0, 90.0), (x, 200.0, 90.0)];
        assert_eq!(placed_stamp_parts_of_width(at(300.0), 178.0), [false; 3]);
        assert_eq!(placed_stamp_parts_of_width(at(20.0), 178.0), [true; 3]);
    }

    #[test]
    fn arxiv_noise_marks_a_long_stamp_turned_270_degrees_at_the_right_edge() {
        let at = |x: f32| [(x, 600.0, 270.0), (x, 400.0, 270.0), (x, 200.0, 270.0)];
        assert_eq!(placed_stamp_parts_of_width(at(585.0), 178.0), [true; 3]);
        assert_eq!(placed_stamp_parts_of_width(at(300.0), 178.0), [false; 3]);
    }

    /// The glyphs of text turned 270 degrees stand right of the baseline origin, so a part at `x` covers
    /// `x .. x + 20`; the right margin zone starts 61.2 points from the 612 point page edge.
    #[test]
    fn arxiv_noise_measures_a_stamp_turned_270_degrees_to_the_right_of_its_origin() {
        let at = |x: f32| [(x, 600.0, 270.0), (x, 400.0, 270.0), (x, 200.0, 270.0)];
        assert_eq!(placed_stamp_parts_of_width(at(530.0), 178.0), [false; 3]);
        assert_eq!(placed_stamp_parts_of_width(at(532.0), 178.0), [true; 3]);
    }

    /// Text turned 180 degrees hangs below its baseline, so a part at `y` covers `y - 20 .. y`; the bottom
    /// margin zone is 79.2 points of the 792 point page.
    #[test]
    fn arxiv_noise_measures_a_stamp_turned_180_degrees_below_its_origin() {
        let at = |y: f32| [(100.0, y, 180.0), (250.0, y, 180.0), (400.0, y, 180.0)];
        assert_eq!(placed_stamp_parts(at(98.0)), [true; 3]);
        assert_eq!(placed_stamp_parts(at(100.0)), [false; 3]);
    }

    /// A stamp turned -90 degrees is one rotation with 270 degrees, so its glyphs stand right of the
    /// baseline origin: a long part at `x` covers `x .. x + 20`, in the margin only within 61.2 points
    /// of the 612 point page edge. Measured across instead, the run would push the page edge out to
    /// `x + width` and drop the part out of the margin.
    #[test]
    fn arxiv_noise_measures_a_stamp_turned_minus_90_degrees_to_the_right_of_its_origin() {
        let at = |x: f32| [(x, 600.0, -90.0), (x, 400.0, -90.0), (x, 200.0, -90.0)];
        assert_eq!(placed_stamp_parts_of_width(at(532.0), 178.0), [true; 3]);
        assert_eq!(placed_stamp_parts_of_width(at(530.0), 178.0), [false; 3]);
    }

    /// The side of the baseline the glyphs stand on follows the axis the stamp is measured along, so the
    /// bands meet at 45, 135 and 225 degrees: text read up or down (more than 45 degrees from upright or
    /// upside down) stands left of its baseline below 180 degrees and right of it above; text read across
    /// stands below its baseline from 90 to 270 degrees and above it elsewhere. The axis is across when
    /// the angle modulo 180 is within 45 degrees of 0, so each row pins an angle outside 0 to 360 to the
    /// axis of the angle it normalizes to modulo a full turn. `across` is the x of a stamp read up or
    /// down and the y of a stamp read across; the page is 612 by 792 points, 20 thick.
    #[test]
    fn arxiv_noise_places_a_stamp_on_the_same_side_of_its_baseline_on_both_sides_of_each_diagonal() {
        let cases: [(f32, f32, bool, bool); 36] = [
            // (angle, across, reads up or down, marked as furniture)
            (44.9, 700.0, false, true),
            (44.9, 690.0, false, false),
            (45.0, 700.0, false, true),
            (45.0, 690.0, false, false),
            (45.1, 80.0, true, true),
            (45.1, 83.0, true, false),
            (134.9, 80.0, true, true),
            (134.9, 83.0, true, false),
            (135.0, 98.0, false, true),
            (135.0, 100.0, false, false),
            (135.1, 98.0, false, true),
            (135.1, 100.0, false, false),
            (224.9, 98.0, false, true),
            (224.9, 100.0, false, false),
            (225.0, 90.0, false, true),
            (225.0, 100.0, false, false),
            (225.1, 532.0, true, true),
            (225.1, 530.0, true, false),
            (314.9, 532.0, true, true),
            (314.9, 530.0, true, false),
            (315.0, 700.0, false, true),
            (315.0, 690.0, false, false),
            (359.9, 700.0, false, true),
            (359.9, 690.0, false, false),
            (-135.0, 90.0, false, true),
            (-135.0, 100.0, false, false),
            (405.0, 700.0, false, true),
            (405.0, 690.0, false, false),
            (-45.0, 700.0, false, true),
            (-45.0, 690.0, false, false),
            (-90.0, 532.0, true, true),
            (-90.0, 530.0, true, false),
            (450.0, 80.0, true, true),
            (450.0, 83.0, true, false),
            (-270.0, 80.0, true, true),
            (-270.0, 83.0, true, false),
        ];
        let marked: Vec<bool> = cases
            .iter()
            .map(|&(angle, across, up_or_down, _)| {
                let places = if up_or_down {
                    [(across, 600.0, angle), (across, 400.0, angle), (across, 200.0, angle)]
                } else {
                    [(100.0, across, angle), (250.0, across, angle), (400.0, across, angle)]
                };
                let all = placed_stamp_parts(places);
                assert!(all.iter().all(|&m| m == all[0]), "parts disagree at {angle}");
                all[0]
            })
            .collect();
        let expected: Vec<bool> = cases.iter().map(|&(_, _, _, expected)| expected).collect();
        assert_eq!(marked, expected, "cases {cases:?}");
    }

    /// Like `placed_stamp_parts_of_width`, with a run height and a font size that differ.
    fn placed_stamp_parts_of_thickness(places: [(f32, f32, f32); 3], height: f32, font_size: f32) -> Vec<bool> {
        let texts = ["arXiv:2312.13591v2", "[hep-ph]", "6 Dec 2023"];
        let mut page: Vec<PdfParagraph> = texts.iter().map(|text| paragraph_with_text(text)).collect();
        for (para, (x, y, rotation)) in page.iter_mut().zip(places) {
            let segment = &mut para.lines[0].segments[0];
            (segment.x, segment.y, segment.rotation_degrees) = (x, y, rotation);
            segment.width = 178.0;
            segment.height = height;
            segment.font_size = font_size;
        }
        let mut pages = vec![page];
        mark_arxiv_noise(&mut pages);
        pages[0].iter().map(|para| para.is_page_furniture).collect()
    }

    /// The thickness of a rotated run is the larger of its height and its font size, whichever one that is.
    /// A part at `x = 532` turned 270 degrees is in the margin only when it is 20 points thick.
    #[test]
    fn arxiv_noise_takes_the_thickness_of_a_run_from_the_larger_of_height_and_font_size() {
        let at = [(532.0, 600.0, 270.0), (532.0, 400.0, 270.0), (532.0, 200.0, 270.0)];
        assert_eq!(placed_stamp_parts_of_thickness(at, 5.0, 20.0), [true; 3]);
        assert_eq!(placed_stamp_parts_of_thickness(at, 20.0, 5.0), [true; 3]);
        assert_eq!(placed_stamp_parts_of_thickness(at, 5.0, 5.0), [false; 3]);
    }

    /// The glyphs of text turned 90 degrees stand left of the baseline origin, so a part at `x` covers
    /// `x - 20 .. x`; the margin zone is a tenth of the 612 point page, 61.2 points.
    #[test]
    fn arxiv_noise_measures_a_stamp_turned_90_degrees_to_the_left_of_its_origin() {
        let at = |x: f32| [(x, 600.0, 90.0), (x, 400.0, 90.0), (x, 200.0, 90.0)];
        assert_eq!(placed_stamp_parts_of_width(at(80.0), 178.0), [true; 3]);
        assert_eq!(placed_stamp_parts_of_width(at(82.0), 178.0), [false; 3]);
    }

    #[test]
    fn arxiv_noise_keeps_long_rotated_stamp_parts_that_do_not_share_a_line() {
        let marked =
            placed_stamp_parts_of_width([(20.0, 600.0, 90.0), (150.0, 400.0, 90.0), (20.0, 200.0, 90.0)], 178.0);
        assert_eq!(marked, [false; 3]);
    }

    #[test]
    fn arxiv_noise_marks_stamp_parts_that_stack_in_one_rotated_margin() {
        let marked = placed_stamp_parts([(20.0, 600.0, 90.0), (20.0, 400.0, 90.0), (22.0, 200.0, 90.0)]);
        assert_eq!(marked, [true; 3]);
    }

    #[test]
    fn arxiv_noise_keeps_stamp_parts_that_sit_far_apart_on_the_page() {
        let marked = placed_stamp_parts([(50.0, 700.0, 0.0), (300.0, 400.0, 0.0), (500.0, 100.0, 0.0)]);
        assert_eq!(marked, [false; 3]);
    }

    #[test]
    fn arxiv_noise_keeps_stamp_parts_that_differ_in_rotation() {
        let marked = placed_stamp_parts([(20.0, 600.0, 90.0), (20.0, 400.0, 0.0), (20.0, 200.0, 90.0)]);
        assert_eq!(marked, [false; 3]);
    }

    #[test]
    fn arxiv_noise_reads_stamp_rotations_modulo_a_full_turn() {
        let marked = placed_stamp_parts([(20.0, 600.0, 90.0), (20.0, 400.0, -270.0), (22.0, 200.0, 450.0)]);
        assert_eq!(marked, [true; 3]);
        let marked = placed_stamp_parts([(100.0, 10.0, 359.8), (250.0, 10.0, 0.1), (400.0, 12.0, 0.0)]);
        assert_eq!(marked, [true; 3]);
    }

    #[test]
    fn arxiv_noise_keeps_stamp_parts_stacked_in_one_text_column() {
        let marked = placed_stamp_parts([(72.0, 600.0, 0.0), (72.0, 588.0, 0.0), (72.0, 576.0, 0.0)]);
        assert_eq!(marked, [false; 3]);
    }

    #[test]
    fn arxiv_noise_keeps_rotated_stamp_parts_away_from_the_page_edge() {
        let marked = placed_stamp_parts([(300.0, 600.0, 90.0), (300.0, 400.0, 90.0), (302.0, 200.0, 90.0)]);
        assert_eq!(marked, [false; 3]);
    }

    #[test]
    fn arxiv_noise_marks_stamp_parts_along_the_bottom_or_the_right_edge() {
        let marked = placed_stamp_parts([(100.0, 10.0, 0.0), (250.0, 10.0, 0.0), (400.0, 12.0, 0.0)]);
        assert_eq!(marked, [true; 3]);
        let marked = placed_stamp_parts([(580.0, 600.0, 270.0), (580.0, 400.0, 270.0), (582.0, 200.0, 270.0)]);
        assert_eq!(marked, [true; 3]);
    }

    /// Paragraphs for each text, all turned 90 degrees in the left margin and stacked from the top down.
    fn stamp_parts_in_left_margin(texts: &[&str]) -> Vec<bool> {
        let mut page: Vec<PdfParagraph> = texts.iter().map(|text| paragraph_with_text(text)).collect();
        for (index, para) in page.iter_mut().enumerate() {
            let segment = &mut para.lines[0].segments[0];
            (segment.x, segment.y, segment.rotation_degrees) = (20.0, 700.0 - 100.0 * index as f32, 90.0);
        }
        let mut pages = vec![page];
        mark_arxiv_noise(&mut pages);
        pages[0].iter().map(|para| para.is_page_furniture).collect()
    }

    #[test]
    fn arxiv_noise_keeps_all_six_parts_of_two_stamps_on_one_page() {
        let one = ["arXiv:2312.13591v2", "[hep-ph]", "6 Dec 2023"];
        // Control: the layout is a margin, so one stamp alone is marked.
        assert_eq!(stamp_parts_in_left_margin(&one), [true; 3]);
        let two = [
            "arXiv:2312.13591v2",
            "[hep-ph]",
            "6 Dec 2023",
            "arXiv:2107.09275v1",
            "[cs.CL]",
            "7 Dec 2023",
        ];
        assert_eq!(stamp_parts_in_left_margin(&two), [false; 6]);
    }

    #[test]
    fn arxiv_noise_keeps_stamp_parts_that_read_category_first() {
        assert_eq!(
            furniture_of(&["[hep-ph]", "arXiv:2312.13591v2", "6 Dec 2023"]),
            [false; 3]
        );
    }

    #[test]
    fn arxiv_noise_ends_the_heading_of_a_stamp_part() {
        let mut page: Vec<PdfParagraph> = ["Body words stay", "arXiv:2312.13591v2", "[hep-ph]", "6 Dec 2023"]
            .iter()
            .map(|text| margin_paragraph(text))
            .collect();
        for para in page.iter_mut() {
            para.heading_level = Some(2);
        }
        let mut pages = vec![page];
        mark_arxiv_noise(&mut pages);
        let levels: Vec<Option<u8>> = pages[0].iter().map(|para| para.heading_level).collect();
        assert_eq!(levels, [Some(2), None, None, None]);
    }

    /// Mark the paragraph at each index in `removed` as page furniture before the stamp rule runs, then
    /// return the furniture flag and the text of every paragraph.
    fn furniture_and_text_after_removal(texts: &[&str], removed: &[usize]) -> Vec<(bool, String)> {
        let mut page: Vec<PdfParagraph> = texts.iter().map(|text| margin_paragraph(text)).collect();
        for index in removed {
            page[*index].is_page_furniture = true;
        }
        let mut pages = vec![page];
        mark_arxiv_noise(&mut pages);
        pages[0]
            .iter()
            .map(|para| (para.is_page_furniture, paragraph_plain_text(para).trim().to_string()))
            .collect()
    }

    #[test]
    fn arxiv_noise_does_not_join_or_count_a_stamp_part_that_is_already_furniture() {
        // A removed piece is not a part: the two pieces left do not make a stamp, so both stay.
        let page = furniture_and_text_after_removal(
            &["Body words stay", "arXiv:2312.13591v2", "[hep-ph]", "6 Dec 2023"],
            &[2],
        );
        let expected = [
            (false, "Body words stay"),
            (false, "arXiv:2312.13591v2"),
            (true, "[hep-ph]"),
            (false, "6 Dec 2023"),
        ];
        assert_eq!(page, expected.map(|(flag, text)| (flag, text.to_string())));
        // A removed fourth piece is not counted: the three pieces left still make one stamp.
        let page = furniture_and_text_after_removal(
            &[
                "arXiv:2312.13591v2",
                "[hep-ph]",
                "6 Dec 2023",
                "7 Dec 2023",
                "Body words stay",
            ],
            &[3],
        );
        let flags: Vec<bool> = page.iter().map(|(flag, _)| *flag).collect();
        assert_eq!(flags, [true, true, true, true, false]);
        assert_eq!(page[4].1, "Body words stay");
    }

    #[test]
    fn arxiv_noise_leaves_stamps_after_the_second_page() {
        let mut pages = vec![
            Vec::new(),
            Vec::new(),
            vec![paragraph_with_text("arXiv:2312.13591v2 [hep-ph] 6 Dec 2023")],
        ];
        mark_arxiv_noise(&mut pages);
        assert!(!pages[2][0].is_page_furniture);
    }

    #[test]
    fn heading_runs_stop_at_layout_region_boundaries() {
        use crate::pdf::structure::types::{LayoutHintClass, LayoutRegionPath, LayoutRegionTag};

        let mut page = (0..4)
            .map(|index| {
                let mut paragraph = make_paragraph(18.0, 1);
                paragraph.heading_level = Some(2);
                paragraph.layout_region_path = Some(LayoutRegionPath {
                    root: LayoutRegionTag {
                        id: usize::from(index >= 2),
                        class_name: Some(LayoutHintClass::Text),
                    },
                    child: None,
                });
                paragraph
            })
            .collect::<Vec<_>>();

        demote_heading_runs(std::slice::from_mut(&mut page));
        assert!(page.iter().all(|paragraph| paragraph.heading_level == Some(2)));
    }

    /// A lone line of separated capitals is a title (`U S` for United States), not a matrix row:
    /// only a page with more than one such fragment shows the display that split them.
    #[test]
    fn a_spaced_initials_heading_survives_without_matrix_context() {
        let mut heading = paragraph_with_text("U S");
        heading.heading_level = Some(2);
        demote_matrix_fragment_headings(std::slice::from_mut(&mut heading));
        assert_eq!(heading.heading_level, Some(2));
    }

    #[test]
    fn stacked_matrix_row_fragments_lose_their_heading_level() {
        let mut rows = ["V I", "I V I"].map(|text| {
            let mut row = paragraph_with_text(text);
            row.heading_level = Some(2);
            row
        });
        demote_matrix_fragment_headings(&mut rows);
        assert!(rows.iter().all(|row| row.heading_level.is_none()));
    }

    #[test]
    fn test_classify_heading() {
        let heading_map = vec![(18.0, Some(1)), (12.0, None)];
        let mut paragraphs = vec![make_paragraph(18.0, 3)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(1));
    }

    #[test]
    fn test_classify_body() {
        let heading_map = vec![(18.0, Some(1)), (12.0, None)];
        let mut paragraphs = vec![make_paragraph(12.0, 5)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_classify_too_many_segments_for_heading() {
        let heading_map = vec![(18.0, Some(1)), (12.0, None)];
        let mut paragraphs = vec![make_paragraph(18.0, 21)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_find_heading_level_empty_map() {
        let gap_info = precompute_gap_info(&[]);
        assert_eq!(find_heading_level(12.0, &[], &gap_info), None);
    }

    #[test]
    fn test_find_heading_level_single_entry() {
        let heading_map = vec![(12.0, Some(1))];
        let gap_info = precompute_gap_info(&heading_map);
        assert_eq!(find_heading_level(12.0, &heading_map, &gap_info), Some(1));
    }

    #[test]
    fn test_find_heading_level_outlier_rejected() {
        let heading_map = vec![(12.0, None), (16.0, Some(2)), (20.0, Some(1))];
        let gap_info = precompute_gap_info(&heading_map);
        assert_eq!(find_heading_level(50.0, &heading_map, &gap_info), None);
    }

    #[test]
    fn test_find_heading_level_close_match() {
        let heading_map = vec![(12.0, None), (16.0, Some(2)), (20.0, Some(1))];
        let gap_info = precompute_gap_info(&heading_map);
        assert_eq!(find_heading_level(15.5, &heading_map, &gap_info), Some(2));
    }

    #[test]
    fn test_classify_bold_short_paragraph_promoted_to_heading() {
        let heading_map = vec![(12.0, None)];
        let mut para = make_paragraph(12.0, 3);
        para.is_bold = true;
        para.lines[0].is_bold = true;
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(3));
    }

    #[test]
    fn test_classify_bold_long_paragraph_not_promoted() {
        let heading_map = vec![(12.0, None)];
        let mut para = make_paragraph(12.0, 20);
        para.is_bold = true;
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_classify_bold_list_item_not_promoted() {
        let heading_map = vec![(12.0, None)];
        let mut para = make_paragraph(12.0, 3);
        para.is_bold = true;
        para.is_list_item = true;
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_classify_few_segments_many_words_not_heading() {
        let segments: Vec<SegmentData> = (0..3)
            .map(|i| SegmentData {
                vertical_writing: false,
                text: "one two three four five six seven".to_string(),
                x: i as f32 * 200.0,
                y: 700.0,
                width: 180.0,
                height: 18.0,
                font_size: 18.0,
                is_bold: false,
                is_italic: false,
                is_monospace: false,
                baseline_y: 700.0,
                rotation_degrees: 0.0,
                assigned_role: None,
                ocr_heading_spans: None,
                heading_text: None,
                ink_extent: None,
                text_style: None,
                inferred_space_offsets: Vec::new(),
            })
            .collect();

        let lines = vec![super::super::types::PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(700.0),
            dominant_font_size: 18.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        }];
        let word_count = PdfParagraph::compute_word_count("", &lines);

        let mut paragraphs = vec![PdfParagraph {
            text: String::new(),
            lines,
            dominant_font_size: 18.0,
            heading_level: None,
            is_bold: false,
            is_list_item: false,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: None,
            word_count,
        }];
        let heading_map = vec![(18.0, Some(1)), (12.0, None)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    fn make_h1(font_size: f32, text: &str) -> PdfParagraph {
        let mut p = make_paragraph(font_size, 1);
        p.lines[0].segments[0].text = text.to_string();
        p.heading_level = Some(1);
        p
    }

    fn make_h1_with_text(font_size: f32, text: &str) -> PdfParagraph {
        let mut p = make_h1(font_size, text);
        p.text = text.to_string();
        p
    }

    #[test]
    fn test_merge_consecutive_h1s_same_font() {
        let mut page = vec![
            make_h1(24.0, "KAISUN HOLDINGS"),
            make_h1(24.0, "LIMITED"),
            make_paragraph(12.0, 3),
        ];
        merge_consecutive_h1s(&mut page);
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].heading_level, Some(1));
        assert_eq!(page[0].lines.len(), 2);
    }

    #[test]
    fn test_merge_h1s_text_field_synced() {
        let mut page = vec![
            make_h1_with_text(24.0, "KAISUN HOLDINGS"),
            make_h1_with_text(24.0, "LIMITED"),
        ];
        merge_consecutive_h1s(&mut page);
        assert_eq!(page.len(), 1);
        assert!(
            page[0].text.contains("KAISUN HOLDINGS"),
            "merged text must include first heading: {:?}",
            page[0].text
        );
        assert!(
            page[0].text.contains("LIMITED"),
            "merged text must include second heading: {:?}",
            page[0].text
        );
    }

    #[test]
    fn test_merge_h1s_model_codes_not_merged() {
        let mut page = vec![
            make_h1_with_text(24.0, "HR 22"),
            make_h1_with_text(24.0, "HR 28"),
            make_h1_with_text(24.0, "HR 28/24"),
            make_h1_with_text(24.0, "HR 36/30"),
        ];
        merge_consecutive_h1s(&mut page);
        assert_eq!(
            page.len(),
            4,
            "product model codes at same font size must stay as separate headings"
        );
    }

    #[test]
    fn test_merge_h1s_different_font_no_merge() {
        let mut page = vec![make_h1(24.0, "Title"), make_h1(18.0, "Subtitle")];
        merge_consecutive_h1s(&mut page);
        assert_eq!(page.len(), 2);
    }

    #[test]
    fn test_merge_h1s_long_first_line_not_merged() {
        let mut page = vec![
            make_h1_with_text(24.0, "The Quick Brown Fox Jumped"),
            make_h1_with_text(24.0, "Over"),
        ];
        merge_consecutive_h1s(&mut page);
        assert_eq!(
            page.len(),
            2,
            "first heading with >4 words must not merge with the next"
        );
        assert_eq!(page[0].text, "The Quick Brown Fox Jumped");
        assert_eq!(page[1].text, "Over");
    }

    fn make_h1_at_baseline(font_size: f32, text: &str, baseline: f32) -> PdfParagraph {
        let mut p = make_h1_with_text(font_size, text);
        p.lines[0].baseline_y = Some(baseline);
        for segment in &mut p.lines[0].segments {
            segment.baseline_y = baseline;
            segment.y = baseline;
        }
        p
    }

    /// 1602.03238 sets its 17pt title on two lines at a 1.66 line pitch; the first line
    /// holds seven words, so the four-word rule kept them as two H1s.
    #[test]
    fn merge_h1s_joins_a_long_title_wrapped_onto_the_next_line() {
        let mut page = vec![
            make_h1_at_baseline(17.2, "Valuation of Variable Annuities with Guaranteed Minimum", 750.0),
            make_h1_at_baseline(17.2, "Withdrawal Benefit under Stochastic Interest Rate", 721.5),
        ];
        merge_consecutive_h1s(&mut page);
        assert_eq!(
            page.len(),
            1,
            "a long title wrapped within one line pitch is one heading"
        );
        assert!(page[0].text.ends_with("Interest Rate"), "got {:?}", page[0].text);
    }

    #[test]
    fn merge_h1s_keeps_long_titles_set_far_apart() {
        let mut page = vec![
            make_h1_at_baseline(17.2, "Valuation of Variable Annuities with Guaranteed Minimum", 750.0),
            make_h1_at_baseline(17.2, "Withdrawal Benefit under Stochastic Interest Rate", 650.0),
        ];
        merge_consecutive_h1s(&mut page);
        assert_eq!(
            page.len(),
            2,
            "long lines several line pitches apart are separate headings"
        );
    }

    /// medium.pdf wraps its 23.9pt title after `genotype`, leaving `1 infection` on the last
    /// line; the leading digit made it a standalone heading and the title lost its tail.
    #[test]
    fn merge_h1s_joins_a_wrapped_title_line_that_opens_with_a_number() {
        let mut page = vec![
            make_h1_at_baseline(23.9, "Swedish patients with hepatitis C virus genotype", 600.0),
            make_h1_at_baseline(23.9, "1 infection", 573.0),
        ];
        merge_consecutive_h1s(&mut page);
        assert_eq!(
            page.len(),
            1,
            "a number continuing a wrapped title is not a new heading"
        );
        assert!(page[0].text.ends_with("genotype 1 infection"), "got {:?}", page[0].text);

        let mut numbered = vec![
            make_h1_at_baseline(23.9, "Swedish patients with hepatitis C virus genotype", 600.0),
            make_h1_at_baseline(23.9, "1 Introduction", 573.0),
        ];
        merge_consecutive_h1s(&mut numbered);
        assert_eq!(numbered.len(), 2, "a numbered capitalised heading stays standalone");
    }

    #[test]
    fn test_merge_h1s_terminal_punctuation_not_merged() {
        for suffix in [".", "!", "?", ":"] {
            let first = format!("SECTION ONE{suffix}");
            let mut page = vec![make_h1_with_text(24.0, &first), make_h1_with_text(24.0, "INTRODUCTION")];
            merge_consecutive_h1s(&mut page);
            assert_eq!(
                page.len(),
                2,
                "heading ending with '{suffix}' must not merge: got {:?}",
                page[0].text
            );
        }
    }

    /// Band frames for a synthetic page set whose boxes start at zero.
    fn band_frames(heights: &[f32]) -> Vec<crate::pdf::structure::pipeline::PageBandFrame> {
        heights
            .iter()
            .copied()
            .map(crate::pdf::structure::pipeline::PageBandFrame::from_height)
            .collect()
    }

    /// Create a paragraph with bbox in the top margin of a 792pt page.
    fn make_margin_body(text: &str) -> PdfParagraph {
        let mut p = make_paragraph(12.0, 1);
        p.lines[0].segments[0].text = text.to_string();
        p.block_bbox = Some((50.0, 740.0, 300.0, 760.0));
        p
    }

    /// Create a paragraph with bbox in the bottom margin of a 792pt page.
    fn make_margin_footer(text: &str) -> PdfParagraph {
        let mut p = make_paragraph(12.0, 1);
        p.lines[0].segments[0].text = text.to_string();
        p.block_bbox = Some((50.0, 30.0, 300.0, 50.0));
        p
    }

    fn margin_line_at(text: &str, bottom: f32, top: f32) -> PdfParagraph {
        let mut p = make_paragraph(12.0, 1);
        p.lines[0].segments[0].text = text.to_string();
        p.block_bbox = Some((50.0, bottom, 300.0, top));
        p
    }

    /// A box that starts below zero: the header sits at y 460, nowhere near the top of a
    /// page that a zero origin would put at 792. Only the counting pass reads the frame
    /// here, because the pages hold no body text for the running-margin classifier.
    #[test]
    fn cross_page_counting_reads_the_frame_of_a_box_below_zero() {
        let frames = vec![crate::pdf::structure::pipeline::PageBandFrame::new(492.0, -300.0); 5];
        let mut pages: Vec<Vec<PdfParagraph>> = (0..5)
            .map(|_| vec![margin_line_at("Quarterly Digest", 460.0, 480.0)])
            .collect();
        mark_cross_page_repeating_text(&mut pages, &frames, false, false);
        let furniture: Vec<bool> = pages.iter().map(|page| page[0].is_page_furniture).collect();
        assert_eq!(furniture, vec![false, true, true, true, true]);
    }

    /// A box that starts above zero: a body mention at y 800 repeats a header's words. Zero
    /// origin would put it in the top band; the frame puts it 190pt below the band.
    #[test]
    fn cross_page_marking_reads_the_frame_of_a_box_above_zero() {
        let frames = vec![crate::pdf::structure::pipeline::PageBandFrame::new(992.0, 200.0); 5];
        let mut pages: Vec<Vec<PdfParagraph>> = (0..5)
            .map(|_| vec![margin_line_at("Quarterly Digest", 950.0, 970.0)])
            .collect();
        pages[2].push(margin_line_at("Quarterly Digest", 800.0, 820.0));
        mark_cross_page_repeating_text(&mut pages, &frames, false, false);
        let headers: Vec<bool> = pages.iter().map(|page| page[0].is_page_furniture).collect();
        assert_eq!(headers, vec![false, true, true, true, true]);
        assert!(!pages[2][1].is_page_furniture, "the body mention stays body text");
    }

    #[test]
    fn include_headers_keeps_a_header_that_skips_a_page() {
        let page_heights = vec![792.0; 4];
        let build = || -> Vec<Vec<PdfParagraph>> {
            (0..4)
                .map(|index| {
                    let header = if index == 2 {
                        "A different notice"
                    } else {
                        "ACME Report"
                    };
                    vec![make_margin_body(header), make_body_center(&format!("Body {index}"))]
                })
                .collect()
        };

        let mut kept = build();
        mark_cross_page_repeating_text(&mut kept, &band_frames(&page_heights), true, false);
        assert!(
            kept.iter().all(|page| !page[0].is_page_furniture),
            "include_headers must keep a header repeated on most, not every, page"
        );

        let mut stripped = build();
        mark_cross_page_repeating_text(&mut stripped, &band_frames(&page_heights), false, false);
        assert!(
            stripped[1][0].is_page_furniture,
            "the default must still strip the repeated header"
        );
    }

    #[test]
    fn include_footers_keeps_a_footer_that_skips_a_page() {
        let page_heights = vec![792.0; 4];
        let build = || -> Vec<Vec<PdfParagraph>> {
            (0..4)
                .map(|index| {
                    let footer = if index == 2 {
                        "A different notice"
                    } else {
                        "Confidential - internal use"
                    };
                    vec![make_body_center(&format!("Body {index}")), make_margin_footer(footer)]
                })
                .collect()
        };

        let mut kept = build();
        mark_cross_page_repeating_text(&mut kept, &band_frames(&page_heights), false, true);
        assert!(
            kept.iter().all(|page| !page[1].is_page_furniture),
            "include_footers must keep a footer repeated on most, not every, page"
        );

        let mut stripped = build();
        mark_cross_page_repeating_text(&mut stripped, &band_frames(&page_heights), false, false);
        assert!(
            stripped[1][1].is_page_furniture,
            "the default must still strip the repeated footer"
        );
    }

    #[test]
    fn include_headers_keeps_a_repeated_title_across_the_top_margin_edge() {
        let page_heights = vec![842.0; 5];
        let build = || -> Vec<Vec<PdfParagraph>> {
            (0..5)
                .map(|index| {
                    // The baseline sits below the top margin edge (757.8pt) while the top of the
                    // line reaches into the margin, as a 18pt title 86pt from the page top does.
                    let mut title = margin_line_at("Northwind Harbour Limited", 744.0, 760.0);
                    title.heading_level = Some(1);
                    vec![title, make_body_center(&format!("Body {index}"))]
                })
                .collect()
        };

        let mut kept = build();
        mark_cross_page_repeating_text(&mut kept, &band_frames(&page_heights), true, false);
        assert!(
            kept.iter().all(|page| !page[0].is_page_furniture),
            "include_headers keeps a title straddling the top margin edge on every page"
        );
        assert!(
            kept.iter().all(|page| page[0].heading_level == Some(1)),
            "the kept title keeps its heading role"
        );

        let mut stripped = build();
        mark_cross_page_repeating_text(&mut stripped, &band_frames(&page_heights), false, false);
        assert!(!stripped[0][0].is_page_furniture, "the first copy stays");
        assert!(
            stripped[1..].iter().all(|page| page[0].is_page_furniture),
            "the default removes the repeated title copies after the first"
        );
    }

    #[test]
    fn include_footers_keeps_a_repeated_footer_across_the_bottom_margin_edge() {
        let page_heights = vec![792.0; 5];
        let build = || -> Vec<Vec<PdfParagraph>> {
            (0..5)
                .map(|index| {
                    // Bottom edge is 70pt below the bottom margin edge (79.2pt), top reaches above it.
                    let footer = margin_line_at("Confidential internal use", 70.0, 85.0);
                    vec![make_body_center(&format!("Body {index}")), footer]
                })
                .collect()
        };

        let mut kept = build();
        mark_cross_page_repeating_text(&mut kept, &band_frames(&page_heights), false, true);
        assert!(
            kept.iter().all(|page| !page[1].is_page_furniture),
            "include_footers keeps a footer straddling the bottom margin edge on every page"
        );

        let mut stripped = build();
        mark_cross_page_repeating_text(&mut stripped, &band_frames(&page_heights), false, false);
        assert!(!stripped[0][1].is_page_furniture, "the first copy stays");
        assert!(
            stripped[1..].iter().all(|page| page[1].is_page_furniture),
            "the default removes the repeated footer copies after the first"
        );
    }

    /// Create a paragraph with bbox in the body (not margin) area.
    fn make_body_center(text: &str) -> PdfParagraph {
        let mut p = make_paragraph(12.0, 1);
        p.lines[0].segments[0].text = text.to_string();
        p.block_bbox = Some((50.0, 400.0, 300.0, 420.0));
        p
    }

    #[test]
    fn a_repeated_footer_inside_the_ten_percent_band_is_furniture() {
        // The footer's bottom edge is at 60 pt, 7.6% of a 792 pt page. ~keep
        let footer = |text: &str| {
            let mut p = make_margin_footer(text);
            p.block_bbox = Some((50.0, 60.0, 300.0, 72.0));
            p
        };
        let mut pages: Vec<_> = (0..4)
            .map(|_| vec![footer("Page 1 of 10"), make_body_center("Unique content")])
            .collect();
        mark_cross_page_repeating_text(&mut pages, &band_frames(&[792.0; 4]), false, false);
        assert!(pages[1][0].is_page_furniture);
        assert!(!pages[1][1].is_page_furniture);
    }

    #[test]
    fn test_cross_page_repeating_text() {
        let page_heights = vec![792.0; 4];
        let mut pages = vec![
            vec![make_margin_body("Page 1 of 10"), make_body_center("Unique content A")],
            vec![make_margin_body("Page 1 of 10"), make_body_center("Unique content B")],
            vec![make_margin_body("Page 1 of 10"), make_body_center("Unique content C")],
            vec![make_margin_body("Page 1 of 10"), make_body_center("Unique content D")],
        ];
        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);
        assert!(!pages[0][0].is_page_furniture, "first occurrence must not be furniture");
        assert!(pages[1][0].is_page_furniture);
        assert!(pages[2][0].is_page_furniture);
        assert!(pages[3][0].is_page_furniture);
        assert!(!pages[0][1].is_page_furniture);
    }

    #[test]
    fn should_preserve_repeated_vertical_text_and_strip_horizontal_running_text() {
        let mut pages: Vec<_> = (0..5)
            .map(|page| {
                let mut stamp = make_margin_body("Vertical printed stamp");
                stamp.lines[0].segments[0].rotation_degrees = if page % 2 == 0 { 90.0 } else { 270.0 };
                vec![stamp, make_margin_body("Running header"), make_body_center("Body text")]
            })
            .collect();

        mark_cross_page_repeating_text(&mut pages, &band_frames(&[792.0; 5]), false, false);

        for (index, page) in pages.iter().enumerate() {
            assert!(!page[0].is_page_furniture, "vertical stamp on page {index}");
            assert_eq!(
                page[1].is_page_furniture,
                index > 0,
                "horizontal header on page {index}"
            );
        }
    }

    #[test]
    fn test_cross_page_repeating_marks_repeated_headings_as_furniture() {
        let page_heights = vec![792.0; 6];
        let mut pages = vec![];
        for _ in 0..6 {
            let mut h = make_h1(24.0, "Chapter");
            h.heading_level = Some(1);
            h.block_bbox = Some((50.0, 740.0, 300.0, 770.0));
            let mut body = make_paragraph(12.0, 3);
            body.block_bbox = Some((50.0, 400.0, 300.0, 420.0));
            pages.push(vec![h, body]);
        }
        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);
        assert!(!pages[0][0].is_page_furniture, "first occurrence must not be furniture");
        assert!(pages[1][0].is_page_furniture);
        assert!(pages[1][0].heading_level.is_none());
        assert!(pages[5][0].is_page_furniture);
    }

    #[test]
    fn test_cross_page_repeating_keeps_repeated_margin_headings_when_included() {
        // A landscape 595pt frame puts a heading at y = 550..570 inside the top band
        // (top 59.5pt). It is not a repetition key, but include_headers must still keep it.
        let page_heights = vec![595.0; 6];
        let mut pages = vec![];
        for _ in 0..6 {
            let mut h = make_h1(24.0, "Chapter");
            h.block_bbox = Some((50.0, 550.0, 300.0, 570.0));
            let mut body = make_paragraph(12.0, 3);
            body.block_bbox = Some((50.0, 300.0, 300.0, 320.0));
            pages.push(vec![h, body]);
        }
        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), true, false);
        for (index, page) in pages.iter().enumerate() {
            assert!(
                !page[0].is_page_furniture,
                "include_headers keeps the repeated margin heading on page {index}"
            );
            assert_eq!(
                page[0].heading_level,
                Some(1),
                "the heading role survives on page {index}"
            );
        }
    }

    #[test]
    fn test_cross_page_repeating_fuzzy_matches_iso_variants() {
        let page_heights = vec![792.0; 6];
        let mut pages = vec![
            vec![
                make_margin_body("O ISO 2021 All rights reserved"),
                make_body_center("Section content A"),
            ],
            vec![
                make_margin_body("O ISO 2021 All rights reserved"),
                make_body_center("Section content B"),
            ],
            vec![
                make_margin_body("O ISO 2021 All rights reserved"),
                make_body_center("Section content C"),
            ],
            vec![
                make_margin_body("OISO 2021Allrightsreserved"),
                make_body_center("Section content D"),
            ],
            vec![
                make_margin_body("OISO 2021Allrightsreserved"),
                make_body_center("Section content E"),
            ],
            vec![
                make_margin_body("OISO 2021Allrightsreserved"),
                make_body_center("Section content F"),
            ],
        ];
        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);
        assert!(
            !pages[0][0].is_page_furniture,
            "first occurrence of copyright notice must be preserved"
        );
        assert!(
            pages[1][0].is_page_furniture,
            "subsequent even-page copyright variant should be furniture"
        );
        assert!(
            pages[3][0].is_page_furniture,
            "odd-page copyright variant should be furniture"
        );
        assert!(!pages[0][1].is_page_furniture);
        assert!(!pages[3][1].is_page_furniture);
    }

    /// A stamp whose values join in two orders across pages is one repeated line. Each order
    /// alone is on fewer than half of the 13 pages, so only a word-set comparison sees it.
    #[test]
    fn test_cross_page_repeating_text_matches_reordered_words() {
        let page_heights = vec![792.0; 13];
        let forward = "09/17/2012 01/08/2013 1/9/2013 6:25 AM";
        let reversed = "1/9/2013 6:25 AM 09/17/2012 01/08/2013";
        let mut pages: Vec<Vec<PdfParagraph>> = (0..13)
            .map(|i| {
                let stamp = match i {
                    0..=5 => forward,
                    6..=8 => reversed,
                    _ => "09/17/2012",
                };
                vec![make_margin_body(stamp), make_body_center(&format!("Body {i}"))]
            })
            .collect();
        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);

        assert!(!pages[0][0].is_page_furniture, "first occurrence must stay");
        for (i, page) in pages.iter().enumerate().take(9).skip(1) {
            assert!(page[0].is_page_furniture, "page {i} stamp must be furniture");
        }
        for (i, page) in pages.iter().enumerate().skip(9) {
            assert!(
                !page[0].is_page_furniture,
                "page {i} holds a different line and must stay"
            );
        }
        assert!(pages.iter().all(|page| !page[1].is_page_furniture));
    }

    /// A footer that is the exact line on most pages and the same words reordered on page 0 has two
    /// repeating keys with different first pages: the word set is first seen on page 0, the exact
    /// line on page 1. Every page after the first drops it, page 1 included, because the earliest
    /// first page of the keys it matches is page 0.
    #[test]
    fn test_cross_page_repeating_text_first_page_is_the_earliest_of_its_keys() {
        let page_heights = vec![792.0; 4];
        let mut pages: Vec<Vec<PdfParagraph>> = (0..4)
            .map(|i| {
                let stamp = if i == 0 {
                    "2012 Quarterly summary"
                } else {
                    "Quarterly summary 2012"
                };
                vec![make_margin_body(stamp), make_body_center(&format!("Body {i}"))]
            })
            .collect();
        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);

        assert!(!pages[0][0].is_page_furniture, "the first page keeps the footer");
        for (i, page) in pages.iter().enumerate().skip(1) {
            assert!(
                page[0].is_page_furniture,
                "page {i} footer must be furniture: the word set was first seen on page 0"
            );
        }
        assert!(pages.iter().all(|page| !page[1].is_page_furniture));
    }

    /// Two lines that share most words but not all are two lines: their page counts must not add.
    #[test]
    fn test_cross_page_repeating_text_keeps_lines_with_different_word_sets() {
        let page_heights = vec![792.0; 13];
        let mut pages: Vec<Vec<PdfParagraph>> = (0..13)
            .map(|i| {
                let stamp = match i {
                    0..=5 => "Annual report 2012 final draft",
                    6..=11 => "final draft annual report 2013",
                    _ => "Unique footer",
                };
                vec![make_margin_body(stamp), make_body_center(&format!("Body {i}"))]
            })
            .collect();
        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);

        for (i, page) in pages.iter().enumerate() {
            assert!(
                !page[0].is_page_furniture,
                "page {i}: neither line is on more than half the pages"
            );
        }
    }

    /// A block of labelled figures at the foot of each page, with other figures on each page (#5157).
    #[test]
    fn figures_under_labels_repeated_on_each_page_stay() {
        let page_heights = vec![792.0_f32; 6];
        let mut pages: Vec<Vec<PdfParagraph>> = (0..6)
            .map(|page| {
                let (counted, present) = (102 + 37 * page, 107 + 37 * page);
                vec![make_margin_body(&format!(
                    "Households counted {counted} Volunteers present {present}"
                ))]
            })
            .collect();
        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);
        assert!(pages.iter().flatten().all(|para| !para.is_page_furniture));
    }

    #[test]
    fn a_running_line_with_a_counter_and_a_fixed_number_is_still_removed() {
        let page_heights = vec![792.0_f32; 6];
        let mut pages: Vec<Vec<PdfParagraph>> = (0..6)
            .map(|page| {
                vec![make_margin_body(&format!(
                    "Survey report 2024 sheet {} of the district",
                    12 + page
                ))]
            })
            .collect();
        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);
        assert!(!pages[0][0].is_page_furniture, "the first one stays");
        assert!(pages[1..].iter().flatten().all(|para| para.is_page_furniture));
    }

    /// 2026-14578 prints `NNNNN Federal Register / Vol. 91 ...` atop every page, its page number
    /// on alternate sides, and a `VerDate ... Frm 000NN` slug at the foot with a per-page frame
    /// number: no two pages carry the same characters, so exact and word-set keys never repeat.
    #[test]
    fn test_cross_page_repeating_text_masks_per_page_counters() {
        let page_heights = vec![792.0; 6];
        let mut pages: Vec<Vec<PdfParagraph>> = (0..6)
            .map(|i| {
                let folio = 45207 + i;
                let header = if i % 2 == 0 {
                    format!("Federal Register / Vol. 91, No. 137 / Rules and Regulations {folio}")
                } else {
                    format!("{folio} Federal Register / Vol. 91, No. 137 / Rules and Regulations")
                };
                let mut slug = make_margin_body(&format!("VerDate Sep<11>2014 Jkt 268001 Frm {:05} Fmt 4700", 21 + i));
                slug.block_bbox = Some((50.0, 20.0, 300.0, 30.0));
                vec![make_margin_body(&header), make_body_center(&format!("Body {i}")), slug]
            })
            .collect();

        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);

        assert!(!pages[0][0].is_page_furniture, "the first running head stays");
        assert!(!pages[0][2].is_page_furniture, "the first slug stays");
        for (i, page) in pages.iter().enumerate().skip(1) {
            assert!(page[0].is_page_furniture, "page {i} running head must be furniture");
            assert!(page[2].is_page_furniture, "page {i} slug must be furniture");
            assert!(!page[1].is_page_furniture);
        }
    }

    /// medium.pdf's running head takes its `Page N of 7` counter into the same line on some
    /// pages and leaves it a line of its own on others; neither form alone is on more than
    /// half the pages.
    #[test]
    fn test_cross_page_repeating_text_drops_a_joined_page_counter() {
        let page_heights = vec![792.0; 7];
        let head = "Alestig et al. BMC Infectious Diseases 2011, 11:124";
        let url = "http://www.biomedcentral.com/1471-2334/11/124";
        let mut pages: Vec<Vec<PdfParagraph>> = (0..7)
            .map(|i| {
                let running = if [2, 3, 6].contains(&i) {
                    format!("{head} Page {} of 7 {url}", i + 1)
                } else {
                    format!("{head} {url}")
                };
                vec![make_margin_body(&running), make_body_center(&format!("Body {i}"))]
            })
            .collect();

        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);

        assert!(!pages[0][0].is_page_furniture, "the first running head stays");
        for (i, page) in pages.iter().enumerate().skip(1) {
            assert!(page[0].is_page_furniture, "page {i} running head must be furniture");
            assert!(!page[1].is_page_furniture);
        }
    }

    /// Masking digits must not merge lines that are mostly numbers: a row of figures or a
    /// numbered marker in a margin keeps too few letters to identify a running line.
    #[test]
    fn test_cross_page_repeating_text_keeps_numeric_margin_rows() {
        let page_heights = vec![792.0; 6];
        let mut pages: Vec<Vec<PdfParagraph>> = (0..6)
            .map(|i| {
                let mut marker = make_margin_body(&format!("{}. Item {}", i + 1, i + 1));
                marker.block_bbox = Some((50.0, 20.0, 300.0, 30.0));
                vec![
                    make_margin_body(&format!("Total: {} {} {}", 100 + i, 200 + i, 300 + i)),
                    make_body_center(&format!("Body {i}")),
                    marker,
                ]
            })
            .collect();

        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);

        assert!(
            pages.iter().flatten().all(|paragraph| !paragraph.is_page_furniture),
            "rows that differ only in their numbers and carry few letters are content"
        );
    }

    #[test]
    fn test_cross_page_repeating_text_keeps_lines_with_varying_figures() {
        for figures in [
            ["1,234.56", "2,981.10", "3,400.00", "3,512.75"],
            ["1234", "2981", "3400", "3512"],
        ] {
            let mut pages: Vec<Vec<PdfParagraph>> = figures
                .iter()
                .enumerate()
                .map(|(i, figure)| {
                    vec![
                        make_margin_body(&format!("Balance carried forward: {figure}")),
                        make_body_center(&format!("Body {i}")),
                    ]
                })
                .collect();

            mark_cross_page_repeating_text(&mut pages, &band_frames(&[792.0; 4]), false, false);

            assert!(
                pages.iter().flatten().all(|paragraph| !paragraph.is_page_furniture),
                "{figures:?}"
            );
        }
    }

    #[test]
    fn test_layout_text_bold_heading_font_promoted() {
        let heading_map = vec![(16.0, Some(2)), (12.0, None)];
        let mut para = make_paragraph(16.0, 3);
        para.is_bold = true;
        para.layout_class = Some(super::super::types::LayoutHintClass::Text);
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(2));
    }

    #[test]
    fn test_layout_text_non_bold_heading_font_not_promoted() {
        let heading_map = vec![(16.0, Some(2)), (12.0, None)];
        let mut para = make_paragraph(16.0, 3);
        para.layout_class = Some(super::super::types::LayoutHintClass::Text);
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_layout_text_bold_body_font_not_promoted_pass1() {
        let heading_map = vec![(16.0, Some(2)), (12.0, None)];
        let mut para = make_paragraph(12.0, 3);
        para.is_bold = true;
        para.layout_class = Some(super::super::types::LayoutHintClass::Text);
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_layout_text_bold_larger_font_promoted_pass2() {
        let heading_map = vec![(12.0, None)];
        let mut para = make_paragraph(14.0, 3);
        para.is_bold = true;
        para.layout_class = Some(super::super::types::LayoutHintClass::Text);
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(3));
    }

    #[test]
    fn test_layout_text_bold_much_larger_font_promoted_h2() {
        let heading_map = vec![(12.0, None)];
        let mut para = make_paragraph(15.0, 3);
        para.is_bold = true;
        para.layout_class = Some(super::super::types::LayoutHintClass::Text);
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(2));
    }

    #[test]
    fn test_infer_bold_heading_level_large_ratio_h2() {
        assert_eq!(infer_bold_heading_level(15.0, 12.0, "Methods"), 2);
    }

    #[test]
    fn test_infer_bold_heading_level_body_size_h3() {
        assert_eq!(infer_bold_heading_level(12.0, 12.0, "Methods"), 3);
    }

    #[test]
    fn test_infer_bold_heading_level_numbered_section() {
        assert_eq!(infer_bold_heading_level(12.0, 12.0, "3 Processing pipeline"), 2);
        assert_eq!(infer_bold_heading_level(12.0, 12.0, "3.2 AI models"), 3);
        assert_eq!(infer_bold_heading_level(12.0, 12.0, "3.2.1 Details"), 4);
    }

    #[test]
    fn test_infer_section_level_numeric() {
        assert_eq!(infer_section_level("1 Introduction"), 2);
        assert_eq!(infer_section_level("3.2 AI models"), 3);
        assert_eq!(infer_section_level("3.2.1 Details"), 4);
    }

    #[test]
    fn test_infer_section_level_roman() {
        assert_eq!(infer_section_level("I. INTRODUCTION"), 2);
        assert_eq!(infer_section_level("IV RESULTS"), 2);
    }

    #[test]
    fn test_infer_section_level_alpha() {
        assert_eq!(infer_section_level("A. Proofs"), 2);
        assert_eq!(infer_section_level("A.1 Sub-section"), 3);
    }

    #[test]
    fn test_infer_section_level_no_number() {
        assert_eq!(infer_section_level("Layout Analysis Model"), 2);
    }

    #[test]
    fn structure_sal_annotations_are_not_headings() {
        for annotation in [
            "__in",
            "__in_opt",
            "__out",
            "__out_opt",
            "__inout",
            "__inout_bcount_full(n)",
            "__deref__out_bcount(n)",
        ] {
            let mut para = make_text_paragraph(12.0, annotation, false);
            para.heading_level = Some(3);
            demote_structure_annotation_headings(std::slice::from_mut(&mut para));
            assert_eq!(para.heading_level, None, "annotation {annotation} remained a heading");
        }
    }

    #[test]
    fn structure_identifier_headings_are_preserved() {
        for identifier in ["__init__", "__input", "__in_section", "API_V2"] {
            let mut para = make_text_paragraph(18.0, identifier, true);
            para.heading_level = Some(2);
            demote_structure_annotation_headings(std::slice::from_mut(&mut para));
            assert_eq!(para.heading_level, Some(2), "identifier {identifier} was demoted");
        }
    }

    #[test]
    fn structure_sal_heading_with_strong_layout_evidence_is_preserved() {
        let mut para = make_text_paragraph(18.0, "__in", true);
        para.heading_level = Some(2);
        para.layout_class = Some(LayoutHintClass::SectionHeader);
        demote_structure_annotation_headings(std::slice::from_mut(&mut para));
        assert_eq!(para.heading_level, Some(2));
    }

    #[test]
    fn structure_sal_code_block_is_preserved() {
        let mut para = make_text_paragraph(12.0, "__out", false);
        para.heading_level = Some(3);
        para.is_code_block = true;
        demote_structure_annotation_headings(std::slice::from_mut(&mut para));
        assert_eq!(para.heading_level, Some(3));
    }

    /// Helper to create a paragraph with specific text.
    fn make_text_paragraph(font_size: f32, text: &str, is_bold: bool) -> PdfParagraph {
        let segments = vec![SegmentData {
            vertical_writing: false,
            text: text.to_string(),
            x: 0.0,
            y: 700.0,
            width: 200.0,
            height: font_size,
            font_size,
            is_bold,
            is_italic: false,
            is_monospace: false,
            baseline_y: 700.0,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            text_style: None,
            inferred_space_offsets: Vec::new(),
        }];
        let lines = vec![super::super::types::PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(700.0),
            dominant_font_size: font_size,
            is_bold,
            is_monospace: false,
            end: Default::default(),
        }];
        let word_count = PdfParagraph::compute_word_count("", &lines);

        PdfParagraph {
            text: String::new(),
            lines,
            dominant_font_size: font_size,
            heading_level: None,
            is_bold,
            is_list_item: false,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: None,
            word_count,
        }
    }

    fn paragraph_at_indent(text: &str, left: f32) -> PdfParagraph {
        let mut paragraph = make_text_paragraph(12.0, text, false);
        paragraph.block_bbox = Some((left, 0.0, left + 200.0, 12.0));
        paragraph
    }

    #[test]
    fn indentation_does_not_promote_author_byline() {
        let mut paragraphs = vec![
            paragraph_at_indent("Header", 0.0),
            paragraph_at_indent("O. Sanni, A.P.I. Popoola / Data in Brief", 20.0),
            paragraph_at_indent("Footer", 0.0),
        ];

        detect_indentation_based_lists(&mut paragraphs);

        assert!(!paragraphs[1].is_list_item);
    }

    #[test]
    fn indentation_does_not_promote_numeric_continuations() {
        let mut paragraphs = vec![
            paragraph_at_indent("Header", 0.0),
            paragraph_at_indent("457", 20.0),
            paragraph_at_indent("8 show the remaining figures", 20.0),
            paragraph_at_indent("Footer", 0.0),
        ];

        detect_indentation_based_lists(&mut paragraphs);

        assert!(!paragraphs[1].is_list_item);
        assert!(!paragraphs[2].is_list_item);
    }

    #[test]
    fn numeric_prose_continuation_gate_is_narrow() {
        assert!(is_numeric_prose_continuation("457"));
        assert!(is_numeric_prose_continuation("8 show the remaining figures"));
        assert!(!is_numeric_prose_continuation("8 Results"));
        assert!(!is_numeric_prose_continuation("first item"));
    }

    #[test]
    fn test_section_numbering_promotes_non_bold_heading() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "3 Processing pipeline", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(2));
    }

    #[test]
    fn test_section_numbering_blocked_by_layout_text() {
        let heading_map = vec![(12.0, None)];
        let mut para = make_text_paragraph(12.0, "3 Processing pipeline", false);
        para.layout_class = Some(super::super::types::LayoutHintClass::Text);
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_section_numbering_promotes_bold_at_body_size() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "3 Processing pipeline", true)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(2));
    }

    #[test]
    fn test_section_numbering_subsection_bold() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "3.2 AI models", true)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(3));
    }

    #[test]
    fn test_bold_heading_with_heading_cluster_keeps_cluster_level() {
        let heading_map = vec![(18.0, Some(1)), (12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(18.0, "Title", true)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(1));
    }

    #[test]
    fn test_formula_detection_math_symbols() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "∑ x∈S f(x) ≤ ∞", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert!(paragraphs[0].is_formula, "should detect formula with math symbols");
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_formula_detection_greek_letters() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "α + β = γ", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert!(paragraphs[0].is_formula, "should detect formula with Greek letters");
    }

    #[test]
    fn test_formula_detection_not_regular_text() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(
            12.0,
            "This is a normal paragraph with regular text.",
            false,
        )];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert!(!paragraphs[0].is_formula, "normal text should not be a formula");
    }

    #[test]
    fn test_formula_detection_skips_headings() {
        let heading_map = vec![(18.0, Some(1)), (12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(18.0, "∑ Results", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(1));
    }

    #[test]
    fn test_formula_detection_ascii_operators() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "a2 + 8 = 12", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert!(paragraphs[0].is_formula, "ASCII equation should be a formula");
    }

    #[test]
    fn classify_formula_paragraphs_keeps_prose_with_symbols_a_paragraph() {
        let mut paragraphs = vec![make_text_paragraph(12.0, "We use x = y + z^2 here.", false)];
        classify_formula_paragraphs(&mut paragraphs);
        assert!(
            !paragraphs[0].is_formula,
            "a sentence carrying symbols is prose, so inline math can annotate it"
        );
    }

    #[test]
    fn classify_formula_paragraphs_keeps_number_records_and_equation_fragments_paragraphs() {
        for text in [
            "2.078075267D+04 2.859351226D+00 1.901912370D+00 7.301045660D-03-9.139769870D-06",
            "=4.0",
            "ED, L=6 ED, L=8 QMC, L=6 QMC, L=8",
        ] {
            let mut paragraphs = vec![make_text_paragraph(12.0, text, false)];
            classify_formula_paragraphs(&mut paragraphs);
            assert!(!paragraphs[0].is_formula, "{text} has no relation joining two operands");
        }
    }

    #[test]
    fn classify_formula_paragraphs_keeps_side_by_side_assignments_a_paragraph() {
        for text in [
            "w0 = 2b7e1516 w1 = 28aed2a6 w2 = abf71588 w3 = 09cf4f3c",
            "w3 = 809079e5 w4 = 62f8ead2 w5 = 522c6b7b",
            "x = ab y = cd",
        ] {
            let mut paragraphs = vec![make_text_paragraph(12.0, text, false)];
            classify_formula_paragraphs(&mut paragraphs);
            assert!(!paragraphs[0].is_formula, "{text} is a row of values, not one equation");
        }
        for text in ["a = b = c", "x = 1, y = 2", "a = b + c = d", "a = b +c = d"] {
            let mut paragraphs = vec![make_text_paragraph(12.0, text, false)];
            classify_formula_paragraphs(&mut paragraphs);
            assert!(paragraphs[0].is_formula, "{text} chains its relations");
        }
    }

    #[test]
    fn classify_formula_paragraphs_marks_equations_with_symbol_operands() {
        for text in [
            "xy = z",
            "A = \u{221E}",
            "E = mc^2",
            "lim x \u{2192} \u{221E}",
            "A \u{222A} B = C",
            "\u{2211} x\u{2208}S f(x) \u{2264} \u{221E}",
        ] {
            let mut paragraphs = vec![make_text_paragraph(12.0, text, false)];
            classify_formula_paragraphs(&mut paragraphs);
            assert!(paragraphs[0].is_formula, "{text} is an equation line");
        }
    }

    #[test]
    fn classify_paragraphs_applies_the_same_relation_gate_as_the_heuristic_path() {
        let heading_map = vec![(12.0, None)];
        let mut equation = vec![make_text_paragraph(12.0, "E = mc^2", false)];
        classify_paragraphs(&mut equation, &heading_map);
        assert!(equation[0].is_formula);
        let mut fragment = vec![make_text_paragraph(12.0, "=4.0 \u{00B1}", false)];
        classify_paragraphs(&mut fragment, &heading_map);
        assert!(
            !fragment[0].is_formula,
            "a relation with no left operand is not an equation line"
        );
    }

    #[test]
    fn classify_formula_paragraphs_marks_a_standalone_equation() {
        let mut paragraphs = vec![make_text_paragraph(12.0, "x = y + z^2", false)];
        classify_formula_paragraphs(&mut paragraphs);
        assert!(paragraphs[0].is_formula, "an equation line is display math");
    }

    #[test]
    fn classify_formula_paragraphs_keeps_standard_function_equations_display_math() {
        let mut equations = vec![make_text_paragraph(12.0, "sqrt(x) = y^2 + 1", false)];
        classify_formula_paragraphs(&mut equations);
        assert!(
            equations[0].is_formula,
            "a standalone equation over a named function is display math"
        );
        let mut prose = vec![make_text_paragraph(12.0, "We use x = y + z^2 here.", false)];
        classify_formula_paragraphs(&mut prose);
        assert!(!prose[0].is_formula, "a sentence carrying symbols stays a paragraph");
    }

    #[test]
    fn test_formula_detection_superscript_exponent() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "a\u{00B2} + 8 = 12", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert!(
            paragraphs[0].is_formula,
            "superscript exponent equation should be a formula"
        );
    }

    #[test]
    fn test_formula_detection_prose_with_equals_not_flagged() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(
            12.0,
            "The default setting is size = large for all new documents created here.",
            false,
        )];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert!(!paragraphs[0].is_formula, "prose with a single = must stay prose");
    }

    #[test]
    fn test_formula_detection_high_density() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "x→y", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert!(
            paragraphs[0].is_formula,
            "high density of math chars should trigger formula"
        );
    }

    #[test]
    fn test_is_math_character() {
        assert!(is_math_character('∑'));
        assert!(is_math_character('∫'));
        assert!(is_math_character('α'));
        assert!(is_math_character('Ω'));
        assert!(is_math_character('≤'));
        assert!(is_math_character('∞'));
        assert!(!is_math_character('a'));
        assert!(!is_math_character('1'));
        // '+', '=' and '^' are math characters: `a2 + 8 = 12` must classify as a
        // formula (test_formula_detection_ascii_operators). ~keep
        assert!(is_math_character('+'));
        assert!(is_math_character('='));
        assert!(is_math_character('^'));
    }

    #[test]
    fn test_is_greek_letter() {
        assert!(is_greek_letter('α'));
        assert!(is_greek_letter('ω'));
        assert!(is_greek_letter('Α'));
        assert!(is_greek_letter('Ω'));
        assert!(!is_greek_letter('a'));
        assert!(!is_greek_letter('Z'));
    }

    #[test]
    fn a_line_of_formula_glyphs_reads_as_a_math_fragment() {
        // nist-sp800-22r1a p81 and nasa-naca-report-1135 p8: display-formula pieces set above
        // the body size.
        for text in [
            "\u{2211} logC i",
            "\u{3a6} =",
            "\u{2212} \u{3a6}",
            "( m) =( \u{3b5}i",
            "M,2+ 5",
        ] {
            assert!(reads_as_math_fragment(text), "{text:?} is a formula piece");
        }
    }

    #[test]
    fn a_heading_does_not_read_as_a_math_fragment() {
        for text in [
            "3.12 Approximate Entropy Test",
            "Introduction",
            "2025",
            "C++ Programming",
            "Results for n \u{2265} 10",
            "Appendix A",
        ] {
            assert!(!reads_as_math_fragment(text), "{text:?} is a heading");
        }
    }

    #[test]
    fn test_rescue_pass_promotes_large_font_short_paragraph() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(15.0, "Results and Discussion", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(3));
    }

    #[test]
    fn test_rescue_pass_h1_for_very_large_font() {
        let heading_map = vec![(10.0, None)];
        let mut paragraphs = vec![make_text_paragraph(17.0, "Document Title", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(1));
    }

    #[test]
    fn test_rescue_pass_h3_for_slightly_larger_font() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(13.0, "Methods", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, Some(3));
    }

    #[test]
    fn test_rescue_pass_skips_long_paragraphs() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(
            15.0,
            "This is a very long paragraph that has way too many words",
            false,
        )];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_rescue_pass_skips_period_ending() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(15.0, "Some text here.", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_rescue_pass_skips_list_items() {
        let heading_map = vec![(12.0, None)];
        let mut para = make_text_paragraph(15.0, "Item One", false);
        para.is_list_item = true;
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_rescue_pass_skips_body_font_size() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "Methods", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(paragraphs[0].heading_level, None);
    }

    #[test]
    fn test_rescue_pass_skips_lowercase_start() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(15.0, "is necessary to address", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level, None,
            "lowercase-starting fragment should not be promoted"
        );
    }

    #[test]
    fn test_rescue_pass_skips_continuation_word_the() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(15.0, "The unsafe condition", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level, None,
            "continuation word 'The' should not be promoted"
        );
    }

    #[test]
    fn test_rescue_pass_skips_continuation_word_and() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(15.0, "And furthermore", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level, None,
            "continuation word 'And' should not be promoted"
        );
    }

    #[test]
    fn test_rescue_pass_allows_proper_heading() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(15.0, "Results and Discussion", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level,
            Some(3),
            "proper heading should still be promoted"
        );
    }

    #[test]
    fn test_demote_continuation_heading_after_unterminated_paragraph() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![
            make_text_paragraph(12.0, "the regulation requires that all operators", false),
            make_text_paragraph(15.0, "Safety Procedures", false),
        ];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[1].heading_level, None,
            "heading after unterminated paragraph should be demoted"
        );
    }

    #[test]
    fn test_keep_heading_after_terminated_paragraph() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![
            make_text_paragraph(12.0, "The previous section covered the basics.", false),
            make_text_paragraph(15.0, "Safety Procedures", false),
        ];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[1].heading_level,
            Some(3),
            "heading after terminated paragraph should stay"
        );
    }

    #[test]
    fn test_keep_heading_after_another_heading() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![
            make_text_paragraph(15.0, "Chapter One", false),
            make_text_paragraph(14.0, "Introduction", false),
        ];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert!(
            paragraphs[0].heading_level.is_some(),
            "first heading should be promoted"
        );
        assert!(
            paragraphs[1].heading_level.is_some(),
            "heading after heading should not be demoted by continuation check"
        );
    }

    #[test]
    fn test_starts_with_lowercase_or_continuation() {
        assert!(starts_with_lowercase_or_continuation("is necessary"));
        assert!(starts_with_lowercase_or_continuation("the quick fox"));
        assert!(starts_with_lowercase_or_continuation("The quick fox"));
        assert!(starts_with_lowercase_or_continuation("And furthermore"));
        assert!(starts_with_lowercase_or_continuation("But however"));
        assert!(starts_with_lowercase_or_continuation("Which means"));
        assert!(!starts_with_lowercase_or_continuation("Results"));
        assert!(!starts_with_lowercase_or_continuation("Safety Procedures"));
        assert!(!starts_with_lowercase_or_continuation("3 Methods"));
    }

    /// A 2-paragraph document is too sparse for the "no heading anywhere"
    /// fallback to trust a font-size difference: a larger opening line in a
    /// tiny document is as likely to be display prose (see `hello_structure.pdf`,
    /// `issue-987-test.pdf`) as an actual title. This replaces the previous
    /// `test_refine_promotes_first_largest_font_paragraph_to_h1`, which asserted
    /// promotion for this same 2-paragraph shape; that assertion encoded the
    /// over-promotion bug this sparsity gate fixes.
    #[test]
    fn test_refine_does_not_promote_sparse_two_paragraph_doc() {
        let mut pages = vec![vec![
            make_text_paragraph(18.0, "Annual Report", false),
            make_text_paragraph(12.0, "Some body text here for the document", false),
        ]];
        refine_heading_hierarchy(&mut pages);
        assert_eq!(
            pages[0][0].heading_level, None,
            "a 2-paragraph document must not force-promote its larger first line to h1"
        );
    }

    /// At and above the sparsity floor, a first paragraph that is both the
    /// largest font on the page and meaningfully larger than the rest of the
    /// document's text is still promoted to h1.
    #[test]
    fn test_refine_promotes_first_largest_font_paragraph_to_h1_at_floor() {
        let mut pages = vec![vec![
            make_text_paragraph(18.0, "Annual Report", false),
            make_text_paragraph(12.0, "Some body text here for the document", false),
            make_text_paragraph(12.0, "More body text in a second paragraph", false),
            make_text_paragraph(12.0, "Yet another paragraph of body text", false),
            make_text_paragraph(12.0, "A final paragraph rounding out the document", false),
        ]];
        refine_heading_hierarchy(&mut pages);
        assert_eq!(
            pages[0][0].heading_level,
            Some(1),
            "at the sparsity floor a clearly larger title line must still be promoted"
        );
    }

    fn heading_at(text: &str, level: u8) -> PdfParagraph {
        let mut paragraph = make_text_paragraph(12.0, text, true);
        paragraph.heading_level = Some(level);
        paragraph
    }

    fn heading_levels(pages: &[Vec<PdfParagraph>]) -> Vec<Option<u8>> {
        pages
            .iter()
            .flatten()
            .map(|paragraph| paragraph.heading_level)
            .collect()
    }

    #[test]
    fn section_number_depth_reads_arabic_and_letter_led_numbering_only() {
        assert_eq!(section_number_depth("2 Data"), Some(1));
        assert_eq!(section_number_depth("1. INTRODUCTION"), Some(1));
        assert_eq!(section_number_depth("2.1 Data description"), Some(2));
        assert_eq!(section_number_depth("2.1.1 Introduction to RL"), Some(3));
        assert_eq!(section_number_depth("A.1 Proof of Theorem 2"), Some(2));
        assert_eq!(section_number_depth("A quick example"), None);
        assert_eq!(section_number_depth("2026 Annual Report"), None);
        assert_eq!(section_number_depth("101. Definitions"), Some(1));
        assert_eq!(section_number_depth("229.2 Scope"), Some(2));
        assert_eq!(section_number_depth("3.5 = x"), None);
        assert_eq!(section_number_depth("Introduction"), None);
    }

    /// 2310.02163 set `2.1` subsections in the `2` sections' tier and 1710.02091 put its
    /// top-level sections (and its unnumbered back matter) at H1; the reference levels
    /// follow the numbering depth below the title.
    #[test]
    fn numbered_headings_take_their_level_from_section_number_depth() {
        let mut pages = vec![
            vec![heading_at("A spatial model for extreme precipitation", 1)],
            vec![
                heading_at("1 Introduction", 1),
                heading_at("2 Data", 1),
                heading_at("2.1 Data description", 2),
                heading_at("2.1.1 Station records", 2),
            ],
            vec![
                heading_at("3 Model", 1),
                make_text_paragraph(12.0, "Ordinary body text stays body text.", false),
                heading_at("Acknowledgements", 1),
                heading_at("References", 1),
            ],
        ];

        level_numbered_headings_by_depth(&mut pages);

        assert_eq!(
            heading_levels(&pages),
            [
                Some(1),
                Some(2),
                Some(2),
                Some(3),
                Some(4),
                Some(2),
                None,
                Some(2),
                Some(2)
            ]
        );
    }

    #[test]
    fn numbering_depth_needs_three_top_level_numbered_headings() {
        let mut pages = vec![vec![
            heading_at("Document title", 1),
            heading_at("1 Overview", 1),
            heading_at("2.1 Detail", 2),
            heading_at("References", 1),
        ]];

        level_numbered_headings_by_depth(&mut pages);

        assert_eq!(
            heading_levels(&pages),
            [Some(1), Some(1), Some(2), Some(1)],
            "one top-level numbered heading is no numbering scheme"
        );
    }

    #[test]
    fn numbering_depth_keeps_unnumbered_headings_off_the_former_top_level() {
        let mut pages = vec![vec![
            heading_at("Title", 1),
            heading_at("1 Introduction", 2),
            heading_at("Related questions", 3),
            heading_at("2 Method", 2),
            heading_at("2.1 Setup", 2),
            heading_at("3 Results", 2),
            heading_at("References", 1),
        ]];

        level_numbered_headings_by_depth(&mut pages);

        assert_eq!(
            heading_levels(&pages),
            [Some(1), Some(2), Some(3), Some(2), Some(3), Some(2), Some(1)],
            "with top-level sections already at H2 only numbered headings move"
        );
    }

    fn outline_list_item(text: &str, italic: bool, bold: bool) -> PdfParagraph {
        let mut paragraph = make_text_paragraph(12.0, text, bold);
        for segment in paragraph.lines.iter_mut().flat_map(|line| line.segments.iter_mut()) {
            segment.is_italic = italic;
        }
        paragraph.is_list_item = true;
        paragraph
    }

    fn body(text: &str) -> PdfParagraph {
        make_text_paragraph(12.0, text, false)
    }

    fn list_flags(pages: &[Vec<PdfParagraph>]) -> Vec<bool> {
        pages.iter().flatten().map(|paragraph| paragraph.is_list_item).collect()
    }

    #[test]
    fn outline_enumerator_reads_roman_sections_and_lettered_subsections() {
        assert_eq!(
            outline_enumerator("IV. Proposed Action"),
            Some(OutlineEnumerator::Roman)
        );
        assert_eq!(outline_enumerator("I. Background"), Some(OutlineEnumerator::Roman));
        assert_eq!(outline_enumerator("XVIII) Scope"), Some(OutlineEnumerator::Roman));
        assert_eq!(outline_enumerator("B. Motor Vehicle"), Some(OutlineEnumerator::Letter));
        assert_eq!(
            outline_enumerator("C. Existing Approved Budgets"),
            Some(OutlineEnumerator::Letter)
        );
        assert_eq!(outline_enumerator("B. lower-case remainder"), None);
        assert_eq!(outline_enumerator("U.S. Government"), None);
        assert_eq!(outline_enumerator("AGENCY: Environmental Protection Agency"), None);
        assert_eq!(outline_enumerator("CO2 emissions"), None);
        assert_eq!(outline_enumerator("1. Introduction"), None);
    }

    /// 2026-13845: bold body-size roman sections promoted at H3, italic lettered
    /// subsections left as list items.
    #[test]
    fn roman_outline_puts_sections_at_h2_and_promotes_italic_lettered_subsections_to_h3() {
        let mut pages = vec![
            vec![
                heading_at("I. Background", 3),
                outline_list_item("A. Standard and Geographic Area Applicable to This Action", true, false),
                body("The EPA approved the budgets in an earlier action."),
                outline_list_item(
                    "B. Motor Vehicle Emissions Budgets and Transportation Conformity",
                    true,
                    false,
                ),
            ],
            vec![
                heading_at("II. Clean Air Act Procedural and Administrative Requirements", 3),
                heading_at("III. Revised Motor Vehicle Emissions Budgets", 3),
                outline_list_item("A. Review of Revised Budgets", true, false),
            ],
        ];

        level_outline_enumerated_headings(&mut pages, Some(12.0));

        assert_eq!(
            heading_levels(&pages),
            [Some(2), Some(3), None, Some(3), Some(2), Some(2), Some(3)]
        );
        assert_eq!(list_flags(&pages), [false; 7]);
    }

    #[test]
    fn roman_outline_keeps_upright_and_sentence_lettered_items_as_list_items() {
        let mut pages = vec![vec![
            heading_at("I. Background", 3),
            outline_list_item("A. Standard and Geographic Area", false, false),
            outline_list_item("B. The applicant files the form.", true, false),
            heading_at("II. Requirements", 3),
            heading_at("III. Revised Budgets", 3),
        ]];

        level_outline_enumerated_headings(&mut pages, Some(12.0));

        assert_eq!(heading_levels(&pages), [Some(2), None, None, Some(2), Some(2)]);
        assert_eq!(list_flags(&pages), [false, true, true, false, false]);
    }

    #[test]
    fn emphasized_lettered_items_stay_list_items_without_a_numbered_outline() {
        let mut pages = vec![vec![
            heading_at("I. Background", 3),
            outline_list_item("A. Standard and Geographic Area", true, false),
            heading_at("II. Requirements", 3),
        ]];

        level_outline_enumerated_headings(&mut pages, Some(12.0));

        assert_eq!(
            heading_levels(&pages),
            [Some(3), None, Some(3)],
            "two roman headings are no outline"
        );
        assert_eq!(list_flags(&pages), [false, true, false]);
    }

    /// 1509.07624 and 2305.09790 set appendix titles (`A. Matrix entries`) as bold
    /// lettered lines after their numbered sections and references.
    #[test]
    fn bold_lettered_appendix_after_numbered_sections_is_a_top_level_heading() {
        let mut pages = vec![vec![
            heading_at("1 Introduction", 2),
            heading_at("2 Method", 2),
            outline_list_item("A. Sampling details", false, true),
            heading_at("3 Results", 2),
            heading_at("References", 2),
            outline_list_item("A. Matrix entries", false, true),
            outline_list_item("B. Dirac notation", false, true),
        ]];

        level_outline_enumerated_headings(&mut pages, Some(12.0));

        assert_eq!(
            heading_levels(&pages),
            [Some(2), Some(2), Some(3), Some(2), Some(2), Some(2), Some(2)]
        );
    }

    #[test]
    fn refine_heading_hierarchy_should_promote_single_leading_h2_to_h1() {
        let mut heading = make_text_paragraph(24.0, "Hello World", false);
        heading.heading_level = Some(2);
        let body = make_text_paragraph(12.0, "I'll be back shortly!", false);
        let mut pages = vec![vec![heading, body]];

        refine_heading_hierarchy(&mut pages);

        assert_eq!(pages[0][0].heading_level, Some(1));
    }

    #[test]
    fn refine_heading_hierarchy_should_preserve_repeated_cross_page_h2_tier() {
        let mut first_heading = make_text_paragraph(24.0, "Hello World", false);
        first_heading.heading_level = Some(2);
        let mut second_heading = make_text_paragraph(24.0, "Goodbye Cruel World...", false);
        second_heading.heading_level = Some(2);
        let mut pages = vec![
            vec![first_heading, make_text_paragraph(12.0, "First page body text.", false)],
            vec![
                second_heading,
                make_text_paragraph(12.0, "Second page body text.", false),
            ],
        ];

        refine_heading_hierarchy(&mut pages);

        assert_eq!(
            [pages[0][0].heading_level, pages[1][0].heading_level],
            [Some(2), Some(2)]
        );
    }

    #[test]
    fn test_refine_preserves_changelog_h2_and_promotes_adjacent_version_to_h3() {
        let mut title = make_text_paragraph(24.0, "Project Guide", false);
        title.heading_level = Some(1);
        let mut changelog = make_text_paragraph(16.0, "Recent Change Log", false);
        changelog.heading_level = Some(2);
        changelog.block_bbox = Some((50.0, 700.0, 210.0, 718.0));
        let mut version = make_text_paragraph(12.0, "v0.9.1", true);
        version.block_bbox = Some((50.5, 680.0, 105.0, 692.0));
        let body = make_text_paragraph(12.0, "Maintenance details follow.", true);
        let mut pages = vec![vec![title, changelog, version, body]];

        refine_heading_hierarchy(&mut pages);

        assert_eq!(pages[0][1].heading_level, Some(2));
        assert_eq!(pages[0][2].heading_level, Some(3));
        assert_eq!(pages[0][3].heading_level, None);
    }

    #[test]
    fn test_refine_splits_combined_changelog_and_version_heading() {
        let mut title = make_text_paragraph(24.0, "Project Guide", false);
        title.heading_level = Some(1);
        let mut combined = make_text_paragraph(16.0, "Recent Change Log v0.9.1", true);
        combined.text = "Recent Change Log v0.9.1".to_string();
        combined.block_bbox = Some((50.0, 664.0, 210.0, 696.0));
        let mut pages = vec![vec![title, combined]];

        refine_heading_hierarchy(&mut pages);

        assert_eq!(pages[0].len(), 3);
        assert_eq!(pages[0][1].text, "Recent Change Log");
        assert_eq!(pages[0][1].heading_level, Some(2));
        assert_eq!(pages[0][2].text, "v0.9.1");
        assert_eq!(pages[0][2].heading_level, Some(3));
        assert!(!pages[0][2].is_list_item);
        assert!(!pages[0][2].is_code_block);
        assert!(!pages[0][2].is_formula);
        assert!(!pages[0][2].is_page_furniture);
        assert_eq!(pages[0][1].block_bbox, Some((50.0, 680.0, 210.0, 696.0)));
        assert_eq!(pages[0][2].block_bbox, Some((50.0, 664.0, 210.0, 680.0)));
    }

    #[test]
    fn test_refine_splits_combined_changelog_without_preexisting_h1() {
        let mut combined = make_text_paragraph(16.0, "Recent Change Log v0.9.1", true);
        combined.text = "Recent Change Log v0.9.1".to_string();
        combined.block_bbox = Some((50.0, 664.0, 210.0, 696.0));
        let mut pages = vec![vec![
            combined,
            make_text_paragraph(12.0, "First body paragraph.", false),
            make_text_paragraph(12.0, "Second body paragraph.", false),
            make_text_paragraph(12.0, "Third body paragraph.", false),
            make_text_paragraph(12.0, "Fourth body paragraph.", false),
        ]];

        refine_heading_hierarchy(&mut pages);

        assert_eq!(pages[0][0].heading_level, Some(2));
        assert_eq!(pages[0][1].heading_level, Some(3));
        assert!(
            pages[0].iter().all(|paragraph| paragraph.heading_level != Some(1)),
            "a synthetic changelog hierarchy must not create an unrelated h1"
        );
    }

    #[test]
    fn test_combined_changelog_split_rejects_ordinary_one_line_heading() {
        let mut combined = make_text_paragraph(16.0, "Recent Change Log v0.9.1", true);
        combined.text = "Recent Change Log v0.9.1".to_string();
        combined.block_bbox = Some((50.0, 680.0, 310.0, 696.0));
        let mut pages = vec![vec![combined]];

        split_combined_changelog_version_headings(&mut pages);

        assert_eq!(pages[0].len(), 1);
        assert_eq!(pages[0][0].text, "Recent Change Log v0.9.1");
        assert_eq!(pages[0][0].heading_level, None);
    }

    #[test]
    fn test_combined_changelog_split_accepts_distinct_line_baselines() {
        let mut combined = make_text_paragraph(16.0, "Recent Change Log v0.9.1", true);
        combined.text = "Recent Change Log v0.9.1".to_string();
        let mut version_line = combined.lines[0].clone();
        version_line.baseline_y = Some(680.0);
        version_line.segments[0].y = 680.0;
        version_line.segments[0].baseline_y = 680.0;
        combined.lines.push(version_line);
        let mut pages = vec![vec![combined]];

        split_combined_changelog_version_headings(&mut pages);

        assert_eq!(pages[0].len(), 2);
        assert_eq!(pages[0][0].heading_level, Some(2));
        assert_eq!(pages[0][1].heading_level, Some(3));
        assert!(is_changelog_version_pair(&pages[0][0], &pages[0][1]));
    }

    #[test]
    fn test_combined_changelog_split_requires_geometry_and_plain_heading_state() {
        let make_combined = || {
            let mut paragraph = make_text_paragraph(16.0, "Recent Change Log v0.9.1", true);
            paragraph.text = "Recent Change Log v0.9.1".to_string();
            paragraph
        };

        let mut without_geometry = vec![vec![make_combined()]];
        split_combined_changelog_version_headings(&mut without_geometry);
        assert_eq!(without_geometry[0].len(), 1);

        for invalid_state in 0..4 {
            let mut paragraph = make_combined();
            paragraph.block_bbox = Some((50.0, 680.0, 210.0, 696.0));
            match invalid_state {
                0 => paragraph.is_list_item = true,
                1 => paragraph.is_code_block = true,
                2 => paragraph.is_formula = true,
                3 => paragraph.is_page_furniture = true,
                _ => unreachable!(),
            }
            let mut pages = vec![vec![paragraph]];
            split_combined_changelog_version_headings(&mut pages);
            assert_eq!(pages[0].len(), 1);
        }
    }

    #[test]
    fn test_standalone_recent_change_log_title_can_be_promoted_to_h1() {
        let mut pages = vec![vec![
            make_text_paragraph(18.0, "Recent Change Log", false),
            make_text_paragraph(12.0, "First body paragraph.", false),
            make_text_paragraph(12.0, "Second body paragraph.", false),
            make_text_paragraph(12.0, "Third body paragraph.", false),
            make_text_paragraph(12.0, "Fourth body paragraph.", false),
        ]];

        refine_heading_hierarchy(&mut pages);

        assert_eq!(pages[0][0].heading_level, Some(1));
    }

    #[test]
    fn test_refine_does_not_promote_distant_or_unaligned_changelog_versions() {
        let mut title = make_text_paragraph(24.0, "Project Guide", false);
        title.heading_level = Some(1);
        let mut changelog = make_text_paragraph(16.0, "Recent Change Log", false);
        changelog.heading_level = Some(2);
        changelog.block_bbox = Some((50.0, 700.0, 210.0, 718.0));
        let mut distant_version = make_text_paragraph(12.0, "1.2.3", true);
        distant_version.block_bbox = Some((50.0, 600.0, 100.0, 612.0));
        let mut second_changelog = changelog.clone();
        second_changelog.block_bbox = Some((50.0, 700.0, 210.0, 718.0));
        let mut unaligned_version = make_text_paragraph(12.0, "v2.0", true);
        unaligned_version.block_bbox = Some((100.0, 680.0, 150.0, 692.0));
        let mut pages = vec![
            vec![title, changelog, distant_version],
            vec![second_changelog, unaligned_version],
        ];

        refine_heading_hierarchy(&mut pages);

        assert_eq!(pages[0][1].heading_level, Some(2));
        assert_eq!(pages[0][2].heading_level, None);
        assert_eq!(pages[1][0].heading_level, Some(2));
        assert_eq!(pages[1][1].heading_level, None);
    }

    #[test]
    fn test_semantic_version_match_is_bounded_to_two_or_three_numeric_parts() {
        assert!(is_semantic_version("0.9"));
        assert!(is_semantic_version("v1.2.3"));
        assert!(!is_semantic_version("1"));
        assert!(!is_semantic_version("1.2.3.4"));
        assert!(!is_semantic_version("version 1.2"));
    }

    #[test]
    fn test_is_all_caps_text_positive() {
        assert!(is_all_caps_text("DEPARTMENT OF TRANSPORTATION"));
        assert!(is_all_caps_text("AGENCY:"));
        assert!(is_all_caps_text("SUMMARY:"));
        assert!(is_all_caps_text("ACTION:"));
    }

    #[test]
    fn test_is_all_caps_text_negative() {
        assert!(!is_all_caps_text("Department of Transportation"));
        assert!(!is_all_caps_text("Some regular text here"));
        assert!(!is_all_caps_text("a"));
    }

    #[test]
    fn test_all_caps_short_promoted_to_h2() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "EXECUTIVE SUMMARY", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level,
            Some(2),
            "short ALL-CAPS should be promoted to H2"
        );
    }

    #[test]
    fn test_all_caps_longer_promoted_to_h3() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(
            12.0,
            "DEPARTMENT OF TRANSPORTATION FEDERAL AVIATION ADMINISTRATION",
            false,
        )];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level,
            Some(3),
            "longer ALL-CAPS should be promoted to H3"
        );
    }

    #[test]
    fn test_all_caps_with_colon_promoted() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "AGENCY:", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level,
            Some(2),
            "ALL-CAPS colon-ending label should be promoted"
        );
    }

    #[test]
    fn test_all_caps_single_word_no_colon_not_promoted() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "USA", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level, None,
            "single-word abbreviation should not be promoted"
        );
    }

    #[test]
    fn test_all_caps_too_long_not_promoted() {
        let heading_map = vec![(12.0, None)];
        let text = "THIS IS A VERY LONG ALL CAPS TEXT THAT HAS WAY TOO MANY WORDS TO BE A HEADING IN ANY DOCUMENT";
        let mut paragraphs = vec![make_text_paragraph(12.0, text, false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level, None,
            "ALL-CAPS text >15 words should not be promoted"
        );
    }

    #[test]
    fn test_all_caps_list_item_not_promoted() {
        let heading_map = vec![(12.0, None)];
        let mut para = make_text_paragraph(12.0, "ITEM ONE", false);
        para.is_list_item = true;
        let mut paragraphs = vec![para];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level, None,
            "ALL-CAPS list item should not be promoted"
        );
    }

    #[test]
    fn test_all_caps_larger_font_gets_higher_level() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(18.0, "TITLE", false)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert!(
            paragraphs[0].heading_level.is_some(),
            "large ALL-CAPS should be promoted"
        );
    }

    #[test]
    fn test_bold_all_caps_colon_promoted() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "ACTION:", true)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert!(
            paragraphs[0].heading_level.is_some(),
            "bold ALL-CAPS with colon should be promoted"
        );
    }

    #[test]
    fn test_bold_mixed_case_colon_not_promoted() {
        let heading_map = vec![(12.0, None)];
        let mut paragraphs = vec![make_text_paragraph(12.0, "Agency:", true)];
        classify_paragraphs(&mut paragraphs, &heading_map);
        assert_eq!(
            paragraphs[0].heading_level, None,
            "bold mixed-case with colon should not be promoted"
        );
    }

    /// A title block that also appears as a running header on subsequent pages must
    /// NOT be marked as furniture on the first page where it occurs.
    /// Regression test for #917: MCID-tagged title dropped in markdown/html output.
    #[test]
    fn test_cross_page_repeating_text_preserves_first_occurrence() {
        let page_heights = vec![792.0_f32; 6];
        let title = "Analysis of Thermodynamic Properties";
        let mut pages: Vec<Vec<PdfParagraph>> = (0..6)
            .map(|_| vec![make_margin_body(title), make_body_center("body text here")])
            .collect();
        mark_cross_page_repeating_text(&mut pages, &band_frames(&page_heights), false, false);

        assert!(
            !pages[0][0].is_page_furniture,
            "first occurrence of title on page 0 must be preserved (issue #917)"
        );
        for (i, page) in pages.iter().enumerate().take(6).skip(1) {
            assert!(page[0].is_page_furniture, "page {i} running header should be furniture");
        }
        for (i, page) in pages.iter().enumerate().take(6) {
            assert!(
                !page[1].is_page_furniture,
                "body text on page {i} must not be furniture"
            );
        }
    }

    /// Short-text tier-2 detection must also exempt the first occurrence of repeating text.
    /// Regression test for #917: short title paragraphs dropped in markdown/html output.
    #[test]
    fn test_cross_page_repeating_short_text_preserves_first_occurrence() {
        let title = "Xberg Conference Proceedings 2024";
        let mut pages: Vec<Vec<PdfParagraph>> = (0..5)
            .map(|_| {
                let mut header = make_margin_body(title);
                header.block_bbox = None;
                vec![header, make_body_center("section body")]
            })
            .collect();
        mark_cross_page_repeating_short_text(&mut pages);

        assert!(
            !pages[0][0].is_page_furniture,
            "first occurrence of short repeating title must be preserved (issue #917)"
        );
        for (i, page) in pages.iter().enumerate().take(5).skip(1) {
            assert!(
                page[0].is_page_furniture,
                "page {i} short repeating text should be furniture"
            );
        }
    }

    #[test]
    fn test_cross_page_repeating_short_text_preserves_positioned_body_fields() {
        let mut pages: Vec<Vec<PdfParagraph>> = (0..5).map(|_| vec![make_body_center("Report Status")]).collect();

        mark_cross_page_repeating_short_text(&mut pages);

        assert!(pages.iter().all(|page| !page[0].is_page_furniture));
    }

    fn make_line_paragraph(line_count: usize, is_monospace: bool) -> PdfParagraph {
        let lines: Vec<super::super::types::PdfLine> = (0..line_count)
            .map(|i| super::super::types::PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData {
                    vertical_writing: false,
                    text: format!("line{i}"),
                    x: 0.0,
                    y: 700.0 - i as f32 * 12.0,
                    width: 40.0,
                    height: 10.0,
                    font_size: 10.0,
                    is_bold: false,
                    is_italic: false,
                    is_monospace,
                    baseline_y: 700.0 - i as f32 * 12.0,
                    rotation_degrees: 0.0,
                    assigned_role: None,
                    ocr_heading_spans: None,
                    heading_text: None,
                    ink_extent: None,
                    text_style: None,
                    inferred_space_offsets: Vec::new(),
                }],
                baseline_y: Some(700.0 - i as f32 * 12.0),
                dominant_font_size: 10.0,
                is_bold: false,
                is_monospace,
                end: Default::default(),
            })
            .collect();
        let word_count = PdfParagraph::compute_word_count("", &lines);

        PdfParagraph {
            text: String::new(),
            lines,
            dominant_font_size: 10.0,
            heading_level: None,
            is_bold: false,
            is_list_item: false,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: None,
            word_count,
        }
    }

    #[test]
    fn detect_monospace_code_blocks_fences_a_lone_multi_line_paragraph() {
        // Regression test for GH#1557: a standalone 2-line monospace paragraph (no
        // consecutive monospace neighbor) must still be recognized as a code block. ~keep
        let mut paragraphs = vec![make_line_paragraph(2, true), make_line_paragraph(3, false)];

        detect_monospace_code_blocks(&mut paragraphs);

        assert!(
            paragraphs[0].is_code_block,
            "a standalone 2-line all-monospace paragraph must be fenced as code"
        );
        assert_eq!(paragraphs[0].layout_class, Some(LayoutHintClass::Code));
        assert!(
            !paragraphs[1].is_code_block,
            "an ordinary multi-line prose paragraph must not be fenced as code"
        );
    }

    #[test]
    fn detect_monospace_code_blocks_still_merges_one_line_per_paragraph_listings() {
        // Pre-existing behavior must be unaffected: a code listing split into
        // one-line-per-paragraph still merges across consecutive monospace paragraphs. ~keep
        let mut paragraphs = vec![
            make_line_paragraph(1, true),
            make_line_paragraph(1, true),
            make_line_paragraph(1, true),
            make_line_paragraph(1, false),
        ];

        detect_monospace_code_blocks(&mut paragraphs);

        assert!(paragraphs[0].is_code_block);
        assert!(paragraphs[1].is_code_block);
        assert!(paragraphs[2].is_code_block);
        assert!(!paragraphs[3].is_code_block);
    }

    #[test]
    fn detect_monospace_code_blocks_renders_singleton_with_original_lines() {
        let mut paragraph = make_line_paragraph(3, true);
        paragraph.lines[0].segments[0].text = "import java.net.URI;".to_string();
        paragraph.lines[1].segments[0].text = "public class Example {".to_string();
        paragraph.lines[2].segments[0].text = "}".to_string();
        let mut paragraphs = vec![paragraph];

        detect_monospace_code_blocks(&mut paragraphs);

        assert!(
            paragraphs[0].is_code_block,
            "a singleton multi-line listing must be fenced"
        );
        let document =
            super::super::assembly::assemble_internal_document(vec![paragraphs], &[], None, &[], &Default::default());
        let markdown = crate::rendering::render_markdown(&document);
        assert_eq!(
            markdown.trim(),
            "```\nimport java.net.URI;\npublic class Example {\n}\n```",
            "assembly and Markdown rendering must preserve the code listing's physical lines"
        );
    }
}

#[cfg(test)]
mod numbered_section_heading_tests {
    use super::{ends_with_sentence_period, is_formula_line, is_numbered_section_heading};

    #[test]
    fn multilevel_numbers_are_headings() {
        assert!(is_numbered_section_heading("3.2 Methods"));
        assert!(is_numbered_section_heading("3.2.1 Details"));
        assert!(is_numbered_section_heading("3.2. Methods"));
    }

    #[test]
    fn roman_markers_are_headings() {
        assert!(is_numbered_section_heading("IV. Results"));
        assert!(is_numbered_section_heading("II) Scope"));
        assert!(is_numbered_section_heading("I INTRODUCTION"));
    }

    /// GH#2688: `X`, `V` and `I` are roman numerals and also ordinary variables,
    /// so a math line opening with one must not read as an enumerated heading.
    #[test]
    fn a_roman_numeral_before_a_math_operator_is_not_a_heading() {
        assert!(!is_numbered_section_heading("X = Y"));
        assert!(!is_numbered_section_heading("V + W"));
        assert!(!is_numbered_section_heading("X ^ Y"));
        assert!(!is_numbered_section_heading("I < N"));
        assert!(!is_numbered_section_heading("I > N"));
        assert!(!is_numbered_section_heading("X \u{2212} Y"));
        assert!(!is_numbered_section_heading("X \u{2264} Y"));
        assert!(!is_numbered_section_heading("2*X"));
        assert!(!is_numbered_section_heading("2/X"));
        assert!(!is_numbered_section_heading("1 = Y"));
        assert!(!is_numbered_section_heading("1 > Y"));
        assert!(!is_numbered_section_heading("12/1996\u{2013}P"));
        assert!(!is_numbered_section_heading("1.5 = X"));
        assert!(!is_numbered_section_heading("3.2.1 + X"));
        assert!(is_numbered_section_heading("1/ INTRODUCTION"));
        assert!(is_numbered_section_heading("IV * Results"));
        assert!(is_numbered_section_heading("1.5 Results"));
        assert!(is_numbered_section_heading("II \u{0394} Methods"));
        assert!(is_numbered_section_heading("IV \u{2013} Results"));
        assert!(is_numbered_section_heading("X. Results"));
        assert!(is_numbered_section_heading("IV. Results"));
        assert!(is_numbered_section_heading("II Methods"));
        assert!(is_numbered_section_heading("IV - Results"));
    }

    /// GH#2688: a number followed by a measurement operator or a DOI/ratio tail
    /// is data, not an enumerated heading. The multi-level cases are headings
    /// without the operator guard, so each operator is pinned on its own.
    #[test]
    fn a_number_before_a_measurement_operator_or_tail_is_not_a_heading() {
        assert!(!is_numbered_section_heading("2.3 \u{00B1} 0.1"));
        assert!(!is_numbered_section_heading("3.2 \u{00B1} Error"));
        assert!(!is_numbered_section_heading("240 \u{00D7} 10"));
        assert!(!is_numbered_section_heading("4.1 \u{00D7} Scaling"));
        assert!(!is_numbered_section_heading("3 \u{00F7} 2"));
        assert!(!is_numbered_section_heading("3.1 \u{00F7} Scale"));
        assert!(!is_numbered_section_heading("10.1109/IPIN.2018.8533777"));
        assert!(!is_numbered_section_heading("1.2/1.3 Results"));
        assert!(is_numbered_section_heading("4.1 Scaling"));
    }

    /// The formula-line predicate holds for every line the operator guard turns away from the
    /// heading rule.
    #[test]
    fn an_enumerator_before_an_operator_is_a_formula_line() {
        assert!(is_formula_line("X = V DU"));
        assert!(is_formula_line("V + W"));
        assert!(is_formula_line("1.5 = x"));
        assert!(is_formula_line("12/1996\u{2013}P"));
        assert!(!is_formula_line("IV. Results"));
        assert!(!is_formula_line("3.2 Methods"));
        assert!(!is_formula_line("y = V DU"));
        assert!(!is_formula_line("The projection of"));
        assert!(!is_formula_line(""));
    }

    /// A capital that is no roman numeral, then an operator, opens a formula as well.
    /// A capital that opens a word or a line of prose does not.
    #[test]
    fn a_capital_before_an_operator_is_a_formula_line() {
        assert!(is_formula_line("Y = V DU"));
        assert!(is_formula_line("A = K \u{2212} b"));
        assert!(is_formula_line("Z + W"));
        assert!(is_formula_line("K= K"));
        assert!(is_formula_line("A\u{2081} = x"));
        assert!(is_formula_line("\u{03A9} = x"));
        assert!(!is_formula_line("A note on"));
        assert!(!is_formula_line("Yes = no"));
        assert!(!is_formula_line("AB = C"));
        assert!(!is_formula_line("Y"));
        assert!(!is_formula_line("b = V DU"));
    }

    #[test]
    fn single_number_with_all_caps_remainder_is_heading() {
        assert!(is_numbered_section_heading("1. INTRODUCTION"));
        assert!(is_numbered_section_heading("2) RELATED WORK"));
    }

    #[test]
    fn numbered_list_items_are_not_headings() {
        assert!(!is_numbered_section_heading("1. First point"));
        assert!(!is_numbered_section_heading("1. Énumération 1"));
        assert!(!is_numbered_section_heading("12) apples and oranges"));
        assert!(!is_numbered_section_heading("1.\nÉnumération 1"));
    }

    /// GH#1608: a heading that puts a keyword in front of its number was invisible
    /// to this predicate, which is the only boundary signal the paragraph grouper
    /// has for a heading sharing font, weight and spacing with its neighbour.
    #[test]
    fn keyword_numbered_section_headings_are_headings() {
        assert!(is_numbered_section_heading(
            "ARTIKEL 1. TOEPASSELIJKHEID VAN DE INKOOPVOORWAARDEN"
        ));
        assert!(is_numbered_section_heading("Appendix 1 PRODUCT LIST"));
        assert!(is_numbered_section_heading("Annex III SCOPE OF THE WORKS"));
        // The enumeration is a letter, which the bare roman/arabic scan cannot read.
        assert!(is_numbered_section_heading("Exhibit A PRODUCT LIST"));
        // A single-level number with a MIXED-CASE tail, which a bare enumerator rejects.
        assert!(is_numbered_section_heading("Appendix 1 Product list"));
        assert!(is_numbered_section_heading("Chapter 1"));
        assert!(is_numbered_section_heading("Artículo 5 CONDICIONES"));
    }

    /// The guard the widening must not breach: the same keyword and the same
    /// enumerator shape occur in ordinary prose, and only the case of the word
    /// after the enumerator separates them. GH#1608 page 8.
    #[test]
    fn prose_opening_with_a_keyword_and_a_number_is_not_a_heading() {
        assert!(!is_numbered_section_heading("Artikel 12 van de wet is van toepassing."));
        assert!(!is_numbered_section_heading("Article 7 of the contract applies here"));
        assert!(!is_numbered_section_heading("Bijlage bij de overeenkomst"));
        // `7a` is not a terminated enumerator.
        assert!(!is_numbered_section_heading("Article 7a IS NOT ENUMERATED"));
    }

    /// `MIN_SECTION_KEYWORD_CHARS` is load-bearing, not decoration: a two-letter
    /// preposition in front of a number and an all-caps tail satisfies every
    /// other term of the keyword arm.
    #[test]
    fn a_short_word_before_a_number_is_not_a_section_keyword() {
        assert!(!is_numbered_section_heading("Op 3 MAART"));
        assert!(!is_numbered_section_heading("In 5 STAPPEN"));
    }

    #[test]
    fn non_numbered_text_is_not_a_heading_marker() {
        assert!(!is_numbered_section_heading("Introduction"));
        assert!(!is_numbered_section_heading(""));
        assert!(!is_numbered_section_heading("1."));
    }

    #[test]
    fn sentence_period_detected_but_ellipsis_is_not() {
        // A genuine sentence-terminating period disqualifies a heading. ~keep
        assert!(ends_with_sentence_period("This is a sentence."));
        assert!(ends_with_sentence_period("Ends here.  "));
        // A trailing ellipsis is a truncation marker, not a terminator. ~keep
        assert!(!ends_with_sentence_period("Impaired Glucose Tolerance ..."));
        assert!(!ends_with_sentence_period("Thermal Comfort As Related To …"));
        assert!(!ends_with_sentence_period("No period at all"));
    }
}

#[cfg(test)]
mod modal_left_tests {
    use super::modal_left_position;

    #[test]
    fn should_pick_the_smallest_x_when_two_left_edges_tie() {
        assert_eq!(modal_left_position(&[90.0, 72.0, 90.0, 72.0]), 72.0);
    }

    #[test]
    fn should_pick_the_most_frequent_left_edge() {
        assert_eq!(modal_left_position(&[72.0, 90.0, 90.0]), 90.0);
    }
}
