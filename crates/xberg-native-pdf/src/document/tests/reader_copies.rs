//! The outline, structure-tree, form, optional-content, article-thread and page-tree readers share the
//! cached catalog and objects instead of deep-copying them on each read (#3840).

use crate::document::PdfDocument;
use crate::extractors::forms::FormExtractor;
use crate::object::{Object, ObjectRef};
use crate::optional_content::{annotation_is_excluded, check_ocg_excluded, compute_default_off_ocgs};
use crate::outline::Destination;

fn build(objects: &[&str]) -> PdfDocument {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    let size = offsets.len() + 1;
    bytes.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    PdfDocument::from_bytes(bytes).expect("valid synthetic PDF")
}

const OBJECT_COUNT: u32 = 43;

/// One page whose catalog reaches every reader's data through indirect objects.
fn indirect_everything() -> PdfDocument {
    build(&[
        // 1
        "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R /Names 10 0 R /OCProperties 14 0 R \
         /StructTreeRoot 19 0 R /MarkInfo 27 0 R /AcroForm 28 0 R /Threads 40 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Annots 39 0 R >>",
        // 4: outline
        "<< /Type /Outlines /First 5 0 R >>",
        "<< /Title 6 0 R /A 7 0 R /Next 8 0 R /First 8 0 R >>",
        "(Chapter)",
        "<< /S /GoTo /D (chap) >>",
        "<< /Title (Direct) /Dest 9 0 R >>",
        "[3 0 R /Fit]",
        // 10: name tree
        "<< /Dests 11 0 R >>",
        "<< /Kids [12 0 R] >>",
        "<< /Limits [(a) (z)] /Names 13 0 R >>",
        "[(chap) 9 0 R]",
        // 14: optional content
        "<< /OCGs 15 0 R /D 16 0 R >>",
        "[17 0 R 18 0 R]",
        "<< /OFF [17 0 R] >>",
        "<< /Type /OCG /Name (Hidden) >>",
        "<< /Type /OCG /Name (Shown) >>",
        // 19: structure tree
        "<< /Type /StructTreeRoot /RoleMap 20 0 R /K 21 0 R >>",
        "<< /Heading /H1 >>",
        "[22 0 R]",
        "<< /Type /StructElem /S /Heading /Pg 3 0 R /ActualText 23 0 R /K 24 0 R >>",
        "(Title)",
        "[25 0 R]",
        "<< /Type /StructElem /S /Span /Pg 3 0 R /K << /Type /MCR /Pg 3 0 R /Stm 26 0 R /MCID 0 >> >>",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Length 0 >>\nstream\n\nendstream",
        "<< /Marked true >>",
        // 28: form
        "<< /Fields 29 0 R >>",
        "[30 0 R]",
        "<< /T 31 0 R /FT /Ch /Kids 32 0 R /Opt 34 0 R /V (a) >>",
        "(choice)",
        "[33 0 R]",
        "<< /Type /Annot /Subtype /Widget /Parent 30 0 R /Rect 35 0 R /MK 36 0 R /BS 37 0 R /TU 38 0 R >>",
        "[[(a) (Apple)] [(b) (Banana)]]",
        "[1 1 9 9]",
        "<< /CA (x) >>",
        "<< /W 1 >>",
        "(tip)",
        "[33 0 R]",
        // 40: article threads
        "[41 0 R]",
        "<< /F 42 0 R /I 43 0 R >>",
        "<< /P 3 0 R /R [0 0 10 10] /N 42 0 R >>",
        "<< /Title (Thread) >>",
    ])
}

/// Cached objects copied by `read`, as `(total copies, object numbers)`. Every object is cached
/// first: a first load is not counted, so a cold cache would hide the copy made of it.
fn copies(doc: &PdfDocument, read: impl FnOnce()) -> (usize, Vec<u32>) {
    for number in 1..=OBJECT_COUNT {
        doc.load_object_shared(ObjectRef::new(number, 0)).expect("object");
    }
    doc.take_cached_object_clone_ids();
    let before = doc.cached_object_clone_count();
    read();
    (
        doc.cached_object_clone_count() - before,
        doc.take_cached_object_clone_ids(),
    )
}

#[test]
fn should_copy_no_cached_object_when_reading_the_outline() {
    let doc = indirect_everything();

    let copied = copies(&doc, || {
        let outline = doc.get_outline().expect("outline").expect("items");
        assert_eq!(outline[0].title, "Chapter");
        assert!(matches!(outline[0].dest, Some(Destination::PageIndex(0))));
        assert!(matches!(outline[0].children[0].dest, Some(Destination::PageIndex(0))));
        assert_eq!(doc.resolve_named_destination("chap").expect("lookup"), Some(0));
    });

    assert_eq!(copied, (0, Vec::new()));
}

#[test]
fn should_copy_no_cached_object_when_reading_optional_content() {
    let doc = indirect_everything();
    let properties = std::collections::HashMap::from([
        ("Type".to_string(), Object::Name("OCMD".to_string())),
        (
            "VE".to_string(),
            Object::Array(vec![
                Object::Name("Not".to_string()),
                Object::Reference(ObjectRef::new(17, 0)),
            ]),
        ),
    ]);
    let members = std::collections::HashMap::from([
        ("Type".to_string(), Object::Name("OCMD".to_string())),
        ("OCGs".to_string(), Object::Reference(ObjectRef::new(17, 0))),
    ]);
    let annotation = Object::Reference(ObjectRef::new(17, 0));

    let copied = copies(&doc, || {
        let off = compute_default_off_ocgs(&doc);
        assert_eq!(off.iter().collect::<Vec<_>>(), ["Hidden"]);
        assert!(!check_ocg_excluded(&properties, &doc, &off));
        assert!(check_ocg_excluded(&members, &doc, &off));
        assert!(annotation_is_excluded(&annotation, &doc, &off));
    });

    assert_eq!(copied, (0, Vec::new()));
}

#[test]
fn should_copy_no_cached_object_when_reading_the_structure_tree() {
    let doc = indirect_everything();

    let copied = copies(&doc, || {
        let tree = crate::structure::parse_structure_tree(&doc)
            .expect("parse")
            .expect("tagged");
        assert_eq!(tree.root_elements.len(), 1);
        assert_eq!(tree.root_elements[0].actual_text.as_deref(), Some("Title"));
        assert_eq!(tree.root_elements[0].children.len(), 1);
        assert!(doc.mark_info().expect("mark info").marked);
        assert_eq!(crate::structure::parse_article_threads(&doc)[0].beads.len(), 1);
    });

    assert_eq!(copied, (0, Vec::new()));
}

#[test]
fn should_copy_no_cached_object_when_reading_form_fields() {
    let doc = indirect_everything();

    let copied = copies(&doc, || {
        let fields = FormExtractor::extract_fields(&doc).expect("fields");
        let choice = fields.iter().find(|field| field.name == "choice").expect("choice");
        assert!(matches!(&choice.value, crate::extractors::forms::FieldValue::Text(value) if value == "Apple"));
        let widget = fields.iter().find(|field| field.bounds.is_some()).expect("widget");
        assert_eq!(widget.tooltip.as_deref(), Some("tip"));
        assert!(
            !FormExtractor::extract_visible_page_fields(&doc)
                .expect("visible")
                .is_empty()
        );
    });

    assert_eq!(copied, (0, Vec::new()));
}

#[test]
fn should_copy_no_cached_object_when_walking_the_page_tree() {
    let doc = indirect_everything();

    let copied = copies(&doc, || {
        assert_eq!(doc.all_page_refs().expect("page refs"), [ObjectRef::new(3, 0)]);
    });

    assert_eq!(copied, (0, Vec::new()));
}
