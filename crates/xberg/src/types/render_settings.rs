//! Markup choices the Markdown and Djot renderers honour.
//!
//! [`RenderSettings::default`] is what the renderers write for a document whose extractor set
//! nothing. The settings travel on [`InternalDocument::render_settings`](super::internal::InternalDocument).
//!
//! Djot has one spelling for most constructs, so it reads only the list, code block, code language,
//! front matter, link, autolink, URL escaping, text escaping, wrapping and hard line break
//! settings, and of the highlight and underline settings the choices Djot can write.

/// How a heading is written.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RenderHeadingStyle {
    /// `# Title`
    #[default]
    Atx,
    /// `# Title #`
    AtxClosed,
    /// `Title` over a line of `=` (level 1) or `-` (level 2); deeper levels stay ATX.
    Underlined,
}

/// The indentation of each level of a nested list.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderListIndent {
    /// One tab per level instead of `width` spaces.
    pub tabs: bool,
    /// Spaces per level. A level is never indented less than its parent's marker needs.
    pub width: usize,
}

/// How a code block is delimited.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RenderCodeBlockStyle {
    #[default]
    Backticks,
    Tildes,
    /// Four leading spaces. Djot has no such block and keeps its fence.
    Indented,
}

/// How a hard line break is written in Markdown.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RenderNewlineStyle {
    /// A backslash at the end of the line.
    #[default]
    Backslash,
    /// Two spaces at the end of the line.
    Spaces,
}

/// Where a Markdown link's destination is written.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RenderLinkStyle {
    #[default]
    Inline,
    /// `[text][1]`, with the definitions after the body.
    Reference,
}

/// How highlighted text is written in Markdown.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RenderHighlightStyle {
    /// `==text==`
    #[default]
    DoubleEqual,
    /// `<mark>text</mark>`
    Html,
    /// `**text**`
    Bold,
    /// The text alone.
    Plain,
}

/// How a link destination is escaped.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RenderUrlEscapeStyle {
    #[default]
    Angle,
    /// Percent-encode every byte that is not an RFC 3986 unreserved character or `/`.
    Percent,
}

/// The markup choices of one document. See the [module documentation](self).
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderSettings {
    pub heading_style: RenderHeadingStyle,
    /// `None` indents a nested list to its parent item's text.
    pub list_indent: Option<RenderListIndent>,
    /// The bullet characters, taken in turn by nesting depth.
    pub bullets: String,
    /// `*` or `_`.
    pub strong_em_symbol: char,
    /// Keep the backslash before each `*` of text.
    pub escape_asterisks: bool,
    /// Keep the backslash before each `_` of text.
    pub escape_underscores: bool,
    /// Keep the backslashes before brackets, parentheses, `=`, `-` and `#`.
    pub escape_misc: bool,
    /// Backslash-escape all ASCII punctuation of text.
    pub escape_ascii: bool,
    pub code_block_style: RenderCodeBlockStyle,
    /// The language of a code block that names none.
    pub code_language: String,
    /// Write a link whose text is its address as `<address>`.
    pub autolinks: bool,
    pub newline_style: RenderNewlineStyle,
    /// Write every line break of a table cell as `<br>`.
    pub br_in_tables: bool,
    pub link_style: RenderLinkStyle,
    pub wrap: bool,
    /// The line width when `wrap` is set; 0 means no limit.
    pub wrap_width: usize,
    /// The opening mark of subscript text. A tag such as `<sub>` is closed as `</sub>`, any other
    /// mark is repeated, and an empty one leaves the text unmarked.
    pub sub_symbol: String,
    /// As `sub_symbol`, for superscript text.
    pub sup_symbol: String,
    /// As `sub_symbol`, for underlined text.
    pub underline_symbol: String,
    pub highlight_style: RenderHighlightStyle,
    pub url_escape_style: RenderUrlEscapeStyle,
    /// Lead the output with a YAML block of the document's metadata.
    pub front_matter: bool,
    /// Pad the cells of a table to the width of their column.
    pub pad_tables: bool,
    /// Write hard line breaks in Djot too.
    pub djot_hard_breaks: bool,
    /// Write a link whose text is its address as `<address>` in Djot too.
    pub djot_autolinks: bool,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            heading_style: RenderHeadingStyle::Atx,
            list_indent: None,
            bullets: "-".to_string(),
            strong_em_symbol: '*',
            escape_asterisks: false,
            escape_underscores: false,
            escape_misc: false,
            escape_ascii: false,
            code_block_style: RenderCodeBlockStyle::Backticks,
            code_language: String::new(),
            autolinks: true,
            newline_style: RenderNewlineStyle::Backslash,
            br_in_tables: false,
            link_style: RenderLinkStyle::Inline,
            wrap: false,
            wrap_width: 80,
            sub_symbol: "<sub>".to_string(),
            sup_symbol: "<sup>".to_string(),
            underline_symbol: "<u>".to_string(),
            highlight_style: RenderHighlightStyle::DoubleEqual,
            url_escape_style: RenderUrlEscapeStyle::Angle,
            front_matter: false,
            pad_tables: false,
            djot_hard_breaks: false,
            djot_autolinks: false,
        }
    }
}

impl RenderSettings {
    /// The settings that write what the HTML converter writes for `options`. Pass the options as
    /// resolved for the conversion: the defaults of an unset `html_options` differ from
    /// `ConversionOptions::default`.
    #[cfg(feature = "html")]
    pub fn from_conversion_options(options: &html_to_markdown_rs::ConversionOptions) -> Self {
        use html_to_markdown_rs::{
            CodeBlockStyle, HeadingStyle, HighlightStyle, LinkStyle, ListIndentType, NewlineStyle, UrlEscapeStyle,
        };

        Self {
            heading_style: match options.heading_style {
                HeadingStyle::Underlined => RenderHeadingStyle::Underlined,
                HeadingStyle::AtxClosed => RenderHeadingStyle::AtxClosed,
                _ => RenderHeadingStyle::Atx,
            },
            list_indent: Some(RenderListIndent {
                tabs: matches!(options.list_indent_type, ListIndentType::Tabs),
                width: options.list_indent_width,
            }),
            bullets: if options.bullets.is_empty() {
                "-".to_string()
            } else {
                options.bullets.clone()
            },
            strong_em_symbol: options.strong_em_symbol,
            escape_asterisks: options.escape_asterisks,
            escape_underscores: options.escape_underscores,
            escape_misc: options.escape_misc,
            escape_ascii: options.escape_ascii,
            code_block_style: match options.code_block_style {
                CodeBlockStyle::Tildes => RenderCodeBlockStyle::Tildes,
                CodeBlockStyle::Indented => RenderCodeBlockStyle::Indented,
                _ => RenderCodeBlockStyle::Backticks,
            },
            code_language: options.code_language.clone(),
            autolinks: options.autolinks,
            newline_style: match options.newline_style {
                NewlineStyle::Spaces => RenderNewlineStyle::Spaces,
                _ => RenderNewlineStyle::Backslash,
            },
            br_in_tables: options.br_in_tables,
            link_style: match options.link_style {
                LinkStyle::Reference => RenderLinkStyle::Reference,
                _ => RenderLinkStyle::Inline,
            },
            wrap: options.wrap,
            wrap_width: options.wrap_width,
            sub_symbol: options.sub_symbol.clone(),
            sup_symbol: options.sup_symbol.clone(),
            underline_symbol: options.underline_symbol.clone(),
            highlight_style: match options.highlight_style {
                HighlightStyle::Html => RenderHighlightStyle::Html,
                HighlightStyle::Bold => RenderHighlightStyle::Bold,
                HighlightStyle::None => RenderHighlightStyle::Plain,
                _ => RenderHighlightStyle::DoubleEqual,
            },
            url_escape_style: match options.url_escape_style {
                UrlEscapeStyle::Percent => RenderUrlEscapeStyle::Percent,
                _ => RenderUrlEscapeStyle::Angle,
            },
            front_matter: options.extract_metadata && !options.convert_as_inline,
            pad_tables: !options.compact_tables,
            djot_hard_breaks: true,
            djot_autolinks: options.autolinks,
        }
    }
}

#[cfg(all(test, feature = "html"))]
mod tests {
    use super::*;

    #[test]
    fn should_map_every_converter_option_to_its_setting() {
        use html_to_markdown_rs::{
            CodeBlockStyle, ConversionOptions, HeadingStyle, HighlightStyle, LinkStyle, ListIndentType, NewlineStyle,
            UrlEscapeStyle,
        };

        let options = ConversionOptions {
            heading_style: HeadingStyle::Underlined,
            list_indent_type: ListIndentType::Tabs,
            list_indent_width: 4,
            bullets: "*+".to_string(),
            strong_em_symbol: '_',
            escape_asterisks: true,
            escape_underscores: true,
            escape_misc: true,
            escape_ascii: true,
            code_block_style: CodeBlockStyle::Tildes,
            code_language: "text".to_string(),
            autolinks: false,
            newline_style: NewlineStyle::Spaces,
            br_in_tables: true,
            link_style: LinkStyle::Reference,
            wrap: true,
            wrap_width: 40,
            sub_symbol: "~".to_string(),
            sup_symbol: "^".to_string(),
            underline_symbol: String::new(),
            highlight_style: HighlightStyle::Bold,
            url_escape_style: UrlEscapeStyle::Percent,
            extract_metadata: true,
            ..Default::default()
        };

        let expected = RenderSettings {
            heading_style: RenderHeadingStyle::Underlined,
            list_indent: Some(RenderListIndent { tabs: true, width: 4 }),
            bullets: "*+".to_string(),
            strong_em_symbol: '_',
            escape_asterisks: true,
            escape_underscores: true,
            escape_misc: true,
            escape_ascii: true,
            code_block_style: RenderCodeBlockStyle::Tildes,
            code_language: "text".to_string(),
            autolinks: false,
            newline_style: RenderNewlineStyle::Spaces,
            br_in_tables: true,
            link_style: RenderLinkStyle::Reference,
            wrap: true,
            wrap_width: 40,
            sub_symbol: "~".to_string(),
            sup_symbol: "^".to_string(),
            underline_symbol: String::new(),
            highlight_style: RenderHighlightStyle::Bold,
            url_escape_style: RenderUrlEscapeStyle::Percent,
            front_matter: true,
            pad_tables: true,
            djot_hard_breaks: true,
            djot_autolinks: false,
        };
        assert_eq!(RenderSettings::from_conversion_options(&options), expected);
    }
}
