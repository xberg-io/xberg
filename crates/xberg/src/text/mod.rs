/// UTF-8 validation and safe decoding helpers.
pub mod utf8_validation;

#[cfg(any(
    test,
    feature = "keywords-rake",
    feature = "keywords-yake",
    feature = "summarization",
    feature = "quality",
    paddle_ocr,
    all(sceptre_ocr, not(target_arch = "wasm32")),
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek", feature = "liter-llm")
    )
))]
pub(crate) mod language_codes;

#[cfg(any(feature = "office", feature = "email"))]
/// Windows codepage number to `encoding_rs` encoding mapping.
pub(crate) mod windows_codepage;

#[cfg(feature = "quality")]
/// OCR quality scoring: noise detection, confidence aggregation, and artifact removal.
pub mod quality;

#[cfg(feature = "quality")]
/// Token-level text reduction pipeline for summarizing or compressing document content.
pub mod token_reduction;

#[cfg(feature = "quality")]
pub mod quality_processor;

#[cfg(feature = "quality")]
pub use quality_processor::QualityProcessor;

#[cfg(feature = "quality")]
pub use token_reduction::ReductionLevel;

#[cfg(feature = "ner")]
pub mod ner;

#[cfg(feature = "redaction")]
pub mod redaction;
#[cfg(feature = "summarization")]
pub mod summarization;

#[cfg(feature = "translation")]
pub mod translation;

#[cfg(feature = "markdown-footnotes")]
/// Markdown footnote and citation parsing.
pub mod markdown_footnotes;
