//! Shared utilities for Markdown and MDX extractors.
//!
//! Provides the data-URI image decoding used by both the Markdown and MDX extractors while they
//! build their `InternalDocument`, and the footnote-reference queue they share with the Djot
//! extractor.

use crate::core::config::ExtractionConfig;
use crate::types::ExtractedImage;
use crate::types::internal::{
    INLINE_IMAGE_MARK, MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE, MARKDOWN_INLINE_IMAGES_ATTRIBUTE, MarkdownInlineImage,
    MarkdownInlineImages,
};
use crate::types::internal_builder::InternalDocumentBuilder;
use base64::Engine;
use bytes::Bytes;
use std::borrow::Cow;

/// The open block a footnote reference was read in: the block whose text surrounds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FootnoteRefHolder {
    Heading,
    Paragraph,
    /// A list item at this nesting depth, so a sublist item never takes its parent's references.
    ListItem(usize),
    Table,
    TableCaption,
    DefinitionTerm,
    DefinitionDescription,
}

/// Footnote references waiting for the block that holds them.
///
/// These extractors push a block when it closes, and renderers attach a `FootnoteRef` to the
/// block it follows. A reference pushed the moment it was read therefore landed on the block
/// before. Each reference waits for its own holder: a list item's reference still follows that
/// item when a heading or a table nested in it closes first.
#[derive(Debug, Default)]
pub(crate) struct PendingFootnoteRefs(Vec<(FootnoteRefHolder, String)>);

impl PendingFootnoteRefs {
    pub(crate) fn hold(&mut self, holder: FootnoteRefHolder, name: &str) {
        self.0.push((holder, name.to_string()));
    }

    /// Push the references read in `holder`, in reading order, once `holder` itself is pushed.
    pub(crate) fn flush(&mut self, builder: &mut InternalDocumentBuilder, holder: FootnoteRefHolder) {
        self.0.retain(|(owner, name)| {
            if *owner != holder {
                return true;
            }
            builder.push_footnote_ref(name, name, None);
            false
        });
    }

    /// Drop the references read in `holder`, because `holder` itself is dropped.
    pub(crate) fn discard(&mut self, holder: FootnoteRefHolder) {
        self.0.retain(|(owner, _)| *owner != holder);
    }

    /// Push every reference still waiting, so a holder that never closed loses none.
    pub(crate) fn flush_all(&mut self, builder: &mut InternalDocumentBuilder) {
        for (_, name) in self.0.drain(..) {
            builder.push_footnote_ref(&name, &name, None);
        }
    }
}

/// Decode a data URI into an `ExtractedImage`.
///
/// Supports base64-encoded PNG, JPEG, GIF, WebP, and SVG data URIs.
/// Returns `None` for non-base64 encodings or unsupported formats.
///
/// # Arguments
///
/// * `uri` - The full `data:image/...;base64,...` URI string
/// * `index` - The zero-based image index within the document
///
/// The image kind is left unset for [`classify_images`].
pub(crate) fn decode_data_uri_image(uri: &str, index: u32) -> Option<ExtractedImage> {
    let after_data = uri.strip_prefix("data:")?;
    let (mime_and_encoding, data) = after_data.split_once(',')?;

    if !mime_and_encoding.contains("base64") {
        return None;
    }

    // `image/svg+xml` is recognized alongside the raster formats below (issue #145):
    // inline SVG data URIs used to be dropped from Markdown entirely, even though the HTML
    // extractor already handles inline SVG via `InlineImageFormat::Svg`.
    let format: &str = if mime_and_encoding.contains("image/png") {
        "png"
    } else if mime_and_encoding.contains("image/jpeg") {
        "jpeg"
    } else if mime_and_encoding.contains("image/gif") {
        "gif"
    } else if mime_and_encoding.contains("image/webp") {
        "webp"
    } else if mime_and_encoding.contains("image/svg+xml") {
        "svg"
    } else {
        return None;
    };

    let cleaned = data.replace(['\n', '\r'], "");
    let decoded = base64::engine::general_purpose::STANDARD.decode(&cleaned).ok()?;

    Some(ExtractedImage {
        data: Bytes::from(decoded),
        format: Cow::Borrowed(format),
        image_index: index,
        page_number: None,
        width: None,
        height: None,
        colorspace: None,
        bits_per_component: None,
        is_mask: false,
        description: None,
        ocr_result: None,
        bounding_box: None,
        source_path: None,
        image_kind: None,
        kind_confidence: None,
        cluster_id: None,
        caption: None,
        qr_codes: Vec::new(),
    })
}

/// Classify the images of a document under the security limits of `config`.
pub(crate) fn classify_images(images: &mut [ExtractedImage], config: &ExtractionConfig) {
    let limits = config.security_limits.clone().unwrap_or_default();
    for image in images {
        let (kind, confidence) = crate::extraction::image_kind::classify_extracted(
            &image.data,
            &image.format,
            image.width,
            image.height,
            &limits,
        );
        image.image_kind = Some(kind);
        image.kind_confidence = Some(confidence);
    }
}

/// An image whose kind depends on the configured security limits.
#[cfg(all(test, any(feature = "ocr", feature = "ocr-wasm")))]
pub(crate) mod classification_fixture {
    use crate::core::config::ExtractionConfig;
    use crate::extractors::security::SecurityLimits;
    use base64::Engine;

    /// A flat gray 100x100 PNG: 10,000 decoded bytes, classified as a chart once it is read.
    pub(crate) fn png() -> Vec<u8> {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(100, 100, image::Luma([127])))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("PNG encodes");
        bytes
    }

    pub(crate) fn png_base64() -> String {
        base64::engine::general_purpose::STANDARD.encode(png())
    }

    /// Limits that admit the documents holding [`png`] and refuse to read the image itself.
    pub(crate) fn limits_refusing_the_image() -> ExtractionConfig {
        ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: 4_096,
                ..Default::default()
            }),
            ..Default::default()
        }
    }
}

/// Prefer CommonMark links over wikilinks when their labels contain brackets. ~keep
pub(crate) fn markdown_events(content: &str) -> Vec<pulldown_cmark::Event<'_>> {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
    let options = super::markdown::markdown_options();
    if !content.contains("[[") {
        return Parser::new_ext(content, options).collect();
    }
    let mut in_link = false;
    let mut escaped = Vec::new();
    for (event, range) in Parser::new_ext(content, options - Options::ENABLE_WIKILINKS).into_offset_iter() {
        match event {
            Event::Start(Tag::Link { .. }) => in_link = true,
            Event::End(TagEnd::Link) => in_link = false,
            Event::Text(_) if in_link && matches!(&content[range.clone()], "[" | "]") => {
                escaped.push(range.start);
            }
            _ => {}
        }
    }
    if escaped.is_empty() {
        return Parser::new_ext(content, options).collect();
    }
    let mut protected = String::with_capacity(content.len() + escaped.len());
    let mut consumed = 0;
    for offset in escaped {
        protected.push_str(&content[consumed..offset]);
        protected.push('\\');
        consumed = offset;
    }
    protected.push_str(&content[consumed..]);
    Parser::new_ext(&protected, options).map(Event::into_static).collect()
}

/// Image text waits for its containing block; formatted text stays unchanged. ~keep
#[derive(Default)]
pub(crate) struct PendingInlineImages(Vec<PendingInlineImage>);

struct PendingInlineImage {
    holder: FootnoteRefHolder,
    offset: usize,
    alt: String,
    /// The target of an image the rendering writes in place; `None` for one that stays a block.
    url: Option<String>,
    /// The block of a decoded picture and its image index. It stays a block unless the element
    /// holding it has words.
    picture: Option<(u32, u32)>,
}

impl PendingInlineImages {
    pub(crate) fn hold(
        &mut self,
        holder: FootnoteRefHolder,
        offset: usize,
        alt: &str,
        url: Option<&str>,
        picture: Option<(u32, u32)>,
    ) {
        self.0.push(PendingInlineImage {
            holder,
            offset,
            alt: alt.to_string(),
            url: url.map(str::to_string),
            picture,
        });
    }

    pub(crate) fn contains(&self, holder: FootnoteRefHolder) -> bool {
        self.0.iter().any(|image| image.holder == holder)
    }

    pub(crate) fn flush(
        &mut self,
        builder: &mut InternalDocumentBuilder,
        holder: FootnoteRefHolder,
        index: u32,
        raw_text: &str,
    ) {
        if !self.contains(holder) {
            return;
        }
        let mut text = String::with_capacity(raw_text.len());
        let mut consumed = 0;
        let mut entries = self.0.iter().filter(|image| image.holder == holder).peekable();
        while let Some(PendingInlineImage { offset, alt, .. }) = entries.next() {
            let mut label = alt.clone();
            while let Some(next) = entries.next_if(|next| next.offset == *offset) {
                label.push_str(&next.alt);
            }
            text.push_str(&raw_text[consumed..*offset]);
            text.push_str(&label);
            // Remove only the doubled bridge at an omitted image, never global whitespace. ~keep
            consumed = if label.is_empty() && text.ends_with(' ') && raw_text[*offset..].starts_with(' ') {
                offset + 1
            } else {
                *offset
            };
        }
        text.push_str(&raw_text[consumed..]);
        builder.merge_attribute(
            index,
            crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE,
            text.trim(),
        );
        self.mark_images(builder, holder, index, raw_text);
        self.0.retain(|image| image.holder != holder);
    }

    /// Record on the element where its images stand, for the renderings that write them there.
    fn mark_images(
        &self,
        builder: &mut InternalDocumentBuilder,
        holder: FootnoteRefHolder,
        index: u32,
        raw_text: &str,
    ) {
        let mut marked = String::with_capacity(raw_text.len());
        let mut images = Vec::new();
        let mut consumed = 0;
        for image in self.0.iter().filter(|image| image.holder == holder) {
            let Some(url) = &image.url else {
                continue;
            };
            if let Some((block, _)) = image.picture {
                if raw_text.trim().is_empty() {
                    continue;
                }
                builder.merge_attribute(block, MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE, "true");
            }
            marked.push_str(&raw_text[consumed..image.offset]);
            marked.push(INLINE_IMAGE_MARK);
            consumed = image.offset;
            images.push(MarkdownInlineImage {
                alt: image.alt.clone(),
                url: url.clone(),
                picture: image.picture.map(|(_, index)| index),
                title: None,
                link: None,
            });
        }
        if images.is_empty() {
            return;
        }
        marked.push_str(&raw_text[consumed..]);
        let marked = MarkdownInlineImages {
            text: marked.trim().to_string(),
            images,
        };
        if let Ok(value) = serde_json::to_string(&marked) {
            builder.merge_attribute(index, MARKDOWN_INLINE_IMAGES_ATTRIBUTE, &value);
        }
    }
}
