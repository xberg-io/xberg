//! Whisper ONNX inference engine.
//!
//! Loads three ONNX sessions (encoder, decoder, decoder_with_past) and runs
//! autoregressive greedy decoding to produce a transcript string from 16 kHz
//! mono f32 PCM audio.
//!
//! # Thread safety
//!
//! `WhisperEngine` is `Send + Sync`. Each of the three sessions (encoder,
//! decoder, decoder_with_past) is served by a [`crate::inference::pool::SessionPool`],
//! and both decoder passes of a merged layout share one pool;
//! a session lock is held for one `run` call at a time, never across decode
//! steps or for two sessions at once.
//!
//! # Architecture
//!
//! For each audio chunk of at most 30 seconds, ended in a pause where one is near, the engine:
//! 1. Computes a log-mel spectrogram (shape `[1, n_mels, 3000]`) using the in-tree [`LogMelFrontend`](crate::transcription::mel).
//! 2. Runs the encoder to obtain cross-attention key-value states.
//! 3. Seeds the decoder with a prompt
//!    `[<|startoftranscript|>, <|{lang}|>, <|transcribe|>, <|notimestamps|>]`
//!    (the trailing `<|notimestamps|>` token is omitted when timestamps are
//!    requested — see [`build_decoder_prompt_tokens`]).
//! 4. Greedily generates tokens by running `decoder` (step 0) and then
//!    `decoder_with_past` (steps 1…N), accumulating KV-cache tensors. A merged
//!    decoder (one graph for both passes) is also told which branch to run
//!    through its `use_cache_branch` input.
//! 5. Stops on `<|endoftext|>` or a configurable max-token limit (448).
//! 6. When timestamps were requested, pairs up the emitted `<|x.xx|>` tokens
//!    into per-segment `(start_ms, end_ms, text)` triples (see
//!    [`parse_timestamped_segments`]) and decodes each segment's text tokens
//!    separately; otherwise decodes the whole token stream as one segment.
//!    Whisper timestamp tokens are ordinary (non-`special`) vocabulary
//!    entries, so `Tokenizer::decode(.., skip_special_tokens=true)` does
//!    *not* strip them — they must be parsed out explicitly before decoding
//!    or they leak into the transcript as literal `<|x.xx|>` text.

use std::collections::HashMap;
use std::sync::Arc;

use crate::core::config::acceleration::AccelerationConfig;
use crate::fork_safety::PidSession;
use ndarray::{Array1, Array2, Array3, Array4};
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Value;
use thiserror::Error;
use tokenizers::Tokenizer;

use crate::transcription::decode::PcmAudio;
use crate::transcription::mel::LogMelFrontend;
use crate::transcription::model::WhisperModelPaths;

/// Whisper operates on 30-second windows at 16 kHz.
const WHISPER_SAMPLE_RATE: usize = 16_000;
/// 30-second window in samples.
const WHISPER_CHUNK_SAMPLES: usize = WHISPER_SAMPLE_RATE * 30;
/// How far before a window's end a quieter point is looked for to end it at.
const WHISPER_CUT_SEARCH_SAMPLES: usize = WHISPER_SAMPLE_RATE * 5;
/// Stretch of audio whose energy decides how quiet a cut point is: 100 ms.
const WHISPER_CUT_FRAME_SAMPLES: usize = WHISPER_SAMPLE_RATE / 10;
/// Number of STFT frames in a 30-second window (480000 / 160).
const WHISPER_N_FRAMES: usize = 3_000;
/// Whisper STFT n_fft.
const WHISPER_N_FFT: usize = 400;
/// Whisper STFT hop length.
const WHISPER_HOP_LENGTH: usize = 160;
/// Whisper decoder context length — the maximum number of tokens the decoder
/// can attend over, **including** the prompt.
///
/// Whisper's `n_text_ctx` / `max_target_positions` is 448 for every published
/// export, and the decoder's position-embedding table has exactly that many
/// rows. Feeding a token at index ≥ 448 therefore slices an empty position
/// range, whose empty sequence then fails the self-attention `Reshape`
/// (GH#1944). The generated-token budget is this value minus the prompt
/// length, not this value on its own. ~keep
const WHISPER_MAX_TOKENS: usize = 448;
/// Milliseconds represented by one increment of a Whisper timestamp token ID.
///
/// Whisper's timestamp vocabulary is a contiguous run of IDs starting at
/// `<|0.00|>`; each successive ID represents 20 ms later, up to `<|30.00|>`
/// (1501 tokens spanning the 30 s chunk window).
const WHISPER_TIMESTAMP_TICK_MS: u32 = 20;
/// Boolean input of a merged decoder that selects its cached branch.
const USE_CACHE_BRANCH_INPUT: &str = "use_cache_branch";

/// Number of tokens the greedy loop may generate for a prompt of `prompt_len`
/// tokens, so that prompt + generated never exceeds the decoder context.
fn decoder_token_budget(prompt_len: usize) -> usize {
    WHISPER_MAX_TOKENS.saturating_sub(prompt_len)
}

/// The language codes of Whisper's multilingual vocabulary (`<|en|>`, `<|de|>`, …).
const WHISPER_LANGUAGES: &[&str] = &[
    "af", "am", "ar", "as", "az", "ba", "be", "bg", "bn", "bo", "br", "bs", "ca", "cs", "cy", "da", "de", "el", "en",
    "es", "et", "eu", "fa", "fi", "fo", "fr", "gl", "gu", "ha", "haw", "he", "hi", "hr", "ht", "hu", "hy", "id", "is",
    "it", "ja", "jw", "ka", "kk", "km", "kn", "ko", "la", "lb", "lo", "lt", "lv", "mg", "mi", "mk", "ml", "mn", "mr",
    "ms", "mt", "my", "ne", "nl", "nn", "no", "oc", "pa", "pl", "ps", "pt", "ro", "ru", "sa", "sd", "si", "sk", "sl",
    "sn", "so", "sq", "sr", "su", "sv", "sw", "ta", "te", "tg", "th", "tk", "tl", "tr", "tt", "uk", "ur", "uz", "vi",
    "yi", "yo", "zh",
];

/// The Whisper code `language` names, ignoring letter case and any region or script subtag.
fn whisper_language(language: &str) -> Option<&'static str> {
    let primary = language.split(['-', '_']).next().unwrap_or_default();
    WHISPER_LANGUAGES
        .iter()
        .copied()
        .find(|code| code.eq_ignore_ascii_case(primary))
}

/// The Whisper code for a `transcription.language` value, where `None` selects English.
pub(crate) fn resolve_language(language: Option<&str>) -> Result<&'static str, TranscriptionError> {
    let language = language.unwrap_or("en");
    whisper_language(language).ok_or_else(|| TranscriptionError::UnsupportedLanguage(language.to_string()))
}

/// Errors that can occur during Whisper inference.
#[derive(Debug, Error)]
#[cfg_attr(alef, alef(skip))]
pub enum TranscriptionError {
    /// ONNX Runtime returned an error during session build or inference.
    #[error("ONNX Runtime error: {0}")]
    Ort(#[from] ort::Error),
    /// Tokenizer load or decode failed.
    #[error("tokenizer error: {0}")]
    Tokenizer(String),
    /// A tensor shape was not as expected.
    #[error("tensor shape error: {0}")]
    Shape(String),
    /// An I/O error occurred (model file missing, etc.).
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// The encoder produced no output.
    #[error("model produced no output")]
    NoOutput,
    /// A required special token was missing from the tokenizer vocabulary.
    #[error("special token not found in tokenizer: {0}")]
    MissingSpecialToken(String),
    /// The mel spectrogram computation failed.
    #[error("mel spectrogram error: {0}")]
    MelSpec(String),
    /// The ONNX Runtime library could not be resolved or loaded.
    #[error("{0}")]
    RuntimeUnavailable(String),
    /// The requested language is not one the model can be prompted with.
    #[error("unsupported language \"{0}\": use an ISO 639-1 code such as \"en\" or \"de\"")]
    UnsupportedLanguage(String),
}

impl TranscriptionError {
    /// Never routes an unloaded runtime through `ort::Error`, whose construction would make ort
    /// retry its own library search. ~keep
    fn from_ort_session(error: crate::inference::discovery::OrtSessionError) -> Self {
        match error {
            crate::inference::discovery::OrtSessionError::Ort(error) => Self::Ort(error),
            #[cfg(ort_dynamic_discovery)]
            unavailable @ crate::inference::discovery::OrtSessionError::Runtime(_) => {
                Self::RuntimeUnavailable(unavailable.to_string())
            }
        }
    }
}

/// A transcribed segment: `(start_ms, end_ms, text)`.
type Segment = (u32, u32, String);

/// Outcome of walking the recording in 30-second windows with per-window error
/// isolation: `(segments, warnings, first_error, any_success)`.
type ChunkIsolationOutcome = (
    Vec<Segment>,
    Vec<TranscriptionWindowWarning>,
    Option<TranscriptionError>,
    bool,
);

/// The segments and per-window warnings of a transcription.
type TranscribedSegments = (Vec<Segment>, Vec<TranscriptionWindowWarning>);

/// A non-fatal failure while transcribing one 30-second window.
///
/// A window that the decoder cannot process is skipped rather than aborting
/// the whole recording (GH#1944); the remaining windows still produce text.
/// Callers surface these as document-level `ProcessingWarning`s.
#[derive(Debug, Clone)]
#[cfg_attr(alef, alef(skip))]
pub(crate) struct TranscriptionWindowWarning {
    /// Offset of the failed window from the start of the audio, in milliseconds.
    pub start_ms: u32,
    /// End offset of the failed window, in milliseconds.
    pub end_ms: u32,
    /// The decoder error for this window.
    pub message: String,
}

/// Token IDs for the four-token Whisper decode prompt.
#[derive(Debug, Clone)]
struct SpecialTokens {
    /// `<|startoftranscript|>`
    start_of_transcript: u32,
    /// `<|endoftext|>`
    end_of_text: u32,
    /// `<|transcribe|>`
    transcribe: u32,
    /// `<|notimestamps|>`
    no_timestamps: u32,
    /// `<|0.00|>` — the first (lowest-ID) timestamp token. Every ID at or
    /// above this one is a timestamp token; `id - timestamp_begin` ticks of
    /// [`WHISPER_TIMESTAMP_TICK_MS`] gives the offset in milliseconds.
    timestamp_begin: u32,
    /// Language token IDs, keyed by ISO-639-1 code (e.g. `"en"` → token id).
    language_ids: HashMap<String, u32>,
}

impl SpecialTokens {
    /// Resolve all special tokens from the tokenizer.
    ///
    /// Language codes follow Whisper's naming convention: `<|en|>`, `<|de|>`, …
    fn resolve(tokenizer: &Tokenizer) -> Result<Self, TranscriptionError> {
        let resolve = |token: &str| -> Result<u32, TranscriptionError> {
            tokenizer
                .token_to_id(token)
                .ok_or_else(|| TranscriptionError::MissingSpecialToken(token.to_string()))
        };

        let start_of_transcript = resolve("<|startoftranscript|>")?;
        let end_of_text = resolve("<|endoftext|>")?;
        let transcribe = resolve("<|transcribe|>")?;
        let no_timestamps = resolve("<|notimestamps|>")?;
        let timestamp_begin = resolve("<|0.00|>")?;

        let mut language_ids = HashMap::new();
        for &code in WHISPER_LANGUAGES {
            let token = format!("<|{code}|>");
            if let Some(id) = tokenizer.token_to_id(&token) {
                language_ids.insert(code.to_string(), id);
            }
        }

        tracing::debug!(
            start_of_transcript,
            end_of_text,
            transcribe,
            no_timestamps,
            timestamp_begin,
            language_count = language_ids.len(),
            "Resolved Whisper special tokens",
        );

        Ok(Self {
            start_of_transcript,
            end_of_text,
            transcribe,
            no_timestamps,
            timestamp_begin,
            language_ids,
        })
    }

    /// Look up the language token ID for `lang` (e.g. `"en"`).
    fn language_id(&self, lang: &str) -> Result<u32, TranscriptionError> {
        self.language_ids
            .get(lang)
            .copied()
            .ok_or_else(|| TranscriptionError::UnsupportedLanguage(lang.to_string()))
    }
}

/// Build the four (or three) token Whisper decoder prompt.
///
/// The canonical Whisper prompt is
/// `[<|startoftranscript|>, <|{lang}|>, <|transcribe|>, <|notimestamps|>]`.
/// When `timestamps` is `true`, the trailing `no_timestamps` token is omitted
/// so the model is free to emit `<|x.xx|>` timestamp tokens in its output
/// instead of being forced to suppress them.
pub fn build_decoder_prompt_tokens(
    start_of_transcript: u32,
    lang_id: u32,
    transcribe: u32,
    no_timestamps: u32,
    timestamps: bool,
) -> Vec<i64> {
    let mut prompt: Vec<i64> = vec![start_of_transcript as i64, lang_id as i64, transcribe as i64];
    if !timestamps {
        prompt.push(no_timestamps as i64);
    }
    prompt
}

/// Convert a raw Whisper timestamp token ID to a millisecond offset from the
/// start of the 30-second chunk it was decoded in.
///
/// `token_id` must be `>= timestamp_begin_id`; IDs below that are ordinary
/// vocabulary tokens, not timestamps.
pub fn timestamp_token_to_ms(token_id: u32, timestamp_begin_id: u32) -> u32 {
    token_id.saturating_sub(timestamp_begin_id) * WHISPER_TIMESTAMP_TICK_MS
}

/// Split a generated token stream into per-segment `(start_id, end_id, text_token_ids)`
/// triples using Whisper's timestamp-token convention.
///
/// Whisper (when not suppressing timestamps via `<|notimestamps|>`) emits
/// timestamp tokens in pairs bracketing each spoken segment:
/// `<|t0|> tok tok tok <|t1|>`, with the next segment's opening timestamp
/// often following immediately. This function pairs up consecutive timestamp
/// tokens (IDs `>= timestamp_begin_id`) and returns the plain-vocabulary
/// tokens found strictly between each pair as that segment's text tokens.
///
/// Tokens before the first timestamp token are dropped. When generation stops
/// (token limit or end-of-text) before the model closes its final segment, that
/// segment ends at `window_end_id`, the timestamp token of the end of the
/// decoded window, or at its own start when that is later. A trailing
/// timestamp token with no text after it adds no segment.
///
/// Returns an empty `Vec` when `token_ids` contains no timestamp tokens at
/// all (e.g. `timestamps` was `false`, so `<|notimestamps|>` suppressed
/// them) — callers should fall back to treating the whole sequence as one
/// untimed block of text in that case.
pub fn parse_timestamped_segments(
    token_ids: &[u32],
    timestamp_begin_id: u32,
    window_end_id: u32,
) -> Vec<(u32, u32, Vec<u32>)> {
    let mut segments = Vec::new();
    let mut open_start: Option<u32> = None;
    let mut current_text: Vec<u32> = Vec::new();

    for &token in token_ids {
        if token >= timestamp_begin_id {
            match open_start {
                None => {
                    open_start = Some(token);
                    current_text.clear();
                }
                Some(start) => {
                    segments.push((start, token, std::mem::take(&mut current_text)));
                    open_start = None;
                }
            }
        } else if open_start.is_some() {
            current_text.push(token);
        }
    }

    if let Some(start) = open_start
        && !current_text.is_empty()
    {
        segments.push((start, window_end_id.max(start), current_text));
    }

    segments
}

/// Build one ORT session from a model file path: the standard session of
/// [`crate::inference::ort::session::session_builder`], with the execution providers `acceleration` selects, plus
/// all-graph optimization and the pool's shared prepacked weights and initializers.
fn build_session(
    path: &std::path::Path,
    acceleration: Option<&AccelerationConfig>,
    weights: Option<&ort::session::builder::PrepackedWeights>,
    shared_initializers: &[(String, std::sync::Arc<ort::value::DynValue>)],
) -> Result<Session, TranscriptionError> {
    crate::inference::discovery::ensure_ort_available();
    let thread_budget =
        crate::inference::options::intra_thread_count(&crate::inference::options::ort_session_options());

    let mut builder = crate::inference::ort::session::session_builder(acceleration, thread_budget, true)
        .map_err(TranscriptionError::from_ort_session)?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(|e| ort::Error::new(e.message()))?;
    if let Some(weights) = weights {
        builder = builder
            .with_prepacked_weights(weights)
            .map_err(|e| ort::Error::new(e.message()))?;
    }
    builder = crate::inference::pool::with_shared_initializers(builder, shared_initializers)?;
    let session = builder.commit_from_file(path)?;
    Ok(session)
}

/// Build the [`crate::inference::pool::SessionPool`] for one Whisper model file.
fn build_session_pool(
    path: &std::path::Path,
    acceleration: Option<&AccelerationConfig>,
) -> Result<crate::inference::pool::SessionPool, TranscriptionError> {
    crate::inference::pool::build_pool(path, |weights, shared| {
        build_session(path, acceleration, weights, shared)
    })
}

fn pool_io_names(pool: &crate::inference::pool::SessionPool) -> (Vec<String>, Vec<String>) {
    let session = pool.acquire();
    session_io_names(&session)
}

/// Build the encoder pool and the two decoder pools. A merged layout names one decoder file for
/// both passes, and one pool serves them.
fn load_pools<T>(
    paths: &WhisperModelPaths,
    mut build: impl FnMut(&std::path::Path) -> Result<T, TranscriptionError>,
) -> Result<(T, Arc<T>, Arc<T>), TranscriptionError> {
    let encoder = build(&paths.encoder)?;
    let decoder = Arc::new(build(&paths.decoder)?);
    let decoder_with_past = if paths.decoder_with_past == paths.decoder {
        Arc::clone(&decoder)
    } else {
        Arc::new(build(&paths.decoder_with_past)?)
    };
    Ok((encoder, decoder, decoder_with_past))
}

/// Whisper ONNX inference engine.
///
/// Holds a session pool for each of three models (encoder, decoder, decoder_with_past) and a
/// tokenizer. Call [`WhisperEngine::transcribe`] to produce a transcript from PCM audio.
#[cfg_attr(alef, alef(skip))]
pub struct WhisperEngine {
    encoder: crate::inference::pool::SessionPool,
    decoder: Arc<crate::inference::pool::SessionPool>,
    decoder_with_past: Arc<crate::inference::pool::SessionPool>,
    tokenizer: Tokenizer,
    special_tokens: SpecialTokens,
    mel_frontend: LogMelFrontend,
    n_mels: u32,
}

impl WhisperEngine {
    /// Load a Whisper engine from the given model paths.
    ///
    /// Builds the ONNX sessions and resolves special-token IDs from the
    /// bundled tokenizer. This is a blocking, CPU-heavy operation — callers
    /// on an async runtime should wrap it in `tokio::task::spawn_blocking`.
    ///
    /// `acceleration` selects the execution provider; `None` picks one for the platform.
    pub fn load(
        paths: &WhisperModelPaths,
        acceleration: Option<&AccelerationConfig>,
    ) -> Result<Self, TranscriptionError> {
        tracing::debug!(
            encoder = ?paths.encoder,
            decoder = ?paths.decoder,
            decoder_with_past = ?paths.decoder_with_past,
            n_mels = paths.n_mels,
            "Loading WhisperEngine sessions",
        );

        let (encoder, decoder, decoder_with_past) = load_pools(paths, |path| build_session_pool(path, acceleration))?;

        let (encoder_inputs, encoder_outputs) = pool_io_names(&encoder);
        let (decoder_inputs, decoder_outputs) = pool_io_names(&decoder);
        let (decoder_with_past_inputs, decoder_with_past_outputs) = pool_io_names(&decoder_with_past);
        tracing::debug!(inputs = ?encoder_inputs, outputs = ?encoder_outputs, "Encoder session I/O");
        tracing::debug!(
            inputs = ?decoder_inputs,
            outputs = ?decoder_outputs,
            "Decoder (no past) session I/O"
        );
        tracing::debug!(
            inputs = ?decoder_with_past_inputs,
            outputs = ?decoder_with_past_outputs,
            "Decoder (with past) session I/O"
        );

        let tokenizer =
            Tokenizer::from_file(&paths.tokenizer).map_err(|e| TranscriptionError::Tokenizer(e.to_string()))?;

        let special_tokens = SpecialTokens::resolve(&tokenizer)?;

        let mel_frontend = LogMelFrontend::new(
            WHISPER_SAMPLE_RATE,
            WHISPER_N_FFT,
            WHISPER_HOP_LENGTH,
            paths.n_mels as usize,
        )
        .map_err(TranscriptionError::MelSpec)?;

        Ok(Self {
            encoder,
            decoder,
            decoder_with_past,
            tokenizer,
            special_tokens,
            mel_frontend,
            n_mels: paths.n_mels,
        })
    }

    /// Transcribe PCM audio to a string.
    ///
    /// The `pcm` input **must** already be 16 kHz mono f32 as produced by
    /// [`crate::transcription::decode::decode_audio_to_pcm`]. Passing audio
    /// at a different sample rate will produce garbage output without an error.
    ///
    /// For audio longer than 30 seconds the input is split into at-most-30-second
    /// chunks; each chunk is transcribed independently and the results are
    /// joined with a single space.
    ///
    /// When `timestamps` is `true` the decoder prompt omits `<|notimestamps|>`,
    /// letting the model emit `<|x.xx|>`-style timestamp tokens in its raw
    /// output. This convenience method discards that timing information and
    /// returns only the concatenated transcript text — use
    /// [`WhisperEngine::transcribe_segments`] to get per-segment start/end
    /// timestamps. When `timestamps` is `false` (the default), the prompt
    /// includes `<|notimestamps|>` and there is only ever one segment per
    /// chunk, so the two methods produce the same text.
    pub fn transcribe(
        &self,
        pcm: &PcmAudio,
        language: Option<&str>,
        timestamps: bool,
    ) -> Result<String, TranscriptionError> {
        let segments = self.transcribe_segments(pcm, language, timestamps)?;
        Ok(segments
            .into_iter()
            .map(|(_, _, text)| text)
            .collect::<Vec<_>>()
            .join(" "))
    }

    /// Transcribe PCM audio to a sequence of `(start_ms, end_ms, text)` segments.
    ///
    /// The `pcm` input **must** already be 16 kHz mono f32 as produced by
    /// [`crate::transcription::decode::decode_audio_to_pcm`]. Passing audio
    /// at a different sample rate will produce garbage output without an error.
    ///
    /// For audio longer than 30 seconds the input is split into at-most-30-second
    /// chunks; each chunk is transcribed independently. Timestamps in the
    /// returned segments are absolute — measured from the start of the full
    /// `pcm` buffer, not from the start of each chunk.
    ///
    /// When `timestamps` is `false`, each chunk with non-empty text produces
    /// exactly one segment spanning the chunk's full duration (there is no
    /// finer-grained timing available without `<|x.xx|>` tokens in the
    /// decoder output).
    pub fn transcribe_segments(
        &self,
        pcm: &PcmAudio,
        language: Option<&str>,
        timestamps: bool,
    ) -> Result<Vec<(u32, u32, String)>, TranscriptionError> {
        let (segments, _warnings) = self
            .transcribe_segments_with_warnings(pcm, language, timestamps, || false)?
            .unwrap_or_default();
        Ok(segments)
    }

    /// Like [`WhisperEngine::transcribe_segments`], but also returns a warning
    /// for every 30-second window the decoder could not process.
    ///
    /// A single undecodable window must not discard the whole recording
    /// (GH#1944): its error is collected as a warning and the remaining windows
    /// still contribute text. An error is returned only when *every* window
    /// failed, so a systemic failure is never silently rendered as an empty
    /// transcript.
    ///
    /// `stop` is asked before each window; once it holds the call returns `Ok(None)` and the
    /// windows already decoded are dropped, so a cancelled or timed-out extraction does not keep
    /// the engine busy for the rest of a long recording.
    pub(crate) fn transcribe_segments_with_warnings(
        &self,
        pcm: &PcmAudio,
        language: Option<&str>,
        timestamps: bool,
        stop: impl Fn() -> bool,
    ) -> Result<Option<TranscribedSegments>, TranscriptionError> {
        let lang = resolve_language(language)?;
        if pcm.samples.is_empty() {
            return Ok(Some((Vec::new(), Vec::new())));
        }

        let ms_per_sample = 1000_f64 / pcm.sample_rate_hz.max(1) as f64;

        let Some((segments, warnings, first_error, any_success)) =
            transcribe_chunks_with_isolation(&pcm.samples, ms_per_sample, stop, |chunk, duration| {
                self.transcribe_chunk(chunk, lang, timestamps, duration)
            })
        else {
            return Ok(None);
        };

        if !any_success && let Some(error) = first_error {
            return Err(error);
        }
        Ok(Some((segments, warnings)))
    }

    /// Transcribe a single chunk of PCM (at most 30 seconds of audio).
    ///
    /// The chunk is zero-padded to exactly [`WHISPER_CHUNK_SAMPLES`] samples
    /// so that the encoder always receives a `[1, n_mels, 3000]` tensor.
    ///
    /// Returns chunk-relative `(start_ms, end_ms, text)` segments — relative
    /// to the start of *this* chunk, not the overall PCM buffer. When
    /// `timestamps` is `false`, or the model emits no timestamped segment,
    /// this returns a single segment spanning `0..chunk_duration_ms`.
    fn transcribe_chunk(
        &self,
        chunk: &[f32],
        lang: &str,
        timestamps: bool,
        chunk_duration_ms: u32,
    ) -> Result<Vec<(u32, u32, String)>, TranscriptionError> {
        let padded = if chunk.len() == WHISPER_CHUNK_SAMPLES {
            chunk.to_vec()
        } else {
            let mut v = chunk.to_vec();
            v.resize(WHISPER_CHUNK_SAMPLES, 0.0_f32);
            v
        };

        let mel_flat = self.compute_log_mel(&padded)?;

        let encoder_hidden_states = self.run_encoder(mel_flat)?;

        let lang_id = self.special_tokens.language_id(lang)?;
        let prompt = build_decoder_prompt_tokens(
            self.special_tokens.start_of_transcript,
            lang_id,
            self.special_tokens.transcribe,
            self.special_tokens.no_timestamps,
            timestamps,
        );

        let token_ids = self.greedy_decode(prompt, &encoder_hidden_states)?;

        if timestamps {
            let timestamp_begin = self.special_tokens.timestamp_begin;
            let window_end_id = timestamp_begin + chunk_duration_ms / WHISPER_TIMESTAMP_TICK_MS;
            let timed = parse_timestamped_segments(&token_ids, timestamp_begin, window_end_id);
            if !timed.is_empty() {
                let mut out = Vec::with_capacity(timed.len());
                for (start_id, end_id, text_tokens) in timed {
                    let text = self
                        .tokenizer
                        .decode(&text_tokens, true)
                        .map_err(|e| TranscriptionError::Tokenizer(e.to_string()))?;
                    let start_ms = timestamp_token_to_ms(start_id, self.special_tokens.timestamp_begin);
                    let end_ms = timestamp_token_to_ms(end_id, self.special_tokens.timestamp_begin);
                    out.push((start_ms, end_ms, text.trim().to_string()));
                }
                return Ok(out);
            }
            // Fall through: the model emitted no timestamp token followed by text.
            // Decode everything, dropping any stray timestamp tokens
            // ourselves — they are ordinary vocabulary entries in the
            // tokenizer (not marked `special`), so `skip_special_tokens`
            // would not filter them out.
        }

        let timestamp_begin = self.special_tokens.timestamp_begin;
        let filtered_ids: Vec<u32> = token_ids.into_iter().filter(|&t| t < timestamp_begin).collect();

        let text = self
            .tokenizer
            .decode(&filtered_ids, true)
            .map_err(|e| TranscriptionError::Tokenizer(e.to_string()))?;
        let text = text.trim().to_string();

        if text.is_empty() {
            Ok(Vec::new())
        } else {
            Ok(vec![(0, chunk_duration_ms, text)])
        }
    }

    /// Compute the Whisper log-mel spectrogram for a 30-second padded chunk.
    ///
    /// Returns a flat Vec<f32> laid out row-major `[n_mels, 3000]` ready for
    /// wrapping into a `[1, n_mels, 3000]` tensor.
    ///
    fn compute_log_mel(&self, samples: &[f32]) -> Result<Vec<f32>, TranscriptionError> {
        const LN10: f32 = std::f32::consts::LN_10;

        let output = self.mel_frontend.compute(samples);

        let n_mels = output.rows;
        let n_frames = output.cols;
        let mut flat = output.data;

        for v in flat.iter_mut() {
            *v /= LN10;
        }

        let max_val = flat.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let floor = max_val - 8.0_f32;
        for v in flat.iter_mut() {
            *v = (v.max(floor) + 4.0_f32) / 4.0_f32;
        }

        let target_frames = WHISPER_N_FRAMES;
        let log_mel_flat = if n_frames == target_frames {
            flat
        } else if n_frames < target_frames {
            let mut padded = vec![0.0_f32; n_mels * target_frames];
            for mel_idx in 0..n_mels {
                let src_start = mel_idx * n_frames;
                let dst_start = mel_idx * target_frames;
                padded[dst_start..dst_start + n_frames].copy_from_slice(&flat[src_start..src_start + n_frames]);
            }
            padded
        } else {
            let mut trimmed = vec![0.0_f32; n_mels * target_frames];
            for mel_idx in 0..n_mels {
                let src_start = mel_idx * n_frames;
                let dst_start = mel_idx * target_frames;
                trimmed[dst_start..dst_start + target_frames]
                    .copy_from_slice(&flat[src_start..src_start + target_frames]);
            }
            trimmed
        };

        Ok(log_mel_flat)
    }

    /// Run the encoder and return the `last_hidden_state` value.
    fn run_encoder(&self, mel_flat: Vec<f32>) -> Result<Value, TranscriptionError> {
        let n_mels = self.n_mels as usize;
        let mel_nd = Array3::from_shape_vec((1, n_mels, WHISPER_N_FRAMES), mel_flat)
            .map_err(|e| TranscriptionError::Shape(e.to_string()))?;

        let mel_value: Value = Value::from_array(mel_nd)?.into();

        let hidden: Value = {
            let mut encoder = self.encoder.acquire();
            let encoder_output_name = encoder
                .outputs()
                .first()
                .map(|o| o.name().to_string())
                .unwrap_or_else(|| "last_hidden_state".to_string());
            let outputs = encoder.run(ort::inputs!["input_features" => mel_value])?;
            outputs
                .into_iter()
                .find(|(name, _)| *name == "last_hidden_state" || *name == encoder_output_name)
                .map(|(_, v)| v)
        }
        .ok_or(TranscriptionError::NoOutput)?;

        Ok(hidden)
    }

    /// Run the greedy decode loop.
    ///
    /// Returns the token IDs produced **after** the prompt (i.e. the transcribed
    /// tokens), excluding the final `<|endoftext|>` token.
    fn greedy_decode(&self, prompt: Vec<i64>, encoder_hidden_states: &Value) -> Result<Vec<u32>, TranscriptionError> {
        let names = self.decoder_io_names();
        // The position-embedding table has WHISPER_MAX_TOKENS rows (0..448); a
        // token fed at index ≥ that is out of range, slices an empty position
        // range, and crashes the self-attention Reshape (GH#1944). Reserve the
        // prompt's positions from the context budget so the loop can never feed
        // a token past the table. `max_new_tokens` includes step 0's token. ~keep
        let max_new_tokens = decoder_token_budget(prompt.len());
        if max_new_tokens == 0 {
            return Ok(Vec::new());
        }
        let outputs = self.run_decoder_prompt(prompt, encoder_hidden_states, &names)?;
        let first_token = decoder_output_token(&outputs, &names.logits_output)?;
        if first_token == self.special_tokens.end_of_text {
            return Ok(Vec::new());
        }
        let cache = WhisperDecoderCache::from_prompt(outputs, &names.logits_output);
        self.decode_with_past(first_token, encoder_hidden_states, &names, cache, max_new_tokens)
    }

    fn decoder_io_names(&self) -> DecoderIoNames {
        let (dec_input_names, dec_output_names) = pool_io_names(&self.decoder);
        let (dwp_input_names, dwp_output_names) = pool_io_names(&self.decoder_with_past);
        tracing::debug!(?dec_input_names, ?dec_output_names, "Decoder I/O names");
        tracing::debug!(?dwp_input_names, ?dwp_output_names, "Decoder-with-past I/O names");
        DecoderIoNames {
            encoder_hidden_states_input: dec_input_names
                .iter()
                .find(|n| n.contains("encoder_hidden_states"))
                .cloned()
                .unwrap_or_else(|| "encoder_hidden_states".to_string()),
            logits_output: dec_output_names
                .iter()
                .find(|n| *n == "logits")
                .cloned()
                .unwrap_or_else(|| "logits".to_string()),
            with_past_logits_output: dwp_output_names
                .iter()
                .find(|n| *n == "logits")
                .cloned()
                .unwrap_or_else(|| "logits".to_string()),
            with_past_wants_encoder_states: dwp_input_names.iter().any(|n| n.contains("encoder_hidden_states")),
            decoder_wants_cache_branch: dec_input_names.iter().any(|n| n == USE_CACHE_BRANCH_INPUT),
            with_past_wants_cache_branch: dwp_input_names.iter().any(|n| n == USE_CACHE_BRANCH_INPUT),
        }
    }

    fn run_decoder_prompt(
        &self,
        prompt: Vec<i64>,
        encoder_hidden_states: &Value,
        names: &DecoderIoNames,
    ) -> Result<Vec<(String, Value)>, TranscriptionError> {
        let input_ids =
            Array2::from_shape_vec((1, prompt.len()), prompt).map_err(|e| TranscriptionError::Shape(e.to_string()))?;
        let ids_value: Value = Value::from_array(input_ids)?.into();
        let mut inputs = ort::inputs![
            "input_ids" => ids_value,
            &names.encoder_hidden_states_input => encoder_hidden_states,
        ];
        let mut decoder = self.decoder.acquire();
        if names.decoder_wants_cache_branch {
            for (name, value) in uncached_branch_inputs(&decoder)? {
                inputs.push((name.into(), value.into()));
            }
        }
        let outputs = decoder.run(inputs)?;
        Ok(owned_outputs(outputs))
    }

    fn decode_with_past(
        &self,
        first_token: u32,
        encoder_hidden_states: &Value,
        names: &DecoderIoNames,
        mut cache: WhisperDecoderCache,
        max_new_tokens: usize,
    ) -> Result<Vec<u32>, TranscriptionError> {
        let mut generated = vec![first_token];
        for _ in 1..max_new_tokens {
            let last_token = *generated.last().expect("generated is non-empty; qed");
            let outputs = self.run_decoder_with_past(last_token, encoder_hidden_states, names, &cache)?;
            let next_token = decoder_output_token(&outputs, &names.with_past_logits_output)?;
            if next_token == self.special_tokens.end_of_text {
                break;
            }
            generated.push(next_token);
            let new_decoder_kvs = updated_decoder_cache(outputs, &names.with_past_logits_output);
            if !new_decoder_kvs.is_empty() {
                cache.decoder_kvs = new_decoder_kvs;
            }
        }
        Ok(generated)
    }

    fn run_decoder_with_past(
        &self,
        last_token: u32,
        encoder_hidden_states: &Value,
        names: &DecoderIoNames,
        cache: &WhisperDecoderCache,
    ) -> Result<Vec<(String, Value)>, TranscriptionError> {
        let last_id_arr = Array2::from_shape_vec((1, 1), vec![last_token as i64])
            .map_err(|e| TranscriptionError::Shape(e.to_string()))?;
        let ids_value: Value = Value::from_array(last_id_arr)?.into();
        let mut inputs = ort::inputs!["input_ids" => ids_value];
        if names.with_past_wants_encoder_states {
            inputs.push((
                names.encoder_hidden_states_input.as_str().into(),
                encoder_hidden_states.into(),
            ));
        }
        for (kv_name, kv_val) in cache.decoder_kvs.iter().chain(&cache.encoder_kvs) {
            inputs.push((kv_name.as_str().into(), kv_val.into()));
        }
        if names.with_past_wants_cache_branch {
            inputs.push((USE_CACHE_BRANCH_INPUT.into(), cache_branch_flag(true)?.into()));
        }
        let mut decoder_with_past = self.decoder_with_past.acquire();
        let outputs = decoder_with_past.run(inputs)?;
        Ok(owned_outputs(outputs))
    }
}

struct DecoderIoNames {
    encoder_hidden_states_input: String,
    logits_output: String,
    with_past_logits_output: String,
    with_past_wants_encoder_states: bool,
    decoder_wants_cache_branch: bool,
    with_past_wants_cache_branch: bool,
}

struct WhisperDecoderCache {
    encoder_kvs: Vec<(String, Value)>,
    decoder_kvs: Vec<(String, Value)>,
}

impl WhisperDecoderCache {
    fn from_prompt(outputs: Vec<(String, Value)>, logits_name: &str) -> Self {
        let mut encoder_kvs = Vec::new();
        let mut decoder_kvs = Vec::new();
        for (name, value) in decoder_cache_outputs(outputs, logits_name) {
            if is_cross_attention_cache(&name) {
                encoder_kvs.push((name, value));
            } else {
                decoder_kvs.push((name, value));
            }
        }
        Self {
            encoder_kvs,
            decoder_kvs,
        }
    }
}

/// Detach run outputs from the session borrow so the session lock can be released.
fn owned_outputs(outputs: ort::session::SessionOutputs<'_>) -> Vec<(String, Value)> {
    outputs
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect()
}

fn session_io_names(session: &PidSession) -> (Vec<String>, Vec<String>) {
    let inputs = session.inputs().iter().map(|i| i.name().to_string()).collect();
    let outputs = session.outputs().iter().map(|o| o.name().to_string()).collect();
    (inputs, outputs)
}

fn decoder_output_token(outputs: &[(String, Value)], logits_name: &str) -> Result<u32, TranscriptionError> {
    let logits = outputs
        .iter()
        .find(|(name, _)| name == logits_name)
        .map(|(_, value)| value)
        .ok_or(TranscriptionError::NoOutput)?;
    greedy_argmax_last(logits)
}

fn decoder_cache_outputs(outputs: Vec<(String, Value)>, logits_name: &str) -> Vec<(String, Value)> {
    outputs
        .into_iter()
        .filter(|(name, _)| name != logits_name)
        .map(|(name, value)| (name.replacen("present", "past_key_values", 1), value))
        .collect()
}

fn is_cross_attention_cache(name: &str) -> bool {
    name.contains(".encoder.")
}

/// Self-attention cache produced by a cached decoder step.
///
/// A merged decoder also emits empty `present.*.encoder.*` tensors on that branch. Keeping them
/// would duplicate, and blank, the cross-attention cache held from the first pass. ~keep
fn updated_decoder_cache(outputs: Vec<(String, Value)>, logits_name: &str) -> Vec<(String, Value)> {
    decoder_cache_outputs(outputs, logits_name)
        .into_iter()
        .filter(|(name, _)| !is_cross_attention_cache(name))
        .collect()
}

fn cache_branch_flag(use_cache: bool) -> Result<Value, TranscriptionError> {
    Ok(Value::from_array(Array1::from_vec(vec![use_cache]))?.into())
}

/// A zero-length past tensor for one cache input declared as `[batch, heads, sequence, head_dim]`.
///
/// Batch and sequence are symbolic in the exports; heads and head size must be fixed. ~keep
fn empty_past(name: &str, declared_shape: &[i64]) -> Result<Value, TranscriptionError> {
    let fixed = |dimension: i64| usize::try_from(dimension).ok().filter(|&size| size > 0);
    let dimensions = match *declared_shape {
        [_, heads, _, head_dim] => fixed(heads).zip(fixed(head_dim)),
        _ => None,
    };
    let (heads, head_dim) = dimensions.ok_or_else(|| {
        TranscriptionError::Shape(format!("Unsupported shape {declared_shape:?} for decoder input {name}"))
    })?;
    Ok(Value::from_array(Array4::<f32>::zeros((1, heads, 0, head_dim)))?.into())
}

/// The inputs that run a merged decoder's uncached branch: the branch flag set to `false` and an
/// empty tensor for every past key-value input.
fn uncached_branch_inputs(decoder: &PidSession) -> Result<Vec<(String, Value)>, TranscriptionError> {
    let mut inputs = vec![(USE_CACHE_BRANCH_INPUT.to_string(), cache_branch_flag(false)?)];
    for input in decoder.inputs() {
        if input.name().starts_with("past_key_values.") {
            let declared_shape = input
                .dtype()
                .tensor_shape()
                .map(|shape| shape.to_vec())
                .unwrap_or_default();
            inputs.push((input.name().to_string(), empty_past(input.name(), &declared_shape)?));
        }
    }
    Ok(inputs)
}

/// Where to end a full window that has more audio after it: the middle of the quietest stretch near
/// its end, so that a word is not split between two windows. The window keeps its full length unless
/// an earlier stretch is quieter than the one it ends with.
fn window_cut(window: &[f32]) -> usize {
    let energy = |frame: &[f32]| frame.iter().map(|sample| sample * sample).sum::<f32>();
    let search_start = window.len().saturating_sub(WHISPER_CUT_SEARCH_SAMPLES);
    let mut quietest = energy(&window[window.len() - WHISPER_CUT_FRAME_SAMPLES.min(window.len())..]);
    let mut cut = window.len();
    // Latest frame first, so that equally quiet stretches keep the longest window. ~keep
    for (index, frame) in window[search_start..]
        .rchunks_exact(WHISPER_CUT_FRAME_SAMPLES)
        .enumerate()
    {
        let frame_energy = energy(frame);
        if frame_energy < quietest {
            quietest = frame_energy;
            cut = window.len() - index * WHISPER_CUT_FRAME_SAMPLES - WHISPER_CUT_FRAME_SAMPLES / 2;
        }
    }
    cut
}

/// Walk the recording in windows of at most 30 seconds, calling `transcribe_chunk` for
/// each, and isolate per-window failures.
///
/// Returns `(segments, warnings, first_error, any_success)`. A failing window
/// contributes a warning and is skipped; its error is retained only so the
/// caller can fail the whole call when *every* window failed (a systemic
/// failure) rather than returning an empty transcript. Extracted from
/// [`WhisperEngine::transcribe_segments_with_warnings`] so the isolation
/// behaviour is unit-testable with an injected failing transcriber.
fn transcribe_chunks_with_isolation<F>(
    samples: &[f32],
    ms_per_sample: f64,
    stop: impl Fn() -> bool,
    mut transcribe_chunk: F,
) -> Option<ChunkIsolationOutcome>
where
    F: FnMut(&[f32], u32) -> Result<Vec<Segment>, TranscriptionError>,
{
    let mut segments: Vec<Segment> = Vec::new();
    let mut warnings: Vec<TranscriptionWindowWarning> = Vec::new();
    let mut first_error: Option<TranscriptionError> = None;
    let mut any_success = false;
    let mut offset = 0_usize;

    while offset < samples.len() {
        if stop() {
            return None;
        }
        let mut chunk_end = (offset + WHISPER_CHUNK_SAMPLES).min(samples.len());
        if chunk_end < samples.len() {
            chunk_end = offset + window_cut(&samples[offset..chunk_end]);
        }
        let chunk = &samples[offset..chunk_end];
        let chunk_offset_ms = (offset as f64 * ms_per_sample) as u32;
        let chunk_duration_ms = ((chunk_end - offset) as f64 * ms_per_sample) as u32;

        match transcribe_chunk(chunk, chunk_duration_ms) {
            Ok(chunk_segments) => {
                any_success = true;
                for (start_ms, end_ms, text) in chunk_segments {
                    if text.is_empty() {
                        continue;
                    }
                    segments.push((chunk_offset_ms + start_ms, chunk_offset_ms + end_ms, text));
                }
            }
            Err(error) => {
                tracing::warn!(
                    window_start_ms = chunk_offset_ms,
                    window_end_ms = chunk_offset_ms + chunk_duration_ms,
                    error = %error,
                    "Whisper could not decode a 30-second window; skipping it and continuing",
                );
                warnings.push(TranscriptionWindowWarning {
                    start_ms: chunk_offset_ms,
                    end_ms: chunk_offset_ms + chunk_duration_ms,
                    message: error.to_string(),
                });
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }

        offset = chunk_end;
    }

    Some((segments, warnings, first_error, any_success))
}

/// Extract the token with the highest logit from the last position of a
/// `[batch=1, seq_len, vocab_size]` logits tensor.
///
/// Whisper vocab is ~51865 tokens. A plain argmax over `Vec<f32>` is fast
/// enough; no softmax is required for greedy decoding.
fn greedy_argmax_last(logits: &Value) -> Result<u32, TranscriptionError> {
    let tensor = logits.try_extract_array::<f32>().map_err(TranscriptionError::Ort)?;
    let shape = tensor.shape();
    if shape.len() < 3 {
        return Err(TranscriptionError::Shape(format!(
            "Expected logits tensor rank 3, got rank {}",
            shape.len()
        )));
    }
    let seq_len = shape[shape.len() - 2];
    let vocab_size = shape[shape.len() - 1];
    let last_pos_offset = (seq_len - 1) * vocab_size;

    let flat: Vec<f32> = tensor.iter().cloned().collect();
    if flat.len() < last_pos_offset + vocab_size {
        return Err(TranscriptionError::Shape(format!(
            "Logits flat length {} too short for offset {} + vocab {}",
            flat.len(),
            last_pos_offset,
            vocab_size
        )));
    }
    let last_logits = &flat[last_pos_offset..last_pos_offset + vocab_size];

    let best = last_logits
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(idx, _)| idx as u32)
        .ok_or_else(|| TranscriptionError::Shape("logits slice was empty".to_string()))?;

    Ok(best)
}

#[cfg(test)]
impl WhisperEngine {
    /// Load a tiny real Whisper engine for cache-clear tests, or `None` when ORT is unavailable.
    pub(crate) fn test_engine_for_cache() -> Option<Self> {
        crate::inference::discovery::test_ort_environment("whisper_cache_clear_test")?;
        let directory = tempfile::tempdir().ok()?;
        let paths = Self::tiny_model_paths(directory.path())?;
        Self::load(&paths, None).ok()
    }

    /// Write a loadable tiny model and tokenizer into `directory`.
    fn tiny_model_paths(directory: &std::path::Path) -> Option<WhisperModelPaths> {
        let model_path = directory.join("tiny-initializer.onnx");
        std::fs::write(
            &model_path,
            crate::inference::pool::test_support::tiny_initializer_model_bytes(8, 2.0),
        )
        .ok()?;
        let tokenizer_path = directory.join("tokenizer.json");
        let vocabulary: ahash::AHashMap<String, u32> = [
            "<|startoftranscript|>",
            "<|endoftext|>",
            "<|transcribe|>",
            "<|notimestamps|>",
            "<|0.00|>",
            "<|en|>",
        ]
        .into_iter()
        .enumerate()
        .map(|(index, token)| (token.to_string(), index as u32))
        .collect();
        let tokenizer_model = tokenizers::models::wordlevel::WordLevel::builder()
            .vocab(vocabulary)
            .unk_token("<|notimestamps|>".to_string())
            .build()
            .ok()?;
        let tokenizer = Tokenizer::new(tokenizer_model);
        tokenizer.save(&tokenizer_path, false).ok()?;
        Some(WhisperModelPaths {
            encoder: model_path.clone(),
            decoder: model_path.clone(),
            decoder_with_past: model_path,
            tokenizer: tokenizer_path,
            config: directory.join("config.json"),
            n_mels: 80,
        })
    }
}

#[cfg(test)]
mod tests;
