//! Cross-extractor content filtering configuration.

use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

/// Cross-extractor content filtering configuration.
///
/// Controls whether "furniture" content (headers, footers, page numbers,
/// watermarks, repeating text) is included in or stripped from extraction
/// results. Applies across all extractors (PDF, DOCX, RTF, ODT, HTML, etc.)
/// with format-specific implementation.
///
/// When `None` on `ExtractionConfig`, each extractor uses its current
/// default behavior unchanged.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentFilterConfig {
    /// Include running headers in extraction output.
    ///
    /// - PDF: Disables top-margin furniture stripping and prevents the layout
    ///   model from treating `PageHeader`-classified regions as furniture.
    /// - DOC/DOCX/ODT/RTF/HWPX/WordPerfect: Appends header text after the body, in
    ///   markdown and plain output, on the `Header` content layer. DOCX
    ///   emits each distinct header variant (first-page, even, odd) once, not once
    ///   per page.
    /// - ODP: Declared headers and master-page header placeholders are on the `Header`
    ///   content layer. They are kept when no content filter is set, and
    ///   removed when a filter sets this to `false`.
    /// - HTML/EPUB: Keeps `<header>` element content.
    ///
    /// Default: `false` (headers are stripped or excluded).
    #[serde(default)]
    pub include_headers: bool,

    /// Include running footers in extraction output.
    ///
    /// - PDF: Disables bottom-margin furniture stripping and prevents the layout
    ///   model from treating `PageFooter`-classified regions as furniture.
    /// - DOC/DOCX/ODT/RTF/HWPX/WordPerfect: Appends footer text after the body, in
    ///   markdown and plain output, on the `Footer` content layer. DOCX
    ///   emits each distinct footer variant (first-page, even, odd) once, not once
    ///   per page.
    /// - ODP: Declared footers and master-page footer placeholders are on the `Footer`
    ///   content layer. They are kept when no content filter is set, and
    ///   removed when a filter sets this to `false`.
    /// - HTML/EPUB: Keeps `<footer>` element content.
    ///
    /// Default: `false` (footers are stripped or excluded).
    #[serde(default)]
    pub include_footers: bool,

    /// Include footnote bodies in extraction output.
    ///
    /// - PDF. Includes footnotes recognized during structured extraction in
    ///   the body, including layout-model footnotes and short native notes
    ///   identified by a superscript reference and a tagged bottom rule. By
    ///   default, those native notes stay on the `Footnote` content layer
    ///   while Plain and Markdown omit them from the body. Flat Plain
    ///   extraction does not use this classifier.
    /// - DOC. Includes footnote definitions in extracted output.
    /// - Other formats. No effect currently.
    ///
    /// Defaults to `false`, like `include_headers` and `include_footers`.
    #[serde(default)]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.1.0"))]
    pub include_footnotes: bool,

    /// Enable the heuristic cross-page repeating text detector.
    ///
    /// When `true` (default), text that repeats verbatim across a supermajority
    /// of pages is classified as furniture and stripped.  Disable this if brand
    /// names or repeated headings are being incorrectly removed by the heuristic.
    ///
    /// This flag also gates a same-page rule: a body paragraph is removed when
    /// its text is also carried by a table detected on the same page (catches
    /// table content that PDF extraction renders both as a table and as body
    /// text). The comparison preserves case and never touches headings, list
    /// items, code blocks, formulas, or captions, so it cannot delete a body
    /// sentence merely for repeating an earlier heading's words (GH#1623).
    ///
    /// Note: when a layout-detection model is active, the model may independently
    /// classify page-header / page-footer / footnote regions as furniture on a
    /// per-page basis. To preserve those regions, set `include_headers = true`,
    /// `include_footers = true`, `include_footnotes = true`, or any combination,
    /// in addition to disabling this flag.
    ///
    /// Primarily affects PDF extraction.
    ///
    /// Default: `true`.
    #[serde(default = "default_true")]
    pub strip_repeating_text: bool,

    /// Include watermark text in extraction output.
    ///
    /// - PDF: Keeps watermark artifacts and arXiv identifiers.
    /// - Other formats: No effect currently.
    ///
    /// Default: `false` (watermarks are stripped).
    #[serde(default)]
    pub include_watermarks: bool,

    /// Include text the document marks as hidden.
    ///
    /// Set to `false` to extract the text a reader sees in the printed
    /// document.
    ///
    /// - DOCX: Drops runs hidden with `w:vanish`, set on the run or through
    ///   its character style, its paragraph style or the document defaults.
    ///   This covers the body, tables, headers, footers, notes, comments and
    ///   text boxes. Paragraphs that hold no visible text are dropped with
    ///   them.
    /// - DOC: Drops characters hidden with `sprmCFVanish`, set on the run or
    ///   through its character or paragraph style. This covers the body and
    ///   every subdocument of Word 97 and later files. Word 6/95 files, and
    ///   files read without their character properties, keep hidden text.
    /// - RTF: Drops text marked with `\v`.
    /// - PPTX: Drops the slides the slide show skips, with their notes, images,
    ///   comments, titles and the objects only they embed. The numbering of the
    ///   other slides does not change.
    /// - XLSX, XLSB, XLS and ODS: Drops hidden and very-hidden sheets with
    ///   their formulas, hyperlinks and cell comments. Workbook metadata still
    ///   names them. XLSX-family files also lose the objects only those sheets
    ///   embed.
    /// - Other formats: No effect currently.
    ///
    /// Default: `true` (hidden text is included).
    #[serde(default = "default_true")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.5.5"))]
    pub include_hidden_text: bool,

    /// Include the bodies of reviewer comments.
    ///
    /// Set to `false` to leave comments out, as the printed document does.
    /// The document text a comment is attached to is always kept.
    ///
    /// - DOC/DOCX: Drops each comment definition and its reference marker in
    ///   the body.
    /// - RTF and ODT: Drops annotations.
    /// - ODP: Drops comments on slides and annotations inside text boxes and shapes.
    /// - PPTX: Drops slide comments.
    /// - XLSX: Drops cell comments.
    /// - Other formats: No effect currently.
    ///
    /// Default: `true` (comment bodies are included).
    #[serde(default = "default_true")]
    #[cfg_attr(feature = "alef-meta", alef(since = "1.5.5"))]
    pub include_comments: bool,
}

impl Default for ContentFilterConfig {
    fn default() -> Self {
        Self {
            include_headers: false,
            include_footers: false,
            include_footnotes: false,
            strip_repeating_text: true,
            include_watermarks: false,
            include_hidden_text: true,
            include_comments: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ContentFilterConfig;

    #[test]
    fn hidden_text_and_comments_default_to_included_in_every_spelling() {
        for config in [
            ContentFilterConfig::default(),
            serde_json::from_str::<ContentFilterConfig>("{}").unwrap(),
            serde_json::from_str::<ContentFilterConfig>(r#"{"include_headers": true}"#).unwrap(),
        ] {
            assert!(config.include_hidden_text && config.include_comments, "{config:?}");
        }
    }

    #[test]
    fn hidden_text_and_comments_round_trip_on_the_wire() {
        let config: ContentFilterConfig =
            serde_json::from_str(r#"{"include_hidden_text": false, "include_comments": false}"#).unwrap();
        assert!(!config.include_hidden_text && !config.include_comments);
        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(json["include_hidden_text"], false);
        assert_eq!(json["include_comments"], false);
    }
}
