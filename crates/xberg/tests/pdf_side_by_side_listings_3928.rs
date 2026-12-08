//! Issue #3928: two code listings set side by side on a slide, their lines partly on shared
//! baselines, are read one listing after the other instead of line by line across both.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

const JAVA: [&str; 7] = [
    "public class Person {",
    "private String mName;",
    "// Constructor",
    "public Person(String name) {",
    "mName=name;",
    "}",
    "}",
];
const CPP: [&str; 7] = [
    "class Person {",
    "private:",
    "std::string mName;",
    "public:",
    "Person(std::string &name) {",
    "mName=name;",
    "};",
];
/// Baselines of the listings' lines: the two listings share some and not others.
const JAVA_BASELINES: [f32; 7] = [430.0, 421.0, 408.0, 399.0, 390.0, 381.0, 368.0];
const CPP_BASELINES: [f32; 7] = [430.0, 421.0, 412.0, 399.0, 390.0, 381.0, 372.0];

/// A landscape two-up handout sheet. The left page holds a few lines of prose; the right page,
/// a slide, holds a title, the Java listing with the C++ listing beside it, each language's
/// label under its listing and a sentence below them.
fn listings_pdf() -> Vec<u8> {
    let mut runs = vec![(60.0, 520.0, 14.0, "Lecture notes".to_string())];
    runs.extend(
        [
            "The next slide compares one class in two languages.",
            "Read the two listings side by side and note where",
            "the C++ class differs from the Java class.",
        ]
        .iter()
        .enumerate()
        .map(|(index, line)| (60.0, 490.0 - 14.0 * index as f32, 10.0, line.to_string())),
    );
    runs.push((480.0, 470.0, 14.0, "Comparison".to_string()));
    runs.extend(
        JAVA.iter()
            .zip(JAVA_BASELINES)
            .map(|(line, y)| (480.0, y, 7.0, line.to_string())),
    );
    runs.extend(
        CPP.iter()
            .zip(CPP_BASELINES)
            .map(|(line, y)| (610.0, y, 7.0, line.to_string())),
    );
    runs.push((520.0, 350.0, 7.0, "Java".to_string()));
    runs.push((650.0, 350.0, 7.0, "C++".to_string()));
    runs.push((
        480.0,
        320.0,
        9.0,
        "Both classes keep the name in a private field.".to_string(),
    ));
    let content: String = runs
        .iter()
        .map(|(x, y, size, text)| format!("BT /F1 {size} Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n"))
        .collect();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 842 595] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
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

#[test]
fn side_by_side_listings_are_read_one_after_the_other() {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    let text = extract_bytes_document_blocking(&listings_pdf(), "application/pdf", &config)
        .expect("the fixture must extract")
        .content;
    // Markdown escapes the `&` of `&name`. ~keep
    let text = text.replace("\\&", "&");
    let words: Vec<&str> = text.split_whitespace().collect();
    let expected: Vec<&str> = JAVA
        .iter()
        .chain(["Java"].iter())
        .chain(CPP.iter())
        .chain(["C++"].iter())
        .flat_map(|line| line.split_whitespace())
        .collect();
    let start = words.iter().position(|word| *word == "public").expect(&text);
    assert_eq!(words[start..start + expected.len()], expected[..], "{text}");
}
