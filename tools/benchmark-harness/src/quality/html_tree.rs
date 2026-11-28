//! A small, tolerant HTML element tree for table scoring.
//!
//! OmniDocBench's evaluator normalizes table HTML with BeautifulSoup and scores it after parsing it
//! with lxml. This parser stands in for both on table markup: tag and attribute names are
//! lowercased, character references are decoded, comments and doctypes are dropped, void elements
//! (`br`, `img`, ...) have no children, an open `td`/`th` is closed by the next cell or row, an
//! open `tr` by the next row and an open `thead`/`tbody`/`tfoot` by the next section, as libxml2's
//! HTML parser does. An end tag closes the nearest open element of that name; one with no open
//! element is ignored.

const VOID_ELEMENTS: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
];

/// An element or a text run.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Element(Element),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

impl Element {
    fn new(tag: &str, attrs: Vec<(String, String)>) -> Self {
        Self {
            tag: tag.to_string(),
            attrs,
            children: Vec::new(),
        }
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Child elements, text skipped.
    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|child| match child {
            Node::Element(element) => Some(element),
            Node::Text(_) => None,
        })
    }

    /// Number of elements below this one, at any depth (lxml's `len(node.xpath(".//*"))`).
    pub fn descendant_count(&self) -> usize {
        self.elements().map(|child| 1 + child.descendant_count()).sum()
    }
}

/// One lexical piece of HTML: a tag (lowercased name, closing flag, raw body) or text.
enum Piece<'a> {
    Tag { name: String, closing: bool, body: &'a str },
    Text(&'a str),
}

/// Split `html` into tags and text. Comments, doctypes and processing instructions are dropped; a
/// `<` that does not open a tag is text.
fn pieces(html: &str) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    let mut offset = 0;
    while let Some(relative) = html[offset..].find('<') {
        let open = offset + relative;
        if open > offset {
            pieces.push(Piece::Text(&html[offset..open]));
        }
        let after = &html[open + 1..];
        if let Some(comment) = after.strip_prefix("!--") {
            offset = comment.find("-->").map_or(html.len(), |end| open + 4 + end + 3);
            continue;
        }
        let closing = after.starts_with('/');
        let name_start = usize::from(closing);
        let opens_tag = after[name_start..].starts_with(|c: char| c.is_ascii_alphabetic())
            || after.starts_with('!')
            || after.starts_with('?');
        let Some(close) = after.find('>').filter(|_| opens_tag) else {
            pieces.push(Piece::Text("<"));
            offset = open + 1;
            continue;
        };
        let body = &after[..close];
        let name: String = body[name_start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        let end = open + 1 + close + 1;
        if !name.is_empty() {
            pieces.push(Piece::Tag { name, closing, body });
        }
        offset = end;
    }
    if offset < html.len() {
        pieces.push(Piece::Text(&html[offset..]));
    }
    pieces
}

/// Decode the character references tables carry; an unknown named reference is kept as written.
fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let decoded = after.find(';').filter(|&end| end <= 10).and_then(|end| {
            let reference = &after[..end];
            let character = match reference {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => reference
                    .strip_prefix("#x")
                    .or_else(|| reference.strip_prefix("#X"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| reference.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                    .and_then(char::from_u32),
            };
            character.map(|character| (character, end))
        });
        match decoded {
            Some((character, end)) => {
                out.push(character);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Index of the first character at or after `index` that `skip` does not accept.
fn skip_while(chars: &[char], mut index: usize, skip: impl Fn(char) -> bool) -> usize {
    while index < chars.len() && skip(chars[index]) {
        index += 1;
    }
    index
}

/// An attribute value starting at `index` (quoted or bare) and the index after it.
fn attr_value(chars: &[char], index: usize) -> (String, usize) {
    match chars.get(index) {
        Some(&quote) if quote == '"' || quote == '\'' => {
            let end = skip_while(chars, index + 1, |c| c != quote);
            (chars[index + 1..end].iter().collect(), end + 1)
        }
        _ => {
            let end = skip_while(chars, index, |c| !c.is_whitespace());
            (chars[index..end].iter().collect(), end)
        }
    }
}

/// Attributes of a tag body (`td colspan="2" class=x`), names lowercased, values decoded.
fn parse_attrs(body: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let chars: Vec<char> = body.trim_start_matches('/').chars().collect();
    let mut index = skip_while(&chars, 0, |c| c.is_ascii_alphanumeric());
    while index < chars.len() {
        index = skip_while(&chars, index, |c| c.is_whitespace() || c == '/');
        let name_start = index;
        index = skip_while(&chars, index, |c| !c.is_whitespace() && !matches!(c, '=' | '/' | '>'));
        if index == name_start {
            index += 1;
            continue;
        }
        let name: String = chars[name_start..index].iter().collect::<String>().to_ascii_lowercase();
        index = skip_while(&chars, index, char::is_whitespace);
        let mut value = String::new();
        if chars.get(index) == Some(&'=') {
            index = skip_while(&chars, index + 1, char::is_whitespace);
            (value, index) = attr_value(&chars, index);
        }
        attrs.push((name, decode_entities(&value)));
    }
    attrs
}

/// Tags whose start closes an open element of one of the returned names, without crossing a table.
fn implicitly_closed_by(tag: &str) -> &'static [&'static str] {
    match tag {
        "td" | "th" => &["td", "th"],
        "tr" => &["tr", "td", "th"],
        "thead" | "tbody" | "tfoot" => &["thead", "tbody", "tfoot", "tr", "td", "th"],
        _ => &[],
    }
}

struct TreeBuilder {
    stack: Vec<Element>,
}

impl TreeBuilder {
    fn close_top(&mut self) {
        if self.stack.len() > 1
            && let Some(element) = self.stack.pop()
            && let Some(parent) = self.stack.last_mut()
        {
            parent.children.push(Node::Element(element));
        }
    }

    fn close_until(&mut self, depth: usize) {
        while self.stack.len() > depth {
            self.close_top();
        }
    }

    fn start(&mut self, name: &str, body: &str) {
        let closes = implicitly_closed_by(name);
        let table_floor = self
            .stack
            .iter()
            .rposition(|element| element.tag == "table")
            .map_or(1, |position| position + 1);
        if let Some(offset) = self.stack[table_floor..]
            .iter()
            .position(|element| closes.contains(&element.tag.as_str()))
        {
            self.close_until(table_floor + offset);
        }
        let element = Element::new(name, parse_attrs(body));
        if VOID_ELEMENTS.contains(&name) {
            if let Some(parent) = self.stack.last_mut() {
                parent.children.push(Node::Element(element));
            }
        } else {
            self.stack.push(element);
        }
    }

    fn end(&mut self, name: &str) {
        if let Some(position) = self.stack.iter().rposition(|element| element.tag == name)
            && position > 0
        {
            self.close_until(position);
        }
    }

    fn text(&mut self, text: &str) {
        if let Some(parent) = self.stack.last_mut() {
            let decoded = decode_entities(text);
            if let Some(Node::Text(previous)) = parent.children.last_mut() {
                previous.push_str(&decoded);
            } else {
                parent.children.push(Node::Text(decoded));
            }
        }
    }
}

/// Parse `html` into the children of a document root.
pub fn parse(html: &str) -> Vec<Node> {
    let mut builder = TreeBuilder {
        stack: vec![Element::new("#root", Vec::new())],
    };
    for piece in pieces(html) {
        match piece {
            Piece::Text(text) => builder.text(text),
            Piece::Tag {
                name,
                closing: false,
                body,
            } => builder.start(&name, body),
            Piece::Tag {
                name, closing: true, ..
            } => builder.end(&name),
        }
    }
    builder.close_until(1);
    builder.stack.pop().map(|root| root.children).unwrap_or_default()
}

/// Serialize like BeautifulSoup's `str(soup)` followed by `html.unescape`: double-quoted
/// attributes, `<br/>` for void elements, text as is.
pub fn serialize(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        serialize_node(node, &mut out);
    }
    out
}

fn serialize_node(node: &Node, out: &mut String) {
    match node {
        Node::Text(text) => out.push_str(text),
        Node::Element(element) => {
            out.push('<');
            out.push_str(&element.tag);
            for (name, value) in &element.attrs {
                out.push(' ');
                out.push_str(name);
                out.push_str("=\"");
                out.push_str(value);
                out.push('"');
            }
            if VOID_ELEMENTS.contains(&element.tag.as_str()) {
                out.push_str("/>");
                return;
            }
            out.push('>');
            for child in &element.children {
                serialize_node(child, out);
            }
            out.push_str("</");
            out.push_str(&element.tag);
            out.push('>');
        }
    }
}

/// The first element named `tag` in document order.
pub fn find_first<'a>(nodes: &'a [Node], tag: &str) -> Option<&'a Element> {
    nodes.iter().find_map(|node| match node {
        Node::Element(element) if element.tag == tag => Some(element),
        Node::Element(element) => find_first(&element.children, tag),
        Node::Text(_) => None,
    })
}

#[cfg(test)]
#[path = "html_tree/tests.rs"]
mod tests;
