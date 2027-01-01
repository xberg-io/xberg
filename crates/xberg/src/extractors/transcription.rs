//! Built-in audio/video transcription extractor (speech-to-text).
//!
//! Only compiled when the `transcription` feature is enabled.
//! Registers for the audio and video MIME types declared in `core::mime`.
//!
//! The actual heavy lifting (model download + ORT inference) lives in
//! `crate::transcription`. This module is the thin "plugin" adapter that
//! the registry expects.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crate::core::config::AccelerationConfig;
use crate::core::config::ExtractionConfig;
use crate::inference::options::OnnxAccelerationCacheKey;
use crate::models::engine_cache::{DEFAULT_RESIDENT_ENGINES, EngineCache};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::transcription::decode::{PcmAudio, decode_audio_to_pcm_bounded};
use crate::transcription::engine::{TranscriptionError, TranscriptionWindowWarning, WhisperEngine, resolve_language};
use crate::transcription::model::{WhisperModelPaths, WhisperResolutionError, resolve_whisper_model};
use crate::transcription::tags::AudioTags;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::metadata::{AudioMetadata, FormatMetadata};
use crate::{Result, XbergError};
use ahash::AHashMap;
use async_trait::async_trait;
use tokio::task;
use web_time::Instant;

/// Preserve the underlying download error when reporting a model resolution failure.
fn whisper_resolution_error(error: WhisperResolutionError) -> XbergError {
    XbergError::Transcription {
        message: format!("whisper model resolution failed: {error}"),
        source: Some(Box::new(error)),
    }
}

/// Attribute key holding a segment's start time (milliseconds, as a decimal string).
const ATTR_START_MS: &str = "start_ms";
/// Attribute key holding a segment's end time (milliseconds, as a decimal string).
const ATTR_END_MS: &str = "end_ms";

/// Push transcript text onto `doc` as one or more `Paragraph` elements.
///
/// When `timestamps` is `false`, all segment text is joined into a single flat
/// paragraph (matching the pre-#306 behavior, since there is no per-segment
/// timing to preserve). When `true`, each non-empty `(start_ms, end_ms, text)`
/// segment becomes its own `Paragraph` element carrying `start_ms`/`end_ms`
/// attributes, so callers get segment boundaries and per-segment timestamps
/// without a new binding-visible type.
fn push_transcript_elements(doc: &mut InternalDocument, segments: &[(u32, u32, String)], timestamps: bool) {
    if timestamps {
        for (start_ms, end_ms, text) in segments {
            if text.is_empty() {
                continue;
            }
            let mut element = InternalElement::text(ElementKind::Paragraph, text.as_str(), 0);
            let mut attributes = AHashMap::default();
            attributes.insert(ATTR_START_MS.to_string(), start_ms.to_string());
            attributes.insert(ATTR_END_MS.to_string(), end_ms.to_string());
            element.attributes = Some(attributes);
            doc.push_element(element);
        }
        return;
    }

    let joined = segments
        .iter()
        .map(|(_, _, text)| text.as_str())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if !joined.is_empty() {
        doc.push_element(InternalElement::text(ElementKind::Paragraph, &joined, 0));
    }
}

/// Surface each skipped 30-second window as a document-level warning, so a
/// caller sees that part of the recording could not be transcribed instead of
/// silently receiving a shortened transcript (GH#1944).
fn push_transcription_warnings(doc: &mut InternalDocument, warnings: &[TranscriptionWindowWarning]) {
    for warning in warnings {
        doc.processing_warnings.push(crate::types::ProcessingWarning {
            source: "transcription".into(),
            message: format!(
                "Whisper could not decode the {}..{} ms window; it was skipped and its text is missing: {}",
                warning.start_ms, warning.end_ms, warning.message
            )
            .into(),
        });
    }
}

/// Process-wide cache of loaded `WhisperEngine` instances, keyed by the
/// canonical model paths and the acceleration (encoder|tokenizer|acceleration). Mirrors the pattern in
/// `crate::reranking::get_or_init_engine`.
static ENGINES: LazyLock<EngineCache<String, WhisperEngine>> =
    LazyLock::new(|| EngineCache::bounded(DEFAULT_RESIDENT_ENGINES));

/// Semaphore that limits the number of concurrent Whisper inference calls.
///
/// The budget matches `resolve_thread_budget` — the same value used by the
/// embedding and reranking semaphores so all ORT inference shares one
/// per-process concurrency bound.
static TRANSCRIPTION_SEMAPHORE: LazyLock<Arc<tokio::sync::Semaphore>> = LazyLock::new(|| {
    let budget = crate::core::config::concurrency::resolve_thread_budget(None);
    Arc::new(tokio::sync::Semaphore::new(budget))
});

/// Cache key for a loaded engine — stable across calls with identical model files.
fn engine_cache_key(paths: &WhisperModelPaths, acceleration: Option<&AccelerationConfig>) -> String {
    format!(
        "{}|{}|{:?}",
        paths.encoder.display(),
        paths.tokenizer.display(),
        OnnxAccelerationCacheKey::new(acceleration)
    )
}

/// Return a cached `WhisperEngine` for `paths`, building and caching one on
/// the first call for each distinct model and acceleration.
fn get_or_build_engine(
    paths: &WhisperModelPaths,
    acceleration: Option<&AccelerationConfig>,
) -> Result<Arc<WhisperEngine>> {
    #[cfg(test)]
    if engine_requests::record(&paths.encoder, acceleration) {
        return Err(XbergError::transcription("engine request recorded"));
    }
    let key = engine_cache_key(paths, acceleration);
    ENGINES.get_or_try_init(key, || {
        WhisperEngine::load(paths, acceleration)
            .map_err(|e| XbergError::transcription(format!("whisper engine load failed: {e}")))
    })
}

/// Run `build` on Tokio's blocking pool: loading a model builds its ONNX sessions, which would
/// otherwise stall every other task on the async worker.
async fn build_on_blocking_pool<T, F>(build: F) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    task::spawn_blocking(build)
        .await
        .map_err(crate::core::runtime::join_error)?
}

/// Run `future` under a wall-clock deadline, bounding total async work.
///
/// A `timeout` of `None` disables the bound and simply awaits `future`. On
/// elapse, `future` is dropped (canceling any `.await` points inside it;
/// already-spawned `spawn_blocking` tasks keep running to completion in the
/// background but their result is discarded) and a
/// [`XbergError::Transcription`](crate::XbergError) is returned so callers get
/// a clear error instead of blocking forever.
async fn apply_timeout<T, Fut>(timeout: Option<Duration>, future: Fut) -> Result<T>
where
    Fut: std::future::Future<Output = Result<T>>,
{
    match timeout {
        Some(limit) => tokio::time::timeout(limit, future)
            .await
            .map_err(|_| timeout_error(limit))?,
        None => future.await,
    }
}

/// The error of a transcription that ran past its `limit`.
fn timeout_error(limit: Duration) -> XbergError {
    let secs = limit.as_secs_f64();
    XbergError::transcription(format!(
        "Transcription exceeded transcription.transcription_timeout_secs limit of {secs} s. \
             Increase `transcription.transcription_timeout_secs`, use a smaller Whisper model, or \
             shorten the input."
    ))
}

/// Whether inference has to stop: the extraction was cancelled, or the transcription `deadline`
/// passed. Dropping the awaiting future does not end a blocking task, so the task asks itself.
fn stop_requested(cancel: Option<&crate::cancellation::CancellationToken>, deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|deadline| Instant::now() >= deadline) || crate::cancellation::check_stopped(cancel).is_err()
}

/// Runs `task` on the blocking pool while holding a permit from `semaphore`.
///
/// The permit is moved *into* the blocking closure rather than held by this future. A
/// `spawn_blocking` task cannot be cancelled — dropping its `JoinHandle` detaches it and the
/// closure still runs to completion — so a permit owned by the awaiting future is released the
/// moment a caller times out or drops, while the Whisper inference it was bounding continues.
/// `run_transcription_pipeline` is wrapped in [`apply_timeout`], so a `transcription.transcription_timeout_secs`
/// expiry drops that future on a live, designed-in code path, not a hypothetical one. Repeated
/// abandoned calls then exceed the configured concurrency and keep several models resident on
/// the blocking pool (same defect as GH#1641, which fixed the reranker; this is the transcription
/// half). Taking the semaphore as a parameter also gives the tests a locally-owned semaphore,
/// since the global one's permit count is 1 on a small host. ~keep
async fn transcribe_holding_permit<T, E, F>(semaphore: Arc<tokio::sync::Semaphore>, task: F) -> Result<T>
where
    F: FnOnce() -> std::result::Result<T, E> + Send + 'static,
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let permit = semaphore
        .acquire_owned()
        .await
        .map_err(|e| XbergError::transcription(format!("semaphore closed: {e}")))?;

    task::spawn_blocking(move || {
        let _permit = permit;
        task()
    })
    .await
    .map_err(crate::core::runtime::join_error)?
    .map_err(|e| XbergError::transcription(format!("whisper inference failed: {e}")))
}

/// Where the audio to decode comes from.
enum AudioSource<'a> {
    Bytes(&'a [u8]),
    /// The caller's shared buffer, moved into the decode task by handle.
    Shared(bytes::Bytes),
    #[cfg(not(target_arch = "wasm32"))]
    Path(&'a std::path::Path),
}

/// [`AudioSource`] moved into the blocking decode task. A path is opened (and memory-mapped
/// when large) inside the task instead of being copied into a `Vec` first.
enum OwnedAudioSource {
    Bytes(bytes::Bytes),
    #[cfg(not(target_arch = "wasm32"))]
    Path(std::path::PathBuf),
}

impl AudioSource<'_> {
    fn into_owned(self) -> OwnedAudioSource {
        match self {
            Self::Bytes(bytes) => OwnedAudioSource::Bytes(bytes::Bytes::copy_from_slice(bytes)),
            Self::Shared(bytes) => OwnedAudioSource::Bytes(bytes),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Path(path) => OwnedAudioSource::Path(path.to_path_buf()),
        }
    }
}

/// Decode audio, resolve/load the Whisper model, and run inference.
///
/// This is the portion of transcription that [`TranscriptionExtractor::extract_content`]
/// bounds with [`TranscriptionConfig::transcription_timeout_secs`](crate::core::config::transcription::TranscriptionConfig::transcription_timeout_secs)
/// via [`apply_timeout`]. Split out as a free function (rather than inlined) so the
/// timeout wrapper composes cleanly around it.
async fn run_transcription_pipeline(
    source: AudioSource<'_>,
    mime_type: &str,
    tcfg: &crate::core::config::transcription::TranscriptionConfig,
    acceleration: Option<AccelerationConfig>,
    cancel: Option<crate::cancellation::CancellationToken>,
) -> Result<InternalDocument> {
    let started = Instant::now();
    let source = source.into_owned();
    let max_bytes_for_decode = tcfg.max_bytes;
    let max_duration_for_decode = tcfg.max_duration_ms;
    let decode_cancel = cancel.clone();
    let (pcm, tags): (PcmAudio, crate::transcription::tags::AudioTags) = task::spawn_blocking(move || {
        let mapped;
        let bytes: &[u8] = match &source {
            OwnedAudioSource::Bytes(bytes) => bytes,
            #[cfg(not(target_arch = "wasm32"))]
            OwnedAudioSource::Path(path) => {
                mapped = crate::core::io::open_file_bytes(path)?;
                &mapped
            }
        };
        let pcm = decode_audio_to_pcm_bounded(
            bytes,
            max_bytes_for_decode,
            max_duration_for_decode,
            decode_cancel.as_ref(),
        )?;
        let tags = crate::transcription::tags::read_audio_tags(bytes);
        Ok::<_, XbergError>((pcm, tags))
    })
    .await
    .map_err(crate::core::runtime::join_error)??;

    let paths = {
        let model = tcfg.model;
        let cache_dir = tcfg.model_cache_dir.clone();
        let allow_network = tcfg.allow_network;
        let verify_hash = tcfg.verify_hash;
        task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(paths) = engine_requests::paths(cache_dir.as_deref()) {
                return Ok(paths);
            }
            resolve_whisper_model(model, cache_dir.as_deref(), allow_network, verify_hash)
        })
        .await
        .map_err(crate::core::runtime::join_error)?
        .map_err(whisper_resolution_error)?
    };

    let engine = build_on_blocking_pool(move || get_or_build_engine(&paths, acceleration.as_ref())).await?;

    let (segments, warnings) = transcribe_within_limit(engine, pcm.clone(), tcfg, started, cancel).await?;

    let mut doc = build_audio_document(tags, &pcm, mime_type);
    push_transcription_warnings(&mut doc, &warnings);
    push_transcript_elements(&mut doc, &segments, tcfg.timestamps);
    Ok(doc)
}

/// Run inference under a permit, stopping between windows once the transcription limit, counted
/// from `started`, has passed.
async fn transcribe_within_limit(
    engine: Arc<WhisperEngine>,
    pcm: PcmAudio,
    tcfg: &crate::core::config::transcription::TranscriptionConfig,
    started: Instant,
    cancel: Option<crate::cancellation::CancellationToken>,
) -> Result<(Vec<(u32, u32, String)>, Vec<TranscriptionWindowWarning>)> {
    let limit = crate::core::config::timeout::timeout_from_secs(tcfg.transcription_timeout_secs);
    let language = tcfg.language.clone();
    let timestamps = tcfg.timestamps;

    infer_within_limit(limit, started, cancel, move |stop| {
        engine.transcribe_segments_with_warnings(&pcm, language.as_deref(), timestamps, stop)
    })
    .await
}

/// Run `infer` under a permit and hand it the check that tells it to stop; `infer` returns `None`
/// when it stopped early. Apart from the engine so the deadline can be tested without a model.
async fn infer_within_limit<T, F>(
    limit: Option<Duration>,
    started: Instant,
    cancel: Option<crate::cancellation::CancellationToken>,
    infer: F,
) -> Result<T>
where
    F: FnOnce(&dyn Fn() -> bool) -> std::result::Result<Option<T>, TranscriptionError> + Send + 'static,
    T: Send + 'static,
{
    // A limit too long to add to the clock never expires. ~keep
    let deadline = limit.and_then(|limit| started.checked_add(limit));

    let inferred = transcribe_holding_permit(TRANSCRIPTION_SEMAPHORE.clone(), move || {
        infer(&|| stop_requested(cancel.as_ref(), deadline))
    })
    .await?;

    inferred.ok_or_else(|| match limit {
        // The task can stop at the deadline before the timer around this future has fired. ~keep
        Some(limit) if deadline.is_some_and(|deadline| Instant::now() >= deadline) => timeout_error(limit),
        _ => XbergError::Cancelled,
    })
}

/// Validate the transcription config and size limit, then run the pipeline under its timeout.
async fn extract_audio(
    source: AudioSource<'_>,
    len: u64,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let tcfg = config.transcription.as_ref().filter(|c| c.enabled).ok_or_else(|| {
        XbergError::transcription(
            "Transcription requested for audio/video input, but no `transcription` \
                 config block was provided (or `enabled` is false). \
                 Add `transcription = { enabled = true, model = \"tiny\" }` (or equivalent) \
                 to your ExtractionConfig.",
        )
    })?;

    // Checked before the audio is decoded or a model is fetched. ~keep
    resolve_language(tcfg.language.as_deref())
        .map_err(|error| XbergError::validation(format!("transcription.language: {error}")))?;

    if let Some(max_b) = tcfg.max_bytes
        && len > max_b
    {
        return Err(XbergError::transcription(format!(
            "Input size {len} bytes exceeds transcription.max_bytes limit of {max_b}"
        )));
    }

    apply_timeout(
        crate::core::config::timeout::timeout_from_secs(tcfg.transcription_timeout_secs),
        run_transcription_pipeline(
            source,
            mime_type,
            tcfg,
            config.acceleration.clone(),
            config.runtime.cancel_token.clone(),
        ),
    )
    .await
}

/// The transcription extractor.
///
/// Priority is the normal default (50). If a user registers a custom
/// higher-priority transcription backend via the plugin system, it will win.
#[cfg_attr(alef, alef(skip))]
pub struct TranscriptionExtractor;

impl Plugin for TranscriptionExtractor {
    fn name(&self) -> &str {
        "transcription"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for TranscriptionExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_audio(AudioSource::Bytes(content), content.len() as u64, mime_type, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let len = content.len() as u64;
        extract_audio(AudioSource::Shared(content), len, mime_type, config).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let len = std::fs::metadata(path).map_err(XbergError::from)?.len();
        extract_audio(AudioSource::Path(path), len, mime_type, config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[
            "audio/mpeg",
            "audio/mp4",
            "audio/wav",
            "audio/flac",
            "audio/ogg",
            "audio/webm",
            "video/mp4",
            "video/quicktime",
            "video/x-matroska",
            "video/mpeg",
        ]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
impl TranscriptionExtractor {
    fn extract_sync(&self, content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let tcfg = config.transcription.as_ref().filter(|c| c.enabled).ok_or_else(|| {
            XbergError::transcription(
                "Transcription requested for audio/video input, but no `transcription` \
                 config block was provided (or `enabled` is false). \
                 Add `transcription = { enabled = true, model = \"tiny\" }` (or equivalent) \
                 to your ExtractionConfig.",
            )
        })?;

        if let Some(max_b) = tcfg.max_bytes
            && content.len() as u64 > max_b
        {
            return Err(XbergError::transcription(format!(
                "Input size {} bytes exceeds transcription.max_bytes limit of {}",
                content.len(),
                max_b
            )));
        }

        let pcm = decode_audio_to_pcm_bounded(
            content,
            tcfg.max_bytes,
            tcfg.max_duration_ms,
            config.runtime.cancel_token.as_ref(),
        )?;
        let tags = crate::transcription::tags::read_audio_tags(content);

        let paths = resolve_whisper_model(
            tcfg.model,
            tcfg.model_cache_dir.as_deref(),
            tcfg.allow_network,
            tcfg.verify_hash,
        )
        .map_err(whisper_resolution_error)?;

        let engine = get_or_build_engine(&paths, config.acceleration.as_ref())?;

        let (segments, warnings) = engine
            .transcribe_segments_with_warnings(&pcm, tcfg.language.as_deref(), tcfg.timestamps, || false)
            .map_err(|e| XbergError::transcription(format!("whisper inference failed: {e}")))?
            .ok_or(XbergError::Cancelled)?;

        let mut doc = build_audio_document(tags, &pcm, mime_type);
        push_transcription_warnings(&mut doc, &warnings);
        push_transcript_elements(&mut doc, &segments, tcfg.timestamps);
        Ok(doc)
    }
}

/// Construct an [`InternalDocument`] with metadata derived from audio tags and decoded PCM.
///
/// Populates the common [`Metadata`] fields (title, authors, created_at, language) from tag data
/// and attaches an [`AudioMetadata`] carrying codec/container/sample-rate/channel/bitrate info.
/// The caller pushes transcript text as a `Paragraph` element after Whisper inference.
fn build_audio_document(tags: AudioTags, pcm: &PcmAudio, mime_type: &str) -> InternalDocument {
    let audio_meta = AudioMetadata {
        duration_ms: tags.duration_ms.or(Some(pcm.duration_ms)),
        codec: tags.container.clone(),
        container: tags.container,
        sample_rate_hz: tags.sample_rate_hz.or(Some(pcm.sample_rate_hz)),
        channels: tags.channels.or(Some(pcm.channels)),
        bitrate: tags.bitrate,
    };

    let mut doc = InternalDocument::new("audio-transcript");
    doc.mime_type = mime_type.to_string();
    doc.metadata.title = tags.title;
    doc.metadata.authors = tags.artist.map(|a| vec![a]);
    doc.metadata.record_created_at(tags.year.as_deref());
    doc.metadata.language = tags.language;
    doc.metadata.format = Some(FormatMetadata::Audio(audio_meta));
    doc
}

#[cfg(test)]
mod permit_tests {
    use super::*;
    use std::future::Future;
    use std::sync::Barrier;
    use std::task::Poll;

    #[tokio::test]
    async fn permit_stays_with_the_blocking_task_when_the_waiter_is_cancelled() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        let release = Arc::new(Barrier::new(2));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();

        let mut waiter = Box::pin(transcribe_holding_permit(Arc::clone(&semaphore), {
            let release = Arc::clone(&release);
            move || -> std::result::Result<Vec<(u32, u32, String)>, String> {
                let _ = started_tx.send(());
                release.wait();
                Ok(Vec::new())
            }
        }));

        let first = std::future::poll_fn(|cx| Poll::Ready(Future::poll(waiter.as_mut(), cx))).await;
        assert!(
            first.is_pending(),
            "the blocking task must still be running after the first poll"
        );
        started_rx.await.expect("the blocking task must have started");

        drop(waiter);

        // Observe first, release the barrier second, assert last. Asserting before the
        // `release.wait()` below parks the blocking-pool thread on the barrier forever when the
        // assertion fails, so the test binary never exits and the whole job dies on a timeout --
        // which CI reports as `cancelled`, not as this failure. ~keep
        let permit_withheld = Arc::clone(&semaphore).try_acquire_owned().is_err();

        release.wait();

        assert!(
            permit_withheld,
            "a cancelled waiter must not return the permit while its blocking task is still running"
        );
        let regained = tokio::time::timeout(std::time::Duration::from_secs(5), semaphore.acquire()).await;
        assert!(
            regained.is_ok(),
            "the permit must return once the blocking task finishes"
        );
    }

    #[tokio::test]
    async fn permit_is_returned_after_a_completed_call() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));

        let results = transcribe_holding_permit(
            Arc::clone(&semaphore),
            || -> std::result::Result<Vec<(u32, u32, String)>, String> { Ok(Vec::new()) },
        )
        .await
        .expect("the task must succeed");

        assert_eq!(results.len(), 0, "the stub task returns no segments");
        assert_eq!(
            semaphore.available_permits(),
            1,
            "a completed call must release its permit"
        );
    }

    #[tokio::test]
    async fn a_slow_engine_load_leaves_the_async_worker_free() {
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let concurrent = tokio::spawn(async move { release_tx.send(7_u32) });

        let received = build_on_blocking_pool(move || {
            release_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .map_err(|e| XbergError::transcription(format!("no concurrent progress: {e}")))
        })
        .await
        .expect("a task on the same worker must run while the load is still in progress");

        assert_eq!(received, 7);
        concurrent
            .await
            .expect("the concurrent task must not panic")
            .expect("the load must still be waiting for the message");
    }

    #[tokio::test]
    async fn semaphore_closed_error_names_the_semaphore() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        semaphore.close();

        let err = transcribe_holding_permit(semaphore, || -> std::result::Result<Vec<(u32, u32, String)>, String> {
            Ok(Vec::new())
        })
        .await
        .expect_err("a closed semaphore must be surfaced as an error");

        assert!(err.to_string().contains("semaphore closed"), "{err}");
    }

    #[tokio::test]
    async fn inference_error_is_surfaced_separately_from_a_join_error() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));

        let err = transcribe_holding_permit(semaphore, || -> std::result::Result<Vec<(u32, u32, String)>, String> {
            Err("decoder rejected the clip".to_string())
        })
        .await
        .expect_err("the inner error must propagate");

        assert!(err.to_string().contains("whisper inference failed"), "{err}");
        assert!(err.to_string().contains("decoder rejected the clip"), "{err}");
    }
}

/// Bound the resident engines of this module's cache, or lift the bound with `None`.
pub(crate) fn set_resident_limit(max_resident: Option<std::num::NonZeroUsize>) {
    ENGINES.set_limit(max_resident);
}

/// Drop every resident Whisper engine, for a changed sessions-per-model count. Returns how many
/// engines were removed.
pub(crate) fn clear_engine_cache() -> usize {
    ENGINES.clear()
}

#[cfg(test)]
pub(crate) fn resident_limit() -> std::num::NonZeroUsize {
    ENGINES.limit()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod cache_clear_tests {
    use super::*;

    fn resident_test_engine() -> Option<WhisperEngine> {
        WhisperEngine::test_engine_for_cache()
    }

    fn insert_engine(engine: WhisperEngine, key: &str) {
        ENGINES
            .get_or_try_init(key.to_string(), || Ok::<_, XbergError>(engine))
            .expect("test engine cache insert");
    }

    #[test]
    fn the_engine_cache_key_separates_accelerations() {
        let paths = WhisperModelPaths {
            encoder: "encoder.onnx".into(),
            decoder: "decoder.onnx".into(),
            decoder_with_past: "decoder_with_past.onnx".into(),
            tokenizer: "tokenizer.json".into(),
            config: "config.json".into(),
            n_mels: 80,
        };
        let with = |provider| AccelerationConfig { provider, device_id: 0 };
        let cpu = with(crate::ExecutionProviderType::Cpu);
        let cuda = with(crate::ExecutionProviderType::Cuda);

        assert_eq!(
            engine_cache_key(&paths, Some(&cpu)),
            engine_cache_key(&paths, Some(&cpu.clone()))
        );
        assert_ne!(
            engine_cache_key(&paths, Some(&cpu)),
            engine_cache_key(&paths, Some(&cuda))
        );
    }

    #[test]
    #[serial_test::serial]
    fn changed_session_options_drop_resident_whisper_engines() {
        let Some(engine) = resident_test_engine() else {
            return;
        };
        insert_engine(engine, "session-options-clear-test");
        let previous = crate::ort_session_options();

        crate::set_ort_session_options(&crate::OrtSessionOptions {
            cpu_arena: !previous.cpu_arena,
            ..previous.clone()
        });
        let resident = ENGINES.len();
        crate::set_ort_session_options(&previous);

        assert_eq!(resident, 0);
    }

    #[test]
    #[serial_test::serial]
    fn changing_sessions_per_model_and_clearing_caches_drop_resident_whisper_engines() {
        let Some(engine) = resident_test_engine() else {
            return;
        };
        insert_engine(engine, "sessions-per-model-clear-test");
        assert_eq!(ENGINES.len(), 1);

        let previous = crate::ort_sessions_per_model();
        let next = if previous == 2 { 3 } else { 2 };
        crate::set_ort_sessions_per_model(next);
        assert_eq!(
            ENGINES.len(),
            0,
            "a changed session count must drop resident Whisper engines"
        );
        crate::set_ort_sessions_per_model(i32::try_from(previous).unwrap_or(1));

        let Some(engine) = resident_test_engine() else {
            return;
        };
        insert_engine(engine, "public-clear-test");
        assert_eq!(ENGINES.len(), 1);
        assert!(
            crate::clear_engine_caches() >= 1,
            "clear_engine_caches must include resident Whisper engines"
        );
        assert_eq!(ENGINES.len(), 0);
    }
}

/// Records the acceleration of each engine requested for a model under an armed directory and fails
/// the request, so a test can drive the extraction routes without a model.
#[cfg(test)]
mod engine_requests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use super::*;

    type Requests = Vec<Option<AccelerationConfig>>;

    static ARMED: Mutex<Vec<(PathBuf, Requests)>> = Mutex::new(Vec::new());

    fn armed() -> std::sync::MutexGuard<'static, Vec<(PathBuf, Requests)>> {
        ARMED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn arm(directory: &Path) {
        armed().push((directory.to_path_buf(), Vec::new()));
    }

    pub(super) fn take(directory: &Path) -> Requests {
        let mut armed = armed();
        let index = armed.iter().position(|(armed, _)| armed == directory);
        index.map(|index| armed.remove(index).1).unwrap_or_default()
    }

    /// Stands in for model resolution when `cache_dir` is armed.
    pub(super) fn paths(cache_dir: Option<&Path>) -> Option<WhisperModelPaths> {
        let directory = cache_dir?;
        armed()
            .iter()
            .any(|(armed, _)| armed == directory)
            .then(|| WhisperModelPaths {
                encoder: directory.join("encoder.onnx"),
                decoder: directory.join("decoder.onnx"),
                decoder_with_past: directory.join("decoder_with_past.onnx"),
                tokenizer: directory.join("tokenizer.json"),
                config: directory.join("config.json"),
                n_mels: 80,
            })
    }

    pub(super) fn record(encoder: &Path, acceleration: Option<&AccelerationConfig>) -> bool {
        match armed()
            .iter_mut()
            .find(|(directory, _)| encoder.parent() == Some(directory))
        {
            Some((_, requests)) => {
                requests.push(acceleration.cloned());
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod acceleration_route_tests {
    use super::*;
    use crate::core::config::transcription::TranscriptionConfig;

    #[tokio::test]
    async fn every_extraction_route_requests_the_engine_with_the_configured_acceleration() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let audio = crate::transcription::decode::silent_wav(16_000, 1_600);
        let path = directory.path().join("silence.wav");
        std::fs::write(&path, &audio).expect("write the audio file");
        let acceleration = AccelerationConfig {
            provider: crate::ExecutionProviderType::Cuda,
            device_id: 5,
        };
        let config = ExtractionConfig {
            transcription: Some(TranscriptionConfig {
                enabled: true,
                model_cache_dir: Some(directory.path().to_path_buf()),
                allow_network: false,
                ..Default::default()
            }),
            acceleration: Some(acceleration.clone()),
            ..Default::default()
        };
        let extractor = TranscriptionExtractor;

        engine_requests::arm(directory.path());
        let from_bytes = extractor.extract_content(&audio, "audio/wav", &config).await;
        let from_shared = extractor
            .extract_shared(bytes::Bytes::from(audio.clone()), "audio/wav", &config)
            .await;
        let from_path = extractor.extract_path(&path, "audio/wav", &config).await;

        assert!(from_bytes.is_err() && from_shared.is_err() && from_path.is_err());
        assert_eq!(engine_requests::take(directory.path()), vec![Some(acceleration); 3]);
    }
}
