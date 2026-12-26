use ahash::AHashMap;

use super::*;

fn inlined_heading(source_format: &str, text: &str, key: &str, value: &str) -> InternalDocument {
    let mut source = InternalDocumentBuilder::new(source_format);
    let heading = source.push_heading(1, text, None, None);
    source.set_attributes(heading, AHashMap::from_iter([(key.to_string(), value.to_string())]));
    let mut message = InternalDocumentBuilder::new("email");
    message.append_document(inline_fragment(&source.build()));
    message.build()
}

#[test]
fn an_xml_attachment_heading_keeps_its_attribute_values_in_the_message() {
    let message = inlined_heading("xml", "item", "title", "Ship 40 pumps to Oslo.");

    assert_eq!(
        crate::rendering::render_markdown(&message).trim_end(),
        "# item Ship 40 pumps to Oslo."
    );
    assert_eq!(
        crate::rendering::render_djot(&message).trim_end(),
        "# item Ship 40 pumps to Oslo."
    );
    assert_eq!(
        crate::rendering::render_plain(&message),
        "item (title: Ship 40 pumps to Oslo.)"
    );
}

#[test]
fn an_opml_attachment_heading_keeps_its_feed_address_in_the_message() {
    let message = inlined_heading("opml", "Feed", "xmlUrl", "https://example.com/feed");

    assert_eq!(message.elements[0].text, "Feed (xmlUrl: https://example.com/feed)");
    assert_eq!(
        crate::rendering::render_plain(&message),
        "Feed (xmlUrl: https://example.com/feed)"
    );
}

#[test]
fn a_picture_caption_stays_in_the_alert_of_an_attachment() {
    let mut source = InternalDocumentBuilder::new("markdown");
    let alert = source.push_admonition("warning", None, None);
    source.push_paragraph("A diagram.", vec![], None, None);
    source.push_paragraph("Do not power off.", vec![], None, None);
    source.close_admonition_blocks(alert);
    let mut source = source.build();
    source.elements[1].kind = ElementKind::Image { image_index: u32::MAX };
    let mut message = InternalDocumentBuilder::new("email");
    message.append_document(inline_fragment(&source));

    assert_eq!(
        crate::rendering::render_djot(&message.build()),
        "::: warning\nA diagram.\n\nDo not power off.\n:::\n"
    );
}
