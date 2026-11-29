//! The calling thread's tracing context, carried into rayon and blocking-pool workers.

/// A thread-local subscriber and the current span, captured on the calling thread.
///
/// A rayon or blocking-pool worker inherits neither: events and spans it emits would go to the
/// global default subscriber, and its spans would have no parent. [`Self::run`] installs both
/// around one unit of work.
///
/// Use it at per-page or per-task granularity. While a scoped dispatcher is installed anywhere in
/// the process, every `get_default` takes the thread-local slow path, so a hot inner loop should
/// not run inside it.
// Image-only builds use it only for layout and OCR workers that need extra features, and every
// PDF call site is native-only, so a wasm32 build may have no caller. ~keep
#[cfg_attr(any(not(feature = "pdf"), target_arch = "wasm32"), allow(dead_code))]
pub(crate) struct WorkerContext {
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

#[cfg_attr(any(not(feature = "pdf"), target_arch = "wasm32"), allow(dead_code))]
impl WorkerContext {
    pub(crate) fn capture() -> Self {
        Self {
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        }
    }

    /// Run `work` under the captured subscriber with the captured span entered.
    ///
    /// When this runs on a rayon worker, `work` must not start nested rayon work: its jobs would
    /// not inherit the context, and this worker may steal other jobs while the scoped dispatcher
    /// is installed. ~keep
    pub(crate) fn run<R>(&self, work: impl FnOnce() -> R) -> R {
        tracing::dispatcher::with_default(&self.dispatch, || {
            let _entered = self.span.enter();
            work()
        })
    }
}

#[cfg(all(test, feature = "pdf", not(target_arch = "wasm32")))]
mod tests {
    use super::WorkerContext;
    use rayon::prelude::*;
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::layer::SubscriberExt;

    type Recorded = Vec<(String, Option<u64>)>;

    #[derive(Clone, Default)]
    struct SpanParents {
        spans: Arc<Mutex<Recorded>>,
    }

    impl<S> tracing_subscriber::Layer<S> for SpanParents
    where
        S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    {
        fn on_new_span(
            &self,
            attrs: &tracing::span::Attributes<'_>,
            id: &tracing::span::Id,
            ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            let parent = ctx.span(id).and_then(|span| span.parent()).map(|p| p.id().into_u64());
            self.spans
                .lock()
                .unwrap()
                .push((attrs.metadata().name().to_string(), parent));
        }
    }

    #[test]
    fn workers_record_their_spans_under_the_callers_span_and_subscriber() {
        let capture = SpanParents::default();
        let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(capture.clone()));
        let stage = tracing::debug_span!("stage");
        let stage_id = stage.id().expect("the stage span is enabled").into_u64();
        let context = {
            let _entered = stage.enter();
            WorkerContext::capture()
        };

        (0..4).into_par_iter().for_each(|page| {
            context.run(|| {
                let _span = tracing::trace_span!("page", page).entered();
            });
        });

        let spans = capture.spans.lock().unwrap();
        let pages: Vec<_> = spans.iter().filter(|(name, _)| name == "page").collect();
        assert_eq!(pages.len(), 4);
        assert!(pages.iter().all(|(_, parent)| *parent == Some(stage_id)));
    }
}
