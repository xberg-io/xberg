//! Citation format extractors for RIS, PubMed/MEDLINE, and EndNote.
//!
//! Extracts and parses citation files in various formats, providing structured access
//! to bibliography entries, metadata, and author information.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::plugins::{InternalDocumentExtractor, Plugin};
#[cfg(feature = "office")]
use crate::security::SecurityBudget;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{CitationMetadata, FormatMetadata, Metadata, YearRange};
use crate::types::uri::ExtractedUri;
use ahash::AHashSet;
use async_trait::async_trait;

#[cfg(feature = "office")]
use biblib::{Author, Citation, CitationParser, EndNoteXmlParser, EnwParser, PubMedParser, RisParser};
#[cfg_attr(alef, alef(skip))]
/// Citation format extractor for RIS, PubMed/MEDLINE, and EndNote Tagged or XML.
///
/// Parses citation files and extracts structured bibliography data including
/// entries, authors, publication years, and format-specific metadata.
pub struct CitationExtractor;

impl CitationExtractor {
    /// Create a new citation extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for CitationExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for CitationExtractor {
    fn name(&self) -> &str {
        "citation-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(feature = "office")]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for CitationExtractor {
    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self, content, config),
        fields(
            { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
            { crate::telemetry::conventions::DOCUMENT_SIZE_BYTES } = content.len(),
        )
    ))]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let citation_str = String::from_utf8_lossy(content);

        let (parse_result, format_string) = match mime_type {
            "application/x-research-info-systems" => (RisParser::new().parse(&citation_str), "RIS"),
            "application/x-pubmed" => (PubMedParser::new().parse(&citation_str), "PubMed"),
            "application/x-endnote+xml" => {
                let tagged = citation_str.trim_start_matches('\u{feff}').trim_start();
                if !tagged.starts_with('<')
                    && tagged
                        .lines()
                        .any(|line| line.trim_end() == "%0" || line.starts_with("%0 "))
                {
                    (EnwParser::new().parse(tagged), "EndNote Tagged")
                } else {
                    (EndNoteXmlParser::new().parse(&citation_str), "EndNote XML")
                }
            }
            _ => return Err(crate::XbergError::UnsupportedFormat(mime_type.to_string())),
        };

        let mut builder = InternalDocumentBuilder::new("citation");

        let accumulation = match parse_result {
            Ok(citations) => {
                let mut budget = SecurityBudget::from_config(config);
                process_parsed_citations(&citations, &mut builder, &mut budget)?
            }
            Err(_err) => {
                #[cfg(feature = "otel")]
                tracing::warn!("Citation parsing failed, returning raw content: {}", _err);
                builder.add_warning(crate::core::diagnostics::warning(
                    "citation",
                    "Citation parsing failed; returning raw text as a fallback",
                ));
                let formatted_content = citation_str.to_string();
                builder.push_code(&formatted_content, None, None, None);
                CitationAccumulation::default()
            }
        };

        let (citation_metadata, meta_authors, meta_keywords) = build_citation_metadata(accumulation, format_string);

        let mut doc = builder.build();
        doc.mime_type = mime_type.to_string();
        doc.metadata = Metadata {
            authors: meta_authors,
            keywords: meta_keywords,
            format: Some(FormatMetadata::Citation(citation_metadata)),
            ..Default::default()
        };

        Ok(doc)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[
            "application/x-research-info-systems",
            "application/x-pubmed",
            "application/x-endnote+xml",
        ]
    }

    fn priority(&self) -> i32 {
        60
    }
}

/// Accumulated bibliography data gathered while walking a parsed citation list.
#[cfg(feature = "office")]
#[derive(Default)]
struct CitationAccumulation {
    citations_vec: Vec<String>,
    authors_set: AHashSet<String>,
    years_set: AHashSet<u32>,
    dois_vec: Vec<String>,
    keywords_set: AHashSet<String>,
}

/// Render an author's display name, preferring "given family" when a given name is present.
#[cfg(feature = "office")]
fn format_author_name(author: &Author) -> String {
    if let Some(given) = &author.given_name {
        format!("{} {}", given, author.name)
    } else {
        author.name.clone()
    }
}

/// Render the human-readable citation block used both as bibliography detail text
/// and as the source for `InternalDocumentBuilder::push_citation`.
#[cfg(feature = "office")]
fn format_citation_block(citation: &Citation) -> String {
    let mut formatted = String::new();

    if !citation.title.is_empty() {
        formatted.push_str(&format!("Title: {}\n", citation.title));
    }

    if !citation.authors.is_empty() {
        let author_strings: Vec<String> = citation.authors.iter().map(format_author_name).collect();
        formatted.push_str(&format!("Authors: {}\n", author_strings.join(", ")));
    }

    if let Some(journal) = &citation.journal {
        formatted.push_str(&format!("Journal: {}\n", journal));
    }

    if let Some(date) = &citation.date {
        formatted.push_str(&format!("Year: {}\n", date.year));
    }

    if let Some(volume) = &citation.volume {
        formatted.push_str(&format!("Volume: {}", volume));
        if let Some(issue) = &citation.issue {
            formatted.push_str(&format!(", Issue: {}", issue));
        }
        if let Some(pages) = &citation.pages {
            formatted.push_str(&format!(", Pages: {}", pages));
        }
        formatted.push('\n');
    }

    if let Some(doi) = &citation.doi {
        formatted.push_str(&format!("DOI: {}\n", doi));
    }

    if let Some(pmid) = &citation.pmid {
        formatted.push_str(&format!("PMID: {}\n", pmid));
    }

    if let Some(abstract_text) = &citation.abstract_text
        && !abstract_text.is_empty()
    {
        formatted.push_str(&format!("Abstract: {}\n", abstract_text));
    }

    if !citation.keywords.is_empty() {
        formatted.push_str(&format!("Keywords: {}\n", citation.keywords.join(", ")));
    }

    formatted.trim().to_string()
}

/// Fold one citation's authors, publication year, DOI, and keywords into the running
/// accumulators, record its DOI as an extracted URI, and return its formatted detail text.
#[cfg(feature = "office")]
fn accumulate_citation(
    citation: &Citation,
    authors_set: &mut AHashSet<String>,
    years_set: &mut AHashSet<u32>,
    dois_vec: &mut Vec<String>,
    keywords_set: &mut AHashSet<String>,
    builder: &mut InternalDocumentBuilder,
) -> String {
    for author in &citation.authors {
        let author_name = format_author_name(author);
        if !author_name.is_empty() {
            authors_set.insert(author_name);
        }
    }

    if let Some(date) = &citation.date
        && date.year > 0
    {
        years_set.insert(date.year as u32);
    }

    if let Some(doi) = &citation.doi
        && !doi.is_empty()
    {
        dois_vec.push(doi.clone());
        builder.push_uri(ExtractedUri::citation(
            format!("https://doi.org/{}", doi),
            Some(citation.title.clone()),
        ));
    }

    for keyword in &citation.keywords {
        if !keyword.is_empty() {
            keywords_set.insert(keyword.clone());
        }
    }

    format_citation_block(citation)
}

/// Walk every parsed citation, accumulating bibliography metadata and pushing each
/// citation's detail text into `builder`.
#[cfg(feature = "office")]
fn process_parsed_citations(
    citations: &[Citation],
    builder: &mut InternalDocumentBuilder,
    budget: &mut SecurityBudget,
) -> Result<CitationAccumulation> {
    let mut citations_vec = Vec::new();
    let mut authors_set = AHashSet::new();
    let mut years_set = AHashSet::new();
    let mut dois_vec = Vec::new();
    let mut keywords_set = AHashSet::new();
    let mut citation_details: Vec<String> = Vec::new();

    for citation in citations {
        budget.step()?;
        citations_vec.push(citation.title.clone());
        let detail = accumulate_citation(
            citation,
            &mut authors_set,
            &mut years_set,
            &mut dois_vec,
            &mut keywords_set,
            builder,
        );
        citation_details.push(detail);
    }

    for (i, (title, detail)) in citations_vec.iter().zip(citation_details.iter()).enumerate() {
        let key = if title.is_empty() {
            format!("citation_{}", i + 1)
        } else {
            title.clone()
        };
        builder.push_citation(detail, &key, None);
    }

    Ok(CitationAccumulation {
        citations_vec,
        authors_set,
        years_set,
        dois_vec,
        keywords_set,
    })
}

/// Derive the final `CitationMetadata` plus the top-level author/keyword metadata lists
/// from an accumulation gathered by `process_parsed_citations`.
#[cfg(feature = "office")]
fn build_citation_metadata(
    accumulation: CitationAccumulation,
    format_string: &str,
) -> (CitationMetadata, Option<Vec<String>>, Option<Vec<String>>) {
    let mut authors_list: Vec<String> = accumulation.authors_set.into_iter().collect();
    authors_list.sort();
    let meta_authors = if authors_list.is_empty() {
        None
    } else {
        Some(authors_list.clone())
    };

    let year_range = if !accumulation.years_set.is_empty() {
        let min_year = accumulation.years_set.iter().min().copied();
        let max_year = accumulation.years_set.iter().max().copied();
        let mut years_sorted: Vec<u32> = accumulation.years_set.into_iter().collect();
        years_sorted.sort_unstable();
        Some(YearRange {
            min: min_year,
            max: max_year,
            years: years_sorted,
        })
    } else {
        None
    };

    let mut keywords_list: Vec<String> = accumulation.keywords_set.into_iter().collect();
    keywords_list.sort();
    let meta_keywords = if keywords_list.is_empty() {
        None
    } else {
        Some(keywords_list.clone())
    };

    let citation_metadata = CitationMetadata {
        citation_count: accumulation.citations_vec.len(),
        format: Some(format_string.to_string()),
        authors: authors_list,
        year_range,
        dois: accumulation.dois_vec,
        keywords: keywords_list,
    };

    (citation_metadata, meta_authors, meta_keywords)
}

#[cfg(all(test, feature = "office"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_can_extract_citation_mime_types() {
        let extractor = CitationExtractor::new();
        let supported = extractor.supported_mime_types();

        assert!(supported.contains(&"application/x-research-info-systems"));
        assert!(supported.contains(&"application/x-pubmed"));
        assert!(supported.contains(&"application/x-endnote+xml"));
        assert_eq!(supported.len(), 3);
    }

    #[tokio::test]
    async fn test_extract_simple_ris() {
        let extractor = CitationExtractor::new();
        let ris_content = br#"TY  - JOUR
TI  - Sample Title
AU  - Smith, John
PY  - 2023
ER  -"#;

        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(ris_content, "application/x-research-info-systems", &config)
            .await;

        assert!(result.is_ok());
        let result = result.expect("Should extract valid RIS entry");

        let metadata = &result.metadata;
        if let Some(FormatMetadata::Citation(cit)) = &metadata.format {
            assert_eq!(cit.citation_count, 1);
            assert_eq!(cit.format.as_deref(), Some("RIS"));
        } else {
            panic!("Expected FormatMetadata::Citation");
        }
    }

    #[tokio::test]
    async fn test_extract_multiple_ris_entries() {
        let extractor = CitationExtractor::new();
        let ris_content = br#"TY  - JOUR
TI  - First Paper
AU  - Author One
PY  - 2020
ER  -

TY  - JOUR
TI  - Second Paper
AU  - Author Two
PY  - 2021
ER  -"#;

        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(ris_content, "application/x-research-info-systems", &config)
            .await;

        assert!(result.is_ok());
        let result = result.expect("Should extract multiple RIS entries");

        let metadata = &result.metadata;

        if let Some(FormatMetadata::Citation(cit)) = &metadata.format {
            assert_eq!(cit.citation_count, 2);
            if let Some(yr) = &cit.year_range {
                assert_eq!(yr.min, Some(2020));
                assert_eq!(yr.max, Some(2021));
            }
        } else {
            panic!("Expected FormatMetadata::Citation");
        }
    }

    #[tokio::test]
    async fn test_extract_ris_with_doi() {
        let extractor = CitationExtractor::new();
        let ris_content = br#"TY  - JOUR
TI  - Sample Article
AU  - Smith, John
DO  - 10.1234/example.doi
PY  - 2023
ER  -"#;

        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(ris_content, "application/x-research-info-systems", &config)
            .await;

        assert!(result.is_ok());
        let result = result.expect("Should extract RIS with DOI");

        let metadata = &result.metadata;
        if let Some(FormatMetadata::Citation(cit)) = &metadata.format {
            assert!(!cit.dois.is_empty());
        } else {
            panic!("Expected FormatMetadata::Citation");
        }
    }

    #[tokio::test]
    async fn test_extract_empty_citation_file() {
        let extractor = CitationExtractor::new();
        let empty_content = b"";

        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(empty_content, "application/x-research-info-systems", &config)
            .await;

        assert!(result.is_ok());
        let result = result.expect("Should handle empty citation file");

        let metadata = &result.metadata;
        if let Some(FormatMetadata::Citation(cit)) = &metadata.format {
            assert_eq!(cit.citation_count, 0);
        } else {
            panic!("Expected FormatMetadata::Citation");
        }
    }

    #[tokio::test]
    async fn test_extract_malformed_ris() {
        let extractor = CitationExtractor::new();
        let malformed_content = b"This is not valid RIS format\nJust some random text";

        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(malformed_content, "application/x-research-info-systems", &config)
            .await;

        assert!(result.is_ok());
        let result = result.expect("Should extract malformed as raw content");

        let metadata = &result.metadata;
        if let Some(FormatMetadata::Citation(cit)) = &metadata.format {
            assert_eq!(cit.citation_count, 0);
        } else {
            panic!("Expected FormatMetadata::Citation");
        }
    }

    #[tokio::test]
    async fn test_citation_extractor_plugin_interface() {
        let extractor = CitationExtractor::new();
        assert_eq!(extractor.name(), "citation-extractor");
        assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(extractor.priority(), 60);
        assert!(!extractor.supported_mime_types().is_empty());
    }

    #[test]
    fn test_citation_extractor_default() {
        let extractor = CitationExtractor;
        assert_eq!(extractor.name(), "citation-extractor");
    }

    #[tokio::test]
    async fn test_citation_extractor_initialize_shutdown() {
        let extractor = CitationExtractor::new();
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[tokio::test]
    async fn test_extract_ris_with_keywords() {
        let extractor = CitationExtractor::new();
        let ris_content = br#"TY  - JOUR
TI  - Sample Article
AU  - Smith, John
KW  - keyword1
KW  - keyword2
KW  - keyword3
PY  - 2023
ER  -"#;

        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(ris_content, "application/x-research-info-systems", &config)
            .await;

        assert!(result.is_ok());
        let result = result.expect("Should extract RIS with keywords");

        let metadata = &result.metadata;
        if let Some(keywords) = &metadata.keywords {
            assert!(!keywords.is_empty());
        }
    }

    #[tokio::test]
    async fn test_extract_ris_with_multiple_authors() {
        let extractor = CitationExtractor::new();
        let ris_content = br#"TY  - JOUR
TI  - Collaborative Work
AU  - First Author
AU  - Second Author
AU  - Third Author
PY  - 2023
ER  -"#;

        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(ris_content, "application/x-research-info-systems", &config)
            .await;

        assert!(result.is_ok());
        let result = result.expect("Should extract multiple authors");

        let metadata = &result.metadata;
        if let Some(authors) = &metadata.authors {
            assert!(!authors.is_empty());
        }
    }

    #[tokio::test]
    async fn test_extract_pubmed_format() {
        let extractor = CitationExtractor::new();
        let pubmed_content = br#"PMID- 12345678
TI  - Sample PubMed Article
FAU - Smith, John
DP  - 2023"#;

        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(pubmed_content, "application/x-pubmed", &config)
            .await;

        assert!(result.is_ok());
        let result = result.expect("Should extract PubMed format");

        let metadata = &result.metadata;
        if let Some(FormatMetadata::Citation(cit)) = &metadata.format {
            assert_eq!(cit.format.as_deref(), Some("PubMed"));
        } else {
            panic!("Expected FormatMetadata::Citation");
        }
    }

    #[tokio::test]
    async fn test_extract_endnote_xml_format() {
        let extractor = CitationExtractor::new();
        let endnote_content = br#"<?xml version="1.0" encoding="UTF-8"?>
<xml>
  <records>
    <record>
      <titles>
        <title>Sample EndNote Article</title>
      </titles>
      <authors>
        <author>Smith, John</author>
      </authors>
    </record>
  </records>
</xml>"#;

        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(endnote_content, "application/x-endnote+xml", &config)
            .await;

        assert!(result.is_ok());
        let result = result.expect("Should extract EndNote XML format");

        let metadata = &result.metadata;
        if let Some(FormatMetadata::Citation(cit)) = &metadata.format {
            assert_eq!(cit.format.as_deref(), Some("EndNote XML"));
        } else {
            panic!("Expected FormatMetadata::Citation");
        }
    }
}
