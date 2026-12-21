// Vendored from jhqxxx/aha (Apache-2.0). See repo-root ATTRIBUTIONS.md § jhqxxx/aha.
// Modified by Xberg; changes are listed in repo-root ATTRIBUTIONS.md § jhqxxx/aha (Modifications).

//! Subset of `aha::models::common::modules` covering the attention/MLP primitives
// Phase 4 model impls will consume all symbols here; suppress dead-code until then.
#![allow(dead_code)]
//! used by DeepSeek-OCR (via Qwen2) and PaddleOCR-VL 1.5.
//!
//! Symbols provided:
//!
//! - [`GateUpDownMLP`] — gate/up/down SwiGLU-style MLP (Qwen2, DeepSeek MoE experts)
//! - [`TwoLinearMLP`] — two-linear MLP with activation (vision transformer blocks)
//! - [`NaiveAttention`] — GQA attention with optional RoPE and KV cache
//! - [`QKVCatAttention`] — fused QKV projection attention with optional RoPE and KV cache
//! - [`NaiveAttnTwoLinearMLPBlock`] — pre-norm transformer block (PaddleOCR-VL vision)
//! - [`NaiveAttnGateUpDownMLPBlock`] — pre-norm transformer block with GateUpDown MLP (PaddleOCR-VL text)
//! - [`eager_attention_forward`] — scaled dot-product attention kernel
//! - [`get_conv2d`] — `Conv2d` builder with full config
//! - [`get_conv1d`] — `Conv1d` builder with full config
//! - [`get_layer_norm`] — `LayerNorm` builder
//! - [`quick_gelu`] — `x * sigmoid(1.702 * x)` activation (CLIP/DeepSeek vision)

use candle_core::{D, IndexOp, Tensor};
use candle_nn::{
    Activation, Conv1d, Conv1dConfig, Conv2d, Conv2dConfig, LayerNorm, LayerNormConfig, Linear, Module, RmsNorm,
    VarBuilder, conv1d, conv1d_no_bias, conv2d, conv2d_no_bias, layer_norm, linear_b, ops::sigmoid, rms_norm,
};

use crate::{
    error::{CandleOcrError, Result},
    vendor::aha::rope::{apply_rotary_pos_emb, apply_rotary_pos_emb_roformer},
};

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
        let k = k.contiguous().map_err(CandleOcrError::Candle)?;
        let v = v.contiguous().map_err(CandleOcrError::Candle)?;
        let needed = self.len + k.dim(dim).map_err(CandleOcrError::Candle)?;
        let capacity = match &self.buf {
            Some((cached_k, _)) => cached_k.dim(dim).map_err(CandleOcrError::Candle)?,
            None => 0,
        };
        if needed > capacity {
            let new_capacity = needed.next_multiple_of(KV_CACHE_GROW_STEP);
            let len = self.len;
            let grow = |old: Option<&Tensor>, like: &Tensor| -> Result<Tensor> {
                let mut pad_shape = like.dims().to_vec();
                pad_shape[dim] = new_capacity - len;
                let pad = Tensor::zeros(pad_shape, like.dtype(), like.device()).map_err(CandleOcrError::Candle)?;
                match old {
                    Some(old) if len > 0 => {
                        let filled = old.narrow(dim, 0, len).map_err(CandleOcrError::Candle)?;
                        Tensor::cat(&[&filled, &pad], dim).map_err(CandleOcrError::Candle)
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
        buf_k.slice_set(&k, dim, self.len).map_err(CandleOcrError::Candle)?;
        buf_v.slice_set(&v, dim, self.len).map_err(CandleOcrError::Candle)?;
        self.len = needed;
        Ok((
            buf_k.narrow(dim, 0, needed).map_err(CandleOcrError::Candle)?,
            buf_v.narrow(dim, 0, needed).map_err(CandleOcrError::Candle)?,
        ))
    }
}

// ---------------------------------------------------------------------------
// GateUpDownMLP
// ---------------------------------------------------------------------------

/// SwiGLU / SiLU-gated MLP used in Qwen2, DeepSeek decoder layers.
///
/// Forward: `down_proj(act_fn(gate_proj(x)) * up_proj(x))`
#[derive(Debug, Clone)]
pub struct GateUpDownMLP {
    gate_proj: Linear,
    up_proj: Linear,
    down_proj: Linear,
    act_fn: Activation,
}

impl GateUpDownMLP {
    /// Construct a [`GateUpDownMLP`].
    ///
    /// Projection names default to `gate_proj`, `up_proj`, `down_proj` when
    /// `None` is passed.
    ///
    /// # Errors
    ///
    /// Returns [`CandleOcrError`] if any weight tensor cannot be loaded.
    pub fn new(
        vb: VarBuilder,
        hidden_size: usize,
        intermediate_size: usize,
        act_fn: Activation,
        bias: bool,
        gate_pp_name: Option<&str>,
        up_pp_name: Option<&str>,
        down_pp_name: Option<&str>,
    ) -> Result<Self> {
        let gate_pp = gate_pp_name.unwrap_or("gate_proj");
        let up_pp = up_pp_name.unwrap_or("up_proj");
        let down_pp = down_pp_name.unwrap_or("down_proj");
        let gate_proj =
            linear_b(hidden_size, intermediate_size, bias, vb.pp(gate_pp)).map_err(CandleOcrError::Candle)?;
        let up_proj = linear_b(hidden_size, intermediate_size, bias, vb.pp(up_pp)).map_err(CandleOcrError::Candle)?;
        let down_proj =
            linear_b(intermediate_size, hidden_size, bias, vb.pp(down_pp)).map_err(CandleOcrError::Candle)?;
        Ok(Self {
            gate_proj,
            up_proj,
            down_proj,
            act_fn,
        })
    }
}

impl Module for GateUpDownMLP {
    fn forward(&self, xs: &Tensor) -> candle_core::Result<Tensor> {
        let lhs = xs.apply(&self.gate_proj)?.apply(&self.act_fn)?;
        let rhs = xs.apply(&self.up_proj)?;
        (lhs * rhs)?.apply(&self.down_proj)
    }
}

// ---------------------------------------------------------------------------
// TwoLinearMLP
// ---------------------------------------------------------------------------

/// Two-layer MLP with a single activation in between.
///
/// Used inside `NaiveAttnTwoLinearMLPBlock` vision-encoder blocks
/// (PaddleOCR-VL SigLIP encoder, DeepSeek ViT).
#[derive(Debug)]
pub struct TwoLinearMLP {
    linear1: Linear,
    linear2: Linear,
    act: Activation,
}

impl TwoLinearMLP {
    /// Construct a [`TwoLinearMLP`].
    ///
    /// # Errors
    ///
    /// Returns [`CandleOcrError`] if weight loading fails.
    pub fn new(
        vb: VarBuilder,
        in_dim: usize,
        middle_dim: usize,
        out_dim: usize,
        act: Activation,
        bias: bool,
        linear1_pp_name: &str,
        linear2_pp_name: &str,
    ) -> Result<Self> {
        let linear1 = linear_b(in_dim, middle_dim, bias, vb.pp(linear1_pp_name)).map_err(CandleOcrError::Candle)?;
        let linear2 = linear_b(middle_dim, out_dim, bias, vb.pp(linear2_pp_name)).map_err(CandleOcrError::Candle)?;
        Ok(Self { linear1, linear2, act })
    }

    /// Run the two-linear forward pass.
    ///
    /// # Errors
    ///
    /// Propagates [`CandleOcrError`] from any candle operation.
    pub fn forward(&self, xs: &Tensor) -> Result<Tensor> {
        xs.apply(&self.linear1)
            .map_err(CandleOcrError::Candle)?
            .apply(&self.act)
            .map_err(CandleOcrError::Candle)?
            .apply(&self.linear2)
            .map_err(CandleOcrError::Candle)
    }
}

// ---------------------------------------------------------------------------
// NaiveAttention
// ---------------------------------------------------------------------------

/// Multi-head / grouped-query attention with optional RoPE and incremental KV cache.
///
/// Used by DeepSeek-OCR decoder and DeepSeek `Qwen2Decoder2Encoder`.
#[derive(Debug)]
pub struct NaiveAttention {
    q_proj: Linear,
    k_proj: Linear,
    v_proj: Linear,
    o_proj: Linear,
    num_heads: usize,
    num_kv_heads: usize,
    num_kv_groups: usize,
    head_dim: usize,
    middle_size: usize,
    kv_cache: KvCache,
}

impl NaiveAttention {
    /// Build a [`NaiveAttention`] layer.
    ///
    /// Projection names default to `q_proj`, `k_proj`, `v_proj`, `o_proj`.
    ///
    /// # Errors
    ///
    /// Returns [`CandleOcrError`] when a weight tensor cannot be loaded.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        vb: VarBuilder,
        hidden_size: usize,
        num_attention_heads: usize,
        num_key_value_heads: usize,
        head_dim: Option<usize>,
        bias: bool,
        q_proj_pp_name: Option<&str>,
        k_proj_pp_name: Option<&str>,
        v_proj_pp_name: Option<&str>,
        o_proj_pp_name: Option<&str>,
    ) -> Result<Self> {
        let num_kv_groups = num_attention_heads / num_key_value_heads;
        let head_dim = head_dim.unwrap_or(hidden_size / num_attention_heads);
        let q_name = q_proj_pp_name.unwrap_or("q_proj");
        let k_name = k_proj_pp_name.unwrap_or("k_proj");
        let v_name = v_proj_pp_name.unwrap_or("v_proj");
        let o_name = o_proj_pp_name.unwrap_or("o_proj");
        let q_proj = linear_b(hidden_size, num_attention_heads * head_dim, bias, vb.pp(q_name))
            .map_err(CandleOcrError::Candle)?;
        let k_proj = linear_b(hidden_size, num_key_value_heads * head_dim, bias, vb.pp(k_name))
            .map_err(CandleOcrError::Candle)?;
        let v_proj = linear_b(hidden_size, num_key_value_heads * head_dim, bias, vb.pp(v_name))
            .map_err(CandleOcrError::Candle)?;
        let o_proj = linear_b(num_attention_heads * head_dim, hidden_size, bias, vb.pp(o_name))
            .map_err(CandleOcrError::Candle)?;
        Ok(Self {
            q_proj,
            k_proj,
            v_proj,
            o_proj,
            num_heads: num_attention_heads,
            num_kv_heads: num_key_value_heads,
            num_kv_groups,
            head_dim,
            middle_size: num_attention_heads * head_dim,
            kv_cache: KvCache::new(2),
        })
    }

    /// Stateless forward pass (no KV cache).
    ///
    /// # Errors
    ///
    /// Propagates [`CandleOcrError`] from projection, reshape, or attention ops.
    pub fn forward(
        &self,
        xs: &Tensor,
        cos: Option<&Tensor>,
        sin: Option<&Tensor>,
        attention_mask: Option<&Tensor>,
        tof32: bool,
    ) -> Result<Tensor> {
        let (b_sz, q_len, _) = xs.dims3().map_err(CandleOcrError::Candle)?;
        let query_states = self.q_proj.forward(xs).map_err(CandleOcrError::Candle)?;
        let key_states = self.k_proj.forward(xs).map_err(CandleOcrError::Candle)?;
        let value_states = self.v_proj.forward(xs).map_err(CandleOcrError::Candle)?;
        let query_states = query_states
            .reshape((b_sz, q_len, self.num_heads, self.head_dim))
            .map_err(CandleOcrError::Candle)?
            .transpose(1, 2)
            .map_err(CandleOcrError::Candle)?;
        let key_states = key_states
            .reshape((b_sz, q_len, self.num_kv_heads, self.head_dim))
            .map_err(CandleOcrError::Candle)?
            .transpose(1, 2)
            .map_err(CandleOcrError::Candle)?;
        let value_states = value_states
            .reshape((b_sz, q_len, self.num_kv_heads, self.head_dim))
            .map_err(CandleOcrError::Candle)?
            .transpose(1, 2)
            .map_err(CandleOcrError::Candle)?;
        let (query_states, key_states) = if let (Some(cos), Some(sin)) = (cos, sin) {
            apply_rotary_pos_emb(&query_states, &key_states, cos, sin, tof32)?
        } else {
            (query_states, key_states)
        };
        let scale = 1f64 / f64::sqrt(self.head_dim as f64);
        let attn_output = eager_attention_forward(
            &query_states,
            &key_states,
            &value_states,
            Some(self.num_kv_groups),
            attention_mask,
            scale,
        )?;
        let attn_output = attn_output
            .reshape((b_sz, q_len, self.middle_size))
            .map_err(CandleOcrError::Candle)?;
        attn_output.apply(&self.o_proj).map_err(CandleOcrError::Candle)
    }

    /// Stateful forward pass — appends to the internal KV cache.
    ///
    /// # Errors
    ///
    /// Propagates [`CandleOcrError`] from projection or attention ops.
    pub fn forward_with_cache(
        &mut self,
        xs: &Tensor,
        cos: Option<&Tensor>,
        sin: Option<&Tensor>,
        attention_mask: Option<&Tensor>,
        tof32: bool,
    ) -> Result<Tensor> {
        let (b_sz, q_len, _) = xs.dims3().map_err(CandleOcrError::Candle)?;
        let query_states = self.q_proj.forward(xs).map_err(CandleOcrError::Candle)?;
        let key_states = self.k_proj.forward(xs).map_err(CandleOcrError::Candle)?;
        let value_states = self.v_proj.forward(xs).map_err(CandleOcrError::Candle)?;
        let query_states = query_states
            .reshape((b_sz, q_len, self.num_heads, self.head_dim))
            .map_err(CandleOcrError::Candle)?
            .transpose(1, 2)
            .map_err(CandleOcrError::Candle)?;
        let key_states = key_states
            .reshape((b_sz, q_len, self.num_kv_heads, self.head_dim))
            .map_err(CandleOcrError::Candle)?
            .transpose(1, 2)
            .map_err(CandleOcrError::Candle)?;
        let value_states = value_states
            .reshape((b_sz, q_len, self.num_kv_heads, self.head_dim))
            .map_err(CandleOcrError::Candle)?
            .transpose(1, 2)
            .map_err(CandleOcrError::Candle)?;
        let (query_states, key_states) = if let (Some(cos), Some(sin)) = (cos, sin) {
            apply_rotary_pos_emb(&query_states, &key_states, cos, sin, tof32)?
        } else {
            (query_states, key_states)
        };
        let (key_states, value_states) = self.kv_cache.append(&key_states, &value_states)?;
        let scale = 1f64 / f64::sqrt(self.head_dim as f64);
        let attn_output = eager_attention_forward(
            &query_states,
            &key_states,
            &value_states,
            Some(self.num_kv_groups),
            attention_mask,
            scale,
        )?;
        let attn_output = attn_output
            .reshape((b_sz, q_len, self.middle_size))
            .map_err(CandleOcrError::Candle)?;
        attn_output.apply(&self.o_proj).map_err(CandleOcrError::Candle)
    }

    /// Clear the accumulated KV cache.
    pub fn clear_kv_cache(&mut self) {
        self.kv_cache.clear();
    }
}

// ---------------------------------------------------------------------------
// QKVCatAttention
// ---------------------------------------------------------------------------

/// Fused QKV-projection attention used in DeepSeek-OCR's CLIP-style vision tower.
///
/// A single `qkv_proj` linear maps hidden → 3 * num_heads * head_dim,
/// then splits into Q, K, V.
#[derive(Debug)]
pub struct QKVCatAttention {
    qkv_proj: Linear,
    o_proj: Linear,
    num_heads: usize,
    scaling: f64,
    kv_cache: KvCache,
}

impl QKVCatAttention {
    /// Build a [`QKVCatAttention`] layer.
    ///
    /// Projection names default to `qkv_proj` and `out_proj`.
    ///
    /// # Errors
    ///
    /// Returns [`CandleOcrError`] when a weight tensor cannot be loaded.
    pub fn new(
        vb: VarBuilder,
        hidden_size: usize,
        num_attention_heads: usize,
        head_dim: Option<usize>,
        bias: bool,
        qkv_proj_pp_name: Option<&str>,
        o_proj_pp_name: Option<&str>,
    ) -> Result<Self> {
        let head_dim = head_dim.unwrap_or(hidden_size / num_attention_heads);
        let qkv_name = qkv_proj_pp_name.unwrap_or("qkv_proj");
        let o_name = o_proj_pp_name.unwrap_or("out_proj");
        let qkv_proj = linear_b(hidden_size, 3 * num_attention_heads * head_dim, bias, vb.pp(qkv_name))
            .map_err(CandleOcrError::Candle)?;
        let o_proj = linear_b(num_attention_heads * head_dim, hidden_size, bias, vb.pp(o_name))
            .map_err(CandleOcrError::Candle)?;
        let scaling = 1f64 / f64::sqrt(head_dim as f64);
        Ok(Self {
            qkv_proj,
            o_proj,
            num_heads: num_attention_heads,
            scaling,
            kv_cache: KvCache::new(2),
        })
    }

    /// Stateless forward pass.
    ///
    /// `use_roformer` selects between standard RoPE and RoFormer-style RoPE.
    ///
    /// # Errors
    ///
    /// Propagates [`CandleOcrError`] from projection or attention ops.
    pub fn forward(
        &self,
        xs: &Tensor,
        cos: Option<&Tensor>,
        sin: Option<&Tensor>,
        attention_mask: Option<&Tensor>,
        tof32: bool,
        use_roformer: bool,
    ) -> Result<Tensor> {
        let (b, q_len, _) = xs.dims3().map_err(CandleOcrError::Candle)?;
        // Fuse QKV: (3, B, n_head, seq_len, head_dim)
        let qkv = self
            .qkv_proj
            .forward(xs)
            .map_err(CandleOcrError::Candle)?
            .reshape((b, q_len, 3, self.num_heads, ()))
            .map_err(CandleOcrError::Candle)?
            .permute((2, 0, 3, 1, 4))
            .map_err(CandleOcrError::Candle)?
            .contiguous()
            .map_err(CandleOcrError::Candle)?;
        let query_states = qkv
            .i(0)
            .map_err(CandleOcrError::Candle)?
            .contiguous()
            .map_err(CandleOcrError::Candle)?;
        let key_states = qkv
            .i(1)
            .map_err(CandleOcrError::Candle)?
            .contiguous()
            .map_err(CandleOcrError::Candle)?;
        let value_states = qkv
            .i(2)
            .map_err(CandleOcrError::Candle)?
            .contiguous()
            .map_err(CandleOcrError::Candle)?;
        let (query_states, key_states) = if let (Some(cos), Some(sin)) = (cos, sin) {
            if use_roformer {
                apply_rotary_pos_emb_roformer(&query_states, &key_states, cos, sin)?
            } else {
                apply_rotary_pos_emb(&query_states, &key_states, cos, sin, tof32)?
            }
        } else {
            (query_states, key_states)
        };
        let attn_output = eager_attention_forward(
            &query_states,
            &key_states,
            &value_states,
            None,
            attention_mask,
            self.scaling,
        )?;
        let attn_output = attn_output.reshape((b, q_len, ())).map_err(CandleOcrError::Candle)?;
        attn_output.apply(&self.o_proj).map_err(CandleOcrError::Candle)
    }

    /// Stateful forward pass — appends to the internal KV cache.
    ///
    /// # Errors
    ///
    /// Propagates [`CandleOcrError`] from projection or attention ops.
    pub fn forward_with_cache(
        &mut self,
        xs: &Tensor,
        cos: &Tensor,
        sin: &Tensor,
        attention_mask: Option<&Tensor>,
        tof32: bool,
        use_roformer: bool,
    ) -> Result<Tensor> {
        let (b, q_len, _) = xs.dims3().map_err(CandleOcrError::Candle)?;
        let qkv = self
            .qkv_proj
            .forward(xs)
            .map_err(CandleOcrError::Candle)?
            .reshape((b, q_len, 3, self.num_heads, ()))
            .map_err(CandleOcrError::Candle)?
            .permute((2, 0, 3, 1, 4))
            .map_err(CandleOcrError::Candle)?
            .contiguous()
            .map_err(CandleOcrError::Candle)?;
        let query_states = qkv
            .i(0)
            .map_err(CandleOcrError::Candle)?
            .contiguous()
            .map_err(CandleOcrError::Candle)?;
        let key_states = qkv
            .i(1)
            .map_err(CandleOcrError::Candle)?
            .contiguous()
            .map_err(CandleOcrError::Candle)?;
        let value_states = qkv
            .i(2)
            .map_err(CandleOcrError::Candle)?
            .contiguous()
            .map_err(CandleOcrError::Candle)?;
        let (query_states, key_states) = if use_roformer {
            apply_rotary_pos_emb_roformer(&query_states, &key_states, cos, sin)?
        } else {
            apply_rotary_pos_emb(&query_states, &key_states, cos, sin, tof32)?
        };
        let (key_states, value_states) = self.kv_cache.append(&key_states, &value_states)?;
        let attn_output = eager_attention_forward(
            &query_states,
            &key_states,
            &value_states,
            None,
            attention_mask,
            self.scaling,
        )?;
        let attn_output = attn_output.reshape((b, q_len, ())).map_err(CandleOcrError::Candle)?;
        attn_output.apply(&self.o_proj).map_err(CandleOcrError::Candle)
    }

    /// Clear the accumulated KV cache.
    pub fn clear_kv_cache(&mut self) {
        self.kv_cache.clear();
    }
}

// ---------------------------------------------------------------------------
// NaiveAttnTwoLinearMLPBlock
// ---------------------------------------------------------------------------

/// Pre-norm transformer block combining [`NaiveAttention`] with [`TwoLinearMLP`].
///
/// Used by the PaddleOCR-VL SigLIP encoder.
pub struct NaiveAttnTwoLinearMLPBlock {
    self_attn: NaiveAttention,
    mlp: TwoLinearMLP,
    input_layernorm: LayerNorm,
    post_attention_layernorm: LayerNorm,
}

impl NaiveAttnTwoLinearMLPBlock {
    /// Build a [`NaiveAttnTwoLinearMLPBlock`].
    ///
    /// # Errors
    ///
    /// Returns [`CandleOcrError`] when any sub-module weight fails to load.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        vb: VarBuilder,
        hidden_size: usize,
        num_attention_heads: usize,
        num_key_value_heads: Option<usize>,
        head_dim: Option<usize>,
        attn_bias: bool,
        attn_pp_name: &str,
        o_proj_pp_name: Option<&str>,
        intermediate_size: usize,
        hidden_act: Activation,
        mlp_bias: bool,
        mlp_pp_name: &str,
        linear1_pp_name: &str,
        linear2_pp_name: &str,
        norm_eps: f64,
        input_norm_pp_name: &str,
        post_norm_pp_name: &str,
    ) -> Result<Self> {
        let num_kv_heads = num_key_value_heads.unwrap_or(num_attention_heads);
        let self_attn = NaiveAttention::new(
            vb.pp(attn_pp_name),
            hidden_size,
            num_attention_heads,
            num_kv_heads,
            head_dim,
            attn_bias,
            None,
            None,
            None,
            o_proj_pp_name,
        )?;
        let mlp = TwoLinearMLP::new(
            vb.pp(mlp_pp_name),
            hidden_size,
            intermediate_size,
            hidden_size,
            hidden_act,
            mlp_bias,
            linear1_pp_name,
            linear2_pp_name,
        )?;
        let input_layernorm = get_layer_norm(vb.pp(input_norm_pp_name), norm_eps, hidden_size, true)?;
        let post_attention_layernorm = get_layer_norm(vb.pp(post_norm_pp_name), norm_eps, hidden_size, true)?;
        Ok(Self {
            self_attn,
            mlp,
            input_layernorm,
            post_attention_layernorm,
        })
    }

    /// Run pre-norm attention + pre-norm MLP with residuals.
    ///
    /// # Errors
    ///
    /// Propagates [`CandleOcrError`] from any sub-module.
    pub fn forward(
        &self,
        xs: &Tensor,
        cos: Option<&Tensor>,
        sin: Option<&Tensor>,
        attention_mask: Option<&Tensor>,
        tof32: bool,
    ) -> Result<Tensor> {
        let residual = xs.clone();
        let xs = self.input_layernorm.forward(xs).map_err(CandleOcrError::Candle)?;
        let xs = self.self_attn.forward(&xs, cos, sin, attention_mask, tof32)?;
        let residual = residual.add(&xs).map_err(CandleOcrError::Candle)?;
        let xs = self
            .post_attention_layernorm
            .forward(&residual)
            .map_err(CandleOcrError::Candle)?;
        let xs = self.mlp.forward(&xs)?;
        residual.add(&xs).map_err(CandleOcrError::Candle)
    }
}

// ---------------------------------------------------------------------------
// NaiveAttnGateUpDownMLPBlock
// ---------------------------------------------------------------------------

/// Pre-norm transformer block combining [`NaiveAttention`] with [`GateUpDownMLP`]
/// and RmsNorm.
///
/// Used by PaddleOCR-VL's text decoder (`Ernie4_5Model` layers).
pub struct NaiveAttnGateUpDownMLPBlock {
    self_attn: NaiveAttention,
    mlp: GateUpDownMLP,
    input_layernorm: RmsNorm,
    post_attention_layernorm: RmsNorm,
}

impl NaiveAttnGateUpDownMLPBlock {
    /// Build a [`NaiveAttnGateUpDownMLPBlock`].
    ///
    /// # Errors
    ///
    /// Returns [`CandleOcrError`] when any sub-module weight fails to load.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        vb: VarBuilder,
        hidden_size: usize,
        num_attention_heads: usize,
        num_key_value_heads: Option<usize>,
        head_dim: Option<usize>,
        attn_bias: bool,
        attn_pp_name: &str,
        o_proj_pp_name: Option<&str>,
        intermediate_size: usize,
        hidden_act: Activation,
        mlp_bias: bool,
        mlp_pp_name: &str,
        norm_eps: f64,
        input_norm_pp_name: &str,
        post_norm_pp_name: &str,
    ) -> Result<Self> {
        let num_kv_heads = num_key_value_heads.unwrap_or(num_attention_heads);
        let self_attn = NaiveAttention::new(
            vb.pp(attn_pp_name),
            hidden_size,
            num_attention_heads,
            num_kv_heads,
            head_dim,
            attn_bias,
            None,
            None,
            None,
            o_proj_pp_name,
        )?;
        let mlp = GateUpDownMLP::new(
            vb.pp(mlp_pp_name),
            hidden_size,
            intermediate_size,
            hidden_act,
            mlp_bias,
            None,
            None,
            None,
        )?;
        let input_layernorm =
            rms_norm(hidden_size, norm_eps, vb.pp(input_norm_pp_name)).map_err(CandleOcrError::Candle)?;
        let post_attention_layernorm =
            rms_norm(hidden_size, norm_eps, vb.pp(post_norm_pp_name)).map_err(CandleOcrError::Candle)?;
        Ok(Self {
            self_attn,
            mlp,
            input_layernorm,
            post_attention_layernorm,
        })
    }

    /// Run pre-norm attention + pre-norm MLP with residuals.
    ///
    /// Requires pre-computed `cos`/`sin` RoPE tensors.
    ///
    /// # Errors
    ///
    /// Propagates [`CandleOcrError`] from any sub-module.
    pub fn forward(
        &mut self,
        xs: &Tensor,
        cos: &Tensor,
        sin: &Tensor,
        attention_mask: Option<&Tensor>,
    ) -> Result<Tensor> {
        let residual = xs.clone();
        let xs = self.input_layernorm.forward(xs).map_err(CandleOcrError::Candle)?;
        let xs = self
            .self_attn
            .forward_with_cache(&xs, Some(cos), Some(sin), attention_mask, false)?;
        let residual = residual.add(&xs).map_err(CandleOcrError::Candle)?;
        let xs = self
            .post_attention_layernorm
            .forward(&residual)
            .map_err(CandleOcrError::Candle)?;
        let xs = self.mlp.forward(&xs).map_err(CandleOcrError::Candle)?;
        residual.add(&xs).map_err(CandleOcrError::Candle)
    }

    /// Clear the accumulated KV cache in the self-attention layer.
    pub fn clear_kv_cache(&mut self) {
        self.self_attn.clear_kv_cache();
    }
}

/// Whether CUDA K/V operands may skip the dense copy.
///
/// Reading Candle 0.11's `cuda_backend::gemm_config` says CUDA accepts exactly the layouts
/// [`has_strided_matmul_layout`] describes: it passes cuBLAS a leading dimension of `head_dim`
/// (no row padding) and one batch stride derived from `stride[1]`, and returns
/// `MatMulNonContiguous` otherwise (an error, unlike Metal's silent misread). Nothing has run
/// on a CUDA device yet, so this stays `false` until the `cuda_strided_kv_*` tests in this
/// file's `tests::cuda` module (`ci-gpu.yaml`, job `candle-ops-gpu-tests`) pass on hardware.
/// Flip it to `true` then, and delete the copy for good.
const CUDA_STRIDED_KV_VERIFIED: bool = false;

/// Whether `t`, a `(batch, heads, kv_len, head_dim)` tensor, has the layout a [`KvCache`] view
/// has: dense rows of `head_dim` and evenly spaced heads, which a single-stride batched GEMM
/// reads correctly (Candle's CPU `ab_skip`/`gemm` checks and Metal match). The `transpose(1, 2)` layout of the cache-free attention paths, and a
/// head slice that leaves a gap between batches, do not.
fn has_strided_matmul_layout(t: &Tensor) -> Result<bool> {
    let (batch, heads, _, head_dim) = t.dims4().map_err(CandleOcrError::Candle)?;
    let stride = t.stride();
    let dense_rows = stride[3] == 1 && stride[2] == head_dim;
    // The GPU matmuls read only the head stride for the whole batch.
    let even_heads = batch == 1 || stride[0] == heads * stride[1];
    Ok(dense_rows && even_heads)
}

/// Return `t`, a `(batch, heads, kv_len, head_dim)` K or V tensor, in a layout the
/// device's matmul accepts, copying only when it has to.
///
/// CPU and Metal take a [`KvCache`] view as it is (see [`has_strided_matmul_layout`]); the CPU
/// matmul errors on anything else and the Metal one misreads it, so the `transpose(1, 2)` layout
/// of the cache-free attention paths is copied. CUDA is unverified (see
/// [`CUDA_STRIDED_KV_VERIFIED`]), so it always gets a dense tensor.
fn matmul_operand(t: &Tensor) -> Result<Tensor> {
    let device = t.device();
    let strided_ok = (device.is_cpu() || device.is_metal() || (device.is_cuda() && CUDA_STRIDED_KV_VERIFIED))
        && has_strided_matmul_layout(t)?;
    if strided_ok {
        return Ok(t.clone());
    }
    t.contiguous().map_err(CandleOcrError::Candle)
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
    let (b_sz, num_heads, q_len, head_dim) = query_states.dims4().map_err(CandleOcrError::Candle)?;
    let (_, num_kv_heads, kv_len, _) = key_states.dims4().map_err(CandleOcrError::Candle)?;
    if num_kv_heads * n_rep != num_heads {
        return Err(CandleOcrError::InferenceFailed(format!(
            "attention heads {num_heads} != kv heads {num_kv_heads} * groups {n_rep}"
        )));
    }

    let key_states = matmul_operand(key_states)?;
    let value_states = matmul_operand(value_states)?;

    let query_states = query_states.contiguous().map_err(CandleOcrError::Candle)?;
    let query_states = if n_rep > 1 {
        query_states
            .reshape((b_sz, num_kv_heads, n_rep * q_len, head_dim))
            .map_err(CandleOcrError::Candle)?
    } else {
        query_states
    };

    let attn_weights = query_states
        .matmul(
            &key_states
                .transpose(D::Minus2, D::Minus1)
                .map_err(CandleOcrError::Candle)?,
        )
        .map_err(CandleOcrError::Candle)?;
    let attn_weights = (attn_weights * scaling).map_err(CandleOcrError::Candle)?;
    let attn_weights = match attention_mask {
        None => attn_weights,
        Some(mask) => {
            let mask = mask.to_dtype(attn_weights.dtype()).map_err(CandleOcrError::Candle)?;
            if n_rep > 1 {
                if mask.rank() != 4 || mask.dim(1).map_err(CandleOcrError::Candle)? != 1 {
                    return Err(CandleOcrError::InferenceFailed(format!(
                        "grouped attention needs a (batch, 1, seq, kv) mask, got {:?}",
                        mask.dims()
                    )));
                }
                attn_weights
                    .reshape((b_sz, num_kv_heads, n_rep, q_len, kv_len))
                    .map_err(CandleOcrError::Candle)?
                    .broadcast_add(&mask.unsqueeze(2).map_err(CandleOcrError::Candle)?)
                    .map_err(CandleOcrError::Candle)?
                    .reshape((b_sz, num_kv_heads, n_rep * q_len, kv_len))
                    .map_err(CandleOcrError::Candle)?
            } else {
                attn_weights.broadcast_add(&mask).map_err(CandleOcrError::Candle)?
            }
        }
    };
    let attn_weights = candle_nn::ops::softmax_last_dim(&attn_weights)
        .map_err(CandleOcrError::Candle)?
        .contiguous()
        .map_err(CandleOcrError::Candle)?;
    let attn_output = attn_weights.matmul(&value_states).map_err(CandleOcrError::Candle)?;
    // (b, n_kv, n_rep * seq_len, dim) -> (b, n_head, seq_len, dim) -> (b, seq_len, n_head, dim)
    attn_output
        .reshape((b_sz, num_heads, q_len, head_dim))
        .map_err(CandleOcrError::Candle)?
        .transpose(1, 2)
        .map_err(CandleOcrError::Candle)?
        .contiguous()
        .map_err(CandleOcrError::Candle)
}

// ---------------------------------------------------------------------------
// Utility builders
// ---------------------------------------------------------------------------

/// Build a [`Conv2d`] layer from explicit configuration parameters.
///
/// Passes `bias = true` through `conv2d`; `bias = false` through `conv2d_no_bias`.
///
/// # Errors
///
/// Returns [`CandleOcrError`] if weight loading fails.
#[allow(clippy::too_many_arguments)]
pub fn get_conv2d(
    vb: VarBuilder,
    in_c: usize,
    out_c: usize,
    kernel_size: usize,
    padding: usize,
    stride: usize,
    dilation: usize,
    groups: usize,
    bias: bool,
) -> Result<Conv2d> {
    let cfg = Conv2dConfig {
        padding,
        stride,
        dilation,
        groups,
        cudnn_fwd_algo: None,
    };
    let layer = if bias {
        conv2d(in_c, out_c, kernel_size, cfg, vb).map_err(CandleOcrError::Candle)?
    } else {
        conv2d_no_bias(in_c, out_c, kernel_size, cfg, vb).map_err(CandleOcrError::Candle)?
    };
    Ok(layer)
}

/// Build a [`Conv1d`] layer from explicit configuration parameters.
///
/// # Errors
///
/// Returns [`CandleOcrError`] if weight loading fails.
#[allow(clippy::too_many_arguments)]
pub fn get_conv1d(
    vb: VarBuilder,
    in_c: usize,
    out_c: usize,
    kernel_size: usize,
    padding: usize,
    stride: usize,
    dilation: usize,
    groups: usize,
    bias: bool,
) -> Result<Conv1d> {
    let cfg = Conv1dConfig {
        padding,
        stride,
        dilation,
        groups,
        cudnn_fwd_algo: None,
    };
    let layer = if bias {
        conv1d(in_c, out_c, kernel_size, cfg, vb).map_err(CandleOcrError::Candle)?
    } else {
        conv1d_no_bias(in_c, out_c, kernel_size, cfg, vb).map_err(CandleOcrError::Candle)?
    };
    Ok(layer)
}

/// Build a [`LayerNorm`] layer.
///
/// `affine = true` loads learnable weight and bias; `affine = false` uses
/// constant weight=1, bias=0.
///
/// # Errors
///
/// Returns [`CandleOcrError`] if the weight/bias tensors cannot be loaded.
pub fn get_layer_norm(vb: VarBuilder, eps: f64, dim: usize, affine: bool) -> Result<LayerNorm> {
    let cfg = LayerNormConfig {
        eps,
        remove_mean: true,
        affine,
    };
    layer_norm(dim, cfg, vb).map_err(CandleOcrError::Candle)
}

// ---------------------------------------------------------------------------
// Activation helpers
// ---------------------------------------------------------------------------

/// Quick GELU: `x * sigmoid(1.702 * x)`.
///
/// Used in CLIP-style vision towers inside DeepSeek-OCR.
///
/// # Errors
///
/// Propagates any [`CandleOcrError`] from candle tensor operations.
pub fn quick_gelu(xs: &Tensor) -> Result<Tensor> {
    let x = xs.affine(1.702, 0.0).map_err(CandleOcrError::Candle)?;
    let x = sigmoid(&x).map_err(CandleOcrError::Candle)?;
    xs.mul(&x).map_err(CandleOcrError::Candle)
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
    /// V as stored, so they verify the strided kernel itself, whatever
    /// [`CUDA_STRIDED_KV_VERIFIED`] says. Run on a GPU:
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

        /// End to end through [`eager_attention_forward`], which copies on CUDA until
        /// [`CUDA_STRIDED_KV_VERIFIED`] is flipped; stays valid after.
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
