//! Hangul Word Processor XML (.hwpx) extractor.
//!
//! Extracts text, headings, tables, and images from HWPX documents using the `unhwp` crate.

use crate::types::metadata_keys;
mod embedded;

use std::borrow::Cow;
use std::io::{Cursor, Read, Seek};

use ahash::AHashMap;
use async_trait::async_trait;
use bytes::Bytes;
use quick_xml::events::Event;

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extraction::package::{Package, optional};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{DepthValidator, SecurityBudget, SecurityLimits, TableValidator};
use crate::types::ExtractedImage;
use crate::types::builder::trim_text_and_annotations;
use crate::types::document_structure::{AnnotationKind, ContentLayer, TextAnnotation};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::utils::xml_utils::EntityReader;

/// `ProcessingWarning::source` for every warning this extractor emits (#171).
const HWPX_WARNING_SOURCE: &str = "hwpx";

/// Extractor for Hangul Word Processor XML (.hwpx) files.
///
/// Supports HWPX (Open HWPML), the ZIP-based XML successor to the binary HWP 5.0 format.
#[cfg_attr(alef, alef(skip))]
pub struct HwpxExtractor;

impl HwpxExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for HwpxExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for HwpxExtractor {
    fn name(&self) -> &str {
        "hwpx-extractor"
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

fn mime_to_format(mime: &str) -> Cow<'static, str> {
    match mime {
        "image/png" => Cow::Borrowed("png"),
        "image/jpeg" | "image/jpg" => Cow::Borrowed("jpeg"),
        "image/gif" => Cow::Borrowed("gif"),
        "image/bmp" => Cow::Borrowed("bmp"),
        "image/webp" => Cow::Borrowed("webp"),
        // HWPX embeds vector/legacy Windows metafiles (WMF/EMF) and SVG far more often
        // than other office formats — `unhwp`'s resource guesser (hwpx/mod.rs
        // `guess_mime_type`) returns these three MIME strings, and previously every one
        // of them fell through to the generic "bin" bucket, discarding the real format
        // (#120).
        "image/svg+xml" => Cow::Borrowed("svg"),
        "image/x-wmf" => Cow::Borrowed("wmf"),
        "image/x-emf" => Cow::Borrowed("emf"),
        _ => Cow::Borrowed("bin"),
    }
}

/// Collect the LaTeX of every equation, one `Vec` per section, in document order.
///
/// `unhwp` reads an equation only when it sits in a paragraph-level `<hp:ctrl>`;
/// its run reader drops `<hp:equation>`. Hangul writes the equation into the run,
/// so a real document loses every formula. Reading the section XML through the
/// crate's own container keeps the archive, the section order and the script
/// conversion with `unhwp`, and adds only the search for one element.
/// Collect the LaTeX of every equation, keyed by section index and by the
/// ordinal of the paragraph that holds it.
///
/// `unhwp` reads an equation only when it sits in a paragraph-level `<hp:ctrl>`;
/// its run reader drops `<hp:equation>`. Hangul writes the equation into the run,
/// so a real document loses every formula. This walks the section parts of the
/// archive the caller already opened, so the file is neither copied nor
/// decompressed a second time, and `unhwp` keeps the script conversion.
///
/// A paragraph inside a table is not counted: `unhwp` keeps those in the cell
/// rather than in the section's block list, so counting them would shift every
/// later ordinal.
fn collect_section_formulas<R: Read + Seek>(
    package: &mut Package<R>,
    budget: &mut SecurityBudget,
) -> Result<AHashMap<usize, Vec<(usize, String)>>> {
    let mut per_section: AHashMap<usize, Vec<(usize, String)>> = AHashMap::new();
    for (section_index, name) in section_parts(package) {
        let Some(xml) = read_section_xml(package, &name)? else {
            continue;
        };

        let mut formulas: Vec<(usize, String)> = Vec::new();
        // `EntityReader` resolves `&amp;` and friends into the text it returns. A
        // bare reader emits them as separate events, and an equation script uses
        // `&` as its matrix column separator.
        let mut reader = EntityReader::from_str(&xml);
        let mut depth = budget.depth.clone();
        let mut paragraph_ordinal = 0usize;
        let mut paragraph_depth = 0usize;
        let mut table_depth = 0usize;
        let mut in_equation = false;
        let mut in_script = false;
        let mut script = String::new();
        while let Some(event) = read_section_event(&mut reader, budget, &mut depth)? {
            match event {
                Event::Start(e) => match local_name(e.name().as_ref()) {
                    "tbl" => table_depth += 1,
                    "p" if table_depth == 0 => paragraph_depth += 1,
                    "equation" | "eqEdit" => in_equation = true,
                    "script" if in_equation => in_script = true,
                    _ => {}
                },
                Event::Text(t) if in_script => {
                    let text: &str = t.as_ref();
                    budget.account_text(text.len())?;
                    script.push_str(text);
                }
                Event::End(e) => match local_name(e.name().as_ref()) {
                    "tbl" => table_depth = table_depth.saturating_sub(1),
                    "p" if table_depth == 0 => {
                        paragraph_depth = paragraph_depth.saturating_sub(1);
                        if paragraph_depth == 0 {
                            paragraph_ordinal += 1;
                        }
                    }
                    "script" => in_script = false,
                    "equation" | "eqEdit" => {
                        let latex = unhwp::equation::to_latex(std::mem::take(&mut script).trim());
                        let latex = latex.trim();
                        if !latex.is_empty() {
                            budget.account_text(latex.len())?;
                            formulas.push((paragraph_ordinal, latex.to_string()));
                        }
                        in_equation = false;
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        if !formulas.is_empty() {
            per_section.insert(section_index, formulas);
        }
    }
    Ok(per_section)
}

/// The section parts of the archive in order, each with its position.
///
/// `unhwp` numbers a section by its position in the list it reads, not by the
/// digits in its name, so the key is the position here too. A package whose
/// parts are `section0` and `section2` gives positions 0 and 1 on both sides.
fn section_parts<R: Read + Seek>(package: &mut Package<R>) -> Vec<(usize, String)> {
    let mut parts: Vec<(usize, String)> = package
        .archive_mut()
        .file_names()
        .filter_map(|name| {
            let name = name.ok()?;
            section_index_of(&name).map(|digits| (digits, name.into_owned()))
        })
        .collect();
    parts.sort();
    parts
        .into_iter()
        .enumerate()
        .map(|(position, (_, name))| (position, name))
        .collect()
}

fn read_section_xml<R: Read + Seek>(package: &mut Package<R>, name: &str) -> Result<Option<String>> {
    let bytes = optional(package.read_member(name))?.flatten();
    Ok(bytes.and_then(|bytes| String::from_utf8(bytes).ok()))
}

fn read_section_event<'a>(
    reader: &mut EntityReader<'a>,
    budget: &mut SecurityBudget,
    depth: &mut DepthValidator,
) -> Result<Option<Event<'a>>> {
    budget.step()?;
    let Ok(event) = reader.read_event() else {
        return Ok(None);
    };
    match event {
        Event::Start(_) => depth.push()?,
        Event::Empty(_) => {
            depth.push()?;
            depth.pop();
        }
        Event::End(_) => depth.pop(),
        Event::Eof => return Ok(None),
        _ => {}
    }
    Ok(Some(event))
}

/// The paragraphs of every `<hp:header>` and `<hp:footer>`, one entry each, in document order.
///
/// `unhwp` reads a header or footer only into `Section::header`/`footer`, which its
/// HWPX reader never fills: the `<hp:ctrl>` that holds them is skipped. The text is
/// read from the section XML here instead.
fn collect_section_furniture<R: Read + Seek>(
    package: &mut Package<R>,
    budget: &mut SecurityBudget,
) -> Result<Vec<(ContentLayer, Vec<String>)>> {
    let mut found = Vec::new();
    for (_, name) in section_parts(package) {
        let Some(xml) = read_section_xml(package, &name)? else {
            continue;
        };
        let mut reader = EntityReader::from_str(&xml);
        let mut depth = budget.depth.clone();
        let mut layer: Option<ContentLayer> = None;
        let mut in_text = false;
        // One buffer per open paragraph, so a paragraph nested in a table cell does not run
        // into the text around it.
        let mut open_paragraphs: Vec<String> = Vec::new();
        let mut paragraphs: Vec<String> = Vec::new();
        while let Some(event) = read_section_event(&mut reader, budget, &mut depth)? {
            match event {
                Event::Start(e) => match local_name(e.name().as_ref()) {
                    "header" => layer = Some(ContentLayer::Header),
                    "footer" => layer = Some(ContentLayer::Footer),
                    "p" if layer.is_some() => {
                        // The text before a nested paragraph is complete; what follows it is new.
                        if let Some(outer) = open_paragraphs.last_mut() {
                            if !outer.trim().is_empty() {
                                paragraphs.push(outer.trim().to_string());
                            }
                            outer.clear();
                        }
                        open_paragraphs.push(String::new());
                    }
                    "t" if layer.is_some() => in_text = true,
                    "tab" if in_text => append_furniture_text(&mut open_paragraphs, " ", budget)?,
                    _ => {}
                },
                Event::Empty(e) if in_text && local_name(e.name().as_ref()) == "tab" => {
                    append_furniture_text(&mut open_paragraphs, " ", budget)?;
                }
                Event::Text(t) if in_text => append_furniture_text(&mut open_paragraphs, t.as_ref(), budget)?,
                Event::End(e) => match local_name(e.name().as_ref()) {
                    "t" => in_text = false,
                    "p" if layer.is_some() => {
                        let text = open_paragraphs.pop().unwrap_or_default();
                        if !text.trim().is_empty() {
                            paragraphs.push(text.trim().to_string());
                        }
                    }
                    "header" | "footer" => {
                        if let Some(layer) = layer
                            && !paragraphs.is_empty()
                        {
                            found.push((layer, std::mem::take(&mut paragraphs)));
                        }
                        paragraphs.clear();
                        layer = None;
                        open_paragraphs.clear();
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    Ok(found)
}

fn append_furniture_text(open_paragraphs: &mut [String], text: &str, budget: &mut SecurityBudget) -> Result<()> {
    if let Some(paragraph) = open_paragraphs.last_mut() {
        budget.account_text(text.len())?;
        paragraph.push_str(text);
    }
    Ok(())
}

/// Return the number in a section part's name, so `Contents/section3.xml`
/// gives `3`.
///
/// The number orders the parts. It is not the key: `unhwp` numbers a section by
/// its position in the list it reads, and a package may skip a number.
fn section_index_of(name: &str) -> Option<usize> {
    let file = name.rsplit('/').next()?;
    let digits = file.strip_prefix("section")?.strip_suffix(".xml")?;
    digits.parse().ok()
}

/// Return the local part of a possibly prefixed XML qualified name.
fn local_name(qname: &str) -> &str {
    match qname.rsplit_once(':') {
        Some((_, local)) => local,
        None => qname,
    }
}

#[cfg(test)]
fn build_hwpx_internal_document(
    doc: unhwp::model::Document,
    mime_type: &str,
    section_formulas: &AHashMap<usize, Vec<(usize, String)>>,
) -> InternalDocument {
    build_hwpx_internal_document_with_furniture(doc, mime_type, section_formulas, &[], None, &SecurityLimits::default())
        .expect("the test document fits the default table budget")
}

/// Whether the content filter lets the header or footer layer through. Without a
/// filter the layers are kept, as they are not rendered then.
fn furniture_layer_kept(layer: ContentLayer, filter: Option<&crate::core::config::ContentFilterConfig>) -> bool {
    filter.is_none_or(|filter| match layer {
        ContentLayer::Header => filter.include_headers,
        ContentLayer::Footer => filter.include_footers,
        _ => true,
    })
}

/// Publish the package's dates as RFC 3339, keeping text that names no date under its
/// `source_*` key.
fn record_dates(metadata: &mut crate::types::metadata::Metadata, created: Option<&str>, modified: Option<&str>) {
    metadata.record_created_at(created);
    let Some(raw) = modified.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return;
    };
    match crate::utils::datetime::normalize_document_date(raw) {
        Some(date) => metadata.modified_at = Some(date),
        None => {
            metadata.additional.insert(
                Cow::Borrowed(crate::types::metadata_keys::SOURCE_MODIFIED_DATE),
                raw.into(),
            );
        }
    }
}

/// Build the document. `scanned_furniture` adds header and footer paragraphs read from the
/// section XML to those in the parsed model. Each distinct header or footer, as a whole, is
/// pushed once, so one repeated per section appears once while a repeated paragraph inside
/// it stays, and a layer the filter drops is not built at
/// all, which keeps the footnote definitions inside it out of the document.
fn build_hwpx_internal_document_with_furniture(
    doc: unhwp::model::Document,
    mime_type: &str,
    section_formulas: &AHashMap<usize, Vec<(usize, String)>>,
    scanned_furniture: &[(ContentLayer, Vec<String>)],
    filter: Option<&crate::core::config::ContentFilterConfig>,
    limits: &SecurityLimits,
) -> Result<InternalDocument> {
    let mut builder = InternalDocumentBuilder::new("hwpx");
    let mut table_budget = TableValidator::new(limits.max_table_cells);
    builder.set_mime_type(Cow::Owned(mime_type.to_string()));

    let mut metadata = crate::types::metadata::Metadata::default();
    if let Some(title) = &doc.metadata.title {
        metadata.title = Some(title.clone());
    }
    if let Some(author) = &doc.metadata.author {
        metadata.authors = Some(vec![author.clone()]);
    }
    if let Some(subject) = &doc.metadata.subject {
        metadata.subject = Some(subject.clone());
    }
    if !doc.metadata.keywords.is_empty() {
        metadata.keywords = Some(doc.metadata.keywords.clone());
    }
    record_dates(
        &mut metadata,
        doc.metadata.created.as_deref(),
        doc.metadata.modified.as_deref(),
    );
    if let Some(creator_app) = &doc.metadata.creator_app {
        metadata.additional.insert(
            Cow::Borrowed(metadata_keys::CREATOR_APP),
            serde_json::Value::String(creator_app.clone()),
        );
    }
    if let Some(version) = &doc.metadata.format_version {
        metadata.document_version = Some(version.clone());
    }
    if !metadata.is_empty() {
        builder.set_metadata(metadata);
    }

    let mut image_index: usize = 0;
    let mut footnote_counter: u32 = 0;
    let image_resources = ImageResourceLookup::new(&doc.resources);
    let mut furniture: Vec<(&[unhwp::model::Paragraph], ContentLayer)> = Vec::new();

    for section in &doc.sections {
        // Key on the section's own index. `unhwp` drops a section it cannot
        // read, so a position in the list does not identify the part.
        let scanned = section_formulas.get(&section.index);
        let mut next_formula = 0usize;
        let mut paragraph_ordinal = 0usize;
        // Section headers/footers (`unhwp::model::Section::header`/`footer`) previously
        // went unread entirely — only `section.content` was visited (#96). They are
        // pushed after the last section so the text follows the body. ~keep
        if let Some(header_paragraphs) = &section.header
            && furniture_layer_kept(ContentLayer::Header, filter)
        {
            furniture.push((header_paragraphs, ContentLayer::Header));
        }
        if let Some(footer_paragraphs) = &section.footer
            && furniture_layer_kept(ContentLayer::Footer, filter)
        {
            furniture.push((footer_paragraphs, ContentLayer::Footer));
        }

        for block in &section.content {
            match block {
                unhwp::model::Block::Paragraph(p) => {
                    // `Paragraph::has_text_content()` does not count `InlineContent::Equation`
                    // (see `unhwp::model::paragraph`), so an equation-only paragraph (no
                    // surrounding prose) would otherwise be dropped here before its LaTeX
                    // ever reached `build_paragraph_content` (#98). ~keep
                    let has_equation = p
                        .content
                        .iter()
                        .any(|c| matches!(c, unhwp::model::InlineContent::Equation(_)));
                    let (text, annotations) = build_paragraph_content(&mut builder, p, &mut footnote_counter);
                    let (trimmed, adjusted) = trim_text_and_annotations(&text, annotations);
                    if p.style.is_heading() && (p.has_text_content() || has_equation) {
                        if !trimmed.is_empty() {
                            let idx = builder.push_heading(p.style.heading_level, trimmed, None, None);
                            if !adjusted.is_empty() {
                                builder.set_annotations(idx, adjusted);
                            }
                        }
                    } else if (p.has_text_content() || has_equation) && !trimmed.is_empty() {
                        builder.push_paragraph(trimmed, adjusted, None, None);
                    }

                    for inline in &p.content {
                        if let unhwp::model::InlineContent::Image(img_ref) = inline {
                            let resource = match image_resources.get(&img_ref.id) {
                                ImageResourceMatch::Found(resource) => resource,
                                ImageResourceMatch::Missing => {
                                    // `img_ref.id` names a resource that `doc.resources` never
                                    // received a binary payload for (a missing/unpacked media
                                    // part). A well-formed HWPX package always has a resource
                                    // entry for every image reference it emits, so this only
                                    // fires on a genuinely incomplete document -- and unlike the
                                    // resolved case above, nothing is pushed for it at all: the
                                    // image is silently absent from the output (#171). ~keep
                                    builder.add_warning(crate::core::diagnostics::warning(
                                        HWPX_WARNING_SOURCE,
                                        format!(
                                            "Image reference '{}' has no corresponding entry in the document's \
                                             resources; the image could not be extracted",
                                            img_ref.id
                                        ),
                                    ));
                                    continue;
                                }
                                ImageResourceMatch::Ambiguous => {
                                    builder.add_warning(crate::core::diagnostics::warning(
                                        HWPX_WARNING_SOURCE,
                                        format!(
                                            "Image reference '{}' matches multiple resource filenames by stem; \
                                             image extraction is ambiguous and was skipped",
                                            img_ref.id
                                        ),
                                    ));
                                    continue;
                                }
                            };
                            let image = ExtractedImage {
                                data: Bytes::from(resource.data.clone()),
                                format: mime_to_format(resource.mime_type.as_deref().unwrap_or("")),
                                image_index: image_index as u32,
                                page_number: None,
                                width: img_ref.width,
                                height: img_ref.height,
                                colorspace: None,
                                bits_per_component: None,
                                is_mask: false,
                                description: img_ref.alt_text.clone(),
                                ocr_result: None,
                                bounding_box: None,
                                source_path: None,
                                image_kind: None,
                                kind_confidence: None,
                                cluster_id: None,
                                caption: None,
                                qr_codes: Vec::new(),
                            };
                            builder.push_image(img_ref.alt_text.as_deref(), image, None, None);
                            image_index += 1;
                        }
                    }
                }
                unhwp::model::Block::Table(t) => {
                    // `unhwp` keeps a table nested in a cell out of the cell's text, so
                    // each one is pushed as a table of its own, right after the table
                    // that holds it, depth first.
                    for table in t.with_nested_tables() {
                        if table.rows.is_empty() {
                            continue;
                        }
                        let cells = table_cell_grid(&mut builder, table, &mut footnote_counter, &mut table_budget)?;
                        push_table(&mut builder, cells, table.has_header);
                    }
                }
            }

            if matches!(block, unhwp::model::Block::Paragraph(_)) {
                // The scan is the only source of formula elements, because it
                // sees an equation wherever it sits. Emitting here keeps the
                // equation next to the paragraph that introduces it.
                // The two sides count paragraphs independently, and a shape
                // that holds its own paragraphs makes the crate emit more
                // blocks than the scan saw. Emitting everything up to the
                // current ordinal places a formula late when the counts drift,
                // rather than stranding every formula after it.
                while let Some((ordinal, latex)) = scanned.and_then(|list| list.get(next_formula)) {
                    if *ordinal > paragraph_ordinal {
                        break;
                    }
                    builder.push_formula(latex, None, None);
                    next_formula += 1;
                }
                paragraph_ordinal += 1;
            }
        }

        // An equation the block walk never reached still belongs to the output.
        for (_, latex) in scanned.into_iter().flatten().skip(next_formula) {
            builder.push_formula(latex, None, None);
        }
    }

    // Checked before a header is built, since building records its footnotes.
    let mut seen: ahash::AHashSet<(bool, Vec<String>)> = ahash::AHashSet::new();
    for (paragraphs, layer) in furniture {
        let key: Vec<String> = paragraphs
            .iter()
            .map(|p| p.plain_text().trim().to_string())
            .filter(|text| !text.is_empty())
            .collect();
        if seen.insert((layer == ContentLayer::Header, key)) {
            push_header_footer_paragraphs(&mut builder, paragraphs, layer, &mut footnote_counter);
        }
    }
    for (layer, paragraphs) in scanned_furniture {
        if furniture_layer_kept(*layer, filter) && seen.insert((*layer == ContentLayer::Header, paragraphs.clone())) {
            for text in paragraphs {
                let idx = builder.push_paragraph(text, vec![], None, None);
                builder.set_layer(idx, *layer);
            }
        }
    }

    Ok(builder.build())
}

#[derive(Clone, Copy)]
enum ImageResourceMatch<'a> {
    Found(&'a unhwp::model::Resource),
    Missing,
    Ambiguous,
}

struct ImageResourceLookup<'a> {
    resources: &'a std::collections::BTreeMap<String, unhwp::model::Resource>,
    stems: AHashMap<&'a str, ImageResourceMatch<'a>>,
}

impl<'a> ImageResourceLookup<'a> {
    fn new(resources: &'a std::collections::BTreeMap<String, unhwp::model::Resource>) -> Self {
        let mut stems = AHashMap::with_capacity(resources.len());
        for (name, resource) in resources {
            let Some(stem) = std::path::Path::new(name).file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            stems
                .entry(stem)
                .and_modify(|entry| *entry = ImageResourceMatch::Ambiguous)
                .or_insert(ImageResourceMatch::Found(resource));
        }
        Self { resources, stems }
    }

    fn get(&self, image_id: &str) -> ImageResourceMatch<'a> {
        self.resources
            .get(image_id)
            .map(ImageResourceMatch::Found)
            .or_else(|| self.stems.get(image_id).copied())
            .unwrap_or(ImageResourceMatch::Missing)
    }
}

/// Push a header's or footer's paragraphs, tagging every element with the given
/// `ContentLayer` so downstream filters (`include_headers`/`include_footers`) can find
/// them (#96 — these were previously not read from `unhwp`'s model at all).
fn push_header_footer_paragraphs(
    builder: &mut InternalDocumentBuilder,
    paragraphs: &[unhwp::model::Paragraph],
    layer: ContentLayer,
    footnote_counter: &mut u32,
) {
    for p in paragraphs {
        let (text, annotations) = build_paragraph_content(builder, p, footnote_counter);
        let (trimmed, adjusted) = trim_text_and_annotations(&text, annotations);
        if trimmed.is_empty() {
            continue;
        }
        let idx = builder.push_paragraph(trimmed, adjusted, None, None);
        builder.set_layer(idx, layer);
    }
}

/// Builds a paragraph's flattened text plus byte-offset annotations from its inline
/// content, and records footnote definitions as a side effect.
///
/// This replaces the previous reliance on `Paragraph::plain_text()`, which silently
/// dropped footnote text (`InlineContent::Footnote` fell through `plain_text()`'s
/// catch-all arm) and hyperlink targets (only the anchor text survived) (#97), and
/// rendered equations as their raw HWP script instead of the LaTeX `unhwp` already
/// computes (#98).
fn build_paragraph_content(
    builder: &mut InternalDocumentBuilder,
    p: &unhwp::model::Paragraph,
    footnote_counter: &mut u32,
) -> (String, Vec<TextAnnotation>) {
    let mut text = String::new();
    let mut annotations = Vec::new();
    // An equation leaves the text, so the spaces that surrounded it would
    // otherwise meet and read as a gap.
    let mut after_equation = false;

    for item in &p.content {
        match item {
            unhwp::model::InlineContent::Text(run) => {
                let value = if after_equation && text.ends_with(char::is_whitespace) {
                    run.text.trim_start()
                } else {
                    run.text.as_str()
                };
                text.push_str(value);
                after_equation = false;
            }
            unhwp::model::InlineContent::LineBreak => text.push('\n'),
            unhwp::model::InlineContent::Link { text: link_text, url } => {
                let start = text.len() as u32;
                text.push_str(link_text);
                let end = text.len() as u32;
                if start < end {
                    annotations.push(TextAnnotation {
                        start,
                        end,
                        kind: AnnotationKind::Link {
                            url: url.clone(),
                            title: None,
                        },
                    });
                }
            }
            unhwp::model::InlineContent::Equation(eq) => {
                // `unhwp::equation::to_latex` converts HWP's own EQEdit script DSL
                // (not MathML/OMML — HWP equations use a distinct script format) to
                // LaTeX. The parser leaves `Equation.latex` unset (only `unhwp`'s own
                // Markdown renderer calls `to_latex`), so it is invoked directly here
                // instead of duplicating a second HWP-script-to-LaTeX converter (#98). ~keep
                let latex = eq
                    .latex
                    .clone()
                    .unwrap_or_else(|| unhwp::equation::to_latex(&eq.script));
                // An HWP equation is an object rather than inline notation, so it
                // leaves the paragraph text, the shape DOCX and PPTX use for a math
                // run. `collect_section_formulas` emits the element for it.
                if !latex.trim().is_empty() {
                    after_equation = true;
                }
            }
            unhwp::model::InlineContent::Footnote(_) | unhwp::model::InlineContent::Comment(_) => {
                *footnote_counter += 1;
                let key = format!("hwpx-fn{footnote_counter}");
                text.push_str(&format!("[^{footnote_counter}]"));
                if let Some(note) = item.note().filter(|note| !note.trim().is_empty()) {
                    let idx = builder.push_footnote_definition(note.trim(), &key, None);
                    builder.set_layer(idx, ContentLayer::Footnote);
                }
            }
            unhwp::model::InlineContent::Image(_) => {
                // Images are extracted separately by the caller, which has access to
                // `doc.resources` for the binary payload.
            }
        }
    }

    (text, annotations)
}

/// Flattens a table cell's paragraphs to a single string for the cell grid, still
/// routing through `build_paragraph_content` so footnotes/links/equations inside a
/// cell are captured rather than silently dropped by `TableCell::plain_text()` (#120).
fn cell_plain_text(
    builder: &mut InternalDocumentBuilder,
    cell: &unhwp::model::TableCell,
    footnote_counter: &mut u32,
) -> String {
    let mut lines = Vec::with_capacity(cell.content.len());
    for p in &cell.content {
        // `build_paragraph_content`'s `InlineContent::Image` arm is a no-op: it relies
        // on a second pass over `p.content` that only the top-level section/paragraph
        // loop performs (to reach `doc.resources` for the binary payload). Table cells
        // never get that second pass, so an image inside a cell is dropped outright --
        // not even as a placeholder -- unlike a resolvable top-level image (#171). ~keep
        if p.content
            .iter()
            .any(|c| matches!(c, unhwp::model::InlineContent::Image(_)))
        {
            builder.add_warning(crate::core::diagnostics::warning(
                HWPX_WARNING_SOURCE,
                "A table cell contains an image; images inside table cells are not \
                 extracted and were omitted from the output",
            ));
        }
        let (text, _annotations) = build_paragraph_content(builder, p, footnote_counter);
        lines.push(text.trim().to_string());
    }
    lines.join("\n")
}

/// Most grid positions a table is laid out on (rows times columns). The value matches the
/// cell budget the HWP parser applies to a table record, but the two are separate constants
/// and act differently: an HWP table over its budget is dropped, while an HWPX table over
/// this one keeps its text, in row order. A small package can declare a few cells with very
/// wide spans, so the grid is bounded before `unhwp` lays it out.
const MAX_TABLE_GRID_CELLS: usize = 100_000;

/// An upper bound on the number of columns `unhwp` lays a table out on, computed from the
/// declared spans without laying it out. Every position in a row is covered either by a cell
/// of that row or by a cell from a row above that spans down into it, so the widest row's
/// column spans plus the column spans of all vertically merged cells bound the width.
fn grid_width_bound(table: &unhwp::model::Table) -> usize {
    let mut widest_row = 0usize;
    let mut spanning_down = 0usize;
    for row in &table.rows {
        let mut row_width = 0usize;
        for cell in &row.cells {
            let span = usize::try_from(cell.colspan.max(1)).unwrap_or(usize::MAX);
            row_width = row_width.saturating_add(span);
            if cell.rowspan > 1 {
                spanning_down = spanning_down.saturating_add(span);
            }
        }
        widest_row = widest_row.max(row_width);
    }
    widest_row.saturating_add(spanning_down)
}

/// Lays a table's cells out on its grid, one `String` per column in every row.
///
/// `unhwp` records a merge once, on the cell that owns it, and gives the positions it
/// covers no cell of their own. A cell's index in its row is therefore not its column once
/// a vertical span from a row above sits to its left, so each cell goes to the column
/// `Table::cell_columns` reports. Positions a merge covers stay empty, as the HWP
/// extractor leaves them. A table whose grid could exceed [`MAX_TABLE_GRID_CELLS`], judged
/// by [`grid_width_bound`] before `unhwp` lays it out, keeps its cells in row order, without
/// their positions, and a warning says so.
fn table_cell_grid(
    builder: &mut InternalDocumentBuilder,
    table: &unhwp::model::Table,
    footnote_counter: &mut u32,
    budget: &mut TableValidator,
) -> Result<Vec<Vec<String>>> {
    // `column_count` lays the whole table out, which costs memory in proportion to its
    // width, so the bound is checked first and the layout only runs within the budget.
    let authored_width = table.rows.iter().map(|row| row.cells.len()).max().unwrap_or(0);
    let authored_cells = table.rows.len().saturating_mul(authored_width);
    budget.add_cells(authored_cells)?;
    let width_bound = grid_width_bound(table);
    let within_budget = table
        .rows
        .len()
        .checked_mul(width_bound)
        .is_some_and(|cells| cells <= MAX_TABLE_GRID_CELLS);
    if !within_budget {
        builder.add_warning(crate::core::diagnostics::warning(
            HWPX_WARNING_SOURCE,
            format!(
                "A table of {} rows and up to {width_bound} columns exceeds the {MAX_TABLE_GRID_CELLS}-cell grid limit; \
                 its cells were kept in row order without their merged-cell positions",
                table.rows.len()
            ),
        ));
        return Ok(table
            .rows
            .iter()
            .map(|row| {
                row.cells
                    .iter()
                    .map(|cell| cell_plain_text(builder, cell, footnote_counter))
                    .collect()
            })
            .collect());
    }
    let width = table.column_count();
    let grid_cells = table.rows.len().saturating_mul(width);
    budget.add_cells(grid_cells.saturating_sub(authored_cells))?;
    let columns = table.cell_columns();
    let mut grid = vec![vec![String::new(); width]; table.rows.len()];
    for ((row, row_columns), grid_row) in table.rows.iter().zip(&columns).zip(grid.iter_mut()) {
        for (cell, &column) in row.cells.iter().zip(row_columns) {
            let text = cell_plain_text(builder, cell, footnote_counter);
            if let Some(slot) = grid_row.get_mut(column) {
                *slot = text;
            }
        }
    }
    Ok(grid)
}

/// Pushes a table, setting `Table::columns` from the first row when `unhwp` reports a
/// header row — previously always `None` regardless of `has_header` (#120). Note:
/// `unhwp`'s HWPX parser currently sets `has_header` on every non-empty table
/// (`hwpx/section.rs::parse_table`), so this is best-effort until that upstream signal
/// is more precise; it is still strictly more informative than never populating
/// `columns` at all.
fn push_table(builder: &mut InternalDocumentBuilder, cells: Vec<Vec<String>>, has_header: bool) -> u32 {
    let columns = if has_header { cells.first().cloned() } else { None };
    let table = crate::types::Table {
        cells,
        columns,
        ..Default::default()
    };
    builder.push_table(table, None, None)
}

fn prepare_hwpx(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
    child_config: &ExtractionConfig,
) -> Result<(InternalDocument, Vec<embedded::Object>)> {
    let limits = config.security_limits.clone().unwrap_or_default();

    if content.len() as u64 > limits.max_archive_size as u64 {
        return Err(crate::XbergError::validation(format!(
            "HWPX file exceeds size limit ({} > {} bytes)",
            content.len(),
            limits.max_archive_size
        )));
    }

    let cursor = Cursor::new(content);
    let archive =
        zip::ZipArchive::new(cursor).map_err(|e| crate::XbergError::parsing(format!("invalid HWPX zip: {e}")))?;
    let mut package = Package::new(archive, &limits)?;

    let mut budget = SecurityBudget::from_config(config);
    let section_formulas = collect_section_formulas(&mut package, &mut budget)?;
    let furniture = collect_section_furniture(&mut package, &mut budget)?;

    let doc =
        unhwp::parse_bytes(content).map_err(|e| crate::XbergError::parsing(format!("Failed to parse HWPX: {e}")))?;
    let mut internal = build_hwpx_internal_document_with_furniture(
        doc,
        mime_type,
        &section_formulas,
        &furniture,
        config.content_filter.as_ref(),
        &limits,
    )?;
    if let Some(filter) = &config.content_filter {
        internal.apply_furniture_filter(filter);
    }
    let objects = embedded::read(&mut package, config, child_config, &mut internal.processing_warnings)?;
    Ok((internal, objects))
}

async fn extract_hwpx(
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
            move || prepare_hwpx(&bytes, &mime_type, &config, &child_config)
        },
        || prepare_hwpx(content, mime_type, config, &child_config),
    )
    .await?;
    embedded::extract(doc, objects, &child_config).await
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for HwpxExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_hwpx(content, None, mime_type, config).await
    }

    async fn extract_shared(
        &self,
        content: Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_hwpx(&content, Some(content.clone()), mime_type, config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/haansofthwpx"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::internal::ElementKind;
    use unhwp::model::{
        Block, Document, Equation, InlineContent, Paragraph, Section, Table, TableCell, TableRow, TextRun,
    };

    /// Build a HWPX package in memory holding one section.
    fn hwpx_package(sections: &[(&str, &str)]) -> Vec<u8> {
        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            writer.start_file("mimetype", stored).unwrap();
            std::io::Write::write_all(&mut writer, b"application/hwp+zip").unwrap();
            for (name, xml) in sections {
                writer
                    .start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                std::io::Write::write_all(&mut writer, xml.as_bytes()).unwrap();
            }
            writer.finish().unwrap();
        }
        buffer
    }

    fn open_package(bytes: &[u8]) -> Package<Cursor<&[u8]>> {
        Package::open(Cursor::new(bytes), &Default::default()).unwrap()
    }

    fn scan(package: &[u8]) -> AHashMap<usize, Vec<(usize, String)>> {
        collect_section_formulas(
            &mut open_package(package),
            &mut SecurityBudget::from_limits(&Default::default()),
        )
        .unwrap()
    }

    /// Hangul writes the equation into the run, which `unhwp` skips, so the scan
    /// is the only thing that finds it.
    /// A formula is placed after the paragraph that holds it, and a section's
    /// map is read by the section's own number.
    #[test]
    fn test_a_section_formula_follows_its_paragraph() {
        use unhwp::model::{Block, Document, Paragraph, Section, TextRun};

        let mut doc = Document::new();
        let mut section = Section::new(2);
        for text in ["First.", "Second.", "Third."] {
            let mut p = Paragraph::new();
            p.push_text(TextRun::new(text));
            section.content.push(Block::Paragraph(p));
        }
        doc.sections.push(section);

        // The equation sits in the third paragraph, which is ordinal 2.
        let scanned: AHashMap<usize, Vec<(usize, String)>> = [(2usize, vec![(2usize, "\\frac{a}{b}".to_string())])]
            .into_iter()
            .collect();
        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &scanned);

        let kinds: Vec<&ElementKind> = internal.elements.iter().map(|e| &e.kind).collect();
        let formula_at = kinds
            .iter()
            .position(|k| matches!(k, ElementKind::Formula))
            .expect("the equation reaches the document");
        assert_eq!(
            formula_at,
            kinds.len() - 1,
            "the equation follows the third paragraph, got {kinds:?}"
        );
    }

    #[test]
    fn test_scan_reads_an_equation_inside_a_run() {
        let xml = r#"<hs:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph">
  <hp:p><hp:run><hp:t>Prose.</hp:t></hp:run></hp:p>
  <hp:p><hp:run><hp:equation><hp:script>a OVER b</hp:script></hp:equation></hp:run></hp:p>
</hs:sec>"#;

        let found = scan(&hwpx_package(&[("Contents/section0.xml", xml)]));

        assert_eq!(
            found.get(&0).map(Vec::as_slice),
            Some(&[(1usize, "\\frac{a}{b}".to_string())][..])
        );
    }

    /// `&amp;` separates the columns of a matrix, so a reader that drops entity
    /// references merges them silently.
    #[test]
    fn test_scan_resolves_entity_references_in_a_script() {
        let xml = r#"<hs:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph">
  <hp:p><hp:run><hp:equation><hp:script>bmatrix { 1 &amp; 2 # 3 &amp; 4 }</hp:script></hp:equation></hp:run></hp:p>
</hs:sec>"#;

        let found = scan(&hwpx_package(&[("Contents/section0.xml", xml)]));

        let latex = &found.get(&0).expect("section 0 has an equation")[0].1;
        // Compare against the script with its references already resolved. A
        // reader that drops them converts `1 &amp; 2` as `1 2`, which differs.
        let expected = unhwp::equation::to_latex("bmatrix { 1 & 2 # 3 & 4 }");
        assert_eq!(
            latex,
            expected.trim(),
            "the scan must resolve `&amp;` before conversion"
        );
        assert_ne!(
            latex,
            unhwp::equation::to_latex("bmatrix { 1  2 # 3  4 }").trim(),
            "a dropped reference must not produce the same LaTeX"
        );
    }

    /// A section over the configured limit fails the scan instead of being cut short.
    #[test]
    fn test_scan_rejects_a_section_over_the_configured_limit() {
        let xml = format!("<hs:sec><!--{}--></hs:sec>", "x".repeat(64));
        let bytes = hwpx_package(&[("Contents/section0.xml", &xml)]);
        let limits = crate::security::SecurityLimits {
            max_content_size: 64,
            ..Default::default()
        };
        let mut package = Package::open(Cursor::new(bytes.as_slice()), &limits).unwrap();

        let error = collect_section_formulas(&mut package, &mut SecurityBudget::from_limits(&limits)).unwrap_err();

        assert!(matches!(error, crate::XbergError::Security { .. }), "{error:?}");
    }

    /// A section keeps its own index, so a section the crate cannot read does
    /// not shift the equations of the sections after it.
    #[test]
    fn test_scan_keys_each_section_by_its_own_index() {
        let one = r#"<hs:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph">
  <hp:p><hp:run><hp:equation><hp:script>x OVER y</hp:script></hp:equation></hp:run></hp:p>
</hs:sec>"#;
        let two = r#"<hs:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph">
  <hp:p><hp:run><hp:equation><hp:script>p OVER q</hp:script></hp:equation></hp:run></hp:p>
</hs:sec>"#;

        let found = scan(&hwpx_package(&[
            ("Contents/section0.xml", one),
            ("Contents/section2.xml", two),
        ]));

        // The parts are keyed by position, which is how the crate numbers a
        // section. A package that skips a number still lines the two sides up.
        assert_eq!(found.get(&0).map(|f| f[0].1.as_str()), Some("\\frac{x}{y}"));
        assert_eq!(found.get(&1).map(|f| f[0].1.as_str()), Some("\\frac{p}{q}"));
        assert!(found.get(&2).is_none(), "only two parts exist");
    }

    /// A paragraph inside a table stays in the cell for `unhwp`, so counting it
    /// would shift the ordinal of every paragraph after the table.
    #[test]
    fn test_scan_does_not_count_a_paragraph_inside_a_table() {
        let xml = r#"<hs:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph">
  <hp:p><hp:run><hp:tbl><hp:tr><hp:tc><hp:subList><hp:p><hp:run><hp:t>Cell.</hp:t></hp:run></hp:p></hp:subList></hp:tc></hp:tr></hp:tbl></hp:run></hp:p>
  <hp:p><hp:run><hp:equation><hp:script>a OVER b</hp:script></hp:equation></hp:run></hp:p>
</hs:sec>"#;

        let found = scan(&hwpx_package(&[("Contents/section0.xml", xml)]));

        assert_eq!(
            found.get(&0).map(|f| f[0].0),
            Some(1),
            "the equation is in the second paragraph"
        );
    }

    #[test]
    fn test_mime_to_format_maps_svg_wmf_emf() {
        assert_eq!(mime_to_format("image/svg+xml"), Cow::Borrowed("svg"));
        assert_eq!(mime_to_format("image/x-wmf"), Cow::Borrowed("wmf"));
        assert_eq!(mime_to_format("image/x-emf"), Cow::Borrowed("emf"));
        assert_eq!(mime_to_format("image/png"), Cow::Borrowed("png"));
        assert_eq!(mime_to_format("application/octet-stream"), Cow::Borrowed("bin"));
    }

    #[test]
    fn test_section_header_and_footer_are_extracted() {
        let mut doc = Document::new();
        let mut section = Section::new(0);
        section.header = Some(vec![Paragraph::text("Confidential Draft")]);
        section.footer = Some(vec![Paragraph::text("Page footer text")]);
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let header = internal
            .elements
            .iter()
            .find(|e| e.layer == ContentLayer::Header)
            .expect("header element must be present");
        assert_eq!(header.text, "Confidential Draft");

        let footer = internal
            .elements
            .iter()
            .find(|e| e.layer == ContentLayer::Footer)
            .expect("footer element must be present");
        assert_eq!(footer.text, "Page footer text");
    }

    fn hwpx_document_with_furniture() -> Document {
        let mut doc = Document::new();
        let mut section = Section::new(0);
        section.header = Some(vec![Paragraph::text("Running header")]);
        section.footer = Some(vec![Paragraph::text("Running footer")]);
        section.content.push(Block::Paragraph(Paragraph::text("Body text")));
        doc.sections.push(section);
        doc
    }

    #[test]
    fn hwpx_header_and_footer_text_renders_only_when_the_content_filter_includes_it() {
        use crate::core::config::{ContentFilterConfig, OutputFormat};
        for format in [OutputFormat::Markdown, OutputFormat::Plain] {
            for (headers, footers) in [(true, true), (true, false), (false, true), (false, false)] {
                let mut internal = build_hwpx_internal_document(
                    hwpx_document_with_furniture(),
                    "application/haansofthwpx",
                    &AHashMap::new(),
                );
                internal.apply_furniture_filter(&ContentFilterConfig {
                    include_headers: headers,
                    include_footers: footers,
                    ..Default::default()
                });
                let content =
                    crate::extraction::derive::derive_extraction_result(internal, false, format.clone()).content;
                assert!(content.contains("Body text"), "{content}");
                assert_eq!(content.contains("Running header"), headers, "{format:?} {content}");
                assert_eq!(content.contains("Running footer"), footers, "{format:?} {content}");
                if let Some(at) = content.find("Running header") {
                    assert!(at > content.find("Body text").unwrap(), "{content}");
                }
            }
        }
    }

    #[test]
    fn hwpx_header_and_footer_text_is_not_rendered_by_default() {
        let internal = build_hwpx_internal_document(
            hwpx_document_with_furniture(),
            "application/haansofthwpx",
            &AHashMap::new(),
        );
        let content = crate::extraction::derive::derive_extraction_result(
            internal,
            false,
            crate::core::config::OutputFormat::Plain,
        )
        .content;
        assert_eq!(content.trim(), "Body text");
    }

    fn hwpx_manifest(sections: usize) -> String {
        let items: String = (0..sections)
            .map(|n| {
                format!(r#"<opf:item id="section{n}" href="Contents/section{n}.xml" media-type="application/xml"/>"#)
            })
            .collect();
        let spine: String = (0..sections)
            .map(|n| format!(r#"<opf:itemref idref="section{n}"/>"#))
            .collect();
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><opf:package xmlns:opf="http://www.idpf.org/2007/opf"><opf:manifest>{items}</opf:manifest><opf:spine>{spine}</opf:spine></opf:package>"#
        )
    }

    fn hwpx_section(body: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><hs:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section">
  <hp:p><hp:run><hp:t>{body}</hp:t></hp:run></hp:p>
  <hp:p><hp:run><hp:ctrl><hp:header id="1"><hp:subList><hp:p><hp:run><hp:t>Running header</hp:t></hp:run></hp:p></hp:subList></hp:header></hp:ctrl></hp:run></hp:p>
  <hp:p><hp:run><hp:ctrl><hp:footer id="2"><hp:subList><hp:p><hp:run><hp:t>Running footer</hp:t></hp:run></hp:p></hp:subList></hp:footer></hp:ctrl></hp:run></hp:p>
</hs:sec>"#
        )
    }

    #[test]
    fn hwpx_budgets_section_scans_before_building_the_document() {
        use crate::core::config::ContentFilterConfig;
        use crate::security::SecurityError;

        let section = r#"<?xml version="1.0" encoding="UTF-8"?>
<hs:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section">
  <hp:p><hp:run><hp:t>Body</hp:t><hp:equation><hp:script>a OVER b</hp:script></hp:equation></hp:run></hp:p>
  <hp:p><hp:run><hp:ctrl><hp:header id="1"><hp:subList><hp:p><hp:run><hp:t>Header</hp:t></hp:run></hp:p></hp:subList></hp:header></hp:ctrl></hp:run></hp:p>
</hs:sec>"#;
        let manifest = hwpx_manifest(1);
        let package = hwpx_package(&[("Contents/content.hpf", &manifest), ("Contents/section0.xml", section)]);
        let config = ExtractionConfig {
            max_archive_depth: 0,
            content_filter: Some(ContentFilterConfig {
                include_headers: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let prepare = |config: &ExtractionConfig| {
            prepare_hwpx(
                &package,
                "application/haansofthwpx",
                config,
                &config.child_for_container(),
            )
            .map(|(document, _)| document)
        };
        let normal = prepare(&config).expect("a normal section should retain body, formula and header");
        assert!(normal.elements.iter().any(|e| e.text == "Body"));
        assert!(normal.elements.iter().any(|e| matches!(e.kind, ElementKind::Formula)));
        assert!(
            normal
                .elements
                .iter()
                .any(|e| e.layer == ContentLayer::Header && e.text == "Header")
        );

        for (limits, expected) in [
            (
                SecurityLimits {
                    max_iterations: 1,
                    ..Default::default()
                },
                SecurityError::TooManyIterations { count: 2, max: 1 },
            ),
            (
                SecurityLimits {
                    max_xml_depth: 2,
                    ..Default::default()
                },
                SecurityError::NestingTooDeep { depth: 3, max: 2 },
            ),
        ] {
            let error = prepare(&ExtractionConfig {
                security_limits: Some(limits),
                ..config.clone()
            })
            .expect_err("the section scan should honor the configured XML budget");
            let crate::XbergError::Security {
                source: Some(source), ..
            } = error
            else {
                panic!("expected section scan to return a typed security error");
            };
            let source = source.downcast_ref::<SecurityError>().expect("security budget error");
            assert_eq!(source.to_string(), expected.to_string());
        }
    }

    async fn extract_hwpx_text(sections: &[&str], headers: bool, footers: bool, filter: bool) -> String {
        use crate::core::config::{ContentFilterConfig, OutputFormat};
        let parts: Vec<String> = sections.iter().map(|body| hwpx_section(body)).collect();
        let manifest = hwpx_manifest(parts.len());
        let names: Vec<String> = (0..parts.len()).map(|n| format!("Contents/section{n}.xml")).collect();
        let mut files = vec![("Contents/content.hpf", manifest.as_str())];
        files.extend(
            names
                .iter()
                .zip(&parts)
                .map(|(name, xml)| (name.as_str(), xml.as_str())),
        );
        let config = ExtractionConfig {
            content_filter: filter.then(|| ContentFilterConfig {
                include_headers: headers,
                include_footers: footers,
                ..Default::default()
            }),
            ..Default::default()
        };
        let doc = HwpxExtractor::new()
            .extract_content(&hwpx_package(&files), "application/haansofthwpx", &config)
            .await
            .unwrap();
        crate::extraction::derive::derive_extraction_result(doc, false, OutputFormat::Plain).content
    }

    #[tokio::test]
    async fn hwpx_extractor_renders_header_and_footer_only_when_the_content_filter_includes_them() {
        for (headers, footers) in [(true, true), (true, false), (false, true), (false, false)] {
            let content = extract_hwpx_text(&["Body one"], headers, footers, true).await;
            assert!(content.contains("Body one"), "{content}");
            assert_eq!(content.contains("Running header"), headers, "{content}");
            assert_eq!(content.contains("Running footer"), footers, "{content}");
            if headers {
                assert!(content.find("Running header").unwrap() > content.find("Body one").unwrap());
            }
        }
        let content = extract_hwpx_text(&["Body one"], true, true, false).await;
        assert!(!content.contains("Running"), "no filter keeps the default: {content}");
    }

    #[tokio::test]
    async fn hwpx_extractor_emits_a_header_repeated_across_sections_once() {
        let content = extract_hwpx_text(&["Body one", "Body two"], true, true, true).await;
        assert!(
            content.contains("Body one") && content.contains("Body two"),
            "{content}"
        );
        assert_eq!(content.matches("Running header").count(), 1, "{content}");
        assert_eq!(content.matches("Running footer").count(), 1, "{content}");
    }

    #[tokio::test]
    async fn hwpx_extractor_keeps_a_paragraph_repeated_inside_one_header() {
        use crate::core::config::ContentFilterConfig;
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><hs:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section">
  <hp:p><hp:run><hp:t>Body</hp:t></hp:run></hp:p>
  <hp:p><hp:run><hp:ctrl><hp:header id="1"><hp:subList><hp:p><hp:run><hp:t>Alpha</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>Beta</hp:t></hp:run></hp:p><hp:p><hp:run><hp:t>Alpha</hp:t></hp:run></hp:p></hp:subList></hp:header></hp:ctrl></hp:run></hp:p>
</hs:sec>"#;
        let manifest = hwpx_manifest(1);
        let package = hwpx_package(&[
            ("Contents/content.hpf", manifest.as_str()),
            ("Contents/section0.xml", xml),
        ]);
        let config = ExtractionConfig {
            content_filter: Some(ContentFilterConfig {
                include_headers: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let doc = HwpxExtractor::new()
            .extract_content(&package, "application/haansofthwpx", &config)
            .await
            .unwrap();
        let header: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| e.layer == ContentLayer::Header)
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(header, ["Alpha", "Beta", "Alpha"]);
    }

    #[test]
    fn hwpx_furniture_scan_turns_a_tab_into_a_space_and_splits_nested_paragraphs() {
        let xml = r#"<hs:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section">
  <hp:p><hp:run><hp:ctrl><hp:header id="1"><hp:subList>
    <hp:p><hp:run><hp:t>Company<hp:tab/>Page 1</hp:t></hp:run></hp:p>
    <hp:p><hp:run><hp:t>Title</hp:t><hp:tbl><hp:tr><hp:tc><hp:subList><hp:p><hp:run><hp:t>Cell</hp:t></hp:run></hp:p></hp:subList></hp:tc></hp:tr></hp:tbl></hp:run></hp:p>
  </hp:subList></hp:header></hp:ctrl></hp:run></hp:p>
</hs:sec>"#;
        let package = hwpx_package(&[("Contents/section0.xml", xml)]);
        let found = collect_section_furniture(
            &mut open_package(&package),
            &mut SecurityBudget::from_limits(&Default::default()),
        )
        .unwrap();
        assert_eq!(
            found,
            vec![(
                ContentLayer::Header,
                vec!["Company Page 1".to_string(), "Title".to_string(), "Cell".to_string()]
            )]
        );
    }

    #[test]
    fn hwpx_footnote_inside_a_dropped_header_does_not_leak() {
        use crate::core::config::ContentFilterConfig;
        let mut header = Paragraph::text("Header note ");
        header
            .content
            .push(InlineContent::Footnote("Secret header footnote".to_string()));
        let mut doc = Document::new();
        let mut section = Section::new(0);
        section.header = Some(vec![header]);
        section.content.push(Block::Paragraph(Paragraph::text("Body text")));
        doc.sections.push(section);
        let filter = ContentFilterConfig {
            include_headers: false,
            include_footers: true,
            ..Default::default()
        };
        let internal = build_hwpx_internal_document_with_furniture(
            doc,
            "application/haansofthwpx",
            &AHashMap::new(),
            &[],
            Some(&filter),
            &SecurityLimits::default(),
        )
        .unwrap();
        assert!(
            internal.elements.iter().all(|e| !e.text.contains("Secret")),
            "{:?}",
            internal.elements.iter().map(|e| &e.text).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_comment_is_printed_as_a_note_that_names_its_author() {
        let mut doc = Document::new();
        let mut section = Section::new(0);
        let mut p = Paragraph::new();
        p.push_text(TextRun::new("See"));
        p.content.push(InlineContent::Comment(unhwp::model::Comment {
            text: "Check this.".to_string(),
            author: Some("Kim".to_string()),
        }));
        section.content.push(Block::Paragraph(p));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let texts: Vec<&str> = internal.elements.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["Comment by Kim: Check this.", "See[^1]"]);
    }

    #[test]
    fn test_footnote_produces_marker_and_definition() {
        let mut doc = Document::new();
        let mut section = Section::new(0);
        let mut p = Paragraph::new();
        p.push_text(TextRun::new("See "));
        p.content.push(InlineContent::Footnote("The note body.".to_string()));
        p.push_text(TextRun::new(" done"));
        section.content.push(Block::Paragraph(p));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let body = internal
            .elements
            .iter()
            .find(|e| e.kind == ElementKind::Paragraph)
            .expect("body paragraph must be present");
        assert_eq!(body.text, "See [^1] done");

        let definition = internal
            .elements
            .iter()
            .find(|e| e.kind == ElementKind::FootnoteDefinition)
            .expect("footnote definition element must be present");
        assert_eq!(definition.text, "The note body.");
        assert_eq!(definition.layer, ContentLayer::Footnote);
    }

    #[test]
    fn test_link_produces_link_annotation_with_correct_offsets() {
        let mut doc = Document::new();
        let mut section = Section::new(0);
        let mut p = Paragraph::new();
        p.push_text(TextRun::new("Go to "));
        p.content.push(InlineContent::Link {
            text: "our site".to_string(),
            url: "https://example.com".to_string(),
        });
        section.content.push(Block::Paragraph(p));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let elem = internal
            .elements
            .iter()
            .find(|e| e.kind == ElementKind::Paragraph)
            .expect("paragraph must be present");
        assert_eq!(elem.text, "Go to our site");
        assert_eq!(elem.annotations.len(), 1);
        let annotation = &elem.annotations[0];
        assert_eq!(annotation.start, 6);
        assert_eq!(annotation.end, 14);
        assert_eq!(
            annotation.kind,
            AnnotationKind::Link {
                url: "https://example.com".to_string(),
                title: None,
            }
        );
    }

    /// An equation is an object, so its LaTeX becomes a formula element and
    /// leaves the paragraph's own text.
    #[test]
    fn test_equation_becomes_a_formula_element() {
        let mut doc = Document::new();
        let mut section = Section::new(0);
        let mut p = Paragraph::new();
        p.push_text(TextRun::new("Result: "));
        p.content.push(InlineContent::Equation(Equation::new("FRAC{a}{b}")));
        section.content.push(Block::Paragraph(p));
        doc.sections.push(section);

        let section_formulas: AHashMap<usize, Vec<(usize, String)>> =
            [(0usize, vec![(0usize, "\\frac{a}{b}".to_string())])]
                .into_iter()
                .collect();
        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &section_formulas);

        let formulas: Vec<&str> = internal
            .elements
            .iter()
            .filter(|e| e.kind == ElementKind::Formula)
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(formulas, vec!["\\frac{a}{b}"]);

        let elem = internal
            .elements
            .iter()
            .find(|e| e.kind == ElementKind::Paragraph)
            .expect("paragraph must be present");
        assert_eq!(elem.text, "Result:");
    }

    /// The spaces that surrounded an equation would meet once it leaves the
    /// text, so the sentence keeps exactly one.
    #[test]
    fn test_removing_an_equation_leaves_one_space() {
        let mut doc = Document::new();
        let mut section = Section::new(0);
        let mut p = Paragraph::new();
        p.push_text(TextRun::new("The ratio is "));
        p.content.push(InlineContent::Equation(Equation::new("x OVER y")));
        p.push_text(TextRun::new(" per unit."));
        section.content.push(Block::Paragraph(p));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let para = internal
            .elements
            .iter()
            .find(|e| e.kind == ElementKind::Paragraph)
            .expect("paragraph must be present");
        assert_eq!(para.text, "The ratio is per unit.");
    }

    /// A paragraph holding nothing but an equation still carries its math: the
    /// formula element stands in for the paragraph that no longer has text.
    #[test]
    fn test_equation_only_paragraph_keeps_its_math() {
        let mut doc = Document::new();
        let mut section = Section::new(0);
        let mut p = Paragraph::new();
        p.content.push(InlineContent::Equation(Equation::new("FRAC{a}{b}")));
        section.content.push(Block::Paragraph(p));
        doc.sections.push(section);

        let section_formulas: AHashMap<usize, Vec<(usize, String)>> =
            [(0usize, vec![(0usize, "\\frac{a}{b}".to_string())])]
                .into_iter()
                .collect();
        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &section_formulas);

        let formulas: Vec<&str> = internal
            .elements
            .iter()
            .filter(|e| e.kind == ElementKind::Formula)
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(formulas, vec!["\\frac{a}{b}"], "the equation survives (#98)");
    }

    #[test]
    fn test_table_header_row_populates_columns_and_cell_content() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        let mut table = Table::new();
        table.has_header = true;
        let mut header_row = TableRow::new();
        header_row.cells.push(TableCell::text("Name"));
        header_row.cells.push(TableCell::text("Age"));
        table.rows.push(header_row);
        let mut data_row = TableRow::new();
        data_row.cells.push(TableCell::text("Alice"));
        data_row.cells.push(TableCell::text("30"));
        table.rows.push(data_row);

        section.content.push(Block::Table(table));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let table_elem = internal
            .elements
            .iter()
            .find(|e| matches!(e.kind, ElementKind::Table { .. }))
            .expect("table element must be present");
        let ElementKind::Table { table_index } = table_elem.kind else {
            unreachable!()
        };
        let extracted_table = &internal.tables[table_index as usize];
        assert_eq!(
            extracted_table.columns,
            Some(vec!["Name".to_string(), "Age".to_string()])
        );
        assert_eq!(
            extracted_table.cells,
            vec![
                vec!["Name".to_string(), "Age".to_string()],
                vec!["Alice".to_string(), "30".to_string()],
            ]
        );
    }

    #[test]
    fn should_keep_cells_in_their_columns_under_a_vertical_merge() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        // 분야 spans two rows, so the second data row starts in column 1.
        let mut table = Table::new();
        table.has_header = true;
        let mut header_row = TableRow::new();
        for text in ["분야", "사업명", "예산"] {
            header_row.cells.push(TableCell::text(text));
        }
        table.rows.push(header_row);
        let mut first_row = TableRow::new();
        let mut group = TableCell::text("디지털");
        group.rowspan = 2;
        first_row.cells.push(group);
        first_row.cells.push(TableCell::text("AI 바우처"));
        first_row.cells.push(TableCell::text("306"));
        table.rows.push(first_row);
        let mut second_row = TableRow::new();
        second_row.cells.push(TableCell::text("클라우드 전환"));
        second_row.cells.push(TableCell::text("9"));
        table.rows.push(second_row);

        section.content.push(Block::Table(table));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let to_strings = |row: &[&str]| row.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            internal.tables[0].cells,
            vec![
                to_strings(&["분야", "사업명", "예산"]),
                to_strings(&["디지털", "AI 바우처", "306"]),
                to_strings(&["", "클라우드 전환", "9"]),
            ]
        );
    }

    #[test]
    fn should_leave_positions_covered_by_a_horizontal_merge_empty() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        let mut table = Table::new();
        table.has_header = true;
        let mut header_row = TableRow::new();
        let mut title = TableCell::text("구분");
        title.rowspan = 2;
        header_row.cells.push(title);
        let mut period = TableCell::text("상반기");
        period.colspan = 2;
        header_row.cells.push(period);
        table.rows.push(header_row);
        let mut month_row = TableRow::new();
        month_row.cells.push(TableCell::text("1월"));
        month_row.cells.push(TableCell::text("2월"));
        table.rows.push(month_row);
        let mut data_row = TableRow::new();
        for text in ["매출", "10", "20"] {
            data_row.cells.push(TableCell::text(text));
        }
        table.rows.push(data_row);

        section.content.push(Block::Table(table));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let to_strings = |row: &[&str]| row.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            internal.tables[0].cells,
            vec![
                to_strings(&["구분", "상반기", ""]),
                to_strings(&["", "1월", "2월"]),
                to_strings(&["매출", "10", "20"]),
            ]
        );
    }

    #[test]
    fn should_keep_row_order_and_warn_when_a_grid_exceeds_the_cell_limit() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        // 101 rows of one cell spanning 1,000 columns: 101,000 grid positions.
        let mut table = Table::new();
        for index in 0..101 {
            let mut row = TableRow::new();
            let mut cell = TableCell::text(format!("row {index}"));
            cell.colspan = 1_000;
            row.cells.push(cell);
            table.rows.push(row);
        }

        section.content.push(Block::Table(table));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let cells = &internal.tables[0].cells;
        assert_eq!(cells.len(), 101);
        assert_eq!(cells[0], vec!["row 0".to_string()]);
        assert_eq!(cells[100], vec!["row 100".to_string()]);
        assert!(
            internal
                .processing_warnings
                .iter()
                .any(|w| w.message.contains("grid limit")),
            "a warning must explain why the merged-cell positions were not kept"
        );
    }

    #[test]
    fn should_lay_out_a_grid_of_exactly_the_cell_limit() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        // 100 rows of one cell spanning 1,000 columns: 100,000 grid positions, the limit.
        let mut table = Table::new();
        for index in 0..100 {
            let mut row = TableRow::new();
            let mut cell = TableCell::text(format!("row {index}"));
            cell.colspan = 1_000;
            row.cells.push(cell);
            table.rows.push(row);
        }

        section.content.push(Block::Table(table));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let cells = &internal.tables[0].cells;
        assert_eq!(cells.len(), 100);
        assert_eq!(cells[0].len(), 1_000, "each row is laid out on the 1,000-column grid");
        assert_eq!(cells[99][0], "row 99");
        assert!(
            !internal
                .processing_warnings
                .iter()
                .any(|w| w.message.contains("grid limit")),
            "a grid at the limit is within it"
        );
    }

    #[test]
    fn should_not_lay_out_a_wide_row_that_exceeds_the_cell_limit() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        // One row of 30,000 cells spanning 1,000 columns each: a 30,000,000-column grid
        // that is refused from the declared spans, before it is laid out.
        let mut table = Table::new();
        let mut row = TableRow::new();
        for index in 0..30_000 {
            let mut cell = TableCell::text(format!("c{index}"));
            cell.colspan = 1_000;
            row.cells.push(cell);
        }
        table.rows.push(row);

        section.content.push(Block::Table(table));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let cells = &internal.tables[0].cells;
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].len(), 30_000, "the cells are kept in row order");
        assert_eq!(cells[0][29_999], "c29999");
        assert!(
            internal
                .processing_warnings
                .iter()
                .any(|w| w.message.contains("grid limit"))
        );
    }

    #[test]
    fn should_bound_the_grid_width_by_row_spans_and_vertical_merges() {
        // Row 0: a cell spanning two rows and three columns, then one cell.
        // Row 1: two cells. Laid out, the table is 4 columns wide.
        let mut table = Table::new();
        let mut first = TableRow::new();
        let mut merged = TableCell::text("merged");
        merged.rowspan = 2;
        merged.colspan = 3;
        first.cells.push(merged);
        first.cells.push(TableCell::text("a"));
        let mut second = TableRow::new();
        second.cells.push(TableCell::text("b"));
        table.rows.push(first);
        table.rows.push(second);

        assert_eq!(table.column_count(), 4);
        assert!(grid_width_bound(&table) >= table.column_count());
        assert_eq!(
            grid_width_bound(&table),
            7,
            "widest row (3 + 1) plus the vertical merge (3)"
        );
    }

    #[test]
    fn test_table_without_header_leaves_columns_unset() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        let mut table = Table::new();
        table.has_header = false;
        let mut row = TableRow::new();
        row.cells.push(TableCell::text("A"));
        table.rows.push(row);

        section.content.push(Block::Table(table));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let table_elem = internal
            .elements
            .iter()
            .find(|e| matches!(e.kind, ElementKind::Table { .. }))
            .expect("table element must be present");
        let ElementKind::Table { table_index } = table_elem.kind else {
            unreachable!()
        };
        assert_eq!(internal.tables[table_index as usize].columns, None);
    }

    #[test]
    fn should_push_a_table_nested_in_a_cell_after_the_table_that_holds_it() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        let row_of = |texts: &[&str]| {
            let mut row = TableRow::new();
            for text in texts {
                row.cells.push(TableCell::text(*text));
            }
            row
        };
        let mut inner = Table::new();
        inner.rows.push(row_of(&["항목", "금액"]));
        inner.rows.push(row_of(&["인건비", "120"]));

        let mut outer = Table::new();
        outer.rows.push(row_of(&["구분", "내역"]));
        let mut detail_row = row_of(&["예산"]);
        let mut holder = TableCell::text("세부 내역");
        holder.nested_tables.push(inner);
        detail_row.cells.push(holder);
        outer.rows.push(detail_row);

        section.content.push(Block::Table(outer));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let to_strings = |row: &[&str]| row.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(internal.tables.len(), 2);
        assert_eq!(
            internal.tables[0].cells,
            vec![to_strings(&["구분", "내역"]), to_strings(&["예산", "세부 내역"])]
        );
        assert_eq!(
            internal.tables[1].cells,
            vec![to_strings(&["항목", "금액"]), to_strings(&["인건비", "120"])]
        );
    }

    #[test]
    fn hwpx_table_grids_share_the_configured_cell_budget() {
        let document = || {
            let mut outer = Table::new();
            let mut first = TableRow::new();
            let mut spanning = TableCell::text("A");
            spanning.rowspan = 2;
            first.cells.push(spanning);
            let mut holder = TableCell::text("B");
            let mut inner = Table::new();
            let mut inner_row = TableRow::new();
            inner_row.cells.push(TableCell::text("D"));
            inner.rows.push(inner_row);
            holder.nested_tables.push(inner);
            first.cells.push(holder);
            outer.rows.push(first);
            let mut second = TableRow::new();
            second.cells.push(TableCell::text("C"));
            outer.rows.push(second);
            let mut section = Section::new(0);
            section.content.push(Block::Table(outer));
            let mut doc = Document::new();
            doc.sections.push(section);
            doc
        };
        let extract = |max_table_cells| {
            let limits = SecurityLimits {
                max_table_cells,
                ..SecurityLimits::default()
            };
            build_hwpx_internal_document_with_furniture(
                document(),
                "application/haansofthwpx",
                &AHashMap::new(),
                &[],
                None,
                &limits,
            )
        };
        for limit in [3, 4] {
            assert!(matches!(extract(limit), Err(crate::XbergError::Security { .. })));
        }
        let doc = extract(5).unwrap();
        assert_eq!(doc.tables.len(), 2);
        assert_eq!(doc.tables[0].cells, vec![vec!["A", "B"], vec!["", "C"]]);
        assert_eq!(doc.tables[1].cells, vec![vec!["D"]]);
    }

    #[test]
    fn should_keep_each_nested_table_header_flag_and_skip_empty_nested_tables() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        let mut inner = Table::new();
        inner.has_header = false;
        let mut inner_row = TableRow::new();
        inner_row.cells.push(TableCell::text("a"));
        inner_row.cells.push(TableCell::text("b"));
        inner.rows.push(inner_row);

        let mut outer = Table::new();
        outer.has_header = true;
        let mut header = TableRow::new();
        header.cells.push(TableCell::text("구분"));
        let mut holder = TableCell::text("내역");
        holder.nested_tables.push(Table::new()); // no rows: nothing to extract
        holder.nested_tables.push(inner);
        header.cells.push(holder);
        outer.rows.push(header);

        section.content.push(Block::Table(outer));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        assert_eq!(internal.tables.len(), 2, "the empty nested table is skipped");
        assert_eq!(
            internal.tables[0].columns,
            Some(vec!["구분".to_string(), "내역".to_string()]),
            "the outer table keeps its header"
        );
        assert_eq!(internal.tables[1].columns, None, "the nested table has none");
        assert_eq!(internal.tables[1].cells, vec![vec!["a".to_string(), "b".to_string()]]);
    }

    #[test]
    fn should_lay_out_a_nested_table_by_its_merged_cells_like_a_top_level_table() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        // The nested table has a vertical merge, so its second row starts in column 1.
        let mut inner = Table::new();
        let mut first = TableRow::new();
        let mut group = TableCell::text("디지털");
        group.rowspan = 2;
        first.cells.push(group);
        first.cells.push(TableCell::text("AI 바우처"));
        let mut second = TableRow::new();
        second.cells.push(TableCell::text("클라우드 전환"));
        inner.rows.push(first);
        inner.rows.push(second);

        let mut outer = Table::new();
        let mut row = TableRow::new();
        let mut holder = TableCell::text("내역");
        holder.nested_tables.push(inner);
        row.cells.push(holder);
        outer.rows.push(row);

        section.content.push(Block::Table(outer));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let to_strings = |row: &[&str]| row.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(internal.tables.len(), 2);
        assert_eq!(
            internal.tables[1].cells,
            vec![to_strings(&["디지털", "AI 바우처"]), to_strings(&["", "클라우드 전환"])]
        );
    }

    #[test]
    fn should_apply_the_grid_limit_to_a_nested_table() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        let mut inner = Table::new();
        let mut inner_row = TableRow::new();
        for index in 0..30_000 {
            let mut cell = TableCell::text(format!("c{index}"));
            cell.colspan = 1_000;
            inner_row.cells.push(cell);
        }
        inner.rows.push(inner_row);

        let mut outer = Table::new();
        let mut row = TableRow::new();
        let mut holder = TableCell::text("holder");
        holder.nested_tables.push(inner);
        row.cells.push(holder);
        outer.rows.push(row);

        section.content.push(Block::Table(outer));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        assert_eq!(internal.tables.len(), 2);
        assert_eq!(
            internal.tables[1].cells[0].len(),
            30_000,
            "the cells are kept in row order"
        );
        assert!(
            internal
                .processing_warnings
                .iter()
                .any(|w| w.message.contains("grid limit"))
        );
    }

    #[test]
    fn test_table_cell_footnote_is_extracted_not_dropped() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        let mut table = Table::new();
        let mut row = TableRow::new();
        let mut cell = TableCell::new();
        let mut cell_para = Paragraph::new();
        cell_para.content.push(InlineContent::Footnote("cell note".to_string()));
        cell_para.push_text(TextRun::new("cell body"));
        cell.content.push(cell_para);
        row.cells.push(cell);
        table.rows.push(row);

        section.content.push(Block::Table(table));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let definition = internal
            .elements
            .iter()
            .find(|e| e.kind == ElementKind::FootnoteDefinition)
            .expect("footnote inside a table cell must still produce a definition");
        assert_eq!(definition.text, "cell note");
    }

    fn hwpx_warnings(doc: &InternalDocument) -> Vec<String> {
        doc.processing_warnings
            .iter()
            .filter(|w| w.source == HWPX_WARNING_SOURCE)
            .map(|w| w.message.to_string())
            .collect()
    }

    /// #171: an `InlineContent::Image` whose `id` has no entry in
    /// `doc.resources` cannot be resolved to binary data and is dropped
    /// entirely (no image element, no placeholder).
    #[test]
    fn should_warn_when_image_resource_id_is_missing_from_resources() {
        let mut doc = Document::new();
        let mut section = Section::new(0);
        let mut p = Paragraph::new();
        p.content
            .push(InlineContent::Image(unhwp::model::ImageRef::new("bin0")));
        section.content.push(Block::Paragraph(p));
        doc.sections.push(section);
        // Deliberately leave `doc.resources` empty: "bin0" is never registered.

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let warnings = hwpx_warnings(&internal);
        assert_eq!(warnings.len(), 1, "expected exactly one hwpx warning, got {warnings:?}");
        assert!(
            warnings[0].contains("bin0") && warnings[0].contains("could not be extracted"),
            "warning must name the unresolved image id, got {warnings:?}"
        );
        assert!(
            internal.images.is_empty(),
            "an unresolved image must not produce an image element"
        );
    }

    /// A resolvable image (its id present in `doc.resources`) must not warn.
    #[test]
    fn should_not_warn_when_image_resource_resolves() {
        let mut doc = Document::new();
        doc.resources.insert(
            "bin0".to_string(),
            unhwp::model::Resource::new(unhwp::model::ResourceType::Image, vec![0x89, 0x50, 0x4E, 0x47]),
        );
        let mut section = Section::new(0);
        let mut p = Paragraph::new();
        p.content
            .push(InlineContent::Image(unhwp::model::ImageRef::new("bin0")));
        section.content.push(Block::Paragraph(p));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        assert!(
            hwpx_warnings(&internal).is_empty(),
            "a resolvable image must not warn, got {:?}",
            hwpx_warnings(&internal)
        );
    }

    #[test]
    fn should_resolve_image_resource_when_filename_has_an_extension() {
        let mut doc = Document::new();
        doc.resources.insert(
            "BIN0001.png".to_string(),
            unhwp::model::Resource::new(unhwp::model::ResourceType::Image, vec![0x89, 0x50, 0x4E, 0x47]),
        );
        let mut section = Section::new(0);
        let mut paragraph = Paragraph::new();
        paragraph
            .content
            .push(InlineContent::Image(unhwp::model::ImageRef::new("BIN0001")));
        section.content.push(Block::Paragraph(paragraph));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        assert_eq!(internal.images.len(), 1);
        assert!(hwpx_warnings(&internal).is_empty());
    }

    #[test]
    fn should_warn_instead_of_choosing_an_ambiguous_image_filename_stem() {
        let mut doc = Document::new();
        for filename in ["BIN0001.png", "BIN0001.jpg"] {
            doc.resources.insert(
                filename.to_string(),
                unhwp::model::Resource::new(unhwp::model::ResourceType::Image, vec![0x89, 0x50, 0x4E, 0x47]),
            );
        }
        let mut section = Section::new(0);
        let mut paragraph = Paragraph::new();
        paragraph
            .content
            .push(InlineContent::Image(unhwp::model::ImageRef::new("BIN0001")));
        section.content.push(Block::Paragraph(paragraph));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        assert!(internal.images.is_empty());
        assert_eq!(hwpx_warnings(&internal).len(), 1);
        assert!(hwpx_warnings(&internal)[0].contains("ambiguous"));
    }

    #[test]
    fn should_prefer_an_exact_image_resource_key_over_filename_stem_fallbacks() {
        let mut doc = Document::new();
        doc.resources.insert(
            "BIN0001".to_string(),
            unhwp::model::Resource::new(unhwp::model::ResourceType::Image, vec![1]),
        );
        for filename in ["BIN0001.png", "BIN0001.jpg"] {
            doc.resources.insert(
                filename.to_string(),
                unhwp::model::Resource::new(unhwp::model::ResourceType::Image, vec![2]),
            );
        }
        let mut section = Section::new(0);
        let mut paragraph = Paragraph::new();
        paragraph
            .content
            .push(InlineContent::Image(unhwp::model::ImageRef::new("BIN0001")));
        section.content.push(Block::Paragraph(paragraph));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        assert_eq!(internal.images.len(), 1);
        assert_eq!(internal.images[0].data.as_ref(), &[1]);
        assert!(hwpx_warnings(&internal).is_empty());
    }

    /// #171: `build_paragraph_content`'s `InlineContent::Image` arm is a no-op
    /// everywhere; only the top-level section/paragraph loop performs the
    /// second pass that actually resolves and pushes an image element. A
    /// table cell never gets that second pass, so an image inside a cell is
    /// dropped outright.
    #[test]
    fn should_warn_when_table_cell_contains_an_image() {
        let mut doc = Document::new();
        doc.resources.insert(
            "bin0".to_string(),
            unhwp::model::Resource::new(unhwp::model::ResourceType::Image, vec![0x89, 0x50, 0x4E, 0x47]),
        );
        let mut section = Section::new(0);

        let mut table = Table::new();
        let mut row = TableRow::new();
        let mut cell = TableCell::new();
        let mut cell_para = Paragraph::new();
        cell_para
            .content
            .push(InlineContent::Image(unhwp::model::ImageRef::new("bin0")));
        cell.content.push(cell_para);
        row.cells.push(cell);
        table.rows.push(row);

        section.content.push(Block::Table(table));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        let warnings = hwpx_warnings(&internal);
        assert_eq!(warnings.len(), 1, "expected exactly one hwpx warning, got {warnings:?}");
        assert!(
            warnings[0].contains("table cell") && warnings[0].contains("not extracted"),
            "warning must describe the dropped table-cell image, got {warnings:?}"
        );
        assert!(
            internal.images.is_empty(),
            "an image inside a table cell must not produce an image element"
        );
    }

    /// An ordinary table with only text cells must not warn.
    #[test]
    fn should_not_warn_for_table_with_only_text_cells() {
        let mut doc = Document::new();
        let mut section = Section::new(0);

        let mut table = Table::new();
        let mut row = TableRow::new();
        row.cells.push(TableCell::text("Alice"));
        row.cells.push(TableCell::text("30"));
        table.rows.push(row);

        section.content.push(Block::Table(table));
        doc.sections.push(section);

        let internal = build_hwpx_internal_document(doc, "application/haansofthwpx", &AHashMap::new());

        assert!(
            hwpx_warnings(&internal).is_empty(),
            "a table with only text cells must not warn, got {:?}",
            hwpx_warnings(&internal)
        );
    }

    #[test]
    fn test_hwpx_extractor_plugin_interface() {
        let extractor = HwpxExtractor::new();
        assert_eq!(extractor.name(), "hwpx-extractor");
        assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(extractor.priority(), 50);
        assert_eq!(extractor.supported_mime_types(), &["application/haansofthwpx"]);
    }

    #[test]
    fn test_hwpx_extractor_initialize_shutdown() {
        let extractor = HwpxExtractor::new();
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[tokio::test]
    async fn test_hwpx_extract_real_document() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../test_documents/hwpx/simple.hwpx");
        let content = std::fs::read(path).expect("test_documents/hwpx/simple.hwpx must exist");
        let extractor = HwpxExtractor::new();
        let result = extractor
            .extract_content(&content, "application/haansofthwpx", &ExtractionConfig::default())
            .await
            .expect("extraction of simple.hwpx must succeed");

        let text = result.content();
        assert!(
            text.contains("Hello from HWPX document"),
            "expected body text not found; got: {text}"
        );
    }

    #[tokio::test]
    async fn test_hwpx_extract_corrupted_returns_err() {
        let extractor = HwpxExtractor::new();
        let result = extractor
            .extract_content(b"not a zip", "application/haansofthwpx", &ExtractionConfig::default())
            .await;
        assert!(result.is_err(), "corrupted input must return Err, not panic");
    }

    fn make_zip_with_ratio(uncompressed_len: usize) -> Vec<u8> {
        use std::io::Write as _;
        let mut buf = std::io::Cursor::new(Vec::new());
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("content.hml", opts).unwrap();
        zw.write_all(&vec![0u8; uncompressed_len]).unwrap();
        zw.finish().unwrap();
        buf.into_inner()
    }

    fn make_zip_with_n_files(n: usize) -> Vec<u8> {
        use std::io::Write as _;
        let mut buf = std::io::Cursor::new(Vec::new());
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
        for i in 0..n {
            zw.start_file(format!("f{i}.bin"), opts).unwrap();
            zw.write_all(b"x").unwrap();
        }
        zw.finish().unwrap();
        buf.into_inner()
    }

    #[tokio::test]
    async fn test_hwpx_rejects_zip_bomb_default_limits() {
        let zip_bytes = make_zip_with_ratio(32 * 1024 * 1024);
        let extractor = HwpxExtractor::new();
        let result = extractor
            .extract_content(&zip_bytes, "application/haansofthwpx", &ExtractionConfig::default())
            .await;
        assert!(result.is_err(), "default limits must block a >100:1 zip bomb");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("ZIP bomb") || err.contains("ratio") || err.contains("validation"),
            "error should mention bomb/ratio/validation, got: {err}"
        );
    }

    #[tokio::test]
    async fn test_hwpx_rejects_zip_bomb() {
        use crate::security::SecurityLimits;
        let zip_bytes = make_zip_with_ratio(32 * 1024 * 1024);
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_compression_ratio: 1,
                ..SecurityLimits::default()
            }),
            ..ExtractionConfig::default()
        };
        let extractor = HwpxExtractor::new();
        let result = extractor
            .extract_content(&zip_bytes, "application/haansofthwpx", &config)
            .await;
        assert!(result.is_err(), "zip bomb must be rejected");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("ZIP bomb") || err.contains("ratio") || err.contains("validation"),
            "error should mention bomb/ratio/validation, got: {err}"
        );
    }

    #[tokio::test]
    async fn test_hwpx_rejects_oversized_file() {
        use crate::security::SecurityLimits;
        let limits = SecurityLimits {
            max_archive_size: 10,
            ..SecurityLimits::default()
        };
        let config = ExtractionConfig {
            security_limits: Some(limits),
            ..ExtractionConfig::default()
        };
        let oversized = vec![0u8; 11];
        let extractor = HwpxExtractor::new();
        let result = extractor
            .extract_content(&oversized, "application/haansofthwpx", &config)
            .await;
        assert!(result.is_err(), "oversized file must be rejected");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("size limit") || err.contains("validation"),
            "error should mention size limit, got: {err}"
        );
    }

    #[tokio::test]
    async fn test_hwpx_rejects_too_many_files() {
        use crate::security::SecurityLimits;
        let zip_bytes = make_zip_with_n_files(3);
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_files_in_archive: 2,
                ..SecurityLimits::default()
            }),
            ..ExtractionConfig::default()
        };
        let extractor = HwpxExtractor::new();
        let result = extractor
            .extract_content(&zip_bytes, "application/haansofthwpx", &config)
            .await;
        assert!(result.is_err(), "archive exceeding file-count limit must be rejected");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("files") || err.contains("count") || err.contains("validation"),
            "error should mention file count, got: {err}"
        );
    }

    #[tokio::test]
    async fn test_hwpx_valid_zip_passes_security_check() {
        use crate::security::SecurityLimits;
        let zip_bytes = make_zip_with_ratio(1024);
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_compression_ratio: 10_000,
                max_archive_size: 10 * 1024 * 1024,
                max_files_in_archive: 1_000,
                ..SecurityLimits::default()
            }),
            ..ExtractionConfig::default()
        };
        let extractor = HwpxExtractor::new();
        let result = extractor
            .extract_content(&zip_bytes, "application/haansofthwpx", &config)
            .await;
        let is_parse_err = match &result {
            Err(e) => {
                let msg = e.to_string();
                !msg.contains("ZIP bomb")
                    && !msg.contains("ratio")
                    && !msg.contains("size limit")
                    && !msg.contains("too many files")
            }
            Ok(_) => true,
        };
        assert!(
            is_parse_err,
            "security validator must not reject a safe ZIP; got: {result:?}"
        );
    }

    #[tokio::test]
    async fn should_publish_package_dates_as_rfc_3339_or_keep_them_as_written() {
        for (stated, published, kept) in [
            ("2024-01-15T10:30:00", Some("2024-01-15T10:30:00Z"), None),
            ("some Tuesday", None, Some("some Tuesday")),
        ] {
            let manifest = format!(
                r#"<opf:package xmlns:opf="http://www.idpf.org/2007/opf/"><opf:metadata><opf:date>{stated}</opf:date><opf:modified>{stated}</opf:modified></opf:metadata></opf:package>"#
            );
            let section = r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph"><hp:p><hp:run><hp:t>Body</hp:t></hp:run></hp:p></hs:sec>"#;
            let package = hwpx_package(&[
                ("Contents/content.hpf", manifest.as_str()),
                ("Contents/section0.xml", section),
            ]);

            let metadata = HwpxExtractor
                .extract_content(&package, "application/haansofthwpx", &ExtractionConfig::default())
                .await
                .expect("the package extracts")
                .metadata;

            assert_eq!(metadata.created_at.as_deref(), published, "{stated}");
            assert_eq!(metadata.modified_at.as_deref(), published, "{stated}");
            for key in ["source_date", "source_modified_date"] {
                let value = metadata.additional.get(key).and_then(|value| value.as_str());
                assert_eq!(value, kept, "{stated} {key}");
            }
        }
    }

    #[test]
    fn should_publish_a_modified_date_as_rfc_3339_or_keep_it_as_written() {
        for (stated, published, kept) in [
            ("2024-02-20", Some("2024-02-20T00:00:00Z"), None),
            ("some Tuesday", None, Some("some Tuesday")),
        ] {
            let mut metadata = crate::types::metadata::Metadata::default();
            record_dates(&mut metadata, None, Some(stated));
            assert_eq!(metadata.modified_at.as_deref(), published, "{stated}");
            let source = metadata.additional.get("source_modified_date");
            assert_eq!(source.and_then(|value| value.as_str()), kept, "{stated}");
        }
    }
}
