//! PowerPoint presentation extractor.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::diagnostics::push_warning;
use crate::extractors::frontmatter_utils::{set_created_date, set_modified_date};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::SecurityBudget;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::Metadata;
use crate::types::metadata_keys;
use crate::types::uri::ExtractedUri;
use ahash::AHashMap;
use async_trait::async_trait;
use std::borrow::Cow;
use std::path::Path;
#[cfg_attr(alef, alef(skip))]
/// PowerPoint presentation extractor.
///
/// Supports: .pptx, .pptm, .ppsx
pub struct PptxExtractor;

struct PptxMathContext<'a> {
    forms: &'a [(String, String)],
    formulas: &'a [(String, bool)],
    plain_output: bool,
}

impl Default for PptxExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl PptxExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl PptxExtractor {
    /// Build an `InternalDocument` from PPTX extracted text.
    ///
    /// Parses each archive-derived slide independently so page metadata never
    /// depends on headings or marker-like user text.
    ///
    /// Build the delimited forms of a deck's math runs, longest first.
    ///
    /// A math run reaches markdown text as `$$latex$$` (display) or `$latex$`
    /// (inline). Matching the exact strings the OMML converter produced keeps
    /// author text that merely holds a `$` out of the formula list.
    fn math_forms(formulas: &[(String, bool)]) -> Vec<(String, String)> {
        let mut forms: Vec<(String, String)> = formulas
            .iter()
            .map(|(latex, is_display)| {
                let delimiter = if *is_display { "$$" } else { "$" };
                (format!("{delimiter}{latex}{delimiter}"), latex.clone())
            })
            .collect();
        forms.sort_by_key(|form| std::cmp::Reverse(form.0.len()));
        forms
    }

    /// Pull the math spans out of one line of extracted text.
    ///
    /// Returns the line without its math and the LaTeX of every span removed, in
    /// the order the spans appeared.
    ///
    /// Plain text carries no delimiters, so there a line that is exactly one
    /// formula's LaTeX becomes that formula. This covers the equation shape a
    /// slide deck usually holds. Math mixed into a line of plain text stays in
    /// the line, because the LaTeX and the words around it are the same
    /// characters. Markdown text keeps its delimiters, so both shapes of math
    /// come out of it.
    fn split_line_math<'a>(
        line: &'a str,
        forms: &[(String, String)],
        formulas: &[(String, bool)],
        plain_output: bool,
    ) -> (Cow<'a, str>, Vec<String>) {
        if formulas.is_empty() {
            return (Cow::Borrowed(line), Vec::new());
        }
        if plain_output {
            let trimmed = line.trim();
            return match formulas.iter().find(|(latex, _)| latex.as_str() == trimmed) {
                Some((latex, _)) => (Cow::Borrowed(""), vec![latex.clone()]),
                None => (Cow::Borrowed(line), Vec::new()),
            };
        }
        if !line.contains('$') {
            return (Cow::Borrowed(line), Vec::new());
        }

        let mut rest = line;
        let mut text = String::new();
        let mut found: Vec<String> = Vec::new();
        loop {
            let earliest = forms
                .iter()
                .filter_map(|form| rest.find(form.0.as_str()).map(|pos| (pos, form)))
                .min_by_key(|(pos, _)| *pos);
            let Some((pos, form)) = earliest else {
                break;
            };
            text.push_str(&rest[..pos]);
            found.push(form.1.clone());
            rest = &rest[pos + form.0.len()..];
        }
        if found.is_empty() {
            return (Cow::Borrowed(line), Vec::new());
        }
        text.push_str(rest);

        (Cow::Owned(text.split_whitespace().collect::<Vec<_>>().join(" ")), found)
    }

    /// Emit a formula element per LaTeX string, in order.
    fn push_line_formulas(
        builder: &mut InternalDocumentBuilder,
        formulas: &[String],
        slide_num: u32,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        for latex in formulas {
            budget.account_text(latex.len())?;
            builder.push_formula(latex, Some(slide_num), None);
        }
        Ok(())
    }

    /// Add the OCR text anchor of a picture that gets no placeholder.
    ///
    /// Only the pipeline step that follows OCR of the embedded pictures turns an anchor into
    /// text, so a build without that step adds none. ~keep
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    fn push_image_ocr_text_anchor(builder: &mut InternalDocumentBuilder, image_index: u32, slide_number: u32) {
        builder.push_element(crate::types::internal::InternalElement::image_ocr_text_anchor(
            image_index,
            Some(slide_number),
        ));
    }

    #[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
    fn push_image_ocr_text_anchor(_builder: &mut InternalDocumentBuilder, _image_index: u32, _slide_number: u32) {}

    fn build_internal_document(
        slide_contents: &[crate::extraction::pptx::PptxInternalSlide],
        slide_count: u32,
        formulas: &[(String, bool)],
        plain_output: bool,
        ocr_text_anchors: bool,
        budget: &mut SecurityBudget,
    ) -> Result<InternalDocument> {
        let mut builder = InternalDocumentBuilder::new("pptx");
        let mut saw_title = false;
        let forms = Self::math_forms(formulas);
        let math_context = PptxMathContext {
            forms: &forms,
            formulas,
            plain_output,
        };

        for slide in slide_contents {
            for element in &slide.elements {
                match element {
                    crate::extraction::pptx::PptxInternalSlideElement::Table {
                        cells,
                        first_row_is_header,
                    } => {
                        Self::push_table_content(
                            &mut builder,
                            cells,
                            *first_row_is_header,
                            slide.slide_number,
                            budget,
                        )?;
                    }
                    crate::extraction::pptx::PptxInternalSlideElement::Title(title) => {
                        saw_title = true;
                        Self::push_text_element(&mut builder, title, slide.slide_number, &math_context, true, budget)?;
                    }
                    crate::extraction::pptx::PptxInternalSlideElement::Paragraph(text) => {
                        Self::push_text_element(&mut builder, text, slide.slide_number, &math_context, false, budget)?;
                    }
                    crate::extraction::pptx::PptxInternalSlideElement::Text(text) => {
                        budget.step()?;
                        Self::push_text_lines(&mut builder, text, slide.slide_number, &math_context, budget)?;
                    }
                    crate::extraction::pptx::PptxInternalSlideElement::List(lines) => {
                        Self::push_list_lines(&mut builder, lines, slide.slide_number, &math_context, budget)?;
                    }
                    crate::extraction::pptx::PptxInternalSlideElement::Image {
                        alt_text,
                        target,
                        image_index,
                    } => {
                        budget.step()?;
                        if let Some(image_index) = image_index {
                            budget.account_text(alt_text.len())?;
                            let element = crate::types::internal::InternalElement::text(
                                crate::types::internal::ElementKind::Image {
                                    image_index: *image_index,
                                },
                                alt_text,
                                0,
                            )
                            .with_page(slide.slide_number);
                            builder.push_element(element);
                        } else {
                            let placeholder = format!("![{alt_text}]({target})");
                            budget.account_text(placeholder.len())?;
                            builder.push_paragraph(&placeholder, vec![], Some(slide.slide_number), None);
                        }
                    }
                    crate::extraction::pptx::PptxInternalSlideElement::ImageOcrTextAnchor { image_index } => {
                        budget.step()?;
                        if ocr_text_anchors {
                            Self::push_image_ocr_text_anchor(&mut builder, *image_index, slide.slide_number);
                        }
                    }
                }
            }
        }

        // Preserve the legacy all-untitled output shape: it contains one Slide
        // sentinel, while titled decks do not gain new thematic-break/JSON nodes.
        if !saw_title && slide_count > 0 {
            // Slide 1 itself may be a hidden slide that was left out.
            let first = slide_contents.first().map_or(1, |slide| slide.slide_number);
            builder.push_slide(first, None, Some(first));
        }

        let mut document = builder.build();
        // Every slide of the source, not only those that parsed: a slide that failed to
        // parse has no elements but still gets its marker.
        document.page_numbers = (1..=slide_count).collect();
        Ok(document)
    }

    fn push_table_content(
        builder: &mut InternalDocumentBuilder,
        cells: &[Vec<String>],
        first_row_is_header: bool,
        slide_num: u32,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        for row in cells {
            budget.step()?;
            budget.add_cells(row.len())?;
            for cell in row {
                budget.account_text(cell.len())?;
            }
        }
        let columns = first_row_is_header.then(|| cells.first().cloned()).flatten();
        builder.push_table_from_cells_with_header(cells, first_row_is_header, columns, Some(slide_num), None);
        Ok(())
    }

    /// Emit one title placeholder or source paragraph. Process math one line
    /// at a time so the authored line breaks stay in the text element.
    fn push_text_element(
        builder: &mut InternalDocumentBuilder,
        text: &str,
        slide_num: u32,
        context: &PptxMathContext<'_>,
        heading: bool,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        let mut rendered = String::new();
        for (index, line) in text.trim().split('\n').enumerate() {
            budget.step()?;
            let (line, formulas) = Self::split_line_math(line, context.forms, context.formulas, context.plain_output);
            if !heading && !formulas.is_empty() {
                // A standalone formula must follow the preceding body lines.
                Self::push_paragraph_with_breaks(builder, &rendered, slide_num, budget)?;
                rendered.clear();
            }
            Self::push_line_formulas(builder, &formulas, slide_num, budget)?;
            if index != 0 {
                rendered.push('\n');
            }
            rendered.push_str(&line);
        }
        if !heading {
            return Self::push_paragraph_with_breaks(builder, &rendered, slide_num, budget);
        }
        let text = rendered.trim();
        if !text.is_empty() {
            budget.account_text(text.len())?;
            builder.push_heading(2, text, Some(slide_num), None);
        }
        Ok(())
    }

    fn push_paragraph_with_breaks(
        builder: &mut InternalDocumentBuilder,
        text: &str,
        slide_num: u32,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        let text = text.trim();
        if !text.is_empty() {
            budget.account_text(text.len())?;
            let index = builder.push_paragraph(text, vec![], Some(slide_num), None);
            if text.contains('\n') {
                builder.merge_attribute(index, crate::types::internal::HARD_LINE_BREAKS_ATTRIBUTE, String::new());
            }
        }
        Ok(())
    }

    /// Push each non-blank line of `text` as a paragraph, its math as formulas.
    fn push_text_lines(
        builder: &mut InternalDocumentBuilder,
        text: &str,
        slide_num: u32,
        context: &PptxMathContext<'_>,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        for line in text.lines() {
            let (line, formulas) = Self::split_line_math(line, context.forms, context.formulas, context.plain_output);
            Self::push_line_formulas(builder, &formulas, slide_num, budget)?;
            let line = line.trim();
            if !line.is_empty() {
                budget.account_text(line.len())?;
                builder.push_paragraph(line, vec![], Some(slide_num), None);
            }
        }
        Ok(())
    }

    /// Push a list shape: each run of list items of one kind is a list, and the other paragraphs stand
    /// between them.
    fn push_list_lines(
        builder: &mut InternalDocumentBuilder,
        lines: &[crate::extraction::pptx::PptxListLine],
        slide_num: u32,
        context: &PptxMathContext<'_>,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        let mut open_list: Option<bool> = None;
        for line in lines {
            budget.step()?;
            let text = line.text.trim();
            if text.is_empty() {
                continue;
            }
            let Some(ordered) = line.ordered else {
                if open_list.take().is_some() {
                    builder.end_list();
                }
                Self::push_text_lines(builder, text, slide_num, context, budget)?;
                continue;
            };
            // A line break inside an item ends the item; what follows it is a paragraph. ~keep
            let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
            let (item, formulas) = Self::split_line_math(first, context.forms, context.formulas, context.plain_output);
            Self::push_line_formulas(builder, &formulas, slide_num, budget)?;
            let item = item.trim();
            if !item.is_empty() {
                if open_list != Some(ordered) {
                    if open_list.is_some() {
                        builder.end_list();
                    }
                    builder.push_list(ordered);
                    open_list = Some(ordered);
                }
                budget.account_text(item.len())?;
                builder.push_list_item(item, ordered, vec![], Some(slide_num), None);
            }
            if !rest.trim().is_empty() {
                if open_list.take().is_some() {
                    builder.end_list();
                }
                Self::push_text_lines(builder, rest, slide_num, context, budget)?;
            }
        }
        if open_list.is_some() {
            builder.end_list();
        }
        Ok(())
    }
}

impl PptxExtractor {
    /// Build an InternalDocument from a PptxExtractionResult, mapping office
    /// metadata to standard `Metadata` struct fields.
    ///
    /// `budget` is threaded into the internal document builder to enforce
    /// hostile-input limits on the extracted content.
    ///
    /// `ocr_text_anchors` is `ExtractionConfig::runs_ocr_on_embedded_images`, the one OCR
    /// gate: a picture with no placeholder gets an anchor for its OCR text only when the
    /// pictures go to OCR. ~keep
    fn build_document_from_result(
        pptx_internal: crate::extraction::pptx::PptxInternalExtraction,
        mime_type: &str,
        extract_images: bool,
        ocr_text_anchors: bool,
        budget: &mut SecurityBudget,
    ) -> Result<InternalDocument> {
        let crate::extraction::pptx::PptxInternalExtraction {
            result: pptx_result,
            slide_contents,
            formulas,
            plain_output,
            skipped_slides,
            skipped_embeddings: _,
        } = pptx_internal;
        let mut additional: AHashMap<Cow<'static, str>, serde_json::Value> = AHashMap::new();

        let mut pptx_metadata = pptx_result.metadata;
        pptx_metadata.image_count = Some(pptx_result.image_count as u32);
        pptx_metadata.table_count = Some(pptx_result.table_count as u32);

        let office_meta = &pptx_result.office_metadata;
        let title = office_meta.get(metadata_keys::TITLE).cloned();
        let subject = office_meta.get(metadata_keys::SUBJECT).cloned();
        let created_by = office_meta.get(metadata_keys::CREATED_BY).cloned();
        let modified_by = office_meta.get(metadata_keys::MODIFIED_BY).cloned();
        let created_at = office_meta.get(metadata_keys::CREATED_AT).cloned();
        let modified_at = office_meta.get(metadata_keys::MODIFIED_AT).cloned();
        let authors = office_meta.get(metadata_keys::AUTHOR).map(|a| vec![a.clone()]);
        let keywords = office_meta.get(metadata_keys::KEYWORDS).map(|k| {
            k.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        });

        for (key, value) in &pptx_result.office_metadata {
            match key.as_str() {
                metadata_keys::TITLE
                | metadata_keys::SUBJECT
                | metadata_keys::CREATED_BY
                | metadata_keys::MODIFIED_BY
                | metadata_keys::CREATED_AT
                | metadata_keys::MODIFIED_AT
                | metadata_keys::AUTHOR
                | metadata_keys::KEYWORDS
                | metadata_keys::SLIDE_COUNT => {}
                key if crate::types::metadata_keys::is_reserved_metadata_key(key) => {}
                metadata_keys::NOTES_COUNT | metadata_keys::HIDDEN_SLIDES => {
                    let json_value = value
                        .parse::<u64>()
                        .map(|n| serde_json::Value::Number(n.into()))
                        .unwrap_or_else(|_| serde_json::json!(value));
                    additional.insert(Cow::Owned(key.clone()), json_value);
                }
                _ => {
                    additional.insert(Cow::Owned(key.clone()), serde_json::json!(value));
                }
            }
        }

        // A deck whose every slide is left out gets no page at all.
        let paged_slide_count = if skipped_slides.len() == pptx_result.slide_count {
            0
        } else {
            pptx_result.slide_count as u32
        };
        let mut doc = Self::build_internal_document(
            &slide_contents,
            paged_slide_count,
            &formulas,
            plain_output,
            ocr_text_anchors,
            budget,
        )?;
        doc.page_numbers
            .retain(|number| skipped_slides.binary_search(number).is_err());
        doc.mime_type = mime_type.to_string();

        let mut metadata = Metadata {
            title,
            subject,
            authors,
            keywords,
            created_by,
            modified_by,
            format: Some(crate::types::FormatMetadata::Pptx(pptx_metadata)),
            additional,
            ..Default::default()
        };
        if let Some(raw) = &created_at {
            set_created_date(&mut metadata, raw);
        }
        if let Some(raw) = &modified_at {
            set_modified_date(&mut metadata, raw);
        }

        if let Some(page_structure) = pptx_result.page_structure {
            metadata.pages = Some(page_structure);
        }

        doc.metadata = metadata;

        for hyperlink in pptx_result.hyperlinks {
            doc.push_uri(ExtractedUri::hyperlink(&hyperlink.url, hyperlink.label));
        }

        doc.prebuilt_pages = pptx_result.page_contents;

        doc.revisions = pptx_result.revisions;

        if extract_images {
            doc.images = pptx_result.images;
        }

        Ok(doc)
    }
}

impl Plugin for PptxExtractor {
    fn name(&self) -> &str {
        "pptx-extractor"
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

impl PptxExtractor {
    /// Shared body of `extract_content` and `extract_shared`: `owned` is the caller's buffer when it
    /// already has one, which a blocking task takes by handle instead of a copy.
    #[cfg_attr(not(feature = "tokio-runtime"), allow(unused_variables))]
    async fn extract_with_owner(
        &self,
        content: &[u8],
        owned: Option<bytes::Bytes>,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        tracing::debug!(format = "pptx", size_bytes = content.len(), "extraction starting");
        let extract_images = config.needs_image_data();
        let inject_placeholders = config
            .images
            .as_ref()
            .map(|img| img.inject_placeholders)
            .unwrap_or(true);
        let plain = matches!(config.output_format, crate::core::config::OutputFormat::Plain);
        let security_limits = config.security_limits.clone().unwrap_or_default();
        let max_pages = security_limits.max_pages;

        let mut pptx_warnings: Vec<crate::types::ProcessingWarning> = Vec::new();

        let mut pptx_internal = {
            #[cfg(feature = "tokio-runtime")]
            {
                if crate::core::batch_mode::is_batch_mode() {
                    if config
                        .runtime
                        .cancel_token
                        .as_ref()
                        .map(|t| t.is_cancelled())
                        .unwrap_or(false)
                    {
                        return Err(crate::error::XbergError::Cancelled);
                    }
                    let content_owned = crate::core::io::owned_or_copy(owned, content);
                    let options = crate::extraction::pptx::PptxExtractionOptions {
                        extract_images,
                        page_config: config.pages.clone(),
                        plain,
                        inject_placeholders,
                        security_limits: security_limits.clone(),
                        max_pages,
                        include_hidden_text: config
                            .content_filter
                            .as_ref()
                            .is_none_or(|filter| filter.include_hidden_text),
                        include_comments: config
                            .content_filter
                            .as_ref()
                            .is_none_or(|filter| filter.include_comments),
                    };
                    let cancel = config.runtime.cancel_token.clone();
                    let span = tracing::Span::current();
                    let (result, warnings) = tokio::task::spawn_blocking(move || {
                        let _guard = span.entered();
                        let mut warnings = Vec::new();
                        let result = crate::extraction::pptx::extract_pptx_from_bytes_for_document(
                            &content_owned,
                            &options,
                            &mut warnings,
                            cancel.as_ref(),
                        );
                        (result, warnings)
                    })
                    .await
                    .map_err(crate::core::runtime::join_error)?;
                    pptx_warnings = warnings;
                    result?
                } else {
                    let options = crate::extraction::pptx::PptxExtractionOptions {
                        extract_images,
                        page_config: config.pages.clone(),
                        plain,
                        inject_placeholders,
                        security_limits: security_limits.clone(),
                        max_pages,
                        include_hidden_text: config
                            .content_filter
                            .as_ref()
                            .is_none_or(|filter| filter.include_hidden_text),
                        include_comments: config
                            .content_filter
                            .as_ref()
                            .is_none_or(|filter| filter.include_comments),
                    };
                    crate::extraction::pptx::extract_pptx_from_bytes_for_document(
                        content,
                        &options,
                        &mut pptx_warnings,
                        config.runtime.cancel_token.as_ref(),
                    )?
                }
            }

            #[cfg(not(feature = "tokio-runtime"))]
            {
                let options = crate::extraction::pptx::PptxExtractionOptions {
                    extract_images,
                    page_config: config.pages.clone(),
                    plain,
                    inject_placeholders,
                    security_limits: security_limits.clone(),
                    max_pages,
                    include_hidden_text: config
                        .content_filter
                        .as_ref()
                        .is_none_or(|filter| filter.include_hidden_text),
                    include_comments: config
                        .content_filter
                        .as_ref()
                        .is_none_or(|filter| filter.include_comments),
                };
                crate::extraction::pptx::extract_pptx_from_bytes_for_document(
                    content,
                    &options,
                    &mut pptx_warnings,
                    config.runtime.cancel_token.as_ref(),
                )?
            }
        };

        let skipped_embeddings = std::mem::take(&mut pptx_internal.skipped_embeddings);
        let mut budget = SecurityBudget::from_config(config);
        let mut doc = Self::build_document_from_result(
            pptx_internal,
            mime_type,
            extract_images,
            config.runs_ocr_on_embedded_images(),
            &mut budget,
        )?;
        doc.processing_warnings.extend(pptx_warnings);

        if config.max_archive_depth > 0 {
            use crate::extraction::ooxml_embedded::{extract_ooxml_embedded_objects_excluding, has_embedded_objects};
            match skipped_embeddings {
                Some(skipped) => {
                    let (children, embed_warnings) = extract_ooxml_embedded_objects_excluding(
                        std::io::Cursor::new(content),
                        "ppt/embeddings/",
                        "pptx",
                        config,
                        &skipped,
                    )
                    .await;
                    if !children.is_empty() {
                        doc.children = Some(children);
                    }
                    doc.processing_warnings.extend(embed_warnings);
                }
                None if has_embedded_objects(std::io::Cursor::new(content), "ppt/embeddings/") => push_warning(
                    &mut doc.processing_warnings,
                    "pptx",
                    "Could not tell which embedded objects belong to hidden slides; no embedded objects \
                     were extracted"
                        .to_string(),
                ),
                None => {}
            }
        }

        tracing::debug!(
            element_count = doc.elements.len(),
            format = "pptx",
            "extraction complete"
        );
        Ok(doc)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for PptxExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        self.extract_with_owner(content, None, mime_type, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        self.extract_with_owner(&content, Some(content.clone()), mime_type, config)
            .await
    }

    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self, path, config),
        fields(
            { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
        )
    ))]
    async fn extract_path(&self, path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let path_str = path
            .to_str()
            .ok_or_else(|| crate::XbergError::validation("Invalid file path".to_string()))?;

        let extract_images = config.needs_image_data();
        let inject_placeholders = config
            .images
            .as_ref()
            .map(|img| img.inject_placeholders)
            .unwrap_or(true);
        let plain = matches!(config.output_format, crate::core::config::OutputFormat::Plain);
        let security_limits = config.security_limits.clone().unwrap_or_default();

        let options = crate::extraction::pptx::PptxExtractionOptions {
            extract_images,
            page_config: config.pages.clone(),
            plain,
            inject_placeholders,
            security_limits: security_limits.clone(),
            max_pages: security_limits.max_pages,
            include_hidden_text: config
                .content_filter
                .as_ref()
                .is_none_or(|filter| filter.include_hidden_text),
            include_comments: config
                .content_filter
                .as_ref()
                .is_none_or(|filter| filter.include_comments),
        };
        let mut pptx_warnings: Vec<crate::types::ProcessingWarning> = Vec::new();
        let pptx_internal = crate::extraction::pptx::extract_pptx_from_path_for_document(
            path_str,
            &options,
            &mut pptx_warnings,
            config.runtime.cancel_token.as_ref(),
        )?;

        let mut budget = SecurityBudget::from_config(config);
        let mut doc = Self::build_document_from_result(
            pptx_internal,
            mime_type,
            extract_images,
            config.runs_ocr_on_embedded_images(),
            &mut budget,
        )?;
        doc.processing_warnings.extend(pptx_warnings);
        Ok(doc)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
            "application/vnd.openxmlformats-officedocument.presentationml.slideshow",
            "application/vnd.openxmlformats-officedocument.presentationml.template",
            "application/vnd.ms-powerpoint.template.macroEnabled.12",
        ]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_not_copy_a_reserved_office_property() {
        let office_metadata = ["extraction_method", "xberg:internal:x", "slug"]
            .into_iter()
            .map(|key| (key.to_string(), "value".to_string()))
            .collect();
        let extraction = crate::extraction::pptx::PptxInternalExtraction {
            result: crate::types::PptxExtractionResult {
                content: String::new(),
                metadata: Default::default(),
                slide_count: 0,
                image_count: 0,
                table_count: 0,
                images: Vec::new(),
                page_structure: None,
                page_contents: None,
                hyperlinks: Vec::new(),
                office_metadata,
                revisions: None,
            },
            slide_contents: Vec::new(),
            formulas: Vec::new(),
            plain_output: false,
            skipped_slides: Vec::new(),
            skipped_embeddings: Some(Default::default()),
        };
        let mut budget = SecurityBudget::from_limits(&Default::default());

        let doc = PptxExtractor::build_document_from_result(
            extraction,
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            false,
            false,
            &mut budget,
        )
        .expect("an empty presentation builds");

        let keys: Vec<&str> = doc.metadata.additional.keys().map(|key| key.as_ref()).collect();
        assert_eq!(keys, ["slug"]);
    }

    /// Two slides, the second hidden, each with one comment.
    fn deck_with_a_hidden_commented_slide(core_xml: Option<&str>) -> Vec<u8> {
        let core = core_xml.map(|xml| ("docProps/core.xml", xml));
        deck_with_parts(["", ""], core.as_slice())
    }

    /// [`deck_with_a_hidden_commented_slide`] with more relationships on each slide and more parts.
    fn deck_with_parts(slide_relationships: [&str; 2], extra_parts: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        let mut part = |name: String, xml: String| {
            zip.start_file(name, options).expect("part");
            std::io::Write::write_all(&mut zip, xml.as_bytes()).expect("part bytes");
        };
        for (number, show, text) in [(1_usize, "", "Shown slide"), (2, r#" show="0""#, "Secret slide")] {
            part(
                format!("ppt/slides/slide{number}.xml"),
                format!(
                    r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"{show}><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
                ),
            );
            part(
                format!("ppt/slides/_rels/slide{number}.xml.rels"),
                format!(
                    r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="../comments/comment{number}.xml"/>{}</Relationships>"#,
                    slide_relationships[number - 1]
                ),
            );
            part(
                format!("ppt/comments/comment{number}.xml"),
                format!(
                    r#"<p:cmLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cm authorId="0" idx="1"><p:text>Remark {number}</p:text></p:cm></p:cmLst>"#
                ),
            );
        }
        for (name, contents) in extra_parts {
            part((*name).to_string(), (*contents).to_string());
        }
        zip.finish().expect("archive").into_inner()
    }

    async fn extract_filtered_deck(
        include_hidden_text: bool,
        include_comments: bool,
    ) -> (Vec<String>, usize, Vec<u32>) {
        let config = ExtractionConfig {
            content_filter: Some(crate::core::config::ContentFilterConfig {
                include_hidden_text,
                include_comments,
                ..Default::default()
            }),
            ..Default::default()
        };
        let document = PptxExtractor::new()
            .extract_content(
                &deck_with_a_hidden_commented_slide(None),
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                &config,
            )
            .await
            .expect("the deck extracts");
        let texts = document
            .elements
            .iter()
            .filter(|element| element.text.ends_with("slide"))
            .map(|element| element.text.clone())
            .collect();
        let comments = document.revisions.map_or(0, |revisions| revisions.len());
        (texts, comments, document.page_numbers)
    }

    #[tokio::test]
    async fn should_follow_include_hidden_text_for_hidden_slides() {
        let (texts, comments, pages) = extract_filtered_deck(true, true).await;
        assert_eq!(texts, ["Shown slide", "Secret slide"]);
        assert_eq!((comments, pages), (2, vec![1, 2]));

        let (texts, comments, pages) = extract_filtered_deck(false, true).await;
        assert_eq!(texts, ["Shown slide"]);
        assert_eq!((comments, pages), (1, vec![1]));
    }

    async fn extract_deck_bytes(bytes: &[u8], include_hidden_text: bool) -> InternalDocument {
        let config = ExtractionConfig {
            content_filter: Some(crate::core::config::ContentFilterConfig {
                include_hidden_text,
                ..Default::default()
            }),
            use_cache: false,
            ..Default::default()
        };
        PptxExtractor::new()
            .extract_content(
                bytes,
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                &config,
            )
            .await
            .expect("the deck extracts")
    }

    #[tokio::test]
    async fn should_not_name_a_hidden_slide_from_the_application_properties() {
        let app_xml = |titles: &[&str]| {
            let count = titles.len();
            let titles: String = titles
                .iter()
                .map(|title| format!("<vt:lpstr>{title}</vt:lpstr>"))
                .collect();
            format!(
                r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><HeadingPairs><vt:vector size="2" baseType="variant"><vt:variant><vt:lpstr>Slide Titles</vt:lpstr></vt:variant><vt:variant><vt:i4>{count}</vt:i4></vt:variant></vt:vector></HeadingPairs><TitlesOfParts><vt:vector size="{count}" baseType="lpstr">{titles}</vt:vector></TitlesOfParts></Properties>"#
            )
        };
        let one_per_slide: &[&str] = &["Shown title", "Secret title"];
        let unmappable: &[&str] = &["Shown title", "Secret title", "Stale title"];
        for (titles, include_hidden_text, expected) in [
            (one_per_slide, true, &["Shown title", "Secret title"][..]),
            (one_per_slide, false, &["Shown title"][..]),
            (unmappable, false, &[][..]),
        ] {
            let app = app_xml(titles);
            let bytes = deck_with_parts(["", ""], &[("docProps/app.xml", app.as_str())]);

            let metadata = extract_deck_bytes(&bytes, include_hidden_text).await.metadata;

            let Some(crate::types::FormatMetadata::Pptx(pptx)) = &metadata.format else {
                panic!("PPTX format metadata");
            };
            assert_eq!(pptx.slide_names, expected, "{titles:?} {include_hidden_text}");
            let joined = (!expected.is_empty()).then(|| expected.join(", "));
            let published = metadata.additional.get("slide_titles").and_then(|value| value.as_str());
            assert_eq!(published, joined.as_deref(), "{titles:?} {include_hidden_text}");
        }
    }

    #[tokio::test]
    async fn should_leave_out_objects_only_a_hidden_slide_embeds() {
        let relationship = |id: &str, kind: &str, target: &str| {
            format!(
                r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#
            )
        };
        let shown = [
            relationship("rId2", "package", "../embeddings/shown.txt"),
            relationship("rId3", "package", "../embeddings/shared.txt"),
        ]
        .concat();
        let hidden = [
            relationship("rId2", "package", "../embeddings/Secret.txt"),
            relationship("rId3", "package", "../embeddings/shared.txt"),
            relationship("rId4", "chart", "../charts/chart1.xml"),
        ]
        .concat();
        let chart_relationships = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#,
            relationship("rId1", "package", "../embeddings/chart-data.txt")
        );
        let bytes = deck_with_parts(
            [&shown, &hidden],
            &[
                ("ppt/charts/chart1.xml", "<chart/>"),
                ("ppt/charts/_rels/chart1.xml.rels", &chart_relationships),
                ("ppt/embeddings/shown.txt", "shown object"),
                ("ppt/embeddings/shared.txt", "shared object"),
                ("ppt/embeddings/Secret.txt", "secret object"),
                ("ppt/embeddings/chart-data.txt", "secret chart data"),
                ("ppt/embeddings/unlinked.txt", "unlinked object"),
            ],
        );

        for (include_hidden_text, expected) in [
            (
                true,
                &[
                    "Secret.txt",
                    "chart-data.txt",
                    "shared.txt",
                    "shown.txt",
                    "unlinked.txt",
                ][..],
            ),
            (false, &["shared.txt", "shown.txt", "unlinked.txt"][..]),
        ] {
            let children = extract_deck_bytes(&bytes, include_hidden_text)
                .await
                .children
                .expect("embedded objects");
            let mut paths: Vec<&str> = children.iter().map(|child| child.path.as_str()).collect();
            paths.sort_unstable();
            assert_eq!(paths, expected, "include_hidden_text={include_hidden_text}");
        }
    }

    #[tokio::test]
    async fn should_not_report_objects_only_a_hidden_slide_embeds() {
        let relationship = |target: &str| {
            format!(
                r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/package" Target="{target}"/>"#
            )
        };
        let bytes = deck_with_parts(
            [
                &relationship("../embeddings/shown.txt"),
                &relationship("../embeddings/Secret.txt"),
            ],
            &[
                ("ppt/embeddings/shown.txt", "shown object"),
                ("ppt/embeddings/Secret.txt", "a secret object over the cap"),
            ],
        );
        let config = ExtractionConfig {
            content_filter: Some(crate::core::config::ContentFilterConfig {
                include_hidden_text: false,
                ..Default::default()
            }),
            max_embedded_file_bytes: Some(16),
            use_cache: false,
            ..Default::default()
        };

        let document = PptxExtractor::new()
            .extract_content(
                &bytes,
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                &config,
            )
            .await
            .expect("the deck extracts");

        let paths: Vec<String> = document
            .children
            .unwrap_or_default()
            .into_iter()
            .map(|child| child.path)
            .collect();
        assert_eq!(paths, ["shown.txt"]);
        let warnings: Vec<&str> = document
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "pptx_embedded_objects")
            .map(|warning| warning.message.as_ref())
            .collect();
        assert_eq!(warnings, Vec::<&str>::new());
    }

    #[tokio::test]
    async fn should_follow_include_comments_for_slide_comments() {
        let (_, comments, _) = extract_filtered_deck(true, false).await;
        assert_eq!(comments, 0);
    }

    /// The dates a package states come out as RFC 3339, and text that is no date is kept apart.
    #[tokio::test]
    async fn should_publish_document_dates_as_rfc_3339_or_not_at_all() {
        for (stated, published, kept) in [
            ("2024-01-15T10:30:00", Some("2024-01-15T10:30:00Z"), None),
            ("some Tuesday", None, Some("some Tuesday")),
        ] {
            let core_xml = format!(
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dcterms="http://purl.org/dc/terms/"><dcterms:created>{stated}</dcterms:created><dcterms:modified>{stated}</dcterms:modified></cp:coreProperties>"#
            );
            let bytes = deck_with_a_hidden_commented_slide(Some(&core_xml));
            let document = PptxExtractor::new()
                .extract_content(
                    &bytes,
                    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                    &ExtractionConfig::default(),
                )
                .await
                .expect("extraction should succeed");

            let metadata = document.metadata;
            assert_eq!(metadata.created_at.as_deref(), published, "{stated}");
            assert_eq!(metadata.modified_at.as_deref(), published, "{stated}");
            for key in ["source_date", "source_modified_date"] {
                let value = metadata.additional.get(key).and_then(|value| value.as_str());
                assert_eq!(value, kept, "{stated} {key}");
            }
        }
    }

    use crate::extraction::pptx::{PptxInternalSlideElement as Element, PptxListLine};

    fn typed_slides(contents: Vec<(u32, Vec<Element>)>) -> Vec<crate::extraction::pptx::PptxInternalSlide> {
        contents
            .into_iter()
            .map(|(slide_number, elements)| crate::extraction::pptx::PptxInternalSlide { slide_number, elements })
            .collect()
    }

    fn list_item(text: &str) -> PptxListLine {
        PptxListLine {
            text: text.to_string(),
            ordered: Some(false),
        }
    }

    #[tokio::test]
    async fn should_read_slide_text_with_markdown_markers_verbatim() {
        use crate::core::config::{ExtractionConfig, OutputFormat};
        use crate::plugins::InternalDocumentExtractor;

        let slide_xml = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree>
    <p:sp><p:nvSpPr><p:cNvPr id="1" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
        <p:txBody><a:p><a:r><a:t>Title</a:t></a:r></a:p></p:txBody></p:sp>
    <p:sp><p:txBody><a:p><a:r><a:t>2019. The year we began</a:t></a:r></a:p></p:txBody></p:sp>
    <p:sp><p:txBody><a:p><a:r><a:t># of users</a:t></a:r></a:p></p:txBody></p:sp>
    <p:sp><p:txBody><a:p><a:r><a:t>|x| &lt; 1</a:t></a:r></a:p></p:txBody></p:sp>
</p:spTree></p:cSld></p:sld>"#;
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &[]);
        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let config = ExtractionConfig {
                output_format,
                ..Default::default()
            };
            let document = PptxExtractor::new()
                .extract_content(
                    &pptx,
                    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                    &config,
                )
                .await
                .expect("PPTX should extract");
            let elements: Vec<(&str, &str)> = document
                .elements
                .iter()
                .filter(|e| !e.text.is_empty())
                .map(|e| (e.kind.discriminant(), e.text.as_str()))
                .collect();
            assert_eq!(
                elements,
                [
                    ("heading", "Title"),
                    ("paragraph", "2019. The year we began"),
                    ("paragraph", "# of users"),
                    ("paragraph", "|x| < 1"),
                ]
            );
            assert!(document.tables.is_empty());
        }
    }

    #[tokio::test]
    async fn should_keep_title_and_body_line_breaks_with_their_source_paragraphs() {
        use crate::core::config::{ExtractionConfig, OutputFormat};
        use crate::plugins::InternalDocumentExtractor;

        let title = r#"<p:sp>
            <p:nvSpPr><p:cNvPr id="1" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
            <p:txBody>
                <a:p><a:r><a:t>First</a:t></a:r><a:br/><a:r><a:t>Second</a:t></a:r></a:p>
                <a:p/>
                <a:p><a:r><a:t>Third</a:t></a:r></a:p>
            </p:txBody>
        </p:sp>"#;
        let body = r#"<p:sp><p:txBody>
            <a:p><a:r><a:rPr b="1"/><a:t>Short</a:t></a:r><a:br/><a:r><a:t>body</a:t></a:r></a:p>
            <a:p><a:r><a:t>Last paragraph</a:t></a:r></a:p>
        </p:txBody></p:sp>"#;
        for title_xml in ["", title] {
            let slide_xml = format!(
                r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
                <p:cSld><p:spTree>{title_xml}{body}</p:spTree></p:cSld>
                </p:sld>"#,
            );
            let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(&slide_xml, None, &[]);
            for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
                let expected_body = if output_format == OutputFormat::Plain {
                    "Short\nbody"
                } else {
                    "**Short**\nbody"
                };
                let config = ExtractionConfig {
                    output_format,
                    pages: Some(crate::core::config::PageConfig {
                        extract_pages: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let document = PptxExtractor::new()
                    .extract_content(
                        &pptx,
                        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                        &config,
                    )
                    .await
                    .expect("PPTX should extract");
                let elements: Vec<_> = document
                    .elements
                    .iter()
                    .filter(|e| matches!(e.kind.discriminant(), "heading" | "paragraph"))
                    .map(|e| (e.kind.discriminant(), e.text.as_str()))
                    .collect();
                let mut expected = vec![("paragraph", expected_body), ("paragraph", "Last paragraph")];
                if config.output_format == OutputFormat::Markdown {
                    let markdown = crate::rendering::render_markdown(&document);
                    assert!(markdown.contains("\\\nbody"), "{markdown}");
                    let html = crate::rendering::render_html(&document);
                    assert!(html.contains("<br />\nbody"), "{html}");
                }
                if !title_xml.is_empty() {
                    expected.insert(0, ("heading", "First\nSecond\n\nThird"));
                    let page = &document.prebuilt_pages.as_ref().unwrap()[0].content;
                    if config.output_format == OutputFormat::Markdown {
                        let title = "First<br>Second<br><br>Third";
                        assert!(page.contains(&format!("# {title}\n")), "{page}");
                        let markdown = crate::rendering::render_markdown(&document);
                        assert!(markdown.contains(&format!("## {title}\n")), "{markdown}");
                    } else {
                        assert!(page.contains("First\nSecond\n\nThird\n"), "{page}");
                    }
                }
                assert_eq!(elements, expected);
            }
        }
    }

    #[tokio::test]
    async fn should_keep_body_text_on_each_side_of_display_math() {
        use crate::core::config::OutputFormat;

        let slide_xml = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
            <p:cSld><p:spTree>
                <p:sp><p:nvSpPr><p:cNvPr id="1" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
                    <p:txBody><a:p><a:r><a:t>Title</a:t></a:r></a:p></p:txBody>
                </p:sp>
                <p:sp><p:txBody><a:p>
                    <a:r><a:t>First line</a:t></a:r><a:br/>
                    <a:r><a:t>Before equation</a:t></a:r><a:br/>
                    <m:oMathPara><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></m:oMathPara>
                    <a:br/><a:r><a:t>After equation</a:t></a:r>
                </a:p></p:txBody></p:sp>
            </p:spTree></p:cSld>
        </p:sld>"#;
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &[]);
        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let config = ExtractionConfig {
                output_format,
                ..Default::default()
            };
            let document = PptxExtractor::new()
                .extract_content(
                    &pptx,
                    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                    &config,
                )
                .await
                .expect("PPTX should extract");
            let elements: Vec<_> = document
                .elements
                .iter()
                .filter(|e| matches!(e.kind.discriminant(), "heading" | "paragraph" | "formula"))
                .map(|e| (e.kind.discriminant(), e.text.as_str()))
                .collect();
            assert_eq!(
                elements,
                [
                    ("heading", "Title"),
                    ("paragraph", "First line\nBefore equation"),
                    ("formula", "x"),
                    ("paragraph", "After equation"),
                ]
            );
        }
    }

    #[test]
    fn should_keep_author_text_that_looks_like_markdown_as_paragraphs() {
        let body = "2019. The year we began\n# of users\n- not a bullet\n|x| < 1\n|y| --- n/a";
        let mut budget = SecurityBudget::with_defaults();
        let slides = typed_slides(vec![(1, vec![Element::Text(body.to_string())])]);
        for plain_output in [true, false] {
            let doc = PptxExtractor::build_internal_document(&slides, 1, &[], plain_output, false, &mut budget)
                .expect("internal PPTX document should build");
            let elements: Vec<(&str, &str)> = doc
                .elements
                .iter()
                .filter(|e| !e.text.is_empty())
                .map(|e| (e.kind.discriminant(), e.text.as_str()))
                .collect();
            assert_eq!(
                elements,
                [
                    ("paragraph", "2019. The year we began"),
                    ("paragraph", "# of users"),
                    ("paragraph", "- not a bullet"),
                    ("paragraph", "|x| < 1"),
                    ("paragraph", "|y| --- n/a"),
                ]
            );
            assert!(doc.tables.is_empty());
        }
    }

    /// REV-CB regression for GH#1687 (shares the GH#1662/GH#1686 fix): an OCR-only
    /// `ExtractionConfig` (no `images.extract_images`, no captioning, no QR codes) must
    /// still read a slide's embedded raster image bytes out of the PPTX archive, not
    /// skip it. `needs_image_data` gained the OCR disjunct that makes this true (#1662);
    /// PPTX shares that predicate with DOCX and HTML through
    /// `PptxExtractor::extract_content`'s `config.needs_image_data()` call, but until now
    /// nothing exercised that call site directly for PPTX. Before the fix, `extract_images`
    /// stayed `false` for an OCR-only config, so the slide-image loop in
    /// `extraction::pptx::extract_pptx_from_bytes_with_slide_contents` never ran at all and
    /// `doc.images` stayed empty, silently, with no warning.
    #[tokio::test]
    async fn test_pptx_ocr_only_config_reads_real_embedded_image_bytes() {
        use crate::core::config::ExtractionConfig;
        use crate::plugins::InternalDocumentExtractor;

        let payload = "PNGPAYLOAD".repeat(64);
        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
    <p:cSld><p:spTree>
        <p:pic>
            <p:nvPicPr><p:cNvPr id="2" name="Picture 1"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>
            <p:blipFill><a:blip r:embed="rId2"/></p:blipFill>
            <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1000000" cy="1000000"/></a:xfrm></p:spPr>
        </p:pic>
    </p:spTree></p:cSld>
</p:sld>"#;
        let slide_rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
    <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image1.png"/>
</Relationships>"#;

        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(
            slide_xml,
            Some(slide_rels_xml),
            &[("ppt/media/image1.png", payload.as_bytes())],
        );

        let config = ExtractionConfig {
            ocr: Some(crate::core::config::OcrConfig::default()),
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };

        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let internal_doc = extractor
            .extract_content(&pptx, mime, &config)
            .await
            .expect("a pptx with one embedded image must extract");

        assert_eq!(internal_doc.images.len(), 1, "the single picture must yield one image");
        assert_eq!(
            internal_doc.images[0].data.as_ref(),
            payload.as_bytes(),
            "an OCR-only config must still read the real embedded-image bytes, not skip the image entirely"
        );
        assert!(internal_doc.elements.iter().any(|element| {
            matches!(
                element.kind,
                crate::types::internal::ElementKind::Image { image_index: 0 }
            )
        }));
    }

    #[tokio::test]
    async fn test_image_placeholders_follow_visual_order_not_xml_order() {
        use crate::core::config::{ExtractionConfig, ImageExtractionConfig, OutputFormat};
        use crate::plugins::InternalDocumentExtractor;
        use crate::types::internal::ElementKind;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
    <p:cSld><p:spTree>
        <p:pic>
            <p:nvPicPr><p:cNvPr id="2" name="Bottom" descr="Bottom alt"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>
            <p:blipFill><a:blip r:embed="rId2"/></p:blipFill>
            <p:spPr><a:xfrm><a:off x="0" y="2000000"/><a:ext cx="1000000" cy="1000000"/></a:xfrm></p:spPr>
        </p:pic>
        <p:pic>
            <p:nvPicPr><p:cNvPr id="3" name="Top" descr="Top alt"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>
            <p:blipFill><a:blip r:embed="rId3"/></p:blipFill>
            <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1000000" cy="1000000"/></a:xfrm></p:spPr>
        </p:pic>
    </p:spTree></p:cSld>
</p:sld>"#;
        let slide_rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
    <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/bottom.png"/>
    <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/top.png"/>
</Relationships>"#;
        let bottom_bytes = b"bottom image bytes";
        let top_bytes = b"top image bytes";
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(
            slide_xml,
            Some(slide_rels_xml),
            &[("ppt/media/bottom.png", bottom_bytes), ("ppt/media/top.png", top_bytes)],
        );
        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig::default()),
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };

        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let mut document = extractor
            .extract_content(&pptx, mime, &config)
            .await
            .expect("two-image PPTX should extract");

        assert_eq!(document.images.len(), 2);
        assert_eq!(document.images[0].data.as_ref(), top_bytes);
        assert_eq!(document.images[0].description.as_deref(), Some("Top alt"));
        assert_eq!(document.images[1].data.as_ref(), bottom_bytes);
        assert_eq!(document.images[1].description.as_deref(), Some("Bottom alt"));
        let image_indices: Vec<u32> = document
            .elements
            .iter()
            .filter_map(|element| match element.kind {
                ElementKind::Image { image_index } => Some(image_index),
                _ => None,
            })
            .collect();
        assert_eq!(image_indices, vec![0, 1]);

        document.images[0].description = Some("Top caption".to_string());
        document.images[1].description = Some("Bottom caption".to_string());
        let markdown = crate::rendering::render_markdown(&document);
        let top = markdown.find("Top caption").expect("top image caption should render");
        let bottom = markdown
            .find("Bottom caption")
            .expect("bottom image caption should render");
        assert!(top < bottom, "captions must stay attached in visual order: {markdown}");
    }

    /// A slide with math: the LaTeX must reach `ExtractedDocument.formulas`, not
    /// only the text. The deck holds display math in its own shape, inline math
    /// beside text, and a `$` amount that is not math at all.
    #[tokio::test]
    async fn test_slide_math_populates_formulas() {
        use crate::core::config::ExtractionConfig;
        use crate::extraction::derive::derive_extraction_result;
        use crate::plugins::InternalDocumentExtractor;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
       xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"
       xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
    <p:cSld><p:spTree>
        <p:sp><p:txBody>
            <a:p><a:r><a:t>Budget is $5 per unit</a:t></a:r></a:p>
        </p:txBody></p:sp>
        <p:sp><p:txBody>
            <a:p>
                <mc:AlternateContent>
                    <mc:Choice Requires="a14"><a14:m>
                        <m:oMathPara><m:oMath><m:sSup>
                            <m:e><m:r><m:t>x</m:t></m:r></m:e>
                            <m:sup><m:r><m:t>2</m:t></m:r></m:sup>
                        </m:sSup></m:oMath></m:oMathPara>
                    </a14:m></mc:Choice>
                    <mc:Fallback><a:r><a:t>[equation]</a:t></a:r></mc:Fallback>
                </mc:AlternateContent>
            </a:p>
            <a:p>
                <a:r><a:t>Rate </a:t></a:r>
                <mc:AlternateContent>
                    <mc:Choice Requires="a14"><a14:m>
                        <m:oMath><m:r><m:t>a</m:t></m:r></m:oMath>
                    </a14:m></mc:Choice>
                    <mc:Fallback><a:r><a:t>[a]</a:t></a:r></mc:Fallback>
                </mc:AlternateContent>
                <a:r><a:t> per hour</a:t></a:r>
            </a:p>
        </p:txBody></p:sp>
    </p:spTree></p:cSld>
</p:sld>"#;

        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &[]);
        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(&pptx, mime, &config)
            .await
            .expect("extraction failed");
        let result = derive_extraction_result(internal_doc, false, crate::core::config::OutputFormat::Markdown);

        let latex: Vec<&str> = result.formulas.iter().map(|f| f.latex.as_str()).collect();
        assert_eq!(latex, vec!["x^{2}", "a"], "both math runs reach formulas");
        assert!(
            result.content.contains("Budget is $5 per unit"),
            "a dollar amount stays text, got: {:?}",
            result.content
        );
        assert!(
            result.content.contains("Rate per hour"),
            "the text around inline math survives, got: {:?}",
            result.content
        );
    }

    /// A deck written by a tool other than PowerPoint puts the math straight
    /// into the paragraph, with no `a14:m` wrapper and no `mc:AlternateContent`.
    #[tokio::test]
    async fn test_bare_omml_in_a_paragraph_populates_formulas() {
        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
    <p:cSld><p:spTree>
        <p:sp><p:txBody>
            <a:p>
                <m:oMathPara><m:oMath><m:sSup>
                    <m:e><m:r><m:t>y</m:t></m:r></m:e>
                    <m:sup><m:r><m:t>3</m:t></m:r></m:sup>
                </m:sSup></m:oMath></m:oMathPara>
            </a:p>
        </p:txBody></p:sp>
    </p:spTree></p:cSld>
</p:sld>"#;

        assert_eq!(slide_formulas(slide_xml).await, vec!["y^{3}"]);
    }

    /// PowerPoint writes the equation as `a14:m` in its 2010 drawing namespace,
    /// with no compatibility wrapper. A real deck extracted to nothing before.
    #[tokio::test]
    async fn test_drawing_extension_math_without_a_compatibility_wrapper() {
        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"
       xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
    <p:cSld><p:spTree>
        <p:sp><p:txBody>
            <a:p><a14:m>
                <m:oMathPara><m:oMath><m:sSup>
                    <m:e><m:r><m:t>e</m:t></m:r></m:e>
                    <m:sup><m:r><m:t>x</m:t></m:r></m:sup>
                </m:sSup></m:oMath></m:oMathPara>
            </a14:m></a:p>
        </p:txBody></p:sp>
    </p:spTree></p:cSld>
</p:sld>"#;

        assert_eq!(slide_formulas(slide_xml).await, vec!["e^{x}"]);
    }

    /// Bare inline math sits beside the words of its sentence. The equation
    /// becomes a formula and the words keep their spacing.
    #[tokio::test]
    async fn test_bare_inline_omml_leaves_the_sentence_intact() {
        use crate::core::config::ExtractionConfig;
        use crate::extraction::derive::derive_extraction_result;
        use crate::plugins::InternalDocumentExtractor;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
    <p:cSld><p:spTree>
        <p:sp><p:txBody>
            <a:p>
                <a:r><a:t>Speed </a:t></a:r>
                <m:oMath><m:r><m:t>v</m:t></m:r></m:oMath>
                <a:r><a:t> in metres</a:t></a:r>
            </a:p>
        </p:txBody></p:sp>
    </p:spTree></p:cSld>
</p:sld>"#;

        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &[]);
        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(&pptx, mime, &config)
            .await
            .expect("extraction failed");
        let result = derive_extraction_result(internal_doc, false, crate::core::config::OutputFormat::Markdown);

        let latex: Vec<&str> = result.formulas.iter().map(|f| f.latex.as_str()).collect();
        assert_eq!(latex, vec!["v"], "the inline equation becomes a formula");
        assert!(
            result.content.contains("Speed in metres"),
            "the sentence keeps one space where the equation left it, got: {:?}",
            result.content
        );
    }

    /// Extract one slide and return the LaTeX of every formula it yields.
    async fn slide_formulas(slide_xml: &str) -> Vec<String> {
        use crate::core::config::ExtractionConfig;
        use crate::extraction::derive::derive_extraction_result;
        use crate::plugins::InternalDocumentExtractor;

        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &[]);
        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(&pptx, mime, &config)
            .await
            .expect("extraction failed");
        derive_extraction_result(internal_doc, false, crate::core::config::OutputFormat::Markdown)
            .formulas
            .iter()
            .map(|f| f.latex.clone())
            .collect()
    }

    /// Plain output carries no math delimiters, so a shape that holds nothing but
    /// math is still recognized by its exact LaTeX. Math mixed into a line of text
    /// stays in that line.
    #[tokio::test]
    async fn test_standalone_slide_math_populates_formulas_in_plain_output() {
        use crate::core::config::ExtractionConfig;
        use crate::extraction::derive::derive_extraction_result;
        use crate::plugins::InternalDocumentExtractor;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
       xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"
       xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
    <p:cSld><p:spTree>
        <p:sp><p:txBody>
            <a:p><a:r><a:t>Energy of a body at rest</a:t></a:r></a:p>
        </p:txBody></p:sp>
        <p:sp><p:txBody>
            <a:p>
                <mc:AlternateContent>
                    <mc:Choice Requires="a14"><a14:m>
                        <m:oMathPara><m:oMath><m:sSup>
                            <m:e><m:r><m:t>x</m:t></m:r></m:e>
                            <m:sup><m:r><m:t>2</m:t></m:r></m:sup>
                        </m:sSup></m:oMath></m:oMathPara>
                    </a14:m></mc:Choice>
                    <mc:Fallback><a:r><a:t>[equation]</a:t></a:r></mc:Fallback>
                </mc:AlternateContent>
            </a:p>
        </p:txBody></p:sp>
    </p:spTree></p:cSld>
</p:sld>"#;

        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &[]);
        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let internal_doc = extractor
            .extract_content(&pptx, mime, &ExtractionConfig::default())
            .await
            .expect("extraction failed");
        let result = derive_extraction_result(internal_doc, false, crate::core::config::OutputFormat::Plain);

        let latex: Vec<&str> = result.formulas.iter().map(|f| f.latex.as_str()).collect();
        assert_eq!(latex, vec!["x^{2}"]);
    }

    #[test]
    fn test_split_line_math_pulls_delimited_spans() {
        let formulas = vec![("x^{2}".to_string(), true), ("a".to_string(), false)];
        let forms = PptxExtractor::math_forms(&formulas);

        let (text, found) = PptxExtractor::split_line_math("Rate $a$ per hour", &forms, &formulas, false);
        assert_eq!(text, "Rate per hour");
        assert_eq!(found, vec!["a".to_string()]);

        let (text, found) = PptxExtractor::split_line_math("$$x^{2}$$", &forms, &formulas, false);
        assert_eq!(text, "");
        assert_eq!(found, vec!["x^{2}".to_string()]);
    }

    #[test]
    fn test_split_line_math_keeps_plain_dollar_text() {
        let formulas = vec![("a".to_string(), false)];
        let forms = PptxExtractor::math_forms(&formulas);

        let (text, found) = PptxExtractor::split_line_math("Budget is $5 per unit", &forms, &formulas, false);
        assert_eq!(text, "Budget is $5 per unit");
        assert!(found.is_empty(), "author text with a dollar sign is not math");
    }

    #[test]
    fn test_split_line_math_matches_undelimited_plain_output() {
        let formulas = vec![("x^{2}".to_string(), true)];
        let forms = PptxExtractor::math_forms(&formulas);

        let (text, found) = PptxExtractor::split_line_math("x^{2}", &forms, &formulas, true);
        assert_eq!(text, "");
        assert_eq!(found, vec!["x^{2}".to_string()], "plain output carries no delimiters");
    }

    /// Markdown text keeps its delimiters, so a line that merely repeats a
    /// formula's characters is author text, not math.
    #[test]
    fn test_split_line_math_leaves_undelimited_line_in_markdown_text() {
        let formulas = vec![("n".to_string(), false)];
        let forms = PptxExtractor::math_forms(&formulas);

        let (text, found) = PptxExtractor::split_line_math("n", &forms, &formulas, false);
        assert_eq!(text, "n");
        assert!(found.is_empty());
    }

    /// Math inside a bulleted line becomes its own element, and the bullet keeps
    /// its words.
    #[test]
    fn test_build_internal_document_lifts_list_item_and_title_math() {
        use crate::types::internal::ElementKind;

        let content = vec![
            Element::Title("Growth is $$g^{2}$$".to_string()),
            Element::List(vec![list_item("Rate $r$ per year"), list_item("Plain bullet")]),
        ];
        let formulas = vec![("g^{2}".to_string(), true), ("r".to_string(), false)];
        let mut budget = SecurityBudget::with_defaults();
        let slides = typed_slides(vec![(1, content)]);
        let doc = PptxExtractor::build_internal_document(&slides, 1, &formulas, false, false, &mut budget).unwrap();

        let math: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(math, vec!["g^{2}", "r"], "title and list-item math both emit");

        let items: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::ListItem { .. }))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(items, vec!["Rate per year", "Plain bullet"]);

        let headings: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Heading { .. }))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(headings, vec!["Growth is"], "the heading keeps its words");
    }

    #[test]
    fn test_build_internal_document_keeps_image_placeholder_linked_to_extracted_image() {
        use crate::types::internal::ElementKind;

        let slide_contents = vec![crate::extraction::pptx::PptxInternalSlide {
            slide_number: 1,
            elements: vec![
                Element::Text("Text before.".to_string()),
                crate::extraction::pptx::PptxInternalSlideElement::Image {
                    alt_text: "chart.png".to_string(),
                    target: "../media/image1.png".to_string(),
                    image_index: Some(0),
                },
            ],
        }];
        let mut budget = SecurityBudget::with_defaults();

        let mut document = PptxExtractor::build_internal_document(&slide_contents, 1, &[], false, false, &mut budget)
            .expect("internal PPTX document should build");

        let image = document
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::Image { .. }))
            .expect("PPTX placeholder should become an image element");
        assert_eq!(image.text, "chart.png");
        assert!(matches!(image.kind, ElementKind::Image { image_index: 0 }));
        assert!(
            !document
                .elements
                .iter()
                .any(|element| { matches!(element.kind, ElementKind::Paragraph) && element.text.starts_with("![") })
        );

        document.images.push(crate::types::ExtractedImage {
            format: Cow::Borrowed("png"),
            description: Some("chart.png".to_string()),
            ..Default::default()
        });
        assert!(crate::rendering::render_markdown(&document).contains("![chart.png](image_0.bin)"));

        document.images[0].description = Some("Quarterly revenue chart".to_string());
        assert!(crate::rendering::render_markdown(&document).contains("![Quarterly revenue chart](image_0.bin)"));
    }

    #[tokio::test]
    async fn test_authored_markdown_cannot_consume_a_structural_image() {
        use crate::core::config::{ExtractionConfig, ImageExtractionConfig, OutputFormat};
        use crate::plugins::InternalDocumentExtractor;
        use crate::types::internal::ElementKind;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
    <p:cSld><p:spTree>
        <p:sp>
            <p:nvSpPr><p:cNvPr id="1" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
            <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1000000" cy="1000000"/></a:xfrm></p:spPr>
            <p:txBody><a:p><a:r><a:t>Title</a:t></a:r></a:p></p:txBody>
        </p:sp>
        <p:sp><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1000000" cy="1000000"/></a:xfrm></p:spPr>
            <p:txBody><a:p><a:r><a:t>![forged](../media/image1.png)</a:t></a:r></a:p></p:txBody>
        </p:sp>
        <p:pic>
            <p:nvPicPr><p:cNvPr id="2" name="Picture" descr="real"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>
            <p:blipFill><a:blip r:embed="rId2"/></p:blipFill>
            <p:spPr><a:xfrm><a:off x="0" y="2000000"/><a:ext cx="1000000" cy="1000000"/></a:xfrm></p:spPr>
        </p:pic>
    </p:spTree></p:cSld>
</p:sld>"#;
        let slide_rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
    <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image1.png"/>
</Relationships>"#;
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(
            slide_xml,
            Some(slide_rels_xml),
            &[("ppt/media/image1.png", b"image bytes")],
        );
        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig::default()),
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let document = PptxExtractor::new()
            .extract_content(
                &pptx,
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                &config,
            )
            .await
            .expect("PPTX should extract");

        assert!(document.elements.iter().any(|element| {
            matches!(element.kind, ElementKind::Paragraph) && element.text == "![forged](../media/image1.png)"
        }));
        let images: Vec<_> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Image { .. }))
            .collect();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].text, "real");
        assert!(matches!(images[0].kind, ElementKind::Image { image_index: 0 }));
    }

    #[tokio::test]
    async fn test_structural_image_alt_text_may_contain_markdown_delimiters() {
        use crate::core::config::{ExtractionConfig, ImageExtractionConfig, OutputFormat};
        use crate::plugins::InternalDocumentExtractor;
        use crate::types::internal::ElementKind;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
    <p:cSld><p:spTree><p:pic>
        <p:nvPicPr><p:cNvPr id="2" name="Picture" descr="sales ](2026"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>
        <p:blipFill><a:blip r:embed="rId2"/></p:blipFill>
        <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1000000" cy="1000000"/></a:xfrm></p:spPr>
    </p:pic></p:spTree></p:cSld>
</p:sld>"#;
        let slide_rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
    <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image1.png"/>
</Relationships>"#;
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(
            slide_xml,
            Some(slide_rels_xml),
            &[("ppt/media/image1.png", b"image bytes")],
        );
        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig::default()),
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let document = PptxExtractor::new()
            .extract_content(
                &pptx,
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                &config,
            )
            .await
            .expect("PPTX should extract");

        let image = document
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::Image { .. }))
            .expect("structural image should not depend on parsing its rendered markdown");
        assert_eq!(image.text, "sales ](2026");
        assert!(matches!(image.kind, ElementKind::Image { image_index: 0 }));
    }

    #[test]
    fn test_pptx_extractor_plugin_interface() {
        let extractor = PptxExtractor::new();
        assert_eq!(extractor.name(), "pptx-extractor");
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[test]
    fn test_pptx_extractor_supported_mime_types() {
        let extractor = PptxExtractor::new();
        let mime_types = extractor.supported_mime_types();
        assert_eq!(mime_types.len(), 5);
        assert!(mime_types.contains(&"application/vnd.openxmlformats-officedocument.presentationml.presentation"));
    }

    #[test]
    fn test_archive_slide_contents_set_table_list_heading_and_paragraph_pages() {
        use crate::types::internal::ElementKind;

        let slide_contents = vec![
            (
                1,
                vec![
                    Element::Title("Titled slide".to_string()),
                    Element::Text("Introduction".to_string()),
                ],
            ),
            (
                2,
                vec![Element::Text(
                    concat!(
                        "This untitled slide has a paragraph long enough not to be inferred as a title. ",
                        "It deliberately contains more than one hundred characters in total."
                    )
                    .to_string(),
                )],
            ),
            (
                3,
                vec![
                    Element::Table {
                        cells: vec![
                            vec!["Name".to_string(), "Value".to_string()],
                            vec!["answer".to_string(), "42".to_string()],
                        ],
                        first_row_is_header: true,
                    },
                    Element::List(vec![list_item("final item")]),
                ],
            ),
        ];
        let mut budget = SecurityBudget::with_defaults();

        let slide_contents = typed_slides(slide_contents);
        let document = PptxExtractor::build_internal_document(&slide_contents, 3, &[], false, false, &mut budget)
            .expect("internal PPTX document should build");

        assert_eq!(document.tables.len(), 1);
        assert_eq!(document.tables[0].page_number, 3);

        let list_item = document
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::ListItem { .. }))
            .expect("list item should be present");
        assert_eq!(list_item.page, Some(3));

        let heading = document
            .elements
            .iter()
            .find(|element| matches!(element.kind, ElementKind::Heading { .. }))
            .expect("heading should be present");
        assert_eq!(heading.page, Some(1));

        let second_slide_paragraph = document
            .elements
            .iter()
            .find(|element| element.text.starts_with("This untitled slide"))
            .expect("second-slide paragraph should be present");
        assert_eq!(second_slide_paragraph.page, Some(2));
    }

    #[test]
    fn test_marker_like_slide_text_cannot_change_later_page_numbers() {
        let slide_contents = vec![
            (1, vec![Element::Text("First slide".to_string())]),
            (
                2,
                vec![
                    Element::Text("<!-- Slide number: 99 -->".to_string()),
                    Element::Table {
                        cells: vec![vec!["Name".to_string(), "Value".to_string()]],
                        first_row_is_header: false,
                    },
                ],
            ),
        ];
        let mut budget = SecurityBudget::with_defaults();

        let slide_contents = typed_slides(slide_contents);
        let document = PptxExtractor::build_internal_document(&slide_contents, 2, &[], false, false, &mut budget)
            .expect("marker-like user text should remain ordinary slide content");

        assert_eq!(document.tables.len(), 1);
        assert_eq!(document.tables[0].page_number, 2);
        assert!(document.elements.iter().any(|element| {
            matches!(element.kind, crate::types::internal::ElementKind::Paragraph)
                && element.text == "<!-- Slide number: 99 -->"
                && element.page == Some(2)
        }));
    }

    #[tokio::test]
    async fn test_untitled_slide_with_table_gets_archive_derived_page_numbers() {
        use crate::plugins::InternalDocumentExtractor;
        use crate::types::internal::ElementKind;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
    <p:cSld><p:spTree>
        <p:sp><p:txBody><a:p><a:r><a:t>This untitled slide contains a deliberately long paragraph so the extractor cannot mistake it for a title while assigning page metadata.</a:t></a:r></a:p></p:txBody></p:sp>
        <p:graphicFrame>
            <a:graphic>
                <a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table">
                    <a:tbl>
                        <a:tr>
                            <a:tc><a:txBody><a:p><a:r><a:t>Name</a:t></a:r></a:p></a:txBody></a:tc>
                            <a:tc><a:txBody><a:p><a:r><a:t>Value</a:t></a:r></a:p></a:txBody></a:tc>
                        </a:tr>
                        <a:tr>
                            <a:tc><a:txBody><a:p><a:r><a:t>answer</a:t></a:r></a:p></a:txBody></a:tc>
                            <a:tc><a:txBody><a:p><a:r><a:t>42</a:t></a:r></a:p></a:txBody></a:tc>
                        </a:tr>
                    </a:tbl>
                </a:graphicData>
            </a:graphic>
        </p:graphicFrame>
    </p:spTree></p:cSld>
</p:sld>"#;
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &[]);
        let extractor = PptxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";

        let document = extractor
            .extract_content(&pptx, mime, &config)
            .await
            .expect("real PPTX extraction should succeed");

        assert_eq!(document.tables.len(), 1);
        assert_eq!(document.tables[0].page_number, 1);
        assert!(document.elements.iter().any(|element| {
            matches!(element.kind, ElementKind::Paragraph)
                && element.text.starts_with("This untitled slide")
                && element.page == Some(1)
        }));
        assert!(
            document
                .elements
                .iter()
                .any(|element| { matches!(element.kind, ElementKind::Slide { number: 1 }) && element.page == Some(1) })
        );
    }

    #[tokio::test]
    async fn tbl_pr_first_row_declares_the_header_row() {
        use crate::plugins::InternalDocumentExtractor;

        let table = |tbl_pr: &str, rows: [[&str; 2]; 2]| {
            let rows: String = rows
                .iter()
                .map(|row| {
                    let cells: String = row
                        .iter()
                        .map(|cell| {
                            format!("<a:tc><a:txBody><a:p><a:r><a:t>{cell}</a:t></a:r></a:p></a:txBody></a:tc>")
                        })
                        .collect();
                    format!("<a:tr>{cells}</a:tr>")
                })
                .collect();
            format!(
                r#"<p:graphicFrame><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl>{tbl_pr}{rows}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#
            )
        };
        let slide_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
    <p:cSld><p:spTree>{}{}{}{}</p:spTree></p:cSld>
</p:sld>"#,
            table(
                r#"<a:tblPr firstRow="1" bandRow="1"/>"#,
                [["Name", "Ort"], ["Anna", "Bonn"]]
            ),
            table(r#"<a:tblPr bandRow="1"/>"#, [["Ben", "Kiel"], ["Cleo", "Jena"]]),
            table(r#"<a:tblPr firstRow="0"/>"#, [["Dora", "Ulm"], ["Emil", "Hof"]]),
            table(r#"<a:tblPr firstRow="false"/>"#, [["Finn", "Gera"], ["Gina", "Bad"]]),
        );
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(&slide_xml, None, &[]);
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let document = PptxExtractor::new()
            .extract_content(&pptx, mime, &config)
            .await
            .expect("real PPTX extraction should succeed");
        let result = crate::extraction::derive::derive_extraction_result(
            document,
            true,
            crate::core::config::OutputFormat::Plain,
        );

        assert_eq!(
            result
                .tables
                .iter()
                .map(|table| table.columns.clone())
                .collect::<Vec<_>>(),
            [Some(vec!["Name".to_string(), "Ort".to_string()]), None, None, None]
        );
        assert_eq!(
            result.tables.iter().map(|table| table.has_header).collect::<Vec<_>>(),
            [true, false, false, false]
        );
        let header_flags: Vec<Vec<bool>> = result
            .document
            .expect("document structure")
            .nodes
            .into_iter()
            .filter_map(|node| match node.content {
                crate::types::NodeContent::Table { grid } => {
                    Some(grid.cells.iter().map(|cell| cell.is_header).collect())
                }
                _ => None,
            })
            .collect();
        let headerless = vec![false; 4];
        assert_eq!(
            header_flags,
            [
                vec![true, true, false, false],
                headerless.clone(),
                headerless.clone(),
                headerless
            ]
        );
    }

    /// Full round-trip through PptxExtractor::extract_bytes → derive_extraction_result →
    /// ExtractedDocument.pages, asserting that speaker_notes and section_name are present.
    #[tokio::test]
    async fn test_extract_bytes_populates_speaker_notes_and_section_name() {
        use crate::core::config::{ExtractionConfig, PageConfig};
        use crate::extraction::derive::derive_extraction_result;
        use crate::plugins::InternalDocumentExtractor;

        let pptx = crate::extraction::pptx::tests::create_pptx_with_sections_and_notes(
            &[
                ("Title", Some("Intro notes.")),
                ("Body", Some("Body notes.")),
                ("End", None),
            ],
            &[("Chapter 1", &[1, 2]), ("Chapter 2", &[3])],
        );

        let extractor = PptxExtractor::new();
        let config = ExtractionConfig {
            pages: Some(PageConfig::default()),
            ..Default::default()
        };
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let internal_doc = extractor
            .extract_content(&pptx, mime, &config)
            .await
            .expect("extraction failed");
        let result = derive_extraction_result(internal_doc, true, crate::core::config::OutputFormat::Plain);

        assert!(
            !result.content.contains("<!-- Slide number:"),
            "internal slide markers must not leak into rendered output"
        );
        let pages = &result.pages;
        assert_eq!(pages.len(), 3);

        assert_eq!(pages[0].speaker_notes.as_deref(), Some("Intro notes."));
        assert_eq!(pages[0].section_name.as_deref(), Some("Chapter 1"));

        assert_eq!(pages[1].speaker_notes.as_deref(), Some("Body notes."));
        assert_eq!(pages[1].section_name.as_deref(), Some("Chapter 1"));

        assert!(pages[2].speaker_notes.is_none());
        assert_eq!(pages[2].section_name.as_deref(), Some("Chapter 2"));
    }

    /// Speaker notes belong to `pages[].speaker_notes`; plain content must leave them out
    /// exactly as markdown content does.
    #[tokio::test]
    async fn test_plain_content_leaves_out_speaker_notes_like_markdown() {
        use crate::core::config::{ExtractionConfig, OutputFormat, PageConfig};
        use crate::extraction::derive::derive_extraction_result;
        use crate::plugins::InternalDocumentExtractor;

        let pptx = crate::extraction::pptx::tests::create_pptx_with_sections_and_notes(
            &[("Title", Some("Intro notes."))],
            &[("Chapter 1", &[1])],
        );
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";

        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let config = ExtractionConfig {
                pages: Some(PageConfig::default()),
                output_format: output_format.clone(),
                ..Default::default()
            };
            let internal_doc = PptxExtractor::new()
                .extract_content(&pptx, mime, &config)
                .await
                .expect("extraction failed");
            let result = derive_extraction_result(internal_doc, true, output_format);

            assert!(!result.content.contains("Intro notes."), "{:?}", result.content);
            assert!(!result.content.contains("Notes:"), "{:?}", result.content);
            let pages = &result.pages;
            assert_eq!(pages[0].speaker_notes.as_deref(), Some("Intro notes."));
        }
    }

    /// Slide text that begins with "Notes:" is authored content, not speaker notes.
    #[test]
    fn test_build_internal_document_keeps_authored_text_starting_with_notes() {
        let content = "Notes:\nBring the signed forms.\n\n### Notes: on scope";
        for plain_output in [true, false] {
            let mut budget = SecurityBudget::with_defaults();
            let slides = typed_slides(vec![(1, vec![Element::Text(content.to_string())])]);
            let doc =
                PptxExtractor::build_internal_document(&slides, 1, &[], plain_output, false, &mut budget).unwrap();
            let texts: Vec<&str> = doc.elements.iter().map(|e| e.text.as_str()).collect();
            assert!(texts.contains(&"Notes:"), "plain_output={plain_output}: {texts:?}");
            assert!(
                texts.contains(&"Bring the signed forms."),
                "plain_output={plain_output}: {texts:?}"
            );
            assert!(
                texts.iter().any(|t| t.contains("Notes: on scope")),
                "plain_output={plain_output}: {texts:?}"
            );
        }
    }

    /// GH#639: PPTX had no top-level archive entry-count check at all, so this fails
    /// against the unfixed code regardless of the configured limit (it never raises).
    #[tokio::test]
    async fn test_pptx_extract_content_honours_configured_archive_entry_limit() {
        use crate::core::config::ExtractionConfig;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
    <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Hello</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        let extra_parts: Vec<(String, Vec<u8>)> = (0..5)
            .map(|i| (format!("ppt/extra_{}.xml", i), b"<x/>".to_vec()))
            .collect();
        let extra_refs: Vec<(&str, &[u8])> = extra_parts.iter().map(|(p, d)| (p.as_str(), d.as_slice())).collect();
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &extra_refs);

        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_files_in_archive: 3,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor.extract_content(&pptx, mime, &config).await;
        assert!(
            result.is_err(),
            "an archive with more entries than the configured max_files_in_archive must be rejected"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains('3'),
            "error should mention the configured limit (3), got: {}",
            err_msg
        );
    }

    /// Sibling of the rejection test above: the same archive shape, but under a
    /// configured limit that comfortably fits it, must still extract successfully.
    #[tokio::test]
    async fn test_pptx_extract_content_succeeds_under_configured_archive_entry_limit() {
        use crate::core::config::ExtractionConfig;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
    <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Hello</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        let extra_parts: Vec<(String, Vec<u8>)> = (0..5)
            .map(|i| (format!("ppt/extra_{}.xml", i), b"<x/>".to_vec()))
            .collect();
        let extra_refs: Vec<(&str, &[u8])> = extra_parts.iter().map(|(p, d)| (p.as_str(), d.as_slice())).collect();
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &extra_refs);

        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_files_in_archive: 50,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor.extract_content(&pptx, mime, &config).await;
        assert!(
            result.is_ok(),
            "an archive within the configured max_files_in_archive must extract successfully: {:?}",
            result.err()
        );
    }

    /// A normal presentation with no `security_limits` override must still extract
    /// successfully under the default `SecurityLimits::max_files_in_archive`.
    #[tokio::test]
    async fn test_pptx_extract_content_succeeds_under_default_archive_entry_limit() {
        use crate::core::config::ExtractionConfig;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
    <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Default</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &[]);

        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig::default();

        let result = extractor.extract_content(&pptx, mime, &config).await;
        assert!(
            result.is_ok(),
            "a normal presentation must extract under the default archive entry limit: {:?}",
            result.err()
        );
    }

    /// GH#3416: a chart drawing of a few MiB deflating past the default ratio, in a
    /// presentation far too small to exhaust memory, must not reject the presentation.
    #[tokio::test]
    async fn test_pptx_extract_content_accepts_highly_compressible_media_below_ratio_floor() {
        use crate::core::config::ExtractionConfig;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
    <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Chart slide</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        let drawing = vec![b'A'; 2 * 1024 * 1024];
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(
            slide_xml,
            None,
            &[("ppt/media/image1.emf", &drawing)],
        );

        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let result = PptxExtractor::new()
            .extract_content(&pptx, mime, &ExtractionConfig::default())
            .await;
        let document = result.expect("a 2 MiB media member must not reject the presentation");
        assert!(
            document.content().contains("Chart slide"),
            "slide text must survive, got: {:?}",
            document.content()
        );
    }

    /// Gap: PPTX had `check_entry_count` (file count only) but no `ZipBombValidator`
    /// at all, so nothing ever checked aggregate declared uncompressed size or
    /// compression ratio -- unlike ODT/ODP (see `extractors::odt`/`extractors::odp`).
    /// Against unfixed code this test fails: `PptxContainer::open`/`from_bytes` never
    /// call `ZipBombValidator::validate`, so a highly compressible member sails
    /// through regardless of `max_compression_ratio`, and `extract_content` returns
    /// `Ok`.
    #[tokio::test]
    async fn test_pptx_extract_content_rejects_high_compression_ratio_archive() {
        use crate::core::config::ExtractionConfig;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
    <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Hello</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        // 32 MiB of a single repeated byte, deflated: the smallest member the ratio
        // cap applies to (GH#3416), compressed far past the lowered limit.
        let bomb_payload = vec![0u8; 32 * 1024 * 1024];
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(
            slide_xml,
            None,
            &[("ppt/media/bomb.bin", &bomb_payload)],
        );

        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_compression_ratio: 5,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor.extract_content(&pptx, mime, &config).await;
        let err = result.expect_err("a highly compressible member must be rejected under a low ratio limit");
        assert!(
            matches!(err, crate::error::XbergError::Security { .. }),
            "expected XbergError::Security, got: {err:?}"
        );
        assert!(
            err.to_string().to_lowercase().contains("ratio") || err.to_string().contains("ZIP bomb"),
            "error should name the ratio violation, got: {err}"
        );
    }

    /// Sibling of the ratio test above, bounding aggregate declared uncompressed
    /// size instead. Against unfixed code this also fails (no `max_archive_size`
    /// check existed for PPTX at all).
    #[tokio::test]
    async fn test_pptx_extract_content_rejects_archive_exceeding_max_size() {
        use crate::core::config::ExtractionConfig;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
    <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Hello</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        // Incompressible-ish payload (pseudo-random via a simple LCG) so the entry's
        // declared uncompressed size is what trips the limit, not the ratio check.
        let mut state: u32 = 0x1234_5678;
        let payload: Vec<u8> = (0..8192)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            })
            .collect();
        let extra_parts: [(&str, &[u8]); 1] = [("ppt/media/big.bin", &payload)];
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &extra_parts);

        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_archive_size: 1024,
                max_compression_ratio: usize::MAX,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor.extract_content(&pptx, mime, &config).await;
        let err = result.expect_err("an archive declaring more bytes than max_archive_size must be rejected");
        assert!(
            matches!(err, crate::error::XbergError::Security { .. }),
            "expected XbergError::Security, got: {err:?}"
        );
    }

    /// Positive control for both tests above: a validator that rejects everything
    /// would pass the negative tests too, so this proves an ordinary presentation's
    /// exact text still extracts under the default `SecurityLimits`.
    #[tokio::test]
    async fn test_pptx_extract_content_positive_control_exact_text_under_default_limits() {
        use crate::core::config::ExtractionConfig;
        use crate::extraction::derive::derive_extraction_result;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
    <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>The quick brown fox jumps over the lazy dog.</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &[]);

        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig::default();

        let internal_doc = extractor
            .extract_content(&pptx, mime, &config)
            .await
            .expect("an ordinary presentation must extract under the default security limits");
        let result = derive_extraction_result(internal_doc, false, config.output_format);
        assert!(
            result.content.contains("The quick brown fox jumps over the lazy dog."),
            "extracted text must contain the source run's exact text, got: {:?}",
            result.content
        );
    }

    /// #1451: `max_pages` must reject a presentation once its slide count is known,
    /// before any per-slide work (text rendering, chart/diagram resolution) begins.
    /// Against unfixed code `PptxExtractionOptions` has no `max_pages` field, so this
    /// fails to compile; once the field exists but nothing reads it,
    /// `extract_content` would return `Ok` with 3 slides instead of the expected
    /// `SecurityError::TooManyPages`.
    #[tokio::test]
    async fn test_pptx_extract_content_rejects_presentation_exceeding_max_pages() {
        use crate::core::config::ExtractionConfig;

        let pptx = crate::extraction::pptx::tests::create_test_pptx_bytes(vec!["Slide 1", "Slide 2", "Slide 3"]);
        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_pages: Some(2),
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor.extract_content(&pptx, mime, &config).await;
        let error = result.expect_err("a presentation with more slides than max_pages must be rejected");
        let message = error.to_string();
        assert!(
            message.contains("too many pages") || message.contains("max_pages"),
            "error must name the limit that was hit: {message}"
        );
    }

    /// A presentation exactly at the configured `max_pages` ceiling must extract in
    /// full -- a limit that rejects the boundary case too is not the fix #1451 asked
    /// for.
    #[tokio::test]
    async fn test_pptx_extract_content_succeeds_when_slide_count_is_at_max_pages() {
        use crate::core::config::ExtractionConfig;

        let pptx = crate::extraction::pptx::tests::create_test_pptx_bytes(vec!["Slide 1", "Slide 2", "Slide 3"]);
        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_pages: Some(3),
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor.extract_content(&pptx, mime, &config).await;
        let doc = result.expect("a presentation exactly at max_pages must extract fully, not be rejected");
        assert!(
            !doc.elements.is_empty(),
            "extraction at the boundary must still produce content, not an empty truncated result"
        );
    }

    /// The default `SecurityLimits` (no override) must extract a multi-slide
    /// presentation exactly as before #1451: `max_pages` defaulting to anything
    /// other than `None` (unlimited) would silently start rejecting existing
    /// callers' presentations.
    #[tokio::test]
    async fn test_pptx_extract_content_succeeds_with_default_max_pages() {
        use crate::core::config::ExtractionConfig;

        let pptx = crate::extraction::pptx::tests::create_test_pptx_bytes(vec!["Slide 1", "Slide 2", "Slide 3"]);
        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig::default();

        let result = extractor.extract_content(&pptx, mime, &config).await;
        assert!(
            result.is_ok(),
            "default security limits must not reject a normal multi-slide presentation: {:?}",
            result.err()
        );
    }

    /// With no `security_limits` override the container must still enforce the default
    /// `SecurityLimits::max_files_in_archive`: "unset" means the default ceiling, not "no
    /// ceiling". One entry past that default must be rejected.
    #[tokio::test]
    async fn test_pptx_extract_content_rejects_archive_over_default_entry_limit() {
        use crate::core::config::ExtractionConfig;

        let default_limit = crate::security::SecurityLimits::default().max_files_in_archive;
        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
    <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Hello</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        // The builder adds its own fixed parts, so this alone already exceeds the ceiling.
        let extra_parts: Vec<(String, Vec<u8>)> = (0..=default_limit)
            .map(|i| (format!("ppt/extra_{}.xml", i), b"<x/>".to_vec()))
            .collect();
        let extra_refs: Vec<(&str, &[u8])> = extra_parts.iter().map(|(p, d)| (p.as_str(), d.as_slice())).collect();
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(slide_xml, None, &extra_refs);

        let extractor = PptxExtractor::new();
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let config = ExtractionConfig::default();
        assert!(
            config.security_limits.is_none(),
            "this test must exercise the unset fallback, not an explicit limit"
        );

        let result = extractor.extract_content(&pptx, mime, &config).await;
        assert!(
            result.is_err(),
            "an archive over the default max_files_in_archive must be rejected when no limit is configured"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains(&default_limit.to_string()),
            "error should mention the default limit ({default_limit}), got: {err_msg}"
        );
    }

    /// A picture with no placeholder keeps an anchor for its OCR text, and only when the
    /// embedded pictures go to OCR.
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    #[tokio::test]
    async fn test_plain_picture_gets_an_ocr_text_anchor_only_when_embedded_image_ocr_runs() {
        use crate::core::config::{ExtractionConfig, ImageExtractionConfig, OcrConfig, OutputFormat};
        use crate::plugins::InternalDocumentExtractor;

        let slide_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
    <p:cSld><p:spTree>
        <p:sp><p:txBody><a:p><a:r><a:t>Stock list</a:t></a:r></a:p></p:txBody></p:sp>
        <p:pic>
            <p:nvPicPr><p:cNvPr id="2" name="Picture 1"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>
            <p:blipFill><a:blip r:embed="rId2"/></p:blipFill>
            <p:spPr><a:xfrm><a:off x="0" y="2000000"/><a:ext cx="1000000" cy="1000000"/></a:xfrm></p:spPr>
        </p:pic>
    </p:spTree></p:cSld>
</p:sld>"#;
        let slide_rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
    <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image1.png"/>
</Relationships>"#;
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(
            slide_xml,
            Some(slide_rels_xml),
            &[("ppt/media/image1.png", b"picture bytes")],
        );
        let mime = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        let anchors = |document: &InternalDocument| -> Vec<(Option<u32>, Option<u32>)> {
            document
                .elements
                .iter()
                .filter_map(|element| {
                    element
                        .image_ocr_text_anchor_index()
                        .map(|image_index| (Some(image_index), element.page))
                })
                .collect()
        };

        let with_ocr = ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            output_format: OutputFormat::Plain,
            ..Default::default()
        };
        let document = PptxExtractor::new()
            .extract_content(&pptx, mime, &with_ocr)
            .await
            .expect("the deck extracts");
        assert_eq!(document.images.len(), 1);
        assert_eq!(anchors(&document), vec![(Some(0), Some(1))]);

        let without_ocr = ExtractionConfig {
            images: Some(ImageExtractionConfig::default()),
            output_format: OutputFormat::Plain,
            ..Default::default()
        };
        let reference = PptxExtractor::new()
            .extract_content(&pptx, mime, &without_ocr)
            .await
            .expect("the deck extracts");
        assert_eq!(reference.images.len(), 1, "the picture is read without OCR too");
        assert_eq!(anchors(&reference), vec![]);
        assert_eq!(reference.elements.len() + 1, document.elements.len());
    }

    /// A picture with no placeholder is one step of the iteration limit, the same as a
    /// picture with a placeholder, also when it gets no anchor.
    #[test]
    fn test_a_picture_with_no_placeholder_counts_against_the_iteration_limit() {
        let slide_contents = vec![crate::extraction::pptx::PptxInternalSlide {
            slide_number: 1,
            elements: vec![
                crate::extraction::pptx::PptxInternalSlideElement::ImageOcrTextAnchor { image_index: 0 },
                crate::extraction::pptx::PptxInternalSlideElement::ImageOcrTextAnchor { image_index: 1 },
            ],
        }];
        let budget_of = |max_iterations: usize| {
            SecurityBudget::from_limits(&crate::security::SecurityLimits {
                max_iterations,
                ..Default::default()
            })
        };

        let mut budget = budget_of(2);
        let document = PptxExtractor::build_internal_document(&slide_contents, 1, &[], true, false, &mut budget)
            .expect("two pictures fit a limit of two steps");
        assert_eq!(document.images.len(), 0);

        let mut budget = budget_of(1);
        let error = PptxExtractor::build_internal_document(&slide_contents, 1, &[], true, false, &mut budget)
            .expect_err("the second picture is over a limit of one step")
            .to_string();
        assert!(error.contains("Too many iterations"), "{error}");
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    #[tokio::test]
    async fn should_classify_images_under_the_configured_limits() {
        use crate::extractors::markdown_utils::classification_fixture;
        use crate::plugins::InternalDocumentExtractor;
        use crate::types::ImageKind;

        let slide = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:cSld><p:spTree><p:pic><p:nvPicPr><p:cNvPr id="2" name="Picture"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rId2"/></p:blipFill><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="952500" cy="952500"/></a:xfrm></p:spPr></p:pic></p:spTree></p:cSld></p:sld>"#;
        let relationships = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image1.png"/></Relationships>"#;
        let pptx = crate::extraction::pptx::tests::build_single_slide_pptx(
            slide,
            Some(relationships),
            &[("ppt/media/image1.png", &classification_fixture::png())],
        );

        for (limits, expected) in [
            (ExtractionConfig::default(), (ImageKind::Chart, 0.60)),
            (
                classification_fixture::limits_refusing_the_image(),
                (ImageKind::Unknown, 0.50),
            ),
        ] {
            let config = ExtractionConfig {
                images: Some(crate::core::config::ImageExtractionConfig::default()),
                use_cache: false,
                ..limits
            };
            let document = PptxExtractor::new()
                .extract_content(
                    &pptx,
                    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                    &config,
                )
                .await
                .expect("extraction should succeed");

            let kinds: Vec<_> = document
                .images
                .iter()
                .map(|image| (image.image_kind, image.kind_confidence))
                .collect();
            assert_eq!(kinds, [(Some(expected.0), Some(expected.1))]);
        }
    }
}
