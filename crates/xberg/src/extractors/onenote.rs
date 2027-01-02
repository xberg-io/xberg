//! OneNote section (`.one`) extractor.
//!
//! Returns the text of the current revision of each page. Superseded revisions, version history,
//! deleted pages and conflict copies are left out. See [`crate::extraction::onenote`].

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::diagnostics::push_warning;
use crate::core::mime::ONENOTE_MIME_TYPE;
use crate::extraction::onenote::{Block, Section, read_section};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, SecurityError};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata_keys;
use crate::types::uri::ExtractedUri;
use async_trait::async_trait;
use std::borrow::Cow;

const WARNING_SOURCE: &str = "onenote";

/// Extract page text from a OneNote section.
#[cfg_attr(alef, alef(skip))]
pub(crate) struct OneNoteExtractor;

impl Plugin for OneNoteExtractor {
    fn name(&self) -> &str {
        "onenote-extractor"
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

fn build_document(section: Section, mime_type: &str) -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("onenote");
    builder.set_mime_type(mime_type.to_string());
    let page_count = section.pages.len();
    for (page, number) in section.pages.into_iter().zip(1..) {
        if let Some(title) = &page.title {
            builder.push_heading(1, title, Some(number), None);
        }
        if page.title.is_none() && page.blocks.is_empty() {
            // Keeps the page in `pages` and in the page numbers.
            builder.push_paragraph("", Vec::new(), Some(number), None);
        }
        push_blocks(&mut builder, &page.blocks, number);
        for url in page.links {
            builder.push_uri(ExtractedUri {
                page: Some(number),
                ..ExtractedUri::hyperlink(url, None)
            });
        }
    }
    let mut doc = builder.build();
    doc.metadata
        .additional
        .insert(Cow::Borrowed(metadata_keys::PAGE_COUNT), serde_json::json!(page_count));
    for warning in section.warnings {
        push_warning(&mut doc.processing_warnings, WARNING_SOURCE, warning);
    }
    doc
}

fn push_blocks(builder: &mut InternalDocumentBuilder, blocks: &[Block], page: u32) {
    for block in blocks {
        match block {
            Block::Paragraph(text) => {
                builder.push_paragraph(text, Vec::new(), Some(page), None);
            }
            Block::Table(rows) => {
                builder.push_table_from_cells(rows, Some(page), None);
            }
            Block::List { ordered, items } => {
                builder.push_list(*ordered);
                for item in items {
                    builder.push_list_item(&item.text, *ordered, Vec::new(), Some(page), None);
                    push_blocks(builder, &item.children, page);
                }
                builder.end_list();
            }
        }
    }
}

fn extract_section(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
    let limits = config.security_limits.clone().unwrap_or_default();
    if content.len() > limits.max_archive_size {
        return Err(SecurityError::ContentTooLarge {
            size: content.len(),
            max: limits.max_archive_size,
        }
        .into());
    }
    let mut budget = SecurityBudget::from_config(config);
    let section = read_section(content, limits.max_pages, &mut budget)?;
    Ok(build_document(section, mime_type))
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for OneNoteExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_section(content, mime_type, config)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[ONENOTE_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extraction::onenote::test_support::{Item, PageSpec, section};
    use crate::security::SecurityLimits;

    fn content() -> Vec<u8> {
        section(&[
            PageSpec {
                title: "Orchard inventory",
                items: vec![
                    Item::Edited {
                        old: "The orchard has ten trees.",
                        new: "The orchard has twelve trees.",
                    },
                    Item::Bullet("Oak", vec![Item::Number("Prune", vec![])]),
                    Item::Bullet("Elm", vec![]),
                    Item::Table(vec![vec!["Tree", "Age"], vec!["Oak", "90"]]),
                ],
                ..PageSpec::default()
            },
            PageSpec {
                title: "Harbor inventory",
                items: vec![Item::Text(
                    "Ask \u{FDDF}HYPERLINK \"https://example.org/harbor\"the harbor",
                )],
                ..PageSpec::default()
            },
        ])
    }

    #[test]
    fn pages_become_headings_with_their_content() {
        let doc = extract_section(&content(), ONENOTE_MIME_TYPE, &ExtractionConfig::default()).unwrap();
        assert_eq!(doc.metadata.additional[metadata_keys::PAGE_COUNT], 2);
        assert_eq!(doc.uris.len(), 1);
        assert_eq!(doc.uris[0].url, "https://example.org/harbor");
        assert_eq!(doc.uris[0].page, Some(2));
        assert_eq!(
            crate::rendering::render_markdown(&doc).trim(),
            "# Orchard inventory\n\nThe orchard has twelve trees.\n\n- Oak\n  1. Prune\n- Elm\n\n\
             | Tree | Age |\n| --- | --- |\n| Oak | 90 |\n\n# Harbor inventory\n\nAsk the harbor"
        );
    }

    #[test]
    fn protected_sections_report_an_encrypted_error() {
        let content = section(&[PageSpec {
            title: "Secret",
            encrypted: true,
            ..PageSpec::default()
        }]);
        let error = extract_section(&content, ONENOTE_MIME_TYPE, &ExtractionConfig::default()).unwrap_err();
        assert!(matches!(error, crate::XbergError::Encrypted { .. }), "{error}");
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn empty_pages_keep_their_place() {
        let page = |title| PageSpec {
            title,
            ..PageSpec::default()
        };
        let content = section(&[page("First"), page(""), page("Third")]);
        let config = ExtractionConfig {
            use_cache: false,
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..ExtractionConfig::default()
        };
        let input = crate::ExtractInput::from_bytes(content, ONENOTE_MIME_TYPE, None);
        let result = crate::extract(input, &config).await.unwrap();
        let document = &result.results[0];
        assert_eq!(document.content.trim(), "# First\n\n# Third");
        let pages: Vec<_> = document.pages.iter().map(|page| page.content.trim()).collect();
        assert_eq!(pages, ["# First", "", "# Third"]);
    }

    #[test]
    fn oversized_input_is_rejected() {
        let content = content();
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_archive_size: content.len() - 1,
                ..SecurityLimits::default()
            }),
            ..ExtractionConfig::default()
        };
        assert!(extract_section(&content, ONENOTE_MIME_TYPE, &config).is_err());
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn public_extraction_detects_sections_by_content_and_by_extension() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/onenote");
        let config = ExtractionConfig {
            use_cache: false,
            ..ExtractionConfig::default()
        };
        for (name, current, superseded) in [
            (
                "testOneNote3.one",
                "neat info about totally killin it bro",
                "horrible things",
            ),
            (
                "testOneNoteFromOffice365-2.one",
                "Section1Page2Content",
                "cool notes here",
            ),
        ] {
            let bytes = std::fs::read(fixtures.join(name)).unwrap();
            assert_eq!(
                crate::core::mime::detect_mime_type_from_bytes(&bytes).unwrap(),
                ONENOTE_MIME_TYPE
            );
            for input in [
                crate::ExtractInput::from_uri(fixtures.join(name).to_string_lossy()),
                crate::ExtractInput::from_bytes(bytes, "application/msonenote", None),
            ] {
                let result = crate::extract(input, &config).await.unwrap();
                let document = &result.results[0];
                assert_eq!(document.mime_type, ONENOTE_MIME_TYPE);
                assert!(document.content.contains(current), "{}", document.content);
                assert!(!document.content.contains(superseded), "{}", document.content);
            }
        }
    }
}
