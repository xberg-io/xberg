use super::super::extract_api::page_span_interpretations;
use super::super::*;
use super::pdf_fixtures::build_catalog_test_pdf;
use super::raw_span_cache::{many_pages_pdf, no_retention_caches, option_set_pdf, warning_pdf};

/// Reads outside the page passes are not counted, and the counters start at zero for each run.
#[test]
fn page_pass_stats_count_only_while_the_passes_run() {
    let doc = PdfDocument::from_bytes(many_pages_pdf(2)).expect("open document");
    drop(doc.extract_spans_raw(0).unwrap());
    assert_eq!(doc.page_pass_stats(), Default::default());
    doc.begin_page_passes();
    assert_eq!(doc.page_pass_stats(), Default::default());
    doc.release_page_caches();
    assert_eq!(doc.page_pass_stats(), Default::default());
}

#[test]
fn page_pass_stats_tell_a_hit_from_an_interpretation() {
    let doc = PdfDocument::from_bytes(many_pages_pdf(2)).expect("open document");
    doc.begin_page_passes();
    drop(doc.extract_spans_raw(0).unwrap());
    drop(doc.extract_spans_raw(0).unwrap());
    drop(doc.extract_spans_raw(1).unwrap());
    let stats = doc.page_pass_stats();
    assert_eq!(stats.interpretations, 2);
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.budget_misses, 0);
    assert_eq!(stats.uncached_reads, 0);
}

#[test]
fn page_pass_stats_count_budget_misses_and_uncached_reads() {
    let doc = PdfDocument::from_bytes(many_pages_pdf(2)).expect("open document");
    doc.begin_page_passes();
    *doc.raw_page_spans_cache.lock().unwrap() = Some(no_retention_caches());
    drop(doc.extract_spans_raw(1).unwrap());
    drop(doc.extract_spans_raw(1).unwrap());
    let stats = doc.page_pass_stats();
    assert_eq!((stats.interpretations, stats.hits, stats.budget_misses), (2, 0, 2));
    drop(
        doc.extract_spans_filtered_with_reading_order(
            1,
            ReadingOrder::ColumnAware,
            HashSet::from(["Hidden".to_string()]),
            HashSet::new(),
        )
        .unwrap(),
    );
    let stats = doc.page_pass_stats();
    assert_eq!((stats.interpretations, stats.uncached_reads), (3, 1));
}

/// Releasing the passes reports the counters in one debug event.
#[test]
fn releasing_the_page_passes_logs_one_summary() {
    let doc = PdfDocument::from_bytes(many_pages_pdf(2)).expect("open document");
    doc.begin_page_passes();
    drop(doc.extract_spans_raw(0).unwrap());
    drop(doc.extract_spans_raw(0).unwrap());
    let ((), events) = super::common::capture_events(|| doc.release_page_caches());
    let summaries: Vec<_> = events
        .iter()
        .filter(|event| {
            event
                .fields
                .get("message")
                .is_some_and(|m| m.contains("page passes finished"))
        })
        .collect();
    assert_eq!(summaries.len(), 1, "{events:?}");
    let fields = &summaries[0].fields;
    assert_eq!(fields.get("pages").map(String::as_str), Some("2"));
    assert_eq!(fields.get("interpretations").map(String::as_str), Some("1"));
    assert_eq!(fields.get("hits").map(String::as_str), Some("1"));
}

/// The summary reports the recent pages and the digests the passes still held when they ended.
#[test]
fn the_page_pass_summary_reports_the_recent_pages_and_digests() {
    let doc = PdfDocument::from_bytes(many_pages_pdf(2)).expect("open document");
    doc.begin_page_passes();
    *doc.raw_page_spans_cache.lock().unwrap() =
        Some(super::super::page_pass_cache::PagePassCaches::new(0, 0).with_recent_capacity(4, RECENT_TEST_BYTES));
    doc.expect_running_artifact_sweep();
    drop(doc.extract_spans_raw(0).unwrap());
    drop(doc.extract_spans_raw(1).unwrap());
    let ((), events) = super::common::capture_events(|| doc.release_page_caches());
    let summary = events
        .iter()
        .find(|event| {
            event
                .fields
                .get("message")
                .is_some_and(|m| m.contains("page passes finished"))
        })
        .unwrap_or_else(|| panic!("{events:?}"));
    let count = |field: &str| -> usize {
        summary
            .fields
            .get(field)
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("{field}: {summary:?}"))
    };
    assert_eq!(count("recent_entries"), 2);
    assert!(count("recent_bytes") > 0);
    assert!(count("digest_bytes") > 0);
}

/// Recent-cache bytes for tests whose main budget is 0.
const RECENT_TEST_BYTES: usize = 8 * 1024 * 1024;

/// Every effect a page's reads leave on the document, rendered with `Debug`.
fn read_twice_and_snapshot(doc: &PdfDocument, page: usize) -> String {
    let start = doc.recovery_counts().snapshot();
    drop(doc.take_structured_warnings());
    let first = format!("{:?}", doc.extract_spans_raw(page).unwrap());
    let second = format!("{:?}", doc.extract_spans_raw(page).unwrap());
    format!(
        "{first}\n{second}\n{:?}\n{:?}\n{:?}\n{:?}",
        doc.take_structured_warnings(),
        doc.recovery_counts().snapshot().since(&start),
        doc.mc_actualtext_mcids.lock().unwrap().get(&page),
        doc.flattened_script_baselines(page),
    )
}

/// A page the budget refuses is interpreted once for two back-to-back reads, and the second read
/// leaves the same spans, warnings, recoveries, ActualText entry and script baselines on the
/// document as a second interpretation does.
#[test]
fn a_refused_page_read_twice_in_a_row_is_interpreted_once_with_equal_effects() {
    let fixtures = [(option_set_pdf(), vec![0, 1, 2, 3, 4]), (warning_pdf(), vec![0])];
    for (pdf, pages) in fixtures {
        for page in pages {
            let reuse = PdfDocument::from_bytes(pdf.clone()).unwrap();
            reuse.begin_page_passes();
            *reuse.raw_page_spans_cache.lock().unwrap() =
                Some(super::super::page_pass_cache::PagePassCaches::new(0, RECENT_TEST_BYTES));
            let before = page_span_interpretations();
            let reused = read_twice_and_snapshot(&reuse, page);
            assert_eq!(page_span_interpretations() - before, 1, "page {page}");
            let stats = reuse.page_pass_stats();
            assert_eq!(
                (stats.budget_misses, stats.recent_hits, stats.hits),
                (1, 1, 0),
                "page {page}"
            );

            let reread = PdfDocument::from_bytes(pdf.clone()).unwrap();
            reread.begin_page_passes();
            *reread.raw_page_spans_cache.lock().unwrap() = Some(no_retention_caches());
            let before = page_span_interpretations();
            let interpreted = read_twice_and_snapshot(&reread, page);
            assert_eq!(page_span_interpretations() - before, 2, "page {page}");
            assert_eq!(reused, interpreted, "page {page}");
        }
    }
}

/// The recent cache holds the latest pages the main budget refused and drops the oldest first.
#[test]
fn the_recent_cache_drops_the_oldest_page_first() {
    let doc = PdfDocument::from_bytes(many_pages_pdf(4)).unwrap();
    doc.begin_page_passes();
    *doc.raw_page_spans_cache.lock().unwrap() =
        Some(super::super::page_pass_cache::PagePassCaches::new(0, 0).with_recent_capacity(2, 8 * 1024 * 1024));
    for page in 0..3 {
        drop(doc.extract_spans_raw(page).unwrap());
    }
    assert_eq!(doc.page_pass_stats().interpretations, 3);
    drop(doc.extract_spans_raw(2).unwrap());
    drop(doc.extract_spans_raw(1).unwrap());
    let stats = doc.page_pass_stats();
    assert_eq!(
        (stats.interpretations, stats.recent_hits),
        (3, 2),
        "pages 1 and 2 are held"
    );
    drop(doc.extract_spans_raw(0).unwrap());
    assert_eq!(
        doc.page_pass_stats().interpretations,
        4,
        "page 0 was dropped for page 2"
    );
}

/// Two pages do not fit a byte limit of one and a half pages: the newer one replaces the older.
#[test]
fn the_recent_cache_respects_its_byte_limit() {
    let pdf = many_pages_pdf(3);
    let sizing = PdfDocument::from_bytes(pdf.clone()).unwrap();
    sizing.begin_page_passes();
    drop(sizing.extract_spans_raw(1).unwrap());
    let one_page = sizing
        .raw_page_spans_cache
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .used_bytes();
    assert!(one_page > 0);

    let doc = PdfDocument::from_bytes(pdf).unwrap();
    doc.begin_page_passes();
    *doc.raw_page_spans_cache.lock().unwrap() =
        Some(super::super::page_pass_cache::PagePassCaches::new(0, 0).with_recent_capacity(8, one_page + one_page / 2));
    drop(doc.extract_spans_raw(0).unwrap());
    drop(doc.extract_spans_raw(1).unwrap());
    drop(doc.extract_spans_raw(1).unwrap());
    assert_eq!(doc.page_pass_stats().recent_hits, 1, "the newer page is held");
    drop(doc.extract_spans_raw(0).unwrap());
    let stats = doc.page_pass_stats();
    assert_eq!(
        (stats.interpretations, stats.recent_hits),
        (3, 1),
        "the older page was dropped"
    );

    let too_small = PdfDocument::from_bytes(many_pages_pdf(1)).unwrap();
    too_small.begin_page_passes();
    *too_small.raw_page_spans_cache.lock().unwrap() =
        Some(super::super::page_pass_cache::PagePassCaches::new(0, 0).with_recent_capacity(8, one_page / 2));
    drop(too_small.extract_spans_raw(0).unwrap());
    drop(too_small.extract_spans_raw(0).unwrap());
    assert_eq!(
        too_small.page_pass_stats().recent_hits,
        0,
        "a page past the limit is not held"
    );
}

/// The recent entries are part of the page-pass state and go with it on release.
#[test]
fn releasing_the_page_passes_drops_the_recent_pages() {
    let doc = PdfDocument::from_bytes(many_pages_pdf(1)).unwrap();
    doc.begin_page_passes();
    *doc.raw_page_spans_cache.lock().unwrap() =
        Some(super::super::page_pass_cache::PagePassCaches::new(0, RECENT_TEST_BYTES));
    let before = page_span_interpretations();
    drop(doc.extract_spans_raw(0).unwrap());
    drop(doc.extract_spans_raw(0).unwrap());
    assert_eq!(page_span_interpretations() - before, 1);
    doc.release_page_caches();
    drop(doc.extract_spans_raw(0).unwrap());
    drop(doc.extract_spans_raw(0).unwrap());
    assert_eq!(page_span_interpretations() - before, 3, "nothing is held after release");
}

#[test]
fn the_recent_cache_is_first_in_first_out_and_bounded_by_bytes() {
    let mut cache = crate::cache::RecentBudgetCache::new(2, 10);
    assert!(cache.insert(0, "a", 4));
    assert!(cache.insert(1, "b", 4));
    assert!(cache.insert(2, "c", 2), "the oldest entry makes room by count");
    assert_eq!(
        (cache.get(&0), cache.get(&1), cache.get(&2)),
        (None, Some(&"b"), Some(&"c"))
    );
    assert!(cache.insert(3, "d", 9), "bytes evict until the entry fits");
    assert_eq!((cache.len(), cache.used_bytes(), cache.get(&3)), (1, 9, Some(&"d")));
    assert!(cache.insert(3, "e", 3), "a replacement frees its own bytes");
    assert_eq!((cache.len(), cache.used_bytes(), cache.get(&3)), (1, 3, Some(&"e")));
    assert!(!cache.insert(4, "f", 11), "an entry past the whole budget is refused");
    assert_eq!(cache.get(&3), Some(&"e"), "a refused entry evicts nothing");
    cache.clear();
    assert_eq!((cache.len(), cache.used_bytes()), (0, 0));
    let mut none = crate::cache::RecentBudgetCache::new(0, 10);
    assert!(!none.insert(0, "a", 1), "a cache of no entries stores nothing");
}

/// A cache of no entries refuses even an entry of no bytes, which every byte limit admits.
#[test]
fn a_recent_cache_of_no_entries_refuses_an_entry_of_no_bytes() {
    let mut none = crate::cache::RecentBudgetCache::new(0, 10);
    assert!(!none.insert(0, "a", 0));
    assert_eq!((none.len(), none.used_bytes(), none.get(&0)), (0, 0, None));
}

const REPORT_PAGES: usize = 6;

/// Pages with a running header, a numbered footer and body text, so the signature sweep finds
/// signatures.
fn report_pdf() -> Vec<u8> {
    let streams: Vec<String> = (0..REPORT_PAGES)
        .map(|page| {
            format!(
                "BT /F1 12 Tf 72 770 Td (Annual Report) Tj ET\n\
                 BT /F1 12 Tf 72 400 Td (Body text of page {page}) Tj ET\n\
                 BT /F1 10 Tf 280 40 Td (Page {}) Tj ET\n",
                page + 1
            )
        })
        .collect();
    let pages: Vec<(&str, &str)> = streams
        .iter()
        .map(|stream| ("[0 0 600 800]", stream.as_str()))
        .collect();
    super::common::build_pages_pdf(&pages, &[], "", "")
}

/// A document of Type 3 font pages (a structured warning at font load) that also draw with a font
/// their resources lack (a missing-font recovery per decode).
fn warning_report_pdf(pages: usize) -> Vec<u8> {
    let content = "BT /F3 12 Tf 72 700 Td (A) Tj ET\nBT /F9 12 Tf 72 680 Td (Hello) Tj ET\n\
                   BT /F3 10 Tf 72 40 Td (A) Tj ET\n";
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let kids: String = (0..pages).map(|page| format!("{} 0 R ", 10 + 2 * page)).collect();
    let pages_dict = format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>");
    let page_dict = |content_id: usize| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_id} 0 R \
             /Resources << /Font << /F3 5 0 R >> >> >>"
        )
    };
    let type3 = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
                 /CharProcs << >> /Encoding << /Type /Encoding /Differences [65 /A] >> \
                 /FirstChar 65 /LastChar 65 /Widths [500] /Resources << >> >>";
    let mut objects: Vec<(u32, Vec<u8>)> = vec![(5, type3.as_bytes().to_vec())];
    for page in 0..pages {
        objects.push((10 + 2 * page as u32, page_dict(11 + 2 * page).into_bytes()));
        objects.push((11 + 2 * page as u32, stream.clone().into_bytes()));
    }
    let objects: Vec<(u32, &[u8])> = objects.iter().map(|(id, body)| (*id, body.as_slice())).collect();
    build_catalog_test_pdf(b"<< /Type /Catalog /Pages 2 0 R >>", pages_dict.as_bytes(), &objects)
}

/// Everything the signature sweep leaves for later readers of the document.
fn sweep_snapshot(
    doc: &PdfDocument,
    pages: usize,
    start: &crate::extractors::recovery_tally::RecoverySnapshot,
) -> String {
    let signatures = doc.ensure_running_artifact_signatures().unwrap();
    let mut signatures: Vec<String> = signatures
        .iter()
        .map(|(sig, signature)| format!("{sig:?} {} {:?}", signature.first_seen_page, signature.occurrences))
        .collect();
    signatures.sort();
    let mut actual_text: Vec<_> = doc
        .mc_actualtext_mcids
        .lock()
        .unwrap()
        .iter()
        .map(|(p, m)| (*p, m.len()))
        .collect();
    actual_text.sort();
    let baselines: Vec<_> = (0..pages).map(|page| doc.flattened_script_baselines(page)).collect();
    format!(
        "{signatures:#?}\n{:?}\n{:?}\n{actual_text:?}\n{baselines:?}",
        doc.take_structured_warnings(),
        doc.recovery_counts().snapshot().since(start),
    )
}

/// Open `pdf`, run the text pass over `pages` (draining its warnings) with caches that keep
/// nothing, then the signature sweep. Returns the document, the sweep's interpretations and the
/// snapshot of what it left.
fn sweep_after_text_pass(
    pdf: &[u8],
    pages: usize,
    read: impl Iterator<Item = usize>,
    caches: super::super::page_pass_cache::PagePassCaches,
) -> (PdfDocument, u64, String) {
    let doc = PdfDocument::from_bytes(pdf.to_vec()).unwrap();
    doc.begin_page_passes();
    *doc.raw_page_spans_cache.lock().unwrap() = Some(caches);
    doc.expect_running_artifact_sweep();
    let start = doc.recovery_counts().snapshot();
    for page in read {
        drop(doc.extract_spans_raw(page).unwrap());
    }
    let before = doc.page_pass_stats().interpretations;
    let snapshot = sweep_snapshot(&doc, pages, &start);
    let interpretations = doc.page_pass_stats().interpretations - before;
    (doc, interpretations, snapshot)
}

#[test]
fn the_running_artifact_sweep_replays_digests_instead_of_interpreting_refused_pages() {
    let fixtures = [
        (report_pdf(), REPORT_PAGES, false),
        (warning_report_pdf(4), 4, true),
        (option_set_pdf(), 5, false),
    ];
    for (pdf, pages, has_diagnostics) in fixtures {
        let digests = super::super::page_pass_cache::PagePassCaches::new(0, 0).without_recent();
        let reads = super::super::page_pass_cache::PagePassCaches::new(0, 0)
            .without_recent()
            .without_digests();
        let (doc, saved, with_digests) = sweep_after_text_pass(&pdf, pages, 0..pages, digests);
        let (_, repeated, with_reads) = sweep_after_text_pass(&pdf, pages, 0..pages, reads);
        assert_eq!(repeated, pages as u64, "without digests the sweep reads every page");
        assert_eq!(saved, 0, "with digests it reads none");
        assert_eq!(doc.page_pass_stats().digest_replays, pages as u64);
        assert_eq!(with_digests, with_reads);
        if has_diagnostics {
            assert!(
                with_digests.contains("Type3Font"),
                "the fixture must warn: {with_digests}"
            );
            assert!(
                doc.recovery_counts().snapshot().missing_font_decodes > 0,
                "the fixture must charge recoveries"
            );
        }
    }
}

/// The equivalence test above compares a non-empty result: the footer's page numbers are found.
#[test]
fn the_sweep_finds_the_page_number_footer_with_digests() {
    let digests = super::super::page_pass_cache::PagePassCaches::new(0, 0).without_recent();
    let (_, _, snapshot) = sweep_after_text_pass(&report_pdf(), REPORT_PAGES, 0..REPORT_PAGES, digests);
    assert!(snapshot.contains("\"Page #\""), "{snapshot}");
}

/// A page the text pass never read has no digest: the sweep reads that one page and replays the rest.
#[test]
fn a_page_without_a_digest_is_read_by_the_sweep() {
    let pdf = report_pdf();
    let caches = || super::super::page_pass_cache::PagePassCaches::new(0, 0).without_recent();
    let skipped = (0..REPORT_PAGES).filter(|&page| page != 2);
    let (doc, interpretations, with_digests) = sweep_after_text_pass(&pdf, REPORT_PAGES, skipped, caches());
    assert_eq!(interpretations, 1);
    assert_eq!(doc.page_pass_stats().digest_replays, REPORT_PAGES as u64 - 1);
    let (_, _, with_reads) = sweep_after_text_pass(&pdf, REPORT_PAGES, 0..REPORT_PAGES, caches().without_digests());
    assert_eq!(with_digests, with_reads);
}

/// A page the main cache holds is served by it, not by a digest.
#[test]
fn no_digest_is_kept_for_pages_the_main_cache_holds() {
    let doc = PdfDocument::from_bytes(report_pdf()).unwrap();
    doc.begin_page_passes();
    for page in 0..REPORT_PAGES {
        drop(doc.extract_spans_raw(page).unwrap());
    }
    drop(doc.ensure_running_artifact_signatures().unwrap());
    let stats = doc.page_pass_stats();
    assert_eq!((stats.interpretations, stats.digest_replays), (REPORT_PAGES as u64, 0));
    assert_eq!(stats.hits, REPORT_PAGES as u64);
}

/// Digests are part of the page-pass state: a sweep after the passes ended reads its pages.
#[test]
fn digests_do_not_outlive_the_page_passes() {
    let doc = PdfDocument::from_bytes(report_pdf()).unwrap();
    doc.begin_page_passes();
    *doc.raw_page_spans_cache.lock().unwrap() =
        Some(super::super::page_pass_cache::PagePassCaches::new(0, 0).without_recent());
    doc.expect_running_artifact_sweep();
    for page in 0..REPORT_PAGES {
        drop(doc.extract_spans_raw(page).unwrap());
    }
    doc.release_page_caches();
    let before = page_span_interpretations();
    drop(doc.ensure_running_artifact_signatures().unwrap());
    assert_eq!(page_span_interpretations() - before, REPORT_PAGES);
}

/// Run a multi-pass read sequence over `pages` pages: the text pass twice per page, a second pass
/// in reverse with interleaved page text and column-aware spans, then the sweep. Returns the
/// interpretations the sequence ran and everything it read and left on the document.
fn run_passes(pdf: &[u8], pages: usize, caches: super::super::page_pass_cache::PagePassCaches) -> (usize, String) {
    let doc = PdfDocument::from_bytes(pdf.to_vec()).unwrap();
    doc.begin_page_passes();
    *doc.raw_page_spans_cache.lock().unwrap() = Some(caches);
    doc.expect_running_artifact_sweep();
    let start = doc.recovery_counts().snapshot();
    let before = page_span_interpretations();
    let mut reads = Vec::new();
    for page in 0..pages {
        reads.push(format!("{:?}", doc.extract_spans_raw(page).unwrap()));
        reads.push(format!("{:?}", doc.extract_spans_raw(page).unwrap()));
        reads.push(format!(
            "{:?}",
            doc.extract_page_text_with_options(page, ReadingOrder::TopToBottom)
                .unwrap()
        ));
    }
    for page in (0..pages).rev() {
        reads.push(format!(
            "{:?}",
            doc.extract_spans_with_reading_order(page, ReadingOrder::ColumnAware)
                .unwrap()
        ));
        reads.push(format!("{:?}", doc.extract_spans_raw(page).unwrap()));
    }
    let snapshot = sweep_snapshot(&doc, pages, &start);
    (page_span_interpretations() - before, format!("{reads:?}\n{snapshot}"))
}

/// With the recent cache and the digests on, a read sequence over pages the budget refuses leaves
/// every read and every document effect equal to one with neither, in fewer interpretations.
#[test]
fn recent_pages_and_digests_leave_a_multi_pass_run_unchanged() {
    for (pdf, pages) in [
        (report_pdf(), REPORT_PAGES),
        (warning_report_pdf(4), 4),
        (option_set_pdf(), 5),
    ] {
        let reuse = super::super::page_pass_cache::PagePassCaches::new(0, RECENT_TEST_BYTES);
        let plain = super::super::page_pass_cache::PagePassCaches::new(0, 0)
            .without_recent()
            .without_digests();
        let (reuse_runs, reused) = run_passes(&pdf, pages, reuse);
        let (plain_runs, plain_output) = run_passes(&pdf, pages, plain);
        assert_eq!(reused, plain_output);
        assert!(
            reuse_runs < plain_runs,
            "{reuse_runs} interpretations against {plain_runs}"
        );
    }
}

fn recent_test_page(
    mc_actualtext: Option<HashSet<u32>>,
    cmsy: Option<Vec<crate::layout::TextSpan>>,
) -> super::super::extract_api::InterpretedPage {
    super::super::extract_api::InterpretedPage {
        spans: std::sync::Arc::default(),
        mc_actualtext: mc_actualtext.map(std::sync::Arc::new),
        cmsy: cmsy.map(std::sync::Arc::new),
        warnings: std::sync::Arc::default(),
        recovered: Default::default(),
        script_baselines: Vec::new(),
        preserved: None,
    }
}

/// A recent entry captured without witnesses cannot answer a capturing read, one with witnesses
/// can, and a page skipped before the extractor ran answers either.
#[test]
fn a_recent_entry_serves_a_witness_request_only_when_it_has_witnesses() {
    use super::super::extract_api::{RawSpanKey, ScriptGeometry};
    use super::super::page_pass_cache::{PageLookup, PagePassCaches};
    let key = RawSpanKey {
        page_index: 0,
        script_geometry: ScriptGeometry::Preserve,
    };
    let lookup = |page| {
        let mut caches = PagePassCaches::new(0, RECENT_TEST_BYTES);
        caches.insert_recent(key, page);
        (caches.lookup(&key, true), caches.lookup(&key, false))
    };
    let (capturing, plain) = lookup(recent_test_page(Some(HashSet::new()), None));
    assert!(matches!(capturing, PageLookup::Variant));
    assert!(matches!(plain, PageLookup::Recent(_)));
    let (capturing, plain) = lookup(recent_test_page(Some(HashSet::new()), Some(Vec::new())));
    assert!(matches!(capturing, PageLookup::Recent(_)));
    assert!(matches!(plain, PageLookup::Recent(_)));
    let (capturing, _) = lookup(recent_test_page(None, None));
    assert!(matches!(capturing, PageLookup::Recent(_)));
}

/// A witness-capturing preserved read of a refused page is a recent hit that returns the same
/// witnesses as the interpretation.
#[test]
fn a_recent_preserved_entry_returns_the_witnesses_it_captured() {
    let doc = PdfDocument::from_bytes(super::raw_span_cache::cmsy_witness_pdf()).unwrap();
    doc.begin_page_passes();
    *doc.raw_page_spans_cache.lock().unwrap() =
        Some(super::super::page_pass_cache::PagePassCaches::new(0, RECENT_TEST_BYTES));
    let read = |doc: &PdfDocument| {
        let mut witnesses = Vec::new();
        let page = doc
            .extract_page_text_with_cmsy_capture(0, ReadingOrder::TopToBottom, Some(&mut witnesses))
            .unwrap();
        assert_eq!(witnesses.len(), 2, "the fixture must yield witnesses");
        format!("{page:?} {witnesses:?}")
    };
    let first = read(&doc);
    let second = read(&doc);
    let stats = doc.page_pass_stats();
    assert_eq!((stats.interpretations, stats.recent_hits), (1, 1));
    assert_eq!(first, second);
}

/// What reads left on the document: each page's ActualText entry and flattened script baselines,
/// and the warnings and recoveries since the reads began.
#[derive(Debug, PartialEq)]
struct ReadEffects {
    actual_text: Vec<Option<HashSet<u32>>>,
    baselines: Vec<Vec<(f32, f32, f32, f32)>>,
    warnings: String,
    recoveries: crate::extractors::recovery_tally::RecoverySnapshot,
}

/// Run `reads` with the warning sink drained, and collect the effects on `pages`.
fn effects_of(doc: &PdfDocument, pages: std::ops::Range<usize>, reads: impl FnOnce(&PdfDocument)) -> ReadEffects {
    drop(doc.take_structured_warnings());
    let start = doc.recovery_counts().snapshot();
    reads(doc);
    ReadEffects {
        actual_text: pages
            .clone()
            .map(|page| doc.mc_actualtext_mcids.lock().unwrap().get(&page).cloned())
            .collect(),
        baselines: pages.map(|page| doc.flattened_script_baselines(page)).collect(),
        warnings: format!("{:?}", doc.take_structured_warnings()),
        recoveries: doc.recovery_counts().snapshot().since(&start),
    }
}

/// Between a page's read and its replay, read the page again with a layer filter, which interprets
/// it outside the page-pass caches and records its own effects, then overwrite the page's
/// ActualText entry and script baselines, so only a replay that records them puts them back.
fn interleave_a_filtered_read(doc: &PdfDocument, page: usize) {
    drop(
        doc.extract_spans_filtered_with_reading_order(
            page,
            ReadingOrder::ColumnAware,
            HashSet::from(["Hidden".to_string()]),
            HashSet::new(),
        )
        .unwrap(),
    );
    doc.mc_actualtext_mcids
        .lock()
        .unwrap()
        .insert(page, HashSet::from([99]));
    doc.script_baselines
        .lock()
        .unwrap()
        .insert(page, vec![(1.0, 2.0, 3.0, 4.0)]);
}

/// A recent hit after a filtered read of the same page leaves the ActualText entry, the script
/// baselines, the warnings and the recoveries a fresh interpretation of the page leaves.
#[test]
fn a_recent_hit_after_an_interleaved_read_leaves_a_fresh_reads_effects() {
    let actual_text_page: fn(&ReadEffects) -> bool = |effects| effects.actual_text == [Some(HashSet::from([5]))];
    let script_page: fn(&ReadEffects) -> bool = |effects| !effects.baselines[0].is_empty();
    let recovering_page: fn(&ReadEffects) -> bool =
        |effects| effects.recoveries.missing_font_decodes > 0 && effects.warnings.contains("Type3Font");
    let cases = [
        (option_set_pdf(), 3, actual_text_page),
        (option_set_pdf(), 1, script_page),
        (warning_pdf(), 0, recovering_page),
    ];
    for (pdf, page, fixture_has_the_effect) in cases {
        let fresh = PdfDocument::from_bytes(pdf.clone()).unwrap();
        let fresh_effects = effects_of(&fresh, page..page + 1, |doc| drop(doc.extract_spans_raw(page).unwrap()));
        assert!(fixture_has_the_effect(&fresh_effects), "page {page}: {fresh_effects:?}");

        let doc = PdfDocument::from_bytes(pdf).unwrap();
        doc.begin_page_passes();
        *doc.raw_page_spans_cache.lock().unwrap() =
            Some(super::super::page_pass_cache::PagePassCaches::new(0, RECENT_TEST_BYTES));
        drop(doc.extract_spans_raw(page).unwrap());
        interleave_a_filtered_read(&doc, page);
        let replayed = effects_of(&doc, page..page + 1, |doc| drop(doc.extract_spans_raw(page).unwrap()));
        let stats = doc.page_pass_stats();
        assert_eq!((stats.recent_hits, stats.hits), (1, 0), "page {page}");
        assert_eq!(replayed, fresh_effects, "page {page}");
    }
}

/// A sweep that replays digests after filtered reads of every page leaves each page's ActualText
/// entry and script baselines, the warnings and the recoveries a sweep that interprets every page
/// leaves.
#[test]
fn a_digest_replay_after_interleaved_reads_leaves_a_fresh_reads_effects() {
    let option_set: fn(&ReadEffects) -> bool =
        |effects| effects.actual_text[3] == Some(HashSet::from([5])) && !effects.baselines[1].is_empty();
    let recovering: fn(&ReadEffects) -> bool =
        |effects| effects.recoveries.missing_font_decodes > 0 && effects.warnings.contains("Type3Font");
    for (pdf, pages, fixture_has_the_effects) in [
        (option_set_pdf(), 5, option_set),
        (warning_report_pdf(4), 4, recovering),
    ] {
        let sweep = |caches: super::super::page_pass_cache::PagePassCaches| {
            let doc = PdfDocument::from_bytes(pdf.clone()).unwrap();
            doc.begin_page_passes();
            *doc.raw_page_spans_cache.lock().unwrap() = Some(caches);
            doc.expect_running_artifact_sweep();
            for page in 0..pages {
                drop(doc.extract_spans_raw(page).unwrap());
            }
            for page in 0..pages {
                interleave_a_filtered_read(&doc, page);
            }
            let before = doc.page_pass_stats().interpretations;
            let effects = effects_of(&doc, 0..pages, |doc| {
                drop(doc.ensure_running_artifact_signatures().unwrap())
            });
            let stats = doc.page_pass_stats();
            (stats.interpretations - before, stats.digest_replays, effects)
        };
        let (replay_runs, replays, replayed) =
            sweep(super::super::page_pass_cache::PagePassCaches::new(0, 0).without_recent());
        let (read_runs, _, read) = sweep(
            super::super::page_pass_cache::PagePassCaches::new(0, 0)
                .without_recent()
                .without_digests(),
        );
        assert_eq!((replay_runs, replays), (0, pages as u64), "every page is replayed");
        assert_eq!(read_runs, pages as u64, "every page is interpreted");
        assert!(fixture_has_the_effects(&read), "{read:?}");
        assert_eq!(replayed, read);
    }
}

/// What one flattened read of page 0 of `report_pdf` leaves in `caches`: whether the main or recent
/// cache holds its flattened entry, whether either holds its preserved entry, and whether it left a
/// digest. With `clear`, the white-text setting changes while the read interprets the page.
fn stored_by_one_read(
    caches: super::super::page_pass_cache::PagePassCaches,
    paired: bool,
    clear: bool,
) -> (bool, bool, bool) {
    use super::super::extract_api::{RawSpanKey, ScriptGeometry, after_next_page_pass_interpretation};
    use super::super::page_pass_cache::PageLookup;
    let doc = PdfDocument::from_bytes(report_pdf()).unwrap();
    doc.begin_page_passes();
    if paired {
        doc.expect_preserved_script_geometry();
    }
    *doc.raw_page_spans_cache.lock().unwrap() = Some(caches);
    doc.expect_running_artifact_sweep();
    if clear {
        after_next_page_pass_interpretation(|doc| doc.set_keep_white_text(!doc.keeps_white_text()));
    }
    drop(doc.extract_spans_raw(0).unwrap());
    let guard = doc.raw_page_spans_cache.lock().unwrap();
    let caches = guard.as_ref().unwrap();
    let held = |script_geometry| {
        let key = RawSpanKey {
            page_index: 0,
            script_geometry,
        };
        !matches!(caches.lookup(&key, false), PageLookup::Absent)
    };
    (
        held(ScriptGeometry::Flatten),
        held(ScriptGeometry::Preserve),
        caches.digest(0).is_some(),
    )
}

/// A read that started before a clear stores nothing in the main cache (its flattened or paired
/// preserved entry), the recent pages or the digests: it read under the setting the clear retired.
#[test]
fn a_read_interpreting_across_a_clear_stores_nothing() {
    use super::super::page_pass_cache::PagePassCaches;
    let main = || PagePassCaches::new(8 * 1024 * 1024, 0).without_recent();
    let recent = || PagePassCaches::new(0, RECENT_TEST_BYTES).without_digests();
    let digests = || PagePassCaches::new(0, 0).without_recent();
    assert_eq!(stored_by_one_read(main(), true, false), (true, true, false));
    assert_eq!(stored_by_one_read(recent(), false, false), (true, false, false));
    assert_eq!(stored_by_one_read(digests(), false, false), (false, false, true));
    assert_eq!(stored_by_one_read(main(), true, true), (false, false, false));
    assert_eq!(stored_by_one_read(recent(), false, true), (false, false, false));
    assert_eq!(stored_by_one_read(digests(), false, true), (false, false, false));
}

/// Whether any page of `report_pdf` has a digest after `reads` ran in page passes whose caches
/// refuse every page, so each read that may keep a digest does.
fn any_digest_after(reads: impl FnOnce(&PdfDocument)) -> bool {
    let doc = PdfDocument::from_bytes(report_pdf()).unwrap();
    doc.begin_page_passes();
    *doc.raw_page_spans_cache.lock().unwrap() =
        Some(super::super::page_pass_cache::PagePassCaches::new(0, 0).without_recent());
    reads(&doc);
    let guard = doc.raw_page_spans_cache.lock().unwrap();
    let caches = guard.as_ref().unwrap();
    (0..REPORT_PAGES).any(|page| caches.digest(page).is_some())
}

/// Digests cost a copy of each refused page's spans and only a later sweep replays them: passes
/// that declare no sweep build none, and the pages a declared sweep reads itself leave none.
#[test]
fn digests_are_built_only_for_a_sweep_still_to_run() {
    let read_every_page = |doc: &PdfDocument| {
        for page in 0..REPORT_PAGES {
            drop(doc.extract_spans_raw(page).unwrap());
        }
    };
    assert!(any_digest_after(|doc| {
        doc.expect_running_artifact_sweep();
        read_every_page(doc);
    }));
    assert!(!any_digest_after(read_every_page));
    assert!(!any_digest_after(|doc| {
        doc.expect_running_artifact_sweep();
        drop(doc.ensure_running_artifact_signatures().unwrap());
    }));
}
