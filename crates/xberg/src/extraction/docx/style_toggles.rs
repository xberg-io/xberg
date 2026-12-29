//! Toggle run properties (ECMA-376 Part 1, 17.7.3) resolved through the styles a
//! run uses, for the ones a run does not set itself. ~keep

use super::styles::{RunProperties, StyleCatalog, StyleDefinition, StyleType};

/// Most `basedOn` links followed before a style chain is treated as cyclic.
const MAX_STYLE_DEPTH: usize = 20;

/// Resolves a toggle property of a run from its paragraph style, its character
/// style and the document defaults.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StyleToggles<'a> {
    catalog: Option<&'a StyleCatalog>,
    default_paragraph_style: Option<&'a StyleDefinition>,
    default_character_style: Option<&'a StyleDefinition>,
}

impl<'a> StyleToggles<'a> {
    pub(crate) fn new(catalog: Option<&'a StyleCatalog>) -> Self {
        let default_style = |kind: StyleType| {
            catalog.and_then(|catalog| {
                catalog
                    .styles
                    .values()
                    .filter(|style| style.is_default && style.style_type == kind)
                    .min_by(|a, b| a.id.cmp(&b.id))
            })
        };
        Self {
            catalog,
            default_paragraph_style: default_style(StyleType::Paragraph),
            default_character_style: default_style(StyleType::Character),
        }
    }

    /// Whether `property` is on for a run with the character style `character_style`
    /// in a paragraph of `paragraph_style`.
    ///
    /// `direct`, the value on the run itself, is final. Otherwise the document
    /// default is the starting value, and the paragraph style and the character
    /// style each flip it when their own resolved value is on, so a property that
    /// both styles turn on is off.
    pub(crate) fn resolve(
        &self,
        direct: Option<bool>,
        paragraph_style: Option<&str>,
        character_style: Option<&str>,
        property: fn(&RunProperties) -> Option<bool>,
    ) -> bool {
        if let Some(direct) = direct {
            return direct;
        }
        let Some(catalog) = self.catalog else {
            return false;
        };
        let mut on = property(&catalog.default_run_properties).unwrap_or(false);
        if self.style_value(paragraph_style, StyleType::Paragraph, property) {
            on = !on;
        }
        if self.style_value(character_style, StyleType::Character, property) {
            on = !on;
        }
        on
    }

    /// The value a style resolves to through its `basedOn` chain. A missing or
    /// unknown style reference falls back to the default style of its type.
    fn style_value(
        &self,
        style_id: Option<&str>,
        kind: StyleType,
        property: fn(&RunProperties) -> Option<bool>,
    ) -> bool {
        let Some(catalog) = self.catalog else {
            return false;
        };
        let default = match kind {
            StyleType::Paragraph => self.default_paragraph_style,
            _ => self.default_character_style,
        };
        let mut current = style_id
            .and_then(|id| catalog.styles.get(id))
            .filter(|style| style.style_type == kind)
            .or(default);
        for _ in 0..MAX_STYLE_DEPTH {
            let Some(style) = current else {
                return false;
            };
            if let Some(value) = property(&style.run_properties) {
                return value;
            }
            current = style.based_on.as_deref().and_then(|id| catalog.styles.get(id));
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(styles: &str) -> StyleCatalog {
        super::super::styles::parse_styles_xml(&format!(
            r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{styles}</w:styles>"#
        ))
        .expect("test styles parse")
    }

    /// Whether a run is struck through, given its own value, paragraph style and character style.
    fn struck(catalog: &StyleCatalog, direct: Option<bool>, paragraph: Option<&str>, character: Option<&str>) -> bool {
        StyleToggles::new(Some(catalog)).resolve(direct, paragraph, character, |properties| properties.strikethrough)
    }

    const STYLES: &str = r#"
        <w:style w:type="paragraph" w:default="1" w:styleId="Normal"/>
        <w:style w:type="paragraph" w:styleId="StruckPara"><w:rPr><w:strike/></w:rPr></w:style>
        <w:style w:type="paragraph" w:styleId="StruckParaChild"><w:basedOn w:val="StruckPara"/></w:style>
        <w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont"/>
        <w:style w:type="character" w:styleId="StruckChar"><w:rPr><w:strike/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="DoubleStruckChar"><w:rPr><w:dstrike/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="StruckCharChild"><w:basedOn w:val="StruckChar"/></w:style>
        <w:style w:type="character" w:styleId="PlainChar">
            <w:basedOn w:val="StruckChar"/><w:rPr><w:strike w:val="0"/></w:rPr>
        </w:style>
        <w:style w:type="character" w:styleId="LoopA"><w:basedOn w:val="LoopB"/></w:style>
        <w:style w:type="character" w:styleId="LoopB"><w:basedOn w:val="LoopA"/></w:style>
    "#;

    #[test]
    fn a_style_turns_the_property_on_through_its_chain() {
        let catalog = catalog(STYLES);
        assert!(struck(&catalog, None, None, Some("StruckChar")));
        assert!(struck(&catalog, None, None, Some("DoubleStruckChar")));
        assert!(struck(&catalog, None, None, Some("StruckCharChild")));
        assert!(!struck(&catalog, None, None, Some("PlainChar")));
        assert!(struck(&catalog, None, Some("StruckPara"), None));
        assert!(struck(&catalog, None, Some("StruckParaChild"), None));
        assert!(!struck(&catalog, None, Some("Normal"), None));
    }

    #[test]
    fn the_runs_own_value_is_final() {
        let catalog = catalog(STYLES);
        assert!(!struck(&catalog, Some(false), Some("StruckPara"), None));
        assert!(!struck(&catalog, Some(false), None, Some("StruckChar")));
        assert!(struck(&catalog, Some(true), Some("StruckPara"), Some("StruckChar")));
    }

    #[test]
    fn a_property_both_styles_turn_on_is_off() {
        let catalog = catalog(STYLES);
        assert!(!struck(&catalog, None, Some("StruckPara"), Some("StruckChar")));
        assert!(struck(&catalog, None, Some("StruckPara"), Some("PlainChar")));
    }

    #[test]
    fn unknown_mistyped_and_cyclic_styles_change_nothing() {
        let catalog = catalog(STYLES);
        assert!(!struck(&catalog, None, Some("Missing"), Some("Missing")));
        // A paragraph style named as a character style is not applied to the run.
        assert!(!struck(&catalog, None, None, Some("StruckPara")));
        assert!(!struck(&catalog, None, None, Some("LoopA")));
    }

    #[test]
    fn default_styles_and_document_defaults_apply_to_unstyled_runs() {
        let default_paragraph = catalog(
            r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:rPr><w:strike/></w:rPr></w:style>"#,
        );
        assert!(struck(&default_paragraph, None, None, None));

        let document_default =
            catalog(r#"<w:docDefaults><w:rPrDefault><w:rPr><w:strike/></w:rPr></w:rPrDefault></w:docDefaults>"#);
        assert!(struck(&document_default, None, None, None));
        assert!(!struck(&document_default, Some(false), None, None));
    }

    #[test]
    fn without_a_style_catalog_only_the_runs_own_value_counts() {
        let toggles = StyleToggles::new(None);
        assert!(toggles.resolve(Some(true), None, None, |properties| properties.strikethrough));
        assert!(
            !toggles.resolve(None, Some("StruckPara"), Some("StruckChar"), |properties| properties
                .strikethrough)
        );
    }
}
