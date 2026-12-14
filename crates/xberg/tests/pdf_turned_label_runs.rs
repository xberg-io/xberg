//! A map label drawn one glyph per show along a turned or bending baseline reads as one word in the
//! document text, on a page whose other labels are upright (GH#3668).
//!
//! The page is a grid of upright labels drawn glyph by glyph, crossed by one label turned 90 degrees,
//! one turned 45 degrees and one on an arc whose middle glyph is upright. Courier at 10 pt advances
//! 6 pt per glyph, so every glyph starts at the pen the glyph before it left. ~keep

#![cfg(feature = "pdf")]

use xberg::core::config::ExtractInput;
use xberg::{ExtractionConfig, OutputFormat, extract};

const ADVANCE: f32 = 6.0;
const UPRIGHT_LABELS: [&str; 8] = [
    "NORTHERN",
    "BARBARMONT",
    "QUILLAN",
    "ESTMERE",
    "HOLLOWAY",
    "PENDRITH",
    "MARROWDALE",
    "SKELWICK",
];

/// One show per glyph of `word` from `(x, y)`; glyph `i` turns `angle(i)` degrees and the pen
/// moves one advance along it.
fn glyph_run(word: &str, x: f32, y: f32, angle: impl Fn(usize) -> f32) -> String {
    let (mut x, mut y) = (x, y);
    let mut operators = String::new();
    for (index, glyph) in word.chars().enumerate() {
        let (sin, cos) = angle(index).to_radians().sin_cos();
        operators.push_str(&format!(
            "{cos:.4} {sin:.4} {:.4} {cos:.4} {x:.3} {y:.3} Tm ({glyph}) Tj\n",
            -sin
        ));
        x += ADVANCE * cos;
        y += ADVANCE * sin;
    }
    operators
}

fn single_page_pdf(operators: &str) -> Vec<u8> {
    let content = format!("BT\n/F1 10 Tf\n{operators}ET\n");
    let objects: [String; 5] = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string(),
    ];
    let mut bytes: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref_offset = bytes.len();
    let size = objects.len() + 1;
    bytes.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes(),
    );
    bytes
}

fn upright_labels() -> String {
    let mut operators = String::new();
    for (index, label) in UPRIGHT_LABELS.iter().enumerate() {
        let (column, row) = (index % 2, index / 2);
        operators.push_str(&glyph_run(
            label,
            80.0 + 260.0 * column as f32,
            700.0 - 24.0 * row as f32,
            |_| 0.0,
        ));
    }
    operators
}

/// The upright labels, and a label of four glyphs turned `degrees` with a smaller, raised `T`
/// drawn after it that starts one glyph into it.
fn script_page(degrees: f32) -> Vec<u8> {
    let mut operators = upright_labels();
    operators.push_str(&glyph_run("QRSV", 300.0, 400.0, |_| degrees));
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (x, y) = (300.0 + ADVANCE * cos - 4.5 * sin, 400.0 + ADVANCE * sin + 4.5 * cos);
    operators.push_str(&format!(
        "/F1 7 Tf {cos:.4} {sin:.4} {:.4} {cos:.4} {x:.3} {y:.3} Tm (T) Tj\n/F1 10 Tf\n",
        -sin
    ));
    single_page_pdf(&operators)
}

fn map_page() -> Vec<u8> {
    let mut operators = upright_labels();
    operators.push_str(&glyph_run("VALRIDS", 220.0, 610.0, |_| 90.0));
    operators.push_str(&glyph_run("TONEWAY", 420.0, 560.0, |_| 45.0));
    operators.push_str(&glyph_run("HILLTOP", 120.0, 520.0, |index| 6.0 * (index as f32 - 3.0)));
    single_page_pdf(&operators)
}

async fn page_words(bytes: Vec<u8>, output_format: OutputFormat) -> Vec<String> {
    let config = ExtractionConfig {
        use_cache: false,
        output_format,
        ..Default::default()
    };
    let result = extract(ExtractInput::from_bytes(bytes, "application/pdf", None), &config)
        .await
        .expect("the map page extracts");
    let content = &result.results.first().expect("one result").content;
    content
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

async fn assert_every_label_is_one_word(output_format: OutputFormat) {
    let words = page_words(map_page(), output_format.clone()).await;
    for label in UPRIGHT_LABELS.iter().chain(&["VALRIDS", "TONEWAY", "HILLTOP"]) {
        assert!(
            words.iter().any(|word| word == label),
            "{output_format:?}: {label} is not one word in {words:?}"
        );
    }
}

#[tokio::test]
async fn turned_and_curved_labels_read_as_words_in_plain_text() {
    assert_every_label_is_one_word(OutputFormat::Plain).await;
}

#[tokio::test]
async fn turned_and_curved_labels_read_as_words_in_markdown() {
    assert_every_label_is_one_word(OutputFormat::Markdown).await;
}

#[tokio::test]
async fn script_drawn_after_a_turned_label_is_its_own_word_at_every_angle() {
    // The `T` starts inside the extent of the folded label, so it cannot continue it. ~keep
    for degrees in [90.0, 270.0, 45.0, 30.0] {
        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let words = page_words(script_page(degrees), output_format.clone()).await;
            for word in ["QRSV", "T"] {
                assert!(
                    words.iter().any(|read| read == word),
                    "{output_format:?}, {degrees} degrees: {word} is not a word in {words:?}"
                );
            }
        }
    }
}
