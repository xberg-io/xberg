//! MathML written as LaTeX in Markdown output. html-to-markdown flattens `<math>` and would
//! escape LaTeX, so equations go through it as placeholders that the element tree replaces.

use super::MATH_TAG_RE;
use crate::core::config::{ExtractionConfig, OutputFormat};
use crate::extractors::security::SecurityBudget;
use crate::rendering::common::join_tex_lines;

/// One attribute of a start tag. Matches run from the tag's start, so a quoted value is taken with
/// its attribute and never read as attributes of its own.
static ATTRIBUTE_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#"([^\s"'>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?"#).unwrap()
});

struct Equation {
    latex: String,
    display: bool,
}

struct Masked {
    html: String,
    prefix: String,
    equations: Vec<Equation>,
}

/// `html` with a placeholder for each equation that converts to LaTeX. `None` without one.
fn mask_equations(html: &str, config: &ExtractionConfig) -> Option<Masked> {
    let prefix = placeholder_prefix(html);
    let mut budget = SecurityBudget::from_config(config);
    let mut equations = Vec::new();
    let masked = MATH_TAG_RE.replace_all(html, |caps: &regex::Captures| {
        let element = crate::extractors::epub::expand_named_entities(&caps[0]);
        let latex = crate::extraction::mathml::convert_mathml_str_to_latex(&element, &mut budget).unwrap_or_default();
        let latex = latex.trim();
        if tex_is_blank(latex) {
            return caps[0].to_string();
        }
        let index = equations.len();
        equations.push(Equation {
            latex: latex.to_string(),
            display: is_display_math(start_tag(&caps[0])),
        });
        format!("{prefix}{index}X")
    });
    if equations.is_empty() {
        return None;
    }
    let html = masked.into_owned();
    Some(Masked {
        html,
        prefix,
        equations,
    })
}

/// The page of the element tree's conversion for Markdown output, with a placeholder for each
/// equation, and what the placeholders stand for.
pub(super) fn mask_math(html: &str, config: &ExtractionConfig) -> Option<(String, super::tree::Equations)> {
    if config.output_format != OutputFormat::Markdown {
        return None;
    }
    let masked = mask_equations(html, config)?;
    let equations = masked
        .equations
        .into_iter()
        .map(|equation| (join_tex_lines(&equation.latex), equation.display))
        .collect();
    Some((
        masked.html,
        super::tree::Equations {
            placeholder: placeholder_pattern(&masked.prefix),
            equations,
        },
    ))
}

/// Whether `latex` renders nothing once its comments are dropped. No output keeps such an equation.
pub(crate) fn tex_is_blank(latex: &str) -> bool {
    join_tex_lines(latex).is_empty()
}

/// The placeholder prefix for `html`. It carries a hash of the page, so the page cannot hold it,
/// decoded or not, and only letters and digits, so the converter neither escapes nor breaks it.
fn placeholder_prefix(html: &str) -> String {
    let hash = blake3::hash(html.as_bytes());
    let token: String = hash.as_bytes()[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("XBERGMATH{token}N")
}

fn placeholder_pattern(prefix: &str) -> regex::Regex {
    regex::Regex::new(&format!("{}(\\d+)X", regex::escape(prefix))).unwrap()
}

/// The start tag of a `<math>` element. A quoted attribute value may hold `>`, as LaTeXML's
/// `alttext` does, so the tag ends at the first `>` outside a quoted value.
fn start_tag(element: &str) -> &str {
    let mut quote = None;
    let mut after_equals = false;
    for (i, b) in element.bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'>' => return &element[..i],
            None if after_equals && (b == b'"' || b == b'\'') => quote = Some(b),
            None => {}
        }
        if !b.is_ascii_whitespace() {
            after_equals = b == b'=';
        }
    }
    element
}

/// Whether a `<math>` start tag asks for display math, as `display="block"` or the older
/// `mode="display"`.
pub(crate) fn is_display_math(start_tag: &str) -> bool {
    ATTRIBUTE_RE.captures_iter(start_tag).any(|caps| {
        let value = (2..=4)
            .find_map(|group| caps.get(group))
            .map_or("", |m| m.as_str())
            .trim();
        (caps[1].eq_ignore_ascii_case("display") && value.eq_ignore_ascii_case("block"))
            || (caps[1].eq_ignore_ascii_case("mode") && value.eq_ignore_ascii_case("display"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_display_is_read_from_the_start_tag() {
        let element = r#"<math alttext="x>0" display="block"><mi>x</mi></math>"#;
        assert_eq!(start_tag(element), r#"<math alttext="x>0" display="block""#);
        assert!(is_display_math(start_tag(element)));
    }
}
