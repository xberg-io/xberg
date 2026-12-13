//! A line set below a column set reads after the whole set, and a paragraph that runs on in the next
//! column stays one paragraph (#4153).

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::core::config::{ExtractionConfig, OutputFormat};

const PAGE_WIDTH: f32 = 595.0;
const PAGE_HEIGHT: f32 = 842.0;
const LEFT: f32 = 60.0;
const BODY_SIZE: f32 = 10.5;
const BODY_PITCH: f32 = 13.5;
const HEADING_SIZE: f32 = 14.0;
const HEADING_PITCH: f32 = 16.5;
const PARAGRAPH_GAP: f32 = 10.0;
const BELOW_GAP: f32 = 31.5;

enum Item {
    Heading(&'static str),
    Line(&'static str),
    Gap,
}

enum Where {
    Column(usize),
    AcrossAll,
}

struct Below {
    text: &'static str,
    at: Where,
}

struct Page {
    title: Option<&'static str>,
    columns: Vec<Vec<Item>>,
    below: Option<Below>,
}

const TITLE: &str = "Town Newsletter";
const COUNCIL: &str = "Council office";
const COUNCIL_LINES: [&str; 3] = [
    "The council office is open on",
    "weekdays. You can apply for cards",
    "and register your address there.",
];
const MUSEUM: &str = "Harbour museum";
const MUSEUM_LINES: [&str; 6] = [
    "The harbour museum opens its doors to",
    "visitors on weekdays from nine until",
    "five. During the summer season the",
    "guided tours start every hour and last",
    "about forty minutes. Groups of ten or",
    "more guests should book a tour first.",
];
const VOLUNTEERS: &str = "Volunteers wanted";
const VOLUNTEER_LINES: [&str; 3] = [
    "We are looking for helpers who sort",
    "the archive photographs on Thursday",
    "evenings. Coffee and cake are served.",
];
const SWIMMING_LINES: [&str; 3] = [
    "Swimming lessons for children start",
    "in September. Please register",
    "at the pool office.",
];
const BOATS_LINES: [&str; 3] = [
    "Boat guides can be borrowed at",
    "the front desk. The loan is free",
    "of charge and lasts for one day.",
];
const NOTICE_LINES: [&str; 4] = [
    "For the full opening times of",
    "the museum and the harbour walk",
    "please see the notice board in",
    "the hall near",
];
const PHONE_LINE: &str = "Tel: 555 0100, open on weekdays";
const RECYCLING_LINES: [&str; 3] = [
    "Paper, glass and metal are",
    "collected on separate days in",
    "the northern districts.",
];
const CAPTION: &str = "Figure 3: The old harbour seen from the west.";
const IMPRINT: &str = "Published by Example Town";
const WIDE_IMPRINT: &str = "Published by Example Town for all households of the district, Market Square 1.";

fn heading(text: &'static str) -> Item {
    Item::Heading(text)
}

fn paragraph(lines: &[&'static str]) -> Vec<Item> {
    lines.iter().copied().map(Item::Line).collect()
}

/// The parts of a column, one gap of a paragraph after each part that ends in a body line.
fn column(parts: Vec<Vec<Item>>) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    for part in parts {
        if matches!(items.last(), Some(Item::Line(_))) {
            items.push(Item::Gap);
        }
        items.extend(part);
    }
    items
}

fn pdf_text(text: &str) -> String {
    text.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")
}

fn build_pdf(page: &Page) -> Vec<u8> {
    let count = page.columns.len();
    let gutter = if count == 2 { 40.0 } else { 24.0 };
    let usable = PAGE_WIDTH - 2.0 * LEFT;
    let width = (usable - gutter * (count as f32 - 1.0)) / count as f32;
    let column_x = |index: usize| LEFT + index as f32 * (width + gutter);
    let mut stream = String::new();
    let mut put = |font: &str, size: f32, x: f32, top: f32, text: &str| {
        stream.push_str(&format!(
            "BT /{font} {size} Tf 1 0 0 1 {x:.2} {:.2} Tm ({}) Tj ET\n",
            PAGE_HEIGHT - top - size,
            pdf_text(text)
        ));
    };
    let mut start = 90.0;
    if let Some(title) = page.title {
        put("F2", 20.0, LEFT, 90.0, title);
        start += 40.0;
    }
    let mut bottoms = Vec::new();
    for (index, items) in page.columns.iter().enumerate() {
        let mut top = start;
        for item in items {
            match item {
                Item::Heading(text) => {
                    put("F2", HEADING_SIZE, column_x(index), top, text);
                    top += HEADING_PITCH;
                }
                Item::Line(text) => {
                    put("F1", BODY_SIZE, column_x(index), top, text);
                    top += BODY_PITCH;
                }
                Item::Gap => top += PARAGRAPH_GAP,
            }
        }
        bottoms.push(top);
    }
    if let Some(below) = &page.below {
        let top = bottoms.iter().copied().fold(f32::MIN, f32::max) + BELOW_GAP - BODY_PITCH;
        let x = match below.at {
            Where::Column(index) => column_x(index),
            Where::AcrossAll => LEFT,
        };
        put("F1", BODY_SIZE, x, top, below.text);
    }
    let mut pdf = Vec::new();
    let mut offsets = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_WIDTH} {PAGE_HEIGHT}] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>"
        ),
        format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_string(),
    ];
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \r\n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \r\n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

fn blocks_of(page: &Page) -> Vec<String> {
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..ExtractionConfig::default()
    };
    let content = extract_bytes_document_blocking(&build_pdf(page), "application/pdf", &config)
        .expect("the generated column page must extract")
        .content;
    content
        .split("\n\n")
        .map(|block| {
            block
                .trim_start_matches('#')
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|block| !block.is_empty())
        .collect()
}

fn joined(lines: &[&str]) -> String {
    lines.join(" ")
}

/// The page of the issue: a paragraph of the second section runs from the foot of the first column
/// to the top of the second.
fn issue_page(below: Option<Below>) -> Page {
    Page {
        title: Some(TITLE),
        columns: vec![
            column(vec![
                vec![heading(COUNCIL)],
                paragraph(&COUNCIL_LINES),
                vec![heading(MUSEUM)],
                paragraph(&MUSEUM_LINES[..3]),
            ]),
            column(vec![
                paragraph(&MUSEUM_LINES[3..]),
                vec![heading(VOLUNTEERS)],
                paragraph(&VOLUNTEER_LINES),
            ]),
        ],
        below,
    }
}

fn issue_blocks(below: Option<&str>) -> Vec<String> {
    let mut blocks = vec![
        TITLE.to_string(),
        COUNCIL.to_string(),
        joined(&COUNCIL_LINES),
        MUSEUM.to_string(),
        joined(&MUSEUM_LINES),
        VOLUNTEERS.to_string(),
        joined(&VOLUNTEER_LINES),
    ];
    blocks.extend(below.map(str::to_string));
    blocks
}

#[test]
fn a_short_line_under_the_left_column_reads_after_both_columns() {
    let page = issue_page(Some(Below {
        text: IMPRINT,
        at: Where::Column(0),
    }));

    assert_eq!(blocks_of(&page), issue_blocks(Some(IMPRINT)));
}

#[test]
fn a_short_line_under_the_right_column_leaves_the_order_unchanged() {
    let page = issue_page(Some(Below {
        text: IMPRINT,
        at: Where::Column(1),
    }));

    assert_eq!(blocks_of(&page), issue_blocks(Some(IMPRINT)));
}

#[test]
fn a_line_across_both_columns_stays_last_and_the_paragraph_joins() {
    let page = issue_page(Some(Below {
        text: WIDE_IMPRINT,
        at: Where::AcrossAll,
    }));

    assert_eq!(blocks_of(&page), issue_blocks(Some(WIDE_IMPRINT)));
}

#[test]
fn a_paragraph_joins_across_the_column_break_without_a_line_below() {
    assert_eq!(blocks_of(&issue_page(None)), issue_blocks(None));
}

const ORCHARD: [&str; 15] = [
    "The orchard society",
    "meets in the old school",
    "hall on the first Monday",
    "of each month. Members",
    "bring cuttings and",
    "seedlings to swap, and a",
    "guest speaker talks about",
    "pruning and grafting. New",
    "members are always",
    "welcome and may join at",
    "the door. Bus line twelve",
    "takes a new route while",
    "the bridge is closed. A",
    "printed timetable is",
    "available at the town hall.",
];

fn three_column_page(below: Option<Below>) -> Page {
    Page {
        title: Some(TITLE),
        columns: vec![
            column(vec![vec![heading(MUSEUM)], paragraph(&ORCHARD[..5])]),
            paragraph(&ORCHARD[5..11]),
            paragraph(&ORCHARD[11..]),
        ],
        below,
    }
}

fn three_column_blocks(below: Option<&str>) -> Vec<String> {
    let mut blocks = vec![TITLE.to_string(), MUSEUM.to_string(), joined(&ORCHARD)];
    blocks.extend(below.map(str::to_string));
    blocks
}

#[test]
fn a_paragraph_runs_through_three_columns() {
    for (at, text) in [
        (Where::Column(0), "Published by Example Town"),
        (Where::Column(1), "Published by Example Town"),
        (Where::AcrossAll, WIDE_IMPRINT),
    ] {
        let page = three_column_page(Some(Below { text, at }));

        assert_eq!(blocks_of(&page), three_column_blocks(Some(text)), "line below: {text}");
    }
}

fn second_column_opening_a_section(first_column_end: Vec<Item>, below: Option<Below>) -> Page {
    Page {
        title: Some(TITLE),
        columns: vec![
            column(vec![
                vec![heading(COUNCIL)],
                paragraph(&COUNCIL_LINES),
                vec![heading(MUSEUM)],
                first_column_end,
            ]),
            column(vec![
                vec![heading(VOLUNTEERS)],
                paragraph(&VOLUNTEER_LINES),
                paragraph(&SWIMMING_LINES),
            ]),
        ],
        below,
    }
}

fn section_blocks(museum: &[&str], below: Option<&str>) -> Vec<String> {
    let mut blocks = vec![
        TITLE.to_string(),
        COUNCIL.to_string(),
        joined(&COUNCIL_LINES),
        MUSEUM.to_string(),
        joined(museum),
        VOLUNTEERS.to_string(),
        joined(&VOLUNTEER_LINES),
        joined(&SWIMMING_LINES),
    ];
    blocks.extend(below.map(str::to_string));
    blocks
}

#[test]
fn a_full_sentence_at_a_column_bottom_stays_a_paragraph_end() {
    let with_line = second_column_opening_a_section(
        paragraph(&BOATS_LINES),
        Some(Below {
            text: IMPRINT,
            at: Where::Column(0),
        }),
    );
    let without_line = second_column_opening_a_section(paragraph(&BOATS_LINES), None);

    assert_eq!(blocks_of(&with_line), section_blocks(&BOATS_LINES, Some(IMPRINT)));
    assert_eq!(blocks_of(&without_line), section_blocks(&BOATS_LINES, None));
}

#[test]
fn an_unterminated_column_end_is_not_joined_to_a_heading_opening_the_next_column() {
    let with_line = second_column_opening_a_section(
        paragraph(&NOTICE_LINES),
        Some(Below {
            text: IMPRINT,
            at: Where::Column(0),
        }),
    );
    let without_line = second_column_opening_a_section(paragraph(&NOTICE_LINES), None);

    assert_eq!(blocks_of(&with_line), section_blocks(&NOTICE_LINES, Some(IMPRINT)));
    assert_eq!(blocks_of(&without_line), section_blocks(&NOTICE_LINES, None));
}

#[test]
fn a_longer_column_keeps_its_last_paragraph() {
    let page = Page {
        title: Some(TITLE),
        columns: vec![
            column(vec![
                vec![heading(COUNCIL)],
                paragraph(&COUNCIL_LINES),
                vec![heading(MUSEUM)],
                paragraph(&BOATS_LINES),
                paragraph(&[PHONE_LINE]),
            ]),
            column(vec![
                vec![heading(VOLUNTEERS)],
                paragraph(&VOLUNTEER_LINES),
                paragraph(&SWIMMING_LINES),
            ]),
        ],
        below: None,
    };

    let expected = vec![
        TITLE.to_string(),
        COUNCIL.to_string(),
        joined(&COUNCIL_LINES),
        MUSEUM.to_string(),
        joined(&BOATS_LINES),
        PHONE_LINE.to_string(),
        VOLUNTEERS.to_string(),
        joined(&VOLUNTEER_LINES),
        joined(&SWIMMING_LINES),
    ];
    assert_eq!(blocks_of(&page), expected);
}

#[test]
fn a_caption_with_text_beside_it_stays_in_its_column() {
    let page = Page {
        title: Some(TITLE),
        columns: vec![
            column(vec![
                vec![heading(COUNCIL)],
                paragraph(&COUNCIL_LINES),
                vec![heading(MUSEUM)],
                paragraph(&BOATS_LINES),
                vec![Item::Gap, Item::Line(CAPTION)],
            ]),
            column(vec![
                vec![heading(VOLUNTEERS)],
                paragraph(&VOLUNTEER_LINES),
                paragraph(&SWIMMING_LINES),
                paragraph(&RECYCLING_LINES),
            ]),
        ],
        below: None,
    };

    let text = blocks_of(&page).join(" ");

    let position = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} missing from {text:?}"))
    };
    assert!(position("Boat guides") < position(CAPTION));
    assert!(position(CAPTION) < position(VOLUNTEERS));
}

#[test]
fn a_single_column_page_keeps_its_last_line_last() {
    let page = Page {
        title: None,
        columns: vec![column(vec![
            vec![heading(MUSEUM)],
            paragraph(&MUSEUM_LINES),
            vec![heading(VOLUNTEERS)],
            paragraph(&VOLUNTEER_LINES),
        ])],
        below: Some(Below {
            text: IMPRINT,
            at: Where::Column(0),
        }),
    };

    let expected = vec![
        MUSEUM.to_string(),
        joined(&MUSEUM_LINES),
        VOLUNTEERS.to_string(),
        joined(&VOLUNTEER_LINES),
        IMPRINT.to_string(),
    ];
    assert_eq!(blocks_of(&page), expected);
}

/// GH#1806: a column that ends a sentence, beside a column that opens a numbered section, are two
/// elements.
#[test]
fn a_sentence_end_beside_a_numbered_section_keeps_its_break() {
    const SECTION_LINES: [&str; 2] = ["The gas supply is switched off", "before any work on the meter starts."];
    let page = Page {
        title: Some(TITLE),
        columns: vec![
            column(vec![
                vec![heading(COUNCIL)],
                paragraph(&COUNCIL_LINES),
                vec![heading(MUSEUM)],
                paragraph(&BOATS_LINES),
            ]),
            column(vec![
                vec![heading("1.3 Gas installation")],
                paragraph(&SECTION_LINES),
                vec![heading(VOLUNTEERS)],
                paragraph(&VOLUNTEER_LINES),
            ]),
        ],
        below: None,
    };

    let expected = vec![
        TITLE.to_string(),
        COUNCIL.to_string(),
        joined(&COUNCIL_LINES),
        MUSEUM.to_string(),
        joined(&BOATS_LINES),
        "1.3 Gas installation".to_string(),
        joined(&SECTION_LINES),
        VOLUNTEERS.to_string(),
        joined(&VOLUNTEER_LINES),
    ];
    assert_eq!(blocks_of(&page), expected);
}
