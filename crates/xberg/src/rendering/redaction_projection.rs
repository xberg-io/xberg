use crate::extractors::security::SecurityLimits;
use comrak::nodes::{AstNode, NodeCode, NodeMath, NodeValue};
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;

/// The reader's operations for each byte of `max_content_size`. It charges every byte of the
/// Markdown a small fixed number of times, so `max_iterations`, which counts the steps of a
/// parser, would refuse an ordinary document of a few megabytes.
const OPERATIONS_PER_CONTENT_BYTE: usize = 4;

#[derive(Clone)]
struct Budget {
    bytes: usize,
    operations: usize,
    failed: bool,
}

impl Budget {
    fn spend(&mut self, bytes: usize, operations: usize) -> bool {
        let remaining = self
            .bytes
            .checked_sub(bytes)
            .zip(self.operations.checked_sub(operations));
        if !self.failed
            && let Some((bytes, operations)) = remaining
        {
            self.bytes = bytes;
            self.operations = operations;
            true
        } else {
            self.failed = true;
            false
        }
    }
}

struct Origin {
    visible: Range<usize>,
    source: Option<Range<usize>>,
    identity: bool,
    discarded_generated: bool,
}

impl Origin {
    fn source_intersection(&self, finding: &Range<usize>) -> Option<Range<usize>> {
        let source = self.source.as_ref()?;
        if self.identity {
            let start = finding.start.max(self.visible.start) - self.visible.start;
            let end = finding.end.min(self.visible.end) - self.visible.start;
            Some(source.start.checked_add(start)?..source.start.checked_add(end)?)
        } else {
            Some(source.clone())
        }
    }
}

#[derive(Clone, Copy)]
enum PlainAtomKind {
    DefaultAlert,
    FootnoteReference,
    FootnoteDefinition,
    DisplayMath,
    Math { display: bool, escaped: bool },
}

struct PlainAtom {
    visible: Range<usize>,
    kind: PlainAtomKind,
}

pub(crate) struct VisibleMarkdown {
    pub text: String,
    origins: Vec<Origin>,
    atoms: Vec<PlainAtom>,
    normalized_math: Option<Vec<Range<usize>>>,
    budget: Budget,
    /// Where the values that the Markdown spells differently from what they are start in `text`.
    /// Plain text has none of them.
    hidden_from: Option<usize>,
    /// The Markdown is xberg's own output, whose dollar math is escaped as Markdown text.
    written_by_xberg: bool,
}

impl VisibleMarkdown {
    /// Text that the Markdown writer did not produce. Its dollar math stays as written, since a
    /// backslash there is the author's own.
    pub fn parse(markdown: &str, limits: &SecurityLimits) -> Option<Self> {
        Self::parse_with(markdown, limits, false, false, false).ok()
    }

    /// Markdown that the Markdown writer produced, whose dollar math is escaped as Markdown text.
    #[cfg(test)]
    pub fn parse_written(markdown: &str, limits: &SecurityLimits) -> Option<Self> {
        Self::read(markdown, limits, true).ok()
    }

    pub fn parse_binary(markdown: &str, limits: &SecurityLimits) -> Option<Self> {
        Self::parse_with(markdown, limits, true, true, false).ok()
    }

    /// The reading of a whole formatted rendering. Unlike [`parse`](Self::parse) it also holds the
    /// link targets, link titles and code languages that the Markdown spells differently from what
    /// they are. `Err` names the security limit the Markdown exceeds; `Err(None)` is Markdown whose
    /// reading cannot be proved.
    pub fn read(markdown: &str, limits: &SecurityLimits, written_by_xberg: bool) -> Result<Self, Option<&'static str>> {
        Self::parse_with(markdown, limits, written_by_xberg, false, true)
    }

    fn parse_with(
        markdown: &str,
        limits: &SecurityLimits,
        written_by_xberg: bool,
        normalize_math: bool,
        read_respelled: bool,
    ) -> Result<Self, Option<&'static str>> {
        const SIZE: Option<&str> = Some("max_content_size");
        if markdown.len() > limits.max_content_size {
            return Err(SIZE);
        }
        let mut budget = Budget {
            bytes: limits.max_content_size,
            operations: limits.max_content_size.saturating_mul(OPERATIONS_PER_CONTENT_BYTE),
            failed: false,
        };
        let line_count = markdown.bytes().filter(|byte| *byte == b'\n').count().saturating_add(1);
        if !budget.spend(line_count.saturating_mul(size_of::<usize>()), markdown.len()) {
            return Err(SIZE);
        }
        let arena = comrak::Arena::new();
        let root = comrak::parse_document(&arena, markdown, &super::markdown::comrak_options());
        super::inline_html::decode_standard_inline_html(root, &arena);
        let mut lines = vec![0];
        lines.extend(markdown.match_indices('\n').map(|(index, _)| index + 1));
        let mut result = Self {
            text: String::new(),
            origins: Vec::new(),
            atoms: Vec::new(),
            normalized_math: normalize_math.then(Vec::new),
            budget,
            written_by_xberg,
            hidden_from: None,
        };
        let mut hidden = BTreeSet::new();
        let definitions = OnceCell::new();
        for node in root.descendants() {
            let depth = node
                .ancestors()
                .take(limits.max_nesting_depth.saturating_add(1))
                .count();
            if depth > limits.max_nesting_depth {
                return Err(Some("max_nesting_depth"));
            }
            if !result.budget.spend(0, depth.saturating_add(1)) {
                return Err(SIZE);
            }
            let appended = result.append(node, markdown, &lines);
            if result.budget.failed {
                return Err(SIZE);
            }
            appended.ok_or(None)?;
            if read_respelled {
                respelled_values(node, markdown, &lines, &definitions, &mut hidden);
            }
        }
        if !hidden.is_empty() {
            result.hidden_from = Some(result.text.len());
            for value in hidden {
                result.unmapped("\n\n");
                result.unmapped(&value);
            }
            if result.budget.failed {
                return Err(SIZE);
            }
        }
        Ok(result)
    }

    fn append(&mut self, node: &AstNode<'_>, markdown: &str, lines: &[usize]) -> Option<()> {
        let data = node.data.borrow();
        match &data.value {
            NodeValue::Text(text) => self.leaf(text, markdown, source_range(node, markdown, lines)?, true),
            NodeValue::HtmlInline(text) | NodeValue::Raw(text) => {
                self.leaf(text, markdown, source_range(node, markdown, lines)?, false)
            }
            NodeValue::EscapedTag(text) => self.leaf(text, markdown, source_range(node, markdown, lines)?, false),
            NodeValue::Code(code) => self.inline_code(node, code, markdown, lines),
            NodeValue::Math(math) => self.inline_math(node, math, markdown, lines),
            NodeValue::FootnoteReference(reference) => {
                self.label(&reference.name, PlainAtomKind::FootnoteReference);
                Some(())
            }
            NodeValue::CodeBlock(block) => {
                self.block_boundary();
                self.definition_label(node);
                let text = block.literal.strip_suffix('\n').unwrap_or(&block.literal);
                if block.info == "math" && block.fenced && block.closed {
                    self.atom(text, PlainAtomKind::DisplayMath);
                } else {
                    self.unmapped(text);
                }
                Some(())
            }
            NodeValue::HtmlBlock(block) => {
                self.block_boundary();
                self.unmapped(block.literal.strip_suffix('\n').unwrap_or(&block.literal));
                Some(())
            }
            NodeValue::SoftBreak | NodeValue::LineBreak => {
                self.unmapped(if matches!(data.value, NodeValue::SoftBreak) {
                    " "
                } else {
                    "\n"
                });
                Some(())
            }
            value => self.structure(node, value),
        }
    }

    fn structure(&mut self, node: &AstNode<'_>, value: &NodeValue) -> Option<()> {
        match value {
            NodeValue::Paragraph => {
                self.block_boundary();
                self.definition_label(node);
            }
            // An empty definition shows nothing; its label is source text the matches still read. ~keep
            NodeValue::FootnoteDefinition(_) if node.first_child().is_none() => {}
            NodeValue::FootnoteDefinition(_) => {
                node.first_child().filter(|child| match &child.data.borrow().value {
                    NodeValue::Paragraph => true,
                    NodeValue::CodeBlock(block) => block.info == "math",
                    _ => false,
                })?;
            }
            NodeValue::Alert(alert) => {
                self.block_boundary();
                if let Some(title) = &alert.title {
                    self.unmapped(title);
                } else {
                    self.label(alert.alert_type.default_title(), PlainAtomKind::DefaultAlert);
                }
            }
            value => {
                if structural(value)? {
                    self.block_boundary();
                }
            }
        }
        Some(())
    }

    fn definition_label(&mut self, node: &AstNode<'_>) {
        if node.previous_sibling().is_none()
            && let Some(parent) = node.parent()
            && let NodeValue::FootnoteDefinition(definition) = &parent.data.borrow().value
        {
            self.label(&definition.name, PlainAtomKind::FootnoteDefinition);
            self.unmapped(" ");
        }
    }

    fn inline_math(&mut self, node: &AstNode<'_>, math: &NodeMath, markdown: &str, lines: &[usize]) -> Option<()> {
        if self.normalized_math.is_some() {
            return self.append_binary_math(math);
        }
        let (opening, closing) = if !math.dollar_math {
            ("$`", "`$")
        } else if math.display_math {
            ("$$", "$$")
        } else {
            ("$", "$")
        };
        let source = source_range(node, markdown, lines).and_then(|range| {
            let raw = markdown.get(range.clone())?;
            let payload = raw.strip_prefix(opening)?.strip_suffix(closing)?;
            let start = range.start + opening.len();
            if payload == math.literal {
                return Some(start..range.end - closing.len());
            }
            // Code-math removes exactly one edge-space pair only when the payload is not all spaces. ~keep
            (!math.dollar_math
                && !payload.contains(['\r', '\n'])
                && payload.bytes().any(|byte| byte != b' ')
                && payload.strip_prefix(' ')?.strip_suffix(' ')? == math.literal)
                .then_some(start + 1..range.end - closing.len() - 1)
        });
        let escaped = self.written_by_xberg && !super::common::markdown_math_is_unescaped(math);
        // The writer adds a space before the display closer when the payload ends in a dollar or backslash. ~keep
        let literal = if escaped && math.display_math {
            math.literal.trim_end_matches(' ')
        } else {
            math.literal.as_str()
        };
        let visible = if escaped {
            super::common::unescape_markdown_text(literal)
        } else {
            literal.to_owned()
        };
        if self.written_by_xberg && !visible.is_empty() {
            if !self.budget.spend(size_of::<PlainAtom>(), 1) {
                return None;
            }
            self.atoms.push(PlainAtom {
                visible: self.text.len()..self.text.len() + visible.len(),
                kind: PlainAtomKind::Math {
                    display: math.display_math,
                    escaped: escaped && visible != literal,
                },
            });
        }
        // A character reference is not a CommonMark backslash escape, so `leaf` cannot map it. ~keep
        if let Some(mut source) = source.filter(|_| !(escaped && literal.contains("&#"))) {
            source.end -= math.literal.len() - literal.len();
            self.leaf(&visible, markdown, source, escaped)
        } else {
            self.unmapped(&visible);
            Some(())
        }
    }

    fn append_binary_math(&mut self, math: &NodeMath) -> Option<()> {
        let decoded = super::common::math_node_literal(math);
        let normalized = super::common::join_tex_lines(&decoded);
        if normalized != decoded.as_ref() {
            if !self.budget.spend(size_of::<Range<usize>>(), decoded.len()) {
                return None;
            }
            self.normalized_math
                .as_mut()?
                .push(self.text.len()..self.text.len().checked_add(normalized.len())?);
        }
        self.unmapped(&normalized);
        Some(())
    }

    fn inline_code(&mut self, node: &AstNode<'_>, code: &NodeCode, markdown: &str, lines: &[usize]) -> Option<()> {
        let source = source_range(node, markdown, lines).and_then(|range| {
            Some(range.start.checked_add(code.num_backticks)?..range.end.checked_sub(code.num_backticks)?)
        });
        if let Some(source) = source.filter(|range| markdown.get(range.clone()) == Some(code.literal.as_str())) {
            self.leaf(&code.literal, markdown, source, false)
        } else {
            self.unmapped(&code.literal);
            Some(())
        }
    }

    fn leaf(&mut self, visible: &str, markdown: &str, source: Range<usize>, escapes: bool) -> Option<()> {
        if self.normalized_math.is_some() {
            self.unmapped(visible);
            return Some(());
        }
        let raw = markdown.get(source.clone())?;
        let mut offset = 0;
        let mut at = 0;
        while let Some(character) = visible.get(at..)?.chars().next() {
            let start = offset;
            // Text decodes every character reference that is not escaped, so one reads as the text
            // it decodes to, mapped to the whole reference as one span: a term spelled with one is
            // still found and covered. ~keep
            if escapes
                && raw.get(offset..)?.starts_with('&')
                && let Some((decoded, length)) = character_reference(raw.get(offset..)?)
                && visible.get(at..)?.starts_with(decoded.as_str())
            {
                offset += length;
                for decoded_character in decoded.chars() {
                    self.push(
                        decoded_character,
                        Some(source.start + start..source.start + offset),
                        false,
                    );
                }
                at += decoded.len();
                if self.budget.failed {
                    return None;
                }
                continue;
            }
            at += character.len_utf8();
            if escapes
                && raw.as_bytes().get(offset) == Some(&b'\\')
                && character.is_ascii_punctuation()
                && raw.get(offset + 1..)?.starts_with(character)
            {
                offset += 1;
            }
            let next = raw.get(offset..)?.chars().next()?;
            if next != character {
                return None;
            }
            offset += next.len_utf8();
            self.push(
                character,
                Some(source.start + start..source.start + offset),
                offset - start == character.len_utf8(),
            );
            if self.budget.failed {
                return None;
            }
        }
        (offset == raw.len()).then_some(())
    }

    fn push(&mut self, character: char, source: Option<Range<usize>>, identity: bool) {
        self.span(character.encode_utf8(&mut [0; 4]), source, identity);
    }

    fn span(&mut self, text: &str, source: Option<Range<usize>>, identity: bool) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        let merge = identity
            && self.origins.last().is_some_and(|last| {
                last.identity
                    && last.visible.end == start
                    && last
                        .source
                        .as_ref()
                        .zip(source.as_ref())
                        .is_some_and(|(previous, next)| previous.end == next.start)
            });
        let Some(bytes) = text.len().checked_add(if merge { 0 } else { size_of::<Origin>() }) else {
            self.budget.failed = true;
            return;
        };
        if !self.budget.spend(bytes, text.len()) {
            return;
        }
        self.text.push_str(text);
        if merge {
            let last = self.origins.last_mut().expect("merge checked the last origin");
            last.source.as_mut().expect("merge checked the source").end =
                source.as_ref().expect("merge checked source").end;
            last.visible.end = self.text.len();
        } else {
            self.origins.push(Origin {
                visible: start..self.text.len(),
                source,
                identity,
                discarded_generated: false,
            });
        }
    }

    fn label(&mut self, text: &str, kind: PlainAtomKind) {
        let start = self.text.len();
        self.unmapped(text);
        if !text.is_empty() && !text.chars().any(char::is_whitespace) {
            if !self.budget.spend(size_of::<PlainAtom>(), 1) {
                return;
            }
            self.atoms.push(PlainAtom {
                visible: start..self.text.len(),
                kind,
            });
        }
    }

    fn atom(&mut self, text: &str, kind: PlainAtomKind) {
        let start = self.text.len();
        self.unmapped(text);
        if !text.is_empty() {
            if !self.budget.spend(size_of::<PlainAtom>(), 1) {
                return;
            }
            self.atoms.push(PlainAtom {
                visible: start..self.text.len(),
                kind,
            });
        }
    }

    fn discarded_label(&mut self, text: &str) {
        let start = self.text.len();
        let Some(bytes) = text.len().checked_add(size_of::<Origin>()) else {
            self.budget.failed = true;
            return;
        };
        if !self.budget.spend(bytes, text.len()) {
            return;
        }
        self.text.push_str(text);
        // This generated enum title disappears in Plain; its actual source kind is redacted separately. ~keep
        self.origins.push(Origin {
            visible: start..self.text.len(),
            source: None,
            identity: false,
            discarded_generated: true,
        });
    }

    fn unmapped(&mut self, text: &str) {
        self.span(text, None, false);
    }

    fn block_boundary(&mut self) {
        if !self.text.is_empty() {
            self.unmapped("\n\n");
        }
    }

    pub fn has_escaped_math_match(&self, sensitive: &[Range<usize>]) -> bool {
        self.atoms.iter().any(|atom| {
            if !matches!(atom.kind, PlainAtomKind::Math { escaped: true, .. }) {
                return false;
            }
            let index = sensitive.partition_point(|range| range.end <= atom.visible.start);
            sensitive.get(index).is_some_and(|range| range.start < atom.visible.end)
        })
    }

    pub fn has_normalized_math(&self) -> bool {
        self.normalized_math.as_ref().is_some_and(|changes| !changes.is_empty())
    }

    pub fn has_normalized_math_match(&self, sensitive: &[Range<usize>]) -> bool {
        self.normalized_math.iter().flatten().any(|change| {
            if change.is_empty() {
                // A deleted formula can expose a match starting or ending at the deletion. ~keep
                let index = sensitive.partition_point(|range| range.end < change.start);
                return sensitive.get(index).is_some_and(|range| range.start <= change.start);
            }
            let index = sensitive.partition_point(|range| range.end <= change.start);
            sensitive.get(index).is_some_and(|range| range.start < change.end)
        })
    }

    pub fn covered(&self, sensitive: &[Range<usize>], selected: &[Range<usize>]) -> bool {
        sensitive.iter().all(|finding| {
            let start = self
                .origins
                .partition_point(|origin| origin.visible.end <= finding.start);
            let end = self
                .origins
                .partition_point(|origin| origin.visible.start < finding.end);
            start < end
                && self.origins[start..end].iter().all(|origin| {
                    origin.discarded_generated
                        || origin.source_intersection(finding).is_some_and(|source| {
                            let index = selected.partition_point(|range| range.end <= source.start);
                            selected
                                .get(index)
                                .is_some_and(|range| range.start <= source.start && range.end >= source.end)
                        })
                })
        })
    }

    fn associate_atom(&self, label: &PlainAtom, plain: &str, start: usize, result: &mut Self) -> Option<usize> {
        let text = self.text.get(label.visible.clone())?;
        let (payload, end) = match label.kind {
            PlainAtomKind::DefaultAlert => {
                let kind = plain.get(start..)?.split_whitespace().next()?;
                let alert = super::comrak_bridge::admonition_alert_type(kind)?;
                (alert.default_title() == text).then_some(())?;
                result.discarded_label(text);
                return start.checked_add(kind.len());
            }
            PlainAtomKind::DisplayMath | PlainAtomKind::Math { display: true, .. } => {
                math_plain_payload(plain, start, text, "$$")?
            }
            PlainAtomKind::Math { display: false, .. } => math_plain_payload(plain, start, text, "$")?,
            kind @ (PlainAtomKind::FootnoteReference | PlainAtomKind::FootnoteDefinition) => {
                let suffix = if matches!(kind, PlainAtomKind::FootnoteDefinition) {
                    ":"
                } else {
                    ""
                };
                let marker = format!("[^{text}]{suffix}");
                let end = start.checked_add(marker.len())?;
                (plain.get(start..end)? == marker).then_some(())?;
                let payload_start = start.checked_add("[^".len())?;
                (payload_start..payload_start.checked_add(text.len())?, end)
            }
        };
        for (offset, character) in text.char_indices() {
            let source = payload.start + offset..payload.start + offset + character.len_utf8();
            let identity = plain.get(source.clone())?.starts_with(character);
            result.push(character, Some(source), identity);
        }
        Some(end)
    }

    // Consume complete streams, never search for a repeated value. Whitespace runs are
    // associated without changing either string supplied to the configured matchers. ~keep
    pub fn on_plain(&self, plain: &str, mut annotation_separator: Option<usize>) -> Option<Self> {
        let mut source = plain.char_indices().peekable();
        let (shown, hidden) = self.text.split_at(self.hidden_from.unwrap_or(self.text.len()));
        let mut visible = shown.char_indices().peekable();
        let mut result = Self {
            text: String::new(),
            origins: Vec::new(),
            atoms: Vec::new(),
            normalized_math: None,
            budget: self.budget.clone(),
            written_by_xberg: self.written_by_xberg,
            hidden_from: self.hidden_from,
        };
        if !shown.starts_with(char::is_whitespace) {
            while let Some((_, character)) = source.next_if(|(_, character)| character.is_whitespace()) {
                if !result.budget.spend(0, character.len_utf8()) {
                    return None;
                }
            }
        }
        let mut atoms = self.atoms.iter().peekable();
        while let Some((visible_start, character)) = visible.peek().copied() {
            if result.budget.failed {
                return None;
            }
            if source
                .next_if(|(index, character)| Some(*index) == annotation_separator && *character == ':')
                .is_some()
            {
                annotation_separator = None;
            }
            let (start, actual) = source.peek().copied()?;
            if let Some(label) = atoms.next_if(|label| label.visible.start == visible_start) {
                let end = self.associate_atom(label, plain, start, &mut result)?;
                while source.next_if(|(index, _)| *index < end).is_some() {}
                while visible.next_if(|(index, _)| *index < label.visible.end).is_some() {}
                continue;
            }
            if character.is_whitespace() && actual.is_whitespace() {
                let mut end = start;
                while let Some((index, next)) = source.next_if(|(_, next)| next.is_whitespace()) {
                    end = index + next.len_utf8();
                }
                let next_atom = atoms.peek().map(|atom| atom.visible.start);
                while visible
                    .next_if(|(index, next)| next.is_whitespace() && next_atom.is_none_or(|start| *index < start))
                    .is_some()
                {}
                let visible_end = visible.peek().map_or(shown.len(), |(index, _)| *index);
                let text = &self.text[visible_start..visible_end];
                let identity = text.len() == character.len_utf8() && plain.get(start..end) == Some(text);
                result.span(text, Some(start..end), identity);
            } else {
                if actual != character {
                    return None;
                }
                source.next();
                visible.next();
                result.push(character, Some(start..start + actual.len_utf8()), true);
            }
        }
        let trailing_whitespace =
            source.all(|(_, character)| character.is_whitespace() && result.budget.spend(0, character.len_utf8()));
        // The rendering that spells these values is dropped, so no source range has to cover them. ~keep
        if !hidden.is_empty() {
            result.discarded_label(hidden);
        }
        (!result.budget.failed && atoms.next().is_none() && annotation_separator.is_none() && trailing_whitespace)
            .then_some(result)
    }
}

/// The destinations and titles that the reference definitions of `markdown` spell.
fn reference_definitions(markdown: &str) -> HashSet<&str> {
    let mut spelled = HashSet::new();
    for line in markdown.lines().filter(|line| line.starts_with('[')) {
        let Some((_, target)) = line.split_once("]: ") else {
            continue;
        };
        let (address, title) = match target.strip_prefix('<').and_then(|angled| angled.split_once('>')) {
            Some(parts) => parts,
            None => target.split_at(target.find(' ').unwrap_or(target.len())),
        };
        spelled.insert(address);
        if let Some(title) = title.strip_prefix(" \"").and_then(|title| title.strip_suffix('"')) {
            spelled.insert(title);
        }
    }
    spelled
}

/// The link targets, link titles and code languages of `node` that source matching cannot read:
/// the writer encodes a space of a destination and escapes quotes and backslashes, and an address
/// can be percent-encoded already.
fn respelled_values<'m>(
    node: &AstNode<'_>,
    markdown: &'m str,
    lines: &[usize],
    definitions: &OnceCell<HashSet<&'m str>>,
    values: &mut BTreeSet<String>,
) {
    let data = node.data.borrow();
    let raw = || {
        source_range(node, markdown, lines)
            .and_then(|range| markdown.get(range))
            .unwrap_or_default()
    };
    match &data.value {
        NodeValue::Link(link) | NodeValue::Image(link) => {
            let raw = raw();
            let destination = raw.rfind("](").and_then(|start| raw.get(start + 2..));
            let address = link.url.as_str();
            let spelled = match destination {
                Some(destination) => destination.contains(address),
                None if raw.starts_with('<') => raw.contains(address.strip_prefix("mailto:").unwrap_or(address)),
                None => definitions
                    .get_or_init(|| reference_definitions(markdown))
                    .contains(address),
            };
            if !spelled {
                values.insert(address.to_owned());
            }
            if let Some(decoded) = percent_decoded(address) {
                values.insert(decoded);
            }
            let title = link.title.as_str();
            let spelled = title.is_empty()
                || destination.map_or_else(
                    || {
                        definitions
                            .get_or_init(|| reference_definitions(markdown))
                            .contains(title)
                    },
                    |destination| destination.contains(title),
                );
            if !spelled {
                values.insert(title.to_owned());
            }
        }
        NodeValue::CodeBlock(block) if !block.info.is_empty() => {
            if !raw().lines().next().is_some_and(|fence| fence.contains(&block.info)) {
                values.insert(block.info.clone());
            }
        }
        _ => {}
    }
}

/// `address` with its percent sequences decoded, or `None` when it has none.
fn percent_decoded(address: &str) -> Option<String> {
    let bytes = address.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let hex = |offset: usize| bytes.get(at + offset).and_then(|&byte| char::from(byte).to_digit(16));
        if byte == b'%'
            && let Some((high, low)) = hex(1).zip(hex(2))
        {
            decoded.push((high * 16 + low) as u8);
            at += 3;
        } else {
            decoded.push(byte);
            at += 1;
        }
    }
    (decoded.len() != bytes.len()).then(|| String::from_utf8_lossy(&decoded).into_owned())
}

fn math_plain_payload(plain: &str, start: usize, text: &str, delimiter: &str) -> Option<(Range<usize>, usize)> {
    let direct_end = start.checked_add(text.len())?;
    if plain.get(start..direct_end) == Some(text) {
        return Some((start..direct_end, direct_end));
    }
    let payload_start = start.checked_add(delimiter.len())?;
    let payload_end = payload_start.checked_add(text.len())?;
    let end = payload_end.checked_add(delimiter.len())?;
    (plain.get(start..payload_start) == Some(delimiter)
        && plain.get(payload_start..payload_end) == Some(text)
        && plain.get(payload_end..end) == Some(delimiter))
    .then_some((payload_start..payload_end, end))
}

fn structural(value: &NodeValue) -> Option<bool> {
    match value {
        NodeValue::Heading(_) | NodeValue::TableCell => Some(true),
        NodeValue::Document
        | NodeValue::BlockQuote
        | NodeValue::List(_)
        | NodeValue::Item(_)
        | NodeValue::DescriptionList
        | NodeValue::DescriptionItem(_)
        | NodeValue::DescriptionTerm
        | NodeValue::DescriptionDetails
        | NodeValue::Table(_)
        | NodeValue::TableRow(..)
        | NodeValue::Emph(..)
        | NodeValue::Strong(..)
        | NodeValue::Strikethrough(..)
        | NodeValue::Underline
        | NodeValue::Insert
        | NodeValue::Highlight
        | NodeValue::Superscript
        | NodeValue::Subscript
        | NodeValue::Link(_)
        | NodeValue::Image(_)
        | NodeValue::ThematicBreak(..) => Some(false),
        _ => None,
    }
}

/// The text a character reference at the start of `raw` decodes to, as CommonMark reads it, and
/// the reference's length. `None` when `raw` does not start with a reference that decodes. ~keep
fn character_reference(raw: &str) -> Option<(String, usize)> {
    let body = raw.strip_prefix('&')?;
    let end = body.bytes().take(33).position(|byte| byte == b';')?;
    let name = body.get(..end)?;
    if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'#') {
        return None;
    }
    let reference = raw.get(..end + 2)?;
    let arena = comrak::Arena::new();
    let root = comrak::parse_document(&arena, reference, &comrak::Options::default());
    let decoded: String = root
        .descendants()
        .filter_map(|node| match &node.data.borrow().value {
            NodeValue::Text(text) => Some(text.to_string()),
            _ => None,
        })
        .collect();
    (!decoded.is_empty() && decoded != reference).then_some((decoded, reference.len()))
}

fn source_range(node: &AstNode<'_>, markdown: &str, lines: &[usize]) -> Option<Range<usize>> {
    let position = node.data.borrow().sourcepos;
    let start = lines
        .get(position.start.line.checked_sub(1)?)?
        .checked_add(position.start.column.checked_sub(1)?)?;
    let end = lines
        .get(position.end.line.checked_sub(1)?)?
        .checked_add(position.end.column)?;
    markdown.get(start..end)?;
    Some(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_correspondence_ignores_only_the_certified_annotation_separator() {
        let limits = SecurityLimits::default();
        let markdown = "Jane **Doe**\n\n## Annotations\n\n- **Link** (page 1): safe";
        let plain = "  Jane Doe\n\nAnnotations:\nLink (page 1): safe";
        let projection = VisibleMarkdown::parse(markdown, &limits).unwrap();
        let separator = plain.find(":\n").unwrap();

        assert!(projection.on_plain(plain, None).is_none());
        assert!(projection.on_plain(plain, Some(separator + 1)).is_none());
        let proven = projection.on_plain(plain, Some(separator)).expect("verified separator");
        let sensitive = 0..8;
        let selected = 2..10;
        assert!(proven.covered(std::slice::from_ref(&sensitive), std::slice::from_ref(&selected)));

        let fake = "  Jane Doe:\n\nAnnotations:\nLink (page 1): safe";
        assert!(
            projection.on_plain(fake, Some(fake.rfind(":\n").unwrap())).is_none(),
            "a colon in the source body cannot borrow the appendix certificate"
        );
    }

    #[test]
    fn math_backslashes_are_unescaped_only_for_markdown_the_writer_produced() {
        let limits = SecurityLimits::default();
        let markdown = r"Let $a \\ b$ hold.";
        let written = VisibleMarkdown::parse_written(markdown, &limits).unwrap();
        let foreign = VisibleMarkdown::parse(markdown, &limits).unwrap();
        assert!(written.text.contains(r"a \ b"), "{:?}", written.text);
        assert!(foreign.text.contains(r"a \\ b"), "{:?}", foreign.text);
    }

    #[test]
    fn math_that_the_writer_does_not_escape_keeps_its_backslashes() {
        let limits = SecurityLimits::default();
        let display = VisibleMarkdown::parse_written("$$\na \\\\ b\n$$\n", &limits).unwrap();
        assert!(display.text.contains(r"a \\ b"), "{:?}", display.text);
        let code = VisibleMarkdown::parse_written("Let $`a \\\\ b`$ hold.\n", &limits).unwrap();
        assert!(code.text.contains(r"a \\ b"), "{:?}", code.text);
    }

    #[test]
    fn a_value_the_markdown_respells_needs_a_match_in_what_it_means() {
        let limits = SecurityLimits::default();
        let markdown = "See [report](Jane%20Doe.pdf \"the \\\"Q\\\" file\") now.";
        let projection = VisibleMarkdown::read(markdown, &limits, true).unwrap();

        assert_eq!(projection.text, "See report now.\n\nJane Doe.pdf\n\nthe \"Q\" file");
        let start = projection.text.find("Jane Doe").unwrap();
        let finding = start..start + "Jane Doe".len();
        assert!(!projection.covered(std::slice::from_ref(&finding), &[]));
        let proven = projection
            .on_plain("See report now.", None)
            .expect("plain correspondence");
        assert_eq!(proven.text, projection.text);
        assert!(proven.covered(std::slice::from_ref(&finding), &[]));
    }

    #[test]
    fn reference_definitions_spell_their_targets_and_titles() {
        let markdown = "[a][1] [b][2]\n\n[1]: <b c.pdf> \"t u\"\n[2]: d.pdf\n";
        let projection = VisibleMarkdown::read(markdown, &SecurityLimits::default(), true).unwrap();

        assert_eq!(projection.text, "a b");
    }

    #[test]
    fn a_cell_or_heading_reading_holds_only_the_visible_text() {
        let projection = VisibleMarkdown::parse("[report](Jane%20Doe.pdf)", &SecurityLimits::default()).unwrap();

        assert_eq!(projection.text, "report");
    }

    #[test]
    fn a_value_the_markdown_spells_as_it_is_adds_nothing() {
        let markdown = "[a](<b c.pdf> \"t\") <jane@example.com> ![i](x.png)\n\n```rust\nfn f() {}\n```\n";
        let projection = VisibleMarkdown::read(markdown, &SecurityLimits::default(), true).unwrap();

        assert!(!projection.text.contains("b c.pdf"), "{:?}", projection.text);
        assert!(!projection.text.contains("x.png"), "{:?}", projection.text);
        assert!(!projection.text.contains("mailto:"), "{:?}", projection.text);
    }

    #[test]
    fn a_document_of_several_megabytes_is_read_with_the_default_limits() {
        let paragraph = "lorem ipsum dolor sit amet\n\n";
        let markdown = paragraph.repeat(6 * 1024 * 1024 / paragraph.len());

        let read = VisibleMarkdown::read(&markdown, &SecurityLimits::default(), true)
            .unwrap_or_else(|limit| panic!("{limit:?}"));

        assert_eq!(read.text, markdown.trim_end());
    }

    #[test]
    fn a_document_past_the_content_limit_is_refused_by_name() {
        let limits = SecurityLimits {
            max_content_size: 16,
            ..Default::default()
        };

        let refused = VisibleMarkdown::read("seventeen bytes!!", &limits, true).err();

        assert_eq!(refused, Some(Some("max_content_size")));
    }
}
