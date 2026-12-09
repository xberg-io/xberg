//! The work repeated page lookups do on one document, and the refusal of an index past the end
//! of a counted tree (#3970).

use super::super::pages::{BULK_PAGE_WALKS, PAGE_OBJECT_SCANS};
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
