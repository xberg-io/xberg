//! Hangul Word Processor (.hwp) extractor.
//!
//! Extracts text content from HWP 5.0 documents using the vendored HWP parser
//! in `crate::extraction::hwp`.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::diagnostics::push_warning;
use crate::extraction::hwp::error::HwpError;
use crate::extraction::hwp::model::{CharShape, HwpDocument, HwpImage, HwpTable, Paragraph, SummaryInfo};
use crate::extractors::security::{charge_child_output, is_cancelled};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ExtractedImage;
use crate::types::document_structure::{AnnotationKind, TextAnnotation};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::Metadata;
use crate::types::metadata_keys;
use async_trait::async_trait;
use bytes::Bytes;
use std::borrow::Cow;

/// `ProcessingWarning::source` for every warning this extractor emits (#236).
const HWP_WARNING_SOURCE: &str = "hwp";
#[cfg_attr(alef, alef(skip))]
/// Extractor for Hangul Word Processor (.hwp) files.
///
/// Supports HWP 5.0 format, the standard document format in South Korea.
pub struct HwpExtractor;

impl HwpExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for HwpExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for HwpExtractor {
    fn name(&self) -> &str {
        "hwp-extractor"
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

fn extract_hwp_content(content: &[u8], config: &ExtractionConfig) -> Result<HwpDocument> {
    let limits = config.security_limits.clone().unwrap_or_default();
    crate::extraction::hwp::extract_hwp_document(content, &limits).map_err(|e| match e {
        HwpError::Security(security) => crate::XbergError::from(security),
        e @ HwpError::Encrypted => crate::XbergError::encrypted("hwp", e.to_string()),
        e => crate::XbergError::parsing(format!("Failed to read HWP file: {e}")),
    })
}

/// The LaTeX of a paragraph that holds one equation and nothing else.
///
/// The parser writes an equation record as `$latex$`, so a paragraph whose whole
/// text is a single `$`-delimited span is that equation on its own.
fn standalone_equation(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let inner = trimmed.strip_prefix('$')?.strip_suffix('$')?;
    if inner.is_empty() || inner.contains('$') {
        return None;
    }
    Some(inner)
}

/// Build an `InternalDocument` from HWP structured model.
pub(crate) fn build_hwp_internal_document(hwp_doc: &HwpDocument) -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("hwp");

    if let Some(metadata) = build_metadata(hwp_doc.summary_info.as_ref()) {
        builder.set_metadata(metadata);
    }

    for section in &hwp_doc.sections {
        // Tables are recorded in reading order, each after the paragraph that anchors it
        // (#105/#236 read them from the model; they used to follow the whole section).
        // `Section::tables` is ordered by `paragraphs_before` (see its invariant), so only
        // the next table needs checking before each paragraph.
        let mut tables = section.tables.iter().filter(|table| !table.rows.is_empty()).peekable();
        for (index, para) in section.paragraphs.iter().enumerate() {
            while let Some(table) = tables.next_if(|table| table.paragraphs_before <= index) {
                push_hwp_table(&mut builder, table);
            }
            push_hwp_paragraph(&mut builder, para, &hwp_doc.char_shapes);
        }
        for table in tables {
            push_hwp_table(&mut builder, table);
        }
    }

    push_hwp_images(&mut builder, &hwp_doc.images);

    builder.build()
}

/// Push one table and record the equations in its cells, which stay in the cell text.
fn push_hwp_table(builder: &mut InternalDocumentBuilder, table: &HwpTable) {
    builder.push_table_from_cells(&table.rows, None, None);
    for latex in &table.equations {
        builder.record_formula(latex, None);
    }
}

/// Push one paragraph's formula, heading, or prose content (with its annotations) into
/// `builder`. A paragraph with no text, or empty text, contributes nothing.
fn push_hwp_paragraph(builder: &mut InternalDocumentBuilder, para: &Paragraph, char_shapes: &[CharShape]) {
    let Some(ref t) = para.text else {
        return;
    };
    if t.content.is_empty() {
        return;
    }

    // The parser converts an equation record to LaTeX and splices it into this text
    // between `$` delimiters. A paragraph that holds nothing else is an equation
    // object, so it becomes a formula. Math mixed with prose stays in the sentence:
    // `char_shape_runs` are byte offsets into this string, so lifting a span out
    // would move every annotation after it.
    if let Some(latex) = standalone_equation(&t.content) {
        builder.push_formula(latex, None, None);
        return;
    }
    // Math mixed with prose stays in the sentence, because `char_shape_runs` are
    // byte offsets into this string and lifting a span out would move every
    // annotation after it. The equation is still one of the document's formulas, so
    // it is recorded in the side channel, which leaves the text alone.
    for latex in &para.equations {
        builder.record_formula(latex, None);
    }
    let annotations = apply_char_shapes(&t.content, &para.char_shape_runs, char_shapes);
    if para.outline_level > 0 {
        let idx = builder.push_heading(para.outline_level, &t.content, None, None);
        if !annotations.is_empty() {
            builder.set_annotations(idx, annotations);
        }
    } else {
        builder.push_paragraph(&t.content, annotations, None, None);
    }
}

/// Push every parsed HWP image into `builder` as an `ExtractedImage`.
fn push_hwp_images(builder: &mut InternalDocumentBuilder, images: &[HwpImage]) {
    for (idx, image) in images.iter().enumerate() {
        let format = crate::extraction::image_format::detect_image_format(&image.data);

        let extracted = ExtractedImage {
            data: Bytes::from(image.data.clone()),
            format,
            image_index: idx as u32,
            page_number: None,
            width: None,
            height: None,
            colorspace: None,
            bits_per_component: None,
            is_mask: false,
            description: None,
            ocr_result: None,
            bounding_box: None,
            source_path: Some(image.name.clone()),
            image_kind: None,
            kind_confidence: None,
            cluster_id: None,
            caption: None,
            qr_codes: Vec::new(),
        };
        builder.push_image(None, extracted, None, None);
    }
}

/// Maps the parsed `SummaryInformation` stream to the common `Metadata` DTO (#105).
fn build_metadata(summary: Option<&SummaryInfo>) -> Option<Metadata> {
    let summary = summary?;
    let mut metadata = Metadata {
        title: summary.title.clone(),
        subject: summary.subject.clone(),
        authors: summary.author.as_ref().map(|author| vec![author.clone()]),
        // HWP stores keywords as a single free-form string rather than a delimited
        // list, unlike most other formats' `Metadata::keywords: Vec<String>` — kept as
        // one entry rather than guessing a delimiter and splitting it incorrectly. ~keep
        keywords: summary.keywords.as_ref().map(|keywords| vec![keywords.clone()]),
        created_at: summary.created.clone(),
        modified_at: summary.modified.clone(),
        ..Default::default()
    };

    if let Some(last_author) = &summary.last_author {
        metadata.additional.insert(
            Cow::Borrowed(metadata_keys::LAST_AUTHOR),
            serde_json::Value::String(last_author.clone()),
        );
    }

    if metadata.is_empty() { None } else { Some(metadata) }
}

fn apply_char_shapes(text: &str, runs: &[(u32, u16)], char_shapes: &[CharShape]) -> Vec<TextAnnotation> {
    let mut annotations = Vec::new();
    if runs.is_empty() || char_shapes.is_empty() {
        return annotations;
    }

    let mut sorted_runs = runs.to_vec();
    sorted_runs.sort_by_key(|r| r.0);

    for i in 0..sorted_runs.len() {
        let (start, shape_idx) = sorted_runs[i];
        let end = sorted_runs.get(i + 1).map_or(text.len(), |next| next.0 as usize);
        let (start_byte, end_byte) = ((start as usize).min(text.len()), end.min(text.len()));

        if let Some(shape) = char_shapes.get(shape_idx as usize)
            && start_byte < end_byte
            && text.is_char_boundary(start_byte)
            && text.is_char_boundary(end_byte)
        {
            if shape.bold {
                annotations.push(TextAnnotation {
                    start: start_byte as u32,
                    end: end_byte as u32,
                    kind: AnnotationKind::Bold,
                });
            }
            if shape.italic {
                annotations.push(TextAnnotation {
                    start: start_byte as u32,
                    end: end_byte as u32,
                    kind: AnnotationKind::Italic,
                });
            }
            if shape.underline {
                annotations.push(TextAnnotation {
                    start: start_byte as u32,
                    end: end_byte as u32,
                    kind: AnnotationKind::Underline,
                });
            }
        }
    }
    annotations
}

/// Parsed document and the bounded OLE packages to extract after the CPU-bound parse.
struct PreparedHwp {
    document: InternalDocument,
    packages: Vec<(String, Vec<u8>, String)>,
}

/// Separate only recognized CFB Package streams. All other BinData retains its existing
/// image handling. The HWP parser has already applied its local inflate budget.
fn take_hwp_packages(hwp: &mut HwpDocument, config: &ExtractionConfig) -> Result<Vec<(String, Vec<u8>, String)>> {
    if config.max_archive_depth == 0 {
        return Ok(Vec::new());
    }
    let limits = config.security_limits.clone().unwrap_or_default();
    let cap = config.max_embedded_file_bytes.unwrap_or(limits.max_archive_size as u64);
    let mut packages = Vec::new();
    let mut candidates = 0usize;
    let images = std::mem::take(&mut hwp.images);
    for image in images {
        if !image
            .data
            .starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
        {
            hwp.images.push(image);
            continue;
        }
        if is_cancelled(config) {
            return Err(crate::XbergError::Cancelled);
        }
        let mut compound = cfb::CompoundFile::open(std::io::Cursor::new(image.data.as_slice()))
            .ok()
            .filter(|file| file.is_stream("Package"));
        let Some(opened) = compound.as_mut() else {
            drop(compound);
            hwp.images.push(image);
            continue;
        };
        candidates = candidates.saturating_add(1);
        if candidates > limits.max_files_in_archive {
            hwp.warnings.push(format!(
                "Skipped HWP embedded object '{}': archive entry limit exceeded",
                image.name
            ));
            continue;
        }
        if image.data.len() as u64 > cap {
            hwp.warnings.push(format!(
                "Skipped HWP embedded object '{}': embedded file exceeds {cap} bytes",
                image.name
            ));
            continue;
        }
        // Charge the decoded wrapper once. Its Package stream is contained in those
        // bytes and must not be charged again as decompressed content.
        if let Some(budget) = &config.runtime.archive_budget
            && let Err(error) = budget.charge_decompressed(image.data.len())
        {
            hwp.warnings
                .push(format!("Skipped HWP embedded object '{}': {error}", image.name));
            continue;
        }
        let package = crate::extraction::ole::read_ole_package(opened, image.data.len(), config);
        drop(compound);
        match package {
            Some((data, mime)) => packages.push((image.name, data, mime)),
            None => hwp.images.push(image),
        }
    }
    Ok(packages)
}

fn extract_hwp_sync(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<PreparedHwp> {
    let mut hwp_doc = extract_hwp_content(content, config)?;
    if hwp_doc.sections.is_empty() {
        return Err(crate::XbergError::parsing(
            "no BodyText sections found in HWP document".to_string(),
        ));
    }
    let packages = take_hwp_packages(&mut hwp_doc, config)?;
    let mut doc = build_hwp_internal_document(&hwp_doc);
    // A package-only document may have no remaining visible elements.
    if doc.elements.is_empty() && packages.is_empty() {
        return Err(crate::XbergError::parsing(
            "no BodyText sections found in HWP document".to_string(),
        ));
    }
    doc.mime_type = mime_type.to_string();
    for warning in &hwp_doc.warnings {
        push_warning(&mut doc.processing_warnings, HWP_WARNING_SOURCE, warning.clone());
    }
    Ok(PreparedHwp {
        document: doc,
        packages,
    })
}

async fn extract_hwp_with_children(
    content: &[u8],
    shared: Option<Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let (parse_config, child_config) = hwp_container_configs(config);
    let prepared = crate::core::runtime::offload_cpu(
        content.len(),
        || {
            let content = crate::core::io::owned_or_copy(shared, content);
            let mime_type = mime_type.to_owned();
            let config = parse_config.clone();
            move || extract_hwp_sync(&content, &mime_type, &config)
        },
        || extract_hwp_sync(content, mime_type, &parse_config),
    )
    .await?;
    finish_hwp(prepared, &child_config).await
}

fn hwp_container_configs(config: &ExtractionConfig) -> (ExtractionConfig, ExtractionConfig) {
    let child_config = config.child_for_container();
    let mut parse_config = config.clone();
    parse_config.runtime.archive_budget = child_config.runtime.archive_budget.clone();
    (parse_config, child_config)
}

async fn finish_hwp(prepared: PreparedHwp, child_config: &ExtractionConfig) -> Result<InternalDocument> {
    let PreparedHwp { mut document, packages } = prepared;
    let mut children = Vec::new();
    for (path, data, mime_type) in packages {
        if is_cancelled(child_config) {
            return Err(crate::XbergError::Cancelled);
        }
        match crate::core::extractor::extract_bytes(&data, &mime_type, child_config).await {
            Ok(result) => {
                if let Err(error) = charge_child_output(child_config, result.content.len()) {
                    push_warning(
                        &mut document.processing_warnings,
                        HWP_WARNING_SOURCE,
                        format!(
                            "Skipped '{path}' and the remaining embedded objects: extracted output exceeds max_content_size ({error})"
                        ),
                    );
                    break;
                }
                children.push(crate::types::ArchiveEntry {
                    path,
                    mime_type,
                    result: Box::new(result),
                });
            }
            Err(crate::XbergError::Cancelled) => return Err(crate::XbergError::Cancelled),
            Err(error) => push_warning(
                &mut document.processing_warnings,
                HWP_WARNING_SOURCE,
                format!("Failed to extract embedded object '{path}': {error}"),
            ),
        }
    }
    if !children.is_empty() {
        document.children = Some(children);
    }
    Ok(document)
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for HwpExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_hwp_with_children(content, None, mime_type, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_hwp_with_children(&content, Some(content.clone()), mime_type, config).await
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let (parse_config, child_config) = hwp_container_configs(config);
        let path = path.to_owned();
        let mime_type = mime_type.to_owned();
        let span = tracing::Span::current();
        let prepared = tokio::task::spawn_blocking(move || {
            let _guard = span.entered();
            let bytes = crate::core::io::open_file_bytes(&path)?;
            extract_hwp_sync(&bytes, &mime_type, &parse_config)
        })
        .await
        .map_err(crate::core::runtime::join_error)??;
        finish_hwp(prepared, &child_config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/x-hwp"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extraction::hwp::model::Section;

    #[test]
    fn a_password_protected_document_is_reported_as_encrypted() {
        let mut header = vec![0u8; 256];
        header[..17].copy_from_slice(b"HWP Document File");
        header[32..36].copy_from_slice(&0x0500_0000_u32.to_le_bytes());
        header[36..40].copy_from_slice(&0b10_u32.to_le_bytes());
        let mut compound = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
        std::io::Write::write_all(&mut compound.create_stream("/FileHeader").unwrap(), &header).unwrap();
        compound.flush().unwrap();
        let content = compound.into_inner().into_inner();

        let error = extract_hwp_content(&content, &ExtractionConfig::default()).unwrap_err();

        assert_eq!(error.code(), 1019);
        assert!(
            matches!(&error, crate::XbergError::Encrypted { format, .. } if format == "hwp"),
            "{error:?}"
        );
    }

    #[test]
    fn test_build_metadata_returns_none_for_absent_summary_info() {
        assert!(build_metadata(None).is_none());
    }

    #[test]
    fn test_build_metadata_returns_none_for_all_empty_summary_info() {
        let summary = SummaryInfo::default();
        assert!(build_metadata(Some(&summary)).is_none());
    }

    #[test]
    fn test_build_metadata_maps_summary_info_fields() {
        let summary = SummaryInfo {
            title: Some("계약서".to_string()),
            subject: Some("Subject".to_string()),
            author: Some("Author".to_string()),
            keywords: Some("k1, k2".to_string()),
            comments: None,
            last_author: Some("jinsol".to_string()),
            created: Some("2024-07-01T06:05:58.463Z".to_string()),
            modified: Some("2024-07-02T04:05:59.755Z".to_string()),
        };

        let metadata = build_metadata(Some(&summary)).expect("must produce metadata");
        assert_eq!(metadata.title.as_deref(), Some("계약서"));
        assert_eq!(metadata.subject.as_deref(), Some("Subject"));
        assert_eq!(metadata.authors, Some(vec!["Author".to_string()]));
        assert_eq!(metadata.keywords, Some(vec!["k1, k2".to_string()]));
        assert_eq!(metadata.created_at.as_deref(), Some("2024-07-01T06:05:58.463Z"));
        assert_eq!(metadata.modified_at.as_deref(), Some("2024-07-02T04:05:59.755Z"));
        assert_eq!(
            metadata.additional.get("last_author"),
            Some(&serde_json::Value::String("jinsol".to_string()))
        );
    }

    #[test]
    fn test_build_hwp_internal_document_includes_tables() {
        let section = Section {
            paragraphs: vec![],
            tables: vec![HwpTable {
                rows: vec![
                    vec!["Name".to_string(), "Age".to_string()],
                    vec!["Alice".to_string(), "30".to_string()],
                ],
                paragraphs_before: 0,
                ..HwpTable::default()
            }],
        };
        let hwp_doc = HwpDocument {
            sections: vec![section],
            ..HwpDocument::default()
        };

        let internal_doc = build_hwp_internal_document(&hwp_doc);

        assert_eq!(internal_doc.tables.len(), 1);
        assert_eq!(
            internal_doc.tables[0].cells,
            vec![
                vec!["Name".to_string(), "Age".to_string()],
                vec!["Alice".to_string(), "30".to_string()],
            ]
        );
    }

    #[test]
    fn should_place_each_table_after_the_paragraph_that_anchors_it() {
        let paragraph = |text: &str| Paragraph {
            text: Some(crate::extraction::hwp::model::ParaText {
                content: text.to_string(),
            }),
            ..Paragraph::default()
        };
        let table = |cell: &str, paragraphs_before: usize| HwpTable {
            rows: vec![
                vec![cell.to_string(), "x".to_string()],
                vec!["y".to_string(), "z".to_string()],
            ],
            paragraphs_before,
            ..HwpTable::default()
        };
        let section = Section {
            paragraphs: vec![paragraph("Title"), paragraph("Body"), paragraph("Closing")],
            tables: vec![table("first", 0), table("second", 2), table("last", 3)],
        };
        let hwp_doc = HwpDocument {
            sections: vec![section],
            ..HwpDocument::default()
        };

        let internal_doc = build_hwp_internal_document(&hwp_doc);

        let order: Vec<String> = internal_doc
            .elements
            .iter()
            .map(|element| match element.kind {
                crate::types::internal::ElementKind::Table { table_index } => {
                    format!("table:{}", internal_doc.tables[table_index as usize].cells[0][0])
                }
                _ => element.text.clone(),
            })
            .collect();
        assert_eq!(
            order,
            vec!["table:first", "Title", "Body", "table:second", "Closing", "table:last"]
        );
    }

    /// The reading order of an internal document: paragraph text, and `table:<first cell>`
    /// for each table.
    fn reading_order(internal_doc: &InternalDocument) -> Vec<String> {
        internal_doc
            .elements
            .iter()
            .map(|element| match element.kind {
                crate::types::internal::ElementKind::Table { table_index } => {
                    format!("table:{}", internal_doc.tables[table_index as usize].cells[0][0])
                }
                _ => element.text.clone(),
            })
            .collect()
    }

    fn text_paragraph(text: &str) -> Paragraph {
        Paragraph {
            text: Some(crate::extraction::hwp::model::ParaText {
                content: text.to_string(),
            }),
            ..Paragraph::default()
        }
    }

    fn two_by_two(cell: &str, paragraphs_before: usize) -> HwpTable {
        HwpTable {
            rows: vec![
                vec![cell.to_string(), "x".to_string()],
                vec!["y".to_string(), "z".to_string()],
            ],
            paragraphs_before,
            ..HwpTable::default()
        }
    }

    #[test]
    fn should_keep_source_order_for_tables_anchored_in_one_paragraph() {
        let section = Section {
            paragraphs: vec![text_paragraph("Intro"), text_paragraph("Outro")],
            tables: vec![two_by_two("first", 1), two_by_two("second", 1)],
        };
        let hwp_doc = HwpDocument {
            sections: vec![section],
            ..HwpDocument::default()
        };

        let order = reading_order(&build_hwp_internal_document(&hwp_doc));

        assert_eq!(order, vec!["Intro", "table:first", "table:second", "Outro"]);
    }

    #[test]
    fn should_place_a_table_without_a_recorded_position_after_all_paragraphs() {
        // A model serialized before `paragraphs_before` existed has no such field.
        let legacy: HwpTable = serde_json::from_str(r#"{"rows": [["old", "x"], ["y", "z"]]}"#).unwrap();
        assert_eq!(legacy.paragraphs_before, usize::MAX);
        assert_eq!(HwpTable::default().paragraphs_before, usize::MAX);

        let section = Section {
            paragraphs: vec![text_paragraph("Title"), text_paragraph("Body")],
            tables: vec![legacy],
        };
        let hwp_doc = HwpDocument {
            sections: vec![section],
            ..HwpDocument::default()
        };

        let order = reading_order(&build_hwp_internal_document(&hwp_doc));

        assert_eq!(order, vec!["Title", "Body", "table:old"]);
    }

    #[test]
    fn should_list_the_equations_of_table_cells_as_formulas() {
        let table = HwpTable {
            equations: vec!["\\frac{a}{b}".to_string(), "x^2".to_string()],
            ..two_by_two("$\\frac{a}{b}$ and $x^2$", 1)
        };
        let section = Section {
            paragraphs: vec![text_paragraph("Only")],
            tables: vec![table],
        };
        let hwp_doc = HwpDocument {
            sections: vec![section],
            ..HwpDocument::default()
        };

        let internal_doc = build_hwp_internal_document(&hwp_doc);

        let formulas: Vec<&str> = internal_doc
            .recorded_formulas
            .iter()
            .map(|f| f.latex.as_str())
            .collect();
        assert_eq!(formulas, ["\\frac{a}{b}", "x^2"]);
        assert_eq!(internal_doc.tables[0].cells[0][0], "$\\frac{a}{b}$ and $x^2$");
    }

    #[test]
    fn should_skip_a_table_without_rows() {
        let empty = HwpTable {
            rows: Vec::new(),
            paragraphs_before: 1,
            ..HwpTable::default()
        };
        let section = Section {
            paragraphs: vec![text_paragraph("Only")],
            tables: vec![empty, two_by_two("kept", 1)],
        };
        let hwp_doc = HwpDocument {
            sections: vec![section],
            ..HwpDocument::default()
        };

        let internal_doc = build_hwp_internal_document(&hwp_doc);

        assert_eq!(internal_doc.tables.len(), 1);
        assert_eq!(reading_order(&internal_doc), vec!["Only", "table:kept"]);
    }

    #[tokio::test]
    async fn test_extract_content_real_styled_document_recovers_text_and_metadata() {
        // End-to-end regression test through the public `InternalDocumentExtractor`
        // API (not just `extract_hwp_document`) for the #236 tag-ID fix: before it,
        // this genuine HWP 5.0 document produced zero elements and therefore always
        // failed with "no BodyText sections found".
        let path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/hwp/styled_document.hwp");
        if !path.exists() {
            println!("Skipping: test document not found at {}", path.display());
            return;
        }
        let content = std::fs::read(&path).expect("read file");
        let extractor = HwpExtractor::new();
        let result = extractor
            .extract_content(&content, "application/x-hwp", &ExtractionConfig::default())
            .await
            .expect("extraction of styled_document.hwp must succeed");

        let text: String = result.elements.iter().map(|element| element.text.as_str()).collect();
        assert!(!text.trim().is_empty(), "expected non-empty extracted text");
    }

    #[cfg(feature = "tokio-runtime")]
    fn hwp_with_package_child() -> Vec<u8> {
        use std::io::{Cursor, Write};

        let mut package = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create package");
        package
            .create_stream("Package")
            .expect("package stream")
            .write_all(b"Synthetic embedded child text.")
            .expect("write package");
        let package = package.into_inner().into_inner();

        let mut header = vec![0u8; 256];
        header[..17].copy_from_slice(b"HWP Document File");
        let mut section = (0x42u32 | (24 << 20)).to_le_bytes().to_vec();
        section.extend_from_slice(&[0; 24]);
        let text: Vec<u8> = "Parent text".encode_utf16().flat_map(u16::to_le_bytes).collect();
        section.extend_from_slice(&(0x43u32 | (1 << 10) | ((text.len() as u32) << 20)).to_le_bytes());
        section.extend_from_slice(&text);

        let mut hwp = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create HWP");
        hwp.create_stream("FileHeader")
            .expect("header")
            .write_all(&header)
            .expect("write header");
        hwp.create_storage("BodyText").expect("body");
        hwp.create_stream("BodyText/Section0")
            .expect("section")
            .write_all(&section)
            .expect("write section");
        hwp.create_storage("BinData").expect("binary data");
        hwp.create_stream("BinData/BIN0001.ole")
            .expect("object")
            .write_all(&package)
            .expect("write object");
        hwp.create_stream("BinData/BIN0002.png")
            .expect("image")
            .write_all(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
            .expect("write image");
        hwp.into_inner().into_inner()
    }

    #[cfg(feature = "tokio-runtime")]
    #[test]
    fn hwp_package_wrapper_is_charged_once_and_non_packages_do_not_count() {
        use crate::extractors::security::{ArchiveBudget, SecurityLimits};
        use std::io::{Cursor, Write};
        use std::sync::Arc;

        let bytes = hwp_with_package_child();
        let mut hwp = extract_hwp_content(&bytes, &ExtractionConfig::default()).expect("parse HWP");
        let wrapper_size = hwp.images[0].data.len();
        let mut legacy = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create legacy object");
        legacy
            .create_stream("WordDocument")
            .expect("legacy stream")
            .write_all(b"Synthetic non-package data")
            .expect("write legacy data");
        let legacy = legacy.into_inner().into_inner();
        hwp.images.insert(
            0,
            HwpImage {
                name: "BinData/BIN0000.ole".to_owned(),
                data: legacy.clone(),
            },
        );
        let limits = SecurityLimits {
            max_archive_size: wrapper_size,
            max_files_in_archive: 1,
            ..Default::default()
        };
        let budget = Arc::new(ArchiveBudget::new(&limits));
        let config = ExtractionConfig {
            security_limits: Some(limits),
            runtime: crate::core::config::ExtractionRuntime {
                archive_budget: Some(budget.clone()),
                ..Default::default()
            },
            ..Default::default()
        };
        let prior_warnings = hwp.warnings.clone();
        let packages = take_hwp_packages(&mut hwp, &config).expect("separate packages");
        assert_eq!(packages.len(), 1);
        assert_eq!(budget.remaining_decompressed(), 0);
        assert_eq!(hwp.images.len(), 2);
        assert_eq!(hwp.images[0].name, "BinData/BIN0000.ole");
        assert_eq!(hwp.images[0].data, legacy);
        assert_eq!(hwp.warnings, prior_warnings);
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn hwp_package_children_share_limits_and_leave_images_alone() {
        let bytes = hwp_with_package_child();
        let config = ExtractionConfig {
            max_archive_depth: 1,
            ..Default::default()
        };
        let doc = HwpExtractor::new()
            .extract_content(&bytes, "application/x-hwp", &config)
            .await
            .expect("extract");
        let children = doc.children.expect("package child");
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].path, "BinData/BIN0001.ole");
        assert!(children[0].result.content.contains("Synthetic embedded child text"));
        assert_eq!(doc.images.len(), 1);
        assert_eq!(doc.images[0].format, "png");

        let limited = ExtractionConfig {
            max_embedded_file_bytes: Some(1),
            ..config.clone()
        };
        let doc = HwpExtractor::new()
            .extract_content(&bytes, "application/x-hwp", &limited)
            .await
            .expect("extract");
        assert!(doc.children.is_none());
        assert_eq!(doc.images.len(), 1);
        assert!(
            doc.processing_warnings
                .iter()
                .any(|w| w.message.contains("embedded file exceeds"))
        );

        let no_depth = ExtractionConfig {
            max_archive_depth: 0,
            ..config
        };
        let doc = HwpExtractor::new()
            .extract_content(&bytes, "application/x-hwp", &no_depth)
            .await
            .expect("extract");
        assert!(doc.children.is_none());
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn hwp_package_children_are_returned_by_public_file_extraction() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("package-child.hwp");
        std::fs::write(&path, hwp_with_package_child()).unwrap();
        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        let result = crate::core::extractor::extract_file(&path, None, &config)
            .await
            .expect("extract HWP with its package child");
        let [child] = result.children.as_slice() else {
            panic!("expected one child in the public result");
        };
        assert_eq!(child.path, "BinData/BIN0001.ole");
        assert!(child.result.content.contains("Synthetic embedded child text"));
    }

    #[test]
    fn should_name_image_formats_with_the_shared_helper() {
        let image = |name: &str, data: &[u8]| HwpImage {
            name: name.to_string(),
            data: data.to_vec(),
        };
        let images = [
            image("BinData/BIN0001.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
            image("BinData/BIN0002.jpg", b"\xff\xd8\xff\xe0\0\x10JFIF\0"),
            image("BinData/BIN0003.bmp", b"BM\x96j\0\0\0\0\0\0\x36\0\0\0"),
            image("BinData/BIN0004.WMF", b"\xd7\xcd\xc6\x9a\0\0"),
            image("BinData/BIN0005.tif", b"II\x2A\0\x08\0"),
            image("BinData/BIN0006.exe", b"MZ\x90\0"),
        ];
        let mut builder = InternalDocumentBuilder::new("hwp");
        push_hwp_images(&mut builder, &images);
        let doc = builder.build();
        let formats: Vec<&str> = doc.images.iter().map(|image| image.format.as_ref()).collect();
        assert_eq!(formats, ["png", "jpeg", "bmp", "wmf", "tiff", "unknown"]);
    }

    #[test]
    fn test_hwp_extractor_plugin_interface() {
        let extractor = HwpExtractor::new();
        assert_eq!(extractor.name(), "hwp-extractor");
        assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(extractor.priority(), 50);
        assert_eq!(extractor.supported_mime_types(), &["application/x-hwp"]);
    }

    #[test]
    fn test_hwp_extractor_initialize_shutdown() {
        let extractor = HwpExtractor::new();
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[test]
    fn test_apply_char_shapes() {
        let text = "Hello world";
        let runs = vec![(0, 0), (5, 1)];
        let shape1 = CharShape {
            bold: true,
            ..Default::default()
        };
        let shape2 = CharShape {
            italic: true,
            ..Default::default()
        };
        let char_shapes = vec![shape1, shape2];

        let annotations = apply_char_shapes(text, &runs, &char_shapes);
        assert_eq!(annotations.len(), 2);
        assert_eq!(annotations[0].kind, AnnotationKind::Bold);
        assert_eq!(annotations[0].start, 0);
        assert_eq!(annotations[0].end, 5);

        assert_eq!(annotations[1].kind, AnnotationKind::Italic);
        assert_eq!(annotations[1].start, 5);
        assert_eq!(annotations[1].end, 11);
    }

    #[test]
    fn test_build_hwp_internal_document() {
        use crate::extraction::hwp::model::{HwpImage, ParaText, Paragraph, Section};

        let shape1 = CharShape {
            bold: true,
            ..Default::default()
        };

        let para = Paragraph {
            outline_level: 1,
            text: Some(ParaText {
                content: "My Heading".to_string(),
            }),
            char_shape_runs: vec![(0, 0)],
            ..Default::default()
        };

        let section = Section {
            paragraphs: vec![para],
            tables: vec![],
        };

        let image = HwpImage {
            name: "image1.png".to_string(),
            data: vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
        };

        let hwp_doc = HwpDocument {
            char_shapes: vec![shape1],
            sections: vec![section],
            images: vec![image],
            ..HwpDocument::default()
        };

        let internal_doc = build_hwp_internal_document(&hwp_doc);

        assert_eq!(internal_doc.elements.len(), 2);

        let first_elem = &internal_doc.elements[0];
        match first_elem.kind {
            crate::types::internal::ElementKind::Heading { level } => {
                assert_eq!(level, 1);
                assert_eq!(first_elem.text, "My Heading");
                assert_eq!(first_elem.annotations.len(), 1);
                assert_eq!(first_elem.annotations[0].kind, AnnotationKind::Bold);
            }
            _ => panic!("Expected Heading"),
        }

        let second_elem = &internal_doc.elements[1];
        match second_elem.kind {
            crate::types::internal::ElementKind::Image { image_index } => {
                let i = &internal_doc.images[image_index as usize];
                assert_eq!(i.source_path.as_deref(), Some("image1.png"));
                assert_eq!(i.format, Cow::Borrowed("png"));
            }
            _ => panic!("Expected Image"),
        }
    }

    #[test]
    fn test_hwpx_mime_not_routed_to_hwp_extractor() {
        use crate::XbergError;
        use crate::plugins::registry::DocumentExtractorRegistry;
        use std::sync::Arc;

        let mut registry = DocumentExtractorRegistry::new();
        registry.register(Arc::new(HwpExtractor::new())).unwrap();

        let result = registry.get("application/haansofthwpx");
        assert!(
            matches!(result, Err(XbergError::UnsupportedFormat(_))),
            "application/haansofthwpx must not be routed to HwpExtractor"
        );
    }
    #[test]
    fn test_standalone_equation_is_recognised() {
        assert_eq!(standalone_equation("$\\frac{a}{b}$"), Some("\\frac{a}{b}"));
        assert_eq!(standalone_equation("  $x^2$  "), Some("x^2"));
    }

    /// Math mixed with prose stays in the sentence, and a paragraph holding two
    /// spans is prose about math rather than one equation.
    #[test]
    fn test_mixed_paragraph_is_not_a_standalone_equation() {
        assert_eq!(standalone_equation("Result: $x^2$"), None);
        assert_eq!(standalone_equation("$a$ and $b$"), None);
        assert_eq!(standalone_equation("plain text"), None);
        assert_eq!(standalone_equation("$$"), None);
    }
}
