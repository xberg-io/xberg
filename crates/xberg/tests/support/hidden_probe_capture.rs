#![allow(dead_code)]

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tracing::instrument::WithSubscriber as _;
use tracing_subscriber::layer::SubscriberExt as _;

pub(super) type Decision = (String, String, String);

#[derive(Default)]
struct Fields(BTreeMap<String, String>);

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }
}

struct ProbeDecisions {
    field: &'static str,
    decisions: Arc<Mutex<Vec<Decision>>>,
    on_first_decision: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for ProbeDecisions {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        if fields.0.get("message").map(String::as_str) == Some("Hidden PDF text probe decision") {
            let decision = (
                fields.0["page"].clone(),
                fields.0[self.field].clone(),
                fields.0["probed"].clone(),
            );
            self.decisions.lock().expect("decision lock").push(decision);
            let callback = self.on_first_decision.lock().expect("callback lock").take();
            if let Some(callback) = callback {
                callback();
            }
        }
    }
}

/// Keeps a second dispatcher alive for the whole process. While only one exists, `tracing` asks the
/// default of the thread that first runs a log statement whether it is wanted. A thread of another test
/// has no default, so its answer would turn the statement off for the capturing test too (#5146). ~keep
fn keep_log_statements_enabled() {
    static GLOBAL: std::sync::Once = std::sync::Once::new();
    GLOBAL.call_once(|| {
        let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry());
    });
}

pub(super) async fn capture<F: Future>(
    extraction: F,
    field: &'static str,
    on_first_decision: Option<Box<dyn FnOnce() + Send>>,
) -> (F::Output, Vec<Decision>) {
    keep_log_statements_enabled();
    let decisions = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(ProbeDecisions {
        field,
        decisions: Arc::clone(&decisions),
        on_first_decision: Mutex::new(on_first_decision),
    });
    // ~keep Set the dispatcher for each poll so unrelated tasks on this thread do not inherit it.
    let result = Box::pin(extraction).with_subscriber(subscriber).await;
    let decisions = std::mem::take(&mut *decisions.lock().expect("decision lock"));
    (result, decisions)
}

struct EventCounter {
    message: &'static str,
    count: Arc<AtomicUsize>,
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for EventCounter {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        if fields.0.get("message").map(String::as_str) == Some(self.message) {
            self.count.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Counts log events with the given `message` field while polling `future`.
pub(super) async fn count_events<F: Future>(future: F, message: &'static str) -> (F::Output, usize) {
    keep_log_statements_enabled();
    let count = Arc::new(AtomicUsize::new(0));
    let subscriber = tracing_subscriber::registry().with(EventCounter {
        message,
        count: Arc::clone(&count),
    });
    let result = Box::pin(future).with_subscriber(subscriber).await;
    (result, count.load(Ordering::SeqCst))
}
