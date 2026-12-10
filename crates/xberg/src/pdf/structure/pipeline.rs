//! Main PDF-to-Markdown pipeline orchestrator (native backend).

// TODO(xberg-io/xberg#1567): 4 cyclomatic-complexity and 25 size/complexity findings
// in this file, currently excluded via the quality-debt baseline in alef.toml. Splitting
// these needs compiler-in-the-loop verification, not a mechanical pass. Delete this
// note and the file's baseline entry together once it goes green. Help wanted.

use std::borrow::Cow;
use std::rc::Rc;

use crate::pdf::bookmarks::PdfOutlineEntry;
use crate::pdf::error::Result;
use crate::pdf::hierarchy::{BoundingBox, SegmentData, TextBlock, assign_heading_levels_smart, cluster_font_sizes};
#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;

#[cfg(test)]
use super::assembly::assemble_internal_document;
use super::classify::effective_text as paragraph_text_raw;
#[cfg(test)]
use super::classify::is_body_size_bold_heading_candidate;
use super::classify::{
    body_size_bold_signal_text, classify_formula_paragraphs, classify_paragraphs, demote_heading_runs,
    demote_structure_annotation_headings, demote_unnumbered_subsections, is_body_size_bold_signal,
    is_numbered_section_heading, level_numbered_headings_by_depth, level_outline_enumerated_headings, mark_arxiv_noise,
    mark_cross_page_repeating_short_text, mark_cross_page_repeating_text, reads_as_body_size_bold_heading,
    reads_as_short_section_title, reads_vertically, refine_heading_hierarchy,
};
use super::constants::{
    FULL_LINE_FRACTION, MAX_HEADING_WORD_COUNT, MIN_BLOCKS_FOR_FONT_HEADING, MIN_HEADING_FONT_GAP,
    MIN_HEADING_FONT_RATIO,
};
use super::lines::{crosses_visual_line_break, is_cjk_char, segments_need_space};
use super::paragraphs::{
    accent_letter_over_formula_start, merge_continuation_paragraphs, merge_continuation_paragraphs_keeping_apart,
    source_bullet_glyphs, split_embedded_list_items_with_sources,
};
use super::text_repair::{
    MIN_LIGATURE_WITNESS_WORD_LEN, TextReplacement, WordWitnesses, apply_to_all_segments, clean_duplicate_punctuation,
    collapse_spaced_hyphens, expand_ligatures, expand_ligatures_mapped, finalize_hyphens, finalize_hyphens_mapped,
    normalize_text_encoding, normalize_unicode_text, normalize_unicode_text_mapped, repair_contextual_ligatures,
    repair_contextual_ligatures_mapped, repair_ligature_spaces,
};
use super::types::{LayoutHint, LayoutHintClass, PdfLine, PdfParagraph};

mod linked_footnote;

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
mod prose_rows;
mod script_evidence;
mod stray_scripts;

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
            if seg.text.trim().is_empty() {
                continue;
            }
            all_blocks.push(TextBlock {
                text: seg.text.clone(),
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
                && crate::extractors::pdf::reading_order::has_eligible_layout_hints(hints, &wrapper_ownership)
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
/// paragraph. Order and cell boundaries do not affect that evidence.
fn suppress_table_dominant_paragraph_spill(pages: &mut [Vec<PdfParagraph>], emitted_tables: &[crate::types::Table]) {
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
        paragraphs.retain(|paragraph| !is_table_crop_spill(paragraph, &spill_tables));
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

fn is_table_crop_spill(paragraph: &PdfParagraph, tables: &[SpillTable<'_>]) -> bool {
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

fn segments_to_paragraphs_with_folio(
    segments: Vec<SegmentData>,
    heading_map: &[(f32, Option<u8>)],
    paragraph_gap_ys: &[f32],
    witnesses: &TextRepairWitnesses,
    isolated_folio_frame: Option<PageBandFrame>,
    accepted_folio: &mut Option<FolioBounds>,
) -> Vec<PdfParagraph> {
    let segments = place_script_stacks_after_bases(order_segments_in_reading_frames(segments));
    let mut paragraphs = blocks_to_paragraphs(segments, heading_map, paragraph_gap_ys);
    let row_breaks = stray_scripts::join_stray_scripts(&mut paragraphs);
    apply_text_repair_to_structure_tree_paragraphs(&mut paragraphs, true, witnesses);
    reattach_detached_list_markers(&mut paragraphs, DetachedMarkerFrame::Native);
    *accepted_folio =
        merge_native_continuations_keeping_apart(&mut paragraphs, paragraph_gap_ys, isolated_folio_frame, &row_breaks);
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

/// Merges continuation paragraphs, never across a row break a moved stray script left.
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
    #[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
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
    groups: Vec<crate::extractors::pdf::reading_order::LayoutSegmentGroup>,
    group_bounds: Vec<Option<(f32, f32, f32, f32)>>,
    classification_hints: Vec<LayoutHint>,
}

#[cfg(feature = "layout-detection")]
fn process_layout_segment_groups(
    segments: Vec<SegmentData>,
    hints: &[LayoutHint],
    wrapper_ownership: &[bool],
    context: LayoutParagraphContext<'_>,
) -> Vec<PdfParagraph> {
    let no_reorder = super::layout_debug::layout_debug_flags().no_reorder;
    let groups = crate::extractors::pdf::reading_order::plan_segment_groups_by_layout(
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
    groups: &[crate::extractors::pdf::reading_order::LayoutSegmentGroup],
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
fn segment_bbox(segment: &SegmentData) -> (f32, f32, f32, f32) {
    (
        segment.x,
        segment.y.min(segment.baseline_y),
        segment.x + segment.width,
        (segment.y + segment.height).max(segment.baseline_y + segment.height),
    )
}

#[cfg(feature = "layout-detection")]
fn layout_group_bounds(
    groups: &[crate::extractors::pdf::reading_order::LayoutSegmentGroup],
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
        if (gap > gap_threshold || advance > advance_threshold || space_after)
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
fn page_column_corridor(lines: &[SegmentData]) -> Option<(f32, f32)> {
    let mut extents: Vec<(f32, f32)> = lines
        .iter()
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
            || !base.has_same_rotation(script)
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
    if lines.is_empty() {
        return Vec::new();
    }
    let lines = place_markers_before_their_row_bodies(lines);

    let gap_info = super::classify::precompute_gap_info(heading_map);
    let visual_line_texts = visual_line_texts(&lines);
    let column_corridor = page_column_corridor(&lines);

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
            let rotation_change = !line.has_same_rotation(prev);
            let starts_new_line = rotation_change
                || (!in_extended_stack
                    && (line.upright_baseline() - prev.upright_baseline()).abs() > INLINE_STYLE_BASELINE_TOLERANCE
                    && !is_script_run_of(prev, line));
            let has_same_line_follower = lines.get(line_idx + 1).is_some_and(|next| {
                next.has_same_rotation(line)
                    && (next.upright_baseline() - line.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE
            });
            let is_list = starts_new_line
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
            // case, which `find_heading_runs` handles on its own path (GH#1809). ~keep
            let crosses_column_corridor = starts_new_line
                && column_corridor.is_some_and(|(corridor_left, corridor_right)| {
                    let (prev_left, prev_right) = prev.upright_advance_extent();
                    let (line_left, line_right) = line.upright_advance_extent();
                    (prev_right <= corridor_left && line_left >= corridor_right)
                        || (line_right <= corridor_left && prev_left >= corridor_right)
                });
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
                || crossed_gap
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

    paragraphs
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
    if !previous.has_same_rotation(next) {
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

/// Whether `next` starts where `previous` ends on its baseline, continuing the word `previous`
/// has not ended in another size: FIPS 197 draws the small caps of `SUBWORD()` as `SU`,
/// ` BWO R D` and `()`, and IRS p590b draws `59½` as `59`, a raised `1`, `/` and a smaller `2`.
/// A size change there is not a paragraph boundary, however many lines the paragraph spans. A
/// previous run that ends with a space has ended its word.
fn continues_word_on_baseline(previous: &SegmentData, next: &SegmentData) -> bool {
    if previous.is_monospace
        || next.is_monospace
        || previous.assigned_role != next.assigned_role
        || !previous.has_same_rotation(next)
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
    if !previous.has_same_rotation(next) {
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
        && base.has_same_rotation(script)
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
        && next.has_same_rotation(script)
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
        || !script.has_same_rotation(next)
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
    let mut order: Vec<usize> = ((base + 1)..segments.len().min(base + 1 + SCRIPT_STACK_WINDOW)).collect();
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
        || !root.has_same_rotation(preceding)
        || !preceding.has_same_rotation(sign_segment)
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
        .map(|(base, members)| {
            let member_spans: Vec<StackSpan<'_>> = members.iter().map(|&member| spans[member]).collect();
            let order = stack_reading_order(&spans[base], &member_spans);
            (base, order.into_iter().map(|i| members[i]).collect())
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
/// continuation's own mean character width (`width / chars`). True per-word advance
/// widths are not reachable here: `SegmentData` carries whole-segment geometry only
/// (`pdf/hierarchy/types.rs`), and a span's chars and glyph widths are dropped
/// where it is built (`pdf/native/hierarchy.rs`). The estimate is defensible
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
    let mut current_scale = segments[0].font_size.max(segments[0].height).abs();
    let mut current_count = 0usize;

    for seg in segments {
        let same_rotation = (seg.rotation_degrees - current_rotation).abs() <= f32::EPSILON;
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
    if !contains_rtl {
        segments.sort_by(|a, b| a.upright_advance_extent().0.total_cmp(&b.upright_advance_extent().0));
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

#[cfg(feature = "layout-detection")]
fn table_model_load_failed_warning(model_name: &str) -> crate::types::ProcessingWarning {
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("pdf_tables"),
        message: std::borrow::Cow::Owned(format!(
            "layout detection found table regions but the {model_name} table model could not be loaded for a \
             page; its tables were read from the page text"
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
}

#[cfg(feature = "layout-detection")]
const TABLE_MODEL_LOADERS: TableModelLoaders = TableModelLoaders {
    available: is_table_model_available,
    tatr: crate::layout::take_or_create_tatr,
    slanet: crate::layout::take_or_create_slanet,
};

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
    schemas: &'a [crate::pdf::native::table::repeated_schema_header::VerifiedSchema],
}

/// Ruled count and completed-table mask for the native tables handed to the
/// structure pipeline. ~keep
pub(crate) struct NativeTablePlan<'a> {
    pub(crate) ruled_count: usize,
    pub(crate) complete: &'a [bool],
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
}

pub(crate) fn extract_document_structure_from_native_pages(
    native_document: &xberg_native_pdf::PdfDocument,
    mut native_pages: Vec<crate::pdf::native::hierarchy::script_evidence::NativePageSegments>,
    table_sources: &[&crate::pdf::native::table::source_members::TableSources],
    table_plan: NativeTablePlan<'_>,
    schemas: &[crate::pdf::native::table::repeated_schema_header::VerifiedSchema],
    config: SegmentStructureConfig<'_>,
) -> Result<crate::types::internal::InternalDocument> {
    let _span =
        tracing::debug_span!(target: "xberg::pdf", "xberg::pdf::structure_pipeline", pages = native_pages.len())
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
mod native_math_formula_tests {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement, NATIVE_MATH_FORMULA_ATTRIBUTE};

    /// Only a formula whose text still carries the native math rebuild's sentinels is marked.
    #[test]
    fn only_a_formula_the_native_math_rebuild_wrote_is_marked() {
        let rebuilt = format!("{DISPLAY_OPEN}x^{{2}}{DISPLAY_CLOSE}");
        let mut doc = InternalDocument::default();
        for (kind, text) in [
            (ElementKind::Formula, rebuilt.as_str()),
            (ElementKind::Formula, "x 2"),
            (ElementKind::Paragraph, rebuilt.as_str()),
        ] {
            doc.elements.push(InternalElement::text(kind, text, 0));
        }
        super::mark_native_math_formulas(&mut doc);
        let marked: Vec<bool> = doc
            .elements
            .iter()
            .map(|element| {
                element
                    .attributes
                    .as_ref()
                    .is_some_and(|attributes| attributes.contains_key(NATIVE_MATH_FORMULA_ATTRIBUTE))
            })
            .collect();
        assert_eq!(marked, [true, false, false]);
    }
}

fn build_document_structure_with_native(
    mut all_page_segments: Vec<Vec<SegmentData>>,
    native_pages: Option<Vec<crate::pdf::native::hierarchy::script_evidence::NativePageSegments>>,
    native_document: Option<&xberg_native_pdf::PdfDocument>,
    native_tables: NativeTableInputs<'_>,
    config: SegmentStructureConfig<'_>,
    #[cfg(feature = "layout-detection")] loaders: TableModelLoaders,
) -> Result<crate::types::internal::InternalDocument> {
    let NativeTableInputs {
        sources: table_sources,
        ruled_count: ruled_table_count,
        complete: complete_table_mask,
        schemas,
    } = native_tables;
    let SegmentStructureConfig {
        k_clusters,
        tables,
        outline_entries,
        strip_repeating_text,
        include_headers,
        include_footers,
        include_footnotes,
        include_watermarks,
        used_structure_tree,
        ocr_text,
        image_positions,
        images,
        inject_placeholders,
        layout_hints,
        allow_single_column,
        cancel_token,
        #[cfg(feature = "layout-detection")]
        layout_images,
        #[cfg(feature = "layout-detection")]
        layout_results,
        #[cfg(feature = "layout-detection")]
        table_model,
        #[cfg(feature = "layout-detection")]
        table_overlap_preference,
        #[cfg(feature = "layout-detection")]
        acceleration,
        #[cfg(feature = "layout-detection")]
        session_thread_budget,
        #[cfg(feature = "layout-detection")]
        split_at_formula_regions,
    } = config;
    let page_count = all_page_segments.len();
    tracing::debug!(
        page_count,
        used_structure_tree,
        "native structure pipeline: starting from pre-extracted segments"
    );

    let struct_tree_results: Vec<Option<Vec<PdfParagraph>>> = vec![None; page_count];
    let heuristic_pages: Vec<usize> = (0..page_count).collect();

    let (heading_map, doc_body_font_size, bold_heading_body_font_size) = if used_structure_tree {
        let mut heading_map = build_heading_map_from_assigned_roles(&all_page_segments);
        if !suppress_all_heading_roles_when_sparse_and_untrusted(&mut heading_map, &mut all_page_segments)
            && promote_untagged_document_title(&mut heading_map, &all_page_segments)
        {
            demote_assigned_roles(&mut all_page_segments);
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
            build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, k_clusters)?;
        let doc_body_font_size: Option<f32> = heading_map
            .iter()
            .find(|(_, level)| level.is_none())
            .map(|(size, _)| *size);
        let bold_heading_body_font_size =
            body_cluster_font_size(&heading_map, &all_page_segments).or(doc_body_font_size);
        (heading_map, doc_body_font_size, bold_heading_body_font_size)
    };

    let page_band_frames = document_page_band_frames(native_document, &all_page_segments);
    let page_heights: Vec<f32> = page_band_frames.iter().map(|frame| frame.height()).collect();

    let mut layout_tables: Vec<crate::types::Table> = Vec::new();
    #[cfg(feature = "layout-detection")]
    let mut table_grid_sidecars = Vec::new();
    #[cfg(feature = "layout-detection")]
    let mut table_model_warning = None;
    if let Some(hints_pages) = layout_hints {
        struct TablePageData {
            page_idx: usize,
            words: Vec<crate::pdf::table_reconstruct::HocrWord>,
            page_height: f32,
        }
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
            let ml_table_hints: Vec<&LayoutHint> = hints
                .iter()
                .filter(|h| h.class_name == super::types::LayoutHintClass::Table)
                .collect();
            let has_table_hint = !ml_table_hints.is_empty();
            #[cfg(feature = "layout-detection")]
            let page_height = layout_results
                .and_then(|results| results.get(page_idx))
                .map(|pr| pr.page_height_pts)
                .unwrap_or(page_heights[page_idx]);
            #[cfg(not(feature = "layout-detection"))]
            let page_height = page_heights[page_idx];
            let words = crate::pdf::table_reconstruct::segments_to_words(&all_page_segments[page_idx], page_height);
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
                });
            }
        }

        #[cfg(feature = "layout-detection")]
        {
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

            // The availability probe loads the model, so skip it when no page has a table to recognise.
            let has_table_model = if use_model_inference && !table_pages.is_empty() {
                let available = (loaders.available)(table_model, acceleration, session_thread_budget);

                if !available {
                    table_model_warning =
                        Some(crate::layout::table_model_unavailable_warning("pdf_tables", model_name));
                }
                available
            } else {
                false
            };
            let heuristic_tables = |tp: &TablePageData| {
                super::regions::extract_tables_from_layout_hints(
                    &tp.words,
                    &hints_pages[tp.page_idx],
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
                    let recognized_tables: Vec<super::table_grid::RecognizedNativeTables> = table_pages
                        .iter()
                        .map(|tp| {
                            if let Some(variant) = slanet_variant {
                                let Some(mut slanet) = (loaders.slanet)(variant, acceleration, session_thread_budget)
                                else {
                                    tracing::warn!("SLANeXT model unavailable in worker thread");
                                    table_model_warning
                                        .get_or_insert_with(|| table_model_load_failed_warning(model_name));
                                    return heuristic_tables(tp).into();
                                };

                                if let (Some(page_image), Some(page_result)) =
                                    (images.get(tp.page_idx), results.get(tp.page_idx))
                                {
                                    let hints = &hints_pages[tp.page_idx];
                                    let mut classifier_pair = if is_auto {
                                        match (
                                            crate::layout::take_or_create_table_classifier(
                                                acceleration,
                                                session_thread_budget,
                                            ),
                                            crate::layout::take_or_create_slanet(
                                                "slanet_wireless",
                                                acceleration,
                                                session_thread_budget,
                                            ),
                                        ) {
                                            (Some(classifier), Some(alternate)) => Some((classifier, alternate)),
                                            _ => None,
                                        }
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
                                let Some(mut tatr) = (loaders.tatr)(acceleration, session_thread_budget) else {
                                    tracing::warn!("TATR model unavailable in worker thread");
                                    table_model_warning
                                        .get_or_insert_with(|| table_model_load_failed_warning(model_name));
                                    return heuristic_tables(tp).into();
                                };

                                if let (Some(page_image), Some(page_result)) =
                                    (images.get(tp.page_idx), results.get(tp.page_idx))
                                {
                                    let hints = &hints_pages[tp.page_idx];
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
                        })
                        .collect();
                    #[cfg(target_arch = "wasm32")]
                    let recognized_tables: Vec<super::table_grid::RecognizedNativeTables> = table_pages
                        .iter()
                        .map(|tp| {
                            if let (Some(page_image), Some(page_result)) =
                                (images.get(tp.page_idx), results.get(tp.page_idx))
                            {
                                let hints = &hints_pages[tp.page_idx];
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
                    for tp in &table_pages {
                        if cancel_token.is_some_and(|t| t.is_cancelled()) {
                            tracing::debug!("native structure pipeline: cancelled during heuristic table extraction");
                            break;
                        }
                        layout_tables.extend(heuristic_tables(tp));
                    }
                }
            } else {
                for tp in &table_pages {
                    if cancel_token.is_some_and(|t| t.is_cancelled()) {
                        tracing::debug!("native structure pipeline: cancelled during heuristic table extraction");
                        break;
                    }
                    layout_tables.extend(heuristic_tables(tp));
                }
            }
        }

        #[cfg(not(feature = "layout-detection"))]
        for tp in &table_pages {
            if cancel_token.is_some_and(|t| t.is_cancelled()) {
                tracing::debug!("native structure pipeline: cancelled during heuristic table extraction");
                break;
            }
            let hints = &hints_pages[tp.page_idx];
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

    #[cfg(feature = "layout-detection")]
    let overlap_preference = table_overlap_preference;
    #[cfg(not(feature = "layout-detection"))]
    let overlap_preference = crate::core::config::layout::TableOverlapPreference::Content;
    // A layout model can classify the page letterhead as a table. Reject it
    // before the emission/suppression map so its bbox cannot hide the source
    // text; the real layout table keeps its cells and grid. ~keep
    #[cfg(feature = "layout-detection")]
    let layout_table_has_grid = |table: &crate::types::Table| {
        table_grid_sidecars.iter().any(|sidecar| {
            sidecar.table.page_number == table.page_number
                && sidecar.table.bounding_box == table.bounding_box
                && sidecar.table.cells == table.cells
        })
    };
    #[cfg(not(feature = "layout-detection"))]
    let layout_table_has_grid = |_: &crate::types::Table| false;
    let layout_page_height = |table: &crate::types::Table| {
        page_heights
            .get((table.page_number.saturating_sub(1)) as usize)
            .copied()
    };
    let layout_table_count = layout_tables.len();
    layout_tables.retain(|table| {
        layout_table_has_grid(table)
            || !crate::pdf::table_normalize::is_page_letterhead_table(table, layout_page_height(table))
    });
    // A layout table with a grid sidecar is exempt above, so no sidecar can
    // outlive its rejected table. ~keep
    if layout_tables.len() != layout_table_count {
        tracing::debug!(
            rejected = layout_table_count - layout_tables.len(),
            "rejected layout page letterhead table(s)"
        );
    }

    let stitched_native_tables = stitch_fragmented_tables(
        tables.to_vec(),
        &all_page_segments,
        ruled_table_count,
        complete_table_mask,
    );
    let mut emitted_tables = prepare_emitted_tables(
        &stitched_native_tables,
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
                !keys.contains(&crate::pdf::native::hierarchy::script_evidence::SegmentKey::from(
                    segment,
                ))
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
    if let Some(pages) = &native_pages {
        for (page_index, page) in pages.iter().enumerate() {
            let (Some(tables), Some(segments)) = (
                extracted_table_bboxes_by_page.get(&page_index),
                all_page_segments.get_mut(page_index),
            ) else {
                continue;
            };
            let upright =
                native_document.is_some_and(|document| matches!(document.get_page_rotation(page_index), Ok(0)));
            restore_table_claimed_band_runs(segments, &page.band_untyped, tables, upright);
        }
    }

    #[cfg(feature = "layout-detection")]
    let validations_by_page: ahash::AHashMap<usize, Vec<super::regions::layout_validation::RegionValidation>> = {
        let mut map = ahash::AHashMap::new();
        if let (Some(images), Some(results), Some(hints_pages)) = (layout_images, layout_results, layout_hints) {
            for page_idx in 0..page_count {
                if let (Some(img), Some(res), Some(hints)) =
                    (images.get(page_idx), results.get(page_idx), hints_pages.get(page_idx))
                {
                    let validations = super::regions::layout_validation::validate_page_regions(img, hints, res);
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
    #[cfg(feature = "layout-detection")]
    let effective_layout_hints = layout_hints;
    #[cfg(feature = "layout-detection")]
    let native_layout_projections: Vec<Option<NativeLayoutProjection>> = (0..page_count)
        .map(|page_index| {
            let hints = effective_layout_hints.and_then(|pages| pages.get(page_index))?;
            let validations = validations_by_page
                .get(&page_index)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let wrapper_ownership = wrapper_ownership_by_hint(hints, validations);
            if !crate::extractors::pdf::reading_order::has_eligible_layout_hints(hints, &wrapper_ownership) {
                return None;
            }

            let table_bboxes = extracted_table_bboxes_by_page
                .get(&page_index)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let projected_segments =
                filter_segments_by_table_bboxes(all_page_segments[page_index].clone(), table_bboxes);
            let no_reorder = super::layout_debug::layout_debug_flags().no_reorder;
            let page_width_pts = layout_results
                .and_then(|results| results.get(page_index))
                .map(|result| result.page_width_pts);
            let groups = crate::extractors::pdf::reading_order::plan_segment_groups_by_layout(
                &projected_segments,
                hints,
                &wrapper_ownership,
                no_reorder,
                page_width_pts,
            );
            let group_bounds = layout_group_bounds(&groups, &projected_segments);
            Some(NativeLayoutProjection {
                groups,
                group_bounds,
                classification_hints: regular_layout_hints(hints),
            })
        })
        .collect();
    let witnesses = TextRepairWitnesses {
        hyphens: collect_hyphen_witnesses(&all_page_segments),
        words: collect_word_witnesses(&all_page_segments),
        ocr_text,
    };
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
                            Some(PageBandFrame::from_height(layout.page_height_pts))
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
            input.paragraph_gap_ys = compute_paragraph_gap_ys(&input.heuristic_segments);
            let mut accepted_folio = None;
            let paragraphs = process_single_page_with_folio(
                input,
                &heading_map,
                doc_body_font_size,
                &witnesses,
                &mut accepted_folio,
            );
            (paragraphs, accepted_folio)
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
    let (mut all_page_paragraphs, accepted_folios): (Vec<_>, Vec<_>) =
        page_inputs.into_par_iter().map(process_page).unzip();
    #[cfg(target_arch = "wasm32")]
    let (mut all_page_paragraphs, accepted_folios): (Vec<_>, Vec<_>) =
        page_inputs.into_iter().map(process_page).unzip();
    #[cfg(not(feature = "layout-detection"))]
    let _ = accepted_folios;

    if !used_structure_tree {
        for (page_index, paragraphs) in all_page_paragraphs.iter_mut().enumerate() {
            let page_hints = layout_hints.and_then(|pages| pages.get(page_index));
            if page_hints.is_none_or(Vec::is_empty) {
                super::paragraphs::reattach_chart_legend_markers(paragraphs);
            }
        }
    }

    if !used_structure_tree && outline_entries.is_empty() {
        refine_existing_font_heading_tiers(&mut all_page_paragraphs);
    }
    refine_heading_hierarchy(&mut all_page_paragraphs);
    demote_unnumbered_subsections(&mut all_page_paragraphs);
    demote_heading_runs(&mut all_page_paragraphs);
    split_colon_semicolon_run_in_lists(&mut all_page_paragraphs);

    if !used_structure_tree {
        classify_running_margin_regions(
            &mut all_page_paragraphs,
            &page_band_frames,
            include_headers,
            include_footers,
            layout_hints,
        );
    }
    if strip_repeating_text {
        mark_cross_page_repeating_text(
            &mut all_page_paragraphs,
            &page_band_frames,
            include_headers,
            include_footers,
        );
        mark_cross_page_repeating_short_text(&mut all_page_paragraphs);
    }
    if !include_watermarks {
        mark_arxiv_noise(&mut all_page_paragraphs);
    }
    recover_headings_from_outline(&mut all_page_paragraphs, outline_entries);
    // Runs after heading recovery (so recovered headings are excluded) and
    // immediately before the deletion pass it feeds. It needs every page in
    // hand, which is why it cannot live in `process_single_page`. OCR text keeps its page
    // numbers (`page_number`'s module docs): the OCR heading pass is discarded unless every
    // character of its input survives, so deleting "Page 3 of 5" here threw away all of
    // nougat_005's headings. ~keep
    if !ocr_text {
        mark_validated_page_numbers(
            &mut all_page_paragraphs,
            &page_heights,
            include_headers,
            include_footers,
        );
    }
    for page in &mut all_page_paragraphs {
        retain_page_furniture_safely(page);
    }
    if strip_repeating_text {
        deduplicate_paragraphs(&mut all_page_paragraphs, &extracted_table_bboxes_by_page);
    }
    compact_final_heading_hierarchy(&mut all_page_paragraphs);
    promote_repeated_body_size_bold_headings(&mut all_page_paragraphs, bold_heading_body_font_size);
    if !used_structure_tree {
        level_numbered_headings_by_depth(&mut all_page_paragraphs);
        level_outline_enumerated_headings(&mut all_page_paragraphs, bold_heading_body_font_size);
    }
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
    suppress_table_dominant_paragraph_spill(&mut all_page_paragraphs, &emitted_tables);
    // Native semantic roles are finalized in source order before the
    // independent layout geometry projection controls final reading order.
    reorder_pages_by_layout_region(&mut all_page_paragraphs);
    // After layout projection, which addresses paragraphs by position; this pass folds some. ~keep
    super::references::mark_author_year_bibliography_entries(&mut all_page_paragraphs);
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
        for (paragraphs, page) in all_page_paragraphs.iter_mut().zip(native_pages) {
            script_evidence::associate_surviving_suffixes(paragraphs, &page);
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
                            .filter(|(_, segment)| {
                                &crate::pdf::native::hierarchy::script_evidence::SegmentKey::from(*segment) == glyph
                            })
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
    let total_paragraphs: usize = all_page_paragraphs.iter().map(|p| p.len()).sum();
    tracing::debug!(
        total_paragraphs,
        heading_map_len = heading_map.len(),
        "native structure pipeline: paragraph extraction complete, assembling document"
    );

    let effective_image_positions = if inject_placeholders { image_positions } else { &[] };
    let mut doc = crate::pdf::structure::assembly::assemble_internal_document_with_inline_math(
        all_page_paragraphs,
        &emitted_tables,
        images,
        effective_image_positions,
        &witnesses.hyphens,
        !ocr_text,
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
    for step in 0..3 {
        let repaired = match step {
            0 => repair_contextual_ligatures_mapped(&elem.text, true),
            1 => expand_ligatures_mapped(&elem.text, true, ocr_text),
            _ => normalize_unicode_text_mapped(&elem.text, true),
        };
        remap_repaired_annotations(&mut elem.annotations, &repaired.replacements);
        if let Cow::Owned(normalized) = repaired.text {
            elem.text = normalized;
        }
    }
}

fn normalize_unannotated_element_text(elem: &mut crate::types::internal::InternalElement, ocr_text: bool) {
    let t1 = repair_contextual_ligatures(&elem.text);
    let t2 = expand_ligatures(&t1, ocr_text);
    let t3 = normalize_unicode_text(&t2);
    if let Cow::Owned(normalized) = t3 {
        elem.text = normalized;
    } else if let Cow::Owned(normalized) = t2 {
        elem.text = normalized;
    } else if let Cow::Owned(normalized) = t1 {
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
mod annotation_text_repair_tests {
    use crate::types::internal::InternalElement;
    use crate::types::internal_builder::InternalDocumentBuilder;
    use crate::types::{AnnotationKind, TextAnnotation};

    fn annotation(text: &str, token: &str, kind: AnnotationKind) -> TextAnnotation {
        let start = text.find(token).expect("source token is present") as u32;
        TextAnnotation {
            start,
            end: start + token.len() as u32,
            kind,
        }
    }

    fn normalized(text: &str, annotations: Vec<TextAnnotation>) -> InternalElement {
        normalized_from(text, annotations, false)
    }

    fn normalized_from(text: &str, annotations: Vec<TextAnnotation>, ocr_text: bool) -> InternalElement {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph(text, annotations, None, None);
        let mut element = builder.build().elements.pop().unwrap();
        super::normalize_element_text(&mut element, ocr_text);
        element
    }

    #[test]
    fn a_ligature_code_point_before_a_space_joins_its_word_only_in_ocr_text_on_both_repair_paths() {
        // Native text expands ligatures at decode, so this pass sees the code point only in OCR and
        // structure-tree text. OCR has no glyph geometry, so its space is absorbed; other text keeps it.
        for (ocr_text, expected) in [(true, "field"), (false, "fi eld")] {
            assert_eq!(normalized_from("\u{FB01} eld", Vec::new(), ocr_text).text, expected);
            let annotated = normalized_from(
                "\u{FB01} eld",
                vec![annotation("\u{FB01} eld", "eld", AnnotationKind::Bold)],
                ocr_text,
            );
            assert_eq!(annotated.text, expected);
            let witnesses = super::TextRepairWitnesses {
                ocr_text,
                ..Default::default()
            };
            assert_eq!(super::fused_text_repairs("\u{FB01} eld", &witnesses), expected);
        }
    }

    #[cfg(feature = "formula-recognition")]
    #[test]
    fn a_glyph_offset_follows_its_paragraph_through_sentinel_resolution() {
        use crate::pdf::native::math_latex::sentinels::{INLINE_CLOSE, INLINE_OPEN};
        let source = format!("so {INLINE_OPEN}x^{{2}}{INLINE_CLOSE} and V(\u{03c8}m) \u{2192} +\u{221e}.");
        let offset = source.find('V').unwrap();
        for element_text in [
            "so $x^{2}$ and V(\u{03c8}m) \u{2192} +\u{221e}.",
            "so x^{2} and V(\u{03c8}m) \u{2192} +\u{221e}.",
        ] {
            let moved = super::glyph_offset_in_element(&source, offset, element_text).expect("same paragraph");
            assert_eq!(&element_text[moved..moved + 1], "V");
        }
        assert_eq!(
            super::glyph_offset_in_element(&source, offset, "another paragraph"),
            None
        );
        assert_eq!(super::glyph_offset_in_element("plain V", 6, "plain V"), Some(6));
    }

    #[test]
    fn unicode_hyphens_map_to_ascii_with_annotations_on_both_repair_paths() {
        let source = "a cross\u{2011}page \u{2010} ﬁ bold";
        let expected = "a cross-page - fi bold";
        assert_eq!(normalized(source, Vec::new()).text, expected);
        let result = normalized(
            source,
            vec![
                annotation(source, "cross\u{2011}page", AnnotationKind::Italic),
                annotation(source, "bold", AnnotationKind::Bold),
            ],
        );
        assert_eq!(result.text, expected);
        assert_eq!(
            result.annotations,
            vec![
                annotation(expected, "cross-page", AnnotationKind::Italic),
                annotation(expected, "bold", AnnotationKind::Bold),
            ]
        );
    }

    #[test]
    fn expansion_preserves_script_and_overlapping_style_byte_ranges() {
        let source = "a*z mod (231-1)";
        let expected = "attz mod (231-1)";
        let ranges = |text| {
            vec![
                annotation(text, "31", AnnotationKind::Superscript),
                annotation(text, text, AnnotationKind::Bold),
                annotation(
                    text,
                    if text == source { "a*z" } else { "attz" },
                    AnnotationKind::Italic,
                ),
                annotation(text, "mod", AnnotationKind::Underline),
            ]
        };
        let result = normalized(source, ranges(source));
        assert_eq!(result.text, expected);
        assert_eq!(result.annotations, ranges(expected));
    }

    #[test]
    fn contraction_and_ligature_expansion_preserve_script_ranges() {
        let source = "‘ﬁ eld’ 231";
        // The space stays: a known limit of extractor text, which cannot be told from an authored space.
        let expected = "'fi eld' 231";
        let result = normalized(
            source,
            vec![
                annotation(source, "31", AnnotationKind::Superscript),
                annotation(source, "‘ﬁ eld’", AnnotationKind::Bold),
                annotation(source, "eld", AnnotationKind::Italic),
            ],
        );
        assert_eq!(result.text, expected);
        assert_eq!(
            result.annotations,
            vec![
                annotation(expected, "31", AnnotationKind::Superscript),
                annotation(expected, "'fi eld'", AnnotationKind::Bold),
                annotation(expected, "eld", AnnotationKind::Italic),
            ]
        );
    }

    #[test]
    fn ocr_space_absorption_remaps_annotation_ranges() {
        let source = "\u{FB01} eld 31";
        let result = normalized_from(
            source,
            vec![
                annotation(source, "eld", AnnotationKind::Italic),
                annotation(source, "31", AnnotationKind::Superscript),
            ],
            true,
        );
        assert_eq!(result.text, "field 31");
        assert_eq!(
            result.annotations,
            vec![
                annotation("field 31", "eld", AnnotationKind::Italic),
                annotation("field 31", "31", AnnotationKind::Superscript),
            ]
        );
    }

    #[test]
    fn multibyte_prefix_and_unrelated_annotation_keep_their_boundaries() {
        let source = "é #ne 31";
        let expected = "é fine 31";
        let ranges = |text| {
            vec![
                annotation(text, "é", AnnotationKind::Italic),
                annotation(text, "31", AnnotationKind::Superscript),
                annotation(text, text, AnnotationKind::Bold),
            ]
        };
        let result = normalized(source, ranges(source));
        assert_eq!(result.text, expected);
        assert_eq!(result.annotations, ranges(expected));
    }

    #[test]
    fn boundaries_inside_replaced_ligature_cover_the_expansion() {
        let source = "ﬃ x";
        let result = normalized(
            source,
            vec![
                TextAnnotation {
                    start: 1,
                    end: 2,
                    kind: AnnotationKind::Superscript,
                },
                TextAnnotation {
                    start: 3,
                    end: 4,
                    kind: AnnotationKind::Underline,
                },
                annotation(source, source, AnnotationKind::Bold),
            ],
        );
        assert_eq!(result.text, "ffi x");
        assert_eq!(
            result.annotations,
            vec![
                TextAnnotation {
                    start: 0,
                    end: 3,
                    kind: AnnotationKind::Superscript
                },
                TextAnnotation {
                    start: 3,
                    end: 4,
                    kind: AnnotationKind::Underline
                },
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Bold
                },
            ]
        );
    }

    #[test]
    fn unchanged_text_keeps_all_original_annotation_ranges() {
        let source = "é atom 31";
        let annotations = vec![
            annotation(source, "é", AnnotationKind::Italic),
            annotation(source, "31", AnnotationKind::Superscript),
        ];
        let result = normalized(source, annotations.clone());
        assert_eq!(result.text, source);
        assert_eq!(result.annotations, annotations);
    }
}

/// Maximum vertical gap (PDF points) between one fragment's bottom edge and the
/// next fragment's top edge for the two to be considered the same physical
/// table split by `native::table`'s row-gap clustering.
const TABLE_STITCH_Y_GAP_TOLERANCE_PTS: f64 = 4.0;
/// Maximum difference in a chain's shared left/right edge for two fragments to
/// be considered the same table (rather than two unrelated tables that happen
/// to sit close together vertically).
const TABLE_STITCH_X_TOLERANCE_PTS: f64 = 6.0;
/// Bound on fragments merged into one stitched chain. Real continuation splits
/// rarely exceed a handful of fragments; this caps the (already page-scoped,
/// already `native::table::MAX_REGIONS_PER_PAGE`-bounded) chain walk.
const TABLE_STITCH_MAX_CHAIN_FRAGMENTS: usize = 12;
/// Bound on additional data rows the trailing-continuation recovery pass will
/// attempt to pull from raw page segments below a stitched chain's last known
/// fragment. Keeps the scan from reading arbitrarily far down the page.
const TABLE_STITCH_TRAILING_RECOVERY_MAX_ROWS: usize = 6;
/// Row-gap multiplier used to split recovered trailing words into per-entity
/// bands. Mirrors `native::table::cluster_words_into_vertical_regions`'s
/// `row_gap_split`; reimplemented here because that clustering helper is
/// private to the `native::table` module, which this pass cannot depend on.
const TABLE_STITCH_TRAILING_ROW_GAP_MULTIPLIER: f32 = 1.8;

/// Stitch table fragments that `native::table`'s row-gap region clustering split
/// out of one physical table back into a single table.
///
/// `native::table::cluster_words_into_vertical_regions` splits a page's words
/// into regions at any row-gap exceeding `median_height * 1.8`. A table whose
/// header wraps onto several lines, or whose rows are visually separated by
/// generous line spacing, can land in several such regions — each one then
/// independently goes through header/data-row post-processing, which corrupts
/// a real multi-line header (see `post_process_table_inner`'s header cap) and
/// mis-promotes a lone data row to a fake header. This pass reassembles those
/// fragments after the fact: each fragment's own rows are themselves raw
/// word-wrapped sub-lines of a single logical row (there is no reliable way to
/// tell, post hoc, which fragment "really" had a header split correctly), so
/// stitching column-merges every fragment's rows into exactly one row — the
/// topmost fragment in a chain becomes the header, the rest become data rows —
/// and then attempts to recover any trailing data rows that fell below the
/// last known fragment without ever becoming a table fragment at all (e.g.
/// because the row-gap clustering merged them into an unrelated, rejected
/// region).
///
/// Bounded to avoid quadratic blowup: fragments are grouped by page first (an
/// `O(n)` pass), and each page's fragment list is walked once after an
/// `O(m log m)` sort, with the inner chain-adjacency check bounded by
/// `TABLE_STITCH_MAX_CHAIN_FRAGMENTS`. `native::table::MAX_REGIONS_PER_PAGE`
/// already caps how many fragments a single page can contribute.
fn stitch_fragmented_tables(
    tables: Vec<crate::types::Table>,
    all_page_segments: &[Vec<SegmentData>],
    // Extraction appends heuristic fragments after the ruled tables. ~keep
    ruled_table_count: usize,
    complete_tables: &[bool],
) -> Vec<crate::types::Table> {
    let mut by_page: ahash::AHashMap<u32, Vec<(crate::types::Table, bool, bool)>> = ahash::AHashMap::new();
    let mut unbboxed = Vec::new();
    for (index, table) in tables.into_iter().enumerate() {
        if table.bounding_box.is_some() {
            let complete = complete_tables.get(index).copied().unwrap_or(false);
            by_page
                .entry(table.page_number)
                .or_default()
                .push((table, index < ruled_table_count, complete));
        } else {
            unbboxed.push(table);
        }
    }

    let mut result = unbboxed;
    let mut page_numbers: Vec<u32> = by_page.keys().copied().collect();
    page_numbers.sort_unstable();
    for page_number in page_numbers {
        if let Some(page_tables) = by_page.remove(&page_number) {
            result.extend(stitch_page_tables(page_tables, all_page_segments));
        }
    }
    result
}

/// Assign a stable, deterministic `table_id` to every table in `tables`, in the given order.
///
/// Ids are sequential (`"table-1"`, `"table-2"`, ...) rather than derived from
/// randomness or wall-clock time, so the same input document always produces
/// the same ids. Must run over the final, post-dedup set of tables a document
/// will actually emit (see [`prepare_emitted_tables`]) — running it any
/// earlier, e.g. over native tables alone, would leave layout-detected tables
/// that survive dedup without an id.
///
/// Fragments of one physical table that [`stitch_page_tables`] merged into a
/// single [`crate::types::Table`] naturally share one id, since by this point
/// they are already one entry; distinct tables receive distinct ids because
/// they remain distinct entries. Cross-page continuations of one physical
/// table are not linked: [`fragments_are_stitchable`] only merges fragments on
/// the same page, so a table split across a page boundary is intentionally
/// emitted as separate `tables[]` entries with separate ids today. Sharing an
/// id across page-boundary fragments is a known possible future extension,
/// not attempted here.
fn assign_deterministic_table_ids(tables: &mut [crate::types::Table]) {
    for (index, table) in tables.iter_mut().enumerate() {
        table.table_id = Some(format!("table-{}", index + 1));
    }
}

/// Stitch one page's table fragments. See [`stitch_fragmented_tables`].
fn stitch_page_tables(
    mut fragments: Vec<(crate::types::Table, bool, bool)>,
    all_page_segments: &[Vec<SegmentData>],
) -> Vec<crate::types::Table> {
    fragments.sort_by(|a, b| {
        let a_top = a.0.bounding_box.map_or(f64::MIN, |bbox| bbox.y1);
        let b_top = b.0.bounding_box.map_or(f64::MIN, |bbox| bbox.y1);
        b_top.total_cmp(&a_top)
    });

    let completed_bboxes: Vec<crate::types::BoundingBox> = fragments
        .iter()
        .filter(|(_, _, complete)| *complete)
        .filter_map(|(table, _, _)| table.bounding_box)
        .collect();
    let mut output = Vec::with_capacity(fragments.len());
    let mut index = 0;
    while index < fragments.len() {
        let mut chain_end = index + 1;
        while chain_end < fragments.len()
            && chain_end - index < TABLE_STITCH_MAX_CHAIN_FRAGMENTS
            && fragments_are_stitchable(&fragments[chain_end - 1], &fragments[chain_end])
        {
            chain_end += 1;
        }

        if chain_end - index >= 2 {
            let chain = fragments[index..chain_end]
                .iter()
                .map(|(table, _, _)| table.clone())
                .collect();
            output.push(merge_table_chain(chain, all_page_segments, &completed_bboxes));
        } else {
            output.push(fragments[index].0.clone());
        }
        index = chain_end;
    }
    output
}

/// Whether `next` is the vertically-adjacent continuation of `prev` within one
/// stitch chain: same page, same column count, near-zero row gap, and matching
/// left/right edges.
fn fragments_are_stitchable(
    (prev, prev_ruled, prev_complete): &(crate::types::Table, bool, bool),
    (next, next_ruled, next_complete): &(crate::types::Table, bool, bool),
) -> bool {
    if prev.page_number != next.page_number {
        return false;
    }
    // A completed rejoined table already holds its logical rows; stitching
    // would collapse it back into a single row. ~keep
    if *prev_complete || *next_complete {
        return false;
    }
    let (Some(a), Some(b)) = (prev.bounding_box, next.bounding_box) else {
        return false;
    };

    // Touching ruled regions have a shared boundary. Wrapping them collapses their physical rows. ~keep
    if *prev_ruled && *next_ruled && a.y0.total_cmp(&b.y1).is_eq() {
        return false;
    }

    let prev_cols = prev.cells.first().map_or(0, Vec::len);
    let next_cols = next.cells.first().map_or(0, Vec::len);
    if prev_cols == 0 || prev_cols != next_cols {
        return false;
    }

    (a.y0 - b.y1).abs() <= TABLE_STITCH_Y_GAP_TOLERANCE_PTS
        && (a.x0 - b.x0).abs() <= TABLE_STITCH_X_TOLERANCE_PTS
        && (a.x1 - b.x1).abs() <= TABLE_STITCH_X_TOLERANCE_PTS
}

/// Merge a chain of >= 2 stitchable fragments into one table.
///
/// The topmost fragment's rows collapse into the first row; every other
/// fragment's rows collapse into one data row apiece. See
/// [`stitch_fragmented_tables`] for why a whole-fragment column merge is used
/// instead of trying to re-derive a header/data split.
fn merge_table_chain(
    chain: Vec<crate::types::Table>,
    all_page_segments: &[Vec<SegmentData>],
    completed_bboxes: &[crate::types::BoundingBox],
) -> crate::types::Table {
    let column_count = chain
        .iter()
        .filter_map(|table| table.cells.first())
        .map(Vec::len)
        .max()
        .unwrap_or(0);

    let page_number = chain[0].page_number;
    let mut bbox = chain
        .iter()
        .find_map(|table| table.bounding_box)
        .unwrap_or(crate::types::BoundingBox {
            x0: 0.0,
            y0: 0.0,
            x1: 0.0,
            y1: 0.0,
        });
    for table in &chain {
        if let Some(b) = table.bounding_box {
            bbox.x0 = bbox.x0.min(b.x0);
            bbox.x1 = bbox.x1.max(b.x1);
            bbox.y0 = bbox.y0.min(b.y0);
            bbox.y1 = bbox.y1.max(b.y1);
        }
    }

    let mut rows: Vec<Vec<String>> = chain
        .iter()
        .map(|table| crate::pdf::table_reconstruct::merge_rows_columnwise(&table.cells, column_count))
        .collect();

    if let Some(page_segments) = all_page_segments.get((page_number.saturating_sub(1)) as usize) {
        recover_trailing_continuation_rows(&mut rows, &mut bbox, column_count, page_segments, completed_bboxes);
    }

    let markdown = crate::pdf::table_reconstruct::table_to_markdown(&rows);
    let columns = if chain[0].has_header_row() {
        rows.first().cloned()
    } else {
        chain.iter().find_map(|table| table.columns.clone())
    };
    crate::types::Table {
        cells: rows,
        markdown,
        page_number,
        bounding_box: Some(bbox),
        columns,
        ..Default::default()
    }
}

/// Recover trailing data rows that never became their own table fragment.
///
/// `native::table`'s region clustering sometimes merges the last entities of a
/// fragmented table into a region with unrelated following content (or drops
/// them entirely when the merged region fails `post_process_table`
/// validation), so those rows leak into the document as plain paragraph text
/// instead of table data. This scans the raw page segments strictly below the
/// stitched chain's known bottom edge, within its column span, and — bounded
/// by [`TABLE_STITCH_TRAILING_RECOVERY_MAX_ROWS`] iterations — pulls one
/// row-gap-bounded entity band at a time. A band is only accepted if
/// reconstructing it independently yields the same column count as the
/// stitched table; any mismatch (e.g. the band actually contains an unrelated
/// heading below the table) stops recovery immediately rather than skipping
/// past it, since skipping risks pulling in arbitrary downstream content.
fn recover_trailing_continuation_rows(
    rows: &mut Vec<Vec<String>>,
    bbox: &mut crate::types::BoundingBox,
    column_count: usize,
    page_segments: &[SegmentData],
    completed_bboxes: &[crate::types::BoundingBox],
) {
    if column_count == 0 || page_segments.is_empty() {
        return;
    }

    let page_height = page_segments
        .iter()
        .map(|s| s.y + s.height)
        .fold(0.0_f32, f32::max)
        .max(792.0);
    let x_lo = (bbox.x0 - TABLE_STITCH_X_TOLERANCE_PTS) as f32;
    let x_hi = (bbox.x1 + TABLE_STITCH_X_TOLERANCE_PTS) as f32;
    let mut search_floor = bbox.y0 as f32;

    for _ in 0..TABLE_STITCH_TRAILING_RECOVERY_MAX_ROWS {
        let band_words: Vec<crate::pdf::table_reconstruct::HocrWord> = page_segments
            .iter()
            .filter(|seg| {
                !seg.text.trim().is_empty()
                    && seg.y + seg.height <= search_floor + TABLE_STITCH_Y_GAP_TOLERANCE_PTS as f32
                    && seg.x + seg.width >= x_lo
                    && seg.x <= x_hi
            })
            .flat_map(|seg| crate::pdf::table_reconstruct::split_segment_to_words(seg, page_height))
            .collect();
        if band_words.is_empty() {
            break;
        }

        let Some((entity_words, _)) = take_next_entity_band(&band_words) else {
            break;
        };
        // A completed rejoined table below already owns its content. If the
        // band spans its top edge, keep only the rows above that edge and
        // recover them as a separate row; rows inside or below the table are
        // not resumed here. This keeps a recovered row from mixing words from
        // both sides of the table. ~keep
        let completed_top = completed_table_top_in_band(&entity_words, page_height, x_lo, x_hi, completed_bboxes);
        let entity_words: Vec<_> = match completed_top {
            Some(top) => entity_words
                .into_iter()
                .filter(|word| word_pdf_bottom(word, page_height) > top + TABLE_STITCH_Y_GAP_TOLERANCE_PTS as f32)
                .collect(),
            None => entity_words,
        };
        let Some(entity_bottom_image_y) = entity_words.iter().map(|word| word.top + word.height).max() else {
            break;
        };

        let col_gap = super::regions::tables::compute_adaptive_column_gap(&entity_words, (x_hi - x_lo).max(1.0));
        let grid = crate::pdf::table_reconstruct::reconstruct_table(&entity_words, col_gap, 0.5);
        if grid.is_empty() || grid[0].len() != column_count {
            break;
        }

        let merged_row = crate::pdf::table_reconstruct::merge_rows_columnwise(&grid, column_count);
        if merged_row.iter().all(|cell| cell.trim().is_empty()) {
            break;
        }

        let entity_bottom_pdf_y = page_height - entity_bottom_image_y as f32;
        rows.push(merged_row);
        bbox.y0 = bbox.y0.min(entity_bottom_pdf_y as f64);
        search_floor = entity_bottom_pdf_y;
        if completed_top.is_some() {
            break;
        }
    }
}

fn word_pdf_bottom(word: &crate::pdf::table_reconstruct::HocrWord, page_height: f32) -> f32 {
    page_height - (word.top + word.height) as f32
}

/// Top edge of the topmost completed table that this band crosses, if any.
///
/// PDF y grows upward, so this is the highest `y1` among the completed tables
/// whose vertical span intersects the band and whose x-span overlaps the
/// chain. Words above this edge belong to the ordinary chain; everything at or
/// below it belongs to the completed table and is not recovered. ~keep
fn completed_table_top_in_band(
    words: &[crate::pdf::table_reconstruct::HocrWord],
    page_height: f32,
    x_lo: f32,
    x_hi: f32,
    completed_bboxes: &[crate::types::BoundingBox],
) -> Option<f32> {
    let band_top = words
        .iter()
        .map(|word| page_height - word.top as f32)
        .fold(f32::NEG_INFINITY, f32::max);
    let band_bottom = words
        .iter()
        .map(|word| word_pdf_bottom(word, page_height))
        .fold(f32::INFINITY, f32::min);
    let tolerance = TABLE_STITCH_Y_GAP_TOLERANCE_PTS;
    completed_bboxes
        .iter()
        .filter(|bounds| {
            bounds.x1 + tolerance >= x_lo as f64
                && bounds.x0 - tolerance <= x_hi as f64
                && band_bottom as f64 <= bounds.y1 + tolerance
                && band_top as f64 >= bounds.y0 - tolerance
        })
        .map(|bounds| bounds.y1 as f32)
        .reduce(f32::max)
}

/// Take the topmost row-gap-bounded contiguous band of words from `words`
/// (which may span more than one logical entity), stopping at the first gap
/// larger than `median_height * TABLE_STITCH_TRAILING_ROW_GAP_MULTIPLIER`.
///
/// Returns the band's words and the image-coordinate bottom edge (`top +
/// height`, max across the band) of the last line included.
fn take_next_entity_band(
    words: &[crate::pdf::table_reconstruct::HocrWord],
) -> Option<(Vec<crate::pdf::table_reconstruct::HocrWord>, u32)> {
    if words.is_empty() {
        return None;
    }

    let mut heights: Vec<u32> = words.iter().map(|w| w.height).collect();
    heights.sort_unstable();
    let median_height = heights[heights.len() / 2].max(1);
    let row_gap_split = (median_height as f32 * TABLE_STITCH_TRAILING_ROW_GAP_MULTIPLIER) as u32;
    let row_tolerance = (median_height / 2).max(3);

    let mut sorted: Vec<&crate::pdf::table_reconstruct::HocrWord> = words.iter().collect();
    sorted.sort_by_key(|w| w.top);

    let mut band: Vec<crate::pdf::table_reconstruct::HocrWord> = Vec::new();
    let mut band_bottom = 0u32;
    let mut last_row_yc: Option<u32> = None;
    let mut idx = 0;
    while idx < sorted.len() {
        let row_yc = sorted[idx].top + sorted[idx].height / 2;
        let mut end = idx + 1;
        while end < sorted.len() {
            let yc = sorted[end].top + sorted[end].height / 2;
            if yc.abs_diff(row_yc) <= row_tolerance {
                end += 1;
            } else {
                break;
            }
        }

        if let Some(prev_yc) = last_row_yc
            && row_yc > prev_yc
            && row_yc - prev_yc > row_gap_split
            && !band.is_empty()
        {
            break;
        }

        for word in &sorted[idx..end] {
            band_bottom = band_bottom.max(word.top + word.height);
            band.push((*word).clone());
        }
        last_row_yc = Some(row_yc);
        idx = end;
    }

    if band.is_empty() {
        None
    } else {
        Some((band, band_bottom))
    }
}

/// Select the exact tables that final assembly will emit.
///
/// Suppression must consume this same set so a duplicate or empty table cannot
/// remove source text without contributing a corresponding table element.
fn prepare_emitted_tables(
    native_tables: &[crate::types::Table],
    layout_tables: Vec<crate::types::Table>,
    overlap_preference: crate::core::config::layout::TableOverlapPreference,
    page_segments: &[Vec<SegmentData>],
) -> Vec<crate::types::Table> {
    let mut emitted_tables: Vec<crate::types::Table> = native_tables.iter().cloned().chain(layout_tables).collect();
    emitted_tables.retain(|table| !table.markdown.trim().is_empty());
    for table in &mut emitted_tables {
        table.bounding_box = table
            .bounding_box
            .filter(|&bounds| crate::pdf::native::table::finite_table_bounds(bounds));
    }
    let native_count = native_tables
        .iter()
        .filter(|table| !table.markdown.trim().is_empty())
        .count();
    let protected =
        deduplicate_overlapping_tables(&mut emitted_tables, native_count, overlap_preference, page_segments);
    normalize_sparse_currency_affix_columns(&mut emitted_tables);
    normalize_wrapped_financial_rows(&mut emitted_tables);
    deduplicate_identical_tables(&mut emitted_tables, &protected);
    assign_deterministic_table_ids(&mut emitted_tables);
    emitted_tables
}

const MAX_CURRENCY_AFFIX_CELLS: usize = 3;
const MAX_CURRENCY_AFFIX_OCCUPANCY: f64 = 0.1;
const MIN_FINANCIAL_TARGET_CELLS: usize = 5;
const MIN_FINANCIAL_TARGET_RATIO: f64 = 0.9;
const MIN_WRAPPED_FINANCIAL_VALUE_ROWS: usize = 8;
const FINANCIAL_COLUMN_HEADERS: &[&str] = &[
    "shares",
    "par",
    "principal",
    "quantity",
    "value",
    "market value",
    "cost",
];
const ISO_CURRENCY_CODES: &[&str] = &[
    "AUD", "BRL", "CAD", "CHF", "CNY", "DKK", "EUR", "GBP", "HKD", "INR", "JPY", "KRW", "MXN", "NOK", "NZD", "SEK",
    "SGD", "USD", "ZAR",
];

fn normalize_sparse_currency_affix_columns(tables: &mut [crate::types::Table]) {
    for table in tables {
        normalize_sparse_currency_affix_columns_in_table(table);
    }
}

fn normalize_wrapped_financial_rows(tables: &mut [crate::types::Table]) {
    for table in tables {
        if !is_wrapped_financial_table(&table.cells) {
            continue;
        }
        fold_wrapped_financial_rows(&mut table.cells);
        table.markdown = crate::extractors::frontmatter_utils::cells_to_markdown(&table.cells);
        table.columns = table.cells.first().cloned();
    }
}

fn is_wrapped_financial_table(rows: &[Vec<String>]) -> bool {
    let Some(header) = rows.first() else {
        return false;
    };
    if header.len() < 3
        || rows.len() <= 1
        || !header.iter().skip(1).all(|cell| is_financial_column_header(cell))
        || rows.iter().any(|row| row.len() != header.len())
    {
        return false;
    }

    let body = &rows[1..];
    let value_rows = body.iter().filter(|row| is_value_bearing_financial_row(row)).count();
    let descriptor_rows = body
        .iter()
        .filter(|row| is_descriptor_only_financial_row(row) && !is_financial_section_label(row))
        .count();
    value_rows >= MIN_WRAPPED_FINANCIAL_VALUE_ROWS
        && descriptor_rows > value_rows
        && body
            .iter()
            .all(|row| is_descriptor_only_financial_row(row) || is_value_bearing_financial_row(row))
}

fn is_descriptor_only_financial_row(row: &[String]) -> bool {
    row.first().is_some_and(|cell| !cell.trim().is_empty()) && row.iter().skip(1).all(|cell| cell.trim().is_empty())
}

fn is_value_bearing_financial_row(row: &[String]) -> bool {
    row.first().is_some_and(|cell| !cell.trim().is_empty()) && row.iter().skip(1).all(|cell| is_financial_value(cell))
}

fn is_financial_section_label(row: &[String]) -> bool {
    if !is_descriptor_only_financial_row(row) {
        return false;
    }
    let text = row[0].trim().to_ascii_lowercase();
    text.contains("(continued)") || has_allocation_percentage_suffix(&text)
}

fn has_allocation_percentage_suffix(text: &str) -> bool {
    const MAX_FOOTNOTE_MARKER_CHARS: usize = 4;

    let Some((dash_index, dash)) = text
        .char_indices()
        .rev()
        .find(|(_, character)| matches!(character, '–' | '—'))
    else {
        return false;
    };
    if text[..dash_index].trim().is_empty() {
        return false;
    }
    let suffix = text[dash_index + dash.len_utf8()..].trim();
    let Some((allocation, remainder)) = suffix.split_once('%') else {
        return false;
    };
    let Ok(allocation) = allocation.trim().parse::<f64>() else {
        return false;
    };
    if !allocation.is_finite() || !(0.0..=100.0).contains(&allocation) {
        return false;
    }

    let remainder = remainder.trim();
    if remainder.is_empty() {
        return true;
    }
    let Some(marker) = remainder.strip_prefix('(').and_then(|value| value.strip_suffix(')')) else {
        return false;
    };
    !marker.is_empty()
        && marker.chars().count() <= MAX_FOOTNOTE_MARKER_CHARS
        && marker.chars().all(char::is_alphanumeric)
}

fn is_financial_value(cell: &str) -> bool {
    let trimmed = cell.trim();
    if is_financial_number(trimmed) {
        return true;
    }
    trimmed
        .split_once(' ')
        .is_some_and(|(marker, value)| is_currency_marker(marker) && is_financial_number(value.trim()))
}

fn fold_wrapped_financial_rows(rows: &mut Vec<Vec<String>>) {
    let mut folded = Vec::with_capacity(rows.len());
    folded.extend(rows.first().cloned());
    let mut pending = Vec::new();
    for mut row in rows.iter().skip(1).cloned() {
        if is_financial_section_label(&row) {
            folded.append(&mut pending);
            folded.push(row);
            continue;
        }
        if is_descriptor_only_financial_row(&row) {
            pending.push(row);
            continue;
        }
        if !pending.is_empty() {
            let prefix = pending
                .drain(..)
                .filter_map(|pending_row| pending_row.into_iter().next())
                .collect::<Vec<_>>()
                .join(" ");
            row[0] = format!("{prefix} {}", row[0]);
        }
        folded.push(row);
    }
    folded.extend(pending);
    *rows = folded;
}

fn normalize_sparse_currency_affix_columns_in_table(table: &mut crate::types::Table) {
    let Some(header) = table.cells.first() else {
        return;
    };
    if table.cells.len() <= 1 || header.len() < 2 {
        return;
    }

    let mut source_columns = (0..header.len() - 1)
        .filter(|&source| {
            header[source].trim().is_empty()
                && header
                    .get(source + 1)
                    .is_some_and(|target| is_financial_column_header(target))
                && is_sparse_currency_affix_column(&table.cells[1..], source, source + 1)
        })
        .collect::<Vec<_>>();
    source_columns.sort_unstable_by(|left, right| right.cmp(left));
    let normalized = !source_columns.is_empty();

    for source in source_columns {
        merge_currency_affix_column(&mut table.cells, source);
    }
    if normalized {
        table.markdown = crate::extractors::frontmatter_utils::cells_to_markdown(&table.cells);
        table.columns = table.cells.first().cloned();
    }
}

fn is_financial_column_header(header: &str) -> bool {
    let normalized = header.trim().to_ascii_lowercase();
    FINANCIAL_COLUMN_HEADERS
        .iter()
        .any(|candidate| normalized == *candidate || normalized.starts_with(&format!("{candidate} ")))
}

fn is_sparse_currency_affix_column(rows: &[Vec<String>], source: usize, target: usize) -> bool {
    let source_cells = rows
        .iter()
        .filter_map(|row| row.get(source))
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect::<Vec<_>>();
    let occupied_limit =
        MAX_CURRENCY_AFFIX_CELLS.min(((rows.len() as f64) * MAX_CURRENCY_AFFIX_OCCUPANCY).ceil() as usize);
    if source_cells.is_empty()
        || source_cells.len() > occupied_limit
        || !source_cells.iter().all(|cell| is_currency_marker(cell))
        || rows.iter().any(|row| {
            row.get(source).is_some_and(|cell| !cell.trim().is_empty())
                && row.get(target).is_none_or(|cell| cell.trim().is_empty())
        })
    {
        return false;
    }

    let target_cells = rows
        .iter()
        .filter_map(|row| row.get(target))
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect::<Vec<_>>();
    target_cells.len() >= MIN_FINANCIAL_TARGET_CELLS
        && target_cells.iter().filter(|cell| is_financial_number(cell)).count() as f64 / target_cells.len() as f64
            >= MIN_FINANCIAL_TARGET_RATIO
}

fn is_currency_marker(cell: &str) -> bool {
    const CURRENCY_SYMBOLS: &[&str] = &["$", "€", "£", "¥", "₹", "₩", "₽", "₺", "₪", "₫", "₦", "₱", "฿"];
    CURRENCY_SYMBOLS.contains(&cell) || ISO_CURRENCY_CODES.contains(&cell.to_ascii_uppercase().as_str())
}

fn is_financial_number(cell: &str) -> bool {
    let mut has_digit = false;
    cell.chars().all(|character| {
        if character.is_ascii_digit() {
            has_digit = true;
            true
        } else {
            character.is_ascii_whitespace() || matches!(character, ',' | '.' | '-' | '+' | '(' | ')' | '%')
        }
    }) && has_digit
}

fn merge_currency_affix_column(rows: &mut [Vec<String>], source: usize) {
    for row in rows {
        if row.len() <= source {
            continue;
        }
        if let Some(marker) = row.get(source).map(|cell| cell.trim()).filter(|cell| !cell.is_empty())
            && let Some(value) = row
                .get(source + 1)
                .map(|cell| cell.trim())
                .filter(|cell| !cell.is_empty())
        {
            row[source + 1] = format!("{marker} {value}");
        }
        row.remove(source);
    }
}

/// Collapse same-page identical Markdown for coincident or unpositioned copies.
/// The overlap pass already decided whether other positioned copies carry independent text.
fn deduplicate_identical_tables(tables: &mut Vec<crate::types::Table>, protected: &[bool]) {
    use crate::pdf::native::table::finite_table_bounds;

    if tables.len() < 2 {
        return;
    }

    let mut seen: ahash::AHashMap<_, Vec<_>> = ahash::AHashMap::new();
    let mut keep = vec![false; tables.len()];
    // Process positioned tables first so an unpositioned copy cannot hide independent grids. ~keep
    let positioned = tables.iter().enumerate().filter_map(|(index, table)| {
        let bounds = table.bounding_box.filter(|&bounds| finite_table_bounds(bounds))?;
        Some((index, table, bounds))
    });
    for (index, table, bounds) in positioned {
        let retained = seen.entry((table.page_number, table.markdown.as_str())).or_default();
        let is_protected = protected.get(index).copied().unwrap_or(false);
        let duplicate = retained.iter().any(|(other, other_protected)| {
            if is_protected && *other_protected {
                protected_layout_boxes_duplicate(&bounds, other)
            } else {
                boxes_near_coincident(&bounds, other)
            }
        });
        if !duplicate {
            retained.push((bounds, is_protected));
            keep[index] = true;
        }
    }
    for (index, table) in tables.iter().enumerate() {
        if let std::collections::hash_map::Entry::Vacant(entry) =
            seen.entry((table.page_number, table.markdown.as_str()))
        {
            entry.insert(Vec::new());
            keep[index] = true;
        }
    }

    let mut index = 0;
    tables.retain(|_| {
        let keep_this = keep[index];
        index += 1;
        keep_this
    });
}

/// A table's footprint on a page together with the text its grid actually carries.
///
/// The two are recorded side by side because suppression needs both: geometry alone
/// cannot tell whether the grid REPRESENTS a run it happens to cover. See
/// [`filter_segments_by_table_bboxes`]. ~keep
#[derive(Clone)]
struct TableCoverage {
    bbox: crate::types::BoundingBox,
    /// Every cell's alphanumeric glyphs, lowercased and concatenated in row-major order.
    /// Built once per table so the per-segment test is a substring search.
    cell_text: String,
    /// One entry per table row: that row's cells' glyphs, concatenated.
    rows: Vec<String>,
    /// One entry per table row: every whitespace-separated word of that row's cells, normalized.
    /// Lets a long segment still match a row that holds its words in another order or among
    /// extra words, where the run test fails.
    row_words: Vec<ahash::AHashSet<String>>,
    /// Every whitespace-separated word of every cell, normalized.
    words: ahash::AHashSet<String>,
    /// How many times the cells print each normalized word, so the copies a page prints where the
    /// grid holds them can be set against the cells that hold the word.
    word_counts: ahash::AHashMap<String, usize>,
    /// Each cell's alphanumeric runs, kept apart per cell, so a piece is tested against one cell
    /// and never across the seam of two.
    cell_runs: Vec<Vec<TextRun>>,
    /// One entry per table row: the range of `cell_runs` that holds that row's cells.
    row_cells: Vec<std::ops::Range<usize>>,
    /// For each normalized word, the rows whose cells hold it, so a segment's words meet in one row
    /// by walking the shortest list instead of every row.
    word_rows: ahash::AHashMap<String, Vec<u32>>,
    /// For each run, every place a cell has it: the cell in `cell_runs` and the position in it, so a
    /// piece is tested only where its first run occurs instead of in every cell.
    run_index: ahash::AHashMap<String, Vec<(u32, u32)>>,
    /// Each cell's ASCII glyph runs at its row and column, for a formula stacked over several
    /// rows: [`TableCoverage::holds_more_than`].
    grid: Vec<Vec<Vec<String>>>,
}

/// Normalized length, in characters, at which [`TableCoverage::carries_with`] stops matching a segment against the
/// whole table and matches it against one row. A shorter run (an item number, a price) is only
/// ever carried by whole cell words: its digits also occur, by accident, across the seam of two
/// neighbouring numeric cells (#2171). A longer one is only ever carried by one row: every word of
/// a sentence can occur somewhere in a table that does not hold the sentence (IRS Form 8829,
/// lines 43 and 44). ~keep
const MIN_CROSS_CELL_RUN_GLYPHS: usize = 8;

impl TableCoverage {
    fn from_rows<'a>(bbox: crate::types::BoundingBox, rows: impl IntoIterator<Item = Vec<&'a str>>) -> Self {
        let mut row_texts = Vec::new();
        let mut row_words = Vec::new();
        let mut words = ahash::AHashSet::new();
        let mut word_counts: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
        let mut cell_runs = Vec::new();
        let mut row_cells = Vec::new();
        let mut grid = Vec::new();
        for row in rows {
            grid.push(row.iter().map(|cell| ascii_runs(&alphanumeric_runs(cell))).collect());
            let first_cell = cell_runs.len();
            cell_runs.extend(
                row.iter()
                    .map(|cell| alphanumeric_runs(cell))
                    .filter(|runs| !runs.is_empty()),
            );
            row_cells.push(first_cell..cell_runs.len());
            row_texts.push(
                row.iter()
                    .map(|cell| normalize_for_table_coverage(cell))
                    .collect::<String>(),
            );
            for word in row
                .iter()
                .flat_map(|cell| cell.split_whitespace())
                .map(normalize_for_table_coverage)
                .filter(|word| !word.is_empty())
            {
                *word_counts.entry(word).or_default() += 1;
            }
            let this_row_words: ahash::AHashSet<String> = row
                .iter()
                .flat_map(|cell| cell.split_whitespace())
                .map(normalize_for_table_coverage)
                .filter(|word| !word.is_empty())
                .collect();
            words.extend(this_row_words.iter().cloned());
            row_words.push(this_row_words);
        }
        let mut word_rows: ahash::AHashMap<String, Vec<u32>> = ahash::AHashMap::new();
        for (row, row_words) in row_words.iter().enumerate() {
            for word in row_words {
                word_rows.entry(word.clone()).or_default().push(row as u32);
            }
        }
        let mut run_index: ahash::AHashMap<String, Vec<(u32, u32)>> = ahash::AHashMap::new();
        for (cell, runs) in cell_runs.iter().enumerate() {
            for (position, run) in runs.iter().enumerate() {
                run_index
                    .entry(run.run.clone())
                    .or_default()
                    .push((cell as u32, position as u32));
            }
        }
        Self {
            bbox,
            cell_text: row_texts.concat(),
            rows: row_texts,
            row_words,
            words,
            word_counts,
            cell_runs,
            row_cells,
            word_rows,
            run_index,
            grid,
        }
    }

    /// Whether the smallest block of cells that holds every glyph run of a formula also holds
    /// runs the formula lacks: the formula rebuilt from part of what the grid prints. Gutenberg
    /// 38769 p. 458's Ex. 34 integral lost its integral sign (`Z`) and 33283 p. 265's lines their
    /// `1` numerators; a fraction the grid holds whole (36670 p. 177's `(x+2)/y = 1/2`) is
    /// complete and is not this grid's copy to drop. `None` when no block holds the formula.
    fn holds_more_than(&self, formula: &[String]) -> Option<bool> {
        let mut wanted: ahash::AHashMap<&str, usize> = ahash::AHashMap::new();
        for run in formula {
            *wanted.entry(run.as_str()).or_default() += 1;
        }
        // A grid that does not hold enough copies of a run anywhere cannot hold them in one
        // rectangle, so it needs no scan.
        let mut totals: ahash::AHashMap<&str, usize> = ahash::AHashMap::new();
        for run in self.grid.iter().flatten().flatten() {
            *totals.entry(run.as_str()).or_default() += 1;
        }
        if wanted
            .iter()
            .any(|(run, count)| totals.get(run).copied().unwrap_or(0) < *count)
        {
            return None;
        }
        let columns = self.grid.iter().map(Vec::len).max().unwrap_or(0);
        let mut best: Option<(usize, bool)> = None;
        for top in 0..self.grid.len() {
            for left in 0..columns {
                for right in left..columns {
                    let mut held: ahash::AHashMap<&str, usize> = ahash::AHashMap::new();
                    let mut bottom = None;
                    for (row_offset, row) in self.grid[top..].iter().enumerate() {
                        let area = (row_offset + 1) * (right - left + 1);
                        if best.is_some_and(|(best_area, _)| area > best_area) {
                            break;
                        }
                        for cell in row.iter().take(right + 1).skip(left) {
                            for run in cell {
                                *held.entry(run.as_str()).or_default() += 1;
                            }
                        }
                        if wanted
                            .iter()
                            .all(|(run, count)| held.get(run).is_some_and(|held| held >= count))
                        {
                            bottom = Some(top + row_offset);
                            break;
                        }
                    }
                    let Some(bottom) = bottom else {
                        continue;
                    };
                    // A cell the formula does not use is not evidence of a copy. A cell with no
                    // run of the formula still belongs when it is bracketed by cells that have
                    // one: a tall operator the formula lost sits in its own row of the same
                    // column, and a wide one in its own column of the same row.
                    let owned = |row: usize, col: usize| {
                        self.grid
                            .get(row)
                            .and_then(|cells| cells.get(col))
                            .is_some_and(|cell| cell.iter().any(|run| wanted.contains_key(run.as_str())))
                    };
                    let contributes = |row: usize, col: usize| {
                        if owned(row, col) {
                            return true;
                        }
                        let vertically_bracketed = (top..row).any(|above| owned(above, col))
                            && ((row + 1)..=bottom).any(|below| owned(below, col));
                        let horizontally_bracketed = (left..col).any(|before| owned(row, before))
                            && ((col + 1)..=right).any(|after| owned(row, after));
                        vertically_bracketed || horizontally_bracketed
                    };
                    let total = (top..=bottom)
                        .flat_map(|row| (left..=right).map(move |col| (row, col)))
                        .filter(|&(row, col)| contributes(row, col))
                        .map(|(row, col)| self.grid.get(row).and_then(|cells| cells.get(col)).map_or(0, Vec::len))
                        .sum::<usize>();
                    let area = (bottom - top + 1) * (right - left + 1);
                    let more = total > formula.len();
                    match best {
                        // An equal-area block without extra runs is the cell's own
                        // formula; keep it over a block that holds more than it prints.
                        Some((best_area, best_more))
                            if area < best_area || (area == best_area && best_more && !more) =>
                        {
                            best = Some((area, more));
                        }
                        None => best = Some((area, more)),
                        Some(_) => {}
                    }
                }
            }
        }
        best.map(|(_, more)| more)
    }

    /// Whether the grid represents `text`. A run shorter than [`MIN_CROSS_CELL_RUN_GLYPHS`] is
    /// carried when every word is a whole cell word anywhere in the table or one cell holds it; a
    /// longer one when one row holds it, either as a run inside that row's cells or as every word a whole cell word of
    /// that row. A run is not matched against the whole table's concatenated glyphs, which lets
    /// digits straddling unrelated cells stand in for it.
    ///
    /// `row_holds` says whether one row holds the normalized text as a substring, so a caller that
    /// has read the rows once can answer it without reading them again.
    fn carries_with(&self, text: &str, row_holds: impl FnOnce(&str) -> bool) -> bool {
        let normalized = normalize_for_table_coverage(text);
        if normalized.is_empty() {
            return true;
        }
        let text_words: Vec<String> = text
            .split_whitespace()
            .map(normalize_for_table_coverage)
            .filter(|word| !word.is_empty())
            .collect();
        if normalized.chars().count() < MIN_CROSS_CELL_RUN_GLYPHS {
            // A marker or a sign splits one printed cell into several segments while the grid holds
            // it whole, so a piece made of whole runs of one cell is that cell's text. ~keep
            return text_words.iter().all(|word| self.words.contains(word))
                || self.cell_spells(&alphanumeric_runs(text));
        }
        row_holds(&normalized) || self.row_holds_every_word(&text_words)
    }

    /// Whether one cell's runs contain `piece` as consecutive whole runs, as a cell's own runs
    /// would, read through the places the piece's first run occurs.
    fn cell_spells(&self, piece: &[TextRun]) -> bool {
        let Some(first) = piece.first() else {
            return false;
        };
        self.run_index.get(&first.run).is_some_and(|places| {
            places.iter().any(|&(cell, position)| {
                let cell = &self.cell_runs[cell as usize][position as usize..];
                cell.len() >= piece.len() && runs_match(cell, piece)
            })
        })
    }

    /// [`Self::cell_spells`] with the spaces of each separator ignored and the separator before
    /// the first run compared too: TeX sets no space around a relation (`x2=5.`) where the cell
    /// prints one (`x2 = 5 .`), and a leading sign (`-x2`) must be the cell's.
    fn cell_spells_spaced_apart(&self, piece: &[TextRun]) -> bool {
        let Some(first) = piece.first() else {
            return false;
        };
        // A cell prints a minus as `−` where TeX source has `-`.
        let bare = |separator: &str| {
            separator
                .chars()
                .filter(|c| !c.is_whitespace())
                .map(|c| if c == '−' { '-' } else { c })
                .collect::<String>()
        };
        self.run_index.get(&first.run).is_some_and(|places| {
            places.iter().any(|&(cell, position)| {
                let cell = &self.cell_runs[cell as usize][position as usize..];
                cell.len() >= piece.len()
                    && cell.iter().zip(piece).all(|(cell_run, piece_run)| {
                        cell_run.run == piece_run.run && bare(&cell_run.separator) == bare(&piece_run.separator)
                    })
            })
        })
    }

    /// Whether a row that holds a word printed `beside` a short run also holds the run: as whole
    /// words, or as whole glyph runs inside one cell of that row, as a row holds `π1` for a `π`
    /// whose subscript is printed apart. A digit inside a number (`0` in `44,050`) or glyphs across
    /// the seam of two cells do not place it. `None` when that cannot place the run: nothing is
    /// printed beside it, or no row holds all of its words.
    fn row_places(&self, words: &[String], piece: &[TextRun], beside: &ahash::AHashSet<String>) -> Option<bool> {
        if beside.is_empty() {
            return None;
        }
        let holds_words = |row: usize| words.iter().all(|word| self.row_words[row].contains(word));
        let rows = words
            .iter()
            .filter_map(|word| self.word_rows.get(word))
            .min_by_key(|rows| rows.len())?;
        if !rows.iter().any(|&row| holds_words(row as usize)) {
            return None;
        }
        let cell_spells = |row: usize| {
            !piece.is_empty()
                && self.cell_runs[self.row_cells[row].clone()].iter().any(|cell| {
                    cell.windows(piece.len())
                        .any(|window| window.iter().zip(piece).all(|(cell_run, run)| cell_run.run == run.run))
                })
        };
        Some(
            beside
                .iter()
                .filter_map(|word| self.word_rows.get(word))
                .flatten()
                .any(|&row| holds_words(row as usize) || cell_spells(row as usize)),
        )
    }

    /// Whether one row holds every word, read through the shortest list of rows that hold one.
    fn row_holds_every_word(&self, words: &[String]) -> bool {
        let mut shortest: Option<&Vec<u32>> = None;
        for word in words {
            let Some(rows) = self.word_rows.get(word) else {
                return false;
            };
            if shortest.is_none_or(|best| rows.len() < best.len()) {
                shortest = Some(rows);
            }
        }
        shortest.is_some_and(|rows| {
            rows.iter()
                .any(|&row| words.iter().all(|word| self.row_words[row as usize].contains(word)))
        })
    }
}

/// A maximal run of letters or of digits with the separator that precedes it.
#[derive(Clone, PartialEq, Eq)]
struct TextRun {
    /// Non-alphanumeric text between the previous run and this one, whitespace collapsed to one
    /// space; empty where letters meet digits directly. Meaningless on a text's first run.
    separator: String,
    run: String,
}

/// A text's maximal runs of letters or of digits, lowercased, with their separators: the places
/// a marker or a sign can split a printed cell without cutting through a word or a number.
fn alphanumeric_runs(text: &str) -> Vec<TextRun> {
    let mut runs: Vec<TextRun> = Vec::new();
    let mut separator = String::new();
    let mut previous_is_digit = None;
    for character in text.chars() {
        if !character.is_alphanumeric() {
            if !(character.is_whitespace() && separator.ends_with(' ')) {
                separator.push(if character.is_whitespace() { ' ' } else { character });
            }
            previous_is_digit = None;
            continue;
        }
        let is_digit = character.is_numeric();
        // A decimal point or a thousands mark joins the digits around it into one number. ~keep
        let continues_number = is_digit
            && matches!(separator.as_str(), "." | ",")
            && runs.last().is_some_and(|last| last.run.ends_with(char::is_numeric));
        match runs.last_mut() {
            Some(last) if continues_number => {
                last.run.push_str(&separator);
                last.run.push(character);
            }
            Some(last) if previous_is_digit == Some(is_digit) => last.run.extend(character.to_lowercase()),
            _ => runs.push(TextRun {
                separator: std::mem::take(&mut separator),
                run: character.to_lowercase().collect(),
            }),
        }
        separator.clear();
        previous_is_digit = Some(is_digit);
    }
    runs
}

/// Whether consecutive whole runs of one cell, joined by the same separators, are exactly
/// `piece`. A piece the cell never broke at that sign, such as `COVID-19` against `COVID 19`,
/// is not the cell's text.
#[cfg(test)]
fn runs_spell(cell: &[TextRun], piece: &[TextRun]) -> bool {
    !piece.is_empty() && cell.windows(piece.len()).any(|window| runs_match(window, piece))
}

/// Whether `window` starts with `piece`'s runs, joined by the same separators.
fn runs_match(window: &[TextRun], piece: &[TextRun]) -> bool {
    window
        .iter()
        .zip(piece)
        .enumerate()
        .all(|(index, (cell_run, piece_run))| {
            cell_run.run == piece_run.run && (index == 0 || cell_run.separator == piece_run.separator)
        })
}

/// Reduce text to lowercase alphanumerics, dropping whitespace and punctuation entirely.
///
/// Cell assembly does not preserve a printed run's boundaries: one visual line commonly spans
/// several cells, and a wrapped cell inserts separators a printed run does not have. GH#1616's
/// first fix compared whitespace-collapsed text, so any run the grid split across cells failed to
/// match and was emitted a second time as prose -- on `issue-912` that cost 81 of 263 words,
/// dropping precision from 0.984 to 0.692 while recall stayed flat, which is the signature of
/// duplication rather than loss. Concatenating glyphs makes the test indifferent to where the grid
/// chose to put its boundaries, which is the only thing it was ever wrong about. ~keep
fn normalize_for_table_coverage(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn table_bboxes_by_page(tables: &[crate::types::Table]) -> ahash::AHashMap<usize, Vec<TableCoverage>> {
    let mut coverage_by_page: ahash::AHashMap<usize, Vec<TableCoverage>> = ahash::AHashMap::new();
    for table in tables {
        if let Some(coverage) = table_coverage(table) {
            coverage_by_page
                .entry(table.page_number.saturating_sub(1) as usize)
                .or_default()
                .push(coverage);
        }
    }
    coverage_by_page
}

fn table_coverage(table: &crate::types::Table) -> Option<TableCoverage> {
    let bbox = table.bounding_box?;
    // `cells` is authoritative when populated, but a table can reach here
    // carrying only rendered `markdown` (layout-sourced tables, and the
    // overlap-preference merge, both produce that shape). Falling back to the
    // markdown keeps suppression working for those instead of silently
    // disabling it, which would emit their contents twice. ~keep
    Some(if table.cells.iter().any(|row| !row.is_empty()) {
        TableCoverage::from_rows(
            bbox,
            table.cells.iter().map(|row| row.iter().map(String::as_str).collect()),
        )
    } else {
        TableCoverage::from_rows(
            bbox,
            table
                .markdown
                .lines()
                .map(|line| line.split('|').collect::<Vec<&str>>()),
        )
    })
}

/// Filter out segments a table both COVERS and CARRIES.
///
/// Suppression exists so text a table already renders is not emitted a second time as
/// prose. Geometry alone was the whole test, and that is unsound: a reconstructed grid
/// need not span every printed column inside its own bounding box, and the runs in the
/// columns it left out were dropped from the prose flow without ever reaching a cell.
/// They were deleted from the document -- not in a cell, not in an element, nowhere.
/// Measured on GH#1616: a four-column fault-finding grid was reconstructed with two
/// columns over a bbox spanning all four, and 26 words vanished across two pages.
///
/// The text test restores the invariant that a bounding box cannot delete content the
/// grid does not represent: a covered run is dropped only when some cell actually
/// carries it. Matching is on [`normalize_for_table_coverage`]'s glyph concatenation, so
/// it is indifferent to where cell assembly put its boundaries -- a printed run split
/// across two cells, or a visual line spanning several, still matches. Requiring the
/// grid's own whitespace instead suppressed almost nothing and re-emitted whole tables
/// as prose (GH#1616 again, from the other side).
///
/// Segments with empty text are always kept. A run with no width has no area to overlap, so the table covers
/// it when its position lies inside the table's box, and it is carried like any other run. A run with no
/// width and no letter or digit is the exception: no cell spells it, so it is kept. ~keep
fn filter_segments_by_table_bboxes(segments: Vec<SegmentData>, tables: &[TableCoverage]) -> Vec<SegmentData> {
    if tables.is_empty() {
        return segments;
    }
    let split_numbers = carried_split_numbers(&segments, tables);
    let split_words = carried_split_words(&segments, tables);
    let carried = carried_where_printed(&segments, tables);
    segments
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !split_numbers[*index] && !split_words[*index] && !carried[*index])
        .map(|(_, seg)| seg)
        .collect()
}

/// [`segment_is_carried`] for each segment, with a short run that is whole cell words placed
/// where it is printed. Those words can occur in any cell, so a copy is placed when a row that
/// holds them also holds a word printed beside it on its line. A copy no such row places is
/// carried only while the copies placed in their rows leave a cell holding its words unused: a
/// column head `0` above a grid whose body cells hold `0`, printed beside heads `1 2 3` that no
/// row holds, is kept once every body `0` has its cell (#3983). A run with nothing beside it, or
/// whose words no single row holds, is judged as before and takes no cell. ~keep
fn carried_where_printed(segments: &[SegmentData], tables: &[TableCoverage]) -> Vec<bool> {
    const SAME_LINE_EM: f32 = 0.3;
    let mut by_baseline: Vec<usize> = (0..segments.len()).collect();
    by_baseline.sort_by(|&a, &b| segments[a].baseline_y.total_cmp(&segments[b].baseline_y));
    let reach = segments.iter().map(|seg| seg.font_size).fold(1.0_f32, f32::max) * SAME_LINE_EM;
    let beside = |index: usize, table: &TableCoverage, own: &[String]| -> ahash::AHashSet<String> {
        let seg = &segments[index];
        let start = by_baseline.partition_point(|&other| segments[other].baseline_y < seg.baseline_y - reach);
        by_baseline[start..]
            .iter()
            .take_while(|&&other| segments[other].baseline_y <= seg.baseline_y + reach)
            .filter(|&&other| other != index)
            .map(|&other| &segments[other])
            .filter(|other| {
                other.is_unrotated()
                    && (other.baseline_y - seg.baseline_y).abs()
                        <= other.font_size.max(seg.font_size).max(1.0) * SAME_LINE_EM
                    && covers(other, table)
            })
            .flat_map(|other| other.text.split_whitespace())
            .map(normalize_for_table_coverage)
            .filter(|word| !word.is_empty() && !own.contains(word))
            .collect()
    };
    let mut carried = vec![false; segments.len()];
    for table in tables {
        let mut unplaced: Vec<(usize, Vec<String>)> = Vec::new();
        let mut taken: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
        for (index, seg) in segments.iter().enumerate() {
            if carried[index] || !covers_and_carries(seg, table) {
                continue;
            }
            let text = seg.text.trim();
            let words: Vec<String> = text
                .split_whitespace()
                .map(normalize_for_table_coverage)
                .filter(|word| !word.is_empty())
                .collect();
            let placeable = seg.is_unrotated()
                && normalize_for_table_coverage(text).chars().count() < MIN_CROSS_CELL_RUN_GLYPHS
                && !crate::pdf::native::math_latex::sentinels::contains_sentinel(text)
                && !words.is_empty()
                && words.iter().all(|word| table.words.contains(word));
            let placed = if placeable {
                table.row_places(&words, &alphanumeric_runs(text), &beside(index, table, &words))
            } else {
                None
            };
            if placed == Some(false) {
                unplaced.push((index, words));
                continue;
            }
            // Only a copy printed in its row is known to be a cell's print; a lone one may be
            // a stray, which must not use up the cell a misplaced copy of the body stands for.
            if placed == Some(true) {
                for word in &words {
                    *taken.entry(word.clone()).or_default() += 1;
                }
            }
            carried[index] = true;
        }
        for (index, words) in unplaced {
            carried[index] = words
                .iter()
                .all(|word| taken.get(word).copied().unwrap_or(0) < table.word_counts.get(word).copied().unwrap_or(0));
        }
    }
    carried
}

/// Segments that print one word in two runs because a kerning pair split it: `Body T` +
/// `emperature`, the `Te` pair pulled `e` back under the `T`. The grid holds `Body Temperature`;
/// the long piece matches its row, but the short one ends in `T`, which is no cell word, so it
/// survived as a prose copy after the table. A pair is carried together when the two runs touch
/// on one baseline, the seam falls between letters (touching digit runs are a split number, not a
/// kerning pair), the right run is the rest of one word (a run that goes on to further words is
/// matched, or kept, as the row text it is), and a covering table carries the joined word. ~keep
fn carried_split_words(segments: &[SegmentData], tables: &[TableCoverage]) -> Vec<bool> {
    const MAX_KERN_OVERLAP_EM: f32 = 0.3;
    const MAX_TOUCH_GAP_EM: f32 = 0.1;
    let mut carried = vec![false; segments.len()];
    for start in 0..segments.len().saturating_sub(1) {
        let [left, right] = [&segments[start], &segments[start + 1]];
        let font_size = left.font_size.max(right.font_size).max(1.0);
        let gap = right.x - (left.x + left.width);
        let accent_over_left = accent_drawn_back_over(left, right);
        let splits_a_word = left.text.ends_with(char::is_alphabetic)
            && right.text.starts_with(char::is_alphabetic)
            && !right.text.trim().contains(char::is_whitespace);
        if !(splits_a_word || accent_over_left.is_some())
            || !left.is_unrotated()
            || !right.is_unrotated()
            || (left.baseline_y - right.baseline_y).abs() > font_size * MAX_TOUCH_GAP_EM
            || (accent_over_left.is_none() && gap < -font_size * MAX_KERN_OVERLAP_EM)
            || gap > font_size * MAX_TOUCH_GAP_EM
        {
            continue;
        }
        let joined = SegmentData {
            text: accent_over_left.unwrap_or_else(|| format!("{}{}", left.text, right.text)),
            width: right.x + right.width - left.x,
            ..left.clone()
        };
        if segment_is_carried(&joined, tables) {
            carried[start..start + 2].fill(true);
        }
    }
    carried
}

/// The text of `left` and `right` read as one, when `right` opens with a spacing accent drawn
/// back inside `left` and `left` ends in a letter: span extraction composes the accent into that
/// letter, so a cell holds `Fröhlich` where the body holds `Fro` and `¨hlich` (#3979). ~keep
fn accent_drawn_back_over(left: &SegmentData, right: &SegmentData) -> Option<String> {
    let mut glyphs = right.text.chars();
    let accent = glyphs.next()?;
    let starts_inside_left = right.x >= left.x && right.x < left.x + left.width;
    if !starts_inside_left || !glyphs.next().is_some_and(char::is_alphabetic) {
        return None;
    }
    let composed = xberg_native_pdf::text::compose_onto_last_letter(&left.text, accent)?;
    Some(composed + &right.text[accent.len_utf8()..])
}

/// Segments that print one number in three font runs, `8` `.` `63%`: TeX sets a math-mode
/// decimal point in CMMI between CMR digits. The grid holds `8.63%` as one run, which neither
/// digit piece matches on its own, so without this the digits survived as prose beside the
/// table while the point alone was suppressed. A piece is carried only together with its
/// touching neighbours, as the whole number some covering table carries; a lone piece of a
/// cell number is still not that cell's text. ~keep
fn carried_split_numbers(segments: &[SegmentData], tables: &[TableCoverage]) -> Vec<bool> {
    let mut carried = vec![false; segments.len()];
    for start in 0..segments.len().saturating_sub(2) {
        let [integer, point, fraction] = [&segments[start], &segments[start + 1], &segments[start + 2]];
        if !prints_one_split_number(integer, point, fraction) {
            continue;
        }
        let joined = SegmentData {
            text: format!("{}{}{}", integer.text.trim(), point.text.trim(), fraction.text.trim()),
            width: fraction.x + fraction.width - integer.x,
            ..integer.clone()
        };
        if segment_is_carried(&joined, tables) {
            carried[start..start + 3].fill(true);
        }
    }
    carried
}

fn prints_one_split_number(integer: &SegmentData, point: &SegmentData, fraction: &SegmentData) -> bool {
    const TOUCH_EM: f32 = 0.1;
    let integer_text = integer.text.trim();
    let fraction_text = fraction.text.trim();
    let font_size = integer.font_size.max(fraction.font_size).max(1.0);
    let touches =
        |left: &SegmentData, right: &SegmentData| (right.x - (left.x + left.width)).abs() <= font_size * TOUCH_EM;
    matches!(point.text.trim(), "." | ",")
        && integer.is_unrotated()
        && point.is_unrotated()
        && fraction.is_unrotated()
        && integer_text.ends_with(|character: char| character.is_ascii_digit())
        && fraction_text.starts_with(|character: char| character.is_ascii_digit())
        && !integer_text.contains(char::is_whitespace)
        && !fraction_text.contains(char::is_whitespace)
        && (integer.baseline_y - fraction.baseline_y).abs() <= font_size * TOUCH_EM
        && point.y + point.height >= integer.y - font_size * TOUCH_EM
        && point.y <= integer.y + integer.height + font_size * TOUCH_EM
        && touches(integer, point)
        && touches(point, fraction)
}

/// Whether some table both covers a segment and carries its text. See [`filter_segments_by_table_bboxes`].
fn segment_is_carried<'t>(seg: &SegmentData, tables: impl IntoIterator<Item = &'t TableCoverage>) -> bool {
    tables.into_iter().any(|table| covers_and_carries(seg, table))
}

/// The share of a segment's area inside `bb`. A run with no width has no area: its share is the share of its
/// height inside the box when its position lies between the box's left and right edges. ~keep
fn covered_fraction(seg: &SegmentData, bb: &crate::types::BoundingBox) -> f32 {
    if seg.height <= 0.0 {
        return 0.0;
    }
    let inter_bottom = seg.y.max(bb.y0 as f32);
    let inter_top = (seg.y + seg.height).min(bb.y1 as f32);
    // Negative when the run lies outside the box: the half-area threshold then rejects it. ~keep
    let height_share = (inter_top - inter_bottom) / seg.height;
    if seg.width == 0.0 {
        return if (bb.x0 as f32..=bb.x1 as f32).contains(&seg.x) {
            height_share
        } else {
            0.0
        };
    }
    let inter_left = seg.x.max(bb.x0 as f32);
    let inter_right = (seg.x + seg.width).min(bb.x1 as f32);
    if seg.width < 0.0 || inter_left >= inter_right {
        return 0.0;
    }
    (inter_right - inter_left) / seg.width * height_share
}

/// Adds to `segments` each run of `band_runs` that a table of the page claims. A band run is a run that an
/// untyped pagination tag put in a margin band and the content filter dropped. The run goes before the first
/// segment that lies wholly below it, so it keeps its place in the reading order.
fn restore_table_claimed_band_runs(
    segments: &mut Vec<SegmentData>,
    band_runs: &[SegmentData],
    tables: &[TableCoverage],
    upright: bool,
) {
    for run in band_runs
        .iter()
        .filter(|run| tables.iter().any(|table| table_claims_band_run(run, table, upright)))
    {
        let at = segments
            .iter()
            .position(|segment| segment.y + segment.height <= run.y)
            .unwrap_or(segments.len());
        segments.insert(at, run.clone());
    }
}

/// Whether a table claims a run of an untyped pagination tag: the table's box covers at least half of the run,
/// or, on an upright page, the run lies above the box's top edge with a gap no larger than its own height and
/// overlaps the box's width.
fn table_claims_band_run(run: &SegmentData, table: &TableCoverage, upright: bool) -> bool {
    covers(run, table) || (upright && sits_just_above(run, &table.bbox))
}

/// Whether a run with text lies above the top edge of `bb` by no more than its own height and shares width
/// with `bb`.
fn sits_just_above(run: &SegmentData, bb: &crate::types::BoundingBox) -> bool {
    let gap = run.y - bb.y1 as f32;
    !run.text.trim().is_empty()
        && run.height > 0.0
        && (0.0..=run.height).contains(&gap)
        && run.x < bb.x1 as f32
        && run.x + run.width > bb.x0 as f32
}

/// Whether a table covers at least half of a segment and carries its text.
fn covers_and_carries(seg: &SegmentData, table: &TableCoverage) -> bool {
    covers_and_carries_with(seg, table, |normalized| {
        table.rows.iter().any(|row| row.contains(normalized))
    })
}

/// Whether a table's box covers at least half of a segment that prints text.
fn covers(seg: &SegmentData, table: &TableCoverage) -> bool {
    !seg.text.trim().is_empty() && covered_fraction(seg, &table.bbox) >= 0.5
}

/// [`covers_and_carries`], with `row_holds` answering [`TableCoverage::carries_with`].
fn covers_and_carries_with(seg: &SegmentData, table: &TableCoverage, row_holds: impl FnOnce(&str) -> bool) -> bool {
    let seg_text = seg.text.trim();
    if !covers(seg, table) {
        return false;
    }
    #[cfg(test)]
    CARRY_CHECKS.with(|checks| checks.set(checks.get() + 1));
    // A formula's text is its TeX, which no cell spells: its words and function names are what the grid
    // can carry. Every one must be there, so a formula in a column the grid omitted is kept. A formula of
    // several glyph runs that one cell prints in order is that cell's text, emitted once, by the table.
    // A fraction's parts are stacked, so a grid over it puts them in rows of their own. A fraction
    // rebuilt from only part of the cells that hold it is a broken copy of what the grid prints and is
    // dropped; a whole one is kept ([`TableCoverage::holds_more_than`]).
    if crate::pdf::native::math_latex::sentinels::contains_sentinel(seg_text) {
        let spelled = tex_as_cell_text(seg_text, false);
        let runs = alphanumeric_runs(&spelled);
        let formula_runs = ascii_runs(&runs);
        let incomplete_copy = seg_text.contains("\\frac")
            && formula_runs.len() >= MIN_FORMULA_CELL_RUNS
            && table.holds_more_than(&formula_runs) == Some(true);
        let carried = table.carries_with(&spelled, |normalized| {
            table.rows.iter().any(|row| row.contains(normalized))
        });
        // Joined, a formula must match one cell's runs with their separators, from its first
        // operator to its last: its words alone drop the operators (`x2+y3` against a cell
        // `x2-y3`). A command the spelling drops (`\sqrt`) leaves content no cell prints, and a
        // formula of one glyph run (`x^{2}`) occurs inside many cells by accident.
        let joined = tex_as_cell_text(seg_text, true);
        let joined_runs = alphanumeric_runs(&joined);
        let joined_carried = joined_runs.len() >= MIN_FORMULA_CELL_RUNS
            && !drops_a_command(seg_text)
            && ends_in_sentence_punctuation_only(&joined)
            && table.cell_spells_spaced_apart(&joined_runs);
        return incomplete_copy || carried || joined_carried;
    }
    // A run with no width and no letter or digit (a marker such as `*`) has no text a cell could carry:
    // the grid cannot have printed it, so it is kept, as every run with no width was before. ~keep
    if seg.width == 0.0 && normalize_for_table_coverage(seg_text).is_empty() {
        return false;
    }
    table.carries_with(seg_text, row_holds)
}

/// The runs of ASCII letters and digits: TeX spells a Greek letter as a command, which a cell
/// prints as the letter itself, so only these compare between a formula and the cells.
fn ascii_runs(runs: &[TextRun]) -> Vec<String> {
    runs.iter()
        .filter(|run| run.run.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(|run| run.run.clone())
        .collect()
}

/// Glyph runs a formula needs before one cell holding them in order makes it that cell's text: a run
/// or two (`x`, `x^{2}`) occur inside many cells by accident.
const MIN_FORMULA_CELL_RUNS: usize = 3;

/// Whether TeX `text` holds a command [`tex_as_cell_text`] drops (`\sqrt`, a Greek letter):
/// its spelling then leaves out what the command prints.
fn drops_a_command(text: &str) -> bool {
    text.split('\\').skip(1).any(|rest| {
        let name: String = rest.chars().take_while(char::is_ascii_alphabetic).collect();
        !name.is_empty()
            && !TEX_FUNCTION_NAMES.contains(&name.as_str())
            && !TEX_OPERATOR_GLYPHS.iter().any(|(command, _)| *command == name)
    })
}

/// Whether `spelled` ends with its last letter or digit, or with sentence punctuation after it
/// (`x2=5.`), not with an operator a cell may not print (`x2!`).
fn ends_in_sentence_punctuation_only(spelled: &str) -> bool {
    spelled.rsplit(char::is_alphanumeric).next().is_none_or(|tail| {
        tail.chars().all(|c| {
            c.is_whitespace()
                || matches!(c, '.' | ',' | ';')
                || crate::pdf::native::math_latex::sentinels::is_sentinel(c)
        })
    })
}

/// Operators a TeX command stands for, kept as the glyph a cell prints.
const TEX_OPERATOR_GLYPHS: [(&str, char); 8] = [
    ("times", '×'),
    ("div", '÷'),
    ("cdot", '·'),
    ("pm", '±'),
    ("mp", '∓'),
    ("leq", '≤'),
    ("geq", '≥'),
    ("neq", '≠'),
];

/// Function names a TeX command stands for in printed text, kept when commands are stripped.
const TEX_FUNCTION_NAMES: [&str; 11] = [
    "sin", "cos", "tan", "cot", "sec", "csc", "log", "ln", "exp", "lim", "max",
];

/// A segment holding math as the words a table cell would spell: sentinels, TeX commands (but
/// not the function names they print) and the script and group marks removed. With
/// `join_scripts` a script joins its base (`60x^{2}` spells `60x2`); otherwise, and for any other
/// group, it is a word apart.
fn tex_as_cell_text(text: &str, join_scripts: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    // For each open group, whether it is a script's, whose braces print nothing.
    let mut groups: Vec<bool> = Vec::new();
    let mut after_script_mark = false;
    while let Some(ch) = chars.next() {
        let opens_script = std::mem::take(&mut after_script_mark);
        if ch == '{' {
            groups.push(opens_script);
            if !opens_script {
                out.push(' ');
            }
            continue;
        }
        if ch == '}' {
            if !groups.pop().unwrap_or(false) {
                out.push(' ');
            }
            continue;
        }
        if matches!(ch, '^' | '_') {
            after_script_mark = join_scripts;
            if !join_scripts {
                out.push(' ');
            }
            continue;
        }
        if crate::pdf::native::math_latex::sentinels::is_sentinel(ch) {
            out.push(' ');
        } else if ch == '\\' {
            let mut name = String::new();
            while let Some(&next) = chars.peek() {
                if !next.is_ascii_alphabetic() {
                    break;
                }
                name.push(next);
                chars.next();
            }
            if TEX_FUNCTION_NAMES.contains(&name.as_str()) {
                out.push_str(&name);
            } else if let Some(&(_, glyph)) = TEX_OPERATOR_GLYPHS.iter().find(|(command, _)| *command == name) {
                out.push(' ');
                out.push(glyph);
            }
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
thread_local! {
    /// How many times a table's grid was read for a segment, to bound the page split's work.
    static CARRY_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The carrier of each page segment, as a position in `holders`. A run of neighbouring segments goes to
/// the first table that covers and carries each of them and holds a word containing each seam, so no
/// carrier splits one printed copy; any other segment goes to its first covering table. The page's
/// seams and its long segments are each searched in every table's text once, and a table's grid is
/// read for a segment only where the run or the next seam can still use it.
fn occurrence_carriers(segments: &[SegmentData], holders: &[(&TableCoverage, &WordCounts)]) -> Vec<Option<usize>> {
    let mut carriers = Vec::with_capacity(segments.len());
    let mut run_start = 0;
    let mut run_first: Option<usize> = None;
    let mut run: Vec<usize> = Vec::new();
    let mut joined_any = false;
    let words: Vec<Vec<String>> = segments
        .iter()
        .map(|segment| word_sequence([segment.text.as_str()]))
        .collect();
    let seam_holders = seam_holders(&words, holders);
    let row_hits = RowHits::new(segments, holders);
    let mut stamp = vec![usize::MAX; holders.len()];
    let mut value = vec![false; holders.len()];
    for (index, segment) in segments.iter().enumerate() {
        let mut covers = |holder: usize| -> bool {
            if stamp[holder] != index {
                stamp[holder] = index;
                value[holder] = covers_and_carries_with(segment, holders[holder].0, |normalized| {
                    row_hits.holds(holder, normalized, holders[holder].0)
                });
            }
            value[holder]
        };
        let joined: Vec<usize> = run
            .iter()
            .copied()
            .filter(|&holder| seam_holders[index].binary_search(&holder).is_ok() && covers(holder))
            .collect();
        if joined.is_empty() {
            let finished = if joined_any { run.first().copied() } else { run_first };
            carriers.extend(std::iter::repeat_n(finished, index - run_start));
            run_start = index;
            joined_any = false;
            // The first covering table is the carrier of a run that never joins, so only that one is
            // searched for. The tables that can join the next segment are the only others kept. ~keep
            run_first = (0..holders.len()).find(|&holder| covers(holder));
            run = match seam_holders.get(index + 1) {
                Some(next) if !next.is_empty() => next.iter().copied().filter(|&holder| covers(holder)).collect(),
                _ => Vec::new(),
            };
        } else {
            run = joined;
            joined_any = true;
        }
    }
    let finished = if joined_any { run.first().copied() } else { run_first };
    carriers.extend(std::iter::repeat_n(finished, segments.len() - run_start));
    carriers
}

/// Which of the page's long segments each table's rows hold, found by one automaton over the
/// segments' normalized texts run over every row once, so a long segment is not searched for in every
/// row of every table.
struct RowHits {
    ids: ahash::AHashMap<String, usize>,
    held: Vec<ahash::AHashSet<usize>>,
    found: bool,
}

impl RowHits {
    fn new(segments: &[SegmentData], holders: &[(&TableCoverage, &WordCounts)]) -> Self {
        let mut ids: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
        let mut patterns: Vec<String> = Vec::new();
        for segment in segments {
            let normalized = normalize_for_table_coverage(segment.text.trim());
            if normalized.chars().count() >= MIN_CROSS_CELL_RUN_GLYPHS && !ids.contains_key(&normalized) {
                ids.insert(normalized.clone(), patterns.len());
                patterns.push(normalized);
            }
        }
        // The build fails only past the automaton's size limits; then every row is searched as it
        // was before, one segment at a time. ~keep
        let Some(automaton) = (!patterns.is_empty())
            .then(|| aho_corasick::AhoCorasick::new(&patterns).ok())
            .flatten()
        else {
            return Self {
                ids: ahash::AHashMap::new(),
                held: Vec::new(),
                found: false,
            };
        };
        let held = holders
            .iter()
            .map(|(table, _)| {
                table
                    .rows
                    .iter()
                    .flat_map(|row| automaton.find_overlapping_iter(row.as_str()))
                    .map(|found| found.pattern().as_usize())
                    .collect()
            })
            .collect();
        Self { ids, held, found: true }
    }

    fn holds(&self, holder: usize, normalized: &str, table: &TableCoverage) -> bool {
        if !self.found {
            return table.rows.iter().any(|row| row.contains(normalized));
        }
        self.ids
            .get(normalized)
            .is_some_and(|id| self.held[holder].contains(id))
    }
}

/// For each segment, the positions in `holders` of the tables that hold a word containing its seam: the
/// last word of the segment before it run into its own first word. One automaton over the page's
/// seams reads each table's words once, so the cost grows with the page and the tables, not their product.
fn seam_holders(words: &[Vec<String>], holders: &[(&TableCoverage, &WordCounts)]) -> Vec<Vec<usize>> {
    let mut ids: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
    let mut seam_of: Vec<Option<usize>> = vec![None; words.len()];
    for index in 1..words.len() {
        if let (Some(last), Some(first)) = (words[index - 1].last(), words[index].first()) {
            let next = ids.len();
            seam_of[index] = Some(*ids.entry(format!("{last}{first}")).or_insert(next));
        }
    }
    let mut patterns = vec![""; ids.len()];
    for (seam, &id) in &ids {
        patterns[id] = seam.as_str();
    }
    // The build fails only past the automaton's size limits; then no seam joins two segments and
    // each segment goes to its first covering table, the carrier it had before seams were read. ~keep
    let automaton = match aho_corasick::AhoCorasick::new(&patterns) {
        Ok(automaton) if !patterns.is_empty() => automaton,
        _ => return vec![Vec::new(); words.len()],
    };
    let held: Vec<ahash::AHashSet<usize>> = holders
        .iter()
        .map(|(_, table_words)| {
            table_words
                .keys()
                .flat_map(|word| automaton.find_overlapping_iter(word.as_str()))
                .map(|found| found.pattern().as_usize())
                .collect()
        })
        .collect();
    seam_of
        .iter()
        .map(|seam| match seam {
            Some(id) => (0..holders.len()).filter(|&holder| held[holder].contains(id)).collect(),
            None => Vec::new(),
        })
        .collect()
}

/// Apply all 5 text repair passes in a single traversal over a segment's text.
///
/// Returns `Cow::Borrowed` if nothing changed, `Cow::Owned` otherwise.
fn fused_text_repairs<'a>(text: &'a str, witnesses: &TextRepairWitnesses) -> Cow<'a, str> {
    let t1 = normalize_text_encoding(text);
    let t2 = repair_ligature_spaces(&t1, &witnesses.words);
    let t3 = expand_ligatures(&t2, witnesses.ocr_text);
    let t3b = collapse_spaced_hyphens(&t3);
    let t4 = normalize_unicode_text(&t3b);
    let t5 = clean_duplicate_punctuation(&t4);
    match (&t1, &t2, &t3, &t3b, &t4, &t5) {
        (
            Cow::Borrowed(_),
            Cow::Borrowed(_),
            Cow::Borrowed(_),
            Cow::Borrowed(_),
            Cow::Borrowed(_),
            Cow::Borrowed(_),
        ) => Cow::Borrowed(text),
        _ => Cow::Owned(t5.into_owned()),
    }
}

/// Deduplicate tables that overlap on the same page.
///
/// When both native detection and layout-based table extraction produce tables
/// for the same region, they can overlap. Tables at index `< native_count` are native;
/// the rest are layout (TATR/SLANeXT) tables. Complete side-by-side layout replacements
/// are selected atomically before ordinary pairwise arbitration. Outside those replacements,
/// `preference` decides mixed native/layout overlaps, while content weight decides same-origin
/// overlaps and [`TableOverlapPreference::Content`]. A mixed removal holds only while its winner
/// stays: when a later pass removes the winner, the pair is set aside and the page is resolved
/// again. Each round sets aside at least one new pair, so the rounds end.
fn deduplicate_overlapping_tables(
    tables: &mut Vec<crate::types::Table>,
    native_count: usize,
    preference: crate::core::config::layout::TableOverlapPreference,
    page_segments: &[Vec<SegmentData>],
) -> Vec<bool> {
    use crate::core::config::layout::TableOverlapPreference;

    if tables.len() < 2 {
        return vec![false; tables.len()];
    }

    let mut to_remove = ahash::AHashSet::new();
    let mut protected_layout_children = ahash::AHashSet::new();
    let mut evidence = OverlapEvidence::new(page_segments);
    to_remove.extend(enclosing_native_duplicates(tables, native_count, &mut evidence));

    if preference != TableOverlapPreference::Native {
        // A complete split cohort is one structural alternative to its native source
        // cohort. Select it atomically for every non-Native preference: pairwise
        // content weighting could otherwise mix incompatible rows from both grids.
        let replacements = side_by_side_layout_replacements(tables, native_count, &to_remove);
        for (parents, children) in replacements {
            protected_layout_children.extend(children);
            to_remove.extend(parents);
        }
    }

    // A mixed decision removes its loser only while its winner survives. A later step can remove
    // the winner, and then the pair is set aside and the page is resolved again with both tables.
    // Each round sets aside at least one new pair, so the loop ends.
    let replaced = to_remove.clone();
    let mut set_aside = ahash::AHashSet::new();
    loop {
        let mut removed = replaced.clone();
        let mut mixed_losses = Vec::new();
        for pass in [OverlapPass::Mixed, OverlapPass::SameOrigin] {
            resolve_overlaps(
                tables,
                native_count,
                preference,
                &protected_layout_children,
                &mut evidence,
                &mut removed,
                OverlapRound {
                    pass,
                    set_aside: &set_aside,
                    mixed_losses: &mut mixed_losses,
                },
            );
        }
        let orphaned: Vec<(usize, usize)> = mixed_losses
            .into_iter()
            .filter(|&(_, winner)| removed.contains(&winner))
            .collect();
        if orphaned.is_empty() {
            to_remove = removed;
            break;
        }
        set_aside.extend(orphaned);
    }

    let affected_rows = protected_layout_children
        .iter()
        .filter(|index| !to_remove.contains(index))
        .filter_map(|&index| tables[index].bounding_box.map(|bbox| (tables[index].page_number, bbox)))
        .collect();
    let positioned = std::mem::take(tables)
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !to_remove.contains(index))
        .map(|(index, table)| (table, protected_layout_children.contains(&index)))
        .collect();
    let (survivors, protected) = canonicalize_affected_table_rows(positioned, affected_rows)
        .into_iter()
        .unzip();
    *tables = survivors;
    protected
}

/// Which overlapping pairs of a page a pass decides.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OverlapPass {
    /// A native table against a layout table.
    Mixed,
    /// Two native tables, or two layout tables.
    SameOrigin,
}

/// What one pass shares with the loop that calls it.
struct OverlapRound<'a> {
    pass: OverlapPass,
    /// Mixed pairs, as `(loser, winner)`, whose decision is set aside because the winner is removed.
    set_aside: &'a ahash::AHashSet<(usize, usize)>,
    /// The mixed pairs this pass decided, as `(loser, winner)`.
    mixed_losses: &'a mut Vec<(usize, usize)>,
}

// An identical outer box cannot stand for two disjoint grids it contains. ~keep
fn enclosing_native_duplicates(
    tables: &[crate::types::Table],
    native_count: usize,
    evidence: &mut OverlapEvidence<'_>,
) -> Vec<usize> {
    if native_count < 3 {
        return Vec::new();
    }
    let mut groups: ahash::AHashMap<_, Vec<_>> = ahash::AHashMap::new();
    for (index, table) in tables.iter().take(native_count).enumerate() {
        if let Some(bounds) = table
            .bounding_box
            .filter(|&bounds| crate::pdf::native::table::finite_table_bounds(bounds))
        {
            groups
                .entry((table.page_number, table.markdown.as_str()))
                .or_default()
                .push((index, bounds));
        }
    }

    let removed = ahash::AHashSet::new();
    groups
        .values()
        .filter(|group| group.len() >= 3)
        .flat_map(|group| {
            group.iter().filter_map(|&(index, parent)| {
                let contained = group.iter().filter_map(|&(child_index, child)| {
                    (index != child_index
                        && parent.x0 <= child.x0
                        && parent.y0 <= child.y0
                        && parent.x1 >= child.x1
                        && parent.y1 >= child.y1)
                        .then_some(child)
                });
                let (max_left, max_bottom, min_right, min_top) = contained.fold(
                    (f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY),
                    |(max_left, max_bottom, min_right, min_top), child| {
                        (
                            max_left.max(child.x0),
                            max_bottom.max(child.y0),
                            min_right.min(child.x1),
                            min_top.min(child.y1),
                        )
                    },
                );
                (min_right < max_left || min_top < max_bottom).then_some(index)
            })
        })
        .filter(|&index| !evidence.holds_unprinted_words(tables, index, &removed).unwrap_or(false))
        .collect()
}

/// The table of an overlapping pair that goes, or `None` when both stay. `native_first` is `None`
/// for a pair of one origin, and otherwise says whether the first table is the native one.
/// `shares` is the part of each table that the overlap covers.
fn overlap_loser(
    tables: &[crate::types::Table],
    preference: crate::core::config::layout::TableOverlapPreference,
    protected_layout_children: &ahash::AHashSet<usize>,
    (i, j): (usize, usize),
    native_first: Option<bool>,
    shares: (f64, f64),
) -> Option<usize> {
    use crate::core::config::layout::TableOverlapPreference;

    match (
        protected_layout_children.contains(&i),
        protected_layout_children.contains(&j),
    ) {
        (true, false) => Some(j),
        (false, true) => Some(i),
        (true, true) => {
            let duplicate = protected_layout_shares_duplicate(shares);
            duplicate.then(|| lower_content_table(tables, i, j))
        }
        (false, false) => Some(match (preference, native_first) {
            (TableOverlapPreference::Native, Some(true)) | (TableOverlapPreference::Layout, Some(false)) => j,
            (TableOverlapPreference::Native, Some(false)) | (TableOverlapPreference::Layout, Some(true)) => i,
            _ => lower_content_table(tables, i, j),
        }),
    }
}

/// One pass over the overlapping pairs of a page. The pass over the mixed native and layout pairs
/// runs first so the same-origin pass counts words against its surviving tables. Weak overlaps
/// require identical Markdown and page-text evidence before either pass can remove a table.
/// A table that a later step removes never stands in for the words of another.
fn resolve_overlaps(
    tables: &[crate::types::Table],
    native_count: usize,
    preference: crate::core::config::layout::TableOverlapPreference,
    protected_layout_children: &ahash::AHashSet<usize>,
    evidence: &mut OverlapEvidence<'_>,
    to_remove: &mut ahash::AHashSet<usize>,
    round: OverlapRound<'_>,
) {
    for i in 0..tables.len() {
        if to_remove.contains(&i) {
            continue;
        }
        for j in (i + 1)..tables.len() {
            if to_remove.contains(&j) {
                continue;
            }
            if tables[i].page_number != tables[j].page_number {
                continue;
            }
            if let (Some(a), Some(b)) = (&tables[i].bounding_box, &tables[j].bounding_box) {
                let inter_x = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
                let inter_y = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
                let intersection = inter_x * inter_y;
                let area_a = (a.x1 - a.x0) * (a.y1 - a.y0);
                let area_b = (b.x1 - b.x0) * (b.y1 - b.y0);
                let min_area = area_a.min(area_b);

                let overlap = intersection / min_area;
                if min_area <= 0.0 || intersection <= 0.0 || !overlap.is_finite() {
                    continue;
                }
                let weak_overlap = overlap <= 0.5;
                if weak_overlap && tables[i].markdown != tables[j].markdown {
                    continue;
                }
                let i_is_native = i < native_count;
                let j_is_native = j < native_count;
                let mixed_origin = i_is_native != j_is_native;
                let pair_pass = if mixed_origin {
                    OverlapPass::Mixed
                } else {
                    OverlapPass::SameOrigin
                };
                if pair_pass != round.pass {
                    continue;
                }
                if !weak_overlap
                    && i_is_native
                    && j_is_native
                    && !boxes_near_coincident(a, b)
                    && keeps_overlapping_native_pair(evidence, tables, (i, j), to_remove)
                {
                    continue;
                }
                let shares = (intersection / area_a, intersection / area_b);
                let native_first = mixed_origin.then_some(i_is_native);
                let loser = overlap_loser(
                    tables,
                    preference,
                    protected_layout_children,
                    (i, j),
                    native_first,
                    shares,
                );
                let Some(remove) = loser else {
                    continue;
                };
                if weak_overlap && evidence.holds_unprinted_words(tables, remove, to_remove) != Some(false) {
                    continue;
                }
                if mixed_origin {
                    let winner = if remove == i { j } else { i };
                    if round.set_aside.contains(&(remove, winner)) {
                        continue;
                    }
                    round.mixed_losses.push((remove, winner));
                }
                to_remove.insert(remove);
                if remove == i {
                    break;
                }
            }
        }
    }
}

/// Share of a table's words that the page must still lack for the table to count as new content.
const NEW_WORD_FRACTION: f64 = 0.5;

/// Fraction of the smaller table's rows that must reappear in the larger one for the pair to
/// count as two detections of the same region, when the page gives no text to count against.
const SHARED_ROW_FRACTION: f64 = 0.5;

/// Boxes covering this much of each other are one region read twice, whatever their rows say.
const NEAR_COINCIDENT_OVERLAP: f64 = 0.8;

type WordCounts = ahash::AHashMap<String, usize>;

/// Count the words of the texts the way the page and the cells are compared: ligatures expanded on
/// both sides, then each word reduced to lowercase letters and digits. ~keep
fn count_words<'a>(texts: impl IntoIterator<Item = &'a str>) -> WordCounts {
    let mut counts = WordCounts::new();
    for word in word_sequence(texts) {
        *counts.entry(word).or_default() += 1;
    }
    counts
}

/// The most whole words that one joined word can be made of. A cell joins a few page segments
/// ("Estimated" and "Increases"), not a line. ~keep
const MAX_JOINED_PARTS: usize = 4;

/// The words of the texts in reading order: ligatures expanded, then each word reduced to lowercase
/// letters and digits. [`count_words`] and [`count_occurrences`] count this one sequence. ~keep
fn word_sequence<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    texts
        .into_iter()
        .flat_map(|text| {
            expand_ligatures(text, false)
                .split_whitespace()
                .map(normalize_for_table_coverage)
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The occurrences a reading order holds: every word once for each copy, and every word that two to
/// [`MAX_JOINED_PARTS`] neighbouring words make when run together. A word that a cell joins or a
/// hyphen repair rebuilds is one of these. The page, the text no table carries and every table
/// are counted by this one function, each in its own reading order, so a segment seam on the page
/// and a cell seam in a table are the same kind of seam and a representation is never counted
/// twice. ~keep
fn count_occurrences(words: &[String]) -> WordCounts {
    let mut counts = WordCounts::new();
    for start in 0..words.len() {
        *counts.entry(words[start].clone()).or_default() += 1;
        let mut joined = words[start].clone();
        for next in words.iter().skip(start + 1).take(MAX_JOINED_PARTS - 1) {
            joined.push_str(next);
            *counts.entry(joined.clone()).or_default() += 1;
        }
    }
    counts
}

fn table_word_counts(table: &crate::types::Table) -> WordCounts {
    count_words(table.cells.iter().flatten().map(String::as_str))
}

fn row_words(row: &[String]) -> Vec<&str> {
    let mut words: Vec<&str> = row.iter().flat_map(|cell| cell.split_whitespace()).collect();
    words.sort_unstable();
    words
}

/// Whether the smaller of two same-page native tables mostly holds rows the larger lacks.
///
/// The fallback for a page that gives no text to count words against (a scanned or recognized
/// page). A row is shared when its words fit inside one row of the other table, whatever the
/// cell split. Tables without cell text give no evidence.
fn holds_distinct_rows(left: &crate::types::Table, right: &crate::types::Table) -> bool {
    let (small, large) = if left.cells.len() <= right.cells.len() {
        (left, right)
    } else {
        (right, left)
    };
    let large_rows: Vec<Vec<&str>> = large.cells.iter().map(|row| row_words(row)).collect();
    let small_rows: Vec<Vec<&str>> = small
        .cells
        .iter()
        .map(|row| row_words(row))
        .filter(|words| !words.is_empty())
        .collect();
    if small_rows.is_empty() || large_rows.iter().all(Vec::is_empty) {
        return false;
    }
    let shared = small_rows
        .iter()
        .filter(|words| {
            large_rows.iter().any(|candidate| {
                let mut available = candidate.clone();
                words.iter().all(|word| {
                    available
                        .iter()
                        .position(|other| other == word)
                        .map(|at| available.swap_remove(at))
                        .is_some()
                })
            })
        })
        .count();
    (shared as f64) < SHARED_ROW_FRACTION * small_rows.len() as f64
}

/// What one table holds: its words, its occurrences in cell order, and where it carries page text.
struct TableText {
    words: WordCounts,
    occurrences: WordCounts,
    coverage: Option<TableCoverage>,
}

/// What the page prints, split by who carries it, for one set of live tables: the occurrences of
/// the text that no live table carries, and the occurrences of the text that the live tables
/// carry, each carrier counted in its own stream of page segments.
struct PageSplit {
    live: Vec<usize>,
    occurrences: WordCounts,
    carried: WordCounts,
}

/// The reads for the overlap test. Each table is read once for the whole call. The page text is
/// read once for each set of live tables: the split between carriers changes only when arbitration
/// removes a table. What stays per pair is the sum over the tables other than the dropped one,
/// because that sum depends on which table is dropped.
struct OverlapEvidence<'a> {
    page_segments: &'a [Vec<SegmentData>],
    tables: ahash::AHashMap<usize, TableText>,
    splits: ahash::AHashMap<u32, PageSplit>,
}

/// Two boxes that cover nearly all of each other: one region, read twice.
fn boxes_near_coincident(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> bool {
    let inter_x = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let inter_y = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    let intersection = inter_x * inter_y;
    let area_a = (a.x1 - a.x0) * (a.y1 - a.y0);
    let area_b = (b.x1 - b.x0) * (b.y1 - b.y0);
    intersection / area_a >= NEAR_COINCIDENT_OVERLAP && intersection / area_b >= NEAR_COINCIDENT_OVERLAP
}

/// Group the tables into physical regions: tables whose boxes nearly coincide are one region,
/// whatever their order. Each group lists its tables in ascending order.
fn near_coincident_groups(tables: &[crate::types::Table], members: &[usize]) -> Vec<Vec<usize>> {
    let mut group_of: Vec<usize> = (0..members.len()).collect();
    for left in 0..members.len() {
        for right in (left + 1)..members.len() {
            let (Some(a), Some(b)) = (
                &tables[members[left]].bounding_box,
                &tables[members[right]].bounding_box,
            ) else {
                continue;
            };
            if boxes_near_coincident(a, b) {
                let (keep, absorb) = (group_of[left], group_of[right]);
                group_of
                    .iter_mut()
                    .filter(|group| **group == absorb)
                    .for_each(|group| *group = keep);
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); members.len()];
    for (position, &member) in members.iter().enumerate() {
        groups[group_of[position]].push(member);
    }
    groups.retain(|group| !group.is_empty());
    groups
}

/// Add each word's highest count over the group's members: a region read twice prints its words once.
fn add_group_max(counts: &mut WordCounts, members: &[&WordCounts]) {
    let mut highest = WordCounts::new();
    for member in members {
        for (word, &count) in member.iter() {
            let slot = highest.entry(word.clone()).or_default();
            *slot = (*slot).max(count);
        }
    }
    for (word, count) in highest {
        *counts.entry(word).or_default() += count;
    }
}

impl<'a> OverlapEvidence<'a> {
    fn new(page_segments: &'a [Vec<SegmentData>]) -> Self {
        Self {
            page_segments,
            tables: ahash::AHashMap::new(),
            splits: ahash::AHashMap::new(),
        }
    }

    fn table(&mut self, tables: &[crate::types::Table], index: usize) -> &TableText {
        self.tables.entry(index).or_insert_with(|| {
            let table = &tables[index];
            let words = word_sequence(table.cells.iter().flatten().map(String::as_str));
            TableText {
                words: table_word_counts(table),
                occurrences: count_occurrences(&words),
                coverage: table_coverage(table),
            }
        })
    }

    /// The page split by carrier. Read again only when the live set changes.
    fn page_split(&mut self, page_number: u32, live: &[usize]) -> &PageSplit {
        if self.splits.get(&page_number).is_none_or(|cached| cached.live != live) {
            let page_index = page_number.saturating_sub(1) as usize;
            let holders: Vec<(&TableCoverage, &WordCounts)> = live
                .iter()
                .filter_map(|&index| self.tables.get(&index))
                .filter_map(|table| table.coverage.as_ref().map(|coverage| (coverage, &table.words)))
                .collect();
            let segments = self.page_segments.get(page_index).map_or(&[][..], Vec::as_slice);
            // Stream 0 is the text no live table carries. Stream k is the text that the k-th live
            // table with a coverage carries, so a join never crosses from one carrier to another.
            let mut streams: Vec<Vec<&str>> = vec![Vec::new(); holders.len() + 1];
            for (segment, carrier) in segments.iter().zip(occurrence_carriers(segments, &holders)) {
                streams[carrier.map_or(0, |carrier| carrier + 1)].push(segment.text.as_str());
            }
            let mut counts = streams
                .iter()
                .map(|texts| count_occurrences(&word_sequence(texts.iter().copied())));
            let occurrences = counts.next().unwrap_or_default();
            let mut carried = WordCounts::new();
            for stream in counts {
                for (word, count) in stream {
                    *carried.entry(word).or_default() += count;
                }
            }
            let split = PageSplit {
                live: live.to_vec(),
                occurrences,
                carried,
            };
            self.splits.insert(page_number, split);
        }
        &self.splits[&page_number]
    }

    /// Whether the table that overlap arbitration would drop holds words the page would otherwise lack.
    ///
    /// Box overlap cannot tell a repeated detection from an L-shaped grid whose boxed corner lies
    /// beside another table. The page can: it prints each word a fixed number of times. A word counts
    /// as new when the page text has more copies of it than the rest of the page output prints, that
    /// is the other live tables on the page and the text no live table suppresses. The table stays
    /// when at least [`NEW_WORD_FRACTION`] of its words are new.
    ///
    /// A cell can join or repair words that the page prints apart (two segments in one cell, a
    /// hyphen repair). A stream prints a word once for each whole copy and once for each run of
    /// two to four neighbouring words that spell it. The page is split into one stream for each
    /// carrier, a live table or the text that none carries, and each table is one stream of its
    /// cells. One function counts every stream, and a join never crosses from one carrier to
    /// another, so a printed copy and a copy in the rest of the output are the same kind of
    /// occurrence. A word that the page prints in neither form is new, so a short word never
    /// matches inside a longer one. Live tables whose
    /// boxes nearly coincide are one region read twice and count once, so the order of the tables
    /// does not change the rest of the page. `None` means no evidence: the table has no cell text,
    /// the page has no text, or the page is not in the text.
    fn holds_unprinted_words(
        &mut self,
        tables: &[crate::types::Table],
        dropped: usize,
        removed: &ahash::AHashSet<usize>,
    ) -> Option<bool> {
        let page_number = tables[dropped].page_number;
        let live: Vec<usize> = (0..tables.len())
            .filter(|&index| tables[index].page_number == page_number && !removed.contains(&index))
            .collect();
        for &index in live.iter().chain(&[dropped]) {
            self.table(tables, index);
        }
        self.page_split(page_number, &live);
        let page = &self.splits[&page_number];
        if page.occurrences.is_empty() && page.carried.is_empty() {
            return None;
        }
        let own = &self.tables[&dropped];
        let own_total: usize = own.words.values().sum();
        if own_total == 0 {
            return None;
        }
        let others: Vec<usize> = live.iter().copied().filter(|&index| index != dropped).collect();
        let mut rest = WordCounts::new();
        for group in near_coincident_groups(tables, &others) {
            add_group_max(
                &mut rest,
                &group
                    .iter()
                    .map(|index| &self.tables[index].occurrences)
                    .collect::<Vec<_>>(),
            );
        }
        let count_of = |counts: &WordCounts, word: &String| counts.get(word).copied().unwrap_or(0);
        let mut new_words = 0usize;
        for (word, &count) in &own.words {
            let carried = count_of(&page.carried, word);
            if carried + count_of(&page.occurrences, word) == 0 {
                new_words += count;
                continue;
            }
            // The text that no live table carries is in the page and in the rest of the output
            // alike, so only the carried text is set against the other tables.
            new_words += count.min(carried.saturating_sub(count_of(&rest, word)));
        }
        Some(new_words as f64 >= NEW_WORD_FRACTION * own_total as f64)
    }
}

/// Whether the pair's lower-content table holds words that the page would otherwise lack. A page
/// without text falls back to comparing the rows of the two tables.
fn keeps_overlapping_native_pair(
    evidence: &mut OverlapEvidence<'_>,
    tables: &[crate::types::Table],
    pair: (usize, usize),
    removed: &ahash::AHashSet<usize>,
) -> bool {
    let dropped = lower_content_table(tables, pair.0, pair.1);
    evidence
        .holds_unprinted_words(tables, dropped, removed)
        .unwrap_or_else(|| holds_distinct_rows(&tables[pair.0], &tables[pair.1]))
}

/// Required containment for a layout child and, in one-to-one cohort matching,
/// reciprocal coverage of its corresponding native parent.
const SIDE_BY_SIDE_CHILD_PARENT_OVERLAP: f64 = 0.8;
/// Crop jitter tolerance for reciprocal one-to-one cohort correspondence.
const SIDE_BY_SIDE_CORRESPONDENCE_EPSILON: f64 = 0.005;
/// Both children must describe the same row band, rather than stacked tables.
const SIDE_BY_SIDE_VERTICAL_OVERLAP: f64 = 0.6;
/// The children together must account for most of the parent's horizontal span.
const SIDE_BY_SIDE_PARENT_WIDTH_COVERAGE: f64 = 0.75;
/// Every child must span most of the parent's height, rejecting shallow row fragments.
const SIDE_BY_SIDE_PARENT_HEIGHT_COVERAGE: f64 = 0.75;
/// Disjoint children must jointly explain most of the parent's total area.
const SIDE_BY_SIDE_PARENT_AREA_COVERAGE: f64 = 0.65;
/// Candidate detections that mutually cover nearly all of one another represent
/// the same layout table rather than distinct parts of a split table.
const LAYOUT_CHILD_DUPLICATE_OVERLAP: f64 = 0.9;

fn protected_layout_shares_duplicate(shares: (f64, f64)) -> bool {
    shares.0 >= LAYOUT_CHILD_DUPLICATE_OVERLAP && shares.1 >= LAYOUT_CHILD_DUPLICATE_OVERLAP
}

fn protected_layout_boxes_duplicate(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> bool {
    protected_layout_shares_duplicate((bbox_overlap_fraction(a, b), bbox_overlap_fraction(b, a)))
}

fn side_by_side_layout_replacements(
    tables: &[crate::types::Table],
    native_count: usize,
    excluded: &ahash::AHashSet<usize>,
) -> Vec<(Vec<usize>, Vec<usize>)> {
    let native_count = native_count.min(tables.len());
    let rows = native_candidate_rows(tables, native_count, excluded);
    let mut used_native = ahash::AHashSet::new();
    let mut used_layout = ahash::AHashSet::new();
    let mut replacements = Vec::new();
    for parent in rows.iter().flatten().copied() {
        let parent_bbox = tables[parent].bounding_box.as_ref().expect("candidate has bbox");
        let mut children = layout_children_for_parent(tables, native_count, tables[parent].page_number, parent_bbox);
        children.retain(|child| !used_layout.contains(child));
        if !used_native.contains(&parent) && is_side_by_side_replacement(tables, parent_bbox, &children) {
            used_native.insert(parent);
            used_layout.extend(children.iter().copied());
            replacements.push((vec![parent], children));
        }
    }
    replacements.extend(side_by_side_native_cohort_replacements(
        tables,
        native_count,
        &rows,
        &mut used_native,
        &mut used_layout,
    ));
    replacements
}

fn side_by_side_native_cohort_replacements(
    tables: &[crate::types::Table],
    native_count: usize,
    rows: &[Vec<usize>],
    used_native: &mut ahash::AHashSet<usize>,
    used_layout: &mut ahash::AHashSet<usize>,
) -> Vec<(Vec<usize>, Vec<usize>)> {
    let mut replacements = Vec::new();
    for pair in rows.iter().flat_map(|row| row.windows(2)) {
        let parents = vec![pair[0], pair[1]];
        if parents.iter().any(|parent| used_native.contains(parent)) {
            continue;
        }
        let Some(parent_bbox) = table_union_bbox(&tables[parents[0]], &tables[parents[1]]) else {
            continue;
        };
        if !is_side_by_side_replacement(tables, &parent_bbox, &parents) {
            continue;
        }
        let mut children =
            layout_children_for_parent(tables, native_count, tables[parents[0]].page_number, &parent_bbox);
        children.retain(|child| !used_layout.contains(child));
        if children.len() != 2
            || !is_side_by_side_replacement(tables, &parent_bbox, &children)
            || !replacement_children_correspond(tables, &parents, &children)
        {
            continue;
        }
        used_native.extend(parents.iter().copied());
        used_layout.extend(children.iter().copied());
        replacements.push((parents, children));
    }
    replacements
}

fn native_candidate_rows(
    tables: &[crate::types::Table],
    native_count: usize,
    excluded: &ahash::AHashSet<usize>,
) -> Vec<Vec<usize>> {
    let mut candidates: Vec<_> = (0..native_count)
        .filter(|&index| !excluded.contains(&index) && tables[index].bounding_box.is_some())
        .collect();
    candidates.sort_by(|&left, &right| {
        tables[left]
            .page_number
            .cmp(&tables[right].page_number)
            .then_with(|| table_top(tables, right).total_cmp(&table_top(tables, left)))
            .then_with(|| table_left(tables, left).total_cmp(&table_left(tables, right)))
    });
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for candidate in candidates {
        let joins_last_row = rows.last().is_some_and(|row| {
            tables[row[0]].page_number == tables[candidate].page_number
                && vertical_overlap_fraction(
                    tables[row[0]].bounding_box.as_ref().expect("candidate has bbox"),
                    tables[candidate].bounding_box.as_ref().expect("candidate has bbox"),
                ) >= SIDE_BY_SIDE_VERTICAL_OVERLAP
        });
        if joins_last_row {
            rows.last_mut().expect("row exists").push(candidate);
        } else {
            rows.push(vec![candidate]);
        }
    }
    for row in &mut rows {
        row.sort_by(|&left, &right| table_left(tables, left).total_cmp(&table_left(tables, right)));
    }
    rows
}

fn replacement_children_correspond(tables: &[crate::types::Table], parents: &[usize], children: &[usize]) -> bool {
    parents
        .iter()
        .zip(children)
        .enumerate()
        .all(|(position, (&parent, &child))| {
            let parent_bbox = tables[parent].bounding_box.as_ref().expect("candidate has bbox");
            let child_bbox = tables[child].bounding_box.as_ref().expect("candidate has bbox");
            let paired_intersection = bbox_intersection_area(parent_bbox, child_bbox);
            let sibling_intersection = children
                .get(1 - position)
                .and_then(|&sibling| tables[sibling].bounding_box.as_ref())
                .map_or(0.0, |sibling_bbox| bbox_intersection_area(parent_bbox, sibling_bbox));
            bbox_center_x(child_bbox) >= parent_bbox.x0
                && bbox_center_x(child_bbox) <= parent_bbox.x1
                && paired_intersection > sibling_intersection
                && bbox_overlap_fraction(child_bbox, parent_bbox) + SIDE_BY_SIDE_CORRESPONDENCE_EPSILON
                    >= SIDE_BY_SIDE_CHILD_PARENT_OVERLAP
                && bbox_overlap_fraction(parent_bbox, child_bbox) + SIDE_BY_SIDE_CORRESPONDENCE_EPSILON
                    >= SIDE_BY_SIDE_CHILD_PARENT_OVERLAP
        })
}

fn bbox_center_x(bbox: &crate::types::BoundingBox) -> f64 {
    (bbox.x0 + bbox.x1) / 2.0
}

fn table_top(tables: &[crate::types::Table], index: usize) -> f64 {
    tables[index]
        .bounding_box
        .as_ref()
        .map_or(f64::NEG_INFINITY, |bbox| bbox.y1)
}

fn layout_children_for_parent(
    tables: &[crate::types::Table],
    native_count: usize,
    page_number: u32,
    parent_bbox: &crate::types::BoundingBox,
) -> Vec<usize> {
    let children = (native_count..tables.len())
        .filter(|&child| {
            tables[child].page_number == page_number
                && tables[child]
                    .bounding_box
                    .as_ref()
                    .is_some_and(|bbox| bbox_overlap_fraction(bbox, parent_bbox) >= SIDE_BY_SIDE_CHILD_PARENT_OVERLAP)
        })
        .collect();
    deduplicate_layout_candidates(tables, children)
}

fn table_union_bbox(left: &crate::types::Table, right: &crate::types::Table) -> Option<crate::types::BoundingBox> {
    let left = left.bounding_box.as_ref()?;
    let right = right.bounding_box.as_ref()?;
    Some(crate::types::BoundingBox {
        x0: left.x0.min(right.x0),
        y0: left.y0.min(right.y0),
        x1: left.x1.max(right.x1),
        y1: left.y1.max(right.y1),
    })
}

fn deduplicate_layout_candidates(tables: &[crate::types::Table], mut candidates: Vec<usize>) -> Vec<usize> {
    candidates.sort_by(|&left, &right| table_left(tables, left).total_cmp(&table_left(tables, right)));
    let mut unique: Vec<usize> = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let duplicate = unique.iter().position(|&existing| {
            let candidate_bbox = tables[candidate].bounding_box.as_ref().expect("candidate has bbox");
            let existing_bbox = tables[existing].bounding_box.as_ref().expect("candidate has bbox");
            bbox_overlap_fraction(candidate_bbox, existing_bbox) >= LAYOUT_CHILD_DUPLICATE_OVERLAP
                && bbox_overlap_fraction(existing_bbox, candidate_bbox) >= LAYOUT_CHILD_DUPLICATE_OVERLAP
        });
        if let Some(position) = duplicate {
            let existing = unique[position];
            if table_content_weight(&tables[candidate]) > table_content_weight(&tables[existing]) {
                unique[position] = candidate;
            }
        } else {
            unique.push(candidate);
        }
    }
    unique.sort_by(|&left, &right| table_left(tables, left).total_cmp(&table_left(tables, right)));
    unique
}

fn lower_content_table(tables: &[crate::types::Table], left: usize, right: usize) -> usize {
    if table_content_weight(&tables[left]) >= table_content_weight(&tables[right]) {
        right
    } else {
        left
    }
}

fn table_content_weight(table: &crate::types::Table) -> usize {
    table.cells.len() + table.markdown.len()
}

fn is_side_by_side_replacement(
    tables: &[crate::types::Table],
    parent: &crate::types::BoundingBox,
    children: &[usize],
) -> bool {
    let parent_width = parent.x1 - parent.x0;
    let parent_height = parent.y1 - parent.y0;
    if children.len() < 2 || parent_width <= 0.0 || parent_height <= 0.0 {
        return false;
    }
    let horizontally_disjoint = children.windows(2).all(|pair| {
        let left = tables[pair[0]].bounding_box.as_ref().expect("candidate has bbox");
        let right = tables[pair[1]].bounding_box.as_ref().expect("candidate has bbox");
        left.x1 <= right.x0 && vertical_overlap_fraction(left, right) >= SIDE_BY_SIDE_VERTICAL_OVERLAP
    });
    if !horizontally_disjoint {
        return false;
    }
    let covers_parent_height = children.iter().all(|&index| {
        let bbox = tables[index].bounding_box.as_ref().expect("candidate has bbox");
        let covered_height = (bbox.y1.min(parent.y1) - bbox.y0.max(parent.y0)).max(0.0);
        covered_height / parent_height >= SIDE_BY_SIDE_PARENT_HEIGHT_COVERAGE
    });
    if !covers_parent_height {
        return false;
    }
    let covered_width: f64 = children
        .iter()
        .map(|&index| {
            let bbox = tables[index].bounding_box.as_ref().expect("candidate has bbox");
            (bbox.x1.min(parent.x1) - bbox.x0.max(parent.x0)).max(0.0)
        })
        .sum();
    let covered_area: f64 = children
        .iter()
        .map(|&index| bbox_intersection_area(tables[index].bounding_box.as_ref().expect("candidate has bbox"), parent))
        .sum();
    covered_width / parent_width >= SIDE_BY_SIDE_PARENT_WIDTH_COVERAGE
        && covered_area / (parent_width * parent_height) >= SIDE_BY_SIDE_PARENT_AREA_COVERAGE
}

fn bbox_overlap_fraction(child: &crate::types::BoundingBox, parent: &crate::types::BoundingBox) -> f64 {
    let child_area = (child.x1 - child.x0).max(0.0) * (child.y1 - child.y0).max(0.0);
    if child_area == 0.0 {
        return 0.0;
    }
    bbox_intersection_area(child, parent) / child_area
}

fn bbox_intersection_area(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> f64 {
    let intersection_width = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let intersection_height = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    intersection_width * intersection_height
}

fn vertical_overlap_fraction(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> f64 {
    let overlap = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    let min_height = (a.y1 - a.y0).min(b.y1 - b.y0);
    if min_height <= 0.0 { 0.0 } else { overlap / min_height }
}

fn table_left(tables: &[crate::types::Table], index: usize) -> f64 {
    tables[index]
        .bounding_box
        .as_ref()
        .map_or(f64::INFINITY, |bbox| bbox.x0)
}

fn canonicalize_affected_table_rows(
    tables: Vec<(crate::types::Table, bool)>,
    affected_rows: Vec<(u32, crate::types::BoundingBox)>,
) -> Vec<(crate::types::Table, bool)> {
    let cohorts = affected_row_cohorts(affected_rows);
    if cohorts.is_empty() {
        return tables;
    }
    let assignments: Vec<_> = tables
        .iter()
        .map(|(table, _)| table_row_cohort(table, &cohorts))
        .collect();
    let mut cohort_tables: Vec<Vec<_>> = (0..cohorts.len()).map(|_| Vec::new()).collect();
    let mut source: Vec<Option<_>> = tables.into_iter().map(Some).collect();
    for (index, cohort) in assignments.iter().enumerate() {
        if let Some(cohort) = cohort {
            cohort_tables[*cohort].push(source[index].take().expect("assigned table is present"));
        }
    }
    for cohort in &mut cohort_tables {
        cohort.sort_by(|(left, _), (right, _)| canonical_table_order(left, right));
        cohort.reverse();
    }
    for (index, cohort) in assignments.iter().enumerate() {
        if let Some(cohort) = cohort {
            source[index] = Some(
                cohort_tables[*cohort]
                    .pop()
                    .expect("cohort table count matches assigned slots"),
            );
        }
    }
    source.into_iter().flatten().collect()
}

fn affected_row_cohorts(mut rows: Vec<(u32, crate::types::BoundingBox)>) -> Vec<(u32, Vec<crate::types::BoundingBox>)> {
    let mut cohorts = Vec::new();
    while let Some((page, seed)) = rows.pop() {
        let mut cohort = vec![seed];
        let mut changed = true;
        while changed {
            changed = false;
            rows.retain(|(candidate_page, candidate)| {
                let connected = *candidate_page == page
                    && cohort
                        .iter()
                        .any(|member| vertical_overlap_fraction(member, candidate) >= SIDE_BY_SIDE_VERTICAL_OVERLAP);
                if connected {
                    cohort.push(*candidate);
                    changed = true;
                }
                !connected
            });
        }
        cohorts.push((page, cohort));
    }
    cohorts.sort_by(|(left_page, left_rows), (right_page, right_rows)| {
        left_page.cmp(right_page).then_with(|| {
            let left_y = left_rows.iter().map(|row| row.y0).fold(f64::INFINITY, f64::min);
            let right_y = right_rows.iter().map(|row| row.y0).fold(f64::INFINITY, f64::min);
            left_y.total_cmp(&right_y)
        })
    });
    cohorts
}

fn table_row_cohort(table: &crate::types::Table, cohorts: &[(u32, Vec<crate::types::BoundingBox>)]) -> Option<usize> {
    let bbox = table.bounding_box.as_ref()?;
    cohorts
        .iter()
        .enumerate()
        .filter(|(_, (page, _))| *page == table.page_number)
        .map(|(index, (_, rows))| {
            let overlap = rows
                .iter()
                .map(|row| vertical_overlap_fraction(bbox, row))
                .fold(0.0_f64, f64::max);
            (index, overlap)
        })
        .filter(|(_, overlap)| *overlap >= SIDE_BY_SIDE_VERTICAL_OVERLAP)
        .max_by(|left, right| left.1.total_cmp(&right.1).then_with(|| right.0.cmp(&left.0)))
        .map(|(index, _)| index)
}

fn canonical_table_order(left: &crate::types::Table, right: &crate::types::Table) -> std::cmp::Ordering {
    let left_bbox = left.bounding_box.as_ref();
    let right_bbox = right.bounding_box.as_ref();
    left.page_number
        .cmp(&right.page_number)
        .then_with(|| {
            left_bbox
                .map_or(f64::INFINITY, |bbox| bbox.y0)
                .total_cmp(&right_bbox.map_or(f64::INFINITY, |bbox| bbox.y0))
        })
        .then_with(|| {
            left_bbox
                .map_or(f64::INFINITY, |bbox| bbox.x0)
                .total_cmp(&right_bbox.map_or(f64::INFINITY, |bbox| bbox.x0))
        })
        .then_with(|| left.markdown.cmp(&right.markdown))
}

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
) {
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
            let Some((y_ratio, x_ratio, candidate)) = page_number_observation(paragraph, page_height, page_width)
            else {
                continue;
            };
            sequence.observe(page_index, margin_band(y_ratio), x_ratio, &candidate);
            observations.push((page_index, paragraph_index, y_ratio, x_ratio));
        }
    }

    // Pass 2: confirm. Every page has now been observed.
    let mut confirmed = 0_usize;
    for (page_index, paragraph_index, y_ratio, x_ratio) in observations {
        let band = margin_band(y_ratio);
        // ~keep Geometric page numbers have a known region, unlike unpositioned tagged PageNumber artifacts.
        let preserve_region = match band {
            MarginBand::Top => include_headers,
            MarginBand::Bottom => include_footers,
            MarginBand::Body => true,
        };
        if preserve_region {
            continue;
        }
        if sequence.confidence_at(page_index, band, x_ratio) < PageNumberSequence::DELETION_THRESHOLD {
            continue;
        }
        if let Some(paragraph) = all_pages
            .get_mut(page_index)
            .and_then(|page| page.get_mut(paragraph_index))
        {
            paragraph.is_page_furniture = true;
            confirmed += 1;
        }
    }

    tracing::debug!(
        pages = all_pages.len(),
        confirmed,
        "page-number furniture confirmed by position and cross-page sequence"
    );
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
) -> Option<(f32, f32, super::page_number::PageNumberCandidate)> {
    if paragraph.heading_level.is_some()
        || paragraph.is_list_item
        || paragraph.is_code_block
        || paragraph.is_page_furniture
        || reads_vertically(paragraph)
        || paragraph.word_count > MAX_PAGE_NUMBER_WORD_COUNT
    {
        return None;
    }
    if !layout_class_permits_page_number_deletion(paragraph) {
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
const RUNNING_MARGIN_MAX_CHARS: usize = 120;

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
    if text.is_empty() || text.chars().count() > RUNNING_MARGIN_MAX_CHARS || has_deferred_layout_class(paragraph, hints)
    {
        return None;
    }
    Some((running_margin_key_text(&text), header))
}

/// Comparison key for a margin line, blind to the folio.
///
/// A running header or footer repeats its words on every page and changes only the
/// page number it carries, so `ACME REPORT - PAGE 3` and `ACME REPORT - PAGE 4` are one
/// running line. Two running lines that differ in their words still differ in the key.
fn running_margin_key_text(text: &str) -> String {
    let mut key = String::with_capacity(text.len());
    let mut in_digits = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            if !in_digits {
                key.push('#');
                in_digits = true;
            }
        } else {
            in_digits = false;
            key.push(ch);
        }
    }
    key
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
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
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
    deduplicate_paragraphs(pages, &ahash::AHashMap::new());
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

    if page_furniture_exceeds_budget(paragraphs, |_, paragraph| paragraph.is_page_furniture) {
        for para in paragraphs.iter_mut() {
            para.is_page_furniture = false;
        }
        return;
    }

    const MIN_SUBSTANTIVE_CHARS: usize = 80;

    paragraphs.retain(|p| {
        if !p.is_page_furniture {
            return true;
        }
        paragraph_alphanum_len(p) > MIN_SUBSTANTIVE_CHARS
    });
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

/// A hyphen that can end a wrapped line: a word hyphen, or U+00AD SOFT HYPHEN, which only
/// ever marks a discretionary break. Dashes and the math minus are excluded.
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
/// (`INTER-` / `ACTIONS`).
pub(crate) fn classify_wrap(left: &str, right: &str, witnesses: &HyphenWitnesses) -> WrapHyphen {
    let mut left_chars = left.chars();
    let Some(hyphen) = left_chars.next_back().filter(|&c| is_wrap_hyphen(c)) else {
        return WrapHyphen::NotApplicable;
    };
    let stem = left_chars.as_str();
    let stem_word = stem.rsplit(char::is_whitespace).next().unwrap_or(stem);
    let right = right.trim_start();
    let right_letters = leading_letters(right);
    // A word hyphen joining a compound keeps its hyphen; a soft hyphen never does, and a
    // token the hyphen also opens (a form's `-0-`) is a dash pair, not a compound. ~keep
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
    if is_all_caps_word(stem_letters) && is_all_caps_word(right_letters) {
        return compound;
    }
    if !starts_lowercase_word(right_letters) {
        return WrapHyphen::NotApplicable;
    }
    if stem_letters.chars().count() < MIN_WRAPPED_STEM_LETTERS {
        return compound;
    }
    let right_word = right.split_whitespace().next().unwrap_or("");
    if !last_letter.is_lowercase() || should_preserve_lexical_hyphen(stem_word, right_word, witnesses) {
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

/// Deduplicate paragraphs with identical text within each page.
///
/// Two-pass approach:
/// 1. Consecutive duplicates: remove identical body paragraphs at known,
///    coincident positions (catches repeated rendering artifacts).
/// 2. Non-consecutive duplicates: remove a body-text paragraph whose text is
///    also carried by a table detected on the same page (catches table
///    content rendered as both table and body text). A paragraph that no
///    detected table's cells carry is never touched by this pass, even if it
///    repeats another paragraph verbatim -- GH#1623 found a body sentence
///    deleted for matching an earlier title's words, with no table involved
///    at all. The comparison also preserves case, so a title-cased heading
///    cannot match a body fragment that differs only in case. ~keep
///
/// Only deduplicates body text — headings, list items, code blocks,
/// formulas, and captions are preserved even if duplicated.
fn deduplicate_paragraphs(
    all_pages: &mut [Vec<PdfParagraph>],
    table_coverage_by_page: &ahash::AHashMap<usize, Vec<TableCoverage>>,
) {
    for (page_index, page) in all_pages.iter_mut().enumerate() {
        if page.len() < 2 {
            continue;
        }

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

        let Some(page_tables) = table_coverage_by_page
            .get(&page_index)
            .filter(|tables| !tables.is_empty())
        else {
            continue;
        };

        let mut seen = ahash::AHashSet::new();
        let mut to_remove = Vec::new();
        for (idx, para) in page.iter().enumerate() {
            if !is_dedup_candidate(para) {
                continue;
            }
            let text = paragraph_text_whitespace_collapsed(para);
            if text.len() < 15 {
                continue;
            }
            let glyphs = normalize_for_table_coverage(&text);
            if glyphs.is_empty() || !page_tables.iter().any(|table| table.cell_text.contains(&glyphs)) {
                continue;
            }
            if !seen.insert((para.layout_region_path, text)) {
                to_remove.push(idx);
            }
        }

        for &idx in to_remove.iter().rev() {
            page.remove(idx);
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

/// Preserve case when comparing rendering artifacts or table duplicates (GH#1623). ~keep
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

    let mut split = Vec::with_capacity(items.len() + 1);
    split.push(run_in_list_fragment(para, lead.to_string(), false));
    for item in items {
        split.push(run_in_list_fragment(para, item.to_string(), true));
    }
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
    apply_to_all_segments(paragraphs, |text| fused_text_repairs(text, witnesses));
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
