//! In-memory job store for async extraction polling.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use moka::sync::Cache;
use parking_lot::Mutex;
use serde_json::value::RawValue;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::api::types::{ErrorCode, ErrorResponse, JobState, JobStatus};
use crate::cancellation::CancellationToken;

/// Time-to-live for completed/failed/cancelled jobs (5 minutes).
const JOB_TTL: Duration = Duration::from_secs(300);

/// Maximum number of finished jobs held in the cache.
const MAX_FINISHED_JOBS: u64 = 10_000;

/// Byte budget for the serialised results of finished jobs.
const FINISHED_BYTE_BUDGET: u64 = 256 * 1024 * 1024;

/// Smallest weight a finished job counts for, so [`MAX_FINISHED_JOBS`] still bounds the entry
/// count when every result is tiny.
const MIN_ENTRY_WEIGHT: u32 = (FINISHED_BYTE_BUDGET / MAX_FINISHED_JOBS) as u32;

/// Maximum number of jobs in Pending or Running state at any one time.
pub const MAX_ACTIVE_JOBS: usize = 100;

/// How often a job waiting for an execution slot checks whether it was cancelled.
const QUEUED_JOB_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// A pending or running job and the token that cancels its extraction.
struct ActiveJob {
    status: JobStatus,
    token: CancellationToken,
}

/// A job's status as `GET /v2/jobs/{id}` reports it, with a completed job's result held as
/// serialised JSON so a poll clones a pointer instead of a value tree.
///
/// Dereferences to the [`JobStatus`] without its `result`, which [`JobSnapshot::to_json`] includes.
#[derive(Debug, Clone)]
pub struct JobSnapshot {
    status: JobStatus,
    result: Option<Arc<RawValue>>,
}

impl JobSnapshot {
    fn without_result(status: JobStatus) -> Self {
        Self { status, result: None }
    }

    /// The completed job's extraction result as a JSON document.
    #[cfg(any(feature = "api-compat", test))]
    pub fn result_json(&self) -> Option<&str> {
        self.result.as_deref().map(RawValue::get)
    }

    fn weight(&self) -> u32 {
        let bytes = self.result.as_ref().map_or(0, |result| result.get().len());
        u32::try_from(bytes).unwrap_or(u32::MAX).max(MIN_ENTRY_WEIGHT)
    }

    /// Serialise the status as `GET /v2/jobs/{id}` returns it: the [`JobStatus`] wire shape with
    /// the stored result spliced in verbatim.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        #[derive(serde::Serialize)]
        struct Wire<'a> {
            job_id: &'a str,
            state: &'a JobState,
            created_at: &'a str,
            updated_at: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            result: Option<&'a RawValue>,
            #[serde(skip_serializing_if = "Option::is_none")]
            error: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            error_code: Option<ErrorCode>,
        }
        serde_json::to_string(&Wire {
            job_id: &self.status.job_id,
            state: &self.status.state,
            created_at: &self.status.created_at,
            updated_at: &self.status.updated_at,
            result: self.result.as_deref(),
            error: self.status.error.as_deref(),
            error_code: self.status.error_code,
        })
    }
}

impl std::ops::Deref for JobSnapshot {
    type Target = JobStatus;

    fn deref(&self) -> &JobStatus {
        &self.status
    }
}

/// Thread-safe in-memory store for async extraction jobs.
///
/// Pending and running jobs live in `active`, which never expires or evicts them.
/// A job moves to `finished` once, when it completes, fails or is cancelled; that
/// [`moka::sync::Cache`] drops it after 5 minutes or when the stored results exceed their byte budget.
/// Server restarts clear all jobs.
///
/// Admission (`MAX_ACTIVE_JOBS`) bounds how many jobs are queued; `execution_slots` bounds
/// how many of them extract at once. The router sizes it from the request limit but keeps it
/// apart from the request limiter, so submissions never wait for running jobs.
///
/// A slot is held until the job's extraction has stopped, including after a timeout cancels
/// it: the task keeps the slot while blocking work started with `spawn_blocking` winds down at
/// its next cancellation checkpoint.
pub struct JobStore {
    active: Mutex<HashMap<String, ActiveJob>>,
    finished: Cache<String, JobSnapshot>,
    execution_slots: Option<Arc<Semaphore>>,
    max_result_bytes: u64,
    queued_bytes: Arc<AtomicUsize>,
    max_queued_bytes: Option<usize>,
}

/// A job's share of the queued-input byte budget; dropping it returns the bytes.
pub(crate) struct ByteReservation {
    total: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for ByteReservation {
    fn drop(&mut self) {
        self.total.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

/// An execution slot held by a running job; dropping it frees the slot.
pub struct ExecutionSlot {
    _permit: Option<OwnedSemaphorePermit>,
}

impl Default for JobStore {
    fn default() -> Self {
        Self::new()
    }
}

impl JobStore {
    /// Create a new empty job store with default TTL and capacity.
    pub fn new() -> Self {
        Self::with_execution_slots(None)
    }

    /// Create a store whose jobs each hold a permit of `execution_slots` while they extract.
    /// `None` leaves job execution unbounded.
    pub fn with_execution_slots(execution_slots: Option<Arc<Semaphore>>) -> Self {
        Self::with_limits(JOB_TTL, FINISHED_BYTE_BUDGET, execution_slots)
    }

    /// Create a store that keeps finished jobs for `ttl`, up to `finished_capacity` weight
    /// (result bytes, at least [`MIN_ENTRY_WEIGHT`] per job).
    fn with_limits(ttl: Duration, finished_capacity: u64, execution_slots: Option<Arc<Semaphore>>) -> Self {
        Self {
            active: Mutex::new(HashMap::new()),
            finished: Cache::builder()
                .max_capacity(finished_capacity)
                .weigher(|_id, job: &JobSnapshot| job.weight())
                .time_to_live(ttl)
                .build(),
            execution_slots,
            max_result_bytes: finished_capacity,
            queued_bytes: Arc::default(),
            max_queued_bytes: None,
        }
    }

    /// Cap the input bytes that pending and running jobs hold together. `None` is unlimited.
    pub(crate) fn with_max_queued_bytes(mut self, max_queued_bytes: Option<usize>) -> Self {
        self.max_queued_bytes = max_queued_bytes;
        self
    }

    /// Input bytes currently reserved by jobs.
    #[cfg(test)]
    pub(crate) fn queued_bytes(&self) -> usize {
        self.queued_bytes.load(Ordering::Acquire)
    }

    /// Whether `bytes` more input fits the budget. An empty queue takes a job of any size, so a
    /// budget below the request body limit cannot make a legal request permanently fail.
    pub(crate) fn has_byte_room(&self, bytes: usize) -> bool {
        self.fits(self.queued_bytes.load(Ordering::Acquire), bytes)
    }

    fn fits(&self, held: usize, bytes: usize) -> bool {
        self.max_queued_bytes
            .is_none_or(|max| held == 0 || held.saturating_add(bytes) <= max)
    }

    /// Reserve `bytes` of the queued-input budget, or `None` when they do not fit.
    pub(crate) fn reserve_bytes(&self, bytes: usize) -> Option<ByteReservation> {
        self.queued_bytes
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                self.fits(held, bytes).then(|| held.saturating_add(bytes))
            })
            .ok()?;
        Some(ByteReservation {
            total: Arc::clone(&self.queued_bytes),
            bytes,
        })
    }

    /// Wait until `job_id` may start extracting and return the slot it must hold while it runs.
    ///
    /// Returns `None` once the job is no longer pending or running (cancelled while queued),
    /// so a cancelled job neither waits for nor takes a slot. The job keeps its queue position
    /// while it waits: the semaphore is fair and the acquire future lives across the polls.
    pub async fn acquire_execution_slot(&self, job_id: &str) -> Option<ExecutionSlot> {
        let Some(slots) = self.execution_slots.as_ref() else {
            return self.is_active(job_id).then_some(ExecutionSlot { _permit: None });
        };
        let acquire = Arc::clone(slots).acquire_owned();
        tokio::pin!(acquire);
        loop {
            if !self.is_active(job_id) {
                return None;
            }
            tokio::select! {
                permit = &mut acquire => {
                    // The router never closes the semaphore; a closed one means no limit applies.
                    let permit = permit.ok();
                    return self.is_active(job_id).then_some(ExecutionSlot { _permit: permit });
                }
                () = tokio::time::sleep(QUEUED_JOB_POLL_INTERVAL) => {}
            }
        }
    }

    fn is_active(&self, job_id: &str) -> bool {
        self.active.lock().contains_key(job_id)
    }

    /// Return the number of jobs currently in Pending or Running state.
    pub fn active_count(&self) -> usize {
        self.active.lock().len()
    }

    /// Create a new job in the store and return its ID, or `None` when
    /// [`MAX_ACTIVE_JOBS`] jobs are already pending or running.
    pub fn create_job(&self) -> Option<String> {
        let job_id = generate_job_id();
        self.create(job_id.clone(), now_rfc3339())?;
        Some(job_id)
    }

    /// Return the cancellation token of a pending or running job.
    ///
    /// Pass the returned token's clone to the extraction call (via
    /// `ExtractOptions::with_cancel`) so it observes cancellation at its
    /// next checkpoint.
    pub fn cancellation_token(&self, job_id: &str) -> Option<CancellationToken> {
        self.active.lock().get(job_id).map(|job| job.token.clone())
    }

    /// Register a new job in `Pending` state and return its initial `JobStatus`.
    ///
    /// The capacity check and the insert happen under one lock, so concurrent
    /// submissions cannot take the store above [`MAX_ACTIVE_JOBS`]. Returns `None`
    /// when the store is full.
    pub fn create(&self, job_id: String, timestamp: String) -> Option<JobStatus> {
        let status = JobStatus {
            job_id: job_id.clone(),
            state: JobState::Pending,
            created_at: timestamp.clone(),
            updated_at: timestamp,
            result: None,
            error: None,
            error_code: None,
        };
        let job = ActiveJob {
            status: status.clone(),
            token: CancellationToken::default(),
        };
        let mut active = self.active.lock();
        if active.len() >= MAX_ACTIVE_JOBS {
            return None;
        }
        active.insert(job_id, job);
        Some(status)
    }

    /// Retrieve the current status of a job by ID.
    pub fn get(&self, job_id: &str) -> Option<JobSnapshot> {
        // `active` first: a job leaves `active` only after it is in `finished`, so this
        // order never misses a job that finishes between the two lookups. ~keep
        if let Some(job) = self.active.lock().get(job_id) {
            return Some(JobSnapshot::without_result(job.status.clone()));
        }
        self.finished.get(job_id)
    }

    /// Transition a live job to the `Running` state.
    ///
    /// A finished job is no longer in `active`, so this is a no-op for it and a job
    /// cancelled before its task started stays cancelled.
    pub fn set_running(&self, job_id: &str, timestamp: String) {
        if let Some(job) = self.active.lock().get_mut(job_id) {
            job.status.state = JobState::Running;
            job.status.updated_at = timestamp;
        }
    }

    /// Mark a pending or running job as `Completed` and store its result.
    ///
    /// A no-op for a job that already finished, so a late-arriving result from a
    /// cancelled extraction cannot clobber the `Cancelled` state.
    ///
    /// The result is kept serialised. One larger than the store's byte budget cannot be
    /// retained, so the job fails instead.
    pub fn complete(&self, job_id: &str, result: serde_json::Value, timestamp: String) {
        match serde_json::value::to_raw_value(&result) {
            Ok(raw) if raw.get().len() as u64 <= self.max_result_bytes => {
                drop(result);
                let raw: Arc<RawValue> = raw.into();
                self.finish_with(job_id, false, |status| {
                    status.state = JobState::Completed;
                    status.updated_at = timestamp;
                    Some(raw)
                });
            }
            Ok(raw) => self.fail(
                job_id,
                job_error(
                    ErrorCode::Other,
                    format!(
                        "result of {} bytes exceeds the {} byte retention limit",
                        raw.get().len(),
                        self.max_result_bytes
                    ),
                ),
                timestamp,
            ),
            Err(e) => self.fail(
                job_id,
                job_error(ErrorCode::Serialization, format!("failed to serialize result: {e}")),
                timestamp,
            ),
        }
    }

    /// Mark a pending or running job as `Failed` and store the error's code and message.
    ///
    /// A no-op for a job that already finished, like [`JobStore::complete`].
    pub fn fail(&self, job_id: &str, error: ErrorResponse, timestamp: String) {
        self.finish(job_id, |status| {
            status.state = JobState::Failed;
            status.error = Some(error.message);
            status.error_code = Some(error.code);
            status.updated_at = timestamp;
            None
        });
    }

    /// Mark a pending or running job as `Failed` because its task ended without a result.
    ///
    /// Fires the job's [`CancellationToken`] first, then publishes `Failed`, under one
    /// lock: blocking extraction that outlives the task observes the cancellation, and
    /// no reader sees `Failed` or a free slot while the token is still unsignalled.
    /// A no-op for a job that already finished, like [`JobStore::fail`].
    pub fn abort(&self, job_id: &str, error: String, timestamp: String) {
        self.finish_with(job_id, true, |status| {
            status.state = JobState::Failed;
            status.error = Some(error);
            // A task ends without a result when it panics, which a synchronous request reports so.
            status.error_code = Some(ErrorCode::InternalPanic);
            status.updated_at = timestamp;
            None
        });
    }

    /// Move a live job to `finished`. A no-op once the job is no longer active.
    fn finish(&self, job_id: &str, apply: impl FnOnce(&mut JobStatus) -> Option<Arc<RawValue>>) {
        self.finish_with(job_id, false, apply);
    }

    /// Move a live job to `finished`, firing its token first when `cancel_first` is set.
    /// `apply` returns the serialised result to keep with the job, if any.
    fn finish_with(
        &self,
        job_id: &str,
        cancel_first: bool,
        apply: impl FnOnce(&mut JobStatus) -> Option<Arc<RawValue>>,
    ) {
        let mut active = self.active.lock();
        let Some(ActiveJob { mut status, token }) = active.remove(job_id) else {
            return;
        };
        if cancel_first {
            token.cancel();
        }
        let result = apply(&mut status);
        // Inserted while `active` is still locked; see `get`. ~keep
        self.finished.insert(job_id.to_string(), JobSnapshot { status, result });
    }

    /// Cancel a pending or running job.
    ///
    /// Fires the job's [`CancellationToken`] so a running extraction observes
    /// it at its next checkpoint. Jobs that already reached a terminal state
    /// (`Completed`, `Failed`, or `Cancelled`) cannot be cancelled again.
    pub fn cancel(&self, job_id: &str, timestamp: String) -> CancelOutcome {
        let mut active = self.active.lock();
        if let Some(ActiveJob { mut status, token }) = active.remove(job_id) {
            token.cancel();
            status.state = JobState::Cancelled;
            status.updated_at = timestamp;
            self.finished
                .insert(job_id.to_string(), JobSnapshot::without_result(status.clone()));
            return CancelOutcome::Cancelled(status);
        }
        drop(active);
        match self.finished.get(job_id) {
            Some(snapshot) => CancelOutcome::Conflict(snapshot.status),
            None => CancelOutcome::NotFound,
        }
    }
}

/// Outcome of a [`JobStore::cancel`] call.
#[derive(Debug, Clone)]
pub enum CancelOutcome {
    /// The job was pending or running and is now cancelled.
    Cancelled(JobStatus),
    /// The job already reached a terminal state and cannot be cancelled.
    Conflict(JobStatus),
    /// No job exists with this ID (unknown or expired).
    NotFound,
}

/// The error of a failed job.
pub(crate) fn job_error(code: ErrorCode, message: String) -> ErrorResponse {
    ErrorResponse {
        code,
        message,
        request_id: None,
    }
}

/// Generate a new unique job ID (UUID v4).
pub fn generate_job_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Return the current time formatted as RFC 3339 (ISO 8601).
pub fn now_rfc3339() -> String {
    format_rfc3339(jiff::Timestamp::now())
}

/// RFC 3339 UTC with a `+00:00` offset and fractional seconds only when non-zero.
fn format_rfc3339(ts: jiff::Timestamp) -> String {
    ts.strftime("%Y-%m-%dT%H:%M:%S%.f+00:00").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::api::types::JobState;

    #[test]
    fn test_format_rfc3339_matches_chrono_shape() {
        let whole = jiff::Timestamp::new(1_700_000_000, 0).unwrap();
        assert_eq!(format_rfc3339(whole), "2023-11-14T22:13:20+00:00");
        let frac = jiff::Timestamp::new(1_700_000_000, 123_456_789).unwrap();
        assert_eq!(format_rfc3339(frac), "2023-11-14T22:13:20.123456789+00:00");
    }

    #[test]
    fn test_now_rfc3339_is_parseable_utc() {
        let now = now_rfc3339();
        assert!(now.ends_with("+00:00"), "{now}");
        now.parse::<jiff::Timestamp>().expect("RFC 3339 timestamp");
    }

    #[test]
    fn test_create_job_is_pending() {
        let store = JobStore::new();
        let ts = "2026-05-01T12:00:00Z".to_string();
        let status = store.create("job-1".to_string(), ts.clone()).expect("slot available");
        assert_eq!(status.state, JobState::Pending);
        assert_eq!(status.job_id, "job-1");
        assert_eq!(status.created_at, ts);
    }

    #[test]
    fn test_get_existing_job() {
        let store = JobStore::new();
        store
            .create("job-2".to_string(), "2026-05-01T12:00:00Z".to_string())
            .expect("slot available");
        let got = store.get("job-2");
        assert!(got.is_some());
        assert_eq!(got.unwrap().job_id, "job-2");
    }

    #[test]
    fn test_get_missing_job_returns_none() {
        let store = JobStore::new();
        assert!(store.get("nope").is_none());
    }

    #[test]
    fn test_set_running_transitions_state() {
        let store = JobStore::new();
        store
            .create("job-3".to_string(), "2026-05-01T12:00:00Z".to_string())
            .expect("slot available");
        store.set_running("job-3", "2026-05-01T12:00:01Z".to_string());
        let status = store.get("job-3").unwrap();
        assert_eq!(status.state, JobState::Running);
    }

    #[test]
    fn test_complete_stores_result() {
        let store = JobStore::new();
        store
            .create("job-4".to_string(), "2026-05-01T12:00:00Z".to_string())
            .expect("slot available");
        store.complete(
            "job-4",
            serde_json::json!({"content": "hello"}),
            "2026-05-01T12:00:02Z".to_string(),
        );
        let status = store.get("job-4").unwrap();
        assert_eq!(status.state, JobState::Completed);
        assert_eq!(status.result_json(), Some(r#"{"content":"hello"}"#));
    }

    #[test]
    fn test_snapshot_json_splices_stored_result_into_the_job_status_shape() {
        let store = JobStore::new();
        store
            .create("job-wire".to_string(), "2026-05-01T12:00:00Z".to_string())
            .expect("slot available");
        let result = serde_json::json!({"content": "hello", "n": [1, 2]});
        store.complete("job-wire", result.clone(), "2026-05-01T12:00:02Z".to_string());

        let json = store.get("job-wire").unwrap().to_json().expect("snapshot serialises");
        let parsed: JobStatus = serde_json::from_str(&json).expect("wire form is a JobStatus");
        assert_eq!(parsed.state, JobState::Completed);
        assert_eq!(parsed.result, Some(result));
        assert!(parsed.error.is_none());

        store
            .create("job-wire-2".to_string(), "2026-05-01T12:00:00Z".to_string())
            .expect("slot available");
        let pending: serde_json::Value =
            serde_json::from_str(&store.get("job-wire-2").unwrap().to_json().unwrap()).unwrap();
        assert!(pending.get("result").is_none() && pending.get("error").is_none());
    }

    #[test]
    fn test_finished_results_are_bounded_by_bytes() {
        let store = JobStore::with_limits(JOB_TTL, u64::from(MIN_ENTRY_WEIGHT) * 4, None);
        let big = serde_json::json!({"data": "x".repeat(MIN_ENTRY_WEIGHT as usize * 3)});
        for _ in 0..20 {
            let job_id = store.create_job().expect("slot available");
            store.complete(&job_id, big.clone(), "2026-05-01T12:00:02Z".to_string());
        }
        store.finished.run_pending_tasks();

        assert!(
            store.finished.entry_count() <= 1,
            "{} results of 3 weight units fit a budget of 4",
            store.finished.entry_count()
        );
    }

    #[test]
    fn test_result_larger_than_the_budget_fails_the_job() {
        let store = JobStore::with_limits(JOB_TTL, u64::from(MIN_ENTRY_WEIGHT), None);
        let job_id = store.create_job().expect("slot available");
        store.complete(
            &job_id,
            serde_json::json!({"data": "x".repeat(MIN_ENTRY_WEIGHT as usize * 2)}),
            "2026-05-01T12:00:02Z".to_string(),
        );
        store.finished.run_pending_tasks();

        let status = store.get(&job_id).expect("the failed job is retained");
        assert_eq!(status.state, JobState::Failed);
        assert!(status.error.as_deref().is_some_and(|e| e.contains("retention limit")));
        assert!(status.result_json().is_none());
    }

    #[test]
    fn test_fail_stores_error() {
        let store = JobStore::new();
        store
            .create("job-5".to_string(), "2026-05-01T12:00:00Z".to_string())
            .expect("slot available");
        store.fail(
            "job-5",
            job_error(ErrorCode::Ocr, "OCR unavailable".to_string()),
            "2026-05-01T12:00:03Z".to_string(),
        );
        let status = store.get("job-5").unwrap();
        assert_eq!(status.state, JobState::Failed);
        assert_eq!(status.error.as_deref(), Some("OCR unavailable"));
        assert_eq!(status.error_code, Some(ErrorCode::Ocr));
        let wire: serde_json::Value = serde_json::from_str(&status.to_json().unwrap()).unwrap();
        assert_eq!(wire["error_code"], "ocr");
    }

    #[test]
    fn test_cancel_pending_job() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        assert_eq!(store.active_count(), 1);

        match store.cancel(&job_id, "2026-05-01T12:00:01Z".to_string()) {
            CancelOutcome::Cancelled(status) => assert_eq!(status.state, JobState::Cancelled),
            other => panic!("expected Cancelled, got {other:?}"),
        }
        assert_eq!(store.get(&job_id).unwrap().state, JobState::Cancelled);
        assert_eq!(store.active_count(), 0);
    }

    #[test]
    fn test_cancel_running_job_fires_token() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        store.set_running(&job_id, "2026-05-01T12:00:01Z".to_string());
        let token = store.cancellation_token(&job_id).expect("token registered on create");
        assert!(!token.is_cancelled());

        match store.cancel(&job_id, "2026-05-01T12:00:02Z".to_string()) {
            CancelOutcome::Cancelled(status) => assert_eq!(status.state, JobState::Cancelled),
            other => panic!("expected Cancelled, got {other:?}"),
        }
        assert!(token.is_cancelled(), "cancelling a running job must fire its token");
    }

    #[test]
    fn test_cancel_completed_job_is_conflict() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        store.complete(
            &job_id,
            serde_json::json!({"content": "done"}),
            "2026-05-01T12:00:01Z".to_string(),
        );

        match store.cancel(&job_id, "2026-05-01T12:00:02Z".to_string()) {
            CancelOutcome::Conflict(status) => assert_eq!(status.state, JobState::Completed),
            other => panic!("expected Conflict, got {other:?}"),
        }
        assert_eq!(
            store.get(&job_id).unwrap().state,
            JobState::Completed,
            "a conflicting cancel must not alter the job's state"
        );
    }

    #[test]
    fn test_cancel_failed_job_is_conflict() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        store.fail(
            &job_id,
            job_error(ErrorCode::Ocr, "boom".to_string()),
            "2026-05-01T12:00:01Z".to_string(),
        );

        match store.cancel(&job_id, "2026-05-01T12:00:02Z".to_string()) {
            CancelOutcome::Conflict(status) => assert_eq!(status.state, JobState::Failed),
            other => panic!("expected Conflict, got {other:?}"),
        }
    }

    #[test]
    fn test_cancel_already_cancelled_job_is_conflict() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        store.cancel(&job_id, "2026-05-01T12:00:01Z".to_string());

        match store.cancel(&job_id, "2026-05-01T12:00:02Z".to_string()) {
            CancelOutcome::Conflict(status) => assert_eq!(status.state, JobState::Cancelled),
            other => panic!("expected Conflict, got {other:?}"),
        }
    }

    #[test]
    fn test_cancel_missing_job_returns_not_found() {
        let store = JobStore::new();
        assert!(matches!(
            store.cancel("nope", "2026-05-01T12:00:00Z".to_string()),
            CancelOutcome::NotFound
        ));
    }

    #[test]
    fn test_complete_after_cancel_is_noop() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        store.cancel(&job_id, "2026-05-01T12:00:01Z".to_string());

        store.complete(
            &job_id,
            serde_json::json!({"content": "late"}),
            "2026-05-01T12:00:02Z".to_string(),
        );

        let status = store.get(&job_id).unwrap();
        assert_eq!(
            status.state,
            JobState::Cancelled,
            "a late completion must not override a cancelled job"
        );
        assert!(status.result.is_none());
    }

    #[test]
    fn test_abort_cancels_token_and_fails_job() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        let token = store.cancellation_token(&job_id).expect("token registered on create");

        store.abort(&job_id, "task ended".to_string(), "2026-05-01T12:00:01Z".to_string());

        assert!(token.is_cancelled(), "an aborted job must fire its token");
        let status = store.get(&job_id).unwrap();
        assert_eq!(status.state, JobState::Failed);
        assert_eq!(status.error.as_deref(), Some("task ended"));
        assert_eq!(status.error_code, Some(ErrorCode::InternalPanic));
        assert_eq!(store.active_count(), 0);
    }

    /// An observer that reads the finished cache without taking the active-jobs lock sees
    /// `Failed` the moment it is published; the token must already be cancelled by then.
    #[test]
    fn test_abort_cancels_token_before_failed_is_published() {
        use std::sync::Arc;
        use std::sync::mpsc;

        const OBSERVER_TIMEOUT: Duration = Duration::from_secs(5);

        for run in 0..300 {
            let store = Arc::new(JobStore::new());
            let job_id = store.create_job().expect("slot available");
            let token = store.cancellation_token(&job_id).expect("token registered on create");
            let (ready_tx, ready_rx) = mpsc::channel();

            let observer = {
                let store = Arc::clone(&store);
                let job_id = job_id.clone();
                let token = token.clone();
                std::thread::spawn(move || {
                    let deadline = web_time::Instant::now() + OBSERVER_TIMEOUT;
                    ready_tx.send(()).expect("test still waiting for observer readiness");
                    while web_time::Instant::now() < deadline {
                        if store.finished.get(&job_id).is_some() {
                            return token.is_cancelled();
                        }
                        std::thread::yield_now();
                    }
                    panic!("run {run}: abort did not publish job {job_id} before the deadline");
                })
            };
            ready_rx
                .recv_timeout(OBSERVER_TIMEOUT)
                .unwrap_or_else(|err| panic!("run {run}: observer readiness failed for job {job_id}: {err}"));
            store.abort(&job_id, "task ended".to_string(), "2026-05-01T12:00:01Z".to_string());

            assert!(
                observer.join().unwrap(),
                "run {run}: Failed was published before the token fired"
            );
        }
    }

    #[test]
    fn test_abort_after_completion_is_noop() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        let token = store.cancellation_token(&job_id).expect("token registered on create");
        store.complete(&job_id, serde_json::json!({}), "2026-05-01T12:00:01Z".to_string());

        store.abort(&job_id, "late".to_string(), "2026-05-01T12:00:02Z".to_string());

        assert!(!token.is_cancelled(), "a finished job's abort must not fire the token");
        assert_eq!(store.get(&job_id).unwrap().state, JobState::Completed);
    }

    #[test]
    fn test_fail_after_cancel_is_noop() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        store.cancel(&job_id, "2026-05-01T12:00:01Z".to_string());

        store.fail(
            &job_id,
            job_error(ErrorCode::Ocr, "late error".to_string()),
            "2026-05-01T12:00:02Z".to_string(),
        );

        let status = store.get(&job_id).unwrap();
        assert_eq!(
            status.state,
            JobState::Cancelled,
            "a late failure must not override a cancelled job"
        );
        assert!(status.error.is_none());
    }

    #[test]
    fn test_generate_job_id_is_valid_uuid() {
        let id = generate_job_id();
        assert!(!id.is_empty());
        assert!(
            uuid::Uuid::parse_str(&id).is_ok(),
            "generated job ID must be a valid UUID: {id}"
        );
    }

    #[test]
    fn test_create_job_helper() {
        let store = JobStore::new();
        let id = store.create_job().expect("slot available");
        assert!(!id.is_empty());
        let status = store.get(&id).expect("job must be created");
        assert_eq!(status.state, JobState::Pending);
    }

    #[test]
    fn test_create_job_refuses_when_store_is_full() {
        let store = JobStore::new();
        let ids: Vec<String> = (0..MAX_ACTIVE_JOBS)
            .map(|_| store.create_job().expect("slot available"))
            .collect();
        assert!(store.create_job().is_none());
        assert_eq!(store.active_count(), MAX_ACTIVE_JOBS);

        store.complete(&ids[0], serde_json::json!({}), "2026-05-01T12:00:01Z".to_string());
        assert!(store.create_job().is_some());
        assert_eq!(store.active_count(), MAX_ACTIVE_JOBS);
    }

    #[test]
    fn test_job_ttl_counts_from_finish() {
        let store = JobStore::with_limits(Duration::from_millis(50), FINISHED_BYTE_BUDGET, None);
        let job_id = store.create_job().expect("slot available");
        store.set_running(&job_id, "2026-05-01T12:00:01Z".to_string());
        std::thread::sleep(Duration::from_millis(150));

        assert_eq!(store.get(&job_id).unwrap().state, JobState::Running);
        assert_eq!(store.active_count(), 1);
        assert!(store.cancellation_token(&job_id).is_some());

        store.complete(
            &job_id,
            serde_json::json!({"content": "done"}),
            "2026-05-01T12:00:02Z".to_string(),
        );
        assert_eq!(store.get(&job_id).unwrap().state, JobState::Completed);
        assert_eq!(store.active_count(), 0);

        std::thread::sleep(Duration::from_millis(150));
        assert!(store.get(&job_id).is_none());
    }

    #[test]
    fn test_set_running_after_cancel_does_not_resurrect() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        store.cancel(&job_id, "2026-05-01T12:00:01Z".to_string());

        store.set_running(&job_id, "2026-05-01T12:00:02Z".to_string());
        store.complete(&job_id, serde_json::json!({}), "2026-05-01T12:00:03Z".to_string());

        let status = store.get(&job_id).unwrap();
        assert_eq!(status.state, JobState::Cancelled);
        assert!(status.result.is_none());
        assert_eq!(store.active_count(), 0);
    }

    #[test]
    fn test_finished_job_does_not_transition_again() {
        let store = JobStore::new();
        let job_id = store.create_job().expect("slot available");
        store.complete(&job_id, serde_json::json!({}), "2026-05-01T12:00:01Z".to_string());

        store.fail(
            &job_id,
            job_error(ErrorCode::Ocr, "late error".to_string()),
            "2026-05-01T12:00:02Z".to_string(),
        );
        store.set_running(&job_id, "2026-05-01T12:00:03Z".to_string());

        let status = store.get(&job_id).unwrap();
        assert_eq!(status.state, JobState::Completed);
        assert!(status.error.is_none());
    }

    #[test]
    fn test_finished_capacity_never_evicts_running_job() {
        let store = JobStore::with_limits(JOB_TTL, u64::from(MIN_ENTRY_WEIGHT) * 2, None);
        let running = store.create_job().expect("slot available");
        store.set_running(&running, "2026-05-01T12:00:01Z".to_string());
        let token = store.cancellation_token(&running).unwrap();

        for _ in 0..100 {
            let job_id = store.create_job().expect("slot available");
            store.complete(&job_id, serde_json::json!({}), "2026-05-01T12:00:02Z".to_string());
        }
        store.finished.run_pending_tasks();

        assert!(store.finished.entry_count() <= 2);
        assert_eq!(store.get(&running).unwrap().state, JobState::Running);
        assert_eq!(store.active_count(), 1);
        assert!(matches!(
            store.cancel(&running, "2026-05-01T12:00:03Z".to_string()),
            CancelOutcome::Cancelled(_)
        ));
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn test_job_waits_for_execution_slot_held_by_another_request() {
        let slots = Arc::new(Semaphore::new(1));
        let store = Arc::new(JobStore::with_execution_slots(Some(Arc::clone(&slots))));
        let request = Arc::clone(&slots).acquire_owned().await.expect("semaphore open");
        let job_id = store.create_job().expect("slot available");

        let waiter = {
            let store = Arc::clone(&store);
            let job_id = job_id.clone();
            tokio::spawn(async move { store.acquire_execution_slot(&job_id).await.is_some() })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!waiter.is_finished(), "a job must not run while every slot is held");
        assert_eq!(store.get(&job_id).unwrap().state, JobState::Pending);

        drop(request);
        let acquired = tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("the job takes the freed slot")
            .unwrap();
        assert!(acquired);
        assert_eq!(slots.available_permits(), 1, "the job's slot is released when it ends");
    }

    #[tokio::test]
    async fn test_jobs_never_hold_more_slots_than_the_limit() {
        let slots = Arc::new(Semaphore::new(2));
        let store = Arc::new(JobStore::with_execution_slots(Some(Arc::clone(&slots))));
        let job_ids: Vec<String> = (0..5).map(|_| store.create_job().expect("slot available")).collect();

        let mut held = Vec::new();
        for job_id in &job_ids[..2] {
            held.push(store.acquire_execution_slot(job_id).await.expect("slot available"));
        }
        assert_eq!(slots.available_permits(), 0);

        let third = tokio::time::timeout(Duration::from_millis(200), store.acquire_execution_slot(&job_ids[2])).await;
        assert!(third.is_err(), "a third job must wait while two jobs hold both slots");

        drop(held.pop());
        let slot = tokio::time::timeout(Duration::from_secs(2), store.acquire_execution_slot(&job_ids[2]))
            .await
            .expect("the third job takes the freed slot");
        assert!(slot.is_some());
        assert_eq!(slots.available_permits(), 0);
    }

    #[tokio::test]
    async fn test_job_cancelled_while_queued_gives_up_without_a_slot() {
        let slots = Arc::new(Semaphore::new(1));
        let store = Arc::new(JobStore::with_execution_slots(Some(Arc::clone(&slots))));
        let request = Arc::clone(&slots).acquire_owned().await.expect("semaphore open");
        let job_id = store.create_job().expect("slot available");

        let waiter = {
            let store = Arc::clone(&store);
            let job_id = job_id.clone();
            tokio::spawn(async move { store.acquire_execution_slot(&job_id).await.is_some() })
        };
        store.cancel(&job_id, "2026-05-01T12:00:01Z".to_string());

        let acquired = tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("a cancelled job stops waiting while every slot is still held")
            .unwrap();
        assert!(!acquired);
        drop(request);
        assert_eq!(slots.available_permits(), 1);
    }

    #[test]
    fn should_let_an_empty_queue_reserve_more_than_the_byte_budget() {
        let store = JobStore::with_execution_slots(None).with_max_queued_bytes(Some(5));

        let first = store.reserve_bytes(6).expect("an empty queue takes a job of any size");
        assert!(store.reserve_bytes(1).is_none(), "a held queue stays within the budget");
        drop(first);
        assert_eq!(store.queued_bytes(), 0);
        assert!(store.reserve_bytes(6).is_some());
    }
}

#[test]
fn test_create_job_concurrent_uniqueness() {
    use std::sync::Arc;
    use std::thread;

    let store = Arc::new(JobStore::new());
    let mut handles = vec![];

    for _ in 0..100 {
        let store_clone = Arc::clone(&store);
        handles.push(thread::spawn(move || store_clone.create_job().expect("slot available")));
    }

    let mut job_ids = std::collections::HashSet::new();
    for handle in handles {
        let id = handle.join().unwrap();
        assert!(job_ids.insert(id.clone()), "Duplicate job ID generated: {}", id);
    }

    assert_eq!(job_ids.len(), 100);
}

/// With one slot left, concurrent submissions admit exactly one job: the capacity
/// check and the insert happen under one lock, so the store never exceeds
/// `MAX_ACTIVE_JOBS`.
#[test]
fn test_concurrent_admission_fills_last_slot_once() {
    use std::sync::{Arc, Barrier};
    use std::thread;

    for _ in 0..50 {
        let store = Arc::new(JobStore::new());
        for _ in 1..MAX_ACTIVE_JOBS {
            store.create_job().expect("slot available");
        }

        let contenders = 16;
        let barrier = Arc::new(Barrier::new(contenders));
        let handles: Vec<_> = (0..contenders)
            .map(|_| {
                let store = Arc::clone(&store);
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    store.create_job()
                })
            })
            .collect();

        let admitted = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .filter(Option::is_some)
            .count();

        assert_eq!(admitted, 1, "exactly one submission may take the last slot");
        assert_eq!(store.active_count(), MAX_ACTIVE_JOBS);
    }
}

/// Regression test for a race between `cancel()` and `complete()` on the same job:
/// exactly one of them finishes the job, the active slot is released once, and when
/// `cancel()` wins it has fired the job's token.
#[test]
fn test_concurrent_cancel_and_complete_finish_once() {
    use std::sync::Arc;
    use std::thread;

    for _ in 0..200 {
        let store = Arc::new(JobStore::new());
        let job_id = store.create_job().expect("slot available");
        let token = store.cancellation_token(&job_id).unwrap();

        let store_a = Arc::clone(&store);
        let job_id_a = job_id.clone();
        let cancel_thread = thread::spawn(move || store_a.cancel(&job_id_a, "2026-05-01T12:00:01Z".to_string()));

        let store_b = Arc::clone(&store);
        let job_id_b = job_id.clone();
        let complete_thread = thread::spawn(move || {
            store_b.complete(
                &job_id_b,
                serde_json::json!({"content": "done"}),
                "2026-05-01T12:00:01Z".to_string(),
            );
        });

        let cancel_outcome = cancel_thread.join().unwrap();
        complete_thread.join().unwrap();

        assert_eq!(store.active_count(), 0);
        let final_state = store.get(&job_id).unwrap().state.clone();
        match cancel_outcome {
            CancelOutcome::Cancelled(_) => {
                assert_eq!(final_state, JobState::Cancelled);
                assert!(token.is_cancelled(), "a successful cancel must signal the worker");
            }
            CancelOutcome::Conflict(_) => assert_eq!(final_state, JobState::Completed),
            CancelOutcome::NotFound => panic!("the job must be found in one of the stores"),
        }
    }
}

/// A poll that runs while the job finishes must never see it missing: `get()` reads
/// `active` first, and a job leaves `active` only after it is in `finished`.
#[test]
fn test_concurrent_poll_never_misses_finishing_job() {
    use std::sync::{Arc, Barrier};
    use std::thread;

    for _ in 0..200 {
        let store = Arc::new(JobStore::new());
        let job_id = store.create_job().expect("slot available");
        let barrier = Arc::new(Barrier::new(2));

        let store_a = Arc::clone(&store);
        let job_id_a = job_id.clone();
        let barrier_a = Arc::clone(&barrier);
        let finish_thread = thread::spawn(move || {
            barrier_a.wait();
            store_a.complete(&job_id_a, serde_json::json!({}), "2026-05-01T12:00:01Z".to_string());
        });

        let store_b = Arc::clone(&store);
        let job_id_b = job_id.clone();
        let poll_thread = thread::spawn(move || {
            barrier.wait();
            loop {
                let status = store_b
                    .get(&job_id_b)
                    .expect("a live or finished job is always visible");
                if status.state == JobState::Completed {
                    break;
                }
            }
        });

        finish_thread.join().unwrap();
        poll_thread.join().unwrap();
    }
}
