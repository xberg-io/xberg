//! Pooled ONNX Runtime sessions shared by the ORT-backed engines.
//!
//! Each model can be served by `1..=16` sessions ([`crate::ort_sessions_per_model`]). Sessions of
//! one model share a `PrepackedWeights` container and, for the initializer dtypes this module can
//! read safely from the model file, the same `OrtValue` initializers, so the large weight buffers
//! exist once instead of once per session.

use std::sync::Arc;

use ort::value::DynValue;

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
use ort::session::Session;
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
use ort::session::builder::PrepackedWeights;
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
use ort::value::{PrimitiveTensorElementType, Tensor};
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
use std::path::{Component, Path, PathBuf};

/// Sessions of one model, each behind its own lock because `Session::run` takes `&mut self`.
///
/// [`acquire`](Self::acquire) hands out a free session, so concurrent callers run in parallel up
/// to the pool size; with one session it is a plain mutex.
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
pub(crate) struct SessionPool {
    sessions: Vec<parking_lot::Mutex<crate::fork_safety::PidSession>>,
    next: std::sync::atomic::AtomicUsize,
    _weights: Option<PrepackedWeights>,
    _shared_initializers: Vec<Arc<DynValue>>,
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
impl SessionPool {
    /// Pool over `sessions`, which must not be empty.
    #[cfg(test)]
    #[cfg_attr(
        not(onnx_retrieval),
        allow(dead_code, reason = "only the tests of the ONNX module call it")
    )]
    pub(crate) fn new(sessions: Vec<Session>) -> Self {
        Self::from_parts(sessions, None, Vec::new())
    }

    #[cfg(test)]
    #[cfg_attr(
        not(onnx_retrieval),
        allow(dead_code, reason = "only the tests of the ONNX module call it")
    )]
    pub(crate) fn with_weights(sessions: Vec<Session>, weights: Option<PrepackedWeights>) -> Self {
        Self::from_parts(sessions, weights, Vec::new())
    }

    #[cfg(test)]
    pub(crate) fn with_pid_sessions(sessions: Vec<crate::fork_safety::PidSession>) -> Self {
        assert!(!sessions.is_empty(), "a session pool needs at least one session");
        Self {
            sessions: sessions.into_iter().map(parking_lot::Mutex::new).collect(),
            next: std::sync::atomic::AtomicUsize::new(0),
            _weights: None,
            _shared_initializers: Vec::new(),
        }
    }

    fn from_parts(sessions: Vec<Session>, weights: Option<PrepackedWeights>, shared: Vec<Arc<DynValue>>) -> Self {
        assert!(!sessions.is_empty(), "a session pool needs at least one session");
        Self {
            sessions: sessions
                .into_iter()
                .map(|session| parking_lot::Mutex::new(crate::fork_safety::PidSession::new(session)))
                .collect(),
            next: std::sync::atomic::AtomicUsize::new(0),
            _weights: weights,
            _shared_initializers: shared,
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.sessions.len()
    }

    #[cfg(test)]
    pub(crate) fn prepacked_weights(&self) -> Option<&PrepackedWeights> {
        self._weights.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn shared_initializer_count(&self) -> usize {
        self._shared_initializers.len()
    }

    /// Whether the model declares an input called `name`; every session of a pool shares them.
    #[cfg(feature = "onnx-runtime")]
    pub(crate) fn has_input(&self, name: &str) -> bool {
        self.sessions[0]
            .lock()
            .inputs()
            .iter()
            .any(|input| input.name() == name)
    }

    /// Lock a session no other caller is using; when every one is busy, wait for the next in
    /// rotation so waiters spread over the pool instead of piling on the first.
    pub(crate) fn acquire(&self) -> parking_lot::MutexGuard<'_, crate::fork_safety::PidSession> {
        let start = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % self.sessions.len();
        (0..self.sessions.len())
            .find_map(|offset| self.sessions[(start + offset) % self.sessions.len()].try_lock())
            .unwrap_or_else(|| self.sessions[start].lock())
    }
}

/// Build a pool of [`crate::ort_sessions_per_model`] sessions of `model_path`.
///
/// With the default of one session no `PrepackedWeights` container is made, no initializers are
/// parsed, and `build` is called exactly once. With more sessions, every call to `build` gets the
/// same prepacked-weights container and the same shared initializers; if building with shared
/// initializers fails, the pool is rebuilt without them so model loading cannot regress.
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
pub(crate) fn build_pool<E>(
    model_path: &Path,
    mut build: impl FnMut(Option<&PrepackedWeights>, &[(String, Arc<DynValue>)]) -> Result<Session, E>,
) -> Result<SessionPool, E> {
    let count = crate::ort_sessions_per_model();
    if count <= 1 {
        return Ok(SessionPool::from_parts(vec![build(None, &[])?], None, Vec::new()));
    }
    let weights = PrepackedWeights::new();
    let shared = load_shared_initializers(model_path);
    let sessions = match build_all(&mut build, count, &weights, &shared) {
        Ok(sessions) => sessions,
        Err(_) if !shared.is_empty() => {
            tracing::warn!(
                model = %model_path.display(),
                "sharing ONNX initializers across pooled sessions failed; rebuilding without them"
            );
            let sessions = build_all(&mut build, count, &weights, &[])?;
            return Ok(SessionPool::from_parts(sessions, Some(weights), Vec::new()));
        }
        Err(error) => return Err(error),
    };
    let shared_values = shared.into_iter().map(|(_, value)| value).collect();
    Ok(SessionPool::from_parts(sessions, Some(weights), shared_values))
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn build_all<E>(
    build: &mut impl FnMut(Option<&PrepackedWeights>, &[(String, Arc<DynValue>)]) -> Result<Session, E>,
    count: usize,
    weights: &PrepackedWeights,
    shared: &[(String, Arc<DynValue>)],
) -> Result<Vec<Session>, E> {
    (0..count).map(|_| build(Some(weights), shared)).collect()
}

/// Apply every shared initializer to a session builder, keeping the shared `OrtValue` alive
/// through the builder and the resulting session.
pub(crate) fn with_shared_initializers(
    mut builder: ort::session::builder::SessionBuilder,
    shared: &[(String, Arc<DynValue>)],
) -> ort::Result<ort::session::builder::SessionBuilder> {
    for (name, value) in shared {
        builder = builder
            .with_initializer(name, Arc::clone(value))
            .map_err(|error| ort::Error::new(error.message()))?;
        #[cfg(test)]
        SHARED_INITIALIZERS_APPLIED.with(|applied| {
            applied.borrow_mut().push(ort::AsPointer::ptr(value.as_ref()) as usize);
        });
    }
    Ok(builder)
}

#[cfg(test)]
thread_local! {
    /// `OrtValue` pointers of shared initializers handed to `with_shared_initializers` on this
    /// thread, so tests can prove every pooled session received the same values.
    static SHARED_INITIALIZERS_APPLIED: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(all(test, onnx_retrieval))]
pub(crate) fn clear_applied_shared_initializer_ptrs() {
    SHARED_INITIALIZERS_APPLIED.with(|applied| applied.borrow_mut().clear());
}

#[cfg(all(test, onnx_retrieval))]
pub(crate) fn applied_shared_initializer_ptrs() -> Vec<usize> {
    SHARED_INITIALIZERS_APPLIED.with(|applied| applied.borrow().clone())
}

/// Read the model's graph initializers that can be re-created as shared `OrtValue` tensors.
///
/// Returns an empty list when the file cannot be read or decoded; sharing is best-effort and
/// never fails a model load. Unsupported initializer element types, malformed tensors and external
/// data paths outside the model's directory are skipped.
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn load_shared_initializers(model_path: &Path) -> Vec<(String, Arc<DynValue>)> {
    let Ok(bytes) = crate::core::io::open_file_bytes(model_path) else {
        return Vec::new();
    };
    let Some(graph) = model_graph(bytes.as_ref()) else {
        return Vec::new();
    };
    let model_dir = model_path.parent().unwrap_or_else(|| Path::new("."));
    let mut initializers = Vec::new();
    let mut seen = std::collections::HashSet::new();
    parse_graph_initializers(graph, model_dir, &mut initializers, &mut seen);
    tracing::debug!(
        model = %model_path.display(),
        shared = initializers.len(),
        "loaded shared ONNX initializers for session pooling"
    );
    initializers
}

/// Minimal protobuf reader for the handful of `onnx.proto3` fields needed to find graph
/// initializers. Unknown fields are skipped by wire type.
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn is_empty(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn varint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        let mut shift = 0u32;
        loop {
            let byte = *self.bytes.get(self.pos)?;
            self.pos += 1;
            if shift == 63 && byte > 1 {
                return None;
            }
            value |= u64::from(byte & 0x7f).checked_shl(shift)?;
            if byte < 0x80 {
                return Some(value);
            }
            shift = shift.checked_add(7)?;
            if shift >= 64 {
                return None;
            }
        }
    }

    fn tag(&mut self) -> Option<(u32, u32)> {
        let tag = self.varint()?;
        let field = u32::try_from(tag >> 3).ok()?;
        let wire = u32::try_from(tag & 7).ok()?;
        (field != 0).then_some((field, wire))
    }

    fn bytes_field(&mut self) -> Option<&'a [u8]> {
        let len = usize::try_from(self.varint()?).ok()?;
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn advance(&mut self, len: usize) -> Option<()> {
        self.pos = self.pos.checked_add(len)?;
        (self.pos <= self.bytes.len()).then_some(())
    }

    fn skip(&mut self, wire: u32) -> Option<()> {
        match wire {
            0 => {
                self.varint()?;
                Some(())
            }
            1 => self.advance(8),
            2 => {
                self.bytes_field()?;
                Some(())
            }
            5 => self.advance(4),
            _ => None,
        }
    }
}

/// `ModelProto.graph` (field 7).
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn model_graph(bytes: &[u8]) -> Option<&[u8]> {
    let mut reader = Reader::new(bytes);
    while !reader.is_empty() {
        let (field, wire) = reader.tag()?;
        if field == 7 && wire == 2 {
            return reader.bytes_field();
        }
        reader.skip(wire)?;
    }
    None
}

/// Parse `GraphProto.initializer` (field 5) entries from `graph`.
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn parse_graph_initializers(
    graph: &[u8],
    model_dir: &Path,
    initializers: &mut Vec<(String, Arc<DynValue>)>,
    seen: &mut std::collections::HashSet<String>,
) {
    let mut reader = Reader::new(graph);
    while !reader.is_empty() {
        let Some((field, wire)) = reader.tag() else {
            return;
        };
        if field == 5 && wire == 2 {
            let Some(raw) = reader.bytes_field() else {
                return;
            };
            if let Some((name, value)) = parse_initializer(raw, model_dir)
                && seen.insert(name.clone())
            {
                initializers.push((name, Arc::new(value)));
            }
        } else if reader.skip(wire).is_none() {
            return;
        }
    }
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
const DATA_LOCATION_EXTERNAL: i64 = 1;

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
#[derive(Default)]
struct ExternalTensor<'a> {
    location: Option<&'a str>,
    offset: Option<&'a str>,
    length: Option<&'a str>,
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
struct RawTensor<'a> {
    name: Option<&'a str>,
    dims: Vec<i64>,
    data_type: Option<i64>,
    raw_data: Option<&'a [u8]>,
    external: ExternalTensor<'a>,
    data_location: i64,
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn parse_initializer(raw: &[u8], model_dir: &Path) -> Option<(String, DynValue)> {
    let tensor = parse_tensor_fields(raw)?;
    let name = tensor.name?.to_string();
    if name.is_empty() {
        return None;
    }
    let data_type = tensor.data_type?;
    if !supports_initializer_dtype(data_type) {
        return None;
    }
    let (shape, elements) = checked_shape(&tensor.dims)?;
    let data = tensor_bytes(&tensor, model_dir)?;
    let value = build_tensor(data_type, shape, elements, data.as_slice())?;
    Some((name, value))
}

/// Numeric ONNX tensor types this module can rebuild as shared initializers.
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn supports_initializer_dtype(data_type: i64) -> bool {
    matches!(data_type, 1 | 2 | 3 | 4 | 5 | 6 | 7 | 10 | 11 | 12 | 13 | 16)
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn parse_tensor_fields(raw: &[u8]) -> Option<RawTensor<'_>> {
    let mut tensor = RawTensor {
        name: None,
        dims: Vec::new(),
        data_type: None,
        raw_data: None,
        external: ExternalTensor::default(),
        data_location: 0,
    };
    let mut reader = Reader::new(raw);
    while !reader.is_empty() {
        let (field, wire) = reader.tag()?;
        match (field, wire) {
            (1, 0) => tensor.dims.push(i64::try_from(reader.varint()?).ok()?),
            (1, 2) => parse_packed_dims(reader.bytes_field()?, &mut tensor.dims)?,
            (2, 0) => tensor.data_type = Some(i64::try_from(reader.varint()?).ok()?),
            (8, 2) => tensor.name = Some(std::str::from_utf8(reader.bytes_field()?).ok()?),
            (9, 2) => tensor.raw_data = Some(reader.bytes_field()?),
            (13, 2) => parse_external_entry(reader.bytes_field()?, &mut tensor.external)?,
            (14, 0) => tensor.data_location = i64::try_from(reader.varint()?).ok()?,
            _ => reader.skip(wire)?,
        }
    }
    Some(tensor)
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn parse_packed_dims(bytes: &[u8], dims: &mut Vec<i64>) -> Option<()> {
    let mut reader = Reader::new(bytes);
    while !reader.is_empty() {
        dims.push(i64::try_from(reader.varint()?).ok()?);
    }
    Some(())
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn parse_external_entry<'a>(entry: &'a [u8], external: &mut ExternalTensor<'a>) -> Option<()> {
    let mut reader = Reader::new(entry);
    let mut key = None;
    let mut value = None;
    while !reader.is_empty() {
        let (field, wire) = reader.tag()?;
        match (field, wire) {
            (1, 2) => key = Some(std::str::from_utf8(reader.bytes_field()?).ok()?),
            (2, 2) => value = Some(std::str::from_utf8(reader.bytes_field()?).ok()?),
            _ => reader.skip(wire)?,
        }
    }
    if let (Some(key), Some(value)) = (key, value) {
        match key {
            "location" => external.location = Some(value),
            "offset" => external.offset = Some(value),
            "length" => external.length = Some(value),
            _ => {}
        }
    }
    Some(())
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn checked_shape(dims: &[i64]) -> Option<(Vec<usize>, usize)> {
    let mut shape = Vec::with_capacity(dims.len());
    let mut elements = 1usize;
    for &dim in dims {
        let dim = usize::try_from(dim).ok()?;
        elements = elements.checked_mul(dim)?;
        shape.push(dim);
    }
    Some((shape, elements))
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
enum TensorBytes<'a> {
    Borrowed(&'a [u8]),
    External {
        bytes: crate::core::io::FileBytes,
        start: usize,
        len: usize,
    },
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
impl TensorBytes<'_> {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Borrowed(bytes) => bytes,
            Self::External { bytes, start, len } => &bytes[*start..*start + *len],
        }
    }
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn tensor_bytes<'a>(tensor: &RawTensor<'a>, model_dir: &Path) -> Option<TensorBytes<'a>> {
    let use_external = tensor.data_location == DATA_LOCATION_EXTERNAL
        || (tensor.raw_data.is_none() && tensor.external.location.is_some());
    if use_external {
        let (bytes, start, len) = read_external(&tensor.external, model_dir)?;
        return Some(TensorBytes::External { bytes, start, len });
    }
    tensor.raw_data.map(TensorBytes::Borrowed)
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn read_external(
    external: &ExternalTensor<'_>,
    model_dir: &Path,
) -> Option<(crate::core::io::FileBytes, usize, usize)> {
    let location = external.location?;
    let path = external_path(model_dir, location)?;
    let bytes = crate::core::io::open_file_bytes(&path).ok()?;
    let file_len = u64::try_from(bytes.len()).ok()?;
    let offset = external.offset.map_or(Some(0), |value| value.parse::<u64>().ok())?;
    let length = match external.length {
        Some(value) => value.parse::<u64>().ok()?,
        None => file_len.checked_sub(offset)?,
    };
    let end = offset.checked_add(length)?;
    if end > file_len {
        return None;
    }
    let start = usize::try_from(offset).ok()?;
    let len = usize::try_from(length).ok()?;
    (start.checked_add(len)? <= bytes.len()).then_some((bytes, start, len))
}

/// Resolve `location` relative to the model directory, accepting only plain relative path
/// components so a model cannot point initializer reads at an unrelated file.
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn external_path(model_dir: &Path, location: &str) -> Option<PathBuf> {
    let path = Path::new(location);
    if location.is_empty() || path.is_absolute() {
        return None;
    }
    let plain_relative = path
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    plain_relative.then(|| model_dir.join(path))
}

#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn build_tensor(data_type: i64, shape: Vec<usize>, elements: usize, bytes: &[u8]) -> Option<DynValue> {
    match data_type {
        1 => tensor_from_le(shape, elements, bytes, f32::from_le_bytes),
        2 => tensor_from_le(shape, elements, bytes, u8::from_le_bytes),
        3 => tensor_from_le(shape, elements, bytes, i8::from_le_bytes),
        4 => tensor_from_le(shape, elements, bytes, u16::from_le_bytes),
        5 => tensor_from_le(shape, elements, bytes, i16::from_le_bytes),
        6 => tensor_from_le(shape, elements, bytes, i32::from_le_bytes),
        7 => tensor_from_le(shape, elements, bytes, i64::from_le_bytes),
        10 => tensor_from_le(shape, elements, bytes, |bytes: [u8; 2]| {
            half::f16::from_bits(u16::from_le_bytes(bytes))
        }),
        11 => tensor_from_le(shape, elements, bytes, f64::from_le_bytes),
        12 => tensor_from_le(shape, elements, bytes, u32::from_le_bytes),
        13 => tensor_from_le(shape, elements, bytes, u64::from_le_bytes),
        16 => tensor_from_le(shape, elements, bytes, |bytes: [u8; 2]| {
            half::bf16::from_bits(u16::from_le_bytes(bytes))
        }),
        _ => None,
    }
}

/// ONNX little-endian tensor bytes to a typed `Tensor`, checking the exact element count so a
/// malformed model cannot produce a mis-sized shared initializer.
#[cfg(any(onnx_retrieval, feature = "transcription", test))]
fn tensor_from_le<T, const N: usize>(
    shape: Vec<usize>,
    elements: usize,
    bytes: &[u8],
    decode: impl Fn([u8; N]) -> T,
) -> Option<DynValue>
where
    T: PrimitiveTensorElementType + std::fmt::Debug + Clone + 'static,
{
    if bytes.len() != elements.checked_mul(N)? {
        return None;
    }
    let mut data = Vec::with_capacity(elements);
    for chunk in bytes.as_chunks::<N>().0 {
        data.push(decode(*chunk));
    }
    let tensor = Tensor::from_array((shape, data)).ok()?;
    Some(tensor.into_dyn())
}

#[cfg(test)]
pub(crate) mod test_support {
    fn varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }

    fn pb_bytes(field: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        varint((field << 3) | 2, &mut out);
        varint(payload.len() as u64, &mut out);
        out.extend_from_slice(payload);
        out
    }

    fn pb_varint(field: u64, value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        varint(field << 3, &mut out);
        varint(value, &mut out);
        out
    }

    fn value_info(name: &str, width: u64) -> Vec<u8> {
        let dim_n = pb_bytes(1, &pb_bytes(2, b"N"));
        let dim_w = pb_bytes(1, &pb_varint(1, width));
        let shape = [dim_n, dim_w].concat();
        let tensor = [pb_varint(1, 1), pb_bytes(2, &shape)].concat();
        let type_proto = pb_bytes(1, &tensor);
        [pb_bytes(1, name.as_bytes()), pb_bytes(2, &type_proto)].concat()
    }

    fn node(op: &str, inputs: &[&str], output: &str, name: &str) -> Vec<u8> {
        let mut node = Vec::new();
        for input in inputs {
            node.extend(pb_bytes(1, input.as_bytes()));
        }
        node.extend(pb_bytes(2, output.as_bytes()));
        node.extend(pb_bytes(3, name.as_bytes()));
        node.extend(pb_bytes(4, op.as_bytes()));
        node
    }

    fn initializer_model(width: usize, initializer: &[u8]) -> Vec<u8> {
        let graph = [
            pb_bytes(1, &node("Add", &["X", "W"], "Y", "add0")),
            pb_bytes(2, b"tiny-initializer"),
            pb_bytes(5, initializer),
            pb_bytes(11, &value_info("X", width as u64)),
            pb_bytes(12, &value_info("Y", width as u64)),
        ]
        .concat();
        [pb_varint(1, 8), pb_bytes(8, &pb_varint(2, 13)), pb_bytes(7, &graph)].concat()
    }

    /// `Y = X + W` over `[N, width]` floats, with `W` a `[width]` raw-data float initializer.
    pub(crate) fn tiny_initializer_model_bytes(width: usize, value: f32) -> Vec<u8> {
        let width = if width == 0 { 8 } else { width };
        let mut packed_dims = Vec::new();
        varint(width as u64, &mut packed_dims);
        let raw: Vec<u8> = std::iter::repeat_n(value, width).flat_map(f32::to_le_bytes).collect();
        let initializer = [
            pb_bytes(1, &packed_dims),
            pb_varint(2, 1),
            pb_bytes(8, b"W"),
            pb_bytes(9, &raw),
        ]
        .concat();
        initializer_model(width, &initializer)
    }

    /// `Y = X + W` over `[N, 8]` floats, with `W` stored in external data at `location`.
    pub(crate) fn external_initializer_model_bytes(location: &str) -> Vec<u8> {
        let entry = |key: &str, value: &str| [pb_bytes(1, key.as_bytes()), pb_bytes(2, value.as_bytes())].concat();
        let external = [
            pb_bytes(13, &entry("location", location)),
            pb_bytes(13, &entry("offset", "0")),
            pb_bytes(13, &entry("length", &(8 * 4).to_string())),
        ]
        .concat();
        let mut packed_dims = Vec::new();
        varint(8, &mut packed_dims);
        let initializer = [
            pb_bytes(1, &packed_dims),
            pb_varint(2, 1),
            pb_bytes(8, b"W"),
            external,
            pb_varint(14, 1),
        ]
        .concat();
        initializer_model(8, &initializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_initializers_load_raw_and_external_data() {
        let directory = tempfile::tempdir().unwrap();
        let raw_model = directory.path().join("raw.onnx");
        std::fs::write(&raw_model, test_support::tiny_initializer_model_bytes(8, 2.0)).unwrap();
        assert_eq!(load_shared_initializers(&raw_model).len(), 1);

        let external_model = directory.path().join("external.onnx");
        std::fs::write(
            &external_model,
            test_support::external_initializer_model_bytes("weights.data"),
        )
        .unwrap();
        let weights: Vec<u8> = std::iter::repeat_n(2.0_f32, 8).flat_map(f32::to_le_bytes).collect();
        std::fs::write(directory.path().join("weights.data"), weights).unwrap();
        assert_eq!(load_shared_initializers(&external_model).len(), 1);
    }

    #[test]
    fn shared_initializers_skip_external_paths_outside_the_model_directory() {
        let directory = tempfile::tempdir().unwrap();
        let model = directory.path().join("escape.onnx");
        std::fs::write(
            &model,
            test_support::external_initializer_model_bytes("../weights.data"),
        )
        .unwrap();
        assert!(load_shared_initializers(&model).is_empty());
    }
}
