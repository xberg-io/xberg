//! Regression test for issue #5011: LaTeX tabular rows dropped empty cells,
//! moving later values into the wrong columns.

#![cfg(feature = "office")]

use xberg::ExtractInput;
use xberg::OutputFormat;
use xberg::core::config::ExtractionConfig;
use xberg::extractors::latex::LatexExtractor;
use xberg::plugins::DocumentExtractor;

async fn extract(latex: &str) -> xberg::ExtractedDocument {
    let extractor = LatexExtractor;
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        include_document_structure: false,
        ..ExtractionConfig::default()
    };
    let input = ExtractInput::from_bytes(latex.as_bytes().to_vec(), "text/x-tex", None);
    extractor
        .extract(input, &config)
        .await
        .expect("LaTeX extraction should not fail")
}

#[tokio::test]
async fn should_keep_empty_tabular_cells_in_their_columns() {
    let latex = r#"\documentclass{article}
\begin{document}
\begin{tabular}{lll}
item & jan & feb \\
rent &  & 100 \\
food & 20 &  \\
 & & \\
\end{tabular}
\end{document}"#;

    let result = extract(latex).await;

    assert_eq!(result.tables.len(), 1);
    assert_eq!(
        result.tables[0].cells,
        vec![
            vec!["item", "jan", "feb"],
            vec!["rent", "", "100"],
            vec!["food", "20", ""],
        ]
    );
    let markdown = result
        .formatted_content
        .expect("markdown output_format should populate formatted_content");
    assert_eq!(
        markdown.trim(),
        "| item | jan | feb |\n| --- | --- | --- |\n| rent |  | 100 |\n| food | 20 |  |"
    );
}
