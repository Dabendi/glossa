//! Pure-Rust Moonshine (Tiny & Base) English speech-to-text inference powered by `candle-core` + `candle-nn`.
//!
//! Matches HuggingFace `MoonshineForConditionalGeneration` (`UsefulSensors/moonshine-tiny` and
//! `UsefulSensors/moonshine-base`) with zero C/C++ compiler dependencies:
//! - Conv1d raw-waveform frontend (no mel spectrogram/FFT required; variable-length audio).
//! - Partial interleaved Rotary Position Embeddings (RoPE).
//! - Encoder & Decoder with zero-bias LayerNorm, SwiGLU decoder MLP, and self/cross KV caches.
//! - Built-in pure-Rust SentencePiece/BPE `tokenizer.json` decoder (zero `tokenizers`/C deps).

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use candle_core::{DType, Device, IndexOp, Result, Tensor, D};
use candle_nn::{
    conv1d, conv1d_no_bias, embedding, linear, linear_no_bias, ops, Conv1d, Conv1dConfig,
    Embedding, LayerNorm, Linear, Module, VarBuilder,
};
use serde::Deserialize;
use serde_json::Value;

/// Parsed `config.json` for `MoonshineForConditionalGeneration`.
#[derive(Debug, Clone, Deserialize)]
pub struct MoonshineConfig {
    #[serde(default = "default_vocab_size")]
    pub vocab_size: usize,
    #[serde(default = "default_hidden_size")]
    pub hidden_size: usize,
    #[serde(default = "default_intermediate_size")]
    pub intermediate_size: usize,
    #[serde(default = "default_num_layers")]
    pub encoder_num_hidden_layers: usize,
    #[serde(default = "default_num_layers")]
    pub decoder_num_hidden_layers: usize,
    #[serde(default = "default_num_heads")]
    pub encoder_num_attention_heads: usize,
    #[serde(default = "default_num_heads")]
    pub decoder_num_attention_heads: usize,
    #[serde(default = "default_num_heads")]
    pub encoder_num_key_value_heads: usize,
    #[serde(default = "default_num_heads")]
    pub decoder_num_key_value_heads: usize,
    #[serde(default = "default_bos")]
    pub bos_token_id: u32,
    #[serde(default = "default_eos")]
    pub eos_token_id: u32,
    #[serde(default = "default_eos")]
    pub pad_token_id: u32,
    #[serde(default = "default_bos")]
    pub decoder_start_token_id: u32,
    #[serde(default = "default_max_pos")]
    pub max_position_embeddings: usize,
    #[serde(default = "default_partial_rotary")]
    pub partial_rotary_factor: f64,
    #[serde(default = "default_rope_theta")]
    pub rope_theta: f64,
}

fn default_vocab_size() -> usize {
    32768
}
fn default_hidden_size() -> usize {
    288
}
fn default_intermediate_size() -> usize {
    1152
}
fn default_num_layers() -> usize {
    6
}
fn default_num_heads() -> usize {
    8
}
fn default_bos() -> u32 {
    1
}
fn default_eos() -> u32 {
    2
}
fn default_max_pos() -> usize {
    194
}
fn default_partial_rotary() -> f64 {
    0.9
}
fn default_rope_theta() -> f64 {
    10000.0
}

/// Lightweight pure-Rust decoder for Moonshine's SentencePiece/BPE `tokenizer.json`.
pub struct MoonshineTokenizer {
    id_to_piece: Vec<String>,
    special_ids: HashSet<u32>,
}

impl MoonshineTokenizer {
    pub fn from_file(path: &Path) -> std::result::Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read tokenizer.json: {e}"))?;
        Self::from_json_str(&raw)
    }

    pub fn from_json_str(raw: &str) -> std::result::Result<Self, String> {
        let root: Value =
            serde_json::from_str(raw).map_err(|e| format!("Invalid tokenizer.json: {e}"))?;

        let mut pairs: Vec<(usize, String)> = Vec::new();
        let mut max_id = 0usize;

        if let Some(vocab) = root.get("model").and_then(|m| m.get("vocab")) {
            match vocab {
                Value::Object(map) => {
                    pairs.reserve(map.len());
                    for (piece, id_val) in map {
                        if let Some(id) = id_val.as_u64() {
                            let idx = id as usize;
                            max_id = max_id.max(idx);
                            pairs.push((idx, piece.clone()));
                        }
                    }
                }
                Value::Array(arr) => {
                    pairs.reserve(arr.len());
                    for (idx, item) in arr.iter().enumerate() {
                        if let Some(piece) = item
                            .as_array()
                            .and_then(|a| a.first())
                            .and_then(Value::as_str)
                        {
                            max_id = max_id.max(idx);
                            pairs.push((idx, piece.to_string()));
                        }
                    }
                }
                _ => {}
            }
        }

        let mut special_ids: HashSet<u32> = HashSet::from([0, 1, 2]);
        if let Some(added) = root.get("added_tokens").and_then(Value::as_array) {
            for tok in added {
                let Some(id) = tok.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                let idx = id as usize;
                max_id = max_id.max(idx);
                if let Some(content) = tok.get("content").and_then(Value::as_str) {
                    pairs.push((idx, content.to_string()));
                }
                if tok
                    .get("special")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    special_ids.insert(id as u32);
                }
            }
        }

        if pairs.is_empty() {
            return Err("tokenizer.json contained an empty vocabulary.".to_string());
        }

        let mut id_to_piece = vec![String::new(); max_id + 1];
        for (idx, piece) in pairs {
            id_to_piece[idx] = piece;
        }

        Ok(Self {
            id_to_piece,
            special_ids,
        })
    }

    /// Decode generated token IDs into clean English text (handling `▁` spaces and `<0xNN>` bytes).
    pub fn decode(&self, ids: &[u32]) -> String {
        let mut bytes: Vec<u8> = Vec::with_capacity(ids.len() * 6);
        for &id in ids {
            if self.special_ids.contains(&id) {
                continue;
            }
            let Some(piece) = self.id_to_piece.get(id as usize) else {
                continue;
            };
            if piece.is_empty() {
                continue;
            }
            if let Some(hex_byte) = parse_byte_token(piece) {
                bytes.push(hex_byte);
            } else {
                for ch in piece.chars() {
                    if ch == '\u{2581}' {
                        bytes.push(b' ');
                    } else {
                        let mut buf = [0u8; 4];
                        bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                }
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        normalize_transcript_whitespace(&text)
    }
}

fn parse_byte_token(piece: &str) -> Option<u8> {
    if piece.len() == 6 && piece.starts_with("<0x") && piece.ends_with('>') {
        u8::from_str_radix(&piece[3..5], 16).ok()
    } else {
        None
    }
}

fn normalize_transcript_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// GroupNorm with `num_groups = 1` over `[B, C, T]`, matching PyTorch `nn.GroupNorm(1, C, eps=1e-5)`.
struct SingleGroupNorm {
    weight: Tensor, // [1, C, 1]
    bias: Tensor,   // [1, C, 1]
    eps: f64,
}

impl SingleGroupNorm {
    fn load(channels: usize, eps: f64, vb: VarBuilder) -> Result<Self> {
        let weight = vb.get(channels, "weight")?.reshape((1, channels, 1))?;
        let bias = vb.get(channels, "bias")?.reshape((1, channels, 1))?;
        Ok(Self { weight, bias, eps })
    }

    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        // x: [B, C, T] -> normalize over (C, T) for each batch item
        let (b, c, t) = x.dims3()?;
        let flat = x.reshape((b, c * t))?;
        let mean = flat.mean_keepdim(1)?;
        let centered = flat.broadcast_sub(&mean)?;
        let var = centered.sqr()?.mean_keepdim(1)?;
        let denom = (var + self.eps)?.sqrt()?;
        let norm = centered.broadcast_div(&denom)?.reshape((b, c, t))?;
        norm.broadcast_mul(&self.weight)?.broadcast_add(&self.bias)
    }
}

fn load_layer_norm_no_bias(dim: usize, vb: VarBuilder) -> Result<LayerNorm> {
    let weight = vb.get(dim, "weight")?;
    Ok(LayerNorm::new_no_bias(weight, 1e-5))
}

/// Precomputed inverse frequencies for partial interleaved RoPE.
struct MoonshineRotary {
    inv_freq: Vec<f32>, // length = rotary_dim / 2
    rotary_dim: usize,
}

impl MoonshineRotary {
    fn new(head_dim: usize, partial_rotary_factor: f64, rope_theta: f64) -> Self {
        let raw_dim = ((head_dim as f64) * partial_rotary_factor).floor() as usize;
        let rotary_dim = (raw_dim / 2) * 2;
        let half = rotary_dim / 2;
        let mut inv_freq = Vec::with_capacity(half);
        for k in 0..half {
            let exp = (2 * k) as f64 / (rotary_dim.max(1) as f64);
            inv_freq.push((1.0 / rope_theta.powf(exp)) as f32);
        }
        Self {
            inv_freq,
            rotary_dim,
        }
    }

    /// Compute `(cos, sin)` tensors of shape `[1, 1, seq_len, rotary_dim / 2]` for positions
    /// `start_pos..(start_pos + seq_len)`.
    fn cos_sin(&self, start_pos: usize, seq_len: usize, device: &Device) -> Result<(Tensor, Tensor)> {
        let half = self.inv_freq.len();
        let mut cos_data = Vec::with_capacity(seq_len * half);
        let mut sin_data = Vec::with_capacity(seq_len * half);
        for offset in 0..seq_len {
            let pos = (start_pos + offset) as f32;
            for &freq in &self.inv_freq {
                let angle = pos * freq;
                cos_data.push(angle.cos());
                sin_data.push(angle.sin());
            }
        }
        let cos = Tensor::from_vec(cos_data, (1, 1, seq_len, half), device)?;
        let sin = Tensor::from_vec(sin_data, (1, 1, seq_len, half), device)?;
        Ok((cos, sin))
    }

    /// Apply Moonshine's partial interleaved RoPE to `x` of shape `[B, H, T, head_dim]`.
    fn apply(&self, x: &Tensor, cos: &Tensor, sin: &Tensor) -> Result<Tensor> {
        let (b, h, t, head_dim) = x.dims4()?;
        let r = self.rotary_dim;
        let half = r / 2;
        if r == 0 {
            return Ok(x.clone());
        }

        let x_rot = x.narrow(D::Minus1, 0, r)?.contiguous()?;
        let x_pairs = x_rot.reshape((b, h, t, half, 2))?;
        let x_even = x_pairs.i((.., .., .., .., 0))?; // [B, H, T, half]
        let x_odd = x_pairs.i((.., .., .., .., 1))?; // [B, H, T, half]

        let out_even = x_even
            .broadcast_mul(cos)?
            .broadcast_sub(&x_odd.broadcast_mul(sin)?)?;
        let out_odd = x_odd
            .broadcast_mul(cos)?
            .broadcast_add(&x_even.broadcast_mul(sin)?)?;

        let rotated = Tensor::stack(&[&out_even, &out_odd], D::Minus1)?.reshape((b, h, t, r))?;
        if r < head_dim {
            let x_pass = x.narrow(D::Minus1, r, head_dim - r)?;
            Tensor::cat(&[&rotated, &x_pass], D::Minus1)
        } else {
            Ok(rotated)
        }
    }
}

fn repeat_kv(x: Tensor, n_rep: usize) -> Result<Tensor> {
    if n_rep <= 1 {
        return Ok(x);
    }
    let (b, n_kv, seq_len, head_dim) = x.dims4()?;
    x.unsqueeze(2)?
        .expand((b, n_kv, n_rep, seq_len, head_dim))?
        .reshape((b, n_kv * n_rep, seq_len, head_dim))
}

struct MoonshineAttention {
    q_proj: Linear,
    k_proj: Linear,
    v_proj: Linear,
    o_proj: Linear,
    num_heads: usize,
    num_kv_heads: usize,
    head_dim: usize,
    scale: f64,
}

impl MoonshineAttention {
    fn load(
        hidden_size: usize,
        num_heads: usize,
        num_kv_heads: usize,
        vb: VarBuilder,
    ) -> Result<Self> {
        let head_dim = hidden_size / num_heads;
        let q_proj = linear_no_bias(hidden_size, num_heads * head_dim, vb.pp("q_proj"))?;
        let k_proj = linear_no_bias(hidden_size, num_kv_heads * head_dim, vb.pp("k_proj"))?;
        let v_proj = linear_no_bias(hidden_size, num_kv_heads * head_dim, vb.pp("v_proj"))?;
        let o_proj = linear_no_bias(num_heads * head_dim, hidden_size, vb.pp("o_proj"))?;
        Ok(Self {
            q_proj,
            k_proj,
            v_proj,
            o_proj,
            num_heads,
            num_kv_heads,
            head_dim,
            scale: 1.0 / (head_dim as f64).sqrt(),
        })
    }

    fn forward_self(
        &self,
        x: &Tensor,
        rotary: &MoonshineRotary,
        cos: &Tensor,
        sin: &Tensor,
        kv_cache: Option<&mut Option<(Tensor, Tensor)>>,
    ) -> Result<Tensor> {
        let (b, q_len, _) = x.dims3()?;
        let q = self
            .q_proj
            .forward(x)?
            .reshape((b, q_len, self.num_heads, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;
        let k = self
            .k_proj
            .forward(x)?
            .reshape((b, q_len, self.num_kv_heads, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;
        let v = self
            .v_proj
            .forward(x)?
            .reshape((b, q_len, self.num_kv_heads, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;

        let q = rotary.apply(&q, cos, sin)?;
        let k = rotary.apply(&k, cos, sin)?;

        let (k, v) = match kv_cache {
            Some(slot) => {
                let (k_cat, v_cat) = if let Some((prev_k, prev_v)) = slot.take() {
                    (
                        Tensor::cat(&[&prev_k, &k], 2)?,
                        Tensor::cat(&[&prev_v, &v], 2)?,
                    )
                } else {
                    (k, v)
                };
                *slot = Some((k_cat.clone(), v_cat.clone()));
                (k_cat, v_cat)
            }
            None => (k, v),
        };

        self.attend(q, k, v, b, q_len)
    }

    fn forward_cross(
        &self,
        x: &Tensor,
        enc_hidden: &Tensor,
        cross_cache: &mut Option<(Tensor, Tensor)>,
    ) -> Result<Tensor> {
        let (b, q_len, _) = x.dims3()?;
        let q = self
            .q_proj
            .forward(x)?
            .reshape((b, q_len, self.num_heads, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;

        let (k, v) = if let Some((cached_k, cached_v)) = cross_cache {
            (cached_k.clone(), cached_v.clone())
        } else {
            let (_, kv_len, _) = enc_hidden.dims3()?;
            let k = self
                .k_proj
                .forward(enc_hidden)?
                .reshape((b, kv_len, self.num_kv_heads, self.head_dim))?
                .transpose(1, 2)?
                .contiguous()?;
            let v = self
                .v_proj
                .forward(enc_hidden)?
                .reshape((b, kv_len, self.num_kv_heads, self.head_dim))?
                .transpose(1, 2)?
                .contiguous()?;
            *cross_cache = Some((k.clone(), v.clone()));
            (k, v)
        };

        self.attend(q, k, v, b, q_len)
    }

    fn attend(&self, q: Tensor, k: Tensor, v: Tensor, b: usize, q_len: usize) -> Result<Tensor> {
        let n_rep = self.num_heads / self.num_kv_heads.max(1);
        let k = repeat_kv(k, n_rep)?;
        let v = repeat_kv(v, n_rep)?;

        let scores = (q.matmul(&k.transpose(2, 3)?.contiguous()?)? * self.scale)?;
        let probs = ops::softmax_last_dim(&scores)?;
        let out = probs
            .matmul(&v.contiguous()?)?
            .transpose(1, 2)?
            .contiguous()?
            .reshape((b, q_len, self.num_heads * self.head_dim))?;
        self.o_proj.forward(&out)
    }
}

struct EncoderMlp {
    fc1: Linear,
    fc2: Linear,
}

impl EncoderMlp {
    fn load(cfg: &MoonshineConfig, vb: VarBuilder) -> Result<Self> {
        Ok(Self {
            fc1: linear(cfg.hidden_size, cfg.intermediate_size, vb.pp("fc1"))?,
            fc2: linear(cfg.intermediate_size, cfg.hidden_size, vb.pp("fc2"))?,
        })
    }

    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let h = self.fc1.forward(x)?.gelu_erf()?;
        self.fc2.forward(&h)
    }
}

struct DecoderMlp {
    fc1: Linear,
    fc2: Linear,
    intermediate_size: usize,
}

impl DecoderMlp {
    fn load(cfg: &MoonshineConfig, vb: VarBuilder) -> Result<Self> {
        Ok(Self {
            fc1: linear(cfg.hidden_size, cfg.intermediate_size * 2, vb.pp("fc1"))?,
            fc2: linear(cfg.intermediate_size, cfg.hidden_size, vb.pp("fc2"))?,
            intermediate_size: cfg.intermediate_size,
        })
    }

    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let proj = self.fc1.forward(x)?;
        // HF MoonshineDecoderMLP: hidden_states, gate = hidden_states.chunk(2, dim=-1)
        // hidden_states = silu(gate) * hidden_states
        let hidden = proj.narrow(D::Minus1, 0, self.intermediate_size)?;
        let gate = proj.narrow(D::Minus1, self.intermediate_size, self.intermediate_size)?;
        let gated = ops::silu(&gate)?.mul(&hidden)?;
        self.fc2.forward(&gated)
    }
}

struct EncoderLayer {
    input_layernorm: LayerNorm,
    self_attn: MoonshineAttention,
    post_attention_layernorm: LayerNorm,
    mlp: EncoderMlp,
}

impl EncoderLayer {
    fn load(cfg: &MoonshineConfig, vb: VarBuilder) -> Result<Self> {
        Ok(Self {
            input_layernorm: load_layer_norm_no_bias(cfg.hidden_size, vb.pp("input_layernorm"))?,
            self_attn: MoonshineAttention::load(
                cfg.hidden_size,
                cfg.encoder_num_attention_heads,
                cfg.encoder_num_key_value_heads,
                vb.pp("self_attn"),
            )?,
            post_attention_layernorm: load_layer_norm_no_bias(
                cfg.hidden_size,
                vb.pp("post_attention_layernorm"),
            )?,
            mlp: EncoderMlp::load(cfg, vb.pp("mlp"))?,
        })
    }

    fn forward(
        &self,
        x: &Tensor,
        rotary: &MoonshineRotary,
        cos: &Tensor,
        sin: &Tensor,
    ) -> Result<Tensor> {
        let h = self.input_layernorm.forward(x)?;
        let attn = self.self_attn.forward_self(&h, rotary, cos, sin, None)?;
        let x = (x + attn)?;
        let h2 = self.post_attention_layernorm.forward(&x)?;
        let mlp_out = self.mlp.forward(&h2)?;
        &x + mlp_out
    }
}

struct DecoderLayer {
    input_layernorm: LayerNorm,
    self_attn: MoonshineAttention,
    post_attention_layernorm: LayerNorm,
    encoder_attn: MoonshineAttention,
    final_layernorm: LayerNorm,
    mlp: DecoderMlp,
}

impl DecoderLayer {
    fn load(cfg: &MoonshineConfig, vb: VarBuilder) -> Result<Self> {
        Ok(Self {
            input_layernorm: load_layer_norm_no_bias(cfg.hidden_size, vb.pp("input_layernorm"))?,
            self_attn: MoonshineAttention::load(
                cfg.hidden_size,
                cfg.decoder_num_attention_heads,
                cfg.decoder_num_key_value_heads,
                vb.pp("self_attn"),
            )?,
            post_attention_layernorm: load_layer_norm_no_bias(
                cfg.hidden_size,
                vb.pp("post_attention_layernorm"),
            )?,
            encoder_attn: MoonshineAttention::load(
                cfg.hidden_size,
                cfg.decoder_num_attention_heads,
                cfg.decoder_num_key_value_heads,
                vb.pp("encoder_attn"),
            )?,
            final_layernorm: load_layer_norm_no_bias(cfg.hidden_size, vb.pp("final_layernorm"))?,
            mlp: DecoderMlp::load(cfg, vb.pp("mlp"))?,
        })
    }

    fn forward(
        &self,
        x: &Tensor,
        enc_hidden: &Tensor,
        rotary: &MoonshineRotary,
        cos: &Tensor,
        sin: &Tensor,
        self_kv: &mut Option<(Tensor, Tensor)>,
        cross_kv: &mut Option<(Tensor, Tensor)>,
    ) -> Result<Tensor> {
        let h = self.input_layernorm.forward(x)?;
        let self_out = self
            .self_attn
            .forward_self(&h, rotary, cos, sin, Some(self_kv))?;
        let x = (x + self_out)?;

        let h2 = self.post_attention_layernorm.forward(&x)?;
        let cross_out = self
            .encoder_attn
            .forward_cross(&h2, enc_hidden, cross_kv)?;
        let x = (x + cross_out)?;

        let h3 = self.final_layernorm.forward(&x)?;
        let mlp_out = self.mlp.forward(&h3)?;
        &x + mlp_out
    }
}

struct MoonshineEncoder {
    conv1: Conv1d,
    groupnorm: SingleGroupNorm,
    conv2: Conv1d,
    conv3: Conv1d,
    layers: Vec<EncoderLayer>,
    layer_norm: LayerNorm,
    rotary: MoonshineRotary,
}

impl MoonshineEncoder {
    fn load(cfg: &MoonshineConfig, vb: VarBuilder) -> Result<Self> {
        let d = cfg.hidden_size;
        let conv1 = conv1d_no_bias(
            1,
            d,
            127,
            Conv1dConfig {
                stride: 64,
                ..Default::default()
            },
            vb.pp("conv1"),
        )?;
        let groupnorm = SingleGroupNorm::load(d, 1e-5, vb.pp("groupnorm"))?;
        let conv2 = conv1d(
            d,
            2 * d,
            7,
            Conv1dConfig {
                stride: 3,
                ..Default::default()
            },
            vb.pp("conv2"),
        )?;
        let conv3 = conv1d(
            2 * d,
            d,
            3,
            Conv1dConfig {
                stride: 2,
                ..Default::default()
            },
            vb.pp("conv3"),
        )?;

        let mut layers = Vec::with_capacity(cfg.encoder_num_hidden_layers);
        for i in 0..cfg.encoder_num_hidden_layers {
            layers.push(EncoderLayer::load(cfg, vb.pp(format!("layers.{i}")))?);
        }
        let layer_norm = load_layer_norm_no_bias(d, vb.pp("layer_norm"))?;
        let head_dim = d / cfg.encoder_num_attention_heads;
        let rotary = MoonshineRotary::new(head_dim, cfg.partial_rotary_factor, cfg.rope_theta);

        Ok(Self {
            conv1,
            groupnorm,
            conv2,
            conv3,
            layers,
            layer_norm,
            rotary,
        })
    }

    fn forward(&self, audio: &Tensor) -> Result<Tensor> {
        // audio: [1, audio_len] -> [1, 1, audio_len]
        let x = audio.unsqueeze(1)?;
        let x = self.conv1.forward(&x)?.tanh()?;
        let x = self.groupnorm.forward(&x)?;
        let x = self.conv2.forward(&x)?.gelu_erf()?;
        let x = self.conv3.forward(&x)?.gelu_erf()?;
        let mut hidden = x.transpose(1, 2)?.contiguous()?;

        let seq_len = hidden.dim(1)?;
        let (cos, sin) = self.rotary.cos_sin(0, seq_len, hidden.device())?;
        for layer in &self.layers {
            hidden = layer.forward(&hidden, &self.rotary, &cos, &sin)?;
        }
        self.layer_norm.forward(&hidden)
    }
}

struct MoonshineDecoder {
    embed_tokens: Embedding,
    layers: Vec<DecoderLayer>,
    norm: LayerNorm,
    rotary: MoonshineRotary,
}

impl MoonshineDecoder {
    fn load(cfg: &MoonshineConfig, vb: VarBuilder) -> Result<Self> {
        let embed_tokens = embedding(cfg.vocab_size, cfg.hidden_size, vb.pp("embed_tokens"))?;
        let mut layers = Vec::with_capacity(cfg.decoder_num_hidden_layers);
        for i in 0..cfg.decoder_num_hidden_layers {
            layers.push(DecoderLayer::load(cfg, vb.pp(format!("layers.{i}")))?);
        }
        let norm = load_layer_norm_no_bias(cfg.hidden_size, vb.pp("norm"))?;
        let head_dim = cfg.hidden_size / cfg.decoder_num_attention_heads;
        let rotary = MoonshineRotary::new(head_dim, cfg.partial_rotary_factor, cfg.rope_theta);

        Ok(Self {
            embed_tokens,
            layers,
            norm,
            rotary,
        })
    }

    fn step(
        &self,
        token_id: u32,
        pos: usize,
        enc_hidden: &Tensor,
        self_caches: &mut [Option<(Tensor, Tensor)>],
        cross_caches: &mut [Option<(Tensor, Tensor)>],
    ) -> Result<Tensor> {
        let device = enc_hidden.device();
        let ids = Tensor::new(&[[token_id]], device)?;
        let mut hidden = self.embed_tokens.forward(&ids)?;
        let (cos, sin) = self.rotary.cos_sin(pos, 1, device)?;

        for (idx, layer) in self.layers.iter().enumerate() {
            hidden = layer.forward(
                &hidden,
                enc_hidden,
                &self.rotary,
                &cos,
                &sin,
                &mut self_caches[idx],
                &mut cross_caches[idx],
            )?;
        }
        self.norm.forward(&hidden)
    }
}

/// Detailed transcription output with acoustic/decoder confidence metrics.
#[derive(Debug, Clone)]
pub struct MoonshineTranscript {
    pub text: String,
    pub mean_logprob: f32,
    pub mean_prob: f32,
    pub min_prob: f32,
    pub low_conf_ratio: f32,
    pub token_count: usize,
    pub hit_repetition_loop: bool,
}

/// Complete Moonshine English ASR model (holds weights in RAM only while instantiated).
pub struct MoonshineAsr {
    config: MoonshineConfig,
    tokenizer: MoonshineTokenizer,
    encoder: MoonshineEncoder,
    decoder: MoonshineDecoder,
    lm_head_t: Tensor, // [hidden_size, vocab_size] pre-transposed for fast step matmul
    device: Device,
}

impl MoonshineAsr {
    /// Load Moonshine weights, config, and tokenizer from a local model directory.
    ///
    /// Note: Loading reads `model.safetensors` into memory; dropping `MoonshineAsr` immediately
    /// releases all weight tensors back to the OS.
    pub fn load_from_dir(model_dir: &Path) -> std::result::Result<Self, String> {
        let cfg_raw = fs::read_to_string(model_dir.join("config.json"))
            .map_err(|e| format!("Failed to read config.json: {e}"))?;
        let config: MoonshineConfig =
            serde_json::from_str(&cfg_raw).map_err(|e| format!("Invalid config.json: {e}"))?;

        let tokenizer = MoonshineTokenizer::from_file(&model_dir.join("tokenizer.json"))?;

        let weights_bytes = fs::read(model_dir.join("model.safetensors"))
            .map_err(|e| format!("Failed to read model.safetensors: {e}"))?;
        let device = Device::Cpu;
        let vb = VarBuilder::from_buffered_safetensors(weights_bytes, DType::F32, &device)
            .map_err(|e| format!("Failed to parse model.safetensors: {e}"))?;

        let model_vb = vb.pp("model");
        let encoder = MoonshineEncoder::load(&config, model_vb.pp("encoder"))
            .map_err(|e| format!("Failed to load Moonshine encoder weights: {e}"))?;
        let decoder = MoonshineDecoder::load(&config, model_vb.pp("decoder"))
            .map_err(|e| format!("Failed to load Moonshine decoder weights: {e}"))?;

        // Tied embeddings by default (`proj_out.weight` optional override).
        let lm_head_weight = vb
            .get((config.vocab_size, config.hidden_size), "proj_out.weight")
            .unwrap_or_else(|_| decoder.embed_tokens.embeddings().clone());
        let lm_head_t = lm_head_weight
            .t()
            .and_then(|t| t.contiguous())
            .map_err(|e| format!("Failed to prepare LM head matrix: {e}"))?;

        Ok(Self {
            config,
            tokenizer,
            encoder,
            decoder,
            lm_head_t,
            device,
        })
    }

    /// Transcribe a 16 kHz mono `f32` audio slice and return raw text + decoder confidence metrics
    /// (before English-only confidence gating).
    pub fn transcribe_16k_detailed(
        &self,
        samples: &[f32],
    ) -> std::result::Result<Option<MoonshineTranscript>, String> {
        if samples.len() < 1_600 {
            return Ok(None);
        }

        // Guard against near-silent clips reaching the model, and auto-normalize quiet
        // WASAPI loopback audio (e.g., laptop volume at 10-30%) to optimal speech level.
        let Some(normalized) = normalize_speech_gain(samples) else {
            return Ok(None);
        };

        let audio = Tensor::from_slice(&normalized, (1, normalized.len()), &self.device)
            .map_err(|e| format!("Failed to build audio tensor: {e}"))?;
        let enc_hidden = self
            .encoder
            .forward(&audio)
            .map_err(|e| format!("Moonshine encoder error: {e}"))?;

        // Official Moonshine max-token heuristic (~6.5 tokens/sec + small buffer) prevents loops.
        let audio_secs = samples.len() as f64 / 16_000.0;
        let max_tokens = ((audio_secs * 6.5).ceil() as usize + 6)
            .clamp(12, self.config.max_position_embeddings.max(64));

        let n_dec = self.config.decoder_num_hidden_layers;
        let mut self_caches: Vec<Option<(Tensor, Tensor)>> = vec![None; n_dec];
        let mut cross_caches: Vec<Option<(Tensor, Tensor)>> = vec![None; n_dec];

        let mut token = self.config.decoder_start_token_id;
        let mut generated: Vec<u32> = Vec::with_capacity(max_tokens);
        let mut sum_logprob: f64 = 0.0;
        let mut sum_prob: f64 = 0.0;
        let mut min_prob: f32 = 1.0;
        let mut low_conf_tokens: usize = 0;
        let mut hit_repetition_loop = false;

        for pos in 0..max_tokens {
            let hidden = self
                .decoder
                .step(token, pos, &enc_hidden, &mut self_caches, &mut cross_caches)
                .map_err(|e| format!("Moonshine decoder step error: {e}"))?;

            // hidden: [1, 1, hidden_size] -> [1, vocab_size]
            let h2d = hidden
                .reshape((1, self.config.hidden_size))
                .map_err(|e| format!("Decoder reshape error: {e}"))?;
            let logits = h2d
                .matmul(&self.lm_head_t)
                .map_err(|e| format!("LM head matmul error: {e}"))?;
            let logits_vec = logits
                .squeeze(0)
                .and_then(|t| t.to_vec1::<f32>())
                .map_err(|e| format!("Logits extraction error: {e}"))?;

            let (best_idx, max_logit) = logits_vec.iter().enumerate().fold(
                (0usize, f32::NEG_INFINITY),
                |(bi, bv), (i, &v)| if v > bv { (i, v) } else { (bi, bv) },
            );
            let next_token = best_idx as u32;

            if next_token == self.config.eos_token_id || next_token == self.config.pad_token_id {
                break;
            }

            let sum_exp: f64 = logits_vec
                .iter()
                .map(|&v| ((v - max_logit) as f64).exp())
                .sum();
            let denom = sum_exp.max(1.0);
            let tok_logprob = -denom.ln();
            let tok_prob = (1.0 / denom) as f32;

            sum_logprob += tok_logprob;
            sum_prob += tok_prob as f64;
            min_prob = min_prob.min(tok_prob);
            if tok_prob < 0.50 {
                low_conf_tokens += 1;
            }

            generated.push(next_token);
            token = next_token;

            if has_repetition_loop(&generated) {
                hit_repetition_loop = true;
                break;
            }
        }

        if generated.is_empty() {
            return Ok(None);
        }

        let token_count = generated.len();
        let text = self.tokenizer.decode(&generated);
        Ok(Some(MoonshineTranscript {
            text,
            mean_logprob: (sum_logprob / token_count as f64) as f32,
            mean_prob: (sum_prob / token_count as f64) as f32,
            min_prob,
            low_conf_ratio: (low_conf_tokens as f32) / (token_count as f32),
            token_count,
            hit_repetition_loop,
        }))
    }

    /// Transcribe a 16 kHz mono `f32` audio slice into verified English text,
    /// returning an empty string for silence, noise, or non-English (e.g. Chinese) speech.
    pub fn transcribe_16k(&self, samples: &[f32]) -> std::result::Result<String, String> {
        let Some(tr) = self.transcribe_16k_detailed(samples)? else {
            return Ok(String::new());
        };
        if !passes_english_confidence(&tr) || !is_valid_english_speech(&tr.text) {
            return Ok(String::new());
        }
        Ok(tr.text)
    }
}

/// Gate out non-English (e.g. Chinese) phonetic misrecognitions and background music/noise
/// using Moonshine's per-token posterior confidence.
pub fn passes_english_confidence(tr: &MoonshineTranscript) -> bool {
    if tr.token_count == 0 || tr.hit_repetition_loop {
        return false;
    }
    // Very short valid English replies (e.g. "Okay.", "Right?") have 2-3 tokens where a single
    // uncertain punctuation token makes low_conf_ratio = 0.50 despite high overall confidence.
    // Chinese short clips empirically stay below mean_logprob -0.50 / mean_prob 0.64.
    if tr.token_count <= 3 && tr.mean_logprob >= -0.40 && tr.mean_prob >= 0.72 {
        return tr.low_conf_ratio <= 0.55;
    }
    // Empirically calibrated on real English (quiet/normal: logprob -0.03..-0.21, prob 0.85..0.97,
    // low_conf 0.00..0.11) vs Chinese speech (logprob -0.50..-1.88, prob 0.27..0.64, low_conf 0.50..0.93),
    // leaving ample headroom for accented or music-backed YouTube English.
    tr.mean_logprob >= -0.68 && tr.mean_prob >= 0.60 && tr.low_conf_ratio <= 0.42
}

/// Return `true` when `text` looks like genuine English speech (no CJK/non-Latin scripts,
/// no pure digits/punctuation, and no standalone ASR silence hallucination boilerplate).
pub fn is_valid_english_speech(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }

    let mut ascii_letters = 0usize;
    let mut non_ws = 0usize;
    let mut max_word_letters = 0usize;
    let mut cur_word_letters = 0usize;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            cur_word_letters = 0;
            continue;
        }
        non_ws += 1;
        if has_non_english_script_char(ch) {
            return false;
        }
        if ch.is_ascii_alphabetic() {
            ascii_letters += 1;
            cur_word_letters += 1;
            max_word_letters = max_word_letters.max(cur_word_letters);
        } else if ch != '\'' && ch != '’' && ch != '-' {
            cur_word_letters = 0;
        }
    }

    // Must contain at least 2 ASCII letters forming at least one 2+ letter word (accepts
    // "It's 2026.", "At 10:30 PM.", "$100,000, right?", "No..." while rejecting "166.", "I", "...").
    if ascii_letters < 2 || max_word_letters < 2 || non_ws == 0 {
        return false;
    }

    // Reject standalone ASR noise/silence hallucinations.
    let normalized = normalize_for_hallucination_check(trimmed);
    if normalized.is_empty() || is_known_asr_noise_phrase(&normalized) {
        return false;
    }

    true
}

fn has_non_english_script_char(ch: char) -> bool {
    let c = ch as u32;
    // CJK Unified Ideographs, Extension A, Compatibility Ideographs, CJK Symbols/Punctuation,
    // Hiragana, Katakana, Hangul, Fullwidth forms, Cyrillic, Arabic, Devanagari, Thai, etc.
    (0x3000..=0x30FF).contains(&c)
        || (0x3400..=0x4DBF).contains(&c)
        || (0x4E00..=0x9FFF).contains(&c)
        || (0xAC00..=0xD7AF).contains(&c)
        || (0xF900..=0xFAFF).contains(&c)
        || (0xFF00..=0xFFEF).contains(&c)
        || (0x0400..=0x06FF).contains(&c)
        || (0x0900..=0x0E7F).contains(&c)
}

fn normalize_for_hallucination_check(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '\'' {
            out.push(ch.to_ascii_lowercase());
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

fn is_known_asr_noise_phrase(norm: &str) -> bool {
    matches!(
        norm,
        "you"
            | "uh"
            | "um"
            | "umm"
            | "hmm"
            | "hm"
            | "ah"
            | "oh"
            | "er"
            | "eh"
            | "mm"
            | "mhm"
            | "huh"
            | "shh"
            | "sh"
            | "la"
            | "la la"
            | "la la la"
            | "music"
            | "applause"
            | "laughter"
            | "thank you for watching"
            | "thanks for watching"
            | "thank you for listening"
            | "please subscribe"
            | "subscribe"
    )
}

/// Auto-gain normalize quiet speech segments (common with post-volume Windows WASAPI loopback)
/// toward a healthy RMS of ~0.11 while capping gain at 10x and rejecting pure silence.
fn normalize_speech_gain(samples: &[f32]) -> Option<Vec<f32>> {
    let peak = samples.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
    if peak < 0.0022 {
        return None;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    let rms = (sum_sq / (samples.len().max(1) as f32)).sqrt();
    if rms < 0.0008 {
        return None;
    }

    // Target RMS ~0.11, bounded so we never over-amplify room noise or clip peaks.
    let desired_gain = if rms < 0.09 {
        (0.11 / rms).min(10.0)
    } else {
        1.0
    };
    let safe_gain = desired_gain.min(0.95 / peak);

    if (safe_gain - 1.0).abs() < 0.05 {
        return Some(samples.to_vec());
    }
    Some(
        samples
            .iter()
            .map(|&s| (s * safe_gain).clamp(-0.98, 0.98))
            .collect(),
    )
}

/// Detect degenerate repeating token cycles (e.g., 1-token or 2-4 token loops on music/noise).
fn has_repetition_loop(tokens: &[u32]) -> bool {
    let n = tokens.len();
    for period in 1..=4 {
        let need = period * 4;
        if n >= need {
            let tail = &tokens[n - need..];
            let unit = &tail[..period];
            if tail.chunks_exact(period).all(|c| c == unit) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizer_decodes_sentencepiece_spaces_and_byte_tokens() {
        let json = r#"{
            "model": {
                "vocab": {
                    "<unk>": 0,
                    "<s>": 1,
                    "</s>": 2,
                    "▁Hello": 10,
                    ",": 11,
                    "▁world": 12,
                    "<0x21>": 13
                }
            },
            "added_tokens": [
                {"id": 1, "content": "<s>", "special": true},
                {"id": 2, "content": "</s>", "special": true}
            ]
        }"#;
        let tok = MoonshineTokenizer::from_json_str(json).unwrap();
        assert_eq!(tok.decode(&[1, 10, 11, 12, 13, 2]), "Hello, world!");
    }

    #[test]
    fn repetition_loop_detector_catches_stuck_decoding() {
        assert!(!has_repetition_loop(&[10, 20, 30, 40]));
        assert!(has_repetition_loop(&[5, 9, 9, 9, 9]));
        assert!(has_repetition_loop(&[1, 2, 3, 2, 3, 2, 3, 2, 3]));
    }

    #[test]
    fn partial_interleaved_rope_preserves_pass_through_dims() {
        let rotary = MoonshineRotary::new(36, 0.9, 10000.0);
        assert_eq!(rotary.rotary_dim, 32);
        let dev = Device::Cpu;
        let (cos, sin) = rotary.cos_sin(0, 2, &dev).unwrap();
        let x = Tensor::ones((1, 8, 2, 36), DType::F32, &dev).unwrap();
        let out = rotary.apply(&x, &cos, &sin).unwrap();
        assert_eq!(out.dims(), &[1, 8, 2, 36]);
        // At pos=0, cos=1, sin=0 -> output equals input
        let pos0 = out.i((0, 0, 0, ..)).unwrap().to_vec1::<f32>().unwrap();
        for v in pos0 {
            assert!((v - 1.0).abs() < 1e-5);
        }
        // Trailing 4 pass-through dims at pos=1 remain 1.0
        let pos1_tail = out.i((0, 0, 1, 32..36)).unwrap().to_vec1::<f32>().unwrap();
        for v in pos1_tail {
            assert!((v - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn normalize_speech_gain_boosts_quiet_loopback_and_rejects_silence() {
        assert!(normalize_speech_gain(&vec![0.0_f32; 3200]).is_none());
        let quiet: Vec<f32> = (0..3200)
            .map(|i| (i as f32 * 0.1).sin() * 0.015)
            .collect();
        let boosted = normalize_speech_gain(&quiet).expect("quiet audio should normalize");
        let boosted_peak = boosted.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(boosted_peak > 0.10 && boosted_peak <= 0.98);
    }

    #[test]
    fn english_only_speech_filter_rejects_chinese_and_noise() {
        // Genuine English speech passes (including numbers, times, currency, ellipses)
        assert!(is_valid_english_speech("Welcome back to the channel."));
        assert!(is_valid_english_speech("That makes total sense!"));
        assert!(is_valid_english_speech("It's 100% worth trying."));
        assert!(is_valid_english_speech("It's 2026."));
        assert!(is_valid_english_speech("At 10:30 PM."));
        assert!(is_valid_english_speech("$100,000, right?"));
        assert!(is_valid_english_speech("No..."));

        // Chinese / CJK / non-Latin text is rejected
        assert!(!is_valid_english_speech("大家好，欢迎回来"));
        assert!(!is_valid_english_speech("Hello 世界"));
        assert!(!is_valid_english_speech("こんにちは"));
        assert!(!is_valid_english_speech("안녕하세요"));

        // Numbers, single letters, punctuation, and ASR silence hallucinations are rejected
        assert!(!is_valid_english_speech(""));
        assert!(!is_valid_english_speech("..."));
        assert!(!is_valid_english_speech("166."));
        assert!(!is_valid_english_speech("I"));
        assert!(!is_valid_english_speech("You."));
        assert!(!is_valid_english_speech("Thank you for watching."));
        assert!(!is_valid_english_speech("Umm..."));
    }

    #[test]
    fn confidence_gate_separates_english_from_chinese_phonetic_noise() {
        let english_ok = MoonshineTranscript {
            text: "Hey everyone, welcome back to the channel.".to_string(),
            mean_logprob: -0.21,
            mean_prob: 0.85,
            min_prob: 0.42,
            low_conf_ratio: 0.11,
            token_count: 9,
            hit_repetition_loop: false,
        };
        assert!(passes_english_confidence(&english_ok));

        // Accented / noisy YouTube English still passes comfortably
        let accented_en = MoonshineTranscript {
            text: "Today we are talking about distributed systems.".to_string(),
            mean_logprob: -0.52,
            mean_prob: 0.66,
            min_prob: 0.25,
            low_conf_ratio: 0.30,
            token_count: 10,
            hit_repetition_loop: false,
        };
        assert!(passes_english_confidence(&accented_en));

        // Very short high-confidence English reply (e.g. [Okay, .] with uncertain punctuation) passes
        let short_en = MoonshineTranscript {
            text: "Okay.".to_string(),
            mean_logprob: -0.28,
            mean_prob: 0.78,
            min_prob: 0.45,
            low_conf_ratio: 0.50,
            token_count: 2,
            hit_repetition_loop: false,
        };
        assert!(passes_english_confidence(&short_en));

        // Chinese audio forced through English Moonshine fails confidence gate
        let chinese_noise = MoonshineTranscript {
            text: "Woman, my young kashiba.".to_string(),
            mean_logprob: -0.57,
            mean_prob: 0.59,
            min_prob: 0.20,
            low_conf_ratio: 0.50,
            token_count: 8,
            hit_repetition_loop: false,
        };
        assert!(!passes_english_confidence(&chinese_noise));

        // Repetition loop always rejected
        let looped = MoonshineTranscript {
            hit_repetition_loop: true,
            ..english_ok
        };
        assert!(!passes_english_confidence(&looped));
    }
}
