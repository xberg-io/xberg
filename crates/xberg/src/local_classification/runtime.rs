use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::control::{WorkerControl, check_control, run_controlled, run_controlled_with_factory};
use super::policy::{invalid, model_identity, validate_config, validate_request};
use super::preparation::{PreparedModel, load_model, validate_cpu_runtime};
use super::{
    LocalClassificationConfig, LocalClassificationMode, LocalClassificationModelInfo, LocalClassificationOptions,
    LocalClassificationResult,
};

const MAX_CONCURRENT_REQUESTS: usize = 1;

fn pool_wait_timeout(waited: Duration) -> crate::XbergError {
    crate::XbergError::Timeout {
        elapsed_ms: u64::try_from(waited.as_millis()).unwrap_or(u64::MAX),
        limit_ms: u64::try_from(crate::model_cache::MODEL_WAIT_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
    }
}

struct ClassifierState {
    config: LocalClassificationConfig,
    pool: crate::model_cache::ModelCache<PreparedModel>,
    prepared_options: Mutex<Option<crate::ort_options::OrtSessionOptions>>,
    semaphore: Arc<tokio::sync::Semaphore>,
}

/// Experimental Rust-only CPU classifier for trusted, pre-staged ONNX and tokenizer artifacts.
///
/// Checksums pin the input bytes and per-asset limits cap those bytes. They do not
/// sandbox the model or tokenizer, or bound their parsed or native runtime memory.
/// The async methods require a Tokio runtime with time enabled.
#[cfg_attr(alef, alef(skip))]
pub struct LocalTextClassifier {
    state: Arc<ClassifierState>,
}

impl LocalTextClassifier {
    /// Validate an experimental classifier configuration without resolving artifacts or loading a model.
    pub fn new(config: LocalClassificationConfig) -> crate::Result<Self> {
        validate_config(&config)?;
        Ok(Self {
            state: Arc::new(ClassifierState {
                config,
                pool: crate::model_cache::ModelCache::with_capacity(MAX_CONCURRENT_REQUESTS),
                prepared_options: Mutex::new(None),
                semaphore: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_REQUESTS)),
            }),
        })
    }

    /// Offline artifact inventory and cache state for this classifier's descriptor.
    ///
    /// Resolves every pinned path from the local Hugging Face cache and never downloads. A
    /// missing artifact reports [`super::LocalClassificationArtifactState::Missing`]; a present
    /// file whose size differs from the pin reports a size mismatch. Preparation re-verifies the
    /// SHA-256 of every artifact before a session loads.
    pub fn artifacts(&self) -> crate::Result<super::LocalClassificationArtifactReport> {
        super::LocalClassificationArtifactReport::for_model(
            &self.state.config.model,
            self.state.config.cache_directory.as_deref(),
        )
    }

    /// Resolves and verifies every pinned artifact through the shared download/cache path.
    ///
    /// A cache hit performs no network request. A miss downloads only when Hugging Face offline
    /// mode is off. This is the only method that can reach the network; neither [`Self::prepare`]
    /// nor [`Self::classify`] fetches a missing asset.
    pub async fn stage(&self, options: &LocalClassificationOptions) -> crate::Result<()> {
        let started = Instant::now();
        check_control(options, started)?;
        let state = Arc::clone(&self.state);
        let worker_options = options.clone();
        run_controlled(Arc::clone(&state.semaphore), options.clone(), started, move |request| {
            let control = WorkerControl {
                state: request,
                options: worker_options,
                started,
            };
            control.check()?;
            super::preparation::stage(&state.config, &control)
        })
        .await
    }

    /// Prepare the experimental CPU session from a pre-staged, checksum-pinned immutable cache.
    ///
    /// Neither preparation nor classification fetches missing assets from the network.
    /// Cancellation and deadlines are checked before and between load stages. An already
    /// running filesystem read, tokenizer parse or ONNX session build may finish before
    /// this method returns cancellation or timeout.
    pub async fn prepare(&self, options: &LocalClassificationOptions) -> crate::Result<LocalClassificationModelInfo> {
        let started = Instant::now();
        check_control(options, started)?;
        let state = Arc::clone(&self.state);
        let worker_options = options.clone();
        run_controlled(Arc::clone(&state.semaphore), options.clone(), started, move |request| {
            let control = WorkerControl {
                state: request,
                options: worker_options,
                started,
            };
            control.check()?;
            validate_cpu_runtime()?;
            let session_options = crate::ort_options::ort_session_options();
            let identity = model_identity(&state.config);
            let model = state.pool.take_or_create_matching(
                |model| model.identity == identity && model.session_options == session_options,
                || load_model(&state.config, &control),
                pool_wait_timeout,
            )?;
            control.check()?;
            let info = model.info.clone();
            *state
                .prepared_options
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(model.session_options.clone());
            Ok(info)
        })
        .await
    }

    /// Classify using an explicitly prepared local model without provider fallback.
    ///
    /// Cancellation asks ONNX Runtime to terminate active inference and waits for the
    /// blocking worker. A deadline does not guarantee a maximum wall-clock return time.
    ///
    /// `labels` are arbitrary caller-provided labels scored through NLI entailment. They are not
    /// a trained taxonomy: see [`Self::label_source`] and [`Self::classify_trained_taxonomy`].
    pub async fn classify(
        &self,
        text: &str,
        labels: &[String],
        options: &LocalClassificationOptions,
    ) -> crate::Result<LocalClassificationResult> {
        let started = Instant::now();
        check_control(options, started)?;
        validate_request(text, labels, &self.state.config)?;
        if self
            .state
            .prepared_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none()
        {
            return Err(invalid(
                "Local classification requires explicit prepare before inference",
            ));
        }
        let state = Arc::clone(&self.state);
        run_controlled_with_factory(Arc::clone(&state.semaphore), options.clone(), started, || {
            // Copy bounded input only after admission, so queued futures do not own duplicate request buffers. ~keep
            let text = text.to_owned();
            let labels = labels.to_vec();
            let options = options.clone();
            move |request| {
                let control = WorkerControl {
                    state: request,
                    options,
                    started,
                };
                classify_admitted(&state, &text, &labels, &control)
            }
        })
        .await
    }

    /// Label semantics this adapter applies.
    ///
    /// Always [`LocalClassificationMode::CallerProvidedZeroShot`]: the staged NLI candidate scores
    /// caller labels through entailment and has no trained taxonomy.
    pub fn label_source(&self) -> LocalClassificationMode {
        LocalClassificationMode::CallerProvidedZeroShot
    }

    /// Classifies against a trained taxonomy.
    ///
    /// This adapter deliberately does not implement it. A trained classification head is a
    /// different model (the MiniLM+head candidate in #2334/#2336), and treating a caller label set
    /// as a trained taxonomy would silently change the meaning of the prediction. No
    /// fixed-taxonomy candidate is staged in the canonical inventory, so this fails explicitly
    /// rather than substituting the zero-shot path.
    ///
    /// # Errors
    ///
    /// Always returns [`crate::XbergError::Validation`] until a fixed-taxonomy candidate is staged
    /// and qualified.
    pub fn classify_trained_taxonomy(
        &self,
        _text: &str,
        _options: &LocalClassificationOptions,
    ) -> crate::Result<LocalClassificationResult> {
        Err(invalid(
            "Trained-taxonomy classification needs a staged fixed-taxonomy classification head; none is in the inventory (MiniLM+head, #2336). Caller-provided labels are zero-shot and are never treated as a trained taxonomy.",
        ))
    }
}

fn classify_admitted(
    state: &ClassifierState,
    text: &str,
    labels: &[String],
    control: &WorkerControl,
) -> crate::Result<LocalClassificationResult> {
    control.check()?;
    validate_cpu_runtime()?;
    let session_options = crate::ort_options::ort_session_options();
    let prepared = state
        .prepared_options
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if prepared.as_ref() != Some(&session_options) {
        return Err(invalid(
            "ORT options changed; explicitly prepare the local NLI classifier again",
        ));
    }
    let identity = model_identity(&state.config);
    let mut model = state.pool.take_or_create_matching(
        |model| model.identity == identity && model.session_options == session_options,
        || Err(invalid("Local NLI session is not cached; explicitly prepare again")),
        pool_wait_timeout,
    )?;
    control.check()?;
    super::execution::classify_prepared(&mut model, &state.config, text, labels, control)
}
