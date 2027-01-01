//! Scalar attribution for the pinned public #5987 Force OCR proof.

use crate::types::internal::{ElementKind, InternalDocument};

const TARGETS: [&str; 7] = ["3044", "5615", "5615S615", "7226", "8032", "7149", "7982"];

pub(crate) fn enabled() -> bool {
    std::env::var("XBERG_PROOF_5987_BODY").is_ok_and(|value| value == "1")
}

pub(crate) fn counts<'a>(texts: impl IntoIterator<Item = &'a str>) -> [usize; 7] {
    let mut counts = [0; 7];
    for text in texts {
        for token in text.split(|character: char| !character.is_ascii_alphanumeric()) {
            if let Some(position) = TARGETS.iter().position(|target| *target == token) {
                counts[position] += 1;
            }
        }
    }
    counts
}

#[expect(clippy::print_stderr, reason = "The opt-in proof emits only scalar receipts")]
pub(crate) fn rejection(reason: &str, text: &str) {
    if !enabled() {
        return;
    }
    let counts = counts(std::iter::once(text));
    if counts.iter().any(|&count| count > 0) {
        eprintln!("proof5987_body stage=deferred_rejection reason={reason} body={counts:?}");
    }
}

#[expect(clippy::print_stderr, reason = "The opt-in proof emits only scalar receipts")]
pub(crate) fn document(stage: &str, doc: &InternalDocument) {
    if !enabled() || doc.tables.is_empty() {
        return;
    }
    let body = doc
        .elements
        .iter()
        .filter(|element| !matches!(element.kind, ElementKind::Table { .. }));
    let body_counts = counts(body.clone().map(|element| element.text.as_str()));
    let noted = counts(
        body.clone()
            .filter(|element| element.without_table_lines.is_some())
            .map(|element| element.text.as_str()),
    );
    let rest = counts(body.filter_map(|element| {
        element
            .without_table_lines
            .as_ref()?
            .rest
            .as_ref()
            .map(|rest| rest.text.as_str())
    }));
    let backend_receipts = doc
        .tables
        .iter()
        .filter(|table| table.ocr_read.backend_read().is_some())
        .count();
    let layout_receipts = doc
        .tables
        .iter()
        .filter(|table| table.ocr_read.layout_words().is_some())
        .count();
    eprintln!(
        "proof5987_body stage={stage} tables={} backend={backend_receipts} layout={layout_receipts} body={body_counts:?} noted={noted:?} rest={rest:?}",
        doc.tables.len()
    );
}
