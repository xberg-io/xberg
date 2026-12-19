//! Utilities for splitting and analyzing PDF paragraphs.

use super::types::PdfParagraph;

mod accent;
mod display_rows;
mod legend_rows;
mod short_entry;
use accent::accent_letter_over_formula_line;
pub(super) use accent::accent_letter_over_formula_start;
pub(super) use legend_rows::reattach_chart_legend_markers;

/// Maximum baseline-to-baseline gap, as a multiple of the larger paragraph's
/// dominant font size, permitted when merging a continuation paragraph.
///
/// A wrapped continuation line sits roughly one line-height (leading is
/// typically 1.0–1.6× the font size) below its predecessor. A gap several times
/// larger means the two paragraphs come from spatially distinct regions — e.g. a
/// recipient block near the top of an invoice and a legal footer near the
/// bottom — and must never be joined into one logical paragraph, which would
/// associate their text (and mangle the merged block's bounding box). See #1350.
const MAX_CONTINUATION_LINE_GAP_MULTIPLE: f32 = 3.0;

/// Merge consecutive body-text paragraphs that are continuations of the same logical paragraph.
///
/// Two consecutive paragraphs are merged if:
/// - Both are body text (no heading_level, not is_list_item)
/// - The first paragraph doesn't end with sentence-ending punctuation
/// - Font sizes are within 2pt of each other
/// - Their baselines are within [`MAX_CONTINUATION_LINE_GAP_MULTIPLE`] line-heights
pub(super) fn merge_continuation_paragraphs(paragraphs: &mut Vec<PdfParagraph>) {
    merge_continuation_paragraphs_with_gaps(paragraphs, &[]);
}

pub(super) fn merge_continuation_paragraphs_with_gaps(paragraphs: &mut Vec<PdfParagraph>, paragraph_gaps: &[f32]) {
    merge_continuation_paragraphs_keeping_apart(paragraphs, paragraph_gaps, |_, _| false);
}

/// [`merge_continuation_paragraphs_with_gaps`], never joining two paragraphs `keep_apart` names.
pub(super) fn merge_continuation_paragraphs_keeping_apart(
    paragraphs: &mut Vec<PdfParagraph>,
    paragraph_gaps: &[f32],
    keep_apart: impl Fn(&PdfParagraph, &PdfParagraph) -> bool,
) {
    if paragraphs.len() < 2 {
        return;
    }

    let old = std::mem::take(paragraphs);
    let wrapped = short_entry::wrapped_lines(&old);
    let stacked = short_entry::entries_not_continued(&old, &wrapped);
    let mut iter = old.into_iter();
    let mut current = iter.next().unwrap();

    for (next_index, next) in iter.enumerate().map(|(index, next)| (index + 1, next)) {
        let both_body = current.heading_level.is_none()
            && next.heading_level.is_none()
            && !current.is_list_item
            && !next.is_list_item
            && !current.is_code_block
            && !next.is_code_block
            && !current.is_formula
            && !next.is_formula;
        let fonts_compatible = (current.dominant_font_size - next.dominant_font_size).abs() < 2.0;
        // Never merge across a bold-state boundary. A bold run following non-bold
        // prose (or vice versa) is a formatting break — an emphasized heading or a
        // list item's bold lead-in — not a wrapped continuation. Absorbing it would
        // bury the heading as inline bold before it can be classified. This mirrors
        // the `bold_change` paragraph break in the heuristic line grouper. ~keep
        let bold_compatible = current.is_bold == next.is_bold;
        let continuation_signal = !ends_with_sentence_terminator(&current) || starts_with_lowercase_continuation(&next);
        let same_region = current.layout_region_path == next.layout_region_path;
        let same_rotation = paragraphs_share_rotation(&current, &next);
        let vertical_gap_compatible = baselines_within_continuation_gap(&current, &next);
        // A numbered section heading starts a new logical element and must never be
        // absorbed as a continuation. A heading does not end in `.?!:;`, so
        // `continuation_signal` is satisfied by the *previous* heading alone — it is
        // an `||` boost, not a requirement — and a run of consecutive subsection
        // headings would otherwise be re-joined here even after the line grouper
        // split them. See #1386. ~keep
        let next_starts_section = starts_numbered_section(&next);
        // The mirror of `next_starts_section`: a numbered section heading must never be
        // absorbed AS a continuation either. The line grouper in `blocks_to_paragraphs`
        // (`pipeline.rs`) already splits a heading from unrelated text that follows it,
        // but that split is undone here unless this pass independently refuses to
        // re-join it -- the two passes see none of each other's decisions. The single
        // exception is a heading that is itself still wrapping onto its next physical
        // line, which must stay joined; `heading_wraps_onto` is the same right-edge
        // test the grouper uses, applied to the boundary segments so both passes agree
        // on the same wrap. See #1467. ~keep
        let current_starts_section = starts_numbered_section(&current);
        let boundary_is_heading_wrap = current
            .lines
            .last()
            .and_then(|line| line.segments.last())
            .zip(next.lines.first().and_then(|line| line.segments.first()))
            .is_some_and(|(prev_segment, next_segment)| {
                super::pipeline::heading_wraps_onto(prev_segment, next_segment)
            });
        // `heading_wraps_onto` alone cannot decide this. It compares the two lines'
        // RIGHT EDGES, but its own doc comment states the correct rule -- a wrapping
        // heading "fills its column before continuing below" -- and that is a property
        // of the FIRST line. The continuation is by definition whatever is left over,
        // so its right edge is arbitrary and the two coincide only by accident.
        // Measured on GH#1605's reproducer (12pt, x=72), the metric is ANTI-correlated
        // with the answer: the page that must merge differs by 58.7pt while the page
        // that must split differs by 28.5pt, so no tolerance separates them.
        //
        // A lowercase opening tracks a wrap -- a heading continuing mid-phrase resumes
        // in lowercase -- but it is NOT sufficient on its own, and shipping it alone
        // was a mistake: body prose beginning lowercase under a COMPLETE numbered
        // heading has the same signature, and GH#1609's reproducer welded on both of
        // its pages, control included. "Widening can only merge more" was true and was
        // the wrong safety argument, because merging more is precisely that regression.
        //
        // The second conjunct is the half `heading_wraps_onto`'s doc comment always
        // claimed and never measured: a wrapping heading FILLS its column before
        // continuing below. That is a property of the heading's own line, measured
        // against the width of what would be merged onto it -- not of the continuation,
        // whose right edge is arbitrary. See [`super::pipeline::heading_fills_column`]. ~keep
        let next_right_edge = next
            .lines
            .iter()
            .filter_map(|line| line.segments.last())
            .map(|segment| segment.upright_advance_extent().1)
            .filter(|edge| edge.is_finite())
            .fold(f32::NEG_INFINITY, f32::max);
        let heading_fills_column = current
            .lines
            .last()
            .and_then(|line| line.segments.last())
            .is_some_and(|prev_segment| super::pipeline::heading_fills_column(prev_segment, next_right_edge));
        let heading_wrap_exempt =
            boundary_is_heading_wrap || (starts_with_lowercase_continuation(&next) && heading_fills_column);
        let should_merge = (both_body || continues_heading_line(&current, &next))
            && fonts_compatible
            && bold_compatible
            && continuation_signal
            && same_region
            && same_rotation
            && vertical_gap_compatible
            && !page_number_before_gap(&current, &next, paragraph_gaps)
            && !next_starts_section
            && !accent_letter_over_formula_line(&current, &next)
            && !display_rows::is_indexed_display_row(&next)
            && !display_rows::is_indexed_display_row(&current)
            && !(stacked[next_index - 1] && gap_between(&current, &next, paragraph_gaps))
            && (!current_starts_section || heading_wrap_exempt)
            && !keep_apart(&current, &next);

        if should_merge {
            current.text.clear();
            current.block_bbox = union_block_bbox(current.block_bbox, next.block_bbox);
            current.lines.extend(next.lines);
        } else {
            paragraphs.push(current);
            current = next;
        }
    }

    paragraphs.push(current);
}

/// Font-size tolerance within which a lowercase line is set in its heading's own tier.
const HEADING_WRAP_FONT_TOLERANCE: f32 = 0.5;
/// A heading's wrapped remainder is a phrase, not a paragraph.
const MAX_HEADING_WRAP_WORDS: usize = 12;

/// Whether `next` is the wrapped remainder of the heading `current`: a short body line in
/// the heading's own size and weight that resumes in lowercase after an unterminated
/// heading. Classification refuses a lowercase opener as a heading, so the remainder of a
/// title wrapped at a loose pitch (1710.02091's `... for extreme` / `precipitation in Great
/// Britain`) or a hyphenated section title (2310.02163's `Prefer-` / `ence`) was emitted as
/// a stray paragraph under a truncated heading. Body text below a heading is set smaller,
/// or lighter for a body-size bold heading, so it does not meet the tier test.
fn continues_heading_line(current: &PdfParagraph, next: &PdfParagraph) -> bool {
    current.heading_level.is_some()
        && next.heading_level.is_none()
        && !next.is_list_item
        && !next.is_code_block
        && !next.is_formula
        && current.is_bold == next.is_bold
        && (current.dominant_font_size - next.dominant_font_size).abs() < HEADING_WRAP_FONT_TOLERANCE
        && next.word_count <= MAX_HEADING_WRAP_WORDS
        && starts_with_lowercase_continuation(next)
        && !ends_with_sentence_terminator(current)
}

fn page_number_before_gap(current: &PdfParagraph, next: &PdfParagraph, paragraph_gaps: &[f32]) -> bool {
    let [line] = current.lines.as_slice() else {
        return false;
    };
    let [number] = line.segments.as_slice() else {
        return false;
    };
    let Some(next_line) = next.lines.first() else {
        return false;
    };
    if !super::page_number::classify_page_number_text(&number.text)
        .is_some_and(|number| number.convention == super::page_number::PageNumberConvention::BareDigits)
        || !paragraph_gaps
            .iter()
            .any(|&gap| next_line.baseline_or_zero() < gap && gap < line.baseline_or_zero())
    {
        return false;
    }
    // Keeping a repaired stack together can remove the intervening fragment that
    // previously kept the number separate. Preserve the measured break at that boundary.
    let segments: Vec<_> = next.lines.iter().flat_map(|line| &line.segments).collect();
    (2..segments.len()).any(|index| super::pipeline::adjacent_outer_sign_parent(&segments, index).is_some())
}

/// Whether a measured paragraph gap lies between the last line of `current` and the first of
/// `next`.
fn gap_between(current: &PdfParagraph, next: &PdfParagraph, paragraph_gaps: &[f32]) -> bool {
    current
        .lines
        .last()
        .and_then(|line| line.baseline_y)
        .zip(next.lines.first().and_then(|line| line.baseline_y))
        .is_some_and(|(current_baseline, next_baseline)| {
            paragraph_gaps
                .iter()
                .any(|&gap| next_baseline < gap && gap < current_baseline)
        })
}

fn paragraphs_share_rotation(current: &PdfParagraph, next: &PdfParagraph) -> bool {
    let current_rotation = current.lines.last().and_then(|line| line.segments.last());
    let next_rotation = next.lines.first().and_then(|line| line.segments.first());
    match (current_rotation, next_rotation) {
        (Some(current), Some(next)) => current.has_same_rotation(next),
        _ => true,
    }
}

/// Whether the boundary lines are close enough to form a wrapped continuation.
///
/// If either baseline is unknown, leave the decision to the other continuation signals.
fn baselines_within_continuation_gap(current: &PdfParagraph, next: &PdfParagraph) -> bool {
    let Some((current_baseline, next_baseline)) = current
        .lines
        .last()
        .and_then(|line| line.baseline_y)
        .zip(next.lines.first().and_then(|line| line.baseline_y))
    else {
        return true;
    };
    let gap = (current_baseline - next_baseline).abs();
    let line_height = current.dominant_font_size.max(next.dominant_font_size).max(1.0);
    gap <= line_height * MAX_CONTINUATION_LINE_GAP_MULTIPLE
}

/// Union of two optional block bounding boxes in `(left, bottom, right, top)`
/// PDF-coordinate form, so a merged paragraph's box spans all of its text.
fn union_block_bbox(
    current: Option<(f32, f32, f32, f32)>,
    next: Option<(f32, f32, f32, f32)>,
) -> Option<(f32, f32, f32, f32)> {
    match (current, next) {
        (Some((cl, cb, cr, ct)), Some((nl, nb, nr, nt))) => Some((cl.min(nl), cb.min(nb), cr.max(nr), ct.max(nt))),
        (Some(bbox), None) | (None, Some(bbox)) => Some(bbox),
        (None, None) => None,
    }
}

/// Whether a paragraph's first visual line reads as a numbered section heading
/// ("1.3 Gasinstallatie", "IV. Results", "1. INTRODUCTION").
///
/// The first line's segments are re-joined because word-processor output often
/// splits the numbering into its own text run, so the leading segment alone can
/// be a bare "1.3". The conservative `is_numbered_section_heading` is used rather
/// than `starts_with_section_number` so a paragraph opening with a bare year
/// ("2024 was een druk jaar") is still treated as prose.
fn starts_numbered_section(para: &PdfParagraph) -> bool {
    super::classify::is_numbered_section_heading(&accent::first_line_joined(para))
}

/// Check if a paragraph starts with a lowercase letter, indicating it's a
/// continuation of a previous sentence split across paragraph boundaries.
fn starts_with_lowercase_continuation(para: &PdfParagraph) -> bool {
    let first_text = para
        .lines
        .first()
        .and_then(|l| l.segments.first())
        .map(|s| s.text.as_str())
        .unwrap_or("");
    text_starts_lowercase(first_text)
}

/// Whether `text` opens with a lowercase letter, the way a sentence runs on from the line before.
pub(super) fn text_starts_lowercase(text: &str) -> bool {
    text.trim_start().chars().next().is_some_and(|c| c.is_lowercase())
}

/// Whether the line `text` holds a mark of running text: a comma, a semicolon or a sentence stop with
/// more text after it on the line, a CJK mark, a line that ends a sentence, or a line that ends in a
/// hyphen after a letter, which is a word broken across the line. A colon ends a label and does not
/// count. A list of words holds none. No letter case takes part.
pub(super) fn text_holds_running_text_mark(text: &str) -> bool {
    const STOPS: &str = ",;.!?\u{60C}\u{61B}\u{61F}";
    const CJK_MARKS: &str = "\u{3001}\u{3002}\u{FF0C}\u{FF1B}\u{FF01}\u{FF1F}";
    const SENTENCE_ENDS: &str = ".?!\u{3002}\u{FF1F}\u{FF01}";
    let text = text.trim();
    let mark_inside = text.char_indices().any(|(index, c)| {
        CJK_MARKS.contains(c) || (STOPS.contains(c) && text[index + c.len_utf8()..].starts_with(char::is_whitespace))
    });
    let broken_word = text
        .strip_suffix('-')
        .and_then(|head| head.chars().last())
        .is_some_and(char::is_alphabetic);
    mark_inside
        || broken_word
        || (text.chars().count() > 1 && text.chars().last().is_some_and(|c| SENTENCE_ENDS.contains(c)))
}

/// Check if a paragraph's last line ends with sentence-terminating punctuation.
///
/// Used by merge_continuation_paragraphs to determine if two consecutive
/// paragraphs should be merged. Supports ASCII and CJK sentence terminators.
fn ends_with_sentence_terminator(para: &PdfParagraph) -> bool {
    let last_text = para
        .lines
        .last()
        .and_then(|l| l.segments.last())
        .map(|s| s.text.as_str())
        .unwrap_or("");
    text_ends_sentence(last_text)
}

/// Whether `text` ends with sentence-terminating punctuation, ASCII or CJK.
pub(crate) fn text_ends_sentence(text: &str) -> bool {
    matches!(
        text.trim_end().chars().last(),
        Some('.' | '?' | '!' | ':' | ';' | '\u{3002}' | '\u{FF1F}' | '\u{FF01}')
    )
}

/// The `•` and `·` glyphs of each paragraph in reading order, as the source drew them.
///
/// Text repair maps `•` to `·`, so this is read before it and handed to
/// [`split_embedded_list_items_with_sources`]. ~keep
pub(super) fn source_bullet_glyphs(paragraphs: &[PdfParagraph]) -> Vec<Vec<char>> {
    paragraphs
        .iter()
        .map(|para| {
            para.lines
                .iter()
                .flat_map(|line| line.segments.iter())
                .flat_map(|segment| segment.text.chars())
                .filter(|character| matches!(character, '\u{2022}' | '\u{00B7}'))
                .collect()
        })
        .collect()
}

#[cfg(test)]
pub(super) fn split_embedded_list_items(paragraphs: &mut Vec<PdfParagraph>) {
    split_embedded_list_items_with_sources(paragraphs, &[]);
}

/// Split paragraphs that contain embedded bullet characters (e.g. `•`) into separate list items.
///
/// Structure tree pages sometimes merge all text into one block with inline bullets.
/// This splits "text before • item1 • item2" into separate paragraphs.
///
/// `source_glyphs` holds each paragraph's [`source_bullet_glyphs`]; a paragraph without them
/// treats every glyph as a possible marker.
pub(super) fn split_embedded_list_items_with_sources(paragraphs: &mut Vec<PdfParagraph>, source_glyphs: &[Vec<char>]) {
    let old = std::mem::take(paragraphs);
    for (index, para) in old.into_iter().enumerate() {
        if para.heading_level.is_some() || para.is_list_item || para.is_code_block || para.is_formula {
            paragraphs.push(para);
            continue;
        }

        let full_text: String = para
            .lines
            .iter()
            .flat_map(|l| l.segments.iter())
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");

        let mut separators = embedded_bullet_positions(&full_text);
        if let Some(glyphs) = source_glyphs.get(index) {
            drop_middle_dots_inside_rows(&mut separators, &full_text, &para, glyphs);
        }
        if let Some(row_markers) = numeric_list_row_markers(&para, &full_text) {
            separators.extend(row_markers);
            separators.sort_unstable();
            separators.dedup();
        }
        if separators.len() < 2 {
            paragraphs.push(para);
            continue;
        }

        let font_size = para.dominant_font_size;
        let is_bold = para.is_bold;

        let mut parts: Vec<&str> = Vec::with_capacity(separators.len() + 1);
        let mut start = 0;
        for &position in &separators {
            parts.push(&full_text[start..position]);
            start = position + full_text[position..].chars().next().map_or(0, char::len_utf8);
        }
        parts.push(&full_text[start..]);

        let before = parts[0].trim().trim_end_matches('\u{00C2}').trim();
        if !before.is_empty() {
            paragraphs.push(text_to_paragraph(before, font_size, is_bold, false));
        }
        for part in &parts[1..] {
            let item_text = part
                .trim()
                .trim_start_matches('\u{00C2}')
                .trim_end_matches('\u{00C2}')
                .trim();
            if !item_text.is_empty() {
                paragraphs.push(text_to_paragraph(item_text, font_size, is_bold, true));
            }
        }
    }
}

/// Drop the separators the source drew as a middle dot after text on the same row.
///
/// A middle dot between the fields of one row separates them: the `Stadt Musterstadt ·
/// Marktplatz 1 · 12345 Musterstadt` return address of a German letter, a footer or a
/// breadcrumb was split into list items (GH#3905). A middle dot that opens a row still marks an
/// item, and so does a `•` anywhere. When the glyph count no longer matches the source, the
/// positions cannot be matched up and every separator is kept. ~keep
fn drop_middle_dots_inside_rows(separators: &mut Vec<usize>, text: &str, para: &PdfParagraph, source_glyphs: &[char]) {
    let glyph_positions: Vec<usize> = text
        .match_indices(['\u{2022}', '\u{00B7}'])
        .map(|(position, _)| position)
        .collect();
    if glyph_positions.len() != source_glyphs.len() {
        return;
    }
    let row_openings = line_opening_positions(para);
    separators.retain(|position| {
        let drawn_as_middle_dot = glyph_positions
            .binary_search(position)
            .is_ok_and(|ordinal| source_glyphs[ordinal] == '\u{00B7}');
        !drawn_as_middle_dot || row_openings.contains(position)
    });
}

/// Byte offsets, in the paragraph's space-joined segment text, of each line's first visible
/// character.
fn line_opening_positions(para: &PdfParagraph) -> Vec<usize> {
    let mut positions = Vec::with_capacity(para.lines.len());
    let mut line_start = 0;
    for line in para.lines.iter().filter(|line| !line.segments.is_empty()) {
        let row = line
            .segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        positions.push(line_start + row.len() - row.trim_start().len());
        line_start += row.len() + 1;
    }
    positions
}

/// Byte offsets of the bullet glyphs in `text` that separate list items.
///
/// A glyph with a letter or digit directly on both sides sits inside running text, such as the
/// `Gr•iar` of a table row (GH#2115), and is not an item marker.
fn embedded_bullet_positions(text: &str) -> Vec<usize> {
    let mut positions = Vec::new();
    let mut previous: Option<char> = None;
    let mut previous_non_space = None;
    let mut product_end = 0;
    let mut item_start = None;
    let mut preceding_list_marker = false;
    let mut group_starts = Vec::new();
    for (position, character) in text.char_indices() {
        track_expression_group(&mut group_starts, position, character);
        if matches!(character, '\u{2022}' | '\u{00B7}') {
            let right = position + character.len_utf8();
            let next = text[right..].chars().next();
            let glued = previous.is_some_and(char::is_alphanumeric) && next.is_some_and(char::is_alphanumeric);
            let glued_product = character == '·'
                && previous.is_some_and(|c| c.is_ascii_digit())
                && next.is_some_and(|c| c.is_ascii_digit());
            let left_operand =
                previous_non_space.is_some_and(|c: char| c.is_ascii_digit() || matches!(c, ')' | ']' | '}'));
            let continues_product = product_end != 0 && text[product_end..position].trim().is_empty();
            let follows_numeric_item = item_start.is_some_and(|start| {
                let item = text[start..position].trim();
                item.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.')
                    || after_numeric_operand(item).is_some_and(str::is_empty)
            });
            if left_operand
                && (glued_product || (!glued && !follows_numeric_item))
                && let Some(number_end) = numeric_multiplier_end(
                    &text[..position],
                    &text[position..],
                    continues_product || glued_product,
                    group_starts.last().is_some_and(|&(_, start)| {
                        continues_product || ends_with_numeric_expression(&text[start..position])
                    }),
                    preceding_list_marker,
                )
            {
                product_end = right + number_end;
            } else if !glued && !(character == '·' && opens_symbolic_operand(&text[right..])) {
                positions.push(position);
                item_start = Some(right);
                preceding_list_marker = is_explicit_list_marker(&text[..position], character, &text[right..]);
            }
        }
        previous = Some(character);
        if !character.is_whitespace() {
            previous_non_space = Some(character);
        }
    }
    positions
}

/// Whether the text after a middle dot opens a symbolic operand: a Greek letter, a math
/// symbol, or a lone single-letter variable. A middle dot before one is a product sign:
/// 2310.02163's `b_i · Σ_M^-1 · µ_g,M` was split into the list items `Σ M -1` and `µ g,M`,
/// some forty of them across its derivations. A list item opens with a word.
fn opens_symbolic_operand(rest: &str) -> bool {
    let Some(token) = rest.split_whitespace().next() else {
        return false;
    };
    let Some(first) = token.chars().next() else {
        return false;
    };
    let greek = matches!(first, '\u{0370}'..='\u{03FF}' | '\u{00B5}');
    let math = matches!(first, '\u{2200}'..='\u{22FF}' | '\u{00B1}' | '\u{00D7}' | '\u{00F7}');
    let single_letter = token.chars().count() == 1 && first.is_alphabetic();
    greek || math || single_letter
}

// Repeated indented marker rows provide list evidence lost when the text is flattened. ~keep
fn numeric_list_row_markers(para: &PdfParagraph, text: &str) -> Option<Vec<usize>> {
    let [intro, first_item, _, ..] = para.lines.as_slice() else {
        return None;
    };
    let intro_start = intro.segments.first()?;
    let marker_x = first_item.segments.first()?.x;
    let alignment_tolerance = para.dominant_font_size / 4.0;
    if !(intro_start.width > 0.0 && alignment_tolerance > 0.0 && marker_x - intro_start.x >= 2.0 * alignment_tolerance)
    {
        return None;
    }

    let mut line_start = 0;
    let mut previous_baseline = intro.baseline_or_zero();
    let mut markers = Vec::new();
    for line in &para.lines {
        let next_line_start = line_start
            + line
                .segments
                .iter()
                .map(|segment| segment.text.len() + 1)
                .sum::<usize>();
        if line_start != 0 {
            let first = line.segments.first()?;
            let baseline = line.baseline_or_zero();
            let row = &text[line_start..next_line_start - 1];
            let mut tokens = row.split_whitespace();
            if !(first.width > 0.0
                && (first.x - marker_x).abs() <= alignment_tolerance
                && baseline < previous_baseline
                && matches!(tokens.next(), Some("•" | "·"))
                && tokens
                    .next()
                    .is_some_and(|item| item.bytes().all(|byte| byte.is_ascii_digit()))
                && tokens.next().is_none())
            {
                return None;
            }
            markers.push(line_start + row.len() - row.trim_start().len());
            previous_baseline = baseline;
        } else if ends_with_numeric_expression(&text[..next_line_start - 1]) {
            return None;
        }
        line_start = next_line_start;
    }
    Some(markers)
}

fn ends_with_numeric_expression(text: &str) -> bool {
    if after_numeric_operand(text).is_some_and(|rest| rest.trim().is_empty()) {
        return true;
    }
    // An arithmetic expression can wrap with its operators aligned at the left edge. ~keep
    text.rsplit_once(['+', '-', '−', '*', '×', '/', '÷', '=', '·', '•'])
        .is_some_and(|(left, right)| {
            left.trim_end()
                .ends_with(|c: char| c.is_ascii_digit() || matches!(c, ')' | ']' | '}'))
                && after_numeric_operand(right).is_some_and(|rest| closes_expression_groups(left, rest))
        })
}

fn group_closer(character: char) -> Option<char> {
    match character {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn track_expression_group(groups: &mut Vec<(char, usize)>, position: usize, character: char) {
    if let Some(closer) = group_closer(character) {
        groups.push((closer, position + character.len_utf8()));
    } else if matches!(character, ')' | ']' | '}') && groups.pop().is_some_and(|(closer, _)| closer != character) {
        groups.clear();
    }
}

fn after_numeric_operand(text: &str) -> Option<&str> {
    let mut operand = text.trim_start();
    while operand.starts_with(|c| group_closer(c).is_some()) {
        operand = operand[1..].trim_start();
    }
    if !operand.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let mut rest = operand.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    for closer in text[..text.len() - operand.len()]
        .chars()
        .rev()
        .filter_map(group_closer)
    {
        rest = rest.trim_start().strip_prefix(closer)?;
    }
    Some(rest)
}

fn closes_expression_groups(left: &str, rest: &str) -> bool {
    let rest = rest.trim_start();
    if rest.is_empty() {
        return true;
    }
    if !rest.starts_with([')', ']', '}']) {
        return false;
    }
    let mut groups = Vec::new();
    for (position, character) in left.char_indices() {
        track_expression_group(&mut groups, position, character);
    }
    rest.chars()
        .filter(|character| !character.is_whitespace())
        .all(|character| groups.pop().is_some_and(|(closer, _)| character == closer))
}

fn is_explicit_list_marker(left: &str, glyph: char, right: &str) -> bool {
    (glyph == '•' || (glyph == '·' && left.ends_with(char::is_whitespace))) && right.starts_with(char::is_whitespace)
}

fn after_length_unit(text: &str) -> Option<&str> {
    let end = text.find(|c: char| !c.is_alphabetic()).unwrap_or(text.len());
    let (unit, rest) = text.split_at(end);
    (matches!(unit, "mm" | "cm" | "m" | "km" | "in" | "ft" | "yd" | "inch" | "inches")
        && !rest.starts_with(char::is_alphanumeric))
    .then_some(rest)
}

fn after_unit_dimensions(suffix: &str) -> &str {
    let Some(mut rest) = after_length_unit(suffix) else {
        return suffix;
    };
    let initial = rest;
    while let Some(next) = rest
        .trim_start()
        .strip_prefix('×')
        .and_then(after_numeric_operand)
        .and_then(|unit| unit.strip_prefix('-'))
        .and_then(after_length_unit)
    {
        rest = next;
    }
    if rest.len() == initial.len() { suffix } else { rest }
}

fn is_corroborated_hyphenated_item(after_number: &str, preceding_list_marker: bool) -> bool {
    let Some(suffix) = after_number.strip_prefix('-') else {
        return false;
    };
    let body = after_unit_dimensions(suffix);
    let body_start = suffix.len() - body.len();
    // Require a word as evidence before treating another ambiguous dot as a list marker.
    if body_start == 0
        && suffix
            .chars()
            .take_while(|character| character.is_alphabetic())
            .nth(1)
            .is_none()
    {
        return false;
    }
    let mut groups = Vec::new();
    for (position, character) in body.char_indices() {
        let position = body_start + position;
        if matches!(character, ')' | ']' | '}') && groups.last().is_none_or(|&(closer, _)| closer != character) {
            return false;
        }
        if groups.is_empty()
            && matches!(character, '+' | '−' | '*' | '×' | '/' | '÷' | '=')
            && after_numeric_operand(&suffix[position + character.len_utf8()..]).is_some()
        {
            return false;
        }
        if matches!(character, '•' | '·') {
            return groups.is_empty()
                && is_explicit_list_marker(
                    &suffix[..position],
                    character,
                    &suffix[position + character.len_utf8()..],
                );
        }
        track_expression_group(&mut groups, position, character);
    }
    preceding_list_marker
}

fn numeric_multiplier_end(
    left: &str,
    marked_text: &str,
    continues_product: bool,
    grouped_product: bool,
    preceding_list_marker: bool,
) -> Option<usize> {
    let glyph = marked_text.chars().next()?;
    let text = &marked_text[glyph.len_utf8()..];
    let operand = text.trim_start();
    let after_number = after_numeric_operand(operand)?;
    let numeric_dot_chain = glyph == '·'
        && after_number
            .trim_start()
            .strip_prefix('·')
            .is_some_and(|next| next.starts_with(char::is_whitespace) && after_numeric_operand(next).is_some());
    let next_bullet = after_number
        .trim_start()
        .strip_prefix('•')
        .filter(|next| next.starts_with(char::is_whitespace));
    let grouped_operand = operand.starts_with(|c| group_closer(c).is_some());
    let numeric_bullet_chain = glyph == '•'
        && grouped_operand
        && next_bullet.is_some_and(|next| after_numeric_operand(next).is_some())
        && (continues_product || ends_with_numeric_expression(left));
    if grouped_operand && !(grouped_product || continues_product || numeric_dot_chain || numeric_bullet_chain) {
        return None;
    }
    if is_explicit_list_marker(left, glyph, text)
        && is_corroborated_hyphenated_item(after_number, preceding_list_marker && !grouped_product)
    {
        return None;
    }
    if glyph == '•'
        && !numeric_bullet_chain
        && next_bullet.is_some_and(|next| !grouped_product || after_numeric_operand(next).is_none())
    {
        return None;
    }
    // Right-attached dots can be decimal points in tables. Require evidence of a product chain. ~keep
    if operand.len() == text.len() && !(numeric_dot_chain || (glyph == '·' && continues_product)) {
        return None;
    }
    // A count followed by a word can open a genuine item, such as “2 options”. A multiplication
    // chain already establishes that its final number is a multiplier. ~keep
    if after_number.trim_start().starts_with(char::is_alphabetic)
        && !(continues_product && after_number.starts_with(char::is_whitespace))
    {
        return None;
    }
    Some(text.len() - after_number.len())
}

/// Create a simple paragraph from text.
fn text_to_paragraph(text: &str, font_size: f32, is_bold: bool, is_list_item: bool) -> PdfParagraph {
    use crate::pdf::hierarchy::SegmentData;

    // ~keep One segment rather than one per word: zero-geometry word segments on a shared baseline
    // read as touching, so assembly welds them without spaces (GH#2115).
    let segments = vec![SegmentData {
        text: text.to_string(),
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
        font_size,
        is_bold,
        is_italic: false,
        is_monospace: false,
        baseline_y: 0.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
    }];

    let line = super::types::PdfLine {
        native_scripts: Vec::new(),
        segments,
        baseline_y: None,
        dominant_font_size: font_size,
        is_bold,
        is_monospace: false,
    };

    let lines = vec![line];
    let word_count = PdfParagraph::compute_word_count("", &lines);
    PdfParagraph {
        text: String::new(),
        lines,
        dominant_font_size: font_size,
        heading_level: None,
        is_bold,
        is_list_item,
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

#[cfg(test)]
mod tests {
    mod accent_tests;
    mod display_rows_tests;
    mod short_entry_tests;
    use super::*;

    /// #4499: each clause of the mark test decides at least one line below.
    #[test]
    fn text_holds_running_text_mark_reads_punctuation_and_no_letter_case() {
        let marked = [
            ("a comma then text", "pump housing, then vent"),
            ("a semicolon then text", "fill the housing; fit the plug"),
            ("a stop then text", "of the bridge. Work on the"),
            ("a line that ends a sentence", "the road is shut."),
            ("a line that ends in a question mark", "is the road shut?"),
            (
                "a word broken by a hyphen at the line end",
                "map a new example to a cor-",
            ),
            ("a CJK comma with no space after it", "\u{4e2d}\u{6587}\u{ff0c}\u{5b57}"),
            ("a CJK full stop that ends the line", "\u{4e2d}\u{6587}\u{3002}"),
            (
                "an Arabic comma then text",
                "\u{645}\u{631}\u{62d}\u{628}\u{627}\u{60c} \u{639}\u{627}\u{644}\u{645}",
            ),
        ];
        for (what, text) in marked {
            assert!(text_holds_running_text_mark(text), "{what}: {text:?}");
        }
        let unmarked = [
            ("a list of words", "harbor meadow lantern orchard"),
            ("a capitalised label", "Nouns"),
            ("a label that ends in a colon", "Nouns:"),
            ("a colon then text", "Nouns: harbor meadow"),
            ("a decimal point", "3.5 mm bore"),
            ("a comma with no space after it", "a,b c"),
            ("a lone stop", "."),
            ("a lone hyphen", "-"),
            ("a hyphen after a digit", "item 4-"),
            ("an empty line", "  "),
        ];
        for (what, text) in unmarked {
            assert!(!text_holds_running_text_mark(text), "{what}: {text:?}");
        }
    }

    fn make_body_paragraph(text: &str, font_size: f32) -> PdfParagraph {
        use crate::pdf::hierarchy::SegmentData;

        let segments = vec![SegmentData {
            text: text.to_string(),
            x: 0.0,
            y: 700.0,
            width: 200.0,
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
        }];

        let lines = vec![super::super::types::PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(700.0),
            dominant_font_size: font_size,
            is_bold: false,
            is_monospace: false,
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

    fn legend_row(text: &str, x: f32, y: f32, width: f32, size: f32) -> PdfParagraph {
        let mut paragraph = make_body_paragraph(text, size);
        let line = &mut paragraph.lines[0];
        line.baseline_y = Some(y);
        let run = &mut line.segments[0];
        run.x = x;
        run.y = y;
        run.baseline_y = y;
        run.width = width;
        paragraph.block_bbox = Some((x, y, x + width, y + size));
        paragraph
    }

    fn chart_legend_rows() -> Vec<PdfParagraph> {
        let mut before = legend_row("· 1,Wake", 433.7, 672.2, 53.3, 9.7);
        before
            .lines
            .extend(legend_row("* 4, Wake", 432.7, 660.0, 53.4, 9.7).lines);
        before.is_list_item = true;
        let mut after = legend_row("· 5a, Wake", 433.4, 631.4, 55.7, 9.7);
        after
            .lines
            .extend(legend_row("A 5b, Wake", 433.2, 617.5, 52.5, 9.7).lines);
        after.lines.extend(legend_row("8, Wake", 448.1, 603.4, 37.4, 9.7).lines);
        after.is_list_item = true;
        vec![
            before,
            legend_row("B", 433.7, 650.2, 5.5, 6.3),
            legend_row(" 5, Balance", 439.2, 645.6, 60.8, 9.7),
            after,
        ]
    }

    #[test]
    fn reattaches_only_the_raised_marker_between_repeated_legend_rows() {
        let mut paragraphs = chart_legend_rows();
        reattach_chart_legend_markers(&mut paragraphs);
        assert_eq!(paragraphs.len(), 3);
        let text = |paragraph: &PdfParagraph| {
            paragraph.lines[0]
                .segments
                .iter()
                .map(|run| run.text.as_str())
                .collect::<String>()
        };
        assert_eq!(
            paragraphs.iter().map(text).collect::<Vec<_>>(),
            ["· 1,Wake", "B 5, Balance", "· 5a, Wake"]
        );
        assert_eq!(paragraphs[0].lines.len(), 2);
        assert_eq!(paragraphs[2].lines.len(), 3);
    }

    #[test]
    fn leaves_unrelated_initials_lists_captions_and_cross_row_labels_separate() {
        for variant in 0..13 {
            let mut paragraphs = chart_legend_rows();
            match variant {
                0 => paragraphs[0].lines[0].segments[0].text = "Prior body paragraph".into(),
                1 => paragraphs[2].is_list_item = true,
                2 => paragraphs[1].lines[0].segments[0].baseline_y = 660.0,
                3 => paragraphs[3].lines.truncate(1),
                4 => paragraphs[3].caption_for = Some(0),
                5 => paragraphs[3].lines[1].segments[0].x += 100.0,
                6 => paragraphs[3].lines[1].segments[0].text = "Unrelated list continuation".into(),
                7 => paragraphs[3].lines[1].segments[0].text = "A 1, Wake".into(),
                8 => paragraphs[3].lines[1].segments[0].width += 100.0,
                9 => paragraphs[2].lines[0].segments[0].width = f32::INFINITY,
                10 => paragraphs[3].lines[1].segments[0].font_size = f32::NAN,
                11 => paragraphs[2].lines[0].segments[0].width = 0.0,
                _ => paragraphs[1].lines[0].segments[0].y = f32::NAN,
            }
            reattach_chart_legend_markers(&mut paragraphs);
            assert_eq!(paragraphs.len(), 4, "variant {variant}");
        }
    }

    #[test]
    fn should_not_merge_paragraphs_across_rotation_boundary() {
        let mut rotated = make_body_paragraph("Engine oil need only meet the", 12.0);
        rotated.lines[0].segments[0].rotation_degrees = 90.0;
        let footer = make_body_paragraph("vehicle footer", 12.0);
        let mut paragraphs = vec![rotated, footer];

        merge_continuation_paragraphs(&mut paragraphs);

        assert_eq!(paragraphs.len(), 2);
    }

    fn make_body_paragraph_at(text: &str, font_size: f32, baseline_y: f32) -> PdfParagraph {
        let mut para = make_body_paragraph(text, font_size);
        para.lines[0].baseline_y = Some(baseline_y);
        if let Some(segment) = para.lines[0].segments.first_mut() {
            segment.baseline_y = baseline_y;
            segment.y = baseline_y;
        }
        para
    }

    #[test]
    fn test_no_merge_across_distant_regions() {
        // A buyer tax ID in the upper recipient block and a seller tax ID in the
        // page footer are ~590pt apart. Neither ends with a sentence terminator,
        // so the older heuristic would merge them; the vertical-gap guard must
        // keep them separate. Regression for #1350.
        let mut paragraphs = vec![
            make_body_paragraph_at("Buyer tax ID SYNTH-BUYER-TAX-359370919", 8.0, 185.5),
            make_body_paragraph_at("Seller tax ID SYNTH-SELLER-TAX-815876165", 8.0, 775.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(
            paragraphs.len(),
            2,
            "paragraphs from spatially distant regions must not merge"
        );
    }

    #[test]
    fn test_merge_adjacent_lines_within_gap() {
        // Genuine wrapped continuation one line-height apart still merges.
        let mut paragraphs = vec![
            make_body_paragraph_at("The committee reviewed the annual", 11.0, 712.0),
            make_body_paragraph_at("report and approved the budget", 11.0, 698.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 1, "adjacent continuation lines should merge");
    }

    #[test]
    fn continuation_merge_distinguishes_zero_baseline_from_missing_geometry() {
        let origin = make_body_paragraph_at("continues on the zero baseline", 10.0, 0.0);
        let distant = make_body_paragraph_at("The opening passage", 10.0, 90.0);
        let nearby = make_body_paragraph_at("The opening passage", 10.0, 12.0);

        let mut zero_sized_origin = origin.clone();
        let segment = &mut zero_sized_origin.lines[0].segments[0];
        segment.x = 0.0;
        segment.width = 0.0;
        segment.height = 0.0;
        assert_eq!(zero_sized_origin.lines[0].baseline_y, Some(0.0));
        assert!(!baselines_within_continuation_gap(&distant, &zero_sized_origin));

        for mut paragraphs in [
            vec![distant.clone(), origin.clone()],
            vec![origin.clone(), distant.clone()],
        ] {
            merge_continuation_paragraphs(&mut paragraphs);
            assert_eq!(paragraphs.len(), 2, "distant positioned lines must remain separate");
        }

        let mut positioned = vec![nearby, origin];
        merge_continuation_paragraphs(&mut positioned);
        assert_eq!(positioned.len(), 1, "nearby lines may merge at the zero baseline");

        let synthetic = text_to_paragraph("continues without a measured baseline", 10.0, false, false);
        assert_eq!(synthetic.lines[0].baseline_y, None);
        let mut unpositioned = vec![distant, synthetic];
        merge_continuation_paragraphs(&mut unpositioned);
        assert_eq!(
            unpositioned.len(),
            1,
            "missing geometry must keep the continuation fallback"
        );
    }

    fn indexed_display_row() -> PdfParagraph {
        let mut row = make_body_paragraph_at("a", 12.0, 698.0);
        let line = &mut row.lines[0];
        let template = line.segments.pop().unwrap();
        for (lane, (digit, value)) in [("1", "12"), ("2", "34"), ("3", "56")].into_iter().enumerate() {
            for (text, offset, width, size, drop) in [
                ("a", 0.0, 7.0, 12.0, 0.0),
                (digit, 7.0, 5.0, 9.0, 2.0),
                ("=", 15.0, 6.0, 12.0, 0.0),
                (value, 24.0, 12.0, 12.0, 0.0),
            ] {
                let mut segment = template.clone();
                segment.text = text.to_owned();
                segment.x = lane as f32 * 60.0 + offset;
                segment.y -= drop;
                segment.baseline_y -= drop;
                segment.font_size = size;
                segment.height = size;
                segment.width = width;
                line.segments.push(segment);
            }
        }
        row
    }

    fn merge_after_prose(next: PdfParagraph) -> Vec<PdfParagraph> {
        let mut paragraphs = vec![make_body_paragraph_at("This leaves us with", 12.0, 712.0), next];
        merge_continuation_paragraphs(&mut paragraphs);
        paragraphs
    }

    #[test]
    fn continuation_merge_keeps_a_complete_indexed_display_row_separate() {
        assert_eq!(merge_after_prose(indexed_display_row()).len(), 2);
    }

    #[test]
    fn continuation_merge_keeps_prose_after_an_indexed_display_row_separate() {
        let mut paragraphs = vec![
            indexed_display_row(),
            make_body_paragraph_at("and then continues below", 12.0, 684.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 2);
    }

    #[test]
    fn continuation_merge_rejects_unrelated_runs_inside_assignment_lanes() {
        let mut row = indexed_display_row();
        for segment in &mut row.lines[0].segments[3..] {
            segment.x += 14.0;
        }
        assert_eq!(merge_after_prose(row).len(), 1);
    }

    #[test]
    fn continuation_merge_rejects_overpainted_assignment_lanes() {
        let mut row = indexed_display_row();
        row.lines[0].segments[2].width += 14.0;
        assert_eq!(merge_after_prose(row).len(), 1);
    }

    #[test]
    fn continuation_merge_keeps_inline_indexed_assignment_with_its_prose() {
        let mut row = indexed_display_row();
        row.lines[0].segments.truncate(4);
        assert_eq!(merge_after_prose(row).len(), 1);
    }

    #[test]
    fn continuation_merge_accepts_assignments_on_different_native_baselines() {
        let mut row = indexed_display_row();
        for segment in &mut row.lines[0].segments[8..] {
            segment.baseline_y -= 4.0;
            segment.y -= 4.0;
        }
        assert_eq!(merge_after_prose(row).len(), 1);
    }

    #[test]
    fn continuation_merge_accepts_repeated_assignments_without_lowered_indices() {
        let mut row = indexed_display_row();
        for digit in row.lines[0].segments.iter_mut().skip(1).step_by(4) {
            digit.baseline_y += 2.0;
            digit.y += 2.0;
        }
        assert_eq!(merge_after_prose(row).len(), 1);
    }

    #[test]
    fn test_merge_unions_block_bbox() {
        let mut upper = make_body_paragraph_at("first line without terminator", 11.0, 712.0);
        upper.block_bbox = Some((60.0, 705.0, 260.0, 720.0));
        let mut lower = make_body_paragraph_at("second line continues", 11.0, 698.0);
        lower.block_bbox = Some((60.0, 691.0, 300.0, 706.0));
        let mut paragraphs = vec![upper, lower];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 1, "adjacent lines should merge");
        assert_eq!(
            paragraphs[0].block_bbox,
            Some((60.0, 691.0, 300.0, 720.0)),
            "merged block bbox must span both source boxes"
        );
    }

    #[test]
    fn test_merge_lowercase_continuation() {
        let mut paragraphs = vec![
            make_body_paragraph("The regulation requires.", 12.0),
            make_body_paragraph("and all operators must comply", 12.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 1, "lowercase continuation should be merged");
    }

    /// 1710.02091 wraps its 20.7pt title at a loose pitch; the lowercase remainder is no
    /// heading on its own and was emitted as prose under a truncated title.
    #[test]
    fn should_merge_a_lowercase_remainder_into_its_heading() {
        let mut title = make_body_paragraph_at("A Bayesian spatial hierarchical model for extreme", 20.7, 700.0);
        title.heading_level = Some(1);
        let remainder = make_body_paragraph_at("precipitation in Great Britain", 20.7, 666.0);
        let mut paragraphs = vec![title, remainder];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 1, "the wrapped remainder belongs to the heading");
        assert_eq!(paragraphs[0].heading_level, Some(1));
        assert_eq!(paragraphs[0].lines.len(), 2);
    }

    #[test]
    fn should_keep_body_text_below_a_heading_separate() {
        let mut heading = make_body_paragraph_at("Results and discussion", 14.0, 700.0);
        heading.heading_level = Some(2);
        let smaller_body = make_body_paragraph_at("where the model is fitted to each site", 11.0, 684.0);
        let mut paragraphs = vec![heading.clone(), smaller_body];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(
            paragraphs.len(),
            2,
            "body text in a smaller tier is not the heading's remainder"
        );

        let mut terminated = heading;
        terminated.lines[0].segments[0].text = "Results and discussion.".to_string();
        let same_tier = make_body_paragraph_at("where the model is fitted", 14.0, 684.0);
        let mut paragraphs = vec![terminated, same_tier];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 2, "a terminated heading has no remainder");
    }

    #[test]
    fn test_no_merge_different_font_sizes() {
        let mut paragraphs = vec![
            make_body_paragraph("First paragraph", 12.0),
            make_body_paragraph("second paragraph", 16.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 2, "different font sizes should prevent merge");
    }

    #[test]
    fn test_merge_no_terminator() {
        let mut paragraphs = vec![
            make_body_paragraph("The regulation requires", 12.0),
            make_body_paragraph("All operators must comply", 12.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 1, "unterminated paragraph should merge with next");
    }

    #[test]
    fn test_no_merge_terminated_uppercase() {
        let mut paragraphs = vec![
            make_body_paragraph("The regulation requires compliance.", 12.0),
            make_body_paragraph("All operators must comply", 12.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(
            paragraphs.len(),
            2,
            "terminated paragraph + uppercase start should not merge"
        );
    }

    #[test]
    fn test_no_merge_across_bold_boundary() {
        // A bold header following unterminated body prose must not be absorbed as
        // a continuation — it should survive as its own paragraph for classification. ~keep
        let body = make_body_paragraph(
            "here is also available other sources of this Manual MetcalUser Guide",
            12.0,
        );
        let mut header = make_body_paragraph("Impaired Glucose Tolerance And Impaired Fasting Glucose ...", 12.0);
        header.is_bold = true;
        let mut paragraphs = vec![body, header];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 2, "bold header must not merge into non-bold prose");
        assert!(paragraphs[1].is_bold, "the bold header paragraph must be preserved");
    }

    /// Text of a paragraph's first line, joined from its segments.
    fn first_line_text(para: &PdfParagraph) -> String {
        para.lines
            .first()
            .map(|line| {
                line.segments
                    .iter()
                    .map(|s| s.text.trim())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default()
    }

    /// Regression for #1386 (defect #290): a run of consecutive numbered
    /// subsection headings at the same size and weight, one line-height apart,
    /// must survive as four separate paragraphs. None of them ends in `.?!:;`,
    /// so `continuation_signal` alone would merge the whole run into one element
    /// and a consumer deriving a section hierarchy would see only "1.3".
    #[test]
    fn should_not_merge_consecutive_numbered_section_headings() {
        let mut paragraphs = vec![
            make_body_paragraph_at("1.3 Gasinstallatie", 11.0, 700.0),
            make_body_paragraph_at("1.4 Elektrische installatie", 11.0, 686.0),
            make_body_paragraph_at("1.5 Waterinstallatie", 11.0, 672.0),
            make_body_paragraph_at("1.6 Ventilatie", 11.0, 658.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);

        assert_eq!(
            paragraphs.len(),
            4,
            "each numbered subsection heading must remain a separate element"
        );
        assert_eq!(first_line_text(&paragraphs[0]), "1.3 Gasinstallatie");
        assert_eq!(first_line_text(&paragraphs[1]), "1.4 Elektrische installatie");
        assert_eq!(first_line_text(&paragraphs[2]), "1.5 Waterinstallatie");
        assert_eq!(first_line_text(&paragraphs[3]), "1.6 Ventilatie");
    }

    /// The over-fire guard for #1386: prose whose first token is a bare year is
    /// NOT a section heading and must still merge with the unterminated line
    /// above it. `starts_with_section_number` returns `true` here — using it
    /// instead of `is_numbered_section_heading` would split ordinary prose.
    #[test]
    fn should_merge_prose_paragraph_starting_with_a_year() {
        let mut paragraphs = vec![
            make_body_paragraph_at("Het bestuur meldt", 11.0, 700.0),
            make_body_paragraph_at("2024 was een druk jaar", 11.0, 686.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);

        assert_eq!(
            paragraphs.len(),
            1,
            "prose beginning with a bare year is not a section heading and must stay one paragraph"
        );
        assert_eq!(paragraphs[0].lines.len(), 2, "both prose lines must be present");
    }

    /// Roman-numeral and single-level ALL-CAPS headings are the other two shapes
    /// `is_numbered_section_heading` accepts; both must block a merge.
    #[test]
    fn should_not_merge_roman_or_allcaps_numbered_headings() {
        let mut paragraphs = vec![
            make_body_paragraph_at("III. Scope", 11.0, 700.0),
            make_body_paragraph_at("IV. Results", 11.0, 686.0),
            make_body_paragraph_at("5. CONCLUSIONS", 11.0, 672.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);

        assert_eq!(
            paragraphs.len(),
            3,
            "roman and ALL-CAPS numbered headings must not merge"
        );
        assert_eq!(first_line_text(&paragraphs[0]), "III. Scope");
        assert_eq!(first_line_text(&paragraphs[1]), "IV. Results");
        assert_eq!(first_line_text(&paragraphs[2]), "5. CONCLUSIONS");
    }

    /// A single-level number followed by mixed-case text is a LIST item, not a
    /// section heading, so the guard must not fire on it — this pins the
    /// conservative boundary of the predicate the fix relies on.
    #[test]
    fn should_still_merge_single_level_mixed_case_numbering() {
        let mut paragraphs = vec![
            make_body_paragraph_at("De procedure verloopt als volgt", 11.0, 700.0),
            make_body_paragraph_at("1. Eerste stap in het proces", 11.0, 686.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);

        assert_eq!(
            paragraphs.len(),
            1,
            "'1. Eerste stap' is list-shaped, not a section heading; the guard must not fire"
        );
    }

    #[test]
    fn test_starts_with_lowercase_continuation_fn() {
        let para_lower = make_body_paragraph("and furthermore", 12.0);
        assert!(starts_with_lowercase_continuation(&para_lower));

        let para_upper = make_body_paragraph("Furthermore", 12.0);
        assert!(!starts_with_lowercase_continuation(&para_upper));
    }

    #[test]
    fn test_merge_clears_precomputed_text_on_heuristic_path() {
        let mut p1 = make_body_paragraph("een indicative", 12.0);
        p1.text = "een indicative".to_string();
        let mut p2 = make_body_paragraph("van toenemende merkbekendheid", 12.0);
        p2.text = "van toenemende merkbekendheid".to_string();
        let mut paragraphs = vec![p1, p2];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 1, "lowercase continuation should merge");
        assert!(
            paragraphs[0].text.is_empty(),
            "merged paragraph must clear pre-computed text so assembly joins from segments"
        );
        assert_eq!(paragraphs[0].lines.len(), 2, "both lines must be present after merge");
    }

    #[test]
    fn test_merge_struct_tree_path_text_stays_empty() {
        let mut paragraphs = vec![
            make_body_paragraph("first sentence without terminator", 12.0),
            make_body_paragraph("second continues here", 12.0),
        ];
        assert!(paragraphs[0].text.is_empty());
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(paragraphs.len(), 1);
        assert!(paragraphs[0].text.is_empty());
    }

    /// GH#1605. A numbered heading wrapping onto a SHORT continuation line was
    /// split in two, losing the section number from the second half.
    ///
    /// `heading_wraps_onto` gates the merge on the two lines' right edges landing
    /// within 2.0 font-sizes of each other. Its own doc comment states the correct
    /// rule -- a wrapping heading "fills its column before continuing below" --
    /// but that is a property of the FIRST line; the code instead measures the
    /// SECOND line's length, and a continuation is by definition whatever is left
    /// over. Measured from the reproducer at 12pt Helvetica-Bold, x=72:
    ///
    ///   page 1  |307.5 - 248.8| = 58.7pt  must MERGE  (tolerance 24pt -> split)
    ///   page 2  |307.5 - 325.5| = 18.0pt  must MERGE  (tolerance 24pt -> merge)
    ///   page 3  |374.2 - 402.7| = 28.5pt  must SPLIT  (tolerance 24pt -> split)
    ///
    /// The page that must merge has a LARGER edge difference than the page that
    /// must split, so the metric is anti-correlated with the answer and no
    /// tolerance can separate the three. ~keep
    fn wrapped_heading_paragraph(text: &str, x: f32, right_edge: f32, baseline_y: f32) -> PdfParagraph {
        use crate::pdf::hierarchy::SegmentData;
        let segments = vec![SegmentData {
            text: text.to_string(),
            x,
            y: baseline_y,
            width: right_edge - x,
            height: 12.0,
            font_size: 12.0,
            is_bold: true,
            is_italic: false,
            is_monospace: false,
            baseline_y,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
        }];
        let lines = vec![super::super::types::PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(baseline_y),
            dominant_font_size: 12.0,
            is_bold: true,
            is_monospace: false,
        }];
        let word_count = PdfParagraph::compute_word_count("", &lines);
        PdfParagraph {
            text: String::new(),
            lines,
            dominant_font_size: 12.0,
            heading_level: None,
            is_bold: true,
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
    fn numbered_heading_wrapping_onto_a_short_line_stays_one_paragraph() {
        let mut paragraphs = vec![
            wrapped_heading_paragraph("2.4 Aandachtspunten ten behoeve van de", 72.0, 307.5, 700.0),
            wrapped_heading_paragraph("watertechnische installatie", 72.0, 248.8, 684.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(
            paragraphs.len(),
            1,
            "GH#1605: a heading wrapping onto a short continuation must stay one paragraph; \
             the continuation starts lowercase and carries no section number of its own"
        );
    }

    #[test]
    fn numbered_heading_wrapping_onto_a_long_line_stays_one_paragraph() {
        let mut paragraphs = vec![
            wrapped_heading_paragraph("2.4 Aandachtspunten ten behoeve van de", 72.0, 307.5, 700.0),
            wrapped_heading_paragraph("watertechnische installatie en de meting", 72.0, 325.5, 684.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(
            paragraphs.len(),
            1,
            "GH#1605 control: this case already merged and must keep merging"
        );
    }

    #[test]
    fn numbered_heading_followed_by_unrelated_capitalised_text_still_splits() {
        let mut paragraphs = vec![
            wrapped_heading_paragraph("1.1.1 Pictogrammen in het installatievoorschrift", 72.0, 374.2, 700.0),
            wrapped_heading_paragraph("VOORZICHTIG / BELANGRIJK Procedures die schade", 72.0, 402.7, 684.0),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(
            paragraphs.len(),
            2,
            "GH#1605 negative control: unrelated capitalised text after a heading must NOT be absorbed"
        );
    }

    /// GH#1609: body prose beginning lowercase under a COMPLETE numbered heading
    /// carries the same lowercase signature as a wrap, and the first version of the
    /// GH#1605 fix merged it -- on the reporter's control page as well as the
    /// defective one. The heading's own line separates the two cases: a wrap fills
    /// its column, and this heading stops far short of the body's width.
    #[test]
    fn numbered_heading_followed_by_wider_lowercase_body_still_splits() {
        let mut paragraphs = vec![
            wrapped_heading_paragraph("3.1.7 Innovatie/ontwikkelingen", 104.42, 230.0, 700.0),
            wrapped_heading_paragraph(
                "innovatie ontwikkelingen toekomstige verwachten gebied",
                104.42,
                500.0,
                688.0,
            ),
        ];
        merge_continuation_paragraphs(&mut paragraphs);
        assert_eq!(
            paragraphs.len(),
            2,
            "a complete heading must not absorb wider body prose merely because it opens lowercase"
        );
    }

    /// GH#2115: a table row whose two cells each carry a `•` between two letters is not a list.
    #[test]
    fn bullets_glued_between_letters_do_not_split_a_paragraph() {
        let mut paragraphs = vec![make_body_paragraph(
            "rearedu abnnef beh uagegWettGr\u{2022}iarGnrnlee ei etrn haleuG Dee retrHegtnte\u{2022}abeiuanfer od rhaWib",
            8.0,
        )];
        split_embedded_list_items(&mut paragraphs);
        assert_eq!(paragraphs.len(), 1, "mid-word bullets must not split the paragraph");
        assert!(!paragraphs[0].is_list_item);
    }

    #[test]
    fn multiplication_dots_do_not_split_a_paragraph_into_list_items() {
        for formula in [
            "(1 − 0.2888 • 2) + (3) · 4",
            "Thus 2 · 3 · 4 · 5 means multiplication.",
            "2 • 3-4 + 5 • 6-7",
            "(2 • 3 • 4)",
            "[2 • 3 • 4 • 5]",
            "(1 + 2 • 3 • 4 • 5)",
            "(2 • 3-x) + (4 • 5-y)",
            "(2 • (3) • ((4)))",
            "[2 · {3} · [(4)]]",
            "2 · (3) · (4)",
            "2 • (3) • ((4))",
            "2 · 3-x + 4 · 5-y",
            "2 · 3-x · 4-y",
            "2 · 3-rate + 4 · 5-time",
            "2 · 3-in × 4-x · 5-y",
        ] {
            let mut paragraphs = vec![make_body_paragraph(formula, 10.0)];
            split_embedded_list_items(&mut paragraphs);
            assert_eq!(paragraphs.len(), 1, "{formula}");
            assert!(!paragraphs[0].is_list_item);
            assert_eq!(paragraphs[0].lines[0].segments[0].text, formula);
        }
    }

    /// 2310.02163: a middle dot between symbolic factors split a derivation into list items.
    #[test]
    fn middle_dots_between_symbols_do_not_split_a_formula() {
        for formula in [
            "X M = w i 1 \u{3a3} M (\u{b5} r) + 1 b i \u{b7} \u{3a3} M \u{2212}1 \u{b7} \u{b5}g,M (5.3)",
            "a \u{b7} b \u{b7} c",
            "the norm \u{b7} \u{2207}f \u{b7} \u{2202}x",
        ] {
            let mut paragraphs = vec![make_body_paragraph(formula, 10.0)];
            split_embedded_list_items(&mut paragraphs);
            assert_eq!(paragraphs.len(), 1, "{formula}");
            assert!(!paragraphs[0].is_list_item);
        }
        let mut paragraphs = vec![make_body_paragraph(
            "Options \u{b7} Static analysis \u{b7} Dynamic analysis",
            10.0,
        )];
        split_embedded_list_items(&mut paragraphs);
        assert_eq!(paragraphs.len(), 3, "a middle dot before a word still opens an item");
    }

    #[test]
    fn embedded_bullets_can_introduce_items_that_start_with_counts() {
        let mut paragraphs = vec![make_body_paragraph("Plan 2024 • 2 options • 3 modes", 10.0)];
        split_embedded_list_items(&mut paragraphs);
        assert_eq!(paragraphs.len(), 3);
        assert_eq!(paragraphs[0].lines[0].segments[0].text, "Plan 2024");
        for (item, expected) in paragraphs[1..].iter().zip(["2 options", "3 modes"]) {
            assert!(item.is_list_item);
            assert_eq!(item.lines[0].segments[0].text, expected);
        }
    }

    #[test]
    fn corroborated_explicit_bullets_split_hyphenated_counts() {
        for ((first_marker, second_marker), expected) in [
            (('•', '•'), ["2-pack", "3-pack"]),
            (('•', '•'), ["2-pack of filters", "3-pack of seals"]),
            (('•', '•'), ["2-pack (filters) for model 4", "3-pack of seals"]),
            (('•', '•'), ["2-in × 4-in lumber", "3-in screws"]),
            (('•', '•'), ["2-in × 4-in × 6-ft lumber", "3-in screws"]),
            (('•', '·'), ["2-pièces", "3-joints"]),
            (('•', '·'), ["2-pack for model 4", "3-pack of seals"]),
            (('·', '•'), ["2-pack for model 4", "3-pack of seals"]),
            (('·', '·'), ["2-pack for model 4", "3-pack of seals"]),
        ] {
            let text = format!(
                "Plan 2024 {first_marker} {} {second_marker} {}",
                expected[0], expected[1]
            );
            let mut paragraphs = vec![make_body_paragraph(&text, 10.0)];
            split_embedded_list_items(&mut paragraphs);
            assert_eq!(paragraphs.len(), 3, "{text}");
            assert!(!paragraphs[0].is_list_item);
            assert_eq!(paragraphs[0].lines[0].segments[0].text, "Plan 2024");
            for (item, expected) in paragraphs[1..].iter().zip(expected) {
                assert!(item.is_list_item);
                assert_eq!(item.lines[0].segments[0].text, expected);
            }
        }
    }

    #[test]
    fn embedded_bullets_split_numeric_only_items() {
        for intro in ["Available sizes", "Available sizes for model 2024"] {
            for expected in [["2", "3", "4"], ["(2)", "(3)", "((4))"]] {
                let text = format!("{intro} • {}", expected.join(" • "));
                let mut paragraphs = vec![make_body_paragraph(&text, 10.0)];
                split_embedded_list_items(&mut paragraphs);
                assert_eq!(paragraphs.len(), 4, "{text}");
                assert!(!paragraphs[0].is_list_item);
                assert_eq!(paragraphs[0].lines[0].segments[0].text, intro);
                for (item, expected) in paragraphs[1..].iter().zip(expected) {
                    assert!(item.is_list_item);
                    assert_eq!(item.lines[0].segments[0].text, expected);
                }
            }
        }
    }

    #[test]
    fn indented_middle_dot_rows_split_into_numeric_list_items() {
        let intro = "Available sizes for model 2024";
        for (last_marker_x, expected_count) in [(62.0, 3), (78.0, 1)] {
            let mut paragraph = legend_row(intro, 50.0, 700.0, 140.0, 10.0);
            let mut first_item = legend_row("·", 62.0, 686.0, 3.0, 10.0);
            first_item.lines[0]
                .segments
                .extend(legend_row("2", 74.0, 686.0, 5.0, 10.0).lines.remove(0).segments);
            paragraph.lines.extend(first_item.lines);
            paragraph
                .lines
                .extend(legend_row("· 3", last_marker_x, 672.0, 17.0, 10.0).lines);
            let mut paragraphs = vec![paragraph];
            split_embedded_list_items(&mut paragraphs);
            assert_eq!(paragraphs.len(), expected_count, "last marker x = {last_marker_x}");
            assert!(!paragraphs[0].is_list_item);
            assert_eq!(paragraphs[0].lines[0].segments[0].text, intro);
            for (item, expected) in paragraphs[1..].iter().zip(["2", "3"]) {
                assert!(item.is_list_item);
                assert_eq!(item.lines[0].segments[0].text, expected);
            }
        }
    }

    #[test]
    fn aligned_middle_dot_rows_preserve_wrapped_products() {
        for intro in [
            "2",
            "(2)",
            "Evaluate 1 + 2",
            "Evaluate 1−2",
            "Evaluate 1 + (2)",
            "(1 + (2))",
            "Evaluate [1 + { (2) } ]",
        ] {
            let mut paragraph = legend_row(intro, 50.0, 700.0, 60.0, 10.0);
            paragraph.lines.extend(legend_row("· 3", 62.0, 686.0, 17.0, 10.0).lines);
            paragraph.lines.extend(legend_row("· 4", 62.0, 672.0, 17.0, 10.0).lines);
            let mut paragraphs = vec![paragraph];
            split_embedded_list_items(&mut paragraphs);
            assert_eq!(paragraphs.len(), 1, "{intro}");
            assert!(!paragraphs[0].is_list_item);
            let rows: Vec<_> = paragraphs[0]
                .lines
                .iter()
                .map(|line| line.segments[0].text.as_str())
                .collect();
            assert_eq!(rows, [intro, "· 3", "· 4"]);
        }
    }

    #[test]
    fn mixed_spacing_in_multiplication_keeps_the_paragraph() {
        for text in [
            "Thus 2 ·3 · 4 means multiplication",
            "Thus 2·3 ·4 means multiplication",
            "Thus 2·3 ·4 ·5 means multiplication",
            "2 · 3 · 4 · 5",
            "Multiply 2 · 3 · 4 · 5",
            "The result is 2 · 3 · 4 · 5.",
            "The result is 2 · 3 · 4 · 5",
            "Available sizes for model 2024 · 2 · 3 · 4",
            "Evaluate 1 + 2 · 3 · 4 · 5",
        ] {
            assert!(embedded_bullet_positions(text).is_empty(), "{text}");
            let mut paragraphs = vec![make_body_paragraph(text, 10.0)];
            split_embedded_list_items(&mut paragraphs);
            assert_eq!(paragraphs.len(), 1, "{text}");
            assert!(!paragraphs[0].is_list_item);
            assert_eq!(paragraphs[0].lines[0].segments[0].text, text);
        }
    }

    #[test]
    fn attached_decimal_table_dots_keep_the_paragraph() {
        let text = "Values 12 ·34 56·78";
        assert_eq!(embedded_bullet_positions(text), vec![10]);
        let mut paragraphs = vec![make_body_paragraph(text, 10.0)];
        split_embedded_list_items(&mut paragraphs);
        assert_eq!(paragraphs.len(), 1);
        assert!(!paragraphs[0].is_list_item);
        assert_eq!(paragraphs[0].lines[0].segments[0].text, text);
    }

    /// Items split off a paragraph keep their word spaces: word-per-segment items with zero
    /// geometry were welded into one word by assembly (GH#2115).
    #[test]
    fn spaced_inline_bullets_split_into_items_that_keep_their_spaces() {
        let mut paragraphs = vec![make_body_paragraph(
            "Features \u{2022} fast start \u{2022} low memory use",
            10.0,
        )];
        split_embedded_list_items(&mut paragraphs);
        assert_eq!(paragraphs.len(), 3);
        assert!(!paragraphs[0].is_list_item);
        assert!(paragraphs[1].is_list_item && paragraphs[2].is_list_item);
        for (paragraph, expected) in paragraphs[1..].iter().zip(["fast start", "low memory use"]) {
            let segments = &paragraph.lines[0].segments;
            assert_eq!(
                segments.len(),
                1,
                "an item is one segment so its words are never welded"
            );
            assert_eq!(segments[0].text, expected);
        }
    }

    /// GH#3905: a middle dot the source drew between the fields of one row separates them; a
    /// bullet the source drew there, which text repair also turned into a middle dot, still
    /// opens items.
    #[test]
    fn source_middle_dots_inside_a_row_do_not_split_it() {
        let row = "Stadt Musterstadt \u{b7} Marktplatz 1 \u{b7} 12345 Musterstadt";
        let mut paragraphs = vec![make_body_paragraph(row, 10.0)];
        split_embedded_list_items_with_sources(&mut paragraphs, &[vec!['\u{b7}', '\u{b7}']]);
        assert_eq!(paragraphs.len(), 1);
        assert!(!paragraphs[0].is_list_item);
        assert_eq!(paragraphs[0].lines[0].segments[0].text, row);

        let mut paragraphs = vec![make_body_paragraph(row, 10.0)];
        split_embedded_list_items_with_sources(&mut paragraphs, &[vec!['\u{2022}', '\u{2022}']]);
        let texts: Vec<_> = paragraphs
            .iter()
            .map(|paragraph| (paragraph.is_list_item, paragraph.lines[0].segments[0].text.as_str()))
            .collect();
        assert_eq!(
            texts,
            [
                (false, "Stadt Musterstadt"),
                (true, "Marktplatz 1"),
                (true, "12345 Musterstadt")
            ]
        );
    }

    #[test]
    fn source_middle_dots_that_open_rows_still_split_items() {
        let mut paragraph = make_body_paragraph("Options", 10.0);
        paragraph
            .lines
            .extend(make_body_paragraph_at("\u{b7} Static analysis", 10.0, 688.0).lines);
        paragraph
            .lines
            .extend(make_body_paragraph_at("\u{b7} Dynamic analysis", 10.0, 676.0).lines);
        let mut paragraphs = vec![paragraph];
        split_embedded_list_items_with_sources(&mut paragraphs, &[vec!['\u{b7}', '\u{b7}']]);
        let texts: Vec<_> = paragraphs
            .iter()
            .map(|paragraph| (paragraph.is_list_item, paragraph.lines[0].segments[0].text.as_str()))
            .collect();
        assert_eq!(
            texts,
            [
                (false, "Options"),
                (true, "Static analysis"),
                (true, "Dynamic analysis")
            ]
        );
    }
}
