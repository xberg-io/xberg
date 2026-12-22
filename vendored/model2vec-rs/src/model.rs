use anyhow::{Context, Result, anyhow};
use half::{f16, slice::HalfFloatSliceExt};
use safetensors::{SafeTensors, tensor::Dtype};
use serde_json::Value;
use std::cell::RefCell;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokenizers::{
    Tokenizer,
    models::ModelWrapper,
    parallelism::{MaybeParallelRefIterator, MaybeParallelRefMutIterator},
};

use crate::fast_unigram::FastUnigram;
use crate::fast_wordpiece::FastWordPiece;

/// Default `max_length` when a model config does not set one, as in model2vec.
pub const DEFAULT_MAX_LENGTH: usize = 512;

thread_local! {
    static TOKEN_IDS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    static INT_SUM: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
}

/// Static embedding model for Model2Vec.
///
/// Clones share immutable model state instead of copying the tokenizer and embeddings.
#[derive(Debug, Clone)]
pub struct StaticModel {
    inner: Arc<StaticModelInner>,
    max_length: Option<usize>,
}

#[derive(Debug)]
struct StaticModelInner {
    tokenizer: Arc<LoadedTokenizer>,
    embeddings: Embeddings,
    dim: usize,
    /// Per-row scale applied after the token weight; set by `quantize_int8`.
    row_scales: Option<Vec<f32>>,
    /// Per-column scale applied to the pooled sum; set by `quantize_int8`.
    col_scales: Option<Vec<f32>>,
    /// Per-row left shift applied in the integer sum; set by `quantize_int8`.
    row_shifts: Option<Vec<u8>>,
    weights: Option<Storage<f32>>,
    token_mapping: Option<Storage<usize>>,
    normalize: bool,
}

/// Read-only slice storage that keeps its owner alive, such as an array owned
/// by another runtime. Used by [`StaticModel::from_shared`].
pub type SharedSlice<T> = Arc<dyn AsRef<[T]> + Send + Sync>;

/// Read-only slice that is owned, static, or kept alive by a shared owner.
enum Storage<T: 'static> {
    Owned(Vec<T>),
    Borrowed(&'static [T]),
    Shared(SharedSlice<T>),
}

impl<T> std::ops::Deref for Storage<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        match self {
            Storage::Owned(data) => data,
            Storage::Borrowed(data) => data,
            Storage::Shared(data) => (**data).as_ref(),
        }
    }
}

impl<T: Clone> Clone for Storage<T> {
    fn clone(&self) -> Self {
        match self {
            Storage::Owned(data) => Storage::Owned(data.clone()),
            Storage::Borrowed(data) => Storage::Borrowed(data),
            Storage::Shared(data) => Storage::Shared(Arc::clone(data)),
        }
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for Storage<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&**self, f)
    }
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
enum Tokenization {
    /// Custom IDs-only WordPiece tokenizer, which needs no `Tokenizer`.
    WordPiece(FastWordPiece),
    /// Custom IDs-only Unigram model on top of the crate's pre-processing.
    Unigram(Tokenizer, FastUnigram),
    /// Pipelines neither custom tokenizer reproduces.
    Crate(Tokenizer),
}

#[derive(Debug, Clone)]
struct LoadedTokenizer {
    tokenization: Tokenization,
    median_token_length: usize,
    unk_token_id: Option<usize>,
    /// One past the largest token ID the tokenizer can produce.
    id_bound: usize,
}

impl LoadedTokenizer {
    fn from_tokenizer(mut tokenizer: Tokenizer) -> Result<Self> {
        tokenizer
            .with_truncation(None)
            .map_err(|e| anyhow!("failed to disable truncation: {e}"))?;
        tokenizer.with_padding(None);
        let (median_token_length, unk_token_id, id_bound) = compute_metadata(&tokenizer)?;
        let tokenization = if let Some(ft) = FastWordPiece::from_tokenizer(&tokenizer) {
            Tokenization::WordPiece(ft)
        } else if let Some(fu) = FastUnigram::from_tokenizer(&tokenizer, unk_token_id) {
            Tokenization::Unigram(tokenizer, fu)
        } else {
            Tokenization::Crate(tokenizer)
        };
        Ok(Self {
            tokenization,
            median_token_length,
            unk_token_id,
            id_bound,
        })
    }

    /// Load from `tokenizer.json` bytes. WordPiece pipelines are read
    /// directly from the JSON without building a [`Tokenizer`].
    fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if let Some((ft, median_token_length)) = FastWordPiece::from_json(bytes) {
            return Ok(Self {
                unk_token_id: ft.unk_id().map(|id| id as usize),
                id_bound: ft.id_bound(),
                tokenization: Tokenization::WordPiece(ft),
                median_token_length,
            });
        }
        let tokenizer = Tokenizer::from_bytes(bytes).map_err(|e| anyhow!("failed to load tokenizer: {e}"))?;
        Self::from_tokenizer(tokenizer)
    }
}

impl LoadedTokenizer {
    /// Char-level truncation to max_tokens * median_token_length
    fn truncate_str<'a>(&self, s: &'a str, max_tokens: usize) -> &'a str {
        s.char_indices()
            .nth(max_tokens.saturating_mul(self.median_token_length))
            .map_or(s, |(byte_idx, _)| &s[..byte_idx])
    }

    /// Truncate and tokenize one text, and call `f` with its token IDs.
    /// Uses the custom WordPiece tokenizer or Unigram model when the model
    /// matches that pipeline; other pipelines use the `tokenizers` crate.
    /// The IDs are not yet cut to `max_length` and may contain the unk token.
    #[inline(always)]
    fn with_ids<R>(&self, text: &str, max_length: Option<usize>, f: impl FnOnce(&[u32]) -> R) -> R {
        let text = max_length.map_or(text, |max_tok| self.truncate_str(text, max_tok));
        match &self.tokenization {
            Tokenization::WordPiece(ft) => TOKEN_IDS.with_borrow_mut(|ids| {
                ids.clear();
                ft.encode_ids_into(text, ids);
                f(ids)
            }),
            Tokenization::Unigram(tokenizer, fu) => f(&fu.encode_ids(tokenizer, text).expect("tokenization failed")),
            Tokenization::Crate(tokenizer) => f(tokenizer
                .encode_fast(text, false)
                .expect("tokenization failed")
                .get_ids()),
        }
    }

    /// Append the token IDs of one text to `out` as pooling sees them: the
    /// text cut to `max_length * median_token_length` characters, its IDs cut
    /// to the first `max_length`, and the unk token removed.
    fn tokenize_into(&self, text: &str, max_length: Option<usize>, out: &mut Vec<u32>) {
        self.with_ids(text, max_length, |ids| {
            let ids = &ids[..max_length.map_or(ids.len(), |max_tok| max_tok.min(ids.len()))];
            match self.unk_token_id {
                None => out.extend_from_slice(ids),
                Some(unk) => out.extend(ids.iter().copied().filter(|&id| id as usize != unk)),
            }
        })
    }
}

/// Which implementation a [`StaticTokenizer`] tokenizes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TokenizerBackend {
    /// The custom WordPiece tokenizer, which keeps no `tokenizers::Tokenizer`.
    WordPiece,
    /// The custom Unigram model, on top of the `tokenizers` crate's pre-processing.
    Unigram,
    /// The `tokenizers` crate, for pipelines neither custom tokenizer reproduces.
    Tokenizers,
}

impl TokenizerBackend {
    /// The backend's name: `"wordpiece"`, `"unigram"` or `"tokenizers"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WordPiece => "wordpiece",
            Self::Unigram => "unigram",
            Self::Tokenizers => "tokenizers",
        }
    }
}

/// Sentences per parallel task in [`StaticTokenizer::tokenize_flat`].
const TOKENIZE_CHUNK: usize = 64;

/// The tokenizer of a Model2Vec model, producing the token IDs that the model
/// pools.
///
/// With a `max_length`, a text is first cut to its first
/// `max_length * median_token_length` characters, whitespace included, and
/// its token IDs are then cut to the first `max_length`. The character cut can
/// leave fewer than `max_length` IDs, or none: a text that starts with that
/// many spaces gives no IDs, even if words follow.
///
/// Special tokens such as `[CLS]` and `[SEP]` are not added around the text,
/// but special tokens written in the text itself are kept as their IDs. Only
/// the unk token is removed.
///
/// Clones share the tokenizer instead of copying it.
#[derive(Debug, Clone)]
pub struct StaticTokenizer {
    inner: Arc<LoadedTokenizer>,
}

impl StaticTokenizer {
    /// Load from `tokenizer.json` bytes.
    pub fn from_bytes<T: AsRef<[u8]>>(bytes: T) -> Result<Self> {
        Ok(Self {
            inner: Arc::new(LoadedTokenizer::from_bytes(bytes.as_ref())?),
        })
    }

    /// Load from a `tokenizer.json` file.
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::from_bytes(fs::read(path).context("failed to read tokenizer.json")?)
    }

    /// Wrap a deserialized tokenizer. Its truncation and padding are ignored.
    pub fn from_tokenizer(tokenizer: Tokenizer) -> Result<Self> {
        Ok(Self {
            inner: Arc::new(LoadedTokenizer::from_tokenizer(tokenizer)?),
        })
    }

    /// Token IDs of one text. With a `max_length`, the text is first cut to
    /// `max_length * median_token_length` characters and its IDs then to the
    /// first `max_length`; `None` cuts neither. No special tokens are added,
    /// special tokens in the text are kept, and the unk token is removed.
    pub fn tokenize(&self, text: &str, max_length: Option<usize>) -> Vec<u32> {
        let mut ids = Vec::new();
        self.inner.tokenize_into(text, max_length, &mut ids);
        ids
    }

    /// Token IDs of many texts, concatenated, and the offsets of each text in them:
    /// the IDs of text `i` are `ids[offsets[i]..offsets[i + 1]]`, and `offsets` has
    /// `sentences.len() + 1` entries. Each text is cut and tokenized as in
    /// [`StaticTokenizer::tokenize`].
    pub fn tokenize_flat<S: AsRef<str> + Sync>(
        &self,
        sentences: &[S],
        max_length: Option<usize>,
    ) -> (Vec<u32>, Vec<usize>) {
        let chunks: Vec<&[S]> = sentences.chunks(TOKENIZE_CHUNK).collect();
        let parts: Vec<(Vec<u32>, Vec<usize>)> = chunks
            .maybe_par_iter()
            .map(|chunk| {
                let mut ids = Vec::new();
                let mut ends = Vec::with_capacity(chunk.len());
                for text in chunk.iter() {
                    self.inner.tokenize_into(text.as_ref(), max_length, &mut ids);
                    ends.push(ids.len());
                }
                (ids, ends)
            })
            .collect();
        let mut ids = Vec::with_capacity(parts.iter().map(|(part, _)| part.len()).sum());
        let mut offsets = Vec::with_capacity(sentences.len() + 1);
        offsets.push(0);
        for (part, ends) in parts {
            let base = ids.len();
            offsets.extend(ends.into_iter().map(|end| base + end));
            ids.extend_from_slice(&part);
        }
        (ids, offsets)
    }

    /// Median char length of the vocabulary's tokens. With a `max_length`,
    /// texts are cut to `max_length` times this many characters before tokenizing.
    pub fn median_token_length(&self) -> usize {
        self.inner.median_token_length
    }

    /// The ID of the unk token, which is left out of the token IDs, if the tokenizer has one.
    pub fn unk_token_id(&self) -> Option<usize> {
        self.inner.unk_token_id
    }

    /// One past the largest token ID the tokenizer can produce.
    pub fn vocab_size(&self) -> usize {
        self.inner.id_bound
    }

    /// Which implementation this tokenizer tokenizes with.
    pub fn backend(&self) -> TokenizerBackend {
        match self.inner.tokenization {
            Tokenization::WordPiece(_) => TokenizerBackend::WordPiece,
            Tokenization::Unigram(..) => TokenizerBackend::Unigram,
            Tokenization::Crate(_) => TokenizerBackend::Tokenizers,
        }
    }
}

/// Median char length of the vocabulary's tokens, rounded down, as model2vec
/// computes it (1 for an empty vocabulary).
pub(crate) fn median_token_length<'a>(tokens: impl Iterator<Item = &'a str>) -> usize {
    let mut lens: Vec<usize> = tokens.map(|token| token.chars().count()).collect();
    lens.sort_unstable();
    let mid = lens.len() / 2;
    match lens.len() {
        0 => 1,
        n if n % 2 == 1 => lens[mid],
        _ => (lens[mid - 1] + lens[mid]) / 2,
    }
}

/// Compute median token length, unk_token_id and one past the largest token ID from tokenizer.
fn compute_metadata(tokenizer: &Tokenizer) -> Result<(usize, Option<usize>, usize)> {
    let vocab = tokenizer.get_vocab(false);
    let median_token_length = median_token_length(tokenizer.get_vocab(true).keys().map(String::as_str));
    let id_bound = vocab
        .values()
        .chain(tokenizer.get_added_vocabulary().get_added_tokens_decoder().keys())
        .max()
        .map_or(0, |&id| id as usize + 1);

    let lookup = |tok: &str| {
        tokenizer
            .token_to_id(tok)
            .map(|id| id as usize)
            .ok_or_else(|| anyhow!("unk_token '{tok}' not found in vocabulary"))
    };
    let unk_token_id = match tokenizer.get_model() {
        ModelWrapper::BPE(model) => model.unk_token.as_deref().map(lookup).transpose()?,
        ModelWrapper::WordPiece(model) => Some(lookup(&model.unk_token)?),
        ModelWrapper::WordLevel(model) => Some(lookup(&model.unk_token)?),
        // `tokenizers` keeps Unigram's `unk_id` private, so read it from the serialized model.
        ModelWrapper::Unigram(model) => serde_json::to_value(model)
            .context("failed to serialize unigram model")?
            .get("unk_id")
            .and_then(Value::as_u64)
            .map(|id| id as usize),
    };

    Ok((median_token_length, unk_token_id, id_bound))
}

/// Embedding table in its stored element type, row-major with `dim` columns.
#[derive(Debug)]
enum Embeddings {
    F32(Storage<f32>),
    I8(Storage<i8>),
}

impl Embeddings {
    fn len(&self) -> usize {
        match self {
            Embeddings::F32(table) => table.len(),
            Embeddings::I8(table) => table.len(),
        }
    }
}

#[derive(Debug, Clone)]
struct ModelFiles {
    tokenizer: PathBuf,
    model: PathBuf,
    config: PathBuf,
}

fn layout_candidates<T: Copy>(base: T, subfolder: T, parent: T) -> [(T, T, &'static str); 4] {
    [
        (base, base, "config.json"),
        (base, base, "config_sentence_transformers.json"),
        (base, subfolder, "config_sentence_transformers.json"),
        (parent, base, "config_sentence_transformers.json"),
    ]
}

fn decode_f32(raw: &[u8]) -> Vec<f32> {
    raw.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b)).collect()
}

fn decode_f16(raw: &[u8]) -> Vec<f32> {
    let raw = raw.as_chunks::<2>().0;
    let mut out = vec![0.0_f32; raw.len()];
    let mut halves = [f16::ZERO; 1024];
    for (src, dst) in raw.chunks(halves.len()).zip(out.chunks_mut(halves.len())) {
        let halves = &mut halves[..src.len()];
        for (h, &b) in halves.iter_mut().zip(src) {
            *h = f16::from_le_bytes(b);
        }
        halves.convert_to_f32_slice(dst);
    }
    out
}

fn match_local_layout(config_base: &Path, model_base: &Path, config_file: &str) -> Option<ModelFiles> {
    let config = config_base.join(config_file);
    let tokenizer = model_base.join("tokenizer.json");
    let model = model_base.join("model.safetensors");
    (config.exists() && tokenizer.exists() && model.exists()).then_some(ModelFiles {
        tokenizer,
        model,
        config,
    })
}

fn decode_token_mapping(dtype: Dtype, raw: &[u8]) -> Result<Vec<usize>> {
    let mapping = match dtype {
        Dtype::I64 => raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|&b| i64::from_le_bytes(b) as usize)
            .collect(),
        Dtype::I32 => raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&b| i32::from_le_bytes(b) as usize)
            .collect(),
        other => return Err(anyhow!("unsupported mapping dtype: {:?}", other)),
    };

    Ok(mapping)
}

fn resolve_local_model_files(folder: &Path) -> Option<ModelFiles> {
    let subfolder = folder.join("0_StaticEmbedding");
    layout_candidates(Some(folder), Some(subfolder.as_path()), folder.parent())
        .into_iter()
        .find_map(|(config_base, model_base, config_file)| match_local_layout(config_base?, model_base?, config_file))
}

impl StaticModel {
    /// Load a Model2Vec model directly from in-memory bytes.
    ///
    /// This path is useful for runtimes that fetch model assets as bytes
    /// rather than reading them from a local filesystem.
    pub fn from_bytes<T, M, C>(
        tokenizer_bytes: T,
        model_bytes: M,
        config_bytes: C,
        normalize: Option<bool>,
    ) -> Result<Self>
    where
        T: AsRef<[u8]>,
        M: AsRef<[u8]>,
        C: AsRef<[u8]>,
    {
        let tokenizer = LoadedTokenizer::from_bytes(tokenizer_bytes.as_ref())?;
        Self::from_loaded_bytes(tokenizer, model_bytes.as_ref(), config_bytes.as_ref(), normalize)
    }

    fn from_loaded_bytes(
        tokenizer: LoadedTokenizer,
        model_bytes: &[u8],
        config_bytes: &[u8],
        normalize: Option<bool>,
    ) -> Result<Self> {
        let cfg: Value = serde_json::from_slice(config_bytes).context("failed to parse config.json")?;
        let cfg_norm = cfg.get("normalize").and_then(Value::as_bool).unwrap_or(true);
        let normalize = normalize.unwrap_or(cfg_norm);
        let max_length = match cfg.get("max_length") {
            None => Some(DEFAULT_MAX_LENGTH),
            Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| anyhow!("invalid max_length in config.json: {value}"))?,
            ),
        };

        // Load the safetensors
        let safet = SafeTensors::deserialize(model_bytes).context("failed to parse safetensors")?;
        let tensor = safet
            .tensor("embeddings")
            .or_else(|_| safet.tensor("0"))
            .or_else(|_| safet.tensor("embedding.weight"))
            .context("embeddings tensor not found")?;

        let [rows, cols]: [usize; 2] = tensor.shape().try_into().context("embedding tensor is not 2-D")?;
        let raw = tensor.data();
        let embeddings = match tensor.dtype() {
            Dtype::F32 => Embeddings::F32(Storage::Owned(decode_f32(raw))),
            Dtype::F16 => Embeddings::F32(Storage::Owned(decode_f16(raw))),
            Dtype::I8 => Embeddings::I8(Storage::Owned(raw.iter().map(|&b| b as i8).collect())),
            other => return Err(anyhow!("unsupported tensor dtype: {other:?}")),
        };

        let weights = match safet.tensor("weights") {
            Ok(t) => {
                let raw = t.data();
                let v: Vec<f32> = match t.dtype() {
                    Dtype::F64 => raw
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .map(|&b| f64::from_le_bytes(b) as f32)
                        .collect(),
                    Dtype::F32 => decode_f32(raw),
                    Dtype::F16 => decode_f16(raw),
                    other => return Err(anyhow!("unsupported weights dtype: {:?}", other)),
                };
                Some(v)
            }
            Err(_) => None,
        };

        let token_mapping = match safet.tensor("mapping") {
            Ok(t) => Some(decode_token_mapping(t.dtype(), t.data())?),
            Err(_) => None,
        };

        Self::from_storage(
            tokenizer,
            embeddings,
            rows,
            cols,
            normalize,
            weights.map(Storage::Owned),
            token_mapping.map(Storage::Owned),
        )
        .map(|model| model.with_max_length(max_length))
    }

    /// Load a Model2Vec model from a local folder (no Hugging Face Hub download).
    ///
    /// # Arguments
    /// * `path` - Local path to the model folder.
    /// * `normalize` - Optional flag to normalize embeddings (default from the resolved config file).
    /// * `subfolder` - Optional subfolder within the repo or path to look for model files.
    pub fn from_pretrained<P: AsRef<Path>>(path: P, normalize: Option<bool>, subfolder: Option<&str>) -> Result<Self> {
        let files = resolve_model_files(path, subfolder)?;
        let tokenizer_bytes = fs::read(&files.tokenizer).context("failed to read tokenizer.json")?;
        let model_bytes = fs::read(&files.model).context("failed to read model.safetensors")?;
        let config_bytes = fs::read(&files.config).context("failed to read config.json")?;
        Self::from_bytes(tokenizer_bytes, model_bytes, config_bytes, normalize)
    }

    /// Construct from owned data.
    ///
    /// # Arguments
    /// * `tokenizer` - Pre-deserialized tokenizer
    /// * `embeddings` - Owned f32 embedding data
    /// * `rows` - Number of vocabulary entries
    /// * `cols` - Embedding dimension
    /// * `normalize` - Whether to L2-normalize output embeddings
    /// * `weights` - Optional per-token weights for quantized models
    /// * `token_mapping` - Optional token ID mapping for quantized models
    pub fn from_owned(
        tokenizer: Tokenizer,
        embeddings: Vec<f32>,
        rows: usize,
        cols: usize,
        normalize: bool,
        weights: Option<Vec<f32>>,
        token_mapping: Option<Vec<usize>>,
    ) -> Result<Self> {
        Self::from_storage(
            LoadedTokenizer::from_tokenizer(tokenizer)?,
            Embeddings::F32(Storage::Owned(embeddings)),
            rows,
            cols,
            normalize,
            weights.map(Storage::Owned),
            token_mapping.map(Storage::Owned),
        )
    }

    /// Construct from static slices (zero-copy for embedded binary data).
    ///
    /// # Arguments
    /// * `tokenizer` - Pre-deserialized tokenizer
    /// * `embeddings` - Static f32 embedding data (borrowed, no copy)
    /// * `rows` - Number of vocabulary entries
    /// * `cols` - Embedding dimension
    /// * `normalize` - Whether to L2-normalize output embeddings
    /// * `weights` - Optional static per-token weights for quantized models
    /// * `token_mapping` - Optional static token ID mapping for quantized models
    pub fn from_borrowed(
        tokenizer: Tokenizer,
        embeddings: &'static [f32],
        rows: usize,
        cols: usize,
        normalize: bool,
        weights: Option<&'static [f32]>,
        token_mapping: Option<&'static [usize]>,
    ) -> Result<Self> {
        Self::from_storage(
            LoadedTokenizer::from_tokenizer(tokenizer)?,
            Embeddings::F32(Storage::Borrowed(embeddings)),
            rows,
            cols,
            normalize,
            weights.map(Storage::Borrowed),
            token_mapping.map(Storage::Borrowed),
        )
    }

    /// Construct from owned int8 data, as written by model2vec's
    /// `quantize_to="int8"`. The embeddings stay int8 in memory.
    ///
    /// # Arguments
    /// * `tokenizer` - Pre-deserialized tokenizer
    /// * `embeddings` - Owned int8 embedding data
    /// * `rows` - Number of vocabulary entries
    /// * `cols` - Embedding dimension
    /// * `normalize` - Whether to L2-normalize output embeddings
    /// * `weights` - Optional per-token weights for quantized models
    /// * `token_mapping` - Optional token ID mapping for quantized models
    pub fn from_owned_i8(
        tokenizer: Tokenizer,
        embeddings: Vec<i8>,
        rows: usize,
        cols: usize,
        normalize: bool,
        weights: Option<Vec<f32>>,
        token_mapping: Option<Vec<usize>>,
    ) -> Result<Self> {
        Self::from_storage(
            LoadedTokenizer::from_tokenizer(tokenizer)?,
            Embeddings::I8(Storage::Owned(embeddings)),
            rows,
            cols,
            normalize,
            weights.map(Storage::Owned),
            token_mapping.map(Storage::Owned),
        )
    }

    /// Construct from static int8 slices (zero-copy for embedded binary data),
    /// as written by model2vec's `quantize_to="int8"`.
    ///
    /// # Arguments
    /// * `tokenizer` - Pre-deserialized tokenizer
    /// * `embeddings` - Static int8 embedding data (borrowed, no copy)
    /// * `rows` - Number of vocabulary entries
    /// * `cols` - Embedding dimension
    /// * `normalize` - Whether to L2-normalize output embeddings
    /// * `weights` - Optional static per-token weights for quantized models
    /// * `token_mapping` - Optional static token ID mapping for quantized models
    pub fn from_borrowed_i8(
        tokenizer: Tokenizer,
        embeddings: &'static [i8],
        rows: usize,
        cols: usize,
        normalize: bool,
        weights: Option<&'static [f32]>,
        token_mapping: Option<&'static [usize]>,
    ) -> Result<Self> {
        Self::from_storage(
            LoadedTokenizer::from_tokenizer(tokenizer)?,
            Embeddings::I8(Storage::Borrowed(embeddings)),
            rows,
            cols,
            normalize,
            weights.map(Storage::Borrowed),
            token_mapping.map(Storage::Borrowed),
        )
    }

    /// Construct from shared f32 data without copying it. The model keeps the
    /// owners alive for as long as it, or any clone of it, exists.
    ///
    /// # Arguments
    /// * `tokenizer` - Pre-deserialized tokenizer
    /// * `embeddings` - Shared f32 embedding data
    /// * `rows` - Number of vocabulary entries
    /// * `cols` - Embedding dimension
    /// * `normalize` - Whether to L2-normalize output embeddings
    /// * `weights` - Optional shared per-token weights for quantized models
    /// * `token_mapping` - Optional shared token ID mapping for quantized models
    pub fn from_shared(
        tokenizer: Tokenizer,
        embeddings: SharedSlice<f32>,
        rows: usize,
        cols: usize,
        normalize: bool,
        weights: Option<SharedSlice<f32>>,
        token_mapping: Option<SharedSlice<usize>>,
    ) -> Result<Self> {
        Self::from_storage(
            LoadedTokenizer::from_tokenizer(tokenizer)?,
            Embeddings::F32(Storage::Shared(embeddings)),
            rows,
            cols,
            normalize,
            weights.map(Storage::Shared),
            token_mapping.map(Storage::Shared),
        )
    }

    /// Construct from shared int8 data without copying it, as written by
    /// model2vec's `quantize_to="int8"`. The model keeps the owners alive for
    /// as long as it, or any clone of it, exists.
    ///
    /// # Arguments
    /// * `tokenizer` - Pre-deserialized tokenizer
    /// * `embeddings` - Shared int8 embedding data
    /// * `rows` - Number of vocabulary entries
    /// * `cols` - Embedding dimension
    /// * `normalize` - Whether to L2-normalize output embeddings
    /// * `weights` - Optional shared per-token weights for quantized models
    /// * `token_mapping` - Optional shared token ID mapping for quantized models
    pub fn from_shared_i8(
        tokenizer: Tokenizer,
        embeddings: SharedSlice<i8>,
        rows: usize,
        cols: usize,
        normalize: bool,
        weights: Option<SharedSlice<f32>>,
        token_mapping: Option<SharedSlice<usize>>,
    ) -> Result<Self> {
        Self::from_storage(
            LoadedTokenizer::from_tokenizer(tokenizer)?,
            Embeddings::I8(Storage::Shared(embeddings)),
            rows,
            cols,
            normalize,
            weights.map(Storage::Shared),
            token_mapping.map(Storage::Shared),
        )
    }

    fn from_storage(
        tokenizer: LoadedTokenizer,
        embeddings: Embeddings,
        rows: usize,
        cols: usize,
        normalize: bool,
        weights: Option<Storage<f32>>,
        token_mapping: Option<Storage<usize>>,
    ) -> Result<Self> {
        if cols == 0 {
            return Err(anyhow!("embedding dimension must be greater than 0"));
        }
        if rows.checked_mul(cols) != Some(embeddings.len()) {
            return Err(anyhow!(
                "embeddings length {} != rows {} * cols {}",
                embeddings.len(),
                rows,
                cols
            ));
        }
        let tokens = tokenizer.id_bound;
        match token_mapping.as_deref() {
            Some(mapping) => {
                if let Some((tok, row)) = mapping.iter().take(tokens).enumerate().find(|&(_, &row)| row >= rows) {
                    return Err(anyhow!(
                        "token_mapping maps token {tok} to row {row}, but embeddings has {rows} rows"
                    ));
                }
                if mapping.len() < tokens && tokens > rows {
                    return Err(anyhow!(
                        "token_mapping has {} entries and embeddings {rows} rows, but the tokenizer has {tokens} tokens",
                        mapping.len()
                    ));
                }
            }
            None if tokens > rows => {
                return Err(anyhow!(
                    "embeddings has {rows} rows, but the tokenizer has {tokens} tokens"
                ));
            }
            None => {}
        }
        Ok(Self {
            inner: Arc::new(StaticModelInner {
                tokenizer: Arc::new(tokenizer),
                embeddings,
                dim: cols,
                row_scales: None,
                col_scales: None,
                row_shifts: None,
                weights,
                token_mapping,
                normalize,
            }),
            max_length: Some(DEFAULT_MAX_LENGTH),
        })
    }

    /// Quantize the embeddings to int8, storing them in a quarter of the
    /// memory. Token weights are folded into the rows, which get one scale per
    /// column and a power-of-two scale per row, so pooling sums integers.
    /// Models with both a token mapping and token weights keep one scale per
    /// row instead. Outputs are close to, but not bit-identical with, those of
    /// the f32 model. Models that are already int8 are returned unchanged.
    pub fn quantize_int8(self) -> StaticModel {
        let Embeddings::F32(table) = &self.inner.embeddings else {
            return self;
        };
        let per_column = self.inner.token_mapping.is_none() || self.inner.weights.is_none();
        let (data, scales, shifts) = if per_column {
            let (data, scales, shifts) = quantize_columns(table, self.inner.dim, self.inner.weights.as_deref());
            (data, scales, Some(shifts))
        } else {
            let (data, scales) = quantize_rows(table, self.inner.dim);
            (data, scales, None)
        };
        let embeddings = Embeddings::I8(Storage::Owned(data));
        let mut inner = match Arc::try_unwrap(self.inner) {
            Ok(mut inner) => {
                inner.embeddings = embeddings;
                inner
            }
            Err(shared) => StaticModelInner {
                tokenizer: shared.tokenizer.clone(),
                embeddings,
                dim: shared.dim,
                row_scales: None,
                col_scales: None,
                row_shifts: None,
                weights: shared.weights.clone(),
                token_mapping: shared.token_mapping.clone(),
                normalize: shared.normalize,
            },
        };
        if per_column {
            inner.weights = None;
            inner.col_scales = Some(scales);
            inner.row_shifts = shifts;
        } else {
            inner.row_scales = Some(scales);
        }
        StaticModel {
            inner: Arc::new(inner),
            max_length: self.max_length,
        }
    }

    /// Encode texts into embeddings.
    ///
    /// # Arguments
    /// * `sentences` - the list of sentences to encode.
    /// * `max_length` - max tokens per text.
    /// * `batch_size` - number of texts per batch.
    /// * `normalize` - whether to L2-normalize the embeddings, or `None` to use the model's setting.
    pub fn encode_with_args(
        &self,
        sentences: &[String],
        max_length: Option<usize>,
        batch_size: usize,
        normalize: Option<bool>,
    ) -> Vec<Vec<f32>> {
        let normalize = normalize.unwrap_or(self.inner.normalize);
        let mut embeddings = Vec::with_capacity(sentences.len());
        for batch in sentences.chunks(batch_size) {
            let pooled: Vec<Vec<f32>> = batch
                .maybe_par_iter()
                .map(|text| self.encode_one(text, max_length, normalize))
                .collect();
            embeddings.extend(pooled);
        }
        embeddings
    }

    /// Default encode: the model's `max_length`, all sentences in one batch
    pub fn encode(&self, sentences: &[String]) -> Vec<Vec<f32>> {
        self.encode_with_args(sentences, self.max_length, sentences.len().max(1), None)
    }

    /// Embedding dimension of the vectors this model produces.
    pub fn dim(&self) -> usize {
        self.inner.dim
    }

    /// Encode texts into one row-major buffer of `sentences.len() * dim` floats.
    ///
    /// # Arguments
    /// * `sentences` - the list of sentences to encode.
    /// * `max_length` - max tokens per text.
    /// * `normalize` - whether to L2-normalize the embeddings, or `None` to use the model's setting.
    pub fn encode_flat_with_args(
        &self,
        sentences: &[String],
        max_length: Option<usize>,
        normalize: Option<bool>,
    ) -> Vec<f32> {
        let dim = self.inner.dim;
        let normalize = normalize.unwrap_or(self.inner.normalize);
        let mut out = vec![0.0_f32; sentences.len() * dim];
        let mut jobs: Vec<(&str, &mut [f32])> = sentences.iter().map(String::as_str).zip(out.chunks_mut(dim)).collect();
        jobs.maybe_par_iter_mut()
            .for_each(|(text, row)| self.encode_into(text, max_length, normalize, row));
        out
    }

    /// Whether the model L2-normalizes its embeddings by default.
    pub fn normalize(&self) -> bool {
        self.inner.normalize
    }

    /// Set the default max tokens per text used by `encode`, or `None` for no limit.
    /// Models loaded from files use the config's `max_length` (512 if absent); models
    /// built from arrays default to 512.
    pub fn with_max_length(mut self, max_length: Option<usize>) -> Self {
        self.max_length = max_length;
        self
    }

    /// The default max tokens per text used by `encode`, or `None` for no limit.
    pub fn max_length(&self) -> Option<usize> {
        self.max_length
    }

    /// Default flat encode: the model's `max_length`
    pub fn encode_flat(&self, sentences: &[String]) -> Vec<f32> {
        self.encode_flat_with_args(sentences, self.max_length, None)
    }

    /// Encode a single sentence into a vector, using the model's `max_length`.
    pub fn encode_single(&self, sentence: &str) -> Vec<f32> {
        self.encode_one(sentence, self.max_length, self.inner.normalize)
    }

    /// Truncate, tokenize and pool one text.
    /// Uses the custom WordPiece tokenizer or Unigram model when the model
    /// matches that pipeline; other pipelines use the `tokenizers` crate.
    fn encode_one(&self, text: &str, max_length: Option<usize>, normalize: bool) -> Vec<f32> {
        let mut out = vec![0.0_f32; self.inner.dim];
        self.encode_into(text, max_length, normalize, &mut out);
        out
    }

    /// Truncate, tokenize and pool one text into `out`, which must hold `dim` zeros.
    fn encode_into(&self, text: &str, max_length: Option<usize>, normalize: bool, out: &mut [f32]) {
        self.inner
            .tokenizer
            .with_ids(text, max_length, |ids| self.pool_ids(ids, max_length, normalize, out))
    }

    /// The model's tokenizer, which shares its state with the model.
    pub fn tokenizer(&self) -> StaticTokenizer {
        StaticTokenizer {
            inner: Arc::clone(&self.inner.tokenizer),
        }
    }

    /// Mean-pool the first `max_length` token IDs, skipping the unk token.
    fn pool_ids(&self, ids: &[u32], max_length: Option<usize>, normalize: bool, sum: &mut [f32]) {
        let model = &self.inner;
        let ids = &ids[..max_length.map_or(ids.len(), |max_tok| max_tok.min(ids.len()))];
        let cnt = match &model.embeddings {
            Embeddings::F32(table) => self.sum_rows(table, ids, sum),
            Embeddings::I8(table) if model.weights.is_none() && model.row_scales.is_none() => {
                let cnt = self.sum_rows_int(table, ids, sum);
                if let Some(col_scales) = &model.col_scales {
                    for (s, &c) in sum.iter_mut().zip(col_scales) {
                        *s *= c;
                    }
                }
                cnt
            }
            Embeddings::I8(table) => self.sum_rows(table, ids, sum),
        };
        let denom = cnt.max(1) as f32;
        if normalize {
            let mut lanes = [0.0_f32; 16];
            let (chunks, tail) = sum.as_chunks_mut::<16>();
            for c in chunks {
                for (l, x) in lanes.iter_mut().zip(c) {
                    *x /= denom;
                    *l += *x * *x;
                }
            }
            let mut sq: f32 = lanes.iter().sum();
            for x in tail {
                *x /= denom;
                sq += *x * *x;
            }
            let norm = sq.sqrt().max(1e-12);
            for x in sum.iter_mut() {
                *x /= norm;
            }
        } else {
            for x in sum.iter_mut() {
                *x /= denom;
            }
        }
    }

    /// Weighted row sum, using a compile-time dimension when one matches.
    fn sum_rows<T: Copy>(&self, table: &[T], ids: &[u32], out: &mut [f32]) -> usize
    where
        f32: From<T>,
    {
        match self.inner.dim {
            64 => self.sum_rows_fixed::<T, 64>(table, ids, out),
            128 => self.sum_rows_fixed::<T, 128>(table, ids, out),
            256 => self.sum_rows_fixed::<T, 256>(table, ids, out),
            384 => self.sum_rows_fixed::<T, 384>(table, ids, out),
            512 => self.sum_rows_fixed::<T, 512>(table, ids, out),
            768 => self.sum_rows_fixed::<T, 768>(table, ids, out),
            1024 => self.sum_rows_fixed::<T, 1024>(table, ids, out),
            _ => self.sum_rows_dyn(table, ids, out),
        }
    }

    /// Weighted row sum for a compile-time embedding dimension.
    fn sum_rows_fixed<T: Copy, const D: usize>(&self, table: &[T], ids: &[u32], out: &mut [f32]) -> usize
    where
        f32: From<T>,
    {
        let sum: &mut [f32; D] = out.try_into().expect("output has D columns");
        self.sum_rows_blocked(table, ids, sum)
    }

    /// Weighted row sum for any embedding dimension.
    fn sum_rows_dyn<T: Copy>(&self, table: &[T], ids: &[u32], sum: &mut [f32]) -> usize
    where
        f32: From<T>,
    {
        self.sum_rows_blocked(table, ids, sum)
    }

    /// Weighted row sum that adds `BLOCK` rows per pass over `sum`, in token
    /// order, so the result matches adding one row at a time.
    #[inline(always)]
    fn sum_rows_blocked<T: Copy>(&self, table: &[T], ids: &[u32], sum: &mut [f32]) -> usize
    where
        f32: From<T>,
    {
        let mut pending: [(&[T], f32); BLOCK] = [(&[], 0.0); BLOCK];
        let mut n = 0;
        let cnt = self.for_each_row(
            table,
            ids,
            #[inline(always)]
            |row, scale| {
                pending[n] = (row, scale);
                n += 1;
                if n == BLOCK {
                    add_rows(sum, &pending);
                    n = 0;
                }
            },
        );
        for &(row, scale) in &pending[..n] {
            add_row(sum, row, scale);
        }
        cnt
    }

    /// Unweighted row sum of an int8 table, accumulated in integers, with
    /// each row shifted left by its `row_shifts` entry.
    fn sum_rows_int(&self, table: &[i8], ids: &[u32], out: &mut [f32]) -> usize {
        let model = &self.inner;
        let max_shift = model.row_shifts.as_ref().map_or(0, |_| MAX_SHIFT);
        let per_chunk = i32::MAX as usize / (128 << max_shift);
        let mut cnt = 0;
        for ids in ids.chunks(per_chunk) {
            cnt += match model.dim {
                64 => self.sum_rows_int_fixed::<64>(table, ids, out),
                128 => self.sum_rows_int_fixed::<128>(table, ids, out),
                256 => self.sum_rows_int_fixed::<256>(table, ids, out),
                384 => self.sum_rows_int_fixed::<384>(table, ids, out),
                512 => self.sum_rows_int_fixed::<512>(table, ids, out),
                768 => self.sum_rows_int_fixed::<768>(table, ids, out),
                1024 => self.sum_rows_int_fixed::<1024>(table, ids, out),
                _ => INT_SUM.with_borrow_mut(|acc| {
                    acc.clear();
                    acc.resize(model.dim, 0);
                    let cnt = self.sum_rows_int_blocked(table, ids, acc);
                    widen_add(out, acc);
                    cnt
                }),
            };
        }
        cnt
    }

    /// Integer row sum for a compile-time embedding dimension.
    fn sum_rows_int_fixed<const D: usize>(&self, table: &[i8], ids: &[u32], out: &mut [f32]) -> usize {
        let mut acc = [0_i32; D];
        let cnt = self.sum_rows_int_blocked(table, ids, &mut acc);
        widen_add(out, &acc);
        cnt
    }

    /// Integer row sum that adds `BLOCK` rows per pass over `acc`.
    #[inline(always)]
    fn sum_rows_int_blocked(&self, table: &[i8], ids: &[u32], acc: &mut [i32]) -> usize {
        let dim = self.inner.dim;
        let mut rows: [&[i8]; BLOCK] = [&[]; BLOCK];
        let mut n = 0;
        match &self.inner.row_shifts {
            None => {
                let cnt = self.for_each_row_index(
                    ids,
                    #[inline(always)]
                    |row| {
                        rows[n] = &table[row * dim..(row + 1) * dim];
                        n += 1;
                        if n == BLOCK {
                            add_rows_int(acc, &rows);
                            n = 0;
                        }
                    },
                );
                for row in &rows[..n] {
                    for (a, &v) in acc.iter_mut().zip(*row) {
                        *a += i32::from(v);
                    }
                }
                cnt
            }
            Some(row_shifts) => {
                let mut shifts = [0_u32; BLOCK];
                let cnt = self.for_each_row_index(
                    ids,
                    #[inline(always)]
                    |row| {
                        rows[n] = &table[row * dim..(row + 1) * dim];
                        shifts[n] = u32::from(row_shifts[row]);
                        n += 1;
                        if n == BLOCK {
                            add_rows_int_shifted(acc, &rows, &shifts);
                            n = 0;
                        }
                    },
                );
                for (row, &shift) in rows[..n].iter().zip(&shifts) {
                    for (a, &v) in acc.iter_mut().zip(*row) {
                        *a += i32::from(v) << shift;
                    }
                }
                cnt
            }
        }
    }

    /// Call `f` with the embedding row index of every non-unk token; returns
    /// the number of rows visited.
    #[inline(always)]
    fn for_each_row_index(&self, ids: &[u32], mut f: impl FnMut(usize)) -> usize {
        let model = &self.inner;
        let mut cnt = 0;
        let tokens = ids
            .iter()
            .map(|&id| id as usize)
            .filter(|&tok| Some(tok) != model.tokenizer.unk_token_id);
        match &model.token_mapping {
            None => {
                for tok in tokens {
                    f(tok);
                    cnt += 1;
                }
            }
            Some(mapping) => {
                for tok in tokens {
                    f(mapping.get(tok).copied().unwrap_or(tok));
                    cnt += 1;
                }
            }
        }
        cnt
    }

    /// Call `f` with the embedding row and scale (token weight times row
    /// scale) of every non-unk token; returns the number of rows visited.
    #[inline(always)]
    fn for_each_row<'t, T>(&self, table: &'t [T], ids: &[u32], mut f: impl FnMut(&'t [T], f32)) -> usize {
        let model = &self.inner;
        let dim = model.dim;
        let mut cnt = 0;
        let tokens = ids
            .iter()
            .map(|&id| id as usize)
            .filter(|&tok| Some(tok) != model.tokenizer.unk_token_id);
        match (&model.token_mapping, &model.weights, &model.row_scales) {
            (None, None, None) => {
                for tok in tokens {
                    f(&table[tok * dim..(tok + 1) * dim], 1.0);
                    cnt += 1;
                }
            }
            (None, None, Some(row_scales)) => {
                for tok in tokens {
                    f(&table[tok * dim..(tok + 1) * dim], row_scales[tok]);
                    cnt += 1;
                }
            }
            (mapping, weights, row_scales) => {
                for tok in tokens {
                    let row_idx = mapping.as_ref().and_then(|m| m.get(tok)).copied().unwrap_or(tok);
                    let mut scale = weights.as_ref().and_then(|w| w.get(tok)).copied().unwrap_or(1.0);
                    if let Some(row_scales) = row_scales {
                        scale *= row_scales[row_idx];
                    }
                    f(&table[row_idx * dim..(row_idx + 1) * dim], scale);
                    cnt += 1;
                }
            }
        }
        cnt
    }
}

/// `sum += row * scale`.
#[inline(always)]
fn add_row<T: Copy>(sum: &mut [f32], row: &[T], scale: f32)
where
    f32: From<T>,
{
    for (s, &v) in sum.iter_mut().zip(row) {
        *s += f32::from(v) * scale;
    }
}

const BLOCK: usize = 8;

/// `sum += r0 * s0 + r1 * s1 + ...` over BLOCK rows, added left to right.
#[inline(always)]
fn add_rows<T: Copy>(sum: &mut [f32], rows: &[(&[T], f32); BLOCK])
where
    f32: From<T>,
{
    let n = sum.len();
    let [
        (r0, s0),
        (r1, s1),
        (r2, s2),
        (r3, s3),
        (r4, s4),
        (r5, s5),
        (r6, s6),
        (r7, s7),
    ] = *rows;
    let (r0, r1, r2, r3, r4, r5, r6, r7) = (
        &r0[..n],
        &r1[..n],
        &r2[..n],
        &r3[..n],
        &r4[..n],
        &r5[..n],
        &r6[..n],
        &r7[..n],
    );
    for j in 0..n {
        sum[j] = sum[j]
            + f32::from(r0[j]) * s0
            + f32::from(r1[j]) * s1
            + f32::from(r2[j]) * s2
            + f32::from(r3[j]) * s3
            + f32::from(r4[j]) * s4
            + f32::from(r5[j]) * s5
            + f32::from(r6[j]) * s6
            + f32::from(r7[j]) * s7;
    }
}

/// Largest left shift `quantize_int8` stores for a row.
const MAX_SHIFT: u32 = 4;

/// `acc += r0 + r1 + ...` over BLOCK int8 rows.
#[inline(always)]
fn add_rows_int(acc: &mut [i32], rows: &[&[i8]; BLOCK]) {
    let n = acc.len();
    let [r0, r1, r2, r3, r4, r5, r6, r7] = rows.map(|r| &r[..n]);
    for j in 0..n {
        let s = i16::from(r0[j])
            + i16::from(r1[j])
            + i16::from(r2[j])
            + i16::from(r3[j])
            + i16::from(r4[j])
            + i16::from(r5[j])
            + i16::from(r6[j])
            + i16::from(r7[j]);
        acc[j] += i32::from(s);
    }
}

/// `acc += (r0 << s0) + (r1 << s1) + ...` over BLOCK int8 rows.
#[inline(always)]
fn add_rows_int_shifted(acc: &mut [i32], rows: &[&[i8]; BLOCK], shifts: &[u32; BLOCK]) {
    let n = acc.len();
    let [r0, r1, r2, r3, r4, r5, r6, r7] = rows.map(|r| &r[..n]);
    let [s0, s1, s2, s3, s4, s5, s6, s7] = *shifts;
    for j in 0..n {
        let s = (i16::from(r0[j]) << s0)
            + (i16::from(r1[j]) << s1)
            + (i16::from(r2[j]) << s2)
            + (i16::from(r3[j]) << s3)
            + (i16::from(r4[j]) << s4)
            + (i16::from(r5[j]) << s5)
            + (i16::from(r6[j]) << s6)
            + (i16::from(r7[j]) << s7);
        acc[j] += i32::from(s);
    }
}

/// `out += acc` as f32.
fn widen_add(out: &mut [f32], acc: &[i32]) {
    for (o, &a) in out.iter_mut().zip(acc) {
        *o += a as f32;
    }
}

/// Int8 quantization of the rows times their token weights with one scale
/// per column and a power-of-two scale per row: `x[i][j]` is stored as
/// `q[i][j] * 2^(shift[i] - MAX_SHIFT) * col_scale[j]`, with `q` in
/// [-127, 127] and `shift[i]` in [0, MAX_SHIFT].
fn quantize_columns(table: &[f32], dim: usize, weights: Option<&[f32]>) -> (Vec<i8>, Vec<f32>, Vec<u8>) {
    let dim = dim.max(1);
    let weight = |row: usize| weights.and_then(|w| w.get(row)).copied().unwrap_or(1.0);
    let mut col_max = vec![0.0_f32; dim];
    for (i, row) in table.chunks_exact(dim).enumerate() {
        let w = weight(i);
        for (m, &v) in col_max.iter_mut().zip(row) {
            *m = m.max((v * w).abs());
        }
    }
    let unit: Vec<f32> = col_max.iter().map(|&m| m / 127.0).collect();
    let mut data = Vec::with_capacity(table.len());
    let mut shifts = Vec::with_capacity(table.len() / dim);
    for (i, row) in table.chunks_exact(dim).enumerate() {
        let w = weight(i);
        let units = |v: f32, u: f32| if u > 0.0 { f64::from(v * w) / f64::from(u) } else { 0.0 };
        let peak = row
            .iter()
            .zip(&unit)
            .map(|(&v, &u)| units(v, u).abs())
            .fold(0.0, f64::max);
        let mut up = 0;
        while up < MAX_SHIFT && peak * f64::from(1_u32 << (up + 1)) <= 127.0 {
            up += 1;
        }
        let factor = f64::from(1_u32 << up);
        data.extend(
            row.iter()
                .zip(&unit)
                .map(|(&v, &u)| (units(v, u) * factor).round().clamp(-127.0, 127.0) as i8),
        );
        shifts.push((MAX_SHIFT - up) as u8);
    }
    let scale = f32::powi(2.0, -(MAX_SHIFT as i32));
    let col_scales = unit.iter().map(|&u| u * scale).collect();
    (data, col_scales, shifts)
}

/// Symmetric per-row int8 quantization: each row is divided by
/// `max|x| / 127`, rounded, and clamped to [-127, 127].
fn quantize_rows(table: &[f32], dim: usize) -> (Vec<i8>, Vec<f32>) {
    let mut data = Vec::with_capacity(table.len());
    let mut scales = Vec::with_capacity(table.len() / dim.max(1));
    for row in table.chunks_exact(dim.max(1)) {
        let max = row.iter().fold(0.0_f32, |m, &v| m.max(v.abs()));
        let scale = max / 127.0;
        if scale > 0.0 {
            data.extend(row.iter().map(|&v| (v / scale).round().clamp(-127.0, 127.0) as i8));
        } else {
            data.extend(std::iter::repeat_n(0, row.len()));
        }
        scales.push(scale);
    }
    (data, scales)
}

fn resolve_model_files<P: AsRef<Path>>(path: P, subfolder: Option<&str>) -> Result<ModelFiles> {
    let base = path.as_ref();
    let folder = subfolder.map(|s| base.join(s)).unwrap_or_else(|| base.to_path_buf());
    resolve_local_model_files(&folder).ok_or_else(|| {
        anyhow!(
            "no valid model layout found in {folder:?}. \
             Tried: model2vec (config.json), sentence-transformers \
             (config_sentence_transformers.json), and 0_StaticEmbedding subfolder."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{Embeddings, SharedSlice, StaticModel, Storage, Tokenization, decode_token_mapping};
    use safetensors::tensor::Dtype;
    use std::sync::Arc;
    use tokenizers::{
        PaddingParams, PaddingStrategy, Tokenizer, TruncationParams, pre_tokenizers::whitespace::Whitespace,
    };

    #[test]
    fn median_token_length_matches_numpy() {
        assert_eq!(super::median_token_length(["a", "abc", "abcde"].into_iter()), 3);
        assert_eq!(super::median_token_length(["a", "ab", "abcd", "abcde"].into_iter()), 3);
        assert_eq!(super::median_token_length(["a", "abcd"].into_iter()), 2);
        assert_eq!(super::median_token_length(["日本", "語", "日本語"].into_iter()), 2);
        assert_eq!(super::median_token_length(std::iter::empty()), 1);
    }

    #[test]
    fn decode_token_mapping_supports_i32_and_i64() {
        let i32_raw = [1i32, 2, 3]
            .into_iter()
            .flat_map(|value| value.to_le_bytes())
            .collect::<Vec<_>>();
        let i64_raw = [4i64, 5, 6]
            .into_iter()
            .flat_map(|value| value.to_le_bytes())
            .collect::<Vec<_>>();

        assert_eq!(decode_token_mapping(Dtype::I32, &i32_raw).unwrap(), vec![1, 2, 3]);
        assert_eq!(decode_token_mapping(Dtype::I64, &i64_raw).unwrap(), vec![4, 5, 6]);
    }

    #[test]
    fn decode_token_mapping_rejects_unsupported_dtype() {
        let err = decode_token_mapping(Dtype::F32, &[0, 0, 0, 0]).unwrap_err();
        assert!(err.to_string().contains("unsupported mapping dtype"));
    }

    #[test]
    fn int8_models_keep_i8_storage() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
        let int8 = StaticModel::from_pretrained(format!("{dir}/test-model-int8"), None, None).unwrap();
        assert!(matches!(&int8.inner.embeddings, Embeddings::I8(Storage::Owned(t)) if t.len() == 29528 * 2));
        let f32_model = StaticModel::from_pretrained(format!("{dir}/test-model-float32"), None, None).unwrap();
        assert!(matches!(&f32_model.inner.embeddings, Embeddings::F32(_)));
    }

    #[test]
    fn shared_models_do_not_copy() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/test-model-float32/tokenizer.json"
        );
        let tokenizer = Tokenizer::from_file(path).unwrap();
        let rows = tokenizer.get_vocab_size(true);
        let table: Arc<Vec<f32>> = Arc::new((0..rows * 4).map(|i| i as f32).collect());
        let weights: Arc<Vec<f32>> = Arc::new(vec![1.0; rows]);
        let model = StaticModel::from_shared(
            tokenizer,
            Arc::clone(&table) as SharedSlice<f32>,
            rows,
            4,
            false,
            Some(Arc::clone(&weights) as SharedSlice<f32>),
            None,
        )
        .unwrap();
        let Embeddings::F32(stored) = &model.inner.embeddings else {
            panic!("expected f32 storage");
        };
        assert!(matches!(stored, Storage::Shared(_)));
        assert_eq!(stored.as_ptr(), table.as_ptr());
        assert_eq!(model.inner.weights.as_deref().unwrap().as_ptr(), weights.as_ptr());
        assert_eq!(Arc::strong_count(&table), 2);
        drop(model);
        assert_eq!(Arc::strong_count(&table), 1);
    }

    fn quantized_case(dim: usize, weights: bool, mapping: bool) -> StaticModel {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/test-model-float32/tokenizer.json"
        );
        let tokenizer = Tokenizer::from_file(path).unwrap();
        let vocab = tokenizer.get_vocab_size(true);
        let mut state = 0x9E3779B97F4A7C15_u64 ^ dim as u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as f32 / (1u64 << 24) as f32
        };
        let rows = if mapping { 97 } else { vocab };
        let table = (0..rows * dim)
            .map(|i| (next() * 2.0 - 1.0) * 10f32.powi((i / dim % 5) as i32 - 3))
            .collect();
        let weights = weights.then(|| (0..vocab).map(|_| next() * 2.0).collect());
        let mapping = mapping.then(|| (0..vocab).map(|_| (next() * 97.0) as usize % 97).collect());
        StaticModel::from_owned(tokenizer, table, rows, dim, false, weights, mapping)
            .unwrap()
            .quantize_int8()
    }

    fn reference_int_sum(model: &StaticModel, ids: &[u32]) -> Vec<f32> {
        let inner = &model.inner;
        let Embeddings::I8(table) = &inner.embeddings else {
            panic!("not int8")
        };
        let shifts = inner.row_shifts.as_ref().unwrap();
        let mut acc = vec![0_i64; inner.dim];
        let mut cnt = 0;
        for &id in ids {
            let tok = id as usize;
            if Some(tok) == inner.tokenizer.unk_token_id {
                continue;
            }
            let row = inner.token_mapping.as_ref().map_or(tok, |m| m[tok]);
            for (a, &q) in acc.iter_mut().zip(&table[row * inner.dim..(row + 1) * inner.dim]) {
                *a += i64::from(q) << shifts[row];
            }
            cnt += 1;
        }
        let scales = inner.col_scales.as_ref().unwrap();
        acc.iter()
            .zip(scales)
            .map(|(&a, &c)| a as f32 * c / cnt.max(1) as f32)
            .collect()
    }

    #[test]
    fn integer_pooling_matches_an_exact_reference() {
        for (dim, weights, mapping) in [
            (64, true, false),
            (300, false, true),
            (256, false, false),
            (7, true, false),
        ] {
            let model = quantized_case(dim, weights, mapping);
            let inner = &model.inner;
            assert!(inner.row_scales.is_none() && inner.weights.is_none());
            assert!(inner.row_shifts.as_ref().unwrap().iter().any(|&s| s > 0));
            let vocab = inner
                .token_mapping
                .as_ref()
                .map_or(inner.embeddings.len() / dim, |m| m.len());
            let unk = inner.tokenizer.unk_token_id.unwrap() as u32;
            for len in [0, 1, 7, 8, 9, 63, 500] {
                let ids: Vec<u32> = (0..len)
                    .map(|i| if i % 11 == 3 { unk } else { (i * 7919 % vocab) as u32 })
                    .collect();
                let mut got = vec![0.0; dim];
                model.pool_ids(&ids, None, false, &mut got);
                let want = reference_int_sum(&model, &ids);
                let same = got.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits());
                assert!(same, "dim={dim} weights={weights} mapping={mapping} len={len}");
            }
        }
    }

    #[test]
    fn integer_pooling_does_not_overflow_on_long_inputs() {
        let model = quantized_case(64, false, false);
        let inner = &model.inner;
        let Embeddings::I8(table) = &inner.embeddings else {
            panic!("not int8")
        };
        let shifts = inner.row_shifts.as_ref().unwrap();
        let row = (0..inner.embeddings.len() / 64)
            .find(|&r| shifts[r] == super::MAX_SHIFT as u8 && Some(r) != inner.tokenizer.unk_token_id)
            .unwrap();
        let ids = vec![row as u32; 3 << 20];
        let mut got = vec![0.0; 64];
        model.pool_ids(&ids, None, false, &mut got);
        let scales = inner.col_scales.as_ref().unwrap();
        for j in 0..64 {
            let want = f64::from(table[row * 64 + j]) * 16.0 * f64::from(scales[j]);
            assert!((f64::from(got[j]) - want).abs() <= want.abs() * 1e-5, "column {j}");
        }
    }

    #[test]
    fn integer_pooling_handles_minus_128_on_long_inputs() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/test-model-float32/tokenizer.json"
        );
        let tokenizer = Tokenizer::from_file(path).unwrap();
        let rows = tokenizer.get_vocab_size(true);
        let model = StaticModel::from_owned_i8(tokenizer, vec![-128; rows * 2], rows, 2, false, None, None).unwrap();
        let unk = model.inner.tokenizer.unk_token_id;
        let tok = (0..rows).find(|&t| Some(t) != unk).unwrap() as u32;
        let mut got = vec![0.0; 2];
        model.pool_ids(&vec![tok; (1 << 24) + 1], None, false, &mut got);
        assert!(got.iter().all(|&x| (x + 128.0).abs() < 1e-3), "{got:?}");
    }

    #[test]
    fn quantize_int8_replaces_f32_storage() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
        let model = StaticModel::from_pretrained(format!("{dir}/test-model-vocab-quantized"), None, None)
            .unwrap()
            .quantize_int8();
        let inner = &model.inner;
        let rows = inner.embeddings.len() / inner.dim;
        assert!(matches!(&inner.embeddings, Embeddings::I8(Storage::Owned(_))));
        assert_eq!(inner.row_scales.as_ref().map(Vec::len), Some(rows));
        assert_eq!(inner.weights.is_none(), inner.token_mapping.is_none());
    }

    #[test]
    fn tokenizer_truncation_and_padding_are_ignored() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/test-model-int8/tokenizer.json"
        );
        let mut plain = Tokenizer::from_file(path).unwrap();
        plain.with_pre_tokenizer(Some(Whitespace {}));
        let mut configured = plain.clone();
        configured
            .with_truncation(Some(TruncationParams {
                max_length: 2,
                ..Default::default()
            }))
            .unwrap();
        configured.with_padding(Some(PaddingParams {
            strategy: PaddingStrategy::Fixed(64),
            ..Default::default()
        }));

        let rows = plain.get_vocab_size(false);
        let embeddings: Vec<f32> = (0..rows * 2).map(|i| (i % 97) as f32).collect();
        let load = |tok| StaticModel::from_owned(tok, embeddings.clone(), rows, 2, false, None, None).unwrap();
        let (plain, configured) = (load(plain), load(configured));
        assert!(matches!(
            configured.inner.tokenizer.tokenization,
            Tokenization::Crate(_)
        ));

        let text = "the quick brown fox jumps over the lazy dog";
        assert_eq!(configured.encode_single(text), plain.encode_single(text));
    }

    #[test]
    fn overflowing_shape_is_rejected() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/test-model-int8/tokenizer.json"
        );
        let tok = Tokenizer::from_file(path).unwrap();
        assert!(StaticModel::from_owned(tok, Vec::new(), usize::MAX / 2 + 1, 2, false, None, None).is_err());
    }

    #[test]
    fn tables_too_small_for_the_tokenizer_are_rejected() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/test-model-float32/tokenizer.json"
        );
        let tok = Tokenizer::from_file(path).unwrap();
        let vocab = tok.get_vocab_size(true);
        let build = |rows: usize, mapping: Option<Vec<usize>>| {
            StaticModel::from_owned(tok.clone(), vec![0.0; rows * 2], rows, 2, false, None, mapping)
        };
        assert!(build(vocab, None).is_ok());
        assert!(build(vocab - 1, None).is_err());
        assert!(build(4, Some(vec![3; vocab])).is_ok());
        assert!(build(4, Some(vec![4; vocab])).is_err());
        assert!(build(4, Some(vec![0; vocab - 1])).is_err());
        assert!(build(vocab, Some(vec![0; vocab - 1])).is_ok());
    }

    #[test]
    fn added_tokens_outside_the_table_are_rejected() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/test-model-float32");
        let read = |name: &str| std::fs::read(format!("{dir}/{name}")).unwrap();
        let mut json: serde_json::Value = serde_json::from_slice(&read("tokenizer.json")).unwrap();
        let added = json["added_tokens"].as_array_mut().unwrap();
        let mut extra = added[0].clone();
        extra["content"] = "zzqx-not-in-vocab".into();
        added.push(extra);
        let tokenizer = json.to_string();
        assert!(super::FastWordPiece::from_json(tokenizer.as_bytes()).is_some());
        let err = StaticModel::from_bytes(tokenizer, read("model.safetensors"), read("config.json"), None).unwrap_err();
        assert!(err.to_string().contains("but the tokenizer has"), "{err}");
    }
}
