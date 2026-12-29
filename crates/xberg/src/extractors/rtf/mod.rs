//! RTF (Rich Text Format) extractor.
//!
//! Supports: Rich Text Format (.rtf)
//!
//! This native Rust extractor provides text extraction from RTF documents with:
//! - Character encoding support (Windows-1252 for 0x80-0x9F range)
//! - Common RTF control words (paragraph breaks, tabs, bullets, quotes, dashes)
//! - Unicode escape sequences
//! - Image metadata extraction
//! - Whitespace normalization

mod embedded;
mod encoding;
mod formatting;
mod images;
mod metadata;
mod parser;
mod tables;

pub use formatting::normalize_whitespace;
pub(crate) use metadata::extract_rtf_metadata;
pub(crate) use parser::AnnotationIndex;
#[cfg(test)]
pub(crate) use parser::RANGE_VISITS;
#[cfg(test)]
pub(crate) use parser::extract_document_parts_from_rtf;
#[cfg(test)]
pub(crate) use parser::extract_text_from_rtf;

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extractors::frontmatter_utils::{set_created_date, set_modified_date};
use crate::extractors::security::{SecurityBudget, SecurityLimits};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ExtractedImage;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::Metadata;
use crate::types::metadata_keys;
use crate::types::uri::ExtractedUri;
use async_trait::async_trait;
use bytes::Bytes;
use std::borrow::Cow;

fn expand_binary_payloads<'a>(content: &'a [u8], budget: &mut SecurityBudget) -> Result<Cow<'a, [u8]>> {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let mut output: Option<Vec<u8>> = None;
    let mut copied_until = 0usize;
    let mut index = 0usize;
    while index + 4 <= content.len() {
        if &content[index..index + 4] != b"\\bin" {
            index += 1;
            continue;
        }
        let preceding_backslashes = content[..index].iter().rev().take_while(|byte| **byte == b'\\').count();
        if preceding_backslashes % 2 == 1 {
            index += 1;
            continue;
        }

        let mut cursor = index + 4;
        let digit_start = cursor;
        while cursor < content.len() && content[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor == digit_start {
            index += 1;
            continue;
        }
        let Ok(count_text) = std::str::from_utf8(&content[digit_start..cursor]) else {
            index += 1;
            continue;
        };
        let Ok(count) = count_text.parse::<usize>() else {
            index += 1;
            continue;
        };
        if content.get(cursor) == Some(&b' ') {
            cursor += 1;
        }
        let Some(payload_end) = cursor.checked_add(count).filter(|end| *end <= content.len()) else {
            index += 1;
            continue;
        };

        budget.account_text(count)?;
        let output = output.get_or_insert_with(|| Vec::with_capacity(content.len().saturating_add(count)));
        output.extend_from_slice(&content[copied_until..index]);
        output.push(b' ');
        for byte in &content[cursor..payload_end] {
            output.push(HEX[(byte >> 4) as usize]);
            output.push(HEX[(byte & 0x0f) as usize]);
        }
        copied_until = payload_end;
        index = payload_end;
    }

    Ok(match output {
        Some(mut output) => {
            output.extend_from_slice(&content[copied_until..]);
            Cow::Owned(output)
        }
        None => Cow::Borrowed(content),
    })
}

/// `ProcessingWarning::source` for every warning this extractor emits (#171).
const RTF_WARNING_SOURCE: &str = "rtf";

/// Native Rust RTF extractor.
///
/// Extracts text content, metadata, and structure from RTF documents
#[cfg_attr(alef, alef(skip))]
pub struct RtfExtractor;

impl RtfExtractor {
    /// Create a new RTF extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for RtfExtractor {
    fn default() -> Self {
        Self::new()
    }
}

type RtfDocumentParts = (
    String,
    Vec<crate::types::Table>,
    Vec<images::RtfImage>,
    Vec<parser::ParagraphMeta>,
    parser::RtfFormattingData,
);

fn footnote_key(index: usize) -> String {
    format!("rtf-footnote-{}", index + 1)
}

/// Emit a `FootnoteRef` for every pending marker that sits before byte `limit` of the text.
/// Renderers attach a reference to the block it follows, so the callers pass the start of the
/// next paragraph. ~keep
fn push_footnote_refs_before(
    builder: &mut InternalDocumentBuilder,
    anchors: &[(usize, usize)],
    next: &mut usize,
    limit: usize,
) {
    while let Some(&(offset, index)) = anchors.get(*next)
        && offset < limit
    {
        builder.push_footnote_ref(&(index + 1).to_string(), &footnote_key(index), None);
        *next += 1;
    }
}

impl RtfExtractor {
    /// Build an `InternalDocument` from RTF content.
    ///
    /// Extracts paragraphs (split on double-newlines), tables, formatting
    /// annotations, and header/footer content with appropriate content layers.
    #[cfg(test)]
    fn build_internal_document(rtf_content: &str, plain: bool) -> InternalDocument {
        Self::build_internal_document_from_parts(
            extract_document_parts_from_rtf(rtf_content, plain, true, true),
            &SecurityLimits::default(),
        )
    }

    /// [`Self::build_internal_document`] over an already parsed document, so a caller that also
    /// needs the text (metadata) parses once.
    fn build_internal_document_from_parts(parts: RtfDocumentParts, limits: &SecurityLimits) -> InternalDocument {
        use crate::types::document_structure::ContentLayer;

        let (extracted_text, tables, rtf_images, para_metas, formatting) = parts;

        let mut body = RtfBody::new(&tables, footnote_anchors(&formatting));

        for (start, end, url) in &formatting.hyperlinks {
            if !url.is_empty() {
                let label = extracted_text.get(*start..*end).map(|s| s.to_string());
                body.builder.push_uri(ExtractedUri::hyperlink(url, label));
            }
        }

        let annotation_index = AnnotationIndex::new(&formatting);
        let mut byte_offset = 0usize;
        // `split` yields one paragraph per entry of the parser's metadata, blank ones included.
        for (index, paragraph) in extracted_text.split("\n\n").enumerate() {
            let meta = para_metas.get(index).cloned().unwrap_or_default();
            body.push_paragraph_block(paragraph, meta, byte_offset, &annotation_index);
            byte_offset += paragraph.len() + 2;
        }
        let mut builder = body.finish();

        for (index, (_, note)) in formatting.footnotes.iter().enumerate() {
            builder.push_footnote_definition(note, &footnote_key(index), None);
        }

        for (i, rtf_img) in rtf_images.into_iter().enumerate() {
            builder.push_image(None, extracted_image(i, rtf_img, limits), None, None);
        }

        for header in &formatting.header_texts {
            let idx = builder.push_paragraph(header, vec![], None, None);
            builder.set_layer(idx, ContentLayer::Header);
        }
        for footer in &formatting.footer_texts {
            let idx = builder.push_paragraph(footer, vec![], None, None);
            builder.set_layer(idx, ContentLayer::Footer);
        }

        builder.build()
    }
}

/// Footnote anchors as `(byte offset, footnote index)`, in text order.
fn footnote_anchors(formatting: &parser::RtfFormattingData) -> Vec<(usize, usize)> {
    let mut anchors: Vec<(usize, usize)> = formatting
        .footnotes
        .iter()
        .enumerate()
        .filter_map(|(index, (offset, _))| offset.map(|offset| (offset, index)))
        .collect();
    anchors.sort_by_key(|&(offset, _)| offset);
    anchors
}

/// The lists currently open in the builder. `depth` counts the levels below the outermost one.
#[derive(Default)]
struct OpenList {
    open: bool,
    id: Option<u16>,
    depth: u8,
}

impl OpenList {
    fn close(&mut self, builder: &mut InternalDocumentBuilder) {
        if self.open {
            for _ in 0..=self.depth {
                builder.end_list();
            }
        }
        *self = Self::default();
    }

    /// Open, nest or unnest lists so that the next item lands at `level` of list `id`.
    fn move_to(&mut self, builder: &mut InternalDocumentBuilder, id: Option<u16>, ordered: bool, level: u8) {
        if !self.open || self.id != id {
            self.close(builder);
            for _ in 0..=level {
                builder.push_list(ordered);
            }
            self.open = true;
            self.id = id;
        } else {
            for _ in self.depth..level {
                builder.push_list(ordered);
            }
            for _ in level..self.depth {
                builder.end_list();
            }
        }
        self.depth = level;
    }
}

/// Writes the body paragraphs, keeping the tables, lists and footnote markers in step.
struct RtfBody<'a> {
    builder: InternalDocumentBuilder,
    tables: &'a [crate::types::Table],
    table_idx: usize,
    in_table_rows: bool,
    list: OpenList,
    footnote_anchors: Vec<(usize, usize)>,
    next_footnote_ref: usize,
}

impl<'a> RtfBody<'a> {
    fn new(tables: &'a [crate::types::Table], footnote_anchors: Vec<(usize, usize)>) -> Self {
        Self {
            builder: InternalDocumentBuilder::new("rtf"),
            tables,
            table_idx: 0,
            in_table_rows: false,
            list: OpenList::default(),
            footnote_anchors,
            next_footnote_ref: 0,
        }
    }

    fn push_footnote_refs_before(&mut self, limit: usize) {
        push_footnote_refs_before(
            &mut self.builder,
            &self.footnote_anchors,
            &mut self.next_footnote_ref,
            limit,
        );
    }

    fn push_next_table(&mut self) {
        if let Some(table) = self.tables.get(self.table_idx) {
            self.builder.push_table_from_cells(&table.cells, None, None);
            self.table_idx += 1;
        }
    }

    /// Write one blank-line separated block of the extracted text, starting at `byte_offset`.
    fn push_paragraph_block(
        &mut self,
        paragraph: &str,
        meta: parser::ParagraphMeta,
        byte_offset: usize,
        formatting: &AnnotationIndex<'_>,
    ) {
        if !self.in_table_rows {
            self.push_footnote_refs_before(byte_offset);
        }
        let trimmed = paragraph.trim();
        if trimmed.is_empty() {
            return;
        }

        if meta.is_table {
            self.list.close(&mut self.builder);
            self.in_table_rows = true;
            return;
        }

        if self.in_table_rows {
            self.in_table_rows = false;
            self.push_next_table();
            self.push_footnote_refs_before(byte_offset);
        }

        let trim_offset = byte_offset + (paragraph.len() - paragraph.trim_start().len());
        let annotations = formatting.annotations(trim_offset, trim_offset + trimmed.len());

        if meta.heading_level > 0 && meta.heading_level <= 6 {
            self.list.close(&mut self.builder);
            self.builder.push_heading(meta.heading_level, trimmed, None, None);
        } else if let Some(level) = meta.list_level {
            self.list.move_to(&mut self.builder, meta.list_id, meta.ordered, level);
            self.builder
                .push_list_item(trimmed, meta.ordered, annotations, None, None);
        } else {
            self.list.close(&mut self.builder);
            self.builder.push_paragraph(trimmed, annotations, None, None);
        }
    }

    /// Close what is still open and write the tables and footnote markers left over.
    fn finish(mut self) -> InternalDocumentBuilder {
        // With a table still to come, the markers past the last paragraph follow it.
        if !self.in_table_rows && self.table_idx >= self.tables.len() {
            self.push_footnote_refs_before(usize::MAX);
        }
        self.list.close(&mut self.builder);
        while self.table_idx < self.tables.len() {
            self.push_next_table();
        }
        self.push_footnote_refs_before(usize::MAX);
        self.builder
    }
}

fn extracted_image(index: usize, rtf_img: images::RtfImage, limits: &SecurityLimits) -> ExtractedImage {
    let (image_kind, kind_confidence) =
        crate::extraction::image_kind::classify_extracted(&rtf_img.data, rtf_img.format, None, None, limits);

    ExtractedImage {
        data: Bytes::from(rtf_img.data),
        format: Cow::Borrowed(rtf_img.format),
        image_index: index as u32,
        page_number: None,
        width: None,
        height: None,
        colorspace: None,
        bits_per_component: None,
        is_mask: false,
        description: Some("image".to_string()),
        ocr_result: None,
        bounding_box: None,
        source_path: None,
        image_kind: Some(image_kind),
        kind_confidence: Some(kind_confidence),
        cluster_id: None,
        caption: None,
        qr_codes: Vec::new(),
    }
}

impl Plugin for RtfExtractor {
    fn name(&self) -> &str {
        "rtf-extractor"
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

fn extract_rtf_sync(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
    child_config: &ExtractionConfig,
) -> Result<(InternalDocument, Vec<embedded::Object>)> {
    tracing::debug!(format = "rtf", size_bytes = content.len(), "extraction starting");
    let mut budget = SecurityBudget::from_config(config);
    budget.account_text(content.len())?;
    // A UTF-8 byte order mark is not part of the document. ~keep
    let content = content.strip_prefix(b"\xEF\xBB\xBF".as_slice()).unwrap_or(content);
    let normalized_content = expand_binary_payloads(content, &mut budget)?;
    let rtf_content = String::from_utf8_lossy(&normalized_content);
    let plain = true;

    let filter = config.content_filter.as_ref();
    let (parts, observer) = parser::extract_document_parts_with_objects(
        &rtf_content,
        plain,
        filter.is_none_or(|filter| filter.include_hidden_text),
        filter.is_none_or(|filter| filter.include_comments),
        embedded::Observer::new(config, child_config),
    );
    let (objects, warnings) = observer
        .map(embedded::Observer::finish)
        .transpose()?
        .unwrap_or_default();
    let mut metadata_map = extract_rtf_metadata(&rtf_content, &parts.0);

    let title = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::TITLE))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let subject = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::SUBJECT))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let authors = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::AUTHORS))
        .and_then(|v| {
            v.as_array()
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        });
    let created_by = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::CREATED_BY))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let modified_by = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::MODIFIED_BY))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let created_at = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::CREATED_AT))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let modified_at = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::MODIFIED_AT))
        .and_then(|v| v.as_str().map(|s| s.to_string()));

    let limits = config.security_limits.clone().unwrap_or_default();
    let mut doc = RtfExtractor::build_internal_document_from_parts(parts, &limits);
    doc.processing_warnings.extend(warnings);

    // `from_utf8_lossy` above already replaced every undecodable byte with U+FFFD.
    // RTF producers routinely emit raw 8-bit bytes instead of `\'hh` escapes, so this
    // is a real and common way for characters to disappear without any error (#171).
    if std::str::from_utf8(content).is_err() {
        crate::core::diagnostics::push_lossy_decode_warning(
            &mut doc.processing_warnings,
            RTF_WARNING_SOURCE,
            "RTF source",
        );
    }

    if let Some(ref filter) = config.content_filter {
        doc.apply_furniture_filter(filter);
    }

    doc.mime_type = mime_type.to_string();
    doc.metadata = Metadata {
        title,
        subject,
        authors,
        created_by,
        modified_by,
        additional: metadata_map,
        ..Default::default()
    };
    if let Some(raw) = &created_at {
        set_created_date(&mut doc.metadata, raw);
    }
    if let Some(raw) = &modified_at {
        set_modified_date(&mut doc.metadata, raw);
    }

    tracing::debug!(
        element_count = doc.elements.len(),
        format = "rtf",
        "extraction complete"
    );
    Ok((doc, objects))
}

async fn extract_rtf(
    content: &[u8],
    shared: Option<Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let child_config = config.child_for_container();
    let (doc, objects) = crate::core::runtime::offload_cpu(
        content.len(),
        || {
            let bytes = crate::core::io::owned_or_copy(shared, content);
            let mime_type = mime_type.to_owned();
            let config = config.clone();
            let child_config = child_config.clone();
            move || extract_rtf_sync(&bytes, &mime_type, &config, &child_config)
        },
        || extract_rtf_sync(content, mime_type, config, &child_config),
    )
    .await?;
    embedded::finish(doc, objects, &child_config).await
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for RtfExtractor {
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
        extract_rtf(content, None, mime_type, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_rtf(&content, Some(content.clone()), mime_type, config).await
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let child_config = config.child_for_container();
        let parse_child_config = child_config.clone();
        let config = config.clone();
        let mime_type = mime_type.to_owned();
        let path = path.to_owned();
        let span = tracing::Span::current();
        let (doc, objects) = tokio::task::spawn_blocking(move || {
            let _guard = span.entered();
            let bytes = crate::core::io::open_file_bytes(&path)?;
            extract_rtf_sync(&bytes, &mime_type, &config, &parse_child_config)
        })
        .await
        .map_err(crate::core::runtime::join_error)??;
        embedded::finish(doc, objects, &child_config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/rtf"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests;
