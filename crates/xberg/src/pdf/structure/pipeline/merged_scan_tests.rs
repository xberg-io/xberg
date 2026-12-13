//! Paragraph assembly of a merged scan page (#3984): the first read alone defines the heading blocks.
//! Each test has a control, the same lines without the merge record, which shows the failure the
//! rule prevents.

use super::*;
use crate::pdf::hierarchy::{FirstLineId, FirstRead, MergeRead};

const HEADING_MAP: [(f32, Option<u8>); 2] = [(12.0, Some(1)), (8.0, None)];

/// The first read's own place of a line: what the first read alone made of it.
struct Placed {
    text: &'static str,
    y: f32,
    font_size: f32,
}

fn line(text: &str, y: f32, font_size: f32, merge_read: Option<MergeRead>) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x: 72.0,
        y,
        width: 200.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        merge_read: merge_read.map(Box::new),
        ink_extent: None,
    }
}

fn first_read(index: u32, placed: &Placed) -> MergeRead {
    MergeRead::First(FirstRead {
        id: FirstLineId {
            block: [0, 0, 100, 100],
            index,
        },
        text: Box::from(placed.text),
        x: 72.0,
        y: placed.y,
        width: 200.0,
        height: placed.font_size,
        font_size: placed.font_size,
        heading: None,
    })
}

fn assemble(segments: Vec<SegmentData>) -> Vec<PdfParagraph> {
    let paragraph_gap_ys = compute_paragraph_gap_ys(&crate::pdf::structure::first_read::gap_lines(&segments));
    process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: segments,
            page_hints: None,
            table_bboxes: Vec::new(),
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: Vec::new(),
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys,
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &HEADING_MAP,
        None,
        &TextRepairWitnesses::default(),
    )
}

fn texts(paragraphs: &[PdfParagraph]) -> Vec<String> {
    paragraphs
        .iter()
        .map(|paragraph| {
            paragraph
                .lines
                .iter()
                .flat_map(|line| &line.segments)
                .map(|segment| segment.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// The merged line of a body line of the first read that the second read set in the heading's font: no
/// font, weight or gap signal separates it from the heading above it.
fn page_where_the_second_read_sets_the_body_in_the_heading_font(merged: bool) -> Vec<SegmentData> {
    let heading = Placed {
        text: "Chapter One",
        y: 700.0,
        font_size: 12.0,
    };
    let body = Placed {
        text: "plain body words",
        y: 686.0,
        font_size: 8.0,
    };
    vec![
        line("Chapter One", 700.0, 12.0, merged.then(|| first_read(0, &heading))),
        line(
            "plain body words and more",
            686.0,
            12.0,
            merged.then(|| first_read(1, &body)),
        ),
    ]
}

#[test]
fn a_heading_of_the_first_read_does_not_run_into_the_text_after_it() {
    let control = assemble(page_where_the_second_read_sets_the_body_in_the_heading_font(false));
    assert_eq!(
        texts(&control),
        ["Chapter One plain body words and more"],
        "control: without the merge record nothing separates the two lines"
    );

    let paragraphs = assemble(page_where_the_second_read_sets_the_body_in_the_heading_font(true));
    assert_eq!(texts(&paragraphs), ["Chapter One", "plain body words and more"]);
    assert_eq!(paragraphs[0].heading_level, Some(1));
    assert_eq!(paragraphs[1].heading_level, None);
}

#[test]
fn a_line_only_the_second_read_holds_is_a_paragraph_of_its_own() {
    let body = Placed {
        text: "first read body line",
        y: 700.0,
        font_size: 8.0,
    };
    let page = |merged: bool| {
        vec![
            line("first read body line", 700.0, 8.0, merged.then(|| first_read(0, &body))),
            line(
                "a line only the second read holds",
                690.0,
                8.0,
                merged.then_some(MergeRead::SecondOnly),
            ),
        ]
    };
    assert_eq!(
        assemble(page(false)).len(),
        1,
        "control: the two lines are one paragraph without the merge record"
    );
    assert_eq!(assemble(page(true)).len(), 2);
}

#[test]
fn a_line_only_the_second_read_holds_inside_a_heading_is_after_the_heading() {
    let first = Placed {
        text: "Chapter One",
        y: 700.0,
        font_size: 12.0,
    };
    let second = Placed {
        text: "continued",
        y: 686.0,
        font_size: 12.0,
    };
    let page = |merged: bool| {
        vec![
            line("Chapter One", 700.0, 12.0, merged.then(|| first_read(0, &first))),
            line(
                "added by the second read",
                693.0,
                12.0,
                merged.then_some(MergeRead::SecondOnly),
            ),
            line("continued", 686.0, 12.0, merged.then(|| first_read(1, &second))),
        ]
    };
    let control = assemble(page(false));
    assert_ne!(
        texts(&control),
        ["Chapter One continued", "added by the second read"],
        "control: the added line stays between the lines of the heading without the rule"
    );

    let paragraphs = assemble(page(true));
    assert_eq!(
        texts(&paragraphs),
        ["Chapter One continued", "added by the second read"]
    );
    assert_eq!(paragraphs[0].heading_level, Some(1));
    assert_eq!(paragraphs[0].lines.len(), 2);
}

#[test]
fn the_gaps_of_a_merged_page_are_the_gaps_of_its_first_read() {
    let mut page: Vec<SegmentData> = (0..6u32)
        .map(|index| {
            let placed = Placed {
                text: "first read body line",
                y: 700.0 - 10.0 * index as f32,
                font_size: 8.0,
            };
            line(placed.text, placed.y, 8.0, Some(first_read(index, &placed)))
        })
        .collect();
    let first_read_only = compute_paragraph_gap_ys(&page);
    // The second read adds a line far below, on its own, and a tall line between two lines of the first.
    page.push(line("added", 300.0, 8.0, Some(MergeRead::SecondOnly)));
    page.push(line("added tall", 655.0, 40.0, Some(MergeRead::SecondOnly)));
    assert_ne!(
        compute_paragraph_gap_ys(&page),
        first_read_only,
        "control: the second read's lines change the gaps of the page"
    );
    assert_eq!(
        compute_paragraph_gap_ys(&crate::pdf::structure::first_read::gap_lines(&page)),
        first_read_only
    );
}

/// The second read moved the second line of a heading below a gap of the first read. The gap stands
/// between the heading and the body in the first read, so it does not cut the heading.
#[test]
fn a_gap_of_the_merged_page_does_not_cut_a_heading_block_of_the_first_read() {
    let at = |text: &'static str, y: f32, font_size: f32| Placed { text, y, font_size };
    let first_lines = [
        at("Chapter One", 700.0, 12.0),
        at("continued", 688.0, 12.0),
        at("body words one", 640.0, 8.0),
        at("body words two", 630.0, 8.0),
        at("body words three", 620.0, 8.0),
        at("body words four", 610.0, 8.0),
    ];
    let merged_y = [700.0, 655.0, 640.0, 630.0, 620.0, 610.0];
    let page: Vec<SegmentData> = first_lines
        .iter()
        .zip(merged_y)
        .enumerate()
        .map(|(index, (placed, y))| line(placed.text, y, placed.font_size, Some(first_read(index as u32, placed))))
        .collect();
    let gaps = compute_paragraph_gap_ys(&crate::pdf::structure::first_read::gap_lines(&page));
    assert!(
        gaps.iter().any(|gap| *gap < 700.0 && *gap > 655.0),
        "a gap of the page lies between the two heading lines: {gaps:?}"
    );
    let paragraphs = assemble(page);
    assert_eq!(texts(&paragraphs)[0], "Chapter One continued");
    assert_eq!(paragraphs[0].heading_level, Some(1));
}

/// The elements the document build makes of one merged page, each as its kind and its text.
fn build_page(page: Vec<SegmentData>) -> Vec<String> {
    let document = build_document_structure(
        vec![page],
        SegmentStructureConfig {
            k_clusters: 3,
            tables: &[],
            outline_entries: &[],
            strip_repeating_text: false,
            include_headers: true,
            include_footers: true,
            include_footnotes: true,
            include_watermarks: true,
            used_structure_tree: false,
            ocr_text: true,
            image_positions: &[],
            images: None,
            inject_placeholders: false,
            layout_hints: None,
            allow_single_column: true,
            cancel_token: None,
            #[cfg(feature = "layout-detection")]
            layout_images: None,
            #[cfg(feature = "layout-detection")]
            layout_results: None,
            #[cfg(feature = "layout-detection")]
            table_model: crate::core::config::layout::TableModel::Disabled,
            #[cfg(feature = "layout-detection")]
            table_overlap_preference: crate::core::config::layout::TableOverlapPreference::Content,
            #[cfg(feature = "layout-detection")]
            acceleration: None,
            #[cfg(feature = "layout-detection")]
            session_thread_budget: 1,
            #[cfg(feature = "layout-detection")]
            split_at_formula_regions: false,
        },
        #[cfg(feature = "layout-detection")]
        TableModelLoaders {
            available: |_, _, _| false,
            tatr: |_, _| None,
            slanet: |_, _, _| None,
        },
    )
    .expect("the document structure builds");
    document
        .elements
        .iter()
        .map(|element| format!("{:?}: {}", element.kind, element.text))
        .collect()
}

/// A page of the first read with a two-line heading above six body lines. The merged lines hold the
/// heading's words as `heading` and `continued`; with `merged` false the page has no merge record.
fn page_with_a_heading_of_two_lines(heading: &'static str, continued: &'static str, merged: bool) -> Vec<SegmentData> {
    let mut lines = vec![
        ("Chapter One", heading, 720.0, 12.0),
        ("continued here", continued, 706.0, 12.0),
    ];
    lines.extend((0..6).map(|i| {
        (
            "Body words end here.",
            "Body words end here.",
            680.0 - 10.0 * i as f32,
            8.0,
        )
    }));
    lines
        .into_iter()
        .enumerate()
        .map(|(index, (first, text, y, font_size))| {
            let placed = Placed {
                text: first,
                y,
                font_size,
            };
            line(text, y, font_size, merged.then(|| first_read(index as u32, &placed)))
        })
        .collect()
}

/// The second read reworded a heading of the first read so that it starts in lower case. A later
/// stage takes the level of such a paragraph. The lines of the heading block are the first read's
/// lines, so the heading keeps the first read's text and the block's level.
#[test]
fn a_heading_the_second_read_rewords_keeps_the_first_reads_text_and_level_through_the_document_build() {
    let control = build_page(page_with_a_heading_of_two_lines("chapter one", "continued here", false));
    assert_eq!(
        control[0], "Paragraph: chapter one continued here",
        "control: without the merge record a later stage takes the level"
    );
    let elements = build_page(page_with_a_heading_of_two_lines("chapter one", "continued here", true));
    assert_eq!(elements[0], "Heading { level: 1 }: Chapter One continued here");
}

/// Two paragraphs of the first read, four body lines each, apart by more than their line pitch, and
/// ten tall lines far below that only the second read holds.
fn page_with_tall_lines_only_the_second_read_holds() -> Vec<SegmentData> {
    let mut page: Vec<SegmentData> = (0..8u32)
        .map(|index| {
            let y = if index < 4 {
                700.0 - 10.0 * index as f32
            } else {
                640.0 - 10.0 * (index - 4) as f32
            };
            let placed = Placed {
                text: "group words",
                y,
                font_size: 8.0,
            };
            line("group words", y, 8.0, Some(first_read(index, &placed)))
        })
        .collect();
    page.extend((0..10).map(|i| {
        line(
            "second read",
            400.0 - 45.0 * i as f32,
            40.0,
            Some(MergeRead::SecondOnly),
        )
    }));
    page
}

/// The tall lines are not lines of the first read, so they do not set the paragraph gap of the page,
/// and the two paragraphs of the first read stay apart.
#[test]
fn tall_lines_only_the_second_read_holds_do_not_join_two_paragraphs_of_the_first_read() {
    let elements = build_page(page_with_tall_lines_only_the_second_read_holds());
    let paragraph = "Paragraph: group words group words group words group words";
    assert_eq!(elements[..2], [paragraph, paragraph]);
}
