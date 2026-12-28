//! Synthetic #4799 page. No external documents or OCR are required.
#![cfg(feature = "pdf")]

use xberg::core::config::ExtractInput;
use xberg::{ExtractionConfig, OcrMode, OutputFormat, extract};

const LEFT: &str = r#"The keeper of the lighthouse writes every observation into a heavy notebook before breakfast. Visitors often
misunderstand the handwriting, because the abbreviations changed several times during the previous generation. A complete
description of the machinery stands on the opposite page, together with measurements of temperature and atmospheric
pressure. Whenever the instruments disagree, somebody repeats the measurement and underlines the corrected value.
Mechanical equipment requires maintenance throughout the winter, particularly after thunderstorms and prolonged
rainfall. Experienced engineers recommend replacing the lubricant whenever temperatures fall unexpectedly."#;

const RIGHT: &str = r#"Merchants from neighbouring settlements travelled along the riverbank carrying embroidered blankets and
earthenware. Their conversations concerned agriculture, architecture and the education of grandchildren. Occasionally a
musician accompanied the travellers and performed traditional compositions beside the marketplace. Municipal
administrators collected contributions from everybody, although foreigners complained about complicated regulations.
Translators explained the requirements patiently and distributed illustrated pamphlets."#;

const NOTE: &str = r#"The harbour office printed these notes for the members of the society and for all of their guests in the spring."#;

fn width(text: &str) -> f64 {
    text.chars()
        .map(|c| match c {
            'a' | 'b' | 'd' | 'e' | 'g' | 'h' | 'n' | 'o' | 'p' | 'q' | 'u' => 556,
            'c' | 'k' | 's' | 'v' | 'x' | 'y' | 'z' => 500,
            'i' | 'j' | 'l' => 222,
            'f' | 't' | ' ' | ',' | '.' => 278,
            'm' => 833,
            'w' => 722,
            'r' | '-' => 333,
            'T' => 611,
            'V' | 'A' | 'E' => 667,
            'W' => 944,
            'M' => 833,
            'O' => 778,
            _ => panic!("unexpected fixture character {c:?}"),
        })
        .sum::<u32>() as f64
        / 100.0
}

fn show(text: &str, x: i32, y: i32, size: i32, spacing: f64) -> String {
    format!("BT /F1 {size} Tf {spacing:.3} Tw {x} {y} Td ({text}) Tj ET\n")
}

// Port of the issue's justified-column generator, including discretionary
// hyphenation and the four-point baseline offset.
fn column(text: &str, x: i32, y: i32) -> String {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let start = if line.is_empty() {
            String::new()
        } else {
            format!("{line} ")
        };
        if width(&format!("{start}{word}")) <= 225.0 {
            line = format!("{start}{word}");
            continue;
        }
        let cut = (3..word.len().saturating_sub(3))
            .filter(|&n| width(&format!("{start}{}-", &word[..n])) <= 225.0)
            .last();
        if let Some(n) = cut {
            lines.push(format!("{start}{}-", &word[..n]));
            line = word[n..].to_string();
        } else {
            lines.push(line);
            line = word.to_string();
        }
    }
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        let spaces = line.matches(' ').count();
        let spacing = (225.0 - width(line)) / spaces as f64;
        out.push_str(&show(line, x, y - 12 * index as i32, 10, spacing));
    }
    out.push_str(&show(&line, x, y - 12 * lines.len() as i32, 10, 0.0));
    out
}

fn page(shift: i32, separator: bool) -> Vec<u8> {
    let mut content = show(
        "Notes from the harbour, the lighthouse and the market square",
        72,
        740,
        16,
        0.0,
    );
    content.push_str(&column(LEFT, 72, 700 - shift));
    content.push_str(&column(RIGHT, 315, 700));
    if separator {
        content.push_str(&show("finis", 400, 520, 10, 0.0));
    }
    content.push_str(&show(NOTE, 72, 470, 8, 0.0));
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut bytes = b"%PDF-1.6\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer << /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

async fn read(shift: i32, separator: bool, output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::Disabled,
        enable_quality_processing: false,
        output_format,
        ..Default::default()
    };
    let result = extract(
        ExtractInput::from_bytes(page(shift, separator), "application/pdf", None),
        &config,
    )
    .await
    .expect("extract synthetic page");
    result.results.first().expect("one result").content.clone()
}

fn normalized(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").replace("- ", "")
}

fn assert_columns(text: &str) {
    let actual = normalized(text);
    let left = normalized(LEFT);
    let right = normalized(RIGHT);
    let left_at = actual.find(&left);
    let right_at = actual.find(&right);
    assert!(
        matches!((left_at, right_at), (Some(l), Some(r)) if l < r),
        "both full columns must appear in order; left={left_at:?}, right={right_at:?}, output={text:?}"
    );
}

#[tokio::test]
async fn issue_4799_offset_columns_with_separator() {
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let text = read(4, true, format).await;
        assert_columns(&text);

        let text = normalized(&text);
        let right = text.find(&normalized(RIGHT)).expect("right column");
        let separator = text.find("finis").expect("short separator");
        let note = text.find(NOTE).expect("full-width note");
        assert_eq!(text.matches("finis").count(), 1);
        assert!(
            right < separator && separator < note,
            "separator or note moved: {text:?}"
        );
    }
}

#[tokio::test]
async fn issue_4799_column_controls() {
    for (shift, separator) in [(0, true), (4, false)] {
        assert_columns(&read(shift, separator, OutputFormat::Plain).await);
    }
}
