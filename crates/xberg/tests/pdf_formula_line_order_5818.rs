//! Sentences cut into pieces by inline formulas keep their order on a page of one column (#5818).
#![cfg(feature = "pdf")]

mod helpers;

use xberg::{ExtractionConfig, OcrMode, OutputFormat};

/// A synthetic page; `generate.py` beside it writes it.
const FORMULA_LINES: &[u8] = include_bytes!("fixtures/pdf/issue_5818/formula_lines.pdf");

fn page_text() -> String {
    let config = ExtractionConfig {
        ocr_mode: OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let document = helpers::extract_bytes_document_blocking(FORMULA_LINES, "application/pdf", &config)
        .expect("synthetic page extracts");
    let unmarked = ["<sub>", "</sub>", "<sup>", "</sup>", "*"]
        .iter()
        .fold(document.content, |text, mark| text.replace(mark, ""));
    unmarked.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn should_keep_the_end_of_a_sentence_after_its_formulas() {
    let text = page_text();
    let sentences = [
        "Then the factors Er that give the entries Cs are kept apart.",
        "Whenever BL and CK do not change, the factors AN and BM can be formed cheaply in terms of EM and At \
         and the factors of the form AM. Then the rows BN that give the matrices Bs do not change.",
        "Whenever Br and Bs are small, the entries EN and CM can be formed cheaply in terms of Ar and EL \
         and the factors of the form CN.",
        "Then the blocks Cs that give the rows AN are small.",
    ];
    let mut rest = text.as_str();
    for sentence in sentences {
        let Some((_, after)) = rest.split_once(sentence) else {
            panic!("{sentence:?} is parted or out of place in:\n{text}");
        };
        rest = after;
    }
}
