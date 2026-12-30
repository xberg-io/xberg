//! Run properties resolved through the styles a run uses, for the ones a run does
//! not set itself: the toggle properties (ECMA-376 Part 1, 17.7.3), and on/off
//! properties that are inherited without toggling. ~keep

use ahash::AHashMap;
use quick_xml::events::BytesStart;

use super::styles::{StyleCatalog, StyleDefinition, StyleType, parse_styles_xml};
use crate::extraction::ooxml_constants::WORDPROCESSINGML_NAMESPACE;

/// Most `basedOn` links followed before a style chain is treated as cyclic.
const MAX_STYLE_DEPTH: usize = 20;

/// `w:strike` and `w:dstrike` as one place sets them: a run, a style or the document
/// defaults. `w:strike` is a toggle property and `w:dstrike` is not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Strike {
    single: Option<bool>,
    double: Option<bool>,
}

impl Strike {
    /// Record a `w:strike` or `w:dstrike` of a run's `w:rPr`; other elements are ignored.
    pub(crate) fn record(&mut self, e: &BytesStart) {
        match e.local_name().as_ref() {
            "strike" => self.single = Some(super::parser::is_format_enabled(e)),
            "dstrike" => self.double = Some(super::parser::is_format_enabled(e)),
            _ => {}
        }
    }

    /// Whether either is on, with no style counted.
    pub(crate) fn on(self) -> bool {
        self.single == Some(true) || self.double == Some(true)
    }

    /// Whether a run that sets this itself is struck through once the styles it uses are counted.
    pub(crate) fn resolved(
        self,
        toggles: &StyleToggles,
        paragraph_style: Option<&str>,
        character_style: Option<&str>,
    ) -> bool {
        toggles.resolve(self.single, paragraph_style, character_style, |styles, style| {
            styles.strike(style).single
        }) || toggles.inherited(self.double, paragraph_style, character_style, |styles, style| {
            styles.strike(style).double
        })
    }
}

/// `styles.xml` as the parser keeps it: the catalog, and beside it what resolving a run
/// needs and the catalog does not hold, the two kinds of strikethrough apart and the
/// default styles.
#[derive(Debug)]
pub(crate) struct ParsedStyles {
    pub(crate) catalog: StyleCatalog,
    default_strike: Strike,
    style_strike: AHashMap<String, Strike>,
    default_paragraph_style: Option<String>,
    default_character_style: Option<String>,
}

impl ParsedStyles {
    pub(crate) fn parse(xml: &str) -> crate::Result<Self> {
        let catalog = parse_styles_xml(xml)?;
        let default_style = |kind: StyleType| {
            catalog
                .styles
                .values()
                .filter(|style| style.is_default && style.style_type == kind)
                .map(|style| &style.id)
                .min()
                .cloned()
        };
        let mut styles = Self {
            default_paragraph_style: default_style(StyleType::Paragraph),
            default_character_style: default_style(StyleType::Character),
            default_strike: Strike::default(),
            style_strike: AHashMap::new(),
            catalog,
        };
        // The catalog was read from the same text, so this parses.
        if let Ok(document) = roxmltree::Document::parse(xml) {
            styles.read_strike(document.root_element());
        }
        Ok(styles)
    }

    fn read_strike(&mut self, root: roxmltree::Node) {
        let run_properties = |node: roxmltree::Node| -> Option<Strike> {
            let properties = node
                .children()
                .find(|child| child.is_element() && child.tag_name().name() == "rPr")?;
            let on = |name: &str| {
                properties
                    .children()
                    .find(|child| child.is_element() && child.tag_name().name() == name)
                    .map(|node| super::styles::parse_toggle_property(&node))
            };
            Some(Strike {
                single: on("strike"),
                double: on("dstrike"),
            })
        };
        for node in root.children().filter(roxmltree::Node::is_element) {
            match node.tag_name().name() {
                "docDefaults" => {
                    let defaults = node
                        .children()
                        .find(|child| child.is_element() && child.tag_name().name() == "rPrDefault")
                        .and_then(run_properties);
                    self.default_strike = defaults.unwrap_or_default();
                }
                "style" => {
                    let id = node.attribute((WORDPROCESSINGML_NAMESPACE, "styleId"));
                    if let (Some(id), Some(strike)) = (id, run_properties(node))
                        && strike != Strike::default()
                    {
                        self.style_strike.insert(id.to_string(), strike);
                    }
                }
                _ => {}
            }
        }
    }

    /// The strikethrough `style` sets, or the document defaults set for `None`.
    fn strike(&self, style: Option<&StyleDefinition>) -> Strike {
        match style {
            Some(style) => self.style_strike.get(&style.id).copied().unwrap_or_default(),
            None => self.default_strike,
        }
    }
}

/// What a style sets for one on/off property, or the document defaults set for `None`.
pub(crate) type Property = fn(&ParsedStyles, Option<&StyleDefinition>) -> Option<bool>;

/// Resolves an on/off property of a run from its paragraph style, its character
/// style and the document defaults.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StyleToggles<'a> {
    styles: Option<&'a ParsedStyles>,
    default_paragraph_style: Option<&'a StyleDefinition>,
    default_character_style: Option<&'a StyleDefinition>,
}

impl<'a> StyleToggles<'a> {
    pub(crate) fn new(styles: Option<&'a ParsedStyles>) -> Self {
        let default_style = |id: fn(&ParsedStyles) -> &Option<String>| {
            styles.and_then(|styles| id(styles).as_ref().and_then(|id| styles.catalog.styles.get(id)))
        };
        Self {
            styles,
            default_paragraph_style: default_style(|styles| &styles.default_paragraph_style),
            default_character_style: default_style(|styles| &styles.default_character_style),
        }
    }

    /// Whether the toggle property `property` is on for a run with the character
    /// style `character_style` in a paragraph of `paragraph_style`.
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
        property: Property,
    ) -> bool {
        if let Some(direct) = direct {
            return direct;
        }
        let Some(styles) = self.styles else {
            return false;
        };
        let mut on = property(styles, None).unwrap_or(false);
        if self.style_value(paragraph_style, StyleType::Paragraph, property) == Some(true) {
            on = !on;
        }
        if self.style_value(character_style, StyleType::Character, property) == Some(true) {
            on = !on;
        }
        on
    }

    /// Whether `property`, one that is not a toggle, is on for the run. The nearest
    /// setting wins: the run's own, then its character style, its paragraph style and
    /// the document default.
    pub(crate) fn inherited(
        &self,
        direct: Option<bool>,
        paragraph_style: Option<&str>,
        character_style: Option<&str>,
        property: Property,
    ) -> bool {
        direct
            .or_else(|| self.style_value(character_style, StyleType::Character, property))
            .or_else(|| self.style_value(paragraph_style, StyleType::Paragraph, property))
            .or_else(|| property(self.styles?, None))
            .unwrap_or(false)
    }

    /// The value a style sets, itself or through its `basedOn` chain. A missing or
    /// unknown style reference falls back to the default style of its type, and a
    /// `basedOn` naming a style of another type is not followed.
    fn style_value(&self, style_id: Option<&str>, kind: StyleType, property: Property) -> Option<bool> {
        let styles = self.styles?;
        let default = match kind {
            StyleType::Paragraph => self.default_paragraph_style,
            _ => self.default_character_style,
        };
        let mut current = style_id
            .and_then(|id| styles.catalog.styles.get(id))
            .filter(|style| style.style_type == kind)
            .or(default);
        for _ in 0..MAX_STYLE_DEPTH {
            let style = current?;
            if let Some(value) = property(styles, Some(style)) {
                return Some(value);
            }
            current = style
                .based_on
                .as_deref()
                .and_then(|id| styles.catalog.styles.get(id))
                .filter(|parent| parent.style_type == kind);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SINGLE: Property = |styles, style| styles.strike(style).single;
    const DOUBLE: Property = |styles, style| styles.strike(style).double;

    fn catalog(styles: &str) -> ParsedStyles {
        ParsedStyles::parse(&format!(
            r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{styles}</w:styles>"#
        ))
        .expect("test styles parse")
    }

    /// Whether a run is struck through, given its own value, paragraph style and character style.
    fn struck(catalog: &ParsedStyles, direct: Option<bool>, paragraph: Option<&str>, character: Option<&str>) -> bool {
        StyleToggles::new(Some(catalog)).resolve(direct, paragraph, character, SINGLE)
    }

    const STYLES: &str = r#"
        <w:style w:type="paragraph" w:default="1" w:styleId="Normal"/>
        <w:style w:type="paragraph" w:styleId="StruckPara"><w:rPr><w:strike/></w:rPr></w:style>
        <w:style w:type="paragraph" w:styleId="StruckParaChild"><w:basedOn w:val="StruckPara"/></w:style>
        <w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont"/>
        <w:style w:type="character" w:styleId="StruckChar"><w:rPr><w:strike/></w:rPr></w:style>
        <w:style w:type="paragraph" w:styleId="DoubleStruckPara"><w:rPr><w:dstrike/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="DoubleStruckChar"><w:rPr><w:dstrike/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="DoubleStruckCharChild"><w:basedOn w:val="DoubleStruckChar"/></w:style>
        <w:style w:type="character" w:styleId="NotDoubleStruckChar"><w:rPr><w:dstrike w:val="0"/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="StruckCharChild"><w:basedOn w:val="StruckChar"/></w:style>
        <w:style w:type="character" w:styleId="PlainChar">
            <w:basedOn w:val="StruckChar"/><w:rPr><w:strike w:val="0"/></w:rPr>
        </w:style>
        <w:style w:type="character" w:styleId="CharOnStruckPara"><w:basedOn w:val="StruckPara"/></w:style>
        <w:style w:type="character" w:styleId="CharOnDoubleStruckPara"><w:basedOn w:val="DoubleStruckPara"/></w:style>
        <w:style w:type="character" w:styleId="UnqualifiedOffChar">
            <w:basedOn w:val="StruckChar"/><w:rPr><w:strike val="0"/><w:dstrike val="0"/></w:rPr>
        </w:style>
        <w:style w:type="character" w:styleId="UnqualifiedBase"><w:basedOn val="StruckChar"/></w:style>
        <w:style w:type="character" w:styleId="LoopA"><w:basedOn w:val="LoopB"/></w:style>
        <w:style w:type="character" w:styleId="LoopB"><w:basedOn w:val="LoopA"/></w:style>
    "#;

    #[test]
    fn a_style_turns_the_property_on_through_its_chain() {
        let catalog = catalog(STYLES);
        assert!(struck(&catalog, None, None, Some("StruckChar")));
        assert!(struck(&catalog, None, None, Some("StruckCharChild")));
        assert!(!struck(&catalog, None, None, Some("PlainChar")));
        assert!(struck(&catalog, None, Some("StruckPara"), None));
        assert!(struck(&catalog, None, Some("StruckParaChild"), None));
        assert!(!struck(&catalog, None, Some("Normal"), None));
    }

    #[test]
    fn styles_are_read_with_the_catalogs_attribute_fallbacks() {
        let catalog = catalog(STYLES);
        // An unqualified `val="0"` turns the property off, as the catalog reads it.
        assert!(!struck(&catalog, None, None, Some("UnqualifiedOffChar")));
        assert!(!double_struck(
            &catalog,
            None,
            Some("DoubleStruckPara"),
            Some("UnqualifiedOffChar")
        ));
        assert_eq!(
            catalog.catalog.styles["UnqualifiedOffChar"]
                .run_properties
                .strikethrough,
            Some(false)
        );
        // An unqualified `val` names the parent style, as the catalog reads it.
        assert!(struck(&catalog, None, None, Some("UnqualifiedBase")));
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

    /// Whether a run is double struck, by the rule for a property that is not a toggle.
    fn double_struck(
        catalog: &ParsedStyles,
        direct: Option<bool>,
        paragraph: Option<&str>,
        character: Option<&str>,
    ) -> bool {
        StyleToggles::new(Some(catalog)).inherited(direct, paragraph, character, DOUBLE)
    }

    #[test]
    fn a_property_that_is_not_a_toggle_takes_the_nearest_setting() {
        let document_default =
            catalog(r#"<w:docDefaults><w:rPrDefault><w:rPr><w:dstrike/></w:rPr></w:rPrDefault></w:docDefaults>"#);
        let catalog = catalog(STYLES);
        assert!(double_struck(&catalog, None, None, Some("DoubleStruckChar")));
        assert!(double_struck(&catalog, None, None, Some("DoubleStruckCharChild")));
        assert!(double_struck(&catalog, None, Some("DoubleStruckPara"), None));
        // Both styles turning it on leaves it on, where a toggle would turn off.
        assert!(double_struck(
            &catalog,
            None,
            Some("DoubleStruckPara"),
            Some("DoubleStruckChar")
        ));
        assert!(!double_struck(
            &catalog,
            None,
            Some("DoubleStruckPara"),
            Some("NotDoubleStruckChar")
        ));
        assert!(!double_struck(
            &catalog,
            Some(false),
            Some("DoubleStruckPara"),
            Some("DoubleStruckChar")
        ));
        assert!(double_struck(&catalog, Some(true), None, Some("NotDoubleStruckChar")));
        assert!(!double_struck(&catalog, None, Some("StruckPara"), Some("StruckChar")));
        assert!(!double_struck(&catalog, None, None, Some("LoopA")));

        assert!(double_struck(&document_default, None, None, None));
        assert!(!StyleToggles::new(None).inherited(None, None, None, DOUBLE));
    }

    #[test]
    fn unknown_mistyped_and_cyclic_styles_change_nothing() {
        let catalog = catalog(STYLES);
        assert!(!struck(&catalog, None, Some("Missing"), Some("Missing")));
        // A paragraph style named as a character style is not applied to the run.
        assert!(!struck(&catalog, None, None, Some("StruckPara")));
        assert!(!struck(&catalog, None, None, Some("LoopA")));
        // A character style based on a paragraph style takes nothing from it.
        assert!(!struck(&catalog, None, None, Some("CharOnStruckPara")));
        assert!(!double_struck(&catalog, None, None, Some("CharOnDoubleStruckPara")));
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
    fn a_style_flips_a_property_the_document_default_turns_on() {
        let catalog = catalog(&format!(
            r#"<w:docDefaults><w:rPrDefault><w:rPr><w:strike/></w:rPr></w:rPrDefault></w:docDefaults>{STYLES}"#
        ));
        assert!(!struck(&catalog, None, Some("StruckPara"), None));
        assert!(struck(&catalog, None, Some("StruckPara"), Some("StruckChar")));
    }

    #[test]
    fn the_catalog_still_reads_double_strikethrough_as_strikethrough() {
        let catalog = catalog(STYLES);
        let style = &catalog.catalog.styles["DoubleStruckChar"];
        assert_eq!(style.run_properties.strikethrough, Some(true));
    }

    #[test]
    fn without_a_style_catalog_only_the_runs_own_value_counts() {
        let toggles = StyleToggles::new(None);
        assert!(toggles.resolve(Some(true), None, None, SINGLE));
        assert!(!toggles.resolve(None, Some("StruckPara"), Some("StruckChar"), SINGLE));
    }
}
