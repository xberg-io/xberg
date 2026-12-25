//! The work repeated page lookups do on one document, and the refusal of an index past the end
//! of a counted tree (#3970).

use super::super::pages::{BULK_PAGE_WALKS, LEAF_REF_WALKS, PAGE_OBJECT_SCANS};
use super::super::*;
use super::page_tree_recovery::{every_page_once, grouped_tree, tree_with_orphans};

/// #3970: every lookup on a tree that skips missing kid 77 falls back to the recovered page list,
/// which scans the file's objects once for the document, not once per lookup.
#[test]
fn many_lookups_on_a_damaged_tree_scan_the_objects_once() {
    let doc = tree_with_orphans("<< /Type /Pages /Kids [3 0 R 77 0 R 6 0 R] /Count 3 >>", None, 0);
    PAGE_OBJECT_SCANS.set(0);

    for _ in 0..3 {
        assert_eq!(every_page_once(&doc), [3, 6, 5]);
        assert_eq!(doc.page_index_of_ref(ObjectRef::new(5, 0)).unwrap(), 2);
        assert!(doc.get_page_ref(3).is_err());
    }
    assert_eq!(PAGE_OBJECT_SCANS.get(), 1);
}

/// #3970: an index past the root's `/Count` of a tree whose counts agree is refused as past the
/// end, so the counts stay trusted and a later lookup still descends by them.
#[test]
fn index_past_a_consistent_count_is_refused_without_distrusting_the_counts() {
    let (pdf, leaf_ids) = grouped_tree(&[(40, true), (40, true)]);
    let doc = PdfDocument::from_bytes(pdf).unwrap();

    assert!(doc.get_page_ref(80).is_err());
    assert!(!doc.page_cache.lock_or_recover().counts_untrusted);
    assert_eq!(doc.get_page_ref(70).unwrap(), ObjectRef::new(leaf_ids[1][30], 0));
}

/// #3970: once the bulk walk fills the page cache, the orphan pages it cannot hold and the index
/// past the last page are looked up without walking the tree again in the same generation.
#[test]
fn filled_page_cache_is_not_walked_again_for_the_same_generation() {
    let (pdf, leaf_ids) = grouped_tree(&[(40, true), (10, false), (40, true)]);
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    BULK_PAGE_WALKS.set(0);

    let expected: Vec<ObjectRef> = [&leaf_ids[0], &leaf_ids[2], &leaf_ids[1]]
        .into_iter()
        .flatten()
        .map(|id| ObjectRef::new(*id, 0))
        .collect();
    for _ in 0..2 {
        for (index, page_ref) in expected.iter().enumerate() {
            assert_eq!(
                doc.get_page(index).unwrap(),
                doc.load_object(*page_ref).unwrap(),
                "page {index}"
            );
        }
        assert!(doc.get_page(90).is_err());
    }
    assert!(
        doc.page_cache
            .lock_or_recover()
            .is_populated(doc.page_cache_generation())
    );
    assert_eq!(BULK_PAGE_WALKS.get(), 1);
}

/// Two `Pages` nodes naming one indirect `/Kids` array are not numbered by their `/Count`s: the
/// array is checked under the first node only, and the walks count its pages once.
#[test]
fn a_kids_array_shared_by_two_nodes_is_not_descended_by_counts() {
    const PAGES: u32 = 70;
    let kids: String = (0..PAGES).map(|n| format!("{} 0 R ", n + 6)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [3 0 R 4 0 R] /Count {} >>", 2 * PAGES),
        format!("<< /Type /Pages /Parent 2 0 R /Kids 5 0 R /Count {PAGES} >>"),
        format!("<< /Type /Pages /Parent 2 0 R /Kids 5 0 R /Count {PAGES} >>"),
        format!("[{kids}]"),
    ];
    objects.extend((0..PAGES).map(|_| "<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] >>".to_string()));
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    let size = offsets.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    // Index 70 first: nothing has visited the first node when the lookup meets the second. ~keep
    let doc = PdfDocument::from_bytes(pdf.clone()).unwrap();
    assert!(
        doc.get_page_ref(70).is_err(),
        "the count descent skipped into the shared array"
    );
    assert!(
        doc.get_page(70).is_err(),
        "the count descent skipped into the shared array"
    );

    let doc = PdfDocument::from_bytes(pdf).unwrap();
    assert_eq!(doc.get_page_ref(69).unwrap(), ObjectRef::new(75, 0));
    assert!(doc.get_page_ref(70).is_err(), "the shared array was walked twice");
}

/// A `/Pages` node and its page that only an unlisted object stream holds. The first walk for
/// index 1 reaches one leaf and then recovers them, so what it remembered no longer holds.
#[test]
fn a_remembered_page_walk_does_not_outlive_object_recovery() {
    let page = |contents: u32| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents {contents} 0 R \
             /Resources << /Font << /F1 9 0 R >> >> >>"
        )
    };
    let stream = |text: &str| {
        let data = format!("BT /F1 12 Tf 20 50 Td ({text}) Tj ET");
        format!("<< /Length {} >>\nstream\n{data}\nendstream", data.len())
    };
    let node = "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R] /Count 1 >>";
    let head = format!("3 0 5 {} ", node.len() + 1);
    let members = format!("{head}{node} {}", page(8));
    // The xref does not list objects 3 and 5. ~keep
    let objects = [
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string()),
        (4, page(6)),
        (6, stream("bravo page B")),
        (
            7,
            format!(
                "<< /Type /ObjStm /N 2 /First {} /Length {} >>\nstream\n{members}\nendstream",
                head.len(),
                members.len()
            ),
        ),
        (8, stream("papa page P")),
        (9, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string()),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut entries = "0 1\n0000000000 65535 f \n".to_string();
    for (number, body) in objects {
        entries.push_str(&format!("{number} 1\n{:010} 00000 n \n", pdf.len()));
        pdf.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n{entries}trailer\n<< /Size 10 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    let doc = PdfDocument::from_bytes(pdf).unwrap();

    let _ = doc.get_page_viewports(1);

    assert_eq!(doc.extract_text(0).unwrap().trim(), "papa page P");
    assert_eq!(doc.extract_text(1).unwrap().trim(), "bravo page B");
}

/// Every link destination resolves its page reference; the tree is walked once for all of them.
#[test]
fn many_reference_lookups_walk_the_page_tree_once() {
    let (pdf, leaf_ids) = grouped_tree(&[(40, true), (40, true)]);
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    LEAF_REF_WALKS.set(0);

    let ids = leaf_ids.iter().flatten();
    for (index, id) in ids.enumerate() {
        assert_eq!(doc.page_index_of_ref(ObjectRef::new(*id, 0)).unwrap(), index);
    }
    assert!(doc.page_index_of_ref(ObjectRef::new(1, 0)).is_err());
    assert_eq!(LEAF_REF_WALKS.get(), 1);
}
