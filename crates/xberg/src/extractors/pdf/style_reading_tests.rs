//! The colour and font of each text run are read when the extraction builds the document structure,
//! and not otherwise: a flat extraction reads no style.

use super::*;
use std::sync::{Mutex, PoisonError};

/// For each native document the extraction opened: the length of its source and whether it read styles.
static READ: Mutex<Vec<(usize, bool)>> = Mutex::new(Vec::new());

pub(super) fn record_read(source: &bytes::Bytes, reads_styles: bool) {
    READ.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((source.len(), reads_styles));
}

/// Tests run in parallel in one process, so each fixture has a length no other test produces.
fn read_with_len(len: usize) -> Vec<bool> {
    READ.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(source, _)| *source == len)
        .map(|&(_, reads)| reads)
        .collect()
}

#[tokio::test]
async fn a_flat_extraction_reads_no_style_and_a_structured_one_reads_it() {
    for (structure, padding) in [(false, 6_011), (true, 6_029)] {
        let content = super::source_mapping_tests::padded_text_pdf(padding);
        let config = ExtractionConfig {
            include_document_structure: structure,
            ..ExtractionConfig::default()
        };
        PdfExtractor::new()
            .extract_content(&content, "application/pdf", &config)
            .await
            .expect("extraction must succeed");

        assert_eq!(
            read_with_len(content.len()),
            [structure],
            "include_document_structure {structure}: one native document, reading styles only with structure"
        );
    }
}
