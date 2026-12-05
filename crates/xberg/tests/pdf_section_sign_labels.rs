//! Section and paragraph sign labels (`§ 2.1`, `¶ 3`) in a heading font on a native PDF page.
//!
//! A label with no letter names a section only when it stands alone in the body. A running head
//! or page number, a cell of a table without ruling lines and a row of values are not sections,
//! and a label with a sub-paragraph, a colon, a slash or an em dash is one.
#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_uri_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

const BODY: &str = "The committee shall publish the summary tables each quarter and shall keep a copy of every \
                    report on file for the period set out in the schedule. A member may ask for a review of any \
                    entry.";

/// The byte of `c` in the WinAnsi encoding of the two fonts.
fn win_ansi(c: char) -> u8 {
    match c {
        '\u{a7}' => 0xa7,
        '\u{b6}' => 0xb6,
        '\u{2013}' => 0x96,
        '\u{2014}' => 0x97,
        other => u8::try_from(u32::from(other)).expect("ASCII text"),
    }
}

fn text_at(x: f32, y: f32, size: f32, text: &str, bold: bool) -> Vec<u8> {
    let font = if bold { "F2" } else { "F1" };
    let mut out = format!("BT /{font} {size} Tf {x} {y} Td (").into_bytes();
    for c in text.chars() {
        if matches!(c, '(' | ')' | '\\') {
            out.push(b'\\');
        }
        out.push(win_ansi(c));
    }
    out.extend_from_slice(b") Tj ET\n");
    out
}

/// The body as lines of at most 78 characters, 14pt apart from `top`.
fn body_at(top: f32) -> Vec<u8> {
    let mut lines: Vec<String> = Vec::new();
    for word in BODY.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.len() + word.len() < 78 => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
        .iter()
        .enumerate()
        .flat_map(|(index, line)| text_at(72.0, top - 14.0 * index as f32, 11.0, line, false))
        .collect()
}

/// A page with a title, a subtitle, two body blocks and `extra`.
fn page(extra: Vec<u8>) -> Vec<u8> {
    [
        text_at(72.0, 740.0, 20.0, "Regulations Overview", true),
        body_at(700.0),
        text_at(72.0, 630.0, 14.0, "Subpart A General Provisions", true),
        body_at(600.0),
        extra,
    ]
    .concat()
}

/// One US Letter page for each content stream, in Helvetica and Helvetica-Bold.
fn build_pdf(pages: &[Vec<u8>]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        Vec::new(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".to_vec(),
    ];
    let mut kids = Vec::new();
    for content in pages {
        let page_id = objects.len() + 1;
        kids.push(format!("{page_id} 0 R"));
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
                 /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> >>",
                page_id + 1
            )
            .into_bytes(),
        );
        objects.push(
            [
                format!("<< /Length {} >>\nstream\n", content.len()).into_bytes(),
                content.clone(),
                b"endstream".to_vec(),
            ]
            .concat(),
        );
    }
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()).into_bytes();

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in &offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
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

fn extract(label: &str, pages: &[Vec<u8>]) -> String {
    // Per-call directory: the tests run in parallel and a shared path lets one overwrite the
    // fixture of another. The directory goes when `dir` drops, also when an assertion fails. ~keep
    let dir = tempfile::Builder::new()
        .prefix(&format!("section-sign-{label}-"))
        .tempdir()
        .expect("scratch dir");
    let path = dir.path().join("fixture.pdf");
    std::fs::write(&path, build_pdf(pages)).expect("write fixture");
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    let result = extract_uri_document_blocking(&path, None, &config).expect("fixture must extract");
    assert!(
        result.content.contains("Subpart A General Provisions"),
        "the body of the page is extracted: {}",
        result.content
    );
    result.content
}

/// Whether `label` is the whole text of a heading line.
fn has_heading(content: &str, label: &str) -> bool {
    content
        .lines()
        .any(|line| line.starts_with('#') && line.trim_start_matches('#').trim() == label)
}

fn head(label: &str) -> Vec<u8> {
    text_at(72.0, 770.0, 14.0, label, true)
}

fn foot(label: &str) -> Vec<u8> {
    text_at(300.0, 30.0, 14.0, label, true)
}

#[test]
fn a_running_head_made_of_a_section_sign_and_a_number_stays_out_of_the_content() {
    let pages = [
        page(head("\u{a7} 2.1")),
        page(head("\u{a7} 2.1")),
        page(head("\u{a7} 2.1")),
    ];
    let content = extract("running-head", &pages);
    assert!(!content.contains('\u{a7}'), "no running head in the content: {content}");
}

/// One label that repeats in the head drops only itself: each label that heads one page is the
/// title of its section and keeps its words.
#[test]
fn a_repeated_head_label_does_not_drop_the_distinct_labels_of_other_pages() {
    let one_repeat = [
        page(head("\u{a7} 2.1")),
        page(head("\u{a7} 2.1")),
        page(head("\u{a7} 2.2")),
    ];
    let content = extract("one-repeat", &one_repeat);
    assert!(
        !has_heading(&content, "\u{a7} 2.1"),
        "the repeated head is dropped: {content}"
    );
    assert!(
        has_heading(&content, "\u{a7} 2.2"),
        "the distinct head stays: {content}"
    );

    let labels = ["\u{a7} 2.1", "\u{a7} 2.2", "\u{a7} 2.3", "\u{a7} 2.2", "\u{a7} 2.5"];
    let pages: Vec<Vec<u8>> = labels.iter().map(|label| page(head(label))).collect();
    let content = extract("mixed-repeat", &pages);
    assert!(
        !has_heading(&content, "\u{a7} 2.2"),
        "the repeated head is dropped: {content}"
    );
    for label in ["\u{a7} 2.1", "\u{a7} 2.3", "\u{a7} 2.5"] {
        assert!(
            has_heading(&content, label),
            "{label} heads one page and stays: {content}"
        );
    }
}

#[test]
fn a_page_number_led_by_a_paragraph_sign_stays_out_of_the_content() {
    let pages: Vec<Vec<u8>> = (3..=5).map(|n| page(foot(&format!("\u{b6} {n}")))).collect();
    let content = extract("page-number", &pages);
    assert!(!content.contains('\u{b6}'), "no page number in the content: {content}");
}

#[test]
fn a_bare_page_number_in_a_heading_font_stays_out_of_the_content() {
    let pages: Vec<Vec<u8>> = (3..=5).map(|n| page(foot(&n.to_string()))).collect();
    let content = extract("bare-number", &pages);
    assert!(
        !content.contains(|c: char| c.is_ascii_digit()),
        "no page number: {content}"
    );
}

#[test]
fn a_section_label_in_the_body_is_a_heading_on_a_page_that_repeats_it() {
    let label = text_at(72.0, 520.0, 14.0, "\u{a7} 2.1", true);
    let pages = [page(label.clone()), page(label), page(Vec::new())];
    let content = extract("body-label", &pages);
    assert!(
        has_heading(&content, "\u{a7} 2.1"),
        "a label in the body is a heading: {content}"
    );
}

fn cells(rows: &[(&str, &str, &str)]) -> Vec<u8> {
    let mut out = [
        text_at(72.0, 520.0, 11.0, "Item", true),
        text_at(200.0, 520.0, 11.0, "Reference", true),
        text_at(330.0, 520.0, 11.0, "Note", true),
    ]
    .concat();
    for (index, (item, reference, note)) in rows.iter().enumerate() {
        let y = 498.0 - 22.0 * index as f32;
        out.extend(text_at(72.0, y, 11.0, item, false));
        out.extend(text_at(200.0, y, 14.0, reference, true));
        out.extend(text_at(330.0, y, 11.0, note, false));
    }
    out
}

#[test]
fn section_sign_cells_of_a_table_without_rules_are_not_headings() {
    let rows = [
        ("A", "\u{a7} 12", "Filed"),
        ("B", "\u{a7} 13", "Open"),
        ("C", "\u{a7} 14", "Closed"),
    ];
    let content = extract("cells", &[page(cells(&rows))]);
    for (_, reference, _) in rows {
        assert!(
            content.contains(reference),
            "{reference:?} stays in the content: {content}"
        );
        assert!(!has_heading(&content, reference), "{reference:?} is a cell: {content}");
    }
}

#[test]
fn a_sign_followed_by_a_row_of_values_is_not_a_heading() {
    let content = extract(
        "values-row",
        &[page(text_at(72.0, 520.0, 14.0, "\u{a7} 12 14 16 18", true))],
    );
    assert!(
        content.contains("\u{a7} 12 14 16 18"),
        "the row stays in the content: {content}"
    );
    assert!(
        !has_heading(&content, "\u{a7} 12 14 16 18"),
        "a row of values is no section: {content}"
    );
}

#[test]
fn a_section_label_between_side_notes_is_a_heading() {
    let notes = [
        text_at(150.0, 520.0, 14.0, "\u{a7} 12", true),
        text_at(20.0, 520.0, 9.0, "Amended", false),
        text_at(530.0, 520.0, 9.0, "Note 4", false),
    ]
    .concat();
    let content = extract("side-notes", &[page(notes)]);
    assert!(
        has_heading(&content, "\u{a7} 12"),
        "a heading between side notes: {content}"
    );
}

#[test]
fn a_contents_row_keeps_its_section_label_a_heading() {
    let row = [
        text_at(72.0, 520.0, 14.0, "\u{a7} 12", true),
        text_at(150.0, 520.0, 11.0, "Filed", false),
        text_at(520.0, 520.0, 11.0, "14", false),
    ]
    .concat();
    let content = extract("contents-row", &[page(row)]);
    assert!(has_heading(&content, "\u{a7} 12"), "a contents row: {content}");
}

#[test]
fn a_section_label_with_one_number_is_a_heading_whatever_joins_its_parts() {
    for (name, label) in [
        ("paren", "\u{a7} 12 (1)"),
        ("em-dash", "\u{a7}\u{a7} 12\u{2014}14"),
        ("colon", "\u{a7} 2:1"),
        ("slash", "\u{a7} 12/14"),
        ("en-dash", "\u{a7}\u{a7} 12\u{2013}14"),
        ("letter", "\u{a7} 12(a)"),
    ] {
        let content = extract(name, &[page(text_at(72.0, 520.0, 14.0, label, true))]);
        assert!(has_heading(&content, label), "{label:?} is a heading: {content}");
    }
}

#[test]
fn a_section_label_that_opens_each_page_with_another_number_stays_a_heading() {
    let pages: Vec<Vec<u8>> = (1..=4).map(|n| page(head(&format!("\u{a7} 2.{n}")))).collect();
    let content = extract("opening-label", &pages);
    for n in 1..=4 {
        assert!(
            has_heading(&content, &format!("\u{a7} 2.{n}")),
            "the label of page {n} is a heading: {content}"
        );
    }
}

#[test]
fn a_head_label_that_the_page_body_repeats_is_kept_once() {
    let pages: Vec<Vec<u8>> = (1..=4)
        .map(|n| {
            let label = format!("\u{a7} 2.{n}");
            let mut extra = head(&label);
            extra.extend(text_at(72.0, 520.0, 14.0, &label, true));
            page(extra)
        })
        .collect();
    let content = extract("repeated-label", &pages);
    for n in 1..=4 {
        let label = format!("\u{a7} 2.{n}");
        assert_eq!(content.matches(&label).count(), 1, "{label} appears once: {content}");
        assert!(has_heading(&content, &label), "the body label is a heading: {content}");
    }
}
