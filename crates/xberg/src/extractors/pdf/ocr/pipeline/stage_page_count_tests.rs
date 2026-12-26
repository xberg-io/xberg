use super::*;

/// The page count goes through the same reopen as every other read of the source, which shares the
/// parsed document and shows in the parse count.
#[test]
fn the_stage_page_count_reads_through_the_pdf_reopen() {
    let mut content = crate::pdf::render::build_minimal_pdf_with_mediabox(72.0, 72.0);
    content.extend_from_slice(b"\n% stage page count\n");
    let content = bytes::Bytes::from(content);
    crate::pdf::native::reset_native_document_opens(&content);

    assert_eq!(pdf_page_count(&content, &ExtractionConfig::default()), Some(1));
    assert_eq!(crate::pdf::native::native_document_opens(&content), 1);
}
