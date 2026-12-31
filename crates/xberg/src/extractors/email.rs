//! Email message extractor.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extraction::transform::normalize_line_endings;
use crate::extractors::SyncExtractor;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, SecurityLimits, charge_child_output, is_cancelled, table_grid_cells};
use crate::types::internal::{
    ADMONITION_DEPTH_ATTRIBUTE, ElementKind, InternalDocument, InternalElement, MARKDOWN_PLAIN_TEXT_ATTRIBUTE,
};
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::Metadata;
use crate::types::{ArchiveEntry, EmailMetadata, ProcessingWarning};
use ahash::AHashMap;
use async_trait::async_trait;
use std::borrow::Cow;
#[cfg(feature = "tokio-runtime")]
use std::path::Path;

const EMAIL_STRUCT_KEYS: &[&str] = &[
    "from_email",
    "from_name",
    "to_emails",
    "cc_emails",
    "bcc_emails",
    "message_id",
    "attachments",
    "subject",
    "date",
    "email_from",
    "email_to",
    "email_cc",
    "email_bcc",
];
#[cfg_attr(alef, alef(skip))]
/// Email message extractor.
///
/// Supports: .eml, .msg
pub struct EmailExtractor;

impl Default for EmailExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl EmailExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

/// An extracted attachment, with the document to inline into the message when there is one.
struct Attachment {
    source_index: usize,
    entry: ArchiveEntry,
    source: Option<InternalDocument>,
}

impl EmailExtractor {
    /// Build an `InternalDocument` from the message itself.
    ///
    /// Pushes email headers as a metadata block, body content as paragraphs, and the
    /// attachment list.
    fn build_internal_document(
        email_result: &crate::types::EmailExtractionResult,
        limits: &SecurityLimits,
        cancel: Option<&crate::cancellation::CancellationToken>,
    ) -> Result<InternalDocument> {
        let mut builder = InternalDocumentBuilder::new("email");

        let header_entries = Self::header_entries(email_result);
        if !header_entries.is_empty() {
            builder.push_metadata_block(&header_entries, None);
        }

        // An HTML body over `max_html_elements` is never parsed into a structure: the body text
        // in `content` was already produced without conversion (or comes from the plain part).
        let html_body = email_result
            .html_content
            .as_deref()
            .filter(|html| crate::extraction::html::enforce_html_element_cap(html, limits).is_ok());
        if let Some(html) = html_body {
            let (html_doc, cell_marks) =
                crate::extraction::html::structure::build_document_structure_with_cells(html, limits, cancel);
            // One budget for every table of the message.
            let mut table_budget = SecurityBudget::from_limits(limits).with_cancel(cancel);
            for (idx, node) in html_doc.nodes.iter().enumerate() {
                if node.parent.is_none() {
                    process_node(&html_doc, &cell_marks, idx, &mut builder, &mut table_budget)?;
                }
            }
        } else {
            // RFC 5322 mandates CRLF line endings, and `mail-parser` hands back the
            // decoded body verbatim (both the 7bit/8bit and quoted-printable decoders
            // preserve `\r\n`). Without normalizing first, `\r\n\r\n` never matches the
            // `"\n\n"` paragraph boundary and every plain-text email collapses into a
            // single paragraph carrying stray carriage returns (#316, same defect class
            // as #227).
            let normalized = normalize_line_endings(&email_result.content);
            for paragraph in normalized.split("\n\n") {
                let trimmed = paragraph.trim();
                if !trimmed.is_empty() {
                    builder.push_paragraph(trimmed, vec![], None, None);
                }
            }
        }

        if !email_result.attachments.is_empty() {
            builder.push_paragraph("Attachments:", vec![], None, None);
            for att in &email_result.attachments {
                let name = att.filename.as_deref().or(att.name.as_deref()).unwrap_or("unnamed");
                let size = att.size.unwrap_or(0);
                let att_text = format!("  {} ({}B)", name, size);
                builder.push_paragraph(&att_text, vec![], None, None);
            }
        }

        Ok(builder.build())
    }

    /// The message headers, in the order they are shown.
    fn header_entries(email_result: &crate::types::EmailExtractionResult) -> Vec<(String, String)> {
        let mut entries = Vec::new();
        let mut push = |name: &str, value: String| entries.push((name.to_string(), value));
        if let Some(ref subject) = email_result.subject {
            push("Subject", subject.clone());
        }
        if let Some(from) = Self::format_sender(email_result) {
            push("From", from);
        }
        for (name, addresses) in [
            ("To", &email_result.to_emails),
            ("CC", &email_result.cc_emails),
            ("BCC", &email_result.bcc_emails),
        ] {
            if !addresses.is_empty() {
                push(name, addresses.join(", "));
            }
        }
        if let Some(reply_to) = email_result.metadata.get("reply_to") {
            push("Reply-To", reply_to.clone());
        }
        if let Some(ref date) = email_result.date {
            push("Date", date.clone());
        }
        if let Some(ref message_id) = email_result.message_id {
            push("Message-ID", message_id.clone());
        }
        for (name, key) in [
            ("In-Reply-To", "in_reply_to"),
            ("References", "references"),
            ("List-Id", "list_id"),
            ("List-Unsubscribe", "list_unsubscribe"),
        ] {
            if let Some(value) = email_result.metadata.get(key) {
                push(name, value.clone());
            }
        }
        entries
    }

    /// Preserve both parts of a mailbox while avoiding `address <address>`.
    fn format_sender(email_result: &crate::types::EmailExtractionResult) -> Option<String> {
        let name = email_result
            .metadata
            .get("from_name")
            .filter(|name| !name.trim().is_empty());
        match (name, email_result.from_email.as_ref()) {
            (Some(name), Some(address)) if !name.eq_ignore_ascii_case(address) => Some(format!("{name} <{address}>")),
            (_, Some(address)) => Some(address.clone()),
            (Some(name), None) => Some(name.clone()),
            (None, None) => None,
        }
    }

    /// Convert one parsed email into the internal representation.
    fn build_extracted_document(
        email_result: &crate::types::EmailExtractionResult,
        mime_type: &str,
        config: &ExtractionConfig,
        attachments: &[Attachment],
    ) -> Result<InternalDocument> {
        let default_limits = SecurityLimits::default();
        let limits = config.security_limits.as_ref().unwrap_or(&default_limits);
        let body = Self::build_internal_document(email_result, limits, config.runtime.cancel_token.as_ref())?;
        let mut budget = SecurityBudget::from_config(config);
        let mut doc = inline_attachments(body, attachments, &mut budget, limits.max_table_cells)?;
        doc.mime_type = mime_type.to_string();
        doc.metadata = Self::build_document_metadata(email_result);

        Ok(doc)
    }

    fn build_document_metadata(email_result: &crate::types::EmailExtractionResult) -> Metadata {
        let attachment_names = email_result
            .attachments
            .iter()
            .filter_map(|attachment| attachment.filename.clone().or_else(|| attachment.name.clone()))
            .collect();
        let additional = email_result
            .metadata
            .iter()
            .filter(|(key, _)| !EMAIL_STRUCT_KEYS.contains(&key.as_str()))
            .map(|(key, value)| (Cow::Owned(key.clone()), serde_json::json!(value)))
            .collect::<AHashMap<_, _>>();
        let from_name = email_result.metadata.get("from_name").cloned();
        let email_metadata = EmailMetadata {
            from_email: email_result.from_email.clone(),
            from_name: from_name.clone(),
            to_emails: email_result.to_emails.clone(),
            cc_emails: email_result.cc_emails.clone(),
            bcc_emails: email_result.bcc_emails.clone(),
            message_id: email_result.message_id.clone(),
            attachments: attachment_names,
        };

        let authors = from_name.filter(|name| !name.is_empty()).map(|name| vec![name]);

        let mut metadata = Metadata {
            format: Some(crate::types::FormatMetadata::Email(email_metadata)),
            subject: email_result.subject.clone(),
            authors,
            additional,
            ..Default::default()
        };
        metadata.record_created_at(email_result.date.as_deref());
        metadata
    }
}

/// Append each nonblank attachment to the message under a level-two heading, while its text fits
/// the content budget and its tables fit in `max_table_cells`. The message's own text and tables
/// are accounted first.
fn inline_attachments(
    body: InternalDocument,
    attachments: &[Attachment],
    budget: &mut SecurityBudget,
    max_table_cells: usize,
) -> Result<InternalDocument> {
    for element in &body.elements {
        budget.account_text(element.text.len())?;
    }
    // The registry holds the message to the limit over all its tables, attachments' included.
    let mut table_cells = body.tables.iter().map(table_grid_cells).fold(0, usize::saturating_add);

    let mut builder = InternalDocumentBuilder::new("email");
    builder.append_document(body);
    let mut warnings = Vec::new();

    for attachment in attachments {
        let content = attachment.entry.result.content.trim();
        if content.is_empty() {
            continue;
        }
        let path = &attachment.entry.path;
        let mut section = InternalDocumentBuilder::new("email");
        section.push_heading(2, path, None, None);
        match &attachment.source {
            Some(source) => section.append_document(inline_fragment(source)),
            None => {
                section.push_paragraph(content, vec![], None, None);
            }
        }
        let section = section.build();

        let section_cells = section
            .tables
            .iter()
            .map(table_grid_cells)
            .fold(0, usize::saturating_add);
        if section_cells > 0 && table_cells.saturating_add(section_cells) > max_table_cells {
            warnings.push(ProcessingWarning {
                source: Cow::Borrowed("email_attachment_inlining"),
                message: Cow::Owned(format!(
                    "Skipped inlining attachment '{path}': its tables exceed the remaining table-cell limit \
                     (`security_limits.max_table_cells` is {max_table_cells})"
                )),
            });
            continue;
        }

        let cells = section.tables.iter().flat_map(|table| table.cells.iter().flatten());
        let mut candidate_budget = budget.clone();
        let fits_budget = section
            .elements
            .iter()
            .map(|element| &element.text)
            .chain(cells)
            .all(|text| candidate_budget.account_text(text.len()).is_ok());
        if fits_budget {
            *budget = candidate_budget;
            table_cells = table_cells.saturating_add(section_cells);
            builder.append_document(section);
        } else {
            warnings.push(ProcessingWarning {
                source: Cow::Borrowed("email_attachment_inlining"),
                message: Cow::Owned(format!(
                    "Skipped inlining attachment '{path}': extracted text exceeds the remaining content security limit"
                )),
            });
        }
    }

    let mut doc = builder.build();
    doc.processing_warnings = warnings;
    Ok(doc)
}

/// The elements of an attachment's document, ready to append to the message. The message renders
/// them in its own output format, so the attachment's rendering is never escaped a second time.
///
/// Elements are only rewritten, never removed, because relationships refer to them by index.
fn inline_fragment(source: &InternalDocument) -> InternalDocument {
    let is_html = source.source_format == "html";
    let mut fragment = InternalDocument::new("email");
    fragment.tables = source.tables.clone();
    fragment.relationships = source.relationships.clone();
    fragment.elements = source
        .elements
        .iter()
        .map(|element| {
            let mut element = InternalElement {
                page: None,
                bbox: None,
                ocr_geometry: None,
                ocr_source_spans: Vec::new(),
                ..element.clone()
            };
            match element.kind {
                // The same rule as for an HTML message body: head metadata and scripts are not text. ~keep
                ElementKind::MetadataBlock | ElementKind::RawBlock if is_html => {
                    element.kind = ElementKind::Paragraph;
                    element.text.clear();
                    element.annotations.clear();
                }
                // A raw block of an attachment must not reach the message's output unescaped. ~keep
                ElementKind::RawBlock => element.kind = ElementKind::Code,
                // The picture stays with the attachment's own result; the message keeps its caption.
                ElementKind::Image { image_index } => {
                    if element.text.is_empty() {
                        element.text = source
                            .images
                            .get(image_index as usize)
                            .and_then(|image| image.description.clone())
                            .unwrap_or_default();
                    }
                    element.kind = ElementKind::Paragraph;
                    element.annotations.clear();
                    // The caption stays in the body of an alert that holds the picture. ~keep
                    element.attributes = element.attributes.take().and_then(|mut attributes| {
                        attributes.retain(|key, _| key == ADMONITION_DEPTH_ATTRIBUTE);
                        (!attributes.is_empty()).then_some(attributes)
                    });
                }
                ElementKind::Heading { .. } => resolve_heading_attributes(&mut element, &source.source_format),
                _ => {}
            }
            element
        })
        .collect();
    fragment
}

/// Write into a heading the attribute text that `source_format` gives it, which the renderers would
/// not add for the message's own format. Plain output appends every attribute itself, so it is
/// given the heading as it was.
fn resolve_heading_attributes(element: &mut InternalElement, source_format: &str) {
    let text = crate::rendering::common::heading_attribute_text(source_format, element.attributes.as_ref());
    if text.is_empty() {
        return;
    }
    if let Some(attributes) = element.attributes.as_mut() {
        attributes
            .entry(MARKDOWN_PLAIN_TEXT_ATTRIBUTE.to_string())
            .or_insert_with(|| element.text.clone());
    }
    element.text.push_str(&text);
}

/// The attachment's own document, unless it cannot stand for the attachment's rendered text: it
/// has no elements, or the pipeline adds text from its pictures (OCR, captions) after this point.
fn inlinable_source(
    source: Option<InternalDocument>,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Option<InternalDocument> {
    let reads_pictures = config.runs_ocr_on_embedded_images() || config.captioning.is_some();
    source.filter(|source| {
        !(source.elements.is_empty() || reads_pictures && (!source.images.is_empty() || mime_type == "application/pdf"))
    })
}

fn process_children(
    doc: &crate::types::document_structure::DocumentStructure,
    children: &[crate::types::document_structure::NodeIndex],
    cell_marks: &crate::extraction::html::structure::CellMarks,
    builder: &mut InternalDocumentBuilder,
    budget: &mut SecurityBudget,
) -> Result<()> {
    for child_idx in children {
        process_node(doc, cell_marks, child_idx.0 as usize, builder, budget)?;
    }
    Ok(())
}

/// Whether the list holding `node` is numbered; an item outside a list is not.
fn parent_list_is_ordered(
    doc: &crate::types::document_structure::DocumentStructure,
    node: &crate::types::document_structure::DocumentNode,
) -> bool {
    let parent = node.parent.and_then(|parent_idx| doc.nodes.get(parent_idx.0 as usize));
    matches!(
        parent.map(|parent| &parent.content),
        Some(crate::types::NodeContent::List { ordered: true })
    )
}

fn push_grid_table(
    grid: &crate::types::document_structure::TableGrid,
    marks: Option<&Vec<Vec<crate::types::document_structure::TextAnnotation>>>,
    builder: &mut InternalDocumentBuilder,
    budget: &mut SecurityBudget,
) -> Result<()> {
    let (rows, placed) = crate::extraction::grid_flatten::flatten_positioned_cells_with_roles(
        grid.rows as usize,
        grid.cells
            .iter()
            .map(|c| (c.row, c.row_span, c.col_span, c.is_header, c.content.clone())),
        budget,
    )?;
    let has_header = grid.cells.iter().any(|c| c.row == 0 && c.is_header);
    builder.push_table_from_cells_with_header(&rows, has_header, None, None, None);
    if let Some(marks) = marks {
        let positions: Vec<(u32, u32)> = placed.cells.iter().map(|cell| (cell.row, cell.col)).collect();
        let records = crate::extraction::html::structure::cell_annotation_records(marks, &positions);
        builder.set_last_table_cell_annotations(crate::rendering::table_math::validated_annotations(&rows, records));
    }
    Ok(())
}

/// Recursively process a `DocumentNode` and its children into the `InternalDocumentBuilder`.
fn process_node(
    doc: &crate::types::document_structure::DocumentStructure,
    cell_marks: &crate::extraction::html::structure::CellMarks,
    node_idx: usize,
    builder: &mut InternalDocumentBuilder,
    budget: &mut SecurityBudget,
) -> Result<()> {
    if let Some(node) = doc.nodes.get(node_idx) {
        match &node.content {
            crate::types::NodeContent::Paragraph { text } => {
                // The walker keeps a no-break space, which `trim` removes: the marks move with it.
                let (trimmed, annotations) =
                    crate::types::builder::trim_text_and_annotations(text, node.annotations.clone());
                if !trimmed.is_empty() {
                    builder.push_paragraph(trimmed, annotations, None, None);
                }
            }
            crate::types::NodeContent::Heading { level, text } => {
                builder.push_heading(*level, text.as_str(), None, None);
            }
            crate::types::NodeContent::Title { text } => {
                builder.push_title(text.as_str(), None, None);
            }
            crate::types::NodeContent::List { ordered } => {
                builder.push_list(*ordered);
                process_children(doc, &node.children, cell_marks, builder, budget)?;
                builder.end_list();
            }
            crate::types::NodeContent::ListItem { text } => {
                let ordered = parent_list_is_ordered(doc, node);
                builder.push_list_item(text.as_str(), ordered, node.annotations.clone(), None, None);
                process_children(doc, &node.children, cell_marks, builder, budget)?;
            }
            crate::types::NodeContent::Table { grid } => {
                push_grid_table(grid, cell_marks.get(&(node_idx as u32)), builder, budget)?;
            }
            crate::types::NodeContent::Code { text, language } => {
                builder.push_code(text.as_str(), language.as_deref(), None, None);
            }
            crate::types::NodeContent::Formula { text } => {
                builder.push_formula(text.as_str(), None, None);
            }
            // The `<meta>` tags of the part's head describe the HTML document (its generator, its
            // viewport), and its `<script>` and `<style>` blocks are code: none of it is message
            // text, and no mail client shows it. ~keep
            crate::types::NodeContent::MetadataBlock { .. } | crate::types::NodeContent::RawBlock { .. } => {}
            crate::types::NodeContent::Quote => {
                builder.push_quote_start();
                process_children(doc, &node.children, cell_marks, builder, budget)?;
                builder.push_quote_end();
            }
            crate::types::NodeContent::Group { label, .. } => {
                builder.push_group_start(label.as_deref(), None);
                process_children(doc, &node.children, cell_marks, builder, budget)?;
                builder.push_group_end();
            }
            crate::types::NodeContent::Admonition { kind, title } => {
                builder.push_admonition(kind, title.as_deref(), None);
                process_children(doc, &node.children, cell_marks, builder, budget)?;
            }
            crate::types::NodeContent::Image { description, .. } => {
                let text = description.as_deref().unwrap_or("[Image]");
                builder.push_paragraph(text, vec![], None, None);
            }
            _ => {
                if let Some(text) = node.content.text() {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        builder.push_paragraph(trimmed, node.annotations.clone(), None, None);
                    }
                }
            }
        }
    }
    Ok(())
}

impl Plugin for EmailExtractor {
    fn name(&self) -> &str {
        "email-extractor"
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

impl SyncExtractor for EmailExtractor {
    fn extract_sync(&self, content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let fallback_codepage = config.email.as_ref().and_then(|e| e.msg_fallback_codepage);
        let security_limits = config.security_limits.clone().unwrap_or_default();
        let parsed = crate::extraction::email::extract_email_content(
            content,
            mime_type,
            fallback_codepage,
            &security_limits,
            config.runtime.cancel_token.as_ref(),
        )?;
        let mut doc = Self::build_extracted_document(&parsed.result, mime_type, config, &[])?;
        doc.processing_warnings.extend(parsed.warnings);
        Ok(doc)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for EmailExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        Self::extract_with_owner(content, None, mime_type, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        Self::extract_with_owner(&content, Some(content.clone()), mime_type, config).await
    }

    #[cfg(feature = "tokio-runtime")]
    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self, path, config),
        fields(
            { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
        )
    ))]
    async fn extract_path(&self, path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        #[cfg(not(target_arch = "wasm32"))]
        let parsed = {
            let owned_path = path.to_path_buf();
            let owned_mime = mime_type.to_owned();
            let owned_config = config.clone();
            let span = tracing::Span::current();
            tokio::task::spawn_blocking(move || {
                let _guard = span.entered();
                let bytes = crate::core::io::open_file_bytes(&owned_path)?;
                parse_email(&bytes, &owned_mime, &owned_config)
            })
            .await
            .map_err(crate::core::runtime::join_error)??
        };
        #[cfg(target_arch = "wasm32")]
        let parsed = {
            let bytes = crate::core::io::read_file_async(path).await?;
            parse_email(&bytes, mime_type, config)?
        };
        Self::finish_extraction(parsed, mime_type, config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["message/rfc822", "application/vnd.ms-outlook"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

fn parse_email(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<crate::extraction::email::ParsedEmailContent> {
    let fallback_codepage = config.email.as_ref().and_then(|email| email.msg_fallback_codepage);
    let security_limits = config.security_limits.clone().unwrap_or_default();
    if config.max_archive_depth > 0 {
        crate::extraction::email::extract_email_content_with_nested(
            content,
            mime_type,
            fallback_codepage,
            config.max_embedded_file_bytes,
            &security_limits,
            config.runtime.cancel_token.as_ref(),
        )
    } else {
        crate::extraction::email::extract_email_content(
            content,
            mime_type,
            fallback_codepage,
            &security_limits,
            config.runtime.cancel_token.as_ref(),
        )
    }
}

impl EmailExtractor {
    /// Parse `content`, on the blocking pool when it is large; `owner` is its shared handle,
    /// without which that hop copies it.
    async fn extract_with_owner(
        content: &[u8],
        owner: Option<bytes::Bytes>,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        tracing::debug!(format = "email", size_bytes = content.len(), "extraction starting");
        let parsed = crate::core::runtime::offload_cpu(
            content.len(),
            || {
                let content = crate::core::io::owned_or_copy(owner, content);
                let (mime_type, config) = (mime_type.to_owned(), config.clone());
                move || parse_email(&content, &mime_type, &config)
            },
            || parse_email(content, mime_type, config),
        )
        .await?;
        Self::finish_extraction(parsed, mime_type, config).await
    }

    async fn finish_extraction(
        parsed: crate::extraction::email::ParsedEmailContent,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let mut children = Vec::new();
        let mut warnings = parsed.warnings;

        // One configuration, so one budget, for all of this message's children.
        let child_config = config.child_for_container();

        if config.max_archive_depth > 0 {
            let (attachment_children, attachment_warnings) =
                extract_inlinable_attachments(&parsed.result.attachments, &child_config).await;
            children = attachment_children;
            warnings.extend(attachment_warnings);

            // An `afEmbeddedMessage` attachment is an attachment of the parent
            // message, so its recovered text is inlined into the parent exactly
            // like any other extracted attachment (heading + body, accounted
            // against the same `SecurityBudget`). This must happen *before*
            // `build_extracted_document`, which is what performs the inlining;
            // appending afterwards would leave the embedded body reachable only
            // through `doc.children` and absent from the parent's rendered
            // content (#307, #153). ~keep
            if !parsed.nested_embedded_messages.is_empty() {
                let (embedded_children, embedded_warnings) =
                    extract_nested_embedded_message_children(&parsed.nested_embedded_messages, &child_config).await;
                children.extend(embedded_children);
                warnings.extend(embedded_warnings);
            }
        }

        let mut doc = Self::build_extracted_document(&parsed.result, mime_type, config, &children)?;
        let mut children: Vec<ArchiveEntry> = children.into_iter().map(|attachment| attachment.entry).collect();

        // MIME `message/rfc822` sub-parts are a body structure, not an
        // attachment, so they stay children-only and are deliberately not
        // inlined into the parent's elements.
        if config.max_archive_depth > 0 && mime_type == "message/rfc822" {
            let (nested_children, nested_warnings) =
                extract_nested_message_children(&parsed.nested_messages, &child_config).await;
            children.extend(nested_children);
            warnings.extend(nested_warnings);
        }

        if !children.is_empty() {
            doc.children = Some(children);
        }
        doc.processing_warnings.extend(warnings);

        tracing::debug!(
            element_count = doc.elements.len(),
            format = "email",
            "extraction complete"
        );
        Ok(doc)
    }
}

fn attachment_warning(message: String) -> ProcessingWarning {
    ProcessingWarning {
        source: Cow::Borrowed("email_attachment_extraction"),
        message: Cow::Owned(message),
    }
}

/// Charge an extracted child to the output budget the siblings share. When it does not fit, the
/// returned message says why, and no further child should be extracted.
fn exceeds_child_budget(child: &ArchiveEntry, child_config: &ExtractionConfig) -> Option<String> {
    charge_child_output(child_config, child.result.content.len())
        .err()
        .map(|error| {
            format!(
                "Skipped '{}' and the remaining children: extracted output across the container exceeds the \
                 max_content_size budget ({error})",
                child.path
            )
        })
}

/// The attachment's MIME type, from its bytes, name and declared type.
fn detect_attachment_mime(
    attachment: &crate::types::EmailAttachment,
    filename: &str,
    bytes: &[u8],
    config: &ExtractionConfig,
) -> Option<String> {
    let limits = config.security_limits.clone().unwrap_or_default();
    crate::core::mime::member_mime_type(filename, bytes, attachment.mime_type.as_deref(), &limits)
}

/// Recursively extract content from email attachments.
///
/// For each attachment with binary data, detects its MIME type and dispatches
/// to the appropriate extractor. Follows the same pattern as archive extractors.
/// Errors on individual attachments are captured as warnings, never failing
/// the whole extraction.
///
/// `child_config` is the container's [`ExtractionConfig::child_for_container`].
pub(crate) async fn extract_attachment_children(
    attachments: &[crate::types::EmailAttachment],
    child_config: &ExtractionConfig,
) -> (Vec<ArchiveEntry>, Vec<ProcessingWarning>) {
    let (children, warnings) = extract_inlinable_attachments(attachments, child_config).await;
    (
        children.into_iter().map(|attachment| attachment.entry).collect(),
        warnings,
    )
}

/// Keep input positions when a container needs to associate successful children
/// with their original message. Skipped attachments do not shift these indices.
pub(crate) async fn extract_indexed_attachment_children(
    attachments: &[crate::types::EmailAttachment],
    child_config: &ExtractionConfig,
) -> (Vec<(usize, ArchiveEntry)>, Vec<ProcessingWarning>) {
    let (children, warnings) = extract_inlinable_attachments(attachments, child_config).await;
    (
        children
            .into_iter()
            .map(|child| (child.source_index, child.entry))
            .collect(),
        warnings,
    )
}

/// [`extract_attachment_children`] that keeps each attachment's document for inlining.
async fn extract_inlinable_attachments(
    attachments: &[crate::types::EmailAttachment],
    child_config: &ExtractionConfig,
) -> (Vec<Attachment>, Vec<ProcessingWarning>) {
    let mut children = Vec::new();
    let mut warnings = Vec::new();

    for (idx, attachment) in attachments.iter().enumerate() {
        if is_cancelled(child_config) {
            warnings.push(attachment_warning(
                "Extraction cancelled; remaining attachments were not processed".to_string(),
            ));
            break;
        }

        if attachment
            .mime_type
            .as_deref()
            .is_some_and(|mime_type| mime_type.eq_ignore_ascii_case("message/rfc822"))
        {
            continue;
        }

        let filename = attachment
            .filename
            .clone()
            .or_else(|| attachment.name.clone())
            .unwrap_or_else(|| format!("attachment_{}", idx));

        let bytes = match &attachment.data {
            Some(data) if !data.is_empty() => data,
            _ => {
                warnings.push(attachment_warning(format!(
                    "Skipped attachment '{}': no attachment data available",
                    filename
                )));
                continue;
            }
        };

        let Some(file_mime) = detect_attachment_mime(attachment, &filename, bytes, child_config) else {
            warnings.push(attachment_warning(format!(
                "Skipped attachment '{}': could not determine MIME type",
                filename
            )));
            continue;
        };

        if child_config
            .max_embedded_file_bytes
            .is_some_and(|cap| bytes.len() as u64 > cap)
        {
            let cap = child_config.max_embedded_file_bytes.unwrap_or(0);
            warnings.push(attachment_warning(format!(
                "Skipped attachment '{}': size {} bytes exceeds cap {} bytes",
                filename,
                bytes.len(),
                cap
            )));
            continue;
        }

        match crate::core::extractor::extract_bytes_with_source(bytes, &file_mime, child_config).await {
            Ok((result, source)) => {
                let source = inlinable_source(source, &file_mime, child_config);
                let entry = ArchiveEntry {
                    path: filename,
                    mime_type: file_mime,
                    result: Box::new(result),
                };
                if let Some(message) = exceeds_child_budget(&entry, child_config) {
                    warnings.push(attachment_warning(message));
                    break;
                }
                children.push(Attachment {
                    source_index: idx,
                    entry,
                    source,
                });
            }
            Err(e) => warnings.push(attachment_warning(format!("Failed to extract '{}': {}", filename, e))),
        }
    }

    (children, warnings)
}

/// Extract nested `message/rfc822` sub-messages as `ArchiveEntry` children.
///
/// Recursively extracts `PartType::Message` payloads retained by the initial
/// top-level EML parse via
/// `extract_bytes` with `message/rfc822` MIME type. This makes nested
/// messages available as separate children for recursive processing,
/// complementing the existing text-merging in `collect_nested_message_text`
/// / `collect_nested_message_html`.
pub(crate) async fn extract_nested_message_children(
    nested_messages: &[crate::extraction::email::NestedMessagePayload],
    child_config: &ExtractionConfig,
) -> (Vec<ArchiveEntry>, Vec<ProcessingWarning>) {
    let (children, warnings) = extract_indexed_nested_message_children(nested_messages, child_config).await;
    (children.into_iter().map(|(_, child)| child).collect(), warnings)
}

pub(crate) async fn extract_indexed_nested_message_children(
    nested_messages: &[crate::extraction::email::NestedMessagePayload],
    child_config: &ExtractionConfig,
) -> (Vec<(usize, ArchiveEntry)>, Vec<ProcessingWarning>) {
    let mut children = Vec::new();
    let mut warnings = Vec::new();

    for (nested_idx, payload) in nested_messages.iter().enumerate() {
        let filename = format!("nested_message_{nested_idx}.eml");

        if is_cancelled(child_config) {
            warnings.push(ProcessingWarning {
                source: Cow::Borrowed("nested_message_extraction"),
                message: Cow::Borrowed("Extraction cancelled; remaining nested messages were not processed"),
            });
            break;
        }

        let Some(raw_bytes) = payload.data.as_ref() else {
            let cap = child_config.max_embedded_file_bytes.unwrap_or(0);
            warnings.push(ProcessingWarning {
                source: Cow::Borrowed("nested_message_extraction"),
                message: Cow::Owned(format!(
                    "Skipped '{}': size {} bytes exceeds cap {} bytes",
                    filename, payload.size, cap
                )),
            });
            continue;
        };

        match crate::core::extractor::extract_bytes(raw_bytes, "message/rfc822", child_config).await {
            Ok(result) => {
                let child = ArchiveEntry {
                    path: filename,
                    mime_type: "message/rfc822".to_string(),
                    result: Box::new(result),
                };
                if let Some(message) = exceeds_child_budget(&child, child_config) {
                    warnings.push(ProcessingWarning {
                        source: Cow::Borrowed("nested_message_extraction"),
                        message: Cow::Owned(message),
                    });
                    break;
                }
                children.push((nested_idx, child));
            }
            Err(e) => {
                warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("nested_message_extraction"),
                    message: Cow::Owned(format!("Failed to extract '{}': {}", filename, e)),
                });
            }
        }
    }

    (children, warnings)
}

/// Recursively route `.msg`-in-`.msg` embedded messages (`afEmbeddedMessage`
/// attachments) through this same extractor, producing a real `ArchiveEntry`
/// child (subject, body, its own attachments) instead of leaving the embedded
/// message as an opaque, unextracted attachment placeholder.
///
/// The returned entries are handed to `build_extracted_document` alongside the
/// ordinary attachment children, so the embedded message's text is inlined into
/// the parent document under a level-two heading as well as being reachable as
/// a child.
///
/// `nested_embedded_messages` is the flat list `extraction::email` already
/// parsed while walking the CFB tree, bounded by the `SecurityLimits`
/// nesting-depth cap shared with every other format (see
/// `extraction::email::extract_msg_from_cfb_at`); a cap warning it raised is
/// already carried in `ParsedEmailContent::warnings`, so this function only
/// ever re-extracts messages that were actually parsed.
async fn extract_nested_embedded_message_children(
    nested_embedded_messages: &[crate::types::EmailExtractionResult],
    child_config: &ExtractionConfig,
) -> (Vec<Attachment>, Vec<ProcessingWarning>) {
    let mut children = Vec::new();
    let mut warnings = Vec::new();

    let grandchild_config = child_config.child_for_container();

    for (idx, nested) in nested_embedded_messages.iter().enumerate() {
        let filename = format!("embedded_message_{idx}.msg");

        if is_cancelled(child_config) {
            warnings.push(ProcessingWarning {
                source: Cow::Borrowed("msg_embedded_message_extraction"),
                message: Cow::Borrowed("Extraction cancelled; remaining embedded messages were not processed"),
            });
            break;
        }

        let (grandchildren, grandchild_warnings) =
            extract_inlinable_attachments(&nested.attachments, &grandchild_config).await;
        warnings.extend(grandchild_warnings);

        let mut internal_doc = match EmailExtractor::build_extracted_document(
            nested,
            "application/vnd.ms-outlook",
            child_config,
            &grandchildren,
        ) {
            Ok(doc) => doc,
            Err(e) => {
                warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("msg_embedded_message_extraction"),
                    message: Cow::Owned(format!("Failed to extract embedded message '{}': {}", filename, e)),
                });
                continue;
            }
        };
        let source = inlinable_source(Some(internal_doc.clone()), "application/vnd.ms-outlook", child_config);
        // The embedded message's own attachments are inlined into its text by
        // `build_extracted_document`; keep them addressable as structured
        // children too, exactly as a top-level message's attachments are.
        if !grandchildren.is_empty() {
            internal_doc.children = Some(grandchildren.into_iter().map(|attachment| attachment.entry).collect());
        }

        match crate::core::pipeline::run_pipeline(internal_doc, child_config).await {
            Ok(result) => {
                let entry = ArchiveEntry {
                    path: filename,
                    mime_type: "application/vnd.ms-outlook".to_string(),
                    result: Box::new(result),
                };
                if let Some(message) = exceeds_child_budget(&entry, child_config) {
                    warnings.push(ProcessingWarning {
                        source: Cow::Borrowed("msg_embedded_message_extraction"),
                        message: Cow::Owned(message),
                    });
                    break;
                }
                children.push(Attachment {
                    source_index: idx,
                    entry,
                    source,
                });
            }
            Err(e) => {
                warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("msg_embedded_message_extraction"),
                    message: Cow::Owned(format!("Failed to extract embedded message '{}': {}", filename, e)),
                });
            }
        }
    }

    (children, warnings)
}

#[cfg(test)]
mod attachment_heading_tests;
#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "office"))]
mod sniff_limit_tests {
    use super::*;
    use crate::core::mime::{DOCX_MIME_TYPE, docx_only_package_inspection_recognises};
    use crate::security::SecurityLimits;

    #[test]
    fn attachments_are_sniffed_under_the_configured_limits() {
        let bytes = docx_only_package_inspection_recognises();
        let attachment = crate::types::EmailAttachment {
            name: None,
            filename: None,
            mime_type: None,
            size: Some(bytes.len()),
            is_image: false,
            data: None,
        };
        let one_file = SecurityLimits {
            max_files_in_archive: 1,
            ..Default::default()
        };

        for (security_limits, expected) in [(None, DOCX_MIME_TYPE), (Some(one_file), "application/zip")] {
            let config = ExtractionConfig {
                security_limits,
                ..Default::default()
            };
            let detected = detect_attachment_mime(&attachment, "package.bin", &bytes, &config);

            assert_eq!(detected.as_deref(), Some(expected));
        }
    }
}

#[cfg(test)]
mod attachment_mime_tests {
    use super::*;

    #[test]
    fn should_type_a_plain_text_attachment_by_its_extension_or_declared_type() {
        let config = ExtractionConfig::default();
        let cases = [
            ("data.csv", None, "text/csv"),
            ("data", Some("text/csv"), "text/csv"),
            ("data", Some("application/pdf"), "text/plain"),
            ("notes.unknownext", None, "text/plain"),
            ("export.xls", Some("application/vnd.ms-excel"), "text/plain"),
        ];

        for (filename, declared, expected) in cases {
            let attachment = crate::types::EmailAttachment {
                name: None,
                filename: None,
                mime_type: declared.map(str::to_string),
                size: None,
                is_image: false,
                data: None,
            };
            let detected = detect_attachment_mime(&attachment, filename, b"a,b\n1,2\n", &config);

            assert_eq!(detected.as_deref(), Some(expected), "{filename} {declared:?}");
        }
    }
}
