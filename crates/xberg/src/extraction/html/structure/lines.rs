//! How deep an element stands, which element a `data-as` attribute makes it, and pictures that
//! stand in a line.

use super::*;

/// A picture that has been read and not yet written as a node.
#[derive(Debug)]
pub(super) struct PendingImage {
    pub(super) alt: Option<String>,
    pub(super) src: Option<String>,
    pub(super) title: Option<String>,
    pub(super) width: Option<String>,
    pub(super) height: Option<String>,
}

/// The address and title of a link.
type LinkTarget = (String, Option<String>);

/// A paragraph or list item that holds pictures in its line.
#[cfg_attr(not(feature = "office"), allow(dead_code))]
pub(crate) struct InlineLine {
    /// The index of the paragraph or list item node.
    pub node: u32,
    /// Its text with one `INLINE_IMAGE_MARK` where each picture stands.
    pub marked: String,
    /// The node of each picture, in the order of the marks, with the link around a picture alone.
    pub images: Vec<(u32, Option<LinkTarget>)>,
}

/// The text of a line without its picture marks.
pub(super) struct Line {
    pub(super) text: String,
    /// The text with the marks.
    pub(super) marked: String,
    pub(super) annotations: Vec<TextAnnotation>,
    pub(super) images: Vec<(PendingImage, Option<LinkTarget>)>,
}

impl Line {
    /// Take the marks out of `marked`, the normalized text of a line, and move `annotations`
    /// with it.
    pub(super) fn read(marked: String, mut annotations: Vec<TextAnnotation>, images: Vec<PendingImage>) -> Self {
        let mut images: Vec<(PendingImage, Option<LinkTarget>)> =
            images.into_iter().map(|image| (image, None)).collect();
        if images.is_empty() {
            return Self {
                text: marked.clone(),
                marked,
                annotations,
                images,
            };
        }
        let marks: Vec<usize> = marked.match_indices(INLINE_IMAGE_MARK).map(|(at, _)| at).collect();
        let stripped = marked.replace(INLINE_IMAGE_MARK, "");
        let leading = stripped.len() - stripped.trim_start().len();
        let text = stripped.trim().to_string();
        let bytes = text.as_bytes();
        let moved = |offset: u32| {
            let before = marks.partition_point(|&at| at < offset as usize);
            (offset as usize)
                .saturating_sub(before * INLINE_IMAGE_MARK.len_utf8() + leading)
                .min(bytes.len())
        };
        annotations.retain_mut(|annotation| {
            let covered = marks.partition_point(|&at| at < annotation.start as usize)
                ..marks.partition_point(|&at| at < annotation.end as usize);
            let (mut start, mut end) = (moved(annotation.start), moved(annotation.end));
            while start < end && matches!(bytes[start], b' ' | b'\n') {
                start += 1;
            }
            while start < end && matches!(bytes[end - 1], b' ' | b'\n') {
                end -= 1;
            }
            annotation.start = start as u32;
            annotation.end = end as u32;
            if start < end || covered.is_empty() {
                return true;
            }
            if let AnnotationKind::Link { url, title } = &annotation.kind {
                for (_, link) in images.get_mut(covered).into_iter().flatten() {
                    *link = Some((url.clone(), title.clone()));
                }
            }
            false
        });
        Self {
            text,
            marked,
            annotations,
            images,
        }
    }
}

/// `address` of a picture as the base address of its page resolves it.
#[cfg(feature = "office")]
pub(crate) fn resolve_address(base: Option<&url::Url>, address: &str) -> String {
    base.filter(|_| !address.is_empty())
        .and_then(|base| selection::resolve_reference(base, address))
        .unwrap_or_else(|| address.to_string())
}

/// The offset of the `>` that ends the start tag `tag` opens with, outside its quoted values.
fn quoted_tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    let mut after_equals = false;
    for (at, byte) in tag.bytes().enumerate() {
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if byte == b'>' => return Some(at),
            None if after_equals && matches!(byte, b'"' | b'\'') => quote = Some(byte),
            None => {}
        }
        if !byte.is_ascii_whitespace() {
            after_equals = byte == b'=';
        }
    }
    None
}

fn is_block_element(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "section"
            | "article"
            | "main"
            | "aside"
            | "header"
            | "footer"
            | "nav"
            | "details"
            | "summary"
            | "blockquote"
            | "pre"
            | "ul"
            | "ol"
            | "li"
            | "table"
            | "tr"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "figure"
            | "figcaption"
            | "dl"
            | "dt"
            | "dd"
            | "hr"
    )
}

impl HtmlWalker<'_, '_> {
    /// The offset from the walker's position of the `>` that ends the tag there. The `alttext` of
    /// an equation may hold `>`, so a `<math>` tag is read with its quoted values.
    pub(super) fn find_tag_end(&mut self) -> Option<usize> {
        let rest = &self.src[self.pos..];
        if !self.unbalanced_quote && rest.starts_with("<math") {
            match quoted_tag_end(rest) {
                Some(end) => return Some(end),
                None => self.unbalanced_quote = true,
            }
        }
        rest.find('>')
    }

    /// The name an element is handled by: the one its `data-as` attribute gives it, if any.
    pub(super) fn effective_name(&mut self, written: &str, attrs: &str, is_closing: bool) -> String {
        let Some(selection) = self.selection.as_ref() else {
            return written.to_string();
        };
        if !is_closing {
            return selection.data_as(written, attrs).unwrap_or(written).to_string();
        }
        match self.open_elements.iter().rposition(|(open, _)| open == written) {
            Some(at) => {
                let (_, name) = self.open_elements.swap_remove(at);
                self.open_elements.truncate(at);
                name
            }
            None => written.to_string(),
        }
    }

    /// Count an element whose content is walked next.
    pub(super) fn open_element(&mut self, written: String, name: String) {
        if self.selection.is_some() && !is_void_element(&written) {
            self.open_elements.push((written, name));
        }
    }

    /// Keep only the text of an element at or past the depth limit.
    pub(super) fn flattens(&mut self, tag: &str, written: &str, is_self_closing: bool) -> bool {
        let Some(max_depth) = self.selection.as_ref().map(ContentSelection::max_depth) else {
            return false;
        };
        // These start tags end an open element of the same name, whose end tag may be omitted. ~keep
        if matches!(written, "p" | "li" | "dt" | "dd" | "tr" | "td" | "th" | "option")
            && self.open_elements.last().is_some_and(|(open, _)| open == written)
        {
            self.open_elements.pop();
        }
        if self.open_elements.len() < max_depth {
            return false;
        }
        self.depth_limit = Some(max_depth);
        if !is_self_closing && !is_void_element(written) {
            let end = self.pos + element_end(&self.src[self.pos..], written);
            if matches!(tag, "script" | "style" | "head" | "template" | "noscript") {
                self.pos = end;
            } else {
                self.separate_flat(tag);
                self.read_flat(end);
                self.separate_flat(tag);
            }
        }
        true
    }

    /// Read the text up to `end`, keeping apart the text of its blocks.
    fn read_flat(&mut self, end: usize) {
        while self.pos < end {
            let rest = &self.src[self.pos..];
            if rest.starts_with("<!--") {
                self.pos = rest.find("-->").map_or(end, |close| self.pos + close + 3);
                continue;
            }
            if !rest.starts_with('<') {
                self.handle_text();
                continue;
            }
            let Some(close) = self.find_tag_end() else {
                self.pos = end;
                break;
            };
            let raw = &self.src[self.pos + 1..self.pos + close];
            self.pos += close + 1;
            let is_closing = raw.starts_with('/');
            let content = raw.strip_prefix('/').unwrap_or(raw).trim_end_matches('/').trim();
            let (name, attrs) = split_tag_name(content);
            let name = name.to_ascii_lowercase();
            let is_self_closing = raw.ends_with('/');
            if !is_closing {
                if matches!(name.as_str(), "script" | "style" | "head" | "template" | "noscript") {
                    if !is_self_closing {
                        self.pos += element_end(&self.src[self.pos..], &name);
                    }
                    continue;
                }
                if self.leaves_out(&name, &name, attrs, is_self_closing) {
                    continue;
                }
            }
            self.separate_flat(&name);
        }
    }

    fn separate_flat(&mut self, tag: &str) {
        if tag == "br" {
            self.push_decoded(" ");
            return;
        }
        if !is_block_element(tag) || self.pre_block.is_some() {
            return;
        }
        if self.table.is_some() || self.in_list_item || self.in_heading || self.in_dt || self.in_dd {
            self.push_decoded(" ");
        } else {
            self.flush_paragraph();
        }
    }

    /// Resolve the addresses that follow against a `<base href>`.
    pub(super) fn read_base(&mut self, attrs: &str) {
        if self.base_read {
            return;
        }
        let Some(href) = selection::attribute(attrs, "href") else {
            return;
        };
        self.base_read = true;
        let Some(base) = self.base_url.as_ref().filter(|_| !href.is_empty()) else {
            return;
        };
        if let Ok(joined) = base.join(&href)
            && !matches!(joined.scheme(), "data" | "javascript")
        {
            self.base_url = Some(joined);
        }
    }

    /// Put a picture where it was read: in the line of a paragraph or list item, after a
    /// heading, or as a block of its own.
    pub(super) fn place_image(&mut self, image: PendingImage) {
        let in_block = !self.inline_images
            || self.table.is_some()
            || self.in_pre
            || self.pre_block.is_some()
            || self.in_dt
            || self.in_dd;
        if in_block {
            self.flush_paragraph();
            // The caption text before the picture is written first, so the picture keeps its
            // place in the caption instead of landing before all of it.
            let in_caption = self.nested_table_depth == 0 && self.table.as_ref().is_some_and(|table| table.in_caption);
            if in_caption {
                self.write_caption_text(false);
            }
            let picture = self.push_image_node(image);
            if in_caption {
                self.caption_picture = true;
                self.keep_in_open_item(picture);
            }
        } else if self.in_list_item {
            self.list_item_text.push(INLINE_IMAGE_MARK);
            self.item_images.push(image);
        } else if self.in_heading {
            self.heading_images.push(image);
        } else {
            self.text_buf.push(INLINE_IMAGE_MARK);
            self.paragraph_images.push(image);
        }
    }

    fn push_image_node(&mut self, image: PendingImage) -> NodeIndex {
        let idx = self
            .builder
            .push_image_with_src(image.alt.as_deref(), image.src.as_deref(), None, None, None);
        let attrs: AHashMap<String, String> =
            [("title", image.title), ("width", image.width), ("height", image.height)]
                .into_iter()
                .filter_map(|(key, value)| Some((key.to_string(), value?)))
                .collect();
        if !attrs.is_empty() {
            self.builder.set_attributes(idx, attrs);
        }
        idx
    }

    /// Write the pictures of a line after its element, and record where they stand in it.
    pub(super) fn push_line_images(
        &mut self,
        element: Option<NodeIndex>,
        marked: String,
        images: Vec<(PendingImage, Option<LinkTarget>)>,
    ) -> Vec<NodeIndex> {
        if images.is_empty() {
            return Vec::new();
        }
        let images: Vec<(u32, Option<LinkTarget>)> = images
            .into_iter()
            .map(|(image, link)| (self.push_image_node(image).0, link))
            .collect();
        let nodes = images.iter().map(|(node, _)| NodeIndex(*node)).collect();
        if let Some(element) = element {
            self.inline_lines.push(InlineLine {
                node: element.0,
                marked,
                images,
            });
        }
        nodes
    }

    pub(super) fn flush_heading_images(&mut self) {
        for image in std::mem::take(&mut self.heading_images) {
            self.push_image_node(image);
        }
    }
}
