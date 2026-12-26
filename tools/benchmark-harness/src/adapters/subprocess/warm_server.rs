//! Persistent warm-server execution for adapters that expose a request/response protocol.
//!
//! A [`WarmServerSpec`] opts an adapter out of one-fresh-process-per-measurement. The server is
//! spawned once, must print a readiness marker, and then answers one request line with one JSON
//! line on a retained child. The cold start (spawn through readiness plus one discarded warmup
//! request) is recorded on the side; measured request round-trips never include it.

use crate::monitoring::{ResourceMonitor, ResourceStats};
use crate::types::{MemoryMethod, OutputFormat};
use crate::{Error, Result};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use super::SubprocessAdapter;
use super::support::extractor_failure;

/// How long the server may take to print its readiness marker. Model loading happens on the first
/// request, so this covers interpreter and import time only.
const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

/// Keep only the tail of a server's stderr for error messages.
const STDERR_TAIL_BYTES: usize = 4000;

/// Protocol field stamped into every request and echoed in its reply, so a stray stdout line can
/// never be read as the answer to a different request. ~keep
const REQUEST_ID_FIELD: &str = "_request_id";

/// A persistent server mode exposed by an adapter's wrapper script.
pub(super) struct WarmServerSpec {
    /// Full argument list selecting the single-file server mode.
    single_args: Vec<String>,
    /// Full argument list selecting the batch server mode, when the wrapper exposes one.
    batch_args: Option<Vec<String>>,
    /// Line printed on stdout once the server accepts requests.
    readiness_marker: String,
    /// Deadline for the readiness handshake.
    startup_timeout: Duration,
}

impl WarmServerSpec {
    pub(super) fn new(single_args: Vec<String>, batch_args: Option<Vec<String>>) -> Self {
        Self {
            single_args,
            batch_args,
            readiness_marker: "READY".to_string(),
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
        }
    }
}

/// The retained server child plus the one cold-start duration recorded across its lifetime.
#[derive(Default)]
pub(super) struct WarmServerState {
    session: Option<WarmSession>,
    cold_start: Option<Duration>,
    /// Monotonic id stamped into every request on this adapter.
    next_request_id: u64,
    /// Set when the server could not be spawned, so later requests stop retrying an unavailable
    /// process. Request-level failures (timeout, protocol, process death) kill the child but do
    /// not poison the lane: the next request spawns a fresh child and re-warms it before the
    /// measured exchange. ~keep
    failure: Option<StoredFailure>,
}

/// A spawn-phase failure worth remembering across requests: retrying it for every fixture would
/// only repeat the same startup wait. The kind is preserved so later rows stay accountable to the
/// same cause rather than turning into harness errors. ~keep
#[derive(Clone)]
enum StoredFailure {
    Timeout(String),
    Benchmark(String),
}

impl StoredFailure {
    fn from_error(error: &Error) -> Self {
        match error {
            Error::Timeout(message) => Self::Timeout(message.clone()),
            other => Self::Benchmark(other.to_string()),
        }
    }

    fn to_error(&self) -> Error {
        match self {
            Self::Timeout(message) => Error::Timeout(message.clone()),
            Self::Benchmark(message) => Error::Benchmark(message.clone()),
        }
    }
}

/// One request's response: the JSON line, its round-trip wall time, and the child's resource use
/// during that round trip.
pub(super) struct WarmExchange {
    pub(super) response: String,
    pub(super) duration: Duration,
    pub(super) resource_stats: ResourceStats,
}

struct WarmSession {
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    pid: u32,
    /// Last bytes of the child's stderr, for error messages.
    stderr_tail: Arc<Mutex<String>>,
    stderr_task: tokio::task::JoinHandle<()>,
    /// Request-scoped settings baked into the child at spawn.
    key: WarmSessionKey,
}

/// Request-scoped settings baked into a retained child at spawn. A child may only be reused for a
/// request that matches every field: the protocol mode (single-file vs batch), the effective OCR
/// toggle, and — for single-file only — the OCR language. Batch requests carry their OCR language
/// in the request body, so it is deliberately not part of that key. ~keep
#[derive(Clone, PartialEq, Eq)]
struct WarmSessionKey {
    batch: bool,
    ocr: bool,
    language: Option<String>,
}

impl WarmSessionKey {
    fn batch() -> Self {
        Self {
            batch: true,
            ocr: false,
            language: None,
        }
    }
}

/// Set the readiness deadline (tests use a short one instead of the 120s default).
#[cfg(test)]
impl SubprocessAdapter {
    pub(crate) fn with_warm_server_startup_timeout(mut self, timeout: Duration) -> Self {
        if let Some(spec) = self.warm_server.as_mut() {
            spec.startup_timeout = timeout;
        }
        self
    }
}

impl WarmSession {
    async fn spawn(adapter: &SubprocessAdapter, args: &[String], key: WarmSessionKey) -> Result<Self> {
        let mut cmd = Command::new(&adapter.command);
        if let Some(dir) = &adapter.working_dir {
            cmd.current_dir(dir);
        }
        cmd.args(args);
        for (name, value) in &adapter.env {
            cmd.env(name, value);
        }
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd
            .spawn()
            .map_err(|error| Error::Benchmark(format!("Failed to spawn {} warm server: {error}", adapter.name)))?;
        let pid = child.id().ok_or_else(|| {
            Error::Benchmark(format!(
                "Spawned {} warm server but could not read its process id",
                adapter.name
            ))
        })?;
        let pipes_error =
            |what: &str| Error::Benchmark(format!("Failed to attach {} warm server {what}", adapter.name));
        let stdin = child.stdin.take().ok_or_else(|| pipes_error("stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| pipes_error("stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| pipes_error("stderr"))?;

        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_task = tokio::spawn(drain_stderr(stderr, Arc::clone(&stderr_tail)));

        let mut session = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout).lines(),
            pid,
            stderr_tail,
            stderr_task,
            key,
        };
        session.await_readiness(adapter).await?;
        Ok(session)
    }

    async fn await_readiness(&mut self, adapter: &SubprocessAdapter) -> Result<()> {
        let Some(spec) = adapter.warm_server.as_ref() else {
            return Ok(());
        };
        let deadline = Instant::now() + spec.startup_timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(remaining, self.stdout.next_line()).await {
                Err(_) => {
                    self.kill();
                    let detail = self.failure_detail(adapter).await;
                    return Err(Error::Timeout(format!(
                        "{} warm server did not print '{}' within {:?}{detail}",
                        adapter.name, spec.readiness_marker, spec.startup_timeout
                    )));
                }
                Ok(Ok(Some(line))) if line.trim() == spec.readiness_marker => return Ok(()),
                Ok(Ok(Some(_))) => continue,
                Ok(Ok(None)) => {
                    let detail = self.failure_detail(adapter).await;
                    self.kill();
                    return Err(Error::Benchmark(format!(
                        "{} warm server exited before printing '{}'{}",
                        adapter.name, spec.readiness_marker, detail
                    )));
                }
                Ok(Err(error)) => {
                    let detail = self.failure_detail(adapter).await;
                    self.kill();
                    return Err(Error::Benchmark(format!(
                        "Failed to read {} warm server readiness: {error}{detail}",
                        adapter.name
                    )));
                }
            }
        }
    }

    async fn exchange(
        &mut self,
        adapter: &SubprocessAdapter,
        request_id: u64,
        request: &str,
        timeout: Duration,
        sample_interval: Duration,
        operation: &str,
    ) -> Result<WarmExchange> {
        let monitor = ResourceMonitor::new_for_pid(self.pid);
        monitor.prepare().await;
        monitor.activate(sample_interval).await;

        let deadline = Instant::now() + timeout;
        let start = Instant::now();
        let written = tokio::time::timeout(deadline.saturating_duration_since(start), async {
            self.stdin.write_all(request.as_bytes()).await?;
            self.stdin.write_all(b"\n").await?;
            self.stdin.flush().await
        })
        .await;
        match written {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let detail = self.failure_detail(adapter).await;
                self.kill();
                let _ = monitor.stop().await;
                return Err(extractor_failure(format!(
                    "Failed to send {operation} to {} warm server: {error}{detail}",
                    adapter.name
                )));
            }
            Err(_) => {
                // A child that stops reading stdin leaves a large request blocked in `write_all`;
                // kill it so the deadline covers writing as well as the reply. ~keep
                self.kill();
                let _ = monitor.stop().await;
                return Err(Error::Timeout(format!(
                    "{} warm server exceeded {timeout:?} writing one {operation}",
                    adapter.name
                )));
            }
        }

        let reply = self
            .await_reply(adapter, request_id, deadline, timeout, operation)
            .await;
        let duration = start.elapsed();
        let resource_stats = self.finish_resources(monitor).await;

        reply.map(|response| WarmExchange {
            response,
            duration,
            resource_stats,
        })
    }

    /// Read stdout until the reply stamped with `request_id` arrives. Stray lines (a library write
    /// to the protocol channel, or a reply to an earlier request) are discarded rather than taken
    /// as this request's answer.
    async fn await_reply(
        &mut self,
        adapter: &SubprocessAdapter,
        request_id: u64,
        deadline: Instant,
        timeout: Duration,
        operation: &str,
    ) -> Result<String> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(remaining, self.stdout.next_line()).await {
                Ok(Ok(Some(line))) => {
                    if reply_matches(&line, request_id) {
                        return Ok(line);
                    }
                    tracing::debug!(
                        framework = %adapter.name,
                        request_id,
                        line = %line.chars().take(200).collect::<String>(),
                        "discarding unexpected warm-server stdout line"
                    );
                }
                Ok(Ok(None)) => {
                    let detail = self.failure_detail(adapter).await;
                    self.kill();
                    return Err(extractor_failure(format!(
                        "{} warm server closed its stdout during a request (process died?); \
                         no further requests are attributed a time{detail}",
                        adapter.name
                    )));
                }
                Ok(Err(error)) => {
                    let detail = self.failure_detail(adapter).await;
                    self.kill();
                    return Err(extractor_failure(format!(
                        "Failed to read {operation} from {} warm server: {error}{detail}",
                        adapter.name
                    )));
                }
                Err(_) => {
                    // Kill before reporting so a hung server never delays the timeout by the
                    // diagnostic wait, and never survives to be reused. ~keep
                    self.kill();
                    let tail = self.stderr_tail.lock().await;
                    let tail = tail.trim();
                    let detail = if tail.is_empty() {
                        String::new()
                    } else {
                        format!("\nlast {} stderr (tail):\n{tail}", adapter.name)
                    };
                    return Err(Error::Timeout(format!(
                        "{} warm server exceeded {timeout:?} for one {operation}{detail}",
                        adapter.name
                    )));
                }
            }
        }
    }

    /// Per-request resource stats. A request that finishes before the first sample falls back to a
    /// synchronous snapshot taken after the timed interval has already closed, so its 50ms CPU
    /// measurement gap never inflates the request's wall time. ~keep
    async fn finish_resources(&self, monitor: ResourceMonitor) -> ResourceStats {
        let baseline = monitor.baseline_memory().await;
        let samples = monitor.stop().await;
        let snapshots = monitor.get_snapshots().await;
        let mut stats = ResourceMonitor::calculate_stats(&samples, &snapshots, baseline);
        if stats.sample_count == 0 {
            let pid = self.pid;
            if let Ok(Ok(sample)) =
                tokio::task::spawn_blocking(move || ResourceMonitor::new_for_pid(pid).snapshot_current_memory()).await
            {
                stats = ResourceStats {
                    baseline_memory_bytes: baseline,
                    peak_memory_bytes: sample.memory_bytes,
                    peak_memory_delta_bytes: sample.memory_bytes.saturating_sub(baseline),
                    memory_method: MemoryMethod::Sampled,
                    p50_memory_bytes: sample.memory_bytes,
                    p95_memory_bytes: sample.memory_bytes,
                    p99_memory_bytes: sample.memory_bytes,
                    avg_cpu_percent: sample.cpu_percent,
                    sample_count: 1,
                    ..Default::default()
                };
            }
        }
        stats
    }

    /// Terminate the whole process group and wait for the direct child so no zombie survives.
    fn kill(&mut self) {
        #[cfg(unix)]
        SubprocessAdapter::kill_process_group(Some(self.pid));
        let _ = self.child.start_kill();
        self.stderr_task.abort();
    }

    async fn failure_detail(&mut self, adapter: &SubprocessAdapter) -> String {
        let status = match tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await {
            Ok(Ok(status)) => format!("; server exit status: {status}"),
            _ => String::new(),
        };
        let tail = self.stderr_tail.lock().await;
        let tail = tail.trim();
        if tail.is_empty() {
            status
        } else {
            format!("{status}\nlast {} stderr (tail):\n{tail}", adapter.name)
        }
    }

    async fn shutdown(mut self) {
        self.kill();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
        let _ = self.stderr_task.await;
    }
}

/// Drain a child's stderr into a bounded tail so an error can quote why the server died.
async fn drain_stderr(mut stderr: tokio::process::ChildStderr, tail: Arc<Mutex<String>>) {
    let mut buffer = [0_u8; 4096];
    loop {
        match stderr.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let mut guard = tail.lock().await;
                guard.push_str(&String::from_utf8_lossy(&buffer[..read]));
                if guard.len() > STDERR_TAIL_BYTES {
                    let mut cut = guard.len() - STDERR_TAIL_BYTES;
                    while cut < guard.len() && !guard.is_char_boundary(cut) {
                        cut += 1;
                    }
                    guard.drain(..cut);
                }
            }
        }
    }
}

/// True when `line` is the reply stamped with `request_id`. Lines that are not protocol JSON (a
/// library write to stdout) never match.
fn reply_matches(line: &str, request_id: u64) -> bool {
    serde_json::from_str::<serde_json::Value>(line)
        .ok()
        .and_then(|parsed| parsed.get(REQUEST_ID_FIELD).and_then(serde_json::Value::as_u64))
        == Some(request_id)
}

/// Serialize `request` with its protocol id.
fn stamp_request(request: &serde_json::Value, request_id: u64) -> String {
    let mut stamped = request.clone();
    stamped[REQUEST_ID_FIELD] = serde_json::json!(request_id);
    stamped.to_string()
}

impl SubprocessAdapter {
    /// True when this adapter runs through a retained request/response server.
    pub(super) fn has_warm_server(&self) -> bool {
        self.warm_server.is_some()
    }

    /// Cold start recorded when the server was spawned (spawn through readiness plus one
    /// discarded warmup request), if it has been spawned.
    pub(super) async fn warm_server_cold_start(&self) -> Option<Duration> {
        self.warm_server_state.lock().await.cold_start
    }

    /// Stop the retained child, if any. Called from `teardown` so a benchmark run never leaves a
    /// server running.
    pub(super) async fn shutdown_warm_server(&self) {
        let mut state = self.warm_server_state.lock().await;
        let session = state.session.take();
        state.failure = None;
        drop(state);
        if let Some(session) = session {
            session.shutdown().await;
        }
    }

    pub(super) fn warm_server_args(&self, batch: bool) -> Result<&[String]> {
        let spec = self
            .warm_server
            .as_ref()
            .ok_or_else(|| Error::Config(format!("framework '{}' has no warm server mode", self.name)))?;
        match (batch, spec.batch_args.as_deref()) {
            (false, _) => Ok(&spec.single_args),
            (true, Some(args)) => Ok(args),
            (true, None) => Err(Error::Config(format!(
                "framework '{}' has no warm batch server mode",
                self.name
            ))),
        }
    }

    /// Send one request over the retained server. A new child (first use, key change, or after a
    /// request-level failure killed the previous one) always receives one discarded request before
    /// the measured one, so a measured exchange never pays first-request work. The returned
    /// duration is the measured round trip only; spawn/readiness/warmup time is recorded once as
    /// the server's cold start.
    pub(super) async fn warm_server_exchange(
        &self,
        batch: bool,
        ocr_language: Option<&str>,
        force_ocr: bool,
        request: serde_json::Value,
        timeout: Duration,
        fixed_interval_ms: u64,
    ) -> Result<WarmExchange> {
        let operation = if batch { "batch request" } else { "single-file request" };
        let key = if batch {
            WarmSessionKey::batch()
        } else {
            WarmSessionKey {
                batch: false,
                ocr: self.configured_ocr_status == Some(crate::types::OcrStatus::Used)
                    || (force_ocr && !self.ignore_fixture_force_ocr),
                language: ocr_language.map(str::to_string),
            }
        };
        let mut args = self.warm_server_args(batch)?.to_vec();
        if !batch {
            // The single-file server builds its converter once, so OCR enablement and language are
            // spawn-time settings (the batch server receives them per request instead). ~keep
            args = self.request_args_from(&args, force_ocr);
            if let Some(language_arg) = self.ocr_language_forward_arg(ocr_language) {
                args.push(language_arg);
            }
        }
        let sample_interval = Duration::from_millis(fixed_interval_ms);
        let mut state = self.warm_server_state.lock().await;
        if let Some(failure) = &state.failure {
            return Err(failure.to_error());
        }

        if state.session.as_ref().is_some_and(|session| session.key != key)
            && let Some(session) = state.session.take()
        {
            session.shutdown().await;
        }

        let request_id = state.next_request_id;
        state.next_request_id += 1;
        let measured_request = stamp_request(&request, request_id);

        let mut session = match state.session.take() {
            Some(session) => session,
            None => {
                match self
                    .spawn_warmed_session(&mut state, &args, key.clone(), &request, timeout, sample_interval)
                    .await
                {
                    Ok(session) => session,
                    Err(error) => return Err(error),
                }
            }
        };

        let exchange = session
            .exchange(self, request_id, &measured_request, timeout, sample_interval, operation)
            .await;
        match exchange {
            Ok(exchange) => {
                state.session = Some(session);
                Ok(exchange)
            }
            Err(error) => {
                // The child is already killed. Do not poison later requests: the next one spawns
                // a fresh child and re-warms it, so the failure stays accountable to this row
                // instead of turning every later fixture into a harness error. ~keep
                session.shutdown().await;
                Err(error)
            }
        }
    }

    /// Spawn a child and run one discarded request over it, so the following measured exchange
    /// never pays first-request work (model load). A spawn failure is remembered so later requests
    /// do not repeat the startup wait; a failed warmup exchange belongs to the calling row only.
    async fn spawn_warmed_session(
        &self,
        state: &mut WarmServerState,
        args: &[String],
        key: WarmSessionKey,
        request: &serde_json::Value,
        timeout: Duration,
        sample_interval: Duration,
    ) -> Result<WarmSession> {
        let started = Instant::now();
        let mut session = match WarmSession::spawn(self, args, key).await {
            Ok(session) => session,
            Err(error) => {
                state.failure = Some(StoredFailure::from_error(&error));
                return Err(error);
            }
        };
        let readiness = started.elapsed();
        let warmup_id = state.next_request_id;
        state.next_request_id += 1;
        let warmup_request = stamp_request(request, warmup_id);
        let warmup = session
            .exchange(
                self,
                warmup_id,
                &warmup_request,
                timeout,
                sample_interval,
                "warmup request",
            )
            .await;
        let warmup = match warmup {
            Ok(warmup) => warmup,
            Err(error) => {
                session.shutdown().await;
                return Err(error);
            }
        };
        // End at the reply, not after the post-reply resource collection. ~keep
        if state.cold_start.is_none() {
            state.cold_start = Some(readiness + warmup.duration);
        }
        Ok(session)
    }

    /// Single-file extraction through the warm server. The response payload has the same shape
    /// as the cold wrapper's, so parsing and result assembly are shared.
    pub(super) async fn extract_warm_server_impl(
        &self,
        file_path: &std::path::Path,
        timeout: Duration,
        force_ocr: bool,
        ocr_language: Option<&str>,
        output_format: OutputFormat,
    ) -> Result<crate::types::BenchmarkResult> {
        let timeout = self.effective_timeout(timeout);
        let file_size = std::fs::metadata(file_path).map_err(Error::Io)?.len();
        let absolute_path = if file_path.is_absolute() {
            file_path.to_path_buf()
        } else {
            std::env::current_dir().map_err(Error::Io)?.join(file_path)
        };
        let request = serde_json::json!({
            "path": absolute_path.to_string_lossy(),
            "format": output_format.to_string(),
        });
        let interval_ms = crate::monitoring::adaptive_sampling_interval_ms(file_size);

        let started = Instant::now();
        let exchange = match self
            .warm_server_exchange(false, ocr_language, force_ocr, request, timeout, interval_ms)
            .await
        {
            Ok(exchange) => exchange,
            Err(error) => {
                return Ok(self.build_failure_result(
                    file_path,
                    file_size,
                    started.elapsed(),
                    &ResourceStats::default(),
                    &error,
                    output_format,
                ));
            }
        };
        let parsed = match self.parse_output(&exchange.response) {
            Ok(parsed) => parsed,
            Err(error) => {
                return Ok(self.build_failure_result(
                    file_path,
                    file_size,
                    exchange.duration,
                    &exchange.resource_stats,
                    &error,
                    output_format,
                ));
            }
        };
        self.assemble_single_result(super::single_exec::SingleResultInputs {
            file_path,
            file_size,
            force_ocr,
            output_format,
            parsed,
            duration: exchange.duration,
            resource_stats: exchange.resource_stats,
        })
    }

    /// Batch extraction through the warm server. Returns the cold batch path's
    /// `SubprocessExecution` shape with the request round trip as its duration.
    pub(super) async fn execute_warm_server_batch(
        &self,
        file_paths: &[&std::path::Path],
        timeout: Duration,
        force_ocr: bool,
        ocr_languages: &[Option<String>],
        output_format: OutputFormat,
    ) -> Result<super::support::SubprocessExecution> {
        let cwd = std::env::current_dir().map_err(Error::Io)?;
        let paths: Vec<String> = file_paths
            .iter()
            .map(|path| {
                let absolute = if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    cwd.join(path)
                };
                absolute.to_string_lossy().into_owned()
            })
            .collect();
        // The cold path rejects a batch whose documents need different OCR languages; the warm
        // server would otherwise silently apply the first language to every file. ~keep
        self.batch_ocr_language_forward_arg(ocr_languages)?;
        let ocr_enabled = self.configured_ocr_status == Some(crate::types::OcrStatus::Used);
        let language = ocr_languages.iter().flatten().next().map(String::as_str);
        let mut request = serde_json::json!({
            "paths": paths,
            "ocr": ocr_enabled || force_ocr,
            "format": output_format.to_string(),
        });
        if let Some(language) = language {
            request["ocr_language"] = serde_json::Value::String(language.to_string());
        }
        let total_file_size = file_paths
            .iter()
            .filter_map(|path| std::fs::metadata(path).ok())
            .map(|metadata| metadata.len())
            .sum();
        let interval_ms = crate::monitoring::adaptive_sampling_interval_ms(total_file_size);

        // The batch server receives the OCR language per request, so the session is not keyed on
        // it: changing the language must not tear down a process whose models are language
        // agnostic and would otherwise pay the reload as measured work. ~keep
        let started = Instant::now();
        let exchange = self
            .warm_server_exchange(true, None, false, request, timeout, interval_ms)
            .await;
        let exchange = match exchange {
            Ok(exchange) => exchange,
            Err(error) => {
                // Mirror the cold batch path: hand the error to `extract_batch_impl` so it builds
                // one accountable failure row per input instead of aborting the whole run. ~keep
                return Ok(super::support::SubprocessExecution {
                    stdout: String::new(),
                    duration: started.elapsed(),
                    resource_stats: crate::monitoring::ResourceStats::default(),
                    error: Some(error),
                });
            }
        };
        Ok(super::support::SubprocessExecution {
            stdout: exchange.response,
            duration: exchange.duration,
            resource_stats: exchange.resource_stats,
            error: None,
        })
    }
}
