use super::*;
use crate::ocr::layout_assembly::RecognizedTablesOutcome;
use crate::ocr::layout_assembly::metadata_tests::{
    recognized_fixture, recognized_fixture_with_partial_cell, recognized_fixture_with_rejected_region,
};
use crate::pdf::hierarchy::SegmentData;
use crate::pdf::structure::adapters::ocr_text_to_paragraphs;
use crate::pdf::structure::types::{PdfLine, PdfParagraph};
use crate::types::internal::{ElementKind, InternalDocument};

fn paragraph(lines: &[(&str, f32, f32, f32)]) -> PdfParagraph {
    let text = lines.iter().map(|(text, ..)| *text).collect::<Vec<_>>().join("\n");
    let mut paragraph = ocr_text_to_paragraphs(&text).remove(0);
    paragraph.lines = lines
        .iter()
        .map(|&(text, x, y, width)| PdfLine {
            segments: vec![SegmentData {
                text: text.to_owned(),
                x,
                y,
                width,
                height: 8.0,
                font_size: 8.0,
                is_bold: false,
                is_italic: false,
                is_monospace: false,
                baseline_y: y,
                rotation_degrees: 0.0,
                vertical_writing: false,
                assigned_role: None,
                inferred_space_offsets: vec![],
                ocr_heading_spans: None,
                heading_text: None,
                ink_extent: None,
                text_style: None,
            }],
            native_scripts: vec![],
            baseline_y: Some(y),
            dominant_font_size: 8.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        })
        .collect();
    let left = lines.iter().map(|&(_, x, ..)| x).fold(f32::INFINITY, f32::min);
    let bottom = lines.iter().map(|&(_, _, y, _)| y).fold(f32::INFINITY, f32::min);
    let right = lines
        .iter()
        .map(|&(_, x, _, width)| x + width)
        .fold(f32::NEG_INFINITY, f32::max);
    let top = lines
        .iter()
        .map(|&(_, _, y, _)| y + 8.0)
        .fold(f32::NEG_INFINITY, f32::max);
    paragraph.block_bbox = Some((left, bottom, right, top));
    paragraph
}

fn printed_body(offsets: &[f32], body: Vec<PdfParagraph>) -> String {
    let mut document = assembled_document(offsets, body);
    let printed = finalize_body(&mut document);
    assert_eq!(
        document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Table { .. }))
            .count(),
        offsets.len()
    );
    printed
}

fn assembled_document(offsets: &[f32], body: Vec<PdfParagraph>) -> InternalDocument {
    assemble_with_tables(offsets, body, || recognized_fixture(0, None).outcome)
}

fn assemble_with_tables(
    offsets: &[f32],
    body: Vec<PdfParagraph>,
    fixture: impl Fn() -> RecognizedTablesOutcome,
) -> InternalDocument {
    assemble_in_frame(
        offsets,
        body,
        fixture,
        crate::extractors::pdf::ocr::rendering::PageBoxPt::from_size((270.0, 100.0)),
    )
}

fn assemble_in_frame(
    offsets: &[f32],
    body: Vec<PdfParagraph>,
    fixture: impl Fn() -> RecognizedTablesOutcome,
    page_box: crate::extractors::pdf::ocr::rendering::PageBoxPt,
) -> InternalDocument {
    let mut tables = Vec::new();
    let mut grids = Vec::new();
    for &offset in offsets {
        let mut outcome = fixture();
        let bbox = &mut outcome.tables[0].detection_bbox;
        bbox.x1 += offset;
        bbox.x2 += offset;
        for bbox in outcome.grids[0]
            .as_mut()
            .unwrap()
            .cells
            .iter_mut()
            .filter_map(|cell| cell.bbox.as_mut())
        {
            bbox.x0 += f64::from(offset);
            bbox.x1 += f64::from(offset);
        }
        for word in outcome.word_rows[0].iter_mut().flatten() {
            word.bounds.x0 += f64::from(offset);
            word.bounds.x1 += f64::from(offset);
        }
        append_recognized_tables(
            &outcome,
            1,
            RecognizedTableFrame::PdfPage {
                raster: (270, 100),
                page_box,
            },
            None,
            &mut tables,
            &mut grids,
        );
    }
    assert_eq!(tables.len(), offsets.len());
    crate::pdf::structure::assemble_internal_document(vec![body], &tables, None, &[], &Default::default())
}

fn finalize_body(document: &mut InternalDocument) -> String {
    crate::extraction::derive::take_out_table_lines(document);
    document
        .elements
        .iter()
        .filter(|element| !matches!(element.kind, ElementKind::Table { .. }))
        .flat_map(|element| element.text.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn recognized_row_leaves_the_body_but_separately_positioned_prose_survives() {
    let body = vec![
        paragraph(&[("North Region", 20.0, 65.0, 68.0), ("New prose", 20.0, 47.0, 45.0)]),
        paragraph(&[("North Region", 140.0, 65.0, 68.0)]),
        paragraph(&[("North Region extended", 20.0, 40.0, 85.0)]),
        paragraph(&[("North Region", 20.0, 32.0, 95.0), ("Outside note", 120.0, 18.0, 45.0)]),
    ];
    let printed = printed_body(&[0.0], body);
    assert_eq!(printed.matches("North Region").count(), 3);
    assert!(printed.contains("New prose"));
    assert!(printed.contains("North Region extended"));
}

#[test]
fn neighboring_recognized_tables_claim_only_their_own_rows() {
    let body = vec![
        paragraph(&[("North Region", 20.0, 65.0, 68.0), ("Left prose", 20.0, 47.0, 45.0)]),
        paragraph(&[("North Region", 150.0, 65.0, 68.0), ("Right prose", 150.0, 47.0, 45.0)]),
        paragraph(&[("North Region", 94.0, 30.0, 67.0)]),
    ];
    let printed = printed_body(&[0.0, 130.0], body);
    assert_eq!(printed.matches("North Region").count(), 1);
    assert!(printed.contains("Left prose"));
    assert!(printed.contains("Right prose"));
}

#[test]
fn overlapping_recognized_tables_with_ambiguous_line_ownership_preserve_body() {
    let body = vec![paragraph(&[
        ("North Region", 20.0, 65.0, 68.0),
        ("New prose", 20.0, 47.0, 45.0),
    ])];
    let printed = printed_body(&[0.0, 0.0], body);
    assert!(printed.contains("North Region"));
    assert!(printed.contains("New prose"));
}

#[test]
fn the_same_printed_cells_cannot_pay_for_two_positioned_body_lines() {
    let body = vec![
        paragraph(&[("North Region", 20.0, 71.0, 68.0), ("Upper note", 20.0, 52.0, 45.0)]),
        paragraph(&[("North Region", 20.0, 67.0, 68.0), ("Lower note", 20.0, 25.0, 45.0)]),
    ];
    let printed = printed_body(&[0.0], body);
    assert_eq!(printed.matches("North Region").count(), 2);
    assert!(printed.contains("Upper note"));
    assert!(printed.contains("Lower note"));
}

#[test]
fn reversed_text_inside_the_row_does_not_match_the_printed_cells() {
    let body = vec![paragraph(&[
        ("Region North", 20.0, 65.0, 68.0),
        ("New prose", 20.0, 47.0, 45.0),
    ])];
    let printed = printed_body(&[0.0], body);
    assert!(printed.contains("Region North"));
    assert!(printed.contains("New prose"));
}

#[test]
fn matching_text_elsewhere_inside_the_table_does_not_claim_a_different_row() {
    let body = vec![paragraph(&[
        ("North Region", 20.0, 35.0, 68.0),
        ("New prose", 20.0, 26.0, 45.0),
    ])];
    let printed = printed_body(&[0.0], body);
    assert!(printed.contains("North Region"));
    assert!(printed.contains("New prose"));
}

#[test]
fn distinct_rows_can_share_one_retained_table_owner() {
    let body = vec![
        paragraph(&[("North Region", 20.0, 65.0, 68.0), ("First note", 20.0, 56.0, 45.0)]),
        paragraph(&[("A B", 20.0, 45.0, 68.0), ("Second note", 20.0, 16.0, 50.0)]),
    ];
    let mut assembled = assembled_document(&[0.0], body);
    let owners: Vec<_> = assembled
        .elements
        .iter()
        .filter_map(|element| element.without_table_lines.as_ref())
        .flat_map(|note| &note.layout_tables)
        .collect();
    assert_eq!(owners.len(), 2);
    assert!(std::sync::Arc::ptr_eq(owners[0], owners[1]));
    assert_eq!(finalize_body(&mut assembled), "First note Second note");
}

#[test]
fn only_the_exact_final_table_can_discharge_the_body_line() {
    let body = || {
        vec![paragraph(&[
            ("North Region", 20.0, 65.0, 68.0),
            ("New prose", 20.0, 47.0, 45.0),
        ])]
    };
    let mut assembled = assembled_document(&[0.0], body());
    assert_eq!(finalize_body(&mut assembled), "New prose");

    let changes: [fn(&mut crate::types::Table); 3] = [
        |table| table.page_number = 2,
        |table| table.bounding_box.as_mut().unwrap().x0 -= 5.0,
        |table| table.ocr_read = Default::default(),
    ];
    for change in changes {
        let mut assembled = assembled_document(&[0.0], body());
        change(&mut assembled.tables[0]);
        assert_eq!(finalize_body(&mut assembled), "North Region New prose");
    }
}

#[test]
fn the_table_prints_a_source_line_even_when_its_cell_has_another_line() {
    let fixture = || recognized_fixture_with_partial_cell().outcome;
    assert_eq!(fixture().tables[0].cells[0], ["North", "Region Later"]);
    let body = vec![paragraph(&[
        ("North Region", 20.0, 65.0, 68.0),
        ("Independent prose", 20.0, 47.0, 60.0),
    ])];
    let mut document = assemble_with_tables(&[0.0], body, fixture);
    assert_eq!(finalize_body(&mut document), "Independent prose");
    assert_eq!(document.tables[0].cells[0], ["North", "Region Later"]);
}

#[test]
fn a_standalone_paragraph_in_a_different_row_keeps_its_text() {
    let body = vec![paragraph(&[("North Region", 20.0, 35.0, 68.0)])];
    assert_eq!(printed_body(&[0.0], body), "North Region");
}

#[test]
fn a_standalone_paragraph_inside_two_table_boxes_keeps_its_text() {
    let body = vec![paragraph(&[("North Region", 20.0, 65.0, 68.0)])];
    assert_eq!(printed_body(&[0.0, 0.0], body), "North Region");
}

#[test]
fn two_standalone_paragraphs_cannot_claim_the_same_printed_words() {
    let body = vec![
        paragraph(&[("North Region", 20.0, 71.0, 68.0)]),
        paragraph(&[("North Region", 20.0, 67.0, 68.0)]),
    ];
    assert_eq!(printed_body(&[0.0], body), "North Region North Region");
}

#[test]
fn a_standalone_paragraph_is_kept_until_its_layout_owner_survives_derivation() {
    let body = || vec![paragraph(&[("North Region", 20.0, 65.0, 68.0)])];
    let mut assembled = assembled_document(&[0.0], body());
    assert!(
        assembled
            .elements
            .iter()
            .any(|element| element.text == "North Region" && element.without_table_lines.is_some())
    );
    assert_eq!(finalize_body(&mut assembled), "");

    let mut assembled = assembled_document(&[0.0], body());
    let mut replacement = assembled.tables[0].clone();
    replacement.page_number = 2;
    assembled.tables[0] = replacement;
    assert_eq!(finalize_body(&mut assembled), "North Region");
}

#[test]
fn recognized_layout_without_source_words_keeps_a_standalone_paragraph() {
    let body = vec![paragraph(&[("North Region", 20.0, 65.0, 68.0)])];
    let fixture = || {
        let mut outcome = recognized_fixture(0, None).outcome;
        outcome.word_rows[0].clear();
        outcome
    };
    let mut assembled = assemble_with_tables(&[0.0], body, fixture);
    assert_eq!(finalize_body(&mut assembled), "North Region");
}

#[test]
fn a_shifted_page_box_keeps_body_text_in_an_unproved_comparison_frame() {
    let bounds = crate::extractors::pdf::ocr::rendering::PageBoxPt {
        llx: 5.0,
        lly: 5.0,
        urx: 275.0,
        ury: 105.0,
    };
    let body = vec![paragraph(&[("North Region", 22.0, 70.0, 70.0)])];
    let mut document = assemble_in_frame(&[0.0], body, || recognized_fixture(0, None).outcome, bounds);
    assert_eq!(document.tables[0].bounding_box.as_ref().unwrap().x0, 15.0);
    assert_eq!(finalize_body(&mut document), "North Region");
}

#[test]
fn the_zero_origin_word_receipt_matches_anisotropically_scaled_body_geometry() {
    let bounds = crate::extractors::pdf::ocr::rendering::PageBoxPt::from_size((540.0, 300.0));
    let mut body = vec![paragraph(&[("North Region", 20.0, 65.0, 68.0)])];
    detached_mixed_frame::scale_paragraph_geometry(&mut body, (2.0, 3.0));
    let mut document = assemble_in_frame(&[0.0], body, || recognized_fixture(0, None).outcome, bounds);
    assert_eq!(document.tables[0].bounding_box.as_ref().unwrap().x1, 220.0);
    assert_eq!(finalize_body(&mut document), "");
}

#[test]
fn a_partial_table_overlap_can_make_a_source_word_ambiguous() {
    let body = vec![paragraph(&[("North Region", 20.0, 65.0, 68.0)])];
    assert_eq!(printed_body(&[0.0, 65.0], body), "North Region");
}

#[test]
fn disjoint_table_boxes_can_still_share_a_wide_source_word() {
    let body = vec![paragraph(&[("North Region", 20.0, 65.0, 85.0)])];
    let fixture = || {
        let mut outcome = recognized_fixture(0, None).outcome;
        let region = outcome.word_rows[0][0]
            .iter_mut()
            .find(|word| word.text.as_ref() == "Region")
            .unwrap();
        region.bounds.x1 = 130.0;
        outcome
    };
    let mut document = assemble_with_tables(&[0.0, 105.0], body, fixture);
    assert_eq!(finalize_body(&mut document), "North Region");
}

#[test]
fn a_rejected_region_keeps_recognized_layout_attribution_without_a_word_claim() {
    let body = vec![paragraph(&[("North Region", 20.0, 65.0, 68.0)])];
    let mut assembled = assemble_with_tables(&[0.0], body, || recognized_fixture_with_rejected_region().outcome);
    assert_eq!(assembled.tables[0].ocr_read.layout_words(), Some([].as_slice()));
    assert_eq!(finalize_body(&mut assembled), "North Region");
}

fn multisegment_body(region_x: f32, region_width: f32) -> Vec<PdfParagraph> {
    let right = region_x + region_width;
    let mut body = paragraph(&[("North Region", 20.0, 65.0, right - 20.0)]);
    let line = &mut body.lines[0];
    let mut region = line.segments[0].clone();
    region.text = "Region".to_owned();
    region.x = region_x;
    region.width = region_width;
    line.segments[0].text = "North".to_owned();
    line.segments[0].width = 28.0;
    line.segments.push(region);
    vec![body]
}

#[test]
fn text_in_the_gap_between_body_segments_cannot_discharge_a_source_word() {
    assert_eq!(printed_body(&[0.0], multisegment_body(93.0, 8.0)), "North Region");
}

#[test]
fn each_positioned_body_segment_can_match_its_own_printed_words() {
    assert_eq!(printed_body(&[0.0], multisegment_body(66.0, 24.0)), "");
}

#[test]
fn a_retained_table_dto_without_a_published_element_does_not_discharge_its_body() {
    let body = vec![paragraph(&[("North Region", 20.0, 65.0, 68.0)])];
    let mut assembled = assembled_document(&[0.0], body);
    assert!(
        assembled
            .elements
            .iter()
            .any(|element| element.without_table_lines.is_some())
    );
    assembled
        .elements
        .retain(|element| !matches!(element.kind, ElementKind::Table { .. }));
    assert_eq!(assembled.tables.len(), 1);
    assert_eq!(finalize_body(&mut assembled), "North Region");
}
