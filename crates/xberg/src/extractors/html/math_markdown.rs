//! MathML written as LaTeX in Markdown output. html-to-markdown flattens `<math>` and would
//! escape LaTeX, so equations go through it as placeholders and are written back after.

use super::{MATH_TAG_RE, MATHML_COMMENT_RE};
use crate::Result;
use crate::core::config::{ExtractionConfig, OutputFormat};
use crate::extractors::security::SecurityBudget;
use crate::rendering::common::join_tex_lines;
use crate::rendering::{escaped_math_text, inline_math_closes};
use html_to_markdown_rs::{ConversionOptions, ProcessingWarning as ConversionWarning};
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// One attribute of a start tag. Matches run from the tag's start, so a quoted value is taken with
/// its attribute and never read as attributes of its own.
static ATTRIBUTE_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#"([^\s"'>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?"#).unwrap()
});

struct Equation {
    latex: String,
    display: bool,
}

pub(crate) struct LatexMarkdown {
    pub(crate) markdown: String,
    /// Each equation's LaTeX, in document order.
    pub(crate) formulas: Vec<String>,
    pub(crate) warnings: Vec<ConversionWarning>,
}

/// HTML as Markdown with MathML written as `$...$` or `$$...$$`. Given the `options` of the
/// caller's plain pass, the two outputs differ only in the equations.
pub(crate) fn convert_html_to_markdown_with_latex_math(
    html: &str,
    config: &ExtractionConfig,
    options: Option<&ConversionOptions>,
    check_images: bool,
) -> Result<Option<LatexMarkdown>> {
    if config.output_format != OutputFormat::Markdown {
        return Ok(None);
    }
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
        return Ok(None);
    }

    let (markdown, warnings) =
        crate::extraction::html::convert_html_to_markdown_text(&masked, options.cloned(), check_images)?;
    // Strip before the equations go in: run over them, the strip can unescape a tag in the TeX.
    let markdown = MATHML_COMMENT_RE.replace_all(&markdown, "");
    let markdown = write_equations(&markdown, &placeholder_pattern(&prefix), &equations);
    Ok(Some(LatexMarkdown {
        markdown,
        formulas: equations.into_iter().map(|eq| eq.latex).collect(),
        warnings,
    }))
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
fn is_display_math(start_tag: &str) -> bool {
    ATTRIBUTE_RE.captures_iter(start_tag).any(|caps| {
        let value = (2..=4)
            .find_map(|group| caps.get(group))
            .map_or("", |m| m.as_str())
            .trim();
        (caps[1].eq_ignore_ascii_case("display") && value.eq_ignore_ascii_case("block"))
            || (caps[1].eq_ignore_ascii_case("mode") && value.eq_ignore_ascii_case("display"))
    })
}

/// Replace each placeholder with its equation. A literal `$` would pair with the new delimiters,
/// so the prose of every leaf block that holds an equation has its own escaped.
fn write_equations(markdown: &str, placeholder: &regex::Regex, equations: &[Equation]) -> String {
    let (dollars, cells) = read_markdown(markdown, placeholder);
    let in_cell: Vec<bool> = placeholder
        .find_iter(markdown)
        .map(|found| {
            let at = cells.partition_point(|cell| cell.end <= found.start());
            cells.get(at).is_some_and(|cell| cell.contains(&found.start()))
        })
        .collect();
    let mut escaped = String::with_capacity(markdown.len() + dollars.len());
    let mut last = 0;
    for at in dollars {
        escaped.push_str(&markdown[last..at]);
        escaped.push('\\');
        last = at;
    }
    escaped.push_str(&markdown[last..]);

    let mut out = String::with_capacity(escaped.len());
    let mut last = 0;
    let mut last_equation_end = None;
    for (caps, &table_cell) in placeholder.captures_iter(&escaped).zip(&in_cell) {
        let Some(found) = caps.get(0) else { continue };
        out.push_str(&escaped[last..found.start()]);
        match caps[1].parse::<usize>().ok().and_then(|index| equations.get(index)) {
            Some(equation) => {
                if last_equation_end == Some(found.start()) {
                    out.push(' ');
                }
                // Escaped in code too: where code is misread, a visible backslash beats a live tag.
                write_equation(equation, table_cell, escaped[found.end()..].chars().next(), &mut out);
                last_equation_end = Some(found.end());
            }
            None => out.push_str(found.as_str()),
        }
        last = found.end();
    }
    out.push_str(&escaped[last..]);
    out
}

/// The `$` to escape, in the prose of leaf blocks holding a placeholder, and the table cells, as a
/// reader parses the Markdown: code, HTML, link destinations and autolinks are never prose.
fn read_markdown(markdown: &str, placeholder: &regex::Regex) -> (Vec<usize>, Vec<Range<usize>>) {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut dollars = Vec::new();
    let mut cells = Vec::new();
    let mut leaves: Vec<(Vec<Range<usize>>, bool)> = Vec::new();
    let (mut code, mut autolink) = (false, false);
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        match event {
            Event::Start(Tag::TableCell) => {
                cells.push(range);
                leaves.push(Default::default());
            }
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::Item) => leaves.push(Default::default()),
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::TableCell) => {
                if let Some((prose, true)) = leaves.pop() {
                    dollars.extend(prose.into_iter().flat_map(|range| bare_dollars(markdown, range)));
                }
            }
            Event::Start(Tag::CodeBlock(_)) => code = true,
            Event::End(TagEnd::CodeBlock) => code = false,
            Event::Start(Tag::Link { link_type, .. }) => {
                autolink = matches!(link_type, LinkType::Autolink | LinkType::Email);
            }
            Event::End(TagEnd::Link) => autolink = false,
            Event::Start(_) | Event::End(_) => {}
            _ => {
                if let Some((prose, holds_equation)) = leaves.last_mut() {
                    *holds_equation |= placeholder.is_match(&markdown[range.clone()]);
                    if matches!(event, Event::Text(_)) && !code && !autolink {
                        prose.push(range);
                    }
                }
            }
        }
    }
    // A tight list item's own text ends after the items nested in it.
    dollars.sort_unstable();
    (dollars, cells)
}

/// The offsets of the `$` in `range` that no backslash escapes.
fn bare_dollars(markdown: &str, range: Range<usize>) -> impl Iterator<Item = usize> + '_ {
    markdown[range.clone()]
        .match_indices('$')
        .map(move |(at, _)| range.start + at)
        .filter(|&at| markdown[..at].bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 0)
}

/// Write an equation on one line, since a line break could end its paragraph or table row. GFM
/// splits a table row at every unescaped `|`, inside math too.
fn write_equation(equation: &Equation, table_row: bool, next: Option<char>, out: &mut String) {
    // `$$` where single-dollar math cannot close before `next`, not a code span: a span holds the
    // TeX raw, and prose beside it can stop it forming.
    let display = equation.display || !inline_math_closes(&equation.latex, next);
    let text = escaped_math_text(&equation.latex, display);
    if table_row {
        out.push_str(&text.replace('|', "\\|"));
    } else {
        out.push_str(&text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACEHOLDER: &str = "XBERGMATHtestN";

    fn written_equations(markdown: &str, equations: &[Equation]) -> String {
        write_equations(markdown, &placeholder_pattern(PLACEHOLDER), equations)
    }

    fn written_before(latex: &str, display: bool, table_row: bool, next: Option<char>) -> String {
        let mut out = String::new();
        let equation = Equation {
            latex: latex.to_string(),
            display,
        };
        write_equation(&equation, table_row, next, &mut out);
        out
    }

    fn written(latex: &str, display: bool, table_row: bool) -> String {
        written_before(latex, display, table_row, None)
    }

    #[test]
    fn test_equation_is_written_on_one_line() {
        assert_eq!(written("a\n\n+ b % note\n= c", false, false), "$a + b = c$");
        assert_eq!(written(r"50\% \\ x", true, false), r"$$50\\% \\\ x$$");
    }

    #[test]
    fn test_equation_pipes_are_escaped_on_a_table_row() {
        assert_eq!(written(r"|x| + \|y\|", false, true), r"$\|x\| + \\\|y\\\|$");
        assert_eq!(written("|x|", false, false), "$|x|$");
    }

    #[test]
    fn test_brackets_are_written_as_references() {
        assert_eq!(written("[0, 1)", false, false), "$&#91;0, 1)$");
        assert_eq!(written(r"\sqrt[3]{x}", false, false), r"$\sqrt&#91;3&#93;{x}$");
    }

    #[test]
    fn test_dollars_in_the_tex_cannot_close_the_equation() {
        assert_eq!(
            written(r"\text{ if $x>0$} \$ $y", false, false),
            r"$\text{ if \\\$x>0\\\$} \\\$ \\\$y$"
        );
    }

    #[test]
    fn test_trailing_backslash_never_meets_the_closer() {
        assert_eq!(written("x\\", false, false), "$$x\\ $$");
        assert_eq!(written("x\\", true, false), "$$x\\ $$");
    }

    #[test]
    fn test_inline_equation_before_a_digit_is_display_math() {
        assert_eq!(written_before("x", false, false, Some('2')), "$$x$$");
        assert_eq!(written_before("|x|", false, true, Some('2')), r"$$\|x\|$$");
        assert_eq!(written_before("x", true, false, Some('2')), "$$x$$");
        assert_eq!(written_before("x", false, false, Some(' ')), "$x$");
        let equations = [Equation {
            latex: "<img src=x onerror=y>".to_string(),
            display: false,
        }];
        let out = written_equations(&format!("A ` tick, {PLACEHOLDER}0X2 apples\n"), &equations);
        assert_eq!(out, "A ` tick, $$\\<img src=x onerror=y>$$2 apples\n");
        assert!(!out.replace(r"\<img", "").contains("<img"), "got: {out}");
    }

    #[test]
    fn test_equation_holding_an_html_tag_is_escaped() {
        let equations = [
            Equation {
                latex: "<img src=x onerror=y>".to_string(),
                display: false,
            },
            Equation {
                latex: "<script>alert(1)</script>".to_string(),
                display: true,
            },
            Equation {
                latex: "a<b".to_string(),
                display: false,
            },
        ];
        let markdown =
            format!("See {PLACEHOLDER}0X and {PLACEHOLDER}2X.\n\n{PLACEHOLDER}1X\n\n```\n{PLACEHOLDER}0X\n```\n");
        assert_eq!(
            written_equations(&markdown, &equations),
            concat!(
                r"See $\<img src=x onerror=y>$ and $a\<b$.",
                "\n\n",
                r"$$\<script>alert(1)\</script>$$",
                "\n\n```\n",
                r"$\<img src=x onerror=y>$",
                "\n```\n"
            )
        );
    }

    #[test]
    fn test_tex_annotation_holding_an_html_tag_stays_escaped() {
        let html = concat!(
            r#"<p>See <math><semantics><mi>x</mi><annotation encoding="application/x-tex">"#,
            r#"&lt;img src=x onerror=y&gt;</annotation></semantics></math> now, if "#,
            r#"<math><semantics><mi>a</mi><annotation encoding="application/x-tex">a&lt;b</annotation>"#,
            r#"</semantics></math>.</p>"#,
            r#"<math display="block"><semantics><mi>y</mi><annotation encoding="application/x-tex">"#,
            r#"&lt;script&gt;alert(1)&lt;/script&gt;</annotation></semantics></math>"#,
        );
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let LatexMarkdown { markdown, formulas, .. } =
            convert_html_to_markdown_with_latex_math(html, &config, None, false)
                .expect("conversion failed")
                .expect("equations converted");
        assert!(markdown.contains(r"$\<img src=x onerror=y>$"), "got: {markdown}");
        assert!(markdown.contains(r"$$\<script>alert(1)\</script>$$"), "got: {markdown}");
        assert!(markdown.contains(r"$a\<b$"), "got: {markdown}");
        let unescaped = markdown
            .replace(r"\<img", "")
            .replace(r"\<script", "")
            .replace(r"\</script", "");
        assert!(!unescaped.contains("<img"), "got: {markdown}");
        assert!(!unescaped.contains("<script"), "got: {markdown}");
        assert!(!unescaped.contains("</script"), "got: {markdown}");
        assert_eq!(formulas.len(), 3, "{formulas:?}");
    }

    /// A code block opening a list item is written as `- ```` with its closer indented, which a
    /// fence tracker can read as an opener, so an equation after it must still be escaped.
    #[test]
    fn test_equation_after_a_list_item_code_block_stays_escaped() {
        let html = concat!(
            r#"<ul><li><pre>code</pre></li></ul><p>See <math><semantics><mi>x</mi>"#,
            r#"<annotation encoding="application/x-tex">&lt;img src=x onerror=alert(1)&gt;</annotation>"#,
            r#"</semantics></math> now.</p>"#,
        );
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let markdown = convert_html_to_markdown_with_latex_math(html, &config, None, false)
            .expect("conversion failed")
            .expect("equations converted")
            .markdown;
        assert!(markdown.contains("<img"), "got: {markdown}");
        for (at, _) in markdown.match_indices("<img") {
            let backslashes = markdown[..at].bytes().rev().take_while(|&b| b == b'\\').count();
            assert_eq!(backslashes, 1, "got: {markdown}");
        }
    }

    #[test]
    fn test_inequality_chain_stays_math() {
        let html = concat!(
            r#"<math display="block"><semantics><mi>F</mi><annotation encoding="application/x-tex">"#,
            r#"\begin{align*}&amp;\text{For}0&lt;F_{t}/F_{r}&lt;0.35, \\ &amp;F_{t}/F_{r}&gt;10\end{align*}"#,
            r#"</annotation></semantics></math>"#,
            r#"<p>and <math><semantics><mi>y</mi><annotation encoding="application/x-tex">&lt;y&gt;</annotation>"#,
            r#"</semantics></math>.</p>"#,
        );
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let markdown = convert_html_to_markdown_with_latex_math(html, &config, None, false)
            .expect("conversion failed")
            .expect("equations converted")
            .markdown;
        assert!(
            markdown.contains(
                r"$$\begin{align&#42;}&\text{For}0\<F_{t}/F_{r}<0.35, \\\ \&F_{t}/F_{r}>10\end{align&#42;}$$"
            ),
            "got: {markdown}"
        );
        assert!(markdown.contains(r"$\<y>$"), "got: {markdown}");
    }

    #[test]
    fn test_display_is_read_from_the_start_tag() {
        let element = r#"<math alttext="x>0" display="block"><mi>x</mi></math>"#;
        assert_eq!(start_tag(element), r#"<math alttext="x>0" display="block""#);
        assert!(is_display_math(start_tag(element)));
    }

    fn latex_markdown(html: &str) -> LatexMarkdown {
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        convert_html_to_markdown_with_latex_math(html, &config, None, false)
            .expect("conversion failed")
            .expect("equations converted")
    }

    #[test]
    fn test_display_text_inside_another_attribute_is_not_the_mode() {
        let html = concat!(
            r#"<p>a <math alttext=" display=block" display="inline"><mi>x</mi></math> b "#,
            r#"<math title='mode=display'><mi>y</mi></math> c <math DISPLAY = 'Block'><mi>z</mi></math> d</p>"#,
        );
        let markdown = latex_markdown(html).markdown;
        assert!(markdown.contains("a $x$ b $y$ c $$z$$ d"), "got: {markdown}");
    }

    /// A backtick written bare in an equation pairs with one opening a later code span, which then
    /// ends early and leaves the rest of the code, here a tag, outside it.
    #[test]
    fn test_equation_backtick_cannot_end_a_code_span() {
        let html = concat!(
            r#"<p>See <math><semantics><mi>x</mi><annotation encoding="application/x-tex">a`b</annotation>"#,
            r#"</semantics></math> then <code>&lt;img src=x onerror=alert(1)&gt;</code></p>"#,
        );
        let markdown = latex_markdown(html).markdown;
        let events: Vec<Event> = Parser::new(&markdown).collect();
        assert!(
            events.contains(&Event::Code("<img src=x onerror=alert(1)>".into())),
            "got: {markdown}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::InlineHtml(_) | Event::Html(_))),
            "got: {markdown}"
        );
    }

    #[test]
    fn test_html_named_entities_convert() {
        let LatexMarkdown { markdown, formulas, .. } =
            latex_markdown("<p>Let <math><mi>&alpha;</mi><mo>&le;</mo><mn>1</mn></math> hold.</p>");
        assert_eq!(formulas.len(), 1, "got: {markdown}");
        assert!(
            markdown.contains(&format!("Let ${}$ hold.", formulas[0])),
            "got: {markdown}"
        );
    }

    #[test]
    fn test_dollars_outside_code_are_escaped() {
        let equations = [Equation {
            latex: "x".to_string(),
            display: false,
        }];
        for (markdown, expected) in [
            (
                format!("$5 `$x` \\$ ``a`$`` $ {PLACEHOLDER}0X\n"),
                "\\$5 `$x` \\$ ``a`$`` \\$ $x$\n",
            ),
            (format!("`` $ ` $ {PLACEHOLDER}0X\n"), "`` \\$ ` \\$ $x$\n"),
        ] {
            assert_eq!(written_equations(&markdown, &equations), expected);
        }
    }

    #[test]
    fn test_only_blocks_with_an_equation_are_escaped() {
        let equations = [Equation {
            latex: "x".to_string(),
            display: false,
        }];
        let markdown = format!("Costs $5.\n\nNow $3 and {PLACEHOLDER}0X.\n\n```\n$ {PLACEHOLDER}0X\n```\n");
        assert_eq!(
            written_equations(&markdown, &equations),
            "Costs $5.\n\nNow \\$3 and $x$.\n\n```\n$ $x$\n```\n"
        );
    }

    #[test]
    fn test_dollars_in_fenced_code_are_never_escaped() {
        let equations = [Equation {
            latex: "x".to_string(),
            display: false,
        }];
        for (markdown, expected) in [
            (
                format!("{PLACEHOLDER}0X\n```\nsome $5 cost\n\nmore $6 {PLACEHOLDER}0X\n```\nNow $3 {PLACEHOLDER}0X\n"),
                "$x$\n```\nsome $5 cost\n\nmore $6 $x$\n```\nNow \\$3 $x$\n",
            ),
            (
                format!("{PLACEHOLDER}0X\n~~~\ncost $5\n~~~\n"),
                "$x$\n~~~\ncost $5\n~~~\n",
            ),
            (
                format!("{PLACEHOLDER}0X\n```\n- ```\n$5\n> ```\n$6\n```\n"),
                "$x$\n```\n- ```\n$5\n> ```\n$6\n```\n",
            ),
            (
                format!("{PLACEHOLDER}0X\n````\n```\n$5\n````\n"),
                "$x$\n````\n```\n$5\n````\n",
            ),
            (
                format!("> {PLACEHOLDER}0X\n> - ```\n>   $5\n>\n>   $6\n>   ```\n> $7 {PLACEHOLDER}0X\n"),
                "> $x$\n> - ```\n>   $5\n>\n>   $6\n>   ```\n> \\$7 $x$\n",
            ),
        ] {
            assert_eq!(written_equations(&markdown, &equations), expected);
        }
    }

    #[test]
    fn test_code_and_links_are_judged_by_the_parser() {
        let equations = [Equation {
            latex: "x".to_string(),
            display: false,
        }];
        for (markdown, expected) in [
            (
                format!("> ```\n> $1\n\nNow $3 and {PLACEHOLDER}0X.\n"),
                "> ```\n> $1\n\nNow \\$3 and $x$.\n",
            ),
            (
                format!("    ```\nNow $3 and {PLACEHOLDER}0X.\n"),
                "    ```\nNow \\$3 and $x$.\n",
            ),
            (
                format!("- {PLACEHOLDER}0X $1\n  ```\n  $2\n  ```\n"),
                "- $x$ \\$1\n  ```\n  $2\n  ```\n",
            ),
            (
                format!("[a $1](b/$2 \"t $3\") <http://c/$4> <b title=\"$5\"> $6 {PLACEHOLDER}0X\n"),
                "[a \\$1](b/$2 \"t $3\") <http://c/$4> <b title=\"$5\"> \\$6 $x$\n",
            ),
        ] {
            assert_eq!(written_equations(&markdown, &equations), expected);
        }
    }

    #[test]
    fn test_equation_pipes_are_escaped_only_in_a_table_cell() {
        let equations = [Equation {
            latex: "|x|".to_string(),
            display: false,
        }];
        let markdown = format!("a | b\n--- | ---\n{PLACEHOLDER}0X | $2\n\n{PLACEHOLDER}0X\n");
        assert_eq!(
            written_equations(&markdown, &equations),
            "a | b\n--- | ---\n$\\|x\\|$ | $2\n\n$|x|$\n"
        );
    }

    #[test]
    fn test_placeholder_shaped_page_text_is_kept() {
        let html = concat!(
            "<p>See XBERGMATH&#80;LACEHOLDER0X and XBERGMATH0123456789abcdefN0X here.</p>",
            "<p>Eq <math><mi>y</mi></math> end.</p>"
        );
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let markdown = convert_html_to_markdown_with_latex_math(html, &config, None, false)
            .expect("conversion failed")
            .expect("equations converted")
            .markdown;
        assert!(
            markdown.contains("See XBERGMATHPLACEHOLDER0X and XBERGMATH0123456789abcdefN0X here."),
            "got: {markdown}"
        );
        assert!(markdown.contains("Eq $y$ end."), "got: {markdown}");
        assert_eq!(markdown.matches("$y$").count(), 1, "got: {markdown}");
    }

    #[test]
    fn test_adjacent_equations_are_separated() {
        let equations = [
            Equation {
                latex: "a".to_string(),
                display: true,
            },
            Equation {
                latex: "b".to_string(),
                display: true,
            },
        ];
        let markdown = format!("{PLACEHOLDER}0X{PLACEHOLDER}1X {PLACEHOLDER}7X\n");
        assert_eq!(
            written_equations(&markdown, &equations),
            format!("$$a$$ $$b$$ {PLACEHOLDER}7X\n")
        );
    }
}
