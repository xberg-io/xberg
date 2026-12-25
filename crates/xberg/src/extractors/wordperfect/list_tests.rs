use super::tests::build_document;
use super::*;

fn list_item(level: u8, text: &str) -> [WpdEvent; 3] {
    [
        WpdEvent::ListItemStart {
            ordered: true,
            level,
            counter: 1,
        },
        WpdEvent::Text(text.to_string()),
        WpdEvent::ListItemEnd,
    ]
}

/// The element kinds of a one-item list followed by `events`.
fn kinds_after_a_list(events: Vec<WpdEvent>) -> Vec<crate::types::internal::ElementKind> {
    let mut all = list_item(1, "item").to_vec();
    all.extend(events);
    let internal = build_document(&WpdDocument {
        events: all,
        metadata: WpdMetadata::default(),
    });
    internal.elements.iter().map(|e| e.kind).collect()
}

fn closed_list_then(rest: &[crate::types::internal::ElementKind]) -> Vec<crate::types::internal::ElementKind> {
    use crate::types::internal::ElementKind;
    let mut kinds = vec![
        ElementKind::ListStart { ordered: true },
        ElementKind::ListItem { ordered: true },
        ElementKind::ListEnd,
    ];
    kinds.extend_from_slice(rest);
    kinds
}

#[test]
fn should_close_a_list_before_a_following_paragraph() {
    use crate::types::internal::ElementKind;
    let kinds = kinds_after_a_list(vec![WpdEvent::Text("after".to_string()), WpdEvent::ParagraphEnd]);

    assert_eq!(kinds, closed_list_then(&[ElementKind::Paragraph]));
}

#[test]
fn should_close_a_list_before_a_following_heading() {
    use crate::types::internal::ElementKind;
    let kinds = kinds_after_a_list(vec![
        WpdEvent::HeadingStart { level: 1 },
        WpdEvent::Text("Title".to_string()),
        WpdEvent::ParagraphEnd,
    ]);

    assert_eq!(kinds, closed_list_then(&[ElementKind::Heading { level: 1 }]));
}

#[test]
fn should_close_a_list_before_a_following_table() {
    use crate::types::internal::ElementKind;
    let kinds = kinds_after_a_list(vec![
        WpdEvent::TableStart,
        WpdEvent::RowStart { header: false },
        WpdEvent::CellStart {
            column: 0,
            col_span: 1,
            row_span: 1,
        },
        WpdEvent::Text("cell".to_string()),
        WpdEvent::CellEnd,
        WpdEvent::RowEnd,
        WpdEvent::TableEnd,
    ]);

    assert_eq!(kinds, closed_list_then(&[ElementKind::Table { table_index: 0 }]));
}

#[test]
fn should_close_a_list_before_a_note_that_opens_the_next_paragraph() {
    use crate::types::internal::ElementKind;
    let kinds = kinds_after_a_list(vec![
        WpdEvent::NoteStart { endnote: false },
        WpdEvent::Text("note".to_string()),
        WpdEvent::NoteEnd,
        WpdEvent::Text("after".to_string()),
        WpdEvent::ParagraphEnd,
    ]);

    assert_eq!(
        kinds,
        closed_list_then(&[
            ElementKind::FootnoteRef,
            ElementKind::FootnoteDefinition,
            ElementKind::Paragraph,
        ])
    );
}

#[test]
fn should_close_a_list_before_a_following_aside() {
    use crate::types::internal::ElementKind;
    let kinds = kinds_after_a_list(vec![
        WpdEvent::AsideStart {
            kind: "box".to_string(),
        },
        WpdEvent::Text("aside".to_string()),
        WpdEvent::AsideEnd,
    ]);

    assert_eq!(kinds, closed_list_then(&[ElementKind::Paragraph]));
}

#[test]
fn should_keep_a_nested_list_inside_its_parent_list() {
    use crate::types::internal::ElementKind;
    let events = [
        list_item(1, "outer"),
        list_item(2, "inner"),
        list_item(1, "outer again"),
    ]
    .concat();
    let internal = build_document(&WpdDocument {
        events,
        metadata: WpdMetadata::default(),
    });
    let kinds: Vec<ElementKind> = internal.elements.iter().map(|e| e.kind).collect();

    assert_eq!(
        kinds,
        vec![
            ElementKind::ListStart { ordered: true },
            ElementKind::ListItem { ordered: true },
            ElementKind::ListStart { ordered: true },
            ElementKind::ListItem { ordered: true },
            ElementKind::ListEnd,
            ElementKind::ListItem { ordered: true },
            ElementKind::ListEnd,
        ]
    );
}

#[test]
fn should_keep_list_items_in_a_table_cell_as_lines_of_the_cell() {
    let mut events = vec![
        WpdEvent::TableStart,
        WpdEvent::RowStart { header: false },
        WpdEvent::CellStart {
            column: 0,
            col_span: 1,
            row_span: 1,
        },
    ];
    events.extend(list_item(1, "one"));
    events.extend(list_item(1, "two"));
    events.extend([WpdEvent::CellEnd, WpdEvent::RowEnd, WpdEvent::TableEnd]);
    let internal = build_document(&WpdDocument {
        events,
        metadata: WpdMetadata::default(),
    });

    assert_eq!(internal.elements.len(), 1);
    assert_eq!(internal.tables[0].cells, vec![vec!["one\ntwo\n".to_string()]]);
}

#[test]
fn should_keep_a_list_in_an_aside_inside_the_aside_text() {
    use crate::types::internal::ElementKind;
    let mut events = vec![WpdEvent::AsideStart {
        kind: "box".to_string(),
    }];
    events.extend(list_item(1, "one"));
    events.extend(list_item(1, "two"));
    events.push(WpdEvent::AsideEnd);
    let internal = build_document(&WpdDocument {
        events,
        metadata: WpdMetadata::default(),
    });

    assert_eq!(internal.elements.len(), 1);
    assert_eq!(internal.elements[0].kind, ElementKind::Paragraph);
    assert_eq!(internal.elements[0].text, "one\ntwo\n");
}
