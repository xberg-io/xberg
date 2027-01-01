//! `<tag>` open/close dispatch for the HTML structure walker, split out of
//! `structure.rs` to keep that file under the line-count limit.

use super::*;

impl HtmlWalker<'_, '_> {
    pub(super) fn handle_open_tag(&mut self, tag: &str, attrs_str: &str, is_self_closing: bool, tag_start: usize) {
        self.end_caption(tag, tag_start);
        self.separate_cell_blocks(tag);
        match tag {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.handle_open_heading(attrs_str);
                self.in_heading = !is_self_closing;
            }
            "p" => self.handle_open_p(attrs_str),
            "br" => self.handle_open_br(),
            "strong" | "b" => self.push_inline(InlineKind::Bold),
            "em" | "i" => self.push_inline(InlineKind::Italic),
            "code" => self.handle_open_code(attrs_str),
            "u" | "ins" => self.push_inline(InlineKind::Underline),
            "s" | "del" | "strike" => self.push_inline(InlineKind::Strikethrough),
            "sub" => self.push_inline(InlineKind::Subscript),
            "sup" => self.push_inline(InlineKind::Superscript),
            "mark" => self.push_inline(InlineKind::Highlight),
            "a" => self.handle_open_a(attrs_str),
            "pre" => self.handle_open_pre(is_self_closing),
            // An empty XHTML element has no end tag to close a quote. ~keep
            "blockquote" if is_self_closing => self.flush_paragraph(),
            "blockquote" => self.handle_open_blockquote(attrs_str),
            "ul" => self.handle_open_ul(),
            "ol" => self.handle_open_ol(attrs_str),
            "li" => self.handle_open_li(),
            "table" => self.handle_open_table(),
            "caption" if !is_self_closing => self.handle_open_caption(),
            "tr" | "thead" | "tbody" | "tfoot" => self.handle_open_row_group(tag),
            "th" | "td" if self.nested_table_depth > 0 => self.handle_open_nested_cell(),
            "th" | "td" => self.handle_open_cell(tag, attrs_str),
            "img" => self.handle_open_img(attrs_str),
            "figure" => self.handle_open_figure(),
            "figcaption" => self.handle_open_figcaption(),
            "dl" => self.handle_open_dl(),
            "dt" => self.handle_open_dt(),
            "dd" => self.handle_open_dd(),
            "head" => self.handle_open_head(),
            "meta" if self.in_head => self.handle_open_meta(attrs_str),
            "script" | "style" => self.handle_open_raw_block(tag),
            "video" | "audio" => self.handle_open_media(tag),
            "math" => self.handle_open_math(attrs_str, is_self_closing),
            "hr" => self.handle_open_hr(),
            "input" if self.markup && self.in_list_item => self.handle_open_checkbox(attrs_str),
            "div" | "section" | "article" | "main" | "aside" | "header" | "footer" | "nav" | "details" | "summary" => {
                self.flush_paragraph();
            }
            // The head's `<title>` names the document, in a browser tab, and is not part of its
            // text. The `<title>` of an inline SVG is its accessible name and stays (#140). ~keep
            "title" if self.in_head => self.handle_open_head_title(),
            "span" | "html" | "body" | "title" | "link" => {}
            _ => {}
        }
    }

    fn handle_open_heading(&mut self, attrs_str: &str) {
        self.flush_paragraph();
        self.text_buf.clear();
        self.annotations.clear();
        self.pending_classes = extract_attr(attrs_str, "class").map(|s| s.to_string());
    }

    fn handle_open_p(&mut self, attrs_str: &str) {
        self.flush_paragraph();
        self.pending_classes = extract_attr(attrs_str, "class").map(|s| s.to_string());
    }

    fn handle_open_hr(&mut self) {
        self.flush_paragraph();
        #[cfg(feature = "office")]
        if self.markup && self.table.is_none() && !self.in_list_item {
            self.builder.push_raw_block(THEMATIC_BREAK_FORMAT, "", None);
        }
    }

    fn handle_open_checkbox(&mut self, attrs_str: &str) {
        let kind = selection::attribute(attrs_str, "type");
        if kind.is_some_and(|kind| kind.eq_ignore_ascii_case("checkbox")) {
            let checked = selection::attribute(attrs_str, "checked").is_some();
            // A table already wrote the item this checkbox belongs to, and no later flush
            // writes it again, so the state goes on that item.
            let written = self
                .list_stack
                .last()
                .filter(|ctx| ctx.continued && self.table.is_none())
                .and_then(|ctx| ctx.last_item_idx);
            match written {
                Some(item) => self.set_task_state(item, checked),
                None => self.task = Some(checked),
            }
        }
    }

    fn handle_open_br(&mut self) {
        if let Some(table) = self.table.as_mut() {
            table.push_text(if self.in_pre { "\x01" } else { " " });
        } else if self.in_pre || self.pre_block.is_some() {
            if let Some(ref mut pre) = self.pre_block {
                pre.text.push('\n');
            }
        } else if self.in_list_item {
            self.list_item_text.push('\n');
        } else {
            self.text_buf.push('\x01');
        }
    }

    fn handle_open_code(&mut self, attrs_str: &str) {
        if self.in_pre {
            let lang = extract_attr(attrs_str, "class").and_then(|c| extract_language_from_class(c));
            self.pre_block = Some(PreBlock {
                language: lang.map(|s| s.to_string()),
                text: String::new(),
            });
        } else {
            self.push_inline(InlineKind::Code);
        }
    }

    fn handle_open_a(&mut self, attrs_str: &str) {
        let written = extract_attr(attrs_str, "href");
        let mut href = decode_attribute(written.unwrap_or("")).into_owned();
        // An empty address is the page itself; a link without one has no address to resolve. ~keep
        if written.is_some()
            && let Some(base) = self.base_url.as_ref()
        {
            let resolved = if href.is_empty() {
                Some(base.to_string())
            } else {
                selection::resolve_reference(base, &href)
            };
            href = resolved.unwrap_or(href);
        }
        let title = extract_attr(attrs_str, "title").map(|s| decode_attribute(s).into_owned());
        self.push_inline(InlineKind::Link { href, title });
    }

    fn handle_open_pre(&mut self, is_self_closing: bool) {
        self.flush_paragraph();
        if is_self_closing {
            return;
        }
        self.in_pre = true;
        self.pre_block = Some(PreBlock {
            language: None,
            text: String::new(),
        });
    }

    fn handle_open_blockquote(&mut self, attrs_str: &str) {
        self.flush_list_item();
        self.flush_paragraph();
        let idx = match self.list_parent() {
            Some(parent_idx) => self.builder.push_nested_quote(parent_idx, None),
            None => self.builder.push_quote(None),
        };
        self.suspended_lists.push(std::mem::take(&mut self.list_stack));
        if let Some(cite) = extract_attr(attrs_str, "cite") {
            let mut attrs = AHashMap::new();
            attrs.insert("cite".to_string(), cite.to_string());
            self.builder.set_attributes(idx, attrs);
        }
    }

    fn handle_close_blockquote(&mut self) {
        // A stray end tag closes no quote and leaves an open list item alone.
        let Some(lists) = self.suspended_lists.pop() else {
            self.flush_paragraph();
            return;
        };
        self.flush_list_item();
        self.flush_paragraph();
        self.builder.exit_container();
        self.list_stack = lists;
        self.in_list_item = self.list_stack.last().is_some_and(|ctx| ctx.item_open);
    }

    fn handle_open_ul(&mut self) {
        // Flush any pending parent `<li>` text against the still-current (outer)
        // list before descending, so it doesn't get misattributed to the list
        // we're about to push (see task #719).
        //
        // The item is flushed *before* the paragraph: while an `<li>` is open
        // `handle_text` buffers into `list_item_text`, so the item is the live
        // context and owns the pending annotations, which `flush_paragraph` would
        // otherwise discard on its way past an empty paragraph buffer (task #727).
        self.flush_list_item();
        self.flush_paragraph();
        let idx = self.push_list_node(false);
        self.list_stack.push(ListContext {
            node_idx: idx,
            item_open: false,
            last_item_idx: None,
            continued: false,
        });
    }

    fn handle_open_ol(&mut self, attrs_str: &str) {
        self.flush_list_item();
        self.flush_paragraph();
        let idx = self.push_list_node(true);
        if let Some(start_val) = extract_attr(attrs_str, "start") {
            let mut attrs = AHashMap::new();
            attrs.insert("start".to_string(), start_val.to_string());
            self.builder.set_attributes(idx, attrs);
        }
        self.list_stack.push(ListContext {
            node_idx: idx,
            item_open: false,
            last_item_idx: None,
            continued: false,
        });
    }

    fn handle_open_li(&mut self) {
        self.flush_list_item();
        self.in_list_item = true;
        self.task = None;
        self.list_item_text.clear();
        if let Some(ctx) = self.list_stack.last_mut() {
            ctx.item_open = true;
            ctx.last_item_idx = None;
            ctx.continued = false;
        }
    }

    fn handle_open_table(&mut self) {
        if let Some(ref mut table) = self.table {
            self.nested_table_depth += 1;
            table.push_text(" ");
        } else {
            // The table is written when it closes, so the item it stands in is flushed first or
            // its text would land after the table.
            self.flush_list_item();
            self.flush_paragraph();
            self.write_leading_table_item();
            self.table = Some(TableAccumulator::new());
            self.table_resume = self.pos;
            self.late_captions.clear();
        }
    }

    /// A nested table is text of the cell it stands in, and so is its caption.
    fn handle_open_caption(&mut self) {
        if self.nested_table_depth == 0
            && let Some(ref mut table) = self.table
        {
            table.open_caption();
        }
    }

    /// Write the caption that `tag` ends. HTML may omit its end tag before a row or a cell; the
    /// caption then ends where that tag starts, not after it (`tag_start`).
    fn end_caption(&mut self, tag: &str, tag_start: usize) {
        if self.nested_table_depth == 0 && matches!(tag, "caption" | "thead" | "tbody" | "tfoot" | "tr" | "th" | "td") {
            let end = if tag == "caption" { self.pos } else { tag_start };
            self.write_caption_until(end);
        }
    }

    /// Write the open caption, if any, as an italic paragraph before its table, as the HTML
    /// conversion does.
    pub(super) fn write_caption(&mut self) {
        self.write_caption_until(self.pos);
    }

    fn write_caption_until(&mut self, end: usize) {
        self.write_caption_text(true, end);
    }

    /// Write the caption text read so far; `close` ends the caption, otherwise a picture of it
    /// follows and the rest is written after the picture.
    pub(super) fn write_caption_text(&mut self, close: bool, end: usize) {
        let Some((text, mut annotations)) = self.table.as_mut().and_then(|table| table.take_caption(close)) else {
            return;
        };
        annotations.retain(|annotation| !matches!(annotation.kind, AnnotationKind::Italic));
        annotations.push(builder::italic(0, text.len() as u32));
        // A caption after a row cannot move the resume offset past that row, which no node
        // holds. It waits for its table instead: written just before it when the table closes,
        // and otherwise left to the tail recovery, which reads it between the rows it stood
        // between (a node would come out ahead of them).
        if close && self.table.as_ref().is_some_and(TableAccumulator::has_cells) {
            if !text.is_empty() {
                self.late_captions.push((text, annotations));
            }
            return;
        }
        // Past the whole caption, also when its last part is a picture with no text after it.
        if close {
            self.table_resume = end;
        }
        self.push_caption_paragraph(text, annotations);
    }

    fn push_caption_paragraph(&mut self, text: String, annotations: Vec<TextAnnotation>) {
        if text.is_empty() {
            return;
        }
        let caption = self.builder.push_paragraph(&text, annotations, None, None);
        self.keep_in_open_item(caption);
    }

    fn handle_open_row_group(&mut self, tag: &str) {
        if self.nested_table_depth == 0
            && let Some(ref mut table) = self.table
        {
            match tag {
                "tr" => table.open_row(),
                // A `<tbody>` or `<tfoot>` also ends a `<thead>` whose end tag is omitted.
                _ => table.in_thead = tag == "thead",
            }
        }
    }

    fn handle_open_nested_cell(&mut self) {
        if let Some(ref mut table) = self.table {
            table.push_text(" ");
        }
    }

    fn handle_open_cell(&mut self, tag: &str, attrs_str: &str) {
        if let Some(ref mut table) = self.table {
            // Clamped at parse time so an out-of-range attribute (a hostile
            // `colspan="4294967295"`, say) never enters `CellMeta`/`GridCell` at
            // all, on top of the same clamp `grid_flatten::resolve_span_grid`
            // applies when it consumes these values — belt and suspenders, since
            // that helper also has to trust spans from an external crate it can't
            // control (see `extraction::grid_flatten` module docs). The bounds
            // themselves are the HTML Living Standard's own caps on these
            // attributes, not values we invented.
            let col_span = extract_attr(attrs_str, "colspan")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(1)
                .clamp(1, crate::extraction::grid_flatten::MAX_COL_SPAN);
            let row_span = extract_attr(attrs_str, "rowspan")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(1)
                .clamp(1, crate::extraction::grid_flatten::MAX_ROW_SPAN);
            table.open_cell(col_span, row_span, tag == "th" || table.in_thead);
        }
    }

    fn handle_open_img(&mut self, attrs_str: &str) {
        let alt = extract_attr(attrs_str, "alt").map(|s| decode_attribute(s).into_owned());
        let src = extract_attr(attrs_str, "src").map(|s| decode_attribute(s).into_owned());
        let width = extract_attr(attrs_str, "width").map(|s| s.to_string());
        let height = extract_attr(attrs_str, "height").map(|s| s.to_string());
        let title = self
            .markup
            .then(|| extract_attr(attrs_str, "title"))
            .flatten()
            .map(|s| decode_attribute(s).into_owned());

        if let Some(ref mut fig) = self.figure {
            fig.img_alt = alt;
            fig.img_src = src;
            fig.img_title = title;
            fig.img_width = width;
            fig.img_height = height;
        } else {
            self.place_image(lines::PendingImage {
                alt,
                src,
                title,
                width,
                height,
            });
        }
    }

    fn handle_open_figure(&mut self) {
        self.flush_paragraph();
        self.figure = Some(FigureContext {
            img_alt: None,
            img_title: None,
            img_src: None,
            img_width: None,
            img_height: None,
            caption: None,
            in_caption: false,
        });
    }

    fn handle_open_figcaption(&mut self) {
        if let Some(ref mut fig) = self.figure {
            fig.in_caption = true;
            fig.caption = Some(String::new());
        }
    }

    fn handle_open_dl(&mut self) {
        self.flush_paragraph();
        let idx = self.builder.push_definition_list(None);
        self.def_list = Some(DefListContext {
            list_idx: idx,
            current_term: None,
        });
    }

    fn handle_open_dt(&mut self) {
        self.flush_definition_item();
        self.in_dt = true;
        self.dt_text.clear();
    }

    fn handle_open_dd(&mut self) {
        self.in_dt = false;
        if let Some(ref mut dl) = self.def_list {
            let term = normalize_whitespace(&self.dt_text);
            if !term.is_empty() {
                dl.current_term = Some(term);
            }
        }
        self.dt_text.clear();
        self.in_dd = true;
        self.dd_text.clear();
    }

    fn handle_open_head(&mut self) {
        self.in_head = true;
        self.meta_entries.clear();
        if self.head_end.is_none_or(|end| end < self.pos) {
            self.head_end = Some(self.pos + find_head_end(&self.src[self.pos..]));
        }
    }

    /// Skips the head's `<title>`. A title cannot hold the body, so only a closing tag before the
    /// end of the head counts. A title without one is left open, as an unclosed `<script>` is, and
    /// a `<title>` after the end of a head without `</head>` is not the head's. ~keep
    fn handle_open_head_title(&mut self) {
        let Some(head_end) = self.head_end.filter(|&end| end > self.pos) else {
            return;
        };
        if let Some((_, close_end)) = self.find_close_tag_before("title", head_end) {
            self.pos += close_end;
        }
    }

    fn handle_open_meta(&mut self, attrs_str: &str) {
        let name = extract_attr(attrs_str, "name");
        let content_val = extract_attr(attrs_str, "content");
        if let (Some(n), Some(c)) = (name, content_val) {
            self.meta_entries.push((n.to_string(), c.to_string()));
        }
    }

    /// Start and end, from the walker's position, of the closing tag of a `<script>`, `<style>`,
    /// `<title>`, `<video>`, `<audio>` or `<math>`. A closing tag that is missing is remembered and
    /// not searched for again, so a run of unclosed openers takes linear time.
    fn find_close_tag(&mut self, tag: &str) -> Option<(usize, usize)> {
        self.find_close_tag_before(tag, self.src.len())
    }

    /// [`Self::find_close_tag`] for a closing tag that has to end by `limit`.
    fn find_close_tag_before(&mut self, tag: &str, limit: usize) -> Option<(usize, usize)> {
        let recorded = self.missing_close_tags.iter_mut().find(|(missing, _)| missing == tag);
        if recorded
            .as_ref()
            .is_some_and(|(_, missing_until)| *missing_until >= limit)
        {
            return None;
        }
        let found = find_closing_tag(&self.src[self.pos..limit], tag);
        if found.is_none() {
            // Raise the tag's entry instead of adding one, so many heads that each leave a
            // title open keep the record at one entry. ~keep
            match recorded {
                Some((_, missing_until)) => *missing_until = limit,
                None => self.missing_close_tags.push((tag.to_string(), limit)),
            }
            #[cfg(test)]
            MISSING_RECORD_PEAK.with(|peak| peak.set(peak.get().max(self.missing_close_tags.len())));
        }
        found
    }

    fn handle_open_raw_block(&mut self, tag: &str) {
        if let Some((close_start, close_end)) = self.find_close_tag(tag) {
            let block_content = &self.src[self.pos..self.pos + close_start];
            self.pos += close_end;
            if self.selection.is_none() && !block_content.trim().is_empty() {
                self.builder.push_raw_block(tag, block_content.trim(), None);
            }
        }
    }

    fn handle_open_media(&mut self, tag: &str) {
        if let Some((_, close_end)) = self.find_close_tag(tag) {
            self.pos += close_end;
        }
    }

    fn handle_open_math(&mut self, attrs_str: &str, is_self_closing: bool) {
        let in_text = self.writes_math_in_text();
        if !in_text {
            self.flush_paragraph();
        }
        if is_self_closing {
            return;
        }
        let Some((close_start, close_end)) = self.find_close_tag("math") else {
            return;
        };
        // Start of the opening tag, for the span recorded when the equation becomes a node.
        let tag_start = self.src[..self.pos].rfind('<').unwrap_or(self.pos);
        let inner = &self.src[self.pos..self.pos + close_start];
        let raw_xml = if attrs_str.is_empty() {
            format!("<math>{inner}</math>")
        } else {
            format!("<math {attrs_str}>{inner}</math>")
        };
        self.pos += close_end;
        if let Some(latex) = convert_math_subtree_to_latex(&raw_xml, &self.limits, self.cancel.as_ref()) {
            #[cfg(feature = "office")]
            if in_text && !self.math_is_a_block_of_its_own() {
                self.write_math(&latex, crate::extractors::html::is_display_math(attrs_str));
                return;
            }
            // The caption text before the equation is written first, so the equation keeps
            // its place in the caption instead of landing before all of it.
            let in_caption = self.nested_table_depth == 0 && self.table.as_ref().is_some_and(|table| table.in_caption);
            if in_caption {
                self.write_caption_text(false, self.pos);
            }
            let formula = self.builder.push_formula(&latex, None);
            self.formula_spans.push(tag_start..self.pos);
            if in_caption {
                self.keep_in_open_item(formula);
            }
        }
    }

    /// Whether an equation here goes into the text being read. A definition, a caption, a code
    /// block and a table outside its cells hold no annotations, so it stays a block there.
    fn writes_math_in_text(&self) -> bool {
        self.inline_math
            && !self.in_dt
            && !self.in_dd
            && self.pre_block.is_none()
            && !self.figure.as_ref().is_some_and(|figure| figure.in_caption)
            && self.table.as_ref().is_none_or(|table| table.in_cell)
    }

    /// Whether the equation that ends here has no text of its own block around it, so that it
    /// stays a formula element. One alone in its `<p>` stays a paragraph.
    #[cfg(feature = "office")]
    fn math_is_a_block_of_its_own(&self) -> bool {
        if self.table.is_some() || self.in_list_item || !self.text_buf.trim().is_empty() {
            return false;
        }
        let rest = self.src[self.pos..].trim_start();
        if rest.is_empty() {
            return true;
        }
        if !rest.starts_with('<') || rest.starts_with("</p>") {
            return false;
        }
        let name: String = rest
            .trim_start_matches(['<', '/'])
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == ':')
            .collect();
        name.starts_with("epub:")
            || matches!(
                name.as_str(),
                "p" | "div"
                    | "section"
                    | "article"
                    | "main"
                    | "aside"
                    | "header"
                    | "footer"
                    | "nav"
                    | "blockquote"
                    | "pre"
                    | "ul"
                    | "ol"
                    | "table"
                    | "figure"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "hr"
                    | "body"
            )
    }

    #[cfg(feature = "office")]
    fn write_math(&mut self, latex: &str, display: bool) {
        let joined = crate::rendering::common::join_tex_lines(latex);
        if joined.is_empty() {
            return;
        }
        // `$$` where single-dollar math cannot close before what follows. ~keep
        let next = self.src[self.pos..].chars().next();
        let display = display || !crate::rendering::inline_math_closes(&joined, next);
        let delimiter = if display { "$$" } else { "$" };
        let (text, annotations) = match self.table.as_mut() {
            Some(table) => (&mut table.current_cell, &mut table.annotations),
            None if self.in_list_item => (&mut self.list_item_text, &mut self.annotations),
            None => (&mut self.text_buf, &mut self.annotations),
        };
        if text.ends_with('$') {
            text.push(' ');
        }
        let start = text.len() as u32;
        text.push_str(delimiter);
        text.push_str(&joined);
        text.push_str(delimiter);
        annotations.push(TextAnnotation {
            start,
            end: text.len() as u32,
            kind: AnnotationKind::math(display),
        });
        self.inline_formulas.push(latex.to_string());
    }

    /// A nested table's `</thead>` leaves the enclosing table's head open.
    fn handle_close_thead(&mut self) {
        if self.nested_table_depth == 0
            && let Some(ref mut table) = self.table
        {
            table.in_thead = false;
        }
    }

    pub(super) fn handle_close_tag(&mut self, tag: &str, tag_start: usize) {
        self.end_caption(tag, tag_start);
        self.separate_cell_blocks(tag);
        match tag {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.handle_close_heading(tag),
            "p" => {
                self.flush_paragraph();
            }
            "strong" | "b" => self.pop_inline(InlineKind::Bold),
            "em" | "i" => self.pop_inline(InlineKind::Italic),
            "code" => {
                if self.in_pre {
                } else {
                    self.pop_inline(InlineKind::Code);
                }
            }
            "u" | "ins" => self.pop_inline(InlineKind::Underline),
            "s" | "del" | "strike" => self.pop_inline(InlineKind::Strikethrough),
            "sub" => self.pop_inline(InlineKind::Subscript),
            "sup" => self.pop_inline(InlineKind::Superscript),
            "mark" => self.pop_inline(InlineKind::Highlight),
            "a" => {
                self.pop_inline_link();
            }
            "pre" => self.handle_close_pre(),
            "blockquote" => self.handle_close_blockquote(),
            "ul" | "ol" => self.handle_close_list(),
            "li" => {
                self.flush_list_item();
                if let Some(ctx) = self.list_stack.last_mut() {
                    ctx.item_open = false;
                }
            }
            "table" if self.nested_table_depth > 0 => {
                self.nested_table_depth -= 1;
            }
            "table" => self.handle_close_table(),
            "tr" | "th" | "td" if self.nested_table_depth > 0 => {}
            "thead" => self.handle_close_thead(),
            "tr" => {
                if let Some(ref mut table) = self.table {
                    table.close_cell();
                    table.close_row();
                }
            }
            "th" | "td" => {
                if let Some(ref mut table) = self.table {
                    table.close_cell();
                }
            }
            "dl" => {
                self.flush_definition_item();
                self.def_list = None;
            }
            "dt" => {
                self.in_dt = false;
            }
            "dd" => {
                // `flush_definition_item` gates its `dd` branch on `self.in_dd` still being
                // `true` (it's what tells it there's a pending definition to push) — it must
                // run before that flag is cleared, or the definition item is silently
                // dropped (issue #127: this was the actual reason `<dl>/<dt>/<dd>` content
                // never reached `DefinitionItem` nodes at all).
                self.flush_definition_item();
                self.in_dd = false;
            }
            "figure" => self.handle_close_figure(),
            "figcaption" => {
                if let Some(ref mut fig) = self.figure {
                    fig.in_caption = false;
                }
            }
            "head" => self.handle_close_head(),
            "div" | "section" | "article" | "main" | "aside" | "header" | "footer" | "nav" | "details" | "summary" => {
                self.flush_paragraph();
            }
            _ => {}
        }
    }

    fn handle_close_heading(&mut self, tag: &str) {
        let level: u8 = tag[1..].parse().unwrap_or(1);
        let mut annotations = std::mem::take(&mut self.annotations);
        let normalized = normalize_annotated_whitespace(&self.text_buf, &mut annotations);
        let (text, annotations) = builder::trim_text_and_annotations(&normalized, annotations);
        if !text.is_empty() {
            let idx = self.builder.push_heading(level, text, None, None);
            if self.markup {
                // The heading node follows the group node that `push_heading` returns. ~keep
                self.builder.set_annotations(NodeIndex(idx.0 + 1), annotations);
            }
            if let Some(classes) = self.pending_classes.take() {
                let mut attrs = AHashMap::new();
                attrs.insert("class".to_string(), classes);
                self.builder.set_attributes(idx, attrs);
            }
        }
        self.text_buf.clear();
        self.inline_stack.clear();
        self.in_heading = false;
        self.flush_heading_images();
    }

    fn handle_close_pre(&mut self) {
        if let Some(pre) = self.pre_block.take() {
            let text = pre.text.trim_end_matches('\n').to_string();
            if !text.is_empty() {
                self.builder.push_code(&text, pre.language.as_deref(), None);
            }
        }
        self.in_pre = false;
    }

    fn handle_close_list(&mut self) {
        self.flush_list_item();
        self.list_stack.pop();
        // Content can resume in the enclosing `<li>` after a sublist closes
        // (`<li>before<ul>…</ul>after</li>`). Without restoring the flag that text
        // falls through to the paragraph buffer and is emitted as a bare paragraph
        // instead of staying list content (see task #721).
        self.in_list_item = self.list_stack.last().is_some_and(|ctx| ctx.item_open);
    }

    fn handle_close_table(&mut self) {
        self.write_caption();
        for (text, annotations) in std::mem::take(&mut self.late_captions) {
            self.push_caption_paragraph(text, annotations);
        }
        if let Some(mut table) = self.table.take() {
            table.close_cell();
            table.close_row();
            // Cells with no `<tr>` are one row. Only a table with no row of its own takes them:
            // a stray cell after `</tr>` is not made a row of a table that has them.
            if table.rows.is_empty() && !table.current_row.is_empty() {
                table.rows.push(std::mem::take(&mut table.current_row));
            }
            if !table.rows.is_empty() {
                let index = self.emit_table_with_spans(&table.rows);
                self.keep_in_open_item(index);
                if table.rows.iter().flatten().any(|cell| !cell.annotations.is_empty()) {
                    let marks = table
                        .rows
                        .iter()
                        .flatten()
                        .map(|cell| cell.annotations.clone())
                        .collect();
                    self.cell_marks.insert(index.0, marks);
                }
            }
            // Text after the table still belongs to the enclosing item, without a marker of its own.
            self.in_list_item = self.list_stack.last().is_some_and(|ctx| ctx.item_open);
            // A first block of the item (`<li><table>…</table>after</li>`) has no node to continue.
            if self.in_list_item
                && let Some(ctx) = self.list_stack.last_mut()
            {
                ctx.continued |= ctx.last_item_idx.is_some();
            }
        }
    }

    fn handle_close_figure(&mut self) {
        let Some(fig) = self.figure.take() else {
            return;
        };
        // `alt` and `figcaption` are different content: alt is the image's text
        // alternative, the caption is prose about it. Preferring the caption with
        // `.or(alt)` dropped the alt text outright whenever a figure had both, so
        // it never reached any rendered output. Keep both when they differ. ~keep
        let caption = fig.caption.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let alt = fig.img_alt.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let combined;
        let desc = match (alt, caption) {
            (Some(alt_text), Some(caption_text)) if alt_text != caption_text => {
                combined = format!("{alt_text}. {caption_text}");
                Some(combined.as_str())
            }
            (Some(text), None) => Some(text),
            (_, Some(text)) => Some(text),
            (None, None) => None,
        };
        let idx = self
            .builder
            .push_image_with_src(desc, fig.img_src.as_deref(), None, None, None);
        let has_dims = fig.img_width.is_some() || fig.img_height.is_some();
        if has_dims || fig.img_title.is_some() {
            let mut attrs = AHashMap::new();
            if let Some(title) = fig.img_title {
                attrs.insert("title".to_string(), title);
            }
            if let Some(w) = fig.img_width {
                attrs.insert("width".to_string(), w);
            }
            if let Some(h) = fig.img_height {
                attrs.insert("height".to_string(), h);
            }
            self.builder.set_attributes(idx, attrs);
        }
    }

    fn handle_close_head(&mut self) {
        self.in_head = false;
        if !self.meta_entries.is_empty() {
            let entries = std::mem::take(&mut self.meta_entries);
            self.builder.push_metadata_block(entries, None);
        }
    }
}

#[cfg(test)]
thread_local! {
    // Calls of `find_closing_tag` and `find_head_end`, and the largest record of missing closing
    // tags, counted for the linear-time tests ~keep
    pub(super) static CLOSING_TAG_SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static HEAD_END_SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static MISSING_RECORD_PEAK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Start and end of the first closing tag for `tag` in `html`. As in HTML, the name matches in any
/// ASCII case, and when whitespace or `/` follows it, the rest up to the `>` is ignored (`</TITLE >`,
/// `</title foo>`), so a later exact `</title>`, such as an SVG's, is not taken for it. Each `</`
/// is looked at once, so the search stays linear.
fn find_closing_tag(html: &str, tag: &str) -> Option<(usize, usize)> {
    #[cfg(test)]
    CLOSING_TAG_SEARCHES.with(|count| count.set(count.get() + 1));
    let bytes = html.as_bytes();
    let mut from = 0;
    while let Some(offset) = html[from..].find("</") {
        let start = from + offset;
        let name_end = start + 2 + tag.len();
        if bytes
            .get(start + 2..name_end)
            .is_some_and(|name| name.eq_ignore_ascii_case(tag.as_bytes()))
            && bytes.get(name_end).is_some_and(|&byte| ends_tag_name(byte))
        {
            return html[name_end..].find('>').map(|close| (start, name_end + close + 1));
        }
        from = start + 2;
    }
    None
}

/// Offset in `html` of the end of the head: its `</head>`, or the `<body>` that ends it without
/// one. `html.len()` when neither occurs.
fn find_head_end(html: &str) -> usize {
    #[cfg(test)]
    HEAD_END_SEARCHES.with(|count| count.set(count.get() + 1));
    let mut from = 0;
    let mut missing_raw = [false; 2];
    while let Some(offset) = html[from..].find('<') {
        let start = from + offset;
        if html[start..].starts_with("<!--") {
            let Some(end) = html[start..].find("-->") else {
                return html.len();
            };
            from = start + end + 3;
            continue;
        }
        let Some(end) = html[start..].find('>') else {
            return html.len();
        };
        let raw = &html[start + 1..start + end];
        let closing = raw.starts_with('/');
        let content = raw.strip_prefix('/').unwrap_or(raw).trim_end_matches('/').trim();
        let (name, _) = split_tag_name(content);
        if (closing && name.eq_ignore_ascii_case("head")) || (!closing && name.eq_ignore_ascii_case("body")) {
            return start;
        }
        from = start + end + 1;
        if closing {
            continue;
        }
        for (index, tag) in ["script", "style"].iter().enumerate() {
            if !missing_raw[index] && name.eq_ignore_ascii_case(tag) {
                if let Some((_, close_end)) = find_closing_tag(&html[from..], tag) {
                    from += close_end;
                } else {
                    missing_raw[index] = true;
                }
            }
        }
    }
    html.len()
}

fn ends_tag_name(byte: u8) -> bool {
    byte.is_ascii_whitespace() || byte == b'/' || byte == b'>'
}

#[cfg(test)]
mod address_tests {
    use super::*;
    use crate::types::document_structure::{AnnotationKind, NodeContent};

    #[test]
    fn should_decode_the_addresses_of_links_and_pictures_once() {
        let html = concat!(
            r#"<p><a href="https://example.org/q?a=1&amp;b=&amp;amp;&copy=2" title="A &#x26; B">here</a></p>"#,
            r#"<img src="https://example.org/i.png?w=1&amp;h=2" alt="i">"#
        );
        let doc = build_document_structure(html);
        let links: Vec<&AnnotationKind> = doc
            .nodes
            .iter()
            .flat_map(|node| &node.annotations)
            .map(|annotation| &annotation.kind)
            .collect();
        assert_eq!(
            links,
            [&AnnotationKind::Link {
                url: "https://example.org/q?a=1&b=&amp;&copy=2".to_string(),
                title: Some("A & B".to_string()),
            }]
        );
        let pictures: Vec<&str> = doc
            .nodes
            .iter()
            .filter_map(|node| match &node.content {
                NodeContent::Image { src, .. } => src.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(pictures, ["https://example.org/i.png?w=1&h=2"]);
    }
}
