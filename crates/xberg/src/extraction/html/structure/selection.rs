//! Which elements the walker leaves out under `ConversionOptions`, following the conversion
//! library, so that the element tree holds what that conversion would write.

use html_to_markdown_rs::{ConversionOptions, PreprocessingPreset};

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
        }
    }

    /// Whether `tag` and everything in it is left out. `page_header` says whether a `<header>` here
    /// is the page's own, not an article's or a section's.
    pub(super) fn drops(&self, tag: &str, attrs: &str, page_header: bool) -> bool {
        (self.skip_images && tag == "img")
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
        if (self.remove_forms && tag == "form") || (self.aggressive && tag == "noscript") {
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
