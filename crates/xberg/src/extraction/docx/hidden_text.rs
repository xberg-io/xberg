//! Hidden text (`w:vanish`) for extraction that leaves it out, as the printed
//! document does (#3440). ~keep

use quick_xml::events::BytesStart;

use super::style_toggles::{ParsedStyles, StyleToggles};

/// The run properties that decide whether a run is hidden: its own `w:vanish`
/// and its character style (`w:rStyle`).
#[derive(Debug, Default)]
pub(crate) struct RunVisibility {
    vanish: Option<bool>,
    style: Option<String>,
}

impl RunVisibility {
    /// Record a `w:vanish` or `w:rStyle` from the run's own `w:rPr`; other elements are ignored.
    pub(crate) fn apply(&mut self, e: &BytesStart) {
        match e.local_name().as_ref() {
            "vanish" => self.vanish = Some(super::parser::is_format_enabled(e)),
            "rStyle" => self.style = super::parser::get_val_attr_string(e),
            _ => {}
        }
    }

    /// The run's character style (`w:rStyle`).
    pub(crate) fn style(&self) -> Option<&str> {
        self.style.as_deref()
    }
}

/// Decides whether a run is hidden from its own properties and the styles it uses.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HiddenText<'a>(StyleToggles<'a>);

impl<'a> HiddenText<'a> {
    pub(crate) fn new(styles: Option<&'a ParsedStyles>) -> Self {
        Self(StyleToggles::new(styles))
    }

    /// Whether a run in a paragraph of `paragraph_style` is hidden. `w:vanish` is a
    /// toggle property, so hidden text in a hidden paragraph style shows.
    pub(crate) fn is_hidden(&self, paragraph_style: Option<&str>, run: &RunVisibility) -> bool {
        self.0
            .resolve(run.vanish, paragraph_style, run.style(), |styles, style| match style {
                Some(style) => style.run_properties.vanish,
                None => styles.catalog.default_run_properties.vanish,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quick_xml::Reader;
    use quick_xml::events::Event;

    fn catalog(styles: &str) -> ParsedStyles {
        ParsedStyles::parse(&format!(
            r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{styles}</w:styles>"#
        ))
        .expect("test styles parse")
    }

    /// The `RunVisibility` of a `w:rPr` fragment.
    fn run(rpr: &str) -> RunVisibility {
        let xml =
            format!(r#"<w:rPr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{rpr}</w:rPr>"#);
        let mut reader = Reader::from_str(&xml);
        let mut visibility = RunVisibility::default();
        loop {
            match reader.read_event().expect("test run properties parse") {
                Event::Start(ref e) | Event::Empty(ref e) => visibility.apply(e),
                Event::Eof => break,
                _ => {}
            }
        }
        visibility
    }

    const STYLES: &str = r#"
        <w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>
        <w:style w:type="paragraph" w:styleId="HiddenPara"><w:rPr><w:vanish/></w:rPr></w:style>
        <w:style w:type="paragraph" w:styleId="HiddenParaChild"><w:basedOn w:val="HiddenPara"/></w:style>
        <w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont"/>
        <w:style w:type="character" w:styleId="HiddenChar"><w:rPr><w:vanish/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="HiddenCharChild"><w:basedOn w:val="HiddenChar"/></w:style>
        <w:style w:type="character" w:styleId="ShownChar">
            <w:basedOn w:val="HiddenChar"/><w:rPr><w:vanish w:val="off"/></w:rPr>
        </w:style>
        <w:style w:type="character" w:styleId="LoopA"><w:basedOn w:val="LoopB"/></w:style>
        <w:style w:type="character" w:styleId="LoopB"><w:basedOn w:val="LoopA"/></w:style>
    "#;

    #[test]
    fn direct_vanish_is_final() {
        let catalog = catalog(STYLES);
        let hidden = HiddenText::new(Some(&catalog));
        assert!(hidden.is_hidden(None, &run("<w:vanish/>")));
        assert!(hidden.is_hidden(None, &run(r#"<w:vanish w:val="true"/>"#)));
        assert!(!hidden.is_hidden(Some("HiddenPara"), &run(r#"<w:vanish w:val="0"/>"#)));
        assert!(!hidden.is_hidden(None, &run(r#"<w:rStyle w:val="HiddenChar"/><w:vanish w:val="false"/>"#)));
        assert!(!hidden.is_hidden(None, &run(r#"<w:vanish w:val="off"/>"#)));
    }

    #[test]
    fn character_and_paragraph_styles_hide_through_their_chain() {
        let catalog = catalog(STYLES);
        let hidden = HiddenText::new(Some(&catalog));
        assert!(hidden.is_hidden(None, &run(r#"<w:rStyle w:val="HiddenChar"/>"#)));
        assert!(hidden.is_hidden(None, &run(r#"<w:rStyle w:val="HiddenCharChild"/>"#)));
        assert!(!hidden.is_hidden(None, &run(r#"<w:rStyle w:val="ShownChar"/>"#)));
        assert!(hidden.is_hidden(Some("HiddenPara"), &run("")));
        assert!(hidden.is_hidden(Some("HiddenParaChild"), &run("")));
        assert!(!hidden.is_hidden(Some("Normal"), &run("")));
        assert!(!hidden.is_hidden(None, &run("<w:b/>")));
    }

    #[test]
    fn a_hidden_character_style_in_a_hidden_paragraph_style_toggles_back_on() {
        let catalog = catalog(STYLES);
        let hidden = HiddenText::new(Some(&catalog));
        assert!(!hidden.is_hidden(Some("HiddenPara"), &run(r#"<w:rStyle w:val="HiddenChar"/>"#)));
        assert!(hidden.is_hidden(Some("HiddenPara"), &run(r#"<w:rStyle w:val="ShownChar"/>"#)));
    }

    #[test]
    fn unknown_mistyped_and_cyclic_styles_fall_back_without_hiding() {
        let catalog = catalog(STYLES);
        let hidden = HiddenText::new(Some(&catalog));
        assert!(!hidden.is_hidden(Some("Missing"), &run(r#"<w:rStyle w:val="Missing"/>"#)));
        // A paragraph style named as a character style is not applied to the run.
        assert!(!hidden.is_hidden(None, &run(r#"<w:rStyle w:val="HiddenPara"/>"#)));
        assert!(!hidden.is_hidden(None, &run(r#"<w:rStyle w:val="LoopA"/>"#)));
    }

    #[test]
    fn default_styles_and_document_defaults_apply_to_unstyled_runs() {
        let hidden_default_paragraph = catalog(
            r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:rPr><w:vanish/></w:rPr></w:style>"#,
        );
        assert!(HiddenText::new(Some(&hidden_default_paragraph)).is_hidden(None, &run("")));

        let hidden_default_character = catalog(
            r#"<w:style w:type="character" w:default="1" w:styleId="Font"><w:rPr><w:vanish/></w:rPr></w:style>"#,
        );
        assert!(HiddenText::new(Some(&hidden_default_character)).is_hidden(None, &run("")));

        let hidden_document_default =
            catalog(r#"<w:docDefaults><w:rPrDefault><w:rPr><w:vanish/></w:rPr></w:rPrDefault></w:docDefaults>"#);
        let hidden = HiddenText::new(Some(&hidden_document_default));
        assert!(hidden.is_hidden(None, &run("")));
        assert!(!hidden.is_hidden(None, &run(r#"<w:vanish w:val="0"/>"#)));
    }

    #[test]
    fn without_a_style_catalog_only_direct_vanish_hides() {
        let hidden = HiddenText::new(None);
        assert!(hidden.is_hidden(None, &run("<w:vanish/>")));
        assert!(!hidden.is_hidden(Some("HiddenPara"), &run(r#"<w:rStyle w:val="HiddenChar"/>"#)));
    }
}
