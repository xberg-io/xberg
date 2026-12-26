#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
use super::*;

/// Count this call as active and hold it until a second call is active too, so that calls made in
/// parallel are seen to overlap however long a worker takes to start. Calls made one after the
/// other give up after a wait and leave the maximum at one.
#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
fn hold_until_two_are_active(active: &std::sync::atomic::AtomicUsize, max_active: &std::sync::atomic::AtomicUsize) {
    use std::sync::atomic::Ordering;

    const OVERLAP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
    let current = active.fetch_add(1, Ordering::SeqCst) + 1;
    max_active.fetch_max(current, Ordering::SeqCst);
    let started = web_time::Instant::now();
    while max_active.load(Ordering::SeqCst) < 2 && started.elapsed() < OVERLAP_WAIT {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    active.fetch_sub(1, Ordering::SeqCst);
}

#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
#[test]
fn table_page_workers_cap_at_pool_thread_budget_and_shared_pool() {
    assert_eq!(table_page_workers_for(8, 8, None, 2), 2);
    assert_eq!(table_page_workers_for(8, 4, None, 2), 2);
    assert_eq!(table_page_workers_for(8, 1, None, 2), 1);
    assert_eq!(table_page_workers_for(1, 8, None, 2), 1);
    assert_eq!(table_page_workers_for(8, 0, None, 2), 1);
    assert_eq!(table_page_workers_for(8, 8, Some(1), 2), 1);
    assert_eq!(table_page_workers_for(8, 8, Some(2), 2), 2);
    assert_eq!(table_page_workers_for(8, 8, None, 1), 1);
    assert_eq!(table_page_thread_budget(8, 2), 4);
    assert_eq!(table_page_thread_budget(3, 2), 1);
    assert_eq!(table_page_thread_budget(8, 1), 8);
}

#[cfg(all(feature = "layout-detection", feature = "pdf", not(target_arch = "wasm32")))]
#[test]
fn explicit_slanet_variants_use_the_two_session_pool_while_auto_stays_serial() {
    use crate::core::config::layout::TableModel;

    assert_eq!(table_model_pool_capacity(TableModel::Tatr), 2);
    for model in [
        TableModel::SlanetWired,
        TableModel::SlanetWireless,
        TableModel::SlanetPlus,
    ] {
        assert_eq!(table_model_pool_capacity(model), 2, "{model:?}");
    }
    assert_eq!(table_model_pool_capacity(TableModel::SlanetAuto), 1);
    assert_eq!(table_model_pool_capacity(TableModel::Disabled), 1);
}

#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
#[test]
fn map_table_pages_runs_parallel_and_preserves_page_order() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let pages: Vec<usize> = (0..4).collect();
    let active = AtomicUsize::new(0);
    let max_active = AtomicUsize::new(0);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    let (results, warning) = pool.install(|| {
        map_table_pages(&pages, 2, None, |page, warning| {
            hold_until_two_are_active(&active, &max_active);
            if *page == 3 {
                *warning = Some(crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("test"),
                    message: std::borrow::Cow::Borrowed("page 3"),
                });
            }
            *page
        })
    });
    assert_eq!(results, pages, "parallel results must stay in page order");
    assert!(max_active.load(Ordering::SeqCst) >= 2, "pages did not run in parallel");
    assert_eq!(warning.as_ref().map(|w| w.message.as_ref()), Some("page 3"));
}

#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
#[test]
fn map_table_pages_keeps_the_first_warning_in_page_order() {
    let pages: Vec<usize> = (0..4).collect();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    let (_, warning) = pool.install(|| {
        map_table_pages(&pages, 2, None, |page, warning| {
            if matches!(page, 1 | 3) {
                *warning = Some(crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("test"),
                    message: std::borrow::Cow::Owned(format!("page {page}")),
                });
            }
            *page
        })
    });
    assert_eq!(
        warning.as_ref().map(|w| w.message.as_ref()),
        Some("page 1"),
        "the warning from the earlier page must win across parallel chunks"
    );
}

#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
#[test]
fn map_table_pages_stops_starting_pages_after_cancellation() {
    use std::sync::Mutex;

    let pages: Vec<usize> = (0..4).collect();
    let token = crate::cancellation::CancellationToken::new();
    let barrier = std::sync::Barrier::new(2);
    let seen = Mutex::new(Vec::new());
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    let (results, _) = pool.install(|| {
        map_table_pages(&pages, 2, Some(&token), |page, _| {
            seen.lock().unwrap().push(*page);
            if matches!(page, 0 | 2) {
                barrier.wait();
            }
            if *page == 0 {
                token.cancel();
            }
            if *page == 2 {
                while !token.is_cancelled() {
                    std::thread::yield_now();
                }
            }
            *page
        })
    });
    assert_eq!(results, vec![0, 2], "only the in-flight chunk pages finish");
    let seen = seen.into_inner().unwrap();
    assert!(
        !seen.contains(&1) && !seen.contains(&3),
        "cancelled pages ran: {seen:?}"
    );
}

#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
#[test]
fn map_table_pages_with_a_cancelled_token_runs_nothing() {
    let pages: Vec<usize> = (0..4).collect();
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
    let (results, warning) = pool.install(|| map_table_pages(&pages, 2, Some(&token), |page, _| *page));
    assert!(results.is_empty());
    assert!(warning.is_none());
}

#[cfg(all(feature = "layout-detection", not(target_arch = "wasm32")))]
#[test]
fn parallel_table_model_failure_warns_once_and_preserves_output() {
    use crate::core::config::layout::TableModel;

    let expected =
        table_hint_document_with_budget(TableModel::Disabled, LayoutHintClass::Table, NO_TABLE_MODELS, true, 2);
    let document = table_hint_document_with_budget(
        TableModel::Tatr,
        LayoutHintClass::Table,
        LOADS_FAIL_AFTER_PREFLIGHT,
        true,
        2,
    );
    let warnings = table_warnings(&document);
    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].contains("TATR"), "got {warnings:?}");
    assert_eq!(table_contents(&document), table_contents(&expected));
    assert_eq!(document.elements, expected.elements);
}

#[cfg(all(feature = "layout-detection", feature = "pdf", not(target_arch = "wasm32")))]
mod slanet {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const OVERLAP_CHILD_ROOT: &str = "XBERG_SLANET_OVERLAP_CHILD";

    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    static MAX_ACTIVE: AtomicUsize = AtomicUsize::new(0);

    fn load_counted_slanet(
        variant: &str,
        _acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>,
        _thread_budget: usize,
    ) -> Option<crate::layout::SlanetLease> {
        hold_until_two_are_active(&ACTIVE, &MAX_ACTIVE);
        (variant == "slanet_wired").then(crate::layout::test_slanet_lease)
    }

    const PARALLEL_SLANET: TableModelLoaders = TableModelLoaders {
        available: |_, _, _| true,
        tatr: |_, _| None,
        slanet: load_counted_slanet,
        classifier: |_, _| None,
    };

    /// The size of a shared ONNX Runtime pool caps the table page workers, and a process builds
    /// that pool once, so the overlap is asserted in a child process that has none. ~keep
    #[test]
    fn slanet_wired_table_pages_overlap_and_preserve_page_order() {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        crate::utils::test_support::run_child_test(
            &format!("{module}::slanet_wired_table_pages_overlap_and_preserve_page_order_child"),
            OVERLAP_CHILD_ROOT,
            "slanet-overlap",
            |_| {},
        );
    }

    #[test]
    #[ignore = "run in an isolated subprocess by slanet_wired_table_pages_overlap_and_preserve_page_order"]
    fn slanet_wired_table_pages_overlap_and_preserve_page_order_child() {
        use crate::core::config::layout::TableModel;

        if crate::utils::test_support::child_test_root(OVERLAP_CHILD_ROOT).is_none() {
            return;
        }
        let expected =
            table_hint_document_with_budget(TableModel::Disabled, LayoutHintClass::Table, NO_TABLE_MODELS, true, 8);
        // The global Rayon pool has one thread on a one-CPU host, which would run the pages in turn.
        let two_threads = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
        let document = two_threads.install(|| {
            table_hint_document_with_budget(
                TableModel::SlanetWired,
                LayoutHintClass::Table,
                PARALLEL_SLANET,
                true,
                8,
            )
        });
        assert!(
            MAX_ACTIVE.load(Ordering::SeqCst) >= 2,
            "SLANeXT table pages did not overlap"
        );
        assert_eq!(table_contents(&document), table_contents(&expected));
        assert_eq!(document.elements, expected.elements);
        assert!(table_warnings(&document).is_empty());
    }

    #[test]
    #[serial_test::serial]
    fn parallel_slanet_failure_warns_once_in_page_order_and_preserves_output() {
        use crate::core::config::layout::TableModel;

        let expected =
            table_hint_document_with_budget(TableModel::Disabled, LayoutHintClass::Table, NO_TABLE_MODELS, true, 8);
        let document = table_hint_document_with_budget(
            TableModel::SlanetWired,
            LayoutHintClass::Table,
            LOADS_FAIL_AFTER_PREFLIGHT,
            true,
            8,
        );
        let warnings = table_warnings(&document);
        assert_eq!(warnings.len(), 1, "got {warnings:?}");
        assert!(warnings[0].contains("SLANeXT"), "got {warnings:?}");
        assert_eq!(table_contents(&document), table_contents(&expected));
        assert_eq!(document.elements, expected.elements);
    }
}
