use super::*;

#[test]
fn markdown_ranges_use_original_utf8_bytes_across_lines() {
    let text = "éx<sup>2</sup>\n\nα<u>n</u>";
    let ranges = standard_inline_html_ranges(text).expect("canonical generated tags");
    assert_eq!(ranges, [3..8, 9..15, 19..22, 23..27]);
    assert_eq!(
        ranges.iter().map(|range| &text[range.clone()]).collect::<Vec<_>>(),
        ["<sup>", "</sup>", "<u>", "</u>"]
    );
}

#[test]
fn literal_code_unknown_attributed_and_unbalanced_tags_are_not_exempt() {
    for text in [
        r"\<sup>2\</sup>",
        "`<sup>`2`</sup>`",
        "<sup class=\"source\">2</sup>",
        "<unknown>2</unknown>",
        "x<sup>a<u>b</u> tail",
    ] {
        assert_eq!(standard_inline_html_ranges(text), Some(Vec::new()), "{text}");
    }
}

#[test]
fn unverifiable_tag_source_positions_are_rejected() {
    let arena = Arena::new();
    let node = arena.alloc(AstNode::from(NodeValue::HtmlInline("<sup>".into())));
    node.data.borrow_mut().sourcepos = (1, 1, 1, 5).into();
    assert_eq!(original_tag_range(node, "x<sup>", &[0]), None);
    node.data.borrow_mut().sourcepos = (1, 2, 1, 6).into();
    assert_eq!(original_tag_range(node, "x<sup>", &[0]), Some(1..6));
}

#[test]
fn generated_subscript_tags_are_exempt_and_decode_to_subscript() {
    let text = "H<sub>2</sub>O";
    assert_eq!(standard_inline_html_ranges(text), Some(vec![1..6, 7..13]));

    let arena = Arena::new();
    let root = comrak::parse_document(&arena, text, &crate::rendering::comrak_options());
    decode_standard_inline_html(root, &arena);
    let subscript = root
        .descendants()
        .find(|node| matches!(node.data.borrow().value, NodeValue::Subscript))
        .expect("decoded subscript");
    let child = subscript.first_child().expect("subscript text");
    assert!(matches!(&child.data.borrow().value, NodeValue::Text(text) if text == "2"));
    assert!(root.descendants().all(|node| tag(node).is_none()));
}
