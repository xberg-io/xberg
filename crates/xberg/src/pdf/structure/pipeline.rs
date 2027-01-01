//! Main PDF-to-Markdown pipeline orchestrator (native backend).

use std::borrow::Cow;
use std::rc::Rc;

#[cfg(not(target_arch = "wasm32"))]
use crate::core::config::concurrency::ForkSafeCollect as _;
use crate::pdf::bookmarks::PdfOutlineEntry;
use crate::pdf::error::Result;
use crate::pdf::hierarchy::{BoundingBox, SegmentData, TextBlock, assign_heading_levels_smart, cluster_font_sizes};
#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;

use self::tables::*;
#[cfg(test)]
use super::assembly::assemble_internal_document;
use super::classify::effective_text as paragraph_text_raw;
#[cfg(test)]
use super::classify::is_body_size_bold_heading_candidate;
use super::classify::{
    body_size_bold_signal_text, classify_formula_paragraphs, classify_paragraphs, demote_heading_runs,
    demote_running_text_size_headings, demote_structure_annotation_headings, demote_unnumbered_subsections,
    is_body_size_bold_signal, is_numbered_section_heading, level_numbered_headings_by_depth,
    level_outline_enumerated_headings, mark_arxiv_noise, mark_cross_page_repeating_short_text,
    mark_cross_page_repeating_text, reads_as_body_size_bold_heading, reads_as_short_section_title, reads_vertically,
    refine_heading_hierarchy,
};
use super::constants::{
    FULL_LINE_FRACTION, MAX_HEADING_WORD_COUNT, MIN_BLOCKS_FOR_FONT_HEADING, MIN_HEADING_FONT_GAP,
    MIN_HEADING_FONT_RATIO,
};
use super::lines::{crosses_visual_line_break, is_cjk_char, is_kerned_pair, segments_need_space};
use super::paragraphs::{
    accent_letter_over_formula_start, merge_continuation_paragraphs, merge_continuation_paragraphs_keeping_apart,
    source_bullet_glyphs, split_embedded_list_items_with_sources,
};
use super::text_repair::{
    MIN_LIGATURE_WITNESS_WORD_LEN, TextReplacement, WordWitnesses, apply_to_all_segments, clean_duplicate_punctuation,
    collapse_spaced_hyphens, expand_ligatures, expand_ligatures_mapped, finalize_hyphens, finalize_hyphens_mapped,
    normalize_text_encoding_with_inferred_spaces, normalize_unicode_text, normalize_unicode_text_mapped,
    repair_ligature_spaces,
};
use super::types::{LayoutHint, LayoutHintClass, LineEnd, PdfLine, PdfParagraph};

mod linked_footnote;
mod upright_labels;

const SPARSE_REPEATED_TIER_MIN_PAGES: usize = 2;
const SPARSE_FONT_TIER_CLUSTER_COUNT: usize = 2;
const MIN_BODY_SIZE_BOLD_SIGNALS: usize = 3;
const MAX_OTHER_HEADING_RATIO: usize = 2;
const BODY_SIZE_BOLD_ALIGNMENT_TOLERANCE_EM: f32 = 1.5;
const MIN_OPENED_BODY_WORDS: usize = 4;
const MAX_SHORT_TITLE_REPEATS: usize = 2;
const BODY_SIZE_HEADING_LEVEL: u8 = 3;
/// Bold body-size sections are the top section tier of a document that has no
/// other heading, under an implied title. ~keep
const HEADINGLESS_BODY_SIZE_HEADING_LEVEL: u8 = 2;
const SAME_ROW_MIN_VERTICAL_OVERLAP_RATIO: f32 = 0.5;
/// Font-size "same tier" tolerance (absolute, in the unit `font_size` happens to carry —
/// points for native PDFs, a render-DPI-dependent pixel measurement for OCR segments).
///
/// This IS scale-dependent, and a naive ratio-of-centroid conversion was tried and
/// reverted: forcing `cluster_font_sizes(_, 2)` on a sparse (<5 block) document routinely
/// produces two centroids that are themselves not tight (e.g. a genuine 22pt/21pt/12pt
/// three-tier native document forced into k=2 merges 22 and 21 into one ~21.7 centroid).
/// The tight 0.5pt absolute tolerance deliberately rejects that merge as "not narrow
/// enough" via `has_only_two_narrow_font_tiers`, which is what keeps a non-repeated 21pt
/// "Display prose" line (see `test_build_heading_map_sparse_multi_page_does_not_promote_
/// non_repeated_intermediate_tier`) out of the repeated-heading cluster. A ratio tolerance
/// wide enough to be useful for OCR pixel noise (e.g. 5% of a ~21px cluster) is also wide
/// enough to swallow that native 0.667pt merge slop, which flips `find_heading_level` from
/// `None` to `Some(2)` for the 21pt line and regresses that guard. No tolerance value is
/// simultaneously tight enough to guard native merge slop and loose enough for OCR pixel
/// noise, because both slop magnitudes scale with the *same* input (the forced-k=2
/// centroid), so this stays absolute — see the report for the full trade-off. ~keep
const SPARSE_FONT_TIER_TOLERANCE: f32 = 0.5;
// A tier repeated at the top of multiple pages represents peer sections, not a
// unique document title; reserve H1 for a title and emit these sections as H2. ~keep
const SPARSE_REPEATED_TIER_HEADING_LEVEL: u8 = 2;

mod column_edge;
mod column_join;
mod hard_ends;
mod loose_entries;
mod margin_folios;
mod numbered_listing;
mod prose_rows;
mod script_evidence;
mod stray_scripts;
mod tables;

type HeadingMap = Vec<(f32, Option<u8>)>;

/// Lowercased `(left, right)` word pairs the document itself writes as a single
/// hyphenated token elsewhere in the text, gathered once per document (#1543).
/// Threaded alongside [`HeadingMap`] as a document-scoped shared reference. ~keep
pub(crate) type HyphenWitnesses = ahash::AHashSet<(String, String)>;

/// Document-scoped text-repair evidence, collected once per document by
/// [`collect_hyphen_witnesses`] and [`collect_word_witnesses`] and threaded through
/// paragraph assembly as a single shared reference, alongside [`HeadingMap`]. ~keep
#[derive(Default)]
struct TextRepairWitnesses {
    hyphens: HyphenWitnesses,
    words: WordWitnesses,
    /// OCR places no glyph geometry, so a space after a ligature there is not a measured word gap.
    ocr_text: bool,
}

fn sparse_multi_page_heading_map(
    all_page_segments: &[Vec<SegmentData>],
    heuristic_pages: &[usize],
    all_blocks: &[TextBlock],
    has_struct_tree_blocks: bool,
) -> Result<Option<HeadingMap>> {
    if has_struct_tree_blocks || heuristic_pages.len() < SPARSE_REPEATED_TIER_MIN_PAGES {
        return Ok(None);
    }

    let clusters = cluster_font_sizes(all_blocks, SPARSE_FONT_TIER_CLUSTER_COUNT)?;
    if clusters.len() != SPARSE_FONT_TIER_CLUSTER_COUNT {
        return Ok(None);
    }

    let has_only_two_narrow_font_tiers = all_blocks.iter().all(|block| {
        block.font_size.is_finite()
            && clusters
                .iter()
                .any(|cluster| (block.font_size - cluster.centroid).abs() <= SPARSE_FONT_TIER_TOLERANCE)
    });
    if !has_only_two_narrow_font_tiers {
        return Ok(None);
    }

    let heading_font_size = clusters[0].centroid;
    let body_font_size = clusters[1].centroid;
    let has_distinct_body_tier = heading_font_size - body_font_size > SPARSE_FONT_TIER_TOLERANCE;
    let clears_font_gate = heading_font_size >= body_font_size * MIN_HEADING_FONT_RATIO
        && heading_font_size >= body_font_size + MIN_HEADING_FONT_GAP;
    if !has_distinct_body_tier || !clears_font_gate {
        return Ok(None);
    }

    let repeated_pages: ahash::AHashSet<usize> = heuristic_pages
        .iter()
        .copied()
        .filter(|&page_index| {
            all_page_segments[page_index]
                .iter()
                .find(|segment| !segment.text.trim().is_empty())
                .is_some_and(|segment| {
                    segment.font_size.is_finite()
                        && (segment.font_size - heading_font_size).abs() <= SPARSE_FONT_TIER_TOLERANCE
                })
        })
        .collect();
    if repeated_pages.len() < SPARSE_REPEATED_TIER_MIN_PAGES {
        return Ok(None);
    }

    Ok(Some(
        clusters
            .iter()
            .map(|cluster| {
                let level = ((cluster.centroid - heading_font_size).abs() <= SPARSE_FONT_TIER_TOLERANCE)
                    .then_some(SPARSE_REPEATED_TIER_HEADING_LEVEL);
                (cluster.centroid, level)
            })
            .collect(),
    ))
}

/// Stage 2: Cluster font sizes globally and assign heading levels.
///
/// Returns (heading_map, set of struct-tree page indices needing font-size classification).
#[allow(clippy::type_complexity)]
fn build_heading_map(
    all_page_segments: &[Vec<SegmentData>],
    struct_tree_results: &[Option<Vec<PdfParagraph>>],
    heuristic_pages: &[usize],
    k_clusters: usize,
) -> Result<(Vec<(f32, Option<u8>)>, ahash::AHashSet<usize>)> {
    let struct_tree_needs_classify: ahash::AHashSet<usize> = struct_tree_results
        .iter()
        .enumerate()
        .filter_map(|(i, result)| {
            result.as_ref().and_then(|paragraphs| {
                let has_headings = paragraphs.iter().any(|p| p.heading_level.is_some());
                let has_untagged_bold = paragraphs
                    .iter()
                    .any(|p| p.heading_level.is_none() && p.is_bold && !p.is_list_item);
                if (!has_headings && has_font_size_variation(paragraphs)) || has_untagged_bold {
                    Some(i)
                } else {
                    None
                }
            })
        })
        .collect();

    let mut all_blocks: Vec<TextBlock> = Vec::new();
    let empty_bbox = BoundingBox {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    };
    // The text is carried so `assign_heading_levels_smart` can pick the body
    // cluster by character mass (char-weighted body size). Leaving it empty makes
    // every cluster tie at length 0, so `max_by_key` falls back to the smallest
    // font as "body" and over-promotes every larger run to a heading. ~keep
    for &i in heuristic_pages {
        for seg in &all_page_segments[i] {
            // A line only the second read of a merged scan page holds adds no block, and a line it
            // reworded counts the first read's text: the second read adds body text, not font mass. ~keep
            let counted = seg.heading_text.as_deref().unwrap_or(&seg.text);
            if seg.text.trim().is_empty() || counted.trim().is_empty() {
                continue;
            }
            all_blocks.push(TextBlock {
                text: counted.to_owned(),
                bbox: empty_bbox,
                font_size: seg.font_size,
            });
        }
    }
    for &i in &struct_tree_needs_classify {
        if let Some(paragraphs) = &struct_tree_results[i] {
            for para in paragraphs {
                let text = if !para.text.is_empty() {
                    para.text.clone()
                } else {
                    para.lines
                        .iter()
                        .flat_map(|l| l.segments.iter())
                        .map(|s| s.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                all_blocks.push(TextBlock {
                    text,
                    bbox: empty_bbox,
                    font_size: para.dominant_font_size,
                });
            }
        }
    }

    let paragraph_count = all_blocks.len();
    let heading_map = if all_blocks.is_empty() {
        Vec::new()
    } else if paragraph_count < MIN_BLOCKS_FOR_FONT_HEADING {
        if let Some(map) = sparse_multi_page_heading_map(
            all_page_segments,
            heuristic_pages,
            &all_blocks,
            !struct_tree_needs_classify.is_empty(),
        )? {
            tracing::debug!(
                paragraph_count,
                "heading map: promoting a repeated sparse font tier across pages"
            );
            map
        } else {
            // Sparsity gate: too few text blocks to establish a reliable body-font
            // baseline. Return a body-only map (every cluster centroid mapped to
            // `None`) and skip both k-means heading promotion and the fallback
            // title promotion, so a lone larger line on a cover/title/one-line
            // document is not over-promoted to a heading. ~keep
            tracing::debug!(
                paragraph_count,
                min_blocks = MIN_BLOCKS_FOR_FONT_HEADING,
                "heading map: document too sparse for font-size heading inference; suppressing promotion"
            );
            let clusters = cluster_font_sizes(&all_blocks, 1)?;
            clusters.iter().map(|c| (c.centroid, None)).collect()
        }
    } else {
        let effective_k = if paragraph_count < 20 {
            k_clusters.min(2usize.max(paragraph_count / 4))
        } else {
            k_clusters
        };

        let clusters = cluster_font_sizes(&all_blocks, effective_k)?;
        let mut map = assign_heading_levels_smart(&clusters, MIN_HEADING_FONT_RATIO);

        let has_any_heading = map.iter().any(|(_, level)| level.is_some());
        if !has_any_heading && !heuristic_pages.is_empty() {
            let first_page = heuristic_pages[0];
            let first_seg_font = all_page_segments[first_page]
                .iter()
                .find(|s| !s.text.trim().is_empty())
                .map(|s| s.font_size);

            if let Some(first_font) = first_seg_font {
                let mut sizes: Vec<f32> = all_blocks.iter().map(|b| b.font_size).collect();
                sizes.sort_by(|a, b| a.total_cmp(b));
                let median = if sizes.is_empty() { 0.0 } else { sizes[sizes.len() / 2] };

                if median > 0.0
                    && first_font >= median * 1.2
                    // Absolute-unit match tolerance; kept as-is for the same reason
                    // `SPARSE_FONT_TIER_TOLERANCE` was kept absolute — see its doc comment.
                    && let Some(entry) = map.iter_mut().find(|(fs, _)| (*fs - first_font).abs() < 0.5)
                {
                    entry.1 = Some(1);
                }
            }
        }

        map
    };

    Ok((heading_map, struct_tree_needs_classify))
}

fn bbox_coordinates_are_finite(bbox: (f32, f32, f32, f32)) -> bool {
    let (left, bottom, right, top) = bbox;
    left.is_finite() && bottom.is_finite() && right.is_finite() && top.is_finite()
}

fn shares_same_text_row(candidate: &PdfParagraph, following: &PdfParagraph, is_same_page: bool) -> bool {
    if !is_same_page {
        return false;
    }
    let (Some(candidate_bbox), Some(following_bbox)) = (candidate.block_bbox, following.block_bbox) else {
        return false;
    };
    if !bbox_coordinates_are_finite(candidate_bbox) || !bbox_coordinates_are_finite(following_bbox) {
        return false;
    }

    let candidate_bottom = candidate_bbox.1.min(candidate_bbox.3);
    let candidate_top = candidate_bbox.1.max(candidate_bbox.3);
    // The row is the following paragraph's first line, not its block: a paragraph that runs
    // on into the next column spans the page's height, so its block overlaps every row of the
    // column the candidate sits in. 2026-14578 lost `Summary of Request` and four more
    // section titles that way. ~keep
    let block_bottom = following_bbox.1.min(following_bbox.3);
    let block_top = following_bbox.1.max(following_bbox.3);
    let (following_bottom, following_top) = first_line_vertical_extent(following)
        .filter(|&(bottom, top)| bottom >= block_bottom && top <= block_top)
        .unwrap_or((block_bottom, block_top));
    let minimum_height = (candidate_top - candidate_bottom).min(following_top - following_bottom);
    let overlap = candidate_top.min(following_top) - candidate_bottom.max(following_bottom);
    minimum_height > 0.0 && overlap.max(0.0) / minimum_height >= SAME_ROW_MIN_VERTICAL_OVERLAP_RATIO
}

/// Bottom and top of a paragraph's first line, in the same space as `block_bbox`.
fn first_line_vertical_extent(paragraph: &PdfParagraph) -> Option<(f32, f32)> {
    let segments = &paragraph.lines.first()?.segments;
    let bottom = segments
        .iter()
        .map(|segment| segment.baseline_y)
        .fold(f32::MAX, f32::min);
    let top = segments
        .iter()
        .map(|segment| segment.baseline_y + segment.height)
        .fold(f32::MIN, f32::max);
    (bottom.is_finite() && top.is_finite() && bottom <= top && !segments.is_empty()).then_some((bottom, top))
}

fn opens_aligned_body_block(
    candidate: &PdfParagraph,
    following: &PdfParagraph,
    body_font_size: f32,
    is_same_page: bool,
) -> bool {
    if following.word_count < MIN_OPENED_BODY_WORDS
        || following.heading_level.is_some()
        || is_body_size_bold_signal(following, body_font_size)
    {
        return false;
    }

    if candidate
        .block_bbox
        .is_some_and(|bbox| !bbox_coordinates_are_finite(bbox))
        || following
            .block_bbox
            .is_some_and(|bbox| !bbox_coordinates_are_finite(bbox))
    {
        return false;
    }
    let (Some(candidate_bbox), Some(following_bbox)) = (candidate.block_bbox, following.block_bbox) else {
        return true;
    };

    if shares_same_text_row(candidate, following, is_same_page) {
        return false;
    }

    let candidate_left = candidate_bbox.0.min(candidate_bbox.2);
    let following_left = following_bbox.0.min(following_bbox.2);
    candidate_left <= following_left + body_font_size * BODY_SIZE_BOLD_ALIGNMENT_TOLERANCE_EM
}

fn is_explicit_numbered_body_size_section(text: &str) -> bool {
    let trimmed = text.trim();
    if !is_numbered_section_heading(trimmed) {
        return false;
    }

    let bytes = trimmed.as_bytes();
    let roman_prefix_length = bytes
        .iter()
        .position(|byte| !b"IVXLCDM".contains(byte))
        .unwrap_or(bytes.len());
    if roman_prefix_length == 0 || bytes.get(roman_prefix_length) != Some(&b' ') {
        return true;
    }

    let remainder = trimmed[roman_prefix_length..].trim_start();
    remainder.chars().any(char::is_alphabetic)
        && remainder
            .chars()
            .filter(|character| character.is_alphabetic())
            .all(char::is_uppercase)
}

/// `candidates[page][index]` says whether that paragraph is a heading candidate.
fn body_size_heading_eligibility(
    all_pages: &[Vec<PdfParagraph>],
    body_font_size: f32,
    candidates: &[Vec<bool>],
) -> Vec<Vec<bool>> {
    let mut next_content: Option<(usize, &PdfParagraph)> = None;
    let mut eligibility = Vec::with_capacity(all_pages.len());
    for (page_index, page) in all_pages.iter().enumerate().rev() {
        let mut page_eligibility = Vec::with_capacity(page.len());
        for (index, paragraph) in page.iter().enumerate().rev() {
            let is_candidate = candidates[page_index][index];
            let is_explicit_section = || is_explicit_numbered_body_size_section(paragraph_text_raw(paragraph).trim());
            let has_non_finite_geometry = paragraph
                .block_bbox
                .is_some_and(|bbox| !bbox_coordinates_are_finite(bbox))
                || next_content.is_some_and(|(_, following)| {
                    following
                        .block_bbox
                        .is_some_and(|bbox| !bbox_coordinates_are_finite(bbox))
                });
            page_eligibility.push(
                is_candidate
                    && !has_non_finite_geometry
                    && if is_explicit_section() {
                        !next_content.is_some_and(|(following_page_index, following)| {
                            shares_same_text_row(paragraph, following, page_index == following_page_index)
                        })
                    } else {
                        next_content.is_some_and(|(following_page_index, following)| {
                            opens_aligned_body_block(
                                paragraph,
                                following,
                                body_font_size,
                                page_index == following_page_index,
                            )
                        })
                    },
            );
            if paragraph.word_count > 0 && !paragraph.is_page_furniture {
                next_content = Some((page_index, paragraph));
            }
        }
        page_eligibility.reverse();
        eligibility.push(page_eligibility);
    }
    eligibility.reverse();
    eligibility
}

/// Centroid of the heading map's body cluster: the non-heading cluster that carries
/// the most text, which is how `assign_heading_levels_smart` chose it.
///
/// The first non-heading entry of the descending map is not that cluster when a
/// slightly larger tier stays under the heading ratio. Measured on a Federal Register
/// rule (2026-14578, clusters 10.1 / 8.9 / 6.2pt) the first entry was the 10.1pt
/// running-head tier, so every 9pt bold section heading failed the body-size test
/// and the document emitted no headings at all. ~keep
fn body_cluster_font_size(heading_map: &[(f32, Option<u8>)], all_page_segments: &[Vec<SegmentData>]) -> Option<f32> {
    let mut text_mass = vec![0usize; heading_map.len()];
    for segment in all_page_segments.iter().flatten() {
        if segment.text.trim().is_empty() || !segment.font_size.is_finite() {
            continue;
        }
        let nearest = heading_map
            .iter()
            .enumerate()
            .min_by(|(_, (left, _)), (_, (right, _))| {
                (left - segment.font_size)
                    .abs()
                    .total_cmp(&(right - segment.font_size).abs())
            })
            .map(|(index, _)| index);
        if let Some(index) = nearest {
            text_mass[index] += segment.text.len();
        }
    }
    heading_map
        .iter()
        .zip(text_mass)
        .filter(|((_, level), mass)| level.is_none() && *mass > 0)
        .max_by_key(|(_, mass)| *mass)
        .map(|((size, _), _)| *size)
}

fn promote_repeated_body_size_bold_headings(all_pages: &mut [Vec<PdfParagraph>], body_font_size: Option<f32>) {
    let Some(body_font_size) = body_font_size else {
        return;
    };
    let joins = join_wrapped_bold_titles(all_pages, body_font_size);
    let other_heading_count = all_pages
        .iter()
        .flatten()
        .filter(|paragraph| paragraph.heading_level.is_some())
        .count();
    // With no other heading in the document, bold body-size lines are its only
    // heading convention, so one- and two-word titles (`Introduction`, `Background`)
    // count too: 1004.1028 and 2026-14578 emitted no heading at all without them.
    // Where another heading system exists the short form stays a label. ~keep
    let headingless = other_heading_count == 0;
    let titles: Vec<Vec<BodySizeTitle>> = all_pages
        .iter()
        .map(|page| {
            page.iter()
                .map(|paragraph| body_size_title(paragraph, body_font_size, headingless))
                .collect()
        })
        .collect();
    // A short bold line repeated on many pages (`Federal Register` atop rotated table pages)
    // is a running label, not a section; a real title repeats at most per rule or chapter.
    let mut short_title_counts = ahash::AHashMap::<&str, usize>::new();
    for key in titles.iter().flatten().filter_map(|title| title.short_title.as_deref()) {
        *short_title_counts.entry(key).or_default() += 1;
    }
    let candidates: Vec<Vec<bool>> = titles
        .iter()
        .map(|page| {
            page.iter()
                .map(|title| {
                    title.candidate
                        || title
                            .short_title
                            .as_deref()
                            .is_some_and(|key| short_title_counts[key] <= MAX_SHORT_TITLE_REPEATS)
                })
                .collect()
        })
        .collect();
    let eligible = body_size_heading_eligibility(all_pages, body_font_size, &candidates);
    let signal_count = eligible.iter().flatten().filter(|&&is_eligible| is_eligible).count();
    if signal_count >= MIN_BODY_SIZE_BOLD_SIGNALS
        && signal_count > other_heading_count.saturating_mul(MAX_OTHER_HEADING_RATIO)
    {
        let level = if headingless {
            HEADINGLESS_BODY_SIZE_HEADING_LEVEL
        } else {
            BODY_SIZE_HEADING_LEVEL
        };
        for (page, page_eligibility) in all_pages.iter_mut().zip(eligible) {
            for (paragraph, is_eligible) in page.iter_mut().zip(page_eligibility) {
                if is_eligible {
                    paragraph.heading_level = Some(level);
                }
            }
        }
    }
    split_unpromoted_titles(all_pages, joins);
}

/// Baseline pitch, in body font sizes, within which the next bold paragraph is the following
/// line of the same title rather than a title of its own. Tighter than classify's
/// `WRAPPED_TITLE_MAX_PITCH_EM` (2.0) for display titles: a body-size title sits among body
/// paragraphs, whose gap a 2.0 em pitch would bridge, while display titles are set loose. ~keep
const WRAPPED_TITLE_MAX_LINE_PITCH_EM: f32 = 1.6;

/// Join a body-size bold title with the bold lines it wraps onto in its column.
///
/// The line grouper ends a paragraph after a numbered section line, so 2026-13845's
/// `IV. Proposed Action and Request for` and `V. Statutory and Executive Order` were
/// promoted alone and their remainders (`Public Comment`, `Reviews`) followed as bold
/// prose. A following bold paragraph in the title's size, on the next line, is joined when
/// the title is unterminated, the follower opens no section of its own, and the joined block
/// still reads as one title in one column (see [`is_body_size_bold_signal`]).
///
/// The join is provisional: it returns the paragraphs each join consumed, and
/// [`split_unpromoted_titles`] restores them where the joined block is not promoted.
fn join_wrapped_bold_titles(all_pages: &mut [Vec<PdfParagraph>], body_font_size: f32) -> Vec<WrappedTitleJoin> {
    let mut joins: Vec<WrappedTitleJoin> = Vec::new();
    for (page_index, page) in all_pages.iter_mut().enumerate() {
        let mut index = 0;
        while index + 1 < page.len() {
            let joined = continues_bold_title(&page[index], &page[index + 1], body_font_size)
                .then(|| joined_paragraph(&page[index], &page[index + 1]))
                .filter(|joined| is_body_size_bold_signal(joined, body_font_size));
            if let Some(joined) = joined {
                let title = std::mem::replace(&mut page[index], joined);
                let follower = page.remove(index + 1);
                let extends_last_join = joins
                    .last()
                    .is_some_and(|join| join.page == page_index && join.index == index);
                if extends_last_join && let Some(join) = joins.last_mut() {
                    join.originals.push(follower);
                } else {
                    joins.push(WrappedTitleJoin {
                        page: page_index,
                        index,
                        originals: vec![title, follower],
                    });
                }
            } else {
                index += 1;
            }
        }
    }
    joins
}

/// The source paragraphs one provisional title join replaced at `all_pages[page][index]`.
struct WrappedTitleJoin {
    page: usize,
    index: usize,
    originals: Vec<PdfParagraph>,
}

/// Undo every join whose block did not become a heading: two adjacent bold paragraphs are
/// one title only when the document's bold body-size convention promotes them.
fn split_unpromoted_titles(all_pages: &mut [Vec<PdfParagraph>], joins: Vec<WrappedTitleJoin>) {
    for join in joins.into_iter().rev() {
        let page = &mut all_pages[join.page];
        if page[join.index].heading_level.is_none() {
            page.splice(join.index..=join.index, join.originals);
        }
    }
}

fn continues_bold_title(title: &PdfParagraph, next: &PdfParagraph, body_font_size: f32) -> bool {
    let plain = |paragraph: &PdfParagraph| {
        paragraph.heading_level.is_none()
            && paragraph.is_bold
            && !paragraph.is_list_item
            && !paragraph.is_code_block
            && !paragraph.is_formula
            && !paragraph.is_page_furniture
    };
    let pitch = title
        .lines
        .last()
        .and_then(|line| line.baseline_y)
        .zip(next.lines.first().and_then(|line| line.baseline_y))
        .map(|(above, below)| above - below);
    let title_text = paragraph_text_raw(title);
    plain(title)
        && plain(next)
        && (title.dominant_font_size - next.dominant_font_size).abs() <= 0.5
        && pitch.is_some_and(|pitch| pitch > 0.0 && pitch <= body_font_size * WRAPPED_TITLE_MAX_LINE_PITCH_EM)
        && !title_text.trim_end().ends_with(['.', ':', ';', '!', '?'])
        && !is_numbered_section_heading(paragraph_text_raw(next).trim())
}

fn joined_paragraph(title: &PdfParagraph, next: &PdfParagraph) -> PdfParagraph {
    let mut joined = title.clone();
    joined.lines.extend(next.lines.iter().cloned());
    joined.block_bbox = super::geometry::union_bbox(title.block_bbox, next.block_bbox);
    joined.text.clear();
    joined.word_count = PdfParagraph::compute_word_count("", &joined.lines);
    joined
}

/// What one paragraph offers the bold body-size heading convention, judged once.
struct BodySizeTitle {
    /// A body-size bold signal that reads as a heading on its own evidence.
    candidate: bool,
    /// In a headingless document, the count key of a one- or two-word section title.
    short_title: Option<String>,
}

fn body_size_title(paragraph: &PdfParagraph, body_font_size: f32, headingless: bool) -> BodySizeTitle {
    let Some(text) = body_size_bold_signal_text(paragraph, body_font_size) else {
        return BodySizeTitle {
            candidate: false,
            short_title: None,
        };
    };
    let trimmed = text.trim();
    BodySizeTitle {
        candidate: reads_as_body_size_bold_heading(paragraph, trimmed),
        short_title: (headingless && reads_as_short_section_title(paragraph, trimmed))
            .then(|| paragraph_text_raw(paragraph).trim().to_string()),
    }
}

/// Build a heading map from structure-tree-assigned roles on segments.
///
/// Instead of clustering font sizes heuristically, this examines the
/// `assigned_role` field on each segment (populated from the PDF structure tree).
/// Each unique font size is mapped to the heading level most commonly assigned
/// to segments at that size. Font sizes with no assigned role are treated as body text.
fn build_heading_map_from_assigned_roles(all_page_segments: &[Vec<SegmentData>]) -> Vec<(f32, Option<u8>)> {
    use std::collections::HashMap;

    let mut size_roles: HashMap<u32, Vec<Option<u8>>> = HashMap::new();
    for page_segs in all_page_segments {
        for seg in page_segs {
            if seg.text.trim().is_empty() {
                continue;
            }
            let key = (seg.font_size * 10.0).round() as u32;
            size_roles.entry(key).or_default().push(seg.assigned_role);
        }
    }

    let mut heading_map: Vec<(f32, Option<u8>)> = size_roles
        .into_iter()
        .map(|(quantized_size, roles)| {
            let font_size = quantized_size as f32 / 10.0;
            let total = roles.len();
            let none_count = roles.iter().filter(|role| role.is_none()).count();
            let dominant_level = most_frequent_level(roles.iter().copied().flatten())
                .and_then(|(level, count)| if count * 2 >= total { Some(level) } else { None });

            if none_count > total / 2 && dominant_level.is_none() {
                (font_size, None)
            } else {
                (font_size, dominant_level)
            }
        })
        .collect();

    heading_map.sort_by(|a, b| b.0.total_cmp(&a.0));

    heading_map
}

/// Most frequent heading level with its count. Ties go to the lowest level
/// (the most prominent heading) so the result does not depend on iteration order.
fn most_frequent_level(levels: impl IntoIterator<Item = u8>) -> Option<(u8, usize)> {
    let mut counts: std::collections::BTreeMap<u8, usize> = std::collections::BTreeMap::new();
    for level in levels {
        *counts.entry(level).or_default() += 1;
    }
    counts.into_iter().fold(None, |best, (level, count)| match best {
        Some((_, best_count)) if best_count >= count => best,
        _ => Some((level, count)),
    })
}

/// Font-size tolerance (points) for merging consecutive raw segments into one
/// logical block in [`count_logical_blocks`]. Matches the font-change
/// threshold `blocks_to_paragraphs` uses to decide paragraph breaks, so a
/// single logical line that a font extractor split into several same-size
/// runs (ligature repair, kerning artifacts, mid-word splits) is not
/// double-counted as multiple blocks.
const LOGICAL_BLOCK_FONT_TOLERANCE: f32 = 1.5;

/// Count logical text blocks by merging consecutive same-role, same-size
/// segments, rather than counting raw segments.
///
/// Raw segment extraction can split one visual line into several runs (a
/// mid-word split from a font-encoding quirk, a bold/italic switch inside a
/// single sentence) that all carry the same `assigned_role`. Counting those
/// raw segments as separate "blocks" over-counts a document's real size and
/// can push a genuinely tiny document (see `hello_structure.pdf`,
/// `issue-987-test.pdf`) above the sparsity floor it should fall under.
/// Consecutive segments on the same page with the same `assigned_role` and a
/// font size within [`LOGICAL_BLOCK_FONT_TOLERANCE`] points collapse into a
/// single block, matching the granularity `total_paragraphs` eventually
/// reports after paragraph assembly.
fn count_logical_blocks(all_page_segments: &[Vec<SegmentData>]) -> usize {
    let mut total = 0usize;
    for page_segs in all_page_segments {
        let mut prev: Option<&SegmentData> = None;
        for seg in page_segs {
            if seg.text.trim().is_empty() {
                continue;
            }
            let continues_prev = prev.is_some_and(|p| {
                p.assigned_role == seg.assigned_role
                    && (p.font_size - seg.font_size).abs() <= LOGICAL_BLOCK_FONT_TOLERANCE
            });
            if !continues_prev {
                total += 1;
            }
            prev = Some(seg);
        }
    }
    total
}

/// Suppress structure-tree heading roles on documents too sparse to trust them.
///
/// A tagged PDF's structure tree is normally a reliable ground truth for
/// heading levels, but on a document with only a handful of text blocks (a
/// one-line note, a cover slide, a two-paragraph test fixture) the same
/// per-block noise that makes font-size clustering unreliable on small
/// samples (see [`MIN_BLOCKS_FOR_FONT_HEADING`] on the heuristic path) also
/// undermines the structure tree: a single mis-tagged or inconsistently
/// authored run is enough to make an entire tiny document look like it is
/// "mostly headings" even when nothing in it is a genuine section heading.
/// Below the same block floor, heading roles are suppressed regardless of
/// whether a body tier is present, matching the heuristic path's rule that
/// a reliable body-font baseline (or, here, a reliable heading/body
/// contrast) needs more than a couple of paragraphs to establish.
///
/// When the condition holds, every segment's `assigned_role` is cleared so
/// paragraph classification (which reads `assigned_role` directly,
/// bypassing the heading map) also treats the document as plain text, and
/// `heading_map` is rewritten to a single body-only entry.
///
/// Returns `true` when suppression fired.
fn suppress_all_heading_roles_when_sparse_and_untrusted(
    heading_map: &mut Vec<(f32, Option<u8>)>,
    all_page_segments: &mut [Vec<SegmentData>],
) -> bool {
    let total_blocks = count_logical_blocks(all_page_segments);
    let has_any_heading = heading_map.iter().any(|(_, level)| level.is_some());

    if total_blocks == 0 || total_blocks >= MIN_BLOCKS_FOR_FONT_HEADING || !has_any_heading {
        return false;
    }

    tracing::debug!(
        total_blocks,
        min_blocks = MIN_BLOCKS_FOR_FONT_HEADING,
        "structure tree: document too sparse to trust tagged heading roles; suppressing all heading roles"
    );

    for page_segs in all_page_segments.iter_mut() {
        for seg in page_segs.iter_mut() {
            seg.assigned_role = None;
        }
    }
    heading_map.clear();
    true
}

/// Promote an untagged document-title font tier above structure-tree headings.
///
/// Word processors tag the document title with a non-heading structure type
/// (e.g. LibreOffice's "Title" style resolves to a non-`H*` element), so
/// `build_heading_map_from_assigned_roles` classifies it as body text even
/// though it is visually the top-level heading. When such a tier exists —
/// strictly larger than every tagged heading font, bold, few segments, and
/// present on the first page — assign it level 1 and demote all tagged
/// heading levels by one (Title = h1, tagged H1 = h2, ...), matching the
/// pandoc/HTML convention that the document title outranks section headings.
///
/// Returns `true` when a title tier was promoted. The caller must then also
/// demote the per-segment `assigned_role` values (see
/// `demote_assigned_roles`), because paragraph classification honours
/// `assigned_role` directly, bypassing the heading map.
fn promote_untagged_document_title(
    heading_map: &mut [(f32, Option<u8>)],
    all_page_segments: &[Vec<SegmentData>],
) -> bool {
    /// A title is a handful of segments at most; more means a body/pull-quote tier.
    const MAX_TITLE_SEGMENTS: usize = 3;

    let Some(max_heading_font) = heading_map
        .iter()
        .filter(|(_, level)| level.is_some())
        .map(|(font, _)| *font)
        .fold(None, |acc: Option<f32>, f| Some(acc.map_or(f, |a| a.max(f))))
    else {
        return false;
    };

    let candidate = heading_map
        .iter()
        .position(|(font, level)| level.is_none() && *font > max_heading_font);
    let Some(candidate_idx) = candidate else {
        return false;
    };
    let candidate_font = heading_map[candidate_idx].0;

    let mut tier_segments = 0usize;
    let mut all_bold = true;
    let mut on_first_page = false;
    for (page_idx, page_segs) in all_page_segments.iter().enumerate() {
        for seg in page_segs {
            if seg.text.trim().is_empty() || (seg.font_size - candidate_font).abs() >= 0.05 {
                continue;
            }
            tier_segments += 1;
            all_bold &= seg.is_bold;
            on_first_page |= page_idx == 0;
        }
    }
    if tier_segments == 0 || tier_segments > MAX_TITLE_SEGMENTS || !all_bold || !on_first_page {
        return false;
    }

    tracing::debug!(
        title_font = candidate_font,
        max_heading_font,
        tier_segments,
        "structure tree: promoting untagged document-title tier to h1, demoting tagged levels"
    );
    for (font, level) in heading_map.iter_mut() {
        if let Some(l) = level {
            *level = Some((*l + 1).min(6));
        } else if (*font - candidate_font).abs() < 0.05 {
            *level = Some(1);
        }
    }
    true
}

/// Demote every structure-tree-assigned heading role by one level (capped at 6).
///
/// Companion to `promote_untagged_document_title`: paragraph classification
/// (`bridge.rs`) uses `assigned_role` directly as "the author's stated intent",
/// so the map-level demotion must be mirrored on the segments themselves.
fn demote_assigned_roles(all_page_segments: &mut [Vec<SegmentData>]) {
    for page_segs in all_page_segments.iter_mut() {
        for seg in page_segs.iter_mut() {
            if let Some(role) = seg.assigned_role {
                seg.assigned_role = Some((role + 1).min(6));
            }
        }
    }
}

/// Per-page input bundle for Stage 3 parallel processing.
///
/// Each page's data is pre-extracted before `into_par_iter` so all threads
/// receive owned, non-overlapping slices of the document's data.
struct PageInput {
    /// Index of this page in the document (0-based).
    page_index: usize,
    /// Paragraphs from the PDF structure tree, if extraction succeeded.
    struct_paragraphs: Option<Vec<PdfParagraph>>,
    /// Segments from heuristic extraction (non-empty only when `struct_paragraphs` is `None`).
    heuristic_segments: Vec<SegmentData>,
    /// Layout hints for this page, if layout detection was run.
    page_hints: Option<Vec<LayoutHint>>,
    /// Footprint and cell text of tables successfully extracted for this page.
    table_bboxes: Vec<TableCoverage>,
    /// Whether native semantic classification should be preserved while layout
    /// hints continue to control reading order and record region provenance.
    preserve_native_semantics: bool,
    /// Whether layout geometry should reorder native paragraphs on this page.
    /// Semantic refinement runs in native order before this spatial order is
    /// applied during final assembly.
    use_layout_reading_order: bool,
    /// Per-hint validation results from CC analysis (parallel to page_hints).
    /// Empty when layout-detection is not active.
    #[cfg(feature = "layout-detection")]
    hint_validations: Vec<super::regions::layout_validation::RegionValidation>,
    /// Actual PDF page width in points, used by layout reading-order refinement.
    #[cfg(feature = "layout-detection")]
    page_width_pts: Option<f32>,
    /// Whether this page's structure-tree paragraphs need font-size classification.
    needs_classify: bool,
    isolated_folio_frame: Option<PageBandFrame>,
    /// Y-coordinates of paragraph gaps detected from segment boundaries.
    paragraph_gap_ys: Vec<f32>,
    /// When true, paragraphs classified as `PageHeader` by the layout model are
    /// preserved rather than marked as furniture. Mirrors `ContentFilterConfig::include_headers`.
    include_headers: bool,
    /// When true, paragraphs classified as `PageFooter` by the layout model are
    /// preserved rather than marked as furniture. Mirrors `ContentFilterConfig::include_footers`.
    include_footers: bool,
    /// When true, paragraphs classified as `Footnote` by the layout model are
    /// preserved rather than marked as furniture. Mirrors `ContentFilterConfig::include_footnotes`.
    include_footnotes: bool,
}

/// Process a single page's data through Stage 3: classification, text repair,
/// layout overrides, dehyphenation, and list splitting.
///
/// This function is intentionally free of any shared mutable state so it can be
/// called from multiple threads via `rayon::par_iter`.
type FolioBounds = (f32, f32, f32, f32);

#[cfg(test)]
fn process_single_page(
    input: PageInput,
    heading_map: &[(f32, Option<u8>)],
    doc_body_font_size: Option<f32>,
    witnesses: &TextRepairWitnesses,
) -> Vec<PdfParagraph> {
    process_single_page_with_folio(input, heading_map, doc_body_font_size, witnesses, &mut None)
}

fn process_single_page_with_folio(
    input: PageInput,
    heading_map: &[(f32, Option<u8>)],
    doc_body_font_size: Option<f32>,
    witnesses: &TextRepairWitnesses,
    accepted_folio: &mut Option<FolioBounds>,
) -> Vec<PdfParagraph> {
    let PageInput {
        page_index: i,
        struct_paragraphs,
        heuristic_segments,
        page_hints,
        table_bboxes,
        preserve_native_semantics,
        use_layout_reading_order,
        #[cfg(feature = "layout-detection")]
        hint_validations,
        #[cfg(feature = "layout-detection")]
        page_width_pts,
        needs_classify,
        isolated_folio_frame,
        paragraph_gap_ys,
        include_headers,
        include_footers,
        include_footnotes,
    } = input;
    #[cfg(not(feature = "layout-detection"))]
    let _ = preserve_native_semantics;
    #[cfg(not(feature = "layout-detection"))]
    let _ = use_layout_reading_order;
    if let Some(mut paragraphs) = struct_paragraphs {
        apply_text_repair_to_structure_tree_paragraphs(&mut paragraphs, true, witnesses);
        if needs_classify {
            tracing::debug!(
                page = i,
                "PDF structure pipeline: classifying struct tree page via font-size clustering"
            );
            classify_paragraphs(&mut paragraphs, heading_map);
        }
        merge_continuation_paragraphs(&mut paragraphs);
        synchronize_paragraph_text_metadata(&mut paragraphs);
        merge_spatial_footnote_markers(&mut paragraphs);
        if let Some(ref hints) = page_hints {
            let classification_hints = regular_layout_hints(hints);
            super::layout_classify::apply_layout_overrides(
                &mut paragraphs,
                &classification_hints,
                0.5,
                0.2,
                doc_body_font_size,
            );
            un_mark_layout_furniture_per_config(&mut paragraphs, include_headers, include_footers, include_footnotes);
            tracing::debug!(
                page = i,
                headings = paragraphs.iter().filter(|p| p.heading_level.is_some()).count(),
                lists = paragraphs.iter().filter(|p| p.is_list_item).count(),
                furniture = paragraphs.iter().filter(|p| p.is_page_furniture).count(),
                "layout overrides applied"
            );
            retain_page_furniture_safely(&mut paragraphs);
        }
        demote_structure_annotation_headings(&mut paragraphs);
        paragraphs
    } else {
        let page_segments = heuristic_segments;
        tracing::debug!(
            page = i,
            segments = page_segments.len(),
            has_layout_hints = page_hints.is_some(),
            "process_single_page: heuristic path"
        );
        let page_segments = filter_segments_by_table_bboxes(page_segments, &table_bboxes);
        #[cfg(feature = "layout-detection")]
        let mut paragraphs = if let Some(ref hints) = page_hints {
            let wrapper_ownership = wrapper_ownership_by_hint(hints, &hint_validations);
            if use_layout_reading_order
                && crate::pdf::reading_order::has_eligible_layout_hints(hints, &wrapper_ownership)
            {
                process_layout_segment_groups(
                    page_segments,
                    hints,
                    &wrapper_ownership,
                    LayoutParagraphContext {
                        heading_map,
                        paragraph_gap_ys: &paragraph_gap_ys,
                        doc_body_font_size,
                        include_headers,
                        include_footers,
                        include_footnotes,
                        page_width_pts,
                        apply_layout_overrides: !preserve_native_semantics,
                        witnesses,
                    },
                )
            } else {
                let mut paragraphs = segments_to_paragraphs(page_segments, heading_map, &paragraph_gap_ys, witnesses);
                let classification_hints = regular_layout_hints(hints);
                super::layout_classify::annotate_layout_classes(&mut paragraphs, &classification_hints, 0.5, 0.2);
                paragraphs
            }
        } else {
            segments_to_paragraphs_with_folio(
                page_segments,
                heading_map,
                &paragraph_gap_ys,
                witnesses,
                isolated_folio_frame,
                accepted_folio,
            )
        };
        #[cfg(not(feature = "layout-detection"))]
        let mut paragraphs = segments_to_paragraphs_with_folio(
            page_segments,
            heading_map,
            &paragraph_gap_ys,
            witnesses,
            isolated_folio_frame,
            accepted_folio,
        );
        tracing::debug!(
            page = i,
            paragraphs = paragraphs.len(),
            "heuristic paragraphs classified"
        );
        #[cfg(not(feature = "layout-detection"))]
        if let Some(ref hints) = page_hints {
            let classification_hints = regular_layout_hints(hints);
            super::layout_classify::apply_layout_overrides(
                &mut paragraphs,
                &classification_hints,
                0.5,
                0.2,
                doc_body_font_size,
            );
            un_mark_layout_furniture_per_config(&mut paragraphs, include_headers, include_footers, include_footnotes);
        }
        if page_hints.is_some() {
            tracing::debug!(
                page = i,
                headings = paragraphs.iter().filter(|p| p.heading_level.is_some()).count(),
                lists = paragraphs.iter().filter(|p| p.is_list_item).count(),
                furniture = paragraphs.iter().filter(|p| p.is_page_furniture).count(),
                "layout overrides applied"
            );
        }
        demote_structure_annotation_headings(&mut paragraphs);
        merge_spatial_footnote_markers(&mut paragraphs);
        classify_formula_paragraphs(&mut paragraphs);
        retain_page_furniture_safely(&mut paragraphs);
        paragraphs
    }
}

const TABLE_DOMINANT_MIN_BODY_ROWS: usize = 40;
const TABLE_DOMINANT_MIN_VISIBLE_CHAR_SHARE: f64 = 0.85;
const TABLE_SPILL_MIN_PARAGRAPH_OVERLAP: f64 = 0.2;

/// Remove non-semantic spill inside table regions on overwhelmingly tabular pages.
///
/// The page-level dominance guards activate the cleanup. Removal requires one
/// overlapping table to account for every occurrence of each exact word in the
/// paragraph, and the page's tables to account for every copy of it that the page prints in their boxes
/// (`printed`, one entry per page): a copy the cells do not hold was kept as text on purpose. Order and cell
/// boundaries do not affect that evidence.
fn suppress_table_dominant_paragraph_spill(
    pages: &mut [Vec<PdfParagraph>],
    emitted_tables: &[crate::types::Table],
    printed: &[ahash::AHashMap<String, usize>],
) {
    let none_printed = ahash::AHashMap::new();
    for (page_index, paragraphs) in pages.iter_mut().enumerate() {
        let page_number = page_index.saturating_add(1) as u32;
        let page_tables = emitted_tables
            .iter()
            .filter(|table| table.page_number == page_number)
            .collect::<Vec<_>>();
        let body_rows = page_tables
            .iter()
            .map(|table| table.cells.len().saturating_sub(1))
            .sum::<usize>();
        if body_rows < TABLE_DOMINANT_MIN_BODY_ROWS {
            continue;
        }

        let table_chars = page_tables
            .iter()
            .flat_map(|table| table.cells.iter().flatten())
            .map(|cell| visible_char_count(cell))
            .sum::<usize>();
        let paragraph_chars = paragraphs
            .iter()
            .map(paragraph_text_raw)
            .map(|text| visible_char_count(&text))
            .sum::<usize>();
        let total_chars = table_chars.saturating_add(paragraph_chars);
        let table_share = if total_chars == 0 {
            0.0
        } else {
            table_chars as f64 / total_chars as f64
        };
        if table_share < TABLE_DOMINANT_MIN_VISIBLE_CHAR_SHARE {
            continue;
        }

        let spill_tables = page_tables
            .iter()
            .filter_map(|table| {
                let bbox = table.bounding_box.as_ref()?;
                let words = table.cells.iter().flatten().flat_map(|cell| cell.split_whitespace());
                Some(SpillTable {
                    bbox,
                    word_counts: exact_word_counts(words),
                })
            })
            .collect::<Vec<_>>();
        if spill_tables.is_empty() {
            continue;
        }
        let before = paragraphs.len();
        let printed = printed.get(page_index).unwrap_or(&none_printed);
        paragraphs.retain(|paragraph| !is_table_crop_spill(paragraph, &spill_tables, printed));
        tracing::debug!(
            page = page_number,
            body_rows,
            table_share,
            removed = before.saturating_sub(paragraphs.len()),
            "table-dominant paragraph spill cleanup"
        );
    }
}

fn visible_char_count(text: &str) -> usize {
    text.chars().filter(|character| !character.is_whitespace()).count()
}

struct SpillTable<'a> {
    bbox: &'a crate::types::BoundingBox,
    word_counts: ahash::AHashMap<&'a str, usize>,
}

fn exact_word_counts<'a>(words: impl Iterator<Item = &'a str>) -> ahash::AHashMap<&'a str, usize> {
    let mut counts = ahash::AHashMap::new();
    for word in words {
        *counts.entry(word).or_default() += 1;
    }
    counts
}

/// How often the page prints each word inside a table's box, where its tables are long enough for
/// [`suppress_table_dominant_paragraph_spill`].
fn words_printed_in_tables(segments: &[SegmentData], tables: &[TableCoverage]) -> ahash::AHashMap<String, usize> {
    let mut printed = ahash::AHashMap::new();
    if tables.iter().map(|table| table.rows.len()).sum::<usize>() > TABLE_DOMINANT_MIN_BODY_ROWS {
        let in_a_table = |segment: &&SegmentData| tables.iter().any(|table| covers(segment, table));
        for word in segments
            .iter()
            .filter(in_a_table)
            .flat_map(|segment| segment.text.split_whitespace())
        {
            *printed.entry(word.to_string()).or_default() += 1;
        }
    }
    printed
}

fn is_table_crop_spill(
    paragraph: &PdfParagraph,
    tables: &[SpillTable<'_>],
    printed: &ahash::AHashMap<String, usize>,
) -> bool {
    if is_preserved_table_page_annotation(paragraph) {
        return false;
    }
    let Some(paragraph_bbox) = paragraph_geometry_bbox(paragraph) else {
        return false;
    };
    let mut overlapping_tables = tables
        .iter()
        .filter(|table| {
            table_paragraph_overlap_fraction(paragraph_bbox, table.bbox) >= TABLE_SPILL_MIN_PARAGRAPH_OVERLAP
        })
        .peekable();
    if overlapping_tables.peek().is_none() {
        return false;
    }

    let text = paragraph_text_raw(paragraph);
    let alphabetic_chars = text.chars().filter(|character| character.is_alphabetic()).count();
    let numeric_chars = text.chars().filter(|character| character.is_numeric()).count();
    if !(paragraph.word_count >= 13 || alphabetic_chars < 5 || numeric_chars >= alphabetic_chars) {
        return false;
    }
    let word_counts = exact_word_counts(text.split_whitespace());
    !word_counts.is_empty()
        && overlapping_tables.any(|table| {
            word_counts.iter().all(|(word, required)| {
                table
                    .word_counts
                    .get(word)
                    .is_some_and(|available| available >= required)
                    && printed.get(*word).is_none_or(|printed| {
                        let held = tables.iter().filter_map(|table| table.word_counts.get(word));
                        held.sum::<usize>() >= *printed
                    })
            })
        })
}

fn table_paragraph_overlap_fraction(
    paragraph_bbox: (f32, f32, f32, f32),
    table_bbox: &crate::types::BoundingBox,
) -> f64 {
    let (raw_left, raw_bottom, raw_right, raw_top) = paragraph_bbox;
    let paragraph_left = raw_left.min(raw_right) as f64;
    let paragraph_right = raw_left.max(raw_right) as f64;
    let paragraph_bottom = raw_bottom.min(raw_top) as f64;
    let paragraph_top = raw_bottom.max(raw_top) as f64;
    let paragraph_area = (paragraph_right - paragraph_left) * (paragraph_top - paragraph_bottom);
    if paragraph_area <= 0.0 {
        return 0.0;
    }

    let intersection_width = (paragraph_right.min(table_bbox.x0.max(table_bbox.x1))
        - paragraph_left.max(table_bbox.x0.min(table_bbox.x1)))
    .max(0.0);
    let intersection_height = (paragraph_top.min(table_bbox.y0.max(table_bbox.y1))
        - paragraph_bottom.max(table_bbox.y0.min(table_bbox.y1)))
    .max(0.0);
    intersection_width * intersection_height / paragraph_area
}

fn is_preserved_table_page_annotation(paragraph: &PdfParagraph) -> bool {
    if paragraph.heading_level.is_some()
        || paragraph.caption_for.is_some()
        || paragraph.is_list_item
        || paragraph.is_code_block
        || paragraph.is_formula
        || matches!(
            paragraph.layout_class,
            Some(
                super::types::LayoutHintClass::Title
                    | super::types::LayoutHintClass::SectionHeader
                    | super::types::LayoutHintClass::Caption
                    | super::types::LayoutHintClass::Footnote
                    | super::types::LayoutHintClass::PageHeader
                    | super::types::LayoutHintClass::PageFooter
                    | super::types::LayoutHintClass::ListItem
                    | super::types::LayoutHintClass::Code
                    | super::types::LayoutHintClass::Formula
                    | super::types::LayoutHintClass::DocumentIndex
                    | super::types::LayoutHintClass::Form
                    | super::types::LayoutHintClass::KeyValueRegion
            )
        )
    {
        return true;
    }

    let text = paragraph_text_raw(paragraph);
    let label = text
        .trim_start()
        .split_once(char::is_whitespace)
        .map_or(text.trim(), |(first, _)| first)
        .trim_end_matches([':', '.'])
        .to_ascii_lowercase();
    matches!(label.as_str(), "note" | "notes" | "source" | "sources" | "table")
}

fn is_wrapper_layout_hint(hint: &LayoutHint) -> bool {
    hint.class_name.is_wrapper()
}

fn regular_layout_hints(hints: &[LayoutHint]) -> Vec<LayoutHint> {
    hints
        .iter()
        .filter(|hint| !is_wrapper_layout_hint(hint))
        .cloned()
        .collect()
}

#[cfg(any(test, feature = "layout-detection"))]
fn segments_to_paragraphs(
    segments: Vec<SegmentData>,
    heading_map: &[(f32, Option<u8>)],
    paragraph_gap_ys: &[f32],
    witnesses: &TextRepairWitnesses,
) -> Vec<PdfParagraph> {
    segments_to_paragraphs_with_folio(segments, heading_map, paragraph_gap_ys, witnesses, None, &mut None)
}

/// The paragraphs that the page reader builds from `segments` alone, each as plain text: its lines,
/// its spaces and its text repair, without headings and without the page's other text.
pub(crate) fn added_text_paragraphs(segments: Vec<SegmentData>, hyphens: &mut HyphenWitnesses) -> Vec<String> {
    for segment in &segments {
        record_hyphen_witnesses(&segment.text, hyphens);
    }
    let witnesses = TextRepairWitnesses {
        hyphens: std::mem::take(hyphens),
        ..TextRepairWitnesses::default()
    };
    let paragraphs = segments_to_paragraphs_with_folio(segments, &[], &[], &witnesses, None, &mut None)
        .iter()
        .map(|paragraph| super::assembly::plain_paragraph_text(paragraph, &witnesses.hyphens))
        .filter(|text| !text.trim().is_empty())
        .collect();
    *hyphens = witnesses.hyphens;
    paragraphs
}

fn segments_to_paragraphs_with_folio(
    segments: Vec<SegmentData>,
    heading_map: &[(f32, Option<u8>)],
    paragraph_gap_ys: &[f32],
    witnesses: &TextRepairWitnesses,
    isolated_folio_frame: Option<PageBandFrame>,
    accepted_folio: &mut Option<FolioBounds>,
) -> Vec<PdfParagraph> {
    let segments = place_script_stacks_after_bases(order_segments_in_reading_frames(segments));
    let mut chunks = numbered_listing::split(segments);
    if let [numbered_listing::Chunk::Prose(_)] = chunks.as_slice()
        && let Some(numbered_listing::Chunk::Prose(segments)) = chunks.pop()
    {
        return prose_to_paragraphs(
            segments,
            heading_map,
            paragraph_gap_ys,
            witnesses,
            isolated_folio_frame,
            accepted_folio,
        );
    }

    let mut paragraphs = Vec::new();
    for (index, chunk) in chunks.into_iter().enumerate() {
        match chunk {
            numbered_listing::Chunk::Listing(listing) => paragraphs.push(listing),
            // Only the run that opens the page can hold its folio. ~keep
            numbered_listing::Chunk::Prose(segments) => paragraphs.extend(prose_to_paragraphs(
                segments,
                heading_map,
                paragraph_gap_ys,
                witnesses,
                isolated_folio_frame.filter(|_| index == 0),
                accepted_folio,
            )),
        }
    }
    paragraphs
}

fn prose_to_paragraphs(
    mut segments: Vec<SegmentData>,
    heading_map: &[(f32, Option<u8>)],
    paragraph_gap_ys: &[f32],
    witnesses: &TextRepairWitnesses,
    isolated_folio_frame: Option<PageBandFrame>,
    accepted_folio: &mut Option<FolioBounds>,
) -> Vec<PdfParagraph> {
    numbered_listing::demote_inline_monospace(&mut segments);
    let (mut paragraphs, column_breaks) =
        blocks_to_paragraphs_with_column_breaks(segments, heading_map, paragraph_gap_ys);
    let mut row_breaks = stray_scripts::join_stray_scripts(&mut paragraphs);
    row_breaks.extend(column_breaks);
    apply_text_repair_to_structure_tree_paragraphs(&mut paragraphs, true, witnesses);
    reattach_detached_list_markers(&mut paragraphs, DetachedMarkerFrame::Native);
    let folio =
        merge_native_continuations_keeping_apart(&mut paragraphs, paragraph_gap_ys, isolated_folio_frame, &row_breaks);
    hard_ends::mark_hard_ends(&mut paragraphs);
    if isolated_folio_frame.is_some() {
        *accepted_folio = folio;
    }
    synchronize_paragraph_text_metadata(&mut paragraphs);
    paragraphs
}

#[cfg(test)]
fn merge_native_continuations(
    paragraphs: &mut Vec<PdfParagraph>,
    paragraph_gaps: &[f32],
    isolated_folio_frame: Option<PageBandFrame>,
) -> Option<FolioBounds> {
    merge_native_continuations_keeping_apart(paragraphs, paragraph_gaps, isolated_folio_frame, &[])
}

/// Merges continuation paragraphs, never across a row break a moved stray script left or a column
/// join the line grouper declined.
fn merge_native_continuations_keeping_apart(
    paragraphs: &mut Vec<PdfParagraph>,
    paragraph_gaps: &[f32],
    isolated_folio_frame: Option<PageBandFrame>,
    row_breaks: &[stray_scripts::RowBreak],
) -> Option<FolioBounds> {
    let accepted = isolated_folio_frame.and_then(|frame| classify_isolated_folio_header(paragraphs, frame));
    let keep_apart =
        |current: &PdfParagraph, next: &PdfParagraph| stray_scripts::keeps_apart(row_breaks, current, next);
    if accepted.is_some() {
        let mut body = paragraphs.split_off(1);
        merge_continuation_paragraphs_keeping_apart(&mut body, paragraph_gaps, keep_apart);
        paragraphs.append(&mut body);
    } else {
        merge_continuation_paragraphs_keeping_apart(paragraphs, paragraph_gaps, keep_apart);
    }
    accepted
}

/// Master switch for [`reattach_detached_list_markers`].
///
/// Flip this single constant to `false` to build a control binary that differs
/// from the shipped one only in this behaviour; nothing else guards the pass.
const REATTACH_DETACHED_LIST_MARKERS: bool = true;

/// Suppress heading promotion for a fragment whose text starts lowercase or with
/// a sentence-continuation word (#712).
///
/// This is the fabrication signature of the OCR mid-line paragraph break: when
/// `font_change` (`(line.font_size - prev.font_size).abs() > 1.5`) splits a
/// physical line on intra-line ascender/descender noise, the stray tail
/// fragment almost always starts mid-sentence -- lowercase, or with "is", "of",
/// "and", and the like -- because a real sentence or heading boundary does not
/// land there. That stray fragment's own (noise-inflated) font size is then
/// read as `first.font_size` for the *next* paragraph and can clear the
/// heading-distance gate in [`super::classify::find_heading_level`], fabricating
/// a heading out of a sentence fragment (e.g. `### storage.`,
/// `### groundwork for future developments. Over time,`). Reuses
/// [`super::classify::starts_with_lowercase_or_continuation`], the same guard
/// the rescue pass already trusts for the identical judgment, so this adds no
/// new heuristic surface. Flip to `false` to restore pre-#712 behaviour.
const SUPPRESS_LOWERCASE_START_HEADINGS: bool = true;

/// How closely a detached marker's baseline must agree with the baseline of the
/// body line it is claimed to belong to, as a multiple of the larger of the two
/// font sizes. Scale-free by construction, so it behaves identically on
/// point-scale native input and on OCR font sizes of a different magnitude.
const DETACHED_MARKER_BASELINE_TOLERANCE_FONT_FACTOR: f32 = 0.6;

/// Largest hanging indent, measured from the marker's right edge to the body
/// line's left edge, as a multiple of the body font size. Real hanging indents
/// run a quarter to half an inch; this admits those while refusing to pair a
/// marker in one column with a body in another.
const DETACHED_MARKER_MAX_INDENT_FONT_FACTOR: f32 = 6.0;

/// Largest overlap tolerated in the other direction, as a multiple of the body
/// font size, so a marker whose measured width slightly overruns the body's
/// left edge still pairs.
const DETACHED_MARKER_MAX_OVERLAP_FONT_FACTOR: f32 = 0.5;

/// How many paragraphs ahead of a detached marker its body may sit. A marker
/// *column* emits every marker before any body ("(a)", "(b)", "(c)", then three
/// bodies), so the body is not necessarily the next paragraph.
///
/// Also reused by the OCR layout route's `adapters::reattach_ocr_layout_list_markers`.
pub(super) const DETACHED_MARKER_MAX_LOOKAHEAD: usize = 8;

/// Minimum word count of the body paragraph. Excludes single-token neighbours,
/// which is what a marker-shaped table column looks like.
///
/// `pub(super)` so `adapters::accepts_marker_run_body` (#729) can reuse it for
/// the marker-run/body-run pairing phase of `adapters::reattach_ocr_layout_list_markers`.
pub(super) const DETACHED_MARKER_MIN_BODY_WORDS: usize = 2;

/// Whether the two detached-list-marker reattachment passes (this module's
/// [`detached_list_marker`] and `adapters::ocr_detached_list_marker`) reject a
/// lone `*` and a bracketed integer `[N]` as marker paragraphs, on top of the
/// general [`is_bare_list_marker`] test.
///
/// Both shapes are ambiguous specifically in the *detached* (cross-paragraph)
/// case, where the marker paragraph can be reattached to a body many
/// paragraphs away: a standalone `*` line is also a bare multiplication sign
/// in isolated mathematical prose, and `[N]` is the standard printed
/// paragraph-number notation in reference works (e.g. Jung's Collected
/// Works), not a list marker. Reattaching either turns unrelated prose into a
/// fabricated list item. Flip to `false` to restore the pre-tightening
/// behaviour where both are accepted. Deliberately does NOT touch
/// `is_bare_list_marker` itself, which stays available to the *same-line*
/// split-marker cases in `blocks_to_paragraphs` and `finalize_paragraph`,
/// where the marker and body are already adjacent segments on one physical
/// line and this cross-paragraph ambiguity does not arise. ~keep
const EXCLUDE_AMBIGUOUS_DETACHED_MARKERS: bool = true;

/// Whether `text` is a marker shape that is ambiguous enough to reject in the
/// *detached* (cross-paragraph) reattachment passes even though
/// [`is_bare_list_marker`] accepts it. See [`EXCLUDE_AMBIGUOUS_DETACHED_MARKERS`].
fn is_ambiguous_detached_marker(text: &str) -> bool {
    let t = text.trim();
    if t == "*" {
        return true;
    }
    if let Some(inner) = t.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        return !inner.is_empty() && inner.chars().all(|character| character.is_ascii_digit());
    }
    false
}

/// Narrower sibling of [`is_bare_list_marker`] used only by the two detached
/// (cross-paragraph) reattachment passes -- this module's
/// [`detached_list_marker`] and `adapters::ocr_detached_list_marker`. See
/// [`EXCLUDE_AMBIGUOUS_DETACHED_MARKERS`] for why the two predicates
/// deliberately differ.
pub(super) fn is_bare_detached_list_marker(text: &str) -> bool {
    is_bare_list_marker(text) && !(EXCLUDE_AMBIGUOUS_DETACHED_MARKERS && is_ambiguous_detached_marker(text))
}

/// Which reading frame [`accepts_detached_list_marker`] should compare geometry in.
///
/// `Native` is the pre-#760 behaviour: it reuses each segment's own
/// `rotation_degrees` via [`SegmentData::upright_baseline`] /
/// [`SegmentData::upright_advance_extent`], unchanged. `OcrOnPage` is the OCR
/// route's correction (#760): OCR segments always carry `rotation_degrees ==
/// 0.0` -- `rotation_degrees` on native text encodes that TEXT RUN's own
/// orientation on the page, and OCR's raster boxes have no analogous per-run
/// signal, so `adapters::make_ocr_pdf_line` hardcodes `0.0` -- but on a page
/// with a PDF `/Rotate`, the OCR raster stays MediaBox-oriented by design, so a
/// rotated page's segment `x`/`y`/`width`/`height` sit in the RASTER frame while
/// this predicate needs the UPRIGHT reading frame. `OcrOnPage(degrees)`
/// recovers that frame locally, from the page's own `/Rotate` value, without
/// writing anything back onto [`SegmentData`].
///
/// Writing the correction onto `SegmentData::rotation_degrees` globally instead
/// was tried and rejected: it silently activates roughly 82 other
/// `is_unrotated()` / `has_same_rotation()` / `upright_*()` call sites across 10
/// files, all written for native text's TEXT-LOCAL-ADVANCE convention (`width`
/// is the run's advance along its own baseline), which OCR's axis-aligned boxes
/// do not satisfy -- it regressed `ocr_test_rotated_90` (word count 15 -> 13,
/// glued "conversion toJSON") and scrambled `ocr_test_rotated_270`'s reading
/// order entirely. Keeping the correction local to this one predicate, computed
/// fresh from the raw fields on every call, avoids all of that blast radius.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DetachedMarkerFrame {
    /// Native PDF text: defer to the segment's own `rotation_degrees`.
    Native,
    /// OCR route on a page whose PDF `/Rotate` is `degrees` (0/90/180/270).
    ///
    /// Only ever constructed from the OCR adapters, so on a feature set without
    /// OCR this variant is genuinely dead -- the `Native` arm still carries the
    /// whole native structure-tree path. `-D warnings` on the narrow `pdf` leg
    /// turns that into a hard error, so silence it exactly there rather than
    /// splitting the enum. ~keep
    #[cfg_attr(not(feature = "ocr-pipeline"), allow(dead_code))]
    OcrOnPage(u32),
}

impl DetachedMarkerFrame {
    /// The baseline coordinate to compare, in this frame.
    ///
    /// The OCR arms are measured against fixture `ordinance_2197` (`/Rotate
    /// 270`), tesseract backend, except `90`, which mirrors `270` by symmetry
    /// and has no fixture measurement backing it -- see this type's doc
    /// comment. `180` is confirmed a no-op: it falls through to the same
    /// `baseline_y` read as the unrotated default.
    fn baseline(self, segment: &SegmentData) -> f32 {
        match self {
            Self::Native => segment.upright_baseline(),
            // Measured: the FAR raster-x edge (`x + width`), not the near edge
            // (`x`) -- the far edge discriminates correct marker/body pairs
            // from wrong ones (delta 0-1 vs 215 against an 18-wide tolerance);
            // the near edge cannot (75-76 vs 139).
            Self::OcrOnPage(270) => segment.x + segment.width,
            // UNVERIFIED: derived by mirroring the 270 case (the near edge
            // instead of the far edge, matching the opposite rotation
            // handedness), not measured against any fixture.
            Self::OcrOnPage(90) => segment.x,
            Self::OcrOnPage(_) => segment.baseline_y,
        }
    }

    /// `(start, end)` along the reading direction, in this frame.
    fn advance_extent(self, segment: &SegmentData) -> (f32, f32) {
        match self {
            Self::Native => segment.upright_advance_extent(),
            // Measured: the advance axis runs along -y on a 270-rotated page,
            // and the reading-order START is the FAR raster-y edge
            // (`y + height`), not the near edge -- omitting the raster-y
            // extent mirrors the span ([-y, -y+height] instead of
            // [-(y+height), -y]) and inverts the indent test.
            Self::OcrOnPage(270) => (-(segment.y + segment.height), -segment.y),
            // UNVERIFIED: derived by mirroring the 270 case (the advance axis
            // runs along +y instead of -y, so the near/far roles swap and no
            // negation is needed), not measured against any fixture.
            Self::OcrOnPage(90) => (segment.y, segment.y + segment.height),
            Self::OcrOnPage(_) => (segment.x, segment.x + segment.width),
        }
    }
}

/// Reattach a list marker that was emitted as a paragraph of its own to the
/// body line it belongs to.
///
/// A hanging-indent list puts its markers in a narrow left column and its item
/// text in a wide right column. Both OCR block segmentation and some native
/// producers treat those columns as separate blocks, so the markers arrive as
/// isolated single-segment paragraphs — sometimes the whole marker column
/// ahead of the whole text column — and every item loses the only evidence that
/// it is an item. `finalize_paragraph`'s `starts_with_split_list_marker` already
/// handles the case where the marker and the body ended up in the *same*
/// paragraph; this handles the case where they did not.
///
/// Pairing is by *baseline*, not by adjacency, which is what makes a marker
/// column recoverable: "(a)", "(b)", "(c)" each match the body line they share a
/// baseline with regardless of how many paragraphs sit between them.
///
/// Deliberately narrow, because this pass is shared with native extraction:
/// - The marker paragraph must be exactly one line holding exactly one segment
///   whose whole text is a bare marker ([`is_bare_detached_list_marker`]) —
///   prose can never produce that, so flowing text has nothing here to match.
///   Narrower than the general [`is_bare_list_marker`]: see
///   [`EXCLUDE_AMBIGUOUS_DETACHED_MARKERS`].
/// - The body must not already be a heading or a list item, and its first line
///   must not already start with a marker.
/// - The body must be strictly to the right of the marker, within one hanging
///   indent, on the same baseline, in the same rotation frame.
/// - The body must carry at least [`DETACHED_MARKER_MIN_BODY_WORDS`] words.
///
/// Everything is expressed relative to font size, so the OCR route (whose
/// geometry may be in a different unit space) and the native route (points) get
/// the same behaviour.
pub(super) fn reattach_detached_list_markers(paragraphs: &mut Vec<PdfParagraph>, frame: DetachedMarkerFrame) {
    if !REATTACH_DETACHED_LIST_MARKERS || paragraphs.len() < 2 {
        return;
    }

    let mut consumed = vec![false; paragraphs.len()];
    let mut pairs: Vec<(usize, usize)> = Vec::new();

    for marker_index in 0..paragraphs.len() {
        if consumed[marker_index] {
            continue;
        }
        let Some(marker) = detached_list_marker(&paragraphs[marker_index]) else {
            continue;
        };
        let limit = (marker_index + 1 + DETACHED_MARKER_MAX_LOOKAHEAD).min(paragraphs.len());
        let body_index = (marker_index + 1..limit).find(|&candidate| {
            !consumed[candidate] && accepts_detached_list_marker(&paragraphs[candidate], &marker, frame)
        });
        let Some(body_index) = body_index else {
            continue;
        };
        consumed[marker_index] = true;
        consumed[body_index] = true;
        pairs.push((marker_index, body_index));
    }

    if pairs.is_empty() {
        return;
    }

    for (marker_index, body_index) in &pairs {
        let Some(marker_segment) = paragraphs[*marker_index]
            .lines
            .first()
            .and_then(|line| line.segments.first())
            .cloned()
        else {
            continue;
        };
        let marker_bbox = paragraphs[*marker_index].block_bbox;
        let body = &mut paragraphs[*body_index];
        if let Some(line) = body.lines.first_mut() {
            line.segments.insert(0, marker_segment);
        }
        body.is_list_item = true;
        body.block_bbox = match (body.block_bbox, marker_bbox) {
            (Some(body_bbox), Some(marker_bbox)) => Some((
                body_bbox.0.min(marker_bbox.0),
                body_bbox.1.min(marker_bbox.1),
                body_bbox.2.max(marker_bbox.2),
                body_bbox.3.max(marker_bbox.3),
            )),
            (bbox @ Some(_), None) | (None, bbox @ Some(_)) => bbox,
            (None, None) => None,
        };
        // Text is rebuilt from `lines` downstream (see
        // `synchronize_paragraph_text_metadata`); a stale cached string here
        // would silently win over the segment we just spliced in.
        body.text.clear();
        body.word_count = PdfParagraph::compute_word_count("", &body.lines);
    }

    let mut index = 0usize;
    paragraphs.retain(|_| {
        let keep = !pairs.iter().any(|(marker_index, _)| *marker_index == index);
        index += 1;
        keep
    });
}

/// The lone segment of a paragraph that is nothing but a list marker.
fn detached_list_marker(paragraph: &PdfParagraph) -> Option<SegmentData> {
    if paragraph.heading_level.is_some() || paragraph.is_list_item || paragraph.is_code_block || paragraph.is_formula {
        return None;
    }
    let [line] = paragraph.lines.as_slice() else {
        return None;
    };
    let [segment] = line.segments.as_slice() else {
        return None;
    };
    if !is_bare_detached_list_marker(&segment.text) {
        return None;
    }
    let geometry_is_usable = segment.x.is_finite()
        && segment.width.is_finite()
        && segment.width >= 0.0
        && segment.font_size.is_finite()
        && segment.font_size > 0.0
        && segment.upright_baseline().is_finite();
    geometry_is_usable.then(|| segment.clone())
}

pub(super) fn paragraph_has_letters(paragraph: &PdfParagraph) -> bool {
    paragraph
        .lines
        .iter()
        .flat_map(|line| line.segments.iter())
        .any(|segment| segment.text.chars().any(char::is_alphabetic))
}

/// Whether `paragraph` is the body line the detached `marker` belongs to.
///
/// Also reused by the OCR layout route's own reattachment pass
/// (`adapters::reattach_ocr_layout_list_markers`) -- this body-side test has no
/// dependency on how the marker paragraph itself was classified, only on the
/// candidate body's own shape, so it applies identically to both routes once
/// given the right [`DetachedMarkerFrame`] (#760): the OCR route passes
/// `OcrOnPage`, native passes `Native`. See that function's doc comment for why
/// the marker-side test (`detached_list_marker`, below) is NOT similarly
/// shared.
pub(super) fn accepts_detached_list_marker(
    paragraph: &PdfParagraph,
    marker: &SegmentData,
    frame: DetachedMarkerFrame,
) -> bool {
    if paragraph.heading_level.is_some()
        || paragraph.is_list_item
        || paragraph.is_code_block
        || paragraph.is_formula
        || paragraph.is_page_furniture
    {
        return false;
    }
    let Some(first_line) = paragraph.lines.first() else {
        return false;
    };
    if first_line.segments.is_empty() {
        return false;
    }
    let first_line_text = first_line
        .segments
        .iter()
        .map(|segment| segment.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if looks_like_list_item(&first_line_text) || is_bare_list_marker(&first_line_text) {
        return false;
    }

    let body_words = paragraph
        .lines
        .iter()
        .flat_map(|line| line.segments.iter())
        .flat_map(|segment| segment.text.split_whitespace())
        .count();
    if body_words < DETACHED_MARKER_MIN_BODY_WORDS {
        return false;
    }
    // OCR reads the table number `54.529` as `54.` and `529`. As a list item it would take another number. ~keep
    if matches!(frame, DetachedMarkerFrame::OcrOnPage(_)) && !paragraph_has_letters(paragraph) {
        return false;
    }

    let Some(anchor) = first_line.segments.first() else {
        return false;
    };
    if !anchor.has_same_rotation(marker) {
        return false;
    }
    let font_size = anchor.font_size.max(marker.font_size);
    if !font_size.is_finite() || font_size <= 0.0 {
        return false;
    }

    let baseline_delta = (frame.baseline(anchor) - frame.baseline(marker)).abs();
    if !baseline_delta.is_finite() || baseline_delta > font_size * DETACHED_MARKER_BASELINE_TOLERANCE_FONT_FACTOR {
        return false;
    }

    let body_left = first_line
        .segments
        .iter()
        .map(|segment| frame.advance_extent(segment).0)
        .fold(f32::INFINITY, f32::min);
    let (marker_start, marker_end) = frame.advance_extent(marker);
    if !body_left.is_finite() || !marker_start.is_finite() || !marker_end.is_finite() {
        return false;
    }
    let indent = body_left - marker_end;
    body_left > marker_start
        && indent >= -(font_size * DETACHED_MARKER_MAX_OVERLAP_FONT_FACTOR)
        && indent <= font_size * DETACHED_MARKER_MAX_INDENT_FONT_FACTOR
}

/// Repair reading order inside maximal rotated runs without touching upright
/// stream order or moving content across a rotation boundary.
fn order_segments_in_reading_frames(segments: Vec<SegmentData>) -> Vec<SegmentData> {
    if segments.iter().all(SegmentData::is_unrotated) {
        return segments;
    }

    let mut groups: Vec<Vec<SegmentData>> = Vec::new();
    for segment in segments {
        match groups.last_mut() {
            Some(group) if group[0].has_same_rotation(&segment) => group.push(segment),
            _ => groups.push(vec![segment]),
        }
    }

    groups
        .into_iter()
        .flat_map(|group| {
            if group[0].is_unrotated() {
                group
            } else {
                order_rotated_segment_group(group)
            }
        })
        .collect()
}

fn order_rotated_segment_group(mut segments: Vec<SegmentData>) -> Vec<SegmentData> {
    segments.sort_by(|first, second| {
        second
            .upright_baseline()
            .total_cmp(&first.upright_baseline())
            .then_with(|| {
                first
                    .upright_advance_extent()
                    .0
                    .total_cmp(&second.upright_advance_extent().0)
            })
    });

    let mut visual_lines: Vec<Vec<SegmentData>> = Vec::new();
    for segment in segments {
        let belongs_to_last_line = visual_lines.last().is_some_and(|line| {
            let anchor = &line[0];
            let tolerance = anchor.height.max(segment.height).max(anchor.font_size * 0.5) * 0.5;
            (anchor.upright_baseline() - segment.upright_baseline()).abs() <= tolerance
        });
        if belongs_to_last_line {
            if let Some(line) = visual_lines.last_mut() {
                line.push(segment);
            }
        } else {
            visual_lines.push(vec![segment]);
        }
    }

    for line in &mut visual_lines {
        line.sort_by(|first, second| {
            first
                .upright_advance_extent()
                .0
                .total_cmp(&second.upright_advance_extent().0)
        });
    }
    visual_lines.into_iter().flatten().collect()
}

#[cfg(feature = "layout-detection")]
fn wrapper_ownership_by_hint(
    hints: &[LayoutHint],
    validations: &[super::regions::layout_validation::RegionValidation],
) -> Vec<bool> {
    hints
        .iter()
        .enumerate()
        .map(|(index, hint)| {
            !is_wrapper_layout_hint(hint)
                || !matches!(
                    validations.get(index),
                    Some(super::regions::layout_validation::RegionValidation::Empty)
                )
        })
        .collect()
}

#[cfg(feature = "layout-detection")]
struct LayoutParagraphContext<'a> {
    heading_map: &'a [(f32, Option<u8>)],
    paragraph_gap_ys: &'a [f32],
    doc_body_font_size: Option<f32>,
    include_headers: bool,
    include_footers: bool,
    include_footnotes: bool,
    page_width_pts: Option<f32>,
    apply_layout_overrides: bool,
    witnesses: &'a TextRepairWitnesses,
}

#[cfg(feature = "layout-detection")]
struct NativeLayoutProjection {
    groups: Vec<crate::pdf::reading_order::LayoutSegmentGroup>,
    group_bounds: Vec<Option<(f32, f32, f32, f32)>>,
    classification_hints: Vec<LayoutHint>,
}

/// The geometry projection of one native page, or `None` when no layout hint is eligible to reorder it.
/// `segments` are the page's segments after table-covered ones are removed.
#[cfg(feature = "layout-detection")]
fn native_layout_projection(
    segments: &[SegmentData],
    hints: &[LayoutHint],
    validations: &[super::regions::layout_validation::RegionValidation],
    page_width_pts: Option<f32>,
) -> Option<NativeLayoutProjection> {
    let wrapper_ownership = wrapper_ownership_by_hint(hints, validations);
    if !crate::pdf::reading_order::has_eligible_layout_hints(hints, &wrapper_ownership) {
        return None;
    }
    let no_reorder = super::layout_debug::layout_debug_flags().no_reorder;
    let groups = crate::pdf::reading_order::plan_segment_groups_by_layout(
        segments,
        hints,
        &wrapper_ownership,
        no_reorder,
        page_width_pts,
    );
    let group_bounds = layout_group_bounds(&groups, segments);
    Some(NativeLayoutProjection {
        groups,
        group_bounds,
        classification_hints: regular_layout_hints(hints),
    })
}

#[cfg(feature = "layout-detection")]
fn process_layout_segment_groups(
    segments: Vec<SegmentData>,
    hints: &[LayoutHint],
    wrapper_ownership: &[bool],
    context: LayoutParagraphContext<'_>,
) -> Vec<PdfParagraph> {
    let no_reorder = super::layout_debug::layout_debug_flags().no_reorder;
    let groups = crate::pdf::reading_order::plan_segment_groups_by_layout(
        &segments,
        hints,
        wrapper_ownership,
        no_reorder,
        context.page_width_pts,
    );
    if matches!(groups.as_slice(), [group] if group.hint_indices.is_empty() && group.region_path.is_none()) {
        return segments_to_paragraphs(
            segments,
            context.heading_map,
            context.paragraph_gap_ys,
            context.witnesses,
        );
    }
    if !context.apply_layout_overrides {
        let group_bounds = layout_group_bounds(&groups, &segments);
        let mut paragraphs = segments_to_paragraphs(
            segments,
            context.heading_map,
            context.paragraph_gap_ys,
            context.witnesses,
        );
        assign_native_paragraph_layout(&mut paragraphs, &groups, &group_bounds);
        let classification_hints = regular_layout_hints(hints);
        super::layout_classify::annotate_layout_classes(&mut paragraphs, &classification_hints, 0.5, 0.2);
        return paragraphs;
    }
    let mut slots = segments.into_iter().map(Some).collect::<Vec<_>>();
    let mut paragraphs = Vec::new();

    for group in groups {
        let region_path = group.region_path;
        let group_segments = group
            .segment_indices
            .into_iter()
            .filter_map(|index| slots.get_mut(index).and_then(Option::take))
            .collect::<Vec<_>>();
        if group_segments.is_empty() {
            continue;
        }
        let gap_ys = compute_paragraph_gap_ys(&group_segments);
        let mut group_paragraphs =
            segments_to_paragraphs(group_segments, context.heading_map, &gap_ys, context.witnesses);
        let group_hints = group
            .hint_indices
            .into_iter()
            .filter_map(|index| hints.get(index).cloned())
            .collect::<Vec<_>>();
        if context.apply_layout_overrides {
            super::layout_classify::apply_layout_overrides(
                &mut group_paragraphs,
                &group_hints,
                0.5,
                0.2,
                context.doc_body_font_size,
            );
            un_mark_layout_furniture_per_config(
                &mut group_paragraphs,
                context.include_headers,
                context.include_footers,
                context.include_footnotes,
            );
        } else {
            super::layout_classify::annotate_layout_classes(&mut group_paragraphs, &group_hints, 0.5, 0.2);
        }
        for paragraph in &mut group_paragraphs {
            paragraph.layout_region_path = region_path;
        }
        paragraphs.extend(group_paragraphs);
    }

    let leftovers = slots.into_iter().flatten().collect::<Vec<_>>();
    if !leftovers.is_empty() {
        tracing::warn!(
            segments = leftovers.len(),
            "layout region plan omitted segments; appending an unsorted fallback group"
        );
        let gap_ys = compute_paragraph_gap_ys(&leftovers);
        paragraphs.extend(segments_to_paragraphs(
            leftovers,
            context.heading_map,
            &gap_ys,
            context.witnesses,
        ));
    }
    paragraphs
}

#[cfg(feature = "layout-detection")]
fn assign_native_paragraph_layout(
    paragraphs: &mut Vec<PdfParagraph>,
    groups: &[crate::pdf::reading_order::LayoutSegmentGroup],
    group_bounds: &[Option<(f32, f32, f32, f32)>],
) {
    for paragraph in paragraphs {
        let group_rank = paragraph_geometry_bbox(paragraph).and_then(|paragraph_bbox| {
            groups
                .iter()
                .enumerate()
                .filter_map(|(group_index, _)| {
                    let overlap = group_bounds
                        .get(group_index)
                        .and_then(|bounds| *bounds)
                        .map_or(0.0, |bounds| rectangle_overlap_area(paragraph_bbox, bounds));
                    (overlap > 0.0).then_some((group_index, overlap))
                })
                .max_by(|left, right| left.1.total_cmp(&right.1).then_with(|| right.0.cmp(&left.0)))
                .map(|(group_index, _)| group_index)
        });
        let Some(group_index) = group_rank else {
            continue;
        };
        let Some(mut path) = groups[group_index].region_path else {
            continue;
        };
        let original_root_id = path.root.id;
        let root_order = groups
            .iter()
            .position(|group| {
                group
                    .region_path
                    .is_some_and(|candidate| candidate.root.id == original_root_id)
            })
            .unwrap_or(group_index);
        path.root.id = root_order;
        if let Some(child) = &mut path.child {
            child.id = group_index;
        }
        paragraph.layout_region_path = Some(path);
    }
}

#[cfg(feature = "layout-detection")]
fn annotate_native_layout_classes(
    page: &mut [PdfParagraph],
    hints: &[LayoutHint],
    accepted_folio: Option<FolioBounds>,
) {
    let start = usize::from(leads_with_accepted_folio(page, accepted_folio));
    super::layout_classify::annotate_layout_classes(&mut page[start..], hints, 0.5, 0.2);
}

/// Whether `page[0]` is the page's accepted folio, which the layout passes leave alone.
#[cfg(feature = "layout-detection")]
fn leads_with_accepted_folio(page: &[PdfParagraph], accepted_folio: Option<FolioBounds>) -> bool {
    accepted_folio.is_some_and(|bounds| {
        page.first().is_some_and(|paragraph| {
            paragraph.layout_class == Some(LayoutHintClass::PageHeader)
                && rendering_artifact_bbox(paragraph) == Some(bounds)
        })
    })
}

/// Share of a line's box that must lie inside a formula region for the line to
/// belong to the equation.
#[cfg(feature = "layout-detection")]
const FORMULA_LINE_CONTAINMENT: f32 = 0.6;

/// Whether a segment has a usable position: not the all-zero placeholder, and no
/// non-finite coordinate, which box arithmetic would carry into a region match.
#[cfg(feature = "layout-detection")]
fn segment_has_geometry(seg: &SegmentData) -> bool {
    [seg.x, seg.y, seg.width, seg.height, seg.baseline_y]
        .iter()
        .all(|value| value.is_finite())
        && !(seg.x == 0.0 && seg.width == 0.0 && seg.y == 0.0 && seg.height == 0.0)
}

/// A line's box in PDF points, `(left, bottom, right, top)`.
#[cfg(feature = "layout-detection")]
fn pdf_line_bbox(line: &PdfLine) -> Option<(f32, f32, f32, f32)> {
    line.segments
        .iter()
        .filter(|seg| segment_has_geometry(seg))
        .map(segment_bbox)
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
}

/// Index of the formula region holding most of `bbox`, if any.
#[cfg(feature = "layout-detection")]
fn formula_region_of(bbox: (f32, f32, f32, f32), regions: &[(f32, f32, f32, f32)]) -> Option<usize> {
    let area = ((bbox.2 - bbox.0) * (bbox.3 - bbox.1)).max(f32::EPSILON);
    regions
        .iter()
        .map(|region| rectangle_overlap_area(bbox, *region) / area)
        .enumerate()
        .filter(|&(_, containment)| containment >= FORMULA_LINE_CONTAINMENT)
        .reduce(|best, next| if next.1 > best.1 { next } else { best })
        .map(|(index, _)| index)
}

/// Cut native paragraphs at display-formula layout regions.
///
/// Native paragraph assembly runs before the layout projection, so a display
/// equation usually lands inside a body paragraph: its line joins the sentence
/// above or below it, no element pairs with the formula region, and a formula
/// model's LaTeX is added beside the paragraph while the equation's glyphs stay
/// in it. Each run of lines mostly inside one `Formula` region becomes its own
/// `is_formula` paragraph whose box pairs it with the region; the lines around it
/// keep the parent's semantics.
#[cfg(feature = "layout-detection")]
fn split_display_formula_paragraphs(
    page: &mut Vec<PdfParagraph>,
    hints: &[LayoutHint],
    accepted_folio: Option<FolioBounds>,
) {
    let regions: Vec<(f32, f32, f32, f32)> = hints
        .iter()
        .filter(|hint| hint.class_name == LayoutHintClass::Formula && hint.confidence >= 0.5)
        .map(|hint| {
            (
                hint.left.min(hint.right),
                hint.bottom.min(hint.top),
                hint.left.max(hint.right),
                hint.bottom.max(hint.top),
            )
        })
        .collect();
    if regions.is_empty() {
        return;
    }
    let folio = usize::from(leads_with_accepted_folio(page, accepted_folio));
    let mut parts: Vec<(Option<usize>, PdfParagraph)> = Vec::with_capacity(page.len());
    for (index, paragraph) in page.drain(..).enumerate() {
        let keep_whole = index < folio
            || paragraph.heading_level.is_some()
            || paragraph.is_formula
            || paragraph.is_list_item
            || paragraph.is_code_block
            || paragraph.is_page_furniture
            // OCR source spans carry text replacements that assembly keeps only while the
            // element's text is the one they were computed against, which a part's is not.
            || !paragraph.ocr_source_spans.is_empty();
        if keep_whole {
            parts.push((None, paragraph));
        } else {
            parts.extend(split_paragraph_at_regions(paragraph, &regions));
        }
    }
    *page = fold_region_parts(parts);
}

/// One paragraph cut into runs of lines that share a formula region, each tagged
/// with its region. A native line can run across a region and the text beside it
/// (an equation and its "where" clause on one baseline), so lines are cut where
/// their segments change region first.
#[cfg(feature = "layout-detection")]
fn split_paragraph_at_regions(
    mut paragraph: PdfParagraph,
    regions: &[(f32, f32, f32, f32)],
) -> Vec<(Option<usize>, PdfParagraph)> {
    let spills = |seg: &SegmentData| {
        formula_region_of(segment_bbox(seg), regions).is_some_and(|region| spills_words_past(seg, regions[region]))
    };
    let segment_region = |seg: &SegmentData| formula_region_of(segment_bbox(seg), regions).filter(|_| !spills(seg));
    let touches_region = paragraph
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .any(|seg| segment_region(seg).is_some());
    if !touches_region {
        return vec![(None, paragraph)];
    }
    let lines: Vec<PdfLine> = paragraph
        .lines
        .iter()
        .cloned()
        .flat_map(|line| split_line_by_region(line, &segment_region))
        .collect();
    let tags: Vec<Option<usize>> = lines
        .iter()
        .map(|line| {
            pdf_line_bbox(line)
                .filter(|_| !line.segments.iter().any(spills))
                .and_then(|bbox| formula_region_of(bbox, regions))
        })
        .collect();
    if tags.iter().all(Option::is_none) {
        return vec![(None, paragraph)];
    }
    paragraph.lines.clear();
    let mut runs: Vec<(Option<usize>, Vec<PdfLine>)> = Vec::new();
    for (line, tag) in lines.into_iter().zip(tags) {
        match runs.last_mut() {
            Some((run_tag, run_lines)) if *run_tag == tag => run_lines.push(line),
            _ => runs.push((tag, vec![line])),
        }
    }
    runs.into_iter()
        .map(|(tag, lines)| {
            let mut part = paragraph.clone();
            // Assembly rebuilds empty text from the lines.
            part.text = String::new();
            part.word_count = PdfParagraph::compute_word_count("", &lines);
            part.block_bbox = lines_block_bbox(&lines);
            part.lines = lines;
            if tag.is_some() {
                part.is_formula = true;
                part.layout_class = Some(LayoutHintClass::Formula);
            }
            (tag, part)
        })
        .collect()
}

/// Whether a segment of several words reaches more than its font size past
/// `region`'s left or right edge, so some of its words lie outside the crop a
/// formula model reads and would be lost with the text it replaces. Segments
/// carry no glyph positions to cut at, so such a segment stays prose.
#[cfg(feature = "layout-detection")]
fn spills_words_past(seg: &SegmentData, region: (f32, f32, f32, f32)) -> bool {
    let (left, _, right, _) = segment_bbox(seg);
    let overhang = (region.0 - left).max(right - region.2);
    overhang > seg.font_size && seg.text.trim().contains(char::is_whitespace)
}

/// Fold every later part of a region into its first, so an equation split by an
/// unrelated paragraph between its lines in reading order stays one element.
#[cfg(feature = "layout-detection")]
fn fold_region_parts(parts: Vec<(Option<usize>, PdfParagraph)>) -> Vec<PdfParagraph> {
    let mut first_of_region: ahash::AHashMap<usize, usize> = ahash::AHashMap::new();
    let mut merged: Vec<PdfParagraph> = Vec::with_capacity(parts.len());
    for (tag, paragraph) in parts {
        if let Some(region) = tag {
            if let Some(&index) = first_of_region.get(&region) {
                let first = &mut merged[index];
                first.lines.extend(paragraph.lines);
                first.word_count = PdfParagraph::compute_word_count("", &first.lines);
                first.block_bbox = lines_block_bbox(&first.lines);
                continue;
            }
            first_of_region.insert(region, merged.len());
        }
        merged.push(paragraph);
    }
    merged
}

/// Split a line into runs of segments that share a formula region; segments
/// without geometry stay with the run before them.
#[cfg(feature = "layout-detection")]
fn split_line_by_region(line: PdfLine, segment_region: &impl Fn(&SegmentData) -> Option<usize>) -> Vec<PdfLine> {
    let template = PdfLine {
        segments: Vec::new(),
        ..line.clone()
    };
    let mut runs: Vec<(Option<usize>, Vec<SegmentData>)> = Vec::new();
    for segment in line.segments {
        let tag = if segment_has_geometry(&segment) {
            segment_region(&segment)
        } else {
            runs.last().and_then(|(tag, _)| *tag)
        };
        match runs.last_mut() {
            Some((run_tag, segments)) if *run_tag == tag => segments.push(segment),
            _ => runs.push((tag, vec![segment])),
        }
    }
    runs.into_iter()
        .map(|(_, segments)| PdfLine {
            segments,
            ..template.clone()
        })
        .collect()
}

/// Not [`paragraph_geometry_bbox`]: that folds zero-box placeholder segments in at
/// the origin, and a formula part's box is what pairs it with its region.
#[cfg(feature = "layout-detection")]
fn lines_block_bbox(lines: &[PdfLine]) -> Option<(f32, f32, f32, f32)> {
    lines
        .iter()
        .filter_map(pdf_line_bbox)
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
}

fn reorder_pages_by_layout_region(pages: &mut [Vec<PdfParagraph>]) {
    for page in pages {
        page.sort_by_key(|paragraph| {
            paragraph
                .layout_region_path
                .map(|path| path.child.map_or(path.root.id, |child| child.id))
                .unwrap_or(usize::MAX)
        });
    }
}

fn paragraph_geometry_bbox(paragraph: &PdfParagraph) -> Option<(f32, f32, f32, f32)> {
    if let Some(block_bbox) = paragraph.block_bbox {
        return Some(block_bbox);
    }
    paragraph
        .lines
        .iter()
        .flat_map(|line| line.segments.iter())
        .map(segment_bbox)
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
}

/// A segment's `(left, bottom, right, top)` box, its vertical extent taken from both `y` and
/// `baseline_y`.
pub(super) fn segment_bbox(segment: &SegmentData) -> (f32, f32, f32, f32) {
    (
        segment.x,
        segment.y.min(segment.baseline_y),
        segment.x + segment.width,
        (segment.y + segment.height).max(segment.baseline_y + segment.height),
    )
}

#[cfg(feature = "layout-detection")]
fn layout_group_bounds(
    groups: &[crate::pdf::reading_order::LayoutSegmentGroup],
    segments: &[SegmentData],
) -> Vec<Option<(f32, f32, f32, f32)>> {
    groups
        .iter()
        .map(|group| {
            group
                .segment_indices
                .iter()
                .filter_map(|index| segments.get(*index))
                .map(segment_bbox)
                .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
        })
        .collect()
}

#[cfg(feature = "layout-detection")]
fn rectangle_overlap_area(left: (f32, f32, f32, f32), right: (f32, f32, f32, f32)) -> f32 {
    let width = left.2.min(right.2) - left.0.max(right.0);
    let height = left.3.min(right.3) - left.1.max(right.1);
    width.max(0.0) * height.max(0.0)
}

/// Multiple of the median line height a whitespace band must exceed to count
/// as a paragraph break. Normal line pitch leaves well under one line height of
/// whitespace; a blank line leaves more than one.
const PARAGRAPH_GAP_HEIGHT_FACTOR: f32 = 1.5;

/// Multiple of the page's own body leading a baseline-to-baseline advance must
/// reach to count as a paragraph break.
///
/// [`PARAGRAPH_GAP_HEIGHT_FACTOR`] measures the *whitespace band* between two
/// lines against the glyph height, which makes it blind to the most common
/// paragraph separator there is. With glyph height `h` and leading `L`, single
/// spacing leaves a band of `L - h` and a blank line leaves `2L - h`; for the
/// usual `L` of 1.1–1.3 `h` that blank line is only 1.2–1.6 `h`, so a 1.5 `h`
/// band threshold demands more vertical space than a blank line actually
/// provides. Comparing the advance to the leading instead is scale-free: a
/// blank line doubles the advance, so anything at or past 1.5× the body leading
/// is a break while ordinary wrapped lines (1.0×) are not, whatever the leading
/// happens to be. The two rules are OR-ed, so no break the band rule already
/// finds is lost.
const PARAGRAPH_BREAK_LEADING_MULTIPLE: f32 = 1.5;

/// Multiple of the line height by which a baseline advance must exceed the body
/// leading to count as a paragraph break set by space-after, whatever that leading
/// is. The line height is the taller of the two lines, and never less than the page
/// median, so small print such as form labels needs no less space than body text.
///
/// Word processors separate paragraphs with a fixed space-after in points, not a
/// blank line, and that space does not grow with the line spacing. Scaling the
/// required extra space with the leading, as [`PARAGRAPH_BREAK_LEADING_MULTIPLE`]
/// alone does, misses it once the leading is loose: LibreOffice's "Text body" sets
/// 12pt text at a 16.1pt pitch with 23.1pt between paragraphs, 7pt of extra space
/// against the 8.05pt that 1.5x the leading demands (#3906). The extra space is
/// measured against the two lines' own height where it exceeds the page median, so a
/// title set larger than the body at its own proportional leading is not cut, and
/// neither is a body column whose leading was estimated from a smaller column beside
/// it. ~keep
const PARAGRAPH_SPACING_HEIGHT_FACTOR: f32 = 0.5;

/// How close, as a multiple of that line height, another advance on the page
/// must come to a space-after candidate for the candidate to count as a break.
///
/// Space-after is a paragraph style property, so it recurs at every paragraph
/// boundary of a page set in that style. A one-off advance a little above the
/// leading is a local layout effect instead (a line pushed down by a taller glyph,
/// a display line) and is left to the leading rule alone. ~keep
const PARAGRAPH_SPACING_RECURRENCE_HEIGHT_FACTOR: f32 = 0.1;

/// Fewest advances in a row, all within the recurrence tolerance of each other and not
/// counting the advances into and out of the block, that set a block's own line pitch.
///
/// The body leading is the tightest advance on the page, so a block set at a constant
/// looser pitch below a tight paragraph exceeds it by the space-after margin on every line
/// and split at each one (GH#3943: four lines at 23pt below a paragraph at 16pt). Inside
/// such a block an advance is the block's pitch, not space-after. Three, because one-line
/// paragraphs with space-after also repeat one advance: GH#3906's page sets three of them
/// in a row, two advances after the one into the run. Longer runs of one-line paragraphs
/// (opening hours, a signature block) are told apart by line fill instead: a line of a
/// wrapped block runs out of room before the line below it starts, a one-line paragraph
/// ends short. Most lines above an advance of the run must fill: a block of whole sentences
/// (GH#3943) can end one line short of the edge before a word that would have fit. The edge
/// the lines fill is where wrapped lines of other paragraphs in their column end, never the
/// run's own lines: one-line paragraphs wider than everything else would otherwise fill
/// against themselves. A paragraph's last line or a one-liner ended where its text did, not
/// at the column edge, so it never sets the edge; the first line of a two-line title sets it
/// only where another wrapped line of the column at its size ends there too, at it or up to
/// two font sizes before it. ~keep
const LOOSE_BLOCK_MIN_PITCH_ADVANCES: usize = 3;

/// Fewest lines outside a loose run, in its column and near it as
/// [`column_edge::wrapped_lines_in_run_column`] bounds them, continued by the next line of
/// their paragraph and set at the size of the line whose end is the edge, that must end at that
/// edge, at or up to two of its font sizes before it, for it to be the column edge; the edge
/// is the widest such one. A line set at another size, a title's or one ending in a small
/// superscript, does not confirm it. A line always ends at its own end, so one line does not
/// show where the column ends: the first line of a two-line note may stop anywhere short of
/// it, and one-line paragraphs ending around it would fill against it. A wider line ends past
/// a narrower edge rather than at it, so it does not confirm it. A line ending further short
/// does not confirm an edge either, even before a word too long to fit there: that word would
/// not have fit before a narrower edge too, so it does not show which edge its line ran out
/// of room at.
///
/// The cost: a loose block whose only paragraph in its column has two lines has no edge, and
/// its lines break as one-line paragraphs do. Its lines and GH#3906's one-line paragraphs
/// above a two-line note end around the note's first line alike. A block below a ragged
/// paragraph whose wrapped lines end more than two font sizes apart has no edge either and
/// breaks the same way, as it did before loose blocks were kept together. Bounding the evidence
/// to the run's column and its neighbourhood does not change that: the ragged paragraph is
/// already next to the block, and its shorter line before a long word is as consistent with
/// any edge up to that word's end as with the wider line's. ~keep
const COLUMN_EDGE_MIN_WRAPPED_LINES: usize = 2;

/// How far, as a multiple of the median line height, a line's left edge may sit from a loose
/// run's leftmost line and still be in the run's column: a first-line indent of up to two
/// ems. ~keep
const COLUMN_LEFT_EDGE_TOLERANCE_HEIGHT_FACTOR: f32 = 2.0;

/// How far past its column's edge, as a fraction of the column's width, a loose run's line may
/// end and still count as filling that column. Only the run's lines get it: a line confirming
/// the edge itself ends at or before it.
///
/// A line ending well past the column edge did not run out of room there. The fraction admits
/// GH#3943's g09 page, whose block of whole sentences ends up to 35.5pt (12.9%) past the
/// 276pt-wide paragraph above it. ~keep
const COLUMN_OVERSHOOT_WIDTH_FRACTION: f32 = 0.15;
pub(super) const INLINE_STYLE_BASELINE_TOLERANCE: f32 = 0.5;
/// How many already-accumulated segments back to look for a sub/superscript's base.
///
/// ~keep GH#1617: two is enough on the reproducer (`dB` then `L`); four covers a row with a couple
/// more cells to the right of the base without letting the search wander off the current row.
/// GH#1628 reuses this window for the word-level table path, which searches the same segment list.
pub(crate) const SCRIPT_RUN_BASE_LOOKBACK: usize = 4;
const INLINE_STYLE_MAX_FORWARD_GAP_FONT_FACTOR: f32 = 1.0;
const INLINE_FONT_SIZE_MAX_FORWARD_GAP_FONT_FACTOR: f32 = 1.5;
/// How many runs back the text that a sign stands in is searched.
const SIGN_LINE_LOOKBACK: usize = 8;
/// How far the baseline of a sign may stand off the text of its line, in the size of that text.
const SIGN_LINE_BASELINE_DRIFT_EM: f32 = 0.15;
/// The widest space before or after a sign. The limits of a sum push the sum away from the sign before it.
const SIGN_MAX_FORWARD_GAP_EM: f32 = 2.5;
const INLINE_STYLE_MAX_OVERLAP_FONT_FACTOR: f32 = 0.15;

/// Multiple of font size within which two consecutive lines' right edges must
/// agree for the second to read as the wrapped tail of a heading, rather than
/// unrelated content that merely follows it.
///
/// A heading that wraps mid-sentence fills its first physical line out to the
/// text column's right margin before continuing below, so the wrapped line and
/// its continuation land their right edges close together; a heading followed
/// by unrelated content (a callout, a new paragraph) has no reason to share
/// that edge and typically differs by far more. Two font-size widths is
/// generous enough to absorb ordinary word-wrap slack -- the space left unused
/// because the next word did not fit -- without also treating a long heading
/// followed by a much shorter, unrelated line as a wrap. See #1467.
const HEADING_WRAP_RIGHT_EDGE_TOLERANCE_FONT_FACTOR: f32 = 2.0;
/// How closely a wrapped heading's continuation must resume at the same left edge
/// as the line it continues, in font-sizes. Measured on GH#1615's reproducer the
/// two align exactly (both x 83.64) while the body line that must NOT merge sits
/// 35.4pt away at the margin, so the separation is wide and the tolerance only has
/// to absorb sub-pixel drift. ~keep
const HEADING_HANGING_INDENT_LEFT_EDGE_TOLERANCE_FONT_FACTOR: f32 = 0.5;
/// Points within which two lines count as set at the same size for the
/// heading-continuation tests, which is the same threshold `blocks_to_paragraphs`
/// uses for its own `font_change` break term.
const HEADING_CONTINUATION_FONT_SIZE_TOLERANCE_PT: f32 = 1.5;
/// Fraction of the font size charged for the word space in the "did the next word
/// fit?" sum of [`heading_line_ran_out_of_room`].
///
/// A word space is 0.25-0.33 em in the text faces this rule sees (Helvetica's is
/// 0.278 em). The low end of that range is deliberate: a wider space makes the sum
/// overflow the column edge more readily and so accepts MORE continuations, and a
/// rule that welds a heading to the body is the regression this whole family of
/// tests exists to prevent. See GH#1609. ~keep
const HEADING_WRAP_INTERWORD_SPACE_FONT_FACTOR: f32 = 0.25;
/// How far a further line's baseline advance may differ from the heading's own
/// pitch, as a fraction of that pitch, and still read as the same heading run in
/// [`next_visual_line_right_edge`].
///
/// A heading run is set solid at one pitch, and the seam to the body beneath is
/// wider (21pt against a 10.45pt pitch on GH#1758's reproducer). The band is
/// two-sided on purpose: an upper bound alone would let the body's own tighter
/// pitch pass whenever the heading-to-body seam was used as the reference. ~keep
const HEADING_CONTINUATION_RUN_PITCH_TOLERANCE_FACTOR: f32 = 0.25;

/// Detect paragraph-break y-positions from horizontal whitespace bands.
///
/// Segments are clustered into visual lines after sorting by y — stream order
/// is not positional (multi-column PDFs interleave columns, which a pairwise
/// scan misreads as phantom gaps). A break is recorded where the band between
/// two consecutive lines is taller than [`PARAGRAPH_GAP_HEIGHT_FACTOR`] × the
/// median line height, or where their baseline advance reaches
/// [`PARAGRAPH_BREAK_LEADING_MULTIPLE`] × the page's own body leading — the
/// signal a blank line actually produces. Bands between two monospace lines are
/// skipped, because code listings legitimately contain blank lines inside one
/// logical block.
///
/// Without this, the heuristic path only breaks paragraphs on font/bold/list
/// changes, fusing visually separated blocks (standalone headings, display
/// formulas) into surrounding prose.
fn compute_paragraph_gap_ys(segments: &[SegmentData]) -> Vec<f32> {
    if segments.len() < 2 {
        return Vec::new();
    }

    if segments.iter().all(SegmentData::is_unrotated) {
        return compute_paragraph_gap_ys_in_shared_frame(segments);
    }

    let mut gaps = Vec::new();
    let mut group_start = 0;
    for index in 1..=segments.len() {
        let ends_group = index == segments.len() || !segments[index - 1].has_same_rotation(&segments[index]);
        if ends_group {
            gaps.extend(compute_paragraph_gap_ys_in_shared_frame(&segments[group_start..index]));
            group_start = index;
        }
    }
    gaps
}

/// Where the printed lines of turned text that lose their leading cells to a table now start.
///
/// Those cells are what opened each row: without them the rows share one left edge and one line
/// pitch, and read as a single paragraph. ~keep
fn table_cut_row_starts(segments: &[SegmentData], table_bboxes: &[TableCoverage]) -> Vec<(f32, f32)> {
    let turned = crate::pdf::hierarchy::majority_rotation(segments.iter().map(|segment| segment.rotation_degrees));
    if turned.is_none() || table_bboxes.is_empty() {
        return Vec::new();
    }
    let (cut, kept): (Vec<&SegmentData>, Vec<&SegmentData>) = segments
        .iter()
        .partition(|&segment| filter_segments_by_table_bboxes(vec![segment.clone()], table_bboxes).is_empty());
    cut.into_iter()
        .filter_map(|cut| {
            kept.iter()
                .filter(|kept| {
                    kept.has_same_rotation(cut)
                        && (kept.upright_baseline() - cut.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE
                        && kept.upright_advance_extent().0 > cut.upright_advance_extent().0
                })
                .min_by(|a, b| a.upright_advance_extent().0.total_cmp(&b.upright_advance_extent().0))
                .map(|kept| (kept.x, kept.y))
        })
        .collect()
}

/// Start a new paragraph at each of `row_starts`. Bold lines stay together: they are the wrapped
/// lines of column heads, whose first column the table also takes. ~keep
fn split_at_table_cut_rows(paragraphs: &mut Vec<PdfParagraph>, row_starts: &[(f32, f32)]) {
    if row_starts.is_empty() {
        return;
    }
    let opens_row = |line: &PdfLine| {
        !line.is_bold
            && line
                .segments
                .iter()
                .any(|segment| row_starts.contains(&(segment.x, segment.y)))
    };
    let mut split = Vec::with_capacity(paragraphs.len());
    for mut paragraph in std::mem::take(paragraphs) {
        while let Some(at) = paragraph.lines.iter().skip(1).position(opens_row) {
            let mut rest = paragraph.clone();
            rest.lines = paragraph.lines.split_off(at + 1);
            paragraph.block_bbox = None;
            rest.block_bbox = None;
            split.push(std::mem::replace(&mut paragraph, rest));
        }
        split.push(paragraph);
    }
    synchronize_paragraph_text_metadata(&mut split);
    *paragraphs = split;
}

/// One visual line of a page, as clustered by [`compute_paragraph_gap_ys_in_shared_frame`].
struct LineBand {
    top: f32,
    bottom: f32,
    height: f32,
    monospace: bool,
    anchor_y: f32,
    /// Index of the segment that starts the line, along the reading direction.
    first: usize,
    /// Index of the segment that ends the line, along the reading direction.
    last: usize,
    /// Indices of every segment on the line, in the order they were clustered.
    members: Vec<usize>,
}

fn compute_paragraph_gap_ys_in_shared_frame(segments: &[SegmentData]) -> Vec<f32> {
    if segments.len() < 2 {
        return Vec::new();
    }

    let mut order: Vec<usize> = (0..segments.len()).collect();
    order.sort_by(|&a, &b| paragraph_gap_axis(&segments[b]).total_cmp(&paragraph_gap_axis(&segments[a])));

    let mut lines: Vec<LineBand> = Vec::new();
    for &i in &order {
        let seg = &segments[i];
        let (bottom, top) = if seg.is_unrotated() {
            (seg.y, seg.y + seg.height)
        } else {
            seg.upright_cross_extent()
        };
        let baseline = paragraph_gap_axis(seg);
        let tolerance = (seg.height * 0.5).max(1.0);
        match lines.last_mut() {
            Some(line) if (baseline - line.anchor_y).abs() <= tolerance => {
                line.top = line.top.max(top);
                line.bottom = line.bottom.min(bottom);
                line.height = line.height.max(seg.height);
                line.monospace &= seg.is_monospace;
                line.members.push(i);
                if seg.upright_advance_extent().0 < segments[line.first].upright_advance_extent().0 {
                    line.first = i;
                }
                if seg.upright_advance_extent().1 > segments[line.last].upright_advance_extent().1 {
                    line.last = i;
                }
            }
            _ => lines.push(LineBand {
                top,
                bottom,
                height: seg.height,
                monospace: seg.is_monospace,
                anchor_y: baseline,
                first: i,
                last: i,
                members: vec![i],
            }),
        }
    }
    if lines.len() < 2 {
        return Vec::new();
    }

    let mut heights: Vec<f32> = lines.iter().map(|l| l.height).collect();
    heights.sort_by(|a, b| a.total_cmp(b));
    let median_height = heights[heights.len() / 2];
    let gap_threshold = median_height * PARAGRAPH_GAP_HEIGHT_FACTOR;
    let leading = body_leading(&lines, median_height);
    let advance_threshold = leading * PARAGRAPH_BREAK_LEADING_MULTIPLE;
    let advances: Vec<f32> = lines
        .windows(2)
        .map(|pair| pair[0].anchor_y - pair[1].anchor_y)
        .collect();

    let pair_height = |index: usize| lines[index].height.max(lines[index + 1].height).max(median_height);
    let left_of = |line: &LineBand| segments[line.first].upright_advance_extent().0;
    let right_of = |line: &LineBand| segments[line.last].upright_advance_extent().1;
    let run_is_block = |run: std::ops::Range<usize>| {
        let run_left = lines[run.start..=run.end]
            .iter()
            .map(left_of)
            .fold(f32::INFINITY, f32::min);
        let column_tolerance = median_height * COLUMN_LEFT_EDGE_TOLERANCE_HEIGHT_FACTOR;
        let ran_out_of_room = |index: usize, edge: f32| {
            heading_line_ran_out_of_room(&segments[lines[index].last], &segments[lines[index + 1].first], edge)
        };
        let wrapped: Vec<usize> = (0..advances.len())
            .filter(|&index| {
                !(run.start..=run.end).contains(&index)
                    && (left_of(&lines[index]) - run_left).abs() <= column_tolerance
                    && advances[index] <= leading + pair_height(index) * PARAGRAPH_SPACING_HEIGHT_FACTOR
            })
            .collect();
        let continued = column_edge::wrapped_lines_in_run_column(
            &wrapped,
            run.start..=run.end,
            &lines,
            run_left,
            |index| right_of(&lines[index]),
            median_height,
        );
        let size_of = |index: usize| segments[lines[index].last].font_size;
        let mut edge_lines = continued.clone();
        edge_lines.sort_by(|&a, &b| right_of(&lines[b]).total_cmp(&right_of(&lines[a])));
        let Some(column_right_edge) = edge_lines.into_iter().find_map(|edge_line| {
            let edge = right_of(&lines[edge_line]);
            let size = size_of(edge_line);
            let slack = HEADING_WRAP_RIGHT_EDGE_TOLERANCE_FONT_FACTOR * size.max(1.0);
            let confirmed = continued
                .iter()
                .filter(|&&index| {
                    let end = right_of(&lines[index]);
                    (size_of(index) - size).abs() <= HEADING_CONTINUATION_FONT_SIZE_TOLERANCE_PT
                        && end <= edge
                        && end >= edge - slack
                })
                .count();
            (confirmed >= COLUMN_EDGE_MIN_WRAPPED_LINES).then_some(edge)
        }) else {
            return false;
        };
        let overshoot = (column_right_edge - run_left) * COLUMN_OVERSHOOT_WIDTH_FRACTION;
        let filled = run
            .clone()
            .filter(|&index| {
                right_of(&lines[index]) <= column_right_edge + overshoot && ran_out_of_room(index, column_right_edge)
            })
            .count();
        filled * 2 > run.len()
    };
    let at_block_pitch = advances_at_their_block_pitch(
        &advances,
        median_height * PARAGRAPH_SPACING_RECURRENCE_HEIGHT_FACTOR,
        run_is_block,
    );

    let short_entries = loose_entries::short_entry_advances(&lines, segments, &advances, &at_block_pitch);

    let mut gap_ys = Vec::new();
    for (index, pair) in lines.windows(2).enumerate() {
        let gap = pair[0].bottom - pair[1].top;
        let advance = advances[index];
        let pair_height = pair_height(index);
        let recurs = || {
            let tolerance = pair_height * PARAGRAPH_SPACING_RECURRENCE_HEIGHT_FACTOR;
            advances
                .iter()
                .enumerate()
                .any(|(other, &other_advance)| other != index && (other_advance - advance).abs() <= tolerance)
        };
        let space_after =
            !at_block_pitch[index] && advance > leading + pair_height * PARAGRAPH_SPACING_HEIGHT_FACTOR && recurs();
        let next_pitch = advances.get(index + 1).copied().unwrap_or(0.0);
        let next_size = segments[lines[index + 1].last].font_size.max(1.0);
        let line_width = right_of(&lines[index]) - left_of(&lines[index]);
        let next_width = right_of(&lines[index + 1]) - left_of(&lines[index + 1]);
        let line_words: usize = lines[index]
            .members
            .iter()
            .map(|&member| segments[member].text.split_whitespace().count())
            .sum();
        let line_has_letter = lines[index]
            .members
            .iter()
            .any(|&member| segments[member].text.chars().any(char::is_alphabetic));
        let next_opens_with_letter = segments[lines[index + 1].first]
            .text
            .trim_start()
            .chars()
            .next()
            .is_some_and(char::is_alphabetic);
        let line_size = segments[lines[index].first].font_size;
        let line_single_size = lines[index].members.iter().all(|&member| {
            let segment = &segments[member];
            segment.text.trim().is_empty()
                || (segment.font_size - line_size).abs() <= loose_entries::SAME_SIZE_TOLERANCE_PT
        });
        let apart_short_line = next_pitch > 0.0
            && advance >= next_pitch * super::paragraphs::short_entry::APART_PITCH_FACTOR
            && line_words >= 2
            && line_has_letter
            && next_opens_with_letter
            && line_single_size
            && line_width > 0.0
            && next_width > 0.0
            && line_width < next_width * super::paragraphs::short_entry::APART_SHORT_LINE_WIDTH_FACTOR
            && left_of(&lines[index]) - left_of(&lines[index + 1])
                >= next_size * super::paragraphs::short_entry::APART_INDENT_FONT_FACTOR;
        if (gap > gap_threshold
            || advance > advance_threshold
            || space_after
            || short_entries[index]
            || apart_short_line)
            && !(pair[0].monospace && pair[1].monospace)
        {
            gap_ys.push((pair[0].bottom + pair[1].top) / 2.0);
        }
    }
    gap_ys
}

/// Which advances are the line pitch of a block set at one pitch, per
/// [`LOOSE_BLOCK_MIN_PITCH_ADVANCES`].
///
/// A run is a maximal stretch of advances within `tolerance` of its first one. When the
/// advance before the run is tighter, the run's first advance leaves the paragraph above,
/// so it is the space after that paragraph and not part of the block; when the advance
/// after the run is tighter, the run's last advance enters the paragraph below and is
/// space-after too. A long enough run is a block only when `run_is_block` accepts its
/// advances.
fn advances_at_their_block_pitch(
    advances: &[f32],
    tolerance: f32,
    run_is_block: impl Fn(std::ops::Range<usize>) -> bool,
) -> Vec<bool> {
    let mut at_block_pitch = vec![false; advances.len()];
    let mut start = 0;
    while start < advances.len() {
        let pitch = advances[start];
        let end = advances[start + 1..]
            .iter()
            .position(|advance| (advance - pitch).abs() > tolerance)
            .map_or(advances.len(), |offset| start + 1 + offset);
        let inside = if start > 0 && advances[start - 1] < pitch {
            start + 1
        } else {
            start
        };
        let stop = if end < advances.len() && advances[end] < pitch {
            end - 1
        } else {
            end
        };
        if stop.saturating_sub(inside) >= LOOSE_BLOCK_MIN_PITCH_ADVANCES && run_is_block(inside..stop) {
            at_block_pitch[inside..stop].fill(true);
        }
        start = end;
    }
    at_block_pitch
}

/// Estimate the body leading of a page from its own line pitch: the tightest
/// baseline-to-baseline advance between consecutive lines, floored at the
/// median line height.
///
/// The tightest advance is used rather than the median or the mode because a
/// short block-structured page — a memo of five one-line blocks, say — has more
/// break-sized advances than body-sized ones, so any central statistic reports
/// the break spacing as normal and no break can ever be detected. The floor is
/// what makes the minimum safe: an advance below one line height is not a
/// wrapped line at all (stacked accents, a subscript resolved onto its own
/// band) and must not be allowed to shrink the estimate and split every
/// ordinary line on the page.
fn body_leading(lines: &[LineBand], median_height: f32) -> f32 {
    let tightest = lines
        .windows(2)
        .map(|pair| pair[0].anchor_y - pair[1].anchor_y)
        .filter(|advance| advance.is_finite() && *advance > 0.0)
        .fold(f32::INFINITY, f32::min);
    if tightest.is_finite() {
        tightest.max(median_height)
    } else {
        median_height
    }
}

fn paragraph_gap_axis(segment: &SegmentData) -> f32 {
    if segment.is_unrotated() {
        segment.y
    } else {
        segment.upright_baseline()
    }
}

/// Convert a flat list of text segments into grouped paragraphs.
///
/// Groups consecutive segments by font changes, bold changes, list markers, and
/// paragraph gap positions. Each group is then classified via `finalize_paragraph`.
/// The text of the whole visual line each segment belongs to, indexed alongside
/// `lines`.
///
/// The numbered-heading break terms test a predicate against a line's opening
/// token, but this loop walks SEGMENTS, and a heading set with a hanging number
/// arrives as two of them on one baseline -- `"3.1.7"` and
/// `"Innovatie/ontwikkelingen"`. Neither segment alone starts with a section
/// number the way the assembled line does, so the terms never fired and the
/// heading was left to the ordinary paragraph-gap rule, which needs a gap wider
/// than ordinary line pitch. `merge_continuation_paragraphs::starts_numbered_section`
/// already re-joins a paragraph's first line for exactly this reason; this is the
/// same re-join on the grouper side, so the two passes agree. See #1609. ~keep
fn visual_line_texts(lines: &[SegmentData]) -> VisualLineTexts {
    let mut texts = Vec::new();
    let mut line_of_segment = Vec::with_capacity(lines.len());
    let mut start = 0usize;
    while start < lines.len() {
        let mut end = start + 1;
        // Same-visual-line test as `starts_new_line` below: consecutive, so the two
        // cannot disagree about where a line ends. ~keep
        while end < lines.len()
            && lines[end].has_same_rotation(&lines[end - 1])
            && (lines[end].upright_baseline() - lines[end - 1].upright_baseline()).abs()
                <= INLINE_STYLE_BASELINE_TOLERANCE
        {
            end += 1;
        }
        let joined = lines[start..end]
            .iter()
            .map(|segment| segment.text.trim())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        line_of_segment.resize(end, texts.len());
        texts.push(joined);
        start = end;
    }
    VisualLineTexts { texts, line_of_segment }
}

/// One joined text per visual line, shared by every segment on that line.
struct VisualLineTexts {
    texts: Vec<String>,
    line_of_segment: Vec<usize>,
}

impl VisualLineTexts {
    /// The text of the whole visual line the segment at `index` belongs to.
    fn of_segment(&self, index: usize) -> &str {
        &self.texts[self.line_of_segment[index]]
    }
}

/// Whether `line`, the first line of a column, carries on the sentence that `prev`, the last
/// line of the column before it, leaves open: `prev` does not end a sentence and `line` opens in
/// lowercase. The two tests are the ones that join two paragraphs inside a column.
fn runs_on_in_next_column(prev: &SegmentData, line: &SegmentData) -> bool {
    !super::paragraphs::text_ends_sentence(&prev.text) && super::paragraphs::text_starts_lowercase(&line.text)
}

// GH#1806: values mirror the column-gutter bounds already measured for the equivalent
// span-level question in `pdf::native::text` (`MIN_DENSE_COLUMN_GUTTER_FRACTION`/`_PTS`,
// `MAX_DENSE_COLUMN_GUTTER_FRACTION`, `FULL_WIDTH_FURNITURE_FRACTION`), restated here
// against this consumer's own content-width estimate rather than re-derived from
// scratch. ~keep
const PARAGRAPH_COLUMN_GUTTER_MIN_FRACTION: f32 = 0.02;
const PARAGRAPH_COLUMN_GUTTER_MIN_PTS: f32 = 10.0;
const PARAGRAPH_COLUMN_GUTTER_MAX_FRACTION: f32 = 0.25;
const PARAGRAPH_FULL_WIDTH_FURNITURE_FRACTION: f32 = 0.55;

/// The page's single column corridor, from `lines`' own geometry: an x-interval (in each
/// segment's own upright reading frame) that no segment's ink occupies. `None` when the
/// page presents no such corridor (a single column) or several (a grid/form/table) --
/// several qualifying corridors is the same "not a two-column page" signal
/// `document::columns::prose_two_column_gutter` already applies at the span level.
///
/// GH#1806: computed here, from `SegmentData`, rather than threaded down from
/// `native::hierarchy`'s own span-level gutter detection. This grouper is the only
/// consumer of the result, and threading it through would add a per-page channel through
/// `extract_all_segments`, `SegmentStructureConfig` and `PageInput` for one bool per
/// paragraph boundary. This is a MERGE-SUPPRESSION consumer only -- it can suppress a
/// break vote's absence, never force one -- so a corridor found here that later turns out
/// not to be a real column gutter can only leave two segments un-merged, never wrongly
/// merge or reorder anything. ~keep
pub(super) fn page_column_corridor_segments<'a>(
    lines: impl IntoIterator<Item = &'a SegmentData>,
) -> Option<(f32, f32)> {
    let mut extents: Vec<(f32, f32)> = lines
        .into_iter()
        .filter(|line| !line.text.trim().is_empty())
        .map(SegmentData::upright_advance_extent)
        .filter(|&(left, right)| left.is_finite() && right.is_finite() && right > left)
        .collect();
    if extents.len() < 2 {
        return None;
    }
    let content_min = extents.iter().map(|&(left, _)| left).fold(f32::INFINITY, f32::min);
    let content_max = extents
        .iter()
        .map(|&(_, right)| right)
        .fold(f32::NEG_INFINITY, f32::max);
    let content_width = content_max - content_min;
    if !(content_width.is_finite() && content_width > 0.0) {
        return None;
    }

    // A full-width line (a title, a running header, a footer) straddles any real column
    // corridor by construction and must not be read as occupying "one side" of it. ~keep
    let furniture_width = content_width * PARAGRAPH_FULL_WIDTH_FURNITURE_FRACTION;
    extents.retain(|&(left, right)| right - left < furniture_width);
    if extents.len() < 2 {
        return None;
    }
    let min_gutter = (content_width * PARAGRAPH_COLUMN_GUTTER_MIN_FRACTION).max(PARAGRAPH_COLUMN_GUTTER_MIN_PTS);
    let max_gutter = content_width * PARAGRAPH_COLUMN_GUTTER_MAX_FRACTION;
    extents.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut corridors: Vec<(f32, f32)> = Vec::new();
    let mut running_right = extents[0].1;
    for &(left, right) in &extents[1..] {
        if left - running_right >= min_gutter {
            corridors.push((running_right, left));
        }
        running_right = running_right.max(right);
    }
    let mut qualifying = corridors
        .into_iter()
        .filter(|&(left, right)| right - left <= max_gutter);
    let first = qualifying.next()?;
    qualifying.next().is_none().then_some(first)
}

fn page_column_corridor(lines: &[SegmentData]) -> Option<(f32, f32)> {
    page_column_corridor_segments(lines)
}

// A late script may follow more spans than the glyph-attachment lookback. Keep only the current
// printed row's font and extent, so paragraph continuity stays constant-time without assigning a base. ~keep
struct ParagraphVisualRow<'a> {
    anchor: &'a SegmentData,
    left: f32,
    right: f32,
}

impl<'a> ParagraphVisualRow<'a> {
    fn new(anchor: &'a SegmentData) -> Self {
        let (left, right) = anchor.upright_advance_extent();
        Self { anchor, left, right }
    }

    fn carries_script(&self, script: &SegmentData) -> bool {
        self.carries_script_within(script, false)
    }

    /// Whether `script` reads as a script of this row. A member of a nested stack sits past the reach
    /// of a single mark, so `stacked` widens the offset to the stack's.
    fn carries_script_within(&self, script: &SegmentData, stacked: bool) -> bool {
        let base = self.anchor;
        // A bullet glyph is set apart from the text beside it, not under it: that text is the
        // item's body, never a script run of the glyph. Other markers, such as the label `(0)`,
        // are text and can carry a script. ~keep
        if is_bullet_glyph_text(&base.text)
            || base.is_monospace
            || script.is_monospace
            || base.assigned_role != script.assigned_role
            || !base.has_same_frame(script)
            || base.font_size <= script.font_size
            || script.font_size <= 0.0
            || base.width < 0.0
            || script.width < 0.0
            || ![
                self.left,
                self.right,
                base.font_size,
                script.font_size,
                base.width,
                script.width,
                script.upright_advance_extent().1,
                base.upright_baseline(),
                script.upright_baseline(),
                script.upright_advance_extent().0,
            ]
            .iter()
            .all(|value| value.is_finite())
        {
            return false;
        }
        let delta = (base.upright_baseline() - script.upright_baseline()).abs();
        let offset_fits = if stacked {
            crate::script_run::is_script_row_baseline_offset(delta, base.font_size, script.font_size)
        } else {
            is_script_run_offset(base, script, delta, base.font_size)
        };
        offset_fits
            && crate::script_run::is_script_run_forward_gap(
                self.left,
                self.right,
                script.upright_advance_extent().0,
                base.font_size,
            )
    }

    fn include(&mut self, segment: &'a SegmentData) {
        let (left, right) = segment.upright_advance_extent();
        self.left = self.left.min(left);
        self.right = self.right.max(right);
        if segment.font_size > self.anchor.font_size {
            self.anchor = segment;
        }
    }
}

/// Whether `text` is nothing but one bullet glyph.
fn is_bullet_glyph_text(text: &str) -> bool {
    let mut characters = text.trim().chars();
    characters.next().is_some_and(super::list_marker::is_bullet_glyph) && characters.next().is_none()
}

/// Whether `marker` is a bare list marker standing at the left of `body` on the same printed row
/// and within one hanging indent of it: the geometry [`accepts_detached_list_marker`] requires.
fn marker_stands_left_of_row_body(marker: &SegmentData, body: &SegmentData) -> bool {
    if !is_bare_detached_list_marker(&marker.text) || is_bare_list_marker(&body.text) || !marker.has_same_rotation(body)
    {
        return false;
    }
    let font_size = marker.font_size.max(body.font_size);
    let (marker_start, marker_end) = marker.upright_advance_extent();
    let (body_start, _) = body.upright_advance_extent();
    let baseline_delta = (marker.upright_baseline() - body.upright_baseline()).abs();
    let indent = body_start - marker_end;
    font_size.is_finite()
        && font_size > 0.0
        && baseline_delta <= font_size * DETACHED_MARKER_BASELINE_TOLERANCE_FONT_FACTOR
        && body_start > marker_start
        && indent >= -(font_size * DETACHED_MARKER_MAX_OVERLAP_FONT_FACTOR)
        && indent <= font_size * DETACHED_MARKER_MAX_INDENT_FONT_FACTOR
}

/// Put a list marker ahead of the body it stands beside when the producer drew the body first, so
/// the row reads marker then body whatever order the content stream used. A marker that follows its
/// body is otherwise taken for the start of the next item's line and takes that line for its body.
fn place_markers_before_their_row_bodies(mut lines: Vec<SegmentData>) -> Vec<SegmentData> {
    for index in 1..lines.len() {
        if marker_stands_left_of_row_body(&lines[index], &lines[index - 1]) {
            lines.swap(index, index - 1);
        }
    }
    lines
}

/// Whether `line`, upright, follows a block that is wholly an italic outline heading: an
/// unterminated title of at most [`MAX_HEADING_WORD_COUNT`] words opened by an outline
/// enumerator, set in italic apart from its marker.
fn ends_italic_outline_heading(current_lines: &[&SegmentData], line: &SegmentData) -> bool {
    if line.is_italic || line.text.trim().is_empty() {
        return false;
    }
    // Bounding the words first keeps a long italic paragraph from being rescanned whole
    // at every one of its line starts. ~keep
    let mut word_count = 0;
    for segment in current_lines {
        word_count += segment.text.split_whitespace().count();
        if word_count > MAX_HEADING_WORD_COUNT {
            return false;
        }
    }
    if !super::classify::segments_all_emphasized(current_lines.iter().copied(), |segment| segment.is_italic) {
        return false;
    }
    let text = current_lines
        .iter()
        .map(|segment| segment.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    super::classify::outline_enumerator(&text).is_some() && !super::classify::ends_with_sentence_period(&text)
}

fn blocks_to_paragraphs(
    lines: Vec<SegmentData>,
    heading_map: &[(f32, Option<u8>)],
    paragraph_gap_ys: &[f32],
) -> Vec<PdfParagraph> {
    blocks_to_paragraphs_with_column_breaks(lines, heading_map, paragraph_gap_ys).0
}

/// [`blocks_to_paragraphs`], and the column joins it declined. The continuation merge reads them, so it
/// does not join again what this grouper kept apart (#4499).
fn blocks_to_paragraphs_with_column_breaks(
    lines: Vec<SegmentData>,
    heading_map: &[(f32, Option<u8>)],
    paragraph_gap_ys: &[f32],
) -> (Vec<PdfParagraph>, Vec<stray_scripts::RowBreak>) {
    if lines.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let lines = place_markers_before_their_row_bodies(lines);

    let gap_info = super::classify::precompute_gap_info(heading_map);
    let visual_line_texts = visual_line_texts(&lines);
    let column_corridor = page_column_corridor(&lines);
    let mut column_breaks: Vec<stray_scripts::RowBreak> = Vec::new();

    let mut pending: Vec<(std::ops::Range<usize>, PendingParagraph)> = Vec::new();
    let mut current_lines: Vec<&SegmentData> = Vec::new();
    let mut current_is_single_visual_line = true;
    let mut prev_idx = 0usize;
    let mut visual_row: Option<ParagraphVisualRow<'_>> = None;
    let mut stack_end: Option<usize> = None;
    let mut stack_members: Vec<usize> = Vec::new();
    let mut extended_stack_base = None;

    for (line_idx, line) in lines.iter().enumerate() {
        // The members of a nested script stack on the previous run join its row past a single mark's
        // reach; the stack ends at its last member. ~keep
        if stack_end.is_none_or(|end| line_idx > end) {
            let stack_base = line_idx.checked_sub(1);
            stack_members = stack_base
                .map(|base| script_stack_members(&lines, base))
                .filter(|members| members.contains(&line_idx))
                .unwrap_or_default();
            stack_end = stack_members.iter().copied().max();
            extended_stack_base = stack_base.filter(|&base| {
                let root = &lines[base];
                stack_members
                    .iter()
                    .any(|&member| stack_member_exceeds_row_reach(root, &lines[member]))
            });
        }
        let in_stack = stack_members.contains(&line_idx);
        // A sign admitted through its script parent can cross a gap measured from the
        // root's baseline. Keep that stack together only while its root is in this paragraph.
        let in_extended_stack = in_stack
            && extended_stack_base.is_some_and(|base| {
                base >= line_idx - current_lines.len()
                    && lines[base].has_same_rotation(line)
                    && lines[base].assigned_role == line.assigned_role
            });
        let is_row_script = in_extended_stack
            || visual_row
                .as_ref()
                .is_some_and(|row| row.carries_script_within(line, in_stack));
        let should_break = if current_lines.is_empty() {
            false
        } else {
            let prev = current_lines.last().unwrap();
            // The look-back exists because a subscript is not always adjacent to its base in segment
            // order. Its baseline is below the row's, and the upstream row-band sort keys on top-y,
            // so a cell further right on the row can be emitted between the two: on GH#1617's
            // reproducer `WA` (x 211.08) arrives after `dB` (x 253.30) and is compared against it
            // rather than against `L` (x 206.78), which it actually abuts. Reuniting them in the
            // ORDER the page prints would need per-glyph positions; suppressing the break is what
            // keeps the subscript from becoming an element of its own, which is the defect. ~keep
            let font_reference = visual_row
                .as_ref()
                .filter(|row| row.carries_script(prev))
                .map_or(*prev, |row| row.anchor);
            // A run admitted as the continuation of a word in another size (`SU` then the small
            // caps ` BWO R D`) does not set the size the next run is compared against; the
            // paragraph's dominant size does. ~keep
            let reference_size = if continues_word_in_another_size(&current_lines) {
                dominant_font_size(&current_lines)
            } else {
                font_reference.font_size
            };
            let font_change = (line.font_size - reference_size).abs() > 1.5
                && !is_row_script
                && !returns_to_line_after_marks(&current_lines, line)
                && !continues_line_through_signs(&current_lines, line)
                && !is_inline_style_transition(
                    current_is_single_visual_line,
                    prev,
                    line,
                    INLINE_FONT_SIZE_MAX_FORWARD_GAP_FONT_FACTOR,
                )
                && !continues_word_on_baseline(prev, line)
                && !current_lines
                    .iter()
                    .rev()
                    .take(SCRIPT_RUN_BASE_LOOKBACK)
                    .any(|candidate| is_script_run_of(candidate, line));
            let role_change = line.assigned_role != prev.assigned_role;
            let bold_change = line.is_bold != font_reference.is_bold
                && !is_row_script
                && !is_inline_style_transition(
                    current_is_single_visual_line,
                    prev,
                    line,
                    INLINE_STYLE_MAX_FORWARD_GAP_FONT_FACTOR,
                );
            let rotation_change = !line.has_same_frame(prev);

            let starts_new_line = rotation_change
                || (!in_extended_stack
                    && (line.upright_baseline() - prev.upright_baseline()).abs() > INLINE_STYLE_BASELINE_TOLERANCE
                    && !is_script_run_of(prev, line));
            let has_same_line_follower = lines.get(line_idx + 1).is_some_and(|next| {
                next.has_same_frame(line)
                    && (next.upright_baseline() - line.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE
            });
            let whole_visual_line = visual_line_texts.of_segment(line_idx);
            // A dash after a lowered mark is back on the baseline of its own line: it is a minus sign. ~keep
            let is_minus_sign = line.text.trim_start().starts_with(['-', '–', '—'])
                && returns_to_line_after_marks(&current_lines, line);
            let is_list = starts_new_line
                && !is_minus_sign
                && !super::list_marker::opens_middle_dot_ellipsis(whole_visual_line)
                && (looks_like_list_item(&line.text) || (has_same_line_follower && is_bare_list_marker(&line.text)));
            // A numbered section heading always begins a new element. Without this
            // term a run of same-size, same-weight, evenly-spaced headings
            // ("1.3 Gasinstallatie", "1.4 Elektrische installatie", ...) yields no
            // break signal at all: `looks_like_list_item` deliberately returns
            // `false` for numbered section headings, so recognising the line as a
            // heading removes the only boundary this grouper would otherwise see,
            // and the whole run collapses into one paragraph. `is_numbered_section_heading`
            // (not the looser `starts_with_section_number`) is used deliberately so
            // prose beginning with a bare year — "2024 was een druk jaar" — does not
            // break its paragraph. See #1386. ~keep
            let starts_section =
                starts_new_line && super::classify::is_numbered_section_heading(visual_line_texts.of_segment(line_idx));
            // A formula line under a hat drawn as a lone letter starts a new paragraph.
            // The heading rule used to break there; joined, the two print as "bX". ~keep
            let accent_over_formula =
                starts_new_line && accent_letter_over_formula_start(prev, line, visual_line_texts.of_segment(line_idx));
            // A numbered section heading also always ENDS the element it opens: without
            // this term nothing else distinguishes a heading from the body text that
            // follows it when both share font size, weight, role and line spacing --
            // exactly the shape of a bold-only page in #1467, where the heading and the
            // callout beneath it are otherwise identical on every signal this grouper
            // checks. `starts_section` (above) only fires while classifying the
            // heading's OWN line and cannot see forward to close it once it opens; this
            // looks backward at `prev` instead. Restricting to `current_lines.len() ==
            // 1` scopes the break to the line directly after the heading, so a
            // paragraph that is already several lines long is untouched, and
            // `heading_wraps_onto` exempts a heading that is itself still wrapping onto
            // its next physical line rather than handing off to unrelated content. See
            // #1467. ~keep
            // GH#1634: `current_is_single_visual_line` also switches the closing
            // term off once a genuine heading wrap has been absorbed, so a
            // two-line heading was never closed and pulled the whole body in
            // after it. A numbered heading that spans exactly one wrap is still
            // a heading and must still close. ~keep
            // GH#1740: closing used to require `visual_line_count(&current_lines) ==
            // 2` -- a numbered heading was allowed to wrap once and never twice,
            // because a THIRD line made the element no longer "a single visual
            // line plus one wrap" and this term stopped applying, so
            // `follows_section` closed the heading one line early regardless of
            // whether the third line actually continued it. The count is dropped:
            // this stays true for as long as `current_lines` is nothing but the
            // heading's own first line and lines already accepted as its
            // continuation, however many there have been, so the SAME per-line
            // continuation test (`heading_continuation_accepted`, below) decides
            // every subsequent line too, and `follows_section` closes at the
            // first one that fails it. ~keep
            let heading_wrap_chain_open = !current_is_single_visual_line
                && current_lines
                    .first()
                    .is_some_and(|first| super::classify::is_numbered_section_heading(first.text.trim()));
            // For a wrapped heading `prev` is the continuation line, whose own
            // text carries no number -- so the numbered-heading test has to look
            // at the paragraph's first segment instead, which
            // `heading_wrap_chain_open` already does. ~keep
            // GH#1637: `heading_wraps_onto` is a RIGHT-edge test and must stay
            // scoped to the `current_is_single_visual_line` branch (#1467's
            // no-indent heading, where a right edge is the only signal available).
            // A hanging-indent heading that has absorbed a wrap already has a
            // LEFT-edge answer from `heading_continuation_is_hanging_indent` below,
            // and that answer is authoritative: a wrap's last line and a run-in
            // sub-heading beneath it are both short by definition, so their right
            // edges land within tolerance of each other by coincidence on real
            // documents, not because the run-in continues the heading. Applying
            // `heading_wraps_onto` beyond the first wrap let that coincidence
            // override the correct left-edge answer and kept the heading open
            // across the run-in and the body beneath it -- true at every wrap
            // depth, not just the second line, so `heading_wraps_onto` stays
            // scoped to `current_is_single_visual_line` after GH#1740 too. ~keep
            // GH#1650: `heading_wraps_onto` and `heading_continuation_is_hanging_indent`
            // are both blind to a no-indent heading whose title is set in the HEADING
            // font: there is no indent to measure, and the wrap's short last line never
            // matches the heading's own right edge. `heading_continuation_at_margin` is
            // the third exemption -- it measures the line BEFORE the one being tested
            // against the body column beneath the pair, not the continuation's own
            // width, so a short last line cannot satisfy it by accident (see its own
            // doc comment and GH#1650's page 4 control). GH#1740: that is also what
            // lets it generalise to a heading's third line, fourth, and so on --
            // `prev` is always the immediately preceding line, wrap or not, so the
            // same "does the line before `line` fill the column" test applies
            // unchanged at every step, and a heading's genuinely last line (always
            // short, by definition) fails it and stops the chain. ~keep
            let heading_continuation_accepted = current_lines.first().is_some_and(|heading_start| {
                (current_is_single_visual_line
                    && super::classify::is_numbered_section_heading(visual_line_texts.of_segment(prev_idx))
                    && (heading_wraps_onto(prev, line)
                        || heading_continuation_at_margin(heading_start, prev, line, &lines, line_idx)))
                    || (heading_wrap_chain_open
                        && heading_continuation_at_margin(heading_start, prev, line, &lines, line_idx))
                    || heading_continuation_is_hanging_indent(heading_start, prev, line)
            });
            let follows_section = starts_new_line
                && ((current_is_single_visual_line
                    && super::classify::is_numbered_section_heading(visual_line_texts.of_segment(prev_idx))
                    && !heading_continuation_accepted)
                    || heading_wrap_chain_open)
                && !heading_continuation_accepted;
            // GH#1650: a heading set larger than the body outruns the body's own
            // leading by construction -- `compute_paragraph_gap_ys_in_shared_frame`'s
            // `body_leading` is the page's tightest pitch, and a 12pt heading at
            // 16.8pt leading is always going to exceed 1.5x an 8pt body's 10.56pt
            // pitch. `crossed_gap` cannot see that this is the heading's OWN pitch
            // rather than a blank-line paragraph break, so a continuation the other
            // two terms already accepted must not be re-cut here. See #1467 and
            // #1615 for why a continuation `follows_section` rejects must still be
            // able to cross a gap -- this exemption is scoped to exactly the same
            // boundary `follows_section` accepts, not to headings in general. ~keep
            let crossed_gap = !in_extended_stack
                && !heading_continuation_accepted
                && paragraph_gap_ys.iter().any(|&gap_y| {
                    let previous_baseline = prev.upright_baseline();
                    let current_baseline = line.upright_baseline();
                    let (upper, lower) = if previous_baseline > current_baseline {
                        (previous_baseline, current_baseline)
                    } else {
                        (current_baseline, previous_baseline)
                    };
                    gap_y < upper && gap_y > lower
                });
            // GH#1806: two lines on opposite sides of the page's column corridor, sharing
            // no horizontal extent at all, are not one paragraph -- whatever reading order
            // the page is in. The existing terms vote on rotation, font, role, weight, list
            // marker, section number and VERTICAL gap; none of them has a horizontal term,
            // so a left column's last line and the right column's first body line, whose
            // boxes happened to overlap by a couple of points in y, were merged into one
            // full-width element. A full-width line straddles the corridor by construction
            // (see `page_column_corridor`), so it can never satisfy "opposite sides" and is
            // unaffected; a heading's own two sides sharing a baseline are two entries in
            // `lines`, not one, so `starts_new_line` (required here) already excludes that
            // case, which `find_heading_runs` handles on its own path (GH#1809). A paragraph that
            // stops short of the end of a sentence at the foot of one column and carries on in
            // lowercase at the top of the next is one paragraph, so across the corridor neither
            // this term nor `crossed_gap` breaks it: the next column starts above the foot of the
            // first, so every paragraph gap of the page lies between the two baselines (#4153). ~keep
            // A page whose gutter is too wide for `page_column_corridor` still has a column break
            // where a left stack runs into a stack on its right (#4499). Its left edge feeds the
            // same per-column join test as the page corridor. ~keep
            let panel_corridor_left = if column_corridor.is_none() && starts_new_line {
                column_join::panel_corridor_left(&lines, prev, line)
            } else {
                None
            };
            let corridor_sides = match column_corridor {
                Some((corridor_left, corridor_right)) if starts_new_line => {
                    let (prev_left, prev_right) = prev.upright_advance_extent();
                    let (line_left, line_right) = line.upright_advance_extent();
                    Some((
                        prev_right <= corridor_left && line_left >= corridor_right,
                        line_right <= corridor_left && prev_left >= corridor_right,
                    ))
                }
                Some(_) => None,
                None => panel_corridor_left.map(|_| (true, false)),
            };
            let across_corridor = corridor_sides.is_some_and(|(onto_right, onto_left)| onto_right || onto_left);
            // Only the column to the right can carry on the sentence: a line read back into a column
            // on the left follows from the order of the blocks, not from the text. A paragraph that
            // stops at the foot of the left column carries on only when the right column starts
            // higher than that foot and no wrapped line of the paragraph stopped short. A list
            // of words, set beside another (#4499), a side note and a cell of a diagram do
            // not, and the continuation merge keeps that break. ~keep
            let open_in_next_column =
                corridor_sides.is_some_and(|(onto_right, _)| onto_right) && runs_on_in_next_column(prev, line);
            let corridor_left = column_corridor
                .map(|(corridor_left, _)| corridor_left)
                .or(panel_corridor_left);
            let runs_on_across_corridor = open_in_next_column
                && corridor_left.is_some_and(|corridor_left| {
                    column_join::carries_on_across_corridor(&lines, prev, line, corridor_left)
                });
            // The merge also keeps apart a line of lowercase text read back into the left column while
            // the right column runs on under `prev`: it would join that line onto an unfinished
            // right-hand paragraph (#4499). A line that opens in no lowercase letter, such as an icon
            // glyph set beside the paragraph, is no such opener. ~keep
            let read_back_into_left = corridor_sides.is_some_and(|(_, onto_left)| onto_left)
                && super::paragraphs::text_starts_lowercase(&line.text)
                && column_corridor.is_some_and(|(_, corridor_right)| {
                    column_join::right_column_runs_on_under(&lines, prev, line, corridor_right)
                });
            if (open_in_next_column && !runs_on_across_corridor) || read_back_into_left {
                column_breaks.push(stray_scripts::RowBreak::between(prev, line));
            }
            let crosses_column_corridor = across_corridor && !runs_on_across_corridor;
            // An italic outline heading (`B. Motor Vehicle Emissions Budgets and Transportation
            // Conformity`) ends where the upright body beneath it begins. The heading and its
            // body share size, weight and line pitch, so without this term 2026-13845's
            // lettered subsections were welded to their first body paragraph. ~keep
            let ends_italic_heading = starts_new_line && ends_italic_outline_heading(&current_lines, line);
            rotation_change
                || font_change
                || role_change
                || bold_change
                || is_list
                || starts_section
                || accent_over_formula
                || follows_section
                || (crossed_gap && !runs_on_across_corridor)
                || crosses_column_corridor
                || ends_italic_heading
        };

        if should_break && !current_lines.is_empty() {
            if let Some(para) = finalize_paragraph(&current_lines, heading_map, &gap_info) {
                pending.push((line_idx - current_lines.len()..line_idx, para));
            }
            current_lines.clear();
            current_is_single_visual_line = true;
            visual_row = None;
        }
        if let Some(row) = visual_row.as_mut() {
            if is_row_script
                || (row.anchor.has_same_rotation(line)
                    && (row.anchor.upright_baseline() - line.upright_baseline()).abs()
                        <= INLINE_STYLE_BASELINE_TOLERANCE)
            {
                row.include(line);
            } else {
                *row = ParagraphVisualRow::new(line);
            }
        } else {
            visual_row = Some(ParagraphVisualRow::new(line));
        }
        if let Some(first) = current_lines.first() {
            current_is_single_visual_line &= line.has_same_rotation(first)
                && (line.upright_baseline() - first.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE;
        }
        current_lines.push(line);
        prev_idx = line_idx;
    }

    if !current_lines.is_empty()
        && let Some(para) = finalize_paragraph(&current_lines, heading_map, &gap_info)
    {
        pending.push((lines.len() - current_lines.len()..lines.len(), para));
    }

    // `current_lines` is always the run of segments ending just before the one being read, so
    // each paragraph owns a consecutive range of `lines` and its segments move into it. A run
    // that made no paragraph lies between two that did and is dropped here. ~keep
    let input_lines = lines.len();
    let mut segments = lines.into_iter();
    let mut consumed = 0usize;
    let mut paragraphs: Vec<PdfParagraph> = Vec::with_capacity(pending.len());
    for (run, para) in pending {
        segments.by_ref().take(run.start - consumed).for_each(drop);
        consumed = run.end;
        paragraphs.push(para.into_paragraph(&mut segments));
    }

    keep_adjacent_numbered_entries_as_list(&mut paragraphs);
    demote_section_label_cells(&mut paragraphs);

    tracing::debug!(
        input_lines,
        output_paragraphs = paragraphs.len(),
        headings = paragraphs.iter().filter(|p| p.heading_level.is_some()).count(),
        lists = paragraphs.iter().filter(|p| p.is_list_item).count(),
        "blocks_to_paragraphs complete"
    );

    (paragraphs, column_breaks)
}

/// Whether a style transition is an inline run on the same visual line.
///
/// PDF glyph runs can overlap slightly because of font metrics. Larger
/// overlaps, reverse ordering, and wide gaps remain structural boundaries.
fn is_inline_style_transition(
    current_is_single_visual_line: bool,
    previous: &SegmentData,
    next: &SegmentData,
    max_forward_gap_font_factor: f32,
) -> bool {
    if previous.is_monospace || next.is_monospace || previous.assigned_role != next.assigned_role {
        return false;
    }
    if !previous.has_same_frame(next) {
        return false;
    }
    if !previous.font_size.is_finite()
        || !next.font_size.is_finite()
        || previous.font_size <= 0.0
        || next.font_size <= 0.0
        || !previous.upright_baseline().is_finite()
        || !next.upright_baseline().is_finite()
        || !previous.x.is_finite()
        || !next.x.is_finite()
        || !previous.width.is_finite()
        || !next.width.is_finite()
        || previous.width < 0.0
        || next.width < 0.0
    {
        return false;
    }
    let font_size = previous.font_size.max(next.font_size);
    let baseline_delta = (next.upright_baseline() - previous.upright_baseline()).abs();
    let (previous_start, previous_end) = previous.upright_advance_extent();
    let (next_start, _) = next.upright_advance_extent();
    let advance_gap = next_start - previous_end;

    // A sub/superscript is judged against the run it abuts, NOT against the paragraph's first
    // segment, so it is deliberately decided ahead of `current_is_single_visual_line`. That flag
    // answers "has this paragraph wrapped yet", and by the time a subscript appears on a product
    // card's fourth row the answer is yes -- which is why the reproducer stayed torn while every
    // unit test of the pair in isolation passed. The predicate below is tight enough to stand on
    // its own: same rotation, same role, non-monospace, a materially smaller font, a baseline
    // offset of a fraction of it, and a start inside or abutting the previous run. See GH#1617.
    //
    // Containment rather than `INLINE_STYLE_MAX_OVERLAP_FONT_FACTOR` is what reaches the four pairs
    // whose base glyph is not a span of its own: the row arrives as one `TJ` whose kerning spreads
    // its glyphs across the column, so the script starts *within* the previous run's extent, not a
    // few tenths of a point behind its end. ~keep
    if is_script_run_of(previous, next) {
        return true;
    }

    if !current_is_single_visual_line || baseline_delta > INLINE_STYLE_BASELINE_TOLERANCE {
        return false;
    }
    next_start >= previous_start
        && advance_gap >= -(font_size * INLINE_STYLE_MAX_OVERLAP_FONT_FACTOR)
        && advance_gap <= font_size * max_forward_gap_font_factor
}

/// Whether `next` carries on the line of a run that only smaller marks separate it from. A stacked
/// exponent can end on a mark raised past the reach of any single run, and the text after it is
/// still on its own line.
fn returns_to_line_after_marks(current_lines: &[&SegmentData], next: &SegmentData) -> bool {
    let marks = current_lines
        .iter()
        .rev()
        .take(SCRIPT_RUN_BASE_LOOKBACK)
        .position(|run| next.font_size - run.font_size <= 1.5);
    let Some(marks @ 1..) = marks else {
        return false;
    };
    let base = current_lines[current_lines.len() - 1 - marks];
    let gap = next.upright_advance_extent().0 - base.upright_advance_extent().1;
    base.has_same_frame(next)
        && base.assigned_role == next.assigned_role
        && (base.font_size - next.font_size).abs() <= 1.5
        && (next.upright_baseline() - base.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE
        && gap >= 0.0
        && gap <= next.font_size * INLINE_FONT_SIZE_MAX_FORWARD_GAP_FONT_FACTOR
}

/// Whether `next` and the run before it stand on one printed line with a sign between them that is set in
/// another size. MathType draws a bracket of `Φ⁻¹(p)` at 19pt and an equals sign at 10pt in a 12pt line, and
/// sets them a point off its baseline. The size of a sign says nothing about where a paragraph ends (#5818).
fn continues_line_through_signs(current_lines: &[&SegmentData], next: &SegmentData) -> bool {
    let is_sign = |run: &SegmentData| {
        let mut signs = run
            .text
            .chars()
            .filter(|character| !character.is_whitespace())
            .peekable();
        signs.peek().is_some() && signs.all(is_formula_sign)
    };
    let Some(previous) = current_lines.last() else {
        return false;
    };
    if !is_sign(previous) && !is_sign(next) {
        return false;
    }
    let size = previous.font_size.max(next.font_size);
    let gap = next.upright_advance_extent().0 - previous.upright_advance_extent().1;
    if !(-size * INLINE_STYLE_MAX_OVERLAP_FONT_FACTOR..=size * SIGN_MAX_FORWARD_GAP_EM).contains(&gap) {
        return false;
    }
    current_lines
        .iter()
        .rev()
        .take(SIGN_LINE_LOOKBACK)
        .filter(|run| !is_sign(run))
        .any(|run| {
            run.has_same_frame(next)
                && run.assigned_role == next.assigned_role
                && !run.is_monospace
                && (run.upright_baseline() - next.upright_baseline()).abs()
                    <= run.font_size * SIGN_LINE_BASELINE_DRIFT_EM
                && (is_sign(next) || (run.font_size - next.font_size).abs() <= 1.5)
        })
}

/// A relation, an operator or a bracket of a formula. A hyphen, a dot and a box can open a list entry or
/// lead to a page number, so they are left out.
fn is_formula_sign(character: char) -> bool {
    match character {
        '\u{2219}' | '\u{22c5}' => false,
        '=' | '<' | '>' | '+' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\u{b1}' | '\u{d7}' | '\u{f7}' => true,
        '\u{2200}'..='\u{22ff}' | '\u{239b}'..='\u{23b3}' => true,
        _ => false,
    }
}

/// Whether `next` starts where `previous` ends on its baseline, continuing the word `previous`
/// has not ended in another size: FIPS 197 draws the small caps of `SUBWORD()` as `SU`,
/// ` BWO R D` and `()`, and IRS p590b draws `59½` as `59`, a raised `1`, `/` and a smaller `2`.
/// A size change there is not a paragraph boundary, however many lines the paragraph spans. A
/// previous run that ends with a space has ended its word.
fn continues_word_on_baseline(previous: &SegmentData, next: &SegmentData) -> bool {
    if previous.is_monospace
        || next.is_monospace
        || previous.assigned_role != next.assigned_role
        || !previous.has_same_frame(next)
        || previous.text.is_empty()
        || previous.text.ends_with(char::is_whitespace)
    {
        return false;
    }
    let font_size = previous.font_size.min(next.font_size);
    let (previous_start, previous_end) = previous.upright_advance_extent();
    let (next_start, _) = next.upright_advance_extent();
    let advance_gap = next_start - previous_end;
    font_size.is_finite()
        && font_size > 0.0
        && (next.upright_baseline() - previous.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE
        && next_start >= previous_start
        && advance_gap.abs() <= font_size * INLINE_STYLE_MAX_OVERLAP_FONT_FACTOR
}

/// Whether the paragraph ends in a word that changes size: the trailing runs that each continue
/// the word of the run before them on its baseline include a size change, however many runs the
/// smaller part is drawn as (`SU`, `BWO`, `RD`; #3548).
fn continues_word_in_another_size(current_lines: &[&SegmentData]) -> bool {
    current_lines
        .windows(2)
        .rev()
        .take_while(|pair| continues_word_on_baseline(pair[0], pair[1]))
        .any(|pair| (pair[1].font_size - pair[0].font_size).abs() > 1.5)
}

/// Largest difference between two font sizes, in points, read as one size by
/// [`dominant_font_size`]; a PDF repeats a size with float noise (9.96 and 9.9599).
const DOMINANT_SIZE_TOLERANCE: f32 = 0.1;

/// The font size that sets the most characters of the paragraph so far; a tie goes to the size
/// that appears first.
fn dominant_font_size(current_lines: &[&SegmentData]) -> f32 {
    let mut sizes: Vec<(f32, usize)> = Vec::new();
    for segment in current_lines {
        let characters = segment.text.chars().filter(|ch| !ch.is_whitespace()).count();
        match sizes
            .iter_mut()
            .find(|(size, _)| (*size - segment.font_size).abs() <= DOMINANT_SIZE_TOLERANCE)
        {
            Some((_, count)) => *count += characters,
            None => sizes.push((segment.font_size, characters)),
        }
    }
    sizes
        .into_iter()
        .fold(None, |best: Option<(f32, usize)>, (size, count)| match best {
            Some((_, best_count)) if best_count >= count => best,
            _ => Some((size, count)),
        })
        .map_or(0.0, |(size, _)| size)
}

/// Whether two runs on nearly the same baseline differ the way a sub/superscript differs from its
/// base: measurably smaller, and raised or lowered by a small fraction of the base's font size.
///
/// Deliberately requires a *non-zero* offset. A run at the identical baseline is already handled by
/// `INLINE_STYLE_BASELINE_TOLERANCE`, so this predicate only ever relaxes a comparison the existing
/// gate rejects outright -- it cannot change the outcome of any pair that passes today. ~keep
fn is_script_run_offset(previous: &SegmentData, next: &SegmentData, baseline_delta: f32, font_size: f32) -> bool {
    // The raised run is the smaller-font segment, whichever side of the pair the stream put it on.
    // Measuring `next` would read the base's advance as the run's whenever the mark arrived first,
    // and a base is always wide, so a lone mark would buy the wider reach it does not earn.
    let raised = if previous.font_size <= next.font_size {
        previous
    } else {
        next
    };
    crate::script_run::is_script_run_baseline_offset_for_width(
        baseline_delta,
        font_size,
        raised.font_size,
        // One wide glyph (the minus of `10^-4`) advances past a lone digit but is still a lone mark.
        if raised.text.chars().filter(|ch| !ch.is_whitespace()).count() > 1 {
            raised.width
        } else {
            0.0
        },
        raised.font_size,
    )
}

/// Whether `next` reads as a sub/superscript attached to `previous`: same rotation and role,
/// neither monospace, a materially smaller font raised or lowered by a fraction of it, and a start
/// inside or abutting `previous`'s advance extent.
pub(crate) fn is_script_run_of(previous: &SegmentData, next: &SegmentData) -> bool {
    if previous.is_monospace || next.is_monospace || previous.assigned_role != next.assigned_role {
        return false;
    }
    if !previous.has_same_frame(next) {
        return false;
    }
    if !previous.font_size.is_finite()
        || !next.font_size.is_finite()
        || previous.font_size <= 0.0
        || next.font_size <= 0.0
        || !previous.upright_baseline().is_finite()
        || !next.upright_baseline().is_finite()
        || !previous.x.is_finite()
        || !next.x.is_finite()
        || !previous.width.is_finite()
        || !next.width.is_finite()
        || previous.width < 0.0
        || next.width < 0.0
    {
        return false;
    }
    let font_size = previous.font_size.max(next.font_size);
    let baseline_delta = (next.upright_baseline() - previous.upright_baseline()).abs();
    let (previous_start, previous_end) = previous.upright_advance_extent();
    let (next_start, _) = next.upright_advance_extent();
    is_script_run_offset(previous, next, baseline_delta, font_size)
        && crate::script_run::is_script_run_forward_gap(previous_start, previous_end, next_start, font_size)
}

/// Font size of a script set at its base's right edge, as a fraction of the base's. A drop cap is
/// several times the text beside it, and a run at nearly the base's size is not a script.
const EDGE_SCRIPT_SIZE_RATIO: std::ops::RangeInclusive<f32> = 0.5..=0.8;
/// A script set at its base's right edge sits more than this many ems of the base off the base's
/// line: text set on the line is not a script.
const EDGE_SCRIPT_MIN_SHIFT_EM: f32 = 0.1;
/// A raised script set at its base's right edge sits at most this many ems of the base above the
/// base's line. NIST SP 800-22 p. 49 raises the exponents of `ψ²ₘ` 0.52 em, past the half-em row
/// reach of [`crate::script_run`], and the next line is a whole em away.
const EDGE_SCRIPT_MAX_RAISE_EM: f32 = 0.6;
/// A lowered script set at its base's right edge sits at most this many ems of the base below the
/// base's line. Indices drop a quarter em (`ψₘ` 0.26 em on NIST SP 800-22 p. 49); an exponent of
/// the row below, in a table of units set about an em apart (NIST SP 811 p. 18), sits further.
const EDGE_SCRIPT_MAX_DROP_EM: f32 = 0.35;
/// How far, in ems of the base, a script set at its base's right edge may start from that edge,
/// before or after it.
const EDGE_SCRIPT_MAX_EDGE_OFFSET_EM: f32 = 0.25;
/// A script holds fewer letters than this: `i+1`, `m`, `nd`; a run of three is a word (`Mean`).
const EDGE_SCRIPT_MIN_WORD_LETTERS: usize = 3;
/// A base taller than this many times its font size is a stretched glyph (a bracket or an integral
/// drawn at display size), which the text beside it does not hang on as a script.
const SCRIPT_BASE_MAX_HEIGHT_FACTOR: f32 = 1.5;
/// Largest difference in size and baseline, as a fraction of the script's size, between two pieces
/// of one script.
const SCRIPT_PIECE_TOLERANCE: f32 = 0.1;
/// How far, in ems of the script, the next piece of a script may start past the end of the one
/// before it. The pieces of `m−1` touch; a member of a script stack two places on, past a member of
/// the other size, starts a run's width away.
const SCRIPT_PIECE_MAX_GAP_EM: f32 = 0.25;
/// How far, in ems of the script, the next piece of a script may start before the end of the one
/// before it: `1` of `m−1` starts under the minus's side bearing.
const SCRIPT_PIECE_MAX_OVERLAP_EM: f32 = 0.1;
/// Most runs one script is set in: `(`, `m`, `+`, `1`, `)` of `Φ^{(m+1)}` on NIST SP 800-22 p. 81.
/// A longer run of script-size text is not a script and is refused whole, as a script stack past its
/// window is.
pub(super) const SCRIPT_UNIT_MAX_RUNS: usize = 6;
/// Most glyphs of one script set in several runs: `−0.15`, `(m+1)`. NIST SP 800-22 p. 67's exponent
/// `r(Q+M−r)−MQ` is longer and is left as it is.
const SCRIPT_UNIT_MAX_GLYPHS: usize = 8;

/// Whether the joined text of the runs of one script reads as a script: one word of at most
/// [`SCRIPT_UNIT_MAX_GLYPHS`] glyphs and fewer than three letters, holding a letter or digit, and
/// nothing but letters, digits, signs, brackets, points and commas (`0.08`, `−0.15`, `(m+1)`).
fn is_script_unit_text(text: &str) -> bool {
    let glyphs: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    !glyphs.is_empty()
        && glyphs.len() <= SCRIPT_UNIT_MAX_GLYPHS
        && text.split_whitespace().count() == 1
        && glyphs.iter().any(|c| c.is_alphanumeric())
        && glyphs.iter().filter(|c| c.is_alphabetic()).count() < EDGE_SCRIPT_MIN_WORD_LETTERS
        && glyphs
            .iter()
            .all(|&c| c.is_alphanumeric() || matches!(c, '+' | '−' | '-' | '(' | ')' | '[' | ']' | '.' | ','))
}

/// Whether `unit`, runs at one size on one line each starting where the one before ends, is one
/// script of `base`: every run sized and shifted as a script of a base that carries one, at most
/// [`SCRIPT_UNIT_MAX_RUNS`] runs, their joined text a script.
pub(crate) fn is_script_unit_of(base: &SegmentData, unit: &[&SegmentData]) -> bool {
    !unit.is_empty()
        && unit.len() <= SCRIPT_UNIT_MAX_RUNS
        && is_script_base(base)
        && unit.iter().all(|run| is_sized_and_shifted_script_of(base, run))
        && is_script_unit_text(&unit.iter().map(|run| run.text.as_str()).collect::<String>())
}

/// Whether `segment` is one bracket glyph set alone (`(`, `{`, `}`). Word draws a bracket that
/// spans a fraction at a font size above the text it holds, so the text after it reads as its
/// script (`(M − m + 1)2^{−m}` on NIST SP 800-22 p. 74 reads `M` as an exponent of the `(`). A
/// lone bracket is set beside the text that follows it, not under it.
pub(crate) fn is_lone_bracket(segment: &SegmentData) -> bool {
    let text = segment.text.trim();
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|ch| matches!(ch, '(' | ')' | '[' | ']' | '{' | '}'))
        && chars.next().is_none()
}

/// Largest share of the body size a bracket may add and still be a delimiter of that body rather
/// than a Word stretchy delimiter set above it.
const BRACKET_OVER_BODY_SIZE: f32 = 1.05;

/// The font size that sets the most non-bracket characters on `bracket`'s row, the larger size on a
/// tie; `None` when the row holds no other text. Character count, not the nearest run, keeps a
/// subscript or a lone math glyph from standing in for the body. `script` is the run whose base is
/// in question: a script set off the line never counts toward the body it would annotate, while
/// body-size text after an oversized delimiter shares the delimiter's line and still counts.
fn row_body_size(segments: &[&SegmentData], bracket: &SegmentData, script: usize) -> Option<f32> {
    let line = bracket.upright_baseline();
    let reach = bracket.font_size * crate::script_run::SCRIPT_ROW_MAX_BASELINE_FONT_FACTOR;
    let mut sizes: Vec<(f32, usize)> = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        if is_lone_bracket(segment) || segment.text.trim().is_empty() {
            continue;
        }
        if index == script && script_shift_fits(bracket, segment) {
            continue;
        }
        if (segment.upright_baseline() - line).abs() > reach {
            continue;
        }
        let characters = segment.text.chars().filter(|ch| !ch.is_whitespace()).count();
        match sizes
            .iter_mut()
            .find(|(size, _)| (*size - segment.font_size).abs() <= DOMINANT_SIZE_TOLERANCE)
        {
            Some((_, count)) => *count += characters,
            None => sizes.push((segment.font_size, characters)),
        }
    }
    sizes
        .into_iter()
        .max_by(|(left_size, left_count), (right_size, right_count)| {
            left_count.cmp(right_count).then(left_size.total_cmp(right_size))
        })
        .map(|(size, _)| size)
}

/// Whether the run at `index` reads as a script only because a lone bracket at `base` is drawn
/// larger than the body text it belongs to: Word sets a stretchy delimiter above the body size, so
/// the body-size text after it is smaller than the delimiter without being its exponent. A
/// delimiter that is not larger than the body (`(a + b)^2`, `C_p()^T`) keeps its script.
///
/// The body size is the size that sets most of the row's non-bracket text. The nearest run is often
/// a subscript (`(a_{i})^{2}` sets `i` at 6 pt beside a 12 pt `)`), and reading that as the body
/// would make the bracket look oversized.
pub(crate) fn is_oversized_bracket_base(segments: &[&SegmentData], base: usize, index: usize) -> bool {
    if !is_lone_bracket(segments[base]) {
        return false;
    }
    let bracket = segments[base];
    let Some(body) = row_body_size(segments, bracket, index) else {
        return false;
    };
    bracket.font_size > body * BRACKET_OVER_BODY_SIZE && segments[index].font_size >= body
}

/// Whether `base` can carry a script: it ends in a letter or a digit, or in a closing bracket after
/// other glyphs, and it is not a stretched glyph. A lone bracket, a large operator and an integral
/// drawn at display size are set beside the text that follows them, not under it.
pub(crate) fn is_script_base(base: &SegmentData) -> bool {
    let text = base.text.trim_end();
    let carries = text.chars().next_back().is_some_and(|last| {
        last.is_alphanumeric()
            || (matches!(last, ')' | ']' | '}') && text.chars().filter(|c| !c.is_whitespace()).count() > 1)
    });
    let stretched = base.height.is_finite()
        && base.font_size.is_finite()
        && base.height > base.font_size * SCRIPT_BASE_MAX_HEIGHT_FACTOR;
    carries && !stretched && !base.is_monospace
}

/// Whether `script` sits off `base`'s line as a sub- or superscript does: raised a tenth to six
/// tenths of an em, or lowered a tenth to about a third.
fn script_shift_fits(base: &SegmentData, script: &SegmentData) -> bool {
    let size = base.font_size;
    let rise = script.upright_baseline() - base.upright_baseline();
    rise.is_finite()
        && ((rise > size * EDGE_SCRIPT_MIN_SHIFT_EM && rise <= size * EDGE_SCRIPT_MAX_RAISE_EM)
            || (-rise > size * EDGE_SCRIPT_MIN_SHIFT_EM && -rise <= size * EDGE_SCRIPT_MAX_DROP_EM))
}

/// Whether `script` is sized and placed as a script of `base`, wherever it starts: half to four
/// fifths of its size, in its frame and role, off its line by a script's shift.
fn is_sized_and_shifted_script_of(base: &SegmentData, script: &SegmentData) -> bool {
    let size = base.font_size;
    !script.is_monospace
        && base.assigned_role == script.assigned_role
        && base.has_same_frame(script)
        && size.is_finite()
        && script.font_size.is_finite()
        && size > 0.0
        && script.font_size > 0.0
        && EDGE_SCRIPT_SIZE_RATIO.contains(&(script.font_size / size))
        && script_shift_fits(base, script)
}

/// Whether `script` is a sub- or superscript set at the right edge of `base`: a short run at half to
/// four fifths of its size, starting within a quarter em of its right edge, raised a tenth to six
/// tenths of an em or lowered a tenth to about a third.
///
/// [`is_script_run_of`] reaches a lone mark only 0.35 em off the line, so a raised exponent past that
/// (`x_i^2` on NIST SP 800-22 p. 115, 0.46 em up) was set apart from its base. This rule asks the
/// mark to start at the base's edge instead of anywhere inside it, which a run of the next line does
/// not do.
#[cfg(test)]
pub(crate) fn is_edge_script_of(base: &SegmentData, script: &SegmentData) -> bool {
    is_script_unit_text(&script.text) && is_edge_placed(base, script)
}

/// Whether `script` is placed as an edge script of `base`, whatever its text: sized and shifted as
/// one, starting within a quarter em of the right edge of a base that carries scripts. The `−` that
/// opens `s^{−2}` (NIST SP 811 p. 18) is placed so, and is a script with the digit after it. The
/// base's edge is where its last glyph ends: the same page pads ` m` with character spacing 43 pt
/// past the `m` whose exponent starts at it.
pub(crate) fn is_edge_placed(base: &SegmentData, script: &SegmentData) -> bool {
    let (_, base_end) = base.upright_ink_extent();
    let (script_start, _) = script.upright_advance_extent();
    base_end.is_finite()
        && script_start.is_finite()
        && is_script_base(base)
        && is_sized_and_shifted_script_of(base, script)
        && (script_start - base_end).abs() <= base.font_size * EDGE_SCRIPT_MAX_EDGE_OFFSET_EM
}

/// Whether `next` abuts the edge script `script` of `base` on the same side of the base's line, at
/// another size and within a script's shift of that line: the shape of a nested script stack, which the stack rules read, marking a stack of
/// up to eight members and refusing a longer one whole.
pub(crate) fn opens_script_stack(base: &SegmentData, script: &SegmentData, next: &SegmentData) -> bool {
    let line = base.upright_baseline();
    let same_side = (script.upright_baseline() - line) * (next.upright_baseline() - line) > 0.0;
    let (_, end) = script.upright_advance_extent();
    let (start, _) = next.upright_advance_extent();
    same_side
        && next.has_same_frame(script)
        && script_shift_fits(base, next)
        && next.font_size < base.font_size
        && (next.font_size - script.font_size).abs() > script.font_size * SCRIPT_PIECE_TOLERANCE
        && (start - end).abs() <= base.font_size * EDGE_SCRIPT_MAX_EDGE_OFFSET_EM
}

/// Whether `next` sits at the size and on the line of the script run `script` and starts where it
/// ends: the next run of the same script, whatever its text (`.` between the digits of `0.08`).
pub(crate) fn abuts_script_run(script: &SegmentData, next: &SegmentData) -> bool {
    if script.is_monospace
        || next.is_monospace
        || script.assigned_role != next.assigned_role
        || !script.has_same_frame(next)
    {
        return false;
    }
    let size = script.font_size;
    let (_, end) = script.upright_advance_extent();
    let (start, _) = next.upright_advance_extent();
    let gap = start - end;
    let drift = (next.upright_baseline() - script.upright_baseline()).abs();
    [size, next.font_size, gap, drift].iter().all(|value| value.is_finite())
        && size > 0.0
        && (next.font_size - size).abs() <= size * SCRIPT_PIECE_TOLERANCE
        && drift <= size * SCRIPT_PIECE_TOLERANCE
        && gap >= -size * SCRIPT_PIECE_MAX_OVERLAP_EM
        && gap <= size * SCRIPT_PIECE_MAX_GAP_EM
}

/// How many runs after a base are searched for the members of its script stack: one more than the
/// longest stack, so a longer one is seen as too long and refused, not cut short.
pub(super) const SCRIPT_STACK_WINDOW: usize = xberg_native_pdf::document::MAX_STACK_MEMBERS + 1;

fn stack_span(segment: &SegmentData) -> xberg_native_pdf::document::StackSpan<'_> {
    let (x, right) = segment.upright_advance_extent();
    xberg_native_pdf::document::StackSpan {
        text: segment.text.as_str(),
        x,
        baseline: segment.upright_baseline(),
        width: right - x,
        font_size: segment.font_size,
    }
}

fn stack_window<T: std::borrow::Borrow<SegmentData>>(
    segments: &[T],
    base: usize,
) -> (Vec<xberg_native_pdf::document::StackSpan<'_>>, Vec<usize>) {
    let Some(base_segment) = segments.get(base).map(std::borrow::Borrow::borrow) else {
        return (Vec::new(), Vec::new());
    };
    let mut order: Vec<usize> = ((base + 1)..segments.len().min(base + 1 + SCRIPT_STACK_WINDOW))
        .filter(|&index| segments[index].borrow().has_same_frame(base_segment))
        .collect();
    order.sort_by(|&a, &b| {
        segments[a]
            .borrow()
            .upright_advance_extent()
            .0
            .total_cmp(&segments[b].borrow().upright_advance_extent().0)
    });
    let candidates = order
        .iter()
        .map(|&index| stack_span(segments[index].borrow()))
        .collect();
    (candidates, order)
}

/// A placed outer sign can keep its adjacent parent even when another run interrupts the rest
/// of the stack. This supplies inline markup evidence without changing paragraph membership.
pub(super) fn adjacent_outer_sign_parent<'a>(segments: &[&'a SegmentData], sign: usize) -> Option<&'a SegmentData> {
    use xberg_native_pdf::document::{script_stack, stack_parents};

    let base = sign.checked_sub(2)?;
    let root = segments[base];
    let preceding = segments[sign - 1];
    let sign_segment = segments[sign];
    if !matches!(sign_segment.text.trim(), "+" | "−")
        || !stack_member_exceeds_row_reach(root, sign_segment)
        || !root.has_same_frame(preceding)
        || !preceding.has_same_frame(sign_segment)
        || root.assigned_role != preceding.assigned_role
        || preceding.assigned_role != sign_segment.assigned_role
    {
        return None;
    }
    let root_span = stack_span(root);
    let (candidates, order) = stack_window(segments, base);
    let members = script_stack(&root_span, &candidates);
    let index = members.iter().position(|&member| order[member] == sign)?;
    let spans: Vec<_> = members.iter().map(|&member| candidates[member]).collect();
    let parent = stack_parents(&root_span, &spans)[index]?;
    (order[members[parent]] == sign - 1).then_some(preceding)
}

/// Indices into `segments` of the members of the nested script stack on `segments[base]`, in reading
/// order, or none. The rule is `xberg_native_pdf::document::script_stack`, shared with reading-order
/// snapping.
pub(super) fn script_stack_members<T: std::borrow::Borrow<SegmentData>>(segments: &[T], base: usize) -> Vec<usize> {
    use xberg_native_pdf::document::script_stack;
    let Some(base_segment) = segments.get(base).map(std::borrow::Borrow::borrow) else {
        return Vec::new();
    };
    let (candidates, order) = stack_window(segments, base);
    let mut members: Vec<usize> = script_stack(&stack_span(base_segment), &candidates)
        .into_iter()
        .map(|i| order[i])
        .filter(|&member| segments[member].borrow().has_same_frame(base_segment))
        .collect();
    // Outer signs are structural evidence only after page ordering placed the full stack
    // next to its base. A lookahead alone can see signs from a different visual row.
    let end = base + 1 + members.len();
    if members.iter().any(|&member| member >= end) {
        members.retain(|&member| !stack_member_exceeds_row_reach(base_segment, segments[member].borrow()));
    }
    members
}

/// Moves the members of each nested script stack to directly after their base: the members of the
/// base in x order, each followed by the members that hang from it, so each script of one base reads
/// as one run.
///
/// A member sits off its base's line, so reading order leaves it among the neighbouring rows. The
/// page is already ordered and its gap statistics measured, so the move changes only which runs
/// the paragraph grouper and the markup pass see next to the base. A page with a rotated run is left as is.
fn place_script_stacks_after_bases(segments: Vec<SegmentData>) -> Vec<SegmentData> {
    use xberg_native_pdf::document::{StackSpan, script_stacks, stack_reading_order};

    if segments.iter().any(|segment| !segment.is_unrotated()) {
        return segments;
    }
    let spans: Vec<StackSpan<'_>> = segments.iter().map(stack_span).collect();
    let mut after_base: std::collections::HashMap<usize, Vec<usize>> = script_stacks(&spans)
        .into_iter()
        .filter_map(|(base, members)| {
            let members: Vec<usize> = members
                .into_iter()
                .filter(|&member| segments[member].has_same_frame(&segments[base]))
                .collect();
            if members.is_empty() {
                return None;
            }
            let member_spans: Vec<StackSpan<'_>> = members.iter().map(|&member| spans[member]).collect();
            let order = stack_reading_order(&spans[base], &member_spans);
            Some((base, order.into_iter().map(|i| members[i]).collect()))
        })
        .collect();
    drop(spans);
    if after_base.is_empty() {
        return segments;
    }
    let mut moved = vec![false; segments.len()];
    for &member in after_base.values().flatten() {
        moved[member] = true;
    }
    for base in 2..segments.len() {
        if after_base.get(&base).is_some_and(|members| {
            members
                .iter()
                .any(|&member| stack_member_exceeds_row_reach(&segments[base], &segments[member]))
        }) && !after_base.contains_key(&(base - 1))
            && let Some(sign) = preceding_script_sign(&segments, &moved, base)
        {
            moved[sign] = true;
            after_base.insert(base - 1, vec![sign]);
        }
    }
    let mut slots: Vec<Option<SegmentData>> = segments.into_iter().map(Some).collect();
    let mut placed = Vec::with_capacity(slots.len());
    for index in 0..slots.len() {
        if moved[index] {
            continue;
        }
        placed.extend(slots[index].take());
        for &member in after_base.get(&index).into_iter().flatten() {
            placed.extend(slots[member].take());
        }
    }
    placed.extend(slots.into_iter().flatten());
    placed
}

fn stack_member_exceeds_row_reach(base: &SegmentData, member: &SegmentData) -> bool {
    (member.upright_baseline() - base.upright_baseline()).abs()
        > base.font_size * crate::script_run::SCRIPT_ROW_MAX_BASELINE_FONT_FACTOR
}

/// A sign of the preceding script can sort below the main equation row, after
/// the next stack. Return it only when it fits the preceding parent uniquely.
fn preceding_script_sign(segments: &[SegmentData], moved: &[bool], stack_base: usize) -> Option<usize> {
    let parent = &segments[stack_base - 1];
    if moved[stack_base - 1] || !is_script_run_of(&segments[stack_base - 2], parent) {
        return None;
    }
    let stack_start = segments[stack_base].upright_advance_extent().0;
    let mut signs = (stack_base + 1..segments.len().min(stack_base + 1 + SCRIPT_STACK_WINDOW)).filter(|&index| {
        let sign = &segments[index];
        !moved[index]
            && matches!(sign.text.trim(), "+" | "−")
            && sign.upright_advance_extent().1 <= stack_start
            && is_script_run_of(parent, sign)
    });
    let sign = signs.next()?;
    signs.next().is_none().then_some(sign)
}

/// Whether `line` reads as the wrapped continuation of the numbered-heading
/// line `prev`, rather than a new, unrelated line that happens to follow it.
///
/// Both lines' right edges (`upright_advance_extent().1` -- the same geometry
/// [`is_inline_style_transition`] uses for its own right-edge test) are
/// compared: a heading that wraps mid-sentence fills its column before
/// continuing below, so its right edge and the next line's right edge land
/// within [`HEADING_WRAP_RIGHT_EDGE_TOLERANCE_FONT_FACTOR`] font-sizes of each
/// other. A short heading followed by unrelated content has no reason to share
/// that edge, so the two lines' right edges typically differ by far more.
/// Reused from [`super::paragraphs::merge_continuation_paragraphs`] so the
/// grouper's split and the merge pass's guard agree on the same wrap
/// exemption. See #1467.
pub(super) fn heading_wraps_onto(prev: &SegmentData, line: &SegmentData) -> bool {
    if !prev.has_same_rotation(line) {
        return false;
    }
    if !prev.font_size.is_finite() || !line.font_size.is_finite() {
        return false;
    }
    let (_, prev_end) = prev.upright_advance_extent();
    let (_, line_end) = line.upright_advance_extent();
    if !prev_end.is_finite() || !line_end.is_finite() {
        return false;
    }
    let tolerance = HEADING_WRAP_RIGHT_EDGE_TOLERANCE_FONT_FACTOR * prev.font_size.max(line.font_size).max(1.0);
    (prev_end - line_end).abs() <= tolerance
}

/// Whether the numbered-heading line `prev` reaches far enough right to have run
/// out of room, which is the "fills its column" half of the wrap rule that
/// [`heading_wraps_onto`]'s doc comment states but its code never measured.
///
/// `next_right_edge` is the widest right edge among the lines that would be merged
/// onto it. A heading that stops well short of that width did not wrap, it ended.
/// Measured: GH#1605's wrapped heading stops 58.7pt short of its own continuation
/// but only ~19pt short of the widest line beneath it, while GH#1609's COMPLETE
/// heading stops hundreds of points short of the body prose it was being welded
/// into. A lowercase opening alone cannot tell those apart -- both continue in
/// lowercase -- which is why it must not be the whole test. See #1609. ~keep
/// Whether `line` is the continuation of a numbered heading set with a HANGING
/// INDENT: the number at the left margin, the title starting to its right, and a
/// title too long for one line resuming at the title's own left edge.
///
/// Two things must hold, and the second alone is not enough. `heading_start` is the
/// first segment of the heading's visual line and `prev` its last, so
/// `prev` starting to the right of `heading_start` is what establishes that this
/// heading HAS a hanging indent at all. Only then does `line` sharing `prev`'s left
/// edge mean "the title continues" rather than "the next line happens to be at the
/// same margin".
///
/// Measured on GH#1615's reproducer, where the wrap and the body that must NOT merge
/// are identical on every other signal this grouper checks -- same font, same weight,
/// same line pitch:
///
/// ```text
/// 5.7.3                                     x 48.24            the number, at the margin
/// Roof terminal combined duct vertical and  x 83.64  y 774.96  the title, indented 35.4pt
/// twin pipe duct vertical                   x 83.64  y 762.24  the wrap -- aligns with the title
/// Appliance category: C33                   x 48.24  y 745.08  the body -- returns to the margin
/// ```
///
/// This is why the right-edge test in [`heading_wraps_onto`] cannot stand alone: a
/// wrap's LAST line is short by definition -- being short is what makes it the last
/// line -- so its right edge never matches the line it continues, and every two-line
/// heading looked like a heading handing off to unrelated content.
///
/// The hanging-indent requirement is what keeps #1467 working: there the heading is a
/// single segment at the margin and the callout beneath it is at the same margin, so
/// `heading_start` and `prev` coincide, no indent is established, and the pair still
/// splits. `starts_section` is evaluated independently of all this, so a following
/// line that is itself a numbered heading breaks regardless. ~keep
pub(super) fn heading_continuation_is_hanging_indent(
    heading_start: &SegmentData,
    prev: &SegmentData,
    line: &SegmentData,
) -> bool {
    if !prev.has_same_rotation(line) || !prev.has_same_rotation(heading_start) {
        return false;
    }
    if !prev.font_size.is_finite() || !line.font_size.is_finite() {
        return false;
    }
    let (heading_left, _) = heading_start.upright_advance_extent();
    let (prev_left, _) = prev.upright_advance_extent();
    let (line_left, _) = line.upright_advance_extent();
    if !heading_left.is_finite() || !prev_left.is_finite() || !line_left.is_finite() {
        return false;
    }
    let tolerance =
        HEADING_HANGING_INDENT_LEFT_EDGE_TOLERANCE_FONT_FACTOR * prev.font_size.max(line.font_size).max(1.0);
    if prev_left - heading_left <= tolerance || (prev_left - line_left).abs() > tolerance {
        return false;
    }
    // GH#1634: left edges alone cannot tell a wrapped heading from a body
    // indented to the title's edge -- number in the margin, title and body
    // alike at one edge, which is how contracts, tenders and many installation
    // manuals are set. A line only wraps when the line before it ran out of
    // room, so require that too: a heading that stops well short of the
    // following line's width did not wrap, it ended. ~keep
    let (_, line_end) = line.upright_advance_extent();
    line_end.is_finite() && heading_fills_column(prev, line_end)
}

pub(super) fn heading_fills_column(prev: &SegmentData, next_right_edge: f32) -> bool {
    if !prev.font_size.is_finite() || !next_right_edge.is_finite() {
        return false;
    }
    let (_, prev_end) = prev.upright_advance_extent();
    if !prev_end.is_finite() {
        return false;
    }
    let tolerance = HEADING_WRAP_RIGHT_EDGE_TOLERANCE_FONT_FACTOR * prev.font_size.max(1.0);
    prev_end >= next_right_edge - tolerance
}

/// Whether the heading line `prev` had run out of room by the time `continuation`
/// began, which is what makes `continuation` a wrap rather than the next thing on
/// the page.
///
/// [`heading_fills_column`]'s fixed two-font-size slack is a stand-in for the
/// question this asks directly: a line wraps when the next word no longer fits, so
/// `prev_end + space + width(first word of the continuation) > column edge`. On a
/// ragged right edge the slack left behind is simply however wide the next word
/// was, which on GH#1758's carrier reaches 50.8pt -- three times the tolerance at
/// 8pt -- so every one of those genuine wraps was refused and its last line handed
/// to the body.
///
/// ~keep The first word's width is ESTIMATED, proportionally, from the
/// continuation's own mean character width (`width / chars`). The segment also holds the
/// measured advance of its first word (`SegmentData::leading_word_advance`), which the
/// hard-end pass (`hard_ends.rs`) reads; this wrap test keeps the estimate. The estimate is defensible
/// because the mean is taken over the SAME line as the word it measures -- same
/// font, same size. Checked against Helvetica's own advance widths on GH#1758's
/// reproducer it lands within -14%/+24% (`patches` 28.02pt true against 25.78pt
/// estimated), and [`heading_fills_column`] stays as a FLOOR, so a face or a line
/// shape the estimate serves badly is never worse off than before.
fn heading_line_ran_out_of_room(prev: &SegmentData, continuation: &SegmentData, column_right_edge: f32) -> bool {
    if heading_fills_column(prev, column_right_edge) {
        return true;
    }
    if !column_right_edge.is_finite() || !prev.font_size.is_finite() {
        return false;
    }
    let (_, prev_end) = prev.upright_advance_extent();
    let Some(leading_word_width) = estimated_leading_word_width(continuation) else {
        return false;
    };
    if !prev_end.is_finite() {
        return false;
    }
    let word_space = HEADING_WRAP_INTERWORD_SPACE_FONT_FACTOR * prev.font_size.max(1.0);
    prev_end + word_space + leading_word_width > column_right_edge
}

/// The width the segment's first whitespace-delimited word would have taken,
/// estimated from the segment's own mean character width. `None` when the segment
/// carries no usable geometry or no text.
fn estimated_leading_word_width(segment: &SegmentData) -> Option<f32> {
    if !segment.width.is_finite() || segment.width <= 0.0 {
        return None;
    }
    let character_count = segment.text.chars().count();
    if character_count == 0 {
        return None;
    }
    let leading_word = segment.text.split_whitespace().next()?;
    let mean_character_width = segment.width / character_count as f32;
    Some(mean_character_width * leading_word.chars().count() as f32)
}

/// The widest right edge of the visual line beneath `after_idx`'s heading run, and
/// that line's leading segment, or `None` when nothing follows.
///
/// This is the "lines beneath the pair" the merge pass's `next_right_edge`
/// already uses (`paragraphs.rs`): the body text a wrapped heading hands off to,
/// not the continuation's own short last line. A wrap's last line is short by
/// definition, so measuring the column against it (as
/// `heading_continuation_is_hanging_indent` does for the hanging-indent shape)
/// is trivially satisfied and cannot tell a genuine wrap from a heading that
/// simply ended. See GH#1650. ~keep
///
/// GH#1758 extends that reasoning from one continuation to a RUN of them. Skipping
/// only `after_idx`'s own baseline left a three-line heading's middle line measured
/// against its own last line (142.1 rather than the column's 281.7), which the
/// `line_end <= next_right_edge` guard then rejected, cutting the heading after
/// line 1. Any further line that would continue the same heading -- same face, same
/// size, same left edge, same pitch ([`continues_heading_run`]) -- is skipped too.
/// When the run reaches the end of the page the last skipped line is used after
/// all, so a heading that ends the page is measured exactly as it was before. ~keep
///
/// ~keep Skipping the run can walk off the end of a block and land on a stub -- a
/// panel label, a page number. Measured on
/// `test_documents/pdf/an_introduction_to_statistical_learning_...`, past a long
/// figure caption the line beneath ends at x 69.9 against a 375.2 measure. A stub
/// is not a column, which is why the caller floors what it gets here at the
/// heading's own right edge before measuring against it.
fn next_visual_line_right_edge(
    lines: &[SegmentData],
    after_idx: usize,
    heading_pitch: f32,
) -> Option<(f32, &SegmentData)> {
    let anchor = &lines[after_idx];
    let (anchor_left, _) = anchor.upright_advance_extent();
    let mut start = after_idx + 1;
    while start < lines.len()
        && lines[start].has_same_rotation(anchor)
        && (lines[start].upright_baseline() - anchor.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE
    {
        start += 1;
    }
    let mut previous_baseline = anchor.upright_baseline();
    let mut last_skipped = None;
    loop {
        let Some((end, left_edge, right_edge, leader)) = visual_line_group(lines, start) else {
            return last_skipped;
        };
        let measured = right_edge.is_finite().then_some((right_edge, leader));
        if !continues_heading_run(anchor, anchor_left, leader, left_edge, previous_baseline, heading_pitch) {
            return measured;
        }
        last_skipped = measured.or(last_skipped);
        previous_baseline = leader.upright_baseline();
        start = end;
    }
}

/// The visual line beginning at `start`: `(index after it, left edge, right edge,
/// leading segment)`. `None` once `start` is past the end.
fn visual_line_group(lines: &[SegmentData], start: usize) -> Option<(usize, f32, f32, &SegmentData)> {
    let leader = lines.get(start)?;
    let mut right_edge = f32::NEG_INFINITY;
    let mut left_edge = f32::INFINITY;
    let mut end = start;
    while end < lines.len()
        && lines[end].has_same_rotation(leader)
        && (lines[end].upright_baseline() - leader.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE
    {
        let (left, edge) = lines[end].upright_advance_extent();
        if edge.is_finite() {
            right_edge = right_edge.max(edge);
        }
        if left.is_finite() {
            left_edge = left_edge.min(left);
        }
        end += 1;
    }
    Some((end, left_edge, right_edge, leader))
}

/// Whether the visual line led by `candidate` reads as a further line of the same
/// heading run as `anchor`, rather than the column beneath it.
///
/// All four signals are required together, because none of them separates a
/// heading run from body text on its own: a body paragraph set in the heading's
/// own face at the heading's own margin would otherwise be skipped wholesale, and
/// the column would be measured somewhere far below the heading. See GH#1758. ~keep
fn continues_heading_run(
    anchor: &SegmentData,
    anchor_left: f32,
    candidate: &SegmentData,
    candidate_left: f32,
    previous_baseline: f32,
    heading_pitch: f32,
) -> bool {
    if !anchor.has_same_rotation(candidate) || candidate.is_bold != anchor.is_bold {
        return false;
    }
    if candidate.is_italic != anchor.is_italic {
        return false;
    }
    if !anchor.font_size.is_finite() || !candidate.font_size.is_finite() {
        return false;
    }
    if (candidate.font_size - anchor.font_size).abs() > HEADING_CONTINUATION_FONT_SIZE_TOLERANCE_PT {
        return false;
    }
    if !anchor_left.is_finite() || !candidate_left.is_finite() {
        return false;
    }
    let left_tolerance =
        HEADING_HANGING_INDENT_LEFT_EDGE_TOLERANCE_FONT_FACTOR * anchor.font_size.max(candidate.font_size).max(1.0);
    if (candidate_left - anchor_left).abs() > left_tolerance {
        return false;
    }
    if !heading_pitch.is_finite() || heading_pitch <= 0.0 {
        return false;
    }
    let advance = (previous_baseline - candidate.upright_baseline()).abs();
    (advance - heading_pitch).abs() <= HEADING_CONTINUATION_RUN_PITCH_TOLERANCE_FACTOR * heading_pitch
}

/// Whether `line` continues the numbered heading `prev`/`heading_start` at the
/// page MARGIN: no hanging indent (the shape `heading_continuation_is_hanging_indent`
/// covers), but the heading's own line fills the text column measured against
/// the body beneath the pair -- not `line`'s own width, which a short last line
/// would satisfy trivially -- the continuation resumes at the heading's own left
/// edge, opens lowercase, and keeps the heading's font size and weight.
///
/// This is the third `follows_section` exemption, alongside `heading_wraps_onto`
/// (a RIGHT-edge test that a short wrapped last line fails by construction) and
/// `heading_continuation_is_hanging_indent` (which requires an indent this shape
/// does not have). See GH#1650, where a numbered heading set in the HEADING font
/// -- not the body font GH#1605 already covers -- wraps at the margin and is cut
/// after its first line. GH#1609's control (a COMPLETE heading followed by wider
/// lowercase body prose) and GH#1650's own page-4 control (a complete heading
/// followed by an unrelated bold line) both stay split: neither heading's own
/// line reaches the column edge. ~keep
///
/// GH#1758 loosens the two tests the reporter's nine real titles fail. A lowercase
/// opener is now measured with [`heading_line_ran_out_of_room`], which asks whether
/// the next WORD fitted rather than trusting a fixed slack. A capital opener, which
/// was refused outright, is admitted only when
/// [`heading_style_carries_capital_opener`] holds -- and then only against the
/// strict [`heading_fills_column`], never the word-fit relaxation, so the two
/// loosenings cannot compound on one boundary. ~keep
fn heading_continuation_at_margin(
    heading_start: &SegmentData,
    prev: &SegmentData,
    line: &SegmentData,
    lines: &[SegmentData],
    line_idx: usize,
) -> bool {
    if !prev.has_same_rotation(line) || !prev.has_same_rotation(heading_start) {
        return false;
    }
    if !prev.font_size.is_finite() || !line.font_size.is_finite() {
        return false;
    }
    if (line.font_size - prev.font_size).abs() > HEADING_CONTINUATION_FONT_SIZE_TOLERANCE_PT
        || line.is_bold != prev.is_bold
    {
        return false;
    }
    let (heading_left, _) = heading_start.upright_advance_extent();
    let (line_left, line_end) = line.upright_advance_extent();
    if !heading_left.is_finite() || !line_left.is_finite() || !line_end.is_finite() {
        return false;
    }
    let tolerance =
        HEADING_HANGING_INDENT_LEFT_EDGE_TOLERANCE_FONT_FACTOR * prev.font_size.max(line.font_size).max(1.0);
    if (line_left - heading_left).abs() > tolerance {
        return false;
    }
    let heading_pitch = (prev.upright_baseline() - line.upright_baseline()).abs();
    let Some((line_beneath_edge, beneath)) = next_visual_line_right_edge(lines, line_idx, heading_pitch) else {
        return false;
    };
    // GH#1758: the line beneath is only EVIDENCE of where the column ends, and a line
    // narrower than the heading's own is no evidence at all -- the heading already
    // proved the measure reaches at least that far. Floored here rather than inside
    // `heading_fills_column`, which the merge pass shares and which must keep
    // measuring GH#1605's boundary exactly as it does today. Without the floor a stub
    // beneath a long run (x 69.9 against a 375.2 measure, measured on
    // `test_documents/pdf/an_introduction_to_statistical_learning_...`) rejects the
    // run's own middle line through the overflow guard below. ~keep
    let (_, prev_end) = prev.upright_advance_extent();
    let column_right_edge = if prev_end.is_finite() {
        line_beneath_edge.max(prev_end)
    } else {
        line_beneath_edge
    };
    if line_end > column_right_edge + tolerance {
        return false;
    }
    if line.text.trim_start().chars().next().is_some_and(char::is_lowercase) {
        return heading_line_ran_out_of_room(prev, line, column_right_edge);
    }
    heading_style_carries_capital_opener(prev, line, beneath) && heading_fills_column(prev, column_right_edge)
}

/// Whether a continuation opening with a CAPITAL still reads as the heading's own
/// wrap rather than the next element on the page.
///
/// Refusing a capital outright is right in the great majority of cases -- a
/// sub-heading, a table row or a code line beneath a numbered heading all open
/// capitalised, and all sit at the heading's own margin. What separates GH#1758's
/// genuine wraps from those is that the continuation keeps the heading's own FACE
/// (italic, on the reporter's journal) while the column beneath it does not, so the
/// three lines are one typographic run and the body is not. The same italic change
/// at a line start GH#1740's suggestion 2 proposed as a break term, read the other
/// way round. Weight and size are already required to match by the caller; `prev`
/// closing a sentence is refused as well, because a heading line that ends in `.?!`
/// had no reason to continue. ~keep
fn heading_style_carries_capital_opener(prev: &SegmentData, line: &SegmentData, beneath: &SegmentData) -> bool {
    line.is_italic == prev.is_italic
        && beneath.is_italic != prev.is_italic
        && !matches!(
            prev.text.trim_end().chars().last(),
            Some('.' | '?' | '!' | '\u{3002}' | '\u{FF1F}' | '\u{FF01}')
        )
}

/// One visual line of a paragraph run: how many consecutive segments it holds and the
/// baseline of the first of them.
struct PdfLineSpan {
    segment_count: usize,
    baseline_y: f32,
}

/// Split a flat list of SegmentData into visual lines, grouping by baseline_y.
///
/// Only the grouping is decided here; [`build_pdf_lines`] turns the spans into PdfLine
/// objects once the segments themselves can be handed over.
fn pdf_line_spans(segments: &[&SegmentData]) -> Vec<PdfLineSpan> {
    const MAX_LINE_TOLERANCE_PT: f32 = 3.0;
    const LINE_TOLERANCE_SCALE_FACTOR: f32 = 0.25;

    if segments.is_empty() {
        return Vec::new();
    }

    let mut spans: Vec<PdfLineSpan> = Vec::new();
    let mut current_baseline = segments[0].upright_baseline();
    let mut current_rotation = segments[0].rotation_degrees;
    let mut current_vertical = segments[0].vertical_writing;
    let mut current_scale = segments[0].font_size.max(segments[0].height).abs();
    let mut current_count = 0usize;

    for seg in segments {
        let same_rotation =
            (seg.rotation_degrees - current_rotation).abs() <= f32::EPSILON && seg.vertical_writing == current_vertical;
        let segment_baseline = seg.upright_baseline();
        let segment_scale = seg.font_size.max(seg.height).abs();
        let baseline_tolerance =
            (current_scale.max(segment_scale) * LINE_TOLERANCE_SCALE_FACTOR).min(MAX_LINE_TOLERANCE_PT);
        if !same_rotation || (segment_baseline - current_baseline).abs() > baseline_tolerance {
            if current_count > 0 {
                spans.push(PdfLineSpan {
                    segment_count: current_count,
                    baseline_y: current_baseline,
                });
                current_count = 0;
            }
            current_baseline = segment_baseline;
            current_rotation = seg.rotation_degrees;
            current_vertical = seg.vertical_writing;
            current_scale = segment_scale;
        } else {
            current_scale = current_scale.max(segment_scale);
        }
        current_count += 1;
    }

    if current_count > 0 {
        spans.push(PdfLineSpan {
            segment_count: current_count,
            baseline_y: current_baseline,
        });
    }

    spans
}

/// Build the PdfLine objects `spans` describes from the run of segments they were
/// measured on, taken from `segments` in the same order.
///
/// This preserves inline formatting information (is_bold, is_italic, is_monospace)
/// at the segment level so that the assembly layer can emit properly annotated markdown
/// with bold/italic emphasis.
fn build_pdf_lines(
    spans: &[PdfLineSpan],
    segments: &mut impl Iterator<Item = SegmentData>,
) -> Vec<super::types::PdfLine> {
    spans
        .iter()
        .map(|span| finish_pdf_line(segments.by_ref().take(span.segment_count).collect(), span.baseline_y))
        .collect()
}

fn finish_pdf_line(mut segments: Vec<SegmentData>, baseline_y: f32) -> super::types::PdfLine {
    let contains_rtl = segments.iter().any(|segment| {
        segment
            .text
            .chars()
            .any(|character| xberg_native_pdf::text::is_rtl_text(character as u32))
    });
    let has_vertical = segments.iter().any(|segment| segment.vertical_writing);
    let vertical_only = has_vertical
        && !segments
            .iter()
            .any(|segment| !segment.vertical_writing && !segment.text.trim().is_empty());
    if !contains_rtl || vertical_only {
        xberg_native_pdf::layout::column_tail::sort_row_reading_order(
            &mut segments,
            |segment| segment.upright_baseline(),
            |segment| {
                if segment.vertical_writing {
                    segment.x
                } else {
                    segment.upright_advance_extent().0
                }
            },
            |segment| segment.vertical_writing,
            |segment| !segment.text.trim().is_empty(),
        );
    }

    let dominant_font_size = segments.iter().map(|s| s.font_size).fold(0.0, |a, b| {
        if a > 0.0 && b > a / 2.0 && b < a * 2.0 {
            (a + b) / 2.0
        } else {
            a.max(b)
        }
    });
    let is_bold = segments.iter().filter(|s| s.is_bold).count() > segments.len() / 2;
    let is_monospace = segments.iter().all(|s| s.is_monospace);
    super::types::PdfLine {
        native_scripts: Vec::new(),
        segments,
        baseline_y: Some(baseline_y),
        dominant_font_size,
        is_bold,
        is_monospace,
        end: Default::default(),
    }
}

/// `text.trim()` as an owned string, reusing the buffer `text` already holds.
fn trim_owned(mut text: String) -> String {
    text.truncate(text.trim_end().len());
    let leading = text.len() - text.trim_start().len();
    text.replace_range(..leading, "");
    text.shrink_to_fit();
    text
}

/// Build a PdfParagraph from a group of consecutive lines with compatible font properties.
fn paragraph_text(lines: &[&SegmentData]) -> String {
    if lines.iter().all(|segment| segment.is_unrotated()) {
        return lines
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
    }

    let mut text = String::new();
    let mut previous: Option<&SegmentData> = None;
    for segment in lines {
        if let Some(previous) = previous {
            if !previous.has_same_rotation(segment) {
                text.push_str("\n\n");
            } else {
                let same_line = (previous.upright_baseline() - segment.upright_baseline()).abs()
                    < previous.height.max(segment.height).max(segment.font_size * 0.5) * 0.5;
                if same_line {
                    let previous_word = previous.text.split_whitespace().next_back().unwrap_or("");
                    let next_word = segment.text.split_whitespace().next().unwrap_or("");
                    if !text.ends_with(char::is_whitespace)
                        && !segment.text.starts_with(char::is_whitespace)
                        && segments_need_space(previous, previous_word, segment, next_word)
                    {
                        text.push(' ');
                    }
                } else {
                    text.push('\n');
                }
            }
        }
        text.push_str(&segment.text);
        previous = Some(segment);
    }
    text
}

/// A numbered heading wraps onto at most two visual lines.
const MAX_NUMBERED_HEADING_LINES: usize = 2;
/// A font this close to the body size reads as body text, not as a size step.
const BODY_SIZE_TOLERANCE_PT: f32 = 0.5;

/// Whether a bold line led by a section number reads as a heading on its own evidence.
///
/// A single-level number ("1. Introduction") is also an ordered-list marker, so it
/// needs the full bold font gate: a bold, body-sized "1. First step" stays a list item.
/// Multi-level numbering ("3.1. Overview") is never a list marker, so a size just
/// above body suffices -- CVPR-style 11pt subsection titles over a 10pt body clear
/// neither the bold gate nor the body-size bold pass. ~keep
fn is_bold_numbered_section_heading(
    text: &str,
    word_count: usize,
    font_size: f32,
    body_font_size: f32,
    clears_bold_font_gate: bool,
) -> bool {
    let multi_level = is_numbered_section_heading(text) && super::classify::infer_section_level(text) >= 3;
    let mut tokens = text.split_whitespace();
    let number_is_section_shaped = tokens.next().is_some_and(is_section_shaped_number);
    let title_is_capitalised = tokens
        .next()
        .and_then(|word| word.chars().next())
        .is_some_and(char::is_uppercase);
    body_font_size > 0.0
        && font_size > body_font_size + BODY_SIZE_TOLERANCE_PT
        && super::classify::starts_with_section_number(text)
        && number_is_section_shaped
        && (clears_bold_font_gate || multi_level)
        && title_is_capitalised
        && !text.ends_with(['.', ',', ';', ':'])
        && !super::classify::reads_as_body_content(text, word_count)
        && !super::layout_classify::is_separator_text(text)
        && !super::regions::looks_like_figure_label(text)
}

/// A section number has components of one to
/// [`MAX_SECTION_NUMBER_COMPONENT_DIGITS`](super::classify::MAX_SECTION_NUMBER_COMPONENT_DIGITS)
/// digits, none zero-padded, so a year ("2024 Highlights") or a dotted date ("12.03.2024",
/// "12.03.24") is not one. Roman and letter enumerators are left to `starts_with_section_number`.
fn is_section_shaped_number(token: &str) -> bool {
    let number = token.trim_end_matches(['.', ')']);
    if !number.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.') {
        return true;
    }
    !number.is_empty()
        && number.split('.').all(|component| {
            (1..=super::classify::MAX_SECTION_NUMBER_COMPONENT_DIGITS).contains(&component.len())
                && component.bytes().all(|byte| byte.is_ascii_digit())
                && !(component.len() > 1 && component.starts_with('0'))
        })
}

/// Whether a paragraph opens with a single-level number ("1.", "2)", "3").
fn opens_with_single_level_number(paragraph: &PdfParagraph) -> bool {
    let text = paragraph_text_raw(paragraph);
    text.split_whitespace().next().is_some_and(|token| {
        let number = token.trim_end_matches(['.', ')']);
        (1..=super::classify::MAX_SECTION_NUMBER_COMPONENT_DIGITS).contains(&number.len())
            && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// Turn adjacent single-level numbered headings back into list items.
///
/// Sections have body text between them; a bold, larger "1. Plan" directly followed by
/// "2. Build" is a styled ordered list, not two empty sections. ~keep
fn keep_adjacent_numbered_entries_as_list(paragraphs: &mut [PdfParagraph]) {
    let entries: Vec<bool> = paragraphs
        .iter()
        .map(|paragraph| paragraph.heading_level.is_some() && opens_with_single_level_number(paragraph))
        .collect();
    for (index, paragraph) in paragraphs.iter_mut().enumerate() {
        let has_entry_sibling = (index > 0 && entries[index - 1]) || entries.get(index + 1).copied().unwrap_or(false);
        if entries[index] && has_entry_sibling {
            paragraph.heading_level = None;
            paragraph.is_list_item = true;
        }
    }
}

/// Fewest other paragraphs with a line on the baseline of a section label that make it one cell
/// of a row.
const SECTION_LABEL_CELL_NEIGHBOURS: usize = 2;

/// Points by which the left edges of two lines may differ when they start one column. A layout
/// program sets the cells of a column at one position; the tolerance absorbs coordinate rounding.
const SECTION_LABEL_COLUMN_TOLERANCE: f32 = 1.0;

/// A line of a page as the section-label cell rule reads it.
#[derive(Clone, Copy)]
struct CellRuleLine {
    baseline: f32,
    left: f32,
    paragraph: usize,
    is_row: bool,
    starts_paragraph: bool,
}

/// Take the heading level back from a section label that is one cell of a row.
///
/// A table set without ruling lines arrives as one paragraph for each cell, and a cell in a
/// heading's font (`§ 12` between `A` and `Filed`) is a value, not a section. A section label
/// stands alone on its baseline, or beside at most its own title. It is a cell when other
/// paragraphs have lines on its baseline, one of those lines stands as a row of its own, and the
/// row repeats in columns: the nearest paragraph above or below that starts in the label's
/// column starts a row that holds a line starting where one of those lines starts. Only the first
/// line of a paragraph opens a row, so a cell that wraps does not hide the row after it.
///
/// Beside columns of text the label stays a heading: each line there continues into its column,
/// so the line before or after it in its paragraph overlaps it across the page. Between side
/// notes it stays a heading too: no other row of the page lines up with it and with them.
///
/// The baselines of the page are sorted once, with a running count of row lines, and the left
/// edges of first lines once. A label whose baseline holds no row line of another paragraph costs
/// two binary searches, however many column lines share that baseline. Any other label reads the
/// lines of its own row once, matching each against the sorted left edges of the rows next to it
/// in its column, and the reading stops once the label is known to be a cell. The lists of
/// neighbours and of aligned lines each hold one paragraph more than the rule needs, so that the
/// label's own paragraph can be among them.
fn demote_section_label_cells(paragraphs: &mut [PdfParagraph]) {
    demote_section_label_cells_with(paragraphs, &mut RowReadings::default());
}

fn demote_section_label_cells_with(paragraphs: &mut [PdfParagraph], readings: &mut RowReadings) {
    let labels: Vec<(usize, f32, f32)> = paragraphs
        .iter()
        .enumerate()
        .filter(|(_, paragraph)| paragraph.heading_level.is_some())
        .filter_map(|(index, paragraph)| {
            let first = paragraph.lines.first()?;
            let baseline = first.baseline_y.filter(|y| y.is_finite())?;
            let left = Some(line_span_across(first).0).filter(|x| x.is_finite())?;
            is_letterless_section_label(paragraph_text_raw(paragraph).trim()).then_some((index, baseline, left))
        })
        .collect();
    if labels.is_empty() {
        return;
    }
    let mut lines: Vec<CellRuleLine> = paragraphs
        .iter()
        .enumerate()
        .flat_map(|(index, paragraph)| {
            paragraph.lines.iter().enumerate().filter_map(move |(position, line)| {
                Some(CellRuleLine {
                    baseline: line.baseline_y.filter(|y| y.is_finite())?,
                    left: Some(line_span_across(line).0).filter(|x| x.is_finite())?,
                    paragraph: index,
                    is_row: is_row_line(&paragraph.lines, position),
                    starts_paragraph: position == 0,
                })
            })
        })
        .collect();
    lines.sort_by(|left, right| left.baseline.total_cmp(&right.baseline));
    let row_lines_before: Vec<usize> = std::iter::once(0)
        .chain(lines.iter().scan(0, |count, line| {
            *count += usize::from(line.is_row);
            Some(*count)
        }))
        .collect();
    let mut columns: Vec<(i64, f32, f32)> = lines
        .iter()
        .filter(|line| line.starts_paragraph)
        .map(|line| (column_key(line.left), line.baseline, line.left))
        .collect();
    columns.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.total_cmp(&right.1)));
    for (index, baseline, left) in labels {
        let window = baseline_window(&lines, baseline);
        let label_lines = &paragraphs[index].lines;
        // The label's own row lines on its baseline, counted as `lines` holds them: a line with
        // no finite left edge is not in `lines`, so it does not count here either. ~keep
        let own_row_lines = (0..label_lines.len())
            .filter(|&position| {
                label_lines[position]
                    .baseline_y
                    .is_some_and(|y| (y - baseline).abs() <= INLINE_STYLE_BASELINE_TOLERANCE)
                    && line_span_across(&label_lines[position]).0.is_finite()
                    && is_row_line(label_lines, position)
            })
            .count();
        // A cell needs a line of another paragraph on its baseline that stands as a row. ~keep
        if row_lines_before[window.end] - row_lines_before[window.start] <= own_row_lines {
            continue;
        }
        let rows = rows_beside_in_column(&columns, left, baseline);
        if rows.iter().all(Option::is_none) {
            continue;
        }
        if readings.read(&lines, window, rows).is_cell_beside(index) {
            paragraphs[index].heading_level = None;
        }
    }
}

/// What the lines on one baseline show about the cell rule, for any label on that baseline that
/// has the same rows beside it.
struct BaselineReading {
    /// The first distinct paragraphs with a line on the baseline: one more than a label needs, so
    /// that the label's own paragraph can be among them.
    neighbours: Vec<usize>,
    /// The first distinct paragraphs with a line on the baseline that starts a column of the rows.
    aligned: Vec<usize>,
}

impl BaselineReading {
    /// Whether the label in paragraph `label` has the neighbours and the column of rows that make
    /// it one cell of a row.
    fn is_cell_beside(&self, label: usize) -> bool {
        self.neighbours.iter().filter(|&&paragraph| paragraph != label).count() >= SECTION_LABEL_CELL_NEIGHBOURS
            && self.aligned.iter().any(|&paragraph| paragraph != label)
    }
}

/// The baselines of the rows beside a label, as bit patterns that can key a map.
type RowsKey = [Option<u32>; 2];

/// Labels share the reading of their baseline when both neighbouring rows agree. Each
/// neighbouring window shares its sorted edges even when the opposite row differs.
#[derive(Default)]
struct RowReadings {
    row_lefts: ahash::AHashMap<std::ops::Range<usize>, Rc<[f32]>>,
    retained_edges: usize,
    // ~keep Keep the two most recent overflow windows for repeated pairs. Each holds at most
    // ~keep one page of edges, so the main cache and both slots retain at most three per input line.
    overflow: Vec<(std::ops::Range<usize>, Rc<[f32]>)>,
    #[cfg(test)]
    sorted_windows: usize,
    readings: ahash::AHashMap<(usize, usize, RowsKey), BaselineReading>,
}

impl RowReadings {
    fn read(
        &mut self,
        lines: &[CellRuleLine],
        window: std::ops::Range<usize>,
        rows: [Option<f32>; 2],
    ) -> &BaselineReading {
        let key: RowsKey = rows.map(|row| row.map(f32::to_bits));
        self.readings.entry((window.start, window.end, key)).or_insert_with(|| {
            let row_lefts = rows.map(|row| {
                row.map(|baseline| {
                    let range = baseline_window(lines, baseline);
                    if let Some(edges) = self.row_lefts.get(&range) {
                        return Rc::clone(edges);
                    }
                    if let Some(index) = self.overflow.iter().position(|(window, _)| *window == range) {
                        self.overflow.swap(0, index);
                        return Rc::clone(&self.overflow[0].1);
                    }
                    let mut lefts: Vec<_> = lines[range.clone()].iter().map(|line| line.left).collect();
                    #[cfg(test)]
                    {
                        self.sorted_windows += 1;
                    }
                    lefts.sort_by(f32::total_cmp);
                    let edges: Rc<[f32]> = lefts.into();
                    if edges.len() <= lines.len() - self.retained_edges {
                        self.retained_edges += edges.len();
                        self.row_lefts.insert(range, Rc::clone(&edges));
                    } else {
                        self.overflow.truncate(1);
                        self.overflow.insert(0, (range, Rc::clone(&edges)));
                    }
                    edges
                })
            });
            let mut reading = BaselineReading {
                neighbours: Vec::with_capacity(SECTION_LABEL_CELL_NEIGHBOURS + 1),
                aligned: Vec::with_capacity(SECTION_LABEL_CELL_NEIGHBOURS),
            };
            for line in &lines[window] {
                if reading.neighbours.len() <= SECTION_LABEL_CELL_NEIGHBOURS
                    && !reading.neighbours.contains(&line.paragraph)
                {
                    reading.neighbours.push(line.paragraph);
                }
                if reading.aligned.len() < 2 && !reading.aligned.contains(&line.paragraph) {
                    let first = row_lefts
                        .iter()
                        .flatten()
                        .filter_map(|edges| {
                            let start = edges.partition_point(|&x| x < line.left - SECTION_LABEL_COLUMN_TOLERANCE);
                            edges.get(start).copied()
                        })
                        .min_by(f32::total_cmp);
                    if first.is_some_and(|x| starts_one_column(x, line.left)) {
                        reading.aligned.push(line.paragraph);
                    }
                }
                if reading.neighbours.len() > SECTION_LABEL_CELL_NEIGHBOURS && reading.aligned.len() >= 2 {
                    break;
                }
            }
            reading
        })
    }
}

/// The range of the lines within the baseline tolerance of `baseline`, from lines sorted by
/// baseline.
fn baseline_window(lines: &[CellRuleLine], baseline: f32) -> std::ops::Range<usize> {
    let start = lines.partition_point(|line| line.baseline < baseline - INLINE_STYLE_BASELINE_TOLERANCE);
    let end = lines.partition_point(|line| line.baseline <= baseline + INLINE_STYLE_BASELINE_TOLERANCE);
    start..end.max(start)
}

fn starts_one_column(left: f32, other: f32) -> bool {
    (left - other).abs() <= SECTION_LABEL_COLUMN_TOLERANCE
}

/// The bucket of a left edge in the column index; two edges that start one column lie in the
/// same bucket or in buckets next to each other.
fn column_key(left: f32) -> i64 {
    (left / SECTION_LABEL_COLUMN_TOLERANCE).floor() as i64
}

/// The baselines of the nearest rows below and above `baseline` that a paragraph starting at
/// `left` opens, from `(column_key, baseline, left)` entries of first lines sorted by key, then
/// baseline.
fn rows_beside_in_column(columns: &[(i64, f32, f32)], left: f32, baseline: f32) -> [Option<f32>; 2] {
    let key = column_key(left);
    let in_column = |&&(_, _, x): &&(i64, f32, f32)| starts_one_column(x, left);
    let mut rows: [Option<f32>; 2] = [None, None];
    for bucket_key in key.saturating_sub(1)..=key.saturating_add(1) {
        let start = columns.partition_point(|&(k, _, _)| k < bucket_key);
        let end = start + columns[start..].partition_point(|&(k, _, _)| k == bucket_key);
        let bucket = &columns[start..end];
        let (below, above) = row_scan_bounds(bucket, baseline);
        if let Some(&(_, y, _)) = bucket[..below].iter().rev().find(in_column) {
            rows[0] = Some(rows[0].map_or(y, |row: f32| row.max(y)));
        }
        if let Some(&(_, y, _)) = bucket[above..].iter().find(in_column) {
            rows[1] = Some(rows[1].map_or(y, |row: f32| row.min(y)));
        }
    }
    rows
}

/// Where the two scans for the rows beside a label start in one bucket of `(column_key, baseline,
/// left)` entries sorted by baseline: the scan towards lower baselines reads `bucket[..below]`
/// from its end, the scan towards higher baselines reads `bucket[above..]` from its start.
///
/// The entries within the baseline tolerance of `baseline` stand on the label's own row, so none
/// of them is another row. Two binary searches step over all of them, so labels that share a
/// baseline and a column do not read each other's entries.
fn row_scan_bounds(bucket: &[(i64, f32, f32)], baseline: f32) -> (usize, usize) {
    let on_the_baseline = |y: f32| (y - baseline).abs() <= INLINE_STYLE_BASELINE_TOLERANCE;
    let split = bucket.partition_point(|&(_, y, _)| y < baseline);
    let below = bucket[..split].partition_point(|&(_, y, _)| !on_the_baseline(y));
    let above = split + bucket[split..].partition_point(|&(_, y, _)| on_the_baseline(y));
    (below, above)
}

/// The span of a line across the page: the start of its first glyph and the end of its last.
fn line_span_across(line: &super::types::PdfLine) -> (f32, f32) {
    line.segments
        .iter()
        .map(SegmentData::upright_advance_extent)
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(start, end), (left, right)| {
            (start.min(left), end.max(right))
        })
}

/// Whether the line at `position` stands as a row of its own: neither line next to it in its
/// paragraph overlaps it across the page. A line of a column of text has a neighbour above or
/// below it that covers the same span; a paragraph that joins the end of one table row to the
/// start of the next holds lines at different places across the page.
fn is_row_line(lines: &[super::types::PdfLine], position: usize) -> bool {
    let (start, end) = line_span_across(&lines[position]);
    [position.checked_sub(1), position.checked_add(1)]
        .into_iter()
        .flatten()
        .filter_map(|other| lines.get(other))
        .all(|other| {
            let (other_start, other_end) = line_span_across(other);
            other_end <= start || end <= other_start
        })
}

/// A classified paragraph whose lines are still to be built from the segments of its run.
///
/// Classification reads the run through references; holding the line spans back lets the
/// caller move each segment into its line once nothing borrows the run any more.
struct PendingParagraph {
    paragraph: PdfParagraph,
    line_spans: Vec<PdfLineSpan>,
}

impl PendingParagraph {
    /// Complete the paragraph with the run it was classified from, taken from `segments`
    /// in order.
    fn into_paragraph(self, segments: &mut impl Iterator<Item = SegmentData>) -> PdfParagraph {
        let Self {
            mut paragraph,
            line_spans,
        } = self;
        paragraph.lines = build_pdf_lines(&line_spans, segments);
        paragraph
    }
}

/// Whether the paragraph opens with a bare marker on a line of its own that starts right of
/// where the next line's first run ends. A list marker hangs at or left of its body; an
/// equation number set at the right margin (`(96)` on a NACA report page) is followed by the
/// next line of the display far to its left, and read as `(96)\nat =_ ...` it became an item.
fn is_marker_past_next_line(lines: &[&SegmentData]) -> bool {
    let [marker, next, ..] = lines else {
        return false;
    };
    is_bare_list_marker(&marker.text)
        && next.has_same_rotation(marker)
        && (next.upright_baseline() - marker.upright_baseline()).abs() > INLINE_STYLE_BASELINE_TOLERANCE
        && marker.upright_advance_extent().0 >= next.upright_advance_extent().1
}

fn finalize_paragraph(
    lines: &[&SegmentData],
    heading_map: &[(f32, Option<u8>)],
    gap_info: &super::classify::GapInfo,
) -> Option<PendingParagraph> {
    if lines.is_empty() {
        return None;
    }

    let text = paragraph_text(lines);

    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    let first = lines[0];
    let word_count = trimmed.split_whitespace().count();
    let is_bold = lines.iter().filter(|l| l.is_bold).count() > lines.len() / 2;
    let has_mixed_inline_styles = lines
        .iter()
        .skip(1)
        .any(|line| line.is_bold != first.is_bold || line.is_italic != first.is_italic);

    let line_spans = pdf_line_spans(lines);
    let starts_with_split_list_marker = lines.get(1).is_some_and(|body| {
        is_bare_list_marker(&first.text)
            && body.has_same_rotation(first)
            && (body.upright_baseline() - first.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE
            && !body.text.trim().is_empty()
    });
    // A rotated run reads as a list item only when whitespace sets its marker apart from the
    // body: the touching runs `(0)` `i` of an arXiv 2302.00681 page 3 axis label read as an item
    // numbered `(0)`, while a rotated item on a landscape page spaces its marker. ~keep
    let is_list_candidate = (first.is_unrotated() || list_marker_is_spaced(trimmed))
        && !is_marker_past_next_line(lines)
        && !super::list_marker::opens_middle_dot_ellipsis(trimmed)
        && (looks_like_list_item(trimmed) || starts_with_split_list_marker);

    let structure_tree_role = most_frequent_level(lines.iter().filter_map(|l| l.assigned_role)).map(|(level, _)| level);
    if let Some(level) = structure_tree_role {
        return Some(PendingParagraph {
            paragraph: PdfParagraph {
                text: if has_mixed_inline_styles {
                    String::new()
                } else {
                    trim_owned(text)
                },
                lines: Vec::new(),
                dominant_font_size: first.font_size,
                heading_level: Some(level),
                is_bold,
                is_list_item: is_list_candidate,
                is_code_block: first.is_monospace && lines.len() > 1,
                is_formula: false,
                is_page_furniture: false,
                layout_class: None,
                layout_region_path: None,
                ocr_source_spans: Vec::new(),
                caption_for: None,
                block_bbox: None,
                word_count,
            },
            line_spans,
        });
    }

    // Shape-only page-number test (GH#1411). It is used here purely to *suppress*
    // heading promotion, which is non-destructive. The decision to mark such a
    // paragraph as deletable furniture is made document-wide in
    // `mark_validated_page_numbers`, which additionally requires margin position
    // and cross-page sequence agreement.
    let page_number_like =
        word_count <= MAX_PAGE_NUMBER_WORD_COUNT && super::page_number::classify_page_number_text(trimmed).is_some();

    let body_font_size = heading_map
        .iter()
        .find(|(_, level)| level.is_none())
        .map(|(centroid, _)| *centroid)
        .unwrap_or(0.0);

    let mut heading_level = super::classify::find_heading_level(first.font_size, heading_map, gap_info);
    if heading_level.is_some()
        && (word_count > 20
            || super::layout_classify::is_separator_text(trimmed)
            || page_number_like
            // A heading is not a sentence. This gate had no shape test, so a block whose font
            // clustered above body became a heading on word count alone -- and 20 words is a whole
            // sentence. On a scanned page that promoted ordinary prose and split the paragraph in
            // two, the promoted line becoming a heading and its continuation staying body text.
            // The bold branch below already refuses a block that ends in a period; this is the same
            // judgement, plus the case where the line runs on past an interior full stop. GH#1599.
            // ~keep
            || super::classify::reads_as_body_content(trimmed, word_count)
            || (SUPPRESS_LOWERCASE_START_HEADINGS
                && super::classify::starts_with_lowercase_or_continuation(trimmed)
                && !is_title_scale_capitalized_opener(trimmed, first.font_size, body_font_size)))
    {
        heading_level = None;
    }

    // A bold, short, single-line paragraph is only a heading candidate when
    // its font is also meaningfully larger than the document's body font
    // (the same ratio/gap the font-size clustering path already requires via
    // `assign_heading_levels_smart`). Without this check, any bold one-word
    // line — including body-sized emphasis, or a stray oversized glyph from
    // a font-metric artifact — gets promoted regardless of scale, which is
    // exactly the pattern that over-promoted "Big"/"Text" in a 3-paragraph
    // document with no real headings. ~keep
    let clears_bold_font_gate = body_font_size > 0.0
        && first.font_size >= body_font_size * super::constants::MIN_HEADING_FONT_RATIO
        && first.font_size >= body_font_size + super::constants::MIN_HEADING_FONT_GAP;

    // One visual line, not only one segment: a producer that sets each word as its own run
    // (2212.11694's 14pt bold title) never met a one-segment test. A multi-run line that
    // opens with a list marker keeps to the numbered-heading rules below. ~keep
    if heading_level.is_none()
        && is_bold
        && clears_bold_font_gate
        && (1..=8).contains(&word_count)
        && (lines.len() == 1 || (line_spans.len() == 1 && !is_list_candidate))
        && !trimmed.ends_with('.')
        && !trimmed.ends_with(':')
        && !trimmed.ends_with(',')
        && !trimmed.ends_with(';')
        && !trimmed.contains('@')
        && !trimmed.contains('(')
        && !trimmed.contains(',')
        && trimmed
            .chars()
            .next()
            .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit())
        && !super::layout_classify::is_separator_text(trimmed)
        && !super::regions::looks_like_figure_label(trimmed)
    {
        heading_level = Some(2);
    }

    if heading_level.is_none()
        && is_bold
        && !page_number_like
        && line_spans.len() <= MAX_NUMBERED_HEADING_LINES
        && word_count <= super::constants::MAX_BOLD_HEADING_WORD_COUNT
        && is_bold_numbered_section_heading(
            trimmed,
            word_count,
            first.font_size,
            body_font_size,
            clears_bold_font_gate,
        )
    {
        heading_level = Some(super::classify::infer_section_level(trimmed));
    }

    if heading_level.is_none() {
        let min_heading_threshold = body_font_size * super::constants::MIN_HEADING_FONT_RATIO;
        // `first.font_size >= min_heading_threshold` already implies
        // `first.font_size > body_font_size + 0.5` for every realistic body font size:
        // `body * MIN_HEADING_FONT_RATIO > body + 0.5` reduces to `body > 0.5 / (RATIO - 1) ≈ 3.33`
        // (in whatever unit `font_size` is — points or OCR render pixels), and no real body-text
        // cluster is that small. An explicit `+ 0.5` absolute-unit check was previously required
        // here too; it was redundant on point-scale input and, being absolute, would have been
        // both too-permissive at pixel scale and too-strict on a hypothetically tiny render, so
        // it has been removed rather than converted. ~keep
        if body_font_size > 0.0
            && first.font_size >= min_heading_threshold
            && word_count <= super::constants::MAX_BOLD_HEADING_WORD_COUNT
            && lines.len() <= 2
            && !trimmed.ends_with(':')
            && !trimmed.contains('@')
            && (super::classify::is_section_pattern(trimmed) || is_structural_heading_word(trimmed))
            && !super::layout_classify::is_separator_text(trimmed)
            && !super::regions::looks_like_figure_label(trimmed)
            && !is_list_candidate
            && !page_number_like
        {
            heading_level = Some(2);
        }
    }

    if heading_level.is_some() && !names_a_section(trimmed) {
        heading_level = None;
    }

    let is_list_item = heading_level.is_none() && is_list_candidate;
    let is_code_block =
        heading_level.is_none() && !is_list_item && lines.iter().all(|l| l.is_monospace) && lines.len() >= 2;

    tracing::debug!(
        font_size = first.font_size,
        is_bold,
        word_count,
        heading_level = ?heading_level,
        is_list_item,
        is_code_block,
        page_number_like,
        text_preview = %&trimmed.chars().take(60).collect::<String>(),
        "classified paragraph"
    );

    Some(PendingParagraph {
        paragraph: PdfParagraph {
            text: if has_mixed_inline_styles {
                String::new()
            } else {
                trim_owned(text)
            },
            lines: Vec::new(),
            dominant_font_size: first.font_size,
            heading_level,
            is_bold,
            is_list_item,
            is_code_block,
            is_formula: false,
            // Page-number furniture is decided document-wide, not here — see
            // `mark_validated_page_numbers` (GH#1411).
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: Some({
                let left = lines.iter().map(|l| l.x).fold(f32::MAX, f32::min);
                let bottom = lines.iter().map(|l| l.baseline_y).fold(f32::MAX, f32::min);
                let right = lines.iter().map(|l| l.x + l.width).fold(f32::MIN, f32::max);
                let top = lines.iter().map(|l| l.baseline_y + l.height).fold(f32::MIN, f32::max);
                (left, bottom, right, top)
            }),
            word_count,
        },
        line_spans,
    })
}

/// Check if text is ENTIRELY a list marker with no item text after it.
///
/// Word processors often emit list numbering as its own text run, so the
/// marker ("1.", "a)", "(2)", "•") and the item body arrive as separate
/// spans on the same line. `looks_like_list_item` rejects those markers
/// because it requires trailing text; this predicate accepts them.
pub(super) fn is_bare_list_marker(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 5 {
        return false;
    }
    let mut marker_chars = t.chars();
    if marker_chars.next().is_some_and(super::list_marker::is_bullet_glyph) && marker_chars.next().is_none() {
        return true;
    }
    if matches!(t, "–" | "—" | "-" | "*") {
        return true;
    }
    super::list_marker::parse_ordered_list_marker(t).is_some_and(|marker| !marker.has_content)
}

/// Whether whitespace follows the list marker that opens `text`.
fn list_marker_is_spaced(text: &str) -> bool {
    let text = text.trim_start();
    if let Some(marker) = super::list_marker::parse_ordered_list_marker(text) {
        return marker.has_separator;
    }
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| super::list_marker::is_bullet_glyph(c) || matches!(c, '-' | '\u{2013}' | '\u{2014}'))
        && chars.next().is_some_and(char::is_whitespace)
}

/// Check if text starts with a common list marker.
///
/// Also consulted by the OCR+layout paragraph route (`extractors::pdf::ocr`), which has
/// no list classification of its own: reusing this predicate keeps the two routes from
/// drifting into two different notions of what a list marker is.
pub(crate) fn looks_like_list_item(text: &str) -> bool {
    let t = text.trim_start();

    if super::list_marker::opens_middle_dot_ellipsis(t) {
        return false;
    }
    if t.starts_with(super::list_marker::BULLET_GLYPHS) {
        return true;
    }

    if let Some(rest) = t.strip_prefix('–').or_else(|| t.strip_prefix('—')) {
        if !rest.starts_with(' ') && !rest.starts_with('\t') {
            return false;
        }
        let body = rest.trim_start_matches([' ', '\t']);
        return !body.is_empty() && !body.starts_with('\r') && !body.starts_with('\n');
    }

    if let Some(rest) = t.strip_prefix("- ") {
        return rest.chars().next().is_some_and(|c| c.is_alphabetic());
    }

    if super::classify::is_numbered_section_heading(t) {
        return false;
    }
    let Some(marker) = super::list_marker::parse_ordered_list_marker(t) else {
        return false;
    };
    let Some(first_content_char) = t.get(marker.content_start..).and_then(|content| content.chars().next()) else {
        return false;
    };
    marker.has_content
        && marker.has_separator
        && !is_probable_author_byline(t)
        && first_content_char.is_alphabetic()
        && !is_inline_parenthesized_quantity(t, &marker, first_content_char)
}

/// Reject a line-leading `(N)` when it reads as a mid-sentence quantity
/// clarification -- "Two\n(2) additional on-street parking spaces" wraps onto
/// a physical line that *starts* with `(2)`, which is shaped identically to a
/// genuine numbered marker like `(2) Second item`.
///
/// The distinguishing signal is capitalization plus how the marker was
/// separated from its content:
///
/// - A **newline** between the marker and its content (`"(2)\nsecond item"`)
///   means the marker arrived as its own text run, glued to the next run by
///   line reconstruction rather than by the source author -- that shape is
///   trusted regardless of case, exactly as it always has been.
/// - A plain **space** on the same physical line, followed by a **lowercase**
///   word (`"(2) additional …"`, `"(7) on-street …"`), is the shape of a
///   number spelled out in prose ("Two (2) additional…") that happens to
///   start a wrapped line. A genuine enumerated item is a new sentence and so
///   starts with a capital letter (`"(2) Second point."`); this heuristic
///   costs nothing there.
///
/// Scoped to `(`-parenthesized **numeric** markers only: `(a)`/`(b)`/`(c)` are
/// this same ordinance's genuine sub-item markers (never quantity
/// clarifications, since nobody writes "two (b) items"), and non-parenthesized
/// families (`"1. "`, `"[1] "`) have no equivalent English idiom that produces
/// this false positive, so they are left untouched.
fn is_inline_parenthesized_quantity(
    t: &str,
    marker: &super::list_marker::OrderedListMarker,
    first_content_char: char,
) -> bool {
    if !t.starts_with('(') || marker.numeric_value.is_none() {
        return false;
    }
    let separator_region = t.get(..marker.content_start).unwrap_or("");
    if separator_region.contains(['\n', '\r']) {
        return false;
    }
    !first_content_char.is_uppercase()
}

/// Whether a single-capital marker is more likely the first author initial.
///
/// The comma plus a second compact initial or journal-style slash supplies
/// the contextual evidence; a standalone `A. First item` remains a list.
pub(super) fn is_probable_author_byline(text: &str) -> bool {
    let mut chars = text.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_uppercase()) || chars.next() != Some('.') {
        return false;
    }
    let remainder = chars.as_str().trim_start();
    let Some((surname, remainder)) = remainder.split_once(char::is_whitespace) else {
        return false;
    };
    surname.ends_with(',') && starts_with_author_initial_or_slash(remainder.trim_start())
}

fn starts_with_author_initial_or_slash(text: &str) -> bool {
    if text.starts_with('/') {
        return true;
    }
    let mut chars = text.chars().peekable();
    let mut initials = 0;
    while chars.peek().is_some_and(|c| c.is_ascii_uppercase()) {
        chars.next();
        if chars.next() != Some('.') {
            return false;
        }
        initials += 1;
    }
    initials > 0 && chars.peek().is_some_and(|c| c.is_whitespace())
}

/// Check if text is a well-known structural heading word.
///
/// These single-word headings appear frequently in academic papers and reports
/// and are reliable heading indicators when combined with a larger-than-body font.
fn is_structural_heading_word(text: &str) -> bool {
    let t = text.trim();
    matches!(
        t,
        "Abstract"
            | "References"
            | "Appendix"
            | "Acknowledgments"
            | "Acknowledgements"
            | "Conclusion"
            | "Conclusions"
            | "Bibliography"
            | "Contents"
            | "Index"
            | "Glossary"
            | "Summary"
            | "Discussion"
            | "Methods"
            | "Results"
            | "Methodology"
    )
}

/// Labels that open a table or figure caption (`TABLE 1—`, `Figure 3:`).
const CAPTION_LABELS: &[&str] = &["table", "figure", "fig.", "fig", "chart", "exhibit", "plate", "scheme"];

/// Whether a block set in a heading's font can name a section. A run with no letter is a
/// folio or a figure, and a caption label opens a caption: 2026-13845 set its five-digit
/// page numbers in 11pt bold and its table titles (`TABLE 1—SAN JOAQUIN VALLEY ...`) at
/// 10pt over a 9pt body, so both became H1s, and the dozen false headings then outnumbered
/// the bold body-size section titles enough to block their promotion. A piece of a display
/// formula ([`super::classify::reads_as_math_fragment`]) names none either. A section or
/// paragraph sign followed by its number (`§ 2.1`) names a section without a letter
/// ([`is_sign_led_section_label`]).
fn names_a_section(text: &str) -> bool {
    (text.chars().any(char::is_alphabetic) || is_sign_led_section_label(text))
        && !opens_with_caption_label(text)
        && !super::classify::reads_as_math_fragment(text)
        && !super::classify::is_matrix_fragment(text)
}

/// Characters that join the numbers of one section range or list (`§§ 12–14`, `§ 12/14`).
const SECTION_LABEL_JOINERS: [char; 5] = ['-', '\u{2013}', '\u{2014}', ',', '/'];

/// Longest name of a sub-paragraph in a section label: `(1)`, `(a)`, `(aa)`, `(iv)`.
const SECTION_LABEL_MAX_PART_NAME: usize = 3;

/// Whether `text` is a section or paragraph sign and a number or a list of numbers (`§ 2.1`,
/// `§§ 12–14`, `§ 12, 13, 14`, `§ 12 (1)`, `§ 2:1`, `¶ 3`). Statutes and regulations title
/// sections this way; the sign is what a folio or a figure value never carries, so the label stays
/// a heading although it holds no letter. Numbers join by a dash, an em dash, a comma or a slash,
/// never by a space alone: `§ 12 14 16 18` is a row of values. The caller passes trimmed text.
fn is_sign_led_section_label(text: &str) -> bool {
    let Some(signed) = text.strip_prefix(['§', '¶']) else {
        return false;
    };
    let Some(mut rest) = strip_section_label_operand(signed.trim_start_matches(['§', '¶']).trim_start()) else {
        return false;
    };
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return true;
        }
        let Some(next) = rest
            .strip_prefix(SECTION_LABEL_JOINERS)
            .and_then(|after| strip_section_label_operand(after.trim_start()))
        else {
            return false;
        };
        rest = next;
    }
}

/// Drop one section number and the sub-paragraph names after it (`12(a)`, `1.1 (2)`) from the
/// front of `text`, and return the rest. `None` when `text` does not open with a digit.
fn strip_section_label_operand(text: &str) -> Option<&str> {
    let mut rest = strip_section_number(text)?;
    while let Some(inner) = rest.trim_start().strip_prefix('(') {
        let (name, after) = inner.split_once(')')?;
        if !(1..=SECTION_LABEL_MAX_PART_NAME).contains(&name.len()) || !name.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return None;
        }
        rest = after;
    }
    Some(rest)
}

/// Drop a number of digit groups joined by a dot or a colon (`12`, `2.1`, `2:1`) and one closing
/// dot from the front of `text`. `None` when `text` does not open with a digit.
fn strip_section_number(text: &str) -> Option<&str> {
    let mut rest = text
        .strip_prefix(|c: char| c.is_ascii_digit())?
        .trim_start_matches(|c: char| c.is_ascii_digit());
    while let Some(group) = rest
        .strip_prefix(['.', ':'])
        .filter(|group| group.starts_with(|c: char| c.is_ascii_digit()))
    {
        rest = group.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    Some(rest.strip_prefix('.').unwrap_or(rest))
}

/// Whether `text` is a section label that names its section by the sign and the number alone.
pub(super) fn is_letterless_section_label(text: &str) -> bool {
    !text.chars().any(char::is_alphabetic) && is_sign_led_section_label(text)
}

pub(super) fn opens_with_caption_label(text: &str) -> bool {
    let lower = text.trim_start().to_lowercase();
    CAPTION_LABELS.iter().any(|label| {
        lower
            .strip_prefix(label)
            .map(str::trim_start)
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()) && caption_number_ends_label(rest))
    })
}

/// Whether the number opening `rest` (`1`, `10.1`, `3a`) is followed by a caption separator
/// or ends the block: `TABLE 1—`, `Figure 3:`, `Table 2. Results`, `Figure 4`. A title that
/// runs straight on after its number is a section (`Exhibit 10.1 Material Contracts`).
fn caption_number_ends_label(rest: &str) -> bool {
    let mut tail = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    while let Some(fraction) = tail
        .strip_prefix('.')
        .filter(|fraction| fraction.starts_with(|c: char| c.is_ascii_digit()))
    {
        tail = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    if let Some(after_suffix) = tail
        .strip_prefix(char::is_alphabetic)
        .filter(|after| !after.starts_with(char::is_alphabetic))
    {
        tail = after_suffix;
    }
    let tail = tail.trim_start();
    tail.is_empty() || tail.starts_with(['\u{2014}', '\u{2013}', ':', '.', '-'])
}

/// Font ratio over body at which a line is set at display-title scale.
const TITLE_SCALE_FONT_RATIO: f32 = 1.5;

/// Whether a capitalized opener (`A`, `The`, `In`) belongs to a display-scale title rather
/// than to a sentence fragment. The continuation-word guard exists for fragments a column
/// break strands at heading size, but a line set at least half again above body size that
/// opens with a capital is a title: 1710.02091's `A Bayesian spatial hierarchical model ...`
/// was emitted as prose for its leading article. A lowercase opener is still a fragment, and so
/// is a full sentence: a line that ends in a sentence period is prose at any size.
fn is_title_scale_capitalized_opener(text: &str, font_size: f32, body_font_size: f32) -> bool {
    body_font_size > 0.0
        && font_size >= body_font_size * TITLE_SCALE_FONT_RATIO
        && !super::classify::ends_with_sentence_period(text)
        && text.trim_start().chars().next().is_some_and(char::is_uppercase)
}

/// Build a structured `InternalDocument` from pre-extracted per-page segments.
///
/// This is the native-backend entry point. It accepts segments already extracted
/// via `native::hierarchy::extract_all_segments` and runs the same font-clustering,
/// heading-classification, paragraph-assembly, and post-processing stages without
/// requiring a PDF document.
///
/// Image positions can be supplied to insert image placeholders into the document.
/// Layout hints (from RT-DETR layout detection) are optional; when present they
/// drive furniture marking, heading overrides, and table region detection.
///
/// Returns the assembled `InternalDocument`.
pub(crate) struct SegmentStructureConfig<'a> {
    pub k_clusters: usize,
    pub tables: &'a [crate::types::Table],
    pub outline_entries: &'a [PdfOutlineEntry],
    pub strip_repeating_text: bool,
    pub include_headers: bool,
    pub include_footers: bool,
    pub include_footnotes: bool,
    pub include_watermarks: bool,
    pub used_structure_tree: bool,
    /// The segment text comes from OCR, which has no glyph geometry to place word boundaries.
    pub ocr_text: bool,
    pub image_positions: &'a [(u32, u32)],
    pub images: Option<&'a [crate::types::ExtractedImage]>,
    pub inject_placeholders: bool,
    pub layout_hints: Option<&'a [Vec<LayoutHint>]>,
    pub allow_single_column: bool,
    pub cancel_token: Option<&'a crate::cancellation::CancellationToken>,
    #[cfg(feature = "layout-detection")]
    pub layout_images: Option<&'a [std::sync::Arc<image::RgbImage>]>,
    #[cfg(feature = "layout-detection")]
    pub layout_results: Option<&'a [super::types::PageLayoutResult]>,
    #[cfg(feature = "layout-detection")]
    pub table_model: crate::core::config::layout::TableModel,
    #[cfg(feature = "layout-detection")]
    pub table_overlap_preference: crate::core::config::layout::TableOverlapPreference,
    #[cfg(feature = "layout-detection")]
    pub acceleration: Option<&'a crate::core::config::acceleration::AccelerationConfig>,
    #[cfg(feature = "layout-detection")]
    pub session_thread_budget: usize,
    /// Cut native paragraphs at `Formula` layout regions so each display equation
    /// becomes its own formula paragraph (see [`split_display_formula_paragraphs`]).
    /// Set when a formula model will recognise those regions.
    #[cfg(feature = "layout-detection")]
    pub split_at_formula_regions: bool,
}

/// `segments` moved so that the lower-left corner of the page's MediaBox is at `(0, 0)`, the
/// frame of the page image and of the table words.
fn segments_in_page_frame(segments: &[SegmentData], (dx, dy): (f32, f32)) -> Cow<'_, [SegmentData]> {
    if dx == 0.0 && dy == 0.0 {
        return Cow::Borrowed(segments);
    }
    segments
        .iter()
        .cloned()
        .map(|mut segment| {
            segment.x -= dx;
            segment.y -= dy;
            segment.baseline_y -= dy;
            segment
        })
        .collect::<Vec<_>>()
        .into()
}

/// Move the boxes of tables read in the page frame back to user space.
#[cfg(feature = "layout-detection")]
fn tables_to_user_space(
    tables: &mut [crate::types::Table],
    grids: &mut [super::table_grid::TableGridSidecar],
    results: &[super::types::PageLayoutResult],
) {
    let origin_of = |page_number: u32| {
        results
            .get(page_number.saturating_sub(1) as usize)
            .map_or((0.0, 0.0), |result| result.page_origin_pts)
    };
    let shift = |bbox: &mut Option<crate::types::BoundingBox>, (dx, dy): (f32, f32)| {
        if let Some(bbox) = bbox {
            bbox.x0 += f64::from(dx);
            bbox.x1 += f64::from(dx);
            bbox.y0 += f64::from(dy);
            bbox.y1 += f64::from(dy);
        }
    };
    for table in tables {
        shift(&mut table.bounding_box, origin_of(table.page_number));
    }
    for sidecar in grids {
        let origin = origin_of(sidecar.table.page_number);
        shift(&mut sidecar.table.bounding_box, origin);
        for cell in &mut sidecar.grid.cells {
            shift(&mut cell.bbox, origin);
        }
    }
}

/// Drop the layout tables that are a page letterhead; a layout model can classify one as a table,
/// and its box would then hide the source text. Boxes are in the page frame: the check measures
/// them from the bottom of the page. A table with a grid keeps its cells and grid. ~keep
fn drop_letterhead_tables(
    tables: &mut Vec<crate::types::Table>,
    page_heights: &[f32],
    has_grid: impl Fn(&crate::types::Table) -> bool,
) {
    let count = tables.len();
    tables.retain(|table| {
        let page_height = page_heights.get(table.page_number.saturating_sub(1) as usize).copied();
        has_grid(table) || !crate::pdf::table_normalize::is_page_letterhead_table(table, page_height)
    });
    if tables.len() != count {
        tracing::debug!(
            rejected = count - tables.len(),
            "rejected layout page letterhead table(s)"
        );
    }
}

/// Filter the tables read in the page frame, then move the kept ones and their grids to user space.
/// A table with a grid is never dropped, so no grid outlives its table.
#[cfg(feature = "layout-detection")]
fn finish_layout_tables(
    tables: &mut Vec<crate::types::Table>,
    grids: &mut [super::table_grid::TableGridSidecar],
    page_heights: &[f32],
    results: Option<&[super::types::PageLayoutResult]>,
) {
    drop_letterhead_tables(tables, page_heights, |table| {
        grids.iter().any(|sidecar| {
            sidecar.table.page_number == table.page_number
                && sidecar.table.bounding_box == table.bounding_box
                && sidecar.table.cells == table.cells
        })
    });
    if let Some(results) = results {
        tables_to_user_space(tables, grids, results);
    }
}

#[cfg(feature = "layout-detection")]
fn slanet_variant_for_table_model(table_model: crate::core::config::layout::TableModel) -> Option<&'static str> {
    use crate::core::config::layout::TableModel;

    match table_model {
        TableModel::SlanetWired | TableModel::SlanetAuto => Some("slanet_wired"),
        TableModel::SlanetWireless => Some("slanet_wireless"),
        TableModel::SlanetPlus => Some("slanet_plus"),
        TableModel::Tatr | TableModel::Disabled => None,
    }
}

#[cfg(feature = "layout-detection")]
fn is_table_model_available(
    table_model: crate::core::config::layout::TableModel,
    acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>,
    session_thread_budget: usize,
) -> bool {
    use crate::core::config::layout::TableModel;

    match table_model {
        TableModel::Tatr => crate::layout::is_tatr_available(acceleration, session_thread_budget),
        TableModel::SlanetWired | TableModel::SlanetWireless | TableModel::SlanetPlus | TableModel::SlanetAuto => {
            slanet_variant_for_table_model(table_model)
                .is_some_and(|variant| crate::layout::is_slanet_available(variant, acceleration, session_thread_budget))
        }
        TableModel::Disabled => false,
    }
}

/// The warning for tables read without the model that failed to load, which also keeps the
/// document out of the extraction cache.
#[cfg(feature = "layout-detection")]
fn table_model_load_failed_warning(model_name: &str) -> crate::types::ProcessingWarning {
    crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("pdf_tables"),
        message: std::borrow::Cow::Owned(format!(
            "layout detection found table regions but the {model_name} table model could not be loaded for a \
             page; its tables were read from the page text"
        )),
    }
}

/// The warning for an auto-routed table model whose classifier or wireless model failed to load,
/// which also keeps the document out of the extraction cache.
#[cfg(feature = "layout-detection")]
fn table_model_auto_load_failed_warning(model_name: &str) -> crate::types::ProcessingWarning {
    crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("pdf_tables"),
        message: std::borrow::Cow::Owned(format!(
            "layout detection found table regions but the {model_name} could not be loaded for a page; \
             its tables were read with the wired SLANeXT model"
        )),
    }
}

/// The table model loaders; a parameter so tests can simulate a missing model without loading one.
#[cfg(feature = "layout-detection")]
#[derive(Clone, Copy)]
struct TableModelLoaders {
    available: fn(
        crate::core::config::layout::TableModel,
        Option<&crate::core::config::acceleration::AccelerationConfig>,
        usize,
    ) -> bool,
    tatr: fn(Option<&crate::core::config::acceleration::AccelerationConfig>, usize) -> Option<crate::layout::TatrLease>,
    slanet: fn(
        &str,
        Option<&crate::core::config::acceleration::AccelerationConfig>,
        usize,
    ) -> Option<crate::layout::SlanetLease>,
    classifier: fn(
        Option<&crate::core::config::acceleration::AccelerationConfig>,
        usize,
    ) -> Option<crate::layout::TableClassifierLease>,
}

#[cfg(feature = "layout-detection")]
const TABLE_MODEL_LOADERS: TableModelLoaders = TableModelLoaders {
    available: is_table_model_available,
    tatr: crate::layout::take_or_create_tatr,
    slanet: crate::layout::take_or_create_slanet,
    classifier: crate::layout::take_or_create_table_classifier,
};

/// Loads the classifier and wireless model for `slanet_auto`; a missing model warns once and keeps
/// the document out of the cache while table recognition falls back to the wired model.
#[cfg(feature = "layout-detection")]
fn load_auto_table_models(
    loaders: TableModelLoaders,
    acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>,
    session_thread_budget: usize,
    warning: &mut Option<crate::types::ProcessingWarning>,
) -> Option<(crate::layout::TableClassifierLease, crate::layout::SlanetLease)> {
    let classifier = match (loaders.classifier)(acceleration, session_thread_budget) {
        Some(classifier) => classifier,
        None => {
            tracing::warn!("SLANeXT table classifier unavailable in worker thread");
            warning.get_or_insert_with(|| table_model_auto_load_failed_warning("table classifier"));
            return None;
        }
    };
    match (loaders.slanet)("slanet_wireless", acceleration, session_thread_budget) {
        Some(wireless) => Some((classifier, wireless)),
        None => {
            tracing::warn!("SLANeXT wireless model unavailable in worker thread");
            warning.get_or_insert_with(|| table_model_auto_load_failed_warning("SLANeXT wireless model"));
            None
        }
    }
}

/// How many pages may run table-model inference at once.
///
/// The model pool retains at most `pool_capacity` sessions, so more workers
/// would only wait on leases and add resident memory. `Auto` keeps one worker
/// because each page may hold both SLANeXT variants and the shared classifier
/// lease. The configured thread budget caps the workers, and under the shared
/// ONNX Runtime pool its size caps them too. When sessions own their own
/// threads, [`table_page_thread_budget`] divides the budget across the workers.
#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
fn table_page_workers_for(
    page_count: usize,
    session_thread_budget: usize,
    shared_pool_threads: Option<usize>,
    pool_capacity: usize,
) -> usize {
    let budget = session_thread_budget.max(1);
    let budget = shared_pool_threads.map_or(budget, |threads| budget.min(threads.max(1)));
    page_count.min(pool_capacity).min(budget).max(1)
}

#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
fn table_page_workers(page_count: usize, session_thread_budget: usize, pool_capacity: usize) -> usize {
    table_page_workers_for(
        page_count,
        session_thread_budget,
        crate::inference::discovery::shared_thread_pool_size(),
        pool_capacity,
    )
}

/// Sessions a table-model page pool may retain for `table_model`.
#[cfg(feature = "layout-detection")]
fn table_model_pool_capacity(table_model: crate::core::config::layout::TableModel) -> usize {
    use crate::core::config::layout::TableModel;

    match table_model {
        TableModel::Tatr => crate::layout::TATR_MODEL_POOL_CAPACITY,
        TableModel::SlanetWired | TableModel::SlanetWireless | TableModel::SlanetPlus => {
            crate::layout::SLANET_MODEL_POOL_CAPACITY
        }
        TableModel::SlanetAuto | TableModel::Disabled => 1,
    }
}

/// Per-session intra-op thread budget for table-model workers.
///
/// A serial pass keeps the caller's budget verbatim. Parallel workers split it
/// so privately threaded ORT sessions stay within the configured total.
#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
fn table_page_thread_budget(session_thread_budget: usize, workers: usize) -> usize {
    if workers <= 1 {
        session_thread_budget
    } else {
        (session_thread_budget / workers).max(1)
    }
}

/// Run `run` over the table pages, at most `workers` pages concurrently.
///
/// Results stay in page order and the first warning in page order wins. A
/// cancellation stops starting new pages without interrupting one in progress.
#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
fn map_table_pages<P, T, F>(
    pages: &[P],
    workers: usize,
    cancel_token: Option<&crate::cancellation::CancellationToken>,
    run: F,
) -> (Vec<T>, Option<crate::types::ProcessingWarning>)
where
    P: Sync,
    T: Send,
    F: Fn(&P, &mut Option<crate::types::ProcessingWarning>) -> T + Sync,
{
    let is_cancelled = || cancel_token.is_some_and(|token| token.is_cancelled());
    let workers = workers.min(pages.len()).max(1);
    if workers <= 1 || pages.len() <= 1 {
        let mut results = Vec::with_capacity(pages.len());
        let mut warning = None;
        for page in pages {
            if is_cancelled() {
                tracing::debug!("native structure pipeline: cancelled during table model inference");
                break;
            }
            results.push(run(page, &mut warning));
        }
        return (results, warning);
    }

    let chunk_size = pages.len().div_ceil(workers);
    let chunks: Vec<(Vec<T>, Option<crate::types::ProcessingWarning>)> = pages
        .par_chunks(chunk_size)
        .map(|chunk| {
            let mut results = Vec::with_capacity(chunk.len());
            let mut warning = None;
            for page in chunk {
                if is_cancelled() {
                    tracing::debug!("native structure pipeline: cancelled during table model inference");
                    break;
                }
                results.push(run(page, &mut warning));
            }
            (results, warning)
        })
        .fork_safe_collect();
    let mut results = Vec::with_capacity(pages.len());
    let mut warning = None;
    for (chunk_results, chunk_warning) in chunks {
        results.extend(chunk_results);
        if warning.is_none() {
            warning = chunk_warning;
        }
    }
    (results, warning)
}

#[cfg(any(test, feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) fn extract_document_structure_from_segments(
    all_page_segments: Vec<Vec<SegmentData>>,
    config: SegmentStructureConfig<'_>,
) -> Result<crate::types::internal::InternalDocument> {
    build_document_structure(
        all_page_segments,
        config,
        #[cfg(feature = "layout-detection")]
        TABLE_MODEL_LOADERS,
    )
}

#[derive(Default)]
struct NativeTableInputs<'a> {
    sources: &'a [&'a crate::pdf::native::table::source_members::TableSources],
    ruled_count: usize,
    /// Whether each native table is already complete and must not be stitched. ~keep
    complete: &'a [bool],
    /// Whether each native table holds a closed box. ~keep
    closed_box: &'a [bool],
    schemas: &'a [crate::pdf::native::table::repeated_schema_header::VerifiedSchema],
}

/// Ruled count and completed-table mask for the native tables handed to the
/// structure pipeline. ~keep
pub(crate) struct NativeTablePlan<'a> {
    pub(crate) ruled_count: usize,
    pub(crate) complete: &'a [bool],
    pub(crate) closed_box: &'a [bool],
}

#[cfg(any(test, feature = "ocr", feature = "ocr-pipeline"))]
fn build_document_structure(
    all_page_segments: Vec<Vec<SegmentData>>,
    config: SegmentStructureConfig<'_>,
    #[cfg(feature = "layout-detection")] loaders: TableModelLoaders,
) -> Result<crate::types::internal::InternalDocument> {
    build_document_structure_with_native(
        all_page_segments,
        None,
        None,
        NativeTableInputs::default(),
        config,
        #[cfg(feature = "layout-detection")]
        loaders,
    )
    .map(|(document, _)| document)
}

pub(crate) fn extract_document_structure_from_native_pages(
    native_document: &xberg_native_pdf::PdfDocument,
    mut native_pages: Vec<crate::pdf::native::hierarchy::script_evidence::NativePageSegments>,
    table_sources: &[&crate::pdf::native::table::source_members::TableSources],
    table_plan: NativeTablePlan<'_>,
    schemas: &[crate::pdf::native::table::repeated_schema_header::VerifiedSchema],
    config: SegmentStructureConfig<'_>,
) -> Result<(crate::types::internal::InternalDocument, Vec<NativeFooterFolio>)> {
    let _span = tracing::debug_span!(target: "xberg::pdf", "xberg.pdf.structure_pipeline", pages = native_pages.len())
        .entered();
    // The pages keep only their script owners, prose rows and math glyphs from here on: every
    // later pass is handed the segments that survived paragraph assembly instead. ~keep
    let segments = native_pages
        .iter_mut()
        .map(|page| std::mem::take(&mut page.segments))
        .collect();
    build_document_structure_with_native(
        segments,
        Some(native_pages),
        Some(native_document),
        NativeTableInputs {
            sources: table_sources,
            ruled_count: table_plan.ruled_count,
            complete: table_plan.complete,
            closed_box: table_plan.closed_box,
            schemas,
        },
        config,
        #[cfg(feature = "layout-detection")]
        TABLE_MODEL_LOADERS,
    )
}

/// Vertical extent of a page in the PDF user space that paragraph `y` values use.
///
/// Margin bands are offsets from the visible box's edges, not from `y = 0`: a
/// CropBox can start above zero, and a band measured against the page height alone
/// then lands on the wrong rows (GH#3650).
#[derive(Clone, Copy, Debug)]
pub(crate) struct PageBandFrame {
    pub(super) top: f32,
    pub(super) bottom: f32,
}

impl PageBandFrame {
    pub(crate) const fn new(top: f32, bottom: f32) -> Self {
        Self { top, bottom }
    }

    /// A page whose box is unknown: geometry is assumed to start at zero.
    pub(super) const fn from_height(height: f32) -> Self {
        Self {
            top: height,
            bottom: 0.0,
        }
    }

    pub(crate) fn height(self) -> f32 {
        self.top - self.bottom
    }

    /// Lowest `y` of the top margin band. Every margin pass reads this one edge.
    pub(super) fn top_band_edge(self) -> f32 {
        self.top - self.height() * super::constants::RUNNING_MARGIN_BAND_FRACTION
    }

    /// Highest `y` of the bottom margin band.
    pub(super) fn bottom_band_edge(self) -> f32 {
        self.bottom + self.height() * super::constants::RUNNING_MARGIN_BAND_FRACTION
    }
}

/// The visible vertical box of one page, in the user space paragraph `y` values use.
///
/// The native page's visible box is authoritative. Inferring the height from the
/// topmost text instead shortens every page by its top margin: an A4 page whose
/// header starts 40pt below the edge reads 813pt rather than 842pt, and a landscape
/// page is floored to the US-Letter fallback of 792pt rather than 595pt, so the
/// margin bands land on the wrong rows (GH#3650). Margin bands are offsets from the
/// box edges, not from `y = 0`: a CropBox can start above zero. The topmost text is
/// kept as a lower bound for the top edge so a page whose geometry exceeds its box
/// still contains its content; a page with no text passes negative infinity and keeps
/// its box. Without a usable box (OCR pages, segment-only callers, a zero-area or
/// non-finite box) that inferred top with the US-Letter floor is the only estimate
/// available, and the page starts at zero.
fn page_band_frame(visible_box: Option<(f32, f32, f32, f32)>, content_top: f32) -> PageBandFrame {
    usable_box_frame(visible_box).map_or_else(
        || PageBandFrame::from_height(content_top.max(FALLBACK_PAGE_HEIGHT_PTS)),
        |frame| PageBandFrame::new(frame.top.max(content_top), frame.bottom),
    )
}

/// The frame of a visible box, or `None` when there is no box or its height is not a positive number.
fn usable_box_frame(visible_box: Option<(f32, f32, f32, f32)>) -> Option<PageBandFrame> {
    visible_box
        .map(|(_, bottom, _, top)| PageBandFrame::new(top, bottom))
        .filter(|frame| frame.height().is_finite() && frame.height() > 0.0)
}

/// The highest top edge of the finite text on a page, or negative infinity when it has none.
///
/// The fold starts below every coordinate. A start of zero would lift the top edge of a box
/// that lies wholly below zero to zero, and move the top margin band out of the box.
fn page_content_top(segments: &[SegmentData]) -> f32 {
    segments
        .iter()
        .map(|segment| segment.y + segment.height)
        .filter(|top| top.is_finite())
        .fold(f32::NEG_INFINITY, f32::max)
}

/// One frame per page, from one query of each page's visible box. Page heights derive
/// from these frames, so a height and a band cannot disagree about the page.
fn document_page_band_frames(
    native_document: Option<&xberg_native_pdf::PdfDocument>,
    all_page_segments: &[Vec<SegmentData>],
) -> Vec<PageBandFrame> {
    all_page_segments
        .iter()
        .enumerate()
        .map(|(page_index, segments)| {
            let visible_box = native_document.and_then(|document| document.get_page_visible_box(page_index).ok());
            page_band_frame(visible_box, page_content_top(segments))
        })
        .collect()
}

/// Mark each formula element whose text the native math rebuild wrote, while its sentinels still
/// show it: under `formula_model: vlm`, a formula the VLM does not answer keeps such TeX, where
/// one holding a text layer's glyphs turns back into a paragraph.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn mark_native_math_formulas(doc: &mut crate::types::internal::InternalDocument) {
    use crate::types::internal::{ElementKind, NATIVE_MATH_FORMULA_ATTRIBUTE};
    for element in &mut doc.elements {
        if element.kind == ElementKind::Formula
            && crate::pdf::native::math_latex::sentinels::contains_sentinel(&element.text)
        {
            element
                .attributes
                .get_or_insert_with(Default::default)
                .insert(NATIVE_MATH_FORMULA_ATTRIBUTE.to_string(), String::new());
        }
    }
}

#[cfg(all(test, feature = "formula-recognition", feature = "layout-detection"))]
mod native_math_formula_tests;

/// Document-wide heading and furniture policy, applied after page processing and before
/// layout projection. Keeping the passes together preserves their ordering: recovered
/// headings must be known before furniture is removed.
struct NativeParagraphFinalization<'a> {
    used_structure_tree: bool,
    outline_entries: &'a [PdfOutlineEntry],
    layout_hints: Option<&'a [Vec<LayoutHint>]>,
    page_band_frames: &'a [PageBandFrame],
    page_heights: &'a [f32],
    include_headers: bool,
    include_footers: bool,
    include_watermarks: bool,
    strip_repeating_text: bool,
    ocr_text: bool,
    bold_heading_body_font_size: Option<f32>,
}

/// A classifier-confirmed final footer removed from the native paragraph stream.
pub(crate) struct NativeFooterFolio {
    pub(crate) page: u32,
    pub(crate) text: String,
    pub(crate) bbox: crate::types::BoundingBox,
}

impl NativeFooterFolio {
    fn from_paragraph(page: u32, paragraph: &PdfParagraph) -> Option<Self> {
        let (left, bottom, right, top) = finite_paragraph_bbox(paragraph)?;
        Some(Self {
            page,
            text: paragraph_text_raw(paragraph).trim().to_owned(),
            bbox: crate::types::BoundingBox {
                x0: left.into(),
                y0: bottom.into(),
                x1: right.into(),
                y1: top.into(),
            },
        })
    }

    fn matches_paragraph(&self, paragraph: &PdfParagraph) -> bool {
        finite_paragraph_bbox(paragraph).is_some_and(|(left, bottom, right, top)| {
            [left, bottom, right, top].map(f64::from) == [self.bbox.x0, self.bbox.y0, self.bbox.x1, self.bbox.y1]
                && paragraph_text_raw(paragraph).trim() == self.text
        })
    }
}

fn is_marked_running_footer(paragraph: &PdfParagraph) -> bool {
    paragraph.is_page_furniture && paragraph.layout_class == Some(LayoutHintClass::PageFooter)
}

fn finalize_native_paragraphs(
    pages: &mut [Vec<PdfParagraph>],
    policy: NativeParagraphFinalization<'_>,
) -> Vec<NativeFooterFolio> {
    let NativeParagraphFinalization {
        used_structure_tree,
        outline_entries,
        layout_hints,
        page_band_frames,
        page_heights,
        include_headers,
        include_footers,
        include_watermarks,
        strip_repeating_text,
        ocr_text,
        bold_heading_body_font_size,
    } = policy;
    if !used_structure_tree {
        for (page_index, paragraphs) in pages.iter_mut().enumerate() {
            let page_hints = layout_hints.and_then(|pages| pages.get(page_index));
            if page_hints.is_none_or(Vec::is_empty) {
                super::paragraphs::reattach_chart_legend_markers(paragraphs);
            }
        }
    }

    if !used_structure_tree && outline_entries.is_empty() {
        refine_existing_font_heading_tiers(pages);
    }
    refine_heading_hierarchy(pages);
    demote_unnumbered_subsections(pages);
    demote_heading_runs(pages);
    split_colon_semicolon_run_in_lists(pages);

    let mark_running_lines = |pages: &mut [Vec<PdfParagraph>], running_footers: &mut Vec<NativeFooterFolio>| {
        if !used_structure_tree {
            let eligible_terminals: Vec<_> = if !ocr_text && !include_footers {
                pages
                    .iter()
                    .map(|page| {
                        page.last().is_some_and(|paragraph| {
                            !paragraph.is_page_furniture
                                && paragraph.layout_class.is_none()
                                && paragraph.heading_level.is_none()
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            };
            classify_running_margin_regions(pages, page_band_frames, include_headers, include_footers, layout_hints);
            for (page_index, (page, eligible)) in pages.iter().zip(eligible_terminals).enumerate() {
                if eligible && let Some(paragraph) = page.last().filter(|paragraph| is_marked_running_footer(paragraph))
                {
                    running_footers.extend(NativeFooterFolio::from_paragraph((page_index + 1) as u32, paragraph));
                }
            }
        }
        if strip_repeating_text {
            mark_cross_page_repeating_text(pages, page_band_frames, include_headers, include_footers);
            mark_cross_page_repeating_short_text(pages);
        }
    };
    let mut running_footers = Vec::new();
    // OCR text keeps its page numbers, so it has no number to separate. ~keep
    let marked_on_split_lines = !ocr_text
        && margin_folios::split_margin_folios(
            pages,
            page_band_frames,
            outline_entries,
            |pages| mark_running_lines(pages, &mut running_footers),
            |pages, removals| {
                mark_validated_page_numbers(pages, page_heights, include_headers, include_footers, |_, _| {});
                for (page_index, page) in pages.iter_mut().enumerate() {
                    retain_page_furniture_safely_with(page, |page, keep| removals.retain(page_index, page, keep));
                    // A header or footer layer that the caller did not ask for is not printed. ~keep
                    removals.retain(page_index, page, |paragraph| match paragraph.layout_class {
                        Some(LayoutHintClass::PageHeader) => include_headers,
                        Some(LayoutHintClass::PageFooter) => include_footers,
                        _ => true,
                    });
                }
            },
        );
    if !marked_on_split_lines {
        running_footers.clear();
        mark_running_lines(pages, &mut running_footers);
    }
    if !include_watermarks {
        mark_arxiv_noise(pages);
    }
    recover_headings_from_outline(pages, outline_entries);
    let mut folios = Vec::new();
    let mut running_footer_pages = vec![false; pages.len()];
    // A provisional split may have been joined again. Match the exact terminal
    // occurrence in the committed page before using it as sequence evidence. ~keep
    for folio in running_footers {
        let page_index = folio.page as usize - 1;
        running_footer_pages[page_index] |= pages[page_index]
            .last()
            .is_some_and(|paragraph| is_marked_running_footer(paragraph) && folio.matches_paragraph(paragraph));
    }
    if running_footer_pages.contains(&true) {
        use super::page_number::MarginBand;
        for (page_index, paragraph_index, band) in
            confirmed_page_numbers(pages, page_heights, true, false, &running_footer_pages)
        {
            if running_footer_pages[page_index]
                && band == MarginBand::Bottom
                && paragraph_index + 1 == pages[page_index].len()
            {
                folios.extend(NativeFooterFolio::from_paragraph(
                    (page_index + 1) as u32,
                    &pages[page_index][paragraph_index],
                ));
            }
        }
    }
    // Runs after heading recovery (so recovered headings are excluded) and
    // immediately before the deletion pass it feeds. It needs every page in
    // hand, which is why it cannot live in `process_single_page`. OCR text keeps its page
    // numbers (`page_number`'s module docs): the OCR heading pass is discarded unless every
    // character of its input survives, so deleting "Page 3 of 5" here threw away all of
    // nougat_005's headings. ~keep
    if !ocr_text {
        mark_validated_page_numbers(
            pages,
            page_heights,
            include_headers,
            include_footers,
            |page, paragraph| folios.extend(NativeFooterFolio::from_paragraph(page, paragraph)),
        );
    }
    for page in pages.iter_mut() {
        retain_page_furniture_safely(page);
    }
    // A page whose safety valve retained the folio already has its original text.
    folios.retain(|folio| {
        pages[folio.page as usize - 1]
            .iter()
            .all(|paragraph| !folio.matches_paragraph(paragraph))
    });
    if strip_repeating_text {
        deduplicate_paragraphs(pages);
    }
    compact_final_heading_hierarchy(pages);
    promote_repeated_body_size_bold_headings(pages, bold_heading_body_font_size);
    // Tagged and outline headings are the author's own, and OCR font sizes are estimates. After the bold pass,
    // which counts the headings the document has: demoted lines must not turn bold table cells into its only
    // headings. ~keep
    if !used_structure_tree && !ocr_text && outline_entries.is_empty() {
        demote_running_text_size_headings(pages, bold_heading_body_font_size);
    }
    if !used_structure_tree {
        level_numbered_headings_by_depth(pages);
        level_outline_enumerated_headings(pages, bold_heading_body_font_size);
    }
    folios
}

struct TablePageData {
    page_idx: usize,
    words: Vec<crate::pdf::table_reconstruct::HocrWord>,
    page_height: f32,
    hints: Vec<LayoutHint>,
}

/// Recognize prepared table pages, retaining heuristic fallbacks and model warnings.
#[cfg(feature = "layout-detection")]
fn recognize_native_table_pages(
    table_pages: &[TablePageData],
    config: &SegmentStructureConfig<'_>,
    loaders: TableModelLoaders,
    layout_tables: &mut Vec<crate::types::Table>,
    table_grid_sidecars: &mut Vec<super::table_grid::TableGridSidecar>,
    table_model_warning: &mut Option<crate::types::ProcessingWarning>,
) {
    let SegmentStructureConfig {
        table_model,
        acceleration,
        session_thread_budget,
        layout_images,
        layout_results,
        allow_single_column,
        cancel_token,
        ..
    } = *config;
    use crate::core::config::layout::TableModel;

    let use_model_inference = table_model != TableModel::Disabled;

    let slanet_variant = slanet_variant_for_table_model(table_model);
    let is_auto = table_model == TableModel::SlanetAuto;

    let model_name = match table_model {
        TableModel::Tatr => "TATR",
        TableModel::SlanetWired | TableModel::SlanetWireless | TableModel::SlanetPlus => "SLANeXT",
        TableModel::SlanetAuto => "SLANeXT (auto)",
        TableModel::Disabled => "disabled",
    };

    #[cfg(not(target_arch = "wasm32"))]
    let has_layout_rasters = layout_images.is_some_and(|images| !images.is_empty())
        && layout_results.is_some_and(|results| !results.is_empty());
    #[cfg(not(target_arch = "wasm32"))]
    let table_page_workers = if use_model_inference && has_layout_rasters {
        table_page_workers(
            table_pages.len(),
            session_thread_budget,
            table_model_pool_capacity(table_model),
        )
    } else {
        1
    };
    #[cfg(not(target_arch = "wasm32"))]
    let table_thread_budget = table_page_thread_budget(session_thread_budget, table_page_workers);
    #[cfg(target_arch = "wasm32")]
    let table_thread_budget = session_thread_budget;

    // The availability probe loads the model, so skip it when no page has a table to recognise.
    let has_table_model = if use_model_inference && !table_pages.is_empty() {
        let available = (loaders.available)(table_model, acceleration, table_thread_budget);

        if !available {
            *table_model_warning = Some(crate::layout::table_model_unavailable_warning(
                "pdf_tables",
                model_name,
                acceleration,
            ));
        }
        available
    } else {
        false
    };
    let heuristic_tables = |tp: &TablePageData| {
        super::regions::extract_tables_from_layout_hints(
            &tp.words,
            &tp.hints,
            tp.page_idx,
            tp.page_height,
            0.5,
            allow_single_column,
            false,
        )
    };

    if has_table_model {
        if let (Some(images @ [_, ..]), Some(results @ [_, ..])) = (layout_images, layout_results) {
            #[cfg(not(target_arch = "wasm32"))]
            let recognized_tables = {
                let recognize_page = |tp: &TablePageData,
                                      warning: &mut Option<crate::types::ProcessingWarning>|
                 -> super::table_grid::RecognizedNativeTables {
                    if let Some(variant) = slanet_variant {
                        let Some(mut slanet) = (loaders.slanet)(variant, acceleration, table_thread_budget) else {
                            tracing::warn!("SLANeXT model unavailable in worker thread");
                            warning.get_or_insert_with(|| table_model_load_failed_warning(model_name));
                            return heuristic_tables(tp).into();
                        };

                        if let (Some(page_image), Some(page_result)) =
                            (images.get(tp.page_idx), results.get(tp.page_idx))
                        {
                            let hints = &tp.hints;
                            let mut classifier_pair = if is_auto {
                                load_auto_table_models(loaders, acceleration, table_thread_budget, warning)
                            } else {
                                None
                            };
                            let classifier_arg = classifier_pair
                                .as_mut()
                                .map(|(classifier, alternate)| (&mut ***classifier, &mut ***alternate));
                            let slanet_tables = super::regions::recognize_tables_slanet(
                                page_image,
                                hints,
                                &tp.words,
                                page_result,
                                tp.page_height,
                                tp.page_idx,
                                &mut slanet,
                                classifier_arg,
                            );
                            if !slanet_tables.is_empty() {
                                return slanet_tables.into();
                            }
                        }

                        heuristic_tables(tp).into()
                    } else {
                        let Some(mut tatr) = (loaders.tatr)(acceleration, table_thread_budget) else {
                            tracing::warn!("TATR model unavailable in worker thread");
                            warning.get_or_insert_with(|| table_model_load_failed_warning(model_name));
                            return heuristic_tables(tp).into();
                        };

                        if let (Some(page_image), Some(page_result)) =
                            (images.get(tp.page_idx), results.get(tp.page_idx))
                        {
                            let hints = &tp.hints;
                            let tatr_tables = super::regions::recognize_tables_for_native_page(
                                page_image,
                                hints,
                                &tp.words,
                                page_result,
                                tp.page_height,
                                super::regions::NativeTatrRecognitionOptions {
                                    page_index: tp.page_idx,
                                    allow_single_column,
                                },
                                &mut tatr,
                            );
                            if !tatr_tables.tables.is_empty() {
                                return tatr_tables;
                            }
                        }

                        heuristic_tables(tp).into()
                    }
                };
                let (recognized_tables, page_warning) =
                    map_table_pages(table_pages, table_page_workers, cancel_token, |tp, warning| {
                        recognize_page(tp, warning)
                    });
                *table_model_warning = table_model_warning.take().or(page_warning);
                recognized_tables
            };
            #[cfg(target_arch = "wasm32")]
            let recognized_tables: Vec<super::table_grid::RecognizedNativeTables> = table_pages
                .iter()
                .map(|tp| {
                    if let (Some(page_image), Some(page_result)) = (images.get(tp.page_idx), results.get(tp.page_idx)) {
                        let hints = &tp.hints;
                        let Some(mut tatr) = (loaders.tatr)(acceleration, session_thread_budget) else {
                            table_model_warning.get_or_insert_with(|| table_model_load_failed_warning("TATR"));
                            return heuristic_tables(tp).into();
                        };
                        let tatr_tables = super::regions::recognize_tables_for_native_page(
                            page_image,
                            hints,
                            &tp.words,
                            page_result,
                            tp.page_height,
                            super::regions::NativeTatrRecognitionOptions {
                                page_index: tp.page_idx,
                                allow_single_column,
                            },
                            &mut tatr,
                        );
                        if !tatr_tables.tables.is_empty() {
                            return tatr_tables;
                        }
                        heuristic_tables(tp).into()
                    } else {
                        Default::default()
                    }
                })
                .collect();
            for recognized in recognized_tables {
                layout_tables.extend(recognized.tables);
                table_grid_sidecars.extend(recognized.grids);
            }
        } else {
            for tp in table_pages {
                if cancel_token.is_some_and(|t| t.is_cancelled()) {
                    tracing::debug!("native structure pipeline: cancelled during heuristic table extraction");
                    break;
                }
                layout_tables.extend(heuristic_tables(tp));
            }
        }
    } else {
        for tp in table_pages {
            if cancel_token.is_some_and(|t| t.is_cancelled()) {
                tracing::debug!("native structure pipeline: cancelled during heuristic table extraction");
                break;
            }
            layout_tables.extend(heuristic_tables(tp));
        }
    }
}

/// Prepare layout and geometric table candidates and recognize them in source order.
fn extract_native_layout_tables(
    all_page_segments: &[Vec<SegmentData>],
    page_heights: &[f32],
    config: &SegmentStructureConfig<'_>,
    #[cfg(feature = "layout-detection")] loaders: TableModelLoaders,
) -> NativeLayoutTables {
    let SegmentStructureConfig {
        layout_hints,
        cancel_token,
        allow_single_column,
        #[cfg(feature = "layout-detection")]
        layout_results,
        ..
    } = *config;
    let page_count = all_page_segments.len();
    let mut layout_tables: Vec<crate::types::Table> = Vec::new();
    #[cfg(feature = "layout-detection")]
    let mut table_grid_sidecars = Vec::new();
    #[cfg(feature = "layout-detection")]
    let mut table_model_warning = None;
    if let Some(hints_pages) = layout_hints {
        let mut table_pages: Vec<TablePageData> = Vec::new();
        // Geometric fallback (#1316): pages the ML detector left without any
        // Table region, but whose text geometry forms a column-aligned grid.
        // Reconstructed through the same guarded path as ML hints, below.
        let mut geometric_table_pages: Vec<(
            usize,
            Vec<crate::pdf::table_reconstruct::HocrWord>,
            f32,
            Vec<LayoutHint>,
        )> = Vec::new();

        #[allow(clippy::needless_range_loop)]
        for page_idx in 0..page_count {
            if cancel_token.is_some_and(|t| t.is_cancelled()) {
                tracing::debug!(page_idx, "native structure pipeline: cancelled during table page prep");
                break;
            }
            let Some(hints) = hints_pages.get(page_idx) else {
                continue;
            };
            #[cfg(feature = "layout-detection")]
            let (page_height, page_origin) = layout_results
                .and_then(|results| results.get(page_idx))
                .map_or((page_heights[page_idx], (0.0, 0.0)), |pr| {
                    (pr.page_height_pts, pr.page_origin_pts)
                });
            #[cfg(not(feature = "layout-detection"))]
            let (page_height, page_origin) = (page_heights[page_idx], (0.0_f32, 0.0_f32));
            // Words, hints and the page image all start at the MediaBox corner from here on. ~keep
            #[cfg(feature = "layout-detection")]
            let hints: Vec<LayoutHint> = hints
                .iter()
                .map(|hint| hint.translated((-page_origin.0, -page_origin.1)))
                .collect();
            #[cfg(not(feature = "layout-detection"))]
            let hints = hints.clone();
            let ml_table_hints: Vec<&LayoutHint> = hints
                .iter()
                .filter(|h| h.class_name == super::types::LayoutHintClass::Table)
                .collect();
            let has_table_hint = !ml_table_hints.is_empty();
            let segments = segments_in_page_frame(&all_page_segments[page_idx], page_origin);
            let words = crate::pdf::table_reconstruct::segments_to_words(&segments, page_height);
            if words.is_empty() {
                tracing::trace!(
                    page = page_idx,
                    "native layout table extraction: no words from segments, skipping"
                );
                continue;
            }
            // Run the geometric fallback per-region rather than per-page (#1321):
            // an ML `Table` hint elsewhere on the page must not suppress recovery
            // of a spatially separate borderless region, so both paths run
            // whenever a page has words, with the fallback excluding words
            // already claimed by an ML table hint.
            let synthetic = super::regions::detect_geometric_table_hints(&words, page_height, &ml_table_hints);
            if !synthetic.is_empty() {
                tracing::debug!(
                    page = page_idx,
                    regions = synthetic.len(),
                    has_table_hint,
                    "geometric table fallback: synthesized Table region(s) outside existing ML hints"
                );
                geometric_table_pages.push((page_idx, words.clone(), page_height, synthetic));
            }
            if has_table_hint {
                tracing::trace!(
                    page = page_idx,
                    word_count = words.len(),
                    page_height,
                    "native layout table extraction: page prepared"
                );
                table_pages.push(TablePageData {
                    page_idx,
                    words,
                    page_height,
                    hints,
                });
            }
        }

        #[cfg(feature = "layout-detection")]
        recognize_native_table_pages(
            &table_pages,
            config,
            loaders,
            &mut layout_tables,
            &mut table_grid_sidecars,
            &mut table_model_warning,
        );

        #[cfg(not(feature = "layout-detection"))]
        for tp in &table_pages {
            if cancel_token.is_some_and(|t| t.is_cancelled()) {
                tracing::debug!("native structure pipeline: cancelled during heuristic table extraction");
                break;
            }
            let hints = &tp.hints;
            layout_tables.extend(super::regions::extract_tables_from_layout_hints(
                &tp.words,
                hints,
                tp.page_idx,
                tp.page_height,
                0.5,
                allow_single_column,
                false,
            ));
        }

        // Geometric table fallback (#1316): reconstruct the synthesized regions
        // through the SAME guarded path (post_process_table, is_well_formed_table,
        // numeric-exemption prose gate, code-listing/single-cell-row guards). This
        // never runs the ML table models — it only recovers tables the detector
        // missed on otherwise Table-region-free pages.
        for (page_idx, words, page_height, synthetic_hints) in &geometric_table_pages {
            if cancel_token.is_some_and(|t| t.is_cancelled()) {
                tracing::debug!("native structure pipeline: cancelled during geometric table fallback");
                break;
            }
            let before = layout_tables.len();
            layout_tables.extend(super::regions::extract_tables_from_layout_hints(
                words,
                synthetic_hints,
                *page_idx,
                *page_height,
                0.5,
                allow_single_column,
                // Geometrically pre-vetted (row/column/gutter guards): skip the
                // downstream columnar-prose heuristic that mistakes a regular
                // key-value grid for wrapped prose (#1319).
                true,
            ));
            let recovered = layout_tables.len() - before;
            if recovered > 0 {
                tracing::debug!(
                    page = page_idx,
                    recovered,
                    "geometric table fallback: recovered table(s) the ML detector missed"
                );
            }
        }
    }

    tracing::debug!(
        layout_tables_found = layout_tables.len(),
        "native layout table extraction complete"
    );

    NativeLayoutTables {
        tables: layout_tables,
        #[cfg(feature = "layout-detection")]
        grid_sidecars: table_grid_sidecars,
        #[cfg(feature = "layout-detection")]
        model_warning: table_model_warning,
    }
}

struct NativeLayoutTables {
    tables: Vec<crate::types::Table>,
    #[cfg(feature = "layout-detection")]
    grid_sidecars: Vec<super::table_grid::TableGridSidecar>,
    #[cfg(feature = "layout-detection")]
    model_warning: Option<crate::types::ProcessingWarning>,
}

/// Resolve document-wide heading roles before table ownership removes segments.
fn native_heading_evidence(
    all_page_segments: &mut [Vec<SegmentData>],
    used_structure_tree: bool,
    k_clusters: usize,
) -> Result<(HeadingMap, Option<f32>, Option<f32>)> {
    let page_count = all_page_segments.len();
    let struct_tree_results: Vec<Option<Vec<PdfParagraph>>> = vec![None; page_count];
    let heuristic_pages: Vec<usize> = (0..page_count).collect();

    let evidence = if used_structure_tree {
        let mut heading_map = build_heading_map_from_assigned_roles(all_page_segments);
        if !suppress_all_heading_roles_when_sparse_and_untrusted(&mut heading_map, all_page_segments)
            && promote_untagged_document_title(&mut heading_map, all_page_segments)
        {
            demote_assigned_roles(all_page_segments);
        }
        let doc_body_font_size: Option<f32> = heading_map
            .iter()
            .find(|(_, level)| level.is_none())
            .map(|(size, _)| *size);
        tracing::debug!(
            heading_map_len = heading_map.len(),
            "native structure pipeline: heading map from structure tree"
        );
        (heading_map, doc_body_font_size, doc_body_font_size)
    } else {
        let (heading_map, _struct_tree_needs_classify) =
            build_heading_map(all_page_segments, &struct_tree_results, &heuristic_pages, k_clusters)?;
        let doc_body_font_size: Option<f32> = heading_map
            .iter()
            .find(|(_, level)| level.is_none())
            .map(|(size, _)| *size);
        let bold_heading_body_font_size =
            body_cluster_font_size(&heading_map, all_page_segments).or(doc_body_font_size);
        (heading_map, doc_body_font_size, bold_heading_body_font_size)
    };

    Ok(evidence)
}

struct NativeAssemblyInputs<'a> {
    all_page_paragraphs: Vec<Vec<PdfParagraph>>,
    isolated_labels: ahash::AHashMap<usize, upright_labels::IsolatedLabel>,
    native_pages: Option<Vec<crate::pdf::native::hierarchy::script_evidence::NativePageSegments>>,
    native_document: Option<&'a xberg_native_pdf::PdfDocument>,
    config: &'a SegmentStructureConfig<'a>,
    heading_map: &'a HeadingMap,
    emitted_tables: Vec<crate::types::Table>,
    table_members: ahash::AHashMap<usize, crate::pdf::native::table::source_members::CertifiedRuns>,
    closed_box_native: &'a [bool],
    witnesses: &'a TextRepairWitnesses,
    page_frames: Vec<Option<Option<f32>>>,
    page_band_frames: Vec<PageBandFrame>,
    page_count: usize,
    #[cfg(feature = "layout-detection")]
    table_grid_sidecars: Vec<super::table_grid::TableGridSidecar>,
    #[cfg(feature = "layout-detection")]
    table_model_warning: Option<crate::types::ProcessingWarning>,
}

/// Attach native evidence, reconcile tables and footnotes, and assemble the document.
fn assemble_native_structure(inputs: NativeAssemblyInputs<'_>) -> Result<crate::types::internal::InternalDocument> {
    let NativeAssemblyInputs {
        mut all_page_paragraphs,
        isolated_labels,
        native_pages,
        native_document,
        config,
        heading_map,
        emitted_tables,
        table_members,
        closed_box_native,
        witnesses,
        page_frames,
        page_band_frames,
        page_count,
        #[cfg(feature = "layout-detection")]
        table_grid_sidecars,
        #[cfg(feature = "layout-detection")]
        table_model_warning,
    } = inputs;
    let SegmentStructureConfig {
        tables,
        outline_entries,
        used_structure_tree,
        ocr_text,
        image_positions,
        images,
        inject_placeholders,
        layout_hints,
        include_headers,
        include_footers,
        include_footnotes,
        ..
    } = *config;
    let captions: Vec<_> = native_pages
        .iter()
        .flatten()
        .map(|page| page.captions.clone())
        .collect();
    #[cfg(feature = "formula-recognition")]
    let mut inline_math_glyphs = if ocr_text {
        Vec::new()
    } else {
        native_pages
            .as_ref()
            .into_iter()
            .flatten()
            .map(|page| page.inline_math_glyphs.clone())
            .collect::<Vec<_>>()
    };
    if let Some(native_pages) = native_pages {
        let preserve_prose_rows = page_count == 1
            && !used_structure_tree
            && outline_entries.is_empty()
            && emitted_tables.is_empty()
            && images.is_none_or(|images| images.is_empty())
            && layout_hints.is_none_or(|hints| hints.iter().all(Vec::is_empty));
        for (index, (paragraphs, page)) in all_page_paragraphs.iter_mut().zip(native_pages).enumerate() {
            script_evidence::associate_surviving_suffixes(paragraphs, &page);
            if let Some(label) = isolated_labels.get(&index) {
                label.preserve_role(paragraphs);
            }
            if preserve_prose_rows {
                prose_rows::preserve_certified_panel_rows(paragraphs, &page, &witnesses.hyphens);
            }
        }
    }

    super::assembly::reconcile_certified_table_paragraphs(
        &mut all_page_paragraphs,
        &emitted_tables,
        &table_members,
        &witnesses.hyphens,
        if inject_placeholders { image_positions } else { &[] },
    );

    if let Some(native_document) = native_document {
        for (page, paragraphs) in all_page_paragraphs.iter_mut().enumerate() {
            linked_footnote::classify(
                paragraphs,
                include_footnotes,
                || linked_footnote::page_separator(native_document, page),
                || native_document.bounded_page_image_placements(page),
                linked_footnote::PageRegions {
                    page_number: (page + 1) as u32,
                    tables: &emitted_tables,
                    hints: layout_hints
                        .and_then(|hints| hints.get(page))
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                },
                &witnesses.hyphens,
            );
        }
    }

    #[cfg(feature = "formula-recognition")]
    let inline_math_bounds: Vec<Vec<_>> = all_page_paragraphs
        .iter()
        .zip(inline_math_glyphs.drain(..))
        .map(|(paragraphs, glyphs)| {
            glyphs
                .iter()
                .filter_map(|glyph| {
                    let mut owners = paragraphs.iter().flat_map(|paragraph| {
                        paragraph
                            .lines
                            .iter()
                            .flat_map(|line| &line.segments)
                            .enumerate()
                            .filter(|(_, segment)| glyph.matches(segment))
                            .map(move |(index, _)| (paragraph, index))
                    });
                    let (owner, index) = owners.next()?;
                    if owners.next().is_some() {
                        return None;
                    }
                    let ((text, _), offset) =
                        super::assembly::extract_text_with_glyph_offset(owner, &witnesses.hyphens, Some(index));
                    let offset = offset?;
                    let bbox = owner.block_bbox?;
                    (paragraphs
                        .iter()
                        .filter(|paragraph| paragraph.block_bbox == Some(bbox))
                        .count()
                        == 1)
                        .then_some((bbox, text, offset))
                })
                .collect()
        })
        .collect();

    #[cfg(feature = "formula-recognition")]
    tracing::trace!(target: "xberg::pdf::cmsy", matched = inline_math_bounds.iter().map(Vec::len).sum::<usize>(), "paragraph offsets recovered");

    super::display_math::split_display_formulas(&mut all_page_paragraphs);
    label_furniture_by_page_half(&mut all_page_paragraphs, &page_band_frames);
    let total_paragraphs: usize = all_page_paragraphs.iter().map(|p| p.len()).sum();
    tracing::debug!(
        total_paragraphs,
        heading_map_len = heading_map.len(),
        "native structure pipeline: paragraph extraction complete, assembling document"
    );

    let effective_image_positions = if inject_placeholders { image_positions } else { &[] };
    let closed_box_emitted = crate::pdf::native::table::closed_box::mask(&emitted_tables, tables, closed_box_native);
    let mut doc = crate::pdf::structure::assembly::assemble_internal_document_with_inline_math(
        all_page_paragraphs,
        &emitted_tables,
        &closed_box_emitted,
        images,
        effective_image_positions,
        &witnesses.hyphens,
        !ocr_text,
        &page_frames,
        &captions,
    );
    #[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
    mark_native_math_formulas(&mut doc);
    crate::pdf::native::math_latex::sentinels::strip_document(&mut doc);
    #[cfg(feature = "formula-recognition")]
    for element in &mut doc.elements {
        let bounds = element
            .page
            .and_then(|page| page.checked_sub(1))
            .and_then(|page| inline_math_bounds.get(page as usize));
        if !matches!(element.kind, crate::types::internal::ElementKind::Paragraph) {
            continue;
        }
        let Some((bounds, bbox)) = bounds.zip(element.bbox) else {
            continue;
        };
        let candidates: Vec<_> = bounds
            .iter()
            .filter_map(|((left, bottom, right, top), text, offset)| {
                ([*left, *bottom, *right, *top].map(f64::from) == [bbox.x0, bbox.y0, bbox.x1, bbox.y1])
                    .then(|| glyph_offset_in_element(text, *offset, &element.text))
                    .flatten()
            })
            .collect();
        super::assembly::annotate_native_volume_limit(&mut element.text, &mut element.annotations, candidates);
    }
    #[cfg(feature = "layout-detection")]
    {
        super::table_grid::attach_table_grids(&mut doc, &table_grid_sidecars).map_err(|error| {
            crate::pdf::error::PdfError::ExtractionFailed(format!(
                "Failed to retain recognized table geometry: {error}"
            ))
        })?;
        doc.processing_warnings.extend(table_model_warning);
    }

    for elem in &mut doc.elements {
        let retain_furniture = match elem.layer {
            crate::types::ContentLayer::Header => include_headers,
            crate::types::ContentLayer::Footer => include_footers,
            _ => false,
        };
        if retain_furniture {
            // ~keep Retained furniture keeps its semantic layer; opt it into text rendering without relabeling it as body.
            elem.attributes.get_or_insert_with(ahash::AHashMap::new).insert(
                crate::types::internal::RETAINED_FURNITURE_RENDER_ATTRIBUTE.to_owned(),
                "true".to_owned(),
            );
        }
        if elem.text.is_empty() {
            continue;
        }
        normalize_element_text(elem, ocr_text);
    }

    tracing::debug!(
        elements = doc.elements.len(),
        "native structure pipeline: assembly complete"
    );

    Ok(doc)
}

/// Shared evidence and policy for processing native pages.
struct NativePageContext<'a> {
    #[cfg(feature = "layout-detection")]
    native_document: Option<&'a xberg_native_pdf::PdfDocument>,
    config: &'a SegmentStructureConfig<'a>,
    #[cfg(feature = "layout-detection")]
    page_band_frames: &'a [PageBandFrame],
    heading_map: &'a HeadingMap,
    doc_body_font_size: Option<f32>,
    witnesses: &'a TextRepairWitnesses,
    extracted_table_bboxes_by_page: &'a ahash::AHashMap<usize, Vec<TableCoverage>>,
    #[cfg(feature = "layout-detection")]
    validations_by_page: &'a ahash::AHashMap<usize, Vec<super::regions::layout_validation::RegionValidation>>,
}

/// Process each native page after table ownership and layout validation are established.
fn process_native_pages(
    all_page_segments: &mut [Vec<SegmentData>],
    context: NativePageContext<'_>,
) -> Result<ProcessedNativePages> {
    let NativePageContext {
        #[cfg(feature = "layout-detection")]
        native_document,
        config,
        #[cfg(feature = "layout-detection")]
        page_band_frames,
        heading_map,
        doc_body_font_size,
        witnesses,
        extracted_table_bboxes_by_page,
        #[cfg(feature = "layout-detection")]
        validations_by_page,
    } = context;
    let SegmentStructureConfig {
        #[cfg(feature = "layout-detection")]
        used_structure_tree,
        include_headers,
        include_footers,
        include_footnotes,
        #[cfg(feature = "layout-detection")]
        layout_hints,
        cancel_token,
        #[cfg(feature = "layout-detection")]
        layout_results,
        ..
    } = *config;
    let page_count = all_page_segments.len();
    let page_frames: Vec<Option<Option<f32>>> = all_page_segments
        .iter()
        .map(|segments| {
            (!segments.is_empty()).then(|| {
                crate::pdf::hierarchy::majority_rotation(segments.iter().map(|segment| segment.rotation_degrees))
            })
        })
        .collect();
    let printed_in_tables: Vec<ahash::AHashMap<String, usize>> = all_page_segments
        .iter()
        .enumerate()
        .map(|(page, segments)| {
            let tables = extracted_table_bboxes_by_page.get(&page);
            tables.map_or_else(Default::default, |tables| words_printed_in_tables(segments, tables))
        })
        .collect();
    let page_inputs: Vec<PageInput> = (0..page_count)
        .map(|i| {
            let heuristic_segments = std::mem::take(&mut all_page_segments[i]);
            PageInput {
                page_index: i,
                struct_paragraphs: None,
                heuristic_segments,
                // Native paragraphs are fully refined without layout semantic
                // annotations. Geometry is projected after semantic refinement.
                page_hints: None,
                table_bboxes: extracted_table_bboxes_by_page.get(&i).cloned().unwrap_or_default(),
                preserve_native_semantics: true,
                use_layout_reading_order: false,
                #[cfg(feature = "layout-detection")]
                hint_validations: validations_by_page.get(&i).cloned().unwrap_or_default(),
                #[cfg(feature = "layout-detection")]
                page_width_pts: layout_results
                    .and_then(|results| results.get(i))
                    .map(|result| result.page_width_pts),
                #[cfg(feature = "layout-detection")]
                isolated_folio_frame: layout_results
                    .filter(|_| page_count == 1 && !used_structure_tree)
                    .and_then(|results| results.first())
                    .and_then(|layout| {
                        // The page box when it is usable, so that the top and the bottom of the frame come
                        // from the same box. The layout height is the media height and stands in when the
                        // document has no usable box for the page.
                        let box_is_usable = native_document
                            .and_then(|document| usable_box_frame(document.get_page_visible_box(i).ok()))
                            .is_some();
                        if box_is_usable {
                            page_band_frames.get(i).copied()
                        } else {
                            let bottom = layout.page_origin_pts.1;
                            Some(PageBandFrame::new(bottom + layout.page_height_pts, bottom))
                        }
                    }),
                #[cfg(not(feature = "layout-detection"))]
                isolated_folio_frame: None,
                needs_classify: false,
                // Measured per page in `process_page`, off this sequential pass. ~keep
                paragraph_gap_ys: Vec::new(),
                include_headers,
                include_footers,
                include_footnotes,
            }
        })
        .collect();

    if cancel_token.is_some_and(|t| t.is_cancelled()) {
        return Err(crate::pdf::error::PdfError::TextExtractionFailed(
            "extraction cancelled".to_string(),
        ));
    }

    #[cfg(not(target_arch = "wasm32"))]
    let worker_context = crate::core::worker_context::WorkerContext::capture();
    let process_page = |mut input: PageInput| {
        let page_work = || {
            // Measured on the unfiltered segments, as before the table filter moved above it. ~keep
            input.paragraph_gap_ys = compute_paragraph_gap_ys(&input.heuristic_segments);
            let cut_row_starts = table_cut_row_starts(&input.heuristic_segments, &input.table_bboxes);
            #[cfg(not(feature = "layout-detection"))]
            let projection = ();
            // The projection reads the segments the page keeps, so the table filter runs once, here,
            // and `process_single_page_with_folio` finds no table left to filter by. ~keep
            #[cfg(feature = "layout-detection")]
            let projection = {
                input.heuristic_segments =
                    filter_segments_by_table_bboxes(std::mem::take(&mut input.heuristic_segments), &input.table_bboxes);
                input.table_bboxes.clear();
                layout_hints
                    .and_then(|pages| pages.get(input.page_index))
                    .and_then(|hints| {
                        native_layout_projection(
                            &input.heuristic_segments,
                            hints,
                            &input.hint_validations,
                            input.page_width_pts,
                        )
                    })
            };
            let mut accepted_folio = None;
            let mut paragraphs =
                process_single_page_with_folio(input, heading_map, doc_body_font_size, witnesses, &mut accepted_folio);
            split_at_table_cut_rows(&mut paragraphs, &cut_row_starts);
            (paragraphs, accepted_folio, projection)
        };
        // wasm32 runs the pages on the calling thread, which already has both. ~keep
        #[cfg(not(target_arch = "wasm32"))]
        {
            worker_context.run(page_work)
        }
        #[cfg(target_arch = "wasm32")]
        {
            page_work()
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    let processed_pages: Vec<_> = if cancel_token.is_some_and(|token| token.time_limit_reached()) {
        // A stopped OCR run can still have abandoned page draws holding every shared Rayon worker.
        // Building the finished pages must not wait on that pool, or the grace period expires
        // before the partial result is returned (GH#4968).
        page_inputs.into_iter().map(process_page).collect()
    } else {
        page_inputs.into_par_iter().map(process_page).fork_safe_collect()
    };
    #[cfg(target_arch = "wasm32")]
    let processed_pages: Vec<_> = page_inputs.into_iter().map(process_page).collect();
    let mut all_page_paragraphs = Vec::with_capacity(processed_pages.len());
    #[cfg(feature = "layout-detection")]
    let mut accepted_folios = Vec::with_capacity(processed_pages.len());
    #[cfg(feature = "layout-detection")]
    let mut native_layout_projections = Vec::with_capacity(processed_pages.len());
    for processed in processed_pages {
        all_page_paragraphs.push(processed.0);
        #[cfg(feature = "layout-detection")]
        {
            accepted_folios.push(processed.1);
            native_layout_projections.push(processed.2);
        }
    }

    Ok(ProcessedNativePages {
        all_page_paragraphs,
        page_frames,
        printed_in_tables,
        #[cfg(feature = "layout-detection")]
        accepted_folios,
        #[cfg(feature = "layout-detection")]
        native_layout_projections,
    })
}

struct ProcessedNativePages {
    all_page_paragraphs: Vec<Vec<PdfParagraph>>,
    page_frames: Vec<Option<Option<f32>>>,
    printed_in_tables: Vec<ahash::AHashMap<String, usize>>,
    #[cfg(feature = "layout-detection")]
    accepted_folios: Vec<Option<FolioBounds>>,
    #[cfg(feature = "layout-detection")]
    native_layout_projections: Vec<Option<NativeLayoutProjection>>,
}

fn build_document_structure_with_native(
    mut all_page_segments: Vec<Vec<SegmentData>>,
    native_pages: Option<Vec<crate::pdf::native::hierarchy::script_evidence::NativePageSegments>>,
    native_document: Option<&xberg_native_pdf::PdfDocument>,
    native_tables: NativeTableInputs<'_>,
    config: SegmentStructureConfig<'_>,
    #[cfg(feature = "layout-detection")] loaders: TableModelLoaders,
) -> Result<(crate::types::internal::InternalDocument, Vec<NativeFooterFolio>)> {
    let NativeTableInputs {
        sources: table_sources,
        ruled_count: ruled_table_count,
        complete: complete_table_mask,
        closed_box: closed_box_native,
        schemas,
    } = native_tables;
    let SegmentStructureConfig {
        k_clusters,
        tables,
        outline_entries,
        strip_repeating_text,
        include_headers,
        include_footers,
        include_watermarks,
        used_structure_tree,
        ocr_text,
        layout_hints,
        #[cfg(feature = "layout-detection")]
        layout_images,
        #[cfg(feature = "layout-detection")]
        layout_results,
        #[cfg(feature = "layout-detection")]
        table_overlap_preference,
        #[cfg(feature = "layout-detection")]
        split_at_formula_regions,
        ..
    } = config;
    let page_count = all_page_segments.len();
    tracing::debug!(
        page_count,
        used_structure_tree,
        "native structure pipeline: starting from pre-extracted segments"
    );

    let isolated_labels = if native_pages.is_some()
        && !ocr_text
        && !used_structure_tree
        && outline_entries.is_empty()
        && layout_hints.is_none_or(|hints| hints.iter().all(Vec::is_empty))
    {
        all_page_segments
            .iter()
            .enumerate()
            .filter_map(|(index, segments)| {
                upright_labels::IsolatedLabel::capture(segments).map(|label| (index, label))
            })
            .collect()
    } else {
        ahash::AHashMap::new()
    };

    let (heading_map, doc_body_font_size, bold_heading_body_font_size) =
        native_heading_evidence(&mut all_page_segments, used_structure_tree, k_clusters)?;

    let page_band_frames = document_page_band_frames(native_document, &all_page_segments);
    let page_heights: Vec<f32> = page_band_frames.iter().map(|frame| frame.height()).collect();

    let NativeLayoutTables {
        tables: mut layout_tables,
        #[cfg(feature = "layout-detection")]
            grid_sidecars: mut table_grid_sidecars,
        #[cfg(feature = "layout-detection")]
            model_warning: table_model_warning,
    } = extract_native_layout_tables(
        &all_page_segments,
        &page_heights,
        &config,
        #[cfg(feature = "layout-detection")]
        loaders,
    );

    #[cfg(feature = "layout-detection")]
    let overlap_preference = table_overlap_preference;
    #[cfg(not(feature = "layout-detection"))]
    let overlap_preference = crate::core::config::layout::TableOverlapPreference::Content;
    #[cfg(feature = "layout-detection")]
    finish_layout_tables(
        &mut layout_tables,
        &mut table_grid_sidecars,
        &page_heights,
        layout_results,
    );
    #[cfg(not(feature = "layout-detection"))]
    drop_letterhead_tables(&mut layout_tables, &page_heights, |_| false);

    let stitched_native_tables =
        stitch_fragmented_tables(tables, &all_page_segments, ruled_table_count, complete_table_mask);
    let mut emitted_tables = emit_tables(
        stitched_native_tables,
        layout_tables,
        overlap_preference,
        &all_page_segments,
    );

    // Source-owned children must replace the aggregate before table coverage suppresses prose. ~keep
    for table in &mut emitted_tables {
        crate::pdf::native::math_latex::sentinels::strip_table(table);
    }
    if crate::pdf::native::table::repeated_schema_header::apply_splits(schemas, &mut emitted_tables, true) {
        assign_deterministic_table_ids(&mut emitted_tables);
    }

    let table_members =
        crate::pdf::native::table::source_members::project(&all_page_segments, table_sources, &emitted_tables);
    for (&table_index, members) in &table_members {
        if members.redistributed.is_empty() {
            continue;
        }
        if let Some(segments) = emitted_tables[table_index]
            .page_number
            .checked_sub(1)
            .and_then(|index| all_page_segments.get_mut(index as usize))
        {
            let keys: ahash::AHashSet<_> = members.redistributed.iter().collect();
            segments.retain(|segment| {
                !keys.contains(segment as &dyn crate::pdf::native::hierarchy::script_evidence::SegmentIdentity)
            });
        }
    }
    let extracted_table_bboxes_by_page = table_bboxes_by_page(&emitted_tables);
    tracing::debug!(
        native_tables = tables.len(),
        emitted_tables = emitted_tables.len(),
        pages_with_bboxes = extracted_table_bboxes_by_page.len(),
        "native table bbox suppression map built"
    );

    #[cfg(feature = "layout-detection")]
    let validations_by_page: ahash::AHashMap<usize, Vec<super::regions::layout_validation::RegionValidation>> = {
        let mut map = ahash::AHashMap::new();
        if let (Some(images), Some(results), Some(hints_pages)) = (layout_images, layout_results, layout_hints) {
            for page_idx in 0..page_count {
                if let (Some(img), Some(res), Some(hints)) =
                    (images.get(page_idx), results.get(page_idx), hints_pages.get(page_idx))
                {
                    let hints: Vec<LayoutHint> = hints
                        .iter()
                        .map(|hint| hint.translated((-res.page_origin_pts.0, -res.page_origin_pts.1)))
                        .collect();
                    let validations = super::regions::layout_validation::validate_page_regions(img, &hints, res);
                    if validations.contains(&super::regions::layout_validation::RegionValidation::Empty) {
                        tracing::debug!(
                            page = page_idx,
                            empty_count = validations
                                .iter()
                                .filter(|v| **v == super::regions::layout_validation::RegionValidation::Empty)
                                .count(),
                            "native layout validation: found empty regions"
                        );
                    }
                    map.insert(page_idx, validations);
                }
            }
        }
        map
    };
    let witnesses = TextRepairWitnesses {
        hyphens: collect_hyphen_witnesses(&all_page_segments),
        words: collect_word_witnesses(&all_page_segments),
        ocr_text,
    };
    let ProcessedNativePages {
        mut all_page_paragraphs,
        page_frames,
        printed_in_tables,
        #[cfg(feature = "layout-detection")]
        accepted_folios,
        #[cfg(feature = "layout-detection")]
        native_layout_projections,
    } = process_native_pages(
        &mut all_page_segments,
        NativePageContext {
            #[cfg(feature = "layout-detection")]
            native_document,
            config: &config,
            #[cfg(feature = "layout-detection")]
            page_band_frames: &page_band_frames,
            heading_map: &heading_map,
            doc_body_font_size,
            witnesses: &witnesses,
            extracted_table_bboxes_by_page: &extracted_table_bboxes_by_page,
            #[cfg(feature = "layout-detection")]
            validations_by_page: &validations_by_page,
        },
    )?;

    let folios = finalize_native_paragraphs(
        &mut all_page_paragraphs,
        NativeParagraphFinalization {
            used_structure_tree,
            outline_entries,
            layout_hints,
            page_band_frames: &page_band_frames,
            page_heights: &page_heights,
            include_headers,
            include_footers,
            include_watermarks,
            strip_repeating_text,
            ocr_text,
            bold_heading_body_font_size,
        },
    );
    #[cfg(feature = "layout-detection")]
    for ((page, projection), accepted_folio) in all_page_paragraphs
        .iter_mut()
        .zip(native_layout_projections)
        .zip(accepted_folios)
    {
        let Some(projection) = projection else {
            continue;
        };
        assign_native_paragraph_layout(page, &projection.groups, &projection.group_bounds);
        annotate_native_layout_classes(page, &projection.classification_hints, accepted_folio);
        if split_at_formula_regions {
            split_display_formula_paragraphs(page, &projection.classification_hints, accepted_folio);
        }
    }
    // Spill cleanup runs after deferred annotation so layout-only captions,
    // footnotes, and furniture retain their semantic provenance.
    suppress_table_dominant_paragraph_spill(&mut all_page_paragraphs, &emitted_tables, &printed_in_tables);
    // Native semantic roles are finalized in source order before the
    // independent layout geometry projection controls final reading order.
    reorder_pages_by_layout_region(&mut all_page_paragraphs);
    // After layout projection, which addresses paragraphs by position; this pass folds some. ~keep
    super::references::mark_author_year_bibliography_entries(&mut all_page_paragraphs);
    assemble_native_structure(NativeAssemblyInputs {
        all_page_paragraphs,
        isolated_labels,
        native_pages,
        native_document,
        config: &config,
        heading_map: &heading_map,
        emitted_tables,
        table_members,
        closed_box_native,
        witnesses: &witnesses,
        page_frames,
        page_band_frames,
        page_count,
        #[cfg(feature = "layout-detection")]
        table_grid_sidecars,
        #[cfg(feature = "layout-detection")]
        table_model_warning,
    })
    .map(|document| (document, folios))
}

/// `offset` into a paragraph's assembled source `text`, moved onto `element_text`: the same
/// text after assembly resolved its formula sentinels, into `$` delimiters for prose or to
/// nothing elsewhere.
#[cfg(feature = "formula-recognition")]
fn glyph_offset_in_element(text: &str, offset: usize, element_text: &str) -> Option<usize> {
    use crate::pdf::native::math_latex::sentinels;
    if !sentinels::contains_sentinel(text) {
        return (text == element_text).then_some(offset);
    }
    [true, false].into_iter().find_map(|delimit| {
        let resolved = sentinels::resolve(text, delimit);
        (resolved.text == element_text).then(|| resolved.remap(offset))
    })
}

fn normalize_element_text(elem: &mut crate::types::internal::InternalElement, ocr_text: bool) {
    finalize_element_hyphens(elem);
    if elem.annotations.is_empty() {
        normalize_unannotated_element_text(elem, ocr_text);
    } else {
        normalize_annotated_element_text(elem, ocr_text);
    }
}

/// Map U+2010/U+2011 to ASCII `-` in one assembled element, moving its annotations with the
/// text and keeping its Markdown plain-text projection in step. The one place assembled text
/// loses its Unicode hyphens: dehyphenation and segment repair need to see them until here.
/// An image element carries its OCR result verbatim.
pub(super) fn finalize_element_hyphens(elem: &mut crate::types::internal::InternalElement) {
    if matches!(elem.kind, crate::types::internal::ElementKind::Image { .. }) {
        return;
    }
    let repaired = finalize_hyphens_mapped(&elem.text, !elem.annotations.is_empty());
    remap_repaired_annotations(&mut elem.annotations, &repaired.replacements);
    if let Cow::Owned(finalized) = repaired.text {
        elem.text = finalized;
    }
    if let Some(plain) = elem
        .attributes
        .as_mut()
        .and_then(|attributes| attributes.get_mut(crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE))
        && plain.contains(['\u{2010}', '\u{2011}'])
    {
        *plain = finalize_hyphens(plain).into_owned();
    }
}

fn normalize_annotated_element_text(elem: &mut crate::types::internal::InternalElement, ocr_text: bool) {
    for step in 0..2 {
        let repaired = match step {
            0 => expand_ligatures_mapped(&elem.text, true, ocr_text),
            _ => normalize_unicode_text_mapped(&elem.text, true),
        };
        remap_repaired_annotations(&mut elem.annotations, &repaired.replacements);
        if let Cow::Owned(normalized) = repaired.text {
            elem.text = normalized;
        }
    }
    trim_style_annotations(elem);
}

/// Put each colour and font annotation of an element back on its first and last letter. The repair
/// of the text moves the ends of an annotation by the size of each replacement, and an end can then
/// fall inside a run of white space.
pub(crate) fn trim_style_annotations(elem: &mut crate::types::internal::InternalElement) {
    let text = elem.text.as_str();
    elem.annotations.retain_mut(|annotation| {
        !super::assembly::is_style_kind(&annotation.kind) || super::assembly::trim_to_text(text, annotation)
    });
}

fn normalize_unannotated_element_text(elem: &mut crate::types::internal::InternalElement, ocr_text: bool) {
    let expanded = expand_ligatures(&elem.text, ocr_text);
    if let Cow::Owned(normalized) = normalize_unicode_text(&expanded) {
        elem.text = normalized;
    } else if let Cow::Owned(normalized) = expanded {
        elem.text = normalized;
    }
}

enum AnnotationBoundary {
    Start,
    End,
}

fn remap_repaired_annotations(annotations: &mut Vec<crate::types::TextAnnotation>, replacements: &[TextReplacement]) {
    if replacements.is_empty() {
        return;
    }
    annotations.retain_mut(|annotation| {
        annotation.start = u32::try_from(repaired_annotation_boundary(
            annotation.start as usize,
            replacements,
            AnnotationBoundary::Start,
        ))
        .unwrap_or(u32::MAX);
        annotation.end = u32::try_from(repaired_annotation_boundary(
            annotation.end as usize,
            replacements,
            AnnotationBoundary::End,
        ))
        .unwrap_or(u32::MAX);
        annotation.start < annotation.end
    });
}

fn repaired_annotation_boundary(
    offset: usize,
    replacements: &[TextReplacement],
    boundary: AnnotationBoundary,
) -> usize {
    let preceding = replacements.partition_point(|replacement| replacement.before.start < offset);
    let Some(replacement) = preceding.checked_sub(1).map(|index| &replacements[index]) else {
        return offset;
    };
    if offset < replacement.before.end {
        // ~keep Ranges inside a replaced glyph cover its complete expansion; a space absorbed from OCR text maps to an empty range.
        return match boundary {
            AnnotationBoundary::Start => replacement.after.start,
            AnnotationBoundary::End => replacement.after.end,
        };
    }
    replacement.after.end.saturating_add(offset - replacement.before.end)
}

#[cfg(test)]
mod annotation_text_repair_tests;

/// Clear `is_page_furniture` on paragraphs whose `layout_class` was set to
/// `PageHeader`, `PageFooter`, or `Footnote` by the layout model, when the
/// caller has opted in to keeping those regions via `include_headers` /
/// `include_footers` / `include_footnotes`.
///
/// This must run **before** `retain_page_furniture_safely`, which physically
/// removes furniture paragraphs via `.retain()`. Un-marking here ensures that
/// user-opted-in header/footer/footnote paragraphs survive that pass.
pub(crate) fn un_mark_layout_furniture_per_config(
    paragraphs: &mut [PdfParagraph],
    include_headers: bool,
    include_footers: bool,
    include_footnotes: bool,
) {
    if !include_headers && !include_footers && !include_footnotes {
        return;
    }
    for para in paragraphs.iter_mut() {
        if !para.is_page_furniture {
            continue;
        }
        match para.layout_class {
            Some(super::types::LayoutHintClass::PageHeader) if include_headers => {
                para.is_page_furniture = false;
            }
            Some(super::types::LayoutHintClass::PageFooter) if include_footers => {
                para.is_page_furniture = false;
            }
            Some(super::types::LayoutHintClass::Footnote) if include_footnotes => {
                para.is_page_furniture = false;
            }
            _ => {}
        }
    }
}

const FOOTNOTE_MARKER_MAX_CHARS: usize = 3;
const FOOTNOTE_MARKER_MAX_FONT_RATIO: f32 = 0.8;
const FOOTNOTE_MARKER_MAX_GAP_EM: f32 = 0.5;
const FOOTNOTE_MARKER_MIN_VERTICAL_OVERLAP_RATIO: f32 = 0.8;
const FOOTNOTE_MARKER_MIN_RISE_EM: f32 = 0.1;
const FOOTNOTE_RUN_MIN_LENGTH: usize = 3;
const FOOTNOTE_RUN_MAX_FONT_DELTA: f32 = 0.5;
const FOOTNOTE_RUN_MAX_LEFT_DELTA_EM: f32 = 0.5;
const FOOTNOTE_RUN_MAX_VERTICAL_GAP_EM: f32 = 0.5;
const FOOTNOTE_RUN_MAX_GAP_SPREAD_EM: f32 = 0.25;

/// Rejoin a small raised footnote marker that was split from its body.
///
/// Standalone numeric markers are initially classified as page numbers. Only
/// strong same-line geometry can override that classification, so genuine page
/// numbers and numbered list items remain untouched.
fn merge_spatial_footnote_markers(paragraphs: &mut Vec<PdfParagraph>) {
    let mut merged_pairs = vec![false; paragraphs.len()];
    let mut index = 0;
    while index + 1 < paragraphs.len() {
        if !is_spatial_footnote_pair(&paragraphs[index], &paragraphs[index + 1]) {
            index += 1;
            continue;
        }

        let marker = paragraphs.remove(index);
        merged_pairs.remove(index);
        let body = &mut paragraphs[index];
        let mut lines = marker.lines;
        lines.append(&mut body.lines);
        body.lines = lines;
        body.text.clear();
        body.block_bbox = marker.block_bbox.zip(body.block_bbox).map(|(marker_bbox, body_bbox)| {
            (
                marker_bbox.0.min(body_bbox.0),
                marker_bbox.1.min(body_bbox.1),
                marker_bbox.2.max(body_bbox.2),
                marker_bbox.3.max(body_bbox.3),
            )
        });
        body.word_count = PdfParagraph::compute_word_count("", &body.lines);
        body.is_page_furniture = false;
        merged_pairs[index] = true;
        index += 1;
    }
    merge_consecutive_spatial_footnotes(paragraphs, &mut merged_pairs);
}

fn spatial_footnote_number(paragraph: &PdfParagraph) -> Option<u32> {
    if paragraph.lines.len() < 2 || paragraph.heading_level.is_some() || paragraph.is_list_item {
        return None;
    }
    let marker = paragraph.lines.first()?.segments.first()?;
    if marker.font_size > paragraph.dominant_font_size * FOOTNOTE_MARKER_MAX_FONT_RATIO {
        return None;
    }
    marker.text.trim().parse().ok()
}

fn spatial_footnote_gap(upper: &PdfParagraph, lower: &PdfParagraph) -> Option<f32> {
    let (_, upper_bottom, _, _) = upper.block_bbox?;
    let (_, _, _, lower_top) = lower.block_bbox?;
    Some(upper_bottom - lower_top)
}

fn spatial_footnotes_are_adjacent(upper: &PdfParagraph, lower: &PdfParagraph) -> bool {
    let Some(upper_number) = spatial_footnote_number(upper) else {
        return false;
    };
    let Some(lower_number) = spatial_footnote_number(lower) else {
        return false;
    };
    let Some((upper_left, _, _, _)) = upper.block_bbox else {
        return false;
    };
    let Some((lower_left, _, _, _)) = lower.block_bbox else {
        return false;
    };
    let Some(gap) = spatial_footnote_gap(upper, lower) else {
        return false;
    };
    upper_number.checked_add(1) == Some(lower_number)
        && upper.layout_region_path == lower.layout_region_path
        && (upper.dominant_font_size - lower.dominant_font_size).abs() < FOOTNOTE_RUN_MAX_FONT_DELTA
        && (upper_left - lower_left).abs() <= upper.dominant_font_size * FOOTNOTE_RUN_MAX_LEFT_DELTA_EM
        && gap >= 0.0
        && gap <= upper.dominant_font_size * FOOTNOTE_RUN_MAX_VERTICAL_GAP_EM
}

fn spatial_footnote_run_is_regular(run: &[PdfParagraph]) -> bool {
    if run.len() < FOOTNOTE_RUN_MIN_LENGTH
        || !run
            .windows(2)
            .all(|pair| spatial_footnotes_are_adjacent(&pair[0], &pair[1]))
    {
        return false;
    }
    let gaps = run
        .windows(2)
        .filter_map(|pair| spatial_footnote_gap(&pair[0], &pair[1]))
        .collect::<Vec<_>>();
    let minimum = gaps.iter().copied().fold(f32::INFINITY, f32::min);
    let maximum = gaps.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    maximum - minimum <= run[0].dominant_font_size * FOOTNOTE_RUN_MAX_GAP_SPREAD_EM
}

fn merge_spatial_footnote_run(run: Vec<PdfParagraph>) -> PdfParagraph {
    let mut iter = run.into_iter();
    let mut merged = iter.next().expect("footnote run is non-empty");
    for mut paragraph in iter {
        merged.lines.append(&mut paragraph.lines);
        merged.block_bbox = merged.block_bbox.zip(paragraph.block_bbox).map(|(left, right)| {
            (
                left.0.min(right.0),
                left.1.min(right.1),
                left.2.max(right.2),
                left.3.max(right.3),
            )
        });
    }
    merged.text.clear();
    merged.word_count = PdfParagraph::compute_word_count("", &merged.lines);
    merged
}

fn merge_consecutive_spatial_footnotes(paragraphs: &mut Vec<PdfParagraph>, merged_pairs: &mut Vec<bool>) {
    let mut start = 0;
    while start + FOOTNOTE_RUN_MIN_LENGTH <= paragraphs.len() {
        let minimum_end = start + FOOTNOTE_RUN_MIN_LENGTH;
        if !merged_pairs[start..minimum_end].iter().all(|merged| *merged)
            || !spatial_footnote_run_is_regular(&paragraphs[start..minimum_end])
        {
            start += 1;
            continue;
        }

        let mut end = minimum_end;
        while end < paragraphs.len() && merged_pairs[end] && spatial_footnote_run_is_regular(&paragraphs[start..=end]) {
            end += 1;
        }

        let merged = merge_spatial_footnote_run(paragraphs.drain(start..end).collect());
        paragraphs.insert(start, merged);
        merged_pairs.drain(start..end);
        merged_pairs.insert(start, false);
        start += 1;
    }
}

fn is_spatial_footnote_pair(marker: &PdfParagraph, body: &PdfParagraph) -> bool {
    if !marker.is_page_furniture
        || body.is_page_furniture
        || body.heading_level.is_some()
        || body.is_list_item
        || body.is_code_block
        || body.is_formula
        || body.caption_for.is_some()
        || marker.layout_region_path != body.layout_region_path
        || !is_compact_footnote_marker(&paragraph_text_raw(marker))
    {
        return false;
    }

    let Some((marker_left, marker_bottom, marker_right, marker_top)) = marker.block_bbox else {
        return false;
    };
    let Some((body_left, body_bottom, _, body_top)) = body.block_bbox else {
        return false;
    };
    let marker_height = marker_top - marker_bottom;
    let body_height = body_top - body_bottom;
    let overlap = marker_top.min(body_top) - marker_bottom.max(body_bottom);
    let minimum_height = marker_height.min(body_height);
    let horizontal_gap = body_left - marker_right;

    marker_left < body_left
        && horizontal_gap >= 0.0
        && horizontal_gap <= body.dominant_font_size * FOOTNOTE_MARKER_MAX_GAP_EM
        && marker.dominant_font_size <= body.dominant_font_size * FOOTNOTE_MARKER_MAX_FONT_RATIO
        && marker_bottom - body_bottom >= body.dominant_font_size * FOOTNOTE_MARKER_MIN_RISE_EM
        && minimum_height > 0.0
        && overlap >= minimum_height * FOOTNOTE_MARKER_MIN_VERTICAL_OVERLAP_RATIO
}

fn is_compact_footnote_marker(text: &str) -> bool {
    let marker = text.trim();
    let char_count = marker.chars().count();
    char_count > 0
        && char_count <= FOOTNOTE_MARKER_MAX_CHARS
        && (marker.chars().all(|character| character.is_ascii_digit())
            || marker
                .chars()
                .all(|character| matches!(character, '*' | '†' | '‡' | '§')))
}

/// Maximum word count for a paragraph to be considered a page-number candidate.
///
/// The longest conventional form ("Chapter 2 — Page 14 of 30") is eight tokens;
/// ten leaves headroom without admitting prose.
const MAX_PAGE_NUMBER_WORD_COUNT: usize = 10;

/// Page width assumed when a document yields no usable paragraph geometry.
///
/// US Letter portrait, matching the 792pt height fallback used for `page_heights`.
pub(super) const FALLBACK_PAGE_WIDTH_PTS: f32 = 612.0;

/// Page height assumed when `page_heights` carries no entry for a page index.
pub(super) const FALLBACK_PAGE_HEIGHT_PTS: f32 = 792.0;

/// Mark confirmed running page numbers as furniture (GH#1411).
///
/// This replaces a context-free string test that matched any short numeric or
/// Roman-looking token anywhere on the page, including table cells, list
/// markers, footnote references and stray capitals. Because furniture under 80
/// alphanumeric characters is physically deleted by `retain_page_furniture_safely`,
/// that test caused silent content loss.
///
/// Three independent signals must agree before anything is marked:
///
/// 1. **Shape** — `classify_page_number_text` recognizes the token. Shape alone
///    is never sufficient; it only makes a paragraph a candidate.
/// 2. **Position** — the paragraph's vertical centre falls in the top or bottom
///    margin band. Body-band candidates are observed (they are counter-evidence
///    for the sequence) but are never deletable.
/// 3. **Cross-page sequence** — `PageNumberSequence` has seen every page before
///    any deletion decision is taken, so a single isolated match can never be
///    removed. Deletion requires `confidence_at` to reach `DELETION_THRESHOLD`.
///
/// Where confidence falls short the text is kept. Retaining an occasional page
/// number is far cheaper than silently dropping a table cell.
///
/// # Relationship to the layout model
///
/// Layout hints **inform, never override**, and this heuristic **stands down**
/// wherever the layout model has an opinion:
///
/// - `layout_class == None` — the layout model did not run, or produced no
///   class for this paragraph. Geometry plus cross-page sequence decide here.
/// - `layout_class == Some(PageHeader | PageFooter)` — the layout path already
///   owns this paragraph. It is marked furniture by `apply_layout_overrides` and
///   then selectively un-marked by `un_mark_layout_furniture_per_config`
///   according to `include_headers` / `include_footers`. Re-marking it here
///   would silently override that user configuration.
/// - `layout_class == Some(_other_)` — a positive body-content classification
///   from the model, which counts as evidence against deletion.
///
/// The single consequence of this rule is `layout_class_permits_page_number_deletion`.
fn mark_validated_page_numbers(
    all_pages: &mut [Vec<PdfParagraph>],
    page_heights: &[f32],
    include_headers: bool,
    include_footers: bool,
    mut record_footer: impl FnMut(u32, &PdfParagraph),
) {
    use super::page_number::MarginBand;

    let confirmed = confirmed_page_numbers(all_pages, page_heights, include_headers, include_footers, &[]);
    for &(page_index, paragraph_index, band) in &confirmed {
        let page = &mut all_pages[page_index];
        let terminal_footer = band == MarginBand::Bottom && paragraph_index + 1 == page.len();
        let paragraph = &mut page[paragraph_index];
        paragraph.is_page_furniture = true;
        if terminal_footer {
            record_footer((page_index + 1) as u32, paragraph);
        }
    }

    tracing::debug!(
        pages = all_pages.len(),
        confirmed = confirmed.len(),
        "page-number furniture confirmed by position and cross-page sequence"
    );
}

fn confirmed_page_numbers(
    all_pages: &[Vec<PdfParagraph>],
    page_heights: &[f32],
    include_headers: bool,
    include_footers: bool,
    running_footer_pages: &[bool],
) -> Vec<(usize, usize, super::page_number::MarginBand)> {
    use super::page_number::{MarginBand, PageNumberSequence, margin_band};

    let page_width = document_content_width(all_pages);
    let mut sequence = PageNumberSequence::new();
    // (page index, paragraph index, y ratio, x ratio) for every observed candidate.
    let mut observations: Vec<(usize, usize, f32, f32)> = Vec::new();

    // Pass 1: observe every candidate on every page. No deletion decision is
    // taken here — the sequence is not usable until it has seen all pages.
    for (page_index, page) in all_pages.iter().enumerate() {
        let page_height = page_heights
            .get(page_index)
            .copied()
            .unwrap_or(FALLBACK_PAGE_HEIGHT_PTS);
        for (paragraph_index, paragraph) in page.iter().enumerate() {
            let running_footer =
                paragraph_index + 1 == page.len() && running_footer_pages.get(page_index) == Some(&true);
            let Some((y_ratio, x_ratio, candidate)) =
                page_number_observation(paragraph, page_height, page_width, running_footer)
            else {
                continue;
            };
            sequence.observe(page_index, margin_band(y_ratio), x_ratio, &candidate);
            observations.push((page_index, paragraph_index, y_ratio, x_ratio));
        }
    }

    // Pass 2: confirm. Every page has now been observed.
    observations
        .into_iter()
        .filter_map(|(page_index, paragraph_index, y_ratio, x_ratio)| {
            let band = margin_band(y_ratio);
            // ~keep Geometric page numbers have a known region, unlike unpositioned tagged PageNumber artifacts.
            let preserve_region = match band {
                MarginBand::Top => include_headers,
                MarginBand::Bottom => include_footers,
                MarginBand::Body => true,
            };
            (!preserve_region
                && sequence.confidence_at(page_index, band, x_ratio) >= PageNumberSequence::DELETION_THRESHOLD)
                .then_some((page_index, paragraph_index, band))
        })
        .collect()
}

/// Whether the layout model's opinion permits the page-number heuristic to act.
///
/// See the "Relationship to the layout model" section on
/// `mark_validated_page_numbers`: any layout class at all — header, footer, or
/// body content — takes precedence, so this heuristic only acts where the model
/// is silent.
fn layout_class_permits_page_number_deletion(paragraph: &PdfParagraph) -> bool {
    paragraph.layout_class.is_none()
}

/// Build a page-number observation for one paragraph.
///
/// Returns `(y_ratio, x_ratio, candidate)`, where `y_ratio` is 0.0 at the top of
/// the page and 1.0 at the bottom. `None` when the paragraph is not a candidate
/// or carries no usable geometry — either way it is never deletable.
fn page_number_observation(
    paragraph: &PdfParagraph,
    page_height: f32,
    page_width: f32,
    running_footer: bool,
) -> Option<(f32, f32, super::page_number::PageNumberCandidate)> {
    if paragraph.heading_level.is_some()
        || paragraph.is_list_item
        || paragraph.is_code_block
        || (paragraph.is_page_furniture && !running_footer)
        || reads_vertically(paragraph)
        || paragraph.word_count > MAX_PAGE_NUMBER_WORD_COUNT
    {
        return None;
    }
    if !running_footer && !layout_class_permits_page_number_deletion(paragraph) {
        return None;
    }
    let text = paragraph_text_raw(paragraph);
    let candidate = super::page_number::classify_page_number_text(text.trim())?;
    let (y_ratio, x_ratio) = paragraph_position_ratios(paragraph, page_height, page_width)?;
    Some((y_ratio, x_ratio, candidate))
}

/// Normalized position of a paragraph's centre within its page.
///
/// Returns `(y_ratio, x_ratio)` with `y_ratio` 0.0 at the top of the page and
/// 1.0 at the bottom — PDF space measures y upward from the page bottom, so the
/// vertical axis is inverted here to match the band API.
fn paragraph_position_ratios(paragraph: &PdfParagraph, page_height: f32, page_width: f32) -> Option<(f32, f32)> {
    if !page_height.is_finite() || page_height <= 0.0 || !page_width.is_finite() || page_width <= 0.0 {
        return None;
    }
    let (left, bottom, right, top) = finite_paragraph_bbox(paragraph)?;
    let centre_y = (bottom + top) * 0.5;
    let centre_x = (left + right) * 0.5;
    let y_ratio = (1.0 - centre_y / page_height).clamp(0.0, 1.0);
    let x_ratio = (centre_x / page_width).clamp(0.0, 1.0);
    Some((y_ratio, x_ratio))
}

/// `paragraph_geometry_bbox` restricted to fully finite boxes.
///
/// A paragraph assembled from degenerate font metrics can carry NaN or infinite
/// bounds; normalizing those would produce a meaningless position ratio, so such
/// paragraphs are treated as having no geometry and are therefore never deletable.
fn finite_paragraph_bbox(paragraph: &PdfParagraph) -> Option<(f32, f32, f32, f32)> {
    let bbox = paragraph_geometry_bbox(paragraph)?;
    let (left, bottom, right, top) = bbox;
    (left.is_finite() && bottom.is_finite() && right.is_finite() && top.is_finite()).then_some(bbox)
}

const RUNNING_MARGIN_MIN_PAGES: usize = 3;
/// A margin line is running furniture only when it also sits in the margin of at least this
/// share (numerator over denominator) of the pages that hold text, dense or sparse. A page
/// carries the line when it is a one-line paragraph there, or the first or last line of a longer
/// paragraph, because a short page can join the line to the text below it. A line on a quarter of
/// the pages is a section label.
const RUNNING_MARGIN_SHARE_NUMERATOR: usize = 1;
const RUNNING_MARGIN_SHARE_DENOMINATOR: usize = 2;
const RUNNING_MARGIN_BODY_CHARS: usize = 80;
const RUNNING_MARGIN_MAX_WORDS: usize = 20;

/// Which margin band a paragraph's box sits in: `Some(true)` for the top band a running
/// header occupies, `Some(false)` for the bottom footer band, `None` for body text.
///
/// The classifier and the cross-page repetition marker both read this band, so they cannot
/// disagree about which lines are headers and footers.
pub(super) fn running_margin_band(paragraph: &PdfParagraph, frame: PageBandFrame) -> Option<bool> {
    let (_, bottom, _, top) = finite_paragraph_bbox(paragraph)?;
    margin_band_of_extent(bottom, top, frame)
}

/// [`running_margin_band`] for a vertical extent that is not a paragraph: the band of the rows
/// `bottom..top` in the same space as `frame`.
pub(crate) fn margin_band_of_extent(bottom: f32, top: f32, frame: PageBandFrame) -> Option<bool> {
    if bottom >= frame.top_band_edge() {
        Some(true)
    } else if top <= frame.bottom_band_edge() {
        Some(false)
    } else {
        None
    }
}

/// Which margin band the extent `bottom..top` reaches into: `Some(true)` when any of it lies in
/// the top band, `Some(false)` when any of it lies in the bottom band, `None` when it lies in the
/// body between them.
///
/// The cross-page repeated-text filter uses this one test both to count a paragraph as a margin
/// line and to decide whether `include_headers` or `include_footers` keeps it, so a line
/// straddling a band edge is never removed as one band while failing the keep decision for the
/// same band.
pub(crate) fn margin_band_reached_by_extent(bottom: f32, top: f32, frame: PageBandFrame) -> Option<bool> {
    if top > frame.top_band_edge() {
        Some(true)
    } else if bottom < frame.bottom_band_edge() {
        Some(false)
    } else {
        None
    }
}

pub(super) fn running_margin_key(
    paragraph: &PdfParagraph,
    frame: PageBandFrame,
    hints: Option<&[LayoutHint]>,
) -> Option<(String, bool)> {
    if paragraph.layout_class.is_some()
        || (paragraph.heading_level.is_some() && !is_letterless_section_label(paragraph_text_raw(paragraph).trim()))
        || paragraph.is_list_item
        || paragraph.is_formula
        || paragraph.is_code_block
        || paragraph.lines.len() != 1
        || reads_vertically(paragraph)
        || paragraph.word_count > RUNNING_MARGIN_MAX_WORDS
    {
        return None;
    }
    let header = running_margin_band(paragraph, frame)?;
    let text = paragraph_text_whitespace_collapsed(paragraph);
    if text.is_empty() || has_deferred_layout_class(paragraph, hints) {
        return None;
    }
    // A section label is its number, and `is_section_title_of_page` decides which labels are
    // running lines, so every number in it is masked. ~keep
    let key = if is_letterless_section_label(&text) {
        super::margin_figures::mask_all_numbers(&text)
    } else {
        super::margin_figures::margin_line(&text, false).key
    };
    Some((key, header))
}

fn has_deferred_layout_class(paragraph: &PdfParagraph, hints: Option<&[LayoutHint]>) -> bool {
    #[cfg(feature = "layout-detection")]
    {
        let Some(hints) = hints.filter(|hints| !hints.is_empty()) else {
            return false;
        };
        let hints = regular_layout_hints(hints);
        let mut probe = paragraph.clone();
        // ~keep Model annotation is deferred until after semantic refinement; consult the same matcher before any removal.
        super::layout_classify::annotate_layout_classes(std::slice::from_mut(&mut probe), &hints, 0.5, 0.2);
        probe.layout_class.is_some()
    }
    #[cfg(not(feature = "layout-detection"))]
    {
        let _ = (paragraph, hints);
        false
    }
}

// An extracted interior page can retain a folio and running title without any
// neighboring pages to establish repetition. Require a separate upright folio,
// an italic title on its baseline, and substantial prose below the same margin. ~keep
fn classify_isolated_folio_header(page: &mut [PdfParagraph], frame: PageBandFrame) -> Option<FolioBounds> {
    let Some((header, rest)) = page.split_first_mut() else {
        tracing::trace!(target: "xberg::pdf::structure::folio_header", reason = "empty_page", "rejected isolated folio header");
        return None;
    };
    if header.heading_level.is_some()
        || header.is_list_item
        || header.is_formula
        || header.is_code_block
        || !matches!(header.layout_class, None | Some(LayoutHintClass::Text))
        || !(3..=RUNNING_MARGIN_MAX_WORDS).contains(&header.word_count)
    {
        tracing::trace!(target: "xberg::pdf::structure::folio_header", reason = "paragraph_role_or_word_count", heading = ?header.heading_level, class = ?header.layout_class, words = header.word_count, list = header.is_list_item, formula = header.is_formula, code = header.is_code_block, "rejected isolated folio header");
        return None;
    }
    let Some(bounds @ (left, bottom, _, _)) = rendering_artifact_bbox(header) else {
        tracing::trace!(target: "xberg::pdf::structure::folio_header", reason = "invalid_paragraph_geometry", "rejected isolated folio header");
        return None;
    };
    let height = frame.height();
    if !height.is_finite() || height <= 0.0 || bottom < frame.top_band_edge() || reads_vertically(header) {
        tracing::trace!(target: "xberg::pdf::structure::folio_header", reason = "margin_or_rotation", bottom, height, vertical = reads_vertically(header), "rejected isolated folio header");
        return None;
    }
    let mut segments = header
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .filter(|segment| !segment.text.trim().is_empty())
        .peekable();
    let Some(folio) = segments.next() else {
        tracing::trace!(target: "xberg::pdf::structure::folio_header", reason = "missing_folio", "rejected isolated folio header");
        return None;
    };
    let digits = folio.text.trim();
    if folio.is_italic
        || !(3..=5).contains(&digits.len())
        || !digits.bytes().all(|digit| digit.is_ascii_digit())
        || segments
            .peek()
            .is_none_or(|first| first.x - (folio.x + folio.width) < folio.font_size)
        || !segments.all(|segment| segment.is_italic && (segment.baseline_y - folio.baseline_y).abs() <= 1.0)
    {
        tracing::trace!(target: "xberg::pdf::structure::folio_header", reason = "folio_or_title_shape", "rejected isolated folio header");
        return None;
    }
    let title = paragraph_text_whitespace_collapsed(header);
    let (_, byline) = title.split_once(' ')?;
    if !byline
        .split_once(" and ")
        .is_some_and(|(left, right)| initialed_running_author(left) && initialed_running_author(right))
    {
        return None;
    }
    let has_body_below = rest.iter().any(|body| {
        body.heading_level.is_none()
            && paragraph_alphanum_len(body) >= RUNNING_MARGIN_BODY_CHARS
            && rendering_artifact_bbox(body).is_some_and(|(body_left, _, _, body_top)| {
                let gap = bottom - body_top;
                (left - body_left).abs() <= folio.font_size && gap >= folio.font_size && gap <= 4.0 * folio.font_size
            })
    });
    tracing::trace!(
        target: "xberg::pdf::structure::folio_header",
        has_body_below,
        "isolated folio header body evidence"
    );
    if has_body_below {
        header.layout_class = Some(LayoutHintClass::PageHeader);
    }
    has_body_below.then_some(bounds)
}

// An abbreviated author pair supplies evidence independent of the folio geometry:
// a numbered entry with an arbitrary italic title can have the same positions. ~keep
fn initialed_running_author(text: &str) -> bool {
    let Some((initials, surname)) = text.rsplit_once(' ') else {
        return false;
    };
    surname.starts_with(char::is_uppercase)
        && surname.chars().count() >= 2
        && surname.chars().all(|c| c.is_alphabetic() || matches!(c, '-' | '\''))
        && (1..=3).contains(&initials.split_whitespace().count())
        && initials.split_whitespace().all(|word| {
            let bytes = word.as_bytes();
            bytes.len() == 2 && bytes[0].is_ascii_uppercase() && bytes[1] == b'.'
        })
}

/// Margin-line keys of a page, and whether the page carries substantive body text.
///
/// A body paragraph that starts just under the running header belongs to one merged
/// block reaching the bottom of the page, so its box is not *entirely* inside the
/// inner band; requiring that excluded every page of an A4 document whose text began
/// 80pt below the edge (GH#3650). Any paragraph outside both margin bands is body
/// text instead, whatever its height.
fn running_page_keys(
    page: &[PdfParagraph],
    frame: PageBandFrame,
    hints: Option<&[LayoutHint]>,
) -> (ahash::AHashSet<(String, bool)>, bool) {
    let body_chars: usize = page
        .iter()
        .filter(|paragraph| {
            finite_paragraph_bbox(paragraph).is_some() && running_margin_band(paragraph, frame).is_none()
        })
        .map(paragraph_alphanum_len)
        .sum();
    let keys = page
        .iter()
        .filter_map(|paragraph| running_margin_key(paragraph, frame, hints))
        .collect();
    (keys, body_chars >= RUNNING_MARGIN_BODY_CHARS)
}

/// Whether a paragraph reaches into a margin band, so that one of its lines can sit there.
fn reaches_margin_band(paragraph: &PdfParagraph, frame: PageBandFrame) -> bool {
    finite_paragraph_bbox(paragraph)
        .is_some_and(|(_, bottom, _, top)| top >= frame.top_band_edge() || bottom <= frame.bottom_band_edge())
}

/// `line` as a paragraph of its own, so the margin key reads that line and nothing else.
fn edge_line_paragraph(paragraph: &PdfParagraph, line: &PdfLine) -> PdfParagraph {
    PdfParagraph {
        text: String::new(),
        lines: vec![line.clone()],
        dominant_font_size: paragraph.dominant_font_size,
        heading_level: paragraph.heading_level,
        is_bold: paragraph.is_bold,
        is_list_item: paragraph.is_list_item,
        is_code_block: paragraph.is_code_block,
        is_formula: paragraph.is_formula,
        is_page_furniture: paragraph.is_page_furniture,
        layout_class: paragraph.layout_class,
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: paragraph.caption_for,
        block_bbox: None,
        word_count: PdfParagraph::compute_word_count("", std::slice::from_ref(line)),
    }
}

/// The margin lines a page carries: its one-line margin paragraphs (`line_keys`) and the first or
/// last line of every longer paragraph that is a margin line. The paragraph grouper joins a top
/// line to the first form line below it on a short page, and that page still carries the line.
fn running_page_carrier_keys(
    page: &[PdfParagraph],
    frame: PageBandFrame,
    hints: Option<&[LayoutHint]>,
    line_keys: &ahash::AHashSet<(String, bool)>,
) -> ahash::AHashSet<(String, bool)> {
    let mut carriers = line_keys.clone();
    for paragraph in page
        .iter()
        .filter(|paragraph| paragraph.lines.len() > 1 && reaches_margin_band(paragraph, frame))
    {
        for line in [paragraph.lines.first(), paragraph.lines.last()].into_iter().flatten() {
            if let Some(key) = running_margin_key(&edge_line_paragraph(paragraph, line), frame, hints) {
                carriers.insert(key);
            }
        }
    }
    carriers
}

/// Adds the figures each margin line of a page hides from its key, under that key.
fn record_running_margin_figures(
    page_index: usize,
    page: &[PdfParagraph],
    frame: PageBandFrame,
    hints: Option<&[LayoutHint]>,
    figures: &mut RunningMarginFigures,
) {
    let mut record = |paragraph: &PdfParagraph| {
        if let Some(key) = running_margin_key(paragraph, frame, hints) {
            let text = paragraph_text_whitespace_collapsed(paragraph);
            if is_letterless_section_label(&text) {
                return;
            }
            let hidden = super::margin_figures::margin_line(&text, false).figures;
            if !hidden.is_empty() {
                figures
                    .entry(key)
                    .or_default()
                    .entry(page_index)
                    .or_default()
                    .extend(hidden);
            }
        }
    };
    for paragraph in page {
        if paragraph.lines.len() <= 1 {
            record(paragraph);
        } else if reaches_margin_band(paragraph, frame) {
            for line in [paragraph.lines.first(), paragraph.lines.last()].into_iter().flatten() {
                record(&edge_line_paragraph(paragraph, line));
            }
        }
    }
}

type RunningMarginFigures = ahash::AHashMap<(String, bool), std::collections::BTreeMap<usize, Vec<u128>>>;

/// A letterless section label (`§ 2.1`) with a heading level in the top margin band.
fn is_head_section_label(paragraph: &PdfParagraph, frame: PageBandFrame) -> bool {
    paragraph.heading_level.is_some()
        && running_margin_band(paragraph, frame) == Some(true)
        && is_letterless_section_label(paragraph_text_raw(paragraph).trim())
}

/// The section labels that head two pages or more. Only such a label can be a running head, and
/// the caller drops it only when its head also stands on every body page. A label that heads
/// one page is the title of its section, whatever repeats elsewhere in the document.
fn repeated_head_section_labels(
    pages: &[Vec<PdfParagraph>],
    frame_of: &dyn Fn(usize) -> PageBandFrame,
) -> ahash::AHashSet<String> {
    let mut seen = ahash::AHashSet::<String>::new();
    let mut repeated = ahash::AHashSet::<String>::new();
    for (page_index, page) in pages.iter().enumerate() {
        let frame = frame_of(page_index);
        let labels: ahash::AHashSet<String> = page
            .iter()
            .filter(|paragraph| is_head_section_label(paragraph, frame))
            .map(paragraph_text_whitespace_collapsed)
            .collect();
        for label in labels {
            if !seen.insert(label.clone()) {
                repeated.insert(label);
            }
        }
    }
    repeated
}

/// The letterless section labels in the body of a page, between its margin bands.
fn body_section_labels(page: &[PdfParagraph], frame: PageBandFrame) -> ahash::AHashSet<String> {
    page.iter()
        .filter(|paragraph| {
            finite_paragraph_bbox(paragraph).is_some() && running_margin_band(paragraph, frame).is_none()
        })
        .filter(|paragraph| is_letterless_section_label(paragraph_text_raw(paragraph).trim()))
        .map(paragraph_text_whitespace_collapsed)
        .collect()
}

/// Whether a top-margin section label is a section title: no other page repeats it in its head,
/// and the page does not repeat it in its body. Dropping it as a running head would lose its
/// words; a label that the body repeats loses none. `body_labels` holds the page's
/// [`body_section_labels`], built on the first call for the page.
fn is_section_title_of_page(
    paragraph: &PdfParagraph,
    page: &[PdfParagraph],
    frame: PageBandFrame,
    repeated_labels: &ahash::AHashSet<String>,
    body_labels: &mut Option<ahash::AHashSet<String>>,
) -> bool {
    if !is_head_section_label(paragraph, frame) {
        return false;
    }
    let label = paragraph_text_whitespace_collapsed(paragraph);
    !repeated_labels.contains(&label)
        && !body_labels
            .get_or_insert_with(|| body_section_labels(page, frame))
            .contains(&label)
}

fn classify_running_margin_regions(
    pages: &mut [Vec<PdfParagraph>],
    frames: &[PageBandFrame],
    include_headers: bool,
    include_footers: bool,
    layout_hints: Option<&[Vec<LayoutHint>]>,
) {
    if pages.len() < RUNNING_MARGIN_MIN_PAGES {
        return;
    }
    // Pages with body text that carry the key, and every page with text that carries it.
    let mut occurrences = ahash::AHashMap::<(String, bool), usize>::new();
    let mut text_page_occurrences = ahash::AHashMap::<(String, bool), usize>::new();
    let mut body_pages = 0usize;
    let mut text_pages = 0usize;
    let mut figures = RunningMarginFigures::new();
    for (page_index, page) in pages.iter().enumerate() {
        let frame = frames
            .get(page_index)
            .copied()
            .unwrap_or_else(|| PageBandFrame::from_height(FALLBACK_PAGE_HEIGHT_PTS));
        let hints = layout_hints.and_then(|pages| pages.get(page_index)).map(Vec::as_slice);
        // One-line keys count toward the body-page total on pages with body text. Carrier keys
        // count toward the share of text pages on every page with text. A sparse page that holds
        // text without the line lowers that share and can stop the classification.
        let (keys, has_body_text) = running_page_keys(page, frame, hints);
        record_running_margin_figures(page_index, page, frame, hints, &mut figures);
        if page.iter().any(|paragraph| paragraph_alphanum_len(paragraph) > 0) {
            text_pages += 1;
            for key in running_page_carrier_keys(page, frame, hints, &keys) {
                *text_page_occurrences.entry(key).or_default() += 1;
            }
        }
        if has_body_text {
            body_pages += 1;
            for key in keys {
                *occurrences.entry(key).or_default() += 1;
            }
        }
    }
    if body_pages < RUNNING_MARGIN_MIN_PAGES {
        return;
    }
    let frame_of = |page_index: usize| {
        frames
            .get(page_index)
            .copied()
            .unwrap_or_else(|| PageBandFrame::from_height(FALLBACK_PAGE_HEIGHT_PTS))
    };
    let repeated_labels = repeated_head_section_labels(pages, &frame_of);
    // ~keep Require the same short margin text on every page with substantive body text,
    // ~keep and on a share of all pages with text, whether those pages are dense or sparse.
    for (page_index, page) in pages.iter_mut().enumerate() {
        let frame = frame_of(page_index);
        let hints = layout_hints.and_then(|pages| pages.get(page_index)).map(Vec::as_slice);
        let view: &[PdfParagraph] = page;
        let mut body_labels = None;
        let running_lines: Vec<(usize, bool)> = view
            .iter()
            .enumerate()
            .filter_map(|(index, paragraph)| {
                let key = running_margin_key(paragraph, frame, hints)?;
                let on_every_page = occurrences.get(&key).copied() == Some(body_pages)
                    && figures
                        .get(&key)
                        .is_none_or(super::margin_figures::figures_follow_pages)
                    && text_page_occurrences.get(&key).copied().unwrap_or(0) * RUNNING_MARGIN_SHARE_DENOMINATOR
                        >= text_pages * RUNNING_MARGIN_SHARE_NUMERATOR;
                let is_title = on_every_page
                    && is_section_title_of_page(paragraph, view, frame, &repeated_labels, &mut body_labels);
                (on_every_page && !is_title).then_some((index, key.1))
            })
            .collect();
        for (index, header) in running_lines {
            let paragraph = &mut page[index];
            // ~keep A letterless section label that repeats on every page is a running line, not a heading.
            paragraph.heading_level = None;
            paragraph.layout_class = Some(if header {
                LayoutHintClass::PageHeader
            } else {
                LayoutHintClass::PageFooter
            });
            paragraph.is_page_furniture = if header { !include_headers } else { !include_footers };
        }
    }
}

/// Widest right edge across the whole document, used to normalize horizontal
/// position.
///
/// A document-wide value rather than a per-page one: `PageNumberSequence`
/// compares horizontal positions *across* pages, so the normalizer must be the
/// same on every page or a stable footer slot would read as drifting.
fn document_content_width(all_pages: &[Vec<PdfParagraph>]) -> f32 {
    let widest = all_pages
        .iter()
        .flatten()
        .filter_map(finite_paragraph_bbox)
        .map(|(_, _, right, _)| right)
        .filter(|right| *right > 0.0)
        .fold(0.0_f32, f32::max);
    if widest > 0.0 { widest } else { FALLBACK_PAGE_WIDTH_PTS }
}

/// Apply the structure pipeline's cross-page repeating-text policy to pages that
/// were already classified by another source, such as OCR layout detection.
///
/// No table data is available here, so same-page table-backed duplicates are
/// preserved. Consecutive rendering artifacts still require coincident valid
/// geometry; unpositioned OCR text is never collapsed by that pass. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn strip_repeating_text_from_pages(
    pages: &mut [Vec<PdfParagraph>],
    page_heights: &[f32],
    include_headers: bool,
    include_footers: bool,
) {
    // OCR pages carry no layout hints here, so the repetition pass is the only source
    // of running-header/footer semantics. Their geometry is page-relative, so each
    // band frame starts at zero. It runs first because it matches a margin line on
    // every page, including the first, where the tier passes keep one copy.
    let frames: Vec<PageBandFrame> = page_heights.iter().copied().map(PageBandFrame::from_height).collect();
    classify_running_margin_regions(pages, &frames, include_headers, include_footers, None);
    mark_cross_page_repeating_text(pages, &frames, include_headers, include_footers);
    mark_cross_page_repeating_short_text(pages);
    for page in pages.iter_mut() {
        retain_page_furniture_safely(page);
    }
    deduplicate_paragraphs(pages);
    label_furniture_by_page_half(pages, &frames);
}

/// Name furniture that no earlier pass classed a header or a footer by the half of its page it
/// sits in. Assembly has no page frame, and a baseline alone does not place a line on a page
/// whose box does not start at zero or is not measured in points.
///
/// Runs after the last removal pass: assembly treats a header or footer class as furniture even
/// on a paragraph that a safety valve has unmarked.
fn label_furniture_by_page_half(pages: &mut [Vec<PdfParagraph>], frames: &[PageBandFrame]) {
    for (page, frame) in pages.iter_mut().zip(frames) {
        let middle = (frame.top + frame.bottom) * 0.5;
        for paragraph in page {
            if !paragraph.is_page_furniture || paragraph.layout_class.is_some() {
                continue;
            }
            let Some((_, bottom, _, top)) = finite_paragraph_bbox(paragraph) else {
                continue;
            };
            paragraph.layout_class = Some(if (bottom + top) * 0.5 >= middle {
                LayoutHintClass::PageHeader
            } else {
                LayoutHintClass::PageFooter
            });
        }
    }
}

/// Filter page furniture paragraphs with a safety valve.
///
/// Removes paragraphs marked as page furniture (headers/footers) by layout
/// detection. If removing ALL furniture-marked paragraphs would leave zero
/// content, the furniture markings are cleared instead — better to include
/// headers/footers than to produce empty output. This handles layout models
/// misclassifying body text as page furniture on non-standard document types
/// (e.g., legal transcripts, cover pages).
fn retain_page_furniture_safely(paragraphs: &mut Vec<PdfParagraph>) {
    retain_page_furniture_safely_with(paragraphs, |paragraphs, keep| paragraphs.retain(keep));
}

/// As [`retain_page_furniture_safely`], with the removal handed to `retain` so a trial can keep
/// the paragraphs it removes for its undo. ~keep
fn retain_page_furniture_safely_with(
    paragraphs: &mut Vec<PdfParagraph>,
    mut retain: impl FnMut(&mut Vec<PdfParagraph>, &mut dyn FnMut(&PdfParagraph) -> bool),
) {
    let total = paragraphs.len();
    let furniture_count = paragraphs.iter().filter(|p| p.is_page_furniture).count();

    if furniture_count == 0 {
        return;
    }

    if furniture_count >= total {
        for para in paragraphs.iter_mut() {
            para.is_page_furniture = false;
        }
        return;
    }

    const MIN_SUBSTANTIVE_CHARS: usize = 80;

    if page_furniture_exceeds_budget(paragraphs, |_, paragraph| paragraph.is_page_furniture) {
        // ~keep Short furniture marks are cleared so the safety valve does not delete them.
        // ~keep Long furniture is kept either way and stays on its header/footer layer instead of becoming body text.
        for para in paragraphs.iter_mut() {
            if para.is_page_furniture && paragraph_alphanum_len(para) <= MIN_SUBSTANTIVE_CHARS {
                para.is_page_furniture = false;
            }
        }
        return;
    }

    let mut keep = |p: &PdfParagraph| {
        if !p.is_page_furniture {
            return true;
        }
        paragraph_alphanum_len(p) > MIN_SUBSTANTIVE_CHARS
    };
    retain(paragraphs, &mut keep);
}

fn page_furniture_exceeds_budget(
    paragraphs: &[PdfParagraph],
    is_furniture: impl Fn(usize, &PdfParagraph) -> bool,
) -> bool {
    let total: usize = paragraphs.iter().map(paragraph_alphanum_len).sum();
    let furniture: usize = paragraphs
        .iter()
        .enumerate()
        .filter(|(index, paragraph)| is_furniture(*index, paragraph))
        .map(|(_, paragraph)| paragraph_alphanum_len(paragraph))
        .sum();
    furniture * 100 > total * 30
}

/// Count alphanumeric characters in a paragraph's text content.
///
/// Reads the paragraph's authoritative text, not only its lines: the run-in list
/// split stores fragment content in `text` and leaves `lines` empty, so a page whose
/// body is such a list would otherwise count as body-less (GH#3650).
fn paragraph_alphanum_len(para: &PdfParagraph) -> usize {
    paragraph_text_raw(para)
        .bytes()
        .filter(|byte| byte.is_ascii_alphanumeric())
        .count()
}

/// Dehyphenate paragraphs by rejoining words split across line boundaries.
///
/// When `has_positions` is true (heuristic extraction path), both explicit
/// trailing hyphens and implicit breaks (no hyphen, full line) are handled.
/// When false (structure tree path with x=0, width=0), only explicit trailing
/// hyphens are rejoined to avoid false positives.
fn dehyphenate_paragraphs(paragraphs: &mut [PdfParagraph], has_positions: bool, hyphen_witnesses: &HyphenWitnesses) {
    for para in paragraphs.iter_mut() {
        if para.is_code_block || para.lines.len() < 2 {
            continue;
        }
        if has_positions {
            dehyphenate_paragraph_lines(para, hyphen_witnesses);
        } else {
            dehyphenate_line_breaks(para, hyphen_witnesses, None);
        }
    }
}

/// High-confidence lexical compounds whose source hyphen must survive a line break.
///
/// A trailing ASCII hyphen is otherwise indistinguishable from a discretionary PDF
/// line-wrap hyphen. Exact pair matching is intentionally narrower than prefix or
/// suffix rules: it protects common compounds without suppressing repairs such as
/// `soft-` + `ware`.
const PRESERVED_LEXICAL_COMPOUNDS: &[(&str, &str)] = &[
    ("cost", "effective"),
    ("evidence", "based"),
    ("high", "level"),
    ("long", "term"),
    ("low", "level"),
    ("physician", "administered"),
    ("real", "time"),
    ("short", "term"),
    ("state", "of-the-art"),
    ("user", "defined"),
    ("well", "known"),
];

/// Minimum letters required on each side of a mid-run hyphen before
/// [`collect_hyphen_witnesses`] records it, to avoid single-letter noise
/// (initials, bullet dashes) minting spurious witness pairs.
const MIN_HYPHEN_WITNESS_WORD_LEN: usize = 2;

/// Collect `(left, right)` word pairs the document itself writes as a single
/// hyphenated token, so a genuine authored hyphen at a line break can be told
/// apart from a hyphen that merely happens to fall at a line-wrap boundary (#1543).
///
/// Only a hyphen that is NOT the last character of its segment's text can witness a
/// real compound: a line-wrap hyphen is, by construction, the final character before
/// the break, so restricting the scan to strictly mid-run hyphens avoids witnessing
/// the very artifact this collector exists to judge. Must run before any page's
/// segments are moved out of `all_page_segments` (see call site in
/// `extract_document_structure_from_segments`), since a witness on one page can be
/// the sole evidence for a break on another. ~keep
fn collect_hyphen_witnesses(all_page_segments: &[Vec<SegmentData>]) -> HyphenWitnesses {
    let mut witnesses = HyphenWitnesses::default();
    for segment in all_page_segments.iter().flatten() {
        record_hyphen_witnesses(&segment.text, &mut witnesses);
    }
    witnesses
}

/// Record every `(left, right)` letter-run pair `text` joins with a word hyphen inside a
/// token. A hyphen that ends its token (a wrap hyphen before a break) has no right-hand
/// letters and so never witnesses itself.
pub(crate) fn record_hyphen_witnesses(text: &str, witnesses: &mut HyphenWitnesses) {
    let mut pair = (String::new(), String::new());
    for word in text.split_whitespace() {
        let mut parts = word.split(is_word_hyphen);
        let Some(mut left) = parts.next() else {
            continue;
        };
        for right in parts {
            let left_run = trailing_letters(left);
            let right_run = leading_letters(right);
            if left_run.chars().count() >= MIN_HYPHEN_WITNESS_WORD_LEN
                && right_run.chars().count() >= MIN_HYPHEN_WITNESS_WORD_LEN
            {
                assign_ascii_lowercase(&mut pair.0, left_run);
                assign_ascii_lowercase(&mut pair.1, right_run);
                if !witnesses.contains(&pair) {
                    witnesses.insert(pair.clone());
                }
            }
            left = right;
        }
    }
}

/// Collect standalone alphabetic words the document itself writes elsewhere, so
/// [`repair_ligature_spaces`] can tell a genuine word boundary apart from a
/// decomposed-ligature gap that looks identical at the string layer (#1591).
///
/// A token that is itself one half of a ligature-space candidate pattern (ends in
/// `f` right before whitespace, or starts with `i`/`l`/`f` right after it) is not
/// independent evidence for that occurrence: the very space under judgment put it
/// there, so counting it would make every candidate witness itself and disable the
/// repair (see the `f irst` false-negative this guards against). The same word
/// witnessed elsewhere in the document, in a position that is not itself a
/// candidate, is unaffected and still counts. Must run before any page's segments
/// are moved out of `all_page_segments` (see call site in
/// `extract_document_structure_from_segments`), mirroring
/// [`collect_hyphen_witnesses`]. ~keep
fn collect_word_witnesses(all_page_segments: &[Vec<SegmentData>]) -> WordWitnesses {
    let mut witnesses = WordWitnesses::default();
    let mut lowercase = String::new();
    for segment in all_page_segments.iter().flatten() {
        let mut cores = segment
            .text
            .split_whitespace()
            .map(|token| token.trim_matches(|c: char| !c.is_alphabetic()))
            .peekable();
        let mut previous: Option<&str> = None;
        while let Some(core) = cores.next() {
            let preceding = previous.replace(core);
            if core.chars().count() < MIN_LIGATURE_WITNESS_WORD_LEN {
                continue;
            }
            let is_left_of_candidate = core.ends_with('f')
                && cores
                    .peek()
                    .and_then(|next| next.chars().next())
                    .is_some_and(|c| matches!(c, 'i' | 'l' | 'f'));
            let is_right_of_candidate = preceding.is_some_and(|before| before.ends_with('f'))
                && core.chars().next().is_some_and(|c| matches!(c, 'i' | 'l' | 'f'));
            if is_left_of_candidate || is_right_of_candidate {
                continue;
            }
            assign_ascii_lowercase(&mut lowercase, core);
            if !witnesses.contains(lowercase.as_str()) {
                witnesses.insert(lowercase.clone());
            }
        }
    }
    witnesses
}

/// Overwrite `buffer` with `text.to_ascii_lowercase()`, keeping its allocation.
fn assign_ascii_lowercase(buffer: &mut String, text: &str) {
    buffer.clear();
    buffer.push_str(text);
    buffer.make_ascii_lowercase();
}

/// A hyphen that can end a wrapped line: ASCII `-`, U+2010 HYPHEN and U+2011
/// NON-BREAKING HYPHEN. Some PDF producers write every hyphen, wrap hyphens included,
/// as U+2011 (`mem‑` + `ory`), so the line-wrap checks must not key on ASCII alone.
/// En and em dashes are punctuation, not word hyphens, and stay excluded.
pub(crate) fn is_word_hyphen(character: char) -> bool {
    matches!(character, '-' | '\u{2010}' | '\u{2011}')
}

/// A hyphen that can end a wrapped line: a word hyphen, or U+00AD SOFT HYPHEN. Dashes and the
/// math minus are excluded.
///
/// U+00AD does not prove a discretionary break: byte 0xAD of WinAnsiEncoding draws a visible
/// hyphen and decodes to U+00AD, so a compound's own hyphen can arrive as one. ~keep
pub(crate) fn is_wrap_hyphen(character: char) -> bool {
    is_word_hyphen(character) || character == '\u{00ad}'
}

/// TeX and most hyphenation dictionaries leave at least two letters before a break, so a
/// single letter before a line-final hyphen is a label or an initial, not a word stem.
const MIN_WRAPPED_STEM_LETTERS: usize = 2;

/// Continuations that mark a suspended hyphen (`pre- and post-processing`), where the
/// hyphen belongs to the word before the break and must not be merged into the next one.
const SUSPENDED_HYPHEN_CONTINUATIONS: [&str; 3] = ["and", "or", "nor"];

/// How a hyphen that ends a visual line joins to the fragment after the break.
///
/// Two different things happen at a line break and the positional signals cannot tell them
/// apart: a wrap that split a word (`Mon-` + `tanide`), and a compound whose own hyphen simply
/// landed there (`long-` + `term`). Collapsing them into one boolean is what welded real
/// compounds into tokens that do not exist (xberg-io/xberg#1613). `KeepHyphen` is a distinct
/// outcome from `NotApplicable`: the pair still joins with no space between them, it is only the
/// hyphen that survives. ~keep
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WrapHyphen {
    /// Not a hyphen-at-a-break pair; normal spacing rules apply.
    NotApplicable,
    /// A wrap split one word: drop the hyphen and join the halves.
    Weld,
    /// The compound's own hyphen: keep it, and join without inserting a space.
    KeepHyphen,
}

/// The one line-wrap hyphen policy shared by the plain-text rejoin, paragraph
/// dehyphenation and annotated assembly. `left` is the text ending at the break, `right`
/// the text after it; callers apply their own geometry gates before asking.
///
/// A weld needs a stem of at least [`MIN_WRAPPED_STEM_LETTERS`] non-CJK letters before the
/// hyphen and a lowercase continuation that is not a conjunction completing a suspended
/// hyphen. The hyphen survives, and only the break goes, for an uncased or uppercase stem
/// (`COVID-` / `related`), a known compound, a pair the document writes hyphenated mid-line,
/// a word hyphen after a digit, a closing bracket or a lone letter (`24-` / `hour`,
/// `(m − n)-` / `dimensional`, `k-` / `th`), and an all-caps word on both sides
/// (`INTER-` / `ACTIONS`). A soft hyphen passes the same known-compound and mid-line checks.
pub(crate) fn classify_wrap(left: &str, right: &str, witnesses: &HyphenWitnesses) -> WrapHyphen {
    let mut left_chars = left.chars();
    let Some(hyphen) = left_chars.next_back().filter(|&c| is_wrap_hyphen(c)) else {
        return WrapHyphen::NotApplicable;
    };
    let stem = left_chars.as_str();
    let stem_word = stem.rsplit(char::is_whitespace).next().unwrap_or(stem);
    let right = right.trim_start();
    let right_letters = leading_letters(right);
    // Without lexical evidence, only a word hyphen is taken for a compound's own; a soft hyphen
    // after a digit or a lone letter is not. A token the hyphen also opens (a form's `-0-`) is a
    // dash pair, not a compound. ~keep
    let compound = if is_word_hyphen(hyphen) && !stem_word.starts_with(is_wrap_hyphen) {
        WrapHyphen::KeepHyphen
    } else {
        WrapHyphen::NotApplicable
    };
    let stem_letters = trailing_letters(stem);
    let Some(last_letter) = stem_letters.chars().next_back() else {
        let numeric_or_bracketed = stem.ends_with(|c: char| c.is_ascii_digit() || matches!(c, ')' | ']'));
        return if numeric_or_bracketed && starts_lowercase_word(right_letters) {
            compound
        } else {
            WrapHyphen::NotApplicable
        };
    };
    if is_cjk_char(last_letter) {
        return WrapHyphen::NotApplicable;
    }
    let right_word = right.split_whitespace().next().unwrap_or("");
    let has_lexical_evidence = || should_preserve_lexical_hyphen(stem_word, right_word, witnesses);
    if is_all_caps_word(stem_letters) && is_all_caps_word(right_letters) {
        return if has_lexical_evidence() {
            WrapHyphen::KeepHyphen
        } else {
            compound
        };
    }
    if !starts_lowercase_word(right_letters) {
        return WrapHyphen::NotApplicable;
    }
    if stem_letters.chars().count() < MIN_WRAPPED_STEM_LETTERS {
        return compound;
    }
    if !last_letter.is_lowercase() || has_lexical_evidence() {
        WrapHyphen::KeepHyphen
    } else {
        WrapHyphen::Weld
    }
}

/// A lowercase continuation that does not complete a suspended hyphen (`pre-` / `and`).
fn starts_lowercase_word(letters: &str) -> bool {
    letters.chars().next().is_some_and(char::is_lowercase) && !completes_suspended_hyphen(letters)
}

/// At least [`MIN_WRAPPED_STEM_LETTERS`] letters, all uppercase, and no `AND`/`OR`/`NOR`
/// completing a suspended hyphen: a word set in capitals.
fn is_all_caps_word(letters: &str) -> bool {
    letters.chars().count() >= MIN_WRAPPED_STEM_LETTERS
        && letters.chars().all(char::is_uppercase)
        && !completes_suspended_hyphen(letters)
}

fn completes_suspended_hyphen(letters: &str) -> bool {
    SUSPENDED_HYPHEN_CONTINUATIONS
        .iter()
        .any(|conjunction| conjunction.eq_ignore_ascii_case(letters))
}

fn trailing_letters(text: &str) -> &str {
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphabetic())
        .last()
        .map_or(text.len(), |(index, _)| index);
    &text[start..]
}

fn leading_letters(text: &str) -> &str {
    let end = text
        .char_indices()
        .find(|(_, c)| !c.is_alphabetic())
        .map_or(text.len(), |(index, _)| index);
    &text[..end]
}

pub(crate) fn should_preserve_lexical_hyphen(
    trailing_word: &str,
    leading_word: &str,
    hyphen_witnesses: &HyphenWitnesses,
) -> bool {
    let trim_non_lexical = |ch: char| !ch.is_alphanumeric() && ch != '-';
    let left = trailing_word.trim_matches(trim_non_lexical);
    let right = leading_word.trim_matches(trim_non_lexical);

    let matches_static_compound = PRESERVED_LEXICAL_COMPOUNDS
        .iter()
        .any(|&(expected_left, expected_right)| {
            left.eq_ignore_ascii_case(expected_left) && right.eq_ignore_ascii_case(expected_right)
        });
    matches_static_compound || hyphen_witnesses.contains(&(left.to_ascii_lowercase(), right.to_ascii_lowercase()))
}

/// Widest space, in ems, between two runs of one column. Two columns that share a line stand
/// farther apart.
const MAX_RUN_GAP_IN_COLUMN_EM: f32 = 0.75;

/// Smallest distance between two lines of one column, in line heights.
const MIN_LINE_STEP_IN_HEIGHTS: f32 = 0.8;

/// Whether the word that ends `previous` cannot go on at the start of `next`, because `next` lies in another
/// column, wholly beside `previous`.
///
/// To the right, `next` holds the rest of the word only at the head of its column, above `previous`. To the
/// left, `previous` can be the tail of its line, after a run of another style, and `next` the first run of
/// the line below, which ends before that tail starts. Less than a line lower, it is in another column. ~keep
pub(super) fn line_end_is_in_another_column(previous: &PdfLine, next: &PdfLine) -> bool {
    fn runs(line: &PdfLine) -> Vec<&SegmentData> {
        line.segments
            .iter()
            .filter(|segment| !segment.text.trim().is_empty() && segment.is_unrotated() && segment.width > 0.0)
            .collect()
    }
    let (previous, next) = (runs(previous), runs(next));
    let (Some(last), Some(first)) = (previous.first(), next.first()) else {
        return false;
    };
    let line_height = previous.iter().map(|segment| segment.font_size).fold(0.0, f32::max);
    let drop = last.upright_baseline() - first.upright_baseline();
    let extent = |runs: &[&SegmentData]| {
        runs.iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(left, right), run| {
                (left.min(run.x), right.max(run.x + run.width))
            })
    };
    let (previous, next) = (extent(&previous), extent(&next));
    if next.0 - previous.1 > MAX_RUN_GAP_IN_COLUMN_EM * first.font_size {
        return drop >= -line_height;
    }
    next.1 <= previous.0 && drop < MIN_LINE_STEP_IN_HEIGHTS * line_height
}

/// Rejoin words that a hyphen split across a visual line boundary inside a paragraph.
///
/// `full_line_threshold` is the positional gate of the heuristic path: a line whose
/// right edge stops short of it ended for another reason than wrapping, so its hyphen
/// is left alone. `None` (structure-tree pages, where x/width may be zero) applies only
/// the hyphen and line-crossing gates.
fn dehyphenate_line_breaks(
    para: &mut PdfParagraph,
    hyphen_witnesses: &HyphenWitnesses,
    full_line_threshold: Option<f32>,
) {
    for i in 0..para.lines.len().saturating_sub(1) {
        let (Some(trailing), Some(leading)) = (para.lines[i].segments.last(), para.lines[i + 1].segments.first())
        else {
            continue;
        };
        if full_line_threshold.is_some_and(|threshold| trailing.x + trailing.width < threshold)
            || !crosses_visual_line_break(trailing, leading)
            || line_end_is_in_another_column(&para.lines[i], &para.lines[i + 1])
        {
            continue;
        }
        // A hyphen drawn as its own run leaves the word stem in the segment before it.
        let stem_segment = (trailing.text.chars().count() == 1 && para.lines[i].segments.len() >= 2)
            .then(|| para.lines[i].segments.len() - 2);
        let left = match stem_segment {
            Some(index) => format!("{}{}", para.lines[i].segments[index].text, trailing.text),
            None => trailing.text.clone(),
        };
        let keeps_hyphen = match classify_wrap(&left, &leading.text, hyphen_witnesses) {
            WrapHyphen::NotApplicable => continue,
            WrapHyphen::Weld => false,
            WrapHyphen::KeepHyphen => true,
        };
        let continuation = leading.text.trim_start();
        let leading_word = continuation.split_whitespace().next().unwrap_or("");
        let remainder = continuation[leading_word.len()..].trim_start().to_string();
        let leading_word = leading_word.to_string();

        para.lines[i].end = LineEnd::InsideWord;
        match stem_segment {
            Some(index) => {
                let line = &mut para.lines[i];
                line.segments.pop();
                let stem = &mut line.segments[index];
                if keeps_hyphen {
                    stem.text.push('-');
                }
                stem.text.push_str(&leading_word);
            }
            None => {
                if let Some(seg) = para.lines[i].segments.last_mut() {
                    let hyphen_len = seg.text.chars().next_back().map_or(0, char::len_utf8);
                    seg.text.truncate(seg.text.len() - hyphen_len);
                    if keeps_hyphen {
                        seg.text.push('-');
                    }
                    seg.text.push_str(&leading_word);
                }
            }
        }
        if let Some(seg) = para.lines[i + 1].segments.first_mut() {
            seg.text = remainder;
        }
    }
}

/// Core dehyphenation with position-based full-line detection.
///
/// For each line boundary, checks whether the line extends close to the right
/// margin. If so, attempts to rejoin the trailing word of one line with the
/// leading word of the next.
fn dehyphenate_paragraph_lines(para: &mut PdfParagraph, hyphen_witnesses: &HyphenWitnesses) {
    let max_right_edge = para
        .lines
        .iter()
        .flat_map(|l| l.segments.iter())
        .map(|s| s.x + s.width)
        .fold(0.0_f32, f32::max);
    let full_line_threshold = (max_right_edge > 0.0).then_some(max_right_edge * FULL_LINE_FRACTION);
    dehyphenate_line_breaks(para, hyphen_witnesses, full_line_threshold);
}

/// Detect whether a set of paragraphs contains any font-size variation.
///
/// Variation is defined as any paragraph whose font size differs from the first
/// non-zero size by more than 0.5pt. Used to decide whether structure-tree pages
/// need font-size clustering for heading assignment.
fn has_font_size_variation(paragraphs: &[PdfParagraph]) -> bool {
    let mut first_size: Option<f32> = None;
    for para in paragraphs {
        let size = para.dominant_font_size;
        if size <= 0.0 {
            continue;
        }
        match first_size {
            None => first_size = Some(size),
            Some(fs) if (size - fs).abs() > 0.5 => return true,
            _ => {}
        }
    }
    false
}

/// Removes a body paragraph that repeats the one before it at the same known position, which is
/// the same text drawn twice.
///
/// A repeat anywhere else stays, whether or not a table on the page holds the same words: what a
/// table's box covers is suppressed at assembly, and a copy that no table prints is the page's
/// own text (#1623, #5101). Headings, list items, code blocks, formulas and captions stay even
/// when drawn twice. ~keep
fn deduplicate_paragraphs(all_pages: &mut [Vec<PdfParagraph>]) {
    for page in all_pages {
        let mut i = 0;
        while i + 1 < page.len() {
            let same_artifact_slot = is_dedup_candidate(&page[i])
                && is_dedup_candidate(&page[i + 1])
                && page[i].layout_region_path == page[i + 1].layout_region_path
                && rendering_artifact_bbox(&page[i])
                    .is_some_and(|bbox| Some(bbox) == rendering_artifact_bbox(&page[i + 1]));
            let duplicate_text = same_artifact_slot && {
                let a_text = paragraph_text_whitespace_collapsed(&page[i]);
                a_text.len() >= 5 && a_text == paragraph_text_whitespace_collapsed(&page[i + 1])
            };
            if duplicate_text {
                page.remove(i + 1);
            } else {
                i += 1;
            }
        }
    }
}

const DEFAULT_OUTLINE_HEADING_OFFSET: i64 = 2;
const MIN_OUTLINE_CALIBRATION_ANCHORS: usize = 2;
const MIN_MARKDOWN_HEADING_LEVEL: i64 = 1;
const MAX_MARKDOWN_HEADING_LEVEL: i64 = 6;

#[derive(Debug, Clone, Copy)]
struct OutlineParagraphMatch {
    page_index: usize,
    paragraph_index: usize,
    depth: usize,
}

fn recover_headings_from_outline(all_pages: &mut [Vec<PdfParagraph>], outline_entries: &[PdfOutlineEntry]) {
    if outline_entries.is_empty() {
        return;
    }
    split_stacked_outline_titles(all_pages, outline_entries);
    let matches = collect_unique_outline_matches(all_pages, outline_entries);
    let offset = calibrated_outline_heading_offset(all_pages, &matches);

    for matched in matches {
        let paragraph = &mut all_pages[matched.page_index][matched.paragraph_index];
        if paragraph.heading_level.is_some() || !outline_layout_allows_heading(paragraph) {
            continue;
        }
        let depth = i64::try_from(matched.depth).unwrap_or(i64::MAX);
        let level = depth
            .saturating_add(offset)
            .clamp(MIN_MARKDOWN_HEADING_LEVEL, MAX_MARKDOWN_HEADING_LEVEL);
        paragraph.heading_level = Some(level as u8);
        paragraph.is_list_item = false;
        paragraph.is_page_furniture = false;
    }
}

/// Split a body paragraph whose leading visual lines spell an outline title of its page.
///
/// A section title stacked directly over its first sub-section title, both bold and
/// unterminated, is joined into one paragraph by the continuation merge: 231425210 emitted
/// `Android General - Blogs, Papers, How To's` and `Tools Static Analysis`, which no outline
/// entry matches, so `Android`, `iOS` and `Tools` were lost as headings and every section
/// below them lost its parent. The outline names the title exactly, so the paragraph is cut
/// at the line boundary where the title ends; the remainder is classified on its own.
fn split_stacked_outline_titles(all_pages: &mut [Vec<PdfParagraph>], outline_entries: &[PdfOutlineEntry]) {
    let mut titles_by_page = ahash::AHashMap::<usize, ahash::AHashSet<String>>::new();
    for entry in outline_entries {
        if let Some((page_index, title)) = outline_match_key(entry, all_pages.len()) {
            titles_by_page.entry(page_index).or_default().insert(title);
        }
    }
    for (page_index, page) in all_pages.iter_mut().enumerate() {
        let Some(titles) = titles_by_page.get(&page_index) else {
            continue;
        };
        let mut index = 0;
        while index < page.len() {
            let split_at = (page[index].heading_level.is_none() && page[index].lines.len() > 1)
                .then(|| outline_title_split_line(&page[index], titles))
                .flatten();
            if let Some(line_count) = split_at {
                let mut title = page[index].clone();
                let remainder_lines = title.lines.split_off(line_count);
                let mut remainder = page[index].clone();
                remainder.lines = remainder_lines;
                refresh_split_paragraph(&mut title);
                refresh_split_paragraph(&mut remainder);
                page[index] = title;
                page.insert(index + 1, remainder);
            }
            index += 1;
        }
    }
}

/// Most visual lines an outline title found inside a paragraph, after a sentence, may span.
const MAX_INTERIOR_OUTLINE_TITLE_LINES: usize = 3;

/// The line index at which to cut `paragraph` so an outline title of its page stands alone.
///
/// Leading lines that spell a title, set apart from the rest as a title is, are cut after the
/// title (see [`split_stacked_outline_titles`]). A title can also sit inside a paragraph: a
/// two-column article whose run of lines carries no break signal welds whole columns, section
/// titles included (medium.pdf: `... IL28B variation. Methods Samples Pre-treatment serum ...`).
/// There the cut goes before the title when the line ahead of it ends a sentence; the title's
/// own leading cut then follows on the remainder.
fn outline_title_split_line(paragraph: &PdfParagraph, titles: &ahash::AHashSet<String>) -> Option<usize> {
    let line_count = paragraph.lines.len();
    for start in 0..line_count - 1 {
        if start > 0 && !line_ends_sentence(&paragraph.lines[start - 1]) {
            continue;
        }
        let max_end = if start == 0 {
            line_count - 1
        } else {
            (start + MAX_INTERIOR_OUTLINE_TITLE_LINES).min(line_count - 1)
        };
        let mut prefix = String::new();
        for end in start..max_end {
            for segment in &paragraph.lines[end].segments {
                prefix.push(' ');
                prefix.push_str(&segment.text);
            }
            if titles.contains(&normalize_outline_title(&prefix)) {
                if outline_title_set_apart(&paragraph.lines[start..=end], &paragraph.lines[end + 1..]) {
                    return Some(if start == 0 { end + 1 } else { start });
                }
                break;
            }
        }
    }
    None
}

/// Whether title lines stand apart from the lines after them as a title does: bold, or in
/// another size tier (a smaller sans run-in title over serif body counts as much as a larger one).
fn outline_title_set_apart(title_lines: &[super::types::PdfLine], rest: &[super::types::PdfLine]) -> bool {
    let title_size = title_lines
        .iter()
        .map(|line| line.dominant_font_size)
        .fold(0.0, f32::max);
    let rest_size = rest.iter().map(|line| line.dominant_font_size).fold(0.0, f32::max);
    title_lines.iter().all(|line| line.is_bold) || (title_size - rest_size).abs() > SPARSE_FONT_TIER_TOLERANCE
}

fn line_ends_sentence(line: &super::types::PdfLine) -> bool {
    let last = line.segments.last().map_or("", |segment| segment.text.trim_end());
    matches!(
        last.chars().last(),
        Some('.' | '?' | '!' | ':' | ';' | '\u{3002}' | '\u{FF1F}' | '\u{FF01}')
    )
}

/// Bounds follow `finalize_paragraph`'s baseline-to-baseline-plus-height convention, so a split
/// paragraph's box matches an unsplit one's; [`paragraph_geometry_bbox`]'s wider fallback
/// (glyph `y` included) applies only where no block box was recorded.
fn refresh_split_paragraph(paragraph: &mut PdfParagraph) {
    let (mut left, mut bottom, mut right, mut top) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for segment in paragraph.lines.iter().flat_map(|line| &line.segments) {
        left = left.min(segment.x);
        bottom = bottom.min(segment.baseline_y);
        right = right.max(segment.x + segment.width);
        top = top.max(segment.baseline_y + segment.height);
    }
    if paragraph.block_bbox.is_some() {
        paragraph.block_bbox = Some((left, bottom, right, top));
    }
    paragraph.dominant_font_size = paragraph
        .lines
        .iter()
        .map(|line| line.dominant_font_size)
        .fold(0.0, f32::max);
    paragraph.is_bold = paragraph.lines.iter().filter(|line| line.is_bold).count() * 2 > paragraph.lines.len();
    paragraph.text.clear();
    paragraph.word_count = PdfParagraph::compute_word_count("", &paragraph.lines);
}

fn collect_unique_outline_matches(
    all_pages: &[Vec<PdfParagraph>],
    outline_entries: &[PdfOutlineEntry],
) -> Vec<OutlineParagraphMatch> {
    // Per (page, title): how many outline entries carry it, and their shared depth
    // (`None` once two of them disagree).
    let mut outline_counts = ahash::AHashMap::<(usize, String), (usize, Option<usize>)>::new();
    for entry in outline_entries {
        if let Some(key) = outline_match_key(entry, all_pages.len()) {
            let (count, depth) = outline_counts.entry(key).or_insert((0, Some(entry.depth)));
            *count += 1;
            if *depth != Some(entry.depth) {
                *depth = None;
            }
        }
    }
    let paragraph_matches = all_pages
        .iter()
        .map(|page| {
            let mut matches = ahash::AHashMap::<String, Vec<usize>>::new();
            for (index, paragraph) in page.iter().enumerate() {
                let title = normalize_outline_title(&paragraph_text_raw(paragraph));
                matches.entry(title).or_default().push(index);
            }
            matches
        })
        .collect::<Vec<_>>();

    // A page that repeats a sub-section title (two `Description` sections on one
    // page) is matched only when the page carries the title exactly as often as the
    // outline does, at one depth: outline order need not follow reading order, so
    // pairing is sound only when every pairing assigns the same level. ~keep
    let mut consumed = ahash::AHashMap::<(usize, String), usize>::new();
    outline_entries
        .iter()
        .filter_map(|entry| {
            let key = outline_match_key(entry, all_pages.len())?;
            let &(outline_count, depth) = outline_counts.get(&key)?;
            let depth = depth?;
            let paragraph_indices = paragraph_matches[key.0].get(&key.1)?;
            if paragraph_indices.len() != outline_count {
                return None;
            }
            let page_index = key.0;
            let ordinal = consumed.entry(key).or_default();
            let paragraph_index = *paragraph_indices.get(*ordinal)?;
            *ordinal += 1;
            Some(OutlineParagraphMatch {
                page_index,
                paragraph_index,
                depth,
            })
        })
        .collect()
}

fn outline_match_key(entry: &PdfOutlineEntry, page_count: usize) -> Option<(usize, String)> {
    let page_number = entry.page_number?;
    let page_index = usize::try_from(page_number.checked_sub(1)?).ok()?;
    let title = normalize_outline_title(&entry.title);
    (page_index < page_count && !title.is_empty()).then_some((page_index, title))
}

fn calibrated_outline_heading_offset(all_pages: &[Vec<PdfParagraph>], matches: &[OutlineParagraphMatch]) -> i64 {
    let mut counts = ahash::AHashMap::<i64, usize>::new();
    for matched in matches {
        let paragraph = &all_pages[matched.page_index][matched.paragraph_index];
        if !outline_layout_allows_heading(paragraph) {
            continue;
        }
        if let Some(level) = paragraph.heading_level {
            let depth = i64::try_from(matched.depth).unwrap_or(i64::MAX);
            *counts.entry(i64::from(level).saturating_sub(depth)).or_default() += 1;
        }
    }

    let max_count = counts.values().copied().max().unwrap_or_default();
    let mut winners = counts.into_iter().filter(|(_, count)| *count == max_count);
    let winner = winners.next();
    match (winner, winners.next(), max_count) {
        (Some((offset, _)), None, count) if count >= MIN_OUTLINE_CALIBRATION_ANCHORS => offset,
        _ => DEFAULT_OUTLINE_HEADING_OFFSET,
    }
}

fn outline_layout_allows_heading(paragraph: &PdfParagraph) -> bool {
    if paragraph.is_code_block || paragraph.is_formula || paragraph.caption_for.is_some() {
        return false;
    }
    matches!(
        paragraph.layout_class,
        None | Some(super::types::LayoutHintClass::Title)
            | Some(super::types::LayoutHintClass::SectionHeader)
            | Some(super::types::LayoutHintClass::Text)
            | Some(super::types::LayoutHintClass::Other)
    )
}

fn normalize_outline_title(text: &str) -> String {
    let text = strip_section_label(text.trim());
    let mut normalized = String::new();
    let mut pending_space = false;
    for character in text.chars().flat_map(char::to_lowercase) {
        if character.is_alphanumeric() {
            if pending_space && !normalized.is_empty() {
                normalized.push(' ');
            }
            normalized.push(character);
            pending_space = false;
        } else if !normalized.is_empty() {
            pending_space = true;
        }
    }
    normalized
}

fn strip_section_label(text: &str) -> &str {
    let Some((first, rest)) = text.split_once(char::is_whitespace) else {
        return text;
    };
    let punctuated = first
        .chars()
        .next()
        .is_some_and(|character| matches!(character, '(' | '['))
        || first
            .chars()
            .last()
            .is_some_and(|character| matches!(character, '.' | ')' | ']' | ':'));
    let core = first.trim_matches(|character| matches!(character, '(' | '[' | '.' | ')' | ']' | ':'));
    let decimal_parts = core.split('.').collect::<Vec<_>>();
    let decimal = !decimal_parts.is_empty()
        && decimal_parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    let decimal_label = decimal && (punctuated || decimal_parts.len() > 1 || core.len() <= 3);
    let roman_label = punctuated
        && !core.is_empty()
        && core
            .chars()
            .all(|character| matches!(character.to_ascii_uppercase(), 'I' | 'V' | 'X' | 'L' | 'C' | 'D' | 'M'));
    let letter_label = punctuated && core.len() == 1 && core.chars().all(|character| character.is_ascii_alphabetic());

    if decimal_label || roman_label || letter_label {
        rest.trim_start()
    } else {
        text
    }
}

/// Preserve case when comparing rendering artifacts (GH#1623). ~keep
fn paragraph_text_whitespace_collapsed(para: &PdfParagraph) -> String {
    paragraph_text_raw(para)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn rendering_artifact_bbox(paragraph: &PdfParagraph) -> Option<(f32, f32, f32, f32)> {
    // The geometry union's f32 min/max can hide NaN, so validate each used segment first. ~keep
    if paragraph.block_bbox.is_none()
        && paragraph.lines.iter().flat_map(|line| &line.segments).any(|segment| {
            !segment.x.is_finite()
                || !segment.y.is_finite()
                || !segment.baseline_y.is_finite()
                || !segment.width.is_finite()
                || !segment.height.is_finite()
                || segment.width <= 0.0
                || segment.height <= 0.0
        })
    {
        return None;
    }
    paragraph_geometry_bbox(paragraph)
        .filter(|&bbox| bbox_coordinates_are_finite(bbox) && bbox.0 < bbox.2 && bbox.1 < bbox.3)
}

fn is_dedup_candidate(p: &PdfParagraph) -> bool {
    p.heading_level.is_none()
        && !p.is_list_item
        && !p.is_code_block
        && !p.is_formula
        && !p.is_page_furniture
        && p.caption_for.is_none()
}

/// Minimum word count for the lead sentence before a run-in list's anchor
/// colon; guards against matching short labels (`"Note:"`, abbreviations)
/// that happen to be followed by a semicolon elsewhere in the text.
const RUN_IN_LIST_MIN_LEAD_WORDS: usize = 4;
/// Minimum semicolon-delimited clauses required to call a colon-introduced
/// run a "list" — a single clause is just a qualified sentence, not an
/// enumeration.
const RUN_IN_LIST_MIN_ITEMS: usize = 2;
/// Minimum word count per clause; guards against matching stray short
/// fragments (e.g. an abbreviation followed by `;`) as list items.
const RUN_IN_LIST_MIN_ITEM_WORDS: usize = 3;

/// Split a colon-introduced, semicolon-delimited "run-in" list — a prose
/// convention common in legal/contract text, e.g. "...is authorised to
/// exclude subscription rights: to exclude fractional amounts...; where the
/// new shares...;" — out of a single assembled paragraph into a lead
/// paragraph plus one list-item paragraph per clause.
///
/// These enumerations are frequently rendered with no distinguishing
/// indentation or line break from the surrounding prose (the source document
/// never used a real list, just semicolon-separated clauses within one
/// paragraph flow), so geometry-based list detection
/// (`classify::detect_indentation_based_lists`) never sees them — that pass
/// only promotes paragraphs already indented relative to the page's modal
/// left margin. This pass instead recognizes the enumeration from paragraph
/// text alone, after normal paragraph assembly, and works for both the
/// heuristic and structure-tree paragraph paths via [`paragraph_text_raw`].
///
/// xberg-io/xberg#1301.
fn split_colon_semicolon_run_in_lists(all_page_paragraphs: &mut [Vec<PdfParagraph>]) {
    for page_paragraphs in all_page_paragraphs.iter_mut() {
        let mut index = 0;
        while index < page_paragraphs.len() {
            match try_split_run_in_list(&page_paragraphs[index]) {
                Some(replacement) => {
                    let inserted = replacement.len();
                    page_paragraphs.splice(index..=index, replacement);
                    index += inserted;
                }
                None => index += 1,
            }
        }
    }
}

/// Attempt to split one paragraph into a lead paragraph plus run-in list
/// items. Returns `None` when the paragraph does not match the pattern, in
/// which case it is left untouched.
fn try_split_run_in_list(para: &PdfParagraph) -> Option<Vec<PdfParagraph>> {
    if para.heading_level.is_some()
        || para.is_list_item
        || para.is_code_block
        || para.is_formula
        || para.is_page_furniture
    {
        return None;
    }

    let normalized: String = paragraph_text_raw(para)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let colon_byte = normalized.rfind(':')?;
    let lead = normalized[..=colon_byte].trim();
    if lead.split_whitespace().count() < RUN_IN_LIST_MIN_LEAD_WORDS {
        return None;
    }

    let tail = normalized[colon_byte + 1..].trim_start();
    if tail.is_empty() {
        return None;
    }

    let items: Vec<&str> = tail
        .split_inclusive(';')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect();
    if items.len() < RUN_IN_LIST_MIN_ITEMS || !items.iter().all(|item| is_probable_run_in_list_item(item)) {
        return None;
    }

    let texts: Vec<&str> = std::iter::once(lead).chain(items).collect();
    // A recorded `text` that no longer matches the segments cannot be divided among them. ~keep
    let lines: &[PdfLine] = if lines_hold_texts(&para.lines, &texts) {
        &para.lines
    } else {
        &[]
    };
    let formatted = !lines.is_empty() && carries_inline_formatting(para);
    let split = texts
        .iter()
        .zip(split_lines_at_texts(lines, &texts))
        .enumerate()
        .map(|(index, (text, lines))| {
            let mut fragment = run_in_list_fragment(para, (*text).to_string(), index > 0);
            fragment.block_bbox = fragment_bbox(para, &lines);
            // Assembly reads inline formatting from segments, and only of a paragraph without `text`.
            if formatted {
                fragment.text = String::new();
                fragment.lines = lines;
            }
            fragment
        })
        .collect();
    Some(split)
}

/// Whether one semicolon-delimited clause reads as a genuine list item:
/// substantial (several words), a lowercase continuation of the lead
/// sentence (real clauses read as "to exclude...", "where...", not a new
/// capitalized sentence), and clause-terminated.
fn is_probable_run_in_list_item(item: &str) -> bool {
    item.split_whitespace().count() >= RUN_IN_LIST_MIN_ITEM_WORDS
        && item.chars().next().is_some_and(char::is_lowercase)
        && matches!(item.chars().last(), Some(';' | '.'))
}

fn carries_inline_formatting(para: &PdfParagraph) -> bool {
    para.lines
        .iter()
        .flat_map(|line| &line.segments)
        .any(|segment| segment.is_bold || segment.is_italic || segment.text_style.is_some())
        || super::assembly::paragraph_has_scripts(para)
}

/// Whether the segments of `lines` hold the non-whitespace characters of `texts`, in order.
fn lines_hold_texts(lines: &[PdfLine], texts: &[&str]) -> bool {
    lines
        .iter()
        .flat_map(|line| &line.segments)
        .flat_map(|segment| segment.text.chars())
        .filter(|c| !c.is_whitespace())
        .eq(texts
            .iter()
            .flat_map(|text| text.chars())
            .filter(|c| !c.is_whitespace()))
}

/// Divide `lines` among `texts`, which hold the non-whitespace characters of the lines in order.
fn split_lines_at_texts(lines: &[PdfLine], texts: &[&str]) -> Vec<Vec<PdfLine>> {
    let count = |text: &str| text.chars().filter(|c| !c.is_whitespace()).count();
    let mut fragments: Vec<Vec<PdfLine>> = vec![Vec::new(); texts.len()];
    let mut index = 0;
    let mut wanted = texts.first().map_or(0, |text| count(text));
    for line in lines {
        let mut segments = Vec::new();
        let flush = |segments: &mut Vec<SegmentData>, fragment: &mut Vec<PdfLine>| {
            if !segments.is_empty() {
                fragment.push(PdfLine {
                    segments: std::mem::take(segments),
                    ..line.clone()
                });
            }
        };
        for segment in &line.segments {
            let mut start = 0;
            while index < texts.len() {
                let rest = &segment.text[start..];
                let held = count(rest);
                if held <= wanted {
                    wanted -= held;
                    if held > 0 {
                        segments.push(slice_segment(segment, start, segment.text.len()));
                    }
                    break;
                }
                let cut = rest
                    .char_indices()
                    .filter(|(_, c)| !c.is_whitespace())
                    .nth(wanted)
                    .map_or(segment.text.len(), |(offset, _)| start + offset);
                if wanted > 0 {
                    segments.push(slice_segment(segment, start, cut));
                }
                flush(&mut segments, &mut fragments[index]);
                start = cut;
                index += 1;
                wanted = texts.get(index).map_or(0, |text| count(text));
            }
        }
        if let Some(fragment) = fragments.get_mut(index) {
            flush(&mut segments, fragment);
        }
    }
    fragments
}

/// The bytes `start..end` of a segment, with surrounding whitespace removed. An upright segment's
/// width is shared out by character count.
fn slice_segment(segment: &SegmentData, start: usize, end: usize) -> SegmentData {
    let raw = &segment.text[start..end];
    let start = start + raw.len() - raw.trim_start().len();
    let text = raw.trim();
    if text.len() == segment.text.len() {
        return segment.clone();
    }
    let total = segment.text.chars().count();
    let first = segment.text[..start].chars().count();
    let length = text.chars().count();
    let mut slice = segment.clone();
    slice.text = text.to_string();
    if segment.is_unrotated() {
        slice.x = segment.x + segment.width * first as f32 / total as f32;
        slice.width = segment.width * length as f32 / total as f32;
    }
    slice.text_style = segment
        .text_style
        .as_ref()
        .filter(|style| style.len() == total)
        .and_then(|style| style.slice(first, first + length));
    slice.inferred_space_offsets = segment
        .inferred_space_offsets
        .iter()
        .filter(|offset| (start..start + text.len()).contains(*offset))
        .map(|offset| offset - start)
        .collect();
    slice
}

/// The box of a fragment's own segments, or the source paragraph's box when the source has none
/// or a segment carries no size.
fn fragment_bbox(source: &PdfParagraph, lines: &[PdfLine]) -> Option<(f32, f32, f32, f32)> {
    let segments = || lines.iter().flat_map(|line| &line.segments);
    if source.block_bbox.is_none() || segments().any(|segment| segment.width <= 0.0 || segment.height <= 0.0) {
        return source.block_bbox;
    }
    segments()
        .map(segment_bbox)
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
        .or(source.block_bbox)
}

/// Build one split-off fragment, inheriting the source paragraph's
/// non-textual attributes (font size, boldness, page association, etc.).
fn run_in_list_fragment(source: &PdfParagraph, text: String, is_list_item: bool) -> PdfParagraph {
    let word_count = text.split_whitespace().count();
    PdfParagraph {
        text,
        lines: Vec::new(),
        heading_level: None,
        is_list_item,
        is_code_block: false,
        is_formula: false,
        layout_class: if is_list_item {
            Some(super::types::LayoutHintClass::ListItem)
        } else {
            source.layout_class
        },
        word_count,
        ..source.clone()
    }
}

fn apply_text_repair_to_structure_tree_paragraphs(
    paragraphs: &mut Vec<PdfParagraph>,
    has_positions: bool,
    witnesses: &TextRepairWitnesses,
) {
    let bullet_glyphs = source_bullet_glyphs(paragraphs);
    apply_to_all_segments(paragraphs, |text, monospace, inferred_space_offsets| {
        fused_text_repairs(text, witnesses, monospace, inferred_space_offsets)
    });
    dehyphenate_paragraphs(paragraphs, has_positions, &witnesses.hyphens);
    split_embedded_list_items_with_sources(paragraphs, &bullet_glyphs);
    synchronize_paragraph_text_metadata(paragraphs);
}

/// Invalidate cached paragraph text after mutating segments and refresh derived metadata.
///
/// Assembly derives both the emitted text and inline annotation byte ranges from segments
/// when `text` is empty. Keeping that cache empty prevents repaired segment text from
/// diverging from the stale pre-repair string used by the heuristic path.
fn synchronize_paragraph_text_metadata(paragraphs: &mut [PdfParagraph]) {
    for paragraph in paragraphs {
        paragraph.text = String::new();
        paragraph.word_count = PdfParagraph::compute_word_count("", &paragraph.lines);
    }
}

fn compact_final_heading_hierarchy(all_pages: &mut [Vec<PdfParagraph>]) {
    let headings = all_pages
        .iter()
        .flat_map(|page| page.iter())
        .filter_map(|paragraph| paragraph.heading_level);
    let (h1_count, has_h2, has_deeper) = headings.fold((0usize, false, false), |state, level| {
        (
            state.0 + usize::from(level == 1),
            state.1 || level == 2,
            state.2 || level >= 3,
        )
    });
    if h1_count != 1 || has_h2 || !has_deeper {
        return;
    }

    for paragraph in all_pages.iter_mut().flat_map(|page| page.iter_mut()) {
        if let Some(level @ 3..) = paragraph.heading_level {
            paragraph.heading_level = Some(level - 1);
        }
    }
}

fn inferred_heading_font_tiers(all_pages: &[Vec<PdfParagraph>]) -> Vec<f32> {
    let mut sizes = all_pages
        .iter()
        .flatten()
        .filter(|paragraph| paragraph.heading_level.is_some())
        .map(|paragraph| paragraph.dominant_font_size)
        .filter(|size| size.is_finite() && *size > 0.0)
        .collect::<Vec<_>>();
    sizes.sort_by(|left, right| right.total_cmp(left));
    sizes.dedup_by(|left, right| (*left - *right).abs() <= SPARSE_FONT_TIER_TOLERANCE);
    sizes.truncate(MAX_MARKDOWN_HEADING_LEVEL as usize);
    sizes
}

fn refine_existing_font_heading_tiers(all_pages: &mut [Vec<PdfParagraph>]) {
    let sizes = inferred_heading_font_tiers(all_pages);
    if sizes.len() < 3 {
        return;
    }
    // ~keep Clustering establishes heading eligibility; its small k must not collapse distinct heading font tiers.
    for paragraph in all_pages.iter_mut().flatten() {
        if paragraph.heading_level.is_none()
            || !paragraph.dominant_font_size.is_finite()
            || paragraph.dominant_font_size <= 0.0
        {
            continue;
        }
        // ~keep Only the first six tiers need lookup; every lower valid tier has the same capped level.
        let level = sizes
            .iter()
            .position(|size| (*size - paragraph.dominant_font_size).abs() <= SPARSE_FONT_TIER_TOLERANCE)
            .map_or(MAX_MARKDOWN_HEADING_LEVEL as u8, |tier| (tier + 1) as u8);
        paragraph.heading_level = Some(level);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod list_marker_tests;

#[cfg(test)]
mod accent_line_tests;

#[cfg(test)]
mod section_sign_label_tests;

#[cfg(test)]
mod running_margin_tests;

#[cfg(test)]
mod table_box_claim_tests;

#[cfg(test)]
mod hard_ends_tests;

#[cfg(test)]
mod matrix_fragment_tests {
    use super::super::classify::is_matrix_fragment;

    /// arXiv 2403.01333 p4 sets a bracketed block matrix over two columns, and the reader split
    /// its rows into `V I` and `I V I`. Neither names a section.
    #[test]
    fn a_matrix_column_fragment_is_not_a_section() {
        assert!(is_matrix_fragment("V I"));
        assert!(is_matrix_fragment("I V I"));
        assert!(!is_matrix_fragment("V"));
        assert!(!is_matrix_fragment("Appendix A"));
        assert!(!is_matrix_fragment("I N T R O D U C T I O N"));
    }
}
