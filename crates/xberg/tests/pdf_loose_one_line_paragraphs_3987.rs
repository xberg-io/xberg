//! One-line entries set at a loose pitch below a tight paragraph stay one paragraph each
//! (xberg-io/xberg#3987). The entries end well short of the column, so they are paragraphs
//! with space after rather than the lines of one wrapped block.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::ExtractionConfig;
use xberg::{OutputFormat, ResultFormat};

fn build(stream: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".to_owned(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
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

/// A three-line paragraph at `tight` points of pitch and `size` points, then `days` one per
/// line at `loose` points of pitch.
fn page(size: u32, tight: f32, loose: f32, days: &[&str]) -> Vec<u8> {
    let paragraph = [
        "The office opens at eight in the morning and closes at noon on",
        "weekdays. Visitors bring a valid identity card and the letter",
        "they received by post.",
    ];
    let mut lines: Vec<(f32, &str)> = paragraph
        .iter()
        .enumerate()
        .map(|(k, t)| (720.0 - tight * k as f32, *t))
        .collect();
    let last = 720.0 - tight * 2.0;
    lines.extend(
        days.iter()
            .enumerate()
            .map(|(k, d)| (last - loose * (k + 1) as f32, *d)),
    );
    let stream: String = lines
        .iter()
        .map(|(y, t)| format!("BT /F1 {size} Tf 72 {y} Td ({t}) Tj ET\n"))
        .collect();
    build(&stream)
}

fn content(pdf: &[u8]) -> String {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        result_format: ResultFormat::Unified,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .unwrap()
        .content
}

fn paragraphs(content: &str) -> Vec<&str> {
    content.split("\n\n").filter(|p| !p.trim().is_empty()).collect()
}

const DAYS: [&str; 4] = [
    "Monday 8 to 12",
    "Tuesday 8 to 12",
    "Wednesday closed",
    "Thursday 8 to 12",
];

#[test]
fn loose_one_line_entries_below_a_tight_paragraph_stay_separate() {
    let content = content(&page(10, 16.0, 23.0, &DAYS));
    let paragraphs = paragraphs(&content);
    assert_eq!(paragraphs.len(), 5, "{content}");
    for (paragraph, day) in paragraphs[1..].iter().zip(DAYS) {
        assert_eq!(paragraph.trim(), day, "{content}");
    }
}

/// Larger type at a different pitch ratio: the thresholds follow the page's own line heights.
#[test]
fn loose_one_line_entries_stay_separate_at_another_geometry() {
    let content = content(&page(14, 22.0, 34.0, &DAYS));
    assert_eq!(paragraphs(&content).len(), 5, "{content}");
}

const CLOSING: [&str; 3] = [
    "Visitors who cannot come in person may write to the office and",
    "ask for an appointment by post. The office answers every letter",
    "within two weeks of receiving it.",
];

/// Six entries between two tight paragraphs: the second paragraph's first words do not join
/// the last entry.
#[test]
fn loose_one_line_entries_between_two_tight_paragraphs_stay_separate() {
    let days = [
        "Monday 8 to 12",
        "Tuesday 8 to 12",
        "Wednesday closed",
        "Thursday 8 to 12",
        "Friday 8 to 11",
        "Saturday closed",
    ];
    let mut stream = String::new();
    let paragraph = [
        "The office opens at eight in the morning and closes at noon on",
        "weekdays. Visitors bring a valid identity card and the letter",
        "they received by post.",
    ];
    for (k, text) in paragraph.iter().enumerate() {
        stream += &format!("BT /F1 10 Tf 72 {} Td ({text}) Tj ET\n", 720.0 - 16.0 * k as f32);
    }
    for (k, day) in days.iter().enumerate() {
        stream += &format!("BT /F1 10 Tf 72 {} Td ({day}) Tj ET\n", 688.0 - 23.0 * (k + 1) as f32);
    }
    let last = 688.0 - 23.0 * days.len() as f32;
    for (k, text) in CLOSING.iter().enumerate() {
        stream += &format!("BT /F1 10 Tf 72 {} Td ({text}) Tj ET\n", last - 23.0 - 16.0 * k as f32);
    }

    let content = content(&build(&stream));
    let paragraphs = paragraphs(&content);
    assert_eq!(paragraphs.len(), 8, "{content}");
    for (paragraph, day) in paragraphs[1..7].iter().zip(days) {
        assert_eq!(paragraph.trim(), day, "{content}");
    }
}

/// A 16pt heading, then `lines` at 10pt and `pitch` points apart, with no tight paragraph on
/// the page to measure the leading from.
fn below_a_heading(pitch: f32, lines: &[&str]) -> Vec<u8> {
    below_heading("Opening hours", pitch, lines)
}

fn below_heading(heading: &str, pitch: f32, lines: &[&str]) -> Vec<u8> {
    let mut stream = format!("BT /F1 16 Tf 72 720 Td ({heading}) Tj ET\n");
    for (k, text) in lines.iter().enumerate() {
        stream += &format!("BT /F1 10 Tf 72 {} Td ({text}) Tj ET\n", 692.0 - pitch * k as f32);
    }
    build(&stream)
}

/// GH#4508: a short list of name entries under a heading stays one paragraph per entry when
/// its last entry ends in an abbreviation outside the common list or a stray full stop.
#[test]
fn name_entries_under_a_heading_stay_separate_when_the_last_ends_in_a_full_stop() {
    for last in ["Umbrella Pty.", "Umbrella Intl.", "Hooli.", "Hooli Inc."] {
        let lines = ["Acme Holdings", "Globex Industries", "Initech Systems", last];
        let content = content(&below_heading("Suppliers", 23.0, &lines));
        let paragraphs = paragraphs(&content);
        assert_eq!(paragraphs.len(), 5, "{last}: {content}");
        assert_eq!(paragraphs[0].trim(), "# Suppliers", "{last}: {content}");
        for (paragraph, line) in paragraphs[1..].iter().zip(lines) {
            assert_eq!(paragraph.trim(), line, "{last}: {content}");
        }
    }
}

#[test]
fn loose_one_line_entries_directly_below_a_heading_stay_separate() {
    let content = content(&below_a_heading(23.0, &DAYS));
    let paragraphs = paragraphs(&content);
    assert_eq!(paragraphs.len(), 5, "{content}");
    assert_eq!(paragraphs[0].trim(), "# Opening hours", "{content}");
    for (paragraph, day) in paragraphs[1..].iter().zip(DAYS) {
        assert_eq!(paragraph.trim(), day, "{content}");
    }
}

/// Double-spaced prose below a heading has the same pitch as the entries, and here each line
/// opens with a capital as an entry does, but its lines run to a prose measure: it stays one
/// paragraph.
#[test]
fn double_spaced_prose_directly_below_a_heading_stays_one_paragraph() {
    let prose = [
        "The office opens at eight in the morning and closes at noon on",
        "Weekdays and at ten on Saturdays. Visitors bring a valid identity",
        "Card and the letter they received by post, which states the time",
        "Of the appointment and the name of the clerk who will see them.",
    ];
    let content = content(&below_a_heading(23.0, &prose));
    let paragraphs = paragraphs(&content);
    assert_eq!(paragraphs.len(), 2, "{content}");
    assert_eq!(paragraphs[0].trim(), "# Opening hours", "{content}");
    assert_eq!(paragraphs[1].trim(), prose.join(" "), "{content}");
}

const WRAPPED_SENTENCE: [&str; 5] = [
    "Alice and Bob visited Paris in",
    "March, London in April, and Rome",
    "In June. Then they returned to",
    "Boston, where Carol met them at",
    "Logan Airport on the first of July.",
];

/// GH#4144: a sentence wrapped in a narrow double-spaced column, each line opening with a
/// capital, is one paragraph with no heading above it.
#[test]
fn wrapped_sentence_in_a_narrow_double_spaced_column_stays_one_paragraph() {
    let stream: String = WRAPPED_SENTENCE
        .iter()
        .enumerate()
        .map(|(k, text)| format!("BT /F1 10 Tf 72 {} Td ({text}) Tj ET\n", 720.0 - 23.0 * k as f32))
        .collect();
    let content = content(&build(&stream));
    let paragraphs = paragraphs(&content);
    assert_eq!(paragraphs.len(), 1, "{content}");
    assert_eq!(paragraphs[0].trim(), WRAPPED_SENTENCE.join(" "), "{content}");
}

/// GH#4144: the same sentence below a heading is one paragraph too.
#[test]
fn wrapped_sentence_in_a_narrow_double_spaced_column_below_a_heading_stays_one_paragraph() {
    let content = content(&below_a_heading(23.0, &WRAPPED_SENTENCE));
    let paragraphs = paragraphs(&content);
    assert_eq!(paragraphs.len(), 2, "{content}");
    assert_eq!(paragraphs[1].trim(), WRAPPED_SENTENCE.join(" "), "{content}");
}

/// GH#4276: lines narrower than the entry width limit below a heading are still a sentence when
/// the last one closes it.
#[test]
fn wrapped_sentence_in_lines_narrower_than_the_entry_limit_stays_one_paragraph() {
    let sentence = [
        "Alice and Bob walked",
        "Then Carol met them",
        "Later Dave joined in",
        "Every one of them ate",
        "Some wine and cheese.",
    ];
    let content = content(&below_a_heading(23.0, &sentence));
    let paragraphs = paragraphs(&content);
    assert_eq!(paragraphs.len(), 2, "{content}");
    assert_eq!(paragraphs[1].trim(), sentence.join(" "), "{content}");
}

/// GH#4276: the last line of a narrow sentence can be set in two text runs, such as a closing
/// period in a run of its own; the whole line is read, so the sentence stays together.
#[test]
fn wrapped_sentence_whose_last_line_is_two_text_runs_stays_one_paragraph() {
    let lines = [
        "Alice and Bob walked",
        "Then Carol met them",
        "Later Dave joined in",
        "Every one of them ate",
    ];
    let mut stream = String::from("BT /F1 16 Tf 72 720 Td (Opening hours) Tj ET\n");
    for (k, text) in lines.iter().enumerate() {
        stream += &format!("BT /F1 10 Tf 72 {} Td ({text}) Tj ET\n", 692.0 - 23.0 * k as f32);
    }
    let last_y = 692.0 - 23.0 * lines.len() as f32;
    stream += &format!("BT /F1 10 Tf 72 {last_y} Td (Some wine and cheese) Tj /F2 10 Tf (.) Tj ET\n");
    let content = content(&build(&stream));
    let paragraphs = paragraphs(&content);
    assert_eq!(paragraphs.len(), 2, "{content}");
    assert_eq!(
        paragraphs[1].trim(),
        "Alice and Bob walked Then Carol met them Later Dave joined in Every one of them ate Some wine and cheese.",
        "{content}"
    );
}

/// GH#4144: a table's first line, `Day Hours`, is read with its rows, not apart from them.
#[test]
fn table_first_line_with_no_heading_is_not_split_from_its_rows() {
    let lines = ["Day Hours", DAYS[0], DAYS[1], DAYS[2], DAYS[3]];
    let stream: String = lines
        .iter()
        .enumerate()
        .map(|(k, text)| format!("BT /F1 10 Tf 72 {} Td ({text}) Tj ET\n", 720.0 - 23.0 * k as f32))
        .collect();
    let content = content(&build(&stream));
    assert_eq!(paragraphs(&content).len(), 1, "{content}");
}

/// A form label list below a heading is one paragraph per label: the heading says they are
/// entries.
#[test]
fn form_labels_directly_below_a_heading_are_separate_paragraphs() {
    let labels = ["First name", "Last name", "Street and number", "City and postcode"];
    let content = content(&below_a_heading(23.0, &labels));
    assert_eq!(paragraphs(&content).len(), 5, "{content}");
}
