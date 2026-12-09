//! A damaged page tree read by every caller of one extraction: each distinct recovery warning is
//! logged once per document (#3947), and a page recovered by scanning resolves for rendering when
//! `/Kids` names a missing object or loops (#3948).

use super::super::pages::PAGE_TREE_REPORT_CAP;
use super::super::*;
use std::collections::{BTreeMap, HashMap};

const WORDS: [&str; 3] = [
    "alpha bravo charlie delta",
    "echo foxtrot golf hotel",
    "india juliet kilo lima",
];
const PAGE_OBJECTS: [(u32, u32); 3] = [(3, 4), (5, 7), (6, 8)];

/// Pages 3 5 6 (parent 2) with contents 4 7 8, font 9, and catalog 1 naming Pages node 2.
fn page_objects(page_count: usize) -> BTreeMap<u32, Vec<u8>> {
    let mut objects: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    for (index, (page, contents)) in PAGE_OBJECTS.iter().take(page_count).enumerate() {
        let stream = format!("BT /F1 18 Tf 72 700 Td ({}) Tj ET", WORDS[index]);
        objects.insert(
            *page,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {contents} 0 R \
                 /Resources << /Font << /F1 9 0 R >> >> >>"
            )
            .into_bytes(),
        );
        objects.insert(
            *contents,
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()).into_bytes(),
        );
    }
    objects.insert(9, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    objects.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects
}

/// Writes `objects`; `cut` is written without `endobj`, and `free` objects are in the body but
/// marked free in the xref.
fn build_pdf(objects: &BTreeMap<u32, Vec<u8>>, cut: Option<u32>, free: &[u32]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = HashMap::new();
    for (number, body) in objects {
        if !free.contains(number) {
            offsets.insert(*number, out.len());
        }
        out.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(if cut == Some(*number) { b"\n" } else { b"\nendobj\n" });
    }
    let xref_at = out.len();
    let size = objects.keys().max().unwrap() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for number in 1..size {
        match offsets.get(&number) {
            Some(offset) => out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes()),
            None => out.extend_from_slice(b"0000000000 65535 f \n"),
        }
    }
    out.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    out
}

/// The generator's layout: `pages` is Pages node 2, written without `endobj` when `raw_pages_node`.
fn page_tree_pdf(page_count: usize, pages: &str, raw_pages_node: bool) -> Vec<u8> {
    let mut objects = page_objects(page_count);
    objects.insert(2, pages.as_bytes().to_vec());
    build_pdf(&objects, raw_pages_node.then_some(2), &[])
}

/// The generator's damaged cases: name, page count, and the PDF.
fn damaged_cases() -> Vec<(&'static str, usize, Vec<u8>)> {
    vec![
        (
            "cut1_unclosed",
            1,
            page_tree_pdf(1, "<< /Type /Pages /Kids [3 0 R] /Count 1", true),
        ),
        (
            "cut3_unclosed",
            3,
            page_tree_pdf(3, "<< /Type /Pages /Kids [6 0 R 5 0 R 3 0 R] /Count 3", true),
        ),
        (
            "kids_missing",
            1,
            page_tree_pdf(1, "<< /Type /Pages /Kids [77 0 R] /Count 1 >>", false),
        ),
        (
            "kids_loop",
            1,
            page_tree_pdf(1, "<< /Type /Pages /Kids [2 0 R] /Count 1 >>", false),
        ),
    ]
}

/// Every page lookup one extraction makes: the count, each page and its reference, the
/// annotations the renderer reads, and a probe past the last page; each repeated.
fn read_like_an_extraction(doc: &PdfDocument) -> usize {
    let count = doc.page_count().unwrap();
    for _ in 0..3 {
        for index in 0..count {
            doc.get_page(index).unwrap();
            doc.get_page_ref(index).unwrap();
            doc.get_annotations(index).unwrap();
            doc.get_page_media_box(index).unwrap();
        }
        assert!(doc.get_page(count).is_err());
        assert!(doc.get_page_ref(count).is_err());
        assert_eq!(doc.page_count().unwrap(), count);
    }
    count
}

#[test]
fn damaged_page_tree_logs_each_distinct_warning_once_per_document() {
    for (name, pages, pdf) in damaged_cases() {
        let doc = PdfDocument::from_bytes(pdf).unwrap();
        let (count, events) = super::common::capture_events(|| read_like_an_extraction(&doc));
        assert_eq!(count, pages, "{name}: page count");

        let mut warnings: BTreeMap<String, usize> = BTreeMap::new();
        for event in events.iter().filter(|event| event.level <= tracing::Level::WARN) {
            *warnings
                .entry(format!("{} {:?}", event.target, event.fields))
                .or_default() += 1;
        }
        assert!(!warnings.is_empty(), "{name}: the damaged tree must be reported");
        let repeated: Vec<_> = warnings.iter().filter(|(_, times)| **times > 1).collect();
        assert!(
            repeated.is_empty(),
            "{name}: warnings logged more than once: {repeated:#?}"
        );
    }
}

#[test]
fn page_recovered_from_missing_or_looping_kids_resolves_for_rendering() {
    for (name, pdf) in [
        (
            "kids_missing",
            page_tree_pdf(1, "<< /Type /Pages /Kids [77 0 R] /Count 1 >>", false),
        ),
        (
            "kids_loop",
            page_tree_pdf(1, "<< /Type /Pages /Kids [2 0 R] /Count 1 >>", false),
        ),
    ] {
        let doc = PdfDocument::from_bytes(pdf).unwrap();
        assert_eq!(doc.page_count().unwrap(), 1, "{name}");
        assert_eq!(doc.get_page_ref(0).unwrap(), ObjectRef::new(3, 0), "{name}");
        assert!(doc.get_page_ref(1).is_err(), "{name}: no second page");

        let options = crate::rendering::RenderOptions {
            dpi: 36,
            ..Default::default()
        };
        let image = crate::rendering::render_page(&doc, 0, &options)
            .unwrap_or_else(|error| panic!("{name}: the recovered page must render: {error}"));
        assert_eq!((image.width, image.height), (306, 396), "{name}");
    }
}

#[test]
fn intact_page_tree_still_resolves_pages_in_tree_order() {
    let pdf = page_tree_pdf(3, "<< /Type /Pages /Kids [6 0 R 5 0 R 3 0 R] /Count 3 >>", false);
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    let (refs, events) = super::common::capture_events(|| {
        (0..doc.page_count().unwrap())
            .map(|index| doc.get_page_ref(index).unwrap().id)
            .collect::<Vec<_>>()
    });
    assert_eq!(refs, [6, 5, 3]);
    assert!(
        !events.iter().any(|event| event.level <= tracing::Level::WARN),
        "an intact tree logs no warning: {events:#?}"
    );
}

fn warnings(events: &[super::common::CapturedEvent]) -> Vec<&super::common::CapturedEvent> {
    events
        .iter()
        .filter(|event| event.level <= tracing::Level::WARN)
        .collect()
}

/// Review of #3953: Pages node 10 holds pages 5 and 3 under root `/Kids [6 0 R 10 0 R]`.
fn tree_with_subtree(node_10: Option<&[u8]>) -> Vec<u8> {
    let mut objects = page_objects(3);
    objects.insert(2, b"<< /Type /Pages /Kids [6 0 R 10 0 R] /Count 3 >>".to_vec());
    if let Some(node_10) = node_10 {
        objects.insert(10, node_10.to_vec());
    }
    build_pdf(&objects, None, &[10])
}

/// Every page reference and page, which must agree and name each page once.
fn page_refs_agreeing_with_pages(doc: &PdfDocument) -> Vec<u32> {
    assert_eq!(doc.page_count().unwrap(), 3);
    let refs: Vec<u32> = (0..3).map(|index| doc.get_page_ref(index).unwrap().id).collect();
    for (index, id) in refs.iter().enumerate() {
        assert_eq!(
            *doc.get_page_shared(index).unwrap(),
            doc.load_object(ObjectRef::new(*id, 0)).unwrap(),
            "get_page and get_page_ref must agree on page {index}"
        );
    }
    assert!(doc.get_page_ref(3).is_err());
    assert!(doc.get_page(3).is_err());
    refs
}

/// Review of #3953: node 10 is marked free in the xref but still in the body, and is read from
/// there, so the tree order survives.
#[test]
fn subtree_missing_from_the_xref_keeps_tree_order() {
    let pdf = tree_with_subtree(Some(b"<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 3 0 R] /Count 2 >>"));
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    assert_eq!(page_refs_agreeing_with_pages(&doc), [6, 5, 3]);
}

/// Review of #3953: node 10 does not exist, so the walk skips it. The pages it held follow the
/// page the tree still reaches, in object order, each once, instead of indexing the scan by tree
/// position (which returned 6, 5, 6).
#[test]
fn skipped_subtree_recovers_every_page_once_after_the_reachable_ones() {
    let doc = PdfDocument::from_bytes(tree_with_subtree(None)).unwrap();
    assert_eq!(page_refs_agreeing_with_pages(&doc), [6, 3, 5]);
}

/// Review of #3953: past the last page of an intact tree is an error, not a page object the tree
/// does not hold, and it is not reported as a damaged tree.
#[test]
fn intact_tree_with_an_orphan_page_fails_past_its_last_page_without_a_warning() {
    let mut objects = page_objects(3);
    objects.insert(2, b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_vec());
    let doc = PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap();

    let ((count, refs, past_ref, past_page), events) = super::common::capture_events(|| {
        let count = doc.page_count().unwrap();
        let refs: Vec<u32> = (0..count).map(|index| doc.get_page_ref(index).unwrap().id).collect();
        (count, refs, doc.get_page_ref(count), doc.get_page(count))
    });
    assert_eq!(count, 2);
    assert_eq!(refs, [3, 5]);
    assert!(past_ref.is_err(), "the orphan page 6 is not page 2: {past_ref:?}");
    assert!(past_page.is_err(), "the orphan page 6 is not page 2");
    assert!(
        warnings(&events).is_empty(),
        "an intact tree logs no warning: {events:#?}"
    );
}

/// Review of #3953: a catalog without `/Pages` is a page-tree error, a broken trailer is not.
#[test]
fn page_count_classifies_page_tree_errors_apart_from_trailer_errors() {
    let mut objects = page_objects(1);
    objects.insert(1, b"<< /Type /Catalog >>".to_vec());
    let no_pages = PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap();
    assert!(matches!(no_pages.page_count(), Err(Error::InvalidPageTree(_))));

    let mut objects = page_objects(1);
    objects.insert(1, b"<< /Type /Catalog /Pages 42 >>".to_vec());
    let pages_int = PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap();
    assert!(matches!(pages_int.page_count(), Err(Error::InvalidPageTree(_))));

    let mut pdf = page_tree_pdf(1, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>", false);
    let root = pdf.windows(11).rposition(|window| window == b"/Root 1 0 R").unwrap();
    pdf.splice(root..root + 11, b"/Root (1)  ".iter().copied());
    let bad_root = PdfDocument::from_bytes(pdf).unwrap();
    let error = bad_root.page_count().unwrap_err();
    assert!(
        matches!(error, Error::InvalidPdf(_)),
        "a broken trailer is not a page-tree error: {error:?}"
    );
}

/// Review of #3953: the per-document record of reported page-tree warnings is bounded.
#[test]
fn page_tree_reports_stop_after_the_cap_with_one_notice() {
    let doc = PdfDocument::from_bytes(page_tree_pdf(1, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>", false)).unwrap();
    let (logged, events) = super::common::capture_events(|| {
        (0..PAGE_TREE_REPORT_CAP + 10)
            .filter(|index| doc.first_page_tree_report(format!("report {index}")))
            .count()
    });
    assert_eq!(logged, PAGE_TREE_REPORT_CAP);
    let notices = warnings(&events);
    assert_eq!(
        notices.len(),
        1,
        "one notice that further reports are suppressed: {notices:#?}"
    );
    assert_eq!(doc.page_tree_reports.lock_or_recover().len(), PAGE_TREE_REPORT_CAP + 1);
}

/// Review of #3953: authentication drops every page the tree yielded before it, the recovered
/// page list and the reported warnings, since the tree may decrypt to something else.
#[test]
fn authentication_clears_the_page_tree_caches() {
    let doc = PdfDocument::open("tests/fixtures/encrypted_needs_password.pdf").expect("open should succeed");
    doc.page_cache.lock_or_recover().insert(0, Arc::new(Object::Null));
    let generation = doc.page_cache_generation();
    doc.page_cache.lock_or_recover().populated = Some(generation);
    *doc.recovered_page_refs.lock_or_recover() = Some(Arc::new(vec![ObjectRef::new(1, 0)]));
    assert!(doc.first_page_tree_report("before authentication".to_string()));

    assert!(doc.authenticate(b"secret").expect("authenticate"));

    assert!(doc.page_cache.lock_or_recover().is_empty());
    assert!(
        !doc.page_cache
            .lock_or_recover()
            .is_populated(doc.page_cache_generation())
    );
    assert!(doc.recovered_page_refs.lock_or_recover().is_none());
    assert!(doc.page_tree_reports.lock_or_recover().is_empty());
    assert_ne!(*doc.get_page_shared(0).unwrap(), Object::Null);
}

/// Review of #3953: pages 3 and 5 under Pages node 10, page 6 after it, root `/Count 3`; `node_10`
/// is node 10's body and `root_kids` the root's `/Kids`.
fn tree_with_node_10(root_kids: &str, node_10: &str) -> PdfDocument {
    let mut objects = page_objects(3);
    objects.insert(
        2,
        format!("<< /Type /Pages /Kids [{root_kids}] /Count 3 >>").into_bytes(),
    );
    objects.insert(10, node_10.as_bytes().to_vec());
    PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap()
}

/// Every index resolves, `get_page` and `get_page_ref` agree on it, and no page appears twice.
pub(super) fn every_page_once(doc: &PdfDocument) -> Vec<u32> {
    let count = doc.page_count().unwrap();
    let refs: Vec<u32> = (0..count)
        .map(|index| {
            let page_ref = doc.get_page_ref(index).unwrap();
            assert_eq!(
                *doc.get_page_shared(index).unwrap(),
                doc.load_object(page_ref).unwrap(),
                "get_page and get_page_ref must agree on page {index}"
            );
            page_ref.id
        })
        .collect();
    let mut unique = refs.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), refs.len(), "a page appears twice: {refs:?}");
    refs
}

/// Review of #3953: an intermediate `/Count` that understates its subtree must not renumber the
/// pages for `get_page` alone: every walk numbers the leaves the tree holds.
#[test]
fn understated_intermediate_count_numbers_pages_the_same_for_every_lookup() {
    let doc = tree_with_node_10(
        "10 0 R 6 0 R",
        "<< /Type /Pages /Parent 2 0 R /Kids [3 0 R 5 0 R] /Count 1 >>",
    );
    assert_eq!(every_page_once(&doc), [3, 5, 6]);
    assert!(doc.get_page(3).is_err());
}

/// The same understated `/Count` with a missing kid beside the pages: recovery keeps every page once.
#[test]
fn understated_intermediate_count_with_a_missing_kid_keeps_every_page_once() {
    let doc = tree_with_node_10(
        "10 0 R 6 0 R",
        "<< /Type /Pages /Parent 2 0 R /Kids [3 0 R 77 0 R 5 0 R] /Count 1 >>",
    );
    assert_eq!(every_page_once(&doc), [3, 5, 6]);
}

/// Review of #3953: a `/Kids` entry that is not a reference is skipped like a missing kid, not
/// taken as the end of its node.
#[test]
fn non_reference_kid_is_skipped_by_every_lookup() {
    let doc = tree_with_node_10(
        "10 0 R 6 0 R",
        "<< /Type /Pages /Parent 2 0 R /Kids [3 0 R 5 5 0 R] /Count 2 >>",
    );
    assert_eq!(every_page_once(&doc), [3, 5, 6]);
}

/// Review of #3953: a page reached only by recovery still inherits `/MediaBox` and `/Resources`
/// from its `/Parent`, so its size and text survive. Node 10 under the root does not exist.
#[test]
fn recovered_page_inherits_media_box_and_resources_from_its_parent() {
    let stream = "BT /F1 18 Tf 72 300 Td (alpha bravo charlie delta) Tj ET";
    let mut objects: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    objects.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.insert(
        2,
        b"<< /Type /Pages /Kids [10 0 R] /Count 1 /MediaBox [0 0 300 400] \
          /Resources << /Font << /F1 9 0 R >> >> >>"
            .to_vec(),
    );
    objects.insert(3, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec());
    objects.insert(
        4,
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()).into_bytes(),
    );
    objects.insert(9, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    let doc = PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap();

    assert_eq!(doc.page_count().unwrap(), 1);
    assert_eq!(doc.get_page_ref(0).unwrap(), ObjectRef::new(3, 0));
    assert_eq!(doc.get_page_media_box(0).unwrap(), (0.0, 0.0, 300.0, 400.0));
    let text = doc.extract_text(0).unwrap();
    assert!(text.contains("alpha bravo charlie delta"), "{text:?}");
}

/// Review of #3953: a page read before `authenticate` that stores after it is dropped, not cached.
#[test]
fn page_read_before_authentication_is_not_cached_after_it() {
    let doc = PdfDocument::open("tests/fixtures/encrypted_needs_password.pdf").expect("open should succeed");
    let generation = doc.page_cache_generation();
    assert!(doc.authenticate(b"secret").expect("authenticate"));

    doc.cache_page(0, Arc::new(Object::Null), generation);
    assert!(doc.page_cache.lock_or_recover().is_empty());

    doc.cache_page(0, Arc::new(Object::Null), doc.page_cache_generation());
    assert_eq!(doc.page_cache.lock_or_recover().len(), 1);
}

/// Root 2 over one Pages node per group, each holding `leaves` pages with their own `/MediaBox`.
/// A group whose node is not `present` is absent from the file, so its pages are orphans the tree
/// cannot reach. Returns the PDF and every group's leaf ids in order.
pub(super) fn grouped_tree(groups: &[(usize, bool)]) -> (Vec<u8>, Vec<Vec<u32>>) {
    let mut objects: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    objects.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let mut next = 10u32;
    let mut root_kids = Vec::new();
    let mut leaf_ids = Vec::new();
    for (leaves, present) in groups {
        let node = next;
        next += 1;
        let ids: Vec<u32> = (0..*leaves as u32).map(|offset| next + offset).collect();
        next += *leaves as u32;
        for id in &ids {
            objects.insert(
                *id,
                format!("<< /Type /Page /Parent {node} 0 R /MediaBox [0 0 612 792] >>").into_bytes(),
            );
        }
        if *present {
            let kids: Vec<String> = ids.iter().map(|id| format!("{id} 0 R")).collect();
            objects.insert(
                node,
                format!(
                    "<< /Type /Pages /Parent 2 0 R /Kids [{}] /Count {leaves} >>",
                    kids.join(" ")
                )
                .into_bytes(),
            );
        }
        root_kids.push(format!("{node} 0 R"));
        leaf_ids.push(ids);
    }
    let total: usize = groups.iter().map(|(leaves, _)| leaves).sum();
    objects.insert(
        2,
        format!("<< /Type /Pages /Kids [{}] /Count {total} >>", root_kids.join(" ")).into_bytes(),
    );
    (build_pdf(&objects, None, &[]), leaf_ids)
}

/// Review of #3953: one page far into a large tree whose `/Count`s each match their kids is
/// reached by descending through the counts, loading only the nodes on its path and their kids.
#[test]
fn reading_a_high_page_of_a_consistent_tree_descends_by_its_counts() {
    let groups = [(100, true); 10];
    let (pdf, leaf_ids) = grouped_tree(&groups);
    let doc = PdfDocument::from_bytes(pdf).unwrap();

    let page = doc.get_page(950).unwrap();
    assert_eq!(page, doc.load_object(ObjectRef::new(leaf_ids[9][50], 0)).unwrap());
    assert_eq!(doc.get_page_ref(950).unwrap(), ObjectRef::new(leaf_ids[9][50], 0));
    assert_eq!(doc.page_cache.lock_or_recover().len(), 1, "no bulk walk for one read");
    assert!(
        doc.object_cache.lock_or_recover().len() < 200,
        "only the path and its kids are loaded, not all 1000 leaves"
    );
    assert!(doc.get_page(1000).is_err());
    assert!(doc.get_page_ref(1000).is_err());
}

/// Review of #3953: when a `/Count` on the path disagrees with its kids, one page far into the
/// tree is found by the bulk walk, once, instead of walking every leaf before it on each read.
#[test]
fn reading_a_high_page_of_a_miscounted_tree_fills_the_page_cache_in_one_walk() {
    let (mut pdf, leaf_ids) = grouped_tree(&[(100, true), (100, true), (100, true)]);
    let first = pdf.windows(13).position(|window| window == b"/Count 100 >>").unwrap();
    pdf.splice(first..first + 13, b"/Count 099 >>".iter().copied());
    let doc = PdfDocument::from_bytes(pdf).unwrap();

    let page = doc.get_page(250).unwrap();
    assert_eq!(page, doc.load_object(ObjectRef::new(leaf_ids[2][50], 0)).unwrap());
    assert_eq!(doc.get_page_ref(250).unwrap(), ObjectRef::new(leaf_ids[2][50], 0));
    assert_eq!(
        doc.page_cache.lock_or_recover().len(),
        300,
        "one bulk walk caches every page"
    );
}

/// Review of #3953: more pages than the bulk-walk threshold with a missing middle subtree. The
/// bulk walk serves the pages the tree reaches, recovery the orphans after them, and every lookup
/// agrees, including the reverse mapping links and bookmarks use.
#[test]
fn large_tree_with_a_missing_subtree_agrees_across_bulk_walk_and_recovery() {
    let (pdf, leaf_ids) = grouped_tree(&[(40, true), (10, false), (40, true)]);
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    assert_eq!(doc.page_count().unwrap(), 90);

    let refs: Vec<ObjectRef> = (0..90)
        .map(|index| {
            let page_ref = doc.get_page_ref(index).unwrap();
            assert_eq!(
                *doc.get_page_shared(index).unwrap(),
                doc.load_object(page_ref).unwrap(),
                "page {index}"
            );
            assert_eq!(doc.page_index_of_ref(page_ref).unwrap(), index, "page {index}");
            page_ref
        })
        .collect();
    let expected: Vec<ObjectRef> = [&leaf_ids[0], &leaf_ids[2], &leaf_ids[1]]
        .into_iter()
        .flatten()
        .map(|id| ObjectRef::new(*id, 0))
        .collect();
    assert_eq!(refs, expected);
    assert!(doc.page_cache.lock_or_recover().len() >= 80, "the bulk walk ran");
    assert!(doc.get_page(90).is_err());
}

/// Review of #3953: the reverse mapping numbers pages as `get_page_ref` does on every damaged
/// fixture, so a link, bookmark or tagged `/Pg` lands on its own page.
#[test]
fn page_index_of_ref_inverts_get_page_ref_on_damaged_trees() {
    let mut docs: Vec<(&str, PdfDocument)> = damaged_cases()
        .into_iter()
        .map(|(name, _, pdf)| (name, PdfDocument::from_bytes(pdf).unwrap()))
        .collect();
    docs.push((
        "skipped subtree",
        PdfDocument::from_bytes(tree_with_subtree(None)).unwrap(),
    ));
    docs.push((
        "non-reference kid",
        tree_with_node_10(
            "10 0 R 6 0 R",
            "<< /Type /Pages /Parent 2 0 R /Kids [3 0 R 5 5 0 R] /Count 2 >>",
        ),
    ));
    for (name, doc) in &docs {
        for index in 0..doc.page_count().unwrap() {
            let page_ref = doc.get_page_ref(index).unwrap();
            assert_eq!(doc.page_index_of_ref(page_ref).unwrap(), index, "{name}: page {index}");
        }
    }
}

/// Review of #3953: `all_page_refs` classifies nodes as the lookups do: a `/Type /Pages` node
/// without `/Kids` is no page, and a `/Type /Page` that carries `/Kids` is a page, not a node.
#[test]
fn all_page_refs_classifies_nodes_by_their_type() {
    let mut objects = page_objects(3);
    objects.insert(2, b"<< /Type /Pages /Kids [10 0 R 3 0 R 6 0 R] /Count 2 >>".to_vec());
    objects.insert(10, b"<< /Type /Pages /Parent 2 0 R /Count 0 >>".to_vec());
    let page_3 = String::from_utf8(objects[&3].clone()).unwrap();
    objects.insert(
        3,
        page_3
            .replacen("/Type /Page", "/Type /Page /Kids [5 0 R]", 1)
            .into_bytes(),
    );
    let doc = PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap();

    let refs: Vec<u32> = doc
        .all_page_refs()
        .unwrap()
        .iter()
        .map(|page_ref| page_ref.id)
        .collect();
    assert_eq!(refs, [3, 6]);
    assert_eq!(doc.get_page_ref(0).unwrap().id, 3);
    assert_eq!(doc.get_page_ref(1).unwrap().id, 6);
}

/// Review of #3953: a bulk walk claimed before `authenticate` does not count as done after it, so
/// the cache it could not fill is filled again instead of every read walking the tree.
#[test]
fn bulk_walk_claimed_before_authentication_is_not_done_after_it() {
    let doc = PdfDocument::open("tests/fixtures/encrypted_needs_password.pdf").expect("open should succeed");
    let generation = doc.page_cache_generation();
    assert!(doc.authenticate(b"secret").expect("authenticate"));

    doc.page_cache.lock_or_recover().populated = Some(generation);
    assert!(
        !doc.page_cache
            .lock_or_recover()
            .is_populated(doc.page_cache_generation())
    );
    doc.page_cache.lock_or_recover().populated = Some(doc.page_cache_generation());
    assert!(
        doc.page_cache
            .lock_or_recover()
            .is_populated(doc.page_cache_generation())
    );
}

/// Pages node 2 names missing node 77, so page 3 is served by recovery and inherits through its
/// `/Parent`, here node 20; `extra` objects are added to the file.
fn recovered_page_with_parent(extra: &[(u32, &str)]) -> PdfDocument {
    let mut objects: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    objects.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.insert(2, b"<< /Type /Pages /Kids [77 0 R] /Count 1 >>".to_vec());
    objects.insert(3, b"<< /Type /Page /Parent 20 0 R >>".to_vec());
    for (number, body) in extra {
        objects.insert(*number, body.as_bytes().to_vec());
    }
    PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap()
}

/// Review of #3953: a `/Parent` cycle ends the inheritance walk, and the nearest ancestor wins.
#[test]
fn recovered_page_inherits_from_the_nearest_parent_through_a_cycle() {
    let doc = recovered_page_with_parent(&[
        (20, "<< /Type /Pages /Parent 21 0 R /MediaBox [0 0 100 200] >>"),
        (
            21,
            "<< /Type /Pages /Parent 20 0 R /MediaBox [0 0 300 400] /Rotate 90 >>",
        ),
    ]);
    assert_eq!(doc.get_page_ref(0).unwrap(), ObjectRef::new(3, 0));
    assert_eq!(doc.get_page_media_box(0).unwrap(), (0.0, 0.0, 100.0, 200.0));
    assert_eq!(doc.get_page_rotation(0).unwrap(), 90);
}

/// Review of #3953: only `Pages` nodes pass attributes down; a `/Parent` that is no page-tree node
/// ends the walk.
#[test]
fn recovered_page_does_not_inherit_from_a_parent_that_is_not_a_pages_node() {
    let doc = recovered_page_with_parent(&[
        (
            20,
            "<< /Type /Font /Subtype /Type1 /Parent 21 0 R /MediaBox [0 0 100 200] >>",
        ),
        (21, "<< /Type /Pages /MediaBox [0 0 300 400] >>"),
    ]);
    assert_eq!(doc.get_page_ref(0).unwrap(), ObjectRef::new(3, 0));
    assert!(
        doc.get_page_media_box(0).is_err(),
        "no Pages ancestor supplies a /MediaBox"
    );
}

/// Every leaf index, its page and reference, and the reverse mapping agree, and the indices
/// `0..leaves` name each of `expected` once, in order.
fn assert_leaf_numbering(doc: &PdfDocument, expected: &[u32]) {
    let refs: Vec<u32> = (0..expected.len())
        .map(|index| {
            let page_ref = doc.get_page_ref(index).unwrap();
            assert_eq!(
                *doc.get_page_shared(index).unwrap(),
                doc.load_object(page_ref).unwrap(),
                "get_page and get_page_ref must agree on page {index}"
            );
            assert_eq!(doc.page_index_of_ref(page_ref).unwrap(), index, "page {index}");
            page_ref.id
        })
        .collect();
    assert_eq!(refs, expected);
}

/// Adds `count` plain pages under node 2, numbered from object 1000, and returns their numbers:
/// enough to put a lookup past the index where `/Count` descent starts.
fn padding_pages(objects: &mut BTreeMap<u32, Vec<u8>>, count: u32) -> Vec<u32> {
    let ids: Vec<u32> = (1000..1000 + count).collect();
    for id in &ids {
        // `/StructParents` tells the pages apart when they are compared. ~keep
        let page = format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /StructParents {id} >>");
        objects.insert(*id, page.into_bytes());
    }
    ids
}

fn kid_refs(ids: &[u32]) -> String {
    ids.iter().map(|id| format!("{id} 0 R")).collect::<Vec<_>>().join(" ")
}

/// Review of #3953: the root's `/Count 66` matches its kids' declared counts, but node 10 declares
/// one page and holds two. Counting past node 10 by its `/Count` named the last page at index 65,
/// where the leaves put it at 66, so the two schemes disagreed.
#[test]
fn a_count_that_lies_off_the_path_does_not_renumber_the_pages_after_a_full_walk() {
    let mut objects = page_objects(3);
    let padding = padding_pages(&mut objects, 64);
    let root = format!(
        "<< /Type /Pages /Kids [10 0 R 6 0 R {}] /Count 66 >>",
        kid_refs(&padding)
    );
    objects.insert(2, root.into_bytes());
    objects.insert(
        10,
        b"<< /Type /Pages /Parent 2 0 R /Kids [3 0 R 5 0 R] /Count 1 >>".to_vec(),
    );
    let pdf = build_pdf(&objects, None, &[]);
    let expected: Vec<u32> = [3, 5, 6].into_iter().chain(padding.iter().copied()).collect();
    let last = ObjectRef::new(padding[63], 0);

    // A full walk first, before any lookup descends past node 10 by its count.
    let doc = PdfDocument::from_bytes(pdf.clone()).unwrap();
    assert_eq!(doc.page_index_of_ref(last).unwrap(), 66);
    assert_leaf_numbering(&doc, &expected);

    // A page cached by count descent does not survive a later full walk.
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    assert_eq!(
        doc.get_page_ref(65).unwrap(),
        last,
        "numbered by counts before any full walk"
    );
    assert_eq!(doc.get_page(65).unwrap(), doc.load_object(last).unwrap());
    doc.all_page_refs().unwrap();
    let leaf_65 = ObjectRef::new(padding[62], 0);
    assert_eq!(
        doc.get_page(65).unwrap(),
        doc.load_object(leaf_65).unwrap(),
        "the counted page was dropped"
    );
    assert_leaf_numbering(&doc, &expected);
}

/// Review of #3953: reading a tree with an understated subtree page by page from the start, each
/// page keeps the number it was first read under when the bulk walk later fills the cache.
#[test]
fn pages_read_in_order_keep_their_numbers_across_the_bulk_walk() {
    let (mut pdf, leaf_ids) = grouped_tree(&[(40, true), (40, true), (10, true)]);
    let first = pdf.windows(12).position(|window| window == b"/Count 40 >>").unwrap();
    pdf.splice(first..first + 12, b"/Count 30 >>".iter().copied());
    let total = pdf.windows(12).rposition(|window| window == b"/Count 90 >>").unwrap();
    pdf.splice(total..total + 12, b"/Count 80 >>".iter().copied());
    let doc = PdfDocument::from_bytes(pdf).unwrap();

    let first_reads: Vec<Object> = (0..90).map(|index| doc.get_page(index).unwrap()).collect();
    assert!(doc.page_cache.lock_or_recover().len() >= 80, "the bulk walk ran");
    for (index, page) in first_reads.iter().enumerate() {
        assert_eq!(&doc.get_page(index).unwrap(), page, "page {index} changed");
    }
    let expected: Vec<u32> = leaf_ids.iter().flatten().copied().collect();
    assert_leaf_numbering(&doc, &expected);
}

/// Review of #3953: a `/Kids` array that names one page twice is not descended by counts.
#[test]
fn repeated_kid_is_numbered_as_the_leaf_walk_numbers_it() {
    let mut objects = page_objects(3);
    let padding = padding_pages(&mut objects, 64);
    let root = format!(
        "<< /Type /Pages /Kids [3 0 R 3 0 R 5 0 R 6 0 R {}] /Count 68 >>",
        kid_refs(&padding)
    );
    objects.insert(2, root.into_bytes());
    let doc = PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap();
    assert_eq!(
        doc.get_page_ref(66).unwrap().id,
        padding[63],
        "the repeat is skipped as the leaf walk skips it"
    );
    let expected: Vec<u32> = [3, 5, 6].into_iter().chain(padding.iter().copied()).collect();
    assert_leaf_numbering(&doc, &expected);
}

/// Review of #3953: a page count read before `authenticate` that stores after it is dropped.
#[test]
fn page_count_read_before_authentication_is_not_cached_after_it() {
    let doc = PdfDocument::open("tests/fixtures/encrypted_needs_password.pdf").expect("open should succeed");
    let generation = doc.page_cache_generation();
    assert!(doc.authenticate(b"secret").expect("authenticate"));

    doc.cache_page_count(7, generation);
    assert!(doc.page_count_cache.lock_or_recover().is_none());
    doc.cache_page_count(7, doc.page_cache_generation());
    assert_eq!(*doc.page_count_cache.lock_or_recover(), Some(7));
}

/// Review of #3953: the leaf walks stop at the depth limit, so the count descent does not return a
/// page that deep either.
#[test]
fn count_descent_stops_at_the_depth_limit_as_the_leaf_walks_do() {
    let mut objects = BTreeMap::new();
    objects.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let padding = padding_pages(&mut objects, 64);
    let root = format!("<< /Type /Pages /Kids [{} 3 0 R] /Count 65 >>", kid_refs(&padding));
    objects.insert(2, root.into_bytes());
    // Nodes 3.. sit at depths 1..MAX_PAGE_TREE_DEPTH - 1, so the page sits at the limit.
    let page = 2 + MAX_PAGE_TREE_DEPTH;
    for id in 3..page {
        let node = format!(
            "<< /Type /Pages /Kids [{} 0 R] /Count 1 /MediaBox [0 0 612 792] >>",
            id + 1
        );
        objects.insert(id, node.into_bytes());
    }
    objects.insert(page, format!("<< /Type /Page /Parent {} 0 R >>", page - 1).into_bytes());
    let doc = PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap();

    assert_eq!(doc.get_page_ref(64).unwrap(), ObjectRef::new(page, 0));
    assert!(
        doc.page_cache.lock_or_recover().counts_untrusted,
        "the descent refused the page"
    );
}

/// The off-path tree of the test above: node 10 understates by one, so the root's `/Count 66`
/// falls one short of the 67 leaves.
fn understated_off_path_tree() -> (PdfDocument, Vec<u32>) {
    let mut objects = page_objects(3);
    let padding = padding_pages(&mut objects, 64);
    let root = format!(
        "<< /Type /Pages /Kids [10 0 R 6 0 R {}] /Count 66 >>",
        kid_refs(&padding)
    );
    objects.insert(2, root.into_bytes());
    objects.insert(
        10,
        b"<< /Type /Pages /Parent 2 0 R /Kids [3 0 R 5 0 R] /Count 1 >>".to_vec(),
    );
    (
        PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap(),
        padding,
    )
}

/// Review of #3953: the leaf walk to index 66, past the root's `/Count`, finishes node 10 and
/// finds two leaves where it declares one, so the next lookup does not number index 65 by counts.
/// (Asked in the other order, index 65 is answered by counts no walk has contradicted yet.)
#[test]
fn walk_that_finishes_an_understated_node_distrusts_the_counts() {
    let (doc, padding) = understated_off_path_tree();
    let last = doc.get_page_ref(66).unwrap();
    assert_eq!(last.id, padding[63]);
    assert_ne!(doc.get_page_ref(65).unwrap(), last);
    assert!(doc.page_cache.lock_or_recover().counts_untrusted);
}

/// Review of #3953: a page walk that skips a missing kid under node 10 leaves node 10's `/Count 5`
/// counting a page no walk finds, so a later lookup does not descend past node 10 by it.
#[test]
fn page_walk_past_a_missing_kid_distrusts_the_counts() {
    let mut objects = BTreeMap::new();
    objects.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let padding = padding_pages(&mut objects, 74);
    let node_10 = format!(
        "<< /Type /Pages /Parent 2 0 R /Kids [{} 99 0 R {}] /Count 5 >>",
        kid_refs(&padding[..2]),
        kid_refs(&padding[2..4])
    );
    objects.insert(10, node_10.into_bytes());
    let root = format!(
        "<< /Type /Pages /Kids [10 0 R {}] /Count 75 >>",
        kid_refs(&padding[4..])
    );
    objects.insert(2, root.into_bytes());
    let doc = PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap();

    assert_eq!(
        doc.get_page(2).unwrap(),
        doc.load_object(ObjectRef::new(padding[2], 0)).unwrap()
    );
    let leaf_70 = ObjectRef::new(padding[70], 0);
    assert_eq!(doc.get_page(70).unwrap(), doc.load_object(leaf_70).unwrap());
    assert_eq!(doc.get_page_ref(70).unwrap(), leaf_70);
}

/// Review of #3953: walks cut short by `limit_pages` on an intact tree do not distrust its counts.
#[test]
fn page_limited_walks_keep_an_intact_tree_counted() {
    let mut objects = BTreeMap::new();
    objects.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let padding = padding_pages(&mut objects, 80);
    let node_10 = format!(
        "<< /Type /Pages /Parent 2 0 R /Kids [{}] /Count 40 >>",
        kid_refs(&padding[..40])
    );
    objects.insert(10, node_10.into_bytes());
    let root = format!(
        "<< /Type /Pages /Kids [10 0 R {}] /Count 80 >>",
        kid_refs(&padding[40..])
    );
    objects.insert(2, root.into_bytes());
    let mut doc = PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap();
    doc.limit_pages(70).unwrap();

    assert_eq!(doc.all_page_refs().unwrap().len(), 70);
    for index in 0..70 {
        doc.get_page(index).unwrap();
    }
    assert!(
        doc.page_cache
            .lock_or_recover()
            .is_populated(doc.page_cache_generation()),
        "the bulk walk ran"
    );
    assert!(!doc.page_cache.lock_or_recover().counts_untrusted);
    assert_eq!(doc.get_page_ref(69).unwrap().id, padding[69]);
}

/// #3969: root `/Kids [3 0 R 5 0 R 6 0 R]` under `/Count 4`, with page 13 outside the tree when
/// `orphan`.
fn overstated_root_count(orphan: bool) -> PdfDocument {
    tree_with_orphans(
        "<< /Type /Pages /Kids [3 0 R 5 0 R 6 0 R] /Count 4 >>",
        None,
        u32::from(orphan),
    )
}

/// #3969: a root `/Count` larger than its leaves is a damaged tree, so the orphan page follows the
/// listed ones instead of index 3 failing as past the end of an intact tree.
#[test]
fn overstated_root_count_numbers_the_listed_pages_then_the_orphan() {
    let doc = overstated_root_count(true);
    assert_eq!(every_page_once(&doc), [3, 5, 6, 13]);
    assert_eq!(doc.page_index_of_ref(ObjectRef::new(13, 0)).unwrap(), 3);
    assert!(doc.get_page(4).is_err());
    assert!(doc.get_page_ref(4).is_err());
}

/// #3969: without an orphan, the leaves the tree lists are the pages; the overstated `/Count` is
/// not a page count to iterate.
#[test]
fn overstated_root_count_without_an_orphan_counts_the_listed_pages() {
    let doc = overstated_root_count(false);
    assert_eq!(every_page_once(&doc), [3, 5, 6]);
    assert!(doc.get_page(3).is_err());
    assert!(doc.get_page_ref(3).is_err());
}

/// Pages 3 5 6 under catalog 1 with root Pages node 2 `root`, node 10 `node_10` when given, and
/// `orphans` extra page objects 13, 14, ... that no node lists.
pub(super) fn tree_with_orphans(root: &str, node_10: Option<&str>, orphans: u32) -> PdfDocument {
    let mut objects = page_objects(3);
    objects.insert(2, root.as_bytes().to_vec());
    if let Some(node_10) = node_10 {
        objects.insert(10, node_10.as_bytes().to_vec());
    }
    for orphan in 13..13 + orphans {
        objects.insert(
            orphan,
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_vec(),
        );
    }
    PdfDocument::from_bytes(build_pdf(&objects, None, &[])).unwrap()
}

/// #3969 review: a `/Count` overstated one level down is counted by the leaves, not taken from the
/// root, whose kids' counts agree with it.
#[test]
fn overstated_count_under_the_root_counts_the_listed_pages() {
    let only_kid = tree_with_orphans(
        "<< /Type /Pages /Kids [10 0 R] /Count 4 >>",
        Some("<< /Type /Pages /Parent 2 0 R /Kids [3 0 R 5 0 R 6 0 R] /Count 4 >>"),
        0,
    );
    assert_eq!(every_page_once(&only_kid), [3, 5, 6]);
    assert!(only_kid.get_page(3).is_err());

    let beside_a_page = tree_with_orphans(
        "<< /Type /Pages /Kids [10 0 R 6 0 R] /Count 4 >>",
        Some("<< /Type /Pages /Parent 2 0 R /Kids [3 0 R 5 0 R] /Count 3 >>"),
        0,
    );
    assert_eq!(every_page_once(&beside_a_page), [3, 5, 6]);
    assert!(beside_a_page.get_page(3).is_err());
}

/// #3969 review: an understated root `/Count` does not drop the leaves past it from the count.
#[test]
fn understated_root_count_counts_every_leaf() {
    let doc = tree_with_orphans("<< /Type /Pages /Kids [3 0 R 5 0 R 6 0 R] /Count 2 >>", None, 0);
    assert_eq!(every_page_once(&doc), [3, 5, 6]);
}

/// #3969 review: orphan pages fill an overstated `/Count` and no further, so leftover page objects
/// do not add pages the document never declared.
#[test]
fn orphans_fill_an_overstated_count_only_up_to_it() {
    let doc = tree_with_orphans("<< /Type /Pages /Kids [3 0 R 5 0 R 6 0 R] /Count 4 >>", None, 2);
    assert_eq!(every_page_once(&doc), [3, 5, 6, 13]);
    assert_eq!(doc.page_index_of_ref(ObjectRef::new(13, 0)).unwrap(), 3);
    assert!(doc.page_index_of_ref(ObjectRef::new(14, 0)).is_err());
}
