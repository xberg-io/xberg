//! OmniDocBench's table HTML normalization, ported from `src/core/preprocess/data_preprocess.py`
//! (`normalized_html_table`, `normalize_table_html_cell_text`, `normalize_table_cell_text`) at
//! github.com/opendatalab/OmniDocBench commit baf13e5a009cb3bc7400ab7891b6a05d7fd330b7.
//!
//! Both the ground truth and the prediction pass through [`normalized_html_table`] before they are
//! matched and before TEDS parses them.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use super::html_tree::{self, Element, Node};

/// LaTeX commands upstream rewrites inside table cells, applied in this order (`TABLE_LATEX_TEXT_REPLACEMENTS`).
const LATEX_TEXT_REPLACEMENTS: [(&str, &str); 31] = [
    (r"\checkmark", "√"),
    (r"\checked", "√"),
    (r"\surd", "√"),
    (r"\times", "×"),
    (r"\xmark", "×"),
    (r"\crossmark", "×"),
    (r"\pm", "±"),
    (r"\mp", "∓"),
    (r"\alpha", "α"),
    (r"\beta", "β"),
    (r"\gamma", "γ"),
    (r"\gama", "γ"),
    (r"\mu", "μ"),
    (r"\lambda", "λ"),
    (r"\theta", "θ"),
    (r"\eta", "η"),
    (r"\pi", "π"),
    (r"\rho", "ρ"),
    (r"\sigma", "σ"),
    (r"\omega", "ω"),
    (r"\delta", "δ"),
    (r"\Delta", "Δ"),
    (r"\epsilon", "ε"),
    (r"\varepsilon", "ε"),
    (r"\phi", "φ"),
    (r"\varphi", "φ"),
    (r"\tau", "τ"),
    (r"\partial", "∂"),
    (r"\varnothing", "∅"),
    (r"\emptyset", "∅"),
    (r"\sim", "～"),
];

/// Symbols upstream folds to one glyph (`TABLE_DIRECT_TEXT_REPLACEMENTS`).
const DIRECT_TEXT_REPLACEMENTS: [(&str, &str); 16] = [
    ("✓", "√"),
    ("✔", "√"),
    ("☑", "√"),
    ("✅", "√"),
    ("🗸", "√"),
    ("✗", "×"),
    ("✘", "×"),
    ("✕", "×"),
    ("✖", "×"),
    ("☒", "×"),
    ("❌", "×"),
    ("╳", "×"),
    ("⨯", "×"),
    ("Ø", "∅"),
    ("∼", "～"),
    ("〜", "～"),
];

/// Escaped characters upstream unescapes after the symbol replacements.
const ESCAPE_REPLACEMENTS: [(&str, &str); 4] = [(r"\%", "%"), (r"\#", "#"), (r"\&", "&"), (r"\_", "_")];

/// A cell holding only one of these is a dash placeholder (`TABLE_STANDALONE_TEXT_REPLACEMENTS`).
const STANDALONE_DASHES: [&str; 5] = ["-", "–", "−", "－", "—"];

/// Math delimiters stripped from a whole cell (`TABLE_MATH_WRAPPERS`), longest first.
const MATH_WRAPPERS: [(&str, &str); 4] = [("$$", "$$"), (r"\[", r"\]"), (r"\(", r"\)"), ("$", "$")];

/// Longest inner text upstream unwraps from math delimiters.
const MAX_UNWRAPPED_MATH_CHARS: usize = 128;

/// Tags `clean_table` deletes verbatim (only in their attribute-less form, as upstream does).
const CLEANED_TAGS: [&str; 11] = [
    "<sup>",
    "</sup>",
    "<sub>",
    "</sub>",
    "<span>",
    "</span>",
    "<div>",
    "</div>",
    "<p>",
    "</p>",
    "<spandata-span-identity=\"\">",
];

/// The characters BeautifulSoup's `endData` counts as whitespace (`ASCII_SPACES`).
const BS4_ASCII_SPACES: &str = " \n\t\x0c\r";

static TABLE_INNER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<table\b[^>]*>(.*)</table>").expect("invalid table regex"));
static PRESENTATION_ATTR_RES: LazyLock<[Regex; 5]> = LazyLock::new(|| {
    ["style", "height", "width", "align", "class"]
        .map(|name| Regex::new(&format!(r#"( {name}=".*?")"#)).expect("invalid attribute regex"))
});
static TBODY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?tbody>").expect("invalid tbody regex"));
static WHITESPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("invalid whitespace regex"));
static COLGROUP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<colgroup>.*?</colgroup>").expect("invalid colgroup regex"));

/// Normalize one cell text run the way upstream's `normalize_table_cell_text` does.
pub fn normalize_cell_text(text: &str) -> String {
    let text: String = text.nfkc().collect();
    let text = text.replace('\u{a0}', " ").replace('\u{200b}', "");
    let text = apply_symbol_replacements(&text);
    let text = strip_math_wrappers(&text);
    let text = apply_symbol_replacements(&text);
    let text = if STANDALONE_DASHES.contains(&text.trim()) {
        "—".to_string()
    } else {
        text
    };
    WHITESPACE_RE.replace_all(&text, " ").trim().to_string()
}

fn apply_symbol_replacements(text: &str) -> String {
    let mut text = text.to_string();
    for (from, to) in LATEX_TEXT_REPLACEMENTS
        .iter()
        .chain(DIRECT_TEXT_REPLACEMENTS.iter())
        .chain(ESCAPE_REPLACEMENTS.iter())
    {
        if text.contains(from) {
            text = text.replace(from, to);
        }
    }
    text
}

fn strip_math_wrappers(text: &str) -> String {
    let mut text = text.trim().to_string();
    'unwrap: loop {
        for (left, right) in MATH_WRAPPERS {
            if text.len() < left.len() + right.len() || !text.starts_with(left) || !text.ends_with(right) {
                continue;
            }
            let inner = text[left.len()..text.len() - right.len()].trim();
            let unwrappable = !inner.is_empty()
                && inner.chars().count() <= MAX_UNWRAPPED_MATH_CHARS
                && !inner.contains(['<', '>', '$']);
            if unwrappable {
                text = inner.to_string();
                continue 'unwrap;
            }
        }
        return text;
    }
}

/// `_process_table_dom`'s structural edits: `th` becomes `td`, `thead`/`tbody`/`span` are
/// unwrapped and `math` becomes `$alttext$`.
fn process_dom(nodes: Vec<Node>) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::with_capacity(nodes.len());
    for node in nodes {
        match node {
            Node::Text(text) => push_text(&mut out, &text),
            Node::Element(mut element) => match element.tag.as_str() {
                "thead" | "tbody" | "span" => process_dom(element.children)
                    .into_iter()
                    .for_each(|child| push_node(&mut out, child)),
                "math" => {
                    let alttext = element.attr("alttext").unwrap_or_default().to_string();
                    push_text(&mut out, &format!("${alttext}$"));
                }
                _ => {
                    if element.tag == "th" {
                        element.tag = "td".to_string();
                    }
                    element.children = process_dom(element.children);
                    out.push(Node::Element(element));
                }
            },
        }
    }
    out
}

/// Append a node, merging text with a preceding text run.
fn push_node(out: &mut Vec<Node>, node: Node) {
    match node {
        Node::Text(text) => push_text(out, &text),
        other => out.push(other),
    }
}

/// Append text, merging with a preceding text run as BeautifulSoup's re-parse does.
fn push_text(out: &mut Vec<Node>, text: &str) {
    if let Some(Node::Text(previous)) = out.last_mut() {
        previous.push_str(text);
    } else {
        out.push(Node::Text(text.to_string()));
    }
}

/// BeautifulSoup's parse-time whitespace rule (`endData`), applied once per parse upstream makes: a
/// text run of only ASCII whitespace becomes `"\n"` when it holds a newline and `" "` otherwise,
/// except inside `pre` and `textarea`. The newline is later deleted, so blank runs spanning lines
/// vanish while same-line ones survive as one space.
fn collapse_blank_text(nodes: &mut [Node]) {
    for node in nodes {
        match node {
            Node::Text(text) if !text.is_empty() && text.chars().all(|c| BS4_ASCII_SPACES.contains(c)) => {
                *text = if text.contains('\n') { "\n" } else { " " }.to_string();
            }
            Node::Text(_) => {}
            Node::Element(element) if matches!(element.tag.as_str(), "pre" | "textarea") => {}
            Node::Element(element) => collapse_blank_text(&mut element.children),
        }
    }
}

/// `normalize_table_html_cell_text`: every text run inside a cell is normalized on its own.
fn normalize_cells(nodes: &mut [Node], in_cell: bool) {
    for node in nodes {
        match node {
            Node::Text(text) if in_cell => *text = normalize_cell_text(text),
            Node::Text(_) => {}
            Node::Element(element) => {
                let cell = in_cell || element.tag == "td";
                normalize_cells(&mut element.children, cell);
            }
        }
    }
}

/// Upstream's `normalized_html_table`: the normalized `<html><body><table>` document both sides
/// are matched and scored on, or an empty string when the input holds no table.
pub fn normalized_html_table(html: &str) -> String {
    if !html.replace(' ', "").replace('\'', "\"").contains("<table") {
        return String::new();
    }
    let mut nodes = html_tree::parse(html);
    collapse_blank_text(&mut nodes);
    let mut nodes = process_dom(nodes);
    collapse_blank_text(&mut nodes);
    normalize_cells(&mut nodes, false);
    let serialized = html_tree::serialize(&nodes).replace('\n', "");
    let serialized: String = serialized.nfkc().collect();
    let mut table: String = TABLE_INNER_RE
        .captures_iter(serialized.trim())
        .map(|captures| captures[1].to_string())
        .collect();
    for attribute in PRESENTATION_ATTR_RES.iter() {
        table = attribute.replace_all(&table, "").into_owned();
    }
    let table = TBODY_RE.replace_all(&table, "");
    let table = WHITESPACE_RE.replace_all(&table, " ");
    let mut document = format!("<html><body><table border=\"1\" >{table}</table></body></html>");
    for tag in CLEANED_TAGS {
        document = document.replace(tag, "");
    }
    COLGROUP_RE.replace_all(&document, "").into_owned()
}

/// The `table` a normalized document holds directly under `body` (lxml's `xpath('body/table')`).
pub fn body_table(document: &[Node]) -> Option<&Element> {
    let body = html_tree::find_first(document, "body")?;
    body.elements().find(|element| element.tag == "table")
}

#[cfg(test)]
#[path = "table_normalize/tests.rs"]
mod tests;
