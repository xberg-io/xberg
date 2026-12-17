//! Plain text from a PDF starts a new paragraph at a column change only where the paragraph ends
//! there (#4205).

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::core::config::{ExtractionConfig, OutputFormat};

const PAGE_WIDTH: f32 = 595.0;
const PAGE_HEIGHT: f32 = 842.0;
const TOP: f32 = 90.0;
const BODY_SIZE: f32 = 10.5;
const BODY_PITCH: f32 = 13.5;
const HEADING_SIZE: f32 = 14.0;
const HEADING_PITCH: f32 = 16.5;

enum Item {
    Heading(&'static str),
    Line(&'static str),
    /// A line set in `font` (`F1` regular, `F2` bold) at `size` points.
    Styled(&'static str, &'static str, f32),
    Gap(f32),
}

/// The texts of one kind of document. Both kinds use the same layouts with different words.
struct Kind {
    title: &'static str,
    heading_a: &'static str,
    para_a: [&'static str; 3],
    heading_run: &'static str,
    run: [&'static str; 6],
    heading_b: &'static str,
    para_b: [&'static str; 3],
    para_c: [&'static str; 3],
    run_three: [&'static str; 15],
}

const NEWS: Kind = Kind {
    title: "Town Newsletter",
    para_c: [
        "Swimming lessons for children start",
        "in September. Please register",
        "at the pool office.",
    ],
    heading_a: "Council office",
    para_a: [
        "The council office is open on",
        "weekdays. You can apply for cards",
        "and register your address there.",
    ],
    heading_run: "Harbour museum",
    run: [
        "The harbour museum opens its doors to",
        "visitors on weekdays from nine until",
        "five. During the summer season the",
        "guided tours start every hour and last",
        "about forty minutes. Groups of ten or",
        "more guests should book a tour first.",
    ],
    heading_b: "Volunteers wanted",
    para_b: [
        "We are looking for helpers who sort",
        "the archive photographs on Thursday",
        "evenings. Coffee and cake are served.",
    ],
    run_three: [
        "The orchard society meets in",
        "the old school hall on the",
        "first Monday of each month.",
        "Members bring cuttings and",
        "seedlings to swap, and a",
        "guest speaker talks about",
        "pruning and grafting. New",
        "members are always welcome",
        "and may join at the door.",
        "Bus line twelve takes a new",
        "route while the bridge is",
        "closed. A printed timetable",
        "is available at the town",
        "hall. Please ask at the desk",
        "if you need a larger copy.",
    ],
};

const PAPER: Kind = Kind {
    title: "Wetland Survey Report",
    para_c: [
        "Cores were stored cold and",
        "weighed within two days of",
        "the field visit.",
    ],
    heading_a: "Study area",
    para_a: [
        "Plots were laid out along three",
        "transects across the wetland.",
        "Each plot measured ten metres.",
    ],
    heading_run: "Sampling methods",
    run: [
        "Soil cores were taken at five depths",
        "from each plot during the dry season.",
        "Samples were dried at sixty degrees",
        "and sieved before the analysis of",
        "organic carbon, which followed the",
        "standard loss on ignition method.",
    ],
    heading_b: "Statistical analysis",
    para_b: [
        "Differences between transects were",
        "tested with an analysis of variance.",
        "Means are given with standard errors.",
    ],
    run_three: [
        "Water level was logged each",
        "week with a pressure sensor",
        "fixed to a post in every plot.",
        "The readings were then",
        "averaged by month, and the",
        "rainfall came from the",
        "nearest weather station.",
        "It lies about four kilometres",
        "from the site and was summed",
        "over the same monthly",
        "periods as the logger. Soil",
        "moisture was measured with",
        "a hand probe on the same",
        "days as the soil cores were",
        "taken from each plot.",
    ],
};

fn lines(texts: &[&'static str]) -> Vec<Item> {
    texts.iter().copied().map(Item::Line).collect()
}

/// The parts of a column, a paragraph gap after each part that ends in a body line.
fn column(parts: Vec<Vec<Item>>) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    for part in parts {
        if matches!(items.last(), Some(Item::Line(_))) {
            items.push(Item::Gap(10.0));
        }
        items.extend(part);
    }
    items
}

fn pdf_text(text: &str) -> String {
    text.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")
}

fn build_pdf(title: &str, columns: &[Vec<Item>]) -> Vec<u8> {
    let (left, pitch) = match columns.len() {
        1 => (60.0, 0.0),
        2 => (60.0, 240.0),
        _ => (50.0, 180.0),
    };
    let mut stream = format!(
        "BT /F2 20 Tf 1 0 0 1 {left:.2} {:.2} Tm ({}) Tj ET\n",
        PAGE_HEIGHT - TOP - 20.0,
        pdf_text(title)
    );
    for (index, items) in columns.iter().enumerate() {
        let x = left + index as f32 * pitch;
        let mut top = TOP + 40.0;
        for item in items {
            let (font, size, text, step) = match item {
                Item::Heading(text) => ("F2", HEADING_SIZE, *text, HEADING_PITCH),
                Item::Line(text) => ("F1", BODY_SIZE, *text, BODY_PITCH),
                Item::Styled(text, font, size) => (*font, *size, *text, size + 3.0),
                Item::Gap(gap) => {
                    top += gap;
                    continue;
                }
            };
            stream.push_str(&format!(
                "BT /{font} {size} Tf 1 0 0 1 {x:.2} {:.2} Tm ({}) Tj ET\n",
                PAGE_HEIGHT - top - size,
                pdf_text(text)
            ));
            top += step;
        }
    }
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
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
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

fn blocks_of(kind: &Kind, columns: &[Vec<Item>], output_format: OutputFormat) -> Vec<String> {
    let config = ExtractionConfig {
        use_cache: false,
        output_format,
        ..ExtractionConfig::default()
    };
    let content = extract_bytes_document_blocking(&build_pdf(kind.title, columns), "application/pdf", &config)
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

fn plain_blocks(kind: &Kind, columns: &[Vec<Item>]) -> Vec<String> {
    blocks_of(kind, columns, OutputFormat::Plain)
}

/// The title of the page, then the paragraphs under it.
fn titled(kind: &Kind, blocks: Vec<String>) -> Vec<String> {
    std::iter::once(text(kind.title)).chain(blocks).collect()
}

fn joined(lines: &[&str]) -> String {
    lines.join(" ")
}

fn text(text: &str) -> String {
    text.to_string()
}

/// A heading and the lines under it, as plain text writes them: one line break apart.
fn section(heading: &str, lines: &[&str]) -> String {
    format!("{heading} {}", joined(lines))
}

/// A paragraph runs from the foot of the first column to the top of the second.
fn two_column_run_on(kind: &Kind) -> Vec<Vec<Item>> {
    vec![
        column(vec![
            vec![Item::Heading(kind.heading_a)],
            lines(&kind.para_a),
            vec![Item::Heading(kind.heading_run)],
            lines(&kind.run[..3]),
        ]),
        column(vec![
            lines(&kind.run[3..]),
            vec![Item::Heading(kind.heading_b)],
            lines(&kind.para_b),
        ]),
    ]
}

fn two_column_run_on_blocks(kind: &Kind) -> Vec<String> {
    titled(
        kind,
        vec![
            section(kind.heading_a, &kind.para_a),
            section(kind.heading_run, &kind.run),
            section(kind.heading_b, &kind.para_b),
        ],
    )
}

/// A paragraph runs through three columns.
fn three_column_run_on(kind: &Kind) -> Vec<Vec<Item>> {
    vec![
        column(vec![vec![Item::Heading(kind.heading_run)], lines(&kind.run_three[..5])]),
        lines(&kind.run_three[5..10]),
        lines(&kind.run_three[10..]),
    ]
}

fn three_column_run_on_blocks(kind: &Kind) -> Vec<String> {
    titled(kind, vec![section(kind.heading_run, &kind.run_three)])
}

/// The first column ends at the end of a paragraph and the second opens with a body paragraph.
fn paragraph_ends_at_the_foot(kind: &Kind) -> Vec<Vec<Item>> {
    vec![
        column(vec![
            vec![Item::Heading(kind.heading_a)],
            lines(&kind.para_a),
            lines(&kind.para_c),
        ]),
        column(vec![lines(&kind.para_b), lines(&kind.run)]),
    ]
}

fn paragraph_ends_at_the_foot_blocks(kind: &Kind) -> Vec<String> {
    titled(
        kind,
        vec![
            section(kind.heading_a, &kind.para_a),
            joined(&kind.para_c),
            joined(&kind.para_b),
            joined(&kind.run),
        ],
    )
}

/// The first column ends in the middle of a sentence and the second opens with a heading.
fn heading_after_an_unfinished_line(kind: &Kind) -> Vec<Vec<Item>> {
    vec![
        column(vec![
            vec![Item::Heading(kind.heading_a)],
            lines(&kind.para_a),
            vec![Item::Heading(kind.heading_run)],
            lines(&kind.run[..3]),
        ]),
        column(vec![
            vec![Item::Heading(kind.heading_b)],
            lines(&kind.para_b),
            lines(&kind.para_c),
        ]),
    ]
}

fn heading_after_an_unfinished_line_blocks(kind: &Kind) -> Vec<String> {
    titled(
        kind,
        vec![
            section(kind.heading_a, &kind.para_a),
            section(kind.heading_run, &kind.run[..3]),
            section(kind.heading_b, &kind.para_b),
            joined(&kind.para_c),
        ],
    )
}

/// The first column ends in the middle of a sentence and the second opens with `lead`.
fn column_head_after_an_unfinished_line(kind: &Kind, lead: Item) -> Vec<Vec<Item>> {
    vec![
        column(vec![
            vec![Item::Heading(kind.heading_a)],
            lines(&kind.para_a),
            vec![Item::Heading(kind.heading_run)],
            lines(&kind.run[..3]),
        ]),
        column(vec![vec![lead], lines(&kind.para_b), lines(&kind.para_c)]),
    ]
}

/// The blocks of that page when the lead line stays in the paragraph of the first column.
fn column_head_joined_blocks(kind: &Kind, lead: &str) -> Vec<String> {
    titled(
        kind,
        vec![
            section(kind.heading_a, &kind.para_a),
            format!(
                "{} {lead} {}",
                section(kind.heading_run, &kind.run[..3]),
                joined(&kind.para_b)
            ),
            joined(&kind.para_c),
        ],
    )
}

/// The blocks of that page when the lead line starts a paragraph.
fn column_head_apart_blocks(kind: &Kind, lead: &str) -> Vec<String> {
    titled(
        kind,
        vec![
            section(kind.heading_a, &kind.para_a),
            section(kind.heading_run, &kind.run[..3]),
            section(lead, &kind.para_b),
            joined(&kind.para_c),
        ],
    )
}

/// Two paragraphs in one column, `gap` points apart.
fn one_column(kind: &Kind, gap: f32) -> Vec<Vec<Item>> {
    let mut items = lines(&kind.para_a);
    items.push(Item::Gap(gap));
    items.extend(lines(&kind.para_b));
    vec![items]
}

fn one_column_blocks(kind: &Kind) -> Vec<String> {
    titled(kind, vec![joined(&kind.para_a), joined(&kind.para_b)])
}

#[test]
fn a_sentence_running_across_a_column_change_stays_one_paragraph() {
    for kind in [&NEWS, &PAPER] {
        assert_eq!(
            plain_blocks(kind, &two_column_run_on(kind)),
            two_column_run_on_blocks(kind)
        );
        assert_eq!(
            plain_blocks(kind, &three_column_run_on(kind)),
            three_column_run_on_blocks(kind)
        );
    }
}

#[test]
fn a_paragraph_ending_at_a_column_foot_stays_a_paragraph_end() {
    for kind in [&NEWS, &PAPER] {
        assert_eq!(
            plain_blocks(kind, &paragraph_ends_at_the_foot(kind)),
            paragraph_ends_at_the_foot_blocks(kind)
        );
    }
}

#[test]
fn a_heading_at_a_column_top_stays_apart_after_an_unterminated_line() {
    for kind in [&NEWS, &PAPER] {
        assert_eq!(
            plain_blocks(kind, &heading_after_an_unfinished_line(kind)),
            heading_after_an_unfinished_line_blocks(kind)
        );
    }
}

#[test]
fn a_column_head_keeps_the_break_by_its_size_or_weight_alone() {
    const LEAD: &str = "which the front desk confirms by post";
    for kind in [&NEWS, &PAPER] {
        // A line set a fifth larger, or bold at the body size, starts a paragraph.
        for lead in [Item::Styled(LEAD, "F1", 12.6), Item::Styled(LEAD, "F2", BODY_SIZE)] {
            assert_eq!(
                plain_blocks(kind, &column_head_after_an_unfinished_line(kind, lead)),
                column_head_apart_blocks(kind, LEAD)
            );
        }
        // A line a twentieth larger is body text: the sentence runs on.
        assert_eq!(
            plain_blocks(
                kind,
                &column_head_after_an_unfinished_line(kind, Item::Styled(LEAD, "F1", 11.0))
            ),
            column_head_joined_blocks(kind, LEAD)
        );
    }
}

#[test]
fn a_gap_inside_one_column_stays_a_paragraph_break() {
    for kind in [&NEWS, &PAPER] {
        for gap in [10.0, 30.0] {
            assert_eq!(
                plain_blocks(kind, &one_column(kind, gap)),
                one_column_blocks(kind),
                "gap {gap}"
            );
        }
    }
}

#[test]
fn the_structured_outputs_keep_their_output() {
    // Markdown block counts of the same pages, as the column set change (#4153) leaves them. The
    // plain rule must not move them.
    let pages: [(&str, Vec<Vec<Item>>, usize); 4] = [
        ("two-column run-on", two_column_run_on(&NEWS), 7),
        ("three-column run-on", three_column_run_on(&NEWS), 3),
        ("paragraph ends at the foot", paragraph_ends_at_the_foot(&NEWS), 5),
        (
            "heading after an unfinished line",
            heading_after_an_unfinished_line(&NEWS),
            8,
        ),
    ];
    for (name, columns, expected) in pages {
        assert_eq!(
            blocks_of(&NEWS, &columns, OutputFormat::Markdown).len(),
            expected,
            "{name}"
        );
    }
}
