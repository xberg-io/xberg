//! The render work of the pages that only the measure of uncovered marks adds to OCR.
//!
//! A page is limited only while its check or its read runs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The work that all renders of one added page may do together, in the units of the renderer.
pub(crate) const MAX_PAGE_WORK: u64 = 17_000_000_000;
/// What each page of the file adds to the work that the checks and reads of one document may do.
const WORK_PER_FILE_PAGE: u64 = 2_000_000_000;
/// The checks of a document take at most this part of its work: the reads need the rest.
const CHECK_PART: u64 = 2;

/// The render work of one document, shared by every configuration derived for its extraction.
#[derive(Debug)]
pub(crate) struct AddedPageWork {
    /// [`MAX_PAGE_WORK`], or the limit that a test sets.
    page_limit: u64,
    /// [`WORK_PER_FILE_PAGE`], or the share that a test sets.
    file_page_share: u64,
    state: Mutex<State>,
}

impl Default for AddedPageWork {
    fn default() -> Self {
        Self {
            page_limit: MAX_PAGE_WORK,
            file_page_share: WORK_PER_FILE_PAGE,
            state: Default::default(),
        }
    }
}

#[derive(Debug, Default)]
struct State {
    /// The work of the document, and how much of it the checks and the settled reads took.
    total: u64,
    spent: u64,
    /// Set by the first page that needs more than the document has left. No later page is read.
    closed: bool,
    /// What each added page has left of [`MAX_PAGE_WORK`], by page index.
    rest: BTreeMap<usize, u64>,
    /// The pages of the check or the read that runs now.
    running: BTreeMap<usize, Running>,
    /// The pages that the read that runs now left out.
    stopped: BTreeSet<usize>,
    #[cfg(test)]
    events: Vec<testing::Event>,
}

#[derive(Debug, Default)]
struct Running {
    /// What the next render may use.
    left: u64,
    /// What the renders since the start of the check or read used. Before the batch of the page this is
    /// the largest of them: how often a layout pass renders a page depends on the number of threads.
    used: u64,
    /// Whether the renders take their work from what the page has left.
    shares: bool,
    /// [`Self::used`] at the start of the batch that renders the page for its read.
    before_batch: u64,
}

impl AddedPageWork {
    /// The work of one extraction.
    pub(crate) fn of_document() -> Arc<Self> {
        #[cfg(test)]
        if let Some(work) = testing::NEXT.take() {
            return work;
        }
        Arc::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the checks of a document of `pages` pages.
    #[cfg_attr(not(all(feature = "ocr", not(target_arch = "wasm32"))), allow(dead_code))]
    pub(crate) fn open(&self, pages: usize) {
        *self.state() = State {
            total: self
                .page_limit
                .saturating_add(self.file_page_share.saturating_mul(pages as u64)),
            ..Default::default()
        };
    }

    /// Whether `sends` adds the page of index `page` to OCR. All renders of `sends` share the work of the page.
    #[cfg_attr(not(all(feature = "ocr", not(target_arch = "wasm32"))), allow(dead_code))]
    pub(crate) fn check(&self, page: usize, sends: impl FnOnce() -> bool) -> bool {
        {
            let mut state = self.state();
            let left = self
                .page_limit
                .min((state.total / CHECK_PART).saturating_sub(state.spent));
            if left == 0 {
                log_stop(page);
                return false;
            }
            state.rest.insert(page, self.page_limit);
            state.running.insert(
                page,
                Running {
                    left,
                    shares: true,
                    ..Default::default()
                },
            );
        }
        let sent = sends();
        let mut state = self.state();
        let run = state.running.remove(&page).unwrap_or_default();
        state.spent += run.used;
        if run.left == 0 {
            log_stop(page);
        }
        let sent = sent && run.left > 0;
        if !sent {
            state.rest.remove(&page);
        }
        sent
    }

    /// Limits the added pages among `pages` until the returned guard goes. Before the batch of a page, each
    /// of its renders may use an equal part of the work that the document has left, so they need no order.
    pub(crate) fn read(self: &Arc<Self>, pages: &[u32]) -> AddedPageRead {
        let mut state = self.state();
        let indices: Vec<usize> = pages
            .iter()
            .filter_map(|&page| page.checked_sub(1))
            .map(|page| page as usize)
            .collect();
        let part = state.total.saturating_sub(state.spent) / indices.len().max(1) as u64;
        state.running = indices
            .into_iter()
            .filter_map(|page| {
                let left = part.min(*state.rest.get(&page)?);
                Some((
                    page,
                    Running {
                        left,
                        ..Default::default()
                    },
                ))
            })
            .collect();
        state.stopped.clear();
        drop(state);
        AddedPageRead(Arc::clone(self))
    }

    /// Whether the read that runs now limits the page of index `page`.
    #[cfg(any(feature = "layout-detection", all(feature = "ocr", not(target_arch = "wasm32"))))]
    pub(crate) fn limits(&self, page: usize) -> bool {
        self.state().running.contains_key(&page)
    }

    /// Whether the read that runs now left out the page of index `page`.
    pub(crate) fn is_stopped(&self, page: usize) -> bool {
        self.state().stopped.contains(&page)
    }

    /// The pages of `batch` to render now. Each added page gets all the work that it has left.
    pub(crate) fn start_batch(&self, batch: &[usize]) -> Vec<usize> {
        let state = &mut *self.state();
        let closed = state.closed;
        batch
            .iter()
            .copied()
            .filter(|page| {
                let Some(run) = state.running.get_mut(page) else {
                    return true;
                };
                let rest = state.rest.entry(*page).or_default();
                *rest = rest.saturating_sub(run.used);
                run.left = *rest;
                run.before_batch = run.used;
                run.shares = true;
                let starts = !closed && run.left > 0;
                if !starts {
                    stop(&mut state.running, &mut state.stopped, *page);
                }
                starts
            })
            .collect()
    }

    /// Takes the work of the rendered `batch` from the document, in page order, so that the pages that stop do
    /// not depend on the size of the batch or on the order in which its renders end. The later renders of a page
    /// that stays may use as much as the render of its batch did.
    pub(crate) fn settle_batch(&self, batch: &[usize]) {
        let state = &mut *self.state();
        for page in batch.iter().copied().collect::<BTreeSet<_>>() {
            let Some(run) = state.running.get_mut(&page) else {
                continue;
            };
            let rest = state.rest.get(&page).copied().unwrap_or(0);
            if !state.closed {
                state.spent = state.spent.saturating_add(run.used);
                state.closed = state.spent > state.total;
            }
            if state.closed || rest == 0 {
                stop(&mut state.running, &mut state.stopped, page);
            } else {
                run.left = rest.min(run.used - run.before_batch);
            }
        }
        #[cfg(test)]
        state.events.push(testing::Event::Settled);
    }
}

fn stop(running: &mut BTreeMap<usize, Running>, stopped: &mut BTreeSet<usize>, page: usize) {
    log_stop(page);
    running.remove(&page);
    stopped.insert(page);
}

fn log_stop(page: usize) {
    tracing::debug!(
        page = page + 1,
        "the page keeps its native text: OCR needs more render work than the limit allows"
    );
}

impl xberg_native_pdf::limits::RenderWork for AddedPageWork {
    fn left(&self, page: usize) -> Option<u64> {
        self.state().running.get(&page).map(|run| run.left)
    }

    fn spend(&self, page: usize, units: u64) {
        let state = &mut *self.state();
        #[cfg(test)]
        state.events.push(testing::Event::Render(page, units));
        // A render that outlives its read has nothing to report to. ~keep
        if let Some(run) = state.running.get_mut(&page) {
            if !run.shares {
                run.used = run.used.max(units);
                return;
            }
            run.left = run.left.saturating_sub(units);
            run.used = run.used.saturating_add(units);
            if let Some(rest) = state.rest.get_mut(&page) {
                *rest = rest.saturating_sub(units);
            }
        }
    }
}

/// A read of added pages. Their limits end with it.
pub(crate) struct AddedPageRead(Arc<AddedPageWork>);

impl AddedPageRead {
    /// Ends the read and returns the numbers of the pages that it left out.
    pub(crate) fn stopped(self) -> Vec<u32> {
        self.0.state().stopped.iter().map(|&page| page as u32 + 1).collect()
    }
}

impl Drop for AddedPageRead {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.running.clear();
        state.stopped.clear();
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// The work of the next extraction that this thread starts.
        pub(super) static NEXT: RefCell<Option<Arc<AddedPageWork>>> = const { RefCell::new(None) };
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Event {
        /// A limited render of the page of this index, and its units.
        Render(usize, u64),
        /// The end of a batch.
        Settled,
    }

    /// `pdf` opened so that the renders of its pages may use `units` in all, and what they used.
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    pub(crate) fn document_within(pdf: &[u8], units: u64) -> (xberg_native_pdf::PdfDocument, impl Fn() -> u64) {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        struct Limit(u64, AtomicU64);
        impl xberg_native_pdf::limits::RenderWork for Limit {
            fn left(&self, _: usize) -> Option<u64> {
                Some(self.0.saturating_sub(self.1.load(Relaxed)))
            }
            fn spend(&self, _: usize, units: u64) {
                self.1.fetch_add(units, Relaxed);
            }
        }
        let limit = Arc::new(Limit(units, AtomicU64::new(0)));
        let limits = xberg_native_pdf::ResourceLimits::default().with_render_work(Arc::clone(&limit) as Arc<_>);
        let document = xberg_native_pdf::PdfDocument::from_bytes_with_limits(pdf.to_vec(), limits).unwrap();
        (document, move || limit.1.load(Relaxed))
    }

    /// Gives the next extraction that this thread starts `page_limit` units for each page, and `page_limit`
    /// with `file_page_share` for each page of the file for the document.
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    pub(crate) fn limit_next(page_limit: u64, file_page_share: u64) -> Arc<AddedPageWork> {
        let work = Arc::new(AddedPageWork {
            page_limit,
            file_page_share,
            state: Default::default(),
        });
        NEXT.set(Some(Arc::clone(&work)));
        work
    }

    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    impl AddedPageWork {
        /// What happened since the checks started.
        pub(crate) fn events(&self) -> Vec<Event> {
            self.state().events.clone()
        }

        /// The work that the checks and the settled reads took from the document.
        pub(crate) fn spent(&self) -> u64 {
            self.state().spent
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xberg_native_pdf::limits::RenderWork as _;

    /// A document of `pages` pages whose first `added` pages passed a check that used `check` units.
    fn checked(pages: usize, added: usize, check: u64) -> Arc<AddedPageWork> {
        let work = Arc::new(AddedPageWork::default());
        work.open(pages);
        for page in 0..added {
            assert!(work.check(page, || {
                work.spend(page, check);
                true
            }));
        }
        work
    }

    fn numbers(added: usize) -> Vec<u32> {
        (1..=added as u32).collect()
    }

    /// The pages that stop when each of `used` is the work of one page and the batches hold `size` pages.
    fn stopped_with(used: &[u64], size: usize) -> Vec<u32> {
        let work = checked(used.len(), used.len(), 0);
        let read = work.read(&numbers(used.len()));
        let pages: Vec<usize> = (0..used.len()).collect();
        for batch in pages.chunks(size) {
            // The renders of a batch end in any order. ~keep
            for page in work.start_batch(batch).into_iter().rev() {
                work.spend(page, used[page].min(work.left(page).unwrap()));
            }
            work.settle_batch(batch);
        }
        read.stopped()
    }

    #[test]
    fn a_page_is_limited_only_while_its_check_or_its_read_runs() {
        let work = checked(2, 1, 5);
        assert_eq!(work.left(0), None);
        let read = work.read(&numbers(2));
        assert_eq!(work.left(1), None, "the check did not add the second page");
        assert_eq!(work.start_batch(&[0, 1]), [0, 1]);
        assert_eq!(work.left(0), Some(MAX_PAGE_WORK - 5));
        drop(read);
        assert_eq!(work.left(0), None);
    }

    #[test]
    fn the_renders_of_a_check_share_the_work_of_the_page() {
        let work = AddedPageWork::default();
        work.open(1_000);
        let sent = work.check(0, || {
            work.spend(0, MAX_PAGE_WORK - 1);
            assert_eq!(work.left(0), Some(1));
            work.spend(0, 1);
            true
        });
        assert!(!sent, "a check that uses all of the work does not add the page");
    }

    #[test]
    fn the_checks_leave_half_of_the_work_to_the_reads() {
        let work = AddedPageWork::default();
        work.open(1);
        let half = (MAX_PAGE_WORK + WORK_PER_FILE_PAGE) / 2;
        assert!(work.check(0, || {
            assert_eq!(work.left(0), Some(half));
            work.spend(0, half - 1);
            true
        }));
        assert!(!work.check(1, || {
            work.spend(1, 1);
            true
        }));
        assert!(!work.check(2, || unreachable!("no work is left for a check")));
    }

    #[test]
    fn the_first_page_over_the_sum_and_every_later_one_stop_with_any_batch_size() {
        // Six pages have 29 billion units. ~keep
        let used = [10, 10, 1, 9, 1, 1].map(|billion| billion * 1_000_000_000);
        for size in 1..=used.len() {
            assert_eq!(stopped_with(&used, size), [4, 5, 6], "batches of {size}");
        }
    }

    #[test]
    fn a_page_over_its_own_limit_stops_alone() {
        let used = [1, MAX_PAGE_WORK, 1, 1, 1, 1];
        for size in 1..=used.len() {
            assert_eq!(stopped_with(&used, size), [2], "batches of {size}");
        }
    }

    #[test]
    fn the_later_renders_of_a_page_use_at_most_what_its_batch_used() {
        let work = checked(1, 1, 0);
        let read = work.read(&numbers(1));
        work.spend(0, 7);
        work.spend(0, 7);
        work.start_batch(&[0]);
        assert_eq!(
            work.left(0),
            Some(MAX_PAGE_WORK - 7),
            "a repeated render before the batch counts once"
        );
        work.spend(0, 100);
        work.settle_batch(&[0]);
        assert_eq!(work.left(0), Some(100));
        work.spend(0, 100);
        assert_eq!(work.left(0), Some(0));
        assert!(
            read.stopped().is_empty(),
            "a later render does not stop a page that is read"
        );
    }
}
