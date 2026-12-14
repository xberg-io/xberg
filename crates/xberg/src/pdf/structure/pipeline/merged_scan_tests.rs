//! The document build of a merged scan page (#3984): the headings are the headings of the first read alone,
//! and the second read adds body text. Each test compares the merged page with the page of the first read
//! alone, and has a control, the same lines without the merge record, which shows the failure the rule
//! prevents.

use super::*;
use crate::pdf::hierarchy::{FirstLineId, FirstRead, MergeRead};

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

/// The record of first-read line `index`: its text, its baseline and its font size.
fn first_read(index: u32, text: &str, y: f32, font_size: f32) -> MergeRead {
    MergeRead::First(FirstRead {
        id: FirstLineId {
            block: [0, 0, 100, 100],
            index,
        },
        text: Box::from(text),
        x: 72.0,
        y,
        width: 200.0,
        height: font_size,
        font_size,
    })
}

/// The elements the document build makes of one page, each as its kind and its text.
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

fn headings(elements: &[String]) -> Vec<&String> {
    elements
        .iter()
        .filter(|element| element.starts_with("Heading"))
        .collect()
}

/// The heading the first read alone gives [`page_with_a_heading_of_two_lines`].
const FIRST_READ_HEADING: &str = "Heading { level: 1 }: Chapter One continued here";

/// A page of the first read with a two-line heading above six body lines. The merged lines hold the
/// heading's words as `heading` and `continued`, and the first body line as `body`; with `merged` false
/// the page has no merge record.
fn page_with_a_heading_of_two_lines(
    heading: &'static str,
    continued: &'static str,
    body: &'static str,
    merged: bool,
) -> Vec<SegmentData> {
    let mut lines = vec![
        ("Chapter One", heading, 720.0, 12.0),
        ("continued here", continued, 706.0, 12.0),
        ("Body words end here.", body, 680.0, 8.0),
    ];
    lines.extend((1..6).map(|i| {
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
            let record = merged.then(|| first_read(index as u32, first, y, font_size));
            line(text, y, font_size, record)
        })
        .collect()
}

fn first_read_page() -> Vec<SegmentData> {
    page_with_a_heading_of_two_lines("Chapter One", "continued here", "Body words end here.", false)
}

#[test]
fn the_page_of_the_first_read_alone_has_one_heading() {
    assert_eq!(headings(&build_page(first_read_page())), [FIRST_READ_HEADING]);
}

/// The second read reworded a heading of the first read so that it starts in lower case. A later stage
/// takes the level of such a paragraph.
#[test]
fn a_heading_the_second_read_rewords_keeps_the_first_reads_text_and_level() {
    let reworded = |merged| {
        build_page(page_with_a_heading_of_two_lines(
            "chapter one",
            "continued here",
            "Body words end here.",
            merged,
        ))
    };
    assert_eq!(
        reworded(false)[0],
        "Paragraph: chapter one continued here",
        "control: without the merge record a later stage takes the level"
    );
    assert_eq!(reworded(true), build_page(first_read_page()));
}

#[test]
fn the_words_the_second_read_adds_to_a_heading_follow_it_as_body_text() {
    let added = |merged| {
        build_page(page_with_a_heading_of_two_lines(
            "Chapter One",
            "continued here and more",
            "Body words end here.",
            merged,
        ))
    };
    assert_ne!(
        headings(&added(false)),
        [FIRST_READ_HEADING],
        "control: without the merge record the heading holds the added words"
    );
    let elements = added(true);
    assert_eq!(elements[..2], [FIRST_READ_HEADING, "Paragraph: and more"]);
    assert_eq!(headings(&elements), [FIRST_READ_HEADING]);
}

#[test]
fn a_body_line_takes_the_words_of_the_second_read() {
    let elements = build_page(page_with_a_heading_of_two_lines(
        "Chapter One",
        "continued here",
        "Body words end here. And more words.",
        true,
    ));
    assert_eq!(headings(&elements), [FIRST_READ_HEADING]);
    assert!(
        elements[1].starts_with("Paragraph: Body words end here. And more words. Body words end here."),
        "the line holds the second read's words in its paragraph: {elements:?}"
    );
}

/// A line in a large font above the heading, which only the second read holds: a title by its place and
/// its size.
#[test]
fn a_line_only_the_second_read_holds_is_body_text_and_changes_no_heading() {
    let page = |record: Option<MergeRead>| {
        let merged = record.is_some();
        let mut page =
            page_with_a_heading_of_two_lines("Chapter One", "continued here", "Body words end here.", merged);
        page.insert(0, line("Great Big Words", 760.0, 30.0, record));
        page
    };
    assert_ne!(
        headings(&build_page(page(None))),
        [FIRST_READ_HEADING],
        "control: without the merge record the line changes the headings of the page"
    );
    let elements = build_page(page(Some(MergeRead::SecondOnly)));
    assert_eq!(elements[..2], ["Paragraph: Great Big Words", FIRST_READ_HEADING]);
    assert_eq!(elements[2..], build_page(first_read_page())[1..]);

    // A line whose first-read text the noise prune removes is no line of the first read either. ~keep
    let mut pruned = first_read(9, "~ ^ | ` ~", 760.0, 30.0);
    pruned.leave_first_read();
    let elements = build_page(page(Some(pruned)));
    assert_eq!(elements[..2], ["Paragraph: Great Big Words", FIRST_READ_HEADING]);
}

/// Two paragraphs of the first read, four body lines each, apart by more than their line pitch, and
/// ten tall lines far below that only the second read holds.
fn page_with_tall_lines_only_the_second_read_holds(merged: bool) -> Vec<SegmentData> {
    let mut page: Vec<SegmentData> = (0..8u32)
        .map(|index| {
            let y = if index < 4 {
                700.0 - 10.0 * index as f32
            } else {
                640.0 - 10.0 * (index - 4) as f32
            };
            line(
                "group words",
                y,
                8.0,
                merged.then(|| first_read(index, "group words", y, 8.0)),
            )
        })
        .collect();
    page.extend((0..10).map(|i| {
        line(
            "second read",
            400.0 - 45.0 * i as f32,
            40.0,
            merged.then_some(MergeRead::SecondOnly),
        )
    }));
    page
}

/// The tall lines are not lines of the first read, so they do not set the paragraph gap of the page,
/// and the two paragraphs of the first read stay apart.
#[test]
fn tall_lines_only_the_second_read_holds_do_not_join_two_paragraphs_of_the_first_read() {
    let paragraph = "Paragraph: group words group words group words group words";
    let control = build_page(page_with_tall_lines_only_the_second_read_holds(false));
    assert_ne!(
        control[..2],
        [paragraph, paragraph],
        "control: without the merge record the tall lines change the paragraphs of the first read"
    );
    let elements = build_page(page_with_tall_lines_only_the_second_read_holds(true));
    assert_eq!(elements[..2], [paragraph, paragraph]);
    assert!(
        elements[2..].iter().all(|element| element.starts_with("Paragraph: ")),
        "the second read's lines are body text: {elements:?}"
    );
}
