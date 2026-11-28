use super::super::extract_api::page_span_interpretations;
use super::super::*;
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
            *reuse.raw_page_spans_cache.lock().unwrap() = Some(super::super::page_pass_cache::PagePassCaches::new(0));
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
        Some(super::super::page_pass_cache::PagePassCaches::new(0).with_recent_capacity(2, 8 * 1024 * 1024));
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
        Some(super::super::page_pass_cache::PagePassCaches::new(0).with_recent_capacity(8, one_page + one_page / 2));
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
        Some(super::super::page_pass_cache::PagePassCaches::new(0).with_recent_capacity(8, one_page / 2));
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
    *doc.raw_page_spans_cache.lock().unwrap() = Some(super::super::page_pass_cache::PagePassCaches::new(0));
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
