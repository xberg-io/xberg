use super::test_support::{Item, ObjectSpec, PageSpec, Value, object, section, section_with_objects, utf16};
use super::*;
use crate::security::SecurityLimits;

const DESKTOP: &[u8] = include_bytes!("../../../tests/fixtures/onenote/testOneNote3.one");
const PACKAGE: &[u8] = include_bytes!("../../../tests/fixtures/onenote/testOneNoteFromOffice365-2.one");

fn read(content: &[u8]) -> Result<Section> {
    read_section(content, None, &mut SecurityBudget::with_defaults())
}

fn read_with(content: &[u8], limits: &SecurityLimits) -> Result<Section> {
    read_section(content, limits.max_pages, &mut SecurityBudget::from_limits(limits))
}

fn page(title: &'static str, items: Vec<Item>) -> PageSpec {
    PageSpec {
        title,
        items,
        ..PageSpec::default()
    }
}

fn paragraph(text: &str) -> Block {
    Block::Paragraph(text.to_string())
}

/// A page whose only outline holds the object with ID 6.
fn page_with(mut objects: Vec<ObjectSpec>) -> Vec<u8> {
    objects.push(object(1, 0x0006_0037, &[(0x1C1F, Value::Objects(vec![3]))]));
    objects.push(object(3, 0x0006_000B, &[(0x1C20, Value::Objects(vec![4]))]));
    objects.push(object(4, 0x0006_000C, &[(0x1C20, Value::Objects(vec![6, 7]))]));
    objects.push(object(7, 0x0006_000E, &[(0x1C22, Value::Bytes(utf16("kept")))]));
    section_with_objects(objects)
}

#[test]
fn desktop_section_returns_only_the_current_revision() {
    let section = read(DESKTOP).unwrap();
    assert_eq!(section.warnings, Vec::<String>::new());
    assert_eq!(section.pages.len(), 1);
    assert_eq!(section.pages[0].title.as_deref(), Some("Section2HeaderTitle"));
    // The file also keeps "Quit doing horrible things to me." and shorter drafts of these lines.
    assert_eq!(
        section.pages[0].blocks,
        [
            "Friday, November 22, 2019",
            "6:39 AM",
            "Section2TextArea1",
            "neat info about totally killin it bro",
            "Section2TextArea2",
            "Fun",
        ]
        .map(paragraph)
    );
    assert!(contains_utf16(DESKTOP, "Quit doing horrible things") || contains(DESKTOP, "Quit doing horrible things"));
}

#[test]
fn packaged_section_returns_only_the_current_revision() {
    let section = read(PACKAGE).unwrap();
    assert_eq!(section.warnings, Vec::<String>::new());
    let pages: Vec<_> = section
        .pages
        .iter()
        .map(|page| (page.title.as_deref().unwrap_or_default(), page.blocks.as_slice()))
        .collect();
    assert_eq!(
        pages,
        [
            (
                "Section1Page1",
                ["Tuesday, June 9, 2020", "9:18 AM", "Section1Page1Content"]
                    .map(paragraph)
                    .as_slice()
            ),
            (
                "Section1Page2",
                ["Wednesday, June 9, 2021", "10:07 AM", "Section1Page2Content"]
                    .map(paragraph)
                    .as_slice()
            ),
        ]
    );
    assert!(contains_utf16(PACKAGE, "cool notes here") || contains(PACKAGE, "cool notes here"));
}

fn contains(content: &[u8], text: &str) -> bool {
    content.windows(text.len()).any(|window| window == text.as_bytes())
}

fn contains_utf16(content: &[u8], text: &str) -> bool {
    let text = utf16(text);
    let text = &text[..text.len() - 2];
    content.windows(text.len()).any(|window| window == text)
}

#[test]
fn edited_text_and_version_history_do_not_reach_the_output() {
    let mut spec = page(
        "Plan",
        vec![
            Item::Text("Unchanged"),
            Item::Edited {
                old: "Superseded",
                new: "Current",
            },
        ],
    );
    spec.history = Some("From version history");
    let content = section(&[spec]);
    assert!(contains_utf16(&content, "Superseded"));
    assert!(contains_utf16(&content, "From version history"));

    let section = read(&content).unwrap();
    assert_eq!(section.pages[0].blocks, ["Unchanged", "Current"].map(paragraph));
    assert_eq!(section.warnings, Vec::<String>::new());
}

#[test]
fn nodes_after_the_committed_transactions_are_ignored() {
    let mut content = section(&[page(
        "Plan",
        vec![Item::Edited {
            old: "Committed",
            new: "Never committed",
        }],
    )]);
    // The page's revision list is the second to last list before the page's manifest list. It holds
    // the list start, five nodes for the first revision and four for the edit.
    let (entry, _) = revision_list(&content);
    content[entry + 4..entry + 8].copy_from_slice(&6_u32.to_le_bytes());

    let section = read(&content).unwrap();
    assert_eq!(section.pages[0].blocks, [paragraph("Committed")]);
}

/// The offsets of the log entry and of the list for the only list with ten nodes: the page's revisions.
fn revision_list(content: &[u8]) -> (usize, usize) {
    let log = u64::from_le_bytes(content[0xA0..0xA8].try_into().unwrap()) as usize;
    let entry = (0..)
        .map(|index| log + index * 8)
        .find(|at| content[at + 4..at + 8] == 10_u32.to_le_bytes())
        .unwrap();
    let header = [&0xA456_7AB1_F5F7_F4C4_u64.to_le_bytes()[..], &content[entry..entry + 4]].concat();
    let list = content.windows(12).position(|window| window == header).unwrap();
    (entry, list)
}

#[test]
fn incomplete_transaction_logs_are_rejected() {
    let content = section(&[page("Plan", vec![])]);
    for transactions in [0_u32, 2] {
        let mut content = content.clone();
        content[0x60..0x64].copy_from_slice(&transactions.to_le_bytes());
        assert!(matches!(
            read(&content),
            Err(OneNoteError::Malformed("the transaction log is incomplete"))
        ));
    }
}

#[test]
fn lists_that_disagree_with_the_transaction_log_skip_their_page() {
    let edited = Item::Edited {
        old: "Committed",
        new: "Never committed",
    };
    let content = section(&[page("Plan", vec![edited]), page("Good", vec![])]);
    let (entry, list) = revision_list(&content);
    let footer = list
        + content[list..]
            .windows(8)
            .position(|window| window == 0x8BC2_15C3_8233_BA4B_u64.to_le_bytes())
            .unwrap();
    for (at, value, reason) in [
        (entry, 0xFFFF_u32, "the transaction log does not list a file node list"),
        (entry + 4, 11, "a file node list holds fewer nodes than were committed"),
        (footer, 0, "a file node list fragment has a wrong footer"),
    ] {
        let mut damaged = content.clone();
        damaged[at..at + 4].copy_from_slice(&value.to_le_bytes());
        let section = read(&damaged).unwrap();
        assert_eq!(section.pages.len(), 1);
        assert_eq!(section.pages[0].title.as_deref(), Some("Good"));
        assert_eq!(
            section.warnings,
            [format!("Skipped page 1 of the section list: {reason}")]
        );
    }
}

#[test]
fn an_unreadable_title_is_reported() {
    for title in [0x7FFF_FF01, 99, 5] {
        let content = section_with_objects(vec![
            object(1, 0x0006_0037, &[(0x1C1F, Value::Objects(vec![3]))]),
            object(3, 0x0006_000B, &[(0x1D5F, Value::Objects(vec![title]))]),
            ObjectSpec::without_data(5, 0),
        ]);
        let section = read(&content).unwrap();
        assert_eq!(section.pages[0].title, None);
        assert_eq!(section.warnings.len(), 1, "{title}");
    }
}

#[test]
fn deleted_pages_are_left_out() {
    let mut deleted = page("Gone", vec![Item::Text("Deleted text")]);
    deleted.deleted = true;
    let section = read(&section(&[deleted, page("Kept", vec![])])).unwrap();
    let titles: Vec<_> = section.pages.iter().map(|page| page.title.as_deref()).collect();
    assert_eq!(titles, [Some("Kept")]);
    assert_eq!(section.warnings, Vec::<String>::new());
}

#[test]
fn partial_pages_are_reported_by_their_returned_number() {
    let mut deleted = page("Gone", vec![]);
    deleted.deleted = true;
    let mut encrypted = page("Secret", vec![]);
    encrypted.encrypted = true;
    let damaged = page("Kept", vec![Item::Missing]);
    let section = read(&section(&[deleted, encrypted, damaged])).unwrap();
    assert_eq!(section.pages.len(), 1);
    assert_eq!(
        section.warnings,
        [
            "Skipped page 2 of the section list: the section is password protected",
            "Skipped part of page 1: a referenced object is missing",
        ]
    );
}

#[test]
fn conflict_copies_are_left_out() {
    let section = read(&page_with(vec![object(2, 0x0002_0030, &[(0x1D7C, Value::True)])])).unwrap();
    assert!(section.pages.is_empty());
    assert_eq!(section.warnings, Vec::<String>::new());
}

#[test]
fn lists_and_tables_keep_their_structure() {
    let content = section(&[page(
        "Plan",
        vec![
            Item::Bullet("First", vec![Item::Number("Nested", vec![])]),
            Item::Bullet("Second", vec![]),
            Item::Table(vec![vec!["Name", "Size"], vec!["Oak"]]),
        ],
    )]);
    let item = |text: &str, children| ListItem {
        text: text.to_string(),
        children,
    };
    let nested = Block::List {
        ordered: true,
        items: vec![item("Nested", vec![])],
    };
    assert_eq!(
        read(&content).unwrap().pages[0].blocks,
        [
            Block::List {
                ordered: false,
                items: vec![item("First", vec![nested]), item("Second", vec![])],
            },
            Block::Table(vec![
                vec!["Name".to_string(), "Size".to_string()],
                vec!["Oak".to_string(), String::new()],
            ]),
        ]
    );
}

#[test]
fn list_items_without_text_keep_their_children() {
    let content = section(&[page("L", vec![Item::Bullet("", vec![Item::Text("child")])])]);
    assert_eq!(
        read(&content).unwrap().pages[0].blocks,
        [Block::List {
            ordered: false,
            items: vec![ListItem {
                text: String::new(),
                children: vec![paragraph("child")],
            }],
        }]
    );
}

#[test]
fn list_items_with_a_damaged_format_keep_their_text() {
    let item = object(
        6,
        0x0006_000D,
        &[(0x1C1F, Value::Objects(vec![8])), (0x1C26, Value::Objects(vec![99]))],
    );
    let text = object(8, 0x0006_000E, &[(0x1C22, Value::Bytes(utf16("item")))]);
    let section = read(&page_with(vec![item, text])).unwrap();
    let list = Block::List {
        ordered: false,
        items: vec![ListItem {
            text: "item".to_string(),
            children: vec![],
        }],
    };
    assert_eq!(section.pages[0].blocks, [list, paragraph("kept")]);
    assert_eq!(
        section.warnings,
        ["Skipped part of page 1: a referenced object is missing"]
    );
}

#[test]
fn damaged_table_parts_leave_the_rest_of_the_table() {
    let parent = |id, kind, children| object(id, kind, &[(0x1C20, Value::Objects(children))]);
    let content = page_with(vec![
        parent(6, 0x0006_0022, vec![8, 98]),
        parent(8, 0x0006_0023, vec![99, 9]),
        parent(9, 0x0006_0024, vec![10]),
        object(10, 0x0006_000E, &[(0x1C22, Value::Bytes(utf16("second")))]),
    ]);
    let section = read(&content).unwrap();
    let row = |cells: [&str; 2]| cells.map(str::to_string).to_vec();
    assert_eq!(
        section.pages[0].blocks,
        [
            Block::Table(vec![row(["", "second"]), row(["", ""])]),
            paragraph("kept")
        ]
    );
    assert_eq!(
        section.warnings,
        ["Skipped part of page 1: a referenced object is missing"]
    );
}

#[test]
fn separators_in_table_cells_are_charged() {
    let text = |id, text| object(id, 0x0006_000E, &[(0x1C22, Value::Bytes(utf16(text)))]);
    let parent = |id, kind, children| object(id, kind, &[(0x1C20, Value::Objects(children))]);
    let content = page_with(vec![
        parent(6, 0x0006_0022, vec![8]),
        parent(8, 0x0006_0023, vec![9]),
        parent(9, 0x0006_0024, vec![10, 11, 12]),
        text(10, "a"),
        text(11, "b"),
        parent(12, 0x0006_0022, vec![13]),
        parent(13, 0x0006_0023, vec![14, 15]),
        parent(14, 0x0006_0024, vec![16]),
        parent(15, 0x0006_0024, vec![17]),
        text(16, "c"),
        text(17, "d"),
    ]);
    let read = |max_content_size| {
        read_with(
            &content,
            &SecurityLimits {
                max_content_size,
                ..SecurityLimits::default()
            },
        )
    };
    let cell = "a\nb\nc d";
    let len = cell.len() + "kept".len();
    assert_eq!(
        read(len).unwrap().pages[0].blocks,
        [Block::Table(vec![vec![cell.to_string()]]), paragraph("kept")]
    );
    assert!(matches!(read(len - 1), Err(OneNoteError::Limit(_))));
}

#[test]
fn hyperlink_fields_keep_the_visible_text_and_the_target() {
    let content = section(&[page(
        "Links",
        vec![Item::Text(
            "See \u{FDDF}HYPERLINK \"https://example.org/a\"the guide\u{B}now",
        )],
    )]);
    let page = &read(&content).unwrap().pages[0];
    assert_eq!(page.blocks, [paragraph("See the guide\nnow")]);
    assert_eq!(page.links, ["https://example.org/a"]);
}

#[test]
fn text_after_other_field_starts_stays_visible() {
    for (text, visible) in [
        ("a\u{FDDF}HYPER b", "aHYPER b"),
        ("a\u{FDDF}HYPERLINK \"open", "aHYPERLINK \"open"),
        ("a\u{FDDF}\u{FDDF}HYPERLINK \"u\"b", "ab"),
    ] {
        let content = section(&[page("Links", vec![Item::Text(text)])]);
        assert_eq!(read(&content).unwrap().pages[0].blocks, [paragraph(visible)]);
    }
}

#[test]
fn unfinished_link_targets_are_charged_once() {
    let text = utf16("a\u{FDDF}HYPERLINK \"open");
    let visible = "aHYPERLINK \"open";
    let decode = |max_content_size| {
        let mut budget = SecurityBudget::from_limits(&SecurityLimits {
            max_content_size,
            ..SecurityLimits::default()
        });
        super::text::decode_text(&text, true, &mut Vec::new(), &mut budget)
    };
    assert_eq!(decode(visible.len()).unwrap(), visible);
    assert!(matches!(decode(visible.len() - 1), Err(OneNoteError::Limit(_))));
}

#[test]
fn a_cut_off_text_ends_in_a_replacement_character() {
    let decode = |bytes: &[u8]| {
        super::text::decode_text(bytes, true, &mut Vec::new(), &mut SecurityBudget::with_defaults()).unwrap()
    };
    assert_eq!(decode(&[0x41, 0, 0x42]), "A\u{FFFD}");
    assert_eq!(decode(&[0x41, 0, 0, 0, 0x42]), "A");
}

#[test]
fn single_byte_text_is_read_as_windows_1252() {
    let content = page_with(vec![object(
        6,
        0x0006_000E,
        &[(0x3498, Value::Bytes(b"Caf\xE9 \x80 5\0".to_vec()))],
    )]);
    assert_eq!(
        read(&content).unwrap().pages[0].blocks,
        ["Café € 5", "kept"].map(paragraph)
    );
}

#[test]
fn password_protected_pages_are_reported() {
    let mut protected = page("Secret", vec![Item::Text("Hidden")]);
    protected.encrypted = true;
    assert!(matches!(
        read(&section(std::slice::from_ref(&protected))),
        Err(OneNoteError::Encrypted)
    ));

    let section = read(&section(&[protected, page("Open", vec![])])).unwrap();
    assert_eq!(section.pages.len(), 1);
    assert_eq!(
        section.warnings,
        ["Skipped page 1 of the section list: the section is password protected"]
    );
}

#[test]
fn a_loop_of_revisions_skips_only_its_page() {
    let mut looped = page("Loop", vec![Item::Text("Text")]);
    looped.revision_loop = true;
    let section = read(&section(&[looped, page("Good", vec![])])).unwrap();
    assert_eq!(section.pages.len(), 1);
    assert_eq!(
        section.warnings,
        ["Skipped page 1 of the section list: the revisions depend on each other"]
    );
}

#[test]
fn the_content_limit_counts_the_decoded_text() {
    let euro = object(6, 0x0006_000E, &[(0x3498, Value::Bytes(b"\x80".to_vec()))]);
    let content = page_with(vec![euro]);
    let read = |max_content_size| {
        let limits = SecurityLimits {
            max_content_size,
            ..SecurityLimits::default()
        };
        read_with(&content, &limits)
    };
    let len = "€kept".len();
    assert_eq!(read(len).unwrap().pages[0].blocks, ["€", "kept"].map(paragraph));
    assert!(matches!(read(len - 1), Err(OneNoteError::Limit(_))));
}

#[test]
fn damaged_objects_leave_the_rest_of_the_page() {
    let looped = object(6, 0x0006_000D, &[(0x1C20, Value::Objects(vec![6]))]);
    let missing = object(6, 0x0006_000D, &[(0x1C20, Value::Objects(vec![99]))]);
    let unresolved = object(6, 0x0006_000D, &[(0x1C20, Value::Objects(vec![0x7FFF_FF01]))]);
    let no_data = ObjectSpec::without_data(6, 0x0006_000E);
    let too_deep = object(
        6,
        0x0006_000E,
        &[(0x1C22, Value::Bytes(utf16("lost"))), (0x0011, Value::Nested(1000))],
    );
    for (damaged, reason) in [
        (looped, "a page object is used more than once"),
        (missing, "a referenced object is missing"),
        (unresolved, "a referenced object is missing"),
        (no_data, "an object has no data or no type"),
        (too_deep, "property sets are nested too deeply"),
    ] {
        let section = read(&page_with(vec![damaged])).unwrap();
        assert_eq!(section.pages[0].blocks, [paragraph("kept")]);
        assert_eq!(section.warnings, [format!("Skipped part of page 1: {reason}")]);
    }
}

#[test]
fn deep_outlines_stop_at_the_depth_cap() {
    let mut objects: Vec<ObjectSpec> = (10..250)
        .map(|id| object(id, 0x0006_000D, &[(0x1C20, Value::Objects(vec![id + 1]))]))
        .collect();
    objects.push(object(6, 0x0006_000D, &[(0x1C20, Value::Objects(vec![10]))]));
    let section = read(&page_with(objects)).unwrap();
    assert_eq!(section.pages[0].blocks, [paragraph("kept")]);
    assert_eq!(
        section.warnings,
        ["Skipped part of page 1: page objects are nested too deeply"]
    );
}

#[test]
fn configured_limits_end_the_extraction() {
    let table = section(&[page("T", vec![Item::Table(vec![vec!["a", "b", "c"]])])]);
    let nested = section(&[page("N", vec![Item::Bullet("a", vec![Item::Bullet("b", vec![])])])]);
    let limits = SecurityLimits::default;
    let cases: [(&[u8], SecurityLimits); 7] = [
        (
            DESKTOP,
            SecurityLimits {
                max_iterations: 100,
                ..limits()
            },
        ),
        (
            PACKAGE,
            SecurityLimits {
                max_iterations: 100,
                ..limits()
            },
        ),
        (
            DESKTOP,
            SecurityLimits {
                max_content_size: 20,
                ..limits()
            },
        ),
        (
            PACKAGE,
            SecurityLimits {
                max_content_size: 20,
                ..limits()
            },
        ),
        (
            PACKAGE,
            SecurityLimits {
                max_pages: Some(1),
                ..limits()
            },
        ),
        (
            &table,
            SecurityLimits {
                max_table_cells: 2,
                ..limits()
            },
        ),
        (
            &nested,
            SecurityLimits {
                max_nesting_depth: 3,
                ..limits()
            },
        ),
    ];
    for (index, (content, limits)) in cases.iter().enumerate() {
        let result = read_with(content, limits);
        assert!(
            matches!(result, Err(OneNoteError::Limit(_))),
            "case {index}: {result:?}"
        );
    }
}

#[test]
fn truncated_and_damaged_files_never_panic() {
    let synthetic = section(&[page("Plan", vec![Item::Edited { old: "Old", new: "New" }])]);
    let limits = SecurityLimits {
        max_iterations: 20_000,
        ..SecurityLimits::default()
    };
    for content in [DESKTOP, PACKAGE, &synthetic] {
        for len in (0..content.len()).step_by(content.len() / 100) {
            let _ = read_with(&content[..len], &limits);
        }
        let mut damaged = content.to_vec();
        for at in (0..content.len()).step_by(content.len() / 400 + 1) {
            for value in [0, 0xFF, content[at] ^ 0x10] {
                damaged[at] = value;
                let _ = read_with(&damaged, &limits);
            }
            damaged[at] = content[at];
        }
    }
}

#[test]
fn other_files_are_rejected() {
    let mut other_format = DESKTOP.to_vec();
    other_format[48] ^= 1;
    for content in [&[] as &[u8], b"plain text", &DESKTOP[..64], &other_format] {
        assert!(matches!(read(content), Err(OneNoteError::Malformed(_))));
    }
}
