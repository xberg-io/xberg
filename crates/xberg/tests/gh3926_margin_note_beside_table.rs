//! GH#3926 — a left margin note beside a single-column body was read line by line into the
//! body paragraph, because a ruled two-column table higher on the page let the dense
//! two-column repair claim the page and the note's lines were emitted row by row with the
//! body lines beside them.
//!
//! The fixture is the reporter's page with every letter replaced by another of the same font
//! (one fixed mapping per font; operators, fonts and positions unchanged), so its layout is
//! real and its text unreadable. The note is 8pt from x=38.5 to x=129.6; the body is 10pt
//! from x=138.3; the table's columns start at x=145.8 and x=331.6.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat, PdfConfig};

fn extract(output_format: OutputFormat) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pdf/regressions/margin_note/gh3926-margin-note-beside-table.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {path:?}: {e}"));
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format,
        pdf_options: Some(PdfConfig {
            extract_tables: false,
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(&bytes, "application/pdf", &config)
        .unwrap_or_else(|e| panic!("extract fixture {path:?}: {e}"))
        .content
}

/// The body paragraph the note sits beside, from its first line to its last.
const BODY_PARAGRAPH: &str = "Wxüxlciz Wxzójlizxjlwóüzó jxód rmóixßm oxz dxüxlciz Ftlzh xeeclzhxziiz Ftlzh. \
     Jzx dxüxlcizó Wxzójlizxjlwóüzó jlzml dxz Hzxjlwóüjzhuhxóüwóü xe Sbhdzhühwód. Wcuzx icjjzó jxßm dxüxlciz \
     Wxzójlizxjlwóüzó xó wólzhjßmxzdixßmz Dóloxßöiwóüjämcjzó zxóbhdózó: sbó Wxzójlizxjlwóüzó exl üzhxóüzh \
     dxüxlcizh Kólzhjltlnwóü uxj mxó nw Wxzójlizxjlwóüzó, dxz exl dzh Kólzhjltlnwóü sbó pcfhgyacqnqpaho \
     Kcqzhäho zhuhcßml ozhdzó. Wxz Dóloxßöiwóüjämcjzó sbó dxüxlcizó Wxzójlizxjlwóüzó icjjzó jxßm dcuzx oxz \
     abiül öclzübhxjxzhzó (Jhwmó/Mcdoxßm 2017):";
const NOTE_HEADING: &str = "Gcfhgyacqnqpahq Kcqzhä";
const NOTE_TEXT: &str = "Wcj ßyuzhämyjxjßmz Lyjlze l wurbft j jxßm exl dze pöbóbexjßmzó Zwlnzó dzj Aólzhózlj.";
const SECTION_HEADING: &str = "5.2 Fnjnzvwh Fnhoqzwhnqzsojho";
const NEXT_BLOCK: &str = "Wxzójlizxjlwóü 1.0:";

/// The text between `start` and `end` (inclusive), with markdown emphasis removed and every
/// run of whitespace, paragraph breaks included, read as one space.
///
/// The markdown output still sets the bold run inside the body paragraph apart as its own
/// paragraph, as 1.5.4 did; this test is about the note's lines, so it reads across that break.
fn run_between(content: &str, start: &str, end: &str) -> String {
    let from = content
        .find(start)
        .unwrap_or_else(|| panic!("{start:?} missing from {content}"));
    let to = content[from..]
        .find(end)
        .map(|offset| from + offset + end.len())
        .unwrap_or_else(|| panic!("{end:?} missing after {start:?} in {content}"));
    content[from..to]
        .replace("**", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn assert_note_is_one_block_before_the_body_paragraph(content: &str) {
    let section = run_between(content, SECTION_HEADING, NEXT_BLOCK);
    let expected = format!("{SECTION_HEADING} {NOTE_HEADING} {NOTE_TEXT} {BODY_PARAGRAPH} - {NEXT_BLOCK}");
    let expected_plain = format!("{SECTION_HEADING} {NOTE_HEADING} {NOTE_TEXT} {BODY_PARAGRAPH} • {NEXT_BLOCK}");
    assert!(
        section == expected || section == expected_plain,
        "the note must read as one block between the section heading and the body paragraph, \
         and the body paragraph without the note's lines:\n{section}\n{content}"
    );
}

#[test]
fn margin_note_reads_as_one_block_before_the_body_paragraph_in_markdown() {
    let content = extract(OutputFormat::Markdown);
    assert_note_is_one_block_before_the_body_paragraph(&content);
    assert!(
        content.contains(&format!("\n\n**{NOTE_HEADING}**\n\n{NOTE_TEXT}\n\n")),
        "the note must be its heading and one paragraph of its own: {content}"
    );
}

#[test]
fn margin_note_reads_as_one_block_before_the_body_paragraph_in_plain_text() {
    assert_note_is_one_block_before_the_body_paragraph(&extract(OutputFormat::Plain));
}
