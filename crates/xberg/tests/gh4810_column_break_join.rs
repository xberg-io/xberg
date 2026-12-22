#![cfg(feature = "pdf")]

//! GH#4810: a word broken at the foot of the left column continues at the top of the right
//! column, while the right-column hyphen of GH#4767 still stays inside its column.

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ContentFilterConfig, ExtractionConfig, OutputFormat};

const LINES: [(i32, i32, f32, &str); 20] = [
    (
        50,
        117,
        236.0,
        "guess what the weather was on that day and the notes stay",
    ),
    (
        50,
        105,
        236.0,
        "useful for the people of the town the keeper of the tower",
    ),
    (
        50,
        93,
        236.0,
        "writes each value into a book and reads it again when the",
    ),
    (
        50,
        81,
        238.0,
        "wind turns to the north so that nobody has to guess con-",
    ),
    (
        309,
        476,
        236.0,
        "tradictory what the weather was on that day and the notes",
    ),
    (329, 285, 218.0, "town the keeper of the tower writes each value into a"),
    (328, 273, 217.0, "book and reads it again when the wind turns to the"),
    (328, 261, 175.0, "north so that nobody has to guess what the"),
    (320, 242, 225.0, "weather was on that day and the notes stay useful for"),
    (329, 230, 216.0, "the people of the town the keeper of the tower writes"),
    (329, 218, 218.0, "each value into a book and reads it again when the"),
    (329, 207, 38.0, "wind"),
    (
        320,
        188,
        225.0,
        "turns to the north so that nobody has to guess what the",
    ),
    (329, 176, 218.0, "weather was on that day and the notes stay useful for"),
    (329, 164, 217.0, "the people of the town the keeper of the tower writes"),
    (329, 152, 52.0, "each value"),
    (320, 133, 226.0, "into a book and reads it again when the wind turns to"),
    (329, 121, 216.0, "the north so that nobody has to guess what the"),
    (329, 109, 216.0, "weather was on that day and the notes stay useful for"),
    (329, 98, 117.0, "the people of the town the"),
];

fn char_width(character: char) -> f32 {
    match character {
        'i' | 'l' | 't' | 'j' => 278.0,
        'f' | 'r' | '-' => 333.0,
        ' ' => 250.0,
        'm' => 778.0,
        'w' => 722.0,
        's' => 389.0,
        'a' | 'c' | 'e' | 'z' => 444.0,
        _ => 500.0,
    }
}

fn break_pdf() -> Vec<u8> {
    let mut text = String::new();
    for (x, y, width, line) in LINES {
        let natural = line.chars().map(char_width).sum::<f32>() / 100.0;
        let spaces = line.matches(' ').count();
        let space = if spaces > 0 {
            (width - natural) / spaces as f32
        } else {
            0.0
        };
        text.push_str(&format!("BT /F1 10 Tf {space:.2} Tw {x} {y} Td ({line}) Tj ET\n"));
    }
    let objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>".to_owned(),
    ];
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

#[test]
fn word_broken_at_the_foot_of_the_left_column_rejoins_at_the_top_of_the_right_column() {
    let pdf = break_pdf();
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        content_filter: Some(ContentFilterConfig::default()),
        ..Default::default()
    };
    let document = extract_bytes_document_blocking(&pdf, "application/pdf", &config).expect("synthetic PDF extraction");
    assert_eq!(
        document.content.matches("contradictory").count(),
        1,
        "the two column pieces must form one word in {:?}",
        document.content
    );
}
