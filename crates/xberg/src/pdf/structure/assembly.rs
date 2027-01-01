//! Final structured document assembly from classified paragraphs, with optional table interleaving.
//!
//! Produces an `InternalDocument` from per-page `PdfParagraph` data with tables
//! interleaved at their correct reading-order positions.

use std::borrow::Cow;

use crate::pdf::native::hierarchy::script_evidence::{SegmentIdentity, SegmentKey};

use super::lines::{
    crosses_visual_line_break, needs_space_between, raised_numeric_prefix_has_word_gap, same_line_segments_abut,
    same_line_segments_are_adjacent, same_line_segments_need_space, segments_need_space_at_line_break,
};
use super::pipeline::{WrapHyphen, classify_wrap};
use super::types::{LayoutHintClass, LayoutRegionPath, LayoutRegionTag, LineEnd, PdfLine, PdfParagraph};
use crate::types::document_structure::{AnnotationKind, ContentLayer, TextAnnotation};
use crate::types::extraction::BoundingBox;
use crate::types::internal::{ElementKind, InternalDocument, RelationshipKind, RelationshipTarget};
use crate::types::internal_builder::InternalDocumentBuilder;
use xberg_native_pdf::layout::TextSpan;

#[path = "assembly/ocr_table_lines.rs"]
mod ocr_table_lines;
#[path = "assembly/recovered_headers.rs"]
mod recovered_headers;
#[cfg(test)]
mod style_annotation_tests;

/// Assemble an `InternalDocument` from classified paragraphs with tables interleaved.
///
/// Builds a typed `InternalDocument` where each paragraph, heading, code block, formula,
/// list item, table, and image is represented as a distinct `InternalElement`.
///
/// The native route writes inline math into its paragraph text, so only OCR and the
/// tests call this plain entry point.
#[cfg(any(test, feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) fn assemble_internal_document(
    pages: Vec<Vec<PdfParagraph>>,
    tables: &[crate::types::Table],
    images: Option<&[crate::types::ExtractedImage]>,
    image_positions: &[(u32, u32)],
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> InternalDocument {
    assemble_internal_document_ref(&pages, tables, images, image_positions, hyphen_witnesses)
}

/// [`assemble_internal_document`] over borrowed pages, for callers that keep using them. ~keep
#[cfg(any(test, feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) fn assemble_internal_document_ref(
    pages: &[Vec<PdfParagraph>],
    tables: &[crate::types::Table],
    images: Option<&[crate::types::ExtractedImage]>,
    image_positions: &[(u32, u32)],
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> InternalDocument {
    let mut document = assemble_pages_with_inline_math(
        pages,
        tables,
        &[],
        images,
        image_positions,
        hyphen_witnesses,
        false,
        &[],
        &[],
    );
    // The native route finalizes hyphens in `normalize_element_text`; OCR has no such pass.
    for element in &mut document.elements {
        super::pipeline::finalize_element_hyphens(element);
    }
    document
}

/// Assemble one page of a document as a document of its own. The page is page 1 of the result, so
/// its tables, which carry their number in the whole document, are numbered 1 to match. A table
/// left under another number finds no page and its text is written beside the page text. ~keep
#[cfg(feature = "ocr-pipeline")]
pub(crate) fn assemble_single_page_document(
    paragraphs: Vec<PdfParagraph>,
    page_tables: &[crate::types::Table],
    images: Option<&[crate::types::ExtractedImage]>,
) -> InternalDocument {
    let tables: Vec<crate::types::Table> = page_tables
        .iter()
        .map(|table| crate::types::Table {
            page_number: 1,
            ..table.clone()
        })
        .collect();
    assemble_internal_document(vec![paragraphs], &tables, images, &[], &Default::default())
}

/// [`assemble_internal_document`] with inline math written into native paragraph text.
///
/// OCR text is excluded: recognition output is checked against the native ink it
/// replaces (`did not recover the N glyphs`), and rewriting it would break that
/// accounting.
///
/// `page_frames` holds, per page, the rotation of the text extracted from it, or `None` where no
/// text was: table suppression can leave a turned page without a paragraph to read it from. ~keep
#[allow(clippy::too_many_arguments)]
pub(crate) fn assemble_internal_document_with_inline_math(
    pages: Vec<Vec<PdfParagraph>>,
    tables: &[crate::types::Table],
    closed_box: &[bool],
    images: Option<&[crate::types::ExtractedImage]>,
    image_positions: &[(u32, u32)],
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
    inline_math: bool,
    page_frames: &[Option<Option<f32>>],
    captions: &[Vec<TextSpan>],
) -> InternalDocument {
    assemble_pages_with_inline_math(
        &pages,
        tables,
        closed_box,
        images,
        image_positions,
        hyphen_witnesses,
        inline_math,
        page_frames,
        captions,
    )
}

#[allow(clippy::too_many_arguments)]
fn assemble_pages_with_inline_math(
    pages: &[Vec<PdfParagraph>],
    tables: &[crate::types::Table],
    closed_box: &[bool],
    images: Option<&[crate::types::ExtractedImage]>,
    image_positions: &[(u32, u32)],
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
    inline_math: bool,
    page_frames: &[Option<Option<f32>>],
    captions: &[Vec<TextSpan>],
) -> InternalDocument {
    tracing::debug!(
        page_count = pages.len(),
        table_count = tables.len(),
        image_count = image_positions.len(),
        total_paragraphs = pages.iter().map(|p| p.len()).sum::<usize>(),
        "assemble_internal_document: start"
    );
    let mut builder = InternalDocumentBuilder::new("pdf");
    builder.set_inline_math(inline_math);

    let mut tables_by_page: std::collections::BTreeMap<u32, Vec<(&crate::types::Table, bool)>> =
        std::collections::BTreeMap::new();
    for (index, table) in tables.iter().enumerate() {
        let boxed = closed_box.get(index).copied().unwrap_or(false);
        tables_by_page
            .entry(table.page_number)
            .or_default()
            .push((table, boxed));
    }

    let mut images_by_page: std::collections::BTreeMap<u32, Vec<u32>> = std::collections::BTreeMap::new();
    for &(page_idx, image_index) in image_positions {
        images_by_page.entry(page_idx).or_default().push(image_index);
    }

    let mut has_emitted_content = false;
    for (page_idx, page_paragraphs) in pages.iter().enumerate() {
        let merged_paragraphs = merge_split_line_paragraphs(page_paragraphs, hyphen_witnesses);
        let paragraphs = merged_paragraphs.as_ref();
        let page_num = Some((page_idx + 1) as u32);
        let page_tables = tables_by_page.remove(&((page_idx + 1) as u32));

        let page_captions = captions.get(page_idx).map(Vec::as_slice).unwrap_or_default();

        let page_has_content = !paragraphs.is_empty()
            || !page_captions.is_empty()
            || page_tables
                .as_ref()
                .is_some_and(|t| t.iter().any(|(tb, _)| !crate::table_to_markdown(tb).trim().is_empty()))
            || images_by_page.contains_key(&((page_idx + 1) as u32));

        if page_has_content && has_emitted_content {
            builder.push_page_break();
        }

        if let Some(ref page_tables) = page_tables {
            tracing::debug!(
                page = page_idx + 1,
                tables = page_tables.len(),
                paragraphs = paragraphs.len(),
                "assembling page with tables"
            );
        }

        let page_image_boxes: Vec<crate::types::BoundingBox> = images_by_page
            .get(&((page_idx + 1) as u32))
            .into_iter()
            .flatten()
            .filter_map(|&image_index| {
                images
                    .and_then(|imgs| imgs.get(image_index as usize))
                    .and_then(|image| image.bounding_box)
            })
            .collect();
        let (paragraph_elem_map, page_end_transition_index) = if let Some(page_tables) = page_tables {
            let (page_tables, page_closed_box): (Vec<_>, Vec<_>) = page_tables.into_iter().unzip();
            let turned = page_frames
                .get(page_idx)
                .copied()
                .flatten()
                .unwrap_or_else(|| turned_reading_frame(paragraphs));
            assemble_page_elements_with_tables(
                &mut builder,
                paragraphs,
                &page_tables,
                &page_closed_box,
                page_num,
                hyphen_witnesses,
                &page_image_boxes,
                turned,
            )
        } else {
            assemble_page_elements(&mut builder, paragraphs, page_num, hyphen_witnesses, &page_image_boxes)
        };

        if page_has_content {
            has_emitted_content = true;
        }

        let image_indices = images_by_page.get(&((page_idx + 1) as u32)).map(Vec::as_slice);
        interleave_into_page(
            &mut builder,
            paragraphs,
            &paragraph_elem_map,
            page_end_transition_index,
            image_indices.unwrap_or_default(),
            images,
            page_captions,
            (page_idx + 1) as u32,
        );
    }

    for (&page_idx, page_tables) in &tables_by_page {
        let page_num = Some(page_idx);
        for &(table, _) in page_tables {
            if !crate::table_to_markdown(table).trim().is_empty() {
                let bbox = table.bounding_box.map(|bb| BoundingBox {
                    x0: bb.x0,
                    y0: bb.y0,
                    x1: bb.x1,
                    y1: bb.y1,
                });
                builder.push_table(table.clone(), page_num, bbox);
            }
        }
    }

    if let Some(image_indices) = images_by_page.get(&0) {
        for &image_index in image_indices {
            let elem = crate::types::internal::InternalElement::text(ElementKind::Image { image_index }, "", 0);
            builder.push_element(elem);
        }
    }

    let mut doc = builder.build();
    doc.page_numbers = (1..=pages.len() as u32).collect();
    tracing::debug!(
        output_elements = doc.elements.len(),
        "assemble_internal_document complete"
    );
    doc
}

#[derive(Clone, Copy)]
struct ParagraphElementPosition {
    paragraph_index: usize,
    element_index: u32,
    transition_index: u32,
}

/// Push paragraph elements for a page without tables.
///
/// Returns the element and structural-transition positions for every non-caption
/// paragraph in page order, used by [`interleave_into_page`].
fn assemble_page_elements(
    builder: &mut InternalDocumentBuilder,
    paragraphs: &[PdfParagraph],
    page: Option<u32>,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
    image_boxes: &[crate::types::BoundingBox],
) -> (Vec<ParagraphElementPosition>, u32) {
    let merged_paragraphs = merge_split_line_paragraphs(paragraphs, hyphen_witnesses);
    let paragraphs = merged_paragraphs.as_ref();
    let mut in_list = false;
    let mut open_regions = Vec::new();
    let mut paragraph_elem_map = Vec::new();
    let mut list_anchor: Option<&PdfParagraph> = None;
    let mut continuation_tail: Option<&PdfParagraph> = None;
    let mut open_item_element: Option<u32> = None;

    for (para_idx, para) in paragraphs.iter().enumerate() {
        if para.caption_for.is_some() {
            continue;
        }

        let no_word = carries_no_word(paragraph_effective_text(para, hyphen_witnesses).as_str())
            && !para.is_code_block
            && !para.is_formula
            && para.heading_level.is_none();
        let continues = in_list
            && list_anchor
                .zip(continuation_tail)
                .is_some_and(|(anchor, tail)| continues_list_item(anchor, tail, para, hyphen_witnesses));
        // An image between the item and its remainder keeps its place: merging them would move
        // the image ahead of text it follows.
        let split_by_image =
            continues && continuation_tail.is_some_and(|tail| image_sits_between(tail, para, image_boxes));
        let transition_index = builder.element_count();
        transition_layout_path(
            builder,
            &mut open_regions,
            effective_layout_path(para),
            &mut in_list,
            page,
        );

        if para.is_list_item && !in_list {
            builder.push_list(list_item_is_ordered(para));
            in_list = true;
        } else if !para.is_list_item && in_list && !continues && !no_word {
            builder.end_list();
            in_list = false;
        }
        if para.is_list_item {
            list_anchor = Some(para);
            continuation_tail = Some(para);
        } else if in_list && continues {
            continuation_tail = Some(para);
        } else if !in_list {
            list_anchor = None;
            continuation_tail = None;
            open_item_element = None;
        }

        if continues
            && !split_by_image
            && !paragraph_has_scripts(para)
            && !para.is_formula
            && let Some(index) = open_item_element
        {
            let (text, annotations) = paragraph_text_and_annotations(para, hyphen_witnesses);
            // A math sentinel must stay in an element of its own to render as math; a plain
            // paragraph joins the item's text and keeps its formatting annotations.
            let has_math = text.contains(['$', '\\'])
                || text.contains("^{")
                || text.contains("_{")
                || annotations.iter().any(|a| a.kind.math_display().is_some());
            if !has_math && annotations.is_empty() && !para.is_bold {
                let styles = text_style_annotations(para, hyphen_witnesses, &text, &[]);
                let (text, annotations) = trim_continuation(text, styles);
                builder.append_continuation(index, &text, &annotations);
                paragraph_elem_map.push(ParagraphElementPosition {
                    paragraph_index: para_idx,
                    element_index: index,
                    transition_index,
                });
                emit_caption_elements(builder, paragraphs, para_idx, page, index);
                continue;
            }
        }

        let elem_idx = push_paragraph_element(builder, para, page, hyphen_witnesses);
        if para.is_list_item {
            open_item_element = Some(elem_idx);
        } else if continues {
            // The continuation was emitted on its own (math, a script, a formula or bold text).
            // A later continuation must follow that element, not append ahead of it to the item.
            open_item_element = None;
        }
        paragraph_elem_map.push(ParagraphElementPosition {
            paragraph_index: para_idx,
            element_index: elem_idx,
            transition_index,
        });
        emit_caption_elements(builder, paragraphs, para_idx, page, elem_idx);
    }

    let page_end_transition_index = builder.element_count();
    close_list(builder, &mut in_list);
    close_layout_path(builder, &mut open_regions);

    (paragraph_elem_map, page_end_transition_index)
}

/// Insert each page image and push button caption at its reading-order position among
/// the page's already-pushed paragraph elements, so VLM captions, OCR text and button
/// captions render inline instead of trailing the whole page.
///
/// An item with a box on a page that has at least one positioned paragraph
/// (`block_bbox.is_some()`) is inserted before the first horizontally-overlapping
/// paragraph whose top-y is below the item's top-y. If no such paragraph exists,
/// vertical order alone is used as a fallback. Images without a `bounding_box`, and
/// items on pages with no positioned paragraphs, are appended after the text.
#[allow(clippy::too_many_arguments)]
fn interleave_into_page(
    builder: &mut InternalDocumentBuilder,
    paragraphs: &[PdfParagraph],
    paragraph_elem_map: &[ParagraphElementPosition],
    page_end_transition_index: u32,
    image_indices: &[u32],
    images: Option<&[crate::types::ExtractedImage]>,
    captions: &[TextSpan],
    page_number: u32,
) {
    let page_has_positioned_paragraph = paragraph_elem_map
        .iter()
        .any(|position| paragraphs[position.paragraph_index].block_bbox.is_some());
    let target = |bbox: Option<crate::types::BoundingBox>| {
        bbox.filter(|_| page_has_positioned_paragraph)
            .and_then(|bbox| image_target_element(paragraphs, paragraph_elem_map, page_end_transition_index, bbox))
    };

    let image_items = image_indices.iter().map(|&image_index| {
        let bbox = images
            .and_then(|imgs| imgs.get(image_index as usize))
            .and_then(|img| img.bounding_box);
        (target(bbox), image_element(images, image_index, page_number))
    });
    let caption_items = captions.iter().map(|caption| {
        let element = caption_element(caption, page_number);
        (target(element.bbox), element)
    });

    let mut positioned = Vec::new();
    let mut appended = Vec::new();
    for (source_order, (target, element)) in image_items.chain(caption_items).enumerate() {
        match target {
            Some(elem_idx) => positioned.push((elem_idx, source_order, element)),
            None => appended.push(element),
        }
    }

    // Insert from the highest target index down so earlier insertions never shift
    // pending target indices. For an equal target, reverse source order preserves
    // the original order despite repeated insert-before operations.
    positioned.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    for (elem_idx, _, element) in positioned {
        builder.insert_element_before(elem_idx, element);
    }

    for element in appended {
        builder.push_element(element);
    }
}

/// The paragraph a push button caption reads as, at the button's box.
fn caption_element(caption: &TextSpan, page_number: u32) -> crate::types::internal::InternalElement {
    let mut element = crate::types::internal::InternalElement::text(ElementKind::Paragraph, caption.text.as_str(), 0);
    element.page = Some(page_number);
    element.bbox = Some(BoundingBox {
        x0: f64::from(caption.bbox.x),
        y0: f64::from(caption.bbox.y),
        x1: f64::from(caption.bbox.x + caption.bbox.width),
        y1: f64::from(caption.bbox.y + caption.bbox.height),
    });
    element
}

/// Whether a positioned image falls between `tail` and `paragraph`, in `paragraph`'s column.
///
/// A list item and its wrapped remainder are merged into one element, so the image would have
/// no boundary to sit on and would be placed ahead of the item it follows.
fn image_sits_between(
    tail: &PdfParagraph,
    paragraph: &PdfParagraph,
    image_boxes: &[crate::types::BoundingBox],
) -> bool {
    let (Some((_, _, _, tail_top)), Some((left, _, right, top))) = (tail.block_bbox, paragraph.block_bbox) else {
        return false;
    };
    image_boxes.iter().any(|image| {
        let image_top = image.y1 as f32;
        image_top < tail_top && image_top > top && (image.x0 as f32) < right && (image.x1 as f32) > left
    })
}

fn image_target_element(
    paragraphs: &[PdfParagraph],
    paragraph_elem_map: &[ParagraphElementPosition],
    page_end_transition_index: u32,
    image_bbox: crate::types::BoundingBox,
) -> Option<u32> {
    let image_top = image_bbox.y1 as f32;
    let below_image = |para_idx: usize| {
        paragraphs[para_idx]
            .block_bbox
            .is_some_and(|(_, _, _, top)| top < image_top)
    };
    let horizontally_overlaps = |para_idx: usize| {
        paragraphs[para_idx]
            .block_bbox
            .is_some_and(|(left, _, right, _)| left < image_bbox.x1 as f32 && right > image_bbox.x0 as f32)
    };

    if let Some(position) = paragraph_elem_map
        .iter()
        .find(|position| horizontally_overlaps(position.paragraph_index) && below_image(position.paragraph_index))
    {
        return Some(position.element_index);
    }

    if let Some(position) = paragraph_elem_map
        .iter()
        .rposition(|position| horizontally_overlaps(position.paragraph_index))
    {
        return Some(
            paragraph_elem_map
                .get(position + 1)
                .map_or(page_end_transition_index, |next| next.transition_index),
        );
    }

    paragraph_elem_map
        .iter()
        .find(|position| below_image(position.paragraph_index))
        .map(|position| position.element_index)
}

/// Build the `ElementKind::Image` element for an image, carrying its OCR text (if any).
fn image_element(
    images: Option<&[crate::types::ExtractedImage]>,
    image_index: u32,
    page_number: u32,
) -> crate::types::internal::InternalElement {
    let ocr_text = images
        .and_then(|imgs| imgs.get(image_index as usize))
        .and_then(|img| img.ocr_result.as_ref())
        .map(|res| res.content.as_str())
        .unwrap_or("");

    crate::types::internal::InternalElement::text(ElementKind::Image { image_index }, ocr_text, 0)
        .with_page(page_number)
}

/// Minimum fraction of a paragraph's own area a table's bounding box must cover before the
/// paragraph is even considered for table-duplicate suppression. Mirrors the coverage
/// threshold `pdf::structure::pipeline::tables::filter_segments_by_table_bboxes` uses for the
/// equivalent native-span check (GH#1616).
const MIN_TABLE_COVERAGE_AREA_RATIO: f32 = 0.5;

/// Lowercased alphanumeric tokens, for an order-insensitive table-coverage text match.
///
/// GH#1622: a substring match on normalized glyph concatenation -- the shape
/// `pdf::structure::pipeline::tables::filter_segments_by_table_bboxes` uses for the #1616 native-span
/// fix -- assumes the paragraph's word order matches the table's cell order. That holds for
/// native text spans (extracted in their own visual order) but not for OCR: TATR's cell grid
/// is a row/column intersection independent of the flattened paragraph's own line-by-line OCR
/// order, so a malformed grid routinely reassembles the same words in a different order (e.g.
/// "Site 01 | Samples 6 | Status Complete" from a grid vs. "Site Samples Status 01 6 Complete"
/// from the flattened paragraph). Measured on `ocr1599.pdf`: a substring match found zero
/// matches against this exact pair and suppressed nothing. Token-multiset containment is
/// insensitive to the reordering while still requiring every one of the paragraph's own words
/// to be accounted for in the table -- the same multiset-containment shape
/// `extractors::pdf::ocr::document::ocr_structure_heuristic_token_retention` already uses for
/// GH#1622's other symptom. Reimplemented locally rather than shared (`avoid-duplication`):
/// this is the third such shape in the crate (after `image.rs`'s `alphanumeric_token_retention`
/// and `document.rs`'s), each over different geometry/visibility; consolidating them behind
/// one shared home is a reasonable follow-up but out of scope for this fix. ~keep
///
/// Table cells are read from spans that compose a spacing accent drawn over a letter, while
/// body text keeps it apart (`École` against `´Ecole`, `Fröhlich` against `Fro¨hlich`), so
/// both are compared with their accents removed (#3979). ~keep
///
/// A grid can hold every letter and digit of a line and still lack a sign that changes what a
/// value says, so those signs are tokens too. They are read before the accents are removed,
/// which drops `~`. ~keep
fn table_coverage_tokens(text: &str) -> Vec<String> {
    let mut tokens = table_word_tokens(text);
    tokens.extend(value_sign_tokens(text));
    tokens
}

/// The words and the numbers of `text`, in their order and without any sign.
fn table_word_tokens(text: &str) -> Vec<String> {
    let text = &*xberg_native_pdf::text::without_accents(text);
    let mut tokens = Vec::new();
    let mut start = 0;
    let mut previous = None;
    let mut characters = text.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        // A decimal value must be carried whole. Its digit groups can also occur in unrelated cells. ~keep
        let decimal_point = character == '.'
            && previous.is_some_and(|c: char| c.is_ascii_digit())
            && characters.peek().is_some_and(|(_, next)| next.is_ascii_digit());
        // The same holds for a thousands group: the digits of `1,914` are no stand-in for a printed `1`. ~keep
        let digit_group = character == ','
            && previous.is_some_and(|c: char| c.is_ascii_digit())
            && is_three_digit_group(&text.as_bytes()[index + 1..]);
        if !character.is_alphanumeric() && !decimal_point && !digit_group {
            if start < index {
                tokens.push(text[start..index].to_lowercase());
            }
            start = index + character.len_utf8();
        }
        previous = Some(character);
    }
    if start < text.len() {
        tokens.push(text[start..].to_lowercase());
    }
    tokens
}

/// The signs of `text` that change what a value says. A dash counts only as a minus sign that
/// opens a number: a dash apart from a number also marks a nil value, which a grid empties.
/// A `~` after a letter is an accent.
///
/// A recognizer reads one printed minus as `-` in one place and `~` in another, so both written
/// against a number yield one token, "this number has a minus". Every other sign, and a sign apart
/// from a number, is its own token. A ruled line or a leader can touch the minus in one of the two
/// texts only (`|-29,037` against `| -29,037`), so such a mark opens a number as a space does. ~keep
fn value_sign_tokens(text: &str) -> Vec<String> {
    let is_leader_or_rule = |c: char| matches!(c, '|' | '=' | '~' | '_' | '.' | '\u{b7}' | '\u{2026}');
    let is_currency = |c: char| matches!(c, '$' | '\u{a3}' | '\u{a5}' | '\u{20ac}');
    let mut signs = Vec::new();
    let mut before: Option<char> = None;
    for (index, character) in text.char_indices() {
        let following = &text[index + character.len_utf8()..];
        let sign = match character {
            '-' | '\u{2212}' | '\u{2013}' | '\u{2014}' => (before
                .is_none_or(|c| c.is_whitespace() || c == '(' || is_currency(c) || is_leader_or_rule(c))
                && following.starts_with(|next: char| next.is_ascii_digit() || is_currency(next)))
            .then_some('-'),
            '~' => (!before.is_some_and(char::is_alphabetic)).then_some('~'),
            '+' | '<' | '>' | '\u{b1}' | '\u{2264}' | '\u{2265}' => Some(character),
            _ => None,
        };
        signs.extend(sign.map(|sign| {
            leading_number(following.trim_start_matches(is_currency))
                .filter(|_| matches!(sign, '-' | '~'))
                .map_or_else(|| sign.to_string(), |number| format!("-{number}"))
        }));
        before = Some(character);
    }
    signs
}

/// The number `text` opens with, cut where [`table_coverage_tokens`] cuts one: digits with their
/// thousands groups and decimals.
fn leading_number(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut end = 0;
    while let Some(&byte) = bytes.get(end) {
        let joins_digits = end > 0
            && match byte {
                b'.' => bytes.get(end + 1).is_some_and(u8::is_ascii_digit),
                b',' => is_three_digit_group(&bytes[end + 1..]),
                _ => false,
            };
        if !byte.is_ascii_digit() && !joins_digits {
            break;
        }
        end += 1;
    }
    (end > 0).then(|| &text[..end])
}

/// Whether `following` opens with exactly three digits: the group after a thousands separator. ~keep
fn is_three_digit_group(following: &[u8]) -> bool {
    following.len() >= 3
        && following[..3].iter().all(u8::is_ascii_digit)
        && !following.get(3).is_some_and(u8::is_ascii_digit)
}

/// Multiset of tokens everything a table actually carries -- cells when populated, otherwise
/// the rendered markdown -- for the "carries" half of the coverage test below.
fn table_coverage_token_counts(table: &crate::types::Table) -> std::collections::HashMap<String, usize> {
    let tokens = if table.cells.iter().any(|row| !row.is_empty()) {
        table
            .cells
            .iter()
            .flat_map(|row| row.iter())
            .flat_map(|cell| table_coverage_tokens(cell))
            .collect::<Vec<_>>()
    } else {
        let markdown = crate::table_to_markdown(table);
        table_coverage_tokens(&markdown)
    };
    let mut counts = std::collections::HashMap::new();
    for token in tokens {
        *counts.entry(token).or_insert(0usize) += 1;
    }
    counts
}

/// Whether every token of `text` (as a multiset) is accounted for within `table_token_counts`
/// -- order-insensitive containment, so a table whose cell grid reassembled the same words in
/// a different sequence than the source paragraph still counts as carrying it.
fn table_carries_every_token(text: &str, table_token_counts: &std::collections::HashMap<String, usize>) -> bool {
    table_carries_tokens(table_coverage_tokens(text), table_token_counts)
}

fn table_carries_tokens(tokens: Vec<String>, table_token_counts: &std::collections::HashMap<String, usize>) -> bool {
    let mut remaining = table_token_counts.clone();
    for token in tokens {
        match remaining.get_mut(&token) {
            Some(count) if *count > 0 => *count -= 1,
            _ => return false,
        }
    }
    true
}

/// The text `paragraph` would actually render as, mirroring `push_paragraph_element`'s own
/// `get_text` closure: `.text` when populated (the bare-text-heuristic-path shape), otherwise
/// joined from `.lines` (the geometry-backed shape every OCR-layout paragraph actually uses --
/// `.text` is empty there, so reading `.text` alone always saw an empty string and never
/// matched any table).
fn paragraph_effective_text(paragraph: &PdfParagraph, hyphen_witnesses: &super::pipeline::HyphenWitnesses) -> String {
    if !paragraph.text.is_empty() {
        paragraph.text.clone()
    } else {
        join_line_texts_plain(&paragraph.lines, hyphen_witnesses)
    }
}

/// Whether `text` carries no letter or digit: a checkbox glyph or a stray mark between an item and
/// its wrapped remainder. It neither ends the item nor names a section.
fn carries_no_word(text: &str) -> bool {
    !text.chars().any(char::is_alphanumeric)
}

/// Whether `paragraph` is the wrapped remainder of the list item `anchor`. The extractor splits
/// an item whose text runs past one line into a list item and a plain paragraph with no marker of
/// its own, and a blank line then ended the list and dropped the remainder out of the item.
///
/// `tail` is the last substantive paragraph the item already holds, item or continuation: a run
/// of wrapped lines is judged by the line just above it, not by the item's first line. The
/// continuation must sit in the same text column and open with a lower-case word or a number
/// value that is not a list label. ~keep
fn continues_list_item(
    anchor: &PdfParagraph,
    tail: &PdfParagraph,
    paragraph: &PdfParagraph,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> bool {
    if !anchor.is_list_item
        || paragraph.is_list_item
        || paragraph.is_code_block
        || paragraph.heading_level.is_some()
        || !same_text_column(tail, paragraph)
        || !same_text_column(anchor, paragraph)
    {
        return false;
    }
    let text = paragraph_effective_text(paragraph, hyphen_witnesses);
    let tail_text = paragraph_effective_text(tail, hyphen_witnesses);
    // A wrapped line sits on the line above; unpositioned paragraphs (the full-text shape) keep
    // the text-only decision. A bare integer opener already needs the same pitch.
    let positioned = tail.block_bbox.is_some() && paragraph.block_bbox.is_some();
    starts_a_continuation(&text)
        && (!bare_integer_start(&text) || tight_line_gap(tail, paragraph))
        && (!positioned || tight_line_gap(tail, paragraph))
        && words_with_a_letter(&tail_text) >= 4
        && !ends_a_sentence(tail_text.trim_end())
}

/// Whether `text` opens with a bare integer (`12 Pursuant...`, `35 cm ...`). A wrapped line can
/// begin with one; a footnote or a new numbered row also can, and only the line pitch tells them
/// apart.
fn bare_integer_start(text: &str) -> bool {
    text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{fffe}')
        .split_whitespace()
        .find(|token| token.chars().any(|c| c.is_alphabetic() || c.is_ascii_digit()))
        .is_some_and(|token| token.chars().all(|c| c.is_ascii_digit()))
}

/// Whether `paragraph` begins on `previous`'s next line rather than a paragraph below it.
fn tight_line_gap(previous: &PdfParagraph, paragraph: &PdfParagraph) -> bool {
    let (Some(previous_bbox), Some(bbox)) = (previous.block_bbox, paragraph.block_bbox) else {
        return false;
    };
    let gap = previous_bbox.1 - bbox.3;
    let font = previous.dominant_font_size.max(paragraph.dominant_font_size).max(1.0);
    gap.abs() <= 1.6 * font
}

/// Whether `text` opens a continuation: a lower-case word, or a numeric value that is not a
/// numbered list label. A source glyph that carries nothing (`\u{fffe}`, a checkbox) is skipped.
fn starts_a_continuation(text: &str) -> bool {
    let trimmed = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{fffe}');
    // A source glyph can open the line (`☐ 100 - pressure`); the numbered-row scan must start at
    // the first token that carries a glyph, not at the mark in front of it.
    let numbered = trimmed.trim_start_matches(|c: char| !c.is_alphanumeric());
    // `100 - pressure` and `100.` are numbered rows, not the rest of the sentence above them.
    // A separator between digits is a decimal point or a thousands mark (`4.3`, `1,000`).
    let digits_end = numbered.find(|c: char| !c.is_ascii_digit()).unwrap_or(numbered.len());
    if digits_end > 0 {
        let after: Vec<char> = numbered[digits_end..].chars().collect();
        if let Some(separator_at) = after.iter().position(|c| !c.is_whitespace()) {
            let separator = after[separator_at];
            let between_digits =
                matches!(separator, '.' | ',') && after.get(separator_at + 1).is_some_and(|c| c.is_ascii_digit());
            if matches!(separator, '-' | '\u{2013}' | '\u{2014}' | '\u{2212}' | '.' | ')' | ':') && !between_digits {
                return false;
            }
        }
    }
    let Some(first) = trimmed
        .split_whitespace()
        .find(|token| token.chars().any(|c| c.is_alphabetic() || c.is_ascii_digit()))
    else {
        return false;
    };
    // `4.3 × 10⁻⁹ l` continues `... 4.3 nm/m or`; a bare number (`12 Pursuant...`) or a
    // field label (`27a.`) starts its own block.
    if first.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        let digits_end = first.find(|c: char| !c.is_ascii_digit()).unwrap_or(first.len());
        // `27a.` is a form field label; `4.3` and `100,` are values.
        if first[digits_end..].chars().any(char::is_alphabetic) {
            return false;
        }
        return true;
    }
    let word: String = first.chars().take_while(|c| c.is_alphabetic()).collect();
    let Some(first_letter) = word.chars().next() else {
        return false;
    };
    let markup = first[word.len()..]
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || matches!(c, '<' | '$' | '^' | '_'));
    first_letter.is_lowercase() && (word.chars().count() >= 2 || markup)
}

/// Words of `text` that carry a letter. A bare list label (`A. Background`) is complete and a
/// following paragraph is not its wrapped rest.
fn words_with_a_letter(text: &str) -> usize {
    text.split_whitespace()
        .filter(|word| word.chars().any(char::is_alphabetic))
        .count()
}

/// Whether `text` ends a sentence.
fn ends_a_sentence(text: &str) -> bool {
    text.ends_with(['.', '!', '?', ':', ';'])
}

/// The left edge of the first segment of `paragraph` that carries a letter: the item's text
/// starts after its marker, and a wrapped remainder starts at the same place.
fn text_left(paragraph: &PdfParagraph) -> Option<f32> {
    paragraph
        .lines
        .iter()
        .flat_map(|line| line.segments.iter())
        .filter(|segment| segment.text.chars().any(char::is_alphanumeric))
        .map(|segment| segment.x)
        .fold(None, |left: Option<f32>, x| Some(left.map_or(x, |left| left.min(x))))
}

/// Whether `paragraph` sits in `previous`'s text column. A two-column page interleaves the
/// columns line by line, and a lower-case paragraph from the other column is not this item's
/// wrapped rest. Paragraphs without segment geometry keep the text-only decision.
fn same_text_column(previous: &PdfParagraph, paragraph: &PdfParagraph) -> bool {
    let (Some(previous_left), Some(left)) = (text_left(previous), text_left(paragraph)) else {
        return true;
    };
    let font = previous.dominant_font_size.max(paragraph.dominant_font_size).max(1.0);
    // The item's marker sits left of its text, so a wrapped remainder may start a little left of
    // the item's first glyph and a nested remainder a little right. A paragraph in the other
    // column of a two-column page is far to one side.
    left >= previous_left - 4.0 * font && left <= previous_left + 8.0 * font
}

/// The rendered text and annotations of `paragraph`, mirroring the choice
/// `push_paragraph_element_by_kind` makes for a list item.
fn paragraph_text_and_annotations(
    paragraph: &PdfParagraph,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> (String, Vec<crate::types::TextAnnotation>) {
    if paragraph.lines.is_empty() {
        (paragraph_effective_text(paragraph, hyphen_witnesses), Vec::new())
    } else {
        extract_text_and_annotations(paragraph, hyphen_witnesses)
    }
}

/// Drop the leading whitespace and checkbox glyphs of a wrapped remainder, moving its
/// annotations back by the removed bytes.
fn trim_continuation(
    text: String,
    annotations: Vec<crate::types::TextAnnotation>,
) -> (String, Vec<crate::types::TextAnnotation>) {
    let trimmed = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{fffe}');
    let shift = (text.len() - trimmed.len()) as u32;
    let annotations = annotations
        .into_iter()
        .filter_map(|annotation| {
            let start = annotation.start.saturating_sub(shift);
            let end = annotation.end.saturating_sub(shift);
            (start < end).then_some(crate::types::TextAnnotation {
                start,
                end,
                ..annotation
            })
        })
        .collect();
    (trimmed.to_owned(), annotations)
}

/// Whether `paragraph` (whose rendered text is `paragraph_text`) should be suppressed from
/// the paragraph stream because `table` already renders its text as a grid cell.
///
/// GH#1622 investigation: `assemble_page_elements_with_tables` interleaved tables into the
/// paragraph stream by geometric slot but never suppressed the source paragraph, so a
/// TATR-recognized table's flattened source text still appeared as an ordinary paragraph
/// immediately next to the correctly-gridded table -- observed directly on a fixture while
/// investigating GH#1622 (the sidebar/status table on `ocr1599.pdf` renders twice). Geometry
/// alone is deliberately not sufficient: GH#1616 already established that a reconstructed
/// grid need not span every printed run inside its own bounding box, so suppressing on
/// coverage alone deletes columns the grid left out. Requiring the table's own normalized
/// cell/markdown text to actually contain the paragraph's normalized text (mirroring
/// `pdf::structure::pipeline::tables::filter_segments_by_table_bboxes`, the #1616 fix for the
/// equivalent native-span path) keeps a paragraph that merely overlaps a table's bbox but
/// carries text the grid does not.
///
/// The token multiset is counted over the whole table, so a word the grid dropped from one row
/// can be matched by the same word in another row. GH#3942: the grid lost `(R/W)` from four
/// rows, the `R` and `W` of other rows paid for it, and the paragraph that still held it was
/// deleted. Each line must therefore also be carried by the rows: see
/// [`line_is_carried_by_rows`]. ~keep
fn paragraph_is_covered_and_carried_by_table(
    paragraph: &PdfParagraph,
    paragraph_text: &str,
    table: &crate::types::Table,
    coverage: &TableTokenCoverage,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> bool {
    // Layout tables can claim only exact source lines and must still own them after derivation.
    if table.ocr_read.layout_words().is_some() {
        return false;
    }
    let text = paragraph_text.trim();
    !text.is_empty()
        && table.bounding_box.is_some_and(|bbox| {
            paragraph_is_covered_by_box(paragraph, bbox)
                && (!coverage.closed_box || paragraph_lines_are_covered_by_box(paragraph, bbox))
        })
        && table_carries_every_token(text, &coverage.table)
        // A title or a label can have the words of a longer cell that did not print it. For a table with a
        // record of its OCR read, a line inside one cell counts only when it is one whole line of a cell that
        // the table holds on several lines, or when the record shows that the cell got its words from this
        // line. Beside a table without a record, a part of a cell counts too. ~keep
        && paragraph_line_texts(paragraph, text, hyphen_witnesses)
            .iter()
            .enumerate()
            .all(|(index, line)| {
                let horizontal = paragraph.lines.get(index).is_none_or(line_is_horizontal);
                let read_line = coverage.read_lines.contains(&ocr_table_lines::items_in_order(line));
                let line_may_run_in_cell =
                    horizontal && (table.ocr_read.backend_read().is_none() || is_a_whole_line_of_a_cell(line, table) || read_line);
                line_is_carried_by_rows_oriented(
                    line,
                    &coverage.rows,
                    &coverage.row_cells,
                    &coverage.row_cell_tokens,
                    line_may_run_in_cell,
                    horizontal && table.ocr_read.backend_read().is_some() && read_line,
                )
            })
}

type TokenCounts = std::collections::HashMap<String, usize>;

/// The token multisets a table carries, as a whole, per row and per cell.
struct TableTokenCoverage {
    table: TokenCounts,
    rows: Vec<TokenCounts>,
    /// Each row's cells, empty for a table that only holds rendered Markdown. ~keep
    row_cells: Vec<Vec<TokenCounts>>,
    /// Each row's cells' words in order. ~keep
    row_cell_tokens: Vec<Vec<Vec<String>>>,
    /// A closed box formed a cell of the table. ~keep
    closed_box: bool,
    /// The lines that OCR read in the box and of which the table prints each word. ~keep
    read_lines: std::collections::HashSet<Vec<String>>,
}

impl TableTokenCoverage {
    fn new(table: &crate::types::Table, closed_box: bool) -> Self {
        let (rows, row_cells) = table_row_tokens(table);
        let row_cell_tokens = table_row_cell_tokens(table);
        Self {
            table: table_coverage_token_counts(table),
            rows,
            row_cells,
            row_cell_tokens,
            closed_box,
            read_lines: ocr_table_lines::printed_read_lines(table),
        }
    }
}

fn token_counts<'a>(texts: impl IntoIterator<Item = &'a str>) -> TokenCounts {
    let mut counts = TokenCounts::new();
    for token in texts.into_iter().flat_map(table_coverage_tokens) {
        *counts.entry(token).or_insert(0) += 1;
    }
    counts
}

/// Token multisets of each non-empty row of `table`, and of its cells when cells are populated.
fn table_row_tokens(table: &crate::types::Table) -> (Vec<TokenCounts>, Vec<Vec<TokenCounts>>) {
    if table.cells.iter().any(|row| !row.is_empty()) {
        let mut rows = Vec::new();
        let mut row_cells = Vec::new();
        for row in &table.cells {
            let counts = token_counts(row.iter().map(String::as_str));
            if counts.is_empty() {
                continue;
            }
            rows.push(counts);
            row_cells.push(
                row.iter()
                    .map(|cell| token_counts([cell.as_str()]))
                    .filter(|counts| !counts.is_empty())
                    .collect(),
            );
        }
        (rows, row_cells)
    } else {
        let markdown = crate::table_to_markdown(table);
        let rows = markdown
            .lines()
            .map(|line| token_counts([line]))
            .filter(|counts| !counts.is_empty())
            .collect::<Vec<_>>();
        (rows, Vec::new())
    }
}

/// Each row's cells' words in order, in the same row order as [`table_row_tokens`].
fn table_row_cell_tokens(table: &crate::types::Table) -> Vec<Vec<Vec<String>>> {
    if table.cells.iter().any(|row| !row.is_empty()) {
        let mut rows = Vec::new();
        for row in &table.cells {
            let tokens = row.iter().map(|cell| table_coverage_tokens(cell)).collect::<Vec<_>>();
            if tokens.iter().all(Vec::is_empty) {
                continue;
            }
            rows.push(tokens);
        }
        rows
    } else {
        Vec::new()
    }
}

/// Whether `line` runs in order as a multi-word part of one cell of the row, such as a wrapped
/// line of a two-line cell. A line that leaves out a word inside the cell is not a part of it,
/// and a lone word is left to the other coverage checks. ~keep
fn line_is_inside_a_cell(line: &[String], cells: &[Vec<String>]) -> bool {
    line.len() >= 2
        && cells
            .iter()
            .any(|cell| cell.windows(line.len()).any(|slice| slice == line))
}

/// Whether `line` runs in order through contiguous word slices of at least two cells of one row.
/// A cell may carry extra words around its slice; a line wholly inside one cell that does not
/// match it, or one that skips words inside a cell, is not carried.
fn line_spans_cells(line: &[String], cells: &[Vec<String>]) -> bool {
    if line.is_empty() {
        return false;
    }
    let mut states = vec![(0usize, false, 0usize)];
    for cell in cells {
        let mut next = states.clone();
        for &(position, previous_partial, consumed) in &states {
            if position == line.len() || cell.is_empty() {
                continue;
            }
            let remaining = line.len() - position;
            for start in 0..cell.len() {
                let leading = start > 0;
                if leading && consumed > 0 && !previous_partial {
                    continue;
                }
                for length in 1..=remaining.min(cell.len() - start) {
                    if cell[start..start + length] != line[position..position + length] {
                        break;
                    }
                    let trailing = start + length < cell.len();
                    let whole = !leading && !trailing;
                    next.push((position + length, !whole, consumed + 1));
                }
            }
        }
        states = next;
    }
    states
        .iter()
        .any(|&(position, _, consumed)| position == line.len() && consumed >= 2)
}

/// The text of each line of `paragraph` as it renders, or `text` alone when it has no lines.
fn paragraph_line_texts(
    paragraph: &PdfParagraph,
    text: &str,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> Vec<String> {
    if paragraph.lines.is_empty() {
        return vec![text.to_owned()];
    }
    paragraph
        .lines
        .iter()
        .map(|line| join_line_texts_plain(std::slice::from_ref(line), hyphen_witnesses))
        .collect()
}

/// Whether `inner` is contained in `outer`, counting repeats.
fn token_counts_within(inner: &TokenCounts, outer: &TokenCounts) -> bool {
    inner
        .iter()
        .all(|(token, count)| outer.get(token).is_some_and(|available| available >= count))
}

/// Whether the rows carry one printed line: one row holds all its tokens, in any order, or
/// the line is consecutive whole rows read across (a header row and the row beneath it
/// flattened onto one line). A line with no token is carried. A cell spanning rows printed
/// level with another row is not carried and its line is kept: a duplicated line is harmless
/// where a line suppressed on another row's cell can be lost. ~keep
#[cfg(test)]
fn line_is_carried_by_rows(
    line: &str,
    rows: &[TokenCounts],
    row_cells: &[Vec<TokenCounts>],
    row_cell_tokens: &[Vec<Vec<String>>],
) -> bool {
    line_is_carried_by_rows_oriented(line, rows, row_cells, row_cell_tokens, true, false)
}

/// Whether `line` is one line of a cell that the table printed on several lines. ~keep
fn is_a_whole_line_of_a_cell(line: &str, table: &crate::types::Table) -> bool {
    let words = table_coverage_tokens(line);
    table.cells.iter().flatten().any(|cell| {
        cell.trim().contains('\n') && cell.lines().any(|cell_line| table_coverage_tokens(cell_line) == words)
    })
}

/// Whether a line's segments run horizontally in the page frame, as table rows do. A turned
/// label beside the grid whose words stand inside a cell is not part of that cell. ~keep
fn line_is_horizontal(line: &PdfLine) -> bool {
    !line.segments.is_empty()
        && line.segments.iter().all(|segment| {
            let angle = segment.rotation_degrees.rem_euclid(180.0);
            angle.is_finite() && (angle <= 1.0 || angle >= 179.0)
        })
}

fn line_is_carried_by_rows_oriented(
    line: &str,
    rows: &[TokenCounts],
    row_cells: &[Vec<TokenCounts>],
    row_cell_tokens: &[Vec<Vec<String>>],
    horizontal: bool,
    recorded_line: bool,
) -> bool {
    let line_tokens = table_coverage_tokens(line);
    let line_counts = token_counts([line]);
    if line_counts.is_empty() {
        return true;
    }
    rows.iter().enumerate().any(|(index, row)| {
        token_counts_within(&line_counts, row)
            && (recorded_line
                || row_cells.get(index).is_none_or(|cells| {
                    cells.contains(&line_counts)
                        || cells.iter().all(|cell| {
                            !cell.keys().any(|token| line_counts.contains_key(token))
                                || token_counts_within(cell, &line_counts)
                        })
                })
                || row_cell_tokens.get(index).is_some_and(|cells| {
                    (horizontal && line_is_inside_a_cell(&line_tokens, cells)) || line_spans_cells(&line_tokens, cells)
                }))
    }) || (0..rows.len()).any(|start| {
        let mut joined = TokenCounts::new();
        for row in &rows[start..] {
            for (token, count) in row {
                *joined.entry(token.clone()).or_insert(0) += count;
            }
            if !token_counts_within(&joined, &line_counts) {
                return false;
            }
            if joined == line_counts {
                return true;
            }
        }
        false
    })
}

fn paragraph_is_covered_by_box(paragraph: &PdfParagraph, bbox: BoundingBox) -> bool {
    paragraph
        .block_bbox
        .is_some_and(|rect| rect_is_covered_by_box(rect, bbox))
}

/// Whether every line of `paragraph` that has a position lies in `bbox`. The block box of a paragraph
/// can straddle the edge of a table: a label left of the grid joined with a word below a row. Such a
/// paragraph stays unless all its lines are inside. Only a table with a closed box applies this rule. ~keep
fn paragraph_lines_are_covered_by_box(paragraph: &PdfParagraph, bbox: BoundingBox) -> bool {
    paragraph
        .lines
        .iter()
        .filter_map(positioned_line_rect)
        .all(|rect| rect_is_covered_by_box(rect, bbox))
}

/// The `(left, bottom, right, top)` box of the segments of `line` that have a positive extent.
fn positioned_line_rect(line: &PdfLine) -> Option<(f32, f32, f32, f32)> {
    line.segments
        .iter()
        .filter(|seg| seg.width > 0.0 && seg.height > 0.0 && seg.x.is_finite() && seg.y.is_finite())
        .map(|seg| (seg.x, seg.y, seg.x + seg.width, seg.y + seg.height))
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
}

fn rect_is_covered_by_box(rect: (f32, f32, f32, f32), bbox: BoundingBox) -> bool {
    let (left, bottom, right, top) = rect;
    let para_area = (right - left) * (top - bottom);
    if !(para_area.is_finite() && para_area > 0.0) {
        return false;
    }
    let inter_left = left.max(bbox.x0 as f32);
    let inter_right = right.min(bbox.x1 as f32);
    let inter_bottom = bottom.max(bbox.y0 as f32);
    let inter_top = top.min(bbox.y1 as f32);
    if inter_left >= inter_right || inter_bottom >= inter_top {
        return false;
    }
    let inter_area = (inter_right - inter_left) * (inter_top - inter_bottom);

    inter_area / para_area >= MIN_TABLE_COVERAGE_AREA_RATIO
}

pub(super) fn reconcile_certified_table_paragraphs(
    pages: &mut [Vec<PdfParagraph>],
    tables: &[crate::types::Table],
    members: &ahash::AHashMap<usize, crate::pdf::native::table::source_members::CertifiedRuns>,
    hyphens: &super::pipeline::HyphenWitnesses,
    image_positions: &[(u32, u32)],
) {
    if members.is_empty() {
        return;
    }
    let mut by_page = ahash::AHashMap::<_, Vec<_>>::new();
    for (index, table) in tables.iter().enumerate() {
        by_page.entry(table.page_number).or_default().push((index, table));
    }
    for (number, tables) in by_page {
        let Some((index, table)) = certified_cleanup_target(&tables, members) else {
            continue;
        };
        let (Some(runs), Some(page), Some(table_bbox)) = (
            members.get(&index),
            number.checked_sub(1).and_then(|index| pages.get_mut(index as usize)),
            table.bounding_box,
        ) else {
            continue;
        };
        let counts = table_coverage_token_counts(table);
        let Some(seen) = surviving_source_members(page) else {
            continue;
        };
        let captions: ahash::AHashSet<_> = page.iter().filter_map(|paragraph| paragraph.caption_for).collect();
        if tables.len() > 1 {
            if captions.is_empty() && !image_positions.iter().any(|&(page, _)| page == number) {
                remove_certified_recovered_lines(page, runs, &seen, hyphens);
            }
            continue;
        }
        let singletons = single_residual_members(&seen, &runs.contained);
        for (index, paragraph) in page.iter_mut().enumerate() {
            if !captions.contains(&index)
                && let Some(repaired) = recover_mixed_table_tick(paragraph, table_bbox, &counts, &singletons, hyphens)
            {
                *paragraph = repaired;
            }
        }
        if captions.is_empty() && !image_positions.iter().any(|&(page, _)| page == number) {
            let painted = single_residual_members(&seen, &runs.painted_overhangs);
            if let Some(index) = isolated_painted_orphan(page, &painted, hyphens) {
                page.remove(index);
            }
            remove_certified_recovered_lines(page, runs, &seen, hyphens);
            recovered_headers::order(page, &runs.recovered_tracks, table_bbox);
        }
    }
}

fn certified_cleanup_target<'a>(
    tables: &[(usize, &'a crate::types::Table)],
    members: &ahash::AHashMap<usize, crate::pdf::native::table::source_members::CertifiedRuns>,
) -> Option<(usize, &'a crate::types::Table)> {
    match tables {
        [(index, table)] => Some((*index, table)),
        [first, second] => [(first, second), (second, first)]
            .into_iter()
            .find_map(|(candidate, other)| {
                let proof = members.get(&candidate.0)?;
                (proof.replaces_empty_ruled_route
                    && !members.contains_key(&other.0)
                    && crate::pdf::native::table::disjoint_table_bounds(candidate.1.bounding_box, other.1.bounding_box))
                .then_some((candidate.0, candidate.1))
            }),
        _ => None,
    }
}

fn remove_certified_recovered_lines(
    page: &mut Vec<PdfParagraph>,
    runs: &crate::pdf::native::table::source_members::CertifiedRuns,
    seen: &ahash::AHashMap<SegmentKey, usize>,
    hyphens: &super::pipeline::HyphenWitnesses,
) {
    let recovered = runs
        .recovered_lines
        .iter()
        .filter(|key| seen.get(*key) == Some(&1))
        .collect();
    remove_recovered_table_lines(page, &recovered, hyphens);
}

fn remove_recovered_table_lines(
    page: &mut Vec<PdfParagraph>,
    recovered: &ahash::AHashSet<&SegmentKey>,
    hyphens: &super::pipeline::HyphenWitnesses,
) {
    if recovered.is_empty() {
        return;
    }
    page.retain_mut(|paragraph| {
        if !plain_source_paragraph(paragraph) {
            return true;
        }
        let count = paragraph
            .lines
            .iter()
            .rev()
            .take_while(|line| {
                !line.segments.is_empty()
                    && line
                        .segments
                        .iter()
                        .all(|segment| recovered.contains(segment as &dyn SegmentIdentity))
            })
            .count();
        if count == 0 {
            return true;
        }
        let (original, annotations) = extract_text_and_annotations(paragraph, hyphens);
        if !annotations.is_empty() {
            return true;
        }
        if count == paragraph.lines.len() {
            return false;
        }
        let mut repaired = paragraph.clone();
        repaired.lines.truncate(paragraph.lines.len() - count);
        let (remaining, annotations) = extract_text_and_annotations(&repaired, hyphens);
        if remaining.is_empty()
            || !annotations.is_empty()
            || !original
                .strip_prefix(&remaining)
                .is_some_and(|suffix| suffix.starts_with(char::is_whitespace))
        {
            return true;
        }
        repaired.block_bbox = paragraph_segment_bounds(&repaired);
        repaired.word_count = PdfParagraph::compute_word_count("", &repaired.lines);
        *paragraph = repaired;
        true
    });
}

pub(super) fn paragraph_segment_bounds(paragraph: &PdfParagraph) -> Option<(f32, f32, f32, f32)> {
    paragraph
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .map(|segment| {
            (
                segment.x,
                segment.y,
                segment.x + segment.width,
                segment.y + segment.height,
            )
        })
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
}

fn surviving_source_members(page: &[PdfParagraph]) -> Option<ahash::AHashMap<SegmentKey, usize>> {
    use crate::pdf::native::table::source_members::{MAX_PAGE_SEGMENTS, MAX_PROOF_WORK};

    let mut seen = ahash::AHashMap::<SegmentKey, usize>::new();
    let mut bytes = 0usize;
    for (index, segment) in page
        .iter()
        .flat_map(|para| &para.lines)
        .flat_map(|line| &line.segments)
        .enumerate()
    {
        bytes = bytes.checked_add(segment.text.len())?;
        if index >= MAX_PAGE_SEGMENTS || bytes > MAX_PROOF_WORK {
            return None;
        }
        match seen.get_mut(segment as &dyn SegmentIdentity) {
            Some(count) => *count += 1,
            None => {
                seen.insert(SegmentKey::from(segment), 1);
            }
        }
    }
    Some(seen)
}

fn single_residual_members<'a>(
    seen: &ahash::AHashMap<SegmentKey, usize>,
    runs: &'a [Vec<SegmentKey>],
) -> ahash::AHashSet<&'a SegmentKey> {
    runs.iter()
        .filter(|run| run.len() > 1)
        .filter_map(|run| {
            let mut remaining = run.iter().filter(|key| seen.contains_key(*key));
            let key = remaining.next()?;
            (seen.get(key) == Some(&1) && remaining.next().is_none()).then_some(key)
        })
        .collect()
}

fn isolated_painted_orphan(
    page: &[PdfParagraph],
    candidates: &ahash::AHashSet<&SegmentKey>,
    hyphens: &super::pipeline::HyphenWitnesses,
) -> Option<usize> {
    let mut glyphs = candidates.iter().copied().filter(|key| key.is_single_glyph());
    let candidate = glyphs.next()?;
    if glyphs.next().is_some() || page.iter().any(|p| p.is_list_item || p.layout_region_path.is_some()) {
        return None;
    }
    page.iter().position(|paragraph| {
        let [line] = paragraph.lines.as_slice() else {
            return false;
        };
        let [glyph] = line.segments.as_slice() else {
            return false;
        };
        if !plain_source_paragraph(paragraph)
            || !candidate.matches(glyph)
            || paragraph.block_bbox != Some((glyph.x, glyph.y, glyph.x + glyph.width, glyph.y + glyph.height))
        {
            return false;
        }
        let (text, annotations) = extract_text_and_annotations(paragraph, hyphens);
        text == glyph.text && annotations.is_empty()
    })
}

fn recover_mixed_table_tick(
    paragraph: &PdfParagraph,
    table_bbox: BoundingBox,
    counts: &std::collections::HashMap<String, usize>,
    singletons: &ahash::AHashSet<&crate::pdf::native::hierarchy::script_evidence::SegmentKey>,
    hyphens: &super::pipeline::HyphenWitnesses,
) -> Option<PdfParagraph> {
    let [outside, owned] = paragraph.lines.as_slice() else {
        return None;
    };
    let [orphan] = owned.segments.as_slice() else {
        return None;
    };
    if !plain_source_paragraph(paragraph)
        || orphan.text.trim().is_empty()
        || !singletons.contains(orphan as &dyn SegmentIdentity)
    {
        return None;
    }
    let (_, annotations) = extract_text_and_annotations(paragraph, hyphens);
    if !annotations.is_empty() || !paragraph_is_covered_by_box(paragraph, table_bbox) {
        return None;
    }
    // The certified orphan can be a fragment of a whole table token, such as a decimal. ~keep
    let bounds = outside_tick_bounds(outside, table_bbox)?;
    let mut repaired = paragraph.clone();
    repaired.lines.pop();
    repaired.block_bbox = Some(bounds);
    let (text, annotations) = extract_text_and_annotations(&repaired, hyphens);
    if table_coverage_tokens(&text).is_empty()
        || !annotations.is_empty()
        || !table_carries_every_token(&text, counts)
        || !outside
            .segments
            .iter()
            .flat_map(|segment| segment.text.chars())
            .eq(text.chars())
    {
        return None;
    }
    repaired.word_count = PdfParagraph::compute_word_count("", &repaired.lines);
    Some(repaired)
}

fn plain_source_paragraph(paragraph: &PdfParagraph) -> bool {
    !(!paragraph.text.is_empty()
        || paragraph.heading_level.is_some()
        || paragraph.is_bold
        || paragraph.is_list_item
        || paragraph.is_code_block
        || paragraph.is_formula
        || paragraph.is_page_furniture
        || paragraph.layout_class.is_some()
        || paragraph.layout_region_path.is_some()
        || paragraph.caption_for.is_some()
        || !paragraph.lines.iter().all(|line| {
            line.native_scripts.is_empty()
                && line.segments.iter().all(|segment| {
                    segment.is_unrotated()
                        && segment.assigned_role.is_none()
                        && !segment.is_bold
                        && !segment.is_italic
                        && !segment.is_monospace
                })
        }))
}

fn outside_tick_bounds(line: &super::types::PdfLine, table: BoundingBox) -> Option<(f32, f32, f32, f32)> {
    let first = line.segments.first()?;
    let mut bounds = (first.x, first.y, first.x + first.width, first.y + first.height);
    for segment in &line.segments {
        let right = segment.x + segment.width;
        let top = segment.y + segment.height;
        if ![segment.x, segment.y, right, top].iter().all(|edge| edge.is_finite())
            || segment.x >= right
            || segment.y >= top
            || f64::from(right) >= table.x0
        {
            return None;
        }
        bounds = (
            bounds.0.min(segment.x),
            bounds.1.min(segment.y),
            bounds.2.max(right),
            bounds.3.max(top),
        );
    }
    Some(bounds)
}

/// The rotation most of the text in `paragraphs` is painted at, or `None` when most of it is upright.
fn turned_reading_frame(paragraphs: &[PdfParagraph]) -> Option<f32> {
    crate::pdf::hierarchy::majority_rotation(
        paragraphs
            .iter()
            .flat_map(|paragraph| &paragraph.lines)
            .flat_map(|line| &line.segments)
            .map(|segment| segment.rotation_degrees),
    )
}

/// A table's box in the frame its page is read in: page space unless the text is turned.
fn reading_box(table: &crate::types::Table, turned: Option<f32>) -> Option<crate::types::BoundingBox> {
    let bbox = table.bounding_box?;
    Some(turned.map_or(bbox, |degrees| crate::pdf::hierarchy::turn_box(&bbox, -degrees)))
}

/// Where a paragraph starts in the frame its page is read in.
///
/// Text that does not share that frame keeps its own: the upright running head of a turned page
/// stays ahead of the page's table, which its position in the table's frame would not. ~keep
fn reading_anchor(paragraph: &PdfParagraph, turned: Option<f32>) -> Option<f32> {
    if turned.is_none() {
        return paragraph_vertical_anchor(paragraph);
    }
    let segment = paragraph.lines.first()?.segments.first()?;
    Some(segment.upright_origin().1)
}

/// The first slot whose paragraph starts below `top`, both in the frame of turned text.
fn turned_insertion_slot(paragraphs: &[(usize, &PdfParagraph)], top: f32, degrees: f32) -> usize {
    paragraphs
        .iter()
        .position(|(_, paragraph)| reading_anchor(paragraph, Some(degrees)).is_some_and(|anchor| anchor < top))
        .unwrap_or(paragraphs.len())
}

pub(crate) fn proof_5993_anchor_bits(text: &str) -> u8 {
    text.split_whitespace().fold(0, |bits, word| {
        bits | match word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.') {
            "Canola" => 1,
            "31.83" => 2,
            "Sesame" => 4,
            "16.83" => 8,
            _ => 0,
        }
    })
}

/// Push paragraph elements in their established reading order, with tables interleaved.
///
/// Returns the element and structural-transition positions for every non-caption
/// paragraph in page order, used by [`interleave_into_page`].
#[allow(clippy::too_many_arguments)]
fn assemble_page_elements_with_tables(
    builder: &mut InternalDocumentBuilder,
    paragraphs: &[PdfParagraph],
    tables: &[&crate::types::Table],
    closed_box: &[bool],
    page: Option<u32>,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
    image_boxes: &[crate::types::BoundingBox],
    turned: Option<f32>,
) -> (Vec<ParagraphElementPosition>, u32) {
    let merged_paragraphs = merge_split_line_paragraphs(paragraphs, hyphen_witnesses);
    let paragraphs = merged_paragraphs.as_ref();

    let table_token_counts: Vec<(&crate::types::Table, TableTokenCoverage)> = tables
        .iter()
        .zip(closed_box)
        .filter(|(table, _)| !crate::table_to_markdown(table).trim().is_empty())
        .map(|(&table, &boxed)| (table, TableTokenCoverage::new(table, boxed)))
        .collect();
    let printed_by_tables: std::collections::HashSet<usize> = paragraphs
        .iter()
        .enumerate()
        .filter(|(_, para)| {
            let effective_text = paragraph_effective_text(para, hyphen_witnesses);
            para.caption_for.is_none()
                && table_token_counts.iter().any(|(table, counts)| {
                    paragraph_is_covered_and_carried_by_table(para, &effective_text, table, counts, hyphen_witnesses)
                })
        })
        .map(|(index, _)| index)
        .collect();
    // The check of a whole paragraph comes first and its answer stands, so a page never prints more
    // than with that check alone. ~keep
    let mut without_lines = printed_by_tables.clone();
    // The lines that a table prints stay in the page here. Each element that holds one gets a note of what
    // it is without them, and the derivation of the result takes them out. Every step between reads the
    // page that the check of a whole paragraph alone makes. The boxes of turned text are in another frame
    // than the tables. ~keep
    let without_table_lines = turned
        .is_none()
        .then(|| {
            ocr_table_lines::without_printed_lines(
                paragraphs,
                &table_token_counts,
                hyphen_witnesses,
                &mut without_lines,
            )
        })
        .flatten();
    #[allow(clippy::print_stderr)]
    if std::env::var_os("XBERG_PROOF_5993_OWNERSHIP").is_some() {
        let layout_owners = table_token_counts
            .iter()
            .filter(|(table, _)| table.ocr_read.layout_words().is_some())
            .count();
        eprintln!(
            "proof5993 stage=assembly page={} paragraphs={} tables={} layout_owners={layout_owners} turned={}",
            page.unwrap_or_default(),
            paragraphs.len(),
            table_token_counts.len(),
            turned.is_some(),
        );
        for (index, paragraph) in paragraphs.iter().enumerate() {
            let anchors = proof_5993_anchor_bits(&paragraph_effective_text(paragraph, hyphen_witnesses));
            if anchors != 0 {
                eprintln!(
                    "proof5993 stage=paragraph anchors={anchors} lines={} whole_claim={} deferred_claim={} layout_claim={}",
                    paragraph.lines.len(),
                    printed_by_tables.contains(&index),
                    without_lines.contains(&index),
                    without_table_lines
                        .as_ref()
                        .is_some_and(|result| result.layout_owners.contains_key(&index)),
                );
            }
        }
    }
    let asked_tables: Vec<Vec<Vec<String>>> = table_token_counts
        .iter()
        .filter(|(table, _)| table.ocr_read.backend_read().is_some())
        .map(|(table, _)| table.cells.clone())
        .collect();

    let mut layout_owner_tables = std::collections::HashMap::<_, std::sync::Arc<_>>::new();
    let mut positioned: Vec<(f32, &crate::types::Table)> = Vec::new();
    let mut unpositioned: Vec<&crate::types::Table> = Vec::new();

    // A table's box is on the page, but turned text is read in its own frame, where the page's
    // `y` orders nothing: there, `turned` is that frame and both are compared in it. ~keep
    for table in tables {
        let markdown = crate::table_to_markdown(table);
        let md = markdown.trim();
        if md.is_empty() {
            continue;
        }
        if let Some(bbox) = reading_box(table, turned) {
            let top = bbox.y1 as f32;
            if top.is_finite() {
                positioned.push((top, *table));
                continue;
            }
        }
        unpositioned.push(*table);
    }

    let reading_tops: Vec<f32> = positioned
        .iter()
        .map(|&(top, table)| table_reading_top(top, table, &positioned, turned))
        .collect();
    let mut positioned: Vec<_> = positioned.into_iter().zip(reading_tops).collect();
    // Tables nested in one table's upper half share its reading top; their own tops order them.
    positioned.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.0.0.total_cmp(&a.0.0)));

    let ordered_paragraphs: Vec<(usize, &PdfParagraph)> = paragraphs
        .iter()
        .enumerate()
        .filter(|(index, para)| para.caption_for.is_none() && !printed_by_tables.contains(index))
        .collect();
    let mut tables_at_slot: Vec<Vec<&crate::types::Table>> =
        (0..=ordered_paragraphs.len()).map(|_| Vec::new()).collect();

    for ((table_y, table), _) in positioned {
        let geometric_slot = match turned {
            Some(degrees) => turned_insertion_slot(&ordered_paragraphs, table_y, degrees),
            None => table_insertion_slot(&ordered_paragraphs, table, table_y),
        };
        let slot = top_level_table_slot(&ordered_paragraphs, geometric_slot, table_y, turned);
        tables_at_slot[slot].push(table);
    }

    let mut in_list = false;
    let mut open_regions = Vec::new();
    let mut paragraph_elem_map = Vec::new();
    let mut list_anchor: Option<&PdfParagraph> = None;
    let mut continuation_tail: Option<&PdfParagraph> = None;
    let mut open_item_element: Option<u32> = None;

    for (slot, slot_tables) in tables_at_slot.into_iter().enumerate() {
        for table in slot_tables {
            close_list(builder, &mut in_list);
            close_layout_path(builder, &mut open_regions);
            push_table_element(builder, table, page);
        }

        let Some(&(para_idx, para)) = ordered_paragraphs.get(slot) else {
            continue;
        };

        let no_word = carries_no_word(paragraph_effective_text(para, hyphen_witnesses).as_str())
            && !para.is_code_block
            && !para.is_formula
            && para.heading_level.is_none();
        let continues = in_list
            && list_anchor
                .zip(continuation_tail)
                .is_some_and(|(anchor, tail)| continues_list_item(anchor, tail, para, hyphen_witnesses));
        // An image between the item and its remainder keeps its place: merging them would move
        // the image ahead of text it follows.
        let split_by_image =
            continues && continuation_tail.is_some_and(|tail| image_sits_between(tail, para, image_boxes));
        let transition_index = builder.element_count();
        transition_layout_path(
            builder,
            &mut open_regions,
            effective_layout_path(para),
            &mut in_list,
            page,
        );

        if para.is_list_item && !in_list {
            builder.push_list(list_item_is_ordered(para));
            in_list = true;
        } else if !para.is_list_item && in_list && !continues && !no_word {
            builder.end_list();
            in_list = false;
        }
        if para.is_list_item {
            list_anchor = Some(para);
            continuation_tail = Some(para);
        } else if in_list && continues {
            continuation_tail = Some(para);
        } else if !in_list {
            list_anchor = None;
            continuation_tail = None;
            open_item_element = None;
        }

        if continues
            && !split_by_image
            && !paragraph_has_scripts(para)
            && !para.is_formula
            && let Some(index) = open_item_element
        {
            let (text, annotations) = paragraph_text_and_annotations(para, hyphen_witnesses);
            // A math sentinel must stay in an element of its own to render as math; a plain
            // paragraph joins the item's text and keeps its formatting annotations.
            let has_math = text.contains(['$', '\\'])
                || text.contains("^{")
                || text.contains("_{")
                || annotations.iter().any(|a| a.kind.math_display().is_some());
            if !has_math && annotations.is_empty() && !para.is_bold {
                let styles = text_style_annotations(para, hyphen_witnesses, &text, &[]);
                let (text, annotations) = trim_continuation(text, styles);
                builder.append_continuation(index, &text, &annotations);
                paragraph_elem_map.push(ParagraphElementPosition {
                    paragraph_index: para_idx,
                    element_index: index,
                    transition_index,
                });
                emit_caption_elements(builder, paragraphs, para_idx, page, index);
                continue;
            }
        }

        let elem_idx = push_paragraph_element(builder, para, page, hyphen_witnesses);
        if let Some(without_lines_result) = &without_table_lines {
            let shorter = &without_lines_result.paragraphs[para_idx];
            let gone = without_lines.contains(&para_idx);
            if gone || shorter.lines.len() != para.lines.len() {
                let rest = (!gone).then(|| rest_without_table_lines(shorter, page, hyphen_witnesses));
                let layout_tables = without_lines_result
                    .layout_owners
                    .get(&para_idx)
                    .into_iter()
                    .flatten()
                    .map(|&index| {
                        layout_owner_tables
                            .entry(index)
                            .or_insert_with(|| std::sync::Arc::new(table_token_counts[index].0.clone()))
                            .clone()
                    })
                    .collect();
                builder.note_without_table_lines(elem_idx, |element| crate::types::internal::WithoutTableLines {
                    with_lines: element.text.clone(),
                    rest,
                    tables: asked_tables.clone(),
                    layout_tables,
                });
            }
        }
        if para.is_list_item {
            open_item_element = Some(elem_idx);
        } else if continues {
            // The continuation was emitted on its own (math, a script, a formula or bold text).
            // A later continuation must follow that element, not append ahead of it to the item.
            open_item_element = None;
        }
        paragraph_elem_map.push(ParagraphElementPosition {
            paragraph_index: para_idx,
            element_index: elem_idx,
            transition_index,
        });
        emit_caption_elements(builder, paragraphs, para_idx, page, elem_idx);
    }

    let page_end_transition_index = builder.element_count();
    close_list(builder, &mut in_list);
    close_layout_path(builder, &mut open_regions);

    for table in unpositioned {
        push_table_element(builder, table, page);
    }

    (paragraph_elem_map, page_end_transition_index)
}

/// The height a table is read at among the page's tables: its top, or just above the top of a
/// larger table whose upper half holds it.
///
/// A table detected inside another one's box is a band of that table, usually its header: the
/// SERFF rate sheet's "2.2% Simple Inflation or ..." header cells sit 0.7pt under the top of the
/// rate table and were emitted after all its rows. Read first, the band stays next to the header
/// row it belongs to. ~keep
fn table_reading_top(
    top: f32,
    table: &crate::types::Table,
    positioned: &[(f32, &crate::types::Table)],
    turned: Option<f32>,
) -> f32 {
    let Some(inner) = reading_box(table, turned) else {
        return top;
    };
    let area = |bbox: &crate::types::BoundingBox| (bbox.x1 - bbox.x0) * (bbox.y1 - bbox.y0);
    positioned
        .iter()
        .filter_map(|&(outer_top, other)| {
            let outer = reading_box(other, turned)?;
            let encloses = outer.x0 <= inner.x0
                && inner.x1 <= outer.x1
                && outer.y0 <= inner.y0
                && inner.y1 <= outer.y1
                && area(&inner) < area(&outer);
            let in_upper_half = inner.y0 + inner.y1 > outer.y0 + outer.y1;
            (encloses && in_upper_half).then_some(outer_top.next_up())
        })
        .fold(top, f32::max)
}

fn close_list(builder: &mut InternalDocumentBuilder, in_list: &mut bool) {
    if *in_list {
        builder.end_list();
        *in_list = false;
    }
}

fn close_layout_path(builder: &mut InternalDocumentBuilder, open_regions: &mut Vec<LayoutRegionTag>) {
    for _ in 0..open_regions.len() {
        builder.push_group_end();
    }
    open_regions.clear();
}

/// List structure already groups adjacent list items. Per-item `ListItem`
/// detections must not break that list into one-item containers. Remove only
/// that per-item region while preserving Text and wrapper ancestry, since those
/// regions distinguish independent lists in separate columns or containers.
fn effective_layout_path(paragraph: &PdfParagraph) -> Option<LayoutRegionPath> {
    let path = paragraph.layout_region_path?;
    if !paragraph.is_list_item {
        return Some(path);
    }

    if path.root.class_name == Some(LayoutHintClass::ListItem) {
        return path.child.map(|root| LayoutRegionPath { root, child: None });
    }
    if path
        .child
        .is_some_and(|child| child.class_name == Some(LayoutHintClass::ListItem))
    {
        return Some(LayoutRegionPath {
            root: path.root,
            child: None,
        });
    }
    Some(path)
}

fn transition_layout_path(
    builder: &mut InternalDocumentBuilder,
    open_regions: &mut Vec<LayoutRegionTag>,
    next_path: Option<LayoutRegionPath>,
    in_list: &mut bool,
    page: Option<u32>,
) {
    let next_regions = next_path
        .into_iter()
        .flat_map(LayoutRegionPath::tags)
        .collect::<Vec<_>>();
    let common_prefix = open_regions
        .iter()
        .zip(&next_regions)
        .take_while(|(open, next)| open == next)
        .count();
    if common_prefix == open_regions.len() && common_prefix == next_regions.len() {
        return;
    }

    // The list cannot outlive the group that contains it: a renderer's `pop_container` removes
    // the group entry alone, leaving the list open past its container.
    close_list(builder, in_list);
    for _ in common_prefix..open_regions.len() {
        builder.push_group_end();
    }
    open_regions.truncate(common_prefix);

    for region in &next_regions[common_prefix..] {
        let class_label = region.class_name.map_or("uncovered", LayoutHintClass::label);
        let label = format!("pdf-layout:p{}:r{}:{class_label}", page.unwrap_or_default(), region.id);
        builder.push_group_start(Some(&label), page);
        open_regions.push(*region);
    }
}

/// Keep tables as top-level roots in the final page plan.
///
/// A geometric insertion point can fall between paragraphs that share one
/// layout root. Emitting there would duplicate that root around the table. Move
/// the table to the cheaper edge of the root run so every detected region and
/// table is emitted exactly once at the top level.
fn top_level_table_slot(
    paragraphs: &[(usize, &PdfParagraph)],
    slot: usize,
    table_y: f32,
    turned: Option<f32>,
) -> usize {
    if slot == 0 || slot >= paragraphs.len() {
        return slot;
    }
    let root_before = effective_layout_path(paragraphs[slot - 1].1).map(|path| path.root);
    let root_after = effective_layout_path(paragraphs[slot].1).map(|path| path.root);
    let Some(root) = root_before.filter(|before| Some(*before) == root_after) else {
        return slot;
    };

    let mut run_start = slot;
    while run_start > 0 && effective_layout_path(paragraphs[run_start - 1].1).map(|path| path.root) == Some(root) {
        run_start -= 1;
    }
    let mut run_end = slot;
    while run_end < paragraphs.len() && effective_layout_path(paragraphs[run_end].1).map(|path| path.root) == Some(root)
    {
        run_end += 1;
    }

    let before_cost = table_slot_displacement(&paragraphs[run_start..slot], table_y, turned);
    let after_cost = table_slot_displacement(&paragraphs[slot..run_end], table_y, turned);
    if before_cost <= after_cost { run_start } else { run_end }
}

fn table_slot_displacement(paragraphs: &[(usize, &PdfParagraph)], table_y: f32, turned: Option<f32>) -> f32 {
    paragraphs
        .iter()
        .filter_map(|(_, paragraph)| reading_anchor(paragraph, turned))
        .map(|paragraph_y| (paragraph_y - table_y).abs())
        .sum()
}

/// Pick a reading-order boundary immediately before text below the table.
///
/// When every paragraph has horizontal geometry and the table overlaps only a
/// subset, the subset identifies the table's column. Full-width tables and pages
/// with incomplete geometry fall back to the complete paragraph sequence. Neither
/// path changes the established paragraph subsequence.
fn table_insertion_slot(paragraphs: &[(usize, &PdfParagraph)], table: &crate::types::Table, table_y: f32) -> usize {
    let fallback = || {
        vertical_insertion_slot(
            paragraphs
                .iter()
                .enumerate()
                .map(|(slot, &(_, paragraph))| (slot, paragraph)),
            table_y,
            table.bounding_box.map(|bbox| (bbox.x0 as f32, bbox.x1 as f32)),
            paragraphs.len(),
        )
    };
    let Some(table_bbox) = table.bounding_box else {
        return fallback();
    };

    let mut overlapping = Vec::new();
    let mut has_non_overlapping_paragraph = false;
    for (slot, &(_, paragraph)) in paragraphs.iter().enumerate() {
        let Some((left, right)) = paragraph_horizontal_bounds(paragraph) else {
            return fallback();
        };
        if horizontal_ranges_overlap(table_bbox.x0 as f32, table_bbox.x1 as f32, left, right) {
            overlapping.push((slot, paragraph));
        } else {
            has_non_overlapping_paragraph = true;
        }
    }

    if overlapping.is_empty() || !has_non_overlapping_paragraph {
        return fallback();
    }

    let end_slot = overlapping.last().map_or(paragraphs.len(), |(slot, _)| slot + 1);
    vertical_insertion_slot(
        overlapping.iter().map(|(slot, paragraph)| (*slot, *paragraph)),
        table_y,
        Some((table_bbox.x0 as f32, table_bbox.x1 as f32)),
        end_slot,
    )
}

/// The first slot whose paragraph lies below `table_y`; `table_x` (the table's left and right)
/// lets a paragraph's own first line decide where its block straddles the table's top.
fn vertical_insertion_slot<'a>(
    mut paragraphs: impl Iterator<Item = (usize, &'a PdfParagraph)>,
    table_y: f32,
    table_x: Option<(f32, f32)>,
    end_slot: usize,
) -> usize {
    paragraphs
        .find_map(|(slot, paragraph)| {
            paragraph_anchor_against_table(paragraph, table_y, table_x)
                .is_some_and(|paragraph_y| paragraph_y < table_y)
                .then_some(slot)
        })
        .unwrap_or(end_slot)
}

/// How far below a table's top, in ems of a line's font, the line lies when a table row (its
/// heading) is drawn above it.
const TABLE_ROW_ABOVE_EM: f32 = 1.5;

/// [`paragraph_vertical_anchor`], except for a paragraph whose block straddles the table's top
/// while its own first line is drawn over the table's columns, below a row of the table: that
/// line decides, so a formula set under a table's heading and grouped with the lines above the
/// table follows the table. A line level with the table's top row keeps the block's place.
///
/// The line must also end below the table's top. A first line whose own extent reaches above
/// that top is not drawn under a row of the table: on a sideways scan it is the page's vertical
/// text, whose column can overlap the table while spanning the whole page.
fn paragraph_anchor_against_table(paragraph: &PdfParagraph, table_y: f32, table_x: Option<(f32, f32)>) -> Option<f32> {
    let anchor = paragraph_vertical_anchor(paragraph)?;
    let straddles = paragraph
        .block_bbox
        .is_some_and(|(_, bottom, _, top)| bottom < table_y && top >= table_y);
    let own_line = || {
        let (table_left, table_right) = table_x?;
        let line = paragraph.lines.first()?;
        let left = line
            .segments
            .iter()
            .map(|segment| segment.x)
            .fold(f32::INFINITY, f32::min);
        let right = line
            .segments
            .iter()
            .map(|segment| segment.x + segment.width)
            .fold(f32::NEG_INFINITY, f32::max);
        let top = line
            .segments
            .iter()
            .map(|segment| segment.y + segment.height)
            .fold(f32::NEG_INFINITY, f32::max);
        line.baseline_y
            .filter(|baseline| baseline.is_finite())
            .filter(|baseline| *baseline < table_y - line.dominant_font_size * TABLE_ROW_ABOVE_EM)
            .filter(|_| top <= table_y)
            .filter(|_| horizontal_ranges_overlap(left, right, table_left, table_right))
    };
    Some(if straddles {
        own_line().unwrap_or(anchor)
    } else {
        anchor
    })
}

fn paragraph_horizontal_bounds(paragraph: &PdfParagraph) -> Option<(f32, f32)> {
    if let Some((left, _, right, _)) = paragraph.block_bbox
        && left.is_finite()
        && right.is_finite()
        && right > left
    {
        return Some((left, right));
    }

    let mut left = f32::INFINITY;
    let mut right = f32::NEG_INFINITY;
    for segment in paragraph.lines.iter().flat_map(|line| &line.segments) {
        left = left.min(segment.x);
        right = right.max(segment.x + segment.width);
    }
    (left.is_finite() && right.is_finite() && right > left).then_some((left, right))
}

fn horizontal_ranges_overlap(first_left: f32, first_right: f32, second_left: f32, second_right: f32) -> bool {
    first_left.is_finite()
        && first_right.is_finite()
        && first_right > first_left
        && first_left < second_right
        && first_right > second_left
}

fn paragraph_vertical_anchor(paragraph: &PdfParagraph) -> Option<f32> {
    paragraph
        .block_bbox
        .map(|(_, _, _, top)| top)
        .or_else(|| paragraph.lines.first().map(|line| line.baseline_or_zero()))
        .filter(|anchor| anchor.is_finite())
}

fn push_table_element(builder: &mut InternalDocumentBuilder, table: &crate::types::Table, page: Option<u32>) -> u32 {
    let bbox = table.bounding_box.map(|bb| BoundingBox {
        x0: bb.x0,
        y0: bb.y0,
        x1: bb.x1,
        y1: bb.y1,
    });
    builder.push_table(table.clone(), page, bbox)
}

fn segment_owned_heading_spans(
    paragraph: &PdfParagraph,
) -> Option<(String, Vec<crate::types::internal::OcrSourceSpan>)> {
    let segments = || paragraph.lines.iter().flat_map(|line| &line.segments);
    if !segments().any(|segment| segment.ocr_heading_spans.is_some()) {
        return None;
    }
    let mut text = String::new();
    let mut receipts = Vec::new();
    for segment in segments() {
        if !text.is_empty() {
            text.push(' ');
        }
        if let Some(pair) = &segment.ocr_heading_spans {
            for span in pair.iter() {
                let (expected, _, _) = span.replacement.as_ref()?;
                let end = span.destination.checked_add(span.source.len())?;
                if segment.text.get(span.destination..end)? != expected {
                    return None;
                }
                let mut span = span.clone();
                span.destination = span.destination.checked_add(text.len())?;
                receipts.push(span);
            }
        }
        text.push_str(&segment.text);
    }
    Some((text, receipts))
}

/// The text, the marks and the box of the element that `shorter` makes: a paragraph without the lines that
/// a table prints. No line of `shorter` ends hard, so it makes one element. Only OCR text comes here, and
/// inline math is off for it.
fn rest_without_table_lines(
    shorter: &PdfParagraph,
    page: Option<u32>,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> crate::types::internal::TableLinesRest {
    let mut alone = InternalDocumentBuilder::new("pdf");
    let index = push_paragraph_element(&mut alone, shorter, page, hyphen_witnesses);
    let element = alone.build().elements.swap_remove(index as usize);
    crate::types::internal::TableLinesRest {
        text: element.text,
        annotations: element.annotations,
        bbox: element.bbox,
        ocr_source_spans: element.ocr_source_spans,
    }
}

/// Convert a single PdfParagraph to the appropriate InternalElement and push it,
/// then stamp the element with `para`'s measured dominant font size.
///
/// Thin wrapper around [`push_paragraph_element_by_kind`], which has one exit per
/// `ElementKind` it can produce (heading, code, formula, list item, furniture,
/// caption, plain paragraph). Stamping at every one of those exits would be
/// fragile to keep in sync as branches change, so this wrapper stamps once, after
/// the fact, on whatever index was returned.
fn push_paragraph_element(
    builder: &mut InternalDocumentBuilder,
    para: &PdfParagraph,
    page: Option<u32>,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> u32 {
    let element_index = push_paragraph_element_by_kind(builder, para, page, hyphen_witnesses);
    builder.set_measured_font_size(element_index, para.dominant_font_size);
    builder.retain_ocr_source_spans(element_index, &para.text, &para.ocr_source_spans);
    if let Some((text, receipts)) = segment_owned_heading_spans(para) {
        builder.retain_ocr_source_spans(element_index, &text, &receipts);
    }
    element_index
}

/// Convert a single PdfParagraph to the appropriate InternalElement and push it.
/// Returns the element index.
fn push_paragraph_element_by_kind(
    builder: &mut InternalDocumentBuilder,
    para: &PdfParagraph,
    page: Option<u32>,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> u32 {
    let bbox = para.block_bbox.map(|bb| BoundingBox {
        x0: bb.0 as f64,
        y0: bb.1 as f64,
        x1: bb.2 as f64,
        y1: bb.3 as f64,
    });

    tracing::debug!(
        heading = ?para.heading_level,
        list = para.is_list_item,
        code = para.is_code_block,
        formula = para.is_formula,
        furniture = para.is_page_furniture,
        bold = para.is_bold,
        font_size = para.dominant_font_size,
        has_text = !para.text.is_empty(),
        page = ?page,
        "emitting element"
    );

    let unscripted_text = |para: &PdfParagraph| -> String {
        if !para.text.is_empty() {
            para.text.clone()
        } else {
            join_line_texts_plain(&para.lines, hyphen_witnesses)
        }
    };

    let get_annotated_text = |para: &PdfParagraph| extract_text_and_annotations(para, hyphen_witnesses);

    let get_text = |para: &PdfParagraph| -> String {
        if paragraph_has_scripts(para) {
            get_annotated_text(para).0
        } else {
            unscripted_text(para)
        }
    };

    if let Some(level) = para.heading_level {
        let (text, annotations) = if paragraph_has_scripts(para) {
            let (text, annotations) = get_annotated_text(para);
            (text, Some(annotations))
        } else {
            (unscripted_text(para), None)
        };
        let styled = text_style_annotations(para, hyphen_witnesses, &text, annotations.as_deref().unwrap_or(&[]));
        let annotations = if styled.is_empty() {
            annotations
        } else {
            let mut annotations = annotations.unwrap_or_default();
            annotations.extend(styled);
            Some(annotations)
        };
        let index = if para.layout_region_path.is_some() {
            builder.push_heading_in_current_container(level, &text, page, bbox)
        } else {
            builder.push_heading(level, &text, page, bbox)
        };
        if let Some(annotations) = annotations {
            builder.set_annotations(index, annotations);
        }
        return index;
    }

    if para.is_code_block {
        let text = if !para.text.is_empty() {
            para.text.clone()
        } else {
            para.lines
                .iter()
                .map(|l| {
                    let line_text = l.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
                    collapse_inner_spaces(&line_text).into_owned()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        return builder.push_code(&text, None, page, bbox);
    }

    if para.is_formula {
        if para.layout_class == Some(LayoutHintClass::Formula) || !paragraph_has_scripts(para) {
            let text = get_text(para);
            return builder.push_formula(&text, page, bbox);
        }
        // Display math carries only text, so the native exponents and indices of an equation
        // the font heuristic marked are written into its TeX source instead of annotations.
        let (text, annotations) = extract_text_and_annotations(para, hyphen_witnesses);
        if let Some(tex) = scripts_as_tex(&text, &annotations) {
            return builder.push_formula(&tex, page, bbox);
        }
    }

    if para.is_list_item {
        let ordered = list_item_is_ordered(para);
        let (text, annotations) = if paragraph_has_scripts(para) {
            get_annotated_text(para)
        } else {
            let text = unscripted_text(para);
            let annotations = if para.text.is_empty() {
                let (annotated_text, annotations) = get_annotated_text(para);
                if annotated_text == text {
                    annotations
                } else {
                    Vec::new()
                }
            } else {
                para.is_bold
                    .then_some(TextAnnotation {
                        start: 0,
                        end: text.len() as u32,
                        kind: AnnotationKind::Bold,
                    })
                    .into_iter()
                    .collect()
            };
            (text, annotations)
        };
        let mut annotations = annotations;
        let styled = text_style_annotations(para, hyphen_witnesses, &text, &annotations);
        annotations.extend(styled);
        let (normalized, removed_prefix_len) = normalize_list_text(&text);
        let annotations = shift_annotations_after_prefix_removal(annotations, removed_prefix_len, normalized.len());
        let (normalized, annotations, plain) =
            if crate::pdf::native::math_latex::sentinels::contains_sentinel(normalized) {
                resolve_native_math(normalized, annotations, builder.inline_math())
            } else {
                (normalized.to_owned(), annotations, None)
            };
        let element_id = builder.push_list_item(&normalized, ordered, annotations, page, bbox);
        if let Some(plain) = plain {
            builder.merge_attribute(element_id, crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE, plain);
        }
        // The marker just stripped off `text` is the document's own label. Keep it:
        // an ordinance is cross-referenced by printed clause number, so a
        // synthesized sequence position is not an acceptable substitute.
        if ordered && removed_prefix_len > 0 {
            builder.set_list_item_source_label(element_id, text[..removed_prefix_len].trim());
        }
        return element_id;
    }

    if para.is_page_furniture
        || matches!(
            para.layout_class,
            Some(LayoutHintClass::PageHeader | LayoutHintClass::PageFooter)
        )
    {
        let text = get_text(para);
        let layer = guess_furniture_layer(para);
        let elem_idx = builder.push_paragraph(&text, vec![], page, bbox);
        builder.set_layer(elem_idx, layer);
        return elem_idx;
    }

    if matches!(para.layout_class, Some(LayoutHintClass::Caption)) {
        let text = get_text(para);
        let annotations = vec![TextAnnotation {
            start: 0,
            end: text.len() as u32,
            kind: AnnotationKind::Italic,
        }];
        return builder.push_paragraph(&text, annotations, page, bbox);
    }

    if !para.text.is_empty() && !paragraph_has_scripts(para) {
        let text = &para.text;
        let annotations = para.is_bold.then_some(TextAnnotation {
            start: 0,
            end: text.len() as u32,
            kind: AnnotationKind::Bold,
        });
        let mut annotations: Vec<TextAnnotation> = annotations.into_iter().collect();
        let styled = text_style_annotations(para, hyphen_witnesses, text, &annotations);
        annotations.extend(styled);
        push_paragraph_text(builder, para, text, annotations, page, bbox)
    } else {
        let ParagraphWalk {
            text,
            mut annotations,
            mut styles,
            breaks,
            ..
        } = walk_paragraph(para, hyphen_witnesses, None);
        cut_styles_at(
            &mut styles,
            &text,
            annotations.iter().flat_map(|run| [run.start, run.end]),
        );
        annotations.extend(styles);
        if breaks.is_empty() {
            push_paragraph_text(builder, para, &text, annotations, page, bbox)
        } else {
            push_paragraph_parts(builder, para, &text, &annotations, &breaks, page, bbox)
        }
    }
}

/// A place in a paragraph's text where a line that ends hard joins the next line with a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HardBreak {
    /// Byte offset of the joining space in the paragraph text.
    at: usize,
    /// Index of the line that ends hard.
    line: usize,
}

/// A part of a paragraph cut at its hard breaks: its byte range in the text and its last line.
struct ParagraphPart {
    from: usize,
    to: usize,
    last_line: usize,
}

/// The parts of `text` that `breaks` cut it into. A break inside one of `math_spans` is dropped, and a
/// part with no letter or digit stays with its neighbour: a mark never stands as a paragraph.
fn paragraph_parts(
    text: &str,
    breaks: &[HardBreak],
    math_spans: &[(usize, usize)],
    last_line: usize,
) -> Vec<ParagraphPart> {
    let mut parts: Vec<ParagraphPart> = Vec::with_capacity(breaks.len() + 1);
    let mut from = 0usize;
    for hard in breaks {
        let inside_math = math_spans.iter().any(|&(start, end)| start < hard.at && hard.at < end);
        if inside_math || !text[from..hard.at].chars().any(char::is_alphanumeric) {
            continue;
        }
        parts.push(ParagraphPart {
            from,
            to: hard.at,
            last_line: hard.line,
        });
        from = hard.at + 1;
    }
    if !text[from..].chars().any(char::is_alphanumeric)
        && let Some(previous) = parts.pop()
    {
        from = previous.from;
    }
    parts.push(ParagraphPart {
        from,
        to: text.len(),
        last_line,
    });
    parts
}

/// The box of lines `first..=last` of `para`, when the paragraph has a block box.
fn lines_bounding_box(para: &PdfParagraph, first: usize, last: usize) -> Option<BoundingBox> {
    para.block_bbox?;
    let (left, bottom, right, top) = para.lines[first..=last]
        .iter()
        .flat_map(|line| &line.segments)
        .map(super::pipeline::segment_bbox)
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))?;
    Some(BoundingBox {
        x0: left as f64,
        y0: bottom as f64,
        x1: right as f64,
        y1: top as f64,
    })
}

/// Push a paragraph as one element for each part that its hard breaks cut it into, and return the
/// index of the first. The text is the one the paragraph line join built; each part keeps the
/// annotations that fall in it, and the inline math read once over the whole text.
fn push_paragraph_parts(
    builder: &mut InternalDocumentBuilder,
    para: &PdfParagraph,
    text: &str,
    annotations: &[TextAnnotation],
    breaks: &[HardBreak],
    page: Option<u32>,
    bbox: Option<BoundingBox>,
) -> u32 {
    let whole = |builder: &mut InternalDocumentBuilder| {
        push_paragraph_text(builder, para, text, annotations.to_vec(), page, bbox)
    };
    if crate::pdf::native::math_latex::sentinels::contains_sentinel(text) {
        return whole(builder);
    }
    let math_spans = if is_typewriter_paragraph(para) {
        Vec::new()
    } else {
        inline_math_spans(builder.inline_math(), text, annotations)
    };
    let parts = paragraph_parts(text, breaks, &math_spans, para.lines.len().saturating_sub(1));
    if parts.len() < 2 {
        return whole(builder);
    }
    let mut first = None;
    let mut first_line = 0usize;
    for part in parts {
        let part_annotations: Vec<TextAnnotation> = annotations
            .iter()
            .filter_map(|annotation| {
                let begin = (annotation.start as usize).clamp(part.from, part.to);
                let end = (annotation.end as usize).clamp(part.from, part.to);
                (begin < end).then(|| TextAnnotation {
                    start: (begin - part.from) as u32,
                    end: (end - part.from) as u32,
                    kind: annotation.kind.clone(),
                })
            })
            .collect();
        let part_spans: Vec<(usize, usize)> = math_spans
            .iter()
            .filter(|&&(start, end)| start >= part.from && end <= part.to)
            .map(|&(start, end)| (start - part.from, end - part.from))
            .collect();
        let bbox = lines_bounding_box(para, first_line, part.last_line);
        first_line = part.last_line + 1;
        let index = push_text_with_math_spans(
            builder,
            &text[part.from..part.to],
            part_annotations,
            &part_spans,
            page,
            bbox,
        );
        builder.set_measured_font_size(index, para.dominant_font_size);
        first.get_or_insert(index);
    }
    first.expect("a split paragraph has a first part")
}

/// Push a paragraph's text, reading inline math in it unless a typewriter font sets the whole
/// paragraph. TeX sets a formula's letters in a math font and code in a typewriter face, so
/// `int x = 512;` in CMTT is code whatever its relations read as (#3929).
fn push_paragraph_text(
    builder: &mut InternalDocumentBuilder,
    para: &PdfParagraph,
    text: &str,
    annotations: Vec<TextAnnotation>,
    page: Option<u32>,
    bbox: Option<BoundingBox>,
) -> u32 {
    if is_typewriter_paragraph(para) && !crate::pdf::native::math_latex::sentinels::contains_sentinel(text) {
        return builder.push_paragraph(text, annotations, page, bbox);
    }
    push_text_with_inline_math(builder, text, annotations, page, bbox)
}

/// Whether a monospace font sets every segment of `para` that carries text.
fn is_typewriter_paragraph(para: &PdfParagraph) -> bool {
    let mut segments = para
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .filter(|segment| !segment.text.trim().is_empty())
        .peekable();
    segments.peek().is_some() && segments.all(|segment| segment.is_monospace)
}

/// Push a paragraph, writing `$..$` around each inline math run in `text`.
///
/// The Markdown, HTML and Djot renderers accept a math annotation only over a span
/// that carries its delimiters (`rendering::common::annotated_math`), so the
/// delimiters are written into the text and the element's plain projection keeps
/// the undelimited source.
fn push_text_with_inline_math(
    builder: &mut InternalDocumentBuilder,
    text: &str,
    annotations: Vec<TextAnnotation>,
    page: Option<u32>,
    bbox: Option<BoundingBox>,
) -> u32 {
    if crate::pdf::native::math_latex::sentinels::contains_sentinel(text) {
        return push_text_with_native_math(builder, text, annotations, page, bbox);
    }
    let spans = inline_math_spans(builder.inline_math(), text, &annotations);
    push_text_with_math_spans(builder, text, annotations, &spans, page, bbox)
}

/// The byte ranges of `text` that `push_text_with_inline_math` sets as inline math. Empty when
/// inline math is off, when `text` or its annotations already hold math, and for a span that cuts
/// its scripts or emphasis.
fn inline_math_spans(inline_math: bool, text: &str, annotations: &[TextAnnotation]) -> Vec<(usize, usize)> {
    if !inline_math
        || text.contains('$')
        || annotations
            .iter()
            .any(|annotation| annotation.kind.math_display().is_some())
    {
        return Vec::new();
    }
    let scripts: Vec<&TextAnnotation> = annotations
        .iter()
        .filter(|annotation| matches!(annotation.kind, AnnotationKind::Superscript | AnnotationKind::Subscript))
        .collect();
    super::math_inline::inline_math_annotations(text)
        .into_iter()
        .map(|(start, end)| (start as usize, end as usize))
        .filter(|&(start, end)| {
            math_span_holds_its_scripts(text, &scripts, start, end) && !crosses_emphasis(annotations, start, end)
        })
        .collect()
}

/// Push `text` with the byte ranges `spans` set as inline math, written between `$` delimiters.
fn push_text_with_math_spans(
    builder: &mut InternalDocumentBuilder,
    text: &str,
    mut annotations: Vec<TextAnnotation>,
    spans: &[(usize, usize)],
    page: Option<u32>,
    bbox: Option<BoundingBox>,
) -> u32 {
    if spans.is_empty() {
        return builder.push_paragraph(text, annotations, page, bbox);
    }
    let scripts: Vec<&TextAnnotation> = annotations
        .iter()
        .filter(|annotation| matches!(annotation.kind, AnnotationKind::Superscript | AnnotationKind::Subscript))
        .collect();
    let mut marked = String::with_capacity(text.len() + 2 * spans.len());
    let mut start_map = vec![0usize; text.len() + 1];
    let mut end_map = vec![0usize; text.len() + 1];
    let mut math_annotations = Vec::with_capacity(spans.len());
    let mut converted = Vec::new();
    let mut cursor = 0usize;
    for &(start, end) in spans {
        copy_mapped(&mut marked, text, cursor, start, &mut start_map, &mut end_map);
        end_map[start] = marked.len();
        let delimited_start = marked.len();
        marked.push('$');
        start_map[start] = marked.len();
        let inside: Vec<&TextAnnotation> = scripts
            .iter()
            .copied()
            .filter(|script| script.start as usize >= start && script.end as usize <= end)
            .collect();
        append_math_source(&mut marked, text, start, end, &inside, &mut start_map, &mut end_map);
        converted.extend(inside.iter().map(|script| (script.start, script.end)));
        end_map[end] = marked.len();
        marked.push('$');
        start_map[end] = marked.len();
        math_annotations.push(TextAnnotation {
            start: delimited_start as u32,
            end: marked.len() as u32,
            kind: AnnotationKind::math(false),
        });
        cursor = end;
    }
    copy_mapped(&mut marked, text, cursor, text.len(), &mut start_map, &mut end_map);
    start_map[text.len()] = marked.len();
    end_map[text.len()] = marked.len();
    annotations.retain(|annotation| !converted.contains(&(annotation.start, annotation.end)));
    // A colour or font run that starts or ends inside a formula would partly overlap the math
    // annotation, and a run inside it would nest in it: either way the renderers set the formula as
    // plain text. The runs are cut at the formula and the pieces inside it dropped, as the native
    // formula path drops every annotation over a formula.
    cut_styles_at(
        &mut annotations,
        text,
        spans.iter().flat_map(|&(start, end)| [start as u32, end as u32]),
    );
    annotations.retain(|annotation| {
        !is_style_kind(&annotation.kind)
            || !spans
                .iter()
                .any(|&(start, end)| annotation.start as usize >= start && annotation.end as usize <= end)
    });
    for annotation in annotations.iter_mut() {
        annotation.start = start_map[annotation.start as usize] as u32;
        annotation.end = end_map[annotation.end as usize] as u32;
    }
    // The map of the first character of a formula points past its opening `$`, so a run that ended
    // where the formula starts now ends one character into it. A style run ends before the `$`.
    for annotation in annotations
        .iter_mut()
        .filter(|annotation| is_style_kind(&annotation.kind))
    {
        for math in &math_annotations {
            if annotation.start < math.start && annotation.end > math.start {
                annotation.end = math.start;
            }
        }
    }
    annotations.extend(math_annotations);
    let index = builder.push_paragraph(&marked, annotations, page, bbox);
    builder.merge_attribute(index, crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE, text);
    index
}

/// Whether a bold or italic run starts or ends strictly inside `start..end` while the other end lies
/// outside it. Delimiters written there would interleave with the emphasis markers (`*cn $n* =1 *N$*`
/// on arXiv 2403.02894 p. 2), so such a span is not set as math.
pub(super) fn crosses_emphasis(annotations: &[TextAnnotation], start: usize, end: usize) -> bool {
    annotations
        .iter()
        .filter(|annotation| matches!(annotation.kind, AnnotationKind::Bold | AnnotationKind::Italic))
        .any(|annotation| {
            let (a, b) = (annotation.start as usize, annotation.end as usize);
            (a < start && start < b && b < end) || (start < a && a < end && end < b)
        })
}

/// Resolve the native math sentinels in `text`: each formula becomes `$..$` (`$$..$$` for a
/// display formula left inside prose) with its math annotation. Formatting annotations that
/// reach into a formula are dropped, since its source font (italic math) is not emphasis.
/// The third value is the undelimited TeX, the element's plain projection, when a formula
/// was delimited.
fn resolve_native_math(
    text: &str,
    mut annotations: Vec<TextAnnotation>,
    inline_math: bool,
) -> (String, Vec<TextAnnotation>, Option<String>) {
    use crate::pdf::native::math_latex::sentinels;
    let mut resolved = sentinels::resolve(text, inline_math);
    if !inline_math {
        resolved.math.clear();
    }
    resolved.remap_annotations(&mut annotations);
    annotations.retain(|annotation| {
        !resolved
            .math
            .iter()
            .any(|math| (annotation.start as usize) < math.end && math.start < annotation.end as usize)
    });
    annotations.extend(resolved.math.iter().map(|math| TextAnnotation {
        start: math.start as u32,
        end: math.end as u32,
        kind: AnnotationKind::math(math.display),
    }));
    annotations.sort_by_key(|annotation| (annotation.start, std::cmp::Reverse(annotation.end)));
    let plain = (!resolved.math.is_empty()).then(|| sentinels::strip(text));
    (resolved.text, annotations, plain)
}

/// Push a paragraph whose native formulas travel between math sentinels; see
/// [`resolve_native_math`].
fn push_text_with_native_math(
    builder: &mut InternalDocumentBuilder,
    text: &str,
    annotations: Vec<TextAnnotation>,
    page: Option<u32>,
    bbox: Option<BoundingBox>,
) -> u32 {
    let (resolved, annotations, plain) = resolve_native_math(text, annotations, builder.inline_math());
    let index = builder.push_paragraph(&resolved, annotations, page, bbox);
    if let Some(plain) = plain {
        builder.merge_attribute(index, crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE, plain);
    }
    index
}

/// Whether a script annotation is an exponent or index worth writing as TeX: it follows a
/// character of its base directly and holds a letter or digit (not a stray `=` or bracket).
fn script_reads_as_index(text: &str, script: &TextAnnotation) -> bool {
    let (start, end) = (script.start as usize, script.end as usize);
    text.get(..start)
        .and_then(|before| before.chars().next_back())
        .is_some_and(|ch| !ch.is_whitespace())
        && text
            .get(start..end)
            .is_some_and(|body| body.chars().any(char::is_alphanumeric))
}

/// Whether every script annotation touching `start..end` lies inside it behind a base and
/// clear of the others, so the run can carry them as `^{..}` and `_{..}`.
fn math_span_holds_its_scripts(text: &str, scripts: &[&TextAnnotation], start: usize, end: usize) -> bool {
    let touching: Vec<&&TextAnnotation> = scripts
        .iter()
        .filter(|script| (script.start as usize) < end && (script.end as usize) > start)
        .collect();
    touching.iter().enumerate().all(|(index, script)| {
        script.start as usize > start
            && script.end as usize <= end
            && script.end > script.start
            && script_reads_as_index(text, script)
            && touching[index + 1..]
                .iter()
                .all(|other| script.end <= other.start || other.end <= script.start)
    })
}

/// Copy `text[from..to]` onto `out`, recording where each source offset lands.
fn copy_mapped(out: &mut String, text: &str, from: usize, to: usize, start_map: &mut [usize], end_map: &mut [usize]) {
    for (offset, ch) in text[from..to].char_indices() {
        start_map[from + offset] = out.len();
        end_map[from + offset] = out.len();
        out.push(ch);
    }
}

/// [`copy_mapped`] into TeX source: a literal brace of the text is written `\{` or `\}`, since
/// bare it would open or close a group.
fn copy_math_mapped(
    out: &mut String,
    text: &str,
    from: usize,
    to: usize,
    start_map: &mut [usize],
    end_map: &mut [usize],
) {
    for (offset, ch) in text[from..to].char_indices() {
        start_map[from + offset] = out.len();
        end_map[from + offset] = out.len();
        if matches!(ch, '{' | '}') {
            out.push('\\');
        }
        out.push(ch);
    }
}

/// Append `text[start..end]` as TeX source: each script annotation inside it becomes
/// `^{..}` or `_{..}`. `scripts` must satisfy [`math_span_holds_its_scripts`].
fn append_math_source(
    out: &mut String,
    text: &str,
    start: usize,
    end: usize,
    scripts: &[&TextAnnotation],
    start_map: &mut [usize],
    end_map: &mut [usize],
) {
    let mut ordered: Vec<&&TextAnnotation> = scripts.iter().collect();
    ordered.sort_by_key(|script| script.start);
    let mut cursor = start;
    let mut index = 0usize;
    while index < ordered.len() {
        let group_start = index;
        index += 1;
        // Scripts that touch each other carry no base text between them, so they are one script
        // stack on the run before it (`e^{−c_{1}t}`), not scripts of separate bases.
        while index < ordered.len() && ordered[index].start == ordered[index - 1].end {
            index += 1;
        }
        let group = &ordered[group_start..index];
        copy_math_mapped(out, text, cursor, group[0].start as usize, start_map, end_map);
        append_script_stack(out, text, group, start_map, end_map);
        cursor = group[group.len() - 1].end as usize;
    }
    copy_math_mapped(out, text, cursor, end, start_map, end_map);
}

/// Write one adjacent group of scripts.
///
/// A base carries one subscript and one superscript, so a group that repeats a kind is a script
/// stack rooted at its first script: `e` raised `−c`, with `1` lowered inside it and `t` raised
/// again, is `e^{−c_{1}t}`. A group whose kinds are all different writes its scripts side by side
/// (`e^{2}_{1}`), as it did before.
fn append_script_stack(
    out: &mut String,
    text: &str,
    scripts: &[&&TextAnnotation],
    start_map: &mut [usize],
    end_map: &mut [usize],
) {
    let repeats = scripts
        .iter()
        .enumerate()
        .any(|(index, script)| scripts[..index].iter().any(|earlier| earlier.kind == script.kind));
    if !repeats {
        for script in scripts {
            let (script_start, script_end) = (script.start as usize, script.end as usize);
            start_map[script_start] = out.len();
            end_map[script_start] = out.len();
            out.push_str(script_delimiter(&script.kind));
            copy_math_mapped(out, text, script_start, script_end, start_map, end_map);
            out.push('}');
        }
        return;
    }

    // ~keep The kinds open at each nesting level, the first script's level outermost.
    let mut open = vec![scripts[0].kind.clone()];
    start_map[scripts[0].start as usize] = out.len();
    end_map[scripts[0].start as usize] = out.len();
    out.push_str(script_delimiter(&scripts[0].kind));
    copy_math_mapped(
        out,
        text,
        scripts[0].start as usize,
        scripts[0].end as usize,
        start_map,
        end_map,
    );
    for script in &scripts[1..] {
        let (script_start, script_end) = (script.start as usize, script.end as usize);
        start_map[script_start] = out.len();
        end_map[script_start] = out.len();
        if let Some(level) = open.iter().rposition(|kind| *kind == script.kind) {
            // A repeated kind continues the level it opened on; the kinds nested inside it close.
            while open.len() > level + 1 {
                out.push('}');
                open.pop();
            }
        } else {
            out.push_str(script_delimiter(&script.kind));
            open.push(script.kind.clone());
        }
        copy_math_mapped(out, text, script_start, script_end, start_map, end_map);
    }
    for _ in 0..open.len() {
        out.push('}');
    }
}

fn script_delimiter(kind: &AnnotationKind) -> &'static str {
    if *kind == AnnotationKind::Superscript {
        "^{"
    } else {
        "_{"
    }
}

/// The whole of `text` as TeX source with its script annotations written as `^{..}` and
/// `_{..}`, or `None` when one has no base or overlaps another.
fn scripts_as_tex(text: &str, annotations: &[TextAnnotation]) -> Option<String> {
    let scripts: Vec<&TextAnnotation> = annotations
        .iter()
        .filter(|annotation| matches!(annotation.kind, AnnotationKind::Superscript | AnnotationKind::Subscript))
        .collect();
    if !math_span_holds_its_scripts(text, &scripts, 0, text.len()) {
        return None;
    }
    let mut out = String::with_capacity(text.len() + 3 * scripts.len());
    let mut start_map = vec![0usize; text.len() + 1];
    let mut end_map = vec![0usize; text.len() + 1];
    append_math_source(&mut out, text, 0, text.len(), &scripts, &mut start_map, &mut end_map);
    Some(out)
}

// The caller has matched a source CMSY glyph. Require the complete bounded
// expression and native subscript before promoting it to inline math. ~keep
#[cfg(feature = "formula-recognition")]
fn native_volume_limit_end(text: &str, annotations: &[TextAnnotation], start: usize) -> Option<usize> {
    if !text.get(start..).is_some_and(|tail| tail.starts_with('V')) {
        return None;
    }
    let mut chars = text[start..].char_indices().filter(|(_, ch)| !ch.is_whitespace());
    let mut end = start;
    let mut subscript = None;
    for expected in "V(ψm)→+∞".chars() {
        let (offset, ch) = chars.next()?;
        if ch != expected {
            return None;
        }
        end = start + offset + ch.len_utf8();
        if ch == 'm' {
            subscript = Some((end - 1, end));
        }
    }
    if text[..start].chars().next_back().is_some_and(char::is_alphanumeric)
        || text[end..].chars().next().is_some_and(char::is_alphanumeric)
        || !annotations.iter().any(|annotation| {
            annotation.kind == AnnotationKind::Subscript
                && subscript == Some((annotation.start as usize, annotation.end as usize))
        })
        || annotations.iter().any(|annotation| {
            let (a, b) = (annotation.start as usize, annotation.end as usize);
            (a < start && start < b && b < end) || (start < a && a < end && end < b)
        })
    {
        return None;
    }

    Some(end)
}

#[cfg(feature = "formula-recognition")]
pub(super) fn annotate_native_volume_limit(
    text: &mut String,
    annotations: &mut Vec<TextAnnotation>,
    candidate_offsets: impl IntoIterator<Item = usize>,
) {
    const VOLUME_LIMIT: &str = r"${\mathcal{V}}(\psi_m)\rightarrow +\infty$";
    let mut matches = candidate_offsets
        .into_iter()
        .filter_map(|start| native_volume_limit_end(text, annotations, start).map(|end| (start, end)));
    let Some((start, end)) = matches.next() else { return };
    if matches.next().is_some() {
        return;
    }

    annotations.retain(|annotation| (annotation.start as usize) < start || (annotation.end as usize) > end);
    let new_end = start + VOLUME_LIMIT.len();
    for annotation in annotations.iter_mut() {
        if annotation.start as usize >= end {
            annotation.start = (new_end + annotation.start as usize - end) as u32;
        }
        if annotation.end as usize >= end {
            annotation.end = (new_end + annotation.end as usize - end) as u32;
        }
    }
    text.replace_range(start..end, VOLUME_LIMIT);
    annotations.push(TextAnnotation {
        start: start as u32,
        end: new_end as u32,
        kind: AnnotationKind::math(false),
    });
}

/// Emit caption elements as paragraphs with a Caption relationship to the parent.
fn emit_caption_elements(
    builder: &mut InternalDocumentBuilder,
    paragraphs: &[PdfParagraph],
    parent_idx: usize,
    page: Option<u32>,
    parent_elem_idx: u32,
) {
    for para in paragraphs {
        if para.caption_for == Some(parent_idx) {
            let text: String = para
                .lines
                .iter()
                .flat_map(|l| l.segments.iter())
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let annotations = vec![TextAnnotation {
                    start: 0,
                    end: trimmed.len() as u32,
                    kind: AnnotationKind::Italic,
                }];
                let bbox = para.block_bbox.map(|bb| BoundingBox {
                    x0: bb.0 as f64,
                    y0: bb.1 as f64,
                    x1: bb.2 as f64,
                    y1: bb.3 as f64,
                });
                let caption_idx = builder.push_paragraph(trimmed, annotations, page, bbox);
                builder.set_measured_font_size(caption_idx, para.dominant_font_size);
                builder.push_relationship(
                    caption_idx,
                    RelationshipTarget::Index(parent_elem_idx),
                    RelationshipKind::Caption,
                );
            }
        }
    }
}

#[derive(Clone, Copy)]
enum SegmentRelation {
    SameLine,
    LineBreak,
}

fn annotated_segments_need_space(
    previous: &crate::pdf::hierarchy::SegmentData,
    previous_word: &str,
    next: &crate::pdf::hierarchy::SegmentData,
    next_word: &str,
    native_scripts: &[&crate::pdf::native::hierarchy::script_evidence::ScriptOwner],
    previous_starts_line: bool,
    relation: SegmentRelation,
) -> bool {
    if native_scripts.iter().any(|owner| owner.follows(previous, next)) {
        return false;
    }
    let explicit_space = previous.text.ends_with(char::is_whitespace) || next.text.starts_with(char::is_whitespace);
    let script_boundary = previous_starts_line && raised_numeric_prefix_has_word_gap(previous, next);
    let (_, previous_end) = previous.upright_advance_extent();
    let (next_start, _) = next.upright_advance_extent();
    let next_is_overlapping_word =
        super::lines::is_overlapping_full_word(previous, next, next_word, next_start - previous_end);
    if !explicit_space
        && !script_boundary
        && !next_is_overlapping_word
        && previous.has_same_frame(next)
        && (super::pipeline::is_script_run_of(previous, next) || super::pipeline::is_edge_placed(previous, next))
    {
        return false;
    }
    match relation {
        SegmentRelation::SameLine => same_line_segments_need_space(previous, previous_word, next, next_word),
        SegmentRelation::LineBreak => segments_need_space_at_line_break(previous, previous_word, next, next_word),
    }
}

/// Whether two runs are the raised and the lowered mark of one base (`x²ᵢ`), which overlap as
/// stacked words do but print without a space. Two numbers keep theirs: joined, the numerator and
/// denominator of a small fraction would read as one number.
fn are_stacked_marks(
    previous: (Option<SegmentScript>, &crate::pdf::hierarchy::SegmentData, &str),
    next: (Option<SegmentScript>, &crate::pdf::hierarchy::SegmentData, &str),
) -> bool {
    let (Some(previous_script), Some(next_script)) = (previous.0, next.0) else {
        return false;
    };
    let both_numbers =
        previous.2.ends_with(|c: char| c.is_ascii_digit()) && next.2.starts_with(|c: char| c.is_ascii_digit());
    previous_script.kind != next_script.kind
        && !both_numbers
        && super::lines::is_stacked_pair(previous.1, next.1, next.2)
}

#[derive(Clone, PartialEq)]
pub(super) struct SegmentScript {
    kind: AnnotationKind,
    annotate: bool,
}

pub(super) fn segment_script_kind(
    segments: &[&crate::pdf::hierarchy::SegmentData],
    index: usize,
) -> Option<AnnotationKind> {
    segment_script(segments, index).map(|script| script.kind)
}

pub(super) fn segment_script(segments: &[&crate::pdf::hierarchy::SegmentData], index: usize) -> Option<SegmentScript> {
    if is_full_size_after_bracket(segments, index) {
        return None;
    }
    based_segment_script(segments, index)
        .map(|(script, _)| script)
        .or_else(|| unit_segment_script(segments, index))
}

/// Whether `segments[index]` is a full-size base set right after a larger lone bracket: it carries
/// a script unit at its own right edge, so it is the base, not a script of the bracket. The `2` of
/// `(M − m + 1)·2^{−m}`, the `e` of `λ(e^t` (NIST SP 800-22 p. 74) and the `F` of `(F_M` (p. 68)
/// sit a point above a bracket 1.2 to 1.25 times their size, which reads them as its scripts and
/// ran each into its own exponent (`(M − m + 1)^{2−m}`). A script of a letter (`v_{i₁}` on p. 49)
/// follows no bracket and keeps its markup.
fn is_full_size_after_bracket(segments: &[&crate::pdf::hierarchy::SegmentData], index: usize) -> bool {
    let run = segments[index];
    let lone_bracket = |text: &str| {
        let text = text.trim();
        !text.is_empty() && text.chars().all(|c| matches!(c, '(' | ')' | '[' | ']' | '{' | '}'))
    };
    index
        .checked_sub(1)
        .map(|previous| segments[previous])
        .is_some_and(|bracket| lone_bracket(&bracket.text) && bracket.font_size > run.font_size)
        && segments
            .get(index + 1)
            .is_some_and(|next| super::pipeline::is_edge_placed(run, next) && is_unit_of(segments, run, index + 1))
}

/// The consecutive runs around `index` that each start where the one before ends at the same size
/// on the same line: one script set in several runs, as `0`, `.`, `08` of `Re^{0.08}`. Nothing when
/// they run past [`super::pipeline::SCRIPT_UNIT_MAX_RUNS`].
fn script_unit_around(
    segments: &[&crate::pdf::hierarchy::SegmentData],
    index: usize,
) -> Option<std::ops::RangeInclusive<usize>> {
    use super::pipeline::{SCRIPT_UNIT_MAX_RUNS, abuts_script_run};

    let mut start = index;
    while start > 0 && abuts_script_run(segments[start - 1], segments[start]) {
        start -= 1;
        if index - start >= SCRIPT_UNIT_MAX_RUNS {
            return None;
        }
    }
    let mut end = index;
    while end + 1 < segments.len() && abuts_script_run(segments[end], segments[end + 1]) {
        end += 1;
        if end - start >= SCRIPT_UNIT_MAX_RUNS {
            return None;
        }
    }
    Some(start..=end)
}

/// Whether the script unit around `index` is one script of `base`.
fn is_unit_of(
    segments: &[&crate::pdf::hierarchy::SegmentData],
    base: &crate::pdf::hierarchy::SegmentData,
    index: usize,
) -> bool {
    script_unit_around(segments, index).is_some_and(|unit| {
        let runs: Vec<&crate::pdf::hierarchy::SegmentData> = unit.map(|at| segments[at]).collect();
        super::pipeline::is_script_unit_of(base, &runs)
    })
}

/// The script a run of a script set in several runs reads in: `.` and `08` of `Re^{0.08}`, the
/// brackets of `Φ^{(m)}`, the `−1` of `x_{m−1}`, which start too far from their base, or hold too
/// little, to be scripts of it alone. The unit takes the script of the run of it that hangs on a
/// base, when the whole unit is one script of that base; markup set on a bracket's exponent does
/// not spread onto the text after it, and a run of script-size text too long for one script takes
/// none.
fn unit_segment_script(segments: &[&crate::pdf::hierarchy::SegmentData], index: usize) -> Option<SegmentScript> {
    let unit = script_unit_around(segments, index)?;
    if unit.start() == unit.end() {
        return None;
    }
    let (script, base) = unit.clone().filter(|&member| member != index).find_map(|member| {
        based_segment_script(segments, member).and_then(|(script, base)| base.map(|base| (script, base)))
    })?;
    is_unit_of(segments, segments[base], index).then_some(script)
}

/// The script `segments[index]` reads in from the base it hangs on.
///
/// With it comes the index of that base, when the script hangs on a run of `segments` rather than
/// on the parent sign of a stack.
fn based_segment_script(
    segments: &[&crate::pdf::hierarchy::SegmentData],
    index: usize,
) -> Option<(SegmentScript, Option<usize>)> {
    let script = segments[index];
    if let Some(parent) = super::pipeline::adjacent_outer_sign_parent(segments, index) {
        let script = SegmentScript {
            kind: if script.upright_baseline() > parent.upright_baseline() {
                AnnotationKind::Superscript
            } else {
                AnnotationKind::Subscript
            },
            annotate: true,
        };
        return Some((script, None));
    }
    segments[..index]
        .iter()
        .rev()
        .take(super::pipeline::SCRIPT_RUN_BASE_LOOKBACK.max(super::pipeline::SCRIPT_STACK_WINDOW))
        .enumerate()
        .find_map(|(back, base)| {
            // A stack member can sit further from its base than a single run's lookback: the
            // later members of `H^{Z_2}_{<xy>,f}` are five runs behind `H`.
            if !base.has_same_frame(script)
                || script.font_size >= base.font_size
                || !((back < super::pipeline::SCRIPT_RUN_BASE_LOOKBACK
                    && !super::pipeline::is_oversized_bracket_base(segments, index - 1 - back, index)
                    && (super::pipeline::is_script_run_of(base, script)
                        || (super::pipeline::is_edge_placed(base, script)
                            && !segments
                                .get(index + 1)
                                .is_some_and(|next| super::pipeline::opens_script_stack(base, script, next))
                            && is_unit_of(segments, base, index))))
                    || super::pipeline::script_stack_members(segments, index - 1 - back).contains(&index))
            {
                return None;
            }
            let shift = script.upright_baseline() - base.upright_baseline();
            // Keep the legacy joining run. A smaller font with the same measured
            // height and ordinary baseline drift is insufficient evidence for markup.
            let same_row_style = shift.abs() <= super::pipeline::INLINE_STYLE_BASELINE_TOLERANCE
                && base.height.is_finite()
                && base.height > 0.0
                && base.height.to_bits() == script.height.to_bits();
            let kind = if shift > 0.0 {
                AnnotationKind::Superscript
            } else {
                AnnotationKind::Subscript
            };
            Some((
                SegmentScript {
                    kind,
                    annotate: !same_row_style,
                },
                Some(index - 1 - back),
            ))
        })
}

fn finish_script_span(annotations: &mut Vec<TextAnnotation>, open: &mut Option<(usize, AnnotationKind)>, end: usize) {
    if let Some((start, kind)) = open.take().filter(|(start, _)| *start < end) {
        annotations.push(TextAnnotation {
            start: start as u32,
            end: end as u32,
            kind,
        });
    }
}

#[derive(Clone, PartialEq)]
struct LineRunKey {
    bold: bool,
    italic: bool,
    script: Option<AnnotationKind>,
}

struct ExtractedLine {
    text: String,
    annotations: Vec<TextAnnotation>,
    glyph_offset: Option<usize>,
    first_word: Option<(String, usize)>,
    last_word: Option<(String, usize)>,
    first_key: Option<LineRunKey>,
    last_key: Option<LineRunKey>,
    /// Colour and font annotations, kept out of `annotations` so that no caller that tests
    /// `annotations` for emptiness, or rewrites text by them, sees a style.
    styles: Vec<TextAnnotation>,
}

fn line_first_word(line: &PdfLine) -> Option<(String, usize)> {
    line.segments.iter().enumerate().find_map(|(index, segment)| {
        segment
            .text
            .split_whitespace()
            .next()
            .map(|word| (word.to_owned(), index))
    })
}

pub(super) fn line_last_word(line: &PdfLine) -> Option<(String, usize)> {
    line.segments.iter().enumerate().rev().find_map(|(index, segment)| {
        segment
            .text
            .split_whitespace()
            .next_back()
            .map(|word| (word.to_owned(), index))
    })
}

/// The reserved `Custom` annotation name that carries a run's font.
const FONT_ANNOTATION: &str = "xberg.font";

/// The colour and font annotations of one word of `segment`, written at `word_start` of the paragraph
/// text. The word is a slice of the segment text; each style run that covers part of it gives one
/// annotation per kind, so a run that ends inside a word ends inside its annotation. The segment's
/// runs are ignored when they cover another character count than its text. ~keep
fn push_word_styles(
    out: &mut Vec<TextAnnotation>,
    word: &str,
    word_start: usize,
    segment: &crate::pdf::hierarchy::SegmentData,
) {
    let Some(styles) = segment
        .text_style
        .as_ref()
        .filter(|styles| styles.len() == segment.text.chars().count())
    else {
        return;
    };
    let offset = word.as_ptr() as usize - segment.text.as_ptr() as usize;
    let first = segment.text[..offset].chars().count();
    let count = word.chars().count();
    let byte_of = |chars: usize| word.char_indices().nth(chars).map_or(word.len(), |(byte, _)| byte);
    for (range, style) in styles.runs() {
        let (from, to) = (range.start.max(first), range.end.min(first + count));
        if from >= to {
            continue;
        }
        for kind in style_annotation_kinds(style) {
            out.push(TextAnnotation {
                start: (word_start + byte_of(from - first)) as u32,
                end: (word_start + byte_of(to - first)) as u32,
                kind,
            });
        }
    }
}

/// Join colour annotations of equal value, and font annotations of equal value, that touch or have
/// only white space between them. A run splits where the colour or the font changes, so a font
/// that spans a colour change, and a colour that spans a font change, come out in several runs;
/// each one is a single annotation. `annotations` holds style annotations only.
fn merge_adjacent_styles(text: &str, annotations: &mut Vec<TextAnnotation>) {
    let mut styles = std::mem::take(annotations);
    styles.sort_by_key(|annotation| annotation.start);
    let mut merged: Vec<TextAnnotation> = Vec::with_capacity(styles.len());
    for annotation in styles {
        let joined = merged
            .iter_mut()
            .rev()
            .find(|open| std::mem::discriminant(&open.kind) == std::mem::discriminant(&annotation.kind));
        match joined {
            Some(open)
                if open.kind == annotation.kind
                    && text
                        .get(open.end as usize..annotation.start as usize)
                        .is_some_and(|gap| gap.trim().is_empty()) =>
            {
                open.end = open.end.max(annotation.end);
            }
            _ => merged.push(annotation),
        }
    }
    *annotations = merged;
}

/// The `Color` and font annotations of one style. Black has no colour annotation and a font with
/// no `/BaseFont` has no font annotation.
fn style_annotation_kinds(style: &xberg_native_pdf::layout::TextStyle) -> Vec<AnnotationKind> {
    let mut kinds = Vec::new();
    if let Some([red, green, blue]) = style.color {
        kinds.push(AnnotationKind::Color {
            value: format!("#{red:02x}{green:02x}{blue:02x}"),
        });
    }
    if let Some(font) = &style.font {
        kinds.push(AnnotationKind::Custom {
            name: FONT_ANNOTATION.to_string(),
            value: Some(font.to_string()),
        });
    }
    kinds
}

/// The colour and font annotations of a paragraph whose segments carry a style, for the text `text`.
/// Empty when no segment carries one, and when the run walk would write other text than `text`:
/// the annotations then do not fit it. Style annotations come from this call only: the walk that
/// every other decision reads (`extract_text_and_annotations`) never holds them, so a style cannot
/// change a branch that tests for annotations.
///
/// `markup` holds the bold, italic, script and math annotations of the same text. Each style
/// annotation is cut at their boundaries, so a style never contains or partly overlaps a markup
/// run. A renderer that nests annotations by range then keeps the markup inside or beside the
/// style, never lost under it. A style and a markup run of equal range nest in list order: the
/// caller puts the markup first.
fn text_style_annotations(
    para: &PdfParagraph,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
    text: &str,
    markup: &[TextAnnotation],
) -> Vec<TextAnnotation> {
    if !para
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .any(|segment| segment.text_style.is_some())
    {
        return Vec::new();
    }
    let walk = walk_paragraph(para, hyphen_witnesses, None);
    if walk.text != text {
        return Vec::new();
    }
    let mut styles = walk.styles;
    cut_styles_at(&mut styles, text, markup.iter().flat_map(|run| [run.start, run.end]));
    styles
}

/// Shrink `annotation` to the characters of its range that are not white space, and return whether
/// any are left. The renderers fold a run of white space into one space inside each piece of text
/// they write, so a style that starts or ends inside such a run would leave two spaces where the
/// text has one. A run of white space alone reports no colour or font.
pub(super) fn trim_to_text(text: &str, annotation: &mut TextAnnotation) -> bool {
    let Some(run) = text.get(annotation.start as usize..annotation.end as usize) else {
        return false;
    };
    let core = run.trim();
    if core.is_empty() {
        return false;
    }
    annotation.start += (run.len() - run.trim_start().len()) as u32;
    annotation.end = annotation.start + core.len() as u32;
    true
}

/// Whether `kind` is a colour or font annotation read from the style of the text.
pub(super) fn is_style_kind(kind: &AnnotationKind) -> bool {
    match kind {
        AnnotationKind::Color { .. } => true,
        AnnotationKind::Custom { name, .. } => name.as_str() == FONT_ANNOTATION,
        _ => false,
    }
}

/// Cut each colour and font annotation of `annotations` at every offset of `cuts` that lies strictly
/// inside it. Other annotations stay as they are. A run that starts or ends inside a style is then
/// nested in it or beside it, and a renderer that nests annotations by range keeps both.
fn cut_styles_at(annotations: &mut Vec<TextAnnotation>, text: &str, cuts: impl IntoIterator<Item = u32>) {
    let mut cuts: Vec<u32> = cuts.into_iter().collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut cut = Vec::with_capacity(annotations.len());
    for annotation in annotations.drain(..) {
        if !is_style_kind(&annotation.kind) {
            cut.push(annotation);
            continue;
        }
        let mut start = annotation.start;
        for &at in cuts.iter().filter(|&&at| at > annotation.start && at < annotation.end) {
            cut.push(TextAnnotation {
                start,
                end: at,
                kind: annotation.kind.clone(),
            });
            start = at;
        }
        cut.push(TextAnnotation {
            start,
            end: annotation.end,
            kind: annotation.kind,
        });
    }
    cut.retain_mut(|piece| !is_style_kind(&piece.kind) || trim_to_text(text, piece));
    *annotations = cut;
}

pub(super) fn paragraph_has_scripts(para: &PdfParagraph) -> bool {
    let segments: Vec<_> = para.lines.iter().flat_map(|line| &line.segments).collect();
    para.lines.iter().any(|line| !line.valid_native_scripts().is_empty())
        || (0..segments.len()).any(|index| segment_script_kind(&segments, index).is_some())
}

/// Extract plain text and inline annotations from a paragraph.
///
/// Keep legacy text runs intact when only part of a run supports script markup.
pub(super) fn extract_text_and_annotations(
    para: &PdfParagraph,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> (String, Vec<TextAnnotation>) {
    extract_text_with_glyph_offset(para, hyphen_witnesses, None).0
}

fn extract_annotated_line(
    segments: &[&crate::pdf::hierarchy::SegmentData],
    scripts: &[Option<SegmentScript>],
    native_scripts: &[&crate::pdf::native::hierarchy::script_evidence::ScriptOwner],
    global_segment_offset: usize,
    glyph_segment: Option<usize>,
) -> ExtractedLine {
    if segments.is_empty() {
        return ExtractedLine {
            text: String::new(),
            annotations: Vec::new(),
            glyph_offset: None,
            first_word: None,
            last_word: None,
            first_key: None,
            last_key: None,
            styles: Vec::new(),
        };
    }

    let script_at = |index: usize| scripts[index].clone();
    let run_key = |index: usize| LineRunKey {
        bold: segments[index].is_bold,
        italic: segments[index].is_italic,
        script: script_at(index).map(|script| script.kind),
    };
    let first_key = Some(run_key(0));
    let last_key = Some(run_key(segments.len() - 1));

    let mut text = String::new();
    let mut annotations = Vec::new();
    let mut styles = Vec::new();
    let mut glyph_offset = None;
    let mut i = 0;

    while i < segments.len() {
        let bold = segments[i].is_bold;
        let italic = segments[i].is_italic;
        let script = script_at(i).map(|script| script.kind);

        let run_start = i;
        let mut run_words = Vec::new();
        while i < segments.len() && segments[i].is_bold == bold && segments[i].is_italic == italic {
            let script_at_segment = script_at(i);
            if script_at_segment.as_ref().map(|script| &script.kind) != script.as_ref() {
                break;
            }
            let kind = script
                .as_ref()
                .filter(|_| script_at_segment.is_some_and(|script| script.annotate))
                .cloned();
            run_words.extend(segments[i].text.split_whitespace().map(|word| (word, i, kind.clone())));
            i += 1;
        }

        if !text.is_empty() && !run_words.is_empty() {
            let prev_seg_idx = run_start - 1;
            let prev_seg = segments[prev_seg_idx];
            let next_seg = segments[run_start];
            let prev_last = prev_seg.text.split_whitespace().next_back().unwrap_or("");
            let next_first = next_seg.text.split_whitespace().next().unwrap_or("");

            let marks_of_one_base = are_stacked_marks(
                (script_at(prev_seg_idx), prev_seg, prev_last),
                (script_at(run_start), next_seg, next_first),
            );
            if !marks_of_one_base
                && annotated_segments_need_space(
                    prev_seg,
                    prev_last,
                    next_seg,
                    next_first,
                    native_scripts,
                    prev_seg_idx == 0,
                    SegmentRelation::SameLine,
                )
            {
                text.push(' ');
            }
        }

        let span_start = text.len();

        let mut script_span = None;
        for wi in 0..run_words.len() {
            let (word, seg_idx, script_kind) = &run_words[wi];
            let previous_end = text.len();
            if wi > 0 {
                let (prev, prev_seg_idx, _) = &run_words[wi - 1];
                if *prev_seg_idx == *seg_idx {
                    if needs_space_between(prev, word) {
                        text.push(' ');
                    }
                } else if annotated_segments_need_space(
                    segments[*prev_seg_idx],
                    prev,
                    segments[*seg_idx],
                    word,
                    native_scripts,
                    *prev_seg_idx == 0,
                    SegmentRelation::SameLine,
                ) {
                    text.push(' ');
                }
            }
            if let Some(kind) = script_kind {
                script_span.get_or_insert((text.len(), kind.clone()));
            } else {
                finish_script_span(&mut annotations, &mut script_span, previous_end);
            }
            if glyph_segment == Some(global_segment_offset + *seg_idx) && *word == "V" {
                glyph_offset = Some(text.len());
            }
            text.push_str(word);
            push_word_styles(&mut styles, word, text.len() - word.len(), segments[*seg_idx]);
        }

        let span_end = text.len();
        finish_script_span(&mut annotations, &mut script_span, span_end);

        if span_start < span_end {
            if bold {
                annotations.push(TextAnnotation {
                    start: span_start as u32,
                    end: span_end as u32,
                    kind: AnnotationKind::Bold,
                });
            }
            if italic {
                annotations.push(TextAnnotation {
                    start: span_start as u32,
                    end: span_end as u32,
                    kind: AnnotationKind::Italic,
                });
            }
        }
    }

    ExtractedLine {
        first_word: line_first_word_owned(segments),
        last_word: line_last_word_owned(segments),
        text,
        annotations,
        glyph_offset,
        first_key,
        last_key,
        styles,
    }
}

fn line_first_word_owned(segments: &[&crate::pdf::hierarchy::SegmentData]) -> Option<(String, usize)> {
    segments.iter().enumerate().find_map(|(index, segment)| {
        segment
            .text
            .split_whitespace()
            .next()
            .map(|word| (word.to_owned(), index))
    })
}

fn line_last_word_owned(segments: &[&crate::pdf::hierarchy::SegmentData]) -> Option<(String, usize)> {
    segments.iter().enumerate().rev().find_map(|(index, segment)| {
        segment
            .text
            .split_whitespace()
            .next_back()
            .map(|word| (word.to_owned(), index))
    })
}

fn line_run_keys_continue(previous: Option<&LineRunKey>, next: Option<&LineRunKey>) -> bool {
    matches!((previous, next), (Some(previous), Some(next))
        if previous.bold == next.bold && previous.italic == next.italic && previous.script == next.script)
}

fn merge_boundary_annotations(
    annotations: &mut Vec<TextAnnotation>,
    next: &[TextAnnotation],
    offset: usize,
    previous_end: usize,
    runs_continue: bool,
) {
    let mut shifted = Vec::with_capacity(next.len());
    for annotation in next {
        let start = annotation.start as usize + offset;
        let end = annotation.end as usize + offset;
        let mut merged = false;
        if runs_continue
            && annotation.start == 0
            && let Some(previous) = annotations
                .iter_mut()
                .find(|previous| previous.end as usize == previous_end && previous.kind == annotation.kind)
        {
            previous.end = end as u32;
            merged = true;
        }
        if !merged {
            shifted.push(TextAnnotation {
                start: start as u32,
                end: end as u32,
                kind: annotation.kind.clone(),
            });
        }
    }
    annotations.extend(shifted);
}

pub(super) fn extract_text_with_glyph_offset(
    para: &PdfParagraph,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
    glyph_segment: Option<usize>,
) -> ((String, Vec<TextAnnotation>), Option<usize>) {
    let walk = walk_paragraph(para, hyphen_witnesses, glyph_segment);
    ((walk.text, walk.annotations), walk.glyph_offset)
}

/// The text of one paragraph, its formatting annotations and, apart from them, its style annotations.
struct ParagraphWalk {
    text: String,
    annotations: Vec<TextAnnotation>,
    /// Colour and font annotations. Kept out of `annotations` so that no caller that tests
    /// `annotations` for emptiness, or rewrites text by them, sees a style.
    styles: Vec<TextAnnotation>,
    glyph_offset: Option<usize>,
    /// The places where a line marked as a hard end joins the next line with a space. A join that
    /// prints no space (a weld, a kept hyphen, a script that sets none) is no break.
    breaks: Vec<HardBreak>,
}

fn walk_paragraph(
    para: &PdfParagraph,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
    glyph_segment: Option<usize>,
) -> ParagraphWalk {
    if para.lines.iter().all(|line| line.segments.is_empty()) {
        return ParagraphWalk {
            text: String::new(),
            annotations: Vec::new(),
            styles: Vec::new(),
            glyph_offset: None,
            breaks: Vec::new(),
        };
    }

    let all_segments: Vec<&crate::pdf::hierarchy::SegmentData> =
        para.lines.iter().flat_map(|line| &line.segments).collect();
    let all_native_scripts: Vec<_> = para.lines.iter().flat_map(|line| line.valid_native_scripts()).collect();
    let scripts: Vec<Option<SegmentScript>> = (0..all_segments.len())
        .map(|index| {
            if is_full_size_after_bracket(&all_segments, index) {
                return None;
            }
            if let Some(owner) = all_native_scripts
                .iter()
                .find(|owner| owner.matches_script(all_segments[index]))
            {
                return owner.literal_prime_right().is_none().then_some(SegmentScript {
                    kind: AnnotationKind::Superscript,
                    annotate: true,
                });
            }
            segment_script(&all_segments, index)
        })
        .collect();

    let mut extracted_lines = Vec::with_capacity(para.lines.len());
    let mut global_offset = 0usize;
    for line in &para.lines {
        let line_length = line.segments.len();
        let line_segments = &all_segments[global_offset..global_offset + line_length];
        let line_scripts = &scripts[global_offset..global_offset + line_length];
        extracted_lines.push(extract_annotated_line(
            line_segments,
            line_scripts,
            &all_native_scripts,
            global_offset,
            glyph_segment,
        ));
        global_offset += line_length;
    }

    let mut text = String::new();
    let mut annotations = Vec::new();
    let mut style_annotations: Vec<TextAnnotation> = Vec::new();
    let mut glyph_offset = None;
    let mut previous_line_idx: Option<usize> = None;
    let mut breaks: Vec<HardBreak> = Vec::new();

    for (line_idx, extracted) in extracted_lines.iter().enumerate() {
        if extracted.text.is_empty() {
            continue;
        }
        let Some(prev_idx) = previous_line_idx else {
            text.push_str(&extracted.text);
            annotations.extend(extracted.annotations.iter().cloned());
            style_annotations.extend(extracted.styles.iter().cloned());
            glyph_offset = extracted.glyph_offset;
            previous_line_idx = Some(line_idx);
            continue;
        };

        let previous_line = &para.lines[prev_idx];
        let current_line = &para.lines[line_idx];
        let previous_extracted = &extracted_lines[prev_idx];
        let (previous_word, previous_seg_idx) = previous_extracted
            .last_word
            .as_ref()
            .expect("a non-empty line has a last word");
        let (next_word, next_seg_idx) = extracted
            .first_word
            .as_ref()
            .expect("a non-empty line has a first word");
        let previous_seg = &previous_line.segments[*previous_seg_idx];
        let next_seg = &current_line.segments[*next_seg_idx];

        let mut separator = "";
        let join = if super::pipeline::line_end_is_in_another_column(previous_line, current_line) {
            WrapHyphen::NotApplicable
        } else {
            classify_line_break_hyphen(previous_word, next_word, previous_seg, next_seg, hyphen_witnesses)
        };
        match join {
            WrapHyphen::Weld => {
                text.pop();
                clamp_annotations_to(&mut annotations, text.len());
                clamp_annotations_to(&mut style_annotations, text.len());
            }
            WrapHyphen::KeepHyphen => {}
            WrapHyphen::NotApplicable => {
                if annotated_segments_need_space(
                    previous_seg,
                    previous_word,
                    next_seg,
                    next_word,
                    &all_native_scripts,
                    *previous_seg_idx == 0,
                    SegmentRelation::LineBreak,
                ) {
                    separator = " ";
                }
            }
        }

        let previous_end = text.len();
        if separator == " " && previous_line.end == LineEnd::Hard {
            breaks.push(HardBreak {
                at: previous_end,
                line: prev_idx,
            });
        }
        let line_offset = previous_end + separator.len();
        let runs_continue = line_run_keys_continue(previous_extracted.last_key.as_ref(), extracted.first_key.as_ref());
        merge_boundary_annotations(
            &mut annotations,
            &extracted.annotations,
            line_offset,
            previous_end,
            runs_continue,
        );
        style_annotations.extend(extracted.styles.iter().map(|style| TextAnnotation {
            start: style.start + line_offset as u32,
            end: style.end + line_offset as u32,
            kind: style.kind.clone(),
        }));
        text.push_str(separator);
        text.push_str(&extracted.text);
        if let Some(offset) = extracted.glyph_offset {
            glyph_offset = Some(line_offset + offset);
        }
        previous_line_idx = Some(line_idx);
    }

    let glyph_offset = glyph_offset.filter(|&offset| text.as_bytes().get(offset) == Some(&b'V'));
    merge_adjacent_scripts(&text, &mut annotations);
    merge_adjacent_styles(&text, &mut style_annotations);
    ParagraphWalk {
        text,
        annotations,
        styles: style_annotations,
        glyph_offset,
        breaks,
    }
}

/// Join the runs of one script that Word sets as separate text runs.
///
/// Word raises the `−` and the `m` of `2^{−m}` in separate runs, with the minus upright and the
/// letter italic, so extraction writes two script annotations with a space between them. The
/// operator alone is refused (it holds no letter or digit) and the letter alone is refused (it
/// follows a space and has no base), while the joined run is one exponent. Only a run that holds
/// no letter or digit joins the same-kind run after it, with nothing but whitespace between them.
fn merge_adjacent_scripts(text: &str, annotations: &mut Vec<TextAnnotation>) {
    let is_script = |annotation: &TextAnnotation| {
        matches!(annotation.kind, AnnotationKind::Superscript | AnnotationKind::Subscript)
    };
    let mut indices: Vec<usize> = (0..annotations.len())
        .filter(|&index| is_script(&annotations[index]))
        .collect();
    if indices.len() < 2 {
        return;
    }
    indices.sort_by_key(|&index| annotations[index].start);
    // ~keep The first annotation of each joined run, with the end it now reaches.
    let mut runs: Vec<(usize, u32)> = Vec::with_capacity(indices.len());
    let mut joined = 0usize;
    for index in indices {
        let (script_start, script_end) = (annotations[index].start, annotations[index].end);
        match runs.last_mut() {
            Some((first, end))
                if annotations[*first].kind == annotations[index].kind
                    && *end <= script_start
                    && text[*end as usize..script_start as usize].trim().is_empty()
                    && !text[annotations[*first].start as usize..*end as usize]
                        .chars()
                        .any(char::is_alphanumeric) =>
            {
                *end = script_end;
                joined += 1;
            }
            _ => runs.push((index, script_end)),
        }
    }
    if joined == 0 {
        return;
    }
    for (first, end) in runs.iter().copied() {
        if let Some(annotation) = annotations.get_mut(first) {
            annotation.end = end;
        }
    }
    let kept: std::collections::HashSet<usize> = runs.into_iter().map(|(first, _)| first).collect();
    let mut index = 0usize;
    annotations.retain(|annotation| {
        let keep = !is_script(annotation) || kept.contains(&index);
        index += 1;
        keep
    });
}

fn clamp_annotations_to(annotations: &mut Vec<TextAnnotation>, len: usize) {
    let len = len as u32;
    annotations.retain_mut(|annotation| {
        annotation.start = annotation.start.min(len);
        annotation.end = annotation.end.min(len);
        annotation.start < annotation.end
    });
}

struct PlainLine {
    text: String,
    first_word: Option<(String, usize)>,
    last_word: Option<(String, usize)>,
}

/// Build the text of one line from its own segments (no markup). A suspended hyphen inside a line
/// stays literal because the hyphen rule is only asked at line joins.
fn plain_line_text(line: &PdfLine) -> PlainLine {
    let mut text = String::new();
    let mut previous: Option<(&str, usize)> = None;
    for (seg_idx, segment) in line.segments.iter().enumerate() {
        for word in segment.text.split_whitespace() {
            if let Some((previous_word, previous_seg_idx)) = previous {
                let insert_space = if previous_seg_idx == seg_idx {
                    needs_space_between(previous_word, word)
                } else {
                    same_line_segments_need_space(&line.segments[previous_seg_idx], previous_word, segment, word)
                };
                if insert_space {
                    text.push(' ');
                }
            }
            text.push_str(word);
            previous = Some((word, seg_idx));
        }
    }
    PlainLine {
        first_word: line_first_word(line),
        last_word: line_last_word(line),
        text,
    }
}

/// The text of `paragraph` without markup.
pub(super) fn plain_paragraph_text(
    paragraph: &PdfParagraph,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> String {
    if paragraph.lines.is_empty() {
        paragraph.text.clone()
    } else {
        join_line_texts_plain(&paragraph.lines, hyphen_witnesses)
    }
}

/// Join the texts of the lines of one paragraph into a single plain string (no markup).
///
/// Each line is built from its own segments first; this pass reads only the last word of the
/// previous line and the first word of the next.
fn join_line_texts_plain(
    lines: &[super::types::PdfLine],
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> String {
    if lines.is_empty() {
        return String::new();
    }

    let built: Vec<PlainLine> = lines.iter().map(plain_line_text).collect();
    let mut result = String::new();
    let mut previous_line_idx: Option<usize> = None;

    for (line_idx, line) in built.iter().enumerate() {
        if line.text.is_empty() {
            continue;
        }
        let Some(previous_idx) = previous_line_idx else {
            result.push_str(&line.text);
            previous_line_idx = Some(line_idx);
            continue;
        };
        let previous_built = &built[previous_idx];
        let previous_word = previous_built
            .last_word
            .as_ref()
            .expect("a non-empty line has a last word");
        let next_word = line.first_word.as_ref().expect("a non-empty line has a first word");
        let previous_segment = &lines[previous_idx].segments[previous_word.1];
        let next_segment = &lines[line_idx].segments[next_word.1];

        let join = if super::pipeline::line_end_is_in_another_column(&lines[previous_idx], &lines[line_idx]) {
            WrapHyphen::NotApplicable
        } else {
            classify_line_break_hyphen(
                &previous_word.0,
                &next_word.0,
                previous_segment,
                next_segment,
                hyphen_witnesses,
            )
        };
        match join {
            WrapHyphen::Weld => {
                result.pop();
            }
            WrapHyphen::KeepHyphen => {}
            WrapHyphen::NotApplicable => {
                if segments_need_space_at_line_break(previous_segment, &previous_word.0, next_segment, &next_word.0) {
                    result.push(' ');
                }
            }
        }
        result.push_str(&line.text);
        previous_line_idx = Some(line_idx);
    }
    result
}

/// How the hyphen ending `prev` joins to `next`, by the shared [`classify_wrap`] policy.
///
/// Asked only at a real line join; pieces of one line never reach this rule, so a suspended hyphen
/// mid-line ("onderhouds- en") stays literal wherever its segments sit. Paragraph grouping can
/// split two style runs of one visual line into separate line records and the paragraph merge
/// reunites them; those same-baseline joins keep a literal word hyphen only when the runs abut,
/// so a visible gap or column break still gets normal spacing and paragraph splitting. A soft
/// hyphen is not literal text and still falls through to `classify_wrap`.
fn classify_line_break_hyphen(
    prev: &str,
    next: &str,
    previous_segment: &crate::pdf::hierarchy::SegmentData,
    next_segment: &crate::pdf::hierarchy::SegmentData,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> WrapHyphen {
    let Some(hyphen) = prev
        .chars()
        .next_back()
        .filter(|&character| super::pipeline::is_wrap_hyphen(character))
    else {
        return WrapHyphen::NotApplicable;
    };
    if !crosses_visual_line_break(previous_segment, next_segment) && super::pipeline::is_word_hyphen(hyphen) {
        let explicit_space =
            previous_segment.text.ends_with(char::is_whitespace) || next_segment.text.starts_with(char::is_whitespace);
        return if !explicit_space
            && previous_segment.has_same_rotation(next_segment)
            && same_line_segments_are_adjacent(previous_segment, next_segment)
        {
            WrapHyphen::KeepHyphen
        } else {
            WrapHyphen::NotApplicable
        };
    }
    classify_wrap(prev, next, hyphen_witnesses)
}

fn mergeable_line_paragraph(paragraph: &PdfParagraph) -> bool {
    paragraph.text.is_empty()
        && paragraph.heading_level.is_none()
        && !paragraph.is_list_item
        && !paragraph.is_code_block
        && !paragraph.is_formula
        && !paragraph.is_page_furniture
        && paragraph.caption_for.is_none()
        && paragraph.layout_class.is_none()
        && paragraph.layout_region_path.is_none()
        && paragraph.ocr_source_spans.is_empty()
}

/// How far, as a multiple of the boundary segment's font size, a neighbouring run on the same
/// line may sit apart and still belong to the boundary segment's column band when no page
/// corridor is available.
const COLUMN_BAND_SEGMENT_GAP_FONT_FACTOR: f32 = 0.5;

/// Which column of the page corridor `segment` occupies: `Some(false)` left of it, `Some(true)`
/// right of it, and `None` when it overlaps the gutter or has no advance extent.
fn segment_column_side(segment: &crate::pdf::hierarchy::SegmentData, corridor: (f32, f32)) -> Option<bool> {
    let (left, right) = segment.upright_advance_extent();
    if !(left.is_finite() && right.is_finite() && right > left) {
        return None;
    }
    if right <= corridor.0 {
        Some(false)
    } else if left >= corridor.1 {
        Some(true)
    } else {
        None
    }
}

/// The horizontal extent of `line`'s column band containing `anchor`: every segment on the same
/// side of the page corridor when there is one, otherwise the horizontally connected cluster of
/// segments around `anchor`. Clamping to this band keeps a line that holds two columns from
/// making every column overlap its full width. `None` when no positioned extent is available.
fn line_column_band(
    line: &PdfLine,
    anchor: &crate::pdf::hierarchy::SegmentData,
    column_corridor: Option<(f32, f32)>,
) -> Option<(f32, f32)> {
    let extents: Vec<((f32, f32), Option<bool>)> = line
        .segments
        .iter()
        .filter_map(|segment| {
            let (left, right) = segment.upright_advance_extent();
            (left.is_finite() && right.is_finite() && right > left).then(|| {
                let side = column_corridor.and_then(|corridor| segment_column_side(segment, corridor));
                ((left, right), side)
            })
        })
        .collect();
    if extents.is_empty() {
        return None;
    }
    if let Some(side) = column_corridor.and_then(|corridor| segment_column_side(anchor, corridor))
        && let Some(side_extent) = extents
            .iter()
            .filter(|(_, segment_side)| *segment_side == Some(side))
            .map(|(extent, _)| *extent)
            .reduce(|(left, right), (next_left, next_right)| (left.min(next_left), right.max(next_right)))
    {
        return Some(side_extent);
    }

    let (anchor_left, anchor_right) = anchor.upright_advance_extent();
    if !(anchor_left.is_finite() && anchor_right.is_finite() && anchor_right > anchor_left) {
        return None;
    }
    let font_size = anchor.font_size;
    let font_size = if font_size.is_finite() && font_size > 0.0 {
        font_size
    } else {
        1.0
    };
    let max_gap = font_size * COLUMN_BAND_SEGMENT_GAP_FONT_FACTOR;
    let (mut left, mut right) = (anchor_left, anchor_right);
    loop {
        let mut expanded = false;
        for &((segment_left, segment_right), _) in &extents {
            if segment_left <= right + max_gap && segment_right >= left - max_gap {
                let next_left = left.min(segment_left);
                let next_right = right.max(segment_right);
                if next_left != left || next_right != right {
                    left = next_left;
                    right = next_right;
                    expanded = true;
                }
            }
        }
        if !expanded {
            break;
        }
    }
    Some((left, right))
}

/// Maximum baseline difference, in points, within which two segments count as sharing a column
/// line boundary when checking the cross-column word break between the foot of the left column
/// and the head of the right column.
const COLUMN_BREAK_BASELINE_TOLERANCE: f32 = 0.5;

/// One column side for an upright text line, from its segments: `Some(false)` left,
/// `Some(true)` right, and `None` when the line has no positioned text, crosses the corridor,
/// or holds segments on both sides.
fn line_column_side(
    line: &PdfLine,
    side_of: impl Fn(&crate::pdf::hierarchy::SegmentData) -> Option<bool>,
) -> Option<bool> {
    let mut side: Option<bool> = None;
    for segment in &line.segments {
        if segment.text.trim().is_empty() || !segment.is_unrotated() {
            continue;
        }
        let segment_side = side_of(segment)?;
        if side.is_some_and(|known| known != segment_side) {
            return None;
        }
        side = Some(segment_side);
    }
    side
}

/// Lowest left-column baseline and highest right-column baseline across the page's upright body
/// lines, classified by `side_of` (`Some(false)` left, `Some(true)` right).
///
/// The baseline is the line's canonical `baseline_y`, so a raised superscript or lowered
/// subscript segment on the top-right or bottom-left line does not move the column boundary.
fn column_baseline_extremes(
    paragraphs: &[PdfParagraph],
    side_of: impl Fn(&crate::pdf::hierarchy::SegmentData) -> Option<bool>,
) -> (Option<f32>, Option<f32>) {
    let mut left_bottom: Option<f32> = None;
    let mut right_top: Option<f32> = None;
    for line in paragraphs
        .iter()
        .filter(|paragraph| !paragraph.is_page_furniture)
        .flat_map(|paragraph| paragraph.lines.iter())
    {
        let Some(side) = line_column_side(line, &side_of) else {
            continue;
        };
        let baseline = line.baseline_y.filter(|baseline| baseline.is_finite()).or_else(|| {
            line.segments
                .iter()
                .filter(|segment| !segment.text.trim().is_empty() && segment.is_unrotated())
                .map(crate::pdf::hierarchy::SegmentData::upright_baseline)
                .find(|baseline| baseline.is_finite())
        });
        let Some(baseline) = baseline else {
            continue;
        };
        match side {
            false => left_bottom = Some(left_bottom.map_or(baseline, |low| low.min(baseline))),
            true => right_top = Some(right_top.map_or(baseline, |high| high.max(baseline))),
        }
    }
    (left_bottom, right_top)
}

/// Whether a hyphen join crosses from the last line of the left column to the first line of the
/// right column. That single transition is a real wrapped word across the column break; every
/// other pair on opposite sides of the page corridor stays apart (#4767, #4810).
fn column_break_wrap_joins(
    previous_seg: &crate::pdf::hierarchy::SegmentData,
    next_seg: &crate::pdf::hierarchy::SegmentData,
    column_corridor: Option<(f32, f32)>,
    page_paragraphs: &[PdfParagraph],
) -> bool {
    if !previous_seg.has_same_rotation(next_seg)
        || !previous_seg.is_unrotated()
        || !crosses_visual_line_break(previous_seg, next_seg)
    {
        return false;
    }
    let (previous_left, previous_right) = previous_seg.upright_advance_extent();
    let (next_left, next_right) = next_seg.upright_advance_extent();
    if !(previous_left.is_finite()
        && previous_right.is_finite()
        && previous_right > previous_left
        && next_left.is_finite()
        && next_right.is_finite()
        && next_right > next_left)
    {
        return false;
    }
    let (left_bottom, right_top) = if let Some(corridor) = column_corridor {
        if segment_column_side(previous_seg, corridor) != Some(false)
            || segment_column_side(next_seg, corridor) != Some(true)
        {
            return false;
        }
        column_baseline_extremes(page_paragraphs, |segment| segment_column_side(segment, corridor))
    } else {
        if previous_right > next_left {
            return false;
        }
        let split = (previous_right + next_left) * 0.5;
        column_baseline_extremes(page_paragraphs, |segment| {
            let (left, right) = segment.upright_advance_extent();
            if !(left.is_finite() && right.is_finite() && right > left) {
                return None;
            }
            if right <= split {
                Some(false)
            } else if left >= split {
                Some(true)
            } else {
                None
            }
        })
    };
    let (Some(left_bottom), Some(right_top)) = (left_bottom, right_top) else {
        return false;
    };
    let previous_baseline = previous_seg.upright_baseline();
    let next_baseline = next_seg.upright_baseline();
    previous_baseline.is_finite()
        && next_baseline.is_finite()
        && (previous_baseline - left_bottom).abs() <= COLUMN_BREAK_BASELINE_TOLERANCE
        && (right_top - next_baseline).abs() <= COLUMN_BREAK_BASELINE_TOLERANCE
}

/// Whether `next_seg` continues `previous_seg` in the same column, so the two paragraph lines
/// may be joined when their words need no space between them. Geometry-less segments keep the
/// text-only decision used by callers with synthetic positions.
fn lines_join_in_same_column(
    previous_line: &PdfLine,
    previous_seg: &crate::pdf::hierarchy::SegmentData,
    next_line: &PdfLine,
    next_seg: &crate::pdf::hierarchy::SegmentData,
    column_corridor: Option<(f32, f32)>,
    page_paragraphs: &[PdfParagraph],
) -> bool {
    if let Some(corridor) = column_corridor
        && let (Some(previous_side), Some(next_side)) = (
            segment_column_side(previous_seg, corridor),
            segment_column_side(next_seg, corridor),
        )
        && previous_side != next_side
    {
        return column_break_wrap_joins(previous_seg, next_seg, Some(corridor), page_paragraphs);
    }
    if column_corridor.is_none() && column_break_wrap_joins(previous_seg, next_seg, None, page_paragraphs) {
        return true;
    }
    let same_visual_line =
        previous_seg.has_same_rotation(next_seg) && !crosses_visual_line_break(previous_seg, next_seg);
    if same_visual_line {
        return same_line_segments_abut(previous_seg, next_seg);
    }
    let (Some((previous_left, previous_right)), Some((next_left, next_right))) = (
        line_column_band(previous_line, previous_seg, column_corridor),
        line_column_band(next_line, next_seg, column_corridor),
    ) else {
        return true;
    };
    previous_left.max(next_left) < previous_right.min(next_right)
}

fn paragraphs_join_without_space(
    previous: &PdfParagraph,
    next: &PdfParagraph,
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
    column_corridor: Option<(f32, f32)>,
    page_paragraphs: &[PdfParagraph],
) -> bool {
    if !mergeable_line_paragraph(previous) || !mergeable_line_paragraph(next) {
        return false;
    }
    let Some(previous_line) = previous.lines.iter().rev().find(|line| line_first_word(line).is_some()) else {
        return false;
    };
    let Some(next_line) = next.lines.iter().find(|line| line_first_word(line).is_some()) else {
        return false;
    };
    let Some((previous_word, previous_seg_idx)) = line_last_word(previous_line) else {
        return false;
    };
    let Some((next_word, next_seg_idx)) = line_first_word(next_line) else {
        return false;
    };
    let previous_seg = &previous_line.segments[previous_seg_idx];
    let next_seg = &next_line.segments[next_seg_idx];
    let joins = match classify_line_break_hyphen(&previous_word, &next_word, previous_seg, next_seg, hyphen_witnesses) {
        WrapHyphen::Weld | WrapHyphen::KeepHyphen => true,
        WrapHyphen::NotApplicable => {
            let native_scripts: Vec<_> = previous_line
                .valid_native_scripts()
                .into_iter()
                .chain(next_line.valid_native_scripts())
                .collect();
            !annotated_segments_need_space(
                previous_seg,
                &previous_word,
                next_seg,
                &next_word,
                &native_scripts,
                previous_seg_idx == 0,
                SegmentRelation::LineBreak,
            )
        }
    };
    joins
        && lines_join_in_same_column(
            previous_line,
            previous_seg,
            next_line,
            next_seg,
            column_corridor,
            page_paragraphs,
        )
}

/// Keep the words of a page unchanged when a paragraph break falls between two lines that join
/// with no space (a welded hyphen, a kept compound hyphen, or two Han/kana characters). Such a
/// line boundary is a wrapped continuation of the same line flow, so the pieces stay in one
/// paragraph rather than splitting one word or unspaced script across two elements.
fn merge_split_line_paragraphs<'a>(
    paragraphs: &'a [PdfParagraph],
    hyphen_witnesses: &super::pipeline::HyphenWitnesses,
) -> Cow<'a, [PdfParagraph]> {
    let column_corridor = super::pipeline::page_column_corridor_segments(
        paragraphs
            .iter()
            .flat_map(|paragraph| paragraph.lines.iter())
            .flat_map(|line| line.segments.iter()),
    );
    if !paragraphs
        .windows(2)
        .any(|pair| paragraphs_join_without_space(&pair[0], &pair[1], hyphen_witnesses, column_corridor, paragraphs))
    {
        return Cow::Borrowed(paragraphs);
    }
    let mut merged: Vec<PdfParagraph> = Vec::with_capacity(paragraphs.len());
    for paragraph in paragraphs {
        if let Some(previous) = merged.last_mut()
            && paragraphs_join_without_space(previous, paragraph, hyphen_witnesses, column_corridor, paragraphs)
        {
            previous.lines.extend(paragraph.lines.iter().cloned());
            previous.block_bbox = previous.block_bbox.zip(paragraph.block_bbox).map(|(left, right)| {
                (
                    left.0.min(right.0),
                    left.1.min(right.1),
                    left.2.max(right.2),
                    left.3.max(right.3),
                )
            });
            previous.dominant_font_size = previous.dominant_font_size.max(paragraph.dominant_font_size);
            previous.word_count = PdfParagraph::compute_word_count("", &previous.lines);
            continue;
        }
        merged.push(paragraph.clone());
    }
    Cow::Owned(merged)
}

/// Collapse runs of 2+ spaces inside a line while preserving leading indentation.
fn collapse_inner_spaces(line: &str) -> Cow<'_, str> {
    let leading = line.len() - line.trim_start_matches(' ').len();
    let prefix = &line[..leading];
    let rest = &line[leading..];
    if !rest.contains("  ") {
        return Cow::Borrowed(line);
    }
    let mut result = String::with_capacity(line.len());
    result.push_str(prefix);
    let mut prev_space = false;
    for ch in rest.chars() {
        if ch == ' ' {
            if !prev_space {
                result.push(ch);
            }
            prev_space = true;
        } else {
            prev_space = false;
            result.push(ch);
        }
    }
    Cow::Owned(result)
}

/// True when a list-item paragraph carries a numbered marker ("1." / "3)").
///
/// Determines both the item's `ordered` flag and the ordered-ness of the list
/// container opened for a run of items, so numbered lists render as "1." /
/// "2." instead of degrading to bullets.
fn list_item_is_ordered(para: &PdfParagraph) -> bool {
    let first_line_text;
    let text = if !para.text.is_empty() {
        para.text.as_str()
    } else {
        first_line_text = para
            .lines
            .first()
            .and_then(|l| l.segments.first())
            .map(|s| s.text.clone())
            .unwrap_or_default();
        first_line_text.as_str()
    };
    super::list_marker::parse_ordered_list_marker(text).is_some()
}

/// Strip a bullet/number prefix and return the clean suffix plus its byte offset.
fn normalize_list_text(text: &str) -> (&str, usize) {
    if let Some(marker) = super::list_marker::parse_ordered_list_marker(text) {
        let normalized = &text[marker.content_start..];
        return (normalized, marker.content_start);
    }
    let trimmed = text.trim_start();
    let mut normalized = trimmed;
    for &ch in super::list_marker::BULLET_GLYPHS {
        if trimmed.starts_with(ch) {
            normalized = trimmed[ch.len_utf8()..].trim_start();
            return (normalized, text.len() - normalized.len());
        }
    }
    if let Some(stripped) = trimmed.strip_prefix("* ") {
        normalized = stripped.trim_start();
        return (normalized, text.len() - normalized.len());
    }
    // U+2010/U+2011 are still unmapped here (`pipeline::finalize_element_hyphens`) and
    // bullet like `-`.
    if let Some(stripped) = trimmed
        .strip_prefix(super::pipeline::is_word_hyphen)
        .and_then(|rest| rest.strip_prefix(' '))
    {
        normalized = stripped;
        return (normalized, text.len() - normalized.len());
    }
    // Dashes only: the bullet glyphs this list used to also carry now come from
    // `list_marker::BULLET_GLYPHS`, handled by the loop above. ~keep
    const DASH_BULLETS: &[char] = &['–', '—', '−', '‒', '―'];
    for &ch in DASH_BULLETS {
        if trimmed.starts_with(ch) {
            normalized = trimmed[ch.len_utf8()..].trim_start();
            return (normalized, text.len() - normalized.len());
        }
    }
    let bytes = trimmed.as_bytes();
    let digit_end = bytes.iter().position(|&b| !b.is_ascii_digit()).unwrap_or(0);
    if digit_end > 0 && digit_end < bytes.len() {
        let suffix = bytes[digit_end];
        if suffix == b'.' || suffix == b')' {
            let after = &trimmed[digit_end + 1..];
            normalized = after.trim_start();
            return (normalized, text.len() - normalized.len());
        }
    }
    (normalized, text.len() - normalized.len())
}

fn shift_annotations_after_prefix_removal(
    annotations: Vec<TextAnnotation>,
    removed_prefix_len: usize,
    normalized_len: usize,
) -> Vec<TextAnnotation> {
    let removed_prefix_len = removed_prefix_len.min(u32::MAX as usize) as u32;
    let normalized_len = normalized_len.min(u32::MAX as usize) as u32;
    annotations
        .into_iter()
        .filter_map(|mut annotation| {
            annotation.start = annotation.start.saturating_sub(removed_prefix_len).min(normalized_len);
            annotation.end = annotation.end.saturating_sub(removed_prefix_len).min(normalized_len);
            (annotation.start < annotation.end).then_some(annotation)
        })
        .collect()
}

/// Guess whether page furniture is a header or footer based on vertical position.
fn guess_furniture_layer(para: &PdfParagraph) -> ContentLayer {
    match para.layout_class {
        Some(LayoutHintClass::PageHeader) => ContentLayer::Header,
        Some(LayoutHintClass::PageFooter) => ContentLayer::Footer,
        Some(LayoutHintClass::Footnote) => ContentLayer::Footnote,
        _ => {
            if let Some(first_line) = para.lines.first() {
                if first_line.baseline_or_zero() > 700.0 {
                    ContentLayer::Header
                } else if first_line.baseline_or_zero() < 100.0 {
                    ContentLayer::Footer
                } else {
                    ContentLayer::Header
                }
            } else {
                ContentLayer::Header
            }
        }
    }
}

#[cfg(test)]
mod tests {
    mod ocr_table_lines;

    use crate::pdf::hierarchy::SegmentData;

    use super::super::types::PdfLine;
    use super::*;

    /// NIST SP 811 p. 7 wraps item (3) before `billion` behind a checkbox glyph, and item (5)
    /// before `recognized`; a chart label (`o 8`) or a numbered row (`100 - a 2`) is not a
    /// continuation.
    #[test]
    fn a_wrapped_remainder_opens_with_a_lowercase_word_or_a_value() {
        assert!(starts_a_continuation("\u{fffe} billion, and part per trillion"));
        assert!(starts_a_continuation("recognized that the symbol % represents"));
        assert!(!starts_a_continuation("o 8, Balance/wake"));
        assert!(!starts_a_continuation("100 - a 2, Pressure/wake"));
        assert!(!starts_a_continuation("\u{2610} 100 - a 2, Pressure/wake"));
        assert!(starts_a_continuation(
            "\u{2610} recognized that the symbol % represents"
        ));
        assert!(starts_a_continuation("4.3 × 10–9 l, 7 ps/s"));
        assert!(starts_a_continuation("m<sup>3</sup>, or kilogram per meter"));
        assert!(starts_a_continuation("m3, or kilogram per meter"));
        assert!(ends_a_sentence("part per million."));
        assert!(!ends_a_sentence("part per million, part per"));
    }

    #[test]
    fn should_keep_measured_small_cap_baseline_drift_out_of_script_annotations() {
        let base = SegmentData {
            x: 180.9708,
            y: 133.32146,
            width: 11.3532715,
            height: 9.9626,
            font_size: 9.9626,
            baseline_y: 133.32146,
            ..plain_segment("RO")
        };
        let small_caps = SegmentData {
            x: 192.32407,
            y: 133.312,
            width: 29.888138,
            font_size: 7.9701,
            baseline_y: 133.312,
            ..base.clone()
        };
        let mut para = make_paragraph_at("", None, base.baseline_y);
        para.lines[0].segments = vec![
            base,
            SegmentData {
                text: " TWO R D".to_string(),
                ..small_caps
            },
        ];
        let (text, annotations) = extract_text_and_annotations(&para, &Default::default());
        assert_eq!(text, "RO TWO R D");
        assert!(
            annotations.is_empty(),
            "the measured small-cap drift must not create a script annotation"
        );
    }

    #[test]
    fn should_keep_shallow_genuine_script_annotations_and_byte_offsets() {
        for (baseline, kind) in [
            (699.3, AnnotationKind::Subscript),
            (699.75, AnnotationKind::Subscript),
            (700.25, AnnotationKind::Superscript),
            (700.7, AnnotationKind::Superscript),
        ] {
            let base = SegmentData {
                width: 12.0,
                font_size: 11.59,
                ..plain_segment("éX")
            };
            let script = SegmentData {
                x: 12.0,
                y: baseline,
                width: 4.0,
                height: 8.0,
                font_size: 8.0,
                baseline_y: baseline,
                ..plain_segment("L")
            };
            let mut para = make_paragraph("", None);
            para.lines[0].segments = vec![base, script];
            let (text, annotations) = extract_text_and_annotations(&para, &Default::default());
            assert_eq!(text, "éXL");
            assert_eq!(annotations, vec![TextAnnotation { start: 3, end: 4, kind }]);
        }
    }

    #[test]
    fn should_annotate_only_the_genuine_words_in_a_mixed_legacy_script_run() {
        let base = SegmentData {
            width: 12.0,
            ..plain_segment("éX")
        };
        let small_caps = SegmentData {
            x: 12.0,
            width: 1.0,
            font_size: 8.0,
            baseline_y: 699.99,
            ..plain_segment(" C")
        };
        let first_script = SegmentData {
            x: 13.0,
            width: 1.0,
            height: 8.0,
            font_size: 8.0,
            baseline_y: 699.75,
            ..plain_segment("é")
        };
        let second_script = SegmentData {
            x: 14.0,
            text: "2".to_string(),
            ..first_script.clone()
        };
        let mut para = make_paragraph("", None);
        para.lines[0].segments = vec![base, small_caps, first_script, second_script];
        let segments: Vec<_> = para.lines[0].segments.iter().collect();
        assert!(
            (1..segments.len()).all(|index| segment_script_kind(&segments, index) == Some(AnnotationKind::Subscript))
        );

        let (text, annotations) = extract_text_and_annotations(&para, &Default::default());
        assert_eq!(text, "éX Cé2");
        assert_eq!(
            annotations,
            vec![TextAnnotation {
                start: 5,
                end: 8,
                kind: AnnotationKind::Subscript,
            }],
            "only the two genuine script words belong in the coalesced annotation"
        );
    }

    #[test]
    fn annotated_number_uses_its_gap_only_at_the_start_of_a_paragraph() {
        let number = SegmentData {
            x: 25.0,
            width: 4.0,
            height: 6.0,
            font_size: 6.0,
            baseline_y: 702.5,
            is_bold: true,
            ..plain_segment("5")
        };
        let body = SegmentData {
            x: 31.0,
            width: 95.0,
            font_size: 10.0,
            is_bold: true,
            ..plain_segment("survey that followed")
        };
        let prefix = SegmentData {
            text: "Earlier ".to_owned(),
            x: 0.0,
            width: 24.0,
            ..number.clone()
        };
        for (segments, expected) in [
            (vec![number.clone(), body.clone()], "5 survey that followed"),
            (vec![prefix, number, body], "Earlier 5survey that followed"),
        ] {
            let mut paragraph = make_paragraph("", None);
            paragraph.lines[0].segments = segments;
            let (text, annotations) = extract_text_and_annotations(&paragraph, &Default::default());
            assert_eq!(text, expected);
            assert_eq!(
                annotations,
                [TextAnnotation {
                    start: 0,
                    end: expected.len() as u32,
                    kind: AnnotationKind::Bold
                }]
            );
        }
    }

    #[test]
    fn should_preserve_script_byte_offsets_with_overlapping_bold_and_italic() {
        let mut para = make_paragraph("", None);
        let mut base = plain_segment("é10");
        base.width = 18.0;
        base.is_bold = true;
        base.is_italic = true;
        let script = SegmentData {
            text: "12".to_string(),
            x: 18.0,
            y: 703.0,
            width: 9.0,
            height: 8.0,
            font_size: 8.0,
            baseline_y: 703.0,
            ..base.clone()
        };
        let suffix = SegmentData {
            text: "/l".to_string(),
            x: 27.0,
            width: 6.0,
            ..base.clone()
        };
        para.lines[0].segments = vec![base, script, suffix];
        let (text, annotations) = extract_text_and_annotations(&para, &Default::default());
        assert_eq!(text, "é1012/l");
        let scripts: Vec<_> = annotations
            .iter()
            .filter(|a| a.kind == AnnotationKind::Superscript)
            .collect();
        assert_eq!(scripts.len(), 1);
        assert_eq!((scripts[0].start, scripts[0].end), (4, 6));
        assert_eq!(&text[scripts[0].start as usize..scripts[0].end as usize], "12");
        for kind in [AnnotationKind::Bold, AnnotationKind::Italic] {
            assert!(annotations.iter().any(|a| a.start == 4 && a.end == 6 && a.kind == kind));
        }
    }

    #[test]
    fn should_join_script_style_changes_without_erasing_explicit_spaces() {
        for (bold, italic) in [(true, false), (false, true)] {
            for explicit_space in [false, true] {
                let mut para = make_paragraph("", None);
                let base = SegmentData {
                    width: 8.0,
                    is_bold: bold,
                    is_italic: italic,
                    ..plain_segment("H")
                };
                let script = SegmentData {
                    x: 8.0,
                    y: 698.0,
                    baseline_y: 698.0,
                    font_size: 8.0,
                    height: 8.0,
                    width: 4.0,
                    ..plain_segment("2")
                };
                let suffix = SegmentData {
                    x: 12.0,
                    width: 8.0,
                    text: if explicit_space { " O" } else { "O" }.to_string(),
                    ..base.clone()
                };
                para.lines[0].segments = vec![base, script, suffix];
                let (text, annotations) = extract_text_and_annotations(&para, &Default::default());
                assert_eq!(text, if explicit_space { "H2 O" } else { "H2O" });
                let scripts: Vec<_> = annotations
                    .iter()
                    .filter(|a| a.kind == AnnotationKind::Subscript)
                    .collect();
                assert_eq!(scripts.len(), 1);
                assert_eq!((scripts[0].start, scripts[0].end), (1, 2));
            }
        }
    }

    fn plain_segment(text: &str) -> SegmentData {
        SegmentData {
            vertical_writing: false,
            text: text.to_string(),
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 12.0,
            font_size: 12.0,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            baseline_y: 700.0,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            inferred_space_offsets: Vec::new(),
            text_style: None,
        }
    }

    #[test]
    fn raised_and_lowered_marks_of_one_base_touch() {
        let run = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32| SegmentData {
            text: text.to_string(),
            x,
            y: baseline_y,
            width,
            height: font_size,
            font_size,
            baseline_y,
            ..plain_segment("")
        };
        let line = |raised: &str, lowered: &str| {
            let base = run("x", 100.0, 6.0, 10.0, 700.0);
            let upper = run(raised, 106.0, 4.0, 7.0, 703.4);
            let lower = run(lowered, 106.0, 2.8, 7.0, 698.5);
            let segments = [&base, &upper, &lower];
            let scripts: Vec<_> = (0..segments.len())
                .map(|index| segment_script(&segments, index))
                .collect();
            let extracted = extract_annotated_line(&segments, &scripts, &[], 0, None);
            let marks: Vec<_> = extracted
                .annotations
                .into_iter()
                .map(|annotation| (annotation.start, annotation.end, annotation.kind))
                .collect();
            (extracted.text, marks)
        };

        assert_eq!(
            line("2", "i"),
            (
                "x2i".to_string(),
                vec![(1, 2, AnnotationKind::Superscript), (2, 3, AnnotationKind::Subscript)]
            )
        );
        assert_eq!(line("1", "2").0, "x1 2");
    }

    #[test]
    fn annotated_full_word_over_a_larger_label_gets_a_space() {
        let label = SegmentData {
            text: "6502".to_string(),
            x: 101.88,
            y: 545.87,
            width: 19.17,
            height: 9.59,
            font_size: 9.59,
            baseline_y: 545.87,
            ..plain_segment("")
        };
        let word = SegmentData {
            text: "SALLY".to_string(),
            x: 113.38,
            y: 543.32,
            width: 8.14,
            height: 2.53,
            font_size: 2.53,
            baseline_y: 543.32,
            ..plain_segment("")
        };
        assert!(
            annotated_segments_need_space(&label, "6502", &word, "SALLY", &[], false, SegmentRelation::SameLine),
            "a full word over a larger label is not a script run and keeps its space"
        );
    }

    #[test]
    fn annotated_word_over_a_run_of_its_own_size_is_a_label_only_past_one_glyph_or_off_the_baseline() {
        let run = |text: &str, x: f32, width: f32, baseline_y: f32| SegmentData {
            text: text.to_string(),
            x,
            y: baseline_y,
            width,
            height: 12.0,
            font_size: 12.0,
            baseline_y,
            ..plain_segment("")
        };
        let joined = |first: &str, width: f32, second: &str, x: f32, baseline: f32| {
            let prev = run(first, 100.0, width, 700.0);
            let next = run(second, x, 40.0, baseline);
            !annotated_segments_need_space(&prev, first, &next, second, &[], false, SegmentRelation::SameLine)
        };
        assert!(joined("Fro", 21.36, "\u{a8}hlich", 118.36, 700.0));
        assert!(joined("\u{a7}", 6.67, "Department", 104.67, 700.0));
        assert!(!joined("6502", 30.0, "SALLY", 105.0, 700.0));
        assert!(!joined("6502", 30.0, "SALLY", 127.0, 697.0));
        assert!(joined("S\u{b4}", 10.0, "anchez", 107.0, 700.0));
        assert!(joined("\u{2c6}", 4.0, "Etre", 101.0, 700.0));
        assert!(joined("https\u{200b}", 30.0, "publication", 127.0, 700.0));
        assert!(!joined("Martinez", 40.0, "Sales", 137.0, 700.0));
    }

    #[test]
    fn annotated_vertical_label_is_not_a_script_of_horizontal_text() {
        let horizontal = SegmentData {
            text: "OS-5 Session layer".to_string(),
            x: 403.43,
            y: 574.45,
            width: 63.84,
            height: 9.0,
            font_size: 9.0,
            baseline_y: 574.45,
            ..plain_segment("")
        };
        let vertical = SegmentData {
            text: "本中".to_string(),
            x: 452.29,
            y: 571.04,
            width: 6.95,
            height: 6.95,
            font_size: 6.95,
            baseline_y: 571.04,
            vertical_writing: true,
            ..plain_segment("")
        };
        assert!(
            annotated_segments_need_space(
                &horizontal,
                "layer",
                &vertical,
                "本中",
                &[],
                false,
                SegmentRelation::LineBreak,
            ),
            "a vertical-writing label is not a script of the horizontal line beside it"
        );
    }

    #[test]
    fn discarded_ocr_heading_cannot_pass_receipts_to_an_enclosing_equal_text_node() {
        use crate::types::internal::{InternalElement, OcrSourceSpan};
        let owner = InternalElement::text(ElementKind::Paragraph, "POP WAcES:", 0);
        let spans: [OcrSourceSpan; 2] = std::array::from_fn(|index| {
            let (range, expected, replacement) = if index == 0 {
                (0..3, "POP", "PDP")
            } else {
                (4..10, "WAcES:", "IMAGES")
            };
            OcrSourceSpan {
                owner: owner.id.clone(),
                occurrence: index,
                replacement: Some((expected.to_owned(), replacement.to_owned(), 2)),
                insertion: None,
                panel_order: None,
                source: range.clone(),
                destination: range.start,
            }
        });
        let mut retained = make_paragraph_in_box("— POP WAcES:", 700., 0., 100.);
        let mut actual = plain_segment("POP WAcES:");
        actual.x = 45.0;
        actual.width = 40.0;
        actual.ocr_heading_spans = Some(Box::new(spans));
        let dash = SegmentData {
            width: 10.0,
            ..plain_segment("—")
        };
        retained.lines[0].segments = vec![dash, actual];
        let enclosing_lookalike = make_paragraph_in_box("— POP WAcES:", 700., 0., 100.);

        let assemble =
            |paragraph| assemble_internal_document(vec![vec![paragraph]], &[], None, &[], &Default::default());
        let positive = assemble(retained);
        let negative = assemble(enclosing_lookalike);
        assert_eq!(positive.elements[0].text, negative.elements[0].text);
        assert_eq!(positive.elements[0].bbox, negative.elements[0].bbox);
        assert_eq!(positive.elements[0].ocr_source_spans.len(), 2);
        assert_eq!(positive.elements[0].ocr_source_spans[0].destination, "— ".len());
        assert!(negative.elements[0].ocr_source_spans.is_empty());
    }

    #[test]
    fn recovered_lines_remove_only_certified_plain_suffix_and_preserve_layout_roles() {
        let body = make_paragraph_at("Fee header", None, 100.);
        let orphan = make_paragraph_at("Total", None, 80.);
        let key = SegmentKey::from(&orphan.lines[0].segments[0]);
        let recovered = ahash::AHashSet::from_iter([&key]);
        let mut mixed = body.clone();
        mixed.lines.extend(orphan.lines.clone());
        let mut heading = orphan.clone();
        heading.heading_level = Some(2);
        let mut retained_same_word = orphan;
        retained_same_word.lines[0].segments[0].x += 4.;
        let mut paragraphs = vec![mixed, heading, retained_same_word];
        remove_recovered_table_lines(&mut paragraphs, &recovered, &Default::default());
        assert_eq!(paragraphs.len(), 3);
        assert_eq!(
            extract_text_and_annotations(&paragraphs[0], &Default::default()).0,
            "Fee header"
        );
        assert_eq!(paragraphs[1].heading_level, Some(2));
        assert_eq!(
            extract_text_and_annotations(&paragraphs[2], &Default::default()).0,
            "Total"
        );
    }

    fn make_paragraph(text: &str, heading_level: Option<u8>) -> PdfParagraph {
        make_paragraph_at(text, heading_level, 700.0)
    }

    #[cfg(feature = "formula-recognition")]
    #[test]
    fn native_inline_math_never_reassigns_a_dropped_witness_to_a_competing_v() {
        let mut paragraph = make_paragraph("", None);
        paragraph.lines[0].segments = ["V", " is a label. ", "V", "(ψm) → +∞."]
            .map(plain_segment)
            .into_iter()
            .collect();
        for (witness, expected_offset) in [(None, None), (Some(1), None), (Some(0), Some(0))] {
            let ((mut text, mut annotations), offset) =
                extract_text_with_glyph_offset(&paragraph, &Default::default(), witness);
            assert_eq!(offset, expected_offset);
            let original = text.clone();
            let subscript = text.find("m)").unwrap() as u32;
            annotations.push(TextAnnotation {
                start: subscript,
                end: subscript + 1,
                kind: AnnotationKind::Subscript,
            });
            if let Some(offset) = offset {
                annotate_native_volume_limit(&mut text, &mut annotations, [offset]);
            }
            assert_eq!(text, original);
            assert!(
                annotations
                    .iter()
                    .all(|annotation| annotation.kind.math_display().is_none())
            );
        }
    }

    fn make_paragraph_at(text: &str, heading_level: Option<u8>, baseline_y: f32) -> PdfParagraph {
        let lines = vec![PdfLine {
            native_scripts: Vec::new(),
            segments: vec![SegmentData {
                baseline_y,
                ..plain_segment(text)
            }],
            baseline_y: Some(baseline_y),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        }];
        let word_count = PdfParagraph::compute_word_count("", &lines);
        PdfParagraph {
            text: String::new(),
            lines,
            dominant_font_size: 12.0,
            heading_level,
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
    fn recovered_company_header_order_requires_a_complete_unassigned_source_band() {
        let header = |text, x, y, width, bold: bool| {
            let mut paragraph = make_paragraph_at(text, bold.then_some(2), y);
            let segment = &mut paragraph.lines[0].segments[0];
            segment.x = x;
            segment.y = y;
            segment.width = width;
            segment.is_bold = bold;
            paragraph
        };
        let page = vec![
            header("Name", 10., 80., 10., true),
            header("Companies:", 10., 100., 135., false),
            header("Background", 60., 80., 10., true),
            header("Ownership", 120., 80., 10., true),
        ];
        let tracks = [(0., 40.), (50., 100.), (110., 150.)];
        let table = BoundingBox {
            x0: 0.,
            y0: 0.,
            x1: 150.,
            y1: 75.,
        };
        let first_text = |page: &[PdfParagraph]| page[0].lines[0].segments[0].text.clone();
        let mut ordered = page.clone();
        recovered_headers::order(&mut ordered, &tracks, table);
        assert_eq!(first_text(&ordered), "Companies:");
        assert_eq!(first_text(&ordered[1..]), "Name");
        assert_eq!(ordered[1].heading_level, Some(2));

        let mut missing = page.clone();
        missing.pop();
        let mut duplicate = page.clone();
        duplicate[3].lines[0].segments[0].x = 65.;
        let mut multiline = page.clone();
        multiline[0].lines.push(page[2].lines[0].clone());
        let mut outside = page.clone();
        outside.push(header("Other body text", 10., 120., 40., false));
        for mut unproved in [missing, duplicate, multiline, outside] {
            recovered_headers::order(&mut unproved, &tracks, table);
            assert_eq!(first_text(&unproved), "Name");
        }
    }

    #[test]
    fn a_disjoint_second_table_needs_an_unambiguous_new_ruled_certificate() {
        use crate::pdf::native::table::source_members::CertifiedRuns;
        use crate::types::Table;

        let region = |x0, x1| {
            Some(BoundingBox {
                x0,
                y0: 0.0,
                x1,
                y1: 10.0,
            })
        };
        let recovered = Table {
            bounding_box: region(0.0, 10.0),
            ..Default::default()
        };
        let mut proof = ahash::AHashMap::from_iter([(
            0,
            CertifiedRuns {
                replaces_empty_ruled_route: true,
                ..Default::default()
            },
        )]);
        for (bounds, selected) in [
            (region(11.0, 20.0), Some(0)),
            (region(10.0, 20.0), None),
            (region(5.0, 20.0), None),
            (region(11.0, f64::INFINITY), None),
            (region(20.0, 11.0), None),
            (None, None),
        ] {
            let other = Table {
                bounding_box: bounds,
                ..Default::default()
            };
            let tables = [(1, &other), (0, &recovered)];
            assert_eq!(
                certified_cleanup_target(&tables, &proof).map(|(index, _)| index),
                selected
            );
        }
        let other = Table {
            bounding_box: region(11.0, 20.0),
            ..Default::default()
        };
        let tables = [(0, &recovered), (1, &other)];
        proof.insert(1, CertifiedRuns::default());
        assert!(certified_cleanup_target(&tables, &proof).is_none());
        proof.clear();
        assert!(certified_cleanup_target(&tables, &proof).is_none());
    }

    #[test]
    fn late_tick_recovery_requires_a_unique_orphan_and_plain_disjoint_line() {
        let mut paragraph = make_paragraph_at("0.6", None, 20.0);
        paragraph.lines[0].segments[0].width = 10.0;
        paragraph.lines[0].segments[0].y = 20.0;
        let mut orphan = make_paragraph_at("0", None, 10.0).lines.remove(0);
        orphan.segments[0].x = 97.0;
        orphan.segments[0].width = 5.0;
        orphan.segments[0].y = 10.0;
        let orphan_key = SegmentKey::from(&orphan.segments[0]);
        let sibling_key = SegmentKey::from(&SegmentData {
            x: 102.0,
            ..plain_segment(".4")
        });
        paragraph.lines.push(orphan);
        paragraph.block_bbox = Some((0.0, 10.0, 102.0, 32.0));
        let table = crate::types::Table {
            cells: vec![vec!["0.6 0.4".into()]],
            page_number: 1,
            bounding_box: Some(BoundingBox {
                x0: 12.0,
                y0: 0.0,
                x1: 110.0,
                y1: 40.0,
            }),
            ..Default::default()
        };
        for case in 0..7 {
            let mut page = vec![paragraph.clone()];
            let mut members = ahash::AHashMap::from_iter([(
                0,
                crate::pdf::native::table::source_members::CertifiedRuns {
                    redistributed: Vec::new(),
                    contained: vec![vec![orphan_key.clone(), sibling_key.clone()]],
                    painted_overhangs: Vec::new(),
                    recovered_lines: Vec::new(),
                    recovered_tracks: Vec::new(),
                    replaces_empty_ruled_route: false,
                },
            )]);
            match case {
                1 => members.clear(),
                2 => page.push(make_paragraph_at("caption", None, 3.0)),
                3 => page[0].lines[0].segments[0].width = 12.0,
                4 => page[0].lines[0].segments[0].is_italic = true,
                5 => page.push(page[0].clone()),
                6 => page[0].is_list_item = true,
                _ => {}
            }
            if case == 2 {
                page[1].caption_for = Some(0);
            }
            reconcile_certified_table_paragraphs(
                std::slice::from_mut(&mut page),
                std::slice::from_ref(&table),
                &members,
                &Default::default(),
                &[],
            );
            assert_eq!(page[0].lines.len(), if case == 0 { 1 } else { 2 }, "case {case}");
            if case == 0 {
                assert_eq!(page[0].block_bbox, Some((0.0, 20.0, 10.0, 32.0)));
                assert_eq!(page[0].word_count, 1);
            }
        }
    }

    #[test]
    fn mixed_tick_recovers_literal_source_text_regardless_of_label_and_owned_glyph_shape() {
        for (tick, owned, cells, expected) in [
            ("-0.5", "0", "-0.5 0.4", Some("-0.5")),
            ("1,000", "X", "1,000 X.4", Some("1,000")),
            (" 1,000", "X", "1,000 X.4", None),
            ("%", "0", "0.4", None),
            ("-0.5", "0", "0 5 0.4", None),
        ] {
            let mut paragraph = make_paragraph_at(tick, None, 20.0);
            paragraph.lines[0].segments[0].width = 10.0;
            paragraph.lines[0].segments[0].y = 20.0;
            let mut residual = make_paragraph_at(owned, None, 10.0).lines.remove(0);
            residual.segments[0].x = 97.0;
            residual.segments[0].width = 5.0;
            residual.segments[0].y = 10.0;
            let key = SegmentKey::from(&residual.segments[0]);
            paragraph.lines.push(residual);
            paragraph.block_bbox = Some((0.0, 10.0, 102.0, 32.0));

            let table = make_table_in_box(&format!("| {cells} |"), 12.0, 110.0, 40.0);
            let hyphens = Default::default();
            let repaired = recover_mixed_table_tick(
                &paragraph,
                table.bounding_box.unwrap(),
                &table_coverage_token_counts(&table),
                &ahash::AHashSet::from_iter([&key]),
                &hyphens,
            );
            let text = repaired
                .as_ref()
                .map(|paragraph| extract_text_and_annotations(paragraph, &hyphens).0);
            assert_eq!(text.as_deref(), expected);
        }
    }

    #[test]
    fn painted_orphan_suppression_only_targets_the_exact_plain_source_paragraph() {
        let mut orphan = make_paragraph_at("0", None, 390.0);
        let digit = &mut orphan.lines[0].segments[0];
        digit.x = 33.0;
        digit.y = 390.0;
        digit.width = 5.0;
        let key = SegmentKey::from(&*digit);
        orphan.block_bbox = Some((33.0, 390.0, 38.0, 402.0));
        let hyphens = Default::default();
        let keys = ahash::AHashSet::from_iter([&key]);
        assert_eq!(isolated_painted_orphan(&[orphan.clone()], &keys, &hyphens), Some(0));
        assert_eq!(
            isolated_painted_orphan(&[orphan.clone()], &Default::default(), &hyphens),
            None
        );

        let mut outside = orphan.clone();
        outside.lines[0].segments[0].x = 3.0;
        outside.block_bbox = Some((3.0, 390.0, 8.0, 402.0));
        assert_eq!(
            isolated_painted_orphan(&[outside, orphan.clone()], &keys, &hyphens),
            Some(1)
        );

        for mutate in [
            (|p: &mut PdfParagraph| p.lines[0].segments[0].is_italic = true) as fn(&mut PdfParagraph),
            |p| p.caption_for = Some(1),
            |p| p.is_list_item = true,
            |p| p.block_bbox = None,
        ] {
            let mut changed = orphan.clone();
            mutate(&mut changed);
            assert_eq!(isolated_painted_orphan(&[changed], &keys, &hyphens), None);
        }
        let sibling = SegmentKey::from(&plain_segment("10.1"));
        let runs = vec![vec![sibling.clone(), key.clone()]];
        for seen in [vec![], vec![(key.clone(), 2)], vec![(key, 1), (sibling, 1)]] {
            let seen = ahash::AHashMap::from_iter(seen);
            assert!(single_residual_members(&seen, &runs).is_empty());
        }
    }

    fn glyph_paragraph(text: &str, x: f32) -> PdfParagraph {
        let mut paragraph = make_paragraph_at(text, None, 390.0);
        let glyph = &mut paragraph.lines[0].segments[0];
        glyph.x = x;
        glyph.y = 390.0;
        glyph.width = 5.0;
        paragraph.block_bbox = Some((x, 390.0, x + 5.0, 402.0));
        paragraph
    }

    #[test]
    fn painted_orphan_is_resolved_whatever_the_glyph() {
        let hyphens = Default::default();
        for glyph in ["0", "%", "-", "$", "\u{2212}", "\u{0e51}"] {
            let page = [glyph_paragraph(glyph, 33.0)];
            let key = SegmentKey::from(&page[0].lines[0].segments[0]);
            let candidates = ahash::AHashSet::from_iter([&key]);
            assert_eq!(
                isolated_painted_orphan(&page, &candidates, &hyphens),
                Some(0),
                "{glyph}"
            );
        }
    }

    #[test]
    fn painted_orphan_refuses_ambiguous_or_multi_glyph_candidates() {
        let hyphens = Default::default();
        let page = [
            glyph_paragraph("%", 13.0),
            glyph_paragraph("0", 33.0),
            glyph_paragraph("1", 53.0),
        ];
        let [punctuation, first, second] = page.each_ref().map(|p| SegmentKey::from(&p.lines[0].segments[0]));
        let candidates = ahash::AHashSet::from_iter([&first]);
        assert_eq!(isolated_painted_orphan(&page, &candidates, &hyphens), Some(1));
        for pair in [[&punctuation, &first], [&first, &second]] {
            let candidates = ahash::AHashSet::from_iter(pair);
            assert_eq!(isolated_painted_orphan(&page, &candidates, &hyphens), None);
        }
        let word = [glyph_paragraph("10", 33.0)];
        let key = SegmentKey::from(&word[0].lines[0].segments[0]);
        let candidates = ahash::AHashSet::from_iter([&key]);
        assert_eq!(isolated_painted_orphan(&word, &candidates, &hyphens), None);
        let blank = [glyph_paragraph(" ", 33.0)];
        let key = SegmentKey::from(&blank[0].lines[0].segments[0]);
        let candidates = ahash::AHashSet::from_iter([&key]);
        assert_eq!(isolated_painted_orphan(&blank, &candidates, &hyphens), None);
    }

    fn painted_overhang_page(candidate: &str, bystanders: &[(&str, f32)]) -> Vec<PdfParagraph> {
        // Mostly outside the table box (2 of 5 points inside): the overhang is what lets the glyph pass the
        // pre-filter that drops segments a table covers and carries.
        let mut page = vec![glyph_paragraph(candidate, 108.0)];
        page.extend(bystanders.iter().map(|(text, x)| glyph_paragraph(text, *x)));
        page
    }

    fn reconcile_painted_overhang(page: &mut Vec<PdfParagraph>, painted: Vec<Vec<SegmentKey>>) {
        let table = crate::types::Table {
            cells: vec![vec!["10.1%".into()]],
            page_number: 1,
            bounding_box: Some(BoundingBox {
                x0: 12.0,
                y0: 380.0,
                x1: 110.0,
                y1: 402.0,
            }),
            ..Default::default()
        };
        let members = ahash::AHashMap::from_iter([(
            0,
            crate::pdf::native::table::source_members::CertifiedRuns {
                redistributed: Vec::new(),
                contained: Vec::new(),
                painted_overhangs: painted,
                recovered_lines: Vec::new(),
                recovered_tracks: Vec::new(),
                replaces_empty_ruled_route: false,
            },
        )]);
        reconcile_certified_table_paragraphs(
            std::slice::from_mut(page),
            std::slice::from_ref(&table),
            &members,
            &Default::default(),
            &[],
        );
    }

    fn page_texts(page: &[PdfParagraph]) -> Vec<String> {
        page.iter().map(|p| p.lines[0].segments[0].text.clone()).collect()
    }

    #[test]
    fn painted_cell_orphan_is_removed_from_the_page_beside_unrelated_paragraphs() {
        let sibling = SegmentKey::from(&plain_segment("10.1"));
        let bystanders = [("T", 60.0), ("1", 80.0), ("a", 100.0)];
        let mut page = painted_overhang_page("%", &bystanders);
        let orphan = SegmentKey::from(&page[0].lines[0].segments[0]);
        reconcile_painted_overhang(&mut page, vec![vec![sibling.clone(), orphan.clone()]]);
        assert_eq!(page_texts(&page), ["T", "1", "a"]);

        let mut unowned = painted_overhang_page("%", &bystanders);
        reconcile_painted_overhang(&mut unowned, Vec::new());
        assert_eq!(
            page_texts(&unowned),
            ["%", "T", "1", "a"],
            "no painted run owns the glyph"
        );
    }

    fn make_paragraph_in_box(text: &str, baseline_y: f32, left: f32, right: f32) -> PdfParagraph {
        let mut paragraph = make_paragraph_at(text, None, baseline_y);
        paragraph.block_bbox = Some((left, baseline_y - 12.0, right, baseline_y));
        paragraph
    }

    fn make_table_at(markdown: &str, top_y: f64) -> crate::types::Table {
        make_table_in_box(markdown, 40.0, 560.0, top_y)
    }

    fn table_cells(markdown: &str) -> Vec<Vec<String>> {
        markdown
            .lines()
            .map(|line| {
                line.trim()
                    .trim_matches('|')
                    .split('|')
                    .map(|cell| cell.trim().to_string())
                    .collect::<Vec<_>>()
            })
            .filter(|row| {
                !row.is_empty()
                    && !row
                        .iter()
                        .all(|cell| cell.is_empty() || cell.chars().all(|c| c == '-' || c == ':'))
            })
            .collect()
    }

    fn table_label(table: &crate::types::Table) -> String {
        table
            .cells
            .first()
            .and_then(|row| row.first())
            .cloned()
            .unwrap_or_default()
    }

    fn make_table_in_box(markdown: &str, left: f64, right: f64, top_y: f64) -> crate::types::Table {
        crate::types::Table {
            cells: table_cells(markdown),
            page_number: 1,
            bounding_box: Some(crate::types::BoundingBox {
                x0: left,
                y0: top_y - 80.0,
                x1: right,
                y1: top_y,
            }),
            ..Default::default()
        }
    }

    fn page_element_labels(document: &InternalDocument) -> Vec<&str> {
        document
            .elements
            .iter()
            .filter_map(|element| match &element.kind {
                ElementKind::Paragraph => Some(element.text.as_str()),
                ElementKind::Table { .. } => Some("<table>"),
                _ => None,
            })
            .collect()
    }

    fn nested_layout_path() -> LayoutRegionPath {
        LayoutRegionPath {
            root: LayoutRegionTag {
                id: 3,
                class_name: Some(LayoutHintClass::Form),
            },
            child: Some(LayoutRegionTag {
                id: 7,
                class_name: Some(LayoutHintClass::Text),
            }),
        }
    }

    fn list_item_at(text: &str, baseline_y: f32) -> PdfParagraph {
        let mut paragraph = make_paragraph_at(text, None, baseline_y);
        paragraph.is_list_item = true;
        paragraph
    }

    fn element_position(
        document: &InternalDocument,
        predicate: impl Fn(&crate::types::internal::InternalElement) -> bool,
    ) -> usize {
        document
            .elements
            .iter()
            .position(predicate)
            .expect("the element is emitted")
    }

    #[test]
    fn a_no_word_code_block_ends_the_list() {
        for with_table in [false, true] {
            let code = |mut para: PdfParagraph| {
                para.is_code_block = true;
                para
            };
            let mut paragraphs = vec![
                list_item_at("- an item with several words", 700.0),
                code(make_paragraph("}", None)),
            ];
            if with_table {
                paragraphs[0].layout_region_path = Some(nested_layout_path());
            }
            let table = make_table_at("| a |\n|---|", 100.0);
            let tables = with_table.then_some(table);
            let document =
                assemble_internal_document(vec![paragraphs], tables.as_slice(), None, &[], &Default::default());
            let list_end = element_position(&document, |element| element.kind == ElementKind::ListEnd);
            let code = element_position(&document, |element| element.kind == ElementKind::Code);
            assert!(
                list_end < code,
                "a punctuation-only code block must close the list, not join it: {:?}",
                document
                    .elements
                    .iter()
                    .map(|element| &element.kind)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn a_no_word_heading_and_formula_end_the_list() {
        for mut paragraph in [make_paragraph("†", Some(2)), make_paragraph("×", None)] {
            if paragraph.heading_level.is_none() {
                paragraph.is_formula = true;
            }
            let document = assemble_internal_document(
                vec![vec![list_item_at("- an item with several words", 700.0), paragraph]],
                &[],
                None,
                &[],
                &Default::default(),
            );
            let list_end = element_position(&document, |element| element.kind == ElementKind::ListEnd);
            let marker = element_position(&document, |element| {
                matches!(element.kind, ElementKind::Heading { .. } | ElementKind::Formula)
            });
            assert!(list_end < marker, "a heading or formula must close the list");
        }
    }

    #[test]
    fn a_math_continuation_keeps_its_order_before_later_prose() {
        for with_table in [false, true] {
            let mut paragraphs = vec![
                list_item_at("- the first value is expressed in", 700.0),
                make_paragraph_in_box("where $x$ denotes the first value", 685.0, 40.0, 560.0),
                make_paragraph_in_box("and the second value follows.", 670.0, 40.0, 560.0),
            ];
            if with_table {
                paragraphs[0].layout_region_path = Some(nested_layout_path());
            }
            let table = make_table_at("| a |\n|---|", 100.0);
            let tables = with_table.then_some(table);
            let document =
                assemble_internal_document(vec![paragraphs], tables.as_slice(), None, &[], &Default::default());
            let item = document
                .elements
                .iter()
                .find(|element| matches!(element.kind, ElementKind::ListItem { .. }))
                .expect("the item is emitted");
            assert!(
                !item.text.contains("second value"),
                "later prose must not be appended ahead of the emitted math continuation: {:?}",
                item.text
            );
            let math = element_position(&document, |element| element.text.contains("where $x$"));
            let later = element_position(&document, |element| element.text.starts_with("and the second value"));
            assert!(math < later, "the math continuation must keep its reading order");
        }
    }

    #[test]
    fn an_image_between_an_item_and_its_remainder_keeps_the_boundary() {
        let mut item = make_paragraph_in_box("- the item text continues below", 700.0, 40.0, 560.0);
        item.is_list_item = true;
        let rest = make_paragraph_in_box("on the following line", 685.0, 40.0, 560.0);
        let image = make_image_at(
            0,
            1,
            Some(crate::types::BoundingBox {
                x0: 40.0,
                y0: 686.0,
                x1: 560.0,
                y1: 687.0,
            }),
        );
        let document = assemble_internal_document(
            vec![vec![item, rest]],
            &[],
            Some(std::slice::from_ref(&image)),
            &[(1u32, 0u32)],
            &Default::default(),
        );
        let kinds = document
            .elements
            .iter()
            .filter_map(|element| match element.kind {
                ElementKind::ListItem { .. } => Some("item"),
                ElementKind::Image { .. } => Some("image"),
                ElementKind::Paragraph => Some(element.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            ["item", "image", "on the following line"],
            "the image must sit between the item and its remainder"
        );
    }

    #[test]
    fn a_continuation_chain_cannot_drift_out_of_the_item_column() {
        let mut item = list_item_at("- alpha beta gamma delta", 700.0);
        item.lines[0].segments[0].x = 10.0;
        let mut first = make_paragraph_in_box("epsilon zeta eta theta", 685.0, 40.0, 560.0);
        first.lines[0].segments[0].x = 40.0;
        let mut second = make_paragraph_in_box("iota kappa lambda mu", 670.0, 40.0, 560.0);
        second.lines[0].segments[0].x = 130.0;
        let document = assemble_internal_document(vec![vec![item, first, second]], &[], None, &[], &Default::default());
        let item = document
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::ListItem { .. }))
            .expect("the item is emitted");
        assert_eq!(item.text, "alpha beta gamma delta epsilon zeta eta theta");
        assert!(
            document
                .elements
                .iter()
                .any(|element| element.text == "iota kappa lambda mu"),
            "a paragraph far outside the item's column stays separate"
        );
    }

    #[test]
    fn a_lowercase_continuation_must_sit_next_to_the_line_above_it() {
        let mut item = list_item_at("- the result is expressed in", 700.0);
        item.block_bbox = Some((40.0, 688.0, 560.0, 700.0));
        let distant = make_paragraph_in_box("where other measurements differ.", 630.0, 40.0, 560.0);
        let document = assemble_internal_document(vec![vec![item, distant]], &[], None, &[], &Default::default());
        let item = document
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::ListItem { .. }))
            .expect("the item is emitted");
        assert_eq!(item.text, "the result is expressed in");
        assert!(
            document
                .elements
                .iter()
                .any(|element| element.text == "where other measurements differ.")
        );
    }

    /// A paragraph of `text` at `baseline` whose text starts at `x`, in the 40..560 block.
    fn wrapped_line(text: &str, baseline: f32, x: f32) -> PdfParagraph {
        let mut paragraph = make_paragraph_in_box(text, baseline, 40.0, 560.0);
        paragraph.lines[0].segments[0].x = x;
        paragraph
    }

    fn item_anchor(text: &str, x: f32) -> PdfParagraph {
        let mut anchor = wrapped_line(text, 700.0, x);
        anchor.is_list_item = true;
        anchor
    }

    fn continues(anchor: &PdfParagraph, tail: &PdfParagraph, paragraph: &PdfParagraph) -> bool {
        continues_list_item(anchor, tail, paragraph, &Default::default())
    }

    #[test]
    fn a_wrapped_remainder_joins_its_item_on_a_page_with_a_table() {
        for with_table in [false, true] {
            let item = list_item_at("- the result is expressed in", 700.0);
            let rest = make_paragraph_in_box("units of the second kind", 685.0, 40.0, 560.0);
            let table = make_table_at("| a |\n|---|", 100.0);
            let tables = with_table.then_some(table);
            let document = assemble_internal_document(
                vec![vec![item, rest]],
                tables.as_slice(),
                None,
                &[],
                &Default::default(),
            );
            let item = document
                .elements
                .iter()
                .find(|element| matches!(element.kind, ElementKind::ListItem { .. }))
                .expect("the item is emitted");
            assert_eq!(
                item.text, "the result is expressed in units of the second kind",
                "page with a table: {with_table}"
            );
        }
    }

    #[test]
    fn a_continuation_must_sit_in_the_text_column_of_the_line_above_it() {
        let anchor = item_anchor("- alpha beta gamma delta", 40.0);
        let tail_in_column = wrapped_line("epsilon zeta eta theta", 685.0, 40.0);
        let tail_in_far_column = wrapped_line("epsilon zeta eta theta", 685.0, 400.0);
        let next = wrapped_line("iota kappa lambda mu", 670.0, 40.0);

        assert!(continues(&anchor, &tail_in_column, &next));
        // The next line sits in the item's column but far left of the line above it.
        assert!(!continues(&anchor, &tail_in_far_column, &next));
    }

    #[test]
    fn a_continuation_must_sit_in_the_column_of_its_item() {
        let anchor = item_anchor("- alpha beta gamma delta", 400.0);
        let tail = wrapped_line("epsilon zeta eta theta", 685.0, 40.0);
        let next = wrapped_line("iota kappa lambda mu", 670.0, 40.0);

        assert!(!continues(&anchor, &tail, &next));
    }

    #[test]
    fn an_unpositioned_bare_integer_line_does_not_continue_an_item() {
        let mut anchor = item_anchor("- alpha beta gamma delta", 40.0);
        anchor.block_bbox = None;
        let mut tail = wrapped_line("epsilon zeta eta theta", 685.0, 40.0);
        tail.block_bbox = None;
        let mut word = wrapped_line("pursuant to the rule", 670.0, 40.0);
        word.block_bbox = None;
        let mut integer = wrapped_line("12 pursuant to the rule", 670.0, 40.0);
        integer.block_bbox = None;

        assert!(continues(&anchor, &tail, &word));
        assert!(!continues(&anchor, &tail, &integer));
    }

    #[test]
    fn a_continuation_needs_a_tail_of_four_words_that_does_not_end_a_sentence() {
        let anchor = item_anchor("- alpha beta gamma delta", 40.0);
        let next = wrapped_line("iota kappa lambda mu", 670.0, 40.0);
        let tail_of = |text: &str| wrapped_line(text, 685.0, 40.0);

        assert!(continues(&anchor, &tail_of("epsilon zeta eta theta"), &next));
        assert!(!continues(&anchor, &tail_of("epsilon zeta eta"), &next));
        assert!(continues(&anchor, &tail_of("epsilon zeta eta theta iota kappa"), &next));
        assert!(!continues(&anchor, &tail_of("epsilon zeta eta theta."), &next));
        assert!(!continues(&anchor, &tail_of("epsilon zeta eta theta:"), &next));
    }

    #[test]
    fn a_continuation_must_follow_within_one_and_a_half_line_heights() {
        let anchor = item_anchor("- alpha beta gamma delta", 40.0);
        let tail = wrapped_line("epsilon zeta eta theta", 685.0, 40.0);
        // The tail's block spans 673..685 and the font is 12: a gap is the tail's bottom minus the
        // next block's top.
        let after_gap = |gap: f32| wrapped_line("iota kappa lambda mu", 673.0 - gap, 40.0);

        assert!(continues(&anchor, &tail, &after_gap(12.0)), "one line height apart");
        assert!(!continues(&anchor, &tail, &after_gap(24.0)), "two line heights apart");
    }

    #[test]
    fn bold_text_backed_continuation_keeps_its_annotation() {
        let item = list_item_at("- the distance is measured in", 700.0);
        let mut bold = PdfParagraph {
            text: "meters per second.".to_string(),
            lines: Vec::new(),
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
            block_bbox: Some((40.0, 673.0, 560.0, 685.0)),
            word_count: PdfParagraph::compute_word_count("meters per second.", &[]),
        };
        bold.lines.clear();
        let document = assemble_internal_document(vec![vec![item, bold]], &[], None, &[], &Default::default());
        let paragraph = document
            .elements
            .iter()
            .find(|element| element.text == "meters per second.")
            .expect("the bold remainder is emitted on its own");
        assert!(
            paragraph
                .annotations
                .iter()
                .any(|annotation| annotation.kind == AnnotationKind::Bold),
            "the bold span must survive: {:?}",
            paragraph.annotations
        );
    }

    #[test]
    fn a_layout_transition_closes_the_list_before_its_group() {
        for continuation in [
            make_paragraph_in_box("and the rest of it follows", 685.0, 40.0, 560.0),
            make_paragraph("\u{fffe}", None),
        ] {
            let mut item = list_item_at("- first item here now", 700.0);
            item.layout_region_path = Some(LayoutRegionPath {
                root: LayoutRegionTag {
                    id: 10,
                    class_name: Some(LayoutHintClass::Text),
                },
                child: None,
            });
            let mut next = continuation;
            next.layout_region_path = Some(LayoutRegionPath {
                root: LayoutRegionTag {
                    id: 11,
                    class_name: Some(LayoutHintClass::Text),
                },
                child: None,
            });
            let document = assemble_internal_document(vec![vec![item, next]], &[], None, &[], &Default::default());
            let list_end = element_position(&document, |element| element.kind == ElementKind::ListEnd);
            let first_group_end = element_position(&document, |element| element.kind == ElementKind::GroupEnd);
            assert!(
                list_end < first_group_end,
                "the list must close before the group that contains it ends"
            );
        }
    }

    #[test]
    fn layout_paths_emit_balanced_nested_groups() {
        let mut first = make_paragraph("first", None);
        first.layout_region_path = Some(nested_layout_path());
        let mut second = make_paragraph("second", None);
        second.layout_region_path = Some(nested_layout_path());

        let document = assemble_internal_document(vec![vec![first, second]], &[], None, &[], &Default::default());
        let starts = document
            .elements
            .iter()
            .filter(|element| element.kind == ElementKind::GroupStart)
            .collect::<Vec<_>>();
        let ends = document
            .elements
            .iter()
            .filter(|element| element.kind == ElementKind::GroupEnd)
            .collect::<Vec<_>>();
        assert_eq!(starts.len(), 2);
        assert_eq!(ends.len(), 2);
        assert_eq!(starts[0].depth, 0);
        assert_eq!(starts[1].depth, 1);
        assert_eq!(page_element_labels(&document), ["first", "second"]);
    }

    #[test]
    fn heading_levels_remain_relative_inside_nested_layout_groups() {
        let paragraphs = [
            make_paragraph("h1", Some(1)),
            make_paragraph("h2", Some(2)),
            make_paragraph("h3", Some(3)),
        ]
        .into_iter()
        .map(|mut paragraph| {
            paragraph.layout_region_path = Some(nested_layout_path());
            paragraph
        })
        .collect::<Vec<_>>();

        let document = assemble_internal_document(vec![paragraphs], &[], None, &[], &Default::default());
        let heading_depths = document
            .elements
            .iter()
            .filter_map(|element| matches!(element.kind, ElementKind::Heading { .. }).then_some(element.depth))
            .collect::<Vec<_>>();
        assert_eq!(heading_depths, [2, 3, 4]);
    }

    #[test]
    fn adjacent_layout_list_items_share_one_list() {
        let mut first = make_paragraph("- first", None);
        first.is_list_item = true;
        first.layout_region_path = Some(LayoutRegionPath {
            root: LayoutRegionTag {
                id: 10,
                class_name: Some(LayoutHintClass::ListItem),
            },
            child: None,
        });
        let mut second = make_paragraph("- second", None);
        second.is_list_item = true;
        second.layout_region_path = Some(LayoutRegionPath {
            root: LayoutRegionTag {
                id: 11,
                class_name: Some(LayoutHintClass::ListItem),
            },
            child: None,
        });

        let document = assemble_internal_document(vec![vec![first, second]], &[], None, &[], &Default::default());
        assert_eq!(
            document
                .elements
                .iter()
                .filter(|element| matches!(element.kind, ElementKind::ListStart { .. }))
                .count(),
            1
        );
        assert_eq!(
            document
                .elements
                .iter()
                .filter(|element| element.kind == ElementKind::ListEnd)
                .count(),
            1
        );
        assert_eq!(
            document
                .elements
                .iter()
                .filter(|element| matches!(element.kind, ElementKind::ListItem { .. }))
                .count(),
            2
        );
        assert!(
            document
                .elements
                .iter()
                .all(|element| !matches!(element.kind, ElementKind::GroupStart | ElementKind::GroupEnd))
        );
    }

    #[test]
    fn distinct_text_regions_keep_layout_lists_separate() {
        let paragraphs = [("- left", 20), ("- right", 21)]
            .into_iter()
            .map(|(text, id)| {
                let mut paragraph = make_paragraph(text, None);
                paragraph.is_list_item = true;
                paragraph.layout_region_path = Some(LayoutRegionPath {
                    root: LayoutRegionTag {
                        id: 3,
                        class_name: Some(LayoutHintClass::Form),
                    },
                    child: Some(LayoutRegionTag {
                        id,
                        class_name: Some(LayoutHintClass::Text),
                    }),
                });
                paragraph
            })
            .collect::<Vec<_>>();

        let document = assemble_internal_document(vec![paragraphs], &[], None, &[], &Default::default());
        assert_eq!(
            document
                .elements
                .iter()
                .filter(|element| matches!(element.kind, ElementKind::ListStart { .. }))
                .count(),
            2
        );
        assert_eq!(
            document
                .elements
                .iter()
                .filter(|element| element.kind == ElementKind::ListEnd)
                .count(),
            2
        );
    }

    #[test]
    fn table_is_an_exact_once_root_beside_a_repeated_region_path() {
        let mut above = make_paragraph_at("above", None, 700.0);
        above.layout_region_path = Some(nested_layout_path());
        let mut below = make_paragraph_at("below", None, 400.0);
        below.layout_region_path = Some(nested_layout_path());
        let table = make_table_at("| a |\n|---|", 600.0);

        let document = assemble_internal_document(vec![vec![above, below]], &[table], None, &[], &Default::default());
        assert_eq!(page_element_labels(&document), ["<table>", "above", "below"]);
        let table_element = document
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::Table { .. }))
            .unwrap();
        assert_eq!(table_element.depth, 0);
        assert_eq!(
            document
                .elements
                .iter()
                .filter(|element| element.kind == ElementKind::GroupStart)
                .count(),
            2
        );
        assert_eq!(
            document
                .elements
                .iter()
                .filter(|element| element.kind == ElementKind::GroupEnd)
                .count(),
            2
        );
    }

    #[test]
    fn no_layout_path_emits_no_group_markers() {
        let document = assemble_internal_document(
            vec![vec![make_paragraph("legacy", None)]],
            &[],
            None,
            &[],
            &Default::default(),
        );
        assert!(
            document
                .elements
                .iter()
                .all(|element| !matches!(element.kind, ElementKind::GroupStart | ElementKind::GroupEnd))
        );
        assert_eq!(page_element_labels(&document), ["legacy"]);
    }

    fn paragraph_straddling_a_table_edge() -> PdfParagraph {
        let mut paragraph = make_paragraph_in_box("Site Samples", 760.0, 40.0, 560.0);
        let place = |line: &mut PdfLine, text: &str, y: f32| {
            let segment = &mut line.segments[0];
            segment.text = text.to_string();
            segment.x = 50.0;
            segment.y = y;
            segment.width = 100.0;
            segment.height = 12.0;
        };
        place(&mut paragraph.lines[0], "Site Samples", 760.0);
        let mut second = paragraph.lines[0].clone();
        place(&mut second, "01", 705.0);
        paragraph.lines.push(second);
        paragraph.block_bbox = Some((40.0, 700.0, 560.0, 790.0));
        paragraph
    }

    fn straddled_table() -> crate::types::Table {
        make_table_in_box("| Site | Samples |\n| --- | --- |\n| 01 | 6 |", 40.0, 560.0, 800.0)
    }

    #[test]
    fn a_paragraph_with_a_line_outside_a_closed_box_table_stays() {
        let document = assemble_internal_document_with_inline_math(
            vec![vec![paragraph_straddling_a_table_edge()]],
            &[straddled_table()],
            &[true],
            None,
            &[],
            &Default::default(),
            false,
            &[],
            &[],
        );
        assert_eq!(
            page_element_labels(&document).len(),
            2,
            "the paragraph stays beside the table"
        );
    }

    #[test]
    fn a_table_without_a_closed_box_drops_a_paragraph_by_its_block_box() {
        let flags: [&[bool]; 2] = [&[false], &[]];
        for closed_box in flags {
            let document = assemble_internal_document_with_inline_math(
                vec![vec![paragraph_straddling_a_table_edge()]],
                &[straddled_table()],
                closed_box,
                None,
                &[],
                &Default::default(),
                false,
                &[],
                &[],
            );
            assert_eq!(page_element_labels(&document), ["<table>"], "flags {closed_box:?}");
        }
    }

    #[test]
    fn a_paragraph_whose_lines_all_lie_in_a_closed_box_table_is_dropped() {
        let mut paragraph = paragraph_straddling_a_table_edge();
        paragraph.lines[1].segments[0].y = 740.0;
        let document = assemble_internal_document_with_inline_math(
            vec![vec![paragraph]],
            &[straddled_table()],
            &[true],
            None,
            &[],
            &Default::default(),
            false,
            &[],
            &[],
        );
        assert_eq!(page_element_labels(&document), ["<table>"]);
    }

    /// The second segment of a line decides each edge of the line's rectangle. It lies far out on one side, so that
    /// the rectangle without it is inside the table and the rectangle with it is not. ~keep
    #[test]
    fn a_segment_outside_a_closed_box_table_on_any_side_keeps_the_paragraph_beside_it() {
        let second_segment = |x: f32, y: f32| {
            let mut paragraph = paragraph_straddling_a_table_edge();
            paragraph.lines[1].segments[0].y = 740.0;
            let mut outside = paragraph.lines[1].segments[0].clone();
            outside.text = String::new();
            outside.x = x;
            outside.y = y;
            outside.width = 100.0;
            paragraph.lines[1].segments.push(outside);
            paragraph
        };
        let dropped = |paragraph| {
            let document = assemble_internal_document_with_inline_math(
                vec![vec![paragraph]],
                &[straddled_table()],
                &[true],
                None,
                &[],
                &Default::default(),
                false,
                &[],
                &[],
            );
            page_element_labels(&document) == ["<table>"]
        };
        assert!(
            dropped(second_segment(300.0, 740.0)),
            "control: a second segment inside the table"
        );
        for (side, x, y) in [
            ("left", -500.0, 740.0),
            ("right", 2000.0, 740.0),
            ("bottom", 300.0, -500.0),
            ("top", 300.0, 2000.0),
        ] {
            assert!(!dropped(second_segment(x, y)), "second segment {side} of the table");
        }
    }

    #[test]
    fn a_line_without_a_position_does_not_keep_a_paragraph_out_of_a_closed_box_table() {
        for name in ["zero width", "zero height", "x not finite"] {
            let mut paragraph = paragraph_straddling_a_table_edge();
            paragraph.lines[1].segments[0].y = 740.0;
            let mut third = paragraph.lines[1].clone();
            third.segments[0].text = String::new();
            third.segments[0].y = 100.0;
            match name {
                "zero width" => third.segments[0].width = 0.0,
                "zero height" => third.segments[0].height = 0.0,
                _ => third.segments[0].x = f32::NAN,
            }
            paragraph.lines.push(third);
            let document = assemble_internal_document_with_inline_math(
                vec![vec![paragraph]],
                &[straddled_table()],
                &[true],
                None,
                &[],
                &Default::default(),
                false,
                &[],
                &[],
            );
            assert_eq!(page_element_labels(&document), ["<table>"], "{name}");
        }
    }

    #[test]
    fn test_assemble_internal_document_basic() {
        let pages = vec![vec![
            make_paragraph("Title", Some(1)),
            make_paragraph("Body text", None),
        ]];
        let doc = assemble_internal_document(pages, &[], None, &[], &Default::default());
        assert_eq!(doc.elements.len(), 2);
        assert!(matches!(doc.elements[0].kind, ElementKind::Heading { level: 1 }));
        assert_eq!(doc.elements[0].text, "Title");
        assert!(matches!(doc.elements[1].kind, ElementKind::Paragraph));
        assert_eq!(doc.elements[1].text, "Body text");
    }

    #[test]
    fn test_assemble_internal_document_empty() {
        let doc = assemble_internal_document(vec![], &[], None, &[], &Default::default());
        assert!(doc.elements.is_empty());
    }

    #[test]
    fn test_assemble_internal_document_multiple_pages() {
        let pages = vec![
            vec![make_paragraph("Page 1", None)],
            vec![make_paragraph("Page 2", None)],
        ];
        let doc = assemble_internal_document(pages, &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(paragraphs.len(), 2);
        assert_eq!(paragraphs[0].text, "Page 1");
        assert_eq!(paragraphs[1].text, "Page 2");
    }

    #[test]
    fn test_assemble_with_tables_no_bbox() {
        let pages = vec![vec![make_paragraph("Before", None)]];
        let tables = vec![crate::types::Table {
            cells: vec![
                vec!["A".to_string(), "B".to_string()],
                vec!["1".to_string(), "2".to_string()],
            ],
            page_number: 1,
            bounding_box: None,
            ..Default::default()
        }];
        let doc = assemble_internal_document(pages, &tables, None, &[], &Default::default());
        assert!(doc.elements.iter().any(|e| e.text == "Before"));
        assert!(
            doc.tables
                .iter()
                .any(|t| crate::table_to_markdown(t).contains("| A | B |"))
        );
    }

    #[test]
    fn test_assemble_with_tables_multipage() {
        let pages = vec![
            vec![make_paragraph("Page 1", None)],
            vec![make_paragraph("Page 2", None)],
        ];
        let tables = vec![crate::types::Table {
            cells: vec![vec!["Table".to_string()]],
            page_number: 2,
            bounding_box: None,
            ..Default::default()
        }];
        let doc = assemble_internal_document(pages, &tables, None, &[], &Default::default());
        assert!(doc.elements.iter().any(|e| e.text == "Page 1"));
        assert!(doc.elements.iter().any(|e| e.text == "Page 2"));
        assert!(
            doc.tables
                .iter()
                .any(|t| crate::table_to_markdown(t).contains("| Table |"))
        );
    }

    #[test]
    fn test_single_column_table_is_interleaved_by_vertical_position() {
        let pages = vec![vec![
            make_paragraph_in_box("Before", 900.0, 40.0, 560.0),
            make_paragraph_in_box("After", 700.0, 40.0, 560.0),
        ]];
        let tables = vec![make_table_in_box("| Between |", 80.0, 520.0, 800.0)];

        let document = assemble_internal_document(pages, &tables, None, &[], &Default::default());

        assert_eq!(page_element_labels(&document), ["Before", "<table>", "After"]);
    }

    /// SERFF rate sheet: the header band detected as its own table inside the rate table's box,
    /// 0.7pt under its top, reads before the rate table rather than after its last row.
    #[test]
    fn test_table_nested_at_the_top_of_another_table_is_read_first() {
        let pages = vec![vec![
            make_paragraph_in_box("Before", 900.0, 40.0, 560.0),
            make_paragraph_in_box("After", 300.0, 40.0, 560.0),
        ]];
        let mut rates = make_table_in_box("| Rates |", 40.0, 560.0, 800.0);
        if let Some(bbox) = rates.bounding_box.as_mut() {
            bbox.y0 = 400.0;
        }
        let header_band = make_table_in_box("| Header band |", 90.0, 500.0, 799.3);
        let tables = vec![rates, header_band];

        let document = assemble_internal_document(pages, &tables, None, &[], &Default::default());

        let labels: Vec<&str> = document
            .elements
            .iter()
            .filter_map(|element| match &element.kind {
                ElementKind::Paragraph => Some(element.text.as_str()),
                ElementKind::Table { table_index } => Some(document.tables[*table_index as usize].cells[0][0].as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["Before", "Header band", "Rates", "After"]);
    }

    #[test]
    fn test_tables_nested_at_the_top_of_one_table_read_top_down() {
        let pages = vec![vec![
            make_paragraph_in_box("Before", 900.0, 40.0, 560.0),
            make_paragraph_in_box("After", 300.0, 40.0, 560.0),
        ]];
        let mut rates = make_table_in_box("| Rates |", 40.0, 560.0, 800.0);
        if let Some(bbox) = rates.bounding_box.as_mut() {
            bbox.y0 = 400.0;
        }
        let lower_band = make_table_in_box("| Lower band |", 90.0, 500.0, 760.0);
        let upper_band = make_table_in_box("| Upper band |", 90.0, 500.0, 799.3);
        let tables = vec![rates, lower_band, upper_band];

        let document = assemble_internal_document(pages, &tables, None, &[], &Default::default());

        let labels: Vec<&str> = document
            .elements
            .iter()
            .filter_map(|element| match &element.kind {
                ElementKind::Paragraph => Some(element.text.as_str()),
                ElementKind::Table { table_index } => Some(document.tables[*table_index as usize].cells[0][0].as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["Before", "Upper band", "Lower band", "Rates", "After"]);
    }

    #[test]
    fn test_full_width_table_preserves_two_column_paragraph_order() {
        let pages = vec![vec![
            make_paragraph_in_box("Left top", 900.0, 40.0, 260.0),
            make_paragraph_in_box("Left bottom", 700.0, 40.0, 260.0),
            make_paragraph_in_box("Right top", 880.0, 340.0, 560.0),
            make_paragraph_in_box("Right bottom", 680.0, 340.0, 560.0),
        ]];
        let tables = vec![make_table_at("| Full width |", 800.0)];

        let document = assemble_internal_document(pages, &tables, None, &[], &Default::default());

        assert_eq!(
            page_element_labels(&document),
            ["Left top", "<table>", "Left bottom", "Right top", "Right bottom"]
        );
    }

    /// Gutenberg 36670 p251: the formula of a table's first row was grouped into one block with
    /// the answers above the table, so the block's top put it before the table; its own line,
    /// drawn over the table, puts it after.
    #[test]
    fn test_paragraph_drawn_in_a_table_row_follows_the_table_though_its_block_starts_above() {
        let in_block = |text: &str, baseline_y: f32| {
            let mut paragraph = make_paragraph_at(text, None, baseline_y);
            for segment in &mut paragraph.lines[0].segments {
                segment.x = 185.0;
                segment.width = 50.0;
            }
            paragraph.block_bbox = Some((18.0, 288.0, 315.0, 378.0));
            paragraph
        };
        let pages = vec![vec![in_block("Answer 28", 343.0), in_block("Exercise 11", 288.0)]];
        let tables = vec![make_table_in_box("| Exercise 42 |", 24.0, 331.0, 321.0)];

        let document = assemble_internal_document(pages, &tables, None, &[], &Default::default());

        assert_eq!(page_element_labels(&document), ["Answer 28", "<table>", "Exercise 11"]);
    }

    /// A sideways scan's heading is a vertical column in the page frame: its x range can overlap
    /// a table's columns while the line spans the page, so it is not a line drawn under a table
    /// row and must not pull that table above the heading.
    #[test]
    fn test_vertical_heading_column_over_a_table_stays_first() {
        let mut heading = make_paragraph_at("Cedar Company Ledger Summary", None, 122.0);
        let segment = &mut heading.lines[0].segments[0];
        segment.x = 48.0;
        segment.y = 122.0;
        segment.width = 38.0;
        segment.height = 1393.0;
        heading.block_bbox = Some((48.0, 122.0, 86.0, 1515.0));
        let pages = vec![vec![heading]];
        let tables = [(50.16, 342.48), (420.0, 711.36)]
            .into_iter()
            .map(|(left, right)| {
                let mut table = make_table_in_box("| Cell |", left, right, 270.48);
                if let Some(bbox) = table.bounding_box.as_mut() {
                    bbox.y0 = 28.8;
                }
                table
            })
            .collect::<Vec<_>>();

        let document = assemble_internal_document(pages, &tables, None, &[], &Default::default());

        assert_eq!(
            page_element_labels(&document),
            ["Cedar Company Ledger Summary", "<table>", "<table>"]
        );
    }

    /// Gutenberg 33283 p59: a formula level with a table's top row, grouped with the lines above
    /// the table, keeps its block's place before the table.
    #[test]
    fn test_paragraph_level_with_a_tables_top_row_keeps_its_blocks_place() {
        let mut paragraph = make_paragraph_at("Third row formula", None, 315.0);
        for segment in &mut paragraph.lines[0].segments {
            segment.x = 185.0;
            segment.width = 50.0;
        }
        paragraph.block_bbox = Some((18.0, 315.0, 315.0, 378.0));
        let pages = vec![vec![make_paragraph_in_box("Answer 28", 360.0, 18.0, 315.0), paragraph]];
        let tables = vec![make_table_in_box("| Fourth row |", 24.0, 331.0, 321.0)];

        let document = assemble_internal_document(pages, &tables, None, &[], &Default::default());

        assert_eq!(
            page_element_labels(&document),
            ["Answer 28", "Third row formula", "<table>"]
        );
    }

    #[test]
    fn test_right_column_table_uses_right_column_vertical_boundary() {
        let pages = vec![vec![
            make_paragraph_in_box("Left top", 900.0, 40.0, 260.0),
            make_paragraph_in_box("Left bottom", 700.0, 40.0, 260.0),
            make_paragraph_in_box("Right top", 880.0, 340.0, 560.0),
            make_paragraph_in_box("Right bottom", 680.0, 340.0, 560.0),
        ]];
        let tables = vec![make_table_in_box("| Right column |", 350.0, 550.0, 800.0)];

        let document = assemble_internal_document(pages, &tables, None, &[], &Default::default());

        assert_eq!(
            page_element_labels(&document),
            ["Left top", "Left bottom", "Right top", "<table>", "Right bottom"]
        );
    }

    #[test]
    fn test_incomplete_paragraph_geometry_uses_conservative_page_boundary() {
        let pages = vec![vec![
            make_paragraph_in_box("Left top", 900.0, 40.0, 260.0),
            make_paragraph_at("Left bottom", None, 700.0),
            make_paragraph_in_box("Right top", 880.0, 340.0, 560.0),
            make_paragraph_in_box("Right bottom", 680.0, 340.0, 560.0),
        ]];
        let tables = vec![make_table_in_box("| Right column |", 350.0, 550.0, 800.0)];

        let document = assemble_internal_document(pages, &tables, None, &[], &Default::default());

        assert_eq!(
            page_element_labels(&document),
            ["Left top", "<table>", "Left bottom", "Right top", "Right bottom"]
        );
    }

    #[test]
    fn test_tables_beyond_page_count_appended() {
        let pages = vec![vec![make_paragraph("Page 1", None)]];
        let tables = vec![crate::types::Table {
            cells: vec![vec!["Extra".to_string()]],
            page_number: 5,
            bounding_box: None,
            ..Default::default()
        }];
        let doc = assemble_internal_document(pages, &tables, None, &[], &Default::default());
        assert!(doc.elements.iter().any(|e| e.text == "Page 1"));
        assert!(
            doc.tables
                .iter()
                .any(|t| crate::table_to_markdown(t).contains("| Extra |"))
        );
    }

    #[test]
    fn test_empty_table_markdown_not_rendered() {
        let pages = vec![vec![make_paragraph("Text", None)]];
        let tables = vec![crate::types::Table {
            cells: vec![],
            page_number: 1,
            bounding_box: None,
            ..Default::default()
        }];
        let doc = assemble_internal_document(pages, &tables, None, &[], &Default::default());
        assert!(doc.tables.is_empty() || doc.tables.iter().all(|t| crate::table_to_markdown(t).trim().is_empty()));
    }

    #[test]
    fn test_no_page_break_when_leading_page_empty() {
        let pages = vec![vec![], vec![make_paragraph("Content on page 2", None)]];
        let doc = assemble_internal_document(pages, &[], None, &[], &Default::default());
        assert!(
            !doc.elements.iter().any(|e| matches!(e.kind, ElementKind::PageBreak)),
            "Blank leading page should not produce a page break"
        );
        assert_eq!(
            doc.elements
                .iter()
                .filter(|e| matches!(e.kind, ElementKind::Paragraph))
                .count(),
            1
        );
    }

    #[test]
    fn test_no_page_break_when_trailing_page_empty() {
        let pages = vec![vec![make_paragraph("Content on page 1", None)], vec![]];
        let doc = assemble_internal_document(pages, &[], None, &[], &Default::default());
        assert!(
            !doc.elements.iter().any(|e| matches!(e.kind, ElementKind::PageBreak)),
            "Blank trailing page should not produce a page break"
        );
    }

    #[test]
    fn test_page_break_between_content_pages() {
        let pages = vec![
            vec![make_paragraph("Page 1", None)],
            vec![make_paragraph("Page 2", None)],
        ];
        let doc = assemble_internal_document(pages, &[], None, &[], &Default::default());
        assert!(
            doc.elements.iter().any(|e| matches!(e.kind, ElementKind::PageBreak)),
            "PageBreak should separate two content pages"
        );
    }

    #[test]
    fn test_no_page_break_single_page() {
        let pages = vec![vec![make_paragraph("Only page", None)]];
        let doc = assemble_internal_document(pages, &[], None, &[], &Default::default());
        assert!(
            !doc.elements.iter().any(|e| matches!(e.kind, ElementKind::PageBreak)),
            "Single page should not produce a page break"
        );
    }

    #[test]
    fn test_image_elements_injected_with_positions() {
        let pages = vec![vec![make_paragraph("Page with image", None)]];
        let image_positions = vec![(1u32, 0u32)];
        let doc = assemble_internal_document(pages, &[], None, &image_positions, &Default::default());

        let image_elems: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Image { .. }))
            .collect();
        assert_eq!(image_elems.len(), 1, "one image element should be injected");
        assert!(
            matches!(image_elems[0].kind, ElementKind::Image { image_index: 0 }),
            "image_index must match the position provided"
        );
    }

    #[test]
    fn test_image_ocr_text_appears_in_element() {
        use crate::types::ExtractedImage;
        use bytes::Bytes;
        use std::borrow::Cow;

        let pages = vec![vec![make_paragraph("Page with OCR image", None)]];
        let image_positions = vec![(1u32, 0u32)];
        let ocr_result = Box::new(crate::types::ExtractedDocument {
            content: "OCR extracted text".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        });
        let images = vec![ExtractedImage {
            data: Bytes::new(),
            format: Cow::Borrowed("png"),
            image_index: 0,
            page_number: Some(1),
            width: None,
            height: None,
            colorspace: None,
            bits_per_component: None,
            is_mask: false,
            description: None,
            ocr_result: Some(ocr_result),
            bounding_box: None,
            source_path: None,
            cluster_id: None,
            caption: None,
            qr_codes: Vec::new(),
            image_kind: None,
            kind_confidence: None,
        }];
        let doc = assemble_internal_document(pages, &[], Some(&images), &image_positions, &Default::default());
        let img_elem = doc
            .elements
            .iter()
            .find(|e| matches!(e.kind, ElementKind::Image { .. }))
            .unwrap();
        assert_eq!(img_elem.text, "OCR extracted text");
    }

    #[test]
    fn test_no_image_elements_with_empty_positions() {
        let pages = vec![vec![make_paragraph("No images here", None)]];
        let doc = assemble_internal_document(pages, &[], None, &[], &Default::default());

        let image_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Image { .. }))
            .count();
        assert_eq!(image_count, 0, "no image elements when positions is empty");
    }

    /// Build a minimal `ExtractedImage` with (or without) a bounding box, for
    /// exercising `interleave_images_into_page` via `assemble_internal_document`.
    fn make_image_at(
        image_index: u32,
        page_number: u32,
        bounding_box: Option<crate::types::BoundingBox>,
    ) -> crate::types::ExtractedImage {
        crate::types::ExtractedImage {
            data: bytes::Bytes::new(),
            format: std::borrow::Cow::Borrowed("png"),
            image_index,
            page_number: Some(page_number),
            width: None,
            height: None,
            colorspace: None,
            bits_per_component: None,
            is_mask: false,
            description: None,
            ocr_result: None,
            bounding_box,
            source_path: None,
            cluster_id: None,
            caption: None,
            qr_codes: Vec::new(),
            image_kind: None,
            kind_confidence: None,
        }
    }

    /// Element sequence including images, in reading order.
    fn page_elements_with_images(document: &InternalDocument) -> Vec<&str> {
        document
            .elements
            .iter()
            .filter_map(|element| match &element.kind {
                ElementKind::Paragraph => Some(element.text.as_str()),
                ElementKind::Image { .. } => Some("<image>"),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn test_positioned_image_is_interleaved_between_paragraphs_by_bbox() {
        // "Top" paragraph sits high on the page (top-y 900), "Bottom" sits low (top-y 300).
        // The image's top-y (600) falls strictly between them, so it must land between
        // the two paragraph elements in the assembled sequence, not after both.
        let pages = vec![vec![
            make_paragraph_in_box("Top", 900.0, 40.0, 560.0),
            make_paragraph_in_box("Bottom", 300.0, 40.0, 560.0),
        ]];
        let image_bbox = crate::types::BoundingBox {
            x0: 40.0,
            y0: 550.0,
            x1: 560.0,
            y1: 600.0,
        };
        let images = vec![make_image_at(0, 1, Some(image_bbox))];
        let image_positions = vec![(1u32, 0u32)];

        let document = assemble_internal_document(pages, &[], Some(&images), &image_positions, &Default::default());

        let labels = page_elements_with_images(&document);
        assert_eq!(
            labels,
            vec!["Top", "<image>", "Bottom"],
            "image must be interleaved strictly between the two paragraphs, got {labels:?}"
        );

        let top_idx = document
            .elements
            .iter()
            .position(|e| e.text == "Top")
            .expect("Top paragraph must be present");
        let image_idx = document
            .elements
            .iter()
            .position(|e| matches!(e.kind, ElementKind::Image { .. }))
            .expect("image element must be present");
        let bottom_idx = document
            .elements
            .iter()
            .position(|e| e.text == "Bottom")
            .expect("Bottom paragraph must be present");
        assert!(
            top_idx < image_idx && image_idx < bottom_idx,
            "image index ({image_idx}) must be strictly between Top ({top_idx}) and Bottom ({bottom_idx})"
        );
    }

    #[test]
    fn test_image_without_bbox_falls_back_to_append_after_text() {
        // No bounding_box on the image (as when xberg_native_pdf's capped fast path is used, or on
        // the pure-heuristic path with no spatial data) must reproduce the pre-existing
        // append-after-text behavior exactly, and must never panic.
        let pages = vec![vec![
            make_paragraph_in_box("Top", 900.0, 40.0, 560.0),
            make_paragraph_in_box("Bottom", 300.0, 40.0, 560.0),
        ]];
        let images = vec![make_image_at(0, 1, None)];
        let image_positions = vec![(1u32, 0u32)];

        let document = assemble_internal_document(pages, &[], Some(&images), &image_positions, &Default::default());

        let labels = page_elements_with_images(&document);
        assert_eq!(
            labels,
            vec!["Top", "Bottom", "<image>"],
            "image without a bounding_box must append after all page text, got {labels:?}"
        );
    }

    #[test]
    fn test_positioned_image_prefers_paragraph_in_same_column() {
        let pages = vec![vec![
            make_paragraph_in_box("Left top", 900.0, 40.0, 280.0),
            make_paragraph_in_box("Left bottom", 300.0, 40.0, 280.0),
            make_paragraph_in_box("Right top", 880.0, 320.0, 560.0),
            make_paragraph_in_box("Right bottom", 280.0, 320.0, 560.0),
        ]];
        let image_bbox = crate::types::BoundingBox {
            x0: 320.0,
            y0: 550.0,
            x1: 560.0,
            y1: 600.0,
        };
        let images = vec![make_image_at(0, 1, Some(image_bbox))];

        let document = assemble_internal_document(pages, &[], Some(&images), &[(1, 0)], &Default::default());

        assert_eq!(
            page_elements_with_images(&document),
            vec!["Left top", "Left bottom", "Right top", "<image>", "Right bottom"]
        );
    }

    #[test]
    fn test_positioned_images_preserve_source_order_at_same_target() {
        let pages = vec![vec![
            make_paragraph_in_box("Top", 900.0, 40.0, 560.0),
            make_paragraph_in_box("Bottom", 300.0, 40.0, 560.0),
        ]];
        let image_bbox = crate::types::BoundingBox {
            x0: 40.0,
            y0: 550.0,
            x1: 560.0,
            y1: 600.0,
        };
        let images = vec![
            make_image_at(0, 1, Some(image_bbox)),
            make_image_at(1, 1, Some(image_bbox)),
        ];

        let document = assemble_internal_document(pages, &[], Some(&images), &[(1, 0), (1, 1)], &Default::default());
        let image_indices: Vec<u32> = document
            .elements
            .iter()
            .filter_map(|element| match element.kind {
                ElementKind::Image { image_index } => Some(image_index),
                _ => None,
            })
            .collect();

        assert_eq!(image_indices, vec![0, 1]);
    }

    #[test]
    fn test_image_below_left_column_stays_before_next_column() {
        let pages = vec![vec![
            make_paragraph_in_box("Left top", 900.0, 40.0, 280.0),
            make_paragraph_in_box("Left bottom", 500.0, 40.0, 280.0),
            make_paragraph_in_box("Right top", 880.0, 320.0, 560.0),
            make_paragraph_in_box("Right bottom", 480.0, 320.0, 560.0),
        ]];
        let image_bbox = crate::types::BoundingBox {
            x0: 40.0,
            y0: 320.0,
            x1: 280.0,
            y1: 380.0,
        };
        let images = vec![make_image_at(0, 1, Some(image_bbox))];

        let document = assemble_internal_document(pages, &[], Some(&images), &[(1, 0)], &Default::default());

        assert_eq!(
            page_elements_with_images(&document),
            vec!["Left top", "Left bottom", "<image>", "Right top", "Right bottom"]
        );
    }

    #[test]
    fn test_image_below_right_column_appends_after_that_column() {
        let pages = vec![vec![
            make_paragraph_in_box("Left top", 900.0, 40.0, 280.0),
            make_paragraph_in_box("Left bottom", 500.0, 40.0, 280.0),
            make_paragraph_in_box("Right top", 880.0, 320.0, 560.0),
            make_paragraph_in_box("Right bottom", 480.0, 320.0, 560.0),
        ]];
        let image_bbox = crate::types::BoundingBox {
            x0: 320.0,
            y0: 320.0,
            x1: 560.0,
            y1: 380.0,
        };
        let images = vec![make_image_at(0, 1, Some(image_bbox))];

        let document = assemble_internal_document(pages, &[], Some(&images), &[(1, 0)], &Default::default());

        assert_eq!(
            page_elements_with_images(&document),
            vec!["Left top", "Left bottom", "Right top", "Right bottom", "<image>"]
        );
    }

    #[test]
    fn test_image_between_layout_columns_stays_outside_next_group() {
        let column_path = |id| LayoutRegionPath {
            root: LayoutRegionTag {
                id,
                class_name: Some(LayoutHintClass::Text),
            },
            child: None,
        };
        let mut left_top = make_paragraph_in_box("Left top", 900.0, 40.0, 280.0);
        left_top.layout_region_path = Some(column_path(1));
        let mut left_bottom = make_paragraph_in_box("Left bottom", 500.0, 40.0, 280.0);
        left_bottom.layout_region_path = Some(column_path(1));
        let mut right_top = make_paragraph_in_box("Right top", 880.0, 320.0, 560.0);
        right_top.layout_region_path = Some(column_path(2));
        let mut right_bottom = make_paragraph_in_box("Right bottom", 480.0, 320.0, 560.0);
        right_bottom.layout_region_path = Some(column_path(2));
        let pages = vec![vec![left_top, left_bottom, right_top, right_bottom]];
        let left_image_bbox = crate::types::BoundingBox {
            x0: 40.0,
            y0: 320.0,
            x1: 280.0,
            y1: 380.0,
        };
        let right_image_bbox = crate::types::BoundingBox {
            x0: 320.0,
            y0: 320.0,
            x1: 560.0,
            y1: 380.0,
        };
        let images = vec![
            make_image_at(0, 1, Some(left_image_bbox)),
            make_image_at(1, 1, Some(right_image_bbox)),
        ];

        let document = assemble_internal_document(pages, &[], Some(&images), &[(1, 0), (1, 1)], &Default::default());
        let index_of_text = |text: &str| {
            document
                .elements
                .iter()
                .position(|element| element.text == text)
                .expect("paragraph must be present")
        };
        let image_element_index = |expected_image_index| {
            document
                .elements
                .iter()
                .position(|element| {
                    matches!(
                        element.kind,
                        ElementKind::Image { image_index } if image_index == expected_image_index
                    )
                })
                .expect("image must be present")
        };
        let left_image_index = image_element_index(0);
        let right_image_index = image_element_index(1);
        let group_ends = document
            .elements
            .iter()
            .enumerate()
            .filter_map(|(index, element)| (element.kind == ElementKind::GroupEnd).then_some(index))
            .collect::<Vec<_>>();
        let group_starts = document
            .elements
            .iter()
            .enumerate()
            .filter_map(|(index, element)| (element.kind == ElementKind::GroupStart).then_some(index))
            .collect::<Vec<_>>();

        assert_eq!(group_starts.len(), 2);
        assert_eq!(group_ends.len(), 2);
        assert!(
            index_of_text("Left bottom") < left_image_index
                && left_image_index < group_ends[0]
                && group_ends[0] < group_starts[1]
                && group_starts[1] < index_of_text("Right top"),
            "left-column image must remain inside the left group and before the right group: {:?}",
            document.elements.iter().map(|element| element.kind).collect::<Vec<_>>()
        );
        assert!(
            index_of_text("Right bottom") < right_image_index && right_image_index < group_ends[1],
            "right-column image must remain inside the final group: {:?}",
            document.elements.iter().map(|element| element.kind).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_caption_skipped_in_main_flow() {
        let para1 = make_paragraph("Main text", None);
        let mut caption = make_paragraph("Caption text", None);
        caption.caption_for = Some(0);
        let pages = vec![vec![para1, caption]];
        let doc = assemble_internal_document(pages, &[], None, &[], &Default::default());
        assert!(doc.elements.iter().any(|e| e.text == "Main text"));
        assert!(doc.elements.iter().any(|e| e.text == "Caption text"));
    }

    fn bold_segment(text: &str) -> SegmentData {
        SegmentData {
            is_bold: true,
            ..plain_segment(text)
        }
    }

    fn italic_segment(text: &str) -> SegmentData {
        SegmentData {
            is_italic: true,
            ..plain_segment(text)
        }
    }

    #[test]
    fn test_bold_list_annotation_is_shifted_after_unicode_bullet() {
        let lines = vec![PdfLine {
            native_scripts: Vec::new(),
            segments: vec![bold_segment("• Bold item")],
            baseline_y: Some(700.0),
            dominant_font_size: 12.0,
            is_bold: true,
            is_monospace: false,
            end: Default::default(),
        }];
        let word_count = PdfParagraph::compute_word_count("", &lines);
        let paragraph = PdfParagraph {
            text: String::new(),
            lines,
            dominant_font_size: 12.0,
            heading_level: None,
            is_bold: true,
            is_list_item: true,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: None,
            word_count,
        };

        let document = assemble_internal_document(vec![vec![paragraph]], &[], None, &[], &Default::default());
        let item = document
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::ListItem { .. }))
            .expect("list item should be emitted");

        assert_eq!(item.text, "Bold item");
        assert!(!item.annotations.is_empty(), "bold annotation should be preserved");
        for annotation in &item.annotations {
            let start = annotation.start as usize;
            let end = annotation.end as usize;
            assert!(
                start < end && end <= item.text.len(),
                "invalid annotation: {annotation:?}"
            );
            assert!(item.text.is_char_boundary(start) && item.text.is_char_boundary(end));
        }
        let bold = item
            .annotations
            .iter()
            .find(|annotation| matches!(annotation.kind, AnnotationKind::Bold))
            .expect("bold annotation should be present");
        assert_eq!(&item.text[bold.start as usize..bold.end as usize], "Bold item");
    }

    #[test]
    fn ordered_marker_families_render_without_source_prefixes() {
        for (source, expected) in [
            ("a. alpha item", "alpha item"),
            ("I. Roman item", "Roman item"),
            ("(1) parenthesized item", "parenthesized item"),
            ("[1] bracketed item", "bracketed item"),
        ] {
            let mut paragraph = make_paragraph(source, None);
            paragraph.is_list_item = true;
            let document = assemble_internal_document(vec![vec![paragraph]], &[], None, &[], &Default::default());
            let item = document
                .elements
                .iter()
                .find(|element| matches!(element.kind, ElementKind::ListItem { .. }))
                .expect("list item should be emitted");

            assert_eq!(item.kind, ElementKind::ListItem { ordered: true }, "source: {source}");
            assert_eq!(item.text, expected, "source: {source}");
        }
    }

    #[test]
    fn split_ordered_marker_and_body_render_as_one_clean_item() {
        let lines = vec![PdfLine {
            native_scripts: Vec::new(),
            segments: vec![plain_segment("I."), plain_segment("Split body")],
            baseline_y: Some(700.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        }];
        let mut paragraph = make_paragraph("", None);
        paragraph.lines = lines;
        paragraph.is_list_item = true;

        let document = assemble_internal_document(vec![vec![paragraph]], &[], None, &[], &Default::default());
        let item = document
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::ListItem { .. }))
            .expect("list item should be emitted");

        assert_eq!(item.kind, ElementKind::ListItem { ordered: true });
        assert_eq!(item.text, "Split body");
    }

    #[test]
    fn test_w2a_inline_bold_and_italic_annotations_preserved() {
        let segments = vec![
            plain_segment("Normal "),
            bold_segment("bold"),
            plain_segment(" normal "),
            italic_segment("italic"),
            plain_segment(" normal"),
        ];

        let line = PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(700.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };

        let lines = vec![line];
        let word_count = PdfParagraph::compute_word_count("", &lines);
        let para = PdfParagraph {
            text: String::new(),
            lines,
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
            word_count,
        };

        let doc = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
        assert_eq!(doc.elements.len(), 1);

        let elem = &doc.elements[0];
        assert!(!elem.text.is_empty(), "Paragraph text should be populated");

        let has_bold = elem.annotations.iter().any(|a| matches!(a.kind, AnnotationKind::Bold));
        let has_italic = elem
            .annotations
            .iter()
            .any(|a| matches!(a.kind, AnnotationKind::Italic));

        assert!(
            has_bold,
            "Should have bold annotation; text: {}, annotations: {:?}",
            elem.text, elem.annotations
        );
        assert!(
            has_italic,
            "Should have italic annotation; text: {}, annotations: {:?}",
            elem.text, elem.annotations
        );
    }

    /// The producer half of the literal-list-label fix. `normalize_list_text`
    /// strips `"B."` off the item text so the text reads as content; without
    /// the `set_list_item_source_label` call in `push_paragraph_element` the
    /// label is gone for good and a renderer can only synthesize a position,
    /// silently renumbering clauses that the document cross-references by their
    /// printed label. Neutralise that call and this fails with `None`.
    #[test]
    fn ordered_list_item_keeps_its_literal_source_marker() {
        let mut para = make_paragraph("B. The Property shall be developed in substantial conformance.", None);
        para.is_list_item = true;

        let doc = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());

        let item = doc
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::ListItem { .. }))
            .expect("the paragraph should assemble into a ListItem element");

        assert_eq!(
            item.list_item_source_label(),
            Some("B."),
            "the stripped marker must be recorded, not discarded; text is {:?}",
            item.text
        );
        assert!(
            !item.text.starts_with("B."),
            "the marker must still be stripped from the item text; got {:?}",
            item.text
        );
    }

    #[test]
    fn test_w2a_consecutive_bold_segments_grouped() {
        let segments = vec![bold_segment("This"), bold_segment(" is"), bold_segment(" bold")];

        let line = PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(700.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };

        let lines = vec![line];
        let word_count = PdfParagraph::compute_word_count("", &lines);
        let para = PdfParagraph {
            text: String::new(),
            lines,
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
            word_count,
        };

        let doc = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
        let elem = &doc.elements[0];

        let bold_anns: Vec<_> = elem
            .annotations
            .iter()
            .filter(|a| matches!(a.kind, AnnotationKind::Bold))
            .collect();

        assert!(
            !bold_anns.is_empty(),
            "Should have at least one bold annotation; text: {}, annotations: {:?}",
            elem.text,
            elem.annotations
        );

        if !bold_anns.is_empty() {
            let bold = bold_anns[0];
            let coverage = (bold.end - bold.start) as usize;
            let text_len = elem.text.len();
            assert!(
                coverage >= text_len / 2,
                "Bold annotation should cover at least half the text; coverage: {}, text_len: {}",
                coverage,
                text_len
            );
        }
    }

    /// Build a heading paragraph that mirrors the production pipeline: both `text`
    /// and `lines` are populated.  `push_paragraph_element` prefers `para.text` when
    /// non-empty, so this exercises the code path that previously silently discarded
    /// merged content.
    fn make_production_h1(text: &str) -> PdfParagraph {
        let lines = text
            .split_whitespace()
            .enumerate()
            .map(|(i, word)| PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData {
                    vertical_writing: false,
                    text: word.to_string(),
                    x: i as f32 * 50.0,
                    y: 700.0,
                    width: 40.0,
                    height: 24.0,
                    font_size: 24.0,
                    is_bold: false,
                    is_italic: false,
                    is_monospace: false,
                    baseline_y: 700.0,
                    rotation_degrees: 0.0,
                    assigned_role: None,
                    ocr_heading_spans: None,
                    heading_text: None,
                    ink_extent: None,
                    inferred_space_offsets: Vec::new(),
                    text_style: None,
                }],
                baseline_y: Some(700.0),
                dominant_font_size: 24.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            })
            .collect::<Vec<_>>();
        let word_count = PdfParagraph::compute_word_count(text, &lines);
        PdfParagraph {
            text: text.to_string(),
            lines,
            dominant_font_size: 24.0,
            heading_level: Some(1),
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
    fn test_merged_h1_text_appears_in_assembled_document() {
        let merged_para = make_production_h1("KAISUN HOLDINGS LIMITED");
        let pages = vec![vec![merged_para]];
        let doc = assemble_internal_document(pages, &[], None, &[], &Default::default());

        assert_eq!(doc.elements.len(), 1);
        let heading = &doc.elements[0];
        assert!(
            matches!(heading.kind, ElementKind::Heading { level: 1 }),
            "expected Heading(1), got {:?}",
            heading.kind
        );
        assert!(
            heading.text.contains("KAISUN HOLDINGS"),
            "heading must contain first fragment; got: {:?}",
            heading.text
        );
        assert!(
            heading.text.contains("LIMITED"),
            "heading must contain second fragment; got: {:?}",
            heading.text
        );
    }

    #[test]
    fn test_separate_h1s_each_appear_in_assembled_document() {
        let pages = vec![vec![
            make_production_h1("HR 22"),
            make_production_h1("HR 28"),
            make_production_h1("HR 28/24"),
            make_production_h1("HR 36/30"),
        ]];
        let doc = assemble_internal_document(pages, &[], None, &[], &Default::default());

        let headings: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Heading { level: 1 }))
            .collect();
        assert_eq!(headings.len(), 4, "all four model-code headings must be present");
        let texts: Vec<&str> = headings.iter().map(|h| h.text.as_str()).collect();
        assert!(texts.contains(&"HR 22"), "HR 22 missing; headings: {texts:?}");
        assert!(texts.contains(&"HR 28"), "HR 28 missing; headings: {texts:?}");
        assert!(texts.contains(&"HR 28/24"), "HR 28/24 missing; headings: {texts:?}");
        assert!(texts.contains(&"HR 36/30"), "HR 36/30 missing; headings: {texts:?}");
    }

    #[test]
    fn collapse_inner_spaces_borrows_when_no_double_space() {
        let line = "  no double spaces here";
        let result = collapse_inner_spaces(line);
        assert!(matches!(result, Cow::Borrowed(_)), "should not allocate when unchanged");
        assert_eq!(result, line);
    }

    #[test]
    fn collapse_inner_spaces_allocates_and_collapses_when_double_space_present() {
        let line = "  has   extra    spaces";
        let result = collapse_inner_spaces(line);
        assert!(
            matches!(result, Cow::Owned(_)),
            "should allocate when spaces are collapsed"
        );
        assert_eq!(result, "  has extra spaces");
    }

    fn paragraph_text(document: &InternalDocument) -> &str {
        document
            .elements
            .iter()
            .find(|e| matches!(e.kind, ElementKind::Paragraph))
            .map(|e| e.text.as_str())
            .expect("a paragraph element should be emitted")
    }

    // xberg-io/xberg#1581: a suspended Dutch hyphen ("CV- en") welded into "CVen" because
    // `classify_line_break_hyphen` fired at the run boundary purely from the text pattern, without
    // checking whether the two runs actually sit on different visual lines.
    #[test]
    fn suspended_hyphen_across_style_run_boundary_is_not_welded() {
        let segments = vec![plain_segment("CV- "), bold_segment("en boiler")];
        let line = PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(700.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        let mut para = make_paragraph("", None);
        para.lines = vec![line];

        let document = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
        assert_eq!(paragraph_text(&document), "CV- en boiler");
    }

    // xberg-io/xberg#1581: the same weld, but for two segments split mid-line within one
    // style run (`onderhouds- en`), the site the issue traces to `join_line_texts_plain`'s
    // preceding-word lookup and the same-run branch of `extract_text_and_annotations`.
    #[test]
    fn suspended_hyphen_within_one_style_run_is_not_welded() {
        let segments = vec![
            plain_segment("onderhouds- "),
            plain_segment("en installatiewerkzaamheden"),
        ];
        let line = PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(700.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        let mut para = make_paragraph("", None);
        para.lines = vec![line];

        let document = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
        assert_eq!(paragraph_text(&document), "onderhouds- en installatiewerkzaamheden");
    }

    // xberg-io/xberg#1613: the line-break hyphen decision was purely typographic, with no access
    // to the lexical evidence `should_preserve_lexical_hyphen` exists to weigh -- so a compound
    // whose own hyphen lands on a line break was welded into a token that does not exist.
    // `long-term` and `cost-effective` are entries in `PRESERVED_LEXICAL_COMPOUNDS`, so these
    // need no witness collection and no corpus: the extractor already lists them as
    // must-preserve, and both lost the hyphen on this path.
    #[test]
    fn a_static_compound_hyphen_at_a_line_break_survives() {
        for (trailing, leading, expected) in [
            ("a long-", "term contract", "a long-term contract"),
            ("a cost-", "effective option", "a cost-effective option"),
        ] {
            let first = PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData {
                    baseline_y: 700.0,
                    ..plain_segment(trailing)
                }],
                baseline_y: Some(700.0),
                dominant_font_size: 12.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            };
            let second = PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData {
                    baseline_y: 685.0,
                    ..plain_segment(leading)
                }],
                baseline_y: Some(685.0),
                dominant_font_size: 12.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            };
            let mut para = make_paragraph("", None);
            para.lines = vec![first, second];

            let document = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
            assert_eq!(paragraph_text(&document), expected);
        }
    }

    // The other half of the rule: a word the wrap genuinely broke must still be rejoined.
    // Without this, "preserve the hyphen" degenerates into "never dehyphenate".
    #[test]
    fn a_genuine_wrap_hyphen_at_a_line_break_is_still_joined() {
        let first = PdfLine {
            native_scripts: Vec::new(),
            segments: vec![SegmentData {
                baseline_y: 700.0,
                ..plain_segment("adjuvant Mon-")
            }],
            baseline_y: Some(700.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        let second = PdfLine {
            native_scripts: Vec::new(),
            segments: vec![SegmentData {
                baseline_y: 685.0,
                ..plain_segment("tanide was used")
            }],
            baseline_y: Some(685.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        let mut para = make_paragraph("", None);
        para.lines = vec![first, second];

        let document = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
        assert_eq!(paragraph_text(&document), "adjuvant Montanide was used");
    }

    // The text of a line must not depend on which paragraph holds it. The same three lines,
    // grouped as one paragraph or split into two, must give the same words.
    #[test]
    fn the_words_of_wrapped_lines_do_not_depend_on_the_paragraph_split() {
        let texts = ["adjuvant Mon-", "tanide was used", "in the study"];
        let paragraph_of = |lines: std::ops::Range<usize>| {
            let mut paragraph = make_paragraph_at("", None, 700.0);
            paragraph.lines = lines
                .map(|i| {
                    make_paragraph_at(texts[i], None, 700.0 - 15.0 * i as f32)
                        .lines
                        .remove(0)
                })
                .collect();
            paragraph
        };
        let words_of = |paragraphs: Vec<PdfParagraph>| -> Vec<String> {
            let document = assemble_internal_document(vec![paragraphs], &[], None, &[], &Default::default());
            document
                .elements
                .iter()
                .filter(|e| matches!(e.kind, ElementKind::Paragraph))
                .flat_map(|e| e.text.split_whitespace().map(str::to_owned))
                .collect()
        };

        let one_paragraph = words_of(vec![paragraph_of(0..3)]);
        for split in 1..3 {
            let two_paragraphs = words_of(vec![paragraph_of(0..split), paragraph_of(split..3)]);
            assert_eq!(two_paragraphs, one_paragraph, "split after line {split}");
        }
    }

    fn single_segment_line(text: &str, baseline_y: f32) -> PdfLine {
        PdfLine {
            native_scripts: Vec::new(),
            segments: vec![SegmentData {
                baseline_y,
                ..plain_segment(text)
            }],
            baseline_y: Some(baseline_y),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        }
    }

    fn paragraph_from_lines(lines: impl IntoIterator<Item = PdfLine>) -> PdfParagraph {
        let mut paragraph = make_paragraph_at("", None, 700.0);
        paragraph.lines = lines.into_iter().collect();
        paragraph
    }

    fn paragraph_words(paragraphs: Vec<PdfParagraph>) -> Vec<String> {
        let document = assemble_internal_document(vec![paragraphs], &[], None, &[], &Default::default());
        document
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Paragraph))
            .flat_map(|e| e.text.split_whitespace().map(str::to_owned))
            .collect()
    }

    fn assert_split_preserves_words(lines: &[PdfLine], expected: &[&str]) {
        let one = paragraph_words(vec![paragraph_from_lines(lines.to_vec())]);
        assert_eq!(one, expected);
        for split in 1..lines.len() {
            let two = paragraph_words(vec![
                paragraph_from_lines(lines[..split].to_vec()),
                paragraph_from_lines(lines[split..].to_vec()),
            ]);
            assert_eq!(two, one, "split after line {split}");
        }
    }

    fn column_segment(text: &str, x: f32, width: f32, baseline_y: f32) -> SegmentData {
        SegmentData {
            x,
            width,
            y: baseline_y,
            baseline_y,
            ..plain_segment(text)
        }
    }

    fn column_line(segments: Vec<SegmentData>, baseline_y: f32) -> PdfLine {
        PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(baseline_y),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        }
    }

    #[test]
    fn a_hyphen_on_a_right_column_line_does_not_join_the_left_column_line_below() {
        let upper = paragraph_from_lines([column_line(
            vec![
                column_segment(
                    "given γ ≥ 0, with maximum actuator noise, and minimum",
                    50.0,
                    220.0,
                    660.0,
                ),
                column_segment(
                    "feedback controller is able to achieve the user specified-",
                    320.0,
                    220.0,
                    660.0,
                ),
            ],
            660.0,
        )]);
        let lower = paragraph_from_lines([column_line(
            vec![column_segment(
                "control magnitude and rate, is given by the following convex",
                50.0,
                220.0,
                646.0,
            )],
            646.0,
        )]);

        let document = assemble_internal_document(vec![vec![upper, lower]], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(
            paragraphs.len(),
            2,
            "the right-column hyphen must not reach across the gutter"
        );
        assert!(
            paragraphs[0].text.ends_with("specified-"),
            "got {:?}",
            paragraphs[0].text
        );
        assert_eq!(
            paragraphs[1].text,
            "control magnitude and rate, is given by the following convex"
        );
        assert!(
            !document
                .elements
                .iter()
                .any(|element| element.text.contains("specifiedcontrol")),
            "the cross-column weld must be gone"
        );
    }

    /// A Course in Machine Learning, page 83: a line of the side column follows the hyphen.
    #[test]
    fn a_hyphen_does_not_join_a_line_of_the_other_column() {
        let single =
            |text: &str, x: f32, baseline: f32| column_line(vec![column_segment(text, x, 200.0, baseline)], baseline);
        let words = paragraph_words(vec![paragraph_from_lines([
            single("these problems is as (undi-", 50.0, 660.0),
            single("time. Cast the following", 280.0, 660.2),
        ])]);
        assert!(!words.iter().any(|word| word.contains("unditime")), "{words:?}");
        // The lines of the two columns can stand a few points apart.
        let words = paragraph_words(vec![paragraph_from_lines([
            single("the cleft are summa-", 50.0, 660.0),
            single("they are technical", 280.0, 656.0),
        ])]);
        assert!(!words.iter().any(|word| word.contains("summathey")), "{words:?}");
        // arXiv 2311.15453, page 4: the caption to the left is five points lower.
        let words = paragraph_words(vec![paragraph_from_lines([
            single("that these profiles are associ-", 315.0, 400.1),
            single("step restoration. Orange line", 54.0, 395.1),
        ])]);
        assert!(!words.iter().any(|word| word.contains("associstep")), "{words:?}");
        // At the head of the column to the right the word goes on.
        let words = paragraph_words(vec![paragraph_from_lines([
            single("the cleft are summa-", 50.0, 100.0),
            single("rized to one pulse", 280.0, 700.0),
        ])]);
        assert!(words.contains(&"summarized".to_owned()), "{words:?}");
    }

    /// A Course in Machine Learning, page 117: a bold letter before the tail makes the tail a run of its own.
    #[test]
    fn a_hyphen_joins_the_line_below_a_tail_that_follows_a_run_of_another_style() {
        let words = paragraph_words(vec![paragraph_from_lines([
            column_line(vec![column_segment("cor-", 356.1, 16.9, 500.0)], 500.0),
            column_line(
                vec![column_segment(
                    "responding to the first layer weights and a vector of weights",
                    72.0,
                    267.1,
                    486.1,
                )],
                486.1,
            ),
        ])]);
        assert_eq!(words.first().map(String::as_str), Some("corresponding"), "{words:?}");
    }

    /// IRS Publication 590-B, page 29: the line starts with a run of its own before this tail.
    #[test]
    fn a_hyphen_joins_a_short_last_line_left_of_the_tail_it_follows() {
        let words = paragraph_words(vec![paragraph_from_lines([
            column_line(
                vec![column_segment("the following distribu-", 96.0, 200.0, 660.0)],
                660.0,
            ),
            column_line(vec![column_segment("tions:", 42.0, 24.0, 648.5)], 648.5),
        ])]);
        assert_eq!(words.last().map(String::as_str), Some("distributions:"), "{words:?}");

        // A wide space in justified text, with a short last line, is no gutter.
        let first = column_line(
            vec![
                column_segment("the words of this line stand", 50.0, 180.0, 660.0),
                column_segment("apart, undi-", 242.0, 60.0, 660.0),
            ],
            660.0,
        );
        let last = column_line(vec![column_segment("rected.", 50.0, 40.0, 646.0)], 646.0);
        let words = paragraph_words(vec![paragraph_from_lines([first, last])]);
        assert_eq!(words.last().map(String::as_str), Some("undirected."), "{words:?}");
    }

    #[test]
    fn a_hyphen_does_not_cross_a_sub_ten_point_gutter_without_a_page_corridor() {
        let left_above = column_segment(
            "given γ ≥ 0, with maximum actuator noise, and minimum",
            50.0,
            220.0,
            660.0,
        );
        let right_above = column_segment(
            "feedback controller is able to achieve the user specified-",
            278.0,
            220.0,
            660.0,
        );
        let left_below = column_segment(
            "control magnitude and rate, is given by the following convex",
            50.0,
            220.0,
            646.0,
        );
        let corridor = super::super::pipeline::page_column_corridor_segments([&left_above, &right_above, &left_below]);
        assert!(
            corridor.is_none(),
            "an 8pt gutter is below the page corridor floor: {corridor:?}"
        );
        let upper = paragraph_from_lines([column_line(vec![left_above, right_above], 660.0)]);
        let lower = paragraph_from_lines([column_line(vec![left_below], 646.0)]);

        let document = assemble_internal_document(vec![vec![upper, lower]], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(
            paragraphs.len(),
            2,
            "the band fallback must reject the opposite column when no corridor exists"
        );
        assert!(
            paragraphs[0].text.ends_with("specified-"),
            "got {:?}",
            paragraphs[0].text
        );
        assert!(
            !document
                .elements
                .iter()
                .any(|element| element.text.contains("specifiedcontrol")),
            "the cross-column weld must be gone without a page corridor"
        );
    }

    #[test]
    fn a_soft_hyphen_does_not_join_a_gapped_opposite_column_on_the_same_line() {
        let previous = column_segment("the open approxi\u{00ad}", 50.0, 30.0, 660.0);
        let next = column_segment("mately closes here", 320.0, 30.0, 660.0);
        let corridor = super::super::pipeline::page_column_corridor_segments([&previous, &next]);
        assert!(corridor.is_none(), "the wide gutter is not a qualifying page corridor");
        let first = paragraph_from_lines([column_line(vec![previous], 660.0)]);
        let second = paragraph_from_lines([column_line(vec![next], 660.0)]);

        let document = assemble_internal_document(vec![vec![first, second]], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(paragraphs.len(), 2, "a same-line gap must keep opposite columns apart");
        assert!(
            !document
                .elements
                .iter()
                .any(|element| element.text.contains("approximately")),
            "the soft-hyphen weld must not cross the same-line gap"
        );
    }

    #[test]
    fn a_same_line_join_tolerates_font_size_change_and_baseline_jitter() {
        let mut previous = column_segment("Alt-", 50.0, 30.0, 660.0);
        previous.font_size = 12.0;
        previous.height = 12.0;
        let mut next = column_segment("return", 80.0, 60.0, 660.2);
        next.font_size = 16.0;
        next.height = 16.0;
        let first = paragraph_from_lines([column_line(vec![previous], 660.0)]);
        let second = paragraph_from_lines([column_line(vec![next], 660.2)]);

        let document = assemble_internal_document(vec![vec![first, second]], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(paragraphs.len(), 1, "abutting same-line runs stay in one paragraph");
        assert_eq!(paragraphs[0].text, "Alt-return");
    }

    #[test]
    fn geometry_less_same_baseline_different_sizes_keep_the_text_only_decision() {
        let mut previous = column_segment("Alt-", 0.0, 0.0, 660.0);
        previous.font_size = 12.0;
        let mut next = column_segment("return", 0.0, 0.0, 660.0);
        next.font_size = 16.0;
        let first = paragraph_from_lines([column_line(vec![previous], 660.0)]);
        let second = paragraph_from_lines([column_line(vec![next], 660.0)]);

        let document = assemble_internal_document(vec![vec![first, second]], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(
            paragraphs.len(),
            1,
            "missing extents fall back to the text-only decision"
        );
        assert_eq!(paragraphs[0].text, "Alt-return");
    }

    fn column_break_page(right_x: f32) -> Vec<PdfParagraph> {
        let left = paragraph_from_lines([
            column_line(
                vec![column_segment(
                    "writes each value into a book and reads it again when the",
                    50.0,
                    236.0,
                    117.0,
                )],
                117.0,
            ),
            column_line(
                vec![column_segment(
                    "wind turns to the north so that nobody has to guess con-",
                    50.0,
                    238.0,
                    81.0,
                )],
                81.0,
            ),
        ]);
        let right = paragraph_from_lines([
            column_line(
                vec![column_segment(
                    "tradictory what the weather was on that day and the notes",
                    right_x,
                    236.0,
                    476.0,
                )],
                476.0,
            ),
            column_line(
                vec![column_segment(
                    "town the keeper of the tower writes each value into a",
                    right_x + 20.0,
                    218.0,
                    285.0,
                )],
                285.0,
            ),
        ]);
        vec![left, right]
    }

    #[test]
    fn a_hyphen_at_the_foot_of_the_left_column_joins_the_top_of_the_right_column() {
        let page = column_break_page(309.0);
        let corridor = super::super::pipeline::page_column_corridor_segments(
            page.iter()
                .flat_map(|paragraph| paragraph.lines.iter())
                .flat_map(|line| line.segments.iter()),
        );
        assert!(corridor.is_some(), "the two-column page has a corridor: {corridor:?}");

        let document = assemble_internal_document(vec![page], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(paragraphs.len(), 1, "the two column pieces join into one paragraph");
        assert!(
            paragraphs[0].text.contains("guess contradictory what"),
            "got {:?}",
            paragraphs[0].text
        );
    }

    #[test]
    fn the_column_break_join_does_not_require_a_page_corridor() {
        let page = column_break_page(294.0);
        let corridor = super::super::pipeline::page_column_corridor_segments(
            page.iter()
                .flat_map(|paragraph| paragraph.lines.iter())
                .flat_map(|line| line.segments.iter()),
        );
        assert!(corridor.is_none(), "a 6pt gutter leaves no page corridor: {corridor:?}");

        let document = assemble_internal_document(vec![page], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(paragraphs.len(), 1);
        assert!(
            paragraphs[0].text.contains("guess contradictory what"),
            "got {:?}",
            paragraphs[0].text
        );
    }

    #[test]
    fn an_inline_superscript_on_the_top_right_line_does_not_reject_the_column_break_join() {
        let mut page = column_break_page(309.0);
        let mut superscript = column_segment("1", 309.0 + 236.0, 4.0, 482.0);
        superscript.font_size = 7.0;
        superscript.height = 7.0;
        page[1].lines[0].segments.push(superscript);

        let document = assemble_internal_document(vec![page], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(
            paragraphs.len(),
            1,
            "the raised superscript segment must not move the right column's top line"
        );
        assert!(
            paragraphs[0].text.contains("guess contradictory what"),
            "got {:?}",
            paragraphs[0].text
        );
    }

    #[test]
    fn an_inline_subscript_on_the_bottom_left_line_does_not_reject_the_column_break_join() {
        let mut page = column_break_page(309.0);
        let mut subscript = column_segment("2", 50.0, 4.0, 77.0);
        subscript.font_size = 7.0;
        subscript.height = 7.0;
        page[0].lines[1].segments.insert(0, subscript);

        let document = assemble_internal_document(vec![page], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(
            paragraphs.len(),
            1,
            "the lowered subscript segment must not move the left column's bottom line"
        );
        assert!(
            paragraphs[0].text.contains("guess contradictory what"),
            "got {:?}",
            paragraphs[0].text
        );
    }

    #[test]
    fn a_right_column_line_above_the_continuation_does_not_join_the_left_hyphen() {
        let mut page = column_break_page(309.0);
        page.push(paragraph_from_lines([column_line(
            vec![column_segment(
                "a right column line above the continuation",
                329.0,
                218.0,
                490.0,
            )],
            490.0,
        )]));

        let document = assemble_internal_document(vec![page], &[], None, &[], &Default::default());
        assert!(
            !document
                .elements
                .iter()
                .any(|element| element.text.contains("contradictory")),
            "a continuation below the top right-column line must not carry the word"
        );
        assert!(
            document.elements.iter().any(|element| element.text.ends_with("con-")),
            "the hyphen stays when the right-column line is not the column top"
        );
    }

    #[test]
    fn a_hyphen_above_the_foot_of_the_left_column_does_not_join_the_right_column() {
        let mut page = column_break_page(309.0);
        page.push(paragraph_from_lines([column_line(
            vec![column_segment(
                "a later line at the foot of the left column",
                50.0,
                236.0,
                60.0,
            )],
            60.0,
        )]));

        let document = assemble_internal_document(vec![page], &[], None, &[], &Default::default());
        assert!(
            !document
                .elements
                .iter()
                .any(|element| element.text.contains("contradictory")),
            "only the last left-column line may carry a word into the right column"
        );
        assert!(
            document.elements.iter().any(|element| element.text.ends_with("con-")),
            "the hyphen stays on the line that did not end its column"
        );
    }

    #[test]
    fn a_hyphen_joins_the_next_line_in_the_same_column() {
        let upper = paragraph_from_lines([column_line(
            vec![column_segment("the method instal-", 320.0, 220.0, 660.0)],
            660.0,
        )]);
        let lower = paragraph_from_lines([column_line(
            vec![column_segment("lation runs here", 320.0, 160.0, 646.0)],
            646.0,
        )]);
        let corridor = super::super::pipeline::page_column_corridor_segments(
            upper
                .lines
                .iter()
                .chain(lower.lines.iter())
                .flat_map(|line| line.segments.iter()),
        );
        assert!(corridor.is_none(), "one column has no page corridor: {corridor:?}");

        let document = assemble_internal_document(vec![vec![upper, lower]], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(
            paragraphs.len(),
            1,
            "a wrapped line in the same column must stay joined"
        );
        assert_eq!(paragraphs[0].text, "the method installation runs here");
    }

    #[test]
    fn a_kept_compound_hyphen_joins_across_a_paragraph_split() {
        let lines = [
            single_segment_line("a long-", 700.0),
            single_segment_line("term contract", 685.0),
            single_segment_line("today", 670.0),
        ];
        assert_split_preserves_words(&lines, &["a", "long-term", "contract", "today"]);
    }

    #[test]
    fn cjk_wrapped_lines_keep_their_words_across_a_paragraph_split() {
        let lines = [single_segment_line("散步", 700.0), single_segment_line("天气", 685.0)];
        assert_split_preserves_words(&lines, &["散步天气"]);
    }

    #[test]
    fn ordinary_wrapped_lines_keep_their_words_across_a_paragraph_split() {
        let lines = [
            single_segment_line("alpha beta", 700.0),
            single_segment_line("gamma delta", 685.0),
            single_segment_line("epsilon zeta", 670.0),
        ];
        assert_split_preserves_words(&lines, &["alpha", "beta", "gamma", "delta", "epsilon", "zeta"]);
    }

    #[test]
    fn a_raised_note_number_keeps_its_gap_across_a_paragraph_split() {
        let marker = SegmentData {
            x: 200.0,
            width: 4.0,
            height: 6.0,
            font_size: 6.0,
            baseline_y: 702.5,
            ..plain_segment("5")
        };
        let body = SegmentData {
            x: 206.0,
            width: 95.0,
            font_size: 10.0,
            ..plain_segment("survey that followed")
        };
        let second = PdfLine {
            native_scripts: Vec::new(),
            segments: vec![marker, body],
            baseline_y: Some(700.0),
            dominant_font_size: 10.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        let mut first = single_segment_line("Earlier line", 700.0);
        first.segments[0].width = 150.0;
        let lines = [first, second];
        assert_split_preserves_words(&lines, &["Earlier", "line", "5", "survey", "that", "followed"]);
    }

    #[test]
    fn korean_wrapped_lines_keep_their_spaces_across_a_paragraph_split() {
        let lines = [
            single_segment_line("오늘 아침에", 700.0),
            single_segment_line("공원에서 산책을 했다.", 685.0),
        ];
        assert_split_preserves_words(&lines, &["오늘", "아침에", "공원에서", "산책을", "했다."]);
    }

    #[test]
    fn finalizing_hyphens_moves_annotations_back_two_bytes_per_hyphen_before_them() {
        let text = "a cross\u{2011}page \u{2010} bold".to_string();
        let bold_start = text.find("bold").expect("fixture holds the bold word") as u32;
        let annotations = vec![
            TextAnnotation {
                start: 2,
                end: 14,
                kind: AnnotationKind::Italic,
            },
            TextAnnotation {
                start: bold_start,
                end: bold_start + 4,
                kind: AnnotationKind::Bold,
            },
        ];

        let mut element = crate::types::internal::InternalElement::text(ElementKind::Paragraph, text.as_str(), 0);
        element.annotations = annotations;
        element.attributes = Some(
            [(
                crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE.to_string(),
                text.clone(),
            )]
            .into_iter()
            .collect(),
        );

        super::super::pipeline::finalize_element_hyphens(&mut element);

        let (text, annotations) = (element.text.clone(), element.annotations.clone());
        assert_eq!(text, "a cross-page - bold");
        assert_eq!(
            element.attributes.as_ref().and_then(|attributes| attributes
                .get(crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE)
                .map(String::as_str)),
            Some("a cross-page - bold")
        );
        assert_eq!(
            &text[annotations[0].start as usize..annotations[0].end as usize],
            "cross-page"
        );
        assert_eq!(
            &text[annotations[1].start as usize..annotations[1].end as usize],
            "bold"
        );
    }

    // Some producers write every hyphen as U+2011 NON-BREAKING HYPHEN, wrap hyphens included
    // (`mem‑` / `ory`). An ASCII-only check left `mem- ory` in the output, splitting the word.
    #[test]
    fn a_unicode_wrap_hyphen_at_a_line_break_is_joined_and_a_compound_keeps_it() {
        for (trailing, leading, is_list_item, expected) in [
            (
                "the volatile mem\u{2011}",
                "ory of a host",
                false,
                "the volatile memory of a host",
            ),
            ("Android and An\u{2010}", "droid apps", true, "Android and Android apps"),
            ("a long\u{2011}", "term contract", false, "a long-term contract"),
        ] {
            let first = PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData {
                    baseline_y: 700.0,
                    ..plain_segment(trailing)
                }],
                baseline_y: Some(700.0),
                dominant_font_size: 12.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            };
            let second = PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData {
                    baseline_y: 685.0,
                    ..plain_segment(leading)
                }],
                baseline_y: Some(685.0),
                dominant_font_size: 12.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            };
            let mut para = make_paragraph("", None);
            para.lines = vec![first, second];
            para.is_list_item = is_list_item;

            let document = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
            let text = document
                .elements
                .iter()
                .find(|e| matches!(e.kind, ElementKind::Paragraph | ElementKind::ListItem { .. }))
                .map(|e| e.text.clone())
                .expect("the paragraph should be emitted");
            assert_eq!(text, expected);
        }
    }

    // Korean is written with a space between words. Both joins (`extract_text_and_annotations` for
    // a paragraph, `join_line_texts_plain` for a list item) keep the spaces a line draws between
    // Hangul words, and a line break between two Hangul words reads as a space whether or not the
    // page draws one there.
    #[test]
    fn hangul_words_keep_their_spaces_across_a_line_break() {
        for (trailing, leading, is_list_item) in [
            ("오늘 아침에 우리 집고양이와", "공원에서 산책을 했다.", false),
            ("오늘 아침에 우리 집고양이와", "공원에서 산책을 했다.", true),
            ("오늘 아침에 우리 집고양이와 ", "공원에서 산책을 했다.", false),
            ("오늘 아침에 우리 집고양이와 ", "공원에서 산책을 했다.", true),
        ] {
            let first = PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData {
                    baseline_y: 700.0,
                    ..plain_segment(trailing)
                }],
                baseline_y: Some(700.0),
                dominant_font_size: 12.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            };
            let second = PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData {
                    baseline_y: 685.0,
                    ..plain_segment(leading)
                }],
                baseline_y: Some(685.0),
                dominant_font_size: 12.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            };
            let mut para = make_paragraph("", None);
            para.lines = vec![first, second];
            para.is_list_item = is_list_item;

            let document = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
            let text = document
                .elements
                .iter()
                .find(|e| matches!(e.kind, ElementKind::Paragraph | ElementKind::ListItem { .. }))
                .map(|e| e.text.clone())
                .expect("the paragraph should be emitted");
            assert_eq!(text, "오늘 아침에 우리 집고양이와 공원에서 산책을 했다.");
        }
    }

    // Same defect via `join_line_texts_plain` (list items get their text from that path,
    // not `extract_text_and_annotations`).
    #[test]
    fn suspended_hyphen_is_not_welded_in_list_item_plain_join() {
        let segments = vec![plain_segment("montage- "), plain_segment("en installatiehandleiding")];
        let line = PdfLine {
            native_scripts: Vec::new(),
            segments,
            baseline_y: Some(700.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        let mut para = make_paragraph("", None);
        para.lines = vec![line];
        para.is_list_item = true;

        let document = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
        let item = document
            .elements
            .iter()
            .find(|e| matches!(e.kind, ElementKind::ListItem { .. }))
            .expect("list item should be emitted");
        assert_eq!(item.text, "montage- en installatiehandleiding");
    }

    // The control from the issue's own reproducer: a genuine line-wrap hyphen, where the
    // trailing and leading runs sit on different visual lines (baselines differ by more than
    // the inline-style tolerance), must still be rejoined. A fix that stops all dehyphenation
    // would pass the three tests above for the wrong reason.
    #[test]
    fn genuine_line_wrap_hyphen_still_joins_across_visual_line_break() {
        let line1 = PdfLine {
            native_scripts: Vec::new(),
            segments: vec![SegmentData {
                baseline_y: 700.0,
                ..plain_segment("Zie de installatie-")
            }],
            baseline_y: Some(700.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        let line2 = PdfLine {
            native_scripts: Vec::new(),
            segments: vec![SegmentData {
                baseline_y: 686.0,
                ..plain_segment("handleiding voor details")
            }],
            baseline_y: Some(686.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        let mut para = make_paragraph("", None);
        para.lines = vec![line1, line2];

        let document = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
        assert_eq!(paragraph_text(&document), "Zie de installatiehandleiding voor details");
    }

    // GH#4727: a hyphen before a bold run on the same visual line is text-layer content, not a
    // wrapped word's discretionary hyphen. One line with the two runs keeps the hyphen and the
    // bold run without inserting a space.
    #[test]
    fn a_hyphen_before_a_bold_run_on_one_line_stays_literal() {
        let line = PdfLine {
            native_scripts: Vec::new(),
            segments: vec![plain_segment("Alt-"), bold_segment("return")],
            baseline_y: Some(700.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        let mut para = make_paragraph("", None);
        para.lines = vec![line];

        let (text, annotations) = extract_text_and_annotations(&para, &Default::default());
        assert_eq!(text, "Alt-return");
        let bold: Vec<&str> = annotations
            .iter()
            .filter(|annotation| annotation.kind == AnnotationKind::Bold)
            .map(|annotation| &text[annotation.start as usize..annotation.end as usize])
            .collect();
        assert_eq!(bold, ["return"]);
    }

    // The paragraph grouper splits a bold run of a wrapped line into a new paragraph. The #4697
    // merge reunites the paragraphs, and the same-baseline line join must keep the hyphen as text
    // rather than treating the split as a wrapped hyphen to weld.
    #[test]
    fn a_hyphen_before_a_bold_run_split_into_paragraphs_keeps_the_hyphen() {
        let first = make_paragraph_at("Alt-", None, 660.0);
        let bold = SegmentData {
            baseline_y: 660.0,
            ..bold_segment("return")
        };
        let mut second = make_paragraph_at("", None, 660.0);
        second.lines[0].segments = vec![bold];

        let document = assemble_internal_document(vec![vec![first, second]], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(paragraphs.len(), 1, "a same-line bold run must not open a paragraph");
        assert_eq!(paragraphs[0].text, "Alt-return");
        let bold: Vec<&str> = paragraphs[0]
            .annotations
            .iter()
            .filter(|annotation| annotation.kind == AnnotationKind::Bold)
            .map(|annotation| &paragraphs[0].text[annotation.start as usize..annotation.end as usize])
            .collect();
        assert_eq!(bold, ["return"]);
    }

    // `join_line_texts_plain` is the unannotated path (headings, list items, formulas). Two
    // same-baseline line records carrying `Alt-` and `return` keep the hyphen and join without a
    // space there too.
    #[test]
    fn a_hyphen_before_a_bold_run_joins_without_space_in_the_plain_join() {
        let first = PdfLine {
            native_scripts: Vec::new(),
            segments: vec![SegmentData {
                baseline_y: 660.0,
                ..plain_segment("Alt-")
            }],
            baseline_y: Some(660.0),
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        };
        let second = PdfLine {
            native_scripts: Vec::new(),
            segments: vec![SegmentData {
                baseline_y: 660.0,
                ..bold_segment("return")
            }],
            baseline_y: Some(660.0),
            dominant_font_size: 12.0,
            is_bold: true,
            is_monospace: false,
            end: Default::default(),
        };
        assert_eq!(
            join_line_texts_plain(&[first, second], &Default::default()),
            "Alt-return"
        );
    }

    fn same_baseline_line_with(text: &str, bold: bool, x: f32, width: f32) -> PdfLine {
        let mut segment = SegmentData {
            x,
            width,
            baseline_y: 660.0,
            ..plain_segment(text)
        };
        segment.is_bold = bold;
        PdfLine {
            native_scripts: Vec::new(),
            segments: vec![segment],
            baseline_y: Some(660.0),
            dominant_font_size: 12.0,
            is_bold: bold,
            is_monospace: false,
            end: Default::default(),
        }
    }

    // GH#4727 review: the same-baseline hyphen literal only joins abutting runs. A visible
    // horizontal gap between `Alt-` and bold `Return` still reads as a space and keeps the two
    // paragraphs apart instead of fusing adjacent columns.
    #[test]
    fn a_hyphen_before_a_gapped_bold_return_keeps_the_space_and_paragraphs() {
        let hyphen_line = same_baseline_line_with("Alt-", false, 72.0, 30.0);
        let bold_line = same_baseline_line_with("Return", true, 105.0, 40.0);

        let mut para = make_paragraph("", None);
        para.lines = vec![hyphen_line.clone(), bold_line.clone()];
        let (text, _) = extract_text_and_annotations(&para, &Default::default());
        assert_eq!(text, "Alt- Return");

        let left = paragraph_from_lines([hyphen_line]);
        let right = paragraph_from_lines([bold_line]);
        let document = assemble_internal_document(vec![vec![left, right]], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(
            paragraphs.len(),
            2,
            "a visible horizontal gap must keep the paragraphs apart"
        );
        assert_eq!(paragraphs[0].text, "Alt-");
        assert_eq!(paragraphs[1].text, "Return");
    }

    // A soft hyphen is discretionary, not literal text. On a same-baseline style split it still
    // falls through to `classify_wrap` and welds the word.
    #[test]
    fn a_soft_hyphen_before_a_bold_run_falls_through_to_wrap() {
        let first = same_baseline_line_with("approxi\u{00ad}", false, 72.0, 30.0);
        let second = same_baseline_line_with("mately", true, 102.0, 30.0);

        assert_eq!(
            join_line_texts_plain(&[first.clone(), second.clone()], &Default::default()),
            "approximately"
        );
        let mut para = make_paragraph("", None);
        para.lines = vec![first, second];
        let (text, _) = extract_text_and_annotations(&para, &Default::default());
        assert_eq!(text, "approximately");
    }

    // Explicit whitespace at the same-baseline boundary outranks the literal hyphen join: the
    // space stays, the hyphen stays, and the pieces are not welded or merged.
    #[test]
    fn a_hyphen_before_a_bold_run_with_explicit_space_keeps_the_space() {
        let first = same_baseline_line_with("Alt- ", false, 72.0, 24.0);
        let second = same_baseline_line_with("return", true, 96.0, 30.0);

        assert_eq!(
            join_line_texts_plain(&[first.clone(), second.clone()], &Default::default()),
            "Alt- return"
        );
        let mut para = make_paragraph("", None);
        para.lines = vec![first.clone(), second.clone()];
        let (text, _) = extract_text_and_annotations(&para, &Default::default());
        assert_eq!(text, "Alt- return");

        let left = paragraph_from_lines([first]);
        let right = paragraph_from_lines([second]);
        let document = assemble_internal_document(vec![vec![left, right]], &[], None, &[], &Default::default());
        let paragraphs: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect();
        assert_eq!(
            paragraphs.len(),
            2,
            "explicit whitespace must keep the paragraphs apart"
        );
        assert_eq!(paragraphs[0].text, "Alt-");
        assert_eq!(paragraphs[1].text, "return");
    }

    #[test]
    fn a_unicode_hyphen_bullet_is_stripped_like_an_ascii_one() {
        for hyphen in ["-", "\u{2010}", "\u{2011}"] {
            assert_eq!(normalize_list_text(&format!("{hyphen} item")).0, "item");
            assert_eq!(normalize_list_text(&format!("{hyphen}  item")).0, " item");
            assert_eq!(normalize_list_text(&format!("{hyphen}item")).0, format!("{hyphen}item"));
        }
    }

    #[test]
    fn a_weld_at_a_style_run_boundary_ends_the_previous_run_before_the_continuation() {
        for hyphen in ["-", "\u{2011}"] {
            let first = PdfLine {
                native_scripts: Vec::new(),
                segments: vec![bold_segment(&format!("bold mem{hyphen}"))],
                baseline_y: Some(700.0),
                dominant_font_size: 12.0,
                is_bold: true,
                is_monospace: false,
                end: Default::default(),
            };
            let second = PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData {
                    baseline_y: 686.0,
                    ..plain_segment("ory follows")
                }],
                baseline_y: Some(686.0),
                dominant_font_size: 12.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            };
            let mut para = make_paragraph("", None);
            para.lines = vec![first, second];

            let (text, annotations) = extract_text_and_annotations(&para, &Default::default());

            assert_eq!(text, "bold memory follows");
            let bold: Vec<&str> = annotations
                .iter()
                .filter(|annotation| annotation.kind == AnnotationKind::Bold)
                .map(|annotation| &text[annotation.start as usize..annotation.end as usize])
                .collect();
            assert_eq!(bold, ["bold mem"], "hyphen {hyphen:?}");
        }
    }

    #[test]
    fn a_suspended_hyphen_or_uppercase_stem_at_a_line_break_is_not_welded() {
        for (trailing, leading, expected) in [
            ("both pre-", "and post-processing", "both pre- and post-processing"),
            ("many COVID-", "related cases", "many COVID-related cases"),
        ] {
            let wrapped_line = |text: &str, baseline_y: f32| PdfLine {
                native_scripts: Vec::new(),
                segments: vec![SegmentData {
                    baseline_y,
                    ..plain_segment(text)
                }],
                baseline_y: Some(baseline_y),
                dominant_font_size: 12.0,
                is_bold: false,
                is_monospace: false,
                end: Default::default(),
            };
            let mut para = make_paragraph("", None);
            para.lines = vec![wrapped_line(trailing, 700.0), wrapped_line(leading, 686.0)];

            let document = assemble_internal_document(vec![vec![para]], &[], None, &[], &Default::default());
            assert_eq!(paragraph_text(&document), expected);
        }
    }

    /// GH#1622 duplication finding, direction 1 (suppressed when carried): a paragraph
    /// whose text a positioned table's own grid actually contains must not also render as
    /// a separate paragraph -- observed directly on `ocr1599.pdf`'s sidebar/status table,
    /// which rendered its flattened source text as prose immediately before rendering the
    /// same content again as a correctly-gridded table.
    #[test]
    fn should_suppress_paragraph_fully_carried_by_a_positioned_table() {
        let table = make_table_in_box(
            "| Site | Samples | Status |\n| --- | --- | --- |\n| 01 | 6 | Complete |",
            40.0,
            560.0,
            800.0,
        );
        let paragraph = make_paragraph_in_box("Site Samples Status 01 6 Complete", 760.0, 40.0, 560.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        let labels = page_element_labels(&document);
        assert_eq!(
            labels,
            ["<table>"],
            "the flattened source paragraph must not survive alongside the table that carries it"
        );
    }

    /// GH#1622 duplication finding, direction 2 (negative control against over-deletion,
    /// mirroring GH#1616 from the other side): a paragraph that overlaps a table's bounding
    /// box but carries a word absent from the table's own grid text must survive -- the grid
    /// does not necessarily span every printed run inside its own bbox (GH#1616), so
    /// suppression on geometry alone would delete a column the grid left out.
    #[test]
    fn should_keep_paragraph_overlapping_a_table_bbox_but_not_carried_by_its_grid() {
        let table = make_table_in_box("| Site | Samples |\n| --- | --- |\n| 01 | 6 |", 40.0, 560.0, 800.0);
        let paragraph_text = "Site Samples Status Escalation 01 6 Complete-pending-review";
        let paragraph = make_paragraph_in_box(paragraph_text, 760.0, 40.0, 560.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        let labels = page_element_labels(&document);
        assert!(
            labels.contains(&paragraph_text),
            "a paragraph carrying text the grid does not represent must not be deleted, got {labels:?}"
        );
        assert!(labels.contains(&"<table>"));
    }

    #[test]
    fn should_keep_overlapping_decimal_paragraph_unless_the_table_carries_whole_values() {
        let paragraph_text = "14.3 (13.6)";
        for (cells, expected) in [
            (&["14", "3", "13", "6"][..], vec!["<table>", paragraph_text]),
            (&["(13.6)", "14.3"][..], vec!["<table>"]),
        ] {
            let markdown = format!("| {} |", cells.join(" | "));
            let mut table = make_table_in_box(&markdown, 40.0, 560.0, 800.0);
            table.cells = vec![cells.iter().map(|cell| (*cell).to_string()).collect()];
            let paragraph = make_paragraph_in_box(paragraph_text, 760.0, 40.0, 560.0);
            let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());
            let labels = page_element_labels(&document);
            assert_eq!(labels.len(), expected.len(), "unexpected elements: {labels:?}");
            assert!(expected.iter().all(|label| labels.contains(label)), "{labels:?}");
        }
    }

    #[test]
    fn should_suppress_decimal_residue_only_when_the_grid_carries_the_whole_values() {
        for (paragraph_text, cells, suppressed) in [
            (
                "216.0 338.0 245.0 054.0 505",
                &["0.216.0.338.0.245.0.054.0.505"][..],
                false,
            ),
            ("4.56 4.79 4.88 5.00", &["22.40", "27.67", "32.82", "23.14"][..], false),
            ("4.56 4.79 4.88 5.00", &["4.56", "4.79", "4.88", "5.00"][..], true),
            (
                "11.38 10.48 11.00 10.83",
                &["11.38", "10.48", "11.00", "10.83"][..],
                true,
            ),
        ] {
            let markdown = format!("| {} |", cells.join(" | "));
            let mut table = make_table_in_box(&markdown, 40.0, 560.0, 800.0);
            table.cells = vec![cells.iter().map(|cell| (*cell).to_string()).collect()];
            let paragraph = make_paragraph_in_box(paragraph_text, 760.0, 40.0, 560.0);
            let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());
            let labels = page_element_labels(&document);
            assert_eq!(labels.contains(&paragraph_text), !suppressed, "{labels:?}");
            assert!(labels.contains(&"<table>"), "{labels:?}");
        }
    }

    /// GH#1622: TATR's cell grid can reassemble the same words in a different order than the
    /// flattened source paragraph (row/column intersection is independent of OCR line order) --
    /// measured directly on `ocr1599.pdf`, where a substring match found no overlap between
    /// "Site Samples Status 01 6 Complete" (paragraph) and "Site 01 | Samples 6 | Status
    /// Complete" (table) and suppressed nothing. Token-multiset containment must still catch
    /// this reordering.
    #[test]
    fn should_suppress_paragraph_whose_words_the_table_reassembled_in_a_different_order() {
        let table = make_table_in_box(
            "| Site 01 | Samples 6 | Status Complete |\n| --- | --- | --- |",
            40.0,
            560.0,
            800.0,
        );
        let paragraph = make_paragraph_in_box("Site Samples Status 01 6 Complete", 760.0, 40.0, 560.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        let labels = page_element_labels(&document);
        assert_eq!(
            labels,
            ["<table>"],
            "a reordered-but-fully-carried paragraph must still be suppressed, got {labels:?}"
        );
    }

    /// GH#3942: the grid dropped `(R/W)` from the PEBS rows, and other rows hold `R` and `W`.
    /// Counted over the whole table every word of the paragraph is there, yet no row carries a
    /// line of it, so the paragraph is the only place `(R/W)` survives.
    #[test]
    fn should_keep_paragraph_whose_lines_no_single_row_carries() {
        let mut table = make_table_in_box("| 0 | Enable PEBS on IA32_PMC0 |", 40.0, 560.0, 800.0);
        table.cells = [
            ["0", "Enable PEBS on IA32_PMC0"],
            ["1", "Enable PEBS on IA32_PMC1"],
            ["32", "Enable Load Latency on IA32_PMC0 (R/W)"],
            ["33", "Enable Load Latency on IA32_PMC1 (R/W)"],
        ]
        .iter()
        .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
        .collect();
        let mut paragraph = make_paragraph_in_box("0 Enable PEBS on IA32_PMC0 (R/W)", 760.0, 40.0, 560.0);
        let mut second_line = paragraph.lines[0].clone();
        second_line.segments[0].text = "1 Enable PEBS on IA32_PMC1 (R/W)".to_string();
        second_line.segments[0].baseline_y = 748.0;
        second_line.baseline_y = Some(748.0);
        paragraph.lines.push(second_line);
        paragraph.block_bbox = Some((40.0, 736.0, 560.0, 760.0));

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        let labels = page_element_labels(&document);
        assert_eq!(labels.len(), 2, "the table and the paragraph: {labels:?}");
        assert!(labels.contains(&"<table>"), "{labels:?}");
        assert!(
            labels.iter().any(|label| label.contains("IA32_PMC1 (R/W)")),
            "the words no row carries must stay on the page: {labels:?}"
        );
    }

    /// A comma-grouped number is one token, so the digit groups of `1,914` and `2,473` do not stand in for
    /// the column numbers `1 2 3` that a page prints above the table. Counted as groups, one row holds two of
    /// each digit and carries the line, which was then deleted as a copy of that row.
    #[test]
    fn should_keep_a_row_of_column_numbers_that_the_digit_groups_of_one_row_spell() {
        let mut table = make_table_in_box("| placeholder |", 40.0, 560.0, 800.0);
        table.cells = vec![vec![
            "1,914".to_string(),
            "1,799".to_string(),
            "2,473".to_string(),
            "2,669".to_string(),
            "3,343".to_string(),
            "3,257".to_string(),
        ]];
        let paragraph = make_paragraph_in_box("1 2 3 1 2 3", 760.0, 40.0, 560.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        let labels = page_element_labels(&document);
        assert!(
            labels.contains(&"1 2 3 1 2 3"),
            "the column numbers were deleted: {labels:?}"
        );
        assert!(labels.contains(&"<table>"), "{labels:?}");
    }

    /// The control: the same grouped numbers, printed whole, are the row's text and are suppressed.
    #[test]
    fn should_suppress_a_paragraph_that_prints_the_grouped_numbers_of_one_row() {
        let mut table = make_table_in_box("| placeholder |", 40.0, 560.0, 800.0);
        table.cells = vec![vec!["1,914".to_string(), "2,473".to_string(), "3,343".to_string()]];
        let paragraph = make_paragraph_in_box("1,914 2,473 3,343", 760.0, 40.0, 560.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        assert_eq!(page_element_labels(&document), ["<table>"]);
    }

    /// A thousands group joins its number only after a digit, with exactly three digits after the comma.
    /// Each input below is decided by one clause of that rule.
    #[test]
    fn should_join_a_thousands_group_only_after_a_digit_and_with_exactly_three_digits() {
        let cases: [(&str, &[&str]); 6] = [
            ("1,914", &["1,914"]),
            ("1,914,000", &["1,914,000"]),
            ("a,914", &["a", "914"]),
            ("1,2345", &["1", "2345"]),
            ("1,23", &["1", "23"]),
            ("1,914,", &["1,914"]),
        ];
        for (text, expected) in cases {
            assert_eq!(table_coverage_tokens(text), expected, "tokens of {text:?}");
        }
    }

    /// A table that carries the page number of the whole document finds no page in a one-page
    /// assembly, so its text is written beside the paragraph that already holds it.
    #[cfg(feature = "ocr-pipeline")]
    #[test]
    fn should_number_the_tables_of_a_single_page_as_that_page() {
        let mut table = cells_table(&[&["Site", "42", "north"]]);
        table.page_number = 3;
        let paragraph = || make_paragraph_in_box("Site 42 north", 760.0, 40.0, 560.0);

        let tables = std::slice::from_ref(&table);
        let unnumbered = assemble_internal_document(vec![vec![paragraph()]], tables, None, &[], &Default::default());
        assert_eq!(page_element_labels(&unnumbered), ["Site 42 north", "<table>"]);

        let document = assemble_single_page_document(vec![paragraph()], tables, None);
        assert_eq!(page_element_labels(&document), ["<table>"]);
        assert_eq!(table.page_number, 3, "the caller's table keeps its number");
    }

    #[test]
    fn should_keep_a_paragraph_whose_value_signs_the_table_lacks() {
        for (paragraph_text, cells, suppressed) in [
            ("> 2.45 8.71", &["2.45", "8.71"][..], false),
            ("+2.45 8.71", &["2.45", "8.71"][..], false),
            ("~ 2.45 8.71", &["2.45", "8.71"][..], false),
            ("\u{2212}2.45 8.71", &["2.45", "8.71"][..], false),
            ("> 2.45 8.71", &[">", "2.45", "8.71"][..], true),
            ("\u{2212}2.45 8.71", &["-2.45", "8.71"][..], true),
            ("- 2.45 8.71", &["2.45", "8.71"][..], true),
            (">2.45 8.71", &["<2.45", "8.71"][..], false),
            ("+2.45 8.71", &["-2.45", "8.71"][..], false),
            ("-2.45 8.71", &["<2.45", "8.71"][..], false),
        ] {
            let table = cells_table(&[cells]);
            let paragraph = make_paragraph_in_box(paragraph_text, 760.0, 40.0, 560.0);
            let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());
            let labels = page_element_labels(&document);
            assert_eq!(labels.contains(&paragraph_text), !suppressed, "{labels:?}");
            assert!(labels.contains(&"<table>"), "{labels:?}");
        }
    }

    /// A recognizer reads one printed minus as `~` in the page text and `-` in the cell. The number
    /// is signed in both, so the row is not printed again. A number the table holds unsigned keeps
    /// the text.
    #[test]
    fn should_suppress_a_paragraph_that_misreads_the_sign_of_a_number_the_table_signs() {
        for (paragraph_text, cells, suppressed) in [
            (
                "Offsetting receipts ~40,467",
                &["Offsetting receipts", "-40,467"][..],
                true,
            ),
            (
                "Offsetting receipts -$40,467",
                &["Offsetting receipts", "~40,467"][..],
                true,
            ),
            (
                "Offsetting receipts ~40,467",
                &["Offsetting receipts", "40,467"][..],
                false,
            ),
            ("~40,467 -12,000", &["-40,467", "12,000"][..], false),
            ("-27,259 | -29,037", &["-27,259 |-29,037"][..], true),
            ("1,568 = -2,438", &["1,568 =-2,438"][..], true),
            ("-27,259 | -29,037", &["-27,259 |29,037"][..], false),
            ("3 -4", &["3-4"][..], false),
        ] {
            let table = cells_table(&[cells]);
            let paragraph = make_paragraph_in_box(paragraph_text, 760.0, 40.0, 560.0);
            let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());
            let labels = page_element_labels(&document);
            assert_eq!(labels.contains(&paragraph_text), !suppressed, "{labels:?}");
            assert!(labels.contains(&"<table>"), "{labels:?}");
        }
    }

    fn cells_table(rows: &[&[&str]]) -> crate::types::Table {
        let mut table = make_table_in_box("| placeholder |", 40.0, 560.0, 800.0);
        table.cells = rows
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect();
        table
    }

    fn positioned_segment(text: &str, x: f32, width: f32, baseline_y: f32) -> SegmentData {
        SegmentData {
            x,
            y: baseline_y,
            width,
            baseline_y,
            ..plain_segment(text)
        }
    }

    #[test]
    fn annotated_line_separates_numeric_labels_with_disjoint_ink() {
        let mut left = positioned_segment("28", 100.0, 24.0, 760.0);
        let mut right = positioned_segment("63", 120.0, 14.0, 760.0);
        left.set_ink_x_range(Some((100.0, 114.0)));
        right.set_ink_x_range(Some((120.0, 134.0)));

        assert_eq!(left.upright_advance_extent(), (100.0, 124.0));
        assert_eq!(left.upright_ink_extent(), (100.0, 114.0));
        assert_eq!(right.upright_ink_extent(), (120.0, 134.0));
        let extracted = extract_annotated_line(&[&left, &right], &[None, None], &[], 0, None);
        assert_eq!(extracted.text, "28 63");
    }

    #[test]
    fn annotated_line_keeps_touching_numeric_fragments_together() {
        let mut left = positioned_segment("28", 100.0, 14.0, 760.0);
        left.set_ink_x_range(Some((100.0, 114.0)));

        for (fragment, expected) in [("63", "2863"), (".63", "28.63")] {
            let mut right = positioned_segment(fragment, 114.0, 14.0, 760.0);
            right.set_ink_x_range(Some((114.0, 128.0)));

            let extracted = extract_annotated_line(&[&left, &right], &[None, None], &[], 0, None);
            assert_eq!(extracted.text, expected);
        }
    }

    #[test]
    fn paragraph_uses_native_ink_to_separate_numeric_labels() {
        let assemble = |segments| {
            let paragraph = paragraph_of_lines(vec![line_of(segments)], 748.0, 760.0);
            extract_text_and_annotations(&paragraph, &Default::default()).0
        };
        let mut left = positioned_segment("28", 100.0, 24.0, 760.0);
        let mut right = positioned_segment("63", 120.0, 14.0, 760.0);
        left.set_ink_x_range(Some((100.0, 114.0)));
        right.set_ink_x_range(Some((120.0, 134.0)));
        assert_eq!(assemble(vec![left, right]), "28 63");

        for (next, expected) in [("63", "2863"), (".63", "28.63")] {
            let mut left = positioned_segment("28", 100.0, 14.0, 760.0);
            let mut right = positioned_segment(next, 114.0, 14.0, 760.0);
            left.set_ink_x_range(Some((100.0, 114.0)));
            right.set_ink_x_range(Some((114.0, 128.0)));
            assert_eq!(assemble(vec![left, right]), expected);
        }

        let left = positioned_segment("28 ", 100.0, 14.0, 760.0);
        let right = positioned_segment("63", 114.0, 14.0, 760.0);
        assert_eq!(assemble(vec![left, right]), "28 63");
    }

    fn line_of(segments: Vec<SegmentData>) -> PdfLine {
        PdfLine {
            native_scripts: Vec::new(),
            baseline_y: segments.first().map(|segment| segment.baseline_y),
            segments,
            dominant_font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        }
    }

    fn paragraph_of_lines(lines: Vec<PdfLine>, bottom: f32, top: f32) -> PdfParagraph {
        let mut paragraph = make_paragraph_in_box("", top, 40.0, 560.0);
        paragraph.lines = lines;
        paragraph.block_bbox = Some((40.0, bottom, 560.0, top));
        paragraph
    }

    /// A word printed in two touching runs reads as one word, as the paragraph renders it,
    /// so the row that holds the word carries the line.
    #[test]
    fn should_suppress_paragraph_whose_line_prints_a_word_in_two_runs() {
        let table = cells_table(&[&["Name", "example value"]]);
        let line = line_of(vec![
            positioned_segment("Name ", 40.0, 30.0, 760.0),
            positioned_segment("ex", 100.0, 12.0, 760.0),
            positioned_segment("ample value", 112.0, 60.0, 760.0),
        ]);
        let paragraph = paragraph_of_lines(vec![line], 748.0, 760.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        assert_eq!(page_element_labels(&document), ["<table>"]);
    }

    #[test]
    fn should_suppress_paragraph_whose_line_is_three_whole_rows_read_across() {
        let table = cells_table(&[
            &["Site", "Samples", "Status"],
            &["01", "6", "Complete"],
            &["02", "4", "Pending"],
        ]);
        let line = line_of(vec![positioned_segment(
            "Site Samples Status 01 6 Complete 02 4 Pending",
            40.0,
            300.0,
            760.0,
        )]);
        let paragraph = paragraph_of_lines(vec![line], 748.0, 760.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        assert_eq!(page_element_labels(&document), ["<table>"]);
    }

    /// The grid lost row 0's access cell and row 1 holds `R/W` as a whole cell of its own. The
    /// printed line is row 0's, so nothing but the paragraph holds its `R/W`.
    #[test]
    fn should_keep_paragraph_whose_lost_cell_another_row_holds_whole() {
        let table = cells_table(&[&["0", "Enable PEBS on PMC0", ""], &["1", "Enable PEBS on PMC1", "R/W"]]);
        let line = line_of(vec![positioned_segment(
            "0 Enable PEBS on PMC0 R/W",
            40.0,
            200.0,
            760.0,
        )]);
        let paragraph = paragraph_of_lines(vec![line], 748.0, 760.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        let labels = page_element_labels(&document);
        assert!(
            labels.contains(&"0 Enable PEBS on PMC0 R/W"),
            "row 0's R/W must stay on the page: {labels:?}"
        );
    }

    /// Each line is carried by the one row, yet counted over the whole table the paragraph prints
    /// `Alpha` and `Beta` twice, and the table holds them once.
    #[test]
    fn should_keep_paragraph_that_repeats_a_row_the_table_holds_once() {
        let table = cells_table(&[&["Alpha", "Beta"]]);
        let lines = vec![
            line_of(vec![positioned_segment("Alpha Beta", 40.0, 100.0, 760.0)]),
            line_of(vec![positioned_segment("Alpha Beta", 40.0, 100.0, 748.0)]),
        ];
        let paragraph = paragraph_of_lines(lines, 736.0, 760.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        let labels = page_element_labels(&document);
        assert_eq!(labels.len(), 2, "the table and the paragraph: {labels:?}");
        assert!(labels.contains(&"<table>"), "{labels:?}");
    }

    /// The first line is row 0's, the second no row holds whole: `R/W` is in row 2 only. One carried
    /// line does not carry the paragraph.
    #[test]
    fn should_keep_paragraph_with_one_carried_line_and_one_that_no_row_carries() {
        let table = cells_table(&[
            &["0", "Enable PEBS PMC0"],
            &["1", "Enable PEBS PMC1"],
            &["32", "Load Latency (R/W)"],
        ]);
        let lines = vec![
            line_of(vec![positioned_segment("0 Enable PEBS PMC0", 40.0, 200.0, 760.0)]),
            line_of(vec![positioned_segment("1 Enable PEBS PMC1 R/W", 40.0, 200.0, 748.0)]),
        ];
        let paragraph = paragraph_of_lines(lines, 736.0, 760.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        let labels = page_element_labels(&document);
        assert_eq!(labels.len(), 2, "the table and the paragraph: {labels:?}");
        assert!(labels.contains(&"<table>"), "{labels:?}");
    }

    /// A paragraph with no lines is judged as one line of its text: both words are in the table, no
    /// row holds them together.
    #[test]
    fn should_keep_paragraph_without_lines_whose_words_no_single_row_holds() {
        let table = make_table_in_box("| Site | 01 |\n| Status | Complete |", 40.0, 560.0, 800.0);
        let mut paragraph = make_paragraph_in_box("Site Complete", 760.0, 40.0, 560.0);
        paragraph.lines.clear();
        paragraph.text = "Site Complete".to_string();

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        let labels = page_element_labels(&document);
        assert!(labels.contains(&"Site Complete"), "{labels:?}");
        assert!(labels.contains(&"<table>"), "{labels:?}");
    }

    fn rows_of(rows: &[&[&str]]) -> Vec<TokenCounts> {
        rows.iter().map(|row| token_counts(row.iter().copied())).collect()
    }

    #[test]
    fn a_line_with_no_token_is_carried_by_a_table_with_no_rows() {
        assert!(line_is_carried_by_rows("-- ..", &[], &[], &[]));
        assert!(!line_is_carried_by_rows("Alpha", &[], &[], &[]));
    }

    #[test]
    fn a_line_is_carried_as_whole_rows_read_across_only_when_it_holds_no_other_word() {
        let rows = rows_of(&[&["a1", "b1"], &["c1", "d1"]]);

        assert!(line_is_carried_by_rows("a1 b1 c1 d1", &rows, &[], &[]));
        assert!(!line_is_carried_by_rows("a1 b1 c1 d1 e1", &rows, &[], &[]));
    }

    #[test]
    fn a_line_that_takes_only_part_of_a_cell_is_not_carried_by_the_row() {
        let row = token_counts(["TOTAL", "NON", "GOODS"]);
        let cells = vec![vec![token_counts(["TOTAL"]), token_counts(["NON", "GOODS"])]];
        assert!(!line_is_carried_by_rows(
            "TOTAL GooDS",
            std::slice::from_ref(&row),
            &cells,
            &[]
        ));
        assert!(line_is_carried_by_rows("TOTAL NON GOODS", &[row], &cells, &[]));
    }

    #[test]
    fn a_wrapped_line_that_is_a_contiguous_part_of_one_cell_is_carried() {
        let row = token_counts(["The", "bus", "stops", "in", "front", "of", "the", "Ecole", "du", "nord"]);
        let cells = vec![vec![row.clone()]];
        let tokens = vec![vec![vec![
            "the".to_string(),
            "bus".to_string(),
            "stops".to_string(),
            "in".to_string(),
            "front".to_string(),
            "of".to_string(),
            "the".to_string(),
            "ecole".to_string(),
            "du".to_string(),
            "nord".to_string(),
        ]]];
        assert!(line_is_carried_by_rows("Ecole du nord", &[row], &cells, &tokens));
    }

    #[test]
    fn a_turned_label_whose_words_stand_in_one_cell_is_not_carried_by_the_row() {
        let row = token_counts(["Early crew total"]);
        let cells = vec![vec![token_counts(["Early crew total"])]];
        let tokens = vec![vec![vec!["early".to_string(), "crew".to_string(), "total".to_string()]]];
        assert!(line_is_carried_by_rows(
            "Early crew",
            std::slice::from_ref(&row),
            &cells,
            &tokens
        ));
        assert!(!line_is_carried_by_rows_oriented(
            "Early crew",
            &[row],
            &cells,
            &tokens,
            false,
            false
        ));
    }

    /// A line the table splits across two cells is carried when its words run in order through
    /// contiguous slices of both cells, while a line taking only part of one cell is not.
    #[test]
    fn a_line_split_across_two_cells_is_carried_but_a_partial_cell_is_not() {
        let cells = vec![vec![
            token_counts(["for the byte xy (in"]),
            token_counts(["y"]),
            token_counts(["hexadecimal format)"]),
        ]];
        let row = token_counts(["for the byte xy (in", "y", "hexadecimal format)"]);
        let tokens = vec![vec![
            vec![
                "for".to_string(),
                "the".to_string(),
                "byte".to_string(),
                "xy".to_string(),
                "in".to_string(),
            ],
            vec!["y".to_string()],
            vec!["hexadecimal".to_string(), "format".to_string()],
        ]];
        assert!(line_is_carried_by_rows(
            "(in hexadecimal format)",
            std::slice::from_ref(&row),
            &cells,
            &tokens
        ));
        let single = vec![vec![vec!["hexadecimal".to_string(), "format".to_string()]]];
        assert!(!line_is_carried_by_rows("hexadecimal", &[row], &cells, &single));
    }

    /// Text-only match is not sufficient: a paragraph carrying the same words as a table but
    /// positioned entirely outside its bounding box must survive untouched.
    #[test]
    fn should_keep_identical_text_paragraph_outside_the_table_bbox() {
        let table = make_table_in_box(
            "| Site | Samples | Status |\n| --- | --- | --- |\n| 01 | 6 | Complete |",
            40.0,
            560.0,
            800.0,
        );
        let paragraph_text = "Site Samples Status 01 6 Complete";
        let paragraph = make_paragraph_in_box(paragraph_text, 200.0, 40.0, 560.0);

        let document = assemble_internal_document(vec![vec![paragraph]], &[table], None, &[], &Default::default());

        let labels = page_element_labels(&document);
        assert!(
            labels.contains(&paragraph_text),
            "geometry must still gate suppression even on an exact text match, got {labels:?}"
        );
        assert!(labels.contains(&"<table>"));
    }

    /// `$` delimiters inserted for inline math must not leave an earlier annotation
    /// straddling a UTF-8 character.
    #[test]
    fn inline_math_delimiters_shift_annotation_ranges() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        let text = "Set \u{03B1} = 0.5 here.";
        let alpha = text.find('\u{03B1}').unwrap() as u32;
        push_text_with_inline_math(
            &mut builder,
            text,
            vec![TextAnnotation {
                start: alpha,
                end: alpha + '\u{03B1}'.len_utf8() as u32,
                kind: AnnotationKind::Italic,
            }],
            None,
            None,
        );

        let document = builder.build();
        let element = &document.elements[0];
        assert_eq!(element.text, "Set $\u{03B1} = 0.5$ here.");
        let italic = element
            .annotations
            .iter()
            .find(|annotation| annotation.kind == AnnotationKind::Italic)
            .expect("the source annotation must survive the insertion");
        assert_eq!(
            &element.text[italic.start as usize..italic.end as usize],
            "\u{03B1}",
            "the annotation must cover the same character once the delimiters are inserted"
        );
    }

    fn script_note(text: &str, marker: &str, kind: AnnotationKind) -> TextAnnotation {
        let start = text.find(marker).unwrap() as u32;
        TextAnnotation {
            start,
            end: start + marker.len() as u32,
            kind,
        }
    }

    /// A math span has no place for a script annotation, so the script moves into the TeX
    /// source as `^{..}` and the other annotations follow their text.
    #[test]
    fn inline_math_writes_a_covered_script_into_its_source() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        let text = "Let y = x5 and see Fig.";
        let annotations = vec![
            script_note(text, "5", AnnotationKind::Superscript),
            script_note(text, "Fig", AnnotationKind::Italic),
        ];
        push_text_with_inline_math(&mut builder, text, annotations, None, None);

        let document = builder.build();
        let element = &document.elements[0];
        assert_eq!(element.text, "Let $y = x^{5}$ and see Fig.");
        assert!(
            element
                .annotations
                .iter()
                .all(|annotation| annotation.kind != AnnotationKind::Superscript)
        );
        let italic = element
            .annotations
            .iter()
            .find(|annotation| annotation.kind == AnnotationKind::Italic)
            .unwrap();
        assert_eq!(&element.text[italic.start as usize..italic.end as usize], "Fig");
    }

    #[test]
    fn inline_math_writes_a_subscript_as_an_index() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        let text = "so x1 = 0 here";
        push_text_with_inline_math(
            &mut builder,
            text,
            vec![script_note(text, "1", AnnotationKind::Subscript)],
            None,
            None,
        );
        assert_eq!(builder.build().elements[0].text, "so $x_{1} = 0$ here");
    }

    /// A literal brace of the source is a character, not a TeX group: unescaped, it leaves the
    /// run's TeX unbalanced (gutenberg-38769 p458 once read `$p = f{ y^{2}$ + ab}`).
    #[test]
    fn inline_math_escapes_literal_braces_of_the_source() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        let text = "so p = {y2} here";
        push_text_with_inline_math(
            &mut builder,
            text,
            vec![script_note(text, "2", AnnotationKind::Superscript)],
            None,
            None,
        );
        assert_eq!(builder.build().elements[0].text, "so $p = \\{y^{2}\\}$ here");
    }

    /// A run whose script has no base inside it cannot be written as TeX, so the paragraph keeps
    /// its text and its annotation.
    #[test]
    fn inline_math_leaves_a_run_alone_when_a_script_straddles_its_edge() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        let text = "Let y = x5 here.";
        let straddling = TextAnnotation {
            start: text.find('5').unwrap() as u32,
            end: text.find('5').unwrap() as u32 + 3,
            kind: AnnotationKind::Superscript,
        };
        push_text_with_inline_math(&mut builder, text, vec![straddling], None, None);
        let document = builder.build();
        assert_eq!(document.elements[0].text, text);
        assert_eq!(document.elements[0].annotations.len(), 1);
    }

    #[test]
    fn scripts_as_tex_writes_superscripts_subscripts_and_refuses_a_baseless_script() {
        let text = "E = mc2 + a1";
        let annotations = [
            script_note(text, "2", AnnotationKind::Superscript),
            script_note(text, "1", AnnotationKind::Subscript),
        ];
        assert_eq!(
            scripts_as_tex(text, &annotations).as_deref(),
            Some("E = mc^{2} + a_{1}")
        );
        let baseless = [TextAnnotation {
            start: 0,
            end: 1,
            kind: AnnotationKind::Superscript,
        }];
        assert_eq!(scripts_as_tex(text, &baseless), None);
        assert_eq!(scripts_as_tex("x = 1", &[]).as_deref(), Some("x = 1"));
    }

    /// Word raises the `−` and the `m` of `2^{−m}` in separate runs, and extraction writes a space
    /// between them. Neither run reads as an index alone; joined, they are one exponent.
    #[test]
    fn a_superscript_run_that_starts_with_an_operator_joins_the_letter_after_it() {
        let text = "2\u{2212} m";
        let mut annotations = vec![
            script_note(text, "\u{2212}", AnnotationKind::Superscript),
            script_note(text, "m", AnnotationKind::Superscript),
        ];
        merge_adjacent_scripts(text, &mut annotations);
        assert_eq!(annotations.len(), 1);
        assert_eq!(
            &text[annotations[0].start as usize..annotations[0].end as usize],
            "\u{2212} m"
        );
        assert_eq!(scripts_as_tex(text, &annotations).as_deref(), Some("2^{\u{2212} m}"));
    }

    /// Two scripts of different kinds, or scripts with a base between them, are not one run.
    #[test]
    fn only_scripts_of_one_kind_with_nothing_but_space_between_them_join() {
        let text = "x2 + y3";
        let mut annotations = vec![
            script_note(text, "2", AnnotationKind::Superscript),
            script_note(text, "3", AnnotationKind::Superscript),
        ];
        merge_adjacent_scripts(text, &mut annotations);
        assert_eq!(annotations.len(), 2);

        let text = "x2 1";
        let mut annotations = vec![
            script_note(text, "2", AnnotationKind::Superscript),
            script_note(text, "1", AnnotationKind::Subscript),
        ];
        merge_adjacent_scripts(text, &mut annotations);
        assert_eq!(annotations.len(), 2);
    }

    /// Two script annotations that overlap are never one run, and the merge does not slice the text
    /// between them.
    #[test]
    fn overlapping_scripts_do_not_join() {
        let text = "2--x";
        let mut annotations = vec![
            TextAnnotation {
                start: 1,
                end: 3,
                kind: AnnotationKind::Superscript,
            },
            TextAnnotation {
                start: 2,
                end: 4,
                kind: AnnotationKind::Superscript,
            },
        ];
        merge_adjacent_scripts(text, &mut annotations);
        assert_eq!(annotations.len(), 2);
    }

    /// A script that holds a digit or letter is a whole exponent already: the same-kind script
    /// after it stays its own run.
    #[test]
    fn a_script_with_a_digit_does_not_join_the_script_after_it() {
        let text = "x2 3";
        let mut annotations = vec![
            script_note(text, "2", AnnotationKind::Superscript),
            script_note(text, "3", AnnotationKind::Superscript),
        ];
        merge_adjacent_scripts(text, &mut annotations);
        assert_eq!(annotations.len(), 2);
    }

    /// Word sets a stretchy bracket above the body size, and the body-size text after it is smaller
    /// than the bracket without being its exponent. The bracket at the body size keeps its script.
    #[test]
    fn a_body_size_run_after_an_oversized_bracket_has_no_script_base() {
        let at = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32| SegmentData {
            x,
            width,
            font_size,
            height: font_size,
            baseline_y,
            ..plain_segment(text)
        };
        let body = at("when ", 60.0, 40.0, 12.0, 700.0);
        let after = at("M", 105.0, 8.0, 12.0, 703.0);
        let oversized = at("(", 100.0, 5.0, 15.0, 700.0);
        let segments = [&body, &oversized, &after];
        assert!(based_segment_script(&segments, 2).is_none());

        let own = at("(", 100.0, 5.0, 12.5, 700.0);
        let exponent = at("2", 105.0, 5.0, 9.0, 703.0);
        let segments = [&body, &own, &exponent];
        let (script, base) = based_segment_script(&segments, 2).expect("the bracket at the body size keeps its script");
        assert!(script.kind == AnnotationKind::Superscript && base == Some(1));
    }

    /// Word raises the `−` and the `m` of `2^{−m}` as two runs, the minus upright and the letter
    /// italic. The paragraph reads them as one exponent.
    #[test]
    fn a_paragraph_joins_the_runs_of_one_raised_exponent() {
        let at = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32, italic: bool| SegmentData {
            x,
            width,
            font_size,
            height: font_size,
            baseline_y,
            is_italic: italic,
            ..plain_segment(text)
        };
        let mut para = make_paragraph("", None);
        para.lines[0].segments = vec![
            at("2", 100.0, 6.0, 12.0, 700.0, false),
            at("\u{2212}", 106.0, 4.0, 7.0, 704.5, false),
            at("m", 111.0, 5.0, 7.0, 704.5, true),
        ];
        let (text, annotations) = extract_text_and_annotations(&para, &Default::default());
        let scripts: Vec<&str> = annotations
            .iter()
            .filter(|annotation| annotation.kind == AnnotationKind::Superscript)
            .map(|annotation| &text[annotation.start as usize..annotation.end as usize])
            .collect();
        assert_eq!(scripts, ["\u{2212} m"], "{text:?} {annotations:?}");
    }

    /// Only whitespace may lie between two runs that join: a base-size word between them keeps
    /// them apart.
    #[test]
    fn scripts_with_text_between_them_do_not_join() {
        let text = "2\u{2212} y m";
        let mut annotations = vec![
            script_note(text, "\u{2212}", AnnotationKind::Superscript),
            script_note(text, "m", AnnotationKind::Superscript),
        ];
        merge_adjacent_scripts(text, &mut annotations);
        assert_eq!(annotations.len(), 2);
    }

    /// A raised operator and a lowered letter are two scripts of different kinds, whatever the
    /// space between them.
    #[test]
    fn an_operator_script_does_not_join_a_script_of_the_other_kind() {
        let text = "x\u{2212} 1";
        let mut annotations = vec![
            script_note(text, "\u{2212}", AnnotationKind::Superscript),
            script_note(text, "1", AnnotationKind::Subscript),
        ];
        merge_adjacent_scripts(text, &mut annotations);
        assert_eq!(annotations.len(), 2);
    }

    /// `e` raised `−c`, with `1` lowered inside the raise and `t` raised again, is one script stack:
    /// the repeated superscript proves the subscript nests in the exponent (arXiv 2403.00970 p. 3).
    #[test]
    fn adjacent_scripts_that_repeat_a_kind_nest_inside_the_exponent() {
        let text = "e\u{2212}c1t";
        let annotations = [
            script_note(text, "\u{2212}c", AnnotationKind::Superscript),
            script_note(text, "1", AnnotationKind::Subscript),
            script_note(text, "t", AnnotationKind::Superscript),
        ];
        assert_eq!(
            scripts_as_tex(text, &annotations).as_deref(),
            Some("e^{\u{2212}c_{1}t}")
        );
    }

    /// A sub- and a superscript that carry no second script of either kind sit on the base together.
    #[test]
    fn adjacent_scripts_of_different_kinds_stay_siblings() {
        let text = "e21";
        let annotations = [
            script_note(text, "2", AnnotationKind::Superscript),
            script_note(text, "1", AnnotationKind::Subscript),
        ];
        assert_eq!(scripts_as_tex(text, &annotations).as_deref(), Some("e^{2}_{1}"));
    }

    fn scripted_equation(layout_class: Option<LayoutHintClass>) -> PdfParagraph {
        let base = SegmentData {
            width: 30.0,
            font_size: 12.0,
            ..plain_segment("E = mc")
        };
        let exponent = SegmentData {
            x: 30.0,
            y: 703.0,
            width: 4.0,
            height: 8.0,
            font_size: 8.0,
            baseline_y: 703.0,
            ..plain_segment("2")
        };
        let mut para = make_paragraph("", None);
        para.lines[0].segments = vec![base, exponent];
        para.is_formula = true;
        para.layout_class = layout_class;
        para
    }

    /// The font heuristic marks an equation line; its native exponent reaches display math as TeX.
    #[test]
    fn a_heuristic_equation_with_a_native_exponent_is_display_math_with_the_exponent() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        let para = scripted_equation(None);
        push_paragraph_element_by_kind(&mut builder, &para, None, &Default::default());
        let document = builder.build();
        assert_eq!(document.elements[0].kind, ElementKind::Formula);
        assert_eq!(document.elements[0].text, "E = mc^{2}");
    }

    /// A line the layout model classed as a formula keeps its text as recognised.
    #[test]
    fn a_layout_formula_with_a_native_exponent_keeps_its_text() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        let para = scripted_equation(Some(LayoutHintClass::Formula));
        push_paragraph_element_by_kind(&mut builder, &para, None, &Default::default());
        let document = builder.build();
        assert_eq!(document.elements[0].kind, ElementKind::Formula);
        assert_eq!(document.elements[0].text, "E = mc2");
    }

    fn native_inline(tex: &str) -> String {
        use crate::pdf::native::math_latex::sentinels::{INLINE_CLOSE, INLINE_OPEN};
        format!("{INLINE_OPEN}{tex}{INLINE_CLOSE}")
    }

    /// A native inline formula becomes `$..$` math, not escaped prose dollars.
    #[test]
    fn native_inline_formula_renders_as_markdown_math() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        let text = format!("where {} represents the delta.", native_inline("\\delta_{n,n}"));
        let where_word = TextAnnotation {
            start: 0,
            end: 5,
            kind: AnnotationKind::Bold,
        };
        push_text_with_inline_math(&mut builder, &text, vec![where_word], None, None);

        let document = builder.build();
        let element = &document.elements[0];
        assert_eq!(element.text, "where $\\delta_{n,n}$ represents the delta.");
        let math = element
            .annotations
            .iter()
            .find(|annotation| annotation.kind.math_display() == Some(false))
            .expect("the formula carries an inline math annotation");
        assert_eq!(&element.text[math.start as usize..math.end as usize], "$\\delta_{n,n}$");
        let bold = element
            .annotations
            .iter()
            .find(|annotation| annotation.kind == AnnotationKind::Bold)
            .expect("an annotation before the formula survives");
        assert_eq!(&element.text[bold.start as usize..bold.end as usize], "where");

        let markdown = crate::rendering::render_markdown(&document);
        assert!(markdown.contains("$\\delta"), "{markdown}");
        assert!(
            !markdown.contains("\\$"),
            "the delimiters must not be escaped: {markdown}"
        );
        assert!(!crate::pdf::native::math_latex::sentinels::contains_sentinel(&markdown));
    }

    /// A display formula left inside prose renders as `$$..$$` math with its scripts unescaped.
    #[test]
    fn native_display_formula_inside_prose_renders_unescaped() {
        use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        let text = format!("see {DISPLAY_OPEN}x^{{2}}+1{DISPLAY_CLOSE} here");
        push_text_with_inline_math(&mut builder, &text, Vec::new(), None, None);
        let document = builder.build();
        let markdown = crate::rendering::render_markdown(&document);
        assert!(markdown.contains("$$x^{2}+1$$"), "{markdown}");
    }

    /// A native inline formula in a list item renders as `$..$` math, not escaped TeX source.
    #[test]
    fn native_inline_formula_in_a_list_item_renders_as_markdown_math() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        let text = format!("(1) If {} then stop.", native_inline("y=a+bt^{2}"));
        let mut para = make_paragraph(&text, None);
        para.is_list_item = true;
        push_paragraph_element_by_kind(&mut builder, &para, None, &Default::default());
        let document = builder.build();
        let item = &document.elements[0];
        assert!(matches!(item.kind, ElementKind::ListItem { .. }), "{:?}", item.kind);
        assert_eq!(item.text, "If $y=a+bt^{2}$ then stop.");
        let markdown = crate::rendering::render_markdown(&document);
        assert!(markdown.contains("If $y=a+bt^{2}$ then stop."), "{markdown}");
        assert_eq!(
            item.attributes
                .as_ref()
                .and_then(|attributes| attributes.get(crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE))
                .map(String::as_str),
            Some("If y=a+bt^{2} then stop.")
        );
    }

    /// With inline math off a list item keeps the formula's source as plain text and no delimiters.
    #[test]
    fn native_inline_formula_in_a_list_item_is_plain_text_without_inline_math() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(false);
        let text = format!("(1) If {} then stop.", native_inline("y=a+bt^{2}"));
        let mut para = make_paragraph(&text, None);
        para.is_list_item = true;
        push_paragraph_element_by_kind(&mut builder, &para, None, &Default::default());
        let document = builder.build();
        let item = &document.elements[0];
        assert_eq!(item.text, "If y=a+bt^{2} then stop.");
        assert!(
            item.annotations
                .iter()
                .all(|annotation| annotation.kind.math_display().is_none())
        );
    }

    /// A display formula renders as its own `$$` block; headings and tables lose sentinels.
    #[test]
    fn native_display_formula_renders_as_a_block_and_no_sentinel_survives() {
        use crate::pdf::native::math_latex::sentinels::{self, DISPLAY_CLOSE, DISPLAY_OPEN};
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        builder.push_heading(2, &format!("Bound on {}", native_inline("x^{2}")), None, None);
        builder.push_formula(&format!("{DISPLAY_OPEN}z\\equiv2r^{{2}}-1,{DISPLAY_CLOSE}"), None, None);
        let mut document = builder.build();
        document.tables.push(crate::types::Table {
            cells: vec![vec![native_inline("\\alpha"), "1.5".to_owned()]],
            ..Default::default()
        });

        sentinels::strip_document(&mut document);

        assert_eq!(document.elements[0].text, "Bound on x^{2}");
        assert_eq!(document.elements[1].text, "z\\equiv2r^{2}-1,");
        assert_eq!(document.tables[0].cells[0][0], "\\alpha");
        assert!(!sentinels::contains_sentinel(&crate::table_to_markdown(
            &document.tables[0]
        )));
        let markdown = crate::rendering::render_markdown(&document);
        assert!(markdown.contains("$$"), "{markdown}");
        assert!(markdown.contains("\\equiv"), "{markdown}");
        assert!(!sentinels::contains_sentinel(&markdown));
    }

    /// A paragraph with no inline math run keeps its annotations byte for byte.
    #[test]
    fn inline_math_leaves_annotation_ranges_untouched_when_nothing_is_inserted() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.set_inline_math(true);
        push_text_with_inline_math(
            &mut builder,
            "Ordinary prose only.",
            vec![TextAnnotation {
                start: 0,
                end: 8,
                kind: AnnotationKind::Bold,
            }],
            None,
            None,
        );

        let document = builder.build();
        let element = &document.elements[0];
        assert_eq!(element.text, "Ordinary prose only.");
        assert_eq!((element.annotations[0].start, element.annotations[0].end), (0, 8));
    }

    /// A line of text turned a quarter turn whose upright position is (`advance`, `cross`), in
    /// layout region `region`.
    fn quarter_turned_paragraph(text: &str, advance: f32, cross: f32, region: Option<usize>) -> PdfParagraph {
        let mut paragraph = make_paragraph_at(text, None, cross);
        paragraph.lines[0].baseline_y = Some(advance);
        for segment in &mut paragraph.lines[0].segments {
            segment.x = -cross;
            segment.y = advance;
            segment.baseline_y = advance;
            segment.rotation_degrees = 90.0;
        }
        paragraph.layout_region_path = region.map(|id| LayoutRegionPath {
            root: LayoutRegionTag {
                id,
                class_name: Some(LayoutHintClass::Text),
            },
            child: None,
        });
        paragraph
    }

    /// A table of a quarter-turned page, its box given upright and stored in page space.
    fn quarter_turned_table(name: &str, left: f64, bottom: f64, right: f64, top: f64) -> crate::types::Table {
        crate::types::Table {
            cells: vec![vec![name.to_string()]],
            bounding_box: Some(crate::types::BoundingBox {
                x0: -top,
                y0: left,
                x1: -bottom,
                y1: right,
            }),
            ..Default::default()
        }
    }

    fn assembled_texts(paragraphs: &[PdfParagraph], tables: &[&crate::types::Table]) -> Vec<String> {
        let mut builder = InternalDocumentBuilder::new("test");
        assemble_page_elements_with_tables(
            &mut builder,
            paragraphs,
            tables,
            &vec![false; tables.len()],
            Some(1),
            &Default::default(),
            &[],
            turned_reading_frame(paragraphs),
        );
        let document = builder.build();
        let mut tables = document.tables.iter();
        document
            .elements
            .iter()
            .filter_map(|element| match element.kind {
                crate::types::internal::ElementKind::Table { .. } => tables.next().map(table_label),
                _ => (!element.text.is_empty()).then(|| element.text.clone()),
            })
            .collect()
    }

    #[test]
    fn should_keep_a_layout_region_whole_around_a_table_on_a_turned_page() {
        let paragraphs = [
            quarter_turned_paragraph("first", 100.0, 500.0, Some(1)),
            quarter_turned_paragraph("second", 100.0, 200.0, Some(1)),
        ];
        let table = quarter_turned_table("table", 100.0, 220.0, 300.0, 250.0);

        assert_eq!(assembled_texts(&paragraphs, &[&table]), ["first", "second", "table"]);
    }

    #[test]
    fn should_order_a_nested_header_band_before_its_table_on_a_turned_page() {
        let paragraphs = [quarter_turned_paragraph("body", 100.0, 100.0, None)];
        let outer = quarter_turned_table("outer", 100.0, 200.0, 400.0, 500.0);
        let band = quarter_turned_table("band", 120.0, 450.0, 380.0, 480.0);

        assert_eq!(
            assembled_texts(&paragraphs, &[&band, &outer]),
            ["band", "outer", "body"]
        );
    }

    #[test]
    fn should_keep_an_upright_running_head_ahead_of_the_table_on_a_turned_page() {
        let mut head = make_paragraph_at("running head", None, 741.0);
        head.lines[0].segments[0].x = 500.0;
        head.lines[0].segments[0].y = 741.0;
        let paragraphs = [
            head,
            quarter_turned_paragraph("caption", 48.0, -60.0, None),
            quarter_turned_paragraph("body", 170.0, -180.0, None),
        ];
        let table = quarter_turned_table("table", 52.0, -147.0, 535.0, -125.0);

        assert_eq!(
            assembled_texts(&paragraphs, &[&table]),
            ["running head", "caption", "table", "body"]
        );
    }
}

#[cfg(all(test, feature = "formula-recognition"))]
#[test]
fn native_volume_limit_requires_calligraphic_glyph_and_subscript() {
    for (glyph, subscript, expected) in [('V', true, true), ('𝒱', true, false), ('V', false, false)] {
        let original = format!("We have {glyph}(ψm) → +∞.");
        let mut text = original.clone();
        let start = text.find("m)").unwrap() as u32;
        let mut annotations = if subscript {
            vec![TextAnnotation {
                start,
                end: start + 1,
                kind: AnnotationKind::Subscript,
            }]
        } else {
            Vec::new()
        };
        annotate_native_volume_limit(&mut text, &mut annotations, ["We have ".len()]);
        annotate_native_volume_limit(&mut text, &mut annotations, ["We have ".len()]);
        assert_eq!(
            annotations
                .iter()
                .filter(|a| a.kind.math_display() == Some(false))
                .count(),
            usize::from(expected)
        );
        if expected {
            assert_eq!(text, r"We have ${\mathcal{V}}(\psi_m)\rightarrow +\infty$.");
        } else {
            assert_eq!(text, original);
        }
    }
}

#[cfg(all(test, feature = "formula-recognition"))]
#[test]
fn native_volume_limit_counts_only_matching_witness_offsets() {
    let mut text = "V is a label. V(ψm) → +∞.".to_string();
    let subscript = text.find("m)").unwrap() as u32;
    let mut annotations = vec![TextAnnotation {
        start: subscript,
        end: subscript + 1,
        kind: AnnotationKind::Subscript,
    }];
    annotate_native_volume_limit(&mut text, &mut annotations, [0, "V is a label. ".len()]);
    assert_eq!(text, r"V is a label. ${\mathcal{V}}(\psi_m)\rightarrow +\infty$.");
    assert_eq!(annotations.len(), 1);
    assert_eq!(annotations[0].kind.math_display(), Some(false));
}

#[cfg(test)]
mod hard_end_join_tests {
    use super::*;
    use crate::pdf::hierarchy::SegmentData;

    fn segment(text: &str, baseline_y: f32) -> SegmentData {
        SegmentData {
            vertical_writing: false,
            text: text.to_string(),
            x: 40.0,
            y: baseline_y,
            width: 5.0 * text.chars().count() as f32,
            height: 12.0,
            font_size: 12.0,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            baseline_y,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            inferred_space_offsets: Vec::new(),
            text_style: None,
        }
    }

    /// A paragraph of one segment per line, each line `(text, ends hard)`, 20 units apart going down.
    fn paragraph(lines: &[(&str, bool)]) -> PdfParagraph {
        let lines: Vec<PdfLine> = lines
            .iter()
            .enumerate()
            .map(|(index, (text, hard_end))| {
                let baseline_y = 700.0 - 20.0 * index as f32;
                PdfLine {
                    native_scripts: Vec::new(),
                    segments: vec![segment(text, baseline_y)],
                    baseline_y: Some(baseline_y),
                    dominant_font_size: 12.0,
                    is_bold: false,
                    is_monospace: false,
                    end: if *hard_end { LineEnd::Hard } else { LineEnd::Wrap },
                }
            })
            .collect();
        let word_count = PdfParagraph::compute_word_count("", &lines);
        PdfParagraph {
            text: String::new(),
            lines,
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
            block_bbox: Some((40.0, 600.0, 560.0, 712.0)),
            word_count,
        }
    }

    fn assemble(paragraph: PdfParagraph, inline_math: bool) -> InternalDocument {
        assemble_internal_document_with_inline_math(
            vec![vec![paragraph]],
            &[],
            &[],
            None,
            &[],
            &Default::default(),
            inline_math,
            &[],
            &[],
        )
    }

    fn texts(document: &InternalDocument) -> Vec<&str> {
        document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .map(|element| element.text.as_str())
            .collect()
    }

    #[test]
    fn line_join_prints_a_break_where_it_prints_a_space() {
        let document = assemble(paragraph(&[("Alpha one.", true), ("Bravo two.", false)]), false);
        assert_eq!(texts(&document), ["Alpha one.", "Bravo two."]);
    }

    #[test]
    fn line_join_prints_no_break_where_it_prints_no_space() {
        let document = assemble(paragraph(&[("日本語の", true), ("文章です。", false)]), false);
        assert_eq!(texts(&document), ["日本語の文章です。"]);
    }

    #[test]
    fn line_join_keeps_a_math_span_whole_across_a_hard_end() {
        let document = assemble(paragraph(&[("so a = b + c", true), ("= d + e holds.", false)]), true);
        let elements = texts(&document);
        assert_eq!(elements.len(), 1, "{elements:?}");
        assert!(elements[0].contains("$a = b + c = d + e$"), "{elements:?}");
    }

    #[test]
    fn line_join_marks_the_math_span_inside_the_part_that_holds_it() {
        let document = assemble(paragraph(&[("Alpha one.", true), ("so a = b + c holds.", false)]), true);
        let elements = texts(&document);
        assert_eq!(elements.len(), 2, "{elements:?}");
        assert_eq!(elements[0], "Alpha one.");
        assert!(elements[1].contains("$a = b + c$"), "{elements:?}");
    }

    #[test]
    fn line_join_prints_no_part_without_a_letter_or_digit() {
        let trailing = assemble(paragraph(&[("Alpha one.", true), ("____", false)]), false);
        assert_eq!(texts(&trailing), ["Alpha one. ____"]);
        let leading = assemble(paragraph(&[("____", true), ("Alpha one.", false)]), false);
        assert_eq!(texts(&leading), ["____ Alpha one."]);
    }

    #[test]
    fn split_paragraph_keeps_the_words_of_the_unsplit_text() {
        let lines = [("Alpha one.", true), ("Bravo two.", true), ("Charlie three.", false)];
        let unsplit: Vec<(&str, bool)> = lines.iter().map(|&(text, _)| (text, false)).collect();
        let joined = assemble(paragraph(&unsplit), false);
        let split = assemble(paragraph(&lines), false);
        assert_eq!(texts(&joined).len(), 1);
        assert_eq!(texts(&split).len(), 3);
        let words = |document: &InternalDocument| -> Vec<String> {
            texts(document)
                .iter()
                .flat_map(|text| text.split_whitespace().map(str::to_owned))
                .collect()
        };
        assert_eq!(words(&split), words(&joined));
    }

    #[test]
    fn split_paragraph_gives_each_part_the_box_of_its_own_lines() {
        let document = assemble(paragraph(&[("Alpha one.", true), ("Bravo two.", false)]), false);
        let boxes: Vec<&BoundingBox> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .filter_map(|element| element.bbox.as_ref())
            .collect();
        assert_eq!(boxes.len(), 2);
        assert!(boxes[0].y0 > boxes[1].y1, "{boxes:?}");
    }

    fn bounding_boxes(document: &InternalDocument) -> Vec<Option<BoundingBox>> {
        document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .map(|element| element.bbox)
            .collect()
    }

    fn paragraph_elements(document: &InternalDocument) -> Vec<&crate::types::internal::InternalElement> {
        document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph))
            .collect()
    }

    #[test]
    fn split_paragraph_has_no_box_where_the_paragraph_has_none() {
        let mut unboxed = paragraph(&[("Alpha one.", true), ("Bravo two.", false)]);
        unboxed.block_bbox = None;
        let document = assemble(unboxed, false);
        assert_eq!(bounding_boxes(&document), [None, None]);
    }

    #[test]
    fn split_paragraph_boxes_each_part_by_its_own_lines() {
        let document = assemble(
            paragraph(&[("Alpha one.", true), ("Bravo two.", true), ("Charlie three.", false)]),
            false,
        );
        let boxes = bounding_boxes(&document);
        assert_eq!(boxes.len(), 3);
        let boxes: Vec<BoundingBox> = boxes
            .into_iter()
            .map(|bbox| bbox.expect("each part has a box"))
            .collect();
        assert!(boxes[0].y0 > boxes[1].y1, "{boxes:?}");
        assert!(boxes[1].y0 > boxes[2].y1, "{boxes:?}");
        assert!(boxes[0].y1 - boxes[0].y0 < 20.0, "{boxes:?}");
    }

    #[test]
    fn split_paragraph_keeps_the_box_of_the_paragraph_when_no_part_is_cut() {
        let whole = assemble(paragraph(&[("Alpha one.", false), ("____", false)]), false);
        let held = assemble(paragraph(&[("Alpha one.", true), ("____", false)]), false);
        assert_eq!(paragraph_elements(&held).len(), 1);
        assert_eq!(bounding_boxes(&held), bounding_boxes(&whole));
    }

    #[test]
    fn split_paragraph_stamps_the_font_size_on_every_part() {
        let document = assemble(
            paragraph(&[("Alpha one.", true), ("Bravo two.", true), ("Charlie three.", false)]),
            false,
        );
        let sizes: Vec<Option<f32>> = paragraph_elements(&document)
            .iter()
            .map(|element| element.measured_font_size())
            .collect();
        assert_eq!(sizes, [Some(12.0), Some(12.0), Some(12.0)]);
    }

    #[test]
    fn split_paragraph_gives_each_part_the_annotations_that_fall_in_it() {
        let mut bold = paragraph(&[("Alpha one.", true), ("Bravo two.", false)]);
        for line in &mut bold.lines {
            line.is_bold = true;
            for segment in &mut line.segments {
                segment.is_bold = true;
            }
        }
        let document = assemble(bold, false);
        let markdown = crate::rendering::render_markdown(&document);
        assert_eq!(markdown.trim_end(), "**Alpha one.**\n\n**Bravo two.**");
        let parts = paragraph_elements(&document);
        assert_eq!(parts.len(), 2);
        for part in parts {
            let ranges: Vec<(u32, u32)> = part
                .annotations
                .iter()
                .filter(|annotation| annotation.kind == AnnotationKind::Bold)
                .map(|annotation| (annotation.start, annotation.end))
                .collect();
            assert_eq!(ranges, [(0, part.text.len() as u32)], "{:?}", part.text);
        }
    }

    #[test]
    fn split_paragraph_starts_an_annotation_where_its_text_starts_in_the_part() {
        let mut mixed = paragraph(&[("Alpha one.", true), ("Bravo charlie", false)]);
        let mut bold = segment("two.", 680.0);
        bold.x = 110.0;
        bold.is_bold = true;
        mixed.lines[1].segments.push(bold);
        let document = assemble(mixed, false);
        assert_eq!(texts(&document), ["Alpha one.", "Bravo charlie two."]);
        let ranges: Vec<Vec<(u32, u32)>> = paragraph_elements(&document)
            .iter()
            .map(|part| {
                part.annotations
                    .iter()
                    .filter(|annotation| annotation.kind == AnnotationKind::Bold)
                    .map(|annotation| (annotation.start, annotation.end))
                    .collect()
            })
            .collect();
        assert_eq!(ranges, [vec![], vec![(14, 18)]]);
    }

    #[test]
    fn split_paragraph_stays_whole_when_the_text_holds_a_math_sentinel() {
        let text = format!("Alpha {}x{} one.", '\u{FDD0}', '\u{FDD1}');
        let document = assemble(paragraph(&[(text.as_str(), true), ("Bravo two.", false)]), false);
        assert_eq!(paragraph_elements(&document).len(), 1);
    }

    #[test]
    fn split_paragraph_ignores_inline_math_in_a_typewriter_paragraph() {
        let mut typed = paragraph(&[("so a = b + c", true), ("= d + e holds.", false)]);
        for line in &mut typed.lines {
            line.is_monospace = true;
            for segment in &mut line.segments {
                segment.is_monospace = true;
            }
        }
        let document = assemble(typed, true);
        let elements = texts(&document);
        assert_eq!(elements.len(), 2, "{elements:?}");
        assert!(elements.iter().all(|text| !text.contains('$')), "{elements:?}");
    }

    #[test]
    fn split_paragraph_reads_no_inline_math_in_text_that_holds_a_dollar_sign() {
        let document = assemble(
            paragraph(&[("cost $5 so a = b + c", true), ("= d + e holds.", false)]),
            true,
        );
        assert_eq!(texts(&document).len(), 2);
    }

    #[test]
    fn split_paragraph_cuts_where_a_math_span_ends_with_the_line() {
        let document = assemble(paragraph(&[("so a = b + c", true), ("holds here.", false)]), true);
        let elements = texts(&document);
        assert_eq!(elements.len(), 2, "{elements:?}");
        assert!(elements[0].ends_with("$a = b + c$"), "{elements:?}");
        assert_eq!(elements[1], "holds here.");
    }
}
