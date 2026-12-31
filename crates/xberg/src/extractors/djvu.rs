//! DjVu text layer extractor.
//!
//! A DjVu page is a set of image layers and, when the file was OCRed or converted from text, a
//! hidden text chunk (`TXTa`, or `TXTz` when compressed). This extractor reads that stored text in
//! page order from single-page files and bundled documents. It does not decode the page images: a
//! page without a text chunk adds no content and is reported in a processing warning, so a scan
//! without any text layer yields an empty document with its page count.
//!
//! A damaged page is skipped with a warning while another page still has text. Decompressed text
//! counts towards `max_content_size`, chunks and decoding work towards `max_iterations`, and pages
//! towards `max_pages`.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::diagnostics::{push_lossy_decode_warning, push_warning};
use crate::core::mime::DJVU_MIME_TYPE;
use crate::error::XbergError;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, SecurityError, enforce_page_count};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::{Metadata, PageStructure, PageUnitType};
use async_trait::async_trait;
use std::borrow::Cow;

mod bzz;

const WARNING_SOURCE: &str = "djvu";
const MAGIC: &[u8] = b"AT&T";
const CHUNK_ID_BYTES: usize = 4;
const CHUNK_HEADER_BYTES: usize = 8;
const DIRECTORY_BUNDLED: u8 = 0x80;
const DIRECTORY_VERSION: u8 = 1;
const DIRECTORY_HEADER_BYTES: usize = 3;
const DIRECTORY_OFFSET_BYTES: usize = 4;
const TEXT_LENGTH_BYTES: usize = 3;
/// Characters that end a column, a region and a paragraph in the stored text.
const BLOCK_SEPARATORS: [char; 3] = ['\u{b}', '\u{1d}', '\u{1f}'];

#[cfg_attr(alef, alef(skip))]
pub(crate) struct DjvuExtractor;

impl Plugin for DjvuExtractor {
    fn name(&self) -> &str {
        "djvu-extractor"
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

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for DjvuExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract(content, mime_type, config)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[DJVU_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

/// An IFF chunk. `data` stops at the end of the input when the chunk is truncated.
struct Chunk<'a> {
    id: &'a [u8],
    data: &'a [u8],
    truncated: bool,
}

impl<'a> Chunk<'a> {
    /// Read the chunk at the start of `input` and move `input` past it.
    fn read(input: &mut &'a [u8]) -> Option<Self> {
        let source = *input;
        let (header, body) = source.split_at_checked(CHUNK_HEADER_BYTES)?;
        let (id, size) = header.split_at(CHUNK_ID_BYTES);
        let size = big_endian(size);
        let data = &body[..size.min(body.len())];
        // Chunks start at even offsets.
        *input = body.get(size.saturating_add(size % 2)..).unwrap_or_default();
        Some(Self {
            id,
            data,
            truncated: data.len() < size,
        })
    }

    /// Split a `FORM` chunk into its type and its nested chunks.
    fn form(&self) -> Option<(&'a [u8], &'a [u8])> {
        (self.id == b"FORM").then(|| self.data.split_at_checked(CHUNK_ID_BYTES))?
    }
}

fn big_endian(bytes: &[u8]) -> usize {
    bytes.iter().fold(0, |value, &byte| (value << 8) | usize::from(byte))
}

enum PageText<'a> {
    Stored(Cow<'a, [u8]>),
    Missing,
    Damaged,
}

fn page_text<'a>(page: &Chunk<'a>, budget: &mut SecurityBudget) -> std::result::Result<PageText<'a>, SecurityError> {
    let Some((_, mut chunks)) = page.form() else {
        return Ok(PageText::Damaged);
    };
    let text = loop {
        budget.step()?;
        let Some(chunk) = Chunk::read(&mut chunks) else {
            return Ok(if page.truncated {
                PageText::Damaged
            } else {
                PageText::Missing
            });
        };
        if chunk.truncated {
            return Ok(PageText::Damaged);
        }
        match chunk.id {
            b"TXTa" => {
                budget.account_text(chunk.data.len())?;
                break Some(Cow::Borrowed(chunk.data));
            }
            b"TXTz" => break bzz::decode(chunk.data, budget)?.map(Cow::Owned),
            _ => {}
        }
    };
    Ok(text.and_then(stored_text).map_or(PageText::Damaged, PageText::Stored))
}

/// Cut a text chunk down to its text. The zone tree after it only repeats the text's structure,
/// with coordinates.
fn stored_text(chunk: Cow<'_, [u8]>) -> Option<Cow<'_, [u8]>> {
    let end = TEXT_LENGTH_BYTES + big_endian(chunk.get(..TEXT_LENGTH_BYTES)?);
    chunk.get(TEXT_LENGTH_BYTES..end)?;
    Some(match chunk {
        Cow::Borrowed(bytes) => Cow::Borrowed(&bytes[TEXT_LENGTH_BYTES..end]),
        Cow::Owned(mut bytes) => {
            bytes.truncate(end);
            bytes.drain(..TEXT_LENGTH_BYTES);
            Cow::Owned(bytes)
        }
    })
}

/// The offsets of a bundled document's components, in directory order.
fn component_offsets(mut chunks: &[u8]) -> Result<impl Iterator<Item = usize>> {
    let directory = Chunk::read(&mut chunks)
        .filter(|chunk| chunk.id == b"DIRM")
        .ok_or_else(|| XbergError::parsing("DjVu document has no component directory"))?;
    let damaged = || XbergError::parsing("DjVu component directory is damaged");
    let (header, offsets) = directory
        .data
        .split_at_checked(DIRECTORY_HEADER_BYTES)
        .ok_or_else(damaged)?;
    if header[0] & !DIRECTORY_BUNDLED != DIRECTORY_VERSION {
        return Err(XbergError::parsing("Unsupported DjVu component directory version"));
    }
    if header[0] & DIRECTORY_BUNDLED == 0 {
        return Err(XbergError::parsing(
            "Indirect DjVu documents store their pages in separate files; convert the document to a bundled file first",
        ));
    }
    let offsets = offsets
        .get(..big_endian(&header[1..]) * DIRECTORY_OFFSET_BYTES)
        .ok_or_else(damaged)?;
    let (offsets, _) = offsets.as_chunks::<DIRECTORY_OFFSET_BYTES>();
    Ok(offsets.iter().map(|offset| big_endian(offset)))
}

#[derive(Default)]
struct PageCounts {
    total: usize,
    missing: usize,
    damaged: usize,
}

fn push_page(
    page: &Chunk<'_>,
    builder: &mut InternalDocumentBuilder,
    counts: &mut PageCounts,
    lossy: &mut bool,
    budget: &mut SecurityBudget,
) -> Result<()> {
    let bytes = match page_text(page, budget)? {
        PageText::Stored(bytes) => bytes,
        PageText::Missing => {
            counts.missing += 1;
            return Ok(());
        }
        PageText::Damaged => {
            counts.damaged += 1;
            return Ok(());
        }
    };
    let text = String::from_utf8_lossy(&bytes);
    *lossy |= matches!(text, Cow::Owned(_));
    let page_number = u32::try_from(counts.total).ok();
    for block in text
        .split(BLOCK_SEPARATORS)
        .map(str::trim)
        .filter(|block| !block.is_empty())
    {
        budget.step()?;
        builder.push_paragraph(block, Vec::new(), page_number, None);
    }
    Ok(())
}

fn extract(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
    let max_pages = config.security_limits.as_ref().and_then(|limits| limits.max_pages);
    let mut budget = SecurityBudget::from_config(config);
    let mut builder = InternalDocumentBuilder::new("djvu");
    let mut counts = PageCounts::default();
    let mut lossy = false;

    let invalid = || XbergError::parsing("Invalid DjVu container");
    let root = content
        .strip_prefix(MAGIC)
        .and_then(|mut chunks| Chunk::read(&mut chunks))
        .ok_or_else(invalid)?;
    match root.form().ok_or_else(invalid)? {
        (b"DJVU", _) => {
            counts.total = 1;
            enforce_page_count(counts.total, max_pages)?;
            push_page(&root, &mut builder, &mut counts, &mut lossy, &mut budget)?;
        }
        (b"DJVM", chunks) => {
            for offset in component_offsets(chunks)? {
                budget.step()?;
                let component = content.get(offset..).and_then(|mut input| Chunk::read(&mut input));
                let form = component.as_ref().and_then(Chunk::form);
                // Shared data and thumbnails are not pages. A component that cannot be read counts
                // as one, so the pages after it keep their numbers.
                if form.is_some_and(|(kind, _)| kind != b"DJVU") {
                    continue;
                }
                counts.total += 1;
                enforce_page_count(counts.total, max_pages)?;
                match component {
                    Some(page) => push_page(&page, &mut builder, &mut counts, &mut lossy, &mut budget)?,
                    None => counts.damaged += 1,
                }
            }
        }
        _ => return Err(XbergError::parsing("DjVu file holds shared data without a page")),
    }

    if counts.total == 0 {
        return Err(XbergError::parsing("DjVu document has no pages"));
    }
    builder.set_metadata(Metadata {
        pages: Some(PageStructure {
            total_count: u32::try_from(counts.total).unwrap_or(u32::MAX),
            unit_type: PageUnitType::Page,
            boundaries: Vec::new(),
            pages: Vec::new(),
        }),
        ..Default::default()
    });
    let mut document = builder.build();
    if counts.damaged > 0 && document.elements.is_empty() {
        return Err(XbergError::parsing(format!(
            "No DjVu text could be read: {} of {} pages are damaged or truncated",
            counts.damaged, counts.total
        )));
    }
    document.mime_type = mime_type.to_string();
    let warnings = &mut document.processing_warnings;
    if counts.missing > 0 {
        push_warning(
            warnings,
            WARNING_SOURCE,
            format!(
                "{} of {} DjVu pages have no stored text layer; page images are not decoded",
                counts.missing, counts.total
            ),
        );
    }
    if counts.damaged > 0 {
        push_warning(
            warnings,
            WARNING_SOURCE,
            format!(
                "Skipped {} of {} DjVu pages because they are damaged or truncated",
                counts.damaged, counts.total
            ),
        );
    }
    if lossy {
        push_lossy_decode_warning(warnings, WARNING_SOURCE, "DjVu text layer");
    }
    Ok(document)
}
