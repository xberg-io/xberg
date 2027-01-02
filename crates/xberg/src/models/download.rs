//! Shared utilities for resolving and verifying model artifacts from Hugging Face Hub.

/// Hub repository that holds the PaddleOCR, table-structure and orientation models.
///
/// Every reader and downloader of that repository takes its coordinates from here, so a cache that
/// one of them fills is the cache that the others read. ~keep
#[cfg(any(paddle_ocr, layout_detection, all(auto_rotate, any(feature = "ocr", sceptre_ocr))))]
pub(crate) const PADDLE_MODELS_REPO_ID: &str = "xberg-io/paddleocr-onnx-models";

/// The one immutable revision of [`PADDLE_MODELS_REPO_ID`]. It is the newest revision, because the
/// PP-OCRv6 recognition checksums in the PaddleOCR manifest belong to it; every other file is
/// identical between it and the older pin. ~keep
#[cfg(any(paddle_ocr, layout_detection, all(auto_rotate, any(feature = "ocr", sceptre_ocr))))]
pub(crate) const PADDLE_MODELS_REVISION: &str = "bc5ec866cf0e798e667808dfa51b0ba8ad0dafc8";

use std::time::Duration;

#[cfg(model_download)]
use sha2::{Digest, Sha256};
#[cfg(model_download)]
use std::io::Read;
#[cfg(model_download)]
use std::path::Path;
#[cfg(model_download)]
use std::path::PathBuf;

/// Why a model artifact could not be resolved, fetched or verified.
///
/// String-returning callers keep using `?`: the conversion yields the `Display` text.
// Without a `model_download` feature only the watchdog compiles, which builds two of these. ~keep
#[cfg_attr(not(model_download), allow(dead_code))]
#[derive(Debug, thiserror::Error)]
pub(crate) enum ModelDownloadError {
    /// Offline mode forbids the network request that would be needed.
    #[error("{0}")]
    Offline(String),
    /// A download or a lock wait ran past its deadline.
    #[error("{0}")]
    Timeout(String),
    /// hf-hub or its HTTP client failed.
    #[error("{context}: {source}")]
    Transport {
        context: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
    /// The file does not hold the pinned bytes.
    #[error("{0}")]
    Checksum(String),
    /// The model-cache lock could not be taken.
    #[error("{context}: {source}")]
    Lock {
        context: String,
        #[source]
        source: std::io::Error,
    },
    /// A checksum pin or manifest is malformed.
    #[error("{0}")]
    InvalidManifest(String),
    /// The cache is in a state that cannot be repaired.
    #[error("{0}")]
    Cache(String),
    /// The download thread ended without a result.
    #[error("{0}")]
    Worker(String),
}

impl From<ModelDownloadError> for String {
    fn from(error: ModelDownloadError) -> Self {
        error.to_string()
    }
}

/// Default wall-clock ceiling for a single model-file download. This is a *total* deadline covering
/// the whole transfer, so it stays generous — a cold GB-scale model legitimately takes minutes — and
/// serves only as a final backstop; override with `XBERG_MODEL_DOWNLOAD_TIMEOUT_SECS`. Fast failure
/// on a dead/blackholed network comes instead from the bounded `connect_timeout` and lowered retry
/// count on the client built by [`hf_client_builder`], not from shortening this deadline (which would
/// break legitimate slow downloads).
const DEFAULT_MODEL_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// Default longest silence tolerated between two reads of a response on the client built by
/// [`hf_client_builder`]; override with `XBERG_MODEL_DOWNLOAD_READ_TIMEOUT_SECS`. It resets on every
/// read, so it does not limit how long a slow but moving transfer may take.
#[cfg(model_download)]
const DEFAULT_MODEL_DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);

#[cfg(all(any(windows, test), model_download))]
static QUARANTINE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Per-connect ceiling for HuggingFace requests. On a host that advertises an IPv6 default route but
/// blackholes IPv6 (common corporate config), a connect to an AAAA address otherwise parks in TCP
/// `SYN_SENT` until the OS SYN timeout (~75 s) with no happy-eyeballs/IPv4 race — see #1249. Bounding
/// the connect lets hf-hub's retry fail over quickly instead of burning the total deadline.
#[cfg(model_download)]
const HF_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Max connect/transient retry attempts for HuggingFace requests. hf-hub's default is 5, which
/// multiplies a blackholed-connect stall fivefold. Lowering it bounds *both* hf-hub retry loops —
/// the metadata `HEAD` (via hf-hub's internal, non-overridable client) and the blob `GET` — since
/// they share one `RetryConfig`. Two attempts still tolerate a single transient blip.
#[cfg(model_download)]
const HF_MAX_RETRY_ATTEMPTS: usize = 2;

/// A DNS resolver that orders IPv4 (`A`-record) addresses ahead of IPv6 (`AAAA`) ones.
///
/// This is the IPv4 fallback for #1249: on hosts that advertise an IPv6 default route but blackhole
/// IPv6, the default resolution order can hand the connector an `AAAA` address first, which then
/// stalls in `SYN_SENT`. Returning IPv4 first lets the connector reach a dual-stack host over IPv4,
/// while still returning `AAAA` addresses afterwards so genuinely IPv6-only hosts (which resolve to
/// `AAAA` only) keep working — unlike binding an IPv4 `local_address`, which would break them.
/// Resolution runs on a blocking thread because `getaddrinfo` is synchronous; DNS itself is not the
/// blackholed path (that's the TCP connect), so this stays fast.
#[cfg(model_download)]
#[derive(Debug, Default)]
struct Ipv4FirstResolver;

#[cfg(model_download)]
impl reqwest::dns::Resolve for Ipv4FirstResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            // Port 0 is a placeholder; reqwest overrides it with the request's real port. ~keep
            let mut addrs = tokio::task::spawn_blocking(move || {
                std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), 0_u16))
                    .map(|iter| iter.collect::<Vec<std::net::SocketAddr>>())
            })
            .await??;
            order_ipv4_first(&mut addrs);
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Reorder resolved addresses so IPv4 (`A`) entries precede IPv6 (`AAAA`) ones, preserving the
/// relative order within each family. Stable so the resolver stays deterministic for a given
/// `getaddrinfo` result. See [`Ipv4FirstResolver`] for why (the #1249 IPv4 fallback).
#[cfg(model_download)]
fn order_ipv4_first(addrs: &mut [std::net::SocketAddr]) {
    addrs.sort_by_key(std::net::SocketAddr::is_ipv6);
}

/// The reqwest configuration of the client [`hf_client_builder`] injects.
#[cfg(model_download)]
fn http_client_builder(read_timeout: Duration) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(HF_CONNECT_TIMEOUT)
        .read_timeout(read_timeout)
        .dns_resolver(Ipv4FirstResolver)
}

/// Build an [`hf_hub::HFClientBuilder`] pre-configured for resilience on hostile networks: a
/// `reqwest::Client` with a bounded [`HF_CONNECT_TIMEOUT`], a read timeout
/// ([`model_download_read_timeout`]), an IPv4-first DNS resolver
/// ([`Ipv4FirstResolver`]), and [`HF_MAX_RETRY_ATTEMPTS`] retries, injected as the transfer client.
/// Callers chain `.cache_dir(...)` / `.build_sync()` as needed.
///
/// The injected client only overrides hf-hub's main `GET` client; its internal `no_redirect_client`
/// (used for the metadata `HEAD`) is not overridable, so the lowered retry count is what bounds the
/// `HEAD` path. Neither that internal client nor hf-hub's Xet transfer path goes through the
/// injected client, so the read timeout does not apply to them: there only the
/// [`with_download_deadline`] watchdog ends the wait. The HF auth token is applied per-request by hf-hub (not via client default headers),
/// so injecting our own client does not disturb `HF_TOKEN`-gated downloads. If the client fails to
/// build we fall back to hf-hub's default (unbounded) client rather than failing the download.
#[cfg(model_download)]
pub(crate) fn hf_client_builder() -> hf_hub::HFClientBuilder {
    let builder = hf_hub::HFClientBuilder::new().retry_max_attempts(HF_MAX_RETRY_ATTEMPTS);
    match http_client_builder(model_download_read_timeout()).build() {
        Ok(client) => builder.client(client),
        Err(error) => {
            tracing::warn!(
                target: "xberg::model_download",
                %error,
                "failed to build HF http client with connect timeout; using hf-hub default client"
            );
            builder
        }
    }
}

/// Resolve the model-download deadline, honoring `XBERG_MODEL_DOWNLOAD_TIMEOUT_SECS` (seconds; a
/// value of 0 or unparseable falls back to the default).
///
/// Ungated inside the module: its `test` arm builds the watchdog tests without any
/// `model_download` feature.
pub(crate) fn model_download_timeout() -> Duration {
    env_seconds("XBERG_MODEL_DOWNLOAD_TIMEOUT_SECS", DEFAULT_MODEL_DOWNLOAD_TIMEOUT)
}

/// Resolve the read timeout, honoring `XBERG_MODEL_DOWNLOAD_READ_TIMEOUT_SECS` (seconds; a value of 0
/// or unparseable falls back to the default).
#[cfg(model_download)]
fn model_download_read_timeout() -> Duration {
    env_seconds(
        "XBERG_MODEL_DOWNLOAD_READ_TIMEOUT_SECS",
        DEFAULT_MODEL_DOWNLOAD_READ_TIMEOUT,
    )
}

fn env_seconds(variable: &str, default: Duration) -> Duration {
    std::env::var(variable)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&s| s > 0)
        .map(Duration::from_secs)
        .unwrap_or(default)
}

/// Whether network access for model downloads is explicitly disabled for this process.
#[cfg(model_download)]
pub(crate) fn hf_offline_mode() -> bool {
    crate::cache_dir::offline_mode()
}

#[cfg(model_download)]
fn offline_cache_miss(repo_id: &str, remote_filename: &str, revision: Option<&str>) -> ModelDownloadError {
    ModelDownloadError::Offline(format!(
        "{} and '{remote_filename}' from {repo_id}@{} is not available in the local cache",
        crate::cache_dir::OFFLINE_MODE_MESSAGE,
        revision.unwrap_or("main")
    ))
}

/// Run a blocking model-download closure under a hard wall-clock deadline so a hung network cannot
/// block the pipeline indefinitely. The closure runs on a detached worker thread; if it does not
/// finish within `model_download_timeout()` we log a warning and return `Err`, letting the caller
/// degrade (skip the model-backed backend) rather than hang. The worker thread cannot be
/// force-killed — it stays parked on the socket until the OS tears the connection down — but it
/// holds no lock the pipeline needs, so progress resumes. `label` names the fetch in the log/error.
///
/// Ungated inside the module: its `test` arm builds the watchdog tests without any
/// `model_download` feature.
pub(crate) fn with_download_deadline<T, E, F>(label: &str, f: F) -> Result<T, E>
where
    F: FnOnce() -> Result<T, E> + Send + 'static,
    T: Send + 'static,
    E: From<ModelDownloadError> + Send + 'static,
{
    let deadline = model_download_timeout();
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<T, E>>(1);
    std::thread::Builder::new()
        .name("xberg-model-download".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|source| ModelDownloadError::Io {
            context: "failed to spawn model-download thread".to_string(),
            source,
        })?;
    match rx.recv_timeout(deadline) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            tracing::warn!(
                target: "xberg::model_download",
                label = %label,
                timeout_secs = deadline.as_secs(),
                "model download exceeded deadline (network unreachable / firewalled?); aborting so \
                 the extraction pipeline does not hang. Set XBERG_MODEL_DOWNLOAD_TIMEOUT_SECS to adjust."
            );
            Err(ModelDownloadError::Timeout(format!(
                "model download '{label}' timed out after {}s (HuggingFace unreachable?)",
                deadline.as_secs()
            ))
            .into())
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err(ModelDownloadError::Worker(format!("model-download thread for '{label}' died unexpectedly")).into())
        }
    }
}

/// Return the process-wide lock guarding downloads of a single `(repo, file)`.
///
/// hf-hub takes a file lock on the blob it is fetching and *errors* ("Lock
/// acquisition failed") rather than waiting when a second thread races the same
/// uncached file — so two tests (or two parallel-page OCR workers) that both need
/// the same cold model can knock each other out. Serializing above hf-hub, keyed on
/// the exact file, lets the first thread populate the cache while the rest wait and
/// then get the warm copy; downloads of *different* files still run in parallel.
#[cfg(model_download)]
pub(crate) fn download_lock(key: &str) -> std::sync::Arc<std::sync::Mutex<()>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};

    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut map = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A lock nobody holds or waits on has a strong count of 1: drop it so the map does not grow
    // with every distinct model file a caller names.
    map.retain(|_, lock| Arc::strong_count(lock) > 1);
    Arc::clone(map.entry(key.to_string()).or_default())
}

/// Held advisory lock for model-cache mutations shared by all Xberg processes.
#[cfg(model_download)]
#[derive(Debug)]
pub(crate) struct ArtifactFileLock {
    file: std::fs::File,
    path: PathBuf,
}

#[cfg(model_download)]
impl Drop for ArtifactFileLock {
    fn drop(&mut self) {
        if let Err(error) = fs2::FileExt::unlock(&self.file) {
            tracing::warn!(path = %self.path.display(), %error, "failed to release model-cache file lock");
        }
    }
}

#[cfg(model_download)]
pub(crate) fn acquire_artifact_file_lock(path: &Path) -> Result<ArtifactFileLock, ModelDownloadError> {
    acquire_artifact_file_lock_with_timeout(path, model_download_timeout())
}

#[cfg(model_download)]
pub(crate) fn acquire_artifact_file_lock_with_timeout(
    path: &Path,
    timeout: Duration,
) -> Result<ArtifactFileLock, ModelDownloadError> {
    const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(50);

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| ModelDownloadError::Io {
            context: format!("Failed to create model-cache lock directory {}", parent.display()),
            source,
        })?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|source| ModelDownloadError::Io {
            context: format!("Failed to open model-cache lock {}", path.display()),
            source,
        })?;
    let started = web_time::Instant::now();
    loop {
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                return Ok(ArtifactFileLock {
                    file,
                    path: path.to_path_buf(),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && started.elapsed() < timeout => {
                std::thread::sleep(LOCK_RETRY_INTERVAL.min(timeout.saturating_sub(started.elapsed())));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(ModelDownloadError::Timeout(format!(
                    "Timed out after {}s waiting for model-cache lock {}",
                    timeout.as_secs_f64(),
                    path.display()
                )));
            }
            Err(error) => {
                return Err(ModelDownloadError::Lock {
                    context: format!("Failed to acquire model-cache lock {}", path.display()),
                    source: error,
                });
            }
        }
    }
}

#[cfg(model_download)]
fn hf_artifact_lock_path(
    repo_id: &str,
    cache_dir: Option<&Path>,
    expected_sha256: &str,
) -> Result<PathBuf, ModelDownloadError> {
    if !is_sha256_hex(expected_sha256) {
        return Err(ModelDownloadError::InvalidManifest(
            "Cannot construct Hugging Face artifact lock for an invalid SHA-256".to_string(),
        ));
    }
    Ok(cache_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(hf_hub::resolve_cache_dir)
        .join(format!("models--{}", repo_id.replace('/', "--")))
        .join(format!(".xberg-{}.lock", expected_sha256.to_ascii_lowercase())))
}

#[cfg(model_download)]
fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Build an hf-hub client using its standard cache resolution unless the caller
/// explicitly supplied an alternative Hugging Face cache root.
#[cfg(model_download)]
pub(crate) fn hf_client(cache_dir: Option<&Path>) -> Result<hf_hub::HFClientSync, ModelDownloadError> {
    let builder = hf_client_builder();
    let builder = match cache_dir {
        Some(path) => builder.cache_dir(path.to_path_buf()),
        None => builder,
    };
    builder.build_sync().map_err(|error| ModelDownloadError::Transport {
        context: "Failed to initialize Hugging Face Hub client".to_string(),
        source: Box::new(error),
    })
}

/// Resolve the effective Hugging Face cache root for in-process model cache keys.
///
/// This does not create an Xberg cache or stage files. It mirrors the root used
/// by [`hf_client`] so changing standard HF environment configuration cannot
/// accidentally reuse an engine loaded from a different snapshot cache.
#[cfg(any(
    onnx_retrieval,
    all(test, feature = "onnx-runtime"),
    feature = "static-embeddings",
    feature = "ner-onnx"
))]
pub(crate) fn hf_cache_key(cache_dir: Option<&Path>) -> String {
    cache_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(hf_hub::resolve_cache_dir)
        .display()
        .to_string()
}

/// Resolve an artifact strictly from an existing Hugging Face cache entry.
#[cfg(any(feature = "transcription", feature = "candle-deepseek-ocr"))]
pub(crate) fn hf_cached_file(
    repo_id: &str,
    remote_filename: &str,
    revision: Option<&str>,
    cache_dir: Option<&Path>,
) -> Result<Option<PathBuf>, ModelDownloadError> {
    let api = hf_client(cache_dir)?;
    hf_cached_revision_with_client(&api, repo_id, remote_filename, revision)
}

/// Minimum wall-clock gap between rendered progress lines. hf-hub emits a progress event per
/// stream chunk, which on a fast link is thousands per second; throttling keeps both the
/// rendering cost and the emitted log volume bounded.
#[cfg(model_download)]
const PROGRESS_RENDER_INTERVAL: Duration = Duration::from_secs(1);

/// Reports Hugging Face download progress through `tracing`.
///
/// Registered with hf-hub only when the capability config that triggered the download asked for
/// it (see [`progress_handler`]). Each download builds its own handler, so concurrent downloads
/// never share mutable state.
#[cfg(model_download)]
#[derive(Default)]
struct TracingDownloadProgress {
    state: std::sync::Mutex<TracingProgressState>,
}

/// Mutable accounting behind [`TracingDownloadProgress`]. `per_file_bytes` holds each file's
/// cumulative byte count because hf-hub's `Progress` events carry only the files that changed.
#[cfg(model_download)]
#[derive(Default)]
struct TracingProgressState {
    total_bytes: u64,
    per_file_bytes: std::collections::HashMap<String, u64>,
    last_render: Option<web_time::Instant>,
}

#[cfg(model_download)]
impl TracingDownloadProgress {
    /// Record a batch of per-file deltas and return the line to render, or `None` while the
    /// render interval has not elapsed.
    fn observe(&self, files: &[hf_hub::progress::FileProgress]) -> Option<String> {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for file in files {
            state.per_file_bytes.insert(file.filename.clone(), file.bytes_completed);
        }
        let now = web_time::Instant::now();
        if state
            .last_render
            .is_some_and(|last| now.duration_since(last) < PROGRESS_RENDER_INTERVAL)
        {
            return None;
        }
        state.last_render = Some(now);
        let completed: u64 = state.per_file_bytes.values().sum();
        Some(format_transfer(completed, state.total_bytes))
    }
}

#[cfg(model_download)]
impl hf_hub::progress::ProgressHandler for TracingDownloadProgress {
    fn on_progress(&self, event: &hf_hub::progress::ProgressEvent) {
        use hf_hub::progress::{DownloadEvent, ProgressEvent};

        let ProgressEvent::Download(event) = event else {
            return;
        };
        match event {
            DownloadEvent::Start {
                total_files,
                total_bytes,
            } => {
                {
                    let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    state.total_bytes = *total_bytes;
                    state.per_file_bytes.clear();
                    state.last_render = None;
                }
                render_progress(&format!(
                    "downloading {total_files} model file(s), {}",
                    format_bytes(*total_bytes)
                ));
            }
            DownloadEvent::Progress { files } => {
                if let Some(line) = self.observe(files) {
                    render_progress(&line);
                }
            }
            DownloadEvent::AggregateProgress {
                bytes_completed,
                total_bytes,
                ..
            } => render_progress(&format_transfer(*bytes_completed, *total_bytes)),
            DownloadEvent::Complete => render_progress("model download complete"),
        }
    }
}

/// Emit one progress line.
///
/// Goes through `tracing` rather than a raw stderr write, per the workspace rule that
/// diagnostics belong to the subscriber (`clippy::print_stderr` is denied). Hosts that want the
/// line visible need an `info`-level subscriber for `xberg::model_download`; the CLI installs
/// one.
#[cfg(model_download)]
fn render_progress(message: &str) {
    tracing::info!(target: "xberg::model_download", progress = %message, "model download progress");
}

/// Format `completed`/`total` as a human-readable transfer line. A zero total means hf-hub could
/// not determine the remote size, so only the transferred amount is reported.
#[cfg(model_download)]
fn format_transfer(completed: u64, total: u64) -> String {
    if total == 0 {
        return format!("downloaded {}", format_bytes(completed));
    }
    let percent = (completed as f64 / total as f64 * 100.0).min(100.0);
    format!(
        "downloaded {} / {} ({percent:.0}%)",
        format_bytes(completed),
        format_bytes(total)
    )
}

/// Format a byte count in MiB (models are megabyte-to-gigabyte scale).
#[cfg(model_download)]
fn format_bytes(bytes: u64) -> String {
    const BYTES_PER_MIB: f64 = 1024.0 * 1024.0;
    format!("{:.1} MiB", bytes as f64 / BYTES_PER_MIB)
}

/// Build the hf-hub progress handler a caller's `show_download_progress` setting calls for.
///
/// `None` is hf-hub's "emit nothing" — a disabled setting is genuinely silent rather than merely
/// quiet, and no handler is allocated.
#[cfg(model_download)]
pub(crate) fn progress_handler(progress: crate::core::config::DownloadProgress) -> Option<hf_hub::progress::Progress> {
    progress
        .is_enabled()
        .then(|| hf_hub::progress::Progress::new(TracingDownloadProgress::default()))
}

#[cfg(all(test, model_download))]
mod progress_tests {
    use super::*;
    use crate::core::config::DownloadProgress;

    #[test]
    fn enabled_setting_registers_a_handler_with_hf_hub() {
        assert!(
            progress_handler(DownloadProgress::new(true)).is_some(),
            "show_download_progress=true must hand hf-hub a progress handler"
        );
    }

    #[test]
    fn disabled_setting_registers_no_handler_with_hf_hub() {
        assert!(
            progress_handler(DownloadProgress::new(false)).is_none(),
            "show_download_progress=false must leave hf-hub without a handler (silent)"
        );
    }

    #[test]
    fn silent_downloads_register_no_handler_with_hf_hub() {
        assert!(progress_handler(DownloadProgress::SILENT).is_none());
    }

    #[test]
    fn transfer_line_reports_bytes_and_percentage() {
        assert_eq!(
            format_transfer(1024 * 1024, 4 * 1024 * 1024),
            "downloaded 1.0 MiB / 4.0 MiB (25%)"
        );
    }

    #[test]
    fn transfer_line_omits_percentage_when_remote_size_is_unknown() {
        assert_eq!(format_transfer(2 * 1024 * 1024, 0), "downloaded 2.0 MiB");
    }

    #[test]
    fn observe_accumulates_per_file_bytes_and_throttles_rendering() {
        use hf_hub::progress::{FileProgress, FileStatus};

        let handler = TracingDownloadProgress::default();
        handler.state.lock().expect("fresh mutex is never poisoned").total_bytes = 4 * 1024 * 1024;

        let first = handler.observe(&[FileProgress {
            filename: "model.onnx".to_string(),
            bytes_completed: 1024 * 1024,
            total_bytes: 3 * 1024 * 1024,
            status: FileStatus::InProgress,
        }]);
        assert_eq!(first.as_deref(), Some("downloaded 1.0 MiB / 4.0 MiB (25%)"));

        // Second batch lands inside the render interval: accounted for, not rendered.
        let second = handler.observe(&[FileProgress {
            filename: "tokenizer.json".to_string(),
            bytes_completed: 1024 * 1024,
            total_bytes: 1024 * 1024,
            status: FileStatus::Complete,
        }]);
        assert_eq!(second, None);

        let accumulated: u64 = handler
            .state
            .lock()
            .expect("fresh mutex is never poisoned")
            .per_file_bytes
            .values()
            .sum();
        assert_eq!(accumulated, 2 * 1024 * 1024);
    }
}

/// Resolve one model artifact through the Hugging Face cache, without progress reporting.
///
/// Entry point for artifact downloads that no capability config governs (OCR, layout,
/// orientation, transcription and tokenizer models). Capability downloads whose config carries
/// `show_download_progress` call [`hf_resolve_file_with_progress`] instead.
#[cfg(model_download)]
#[allow(dead_code)]
pub(crate) fn hf_resolve_file(
    repo_id: &str,
    remote_filename: &str,
    revision: Option<&str>,
    cache_dir: Option<&Path>,
    expected_sha256: Option<&str>,
) -> Result<PathBuf, ModelDownloadError> {
    hf_resolve_file_with_progress(
        repo_id,
        remote_filename,
        revision,
        cache_dir,
        expected_sha256,
        crate::core::config::DownloadProgress::SILENT,
    )
}

/// The download resolver passed into `xberg-candle-ocr`, which cannot depend on this crate.
#[cfg(any(feature = "candle-trocr", feature = "candle-glm-ocr"))]
pub(crate) fn resolve_candle_artifact(
    cache_dir: &Path,
    request: &xberg_candle_ocr::artifacts::ArtifactRequest<'_>,
) -> Result<PathBuf, ModelDownloadError> {
    hf_resolve_file(
        request.repo_id,
        request.filename,
        Some(request.revision),
        Some(cache_dir),
        Some(request.sha256),
    )
}

/// Resolve one model artifact through the Hugging Face cache.
///
/// With `cache_dir == None`, hf-hub owns cache discovery and follows the standard
/// `HF_HUB_CACHE` / `HUGGINGFACE_HUB_CACHE` / `HF_HOME` / XDG precedence. A
/// supplied directory is an explicit alternate *Hugging Face cache root* and
/// retains hf-hub's normal content-addressed layout; Xberg never stages a copy.
/// Cache lookup is always local-first. Both Hugging Face offline variables are
/// honored before any network request. When `expected_sha256` is supplied, a bad
/// cached entry is force-refreshed and the replacement is verified before use.
///
/// `progress` carries the triggering capability config's `show_download_progress` setting
/// (#279). It is consulted only when a transfer actually happens — a cache hit stays silent
/// whatever the setting says, because there is nothing to report.
#[cfg(model_download)]
pub(crate) fn hf_resolve_file_with_progress(
    repo_id: &str,
    remote_filename: &str,
    revision: Option<&str>,
    cache_dir: Option<&Path>,
    expected_sha256: Option<&str>,
    progress: crate::core::config::DownloadProgress,
) -> Result<PathBuf, ModelDownloadError> {
    if let Some(expected) = expected_sha256
        && !is_sha256_hex(expected)
    {
        return Err(ModelDownloadError::InvalidManifest(format!(
            "Invalid SHA-256 for {repo_id}/{remote_filename}"
        )));
    }

    let api = hf_client(cache_dir)?;
    let mut cached = hf_cached_revision_with_client(&api, repo_id, remote_filename, revision)?;
    let mut cached_is_valid = match (&cached, expected_sha256) {
        (Some(path), Some(expected)) => verify_sha256(path, expected, remote_filename).is_ok(),
        (Some(_), None) => true,
        (None, _) => false,
    };
    if !cached_is_valid
        && let (Some(failed), Some(expected)) = (cached.as_deref(), expected_sha256)
        && let Some(repaired) = hf_writable_replacement(&api, repo_id, remote_filename, revision, failed, expected)
    {
        cached = Some(repaired);
        cached_is_valid = true;
    }
    if cached_is_valid {
        return cached
            .ok_or_else(|| ModelDownloadError::Cache("validated Hugging Face cache entry disappeared".to_string()));
    }
    if hf_offline_mode() {
        if cached.is_some() {
            return Err(ModelDownloadError::Offline(format!(
                "{} and cached artifact '{remote_filename}' from {repo_id}@{} failed checksum verification; network repair is disabled",
                crate::cache_dir::OFFLINE_MODE_MESSAGE,
                revision.unwrap_or("main")
            )));
        }
        return Err(offline_cache_miss(repo_id, remote_filename, revision));
    }

    let label = format!("{repo_id}/{remote_filename}@{}", revision.unwrap_or("main"));
    let file_lock = download_lock(&label);
    let repo = repo_id.to_string();
    let filename = remote_filename.to_string();
    let revision = revision.map(str::to_string);
    let expected = expected_sha256.map(str::to_string);
    let artifact_file_lock = expected_sha256
        .map(|sha256| hf_artifact_lock_path(repo_id, cache_dir, sha256))
        .transpose()?;
    let force_download = cached.is_some();
    with_download_deadline(&label, move || {
        let _guard = file_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _file_guard = artifact_file_lock
            .as_deref()
            .map(acquire_artifact_file_lock)
            .transpose()?;
        let current = hf_cached_revision_with_client(&api, &repo, &filename, revision.as_deref())?;
        if let Some(path) = current.as_deref() {
            match expected.as_deref() {
                Some(sha) if verify_sha256(path, sha, &filename).is_ok() => return Ok(path.to_path_buf()),
                None => return Ok(path.to_path_buf()),
                Some(sha) => {
                    if let Some(repaired) =
                        hf_writable_replacement(&api, &repo, &filename, revision.as_deref(), path, sha)
                    {
                        return Ok(repaired);
                    }
                }
            }
        }

        let (owner, name) = hf_hub::split_id(&repo);
        let repository = api.model(owner, name);
        let force = force_download || current.is_some();
        #[cfg(windows)]
        let quarantined = match (current.as_deref(), expected.as_deref()) {
            (Some(path), Some(sha)) if force && !in_model_store(path, &crate::cache_dir::model_store_roots()) => {
                quarantine_hf_cache_entry(path, None, sha, &filename)?
            }
            _ => Vec::new(),
        };

        // Built here, past every cache-hit early return, so a warm cache allocates no handler
        // and prints nothing regardless of the caller's setting. ~keep
        let handler = progress_handler(progress);
        let result = match (revision.as_deref(), force) {
            (Some(revision), true) => repository
                .download_file()
                .filename(filename.clone())
                .revision(revision.to_string())
                .force_download(true)
                .maybe_progress(handler)
                .send(),
            (Some(revision), false) => repository
                .download_file()
                .filename(filename.clone())
                .revision(revision.to_string())
                .maybe_progress(handler)
                .send(),
            (None, true) => repository
                .download_file()
                .filename(filename.clone())
                .force_download(true)
                .maybe_progress(handler)
                .send(),
            (None, false) => repository
                .download_file()
                .filename(filename.clone())
                .maybe_progress(handler)
                .send(),
        };
        let refreshed = result
            .map_err(|error| ModelDownloadError::Transport {
                context: format!("Failed to download '{filename}' from {repo}"),
                source: Box::new(error),
            })
            .and_then(|path| {
                if let Some(sha) = expected.as_deref() {
                    verify_cached_artifact(&path, None, sha, &filename)?;
                }
                Ok(path)
            });

        #[cfg(windows)]
        match refreshed {
            Ok(path) => {
                remove_quarantined_entries(&quarantined);
                Ok(path)
            }
            Err(error) => settle_failed_refresh(
                hf_cached_revision_with_client(&api, &repo, &filename, revision.as_deref())
                    .ok()
                    .flatten(),
                expected.as_deref().unwrap_or_default(),
                &filename,
                &quarantined,
                error,
            ),
        }
        #[cfg(not(windows))]
        refreshed
    })
}

#[cfg(model_download)]
fn verify_cached_artifact(
    path: &Path,
    expected_size: Option<u64>,
    expected_sha256: &str,
    label: &str,
) -> Result<(), ModelDownloadError> {
    let actual_size = std::fs::metadata(path)
        .map_err(|source| ModelDownloadError::Io {
            context: format!("Failed to inspect cached {label}"),
            source,
        })?
        .len();
    if let Some(expected_size) = expected_size
        && actual_size != expected_size
    {
        return Err(ModelDownloadError::Checksum(format!(
            "Size mismatch for {label}: expected {expected_size} bytes, got {actual_size}"
        )));
    }
    verify_sha256(path, expected_sha256, label)
}

#[cfg(all(any(windows, test), model_download))]
#[derive(Debug)]
struct QuarantinedEntry {
    original: PathBuf,
    quarantine: PathBuf,
}

/// Move a corrupt snapshot entry and its backing blob aside before hf-hub refreshes it.
///
/// hf-hub's standard cache normally exposes a snapshot symlink into `blobs/`. Windows
/// cannot rename a replacement over an existing file, so both names must be absent.
/// The caller holds the process-local artifact lock. Cross-process repair remains
/// coordinated only by hf-hub's own blob lock.
#[cfg(all(any(windows, test), model_download))]
fn quarantine_hf_cache_entry(
    path: &Path,
    expected_size: Option<u64>,
    expected_sha256: &str,
    label: &str,
) -> Result<Vec<QuarantinedEntry>, ModelDownloadError> {
    let canonical = std::fs::canonicalize(path).ok();
    let mut originals = vec![path.to_path_buf()];
    if let Some(blob) = canonical
        && blob != path
        && hf_blob_belongs_to_snapshot(path, &blob)
    {
        originals.push(blob);
    }
    if let Some(blob) = deterministic_hf_blob_path(path, expected_sha256)
        && !originals.contains(&blob)
        && blob.exists()
    {
        originals.push(blob);
    }

    let mut moved = Vec::with_capacity(originals.len());
    for original in originals {
        if !original.exists() && std::fs::symlink_metadata(&original).is_err() {
            continue;
        }
        let suffix = QUARANTINE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file_name = original.file_name().and_then(|name| name.to_str()).unwrap_or("model");
        let quarantine =
            original.with_file_name(format!(".{file_name}.xberg-corrupt.{}.{}", std::process::id(), suffix));
        if let Err(error) = std::fs::rename(&original, &quarantine) {
            if verify_cached_artifact(&original, expected_size, expected_sha256, label).is_ok() {
                remove_quarantined_entries(&moved);
                return Ok(Vec::new());
            }
            let restore_error = restore_quarantined_entries(&moved, expected_size, expected_sha256, label).err();
            return Err(ModelDownloadError::Cache(match restore_error {
                Some(restore) => format!(
                    "Failed to quarantine corrupt cache entry {}: {error}; rollback also failed: {restore}",
                    original.display()
                ),
                None => format!(
                    "Failed to quarantine corrupt cache entry {}: {error}",
                    original.display()
                ),
            }));
        }
        moved.push(QuarantinedEntry { original, quarantine });
    }
    Ok(moved)
}

#[cfg(all(any(windows, test), model_download))]
fn deterministic_hf_blob_path(snapshot: &Path, expected_sha256: &str) -> Option<PathBuf> {
    if !is_sha256_hex(expected_sha256) {
        return None;
    }
    let repo_root = snapshot
        .ancestors()
        .find(|ancestor| ancestor.file_name().is_some_and(|name| name == "snapshots"))?
        .parent()?;
    let repo_root = std::fs::canonicalize(repo_root).ok()?;
    let blob = repo_root.join("blobs").join(expected_sha256.to_ascii_lowercase());
    blob.starts_with(repo_root.join("blobs")).then_some(blob)
}

#[cfg(all(any(windows, test), model_download))]
fn hf_blob_belongs_to_snapshot(snapshot: &Path, blob: &Path) -> bool {
    snapshot
        .ancestors()
        .find(|ancestor| ancestor.file_name().is_some_and(|name| name == "snapshots"))
        .and_then(Path::parent)
        .is_some_and(|repo_root| {
            let repo_root = std::fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
            blob.starts_with(repo_root.join("blobs"))
        })
}

#[cfg(all(any(windows, test), model_download))]
fn restore_quarantined_entries(
    entries: &[QuarantinedEntry],
    expected_size: Option<u64>,
    expected_sha256: &str,
    label: &str,
) -> Result<(), ModelDownloadError> {
    // hf-hub does not honor Xberg's advisory lock. If it has installed either
    // the expected snapshot or blob since quarantine began, its publication is
    // authoritative and the old corrupt entries must not be restored over it. ~keep
    if entries
        .iter()
        .any(|entry| verify_cached_artifact(&entry.original, expected_size, expected_sha256, label).is_ok())
    {
        remove_quarantined_entries(entries);
        return Ok(());
    }

    let conflicting: Vec<_> = entries
        .iter()
        .filter(|entry| std::fs::symlink_metadata(&entry.original).is_ok())
        .map(|entry| entry.original.display().to_string())
        .collect();
    if !conflicting.is_empty() {
        return Err(ModelDownloadError::Cache(format!(
            "refusing to replace cache entries created by another Hugging Face client: {}",
            conflicting.join(", ")
        )));
    }

    let mut failures = Vec::new();
    for entry in entries.iter().rev() {
        if std::fs::symlink_metadata(&entry.original).is_ok() {
            if verify_cached_artifact(&entry.original, expected_size, expected_sha256, label).is_ok() {
                if let Err(error) = std::fs::remove_file(&entry.quarantine) {
                    failures.push(format!(
                        "remove stale quarantine {}: {error}",
                        entry.quarantine.display()
                    ));
                }
            } else {
                failures.push(format!(
                    "refusing to replace cache entry {} created by another Hugging Face client",
                    entry.original.display()
                ));
            }
            continue;
        }
        if let Err(error) = std::fs::rename(&entry.quarantine, &entry.original) {
            failures.push(format!(
                "restore {} to {}: {error}",
                entry.quarantine.display(),
                entry.original.display()
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(ModelDownloadError::Cache(failures.join("; ")))
    }
}

#[cfg(all(any(windows, test), model_download))]
fn remove_quarantined_entries(entries: &[QuarantinedEntry]) {
    let failures: Vec<String> = entries
        .iter()
        .filter_map(|entry| {
            std::fs::remove_file(&entry.quarantine)
                .err()
                .map(|error| format!("remove {}: {error}", entry.quarantine.display()))
        })
        .collect();
    if !failures.is_empty() {
        tracing::warn!(
            failures = %failures.join("; "),
            "refreshed Hugging Face artifact is valid, but stale quarantine entries could not be removed"
        );
    }
}

/// Settle a refresh that failed after the corrupt entry was moved aside. Other Hugging Face clients
/// do not take Xberg's locks, so a verified copy one of them published meanwhile wins over the error.
#[cfg(all(any(windows, test), model_download))]
fn settle_failed_refresh(
    published: Option<PathBuf>,
    expected_sha256: &str,
    label: &str,
    quarantined: &[QuarantinedEntry],
    error: ModelDownloadError,
) -> Result<PathBuf, ModelDownloadError> {
    if let Some(peer) = published
        && verify_cached_artifact(&peer, None, expected_sha256, label).is_ok()
    {
        remove_quarantined_entries(quarantined);
        return Ok(peer);
    }
    restore_quarantined_entries(quarantined, None, expected_sha256, label).map_err(|restore| {
        ModelDownloadError::Cache(format!(
            "{error}; additionally failed to restore corrupt cache entry: {restore}"
        ))
    })?;
    Err(error)
}

/// Resolve a pinned artifact strictly from the standard Hugging Face cache.
#[cfg(layout_detection)]
pub(crate) fn hf_cached_revision(
    repo_id: &str,
    remote_filename: &str,
    revision: &str,
) -> Result<Option<PathBuf>, ModelDownloadError> {
    let api = hf_client(None)?;
    hf_cached_revision_with_client(&api, repo_id, remote_filename, Some(revision))
}

/// Whether every file of `files` is in the model store or the Hugging Face cache. Reads no network.
#[cfg(any(
    feature = "embeddings",
    feature = "static-embeddings",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "ner-onnx",
    feature = "candle-paddleocr-vl",
    feature = "candle-deepseek-ocr",
    feature = "candle-trocr",
    feature = "candle-glm-ocr",
    feature = "chunking-tokenizers",
    all(auto_rotate, any(feature = "ocr", sceptre_ocr))
))]
pub(crate) fn hf_files_cached(
    repo_id: &str,
    files: &[&str],
    revision: Option<&str>,
    cache_dir: Option<&Path>,
) -> Result<bool, ModelDownloadError> {
    let api = hf_client(cache_dir)?;
    for file in files {
        if hf_cached_revision_with_client(&api, repo_id, file, revision)?.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether `folder` itself, not the model store, holds the file with this checksum. Reads no network.
/// A copy that cannot be read or fails the checksum is logged and counts as absent.
#[cfg(all(auto_rotate, any(feature = "ocr", sceptre_ocr)))]
pub(crate) fn hf_folder_holds_verified(
    folder: &Path,
    repo_id: &str,
    remote_filename: &str,
    revision: &str,
    expected_sha256: &str,
) -> bool {
    let cached = hf_client(Some(folder))
        .and_then(|api| hf_cached_in_client(&api, repo_id, remote_filename, Some(revision)))
        .and_then(|cached| match cached {
            Some(path) => verify_sha256(&path, expected_sha256, remote_filename).map(|()| true),
            None => Ok(false),
        });
    cached.unwrap_or_else(|error| {
        tracing::warn!(folder = %folder.display(), %error, "Ignoring an unusable model file");
        false
    })
}

/// Record the file at `path` as hashed to `sha256`, so a small stand-in passes for a pinned model. ~keep
#[cfg(all(test, auto_rotate, any(feature = "ocr", sceptre_ocr)))]
pub(crate) fn accept_checksum_for_test(path: &Path, sha256: &str) {
    let stamp = VerifiedStamp::of(&std::fs::metadata(path).unwrap()).unwrap();
    remember_verified(
        path,
        Verified {
            stamp,
            sha256: sha256.to_string(),
            reusable: true,
        },
    );
}

/// Whether the files a tokenizer-based model load resolves are cached: the model, its sibling
/// files, and `tokenizer.json` and `config.json` from the model's directory or the repository
/// root. Reads no network.
#[cfg(any(
    feature = "embeddings",
    feature = "static-embeddings",
    feature = "sparse-embeddings",
    feature = "late-interaction"
))]
pub(crate) fn hf_model_cached(
    repo_id: &str,
    model_file: &str,
    additional_files: &[String],
    revision: Option<&str>,
    cache_dir: Option<&Path>,
) -> Result<bool, ModelDownloadError> {
    let mut files = vec![model_file];
    files.extend(additional_files.iter().map(String::as_str));
    if !hf_files_cached(repo_id, &files, revision, cache_dir)? {
        return Ok(false);
    }
    let model_dir = Path::new(model_file)
        .parent()
        .and_then(Path::to_str)
        .filter(|directory| !directory.is_empty());
    for companion in ["tokenizer.json", "config.json"] {
        let beside = match model_dir {
            Some(directory) => {
                let path = format!("{directory}/{companion}");
                hf_files_cached(repo_id, &[path.as_str()], revision, cache_dir)?
            }
            None => false,
        };
        if !beside && !hf_files_cached(repo_id, &[companion], revision, cache_dir)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Look an artifact up in the read-only model store ([`crate::cache_dir::MODEL_PATH_ENV`])
/// before the writable cache `api` points at. A store root that cannot be inspected is skipped
/// with a warning, so a broken store degrades to the writable cache instead of failing.
#[cfg(model_download)]
pub(crate) fn hf_cached_revision_with_client(
    api: &hf_hub::HFClientSync,
    repo_id: &str,
    remote_filename: &str,
    revision: Option<&str>,
) -> Result<Option<PathBuf>, ModelDownloadError> {
    let roots = crate::cache_dir::model_store_roots();
    if let Some(path) = hf_model_store_lookup(&roots, repo_id, remote_filename, revision) {
        return Ok(Some(path));
    }
    hf_cached_in_client(api, repo_id, remote_filename, revision)
}

/// First hit for the artifact across `roots`, each an hf-hub cache root consulted local-only.
#[cfg(model_download)]
fn hf_model_store_lookup(
    roots: &[PathBuf],
    repo_id: &str,
    remote_filename: &str,
    revision: Option<&str>,
) -> Option<PathBuf> {
    roots.iter().find_map(|root| {
        let found =
            hf_client(Some(root)).and_then(|client| hf_cached_in_client(&client, repo_id, remote_filename, revision));
        match found {
            Ok(path) => path,
            Err(error) => {
                tracing::warn!(root = %root.display(), %error, "Skipping unreadable model store root");
                None
            }
        }
    })
}

/// The artifact in the writable cache `api` points at, when `failed` came from the model store,
/// is not it, and it verifies. A store file that fails verification is left untouched and a
/// refresh lands in the writable cache, so without this the store hit would shadow the repaired
/// copy on every later call.
#[cfg(model_download)]
fn hf_writable_replacement(
    api: &hf_hub::HFClientSync,
    repo_id: &str,
    remote_filename: &str,
    revision: Option<&str>,
    failed: &Path,
    expected_sha256: &str,
) -> Option<PathBuf> {
    if !in_model_store(failed, &crate::cache_dir::model_store_roots()) {
        return None;
    }
    let found = hf_cached_in_client(api, repo_id, remote_filename, revision)
        .ok()
        .flatten()?;
    (found != failed && verify_cached_artifact(&found, None, expected_sha256, remote_filename).is_ok()).then_some(found)
}

/// Whether `path` lies under a read-only model store root, so it must never be moved or rewritten.
#[cfg(model_download)]
fn in_model_store(path: &Path, roots: &[PathBuf]) -> bool {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    roots
        .iter()
        .any(|root| path.starts_with(std::fs::canonicalize(root).unwrap_or_else(|_| root.clone())))
}

#[cfg(model_download)]
fn hf_cached_in_client(
    api: &hf_hub::HFClientSync,
    repo_id: &str,
    remote_filename: &str,
    revision: Option<&str>,
) -> Result<Option<PathBuf>, ModelDownloadError> {
    let (owner, name) = hf_hub::split_id(repo_id);
    let repository = api.model(owner, name);
    let request = repository
        .download_file()
        .filename(remote_filename)
        .local_files_only(true);
    let result = match revision {
        Some(revision) => request.revision(revision).send(),
        None => request.send(),
    };
    match result {
        Ok(path) => Ok(Some(path)),
        Err(hf_hub::HFError::LocalEntryNotFound { .. } | hf_hub::HFError::EntryNotFound { .. }) => Ok(None),
        Err(error) => Err(ModelDownloadError::Transport {
            context: format!("Failed to inspect Hugging Face cache for '{remote_filename}' from {repo_id}"),
            source: Box::new(error),
        }),
    }
}

/// Parse a `sha256sum`-format manifest into ordered `(path, sha256)` pairs.
///
/// Skips blank lines and `#` comments; each remaining line must be
/// `<64-hex-sha256>  <path>`. Leading `./` is stripped from paths and checksums are
/// lowercased. Returns the pairs in file order (may be empty if the content is all
/// comments — callers that require at least one entry check that themselves).
/// Artifact paths must be unique relative file paths; extra fields and traversal
/// components are rejected rather than silently changing the selected inventory.
///
/// Shared by every checksum-manifest consumer (GLiNER model checksums, Candle VLM-OCR
/// weight staging) so the format and validation live in one place.
// The cfg gate is broader than any single consumer, so a feature combination that enables
// onnx-runtime without a manifest consumer would otherwise warn on this shared helper. ~keep
#[cfg(any(
    feature = "ner-onnx",
    feature = "candle-paddleocr-vl",
    feature = "candle-deepseek-ocr",
    feature = "onnx-runtime",
    feature = "static-embeddings",
    feature = "transcription"
))]
#[allow(dead_code)]
pub(crate) fn parse_sha256_manifest(content: &str) -> Result<Vec<(String, String)>, ModelDownloadError> {
    let mut entries = Vec::new();
    let mut paths = std::collections::HashSet::new();
    for (index, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(checksum), Some(path), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(ModelDownloadError::InvalidManifest(format!(
                "Invalid checksum line {}: expected exactly two fields",
                index + 1
            )));
        };
        if checksum.len() != 64 || !checksum.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ModelDownloadError::InvalidManifest(format!(
                "Invalid checksum line {}: checksum must be SHA256 hex",
                index + 1
            )));
        }
        let path = path.strip_prefix("./").unwrap_or(path);
        if !path.split('/').all(portable_artifact_component) {
            return Err(ModelDownloadError::InvalidManifest(format!(
                "Invalid checksum line {}: path must be a relative artifact file",
                index + 1
            )));
        }
        if !paths.insert(path.to_ascii_lowercase()) {
            return Err(ModelDownloadError::InvalidManifest(format!(
                "Invalid checksum line {}: duplicate artifact path {path}",
                index + 1
            )));
        }
        entries.push((path.to_owned(), checksum.to_ascii_lowercase()));
    }
    Ok(entries)
}

#[cfg(any(
    feature = "ner-onnx",
    feature = "candle-paddleocr-vl",
    feature = "candle-deepseek-ocr",
    feature = "onnx-runtime",
    feature = "static-embeddings",
    feature = "transcription"
))]
#[allow(dead_code)]
fn portable_artifact_component(component: &str) -> bool {
    if component.is_empty()
        || component.ends_with(['.', ' '])
        || component.contains(['<', '>', ':', '"', '\\', '|', '?', '*'])
        || component.chars().any(char::is_control)
    {
        return false;
    }
    // Windows reserves device stems even with extensions and superscript port digits. ~keep
    let stem = component.split('.').next().unwrap_or_default().to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return false;
    }
    let port = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    !port.is_some_and(|number| {
        matches!(
            number,
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
    })
}

/// Verify the SHA256 checksum of a file using streaming reads.
///
/// ~keep Streams the file in 1 MiB chunks to avoid loading large model files (100MB+) entirely
/// into memory. Returns `Ok(())` if the checksum matches or is empty (skip verification).
///
/// On Unix, a file this process already hashed to `expected` is not hashed again while its
/// [`VerifiedStamp`] is unchanged; a failed check is never remembered.
#[cfg(model_download)]
pub(crate) fn verify_sha256(path: &Path, expected: &str, label: &str) -> Result<(), ModelDownloadError> {
    verify_sha256_with(
        path,
        expected,
        label,
        &crate::cache_dir::model_store_roots(),
        StoreTrust::current(),
    )
}

/// Who the model store manifest is trusted to be written by; there is no store off Unix.
#[cfg(all(model_download, unix))]
use crate::models::store::Trust as StoreTrust;

#[cfg(all(model_download, not(unix)))]
#[derive(Clone, Copy)]
struct StoreTrust;

#[cfg(all(model_download, not(unix)))]
impl StoreTrust {
    fn current() -> Self {
        Self
    }
}

/// [`verify_sha256`] against explicit store `roots` and `trust`, so a test can stand in for root.
#[cfg(model_download)]
#[cfg_attr(not(unix), allow(unused_variables))]
fn verify_sha256_with(
    path: &Path,
    expected: &str,
    label: &str,
    roots: &[PathBuf],
    trust: StoreTrust,
) -> Result<(), ModelDownloadError> {
    if expected.is_empty() {
        return Ok(());
    }

    if let Ok(metadata) = std::fs::metadata(path)
        && verified_earlier(path, &metadata, expected)
    {
        // A fresh hash would pin the file again, so a remembered one does too.
        #[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
        record_pinned_file(expected, FileIdentity::of(&metadata));
        tracing::trace!(label, "Checksum verified earlier in this process; file unchanged");
        return Ok(());
    }

    // The metadata is that of the file the manifest vouched for, not a stat taken before the
    // vouching resolved the path, so what is recorded below is what was checked.
    #[cfg(unix)]
    if let Some(metadata) = crate::models::store::vouches(path, expected, roots, trust) {
        #[cfg(all(inference_ort, model_download, any(layout_detection, auto_rotate)))]
        record_pinned_file(expected, FileIdentity::of(&metadata));
        // A snapshot consumer needs the record a hash would have left, or it would reject a file
        // this process never hashed.
        if let Some(stamp) = VerifiedStamp::of(&metadata) {
            let reusable = stamp.reusable();
            remember_verified(
                path,
                Verified {
                    stamp,
                    sha256: expected.to_ascii_lowercase(),
                    reusable,
                },
            );
        }
        tracing::trace!(
            label,
            "Checksum vouched for by the model store manifest; file unchanged"
        );
        return Ok(());
    }

    let mut file = std::fs::File::open(path).map_err(|source| ModelDownloadError::Io {
        context: "Failed to open file for checksum".to_string(),
        source,
    })?;
    let stamp_before = file.metadata().ok().and_then(|metadata| VerifiedStamp::of(&metadata));
    #[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
    let identity_before = file.metadata().ok().map(|metadata| FileIdentity::of(&metadata));
    let mut hasher = Sha256::new();
    #[cfg(test)]
    HASHED_FILES.with(|count| count.set(count.get() + 1));

    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|source| ModelDownloadError::Io {
            context: "Failed to read file for checksum".to_string(),
            source,
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }

    let hash_hex = hex::encode(hasher.finalize());

    if hash_hex != expected {
        return Err(ModelDownloadError::Checksum(format!(
            "Checksum mismatch for {label}: expected {expected}, got {hash_hex}"
        )));
    }

    // Only a file that did not change while it was hashed is recorded as holding the hashed bytes.
    #[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
    if let Some(identity) = identity_before
        && file
            .metadata()
            .is_ok_and(|metadata| FileIdentity::of(&metadata) == identity)
    {
        record_pinned_file(&hash_hex, identity);
    }
    if let Some(stamp) = stamp_before
        && file
            .metadata()
            .is_ok_and(|metadata| VerifiedStamp::of(&metadata).as_ref() == Some(&stamp))
    {
        let reusable = stamp.reusable();
        remember_verified(
            path,
            Verified {
                stamp,
                sha256: hash_hex,
                reusable,
            },
        );
    }

    tracing::debug!(label, "Checksum verified");
    Ok(())
}

#[cfg(all(test, model_download))]
thread_local! {
    /// Files hashed by [`verify_sha256`] on this thread, counted for the tests of its memo.
    static HASHED_FILES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What identifies the contents [`verify_sha256`] hashed at a path: the file's size and
/// modification time, and on Unix also its device, inode and change time (which userland cannot
/// set). A write, truncation, or a rename over the path changes it.
#[cfg(model_download)]
#[derive(Debug, Clone, PartialEq, Eq)]
struct VerifiedStamp {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    inode: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64),
}

#[cfg(model_download)]
impl VerifiedStamp {
    /// `None` where the platform reports no modification time: such a file is hashed every time.
    fn of(metadata: &std::fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            #[cfg(unix)]
            inode: (metadata.dev(), metadata.ino()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }

    /// Whether a repeat check may trust this stamp instead of hashing. Only on Unix: elsewhere the
    /// stamp is size and modification time, and a same-size rewrite that restores the
    /// modification time would keep it.
    fn reusable(&self) -> bool {
        cfg!(unix) && self.settled()
    }

    /// Whether the modification time, and on Unix the change time, are at least
    /// [`VERIFIED_STAMP_SETTLE`] in the past, so a later write in place cannot land in the same
    /// timestamp tick and keep the stamp. The change time is what a restored modification time
    /// cannot hide, so it must have settled too.
    fn settled(&self) -> bool {
        self.modified.elapsed().is_ok_and(|age| age >= VERIFIED_STAMP_SETTLE) && self.change_settled()
    }

    #[cfg(unix)]
    fn change_settled(&self) -> bool {
        let (seconds, nanos) = self.changed;
        let (Ok(seconds), Ok(nanos)) = (u64::try_from(seconds), u32::try_from(nanos)) else {
            return false;
        };
        std::time::UNIX_EPOCH
            .checked_add(Duration::new(seconds, nanos))
            .is_some_and(|changed| changed.elapsed().is_ok_and(|age| age >= VERIFIED_STAMP_SETTLE))
    }

    #[cfg(not(unix))]
    fn change_settled(&self) -> bool {
        true
    }
}

/// The coarsest timestamp granularity of a common file system (FAT's 2 s).
#[cfg(model_download)]
const VERIFIED_STAMP_SETTLE: Duration = Duration::from_secs(2);

/// Verified files remembered per process; the memo is cleared when full.
#[cfg(model_download)]
const MAX_VERIFIED_FILES: usize = 256;

/// A file [`verify_sha256`] hashed successfully and that did not change while it was hashed.
#[cfg(model_download)]
#[derive(Debug)]
struct Verified {
    stamp: VerifiedStamp,
    /// Lowercase hex SHA-256 of the hashed contents.
    sha256: String,
    /// Whether a repeat check may skip the hash, judged when the file was hashed. A record that
    /// may not is still the stamp a [`VerifiedSnapshot`] compares against.
    reusable: bool,
}

/// The last successful check of each file [`verify_sha256`] hashed, by path. In memory only,
/// for the reason [`pinned_file`]'s record is: whoever can write the cache could write a record
/// on disk, so every process hashes a model once before using it.
#[cfg(model_download)]
static VERIFIED_FILES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Verified>>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(model_download)]
fn verified_earlier(path: &Path, metadata: &std::fs::Metadata, expected: &str) -> bool {
    let Some(stamp) = VerifiedStamp::of(metadata) else {
        return false;
    };
    VERIFIED_FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&memo_key(path))
        .is_some_and(|seen| seen.reusable && seen.stamp == stamp && seen.sha256 == expected)
}

/// The memo's key for `path`: the file it resolves to, so a Hub snapshot symlink and the blob it
/// points at share one record.
#[cfg(model_download)]
fn memo_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(model_download)]
fn remember_verified(path: &Path, verified: Verified) {
    let mut files = VERIFIED_FILES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    insert_verified(&mut files, &memo_key(path), verified);
}

#[cfg(model_download)]
fn insert_verified(files: &mut std::collections::HashMap<PathBuf, Verified>, path: &Path, verified: Verified) {
    if files.len() >= MAX_VERIFIED_FILES && !files.contains_key(path) {
        files.clear();
    }
    files.insert(path.to_path_buf(), verified);
}

/// A model file a loader is about to open by path, stamped as [`verify_sha256`] last verified
/// it, so the caller can confirm once the load is done that the loader read verified bytes.
///
/// The stamp recorded at verification exposes a change at any point since: on Unix through the
/// device, inode and change time, elsewhere through size and modification time, which a same-size
/// rewrite restoring the modification time keeps, so the check also hashes the file again there.
/// A file with no record (never verified, or forgotten when the memo was cleared) is hashed again
/// by [`VerifiedSnapshot::take_verified`] and fails the load if that leaves no record.
#[cfg(model_download)]
#[cfg_attr(not(paddle_ocr), allow(dead_code))]
pub(crate) struct VerifiedSnapshot {
    path: PathBuf,
    stamp: Option<VerifiedStamp>,
    /// The digest the file was verified against, hashed again after the load where the stamp is
    /// only size and modification time.
    sha256: String,
    label: String,
}

#[cfg(model_download)]
#[cfg_attr(not(paddle_ocr), allow(dead_code))]
impl VerifiedSnapshot {
    /// Snapshots the file `path` resolves to, which the caller must then load and check by
    /// [`Self::path`]. The stamp is the one [`verify_sha256`] recorded for it under the digest
    /// `expected`, used only while the file still has it and the memo would reuse it for a repeat
    /// check; a file with no such record (none, another digest, a file replaced since, one still
    /// inside the settle window, or any file off Unix) is hashed against `expected` first, so one
    /// that does not hold it is an error before any load. A file that changed while it was hashed, or that has no
    /// checksum to hash against, keeps no record and its snapshot fails
    /// [`Self::check_unchanged`].
    pub(crate) fn take_verified(path: &Path, expected: &str, label: &str) -> Result<Self, ModelDownloadError> {
        let unresolved = |source| ModelDownloadError::Io {
            context: format!("Failed to resolve {}", path.display()),
            source,
        };
        let path = match std::fs::canonicalize(path) {
            Ok(resolved) => resolved,
            // Off Unix a path that cannot be canonicalized for a reason other than being absent (a
            // verbatim-path limit, say) is loaded as given; the checksum below still has to hold.
            Err(e) if cfg!(not(unix)) && e.kind() != std::io::ErrorKind::NotFound => {
                std::path::absolute(path).map_err(unresolved)?
            }
            Err(e) => return Err(unresolved(e)),
        };
        let recorded = |reusable_only: bool| {
            let current = current_stamp(&path)?;
            VERIFIED_FILES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&path)
                .filter(|verified| {
                    verified.sha256 == expected && verified.stamp == current && (verified.reusable || !reusable_only)
                })
                .map(|verified| verified.stamp.clone())
        };
        // A record the memo would not reuse (a file still inside the settle window, or any file off
        // Unix) cannot vouch for the file now either; only the hash taken just below can. If the
        // memo was cleared between that hash and the second lookup the snapshot has no stamp and
        // fails the check after the load, which is the safe side.
        let stamp = match recorded(true) {
            Some(stamp) => Some(stamp),
            None => {
                verify_sha256(&path, expected, label)?;
                recorded(false)
            }
        };
        Ok(Self {
            path,
            stamp,
            sha256: expected.to_string(),
            label: label.to_string(),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the file still has the stamp taken; `false` when it could not be read either time.
    /// Off Unix the stamp cannot expose a same-size rewrite that restores the modification time,
    /// so the file is also hashed again there.
    #[cfg(test)]
    pub(crate) fn unchanged_since_verified(&self) -> bool {
        self.check_unchanged().is_ok()
    }

    /// Whether the file still holds what was verified, saying why it does not.
    pub(crate) fn check_unchanged(&self) -> Result<(), ModelDownloadError> {
        let Some(stamp) = &self.stamp else {
            return Err(ModelDownloadError::Checksum(
                "no verification record was left for it".to_string(),
            ));
        };
        if current_stamp(&self.path).as_ref() != Some(stamp) {
            return Err(ModelDownloadError::Checksum(
                "it no longer holds the verified contents".to_string(),
            ));
        }
        if cfg!(unix) {
            return Ok(());
        }
        verify_sha256(&self.path, &self.sha256, &self.label)
    }
}

#[cfg(model_download)]
#[cfg_attr(not(paddle_ocr), allow(dead_code))]
fn current_stamp(path: &Path) -> Option<VerifiedStamp> {
    VerifiedStamp::of(&std::fs::metadata(path).ok()?)
}

/// Device, inode, size and nanosecond modification and change times of a file. A write,
/// truncation, or rename over the path changes it; ctime cannot be set from userland.
#[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

#[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
impl FileIdentity {
    pub(crate) fn of(metadata: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;

        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            size: metadata.size(),
            mtime: (metadata.mtime(), metadata.mtime_nsec()),
            ctime: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

/// A file this process hashed and found equal to the digest its caller required.
#[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PinnedFile {
    /// Lowercase hex SHA-256 of the verified contents.
    pub(crate) sha256: String,
    identity: FileIdentity,
}

#[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
impl PinnedFile {
    /// Whether `path` still resolves to the file whose contents were verified, unchanged.
    pub(crate) fn still_at(&self, path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|metadata| FileIdentity::of(&metadata) == self.identity)
    }
}

#[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
static PINNED_FILES: std::sync::Mutex<Vec<PinnedFile>> = std::sync::Mutex::new(Vec::new());

/// Distinct verified files remembered per process; the oldest is forgotten first.
#[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
const MAX_PINNED_FILES: usize = 256;

#[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
fn record_pinned_file(sha256: &str, identity: FileIdentity) {
    let mut files = PINNED_FILES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    files.retain(|file| file.identity != identity);
    if files.len() >= MAX_PINNED_FILES {
        files.remove(0);
    }
    files.push(PinnedFile {
        sha256: sha256.to_ascii_lowercase(),
        identity,
    });
}

/// The digest `path` was verified against by [`verify_sha256`] in this process, if the file has
/// not changed since. The record lives in memory only: a record on disk could be written by
/// whoever can write the cache, which is why every process still hashes a model before using it.
#[cfg(all(unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
pub(crate) fn pinned_file(path: &Path) -> Option<PinnedFile> {
    let identity = FileIdentity::of(&std::fs::metadata(path).ok()?);
    let files = PINNED_FILES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    files.iter().rev().find(|file| file.identity == identity).cloned()
}

#[cfg(all(test, unix, inference_ort, model_download, any(layout_detection, auto_rotate)))]
mod pinned_file_tests {
    use super::*;

    fn sha256(payload: &[u8]) -> String {
        hex::encode(Sha256::digest(payload))
    }

    #[test]
    fn a_verified_file_is_pinned_to_its_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        std::fs::write(&path, b"verified weights").unwrap();

        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();

        let pinned = pinned_file(&path).expect("a verified file is pinned");
        assert_eq!(pinned.sha256, sha256(b"verified weights"));
        assert!(pinned.still_at(&path));
    }

    #[test]
    fn a_rewritten_file_is_no_longer_pinned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        std::fs::write(&path, b"verified weights").unwrap();
        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();
        let pinned = pinned_file(&path).unwrap();

        std::fs::write(&path, b"tampered weights").unwrap();

        assert!(!pinned.still_at(&path));
        assert_eq!(pinned_file(&path), None);
    }

    #[test]
    fn a_mismatched_or_unchecked_file_is_never_pinned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        std::fs::write(&path, b"weights").unwrap();

        verify_sha256(&path, &sha256(b"other weights"), "model").unwrap_err();
        assert_eq!(pinned_file(&path), None, "a failed check pins nothing");

        verify_sha256(&path, "", "model").unwrap();
        assert_eq!(
            pinned_file(&path),
            None,
            "an empty digest skips the check and pins nothing"
        );
    }
}

#[cfg(all(test, model_download))]
mod verified_memo_tests {
    use super::*;
    use std::time::SystemTime;

    const HOUR: Duration = Duration::from_secs(60 * 60);

    fn sha256(payload: &[u8]) -> String {
        hex::encode(Sha256::digest(payload))
    }

    fn snapshot(path: &Path, payload: &[u8]) -> VerifiedSnapshot {
        VerifiedSnapshot::take_verified(path, &sha256(payload), "model").unwrap()
    }

    fn hashed() -> usize {
        HASHED_FILES.with(std::cell::Cell::get)
    }

    /// Writes `payload` with a modification time `age` in the past, then waits out the settle
    /// time, since the change time of the write cannot be backdated.
    fn write_aged(path: &Path, payload: &[u8], age: Duration) {
        write_unsettled(path, payload, age);
        std::thread::sleep(VERIFIED_STAMP_SETTLE + Duration::from_millis(100));
    }

    /// As [`write_aged`], without waiting: the change time is that of the write.
    fn write_unsettled(path: &Path, payload: &[u8], age: Duration) {
        std::fs::write(path, payload).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_unchanged_file_is_hashed_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_aged(&path, b"verified weights", HOUR);
        let before = hashed();

        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();
        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();
        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();

        assert_eq!(hashed() - before, 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_rewritten_file_is_hashed_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_aged(&path, b"verified weights", HOUR);
        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();
        let before = hashed();

        // Same length, so only the timestamps tell the two files apart.
        write_aged(&path, b"tampered weights", HOUR / 2);

        let error = verify_sha256(&path, &sha256(b"verified weights"), "model")
            .unwrap_err()
            .to_string();
        assert!(error.contains("Checksum mismatch"), "{error}");
        assert_eq!(hashed() - before, 1, "the rewritten file was read");

        verify_sha256(&path, &sha256(b"tampered weights"), "model").unwrap();
        verify_sha256(&path, &sha256(b"tampered weights"), "model").unwrap();
        assert_eq!(hashed() - before, 2, "the new contents are remembered once verified");
    }

    #[test]
    fn a_resized_file_is_hashed_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_aged(&path, b"verified weights", HOUR);
        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();
        let before = hashed();

        write_aged(&path, b"verified weights and more", HOUR);

        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap_err();
        assert_eq!(hashed() - before, 1);
    }

    #[test]
    fn a_failed_check_is_never_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_aged(&path, b"weights", HOUR);
        let before = hashed();

        verify_sha256(&path, &sha256(b"other weights"), "model").unwrap_err();
        verify_sha256(&path, &sha256(b"other weights"), "model").unwrap_err();

        assert_eq!(hashed() - before, 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_remembered_file_still_fails_another_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_aged(&path, b"weights", HOUR);
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();
        let before = hashed();

        verify_sha256(&path, &sha256(b"other weights"), "model").unwrap_err();

        assert_eq!(hashed() - before, 1);
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();
        assert_eq!(hashed() - before, 1, "the failed check kept the verified record");
    }

    #[test]
    fn a_just_written_file_is_hashed_every_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        // A modification time ahead of the clock never settles, however slow the test runs.
        std::fs::write(&path, b"fresh weights").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() + HOUR)
            .unwrap();
        let before = hashed();

        verify_sha256(&path, &sha256(b"fresh weights"), "model").unwrap();
        verify_sha256(&path, &sha256(b"fresh weights"), "model").unwrap();

        assert_eq!(hashed() - before, 2);
    }

    /// A same-size rewrite that restores the modification time changes only the change time.
    #[cfg(unix)]
    #[test]
    fn a_rewrite_that_restores_the_modification_time_is_hashed_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_aged(&path, b"verified weights", HOUR);
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();
        // Linux takes the change time from a coarse clock; a later tick keeps the rewrite's apart.
        std::thread::sleep(Duration::from_millis(50));

        std::fs::write(&path, b"tampered weights").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), modified);
        let before = hashed();

        let error = verify_sha256(&path, &sha256(b"verified weights"), "model")
            .unwrap_err()
            .to_string();
        assert!(error.contains("Checksum mismatch"), "{error}");
        assert_eq!(hashed() - before, 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_renamed_over_the_path_is_hashed_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_aged(&path, b"verified weights", HOUR);
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();

        let sibling = dir.path().join("model.onnx.partial");
        std::fs::write(&sibling, b"tampered weights").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&sibling)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        std::fs::rename(&sibling, &path).unwrap();
        let before = hashed();

        let error = verify_sha256(&path, &sha256(b"verified weights"), "model")
            .unwrap_err()
            .to_string();
        assert!(error.contains("Checksum mismatch"), "{error}");
        assert_eq!(hashed() - before, 1);
    }

    #[test]
    fn a_full_memo_is_cleared_for_a_new_file_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_unsettled(&path, b"weights", HOUR);
        let stamp = VerifiedStamp::of(&std::fs::metadata(&path).unwrap()).unwrap();
        let verified = |stamp| Verified {
            stamp,
            sha256: sha256(b"weights"),
            reusable: true,
        };
        let mut files = std::collections::HashMap::new();
        for index in 0..MAX_VERIFIED_FILES {
            let other = dir.path().join(format!("{index}.onnx"));
            insert_verified(&mut files, &other, verified(stamp.clone()));
        }
        assert_eq!(files.len(), MAX_VERIFIED_FILES);

        insert_verified(&mut files, &dir.path().join("0.onnx"), verified(stamp.clone()));
        assert_eq!(files.len(), MAX_VERIFIED_FILES, "a remembered file is updated in place");

        insert_verified(&mut files, &path, verified(stamp));
        assert_eq!(files.len(), 1);
        assert!(files.contains_key(&path));
    }

    #[test]
    fn a_verified_file_left_alone_passes_the_load_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_unsettled(&path, b"weights", HOUR);
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();

        assert!(snapshot(&path, b"weights").unchanged_since_verified());
    }

    #[test]
    fn a_just_downloaded_file_left_alone_passes_the_load_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        std::fs::write(&path, b"weights").unwrap();
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();

        assert!(snapshot(&path, b"weights").unchanged_since_verified());
    }

    #[test]
    fn a_file_changed_between_verification_and_load_is_refused_before_the_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_unsettled(&path, b"weights", HOUR);
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();

        write_unsettled(&path, b"other weights", HOUR);

        let error = VerifiedSnapshot::take_verified(&path, &sha256(b"weights"), "model")
            .err()
            .expect("the replaced file is hashed, not trusted from the old record")
            .to_string();
        assert!(error.contains("Checksum mismatch"), "{error}");
    }

    #[test]
    fn a_file_changed_during_the_load_fails_the_load_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_unsettled(&path, b"weights", HOUR);
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();
        let snapshot = snapshot(&path, b"weights");

        write_unsettled(&path, b"other weights", HOUR);

        assert!(!snapshot.unchanged_since_verified());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_renamed_over_the_path_during_the_load_fails_the_load_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_unsettled(&path, b"verified weights", HOUR);
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();
        let snapshot = snapshot(&path, b"verified weights");

        let sibling = dir.path().join("model.onnx.partial");
        std::fs::write(&sibling, b"tampered weights").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&sibling)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        std::fs::rename(&sibling, &path).unwrap();

        assert!(!snapshot.unchanged_since_verified());
    }

    #[test]
    fn an_unrecorded_file_is_hashed_before_its_load_and_then_checked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_unsettled(&path, b"weights", HOUR);
        let before = hashed();

        let snapshot = snapshot(&path, b"weights");

        assert_eq!(hashed() - before, 1, "no record, so the file was hashed");
        assert!(snapshot.unchanged_since_verified());
        write_unsettled(&path, b"other weights", HOUR);
        assert!(!snapshot.unchanged_since_verified());
    }

    #[test]
    fn an_unrecorded_file_of_the_wrong_checksum_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_unsettled(&path, b"tampered weights", HOUR);

        let error = VerifiedSnapshot::take_verified(&path, &sha256(b"weights"), "model")
            .err()
            .expect("a file that does not hash to the checksum is refused")
            .to_string();

        assert!(error.contains("Checksum mismatch"), "{error}");
    }

    #[test]
    fn an_unrecorded_file_with_no_checksum_to_hash_against_fails_the_load_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_unsettled(&path, b"weights", HOUR);

        let snapshot = VerifiedSnapshot::take_verified(&path, "", "model").unwrap();

        assert!(!snapshot.unchanged_since_verified());
    }

    #[test]
    fn a_record_made_under_another_digest_does_not_pass_for_the_requested_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_unsettled(&path, b"weights", HOUR);
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();

        let error = VerifiedSnapshot::take_verified(&path, &sha256(b"other weights"), "model")
            .err()
            .expect("the file does not hold the requested digest")
            .to_string();

        assert!(error.contains("Checksum mismatch"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_settled_record_is_reused_by_the_snapshot_until_the_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_aged(&path, b"verified weights", HOUR);
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();
        let before = hashed();

        let snapshot = snapshot(&path, b"verified weights");

        assert_eq!(
            hashed() - before,
            0,
            "a settled, unchanged file is not hashed a second time"
        );
        assert!(snapshot.unchanged_since_verified());

        // Same size, same modification time: only the inode and change time tell it apart.
        let sibling = dir.path().join("model.onnx.partial");
        std::fs::write(&sibling, b"tampered weights").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&sibling)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        std::fs::rename(&sibling, &path).unwrap();

        let error = VerifiedSnapshot::take_verified(&path, &sha256(b"verified weights"), "model")
            .err()
            .expect("the replaced file is hashed, not vouched for by the old record")
            .to_string();
        assert!(error.contains("Checksum mismatch"), "{error}");
        assert!(!snapshot.unchanged_since_verified());
    }

    #[test]
    fn a_record_the_memo_would_not_reuse_is_hashed_again_before_the_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        // The change time is fresh, so the record verify_sha256 leaves is not reusable.
        write_unsettled(&path, b"weights", HOUR);
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();
        let before = hashed();

        let snapshot = snapshot(&path, b"weights");

        assert_eq!(hashed() - before, 1);
        assert!(snapshot.unchanged_since_verified());
    }

    #[test]
    fn a_missing_file_fails_the_load_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");

        assert!(VerifiedSnapshot::take_verified(&path, &sha256(b"weights"), "model").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_whose_change_time_is_recent_is_hashed_every_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        // The modification time is old, but the write just changed the file.
        write_unsettled(&path, b"weights", HOUR);
        let before = hashed();

        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();

        assert_eq!(hashed() - before, 2);
    }

    #[cfg(not(unix))]
    #[test]
    fn an_unchanged_file_is_hashed_every_time_off_unix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_aged(&path, b"verified weights", HOUR);
        let before = hashed();

        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();
        verify_sha256(&path, &sha256(b"verified weights"), "model").unwrap();

        assert_eq!(hashed() - before, 2);
    }

    #[test]
    fn a_missing_file_fails_after_it_was_verified() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_unsettled(&path, b"weights", HOUR);
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();

        std::fs::remove_file(&path).unwrap();

        let error = verify_sha256(&path, &sha256(b"weights"), "model")
            .unwrap_err()
            .to_string();
        assert!(error.contains("Failed to open file for checksum"), "{error}");
    }

    #[cfg(all(unix, inference_ort, any(layout_detection, auto_rotate)))]
    #[test]
    fn a_remembered_file_stays_pinned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        write_aged(&path, b"weights", HOUR);
        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();
        let before = hashed();
        PINNED_FILES.lock().unwrap().retain(|file| !file.still_at(&path));
        assert_eq!(pinned_file(&path), None);

        verify_sha256(&path, &sha256(b"weights"), "model").unwrap();

        assert_eq!(hashed() - before, 0);
        assert_eq!(pinned_file(&path).expect("pinned again").sha256, sha256(b"weights"));
    }
}

#[cfg(all(test, model_download))]
mod hf_cache_tests {
    use super::*;

    fn sha256(payload: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(payload))
    }

    const CACHE_ROOT: &str = "XBERG_HF_CACHE_TEST_ROOT";

    fn run_env_child(test_name: &str, cache: &Path, offline_variable: Option<&str>) {
        crate::utils::test_support::run_child_test(test_name, CACHE_ROOT, cache, |command| {
            command
                .env("HF_HUB_CACHE", cache)
                .env_remove("XBERG_OFFLINE")
                .env_remove("HF_HUB_OFFLINE")
                .env_remove("HUGGINGFACE_HUB_OFFLINE");
            if let Some(variable) = offline_variable {
                command.env(variable, "1");
            }
        });
    }

    #[test]
    fn pinned_revision_resolves_from_standard_cache_without_network() {
        let cache = tempfile::TempDir::new().unwrap();
        let revision = "0123456789abcdef0123456789abcdef01234567";
        let cached_file = cache
            .path()
            .join("models--xberg-io--layout-models")
            .join("snapshots")
            .join(revision)
            .join("rtdetr/model.onnx");
        std::fs::create_dir_all(cached_file.parent().unwrap()).unwrap();
        std::fs::write(&cached_file, b"cached model").unwrap();

        let api = hf_hub::HFClientBuilder::new()
            .endpoint("http://127.0.0.1:1")
            .cache_dir(cache.path())
            .build_sync()
            .unwrap();
        let resolved =
            hf_cached_revision_with_client(&api, "xberg-io/layout-models", "rtdetr/model.onnx", Some(revision))
                .unwrap();

        assert_eq!(resolved.as_deref(), Some(cached_file.as_path()));
    }

    #[test]
    fn shared_resolver_returns_verified_snapshot_path_from_custom_hf_root() {
        let cache = tempfile::TempDir::new().unwrap();
        let revision = "0123456789abcdef0123456789abcdef01234567";
        let payload = b"verified cached model";
        let cached_file = cache
            .path()
            .join("models--xberg-io--layout-models")
            .join("snapshots")
            .join(revision)
            .join("rtdetr/model.onnx");
        std::fs::create_dir_all(cached_file.parent().unwrap()).unwrap();
        std::fs::write(&cached_file, payload).unwrap();

        let resolved = hf_resolve_file(
            "xberg-io/layout-models",
            "rtdetr/model.onnx",
            Some(revision),
            Some(cache.path()),
            Some(&sha256(payload)),
        )
        .unwrap();

        assert_eq!(resolved, cached_file);
    }

    #[test]
    fn shared_resolver_uses_standard_hf_hub_cache_environment() {
        let cache = tempfile::TempDir::new().unwrap();
        let revision = "0123456789abcdef0123456789abcdef01234567";
        let payload = b"standard environment cache";
        let cached_file = cache
            .path()
            .join("models--owner--repo")
            .join("snapshots")
            .join(revision)
            .join("model.onnx");
        std::fs::create_dir_all(cached_file.parent().unwrap()).unwrap();
        std::fs::write(&cached_file, payload).unwrap();

        run_env_child(
            "models::download::hf_cache_tests::standard_hf_hub_cache_environment_child",
            cache.path(),
            None,
        );
    }

    #[test]
    #[ignore = "run in an isolated subprocess by shared_resolver_uses_standard_hf_hub_cache_environment"]
    fn standard_hf_hub_cache_environment_child() {
        let Some(cache) = crate::utils::test_support::child_test_root(CACHE_ROOT) else {
            return;
        };
        let revision = "0123456789abcdef0123456789abcdef01234567";
        let payload = b"standard environment cache";
        let cached_file = cache
            .join("models--owner--repo")
            .join("snapshots")
            .join(revision)
            .join("model.onnx");

        let resolved =
            hf_resolve_file("owner/repo", "model.onnx", Some(revision), None, Some(&sha256(payload))).unwrap();

        assert_eq!(resolved, cached_file);
        #[cfg(any(
            feature = "onnx-runtime",
            all(feature = "static-embeddings", not(target_arch = "wasm32"))
        ))]
        assert_eq!(hf_cache_key(None), cache.display().to_string());
    }

    #[test]
    fn offline_cache_miss_and_corruption_never_refresh_from_network() {
        let cache = tempfile::TempDir::new().unwrap();
        let revision = "0123456789abcdef0123456789abcdef01234567";
        let cached_file = cache
            .path()
            .join("models--owner--repo")
            .join("snapshots")
            .join(revision)
            .join("corrupt.onnx");
        std::fs::create_dir_all(cached_file.parent().unwrap()).unwrap();
        std::fs::write(&cached_file, b"corrupt").unwrap();

        for variable in ["XBERG_OFFLINE", "HF_HUB_OFFLINE", "HUGGINGFACE_HUB_OFFLINE"] {
            run_env_child(
                "models::download::hf_cache_tests::offline_cache_miss_and_corruption_child",
                cache.path(),
                Some(variable),
            );
        }
    }

    #[test]
    #[ignore = "run in isolated subprocesses by offline_cache_miss_and_corruption_never_refresh_from_network"]
    fn offline_cache_miss_and_corruption_child() {
        let Some(cache) = crate::utils::test_support::child_test_root(CACHE_ROOT) else {
            return;
        };
        let revision = "0123456789abcdef0123456789abcdef01234567";
        let cached_file = cache
            .join("models--owner--repo")
            .join("snapshots")
            .join(revision)
            .join("corrupt.onnx");

        let missing = hf_resolve_file("owner/repo", "missing.onnx", Some(revision), Some(&cache), None)
            .unwrap_err()
            .to_string();
        let corrupt = hf_resolve_file(
            "owner/repo",
            "corrupt.onnx",
            Some(revision),
            Some(&cache),
            Some(&sha256(b"expected")),
        )
        .unwrap_err()
        .to_string();

        assert!(missing.contains("offline mode"), "{missing}");
        assert!(corrupt.contains("offline mode"), "{corrupt}");
        assert!(corrupt.contains("failed checksum verification"), "{corrupt}");
        assert_eq!(std::fs::read(cached_file).unwrap(), b"corrupt");
    }

    #[test]
    fn shared_resolver_rejects_invalid_checksum_before_cache_or_network_access() {
        let error = hf_resolve_file("owner/repo", "model.onnx", Some("revision"), None, Some("not-a-sha256"))
            .unwrap_err()
            .to_string();

        assert!(error.contains("Invalid SHA-256"));
    }

    #[test]
    fn offline_cache_miss_identifies_pinned_artifact() {
        let error = offline_cache_miss("owner/repo", "model.onnx", Some("abc123")).to_string();
        assert!(error.contains("offline mode"));
        assert!(error.contains("owner/repo@abc123"));
        assert!(error.contains("model.onnx"));
    }

    #[test]
    fn size_checked_verification_accepts_a_repaired_artifact() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("model.onnx");
        let payload = b"repaired model";
        std::fs::write(&path, payload).unwrap();

        verify_cached_artifact(&path, Some(payload.len() as u64), &sha256(payload), "test-model").unwrap();
    }

    #[cfg(any(feature = "candle-trocr", feature = "candle-glm-ocr"))]
    #[test]
    fn the_candle_resolver_returns_the_pinned_file_from_the_given_cache_root() {
        let cache = tempfile::TempDir::new().unwrap();
        let revision = "0123456789abcdef0123456789abcdef01234567";
        let payload = b"candle weights";
        let cached_file = cache
            .path()
            .join("models--owner--repo")
            .join("snapshots")
            .join(revision)
            .join("model.safetensors");
        std::fs::create_dir_all(cached_file.parent().unwrap()).unwrap();
        std::fs::write(&cached_file, payload).unwrap();

        let resolved = resolve_candle_artifact(
            cache.path(),
            &xberg_candle_ocr::artifacts::ArtifactRequest {
                repo_id: "owner/repo",
                filename: "model.safetensors",
                revision,
                sha256: &sha256(payload),
            },
        );

        assert_eq!(resolved.expect("the cached file matches its pin"), cached_file);
    }

    #[test]
    fn quarantine_restore_round_trip_preserves_regular_cache_entry() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("model.onnx");
        let payload = b"corrupt model";
        let expected_sha = sha256(payload);
        std::fs::write(&path, payload).unwrap();

        let quarantined =
            quarantine_hf_cache_entry(&path, Some(payload.len() as u64), &expected_sha, "test-model").unwrap();
        assert!(!path.exists());
        assert_eq!(quarantined.len(), 1);

        restore_quarantined_entries(&quarantined, Some(payload.len() as u64), &expected_sha, "test-model").unwrap();
        assert_eq!(std::fs::read(path).unwrap(), payload);
    }

    #[cfg(unix)]
    #[test]
    fn quarantine_restore_round_trip_preserves_snapshot_symlink_and_blob() {
        let dir = tempfile::TempDir::new().unwrap();
        let expected_sha = sha256(b"corrupt blob");
        let blob = dir.path().join("blobs").join(&expected_sha);
        let snapshot = dir.path().join("snapshots/revision/model.onnx");
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
        std::fs::write(&blob, b"corrupt blob").unwrap();
        std::os::unix::fs::symlink(format!("../../blobs/{expected_sha}"), &snapshot).unwrap();

        let quarantined = quarantine_hf_cache_entry(
            &snapshot,
            Some(b"corrupt blob".len() as u64),
            &expected_sha,
            "test-model",
        )
        .unwrap();
        assert_eq!(quarantined.len(), 2);
        assert!(!snapshot.exists());
        assert!(!blob.exists());

        restore_quarantined_entries(
            &quarantined,
            Some(b"corrupt blob".len() as u64),
            &expected_sha,
            "test-model",
        )
        .unwrap();
        assert_eq!(std::fs::read(&snapshot).unwrap(), b"corrupt blob");
        assert_eq!(std::fs::read(blob).unwrap(), b"corrupt blob");
    }

    #[test]
    fn quarantine_restore_handles_windows_copy_snapshot_and_sha_named_blob() {
        let dir = tempfile::TempDir::new().unwrap();
        let payload = b"corrupt copied model";
        let expected_sha = sha256(payload);
        let blob = dir.path().join("blobs").join(&expected_sha);
        let snapshot = dir.path().join("snapshots/revision/model.onnx");
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
        std::fs::write(&blob, payload).unwrap();
        std::fs::write(&snapshot, payload).unwrap();

        let quarantined =
            quarantine_hf_cache_entry(&snapshot, Some(payload.len() as u64), &expected_sha, "test-model").unwrap();

        assert_eq!(quarantined.len(), 2);
        assert!(!snapshot.exists());
        assert!(!blob.exists());
        restore_quarantined_entries(&quarantined, Some(payload.len() as u64), &expected_sha, "test-model").unwrap();
        assert_eq!(std::fs::read(snapshot).unwrap(), payload);
        assert_eq!(std::fs::read(blob).unwrap(), payload);
    }

    #[test]
    fn rollback_preserves_valid_peer_publication() {
        let dir = tempfile::TempDir::new().unwrap();
        let valid = b"new-data";
        let expected_sha = sha256(valid);
        let blob = dir.path().join("blobs").join(&expected_sha);
        let snapshot = dir.path().join("snapshots/revision/model.onnx");
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
        std::fs::write(&blob, b"bad-data").unwrap();
        std::fs::write(&snapshot, b"bad-data").unwrap();

        let quarantined =
            quarantine_hf_cache_entry(&snapshot, Some(valid.len() as u64), &expected_sha, "test-model").unwrap();
        std::fs::write(&blob, valid).unwrap();
        std::fs::write(&snapshot, valid).unwrap();

        restore_quarantined_entries(&quarantined, Some(valid.len() as u64), &expected_sha, "test-model").unwrap();

        assert_eq!(std::fs::read(&snapshot).unwrap(), valid);
        assert_eq!(std::fs::read(&blob).unwrap(), valid);
        assert!(
            quarantined.iter().all(|entry| !entry.quarantine.exists()),
            "obsolete corrupt quarantine files must be removed"
        );
    }

    #[test]
    fn rollback_refuses_to_remove_unknown_invalid_peer_entry() {
        let dir = tempfile::TempDir::new().unwrap();
        let valid = b"new-data";
        let path = dir.path().join("model.onnx");
        std::fs::write(&path, b"old-data").unwrap();
        let quarantined =
            quarantine_hf_cache_entry(&path, Some(valid.len() as u64), &sha256(valid), "test-model").unwrap();
        std::fs::write(&path, b"peer-bad").unwrap();

        let error = restore_quarantined_entries(&quarantined, Some(valid.len() as u64), &sha256(valid), "test-model")
            .unwrap_err()
            .to_string();

        assert!(error.contains("refusing to replace cache entries"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), b"peer-bad");
        assert!(quarantined[0].quarantine.exists());
    }

    #[test]
    fn successful_quarantine_cleanup_removes_backup() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("model.onnx");
        std::fs::write(&path, b"corrupt model").unwrap();
        let quarantined = quarantine_hf_cache_entry(
            &path,
            Some(b"corrupt model".len() as u64),
            &sha256(b"corrupt model"),
            "test-model",
        )
        .unwrap();
        let backup = quarantined[0].quarantine.clone();

        remove_quarantined_entries(&quarantined);

        assert!(!backup.exists());
    }

    #[test]
    fn failed_refresh_returns_the_copy_another_client_published() {
        let dir = tempfile::TempDir::new().unwrap();
        let valid = b"peer model";
        let snapshot = dir.path().join("model.onnx");
        std::fs::write(&snapshot, b"corrupt model").unwrap();
        let quarantined = quarantine_hf_cache_entry(&snapshot, None, &sha256(valid), "model.onnx").unwrap();
        std::fs::write(&snapshot, valid).unwrap();

        let resolved = settle_failed_refresh(
            Some(snapshot.clone()),
            &sha256(valid),
            "model.onnx",
            &quarantined,
            ModelDownloadError::Cache("refresh failed".to_string()),
        )
        .unwrap();

        assert_eq!(resolved, snapshot);
        assert!(!quarantined[0].quarantine.exists());
    }

    #[test]
    fn failed_refresh_without_a_published_copy_restores_the_entry_and_keeps_the_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let expected = sha256(b"valid model");
        let snapshot = dir.path().join("model.onnx");
        std::fs::write(&snapshot, b"corrupt model").unwrap();
        let quarantined = quarantine_hf_cache_entry(&snapshot, None, &expected, "model.onnx").unwrap();

        let error = settle_failed_refresh(
            None,
            &expected,
            "model.onnx",
            &quarantined,
            ModelDownloadError::Cache("refresh failed".to_string()),
        )
        .unwrap_err()
        .to_string();

        assert_eq!(
            error,
            ModelDownloadError::Cache("refresh failed".to_string()).to_string()
        );
        assert_eq!(std::fs::read(&snapshot).unwrap(), b"corrupt model");
        assert!(!quarantined[0].quarantine.exists());
    }

    #[test]
    fn artifact_file_lock_is_bounded_and_released() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("artifact.lock");
        let first = acquire_artifact_file_lock_with_timeout(&path, Duration::from_secs(1)).unwrap();

        let error = acquire_artifact_file_lock_with_timeout(&path, Duration::from_millis(100))
            .unwrap_err()
            .to_string();
        assert!(error.contains("Timed out"), "{error}");

        drop(first);
        acquire_artifact_file_lock_with_timeout(&path, Duration::from_secs(1)).unwrap();
    }
}

/// Central registry of every vendored, checked-in SHA-256 manifest across model
/// families, paired with a short family name.
///
/// Each family's manifest const is only reachable when its module is compiled, so
/// every entry is pushed under its own `#[cfg]` matching that module's feature gate.
/// Returns an empty `Vec` when no relevant feature is enabled — callers must not
/// assume non-empty. Used by the manifest coverage tests below.
#[cfg(test)]
#[allow(unused_mut)]
// Every push below is individually `#[cfg]`-gated on its family's feature, so the
// entries cannot be expressed as a single `vec![]` literal. ~keep
#[allow(clippy::vec_init_then_push)]
pub(crate) fn vendored_model_manifests() -> Vec<(&'static str, &'static str)> {
    let mut manifests = Vec::new();

    // The `embeddings` module (and therefore its manifest const) is only compiled
    // under `embedding-presets`; the const itself further requires `embeddings`,
    // non-wasm `static-embeddings`, or `test`. ~keep
    #[cfg(all(
        feature = "embedding-presets",
        any(
            feature = "embeddings",
            all(feature = "static-embeddings", not(target_arch = "wasm32")),
            test
        )
    ))]
    manifests.push(("embeddings", crate::embeddings::EMBEDDING_SHA256_MANIFEST));

    #[cfg(all(
        any(feature = "sparse-embedding-presets", feature = "sparse-embeddings"),
        any(feature = "sparse-embeddings", test)
    ))]
    manifests.push((
        "sparse_embeddings",
        crate::sparse_embeddings::SPARSE_EMBEDDING_SHA256_MANIFEST,
    ));

    #[cfg(all(
        any(feature = "late-interaction-presets", feature = "late-interaction"),
        any(feature = "late-interaction", test)
    ))]
    manifests.push((
        "late_interaction",
        crate::late_interaction::LATE_INTERACTION_SHA256_MANIFEST,
    ));

    #[cfg(all(
        any(feature = "reranker-presets", feature = "reranker"),
        any(feature = "reranker", test)
    ))]
    manifests.push(("reranking", crate::reranking::RERANKER_SHA256_MANIFEST));

    #[cfg(feature = "ner-onnx")]
    manifests.push(("gliner", crate::text::ner::gline::GLINER_SHA256_MANIFEST));

    #[cfg(feature = "candle-paddleocr-vl")]
    manifests.push((
        "paddleocr-vl",
        crate::candle_ocr::model_stager::PADDLEOCR_VL_16_SHA256_MANIFEST,
    ));

    #[cfg(feature = "candle-paddleocr-vl")]
    manifests.push((
        "paddleocr-vl-1.8",
        crate::candle_ocr::model_stager::PADDLEOCR_VL_18_SHA256_MANIFEST,
    ));

    #[cfg(all(feature = "candle-deepseek-ocr", not(target_arch = "wasm32")))]
    manifests.push((
        "deepseek-ocr",
        crate::candle_ocr::model_stager::DEEPSEEK_OCR_SHA256_MANIFEST,
    ));

    manifests
}

/// Tests for the always-compiled download watchdog. Deliberately network-free: they exercise the
/// deadline machinery with plain closures so the guard's behavior is provable in CI without any
/// HuggingFace connectivity.
#[cfg(test)]
mod download_deadline_tests {
    use super::*;
    use std::time::Duration;
    use web_time::Instant;

    #[test]
    fn with_download_deadline_returns_ok_for_fast_closure() {
        let result = with_download_deadline("fast", || Ok::<i32, String>(42));
        assert_eq!(result, Ok(42), "fast closure must return its Ok value verbatim");
    }

    #[test]
    #[serial_test::serial]
    fn deadline_reads_env_override_and_aborts_a_hung_closure() {
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("XBERG_MODEL_DOWNLOAD_TIMEOUT_SECS", "1");
        }
        assert_eq!(
            model_download_timeout(),
            Duration::from_secs(1),
            "explicit override must win"
        );

        // The closure hangs until released (or two minutes pass), far longer than any scheduling
        // delay, so a generous ceiling still tells the 1s guard apart from waiting the hang out.
        let (release, hang) = std::sync::mpsc::channel::<()>();
        let started = Instant::now();
        let result = with_download_deadline("hung", move || {
            let _ = hang.recv_timeout(Duration::from_secs(120));
            Ok::<(), String>(())
        });
        let elapsed = started.elapsed();
        let _ = release.send(());
        #[allow(unsafe_code)]
        unsafe {
            std::env::remove_var("XBERG_MODEL_DOWNLOAD_TIMEOUT_SECS");
        }

        let err = result.expect_err("a closure that outlives the deadline must return Err");
        assert!(err.contains("timed out"), "error must mention the timeout, got: {err}");
        assert!(
            elapsed >= Duration::from_secs(1) && elapsed < Duration::from_secs(60),
            "guard must fire at the 1s deadline, not wait out the hang (took {elapsed:?})"
        );
    }
}

/// Tests for the connect-timeout-hardened HF client builder (#1249). Network-free: `build_sync`
/// only constructs the reqwest client + tokio handle, so a successful build proves the injected
/// `connect_timeout` client path compiles and constructs on this platform.
#[cfg(all(
    test,
    any(
        feature = "candle-paddleocr-vl",
        feature = "candle-deepseek-ocr",
        paddle_ocr,
        auto_rotate,
        layout_detection,
        feature = "transcription",
        feature = "onnx-runtime",
        feature = "ner-onnx",
        feature = "static-embeddings"
    )
))]
mod hf_client_builder_tests {
    use super::*;

    #[test]
    fn hf_client_builder_builds_a_working_client() {
        let client = hf_client_builder().build_sync();
        assert!(
            client.is_ok(),
            "builder with injected connect-timeout client must construct offline: {:?}",
            client.err()
        );
    }

    #[test]
    fn order_ipv4_first_puts_ipv4_before_ipv6_and_is_stable() {
        use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
        let v6a = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0));
        let v4a = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(1, 1, 1, 1), 0));
        let v6b = SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::new(0x2606, 0x4700, 0, 0, 0, 0, 0, 1),
            0,
            0,
            0,
        ));
        let v4b = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(2, 2, 2, 2), 0));

        // Interleaved AAAA-first input: default getaddrinfo order can hand IPv6 out first. ~keep
        let mut addrs = vec![v6a, v4a, v6b, v4b];
        order_ipv4_first(&mut addrs);

        assert_eq!(
            addrs,
            vec![v4a, v4b, v6a, v6b],
            "IPv4 addresses must precede IPv6, preserving intra-family order"
        );
        assert!(
            !addrs[0].is_ipv6(),
            "the first address offered to the connector must be IPv4"
        );
    }
}

#[cfg(all(test, model_download))]
mod error_tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn an_unreadable_file_keeps_its_io_error_as_the_source() {
        let dir = tempfile::tempdir().unwrap();

        let error = verify_sha256(&dir.path().join("absent"), &"a".repeat(64), "model").unwrap_err();

        assert!(matches!(error, ModelDownloadError::Io { .. }), "{error:?}");
        let cause = error
            .source()
            .and_then(|source| source.downcast_ref::<std::io::Error>())
            .expect("the io error is the source");
        assert_eq!(cause.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(
            String::from(error),
            format!(
                "Failed to open file for checksum: {}",
                std::fs::File::open(dir.path().join("absent")).unwrap_err()
            )
        );
    }

    #[test]
    fn failures_without_a_cause_are_typed_and_keep_their_message() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        std::fs::write(&path, b"weights").unwrap();

        let mismatch = verify_sha256(&path, &"0".repeat(64), "model").unwrap_err();
        let offline = offline_cache_miss("owner/repo", "model.onnx", None);

        assert!(matches!(mismatch, ModelDownloadError::Checksum(_)), "{mismatch:?}");
        assert!(matches!(offline, ModelDownloadError::Offline(_)), "{offline:?}");
        assert_eq!(
            offline.to_string(),
            "offline mode is enabled (XBERG_OFFLINE or HF_HUB_OFFLINE) and 'model.onnx' from owner/repo@main is \
             not available in the local cache"
        );
    }

    #[test]
    fn an_unverifiable_artifact_that_cannot_be_read_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();

        let error = verify_cached_artifact(&dir.path().join("absent"), None, &"a".repeat(64), "model").unwrap_err();

        assert!(matches!(error, ModelDownloadError::Io { .. }), "{error:?}");
        let cause = error
            .source()
            .and_then(|source| source.downcast_ref::<std::io::Error>())
            .expect("the io error is the source");
        assert_eq!(cause.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn an_artifact_with_the_wrong_bytes_is_a_checksum_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        std::fs::write(&path, b"wrong bytes").unwrap();

        let error = verify_cached_artifact(&path, None, &"a".repeat(64), "model").unwrap_err();

        assert!(matches!(error, ModelDownloadError::Checksum(_)), "{error:?}");
    }

    #[cfg(any(feature = "ner-onnx", feature = "onnx-runtime"))]
    #[test]
    fn a_malformed_manifest_line_is_an_invalid_manifest() {
        let error = parse_sha256_manifest("short  model.onnx").unwrap_err();

        assert!(matches!(error, ModelDownloadError::InvalidManifest(_)), "{error:?}");
        assert_eq!(
            error.to_string(),
            "Invalid checksum line 1: checksum must be SHA256 hex"
        );
    }
}

/// Against a local server that accepts a request and then goes silent.
#[cfg(all(test, model_download))]
mod read_timeout_tests {
    use super::*;
    use std::io::Write as _;

    const READ_TIMEOUT: Duration = Duration::from_millis(200);
    /// Fails the test instead of hanging it when the client has no read timeout.
    const TEST_CEILING: Duration = Duration::from_secs(30);

    /// Serves one request with `response`, then keeps the connection open until the returned
    /// sender is dropped.
    fn stalling_server(response: &'static [u8]) -> (String, std::sync::mpsc::Sender<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model.onnx", listener.local_addr().unwrap());
        let (release, held) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).unwrap();
                assert_ne!(read, 0, "client closed before sending its request");
                request.extend_from_slice(&chunk[..read]);
            }
            stream.write_all(response).unwrap();
            let _ = held.recv();
        });
        (url, release)
    }

    fn client() -> reqwest::Client {
        http_client_builder(READ_TIMEOUT).no_proxy().build().unwrap()
    }

    #[tokio::test]
    async fn a_server_that_never_answers_hits_the_read_timeout() {
        let (url, _release) = stalling_server(b"");

        let error = tokio::time::timeout(TEST_CEILING, client().get(url).send())
            .await
            .expect("the read timeout must end the request")
            .expect_err("a silent server must fail the request");

        assert!(error.is_timeout(), "{error:?}");
    }

    #[tokio::test]
    async fn a_body_that_stops_midway_hits_the_read_timeout() {
        let (url, _release) = stalling_server(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc");

        let response = tokio::time::timeout(TEST_CEILING, client().get(url).send())
            .await
            .expect("the headers arrive at once")
            .expect("the headers are complete");
        let error = tokio::time::timeout(TEST_CEILING, response.bytes())
            .await
            .expect("the read timeout must end the body")
            .expect_err("a truncated body must fail");

        assert!(error.is_timeout(), "{error:?}");
    }

    #[test]
    #[serial_test::serial]
    fn read_timeout_env_override_falls_back_on_zero_and_garbage() {
        const VARIABLE: &str = "XBERG_MODEL_DOWNLOAD_READ_TIMEOUT_SECS";
        let resolve = |value: &str| {
            #[allow(unsafe_code)]
            unsafe {
                std::env::set_var(VARIABLE, value);
            }
            model_download_read_timeout()
        };

        assert_eq!(resolve("7"), Duration::from_secs(7));
        assert_eq!(resolve("0"), Duration::from_secs(30));
        assert_eq!(resolve("soon"), Duration::from_secs(30));
        #[allow(unsafe_code)]
        unsafe {
            std::env::remove_var(VARIABLE);
        }
        assert_eq!(model_download_read_timeout(), Duration::from_secs(30));
    }
}

#[cfg(all(test, any(paddle_ocr, layout_detection, auto_rotate, feature = "ner-onnx")))]
mod tests {
    use super::*;

    #[cfg(any(feature = "ner-onnx", feature = "candle-paddleocr-vl"))]
    #[test]
    fn parse_sha256_manifest_reads_entries_and_normalizes() {
        let entries = parse_sha256_manifest(
            "# comment\n\
             AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA  ./config.json\n\
             bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb  tokenizer.json\n",
        )
        .expect("valid manifest");
        assert_eq!(entries[0], ("config.json".to_string(), "a".repeat(64)));
        assert_eq!(entries[1].0, "tokenizer.json");
        assert!(parse_sha256_manifest("# only comments\n").unwrap().is_empty());
    }

    #[cfg(any(feature = "ner-onnx", feature = "candle-paddleocr-vl"))]
    #[test]
    fn parse_sha256_manifest_rejects_malformed_lines() {
        assert!(
            parse_sha256_manifest("not-a-sha256  config.json").is_err(),
            "invalid hash"
        );
        assert!(parse_sha256_manifest(&"a".repeat(64)).is_err(), "missing path");
    }

    #[test]
    fn download_lock_is_stable_per_key_and_distinct_across_keys() {
        let a1 = download_lock("xberg-io/layout-models/rtdetr/model.onnx");
        let a2 = download_lock("xberg-io/layout-models/rtdetr/model.onnx");
        let b = download_lock("xberg-io/layout-models/tatr/model.onnx");

        assert!(std::sync::Arc::ptr_eq(&a1, &a2), "same key must share one lock");
        assert!(!std::sync::Arc::ptr_eq(&a1, &b), "distinct keys must not share a lock");
    }

    #[test]
    fn download_lock_forgets_a_key_nobody_holds() {
        let idle = std::sync::Arc::downgrade(&download_lock("xberg-io/idle-model/model.onnx"));
        let held = download_lock("xberg-io/held-model/model.onnx");
        let _other = download_lock("xberg-io/other-model/model.onnx");

        assert!(idle.upgrade().is_none(), "an idle lock stayed in the map");
        assert!(
            std::sync::Arc::ptr_eq(&held, &download_lock("xberg-io/held-model/model.onnx")),
            "a held lock must survive the prune"
        );
    }

    #[test]
    fn download_lock_serializes_same_key_across_threads() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));

        let handles: Vec<_> = (0..8)
            .map(|_| {
                let (in_flight, max_seen) = (in_flight.clone(), max_seen.clone());
                std::thread::spawn(move || {
                    let lock = download_lock("same/key/file.bin");
                    let _g = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    max_seen.fetch_max(now, Ordering::SeqCst);
                    std::thread::yield_now();
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(
            max_seen.load(Ordering::SeqCst),
            1,
            "same-key critical sections must not overlap"
        );
    }
}

/// Central coverage test for [`vendored_model_manifests`], covering every model
/// family from one place instead of duplicating the well-formedness checks per
/// family. `parse_sha256_manifest` is only reachable under the feature union below
/// (matching every family that can populate the registry), so the assertion body is
/// gated the same way. Under a build with none of those features the registry itself
/// still compiles and returns an empty `Vec` (see the always-on smoke test below).
#[cfg(all(
    test,
    any(
        feature = "ner-onnx",
        feature = "candle-paddleocr-vl",
        feature = "candle-deepseek-ocr",
        feature = "onnx-runtime",
        feature = "static-embeddings"
    )
))]
mod vendored_manifest_tests {
    use super::*;

    /// Fail-closed guarantee across every model family: whichever vendored checksum
    /// manifests are reachable under the current feature set must each parse cleanly,
    /// declare at least one entry, have no duplicate paths, and use well-formed
    /// SHA-256 hex.
    #[test]
    fn every_vendored_manifest_is_well_formed_and_deduplicated() {
        let manifests = vendored_model_manifests();

        for (family, content) in &manifests {
            let entries = parse_sha256_manifest(content)
                .unwrap_or_else(|error| panic!("[{family}] manifest failed to parse: {error}"));
            assert!(!entries.is_empty(), "[{family}] manifest declares no entries");

            let mut seen_paths = std::collections::HashSet::new();
            for (path, checksum) in &entries {
                assert!(
                    seen_paths.insert(path.as_str()),
                    "[{family}] duplicate path in manifest: {path}"
                );
                assert_eq!(
                    checksum.len(),
                    64,
                    "[{family}] checksum for {path} is not 64 hex chars: {checksum}"
                );
                assert!(
                    checksum
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                    "[{family}] checksum for {path} is not lowercase hex: {checksum}"
                );
            }
        }

        eprintln!(
            "vendored_model_manifests: checked {} famil{} ({})",
            manifests.len(),
            if manifests.len() == 1 { "y" } else { "ies" },
            manifests.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(", ")
        );
    }
}

/// Always-on smoke test: [`vendored_model_manifests`] itself must compile and run
/// under any feature combination, including none, and must not panic when the
/// registry comes back empty.
#[cfg(test)]
mod vendored_manifest_registry_tests {
    use super::*;

    #[test]
    fn registry_never_panics_even_when_empty() {
        let manifests = vendored_model_manifests();
        assert!(manifests.len() <= 9, "registry declares more families than expected");
    }
}

#[cfg(all(
    test,
    any(
        feature = "ner-onnx",
        feature = "candle-paddleocr-vl",
        feature = "candle-deepseek-ocr",
        feature = "onnx-runtime",
        feature = "static-embeddings"
    )
))]
#[path = "download/manifest_validation_tests.rs"]
mod manifest_validation_tests;

#[cfg(all(test, unix, model_download))]
mod model_store_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const STORE_ROOT: &str = "XBERG_MODEL_STORE_TEST_ROOT";
    const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
    const GOOD: &[u8] = b"warmed model bytes";

    fn sha256(payload: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(payload))
    }

    fn store_file(root: &Path) -> PathBuf {
        root.join("models--owner--repo")
            .join("snapshots")
            .join(REVISION)
            .join("model.onnx")
    }

    fn set_modes(root: &Path, dir_mode: u32, file_mode: u32) {
        for entry in std::fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                set_modes(&path, dir_mode, file_mode);
            } else {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(file_mode)).unwrap();
            }
        }
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(dir_mode)).unwrap();
    }

    fn tree(root: &Path) -> Vec<(PathBuf, u64)> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            entries.push((path.clone(), metadata.len()));
            if metadata.is_dir() {
                entries.extend(tree(&path));
            }
        }
        entries.sort();
        entries
    }

    fn run_child(test: &str, store: &Path, writable: &Path) {
        crate::utils::test_support::run_child_test(test, STORE_ROOT, store, |command| {
            command
                .env("XBERG_MODEL_PATH", store)
                .env("HF_HUB_CACHE", writable)
                .env("HF_HUB_OFFLINE", "1")
                .env_remove("HUGGINGFACE_HUB_OFFLINE");
        });
    }

    fn read_only_store(payload: &[u8]) -> tempfile::TempDir {
        let store = tempfile::TempDir::new().unwrap();
        let file = store_file(store.path());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, payload).unwrap();
        set_modes(store.path(), 0o555, 0o444);
        store
    }

    #[test]
    fn a_model_resolves_from_the_read_only_store_without_writing_or_downloading() {
        let store = read_only_store(GOOD);
        let writable = tempfile::TempDir::new().unwrap();
        let before = tree(store.path());

        run_child(
            "models::download::model_store_tests::resolve_from_store_child",
            store.path(),
            writable.path(),
        );

        assert_eq!(tree(store.path()), before, "the store must not gain or change an entry");
        assert_eq!(std::fs::read_dir(writable.path()).unwrap().count(), 0);
        set_modes(store.path(), 0o755, 0o644);
    }

    #[test]
    #[ignore = "run in an isolated subprocess by a_model_resolves_from_the_read_only_store_without_writing_or_downloading"]
    fn resolve_from_store_child() {
        let Some(store) = crate::utils::test_support::child_test_root(STORE_ROOT) else {
            return;
        };
        let resolved = hf_resolve_file("owner/repo", "model.onnx", Some(REVISION), None, Some(&sha256(GOOD))).unwrap();
        assert_eq!(resolved, store_file(&store));
    }

    #[test]
    fn a_corrupted_store_file_fails_verification_and_is_left_untouched() {
        let store = read_only_store(b"bit-rotted bytes");
        let writable = tempfile::TempDir::new().unwrap();
        let before = tree(store.path());

        run_child(
            "models::download::model_store_tests::corrupted_store_child",
            store.path(),
            writable.path(),
        );

        assert_eq!(tree(store.path()), before);
        assert_eq!(std::fs::read(store_file(store.path())).unwrap(), b"bit-rotted bytes");
        set_modes(store.path(), 0o755, 0o644);
    }

    #[test]
    #[ignore = "run in an isolated subprocess by a_corrupted_store_file_fails_verification_and_is_left_untouched"]
    fn corrupted_store_child() {
        if crate::utils::test_support::child_test_root(STORE_ROOT).is_none() {
            return;
        }
        let error = hf_resolve_file("owner/repo", "model.onnx", Some(REVISION), None, Some(&sha256(GOOD)))
            .unwrap_err()
            .to_string();
        assert!(error.contains("failed checksum verification"), "{error}");
    }

    fn sealed_store(payload: &[u8]) -> tempfile::TempDir {
        let store = tempfile::TempDir::new().unwrap();
        let file = store_file(store.path());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, payload).unwrap();
        set_modes(store.path(), 0o755, 0o644);
        crate::models::store::seal_model_store(store.path()).unwrap();
        store
    }

    fn hashed() -> usize {
        HASHED_FILES.with(std::cell::Cell::get)
    }

    #[test]
    fn a_file_the_manifest_vouches_for_is_not_hashed_and_leaves_a_verification_record() {
        let store = sealed_store(GOOD);
        let file = store_file(store.path());
        let roots = [store.path().to_path_buf()];
        let trust = crate::models::store::Trust::standing_in_for_root();
        let before = hashed();

        verify_sha256_with(&file, &sha256(GOOD), "model.onnx", &roots, trust).unwrap();

        assert_eq!(hashed(), before, "a vouched file must not be hashed");
        let recorded = VERIFIED_FILES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&memo_key(&file))
            .map(|verified| (verified.stamp.clone(), verified.sha256.clone()));
        assert_eq!(
            recorded,
            Some((current_stamp(&file).unwrap(), sha256(GOOD))),
            "a snapshot of a vouched file needs the record a hash would leave"
        );
    }

    #[test]
    fn a_file_the_manifest_does_not_vouch_for_is_hashed() {
        let store = sealed_store(GOOD);
        let file = store_file(store.path());
        std::fs::write(&file, b"tampered model bytes").unwrap();
        let roots = [store.path().to_path_buf()];
        let trust = crate::models::store::Trust::standing_in_for_root();
        let before = hashed();

        let error = verify_sha256_with(&file, &sha256(GOOD), "model.onnx", &roots, trust)
            .unwrap_err()
            .to_string();

        assert_eq!(hashed(), before + 1);
        assert!(error.contains("Checksum mismatch"), "{error}");
    }

    #[test]
    fn a_repaired_writable_copy_supersedes_a_corrupt_store_file() {
        let store = read_only_store(b"bit-rotted bytes");
        let writable = tempfile::TempDir::new().unwrap();
        let repaired = store_file(writable.path());
        std::fs::create_dir_all(repaired.parent().unwrap()).unwrap();
        std::fs::write(&repaired, GOOD).unwrap();

        run_child(
            "models::download::model_store_tests::repaired_copy_child",
            store.path(),
            writable.path(),
        );

        set_modes(store.path(), 0o755, 0o644);
    }

    #[test]
    #[ignore = "run in an isolated subprocess by a_repaired_writable_copy_supersedes_a_corrupt_store_file"]
    fn repaired_copy_child() {
        let Some(store) = crate::utils::test_support::child_test_root(STORE_ROOT) else {
            return;
        };
        let resolved = hf_resolve_file("owner/repo", "model.onnx", Some(REVISION), None, Some(&sha256(GOOD))).unwrap();
        assert_ne!(resolved, store_file(&store));
        assert_eq!(std::fs::read(&resolved).unwrap(), GOOD);
        assert_eq!(std::fs::read(store_file(&store)).unwrap(), b"bit-rotted bytes");
    }

    #[test]
    fn an_offline_refresh_returns_the_repaired_writable_copy_of_a_corrupt_store_file() {
        let store = read_only_store(b"bit-rotted bytes");
        let writable = tempfile::TempDir::new().unwrap();
        let repaired = store_file(writable.path());
        std::fs::create_dir_all(repaired.parent().unwrap()).unwrap();
        std::fs::write(&repaired, GOOD).unwrap();

        run_child(
            "models::download::model_store_tests::offline_refresh_child",
            store.path(),
            writable.path(),
        );

        set_modes(store.path(), 0o755, 0o644);
    }

    #[test]
    #[ignore = "run in an isolated subprocess by an_offline_refresh_returns_the_repaired_writable_copy_of_a_corrupt_store_file"]
    fn offline_refresh_child() {
        let Some(store) = crate::utils::test_support::child_test_root(STORE_ROOT) else {
            return;
        };
        let refreshed = hf_resolve_file("owner/repo", "model.onnx", Some(REVISION), None, Some(&sha256(GOOD))).unwrap();
        assert_ne!(refreshed, store_file(&store));
        assert_eq!(std::fs::read(&refreshed).unwrap(), GOOD);

        let error = hf_resolve_file("owner/repo", "absent.onnx", Some(REVISION), None, Some(&sha256(GOOD)))
            .unwrap_err()
            .to_string();
        assert!(error.contains("not available in the local cache"), "{error}");
    }

    #[test]
    fn store_roots_are_searched_in_order_and_a_missing_root_is_skipped() {
        let first = tempfile::TempDir::new().unwrap();
        let second = tempfile::TempDir::new().unwrap();
        for (root, payload) in [(&first, b"first".as_slice()), (&second, b"second".as_slice())] {
            let file = store_file(root.path());
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, payload).unwrap();
        }
        let missing = first.path().join("absent");

        let roots = [missing.clone(), second.path().to_path_buf(), first.path().to_path_buf()];
        let found = hf_model_store_lookup(&roots, "owner/repo", "model.onnx", Some(REVISION));

        assert_eq!(found, Some(store_file(second.path())));
        assert!(!missing.exists(), "a lookup must not create the root");
        assert!(in_model_store(&store_file(second.path()), &roots));
        assert!(!in_model_store(Path::new("/elsewhere/model.onnx"), &roots));
    }
}

#[cfg(all(
    test,
    any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    )
))]
mod cache_presence_tests {
    use super::*;

    #[test]
    fn a_model_is_cached_only_with_its_model_tokenizer_and_config_files() {
        let cache = tempfile::TempDir::new().unwrap();
        let repository = cache.path().join("models--xberg-test--presence");
        let revision = "0123456789012345678901234567890123456789";
        let snapshot = repository.join("snapshots").join(revision);
        std::fs::create_dir_all(snapshot.join("onnx")).unwrap();
        let cached = || {
            hf_model_cached(
                "xberg-test/presence",
                "onnx/model.onnx",
                &[],
                Some(revision),
                Some(cache.path()),
            )
            .unwrap()
        };

        assert!(!cached());
        std::fs::write(snapshot.join("onnx/model.onnx"), "model").unwrap();
        std::fs::write(snapshot.join("tokenizer.json"), "{}").unwrap();
        assert!(!cached());
        std::fs::write(snapshot.join("onnx/config.json"), "{}").unwrap();
        assert!(cached());
    }
}
