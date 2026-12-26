//! What `ConversionOptions` change in the walk, following the conversion library, so that the
//! element tree holds what that conversion would write.

use html_to_markdown_rs::options::HiddenContent;
use html_to_markdown_rs::{ConversionOptions, PreprocessingPreset};

/// The depth the conversion library stops at, by default and at most.
const MAX_DEPTH: usize = 1024;

/// The elements whose `data-as` attribute counts when `data_as_elements` is unset.
const DEFAULT_DATA_AS_ELEMENTS: [&str; 2] = ["span", "div"];

/// The elements a `data-as` attribute can name.
const DATA_AS_TARGETS: [&str; 13] = [
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "li",
    "ul",
    "ol",
    "blockquote",
    "pre",
    "div",
];

/// One attribute of a start tag.
static ATTRIBUTE_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#"([^\s"'>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?"#).unwrap()
});

/// One simple selector of a compound selector.
#[derive(Debug)]
enum Part {
    Tag(String),
    Id(String),
    Class(String),
    Attribute {
        name: String,
        /// The operator before `=` (`=` alone for equality) and the value.
        value: Option<(char, String)>,
    },
}

/// Class and id names that mark navigation, as the conversion library lists them.
const NAVIGATION_NAMES: &[&str] = &[
    "nav",
    "navigation",
    "navbar",
    "breadcrumbs",
    "breadcrumb",
    "toc",
    "sidebar",
    "sidenav",
    "menu",
    "menubar",
    "mainmenu",
    "subnav",
    "tabs",
    "tablist",
    "toolbar",
    "pager",
    "pagination",
    "skipnav",
    "skip-link",
    "skiplinks",
    "site-nav",
    "site-menu",
    "site-header",
    "site-footer",
    "topbar",
    "bottombar",
    "masthead",
    "vector-nav",
    "vector-header",
    "vector-footer",
];

const NOISE_NAMES: &[&str] = &[
    "cookie",
    "consent",
    "gdpr",
    "banner",
    "advertisement",
    "ad-container",
    "advert",
    "social-share",
    "share-buttons",
    "popup",
    "modal-overlay",
    "newsletter-signup",
];

#[derive(Debug)]
pub(super) struct ContentSelection {
    preprocessing: bool,
    aggressive: bool,
    remove_navigation: bool,
    remove_forms: bool,
    strip_tags: Vec<String>,
    preserve_tags: Vec<String>,
    skip_images: bool,
    excluded: Vec<Vec<Part>>,
    hidden_content: HiddenContent,
    max_depth: usize,
    data_as: Vec<String>,
    base_url: Option<url::Url>,
}

impl ContentSelection {
    pub(super) fn new(options: &ConversionOptions) -> Self {
        let preprocessing = &options.preprocessing;
        Self {
            preprocessing: preprocessing.enabled && preprocessing.preset != PreprocessingPreset::Minimal,
            aggressive: preprocessing.preset == PreprocessingPreset::Aggressive,
            remove_navigation: preprocessing.remove_navigation,
            remove_forms: preprocessing.remove_forms,
            strip_tags: options.strip_tags.clone(),
            preserve_tags: options.preserve_tags.clone(),
            skip_images: options.skip_images,
            excluded: options
                .exclude_selectors
                .iter()
                .flat_map(|selector| selector.split(','))
                .filter_map(|selector| parse_compound(selector.trim()))
                .collect(),
            hidden_content: options.hidden_content,
            max_depth: options.max_depth.map_or(MAX_DEPTH, |depth| depth.min(MAX_DEPTH)),
            data_as: options.data_as_elements.clone().unwrap_or_else(|| {
                DEFAULT_DATA_AS_ELEMENTS
                    .iter()
                    .map(|element| (*element).to_string())
                    .collect()
            }),
            base_url: options.base_url.as_deref().and_then(|base| url::Url::parse(base).ok()),
        }
    }

    /// The depth, counted from the root element at 0, from which only text is kept.
    pub(super) fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// The address that relative links and pictures are resolved against.
    pub(super) fn base_url(&self) -> Option<&url::Url> {
        self.base_url.as_ref()
    }

    /// The element that the `data-as` attribute of a `tag` element makes it stand for.
    pub(super) fn data_as(&self, tag: &str, attrs: &str) -> Option<&'static str> {
        if !self.data_as.iter().any(|element| element.eq_ignore_ascii_case(tag)) {
            return None;
        }
        let value = attribute(attrs, "data-as")?;
        DATA_AS_TARGETS
            .into_iter()
            .find(|target| value.trim_ascii().eq_ignore_ascii_case(target))
    }

    /// Whether the element is one a browser does not show at first and `hidden_content` drops.
    /// `content` returns what follows its start tag, up to and including its end tag; finding it
    /// reads ahead, so it is asked for only where the answer depends on it.
    pub(super) fn hides<'a>(&self, tag: &str, attrs: &str, content: impl FnOnce() -> &'a str) -> bool {
        if self.hidden_content != HiddenContent::Drop {
            return false;
        }
        if attribute(attrs, "hidden").is_some() {
            return true;
        }
        let Some(style) = attribute(attrs, "style") else {
            return false;
        };
        let style = Visibility::of(&style);
        // `font-size: 0` also spaces inline blocks, whose children set a size again. ~keep
        style.not_rendered || (style.font_size_zero == Some(true) && tag != "img" && !shows_content(content()))
    }

    /// Whether `tag` is a `<template>` or `<noscript>` whose content is not kept.
    fn is_inert(&self, tag: &str, attrs: &str) -> bool {
        match tag {
            "template" => {
                self.hidden_content == HiddenContent::Drop
                    || (self.hidden_content == HiddenContent::Reachable
                        && !attribute(attrs, "shadowrootmode").is_some_and(|mode| {
                            mode.eq_ignore_ascii_case("open") || mode.eq_ignore_ascii_case("closed")
                        }))
            }
            "noscript" => self.hidden_content != HiddenContent::All,
            _ => false,
        }
    }

    /// Whether `tag` and everything in it is left out. `page_header` says whether a `<header>` here
    /// is the page's own, not an article's or a section's.
    pub(super) fn drops(&self, tag: &str, attrs: &str, page_header: bool) -> bool {
        (self.skip_images && tag == "img")
            || (self.is_inert(tag, attrs) && !self.preserves(tag))
            || self.preprocessing_drops(tag, attrs, page_header)
            || self
                .excluded
                .iter()
                .any(|parts| parts.iter().all(|part| matches_part(part, tag, attrs)))
    }

    /// Whether `tag` is unwrapped: its content is kept and the tag itself does nothing.
    pub(super) fn strips(&self, tag: &str) -> bool {
        self.strip_tags.iter().any(|stripped| stripped == tag)
    }

    /// Whether `tag` is written as the HTML it is.
    pub(super) fn preserves(&self, tag: &str) -> bool {
        self.preserve_tags.iter().any(|preserved| preserved == tag)
    }

    fn preprocessing_drops(&self, tag: &str, attrs: &str, page_header: bool) -> bool {
        if !self.preprocessing {
            return false;
        }
        if self.remove_forms && tag == "form" {
            return true;
        }
        if !self.remove_navigation {
            return false;
        }
        match tag {
            "nav" => true,
            "header" => page_header || has_navigation_hint(attrs),
            "footer" | "aside" => self.aggressive || has_navigation_hint(attrs),
            _ => {
                self.aggressive
                    && (has_navigation_hint(attrs)
                        || has_name(attrs, "class", NOISE_NAMES)
                        || has_name(attrs, "id", NOISE_NAMES))
            }
        }
    }
}

/// What an inline `style` says about whether its element is rendered.
struct Visibility {
    /// `display: none` or `visibility: hidden`.
    not_rendered: bool,
    /// Whether the declared `font-size` is zero; `None` when none is declared.
    font_size_zero: Option<bool>,
}

impl Visibility {
    /// The last declaration of a property wins, as in CSS.
    fn of(style: &str) -> Self {
        static COMMENT_RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?s)/\*.*?(?:\*/|$)").unwrap());
        let style = COMMENT_RE.replace_all(style, "");
        let (mut display, mut visibility, mut font_size_zero) = (false, false, None);
        for declaration in style.split(';') {
            let Some((property, value)) = declaration.split_once(':') else {
                continue;
            };
            let property = property.trim();
            let value = value.split('!').next().unwrap_or("").trim();
            if property.eq_ignore_ascii_case("display") {
                display = value.eq_ignore_ascii_case("none");
            } else if property.eq_ignore_ascii_case("visibility") {
                visibility = value.eq_ignore_ascii_case("hidden");
            } else if property.eq_ignore_ascii_case("font-size") {
                font_size_zero = Some(is_zero_length(value));
            }
        }
        Self {
            not_rendered: display || visibility,
            font_size_zero,
        }
    }
}

fn is_zero_length(value: &str) -> bool {
    let digits = value
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(digits);
    let unit = unit.trim().to_ascii_lowercase();
    number.contains('0')
        && number.chars().all(|c| c == '0' || c == '.')
        && number.matches('.').count() <= 1
        && matches!(
            unit.as_str(),
            "" | "px"
                | "pt"
                | "pc"
                | "em"
                | "rem"
                | "ex"
                | "ch"
                | "vw"
                | "vh"
                | "vmin"
                | "vmax"
                | "cm"
                | "mm"
                | "in"
                | "q"
                | "%"
        )
}

/// Whether an element of `font-size: 0` still shows something: a picture, or text in a size set
/// again.
fn shows_content(content: &str) -> bool {
    let mut from = 0;
    while let Some(offset) = content[from..].find('<') {
        let start = from + offset;
        if content[start..].starts_with("<!--") {
            let Some(end) = content[start..].find("-->") else {
                break;
            };
            from = start + end + 3;
            continue;
        }
        let Some(end) = content[start..].find('>') else {
            break;
        };
        let raw = content[start + 1..start + end].trim_end_matches('/').trim();
        from = start + end + 1;
        if raw.starts_with('/') {
            continue;
        }
        let (name, attrs) = super::split_tag_name(raw);
        let style = attribute(attrs, "style").map(|style| Visibility::of(&style));
        if attribute(attrs, "hidden").is_some() || style.as_ref().is_some_and(|style| style.not_rendered) {
            if !content[start..from].ends_with("/>") && !super::is_void_element(&name.to_ascii_lowercase()) {
                from += super::element_end(&content[from..], name);
            }
            continue;
        }
        if name.eq_ignore_ascii_case("img") || style.is_some_and(|style| style.font_size_zero == Some(false)) {
            return true;
        }
    }
    false
}

/// `reference` against `base`, or `None` when it stays as written: it is an address of its own or
/// cannot be joined.
pub(super) fn resolve_reference(base: &url::Url, reference: &str) -> Option<String> {
    if url::Url::parse(reference).is_ok() {
        return None;
    }
    base.join(reference).ok().map(String::from)
}

/// The value of the attribute `name`, decoded; empty for an attribute without one.
pub(super) fn attribute(attrs: &str, name: &str) -> Option<String> {
    ATTRIBUTE_RE
        .captures_iter(attrs)
        .find(|caps| caps[1].eq_ignore_ascii_case(name))
        .map(|caps| {
            let value = (2..=4)
                .find_map(|group| caps.get(group))
                .map_or("", |value| value.as_str());
            super::decode_attribute(value).into_owned()
        })
}

fn has_name(attrs: &str, name: &str, keywords: &[&str]) -> bool {
    attribute(attrs, name).is_some_and(|value| {
        value.split_whitespace().any(|token| {
            let token = token.replace(['_', ':', '.', '/'], "-").to_ascii_lowercase();
            keywords.contains(&token.as_str())
        })
    })
}

fn has_navigation_hint(attrs: &str) -> bool {
    has_name(attrs, "role", &["navigation", "menubar", "tablist", "toolbar"])
        || attribute(attrs, "aria-label").is_some_and(|label| {
            let label = label.to_ascii_lowercase();
            ["navigation", "menu", "contents", "table of contents", "toc"]
                .iter()
                .any(|keyword| label.contains(keyword))
        })
        || has_name(attrs, "class", NAVIGATION_NAMES)
        || has_name(attrs, "id", NAVIGATION_NAMES)
}

/// A selector without a combinator or a pseudo-class; the conversion matches nothing with those.
fn parse_compound(selector: &str) -> Option<Vec<Part>> {
    let is_name = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
    let name_end = |text: &str| text.find(|c: char| !is_name(c)).unwrap_or(text.len());
    let mut parts = Vec::new();
    let mut rest = selector;
    let mut all = false;
    if let Some(after) = rest.strip_prefix('*') {
        rest = after;
        all = true;
    } else if name_end(rest) > 0 {
        let end = name_end(rest);
        parts.push(Part::Tag(rest[..end].to_string()));
        rest = &rest[end..];
    }
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('[') {
            let close = after.find(']')?;
            let inside = &after[..close];
            parts.push(match inside.split_once('=') {
                Some((name, value)) => {
                    let operator = name.chars().next_back().filter(|c| matches!(c, '~' | '^' | '$' | '*'));
                    Part::Attribute {
                        name: name.trim_end_matches(['~', '^', '$', '*']).trim().to_string(),
                        value: Some((
                            operator.unwrap_or('='),
                            value.trim().trim_matches(['"', '\'']).to_string(),
                        )),
                    }
                }
                None => Part::Attribute {
                    name: inside.trim().to_string(),
                    value: None,
                },
            });
            rest = &after[close + 1..];
            continue;
        }
        let kind = rest.chars().next().filter(|c| matches!(c, '.' | '#'))?;
        let after = &rest[1..];
        let end = name_end(after);
        if end == 0 {
            return None;
        }
        let name = after[..end].to_string();
        parts.push(if kind == '.' { Part::Class(name) } else { Part::Id(name) });
        rest = &after[end..];
    }
    (all || !parts.is_empty()).then_some(parts)
}

fn matches_part(part: &Part, tag: &str, attrs: &str) -> bool {
    match part {
        Part::Tag(name) => tag.eq_ignore_ascii_case(name),
        Part::Id(id) => attribute(attrs, "id").is_some_and(|value| value == *id),
        Part::Class(class) => {
            attribute(attrs, "class").is_some_and(|value| value.split_ascii_whitespace().any(|name| name == class))
        }
        Part::Attribute { name, value } => attribute(attrs, name).is_some_and(|actual| match value {
            None => true,
            Some(('~', expected)) => actual.split_whitespace().any(|token| token == expected),
            Some(('^', expected)) => actual.starts_with(expected.as_str()),
            Some(('$', expected)) => actual.ends_with(expected.as_str()),
            Some(('*', expected)) => actual.contains(expected.as_str()),
            Some((_, expected)) => actual == *expected,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selecting(selectors: &[&str]) -> ContentSelection {
        ContentSelection::new(&ConversionOptions {
            exclude_selectors: selectors.iter().map(|selector| (*selector).to_string()).collect(),
            ..Default::default()
        })
    }

    #[test]
    fn should_match_simple_and_compound_selectors_only() {
        let attrs = r#"class="note wide" id="a1" data-kind="side-bar""#;
        for selector in [
            "div",
            ".note",
            "#a1",
            "[data-kind]",
            "div.wide[data-kind^=side]",
            "[data-kind$='bar']",
            "[data-kind*=\"de-b\"]",
            "[class~=wide]",
            "nav, .note",
        ] {
            assert!(selecting(&[selector]).drops("div", attrs, false), "{selector}");
        }
        for selector in ["span", ".not", "section div", "div > p", "div:first-child", ""] {
            assert!(!selecting(&[selector]).drops("div", attrs, false), "{selector}");
        }
    }

    #[test]
    fn should_drop_what_standard_preprocessing_drops() {
        let selection = ContentSelection::new(&ConversionOptions::default());
        assert!(selection.drops("nav", "", false));
        assert!(selection.drops("form", "", false));
        assert!(selection.drops("header", "", true));
        assert!(!selection.drops("header", "", false));
        assert!(!selection.drops("footer", "", false));
        assert!(selection.drops("footer", r#"class="site-footer""#, false));
        assert!(!selection.drops("div", r#"class="sidebar""#, false));
    }
}
