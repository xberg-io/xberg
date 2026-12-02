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

/// How long the server may take to print its readiness marker. Model loading happens on the first
/// request, so this covers interpreter and import time only.
const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

/// Keep only the tail of a server's stderr for error messages.
const STDERR_TAIL_BYTES: usize = 4000;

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
    /// Set when the server failed; later requests keep failing instead of silently spawning a new
    /// (cold) child into the middle of a measured run. ~keep
    failure: Option<String>,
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
    /// Request-scoped settings baked into the child at spawn (OCR language).
    key: Option<String>,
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
    async fn spawn(adapter: &SubprocessAdapter, args: &[String], key: Option<String>) -> Result<Self> {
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
        request: &str,
        timeout: Duration,
        sample_interval: Duration,
        operation: &str,
    ) -> Result<WarmExchange> {
        let monitor = ResourceMonitor::new_for_pid(self.pid);
        monitor.prepare().await;
        monitor.activate(sample_interval).await;

        let start = Instant::now();
        let written = async {
            self.stdin.write_all(request.as_bytes()).await?;
            self.stdin.write_all(b"\n").await?;
            self.stdin.flush().await
        }
        .await;
        if let Err(error) = written {
            let detail = self.failure_detail(adapter).await;
            self.kill();
            let _ = monitor.stop().await;
            return Err(Error::Benchmark(format!(
                "Failed to send {operation} to {} warm server: {error}{detail}",
                adapter.name
            )));
        }

        let line = tokio::time::timeout(timeout, self.stdout.next_line()).await;
        let duration = start.elapsed();
        let resource_stats = self.finish_resources(monitor).await;

        match line {
            Ok(Ok(Some(line))) => Ok(WarmExchange {
                response: line,
                duration,
                resource_stats,
            }),
            Ok(Ok(None)) => {
                let detail = self.failure_detail(adapter).await;
                self.kill();
                Err(Error::Benchmark(format!(
                    "{} warm server closed its stdout during a request (process died?); \
                     no further requests are attributed a time{detail}",
                    adapter.name
                )))
            }
            Ok(Err(error)) => {
                let detail = self.failure_detail(adapter).await;
                self.kill();
                Err(Error::Benchmark(format!(
                    "Failed to read {operation} from {} warm server: {error}{detail}",
                    adapter.name
                )))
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
                Err(Error::Timeout(format!(
                    "{} warm server exceeded {timeout:?} for one {operation}{detail}",
                    adapter.name
                )))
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

fn same_key(left: Option<&str>, right: Option<&str>) -> bool {
    left == right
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

    /// Send one request over the retained server, spawning it (and running the first request as
    /// the discarded warmup) when needed. The returned duration is the request round trip only;
    /// spawn/readiness/warmup time is recorded once as the server's cold start.
    pub(super) async fn warm_server_exchange(
        &self,
        batch: bool,
        key: Option<&str>,
        request: String,
        timeout: Duration,
        fixed_interval_ms: u64,
        operation: &str,
    ) -> Result<WarmExchange> {
        let mut args = self.warm_server_args(batch)?.to_vec();
        if !batch && let Some(language_arg) = self.ocr_language_forward_arg(key) {
            // The single-file server builds its converter once, so the fixture's OCR language is
            // a spawn-time setting; the batch server receives it per request instead. ~keep
            args.push(language_arg);
        }
        let sample_interval = Duration::from_millis(fixed_interval_ms);
        let mut state = self.warm_server_state.lock().await;
        if let Some(failure) = &state.failure {
            return Err(Error::Benchmark(failure.clone()));
        }

        if state
            .session
            .as_ref()
            .is_some_and(|session| !same_key(session.key.as_deref(), key))
            && let Some(session) = state.session.take()
        {
            session.shutdown().await;
        }

        let started = Instant::now();
        let mut session = match state.session.take() {
            Some(session) => session,
            None => {
                let mut session = match WarmSession::spawn(self, &args, key.map(str::to_string)).await {
                    Ok(session) => session,
                    Err(error) => {
                        state.failure = Some(error.to_string());
                        return Err(error);
                    }
                };
                let exchange = session
                    .exchange(self, &request, timeout, sample_interval, operation)
                    .await;
                let cold_start = started.elapsed();
                if state.cold_start.is_none() {
                    state.cold_start = Some(cold_start);
                }
                match exchange {
                    Ok(exchange) => {
                        state.session = Some(session);
                        return Ok(exchange);
                    }
                    Err(error) => {
                        session.shutdown().await;
                        state.failure = Some(error.to_string());
                        return Err(error);
                    }
                }
            }
        };

        let exchange = session
            .exchange(self, &request, timeout, sample_interval, operation)
            .await;
        match exchange {
            Ok(exchange) => {
                state.session = Some(session);
                Ok(exchange)
            }
            Err(error) => {
                session.shutdown().await;
                state.failure = Some(error.to_string());
                Err(error)
            }
        }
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
        })
        .to_string();
        let interval_ms = crate::monitoring::adaptive_sampling_interval_ms(file_size);

        let started = Instant::now();
        let exchange = match self
            .warm_server_exchange(
                false,
                ocr_language,
                request,
                timeout,
                interval_ms,
                "single-file request",
            )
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
        let ocr_enabled = self.configured_ocr_status == Some(crate::types::OcrStatus::Used);
        let key = ocr_languages.iter().flatten().next().map(String::as_str);
        let mut request = serde_json::json!({
            "paths": paths,
            "ocr": ocr_enabled || force_ocr,
            "format": output_format.to_string(),
        });
        if let Some(language) = key {
            request["ocr_language"] = serde_json::Value::String(language.to_string());
        }
        let total_file_size = file_paths
            .iter()
            .filter_map(|path| std::fs::metadata(path).ok())
            .map(|metadata| metadata.len())
            .sum();
        let interval_ms = crate::monitoring::adaptive_sampling_interval_ms(total_file_size);

        let exchange = self
            .warm_server_exchange(true, key, request.to_string(), timeout, interval_ms, "batch request")
            .await?;
        Ok(super::support::SubprocessExecution {
            stdout: exchange.response,
            duration: exchange.duration,
            resource_stats: exchange.resource_stats,
            error: None,
        })
    }
}
