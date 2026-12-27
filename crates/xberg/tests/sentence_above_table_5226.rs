//! A prose sentence directly above a table stays page text and the table keeps its printed header (#5226).
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng"
))]

mod helpers;

use xberg::{ExtractionConfig, OutputFormat, SplitConfig, SplitStrategy, split_and_extract};

const BOOK: &str = "pdf/an_introduction_to_statistical_learning_with_applications_in_r_islr_sixth_printing.pdf";

#[tokio::test]
async fn sentence_above_table_stays_a_paragraph() {
    if helpers::skip_if_missing(BOOK) {
        return;
    }
    let pdf = std::fs::read(helpers::get_test_documents_dir().join(BOOK)).expect("book fixture");
    let config = SplitConfig {
        strategy: SplitStrategy::PageRanges(vec![67..=67]),
        extraction: ExtractionConfig {
            use_cache: false,
            output_format: OutputFormat::Markdown,
            ..Default::default()
        },
        ..Default::default()
    };
    let segments = split_and_extract(&pdf, &config, &Default::default())
        .await
        .expect("extract page 67");
    let content = &segments.first().expect("one page segment").document.content;
    assert!(
        content.contains(
            "7. The table below provides a training data set containing six observations, three predictors, and one qualitative response variable."
        ),
        "the sentence stays a paragraph above the table: {content}"
    );
    assert!(!content.contains("observa- tions"), "{content}");
    assert!(
        content.contains("| Obs. | X<sub>1</sub> | X<sub>2</sub> | X<sub>3</sub> | Y |"),
        "the table keeps its printed header: {content}"
    );
    assert!(!content.contains("| 7. The table below"), "{content}");
}
