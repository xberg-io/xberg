//! Sentences cut into pieces by inline formulas keep their order on a page of one column (#5818).
#![cfg(feature = "pdf")]

mod helpers;

use xberg::{ExtractionConfig, OcrMode, OutputFormat};

/// Synthetic pages; `generate.py` beside them writes them.
const FORMULA_LINES: &[u8] = include_bytes!("fixtures/pdf/issue_5818/formula_lines.pdf");
const UNEVEN_COLUMNS: &[u8] = include_bytes!("fixtures/pdf/issue_5818/uneven_columns.pdf");

fn page_text(pdf: &[u8]) -> String {
    let config = ExtractionConfig {
        ocr_mode: OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let document =
        helpers::extract_bytes_document_blocking(pdf, "application/pdf", &config).expect("synthetic page extracts");
    let unmarked = ["<sub>", "</sub>", "<sup>", "</sup>", "*"]
        .iter()
        .fold(document.content, |text, mark| text.replace(mark, ""));
    unmarked.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn should_keep_the_end_of_a_sentence_after_its_formulas() {
    let text = page_text(FORMULA_LINES);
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

/// The gutter is no wider than a loose word space and stands right of the page middle, so a
/// word of the left column crosses the middle and the lines of both columns seem to run on.
#[test]
fn should_read_columns_of_unequal_width_one_after_the_other() {
    let text = page_text(UNEVEN_COLUMNS);
    let in_order = [
        "The ferry leaves the harbor at six and carries the mail to the outer islands. In winter the crossing takes \
         two hours, because the channel fills with ice and the pilot keeps to the deeper eastern side.",
        "Before dark the mail for the mainland lies sorted on the counter,",
        "The school closed in May. Its bell now hangs in the town hall, where children ring it on the first day of \
         each year.",
        "In summer the choir meets there, because the room is cool",
    ];
    let mut rest = text.as_str();
    for passage in in_order {
        let Some((_, after)) = rest.split_once(passage) else {
            panic!("{passage:?} is parted or out of place in:\n{text}");
        };
        rest = after;
    }
}
