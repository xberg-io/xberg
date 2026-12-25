//! The one reader for OPC relationship parts (`_rels/*.rels`).
//!
//! It lists every `Relationship` with its attributes unescaped; which types a caller follows
//! and how it resolves their targets stay with the caller.

use std::convert::Infallible;

use quick_xml::events::{BytesStart, Event};

/// One `Relationship` element. An attribute the element does not carry is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct Relationship {
    pub(crate) id: String,
    pub(crate) rel_type: String,
    pub(crate) target: String,
    /// `TargetMode="External"`: the target is a URI, not a part of the package.
    pub(crate) external: bool,
}

/// The relationships of one part, in document order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct Relationships {
    pub(crate) entries: Vec<Relationship>,
    /// Why the part is not well-formed. `entries` then holds what could still be read, so a
    /// caller that must reject a damaged part has to check this.
    pub(crate) error: Option<String>,
}

pub(crate) fn parse_relationships(xml: &str) -> Relationships {
    match parse_relationships_with(xml, || Ok::<(), Infallible>(())) {
        Ok(relationships) => relationships,
        Err(never) => match never {},
    }
}

/// [`parse_relationships`], calling `on_event` before each XML event is read so a caller can
/// charge a budget and stop the parse.
pub(crate) fn parse_relationships_with<E>(
    xml: &str,
    mut on_event: impl FnMut() -> Result<(), E>,
) -> Result<Relationships, E> {
    let mut relationships = Relationships::default();
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut buffer = Vec::new();
    let mut open_elements = 0usize;
    let mut has_element = false;

    loop {
        on_event()?;
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(element)) => {
                has_element = true;
                open_elements += 1;
                push_relationship(&element, &mut relationships);
            }
            Ok(Event::Empty(element)) => {
                has_element = true;
                push_relationship(&element, &mut relationships);
            }
            Ok(Event::End(_)) => open_elements = open_elements.saturating_sub(1),
            Ok(Event::Eof) => break,
            Ok(_) => {}
            // The reader can carry on past a mismatched or stray tag, but not past bad syntax.
            Err(error @ quick_xml::Error::IllFormed(_)) => {
                relationships.error.get_or_insert_with(|| error.to_string());
            }
            Err(error) => {
                relationships.error.get_or_insert_with(|| error.to_string());
                break;
            }
        }
        buffer.clear();
    }

    if open_elements > 0 {
        relationships
            .error
            .get_or_insert_with(|| "the part ends inside an element".to_string());
    }
    // An empty member and plain text read to the end without any XML error.
    if !has_element {
        relationships
            .error
            .get_or_insert_with(|| "the part has no root element".to_string());
    }
    Ok(relationships)
}

fn push_relationship(element: &BytesStart<'_>, relationships: &mut Relationships) {
    if element.local_name().as_ref() != "Relationship" {
        return;
    }
    let mut relationship = Relationship::default();
    for attribute in element.attributes() {
        let attribute = match attribute {
            Ok(attribute) => attribute,
            Err(error) => {
                relationships.error.get_or_insert_with(|| error.to_string());
                continue;
            }
        };
        let value = match quick_xml::escape::unescape(&attribute.value) {
            Ok(value) => value.into_owned(),
            Err(error) => {
                relationships.error.get_or_insert_with(|| error.to_string());
                attribute.value.to_string()
            }
        };
        match attribute.key.as_ref() {
            "Id" => relationship.id = value,
            "Type" => relationship.rel_type = value,
            "Target" => relationship.target = value,
            "TargetMode" => relationship.external = value == "External",
            _ => {}
        }
    }
    relationships.entries.push(relationship);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relationship(id: &str, rel_type: &str, target: &str, external: bool) -> Relationship {
        Relationship {
            id: id.to_string(),
            rel_type: rel_type.to_string(),
            target: target.to_string(),
            external,
        }
    }

    #[test]
    fn attribute_values_are_unescaped() {
        let parsed = parse_relationships(
            r#"<Relationships><Relationship Id="rId&#49;" Type="t/hyperlink" Target="https://example.com/?a=1&amp;b=2"/></Relationships>"#,
        );
        assert_eq!(
            parsed.entries,
            vec![relationship(
                "rId1",
                "t/hyperlink",
                "https://example.com/?a=1&b=2",
                false
            )]
        );
        assert_eq!(parsed.error, None);
    }

    #[test]
    fn a_prefixed_relationship_element_is_read() {
        let parsed = parse_relationships(
            r#"<pr:Relationships xmlns:pr="http://schemas.openxmlformats.org/package/2006/relationships"><pr:Relationship Id="rId1" Type="t/image" Target="media/a.png"></pr:Relationship></pr:Relationships>"#,
        );
        assert_eq!(
            parsed.entries,
            vec![relationship("rId1", "t/image", "media/a.png", false)]
        );
        assert_eq!(parsed.error, None);
    }

    #[test]
    fn target_mode_marks_only_external_relationships() {
        let parsed = parse_relationships(
            r#"<Relationships><Relationship Id="a" Type="t" Target="x" TargetMode="External"/><Relationship Id="b" Type="t" Target="y" TargetMode="Internal"/><Relationship Target="z"/></Relationships>"#,
        );
        assert_eq!(
            parsed.entries,
            vec![
                relationship("a", "t", "x", true),
                relationship("b", "t", "y", false),
                relationship("", "", "z", false),
            ]
        );
    }

    #[test]
    fn a_damaged_part_reports_an_error_and_keeps_what_was_read() {
        for xml in [
            r#"<Relationships><Relationship Id="a" Type="t" Target="x"/>"#,
            r#"<Relationships><Relationship Id="a" Type="t" Target="x"/></Relations>"#,
            r#"<Relationships><Relationship Id="a" Type="t" Target="x"/><Relationship Id="b""#,
        ] {
            let parsed = parse_relationships(xml);
            assert_eq!(parsed.entries, vec![relationship("a", "t", "x", false)], "{xml}");
            assert!(parsed.error.is_some(), "{xml}");
        }
    }

    #[test]
    fn a_part_without_a_root_element_reports_an_error() {
        for xml in ["", "not xml", r#"<?xml version="1.0"?>"#] {
            let parsed = parse_relationships(xml);
            assert_eq!(parsed.entries, Vec::new(), "{xml}");
            assert_eq!(parsed.error.as_deref(), Some("the part has no root element"), "{xml}");
        }
        assert_eq!(parse_relationships("<Relationships/>").error, None);
    }

    #[test]
    fn the_event_hook_stops_the_parse() {
        let mut calls = 0;
        let result = parse_relationships_with(r#"<Relationships><Relationship Id="a"/></Relationships>"#, || {
            calls += 1;
            if calls > 1 { Err("stop") } else { Ok(()) }
        });
        assert_eq!(result, Err("stop"));
        assert_eq!(calls, 2);
    }
}
