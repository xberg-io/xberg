//! A `Do` looks its XObject up without copying the resource dictionary that names it or the cached
//! XObject (#3910). A copy per paint of an N-entry `/XObject` dictionary made a page that paints N
//! XObjects cost N² to render.

use std::sync::Arc;

use super::PageRenderer;
use crate::document::PdfDocument;
use crate::object::{Object, ObjectRef};
use crate::rendering::RenderOptions;

/// Forms the page's `/XObject` dictionary names.
const FORMS: usize = 16;
/// Paints of the shorter page; the longer page paints twice as many.
const PAINTS: usize = 64;

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut object = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    object.extend_from_slice(data);
    object.extend_from_slice(b"\nendstream");
    object
}

/// Where the forms find the names they are painted under.
#[derive(Clone, Copy)]
enum Scope {
    /// Object 5 is the page's `/XObject` dictionary; the forms have no `/Resources` and inherit
    /// the page's.
    Inherited,
    /// Object 5 is a `/Resources` dictionary holding the `/XObject` names; the page and every form
    /// point at it.
    Shared,
}

/// One page that names forms `/X0`..`/X{FORMS-1}`, objects 6 onward, each holding `form`, through
/// object 5 as `scope` says. The page paints `paints` forms, cycling through the names.
fn document(paints: usize, form: &[u8], scope: Scope) -> PdfDocument {
    let content: String = (0..paints).map(|i| format!("/X{} Do\n", i % FORMS)).collect();
    let names: String = (0..FORMS).map(|i| format!("/X{i} {} 0 R ", 6 + i)).collect();
    let (page_resources, object_5, form_dict) = match scope {
        Scope::Inherited => ("<< /XObject 5 0 R >>", format!("<< {names}>>"), ""),
        Scope::Shared => ("5 0 R", format!("<< /XObject << {names}>> >>"), " /Resources 5 0 R"),
    };
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources {page_resources} /Contents 4 0 R >>")
            .into_bytes(),
        stream("", content.as_bytes()),
        object_5.into_bytes(),
    ];
    let form_dict = format!("/Type /XObject /Subtype /Form /BBox [0 0 100 100]{form_dict}");
    objects.extend((0..FORMS).map(|_| stream(&form_dict, form)));
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    PdfDocument::from_bytes(bytes).expect("valid synthetic PDF")
}

/// Cached objects the render of page 0 deep-copied. The counter sees copies of indirect objects
/// only; a direct dictionary is borrowed in place, which no counter can observe.
fn render_copies(doc: &PdfDocument) -> usize {
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let before = doc.cached_object_clone_count();
    renderer.render_page(doc, 0).expect("render succeeds");
    doc.cached_object_clone_count() - before
}

/// Asserts that painting twice as many forms deep-copies no more cached objects. The two pages name
/// the same dictionaries and forms, so a render's fixed work copies the same objects on both; only
/// per-paint copies differ.
fn assert_paints_copy_nothing(scope: Scope) {
    let short = render_copies(&document(PAINTS, b"q Q", scope));
    let long = render_copies(&document(2 * PAINTS, b"q Q", scope));

    assert_eq!(
        long, short,
        "a render deep-copied {short} cached objects for {PAINTS} paints and {long} for twice as many"
    );
}

/// Before #3910 each `Do` copied the `/XObject` dictionary three times and the form twice.
#[test]
fn painting_a_form_copies_neither_the_xobject_dictionary_nor_the_form() {
    assert_paints_copy_nothing(Scope::Inherited);
}

/// Before #3910 each `Do` of a form with `/Resources 5 0 R` copied that dictionary twice.
#[test]
fn painting_forms_that_share_resources_copies_neither_the_resources_nor_the_form() {
    assert_paints_copy_nothing(Scope::Shared);
}

#[test]
fn named_xobject_shares_the_cached_dictionary_and_form() {
    let doc = document(1, b"q Q", Scope::Inherited);
    let resources = Object::Dictionary(
        [("XObject".to_string(), Object::Reference(ObjectRef::new(5, 0)))]
            .into_iter()
            .collect(),
    );
    let lookup = |name: &str| PageRenderer::named_xobject(name, &resources, &doc).expect("readable resources");

    let (form, reference) = lookup("X3").expect("X3 is named");
    assert_eq!(reference, Some(ObjectRef::new(9, 0)));
    assert_eq!(
        form.as_dict()
            .and_then(|dict| dict.get("Subtype"))
            .and_then(Object::as_name),
        Some("Form")
    );
    assert!(lookup("Missing").is_none());
    let (again, _) = lookup("X3").expect("X3 is named");
    assert!(Arc::ptr_eq(&form, &again), "two lookups must share one cached form");

    let lookup_all = || {
        for index in 0..FORMS {
            assert!(lookup(&format!("X{index}")).is_some());
        }
    };
    lookup_all();
    let copies_before = doc.cached_object_clone_count();
    lookup_all();
    assert_eq!(
        doc.cached_object_clone_count(),
        copies_before,
        "warm lookups must share the cached /XObject dictionary and forms"
    );
}

#[test]
fn forms_still_paint_through_the_shared_lookup() {
    let doc = document(FORMS, b"0 0 1 rg 10 10 80 80 re f", Scope::Shared);
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
    let image = renderer.render_page(&doc, 0).expect("render succeeds");
    let centre = (50 * image.width as usize + 50) * 4;

    assert_eq!(&image.data[centre..centre + 4], &[0, 0, 255, 255]);
    assert_eq!(
        renderer.paint_operator_calls,
        FORMS * 2,
        "each Do and each fill painted"
    );
}
