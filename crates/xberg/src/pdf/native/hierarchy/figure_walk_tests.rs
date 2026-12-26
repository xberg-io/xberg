use super::{FigurePages, FigureWalk, NativeDocument, extract_figure_alt_text_by_page, walk_struct_kids};
use std::collections::HashMap;
use xberg_native_pdf::object::{Object, ObjectRef};

/// A one-page PDF whose structure tree is `elements`, numbered from object 5; the root's `/K` is
/// object 5.
fn struct_tree_pdf(elements: &[String]) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 4 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>".to_string(),
        "<< /Type /StructTreeRoot /K 5 0 R >>".to_string(),
    ];
    objects.extend_from_slice(elements);

    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    let size = objects.len() + 1;
    bytes.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

fn figure(level: usize, kids: &str) -> String {
    format!("<< /S /Figure /Pg 3 0 R /Alt (level {level}) {kids} >>")
}

/// Levels 0 to 40, each listing the next one twice.
fn doubled_chain() -> Vec<String> {
    (0..=40)
        .map(|level| {
            let next = 6 + level;
            let kids = if level < 40 {
                format!("/K [{next} 0 R {next} 0 R]")
            } else {
                String::new()
            };
            figure(level, &kids)
        })
        .collect()
}

fn alt_text(elements: &[String]) -> (HashMap<u32, Vec<Option<String>>>, bool) {
    let mut doc = NativeDocument::open_bytes(&struct_tree_pdf(elements)).expect("open fixture");
    extract_figure_alt_text_by_page(&mut doc, 1, false)
}

#[test]
fn an_element_listed_twice_at_every_level_is_read_once() {
    let (by_page, truncated) = alt_text(&doubled_chain());

    let expected: Vec<Option<String>> = (0..=40).map(|level| Some(format!("level {level}"))).collect();
    assert_eq!(by_page, HashMap::from([(0, expected)]));
    assert!(!truncated);
}

#[test]
fn a_self_referencing_element_yields_one_entry() {
    let (by_page, truncated) = alt_text(&[figure(0, "/K [5 0 R]")]);

    assert_eq!(by_page, HashMap::from([(0, vec![Some("level 0".to_string())])]));
    assert!(!truncated);
}

#[test]
fn a_spent_budget_stops_the_walk_and_is_reported() {
    let doc = NativeDocument::open_bytes(&struct_tree_pdf(&doubled_chain())).expect("open fixture");
    let page = ObjectRef { id: 3, generation: 0 };
    let pages = FigurePages {
        visible: HashMap::from([(page, 0)]),
        page_limited: false,
    };
    let root = Object::Reference(ObjectRef { id: 5, generation: 0 });
    let mut by_page = HashMap::new();
    let mut walk = FigureWalk::new(2);

    walk_struct_kids(&doc, &root, &pages, None, &mut by_page, &mut walk, 0);

    let expected = vec![Some("level 0".to_string()), Some("level 1".to_string())];
    assert_eq!(by_page, HashMap::from([(0, expected)]));
    assert!(walk.truncated);
}
