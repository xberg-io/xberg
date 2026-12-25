// Vendored from jhqxxx/aha (Apache-2.0). See repo-root ATTRIBUTIONS.md § jhqxxx/aha.
// Modified by Xberg; changes are listed in repo-root ATTRIBUTIONS.md § jhqxxx/aha (Modifications).

//! The KV cache and the attention kernel of `aha::models::common::modules`, shared by all three
//! vision-language backends. The layers built on them are in [`super::blocks`].

use candle_core::{D, Tensor};

use crate::error::{CandleOcrError, Result};

// ---------------------------------------------------------------------------
// KvCache
// ---------------------------------------------------------------------------

/// Positions by which a [`KvCache`] buffer grows when it runs out of room.
const KV_CACHE_GROW_STEP: usize = 256;

/// Per-layer key/value cache backed by a preallocated buffer that grows in
/// [`KV_CACHE_GROW_STEP`]-position chunks.
///
/// A decode step writes only the new positions into the buffer (`slice_set`) and
/// returns narrowed views over the filled prefix, instead of re-concatenating the
/// whole cache every step. Both tensors have the sequence on axis `dim`.
#[derive(Debug)]
pub struct KvCache {
    dim: usize,
    len: usize,
    buf: Option<(Tensor, Tensor)>,
}

impl KvCache {
    /// Create an empty cache whose sequence axis is `dim`.
    pub fn new(dim: usize) -> Self {
        Self { dim, len: 0, buf: None }
    }

    /// Number of cached positions.
    #[cfg(feature = "glm-ocr")]
    pub fn filled_len(&self) -> usize {
        self.len
    }

    /// Drop the buffered keys and values.
    pub fn clear(&mut self) {
        self.len = 0;
        self.buf = None;
    }

    /// Append `k` / `v` and return views over every cached position, including the new ones.
    ///
    /// # Errors
    ///
    /// Propagates any [`CandleOcrError`] from candle tensor operations.
    pub fn append(&mut self, k: &Tensor, v: &Tensor) -> Result<(Tensor, Tensor)> {
        let dim = self.dim;
        let k = k.contiguous().map_err(CandleOcrError::from)?;
        let v = v.contiguous().map_err(CandleOcrError::from)?;
        let needed = self.len + k.dim(dim).map_err(CandleOcrError::from)?;
        let capacity = match &self.buf {
            Some((cached_k, _)) => cached_k.dim(dim).map_err(CandleOcrError::from)?,
            None => 0,
        };
        if needed > capacity {
            let new_capacity = needed.next_multiple_of(KV_CACHE_GROW_STEP);
            let len = self.len;
            let grow = |old: Option<&Tensor>, like: &Tensor| -> Result<Tensor> {
                let mut pad_shape = like.dims().to_vec();
                pad_shape[dim] = new_capacity - len;
                let pad = Tensor::zeros(pad_shape, like.dtype(), like.device()).map_err(CandleOcrError::from)?;
                match old {
                    Some(old) if len > 0 => {
                        let filled = old.narrow(dim, 0, len).map_err(CandleOcrError::from)?;
                        Tensor::cat(&[&filled, &pad], dim).map_err(CandleOcrError::from)
                    }
                    _ => Ok(pad),
                }
            };
            let grown = (
                grow(self.buf.as_ref().map(|(b, _)| b), &k)?,
                grow(self.buf.as_ref().map(|(_, b)| b), &v)?,
            );
            self.buf = Some(grown);
        }
        let Some((buf_k, buf_v)) = &self.buf else {
            return Err(CandleOcrError::InferenceFailed(
                "KV cache buffer missing after growth".into(),
            ));
        };
        buf_k.slice_set(&k, dim, self.len).map_err(CandleOcrError::from)?;
        buf_v.slice_set(&v, dim, self.len).map_err(CandleOcrError::from)?;
        self.len = needed;
        Ok((
            buf_k.narrow(dim, 0, needed).map_err(CandleOcrError::from)?,
            buf_v.narrow(dim, 0, needed).map_err(CandleOcrError::from)?,
        ))
    }
}

/// Whether `t`, a `(batch, heads, kv_len, head_dim)` tensor, has the layout a [`KvCache`] view
/// has: dense rows of `head_dim` and evenly spaced heads, which a single-stride batched GEMM
/// reads correctly (Candle's CPU `ab_skip`/`gemm` checks and Metal match). The `transpose(1, 2)` layout of the cache-free attention paths, and a
/// head slice that leaves a gap between batches, do not.
fn has_strided_matmul_layout(t: &Tensor) -> Result<bool> {
    let (batch, heads, _, head_dim) = t.dims4().map_err(CandleOcrError::from)?;
    let stride = t.stride();
    let dense_rows = stride[3] == 1 && stride[2] == head_dim;
    // The GPU matmuls read only the head stride for the whole batch.
    let even_heads = batch == 1 || stride[0] == heads * stride[1];
    Ok(dense_rows && even_heads)
}

/// Return `t`, a `(batch, heads, kv_len, head_dim)` K or V tensor, in a layout the
/// device's matmul accepts, copying only when it has to.
///
/// CPU, Metal and CUDA take a [`KvCache`] view as it is when [`has_strided_matmul_layout`]
/// accepts it; the CPU matmul errors on anything else and Metal or CUDA may misread it, so the
/// `transpose(1, 2)` layout of the cache-free attention paths is copied.
fn matmul_operand(t: &Tensor) -> Result<Tensor> {
    if has_strided_matmul_layout(t)? {
        return Ok(t.clone());
    }
    t.contiguous().map_err(CandleOcrError::from)
}

// ---------------------------------------------------------------------------
// eager_attention_forward
// ---------------------------------------------------------------------------

/// Scaled dot-product attention kernel.
///
/// Input shapes:
/// - `query_states`: `(batch, num_heads, seq_len, head_dim)`
/// - `key_states` / `value_states`: `(batch, num_kv_heads, kv_len, head_dim)`
/// - `attention_mask`: additive, `(batch or 1, 1, seq_len, kv_len)`
///
/// Output shape: `(batch, seq_len, num_heads, head_dim)` — note the transpose
/// back so callers can `reshape` to `(batch, seq_len, hidden_size)`.
///
/// When `num_key_value_groups` is `Some(g)` with `g > 1`, the `g` query heads that share a
/// key/value head are folded into the query-length axis, so K and V are used as stored
/// instead of being expanded `g` times.
///
/// # Errors
///
/// Propagates any [`CandleOcrError`] from candle tensor operations, and returns
/// [`CandleOcrError::InferenceFailed`] when grouped attention gets a mask that is not
/// `(batch or 1, 1, seq_len, kv_len)`.
pub fn eager_attention_forward(
    query_states: &Tensor,
    key_states: &Tensor,
    value_states: &Tensor,
    num_key_value_groups: Option<usize>,
    attention_mask: Option<&Tensor>,
    scaling: f64,
) -> Result<Tensor> {
    let n_rep = num_key_value_groups.unwrap_or(1);
    let (b_sz, num_heads, q_len, head_dim) = query_states.dims4().map_err(CandleOcrError::from)?;
    let (_, num_kv_heads, kv_len, _) = key_states.dims4().map_err(CandleOcrError::from)?;
    if num_kv_heads * n_rep != num_heads {
        return Err(CandleOcrError::InferenceFailed(format!(
            "attention heads {num_heads} != kv heads {num_kv_heads} * groups {n_rep}"
        )));
    }

    let key_states = matmul_operand(key_states)?;
    let value_states = matmul_operand(value_states)?;

    let query_states = query_states.contiguous().map_err(CandleOcrError::from)?;
    let query_states = if n_rep > 1 {
        query_states
            .reshape((b_sz, num_kv_heads, n_rep * q_len, head_dim))
            .map_err(CandleOcrError::from)?
    } else {
        query_states
    };

    let attn_weights = query_states
        .matmul(
            &key_states
                .transpose(D::Minus2, D::Minus1)
                .map_err(CandleOcrError::from)?,
        )
        .map_err(CandleOcrError::from)?;
    let attn_weights = (attn_weights * scaling).map_err(CandleOcrError::from)?;
    let attn_weights = match attention_mask {
        None => attn_weights,
        Some(mask) => {
            let mask = mask.to_dtype(attn_weights.dtype()).map_err(CandleOcrError::from)?;
            if n_rep > 1 {
                if mask.rank() != 4 || mask.dim(1).map_err(CandleOcrError::from)? != 1 {
                    return Err(CandleOcrError::InferenceFailed(format!(
                        "grouped attention needs a (batch, 1, seq, kv) mask, got {:?}",
                        mask.dims()
                    )));
                }
                attn_weights
                    .reshape((b_sz, num_kv_heads, n_rep, q_len, kv_len))
                    .map_err(CandleOcrError::from)?
                    .broadcast_add(&mask.unsqueeze(2).map_err(CandleOcrError::from)?)
                    .map_err(CandleOcrError::from)?
                    .reshape((b_sz, num_kv_heads, n_rep * q_len, kv_len))
                    .map_err(CandleOcrError::from)?
            } else {
                attn_weights.broadcast_add(&mask).map_err(CandleOcrError::from)?
            }
        }
    };
    let attn_weights = candle_nn::ops::softmax_last_dim(&attn_weights)
        .map_err(CandleOcrError::from)?
        .contiguous()
        .map_err(CandleOcrError::from)?;
    let attn_output = attn_weights.matmul(&value_states).map_err(CandleOcrError::from)?;
    // (b, n_kv, n_rep * seq_len, dim) -> (b, n_head, seq_len, dim) -> (b, seq_len, n_head, dim)
    attn_output
        .reshape((b_sz, num_heads, q_len, head_dim))
        .map_err(CandleOcrError::from)?
        .transpose(1, 2)
        .map_err(CandleOcrError::from)?
        .contiguous()
        .map_err(CandleOcrError::from)
}

#[cfg(test)]
mod tests {
    use candle_core::{DType, Device};

    use super::*;

    fn ramp(shape: &[usize], seed: f32) -> Tensor {
        let n: usize = shape.iter().product();
        let data: Vec<f32> = (0..n).map(|i| ((i as f32 * 0.37 + seed).sin()) * 0.5).collect();
        Tensor::from_vec(data, shape.to_vec(), &Device::Cpu).unwrap()
    }

    fn max_abs_diff(a: &Tensor, b: &Tensor) -> f32 {
        (a - b)
            .unwrap()
            .abs()
            .unwrap()
            .flatten_all()
            .unwrap()
            .max(0)
            .unwrap()
            .to_scalar::<f32>()
            .unwrap()
    }

    #[test]
    fn should_return_every_cached_position_after_each_append_across_a_buffer_growth() {
        let mut cache = KvCache::new(2);
        let mut ks = Vec::new();
        let mut vs = Vec::new();
        for (step, len) in [100usize, 100, 100, 1, 1].into_iter().enumerate() {
            let k = ramp(&[1, len, 2, 4], step as f32).transpose(1, 2).unwrap();
            let v = ramp(&[1, len, 2, 4], 10.0 + step as f32).transpose(1, 2).unwrap();
            ks.push(k.clone());
            vs.push(v.clone());
            let (got_k, got_v) = cache.append(&k, &v).unwrap();
            let want_k = Tensor::cat(&ks.iter().collect::<Vec<_>>(), 2).unwrap();
            let want_v = Tensor::cat(&vs.iter().collect::<Vec<_>>(), 2).unwrap();
            assert_eq!(got_k.dims(), want_k.dims());
            assert_eq!(max_abs_diff(&got_k, &want_k), 0.0);
            assert_eq!(max_abs_diff(&got_v, &want_v), 0.0);
        }
    }

    #[test]
    fn should_start_empty_after_clear() {
        let mut cache = KvCache::new(2);
        cache
            .append(&ramp(&[1, 2, 5, 4], 0.0), &ramp(&[1, 2, 5, 4], 1.0))
            .unwrap();
        cache.clear();
        let (k, _) = cache
            .append(&ramp(&[1, 2, 3, 4], 2.0), &ramp(&[1, 2, 3, 4], 3.0))
            .unwrap();
        assert_eq!(k.dims(), &[1, 2, 3, 4]);
    }

    #[test]
    fn should_match_expanded_kv_reference_for_grouped_query_attention() {
        let (b, n_kv, n_rep, q_len, kv_len, d) = (2usize, 2usize, 3usize, 4usize, 6usize, 8usize);
        let q = ramp(&[b, n_kv * n_rep, q_len, d], 0.1);
        let k = ramp(&[b, n_kv, kv_len, d], 0.2);
        let v = ramp(&[b, n_kv, kv_len, d], 0.3);
        let mut mask = vec![0f32; q_len * kv_len];
        for i in 0..q_len {
            for j in (kv_len - q_len + i + 1)..kv_len {
                mask[i * kv_len + j] = f32::NEG_INFINITY;
            }
        }
        let mask = Tensor::from_vec(mask, (1, 1, q_len, kv_len), &Device::Cpu).unwrap();
        let scale = 1.0 / (d as f64).sqrt();

        let got = eager_attention_forward(&q, &k, &v, Some(n_rep), Some(&mask), scale).unwrap();

        let expand = |t: &Tensor| {
            t.unsqueeze(2)
                .unwrap()
                .expand((b, n_kv, n_rep, kv_len, d))
                .unwrap()
                .reshape((b, n_kv * n_rep, kv_len, d))
                .unwrap()
        };
        let scores = (q.matmul(&expand(&k).transpose(2, 3).unwrap()).unwrap() * scale).unwrap();
        let scores = scores.broadcast_add(&mask).unwrap();
        let probs = candle_nn::ops::softmax_last_dim(&scores).unwrap();
        let want = probs
            .matmul(&expand(&v))
            .unwrap()
            .transpose(1, 2)
            .unwrap()
            .contiguous()
            .unwrap();

        assert_eq!(got.dims(), want.dims());
        assert!(max_abs_diff(&got, &want) < 1e-5);
        assert_eq!(got.dtype(), DType::F32);
    }

    #[test]
    fn should_reject_a_grouped_mask_without_a_singleton_head_axis() {
        let q = ramp(&[1, 4, 2, 8], 0.0);
        let kv = ramp(&[1, 2, 3, 8], 1.0);
        let mask = Tensor::zeros((2, 3), DType::F32, &Device::Cpu).unwrap();
        assert!(eager_attention_forward(&q, &kv, &kv, Some(2), Some(&mask), 1.0).is_err());
    }

    /// Strided K/V matmul vs the dense path, written for any device so the CPU test here and the
    /// CUDA tests in `cuda` run the same checks.
    mod strided_kv {
        use super::*;

        /// `(batch, kv heads, query groups, query length, cached positions, head dim)`
        pub type Shape = (usize, usize, usize, usize, usize, usize);

        // Single query rows and single cached positions take the `gemv` paths, the rest `gemm`.
        pub const SHAPES: [Shape; 6] = [
            (1, 2, 1, 1, 1, 64),
            (1, 2, 1, 1, 7, 64),
            (1, 2, 8, 1, 300, 64),
            (2, 4, 1, 1, 33, 32),
            (2, 2, 3, 5, 40, 64),
            (1, 1, 1, 70, 520, 128),
        ];

        pub fn on_device(shape: &[usize], seed: f32, dtype: DType, device: &Device) -> Tensor {
            ramp(shape, seed).to_dtype(dtype).unwrap().to_device(device).unwrap()
        }

        /// `softmax(q k^T) v` with K and V handed to the matmuls exactly as given, never copied.
        pub fn attend_raw(
            q: &Tensor,
            k: &Tensor,
            v: &Tensor,
            n_rep: usize,
        ) -> std::result::Result<Vec<f32>, candle_core::Error> {
            let (b, heads, q_len, d) = q.dims4()?;
            let q = q.contiguous()?.reshape((b, heads / n_rep, n_rep * q_len, d))?;
            let scores = (q.matmul(&k.transpose(2, 3)?)? * (1.0 / (d as f64).sqrt()))?;
            let out = candle_nn::ops::softmax_last_dim(&scores)?.matmul(v)?;
            out.to_dtype(DType::F32)?.flatten_all()?.to_vec1::<f32>()
        }

        pub fn dense(t: &Tensor) -> Tensor {
            t.force_contiguous().unwrap()
        }

        pub fn max_diff(a: &[f32], b: &[f32]) -> f32 {
            assert_eq!(a.len(), b.len());
            a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
        }

        /// K/V as a [`KvCache`] hands them out: a narrowed view of a larger buffer.
        pub fn cache_views(shape: Shape, dtype: DType, device: &Device) -> (Tensor, Tensor, Tensor) {
            let (b, n_kv, n_rep, q_len, kv_len, d) = shape;
            let mut cache = KvCache::new(2);
            let k = on_device(&[b, n_kv, kv_len, d], 0.2, dtype, device);
            let v = on_device(&[b, n_kv, kv_len, d], 0.3, dtype, device);
            let (k, v) = cache.append(&k, &v).unwrap();
            let q = on_device(&[b, n_kv * n_rep, q_len, d], 0.1, dtype, device);
            (q, k, v)
        }

        /// K/V as the cache-free attention paths produce them: `transpose(1, 2)` of a projection.
        pub fn transposed(shape: Shape, dtype: DType, device: &Device) -> (Tensor, Tensor, Tensor) {
            let (b, n_kv, n_rep, q_len, kv_len, d) = shape;
            let split = |seed| {
                on_device(&[b, kv_len, n_kv, d], seed, dtype, device)
                    .transpose(1, 2)
                    .unwrap()
            };
            let q = on_device(&[b, n_kv * n_rep, q_len, d], 0.1, dtype, device);
            (q, split(0.2), split(0.3))
        }

        /// Two batches whose heads are not evenly spaced (a head was sliced off the end).
        pub fn gapped(dtype: DType, device: &Device) -> (Tensor, Tensor, Tensor) {
            let (b, n_kv, q_len, kv_len, d) = (2, 2, 3, 5, 32);
            let gap = |seed| {
                on_device(&[b, n_kv + 1, kv_len, d], seed, dtype, device)
                    .narrow(1, 0, n_kv)
                    .unwrap()
            };
            let q = on_device(&[b, n_kv, q_len, d], 0.1, dtype, device);
            (q, gap(0.2), gap(0.3))
        }
    }

    #[test]
    fn should_match_dense_when_the_cpu_matmul_reads_strided_kv_views() {
        use strided_kv::*;
        let device = Device::Cpu;
        for shape in SHAPES {
            let n_rep = shape.2;
            let (q, k, v) = cache_views(shape, DType::F32, &device);
            if shape.0 * shape.1 > 1 {
                assert!(!k.is_contiguous(), "{shape:?}: the cache view must be strided");
            }
            assert!(has_strided_matmul_layout(&k).unwrap(), "{shape:?}");
            // The CPU never copies, and the attention kernel agrees with the dense reference.
            assert_eq!(matmul_operand(&k).unwrap().is_contiguous(), k.is_contiguous());
            let diff = max_diff(
                &attend_raw(&q, &k, &v, n_rep).unwrap(),
                &attend_raw(&q, &dense(&k), &dense(&v), n_rep).unwrap(),
            );
            assert!(diff < 1e-5, "{shape:?}: {diff}");
        }
    }

    #[test]
    fn should_copy_transposed_and_gapped_kv_on_cpu_where_the_matmul_rejects_them() {
        use strided_kv::*;
        let device = Device::Cpu;
        let reference =
            |q: &Tensor, k: &Tensor, v: &Tensor, n_rep: usize| attend_raw(q, &dense(k), &dense(v), n_rep).unwrap();
        let through_kernel = |q: &Tensor, k: &Tensor, v: &Tensor, n_rep: usize, d: usize| {
            let scale = 1.0 / (d as f64).sqrt();
            let out = eager_attention_forward(q, k, v, Some(n_rep), None, scale).unwrap();
            out.transpose(1, 2)
                .unwrap()
                .flatten_all()
                .unwrap()
                .to_vec1::<f32>()
                .unwrap()
        };
        for shape in SHAPES {
            let (q, k, v) = transposed(shape, DType::F32, &device);
            // With one head or one position the transposed view already has dense rows.
            if shape.1 > 1 && shape.4 > 1 {
                assert!(!has_strided_matmul_layout(&k).unwrap(), "{shape:?}");
                // Single-batch shapes may take a gemv path that reads it; batched ones cannot.
                assert!(
                    shape.0 == 1 || attend_raw(&q, &k, &v, shape.2).is_err(),
                    "{shape:?}: the CPU matmul now takes this layout; drop the copy"
                );
            }
            let diff = max_diff(
                &through_kernel(&q, &k, &v, shape.2, shape.5),
                &reference(&q, &k, &v, shape.2),
            );
            assert!(diff < 1e-5, "{shape:?}: {diff}");
        }
        let (q, k, v) = gapped(DType::F32, &device);
        assert!(!has_strided_matmul_layout(&k).unwrap());
        let diff = max_diff(&through_kernel(&q, &k, &v, 1, 32), &reference(&q, &k, &v, 1));
        assert!(diff < 1e-5, "{diff}");
    }

    /// CUDA counterpart of the Metal checks below. These tests drive `Tensor::matmul` with K and
    /// V as stored, so they verify the strided kernel itself. Run on a GPU:
    /// `cargo test -p xberg-candle-ocr --features cuda --lib cuda_strided_kv -- --ignored --nocapture`
    #[cfg(feature = "cuda")]
    mod cuda {
        use super::strided_kv::*;
        use super::*;

        const DTYPES: [DType; 3] = [DType::F32, DType::F16, DType::BF16];

        fn tolerance(dtype: DType) -> f32 {
            if dtype == DType::F32 { 1e-5 } else { 1e-2 }
        }

        #[test]
        #[ignore = "needs a CUDA device"]
        fn cuda_strided_kv_cache_views_match_dense() {
            let device = Device::new_cuda(0).unwrap();
            for shape in SHAPES {
                for dtype in DTYPES {
                    let (q, k, v) = cache_views(shape, dtype, &device);
                    if shape.0 * shape.1 > 1 {
                        assert!(!k.is_contiguous(), "{shape:?}: the cache view must be strided");
                    }
                    assert!(has_strided_matmul_layout(&k).unwrap(), "{shape:?}");
                    let got = attend_raw(&q, &k, &v, shape.2)
                        .unwrap_or_else(|e| panic!("{shape:?} {dtype:?}: strided matmul failed: {e}"));
                    let want = attend_raw(&q, &dense(&k), &dense(&v), shape.2).unwrap();
                    let diff = max_diff(&got, &want);
                    assert!(diff < tolerance(dtype), "{shape:?} {dtype:?}: {diff}");
                }
            }
        }

        /// The layouts [`has_strided_matmul_layout`] rejects must either fail loudly or still be
        /// right, never be silently wrong; the log says which one CUDA does.
        #[test]
        #[ignore = "needs a CUDA device"]
        fn cuda_strided_kv_rejected_layouts_never_misread() {
            let device = Device::new_cuda(0).unwrap();
            for dtype in DTYPES {
                let mut cases: Vec<(String, (Tensor, Tensor, Tensor), usize)> = SHAPES
                    .iter()
                    .map(|&shape| {
                        (
                            format!("transposed {shape:?}"),
                            transposed(shape, dtype, &device),
                            shape.2,
                        )
                    })
                    .collect();
                cases.push(("gapped".to_string(), gapped(dtype, &device), 1));
                for (name, (q, k, v), n_rep) in cases {
                    let want = attend_raw(&q, &dense(&k), &dense(&v), n_rep).unwrap();
                    match attend_raw(&q, &k, &v, n_rep) {
                        Ok(got) => {
                            let diff = max_diff(&got, &want);
                            eprintln!("{name} {dtype:?}: accepted, diff {diff}");
                            assert!(diff < tolerance(dtype), "{name} {dtype:?}: silently wrong, diff {diff}");
                        }
                        Err(e) => eprintln!("{name} {dtype:?}: rejected loudly ({e})"),
                    }
                }
            }
        }

        /// End to end through [`eager_attention_forward`], which reads cache views as stored.
        #[test]
        #[ignore = "needs a CUDA device"]
        fn cuda_strided_kv_eager_attention_matches_dense() {
            let device = Device::new_cuda(0).unwrap();
            for shape in SHAPES {
                let n_rep = shape.2;
                let scale = 1.0 / (shape.5 as f64).sqrt();
                for dtype in DTYPES {
                    for (q, k, v) in [cache_views(shape, dtype, &device), transposed(shape, dtype, &device)] {
                        let run = |k: &Tensor, v: &Tensor| {
                            let out = eager_attention_forward(&q, k, v, Some(n_rep), None, scale).unwrap();
                            out.to_dtype(DType::F32)
                                .unwrap()
                                .flatten_all()
                                .unwrap()
                                .to_vec1::<f32>()
                                .unwrap()
                        };
                        let diff = max_diff(&run(&k, &v), &run(&dense(&k), &dense(&v)));
                        assert!(diff < tolerance(dtype), "{shape:?} {dtype:?}: {diff}");
                    }
                }
            }
        }
    }

    /// Run with `--features metal` on Apple hardware.
    #[cfg(all(feature = "metal", target_os = "macos"))]
    mod metal {
        use super::*;

        /// `(batch, kv heads, query groups, query length, cached positions, head dim)`
        type Shape = (usize, usize, usize, usize, usize, usize);

        // Single query rows and single cached positions take Candle's `gemv` kernel, the rest `gemm`.
        const SHAPES: [Shape; 6] = [
            (1, 2, 1, 1, 1, 64),
            (1, 2, 1, 1, 7, 64),
            (1, 2, 8, 1, 300, 64),
            (2, 4, 1, 1, 33, 32),
            (2, 2, 3, 5, 40, 64),
            (1, 1, 1, 70, 520, 128),
        ];
        const DTYPES: [DType; 3] = [DType::F32, DType::F16, DType::BF16];

        fn on_device(shape: &[usize], seed: f32, dtype: DType, device: &Device) -> Tensor {
            ramp(shape, seed).to_dtype(dtype).unwrap().to_device(device).unwrap()
        }

        fn assert_matches_dense(q: &Tensor, k: &Tensor, v: &Tensor, n_rep: usize, shape: Shape, dtype: DType) {
            let scale = 1.0 / (shape.5 as f64).sqrt();
            let attend = |k: &Tensor, v: &Tensor| {
                eager_attention_forward(q, k, v, Some(n_rep), None, scale)
                    .unwrap()
                    .to_dtype(DType::F32)
                    .unwrap()
                    .to_device(&Device::Cpu)
                    .unwrap()
            };
            let got = attend(k, v);
            let dense = |t: &Tensor| t.force_contiguous().unwrap();
            let want = attend(&dense(k), &dense(v));
            let diff = max_abs_diff(&got, &want);
            assert!(diff < 1e-5, "{shape:?} {dtype:?}: {diff}");
        }

        #[test]
        fn should_pass_kv_cache_views_to_metal_without_a_copy_and_match_dense() {
            let device = Device::new_metal(0).unwrap();
            for shape in SHAPES {
                let (b, n_kv, n_rep, q_len, kv_len, d) = shape;
                for dtype in DTYPES {
                    let mut cache = KvCache::new(2);
                    let k = on_device(&[b, n_kv, kv_len, d], 0.2, dtype, &device);
                    let v = on_device(&[b, n_kv, kv_len, d], 0.3, dtype, &device);
                    let (k, v) = cache.append(&k, &v).unwrap();
                    // With one batch and one head the narrowed view is already dense.
                    if b * n_kv > 1 {
                        assert!(!k.is_contiguous(), "{shape:?}: the cache view must be strided");
                        assert!(!matmul_operand(&k).unwrap().is_contiguous(), "{shape:?}: K was copied");
                        assert!(!matmul_operand(&v).unwrap().is_contiguous(), "{shape:?}: V was copied");
                    }
                    let q = on_device(&[b, n_kv * n_rep, q_len, d], 0.1, dtype, &device);
                    assert_matches_dense(&q, &k, &v, n_rep, shape, dtype);
                }
            }
        }

        #[test]
        fn should_copy_the_cache_free_attention_layout_that_metal_matmul_rejects() {
            let device = Device::new_metal(0).unwrap();
            for shape in SHAPES {
                let (b, n_kv, n_rep, q_len, kv_len, d) = shape;
                for dtype in DTYPES {
                    let split_heads = |seed: f32| {
                        on_device(&[b, kv_len, n_kv, d], seed, dtype, &device)
                            .transpose(1, 2)
                            .unwrap()
                    };
                    let q = on_device(&[b, n_kv * n_rep, q_len, d], 0.1, dtype, &device);
                    assert_matches_dense(&q, &split_heads(0.2), &split_heads(0.3), n_rep, shape, dtype);
                }
            }
        }

        #[test]
        fn should_copy_unevenly_spaced_heads_that_metal_matmul_would_misread() {
            let device = Device::new_metal(0).unwrap();
            let shape = (2, 2, 1, 3, 5, 32);
            let (b, n_kv, n_rep, q_len, kv_len, d) = shape;
            // Dropping the third head leaves a gap between the two batches.
            let gapped = |seed: f32| {
                on_device(&[b, n_kv + 1, kv_len, d], seed, DType::F32, &device)
                    .narrow(1, 0, n_kv)
                    .unwrap()
            };
            let q = on_device(&[b, n_kv * n_rep, q_len, d], 0.1, DType::F32, &device);
            assert_matches_dense(&q, &gapped(0.2), &gapped(0.3), n_rep, shape, DType::F32);
        }
    }
}
