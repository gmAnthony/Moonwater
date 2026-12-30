//! Moonwater Microtool: `moonwater.linear-infer`
//! Version: `0.1.0`
//! Contract: `specs/tools/linear-infer-v1.md` (Numerical profile: Numerically equivalent; deterministic IEEE-754 `f64`)
//! License: `MIT OR Apache-2.0`
//! Dependencies: none (pure Rust `std` only; 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `model` (materialize-index), `features` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! Scientific honesty notice: `moonwater.linear-infer` is a Tier B generic
//! frozen-model masked linear/logistic/softmax and NNLS deconvolution runner
//! (`scientificValidation: "not-provided"`). Project Moonwater ships zero
//! clinical model weights.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::io::{self, Read};

const MAGIC_LEN: usize = 6;
const READ_CHUNK_BYTES: usize = 256 * 1024;
const MAX_JSON_DEPTH: usize = 64;
const NNLS_GRAD_TOL: f64 = 1e-12;
const NNLS_PIVOT_EPS: f64 = 1e-15;

/// Model evaluation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModelMode {
    /// Masked linear/logistic/softmax scoring `z = W x_obs + b` with optional missing-feature renormalization.
    #[default]
    Linear,
    /// Bounded active-set Lawson-Hanson non-negative least squares (`min ||A_obs w - y_obs||_2^2`, `w >= 0`).
    Nnls,
}

impl ModelMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Nnls => "nnls",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "linear" => Ok(Self::Linear),
            "nnls" => Ok(Self::Nnls),
            other => Err(Error::InvalidConfig(format!(
                "unsupported mode `{other}`; expected `linear` or `nnls`"
            ))),
        }
    }
}

/// Output activation function in `linear` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Activation {
    #[default]
    Softmax,
    Sigmoid,
    Identity,
}

impl Activation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Softmax => "softmax",
            Self::Sigmoid => "sigmoid",
            Self::Identity => "identity",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "softmax" => Ok(Self::Softmax),
            "sigmoid" => Ok(Self::Sigmoid),
            "identity" => Ok(Self::Identity),
            other => Err(Error::InvalidConfig(format!(
                "unsupported activation `{other}`; expected `softmax`, `sigmoid`, or `identity`"
            ))),
        }
    }
}

/// Explicit input feature format (never auto-detected).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FeatureFormat {
    /// Single-sample 5-column TSV directly from `moonwater.mod-pileup-to-features` (`feature_id\tvalue\tobserved\tvalid_cov\tmod_count`).
    #[default]
    FeatureTsv,
    /// Multi-sample headered wide TSV (`sample_id\t<f1>\t<f2>...`, with `NA` or `.` for unobserved entries).
    WideTsv,
}

impl FeatureFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FeatureTsv => "feature_tsv",
            Self::WideTsv => "wide_tsv",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "feature_tsv" => Ok(Self::FeatureTsv),
            "wide_tsv" => Ok(Self::WideTsv),
            other => Err(Error::InvalidConfig(format!(
                "unsupported format `{other}`; expected `feature_tsv` or `wide_tsv`"
            ))),
        }
    }
}

/// Scientific configuration (`schema.moonwater.linear-infer.v1`).
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub mode: ModelMode,
    pub format: FeatureFormat,
    pub weight_tensor: String,
    pub bias_tensor: Option<String>,
    pub activation: Activation,
    pub renormalize_missing: bool,
    pub temperature: f64,
    pub normalize_weights: bool,
    pub nnls_max_iterations: usize,
    pub feature_names: Option<Vec<String>>,
    pub class_labels: Option<Vec<String>>,
    pub sample_id: String,
    pub min_observed_features: Option<usize>,
    pub min_observed_fraction: Option<f64>,
    pub min_top_probability: Option<f64>,
    pub min_top_margin: Option<f64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: ModelMode::Linear,
            format: FeatureFormat::FeatureTsv,
            weight_tensor: "weight".to_string(),
            bias_tensor: Some("bias".to_string()),
            activation: Activation::Softmax,
            renormalize_missing: true,
            temperature: 1.0,
            normalize_weights: true,
            nnls_max_iterations: 1000,
            feature_names: None,
            class_labels: None,
            sample_id: "sample_1".to_string(),
            min_observed_features: None,
            min_observed_fraction: None,
            min_top_probability: None,
            min_top_margin: None,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        if self.weight_tensor.is_empty() {
            return Err(Error::InvalidConfig(
                "`weightTensor` must be non-empty".to_string(),
            ));
        }
        if !self.temperature.is_finite() || self.temperature <= 0.0 {
            return Err(Error::InvalidConfig(
                "`temperature` must be finite and > 0".to_string(),
            ));
        }
        if self.nnls_max_iterations == 0 {
            return Err(Error::InvalidConfig(
                "`nnlsMaxIterations` must be >= 1".to_string(),
            ));
        }
        if self.sample_id.is_empty() {
            return Err(Error::InvalidConfig(
                "`sampleId` must be non-empty".to_string(),
            ));
        }
        if let Some(ref names) = self.feature_names {
            if names.is_empty() {
                return Err(Error::InvalidConfig(
                    "`featureNames` must be non-empty when specified".to_string(),
                ));
            }
            let mut seen = HashSet::with_capacity(names.len());
            for n in names {
                if n.is_empty() || !seen.insert(n.as_str()) {
                    return Err(Error::InvalidConfig(
                        "`featureNames` must contain unique non-empty identifiers".to_string(),
                    ));
                }
            }
        }
        if let Some(ref labels) = self.class_labels {
            if labels.is_empty() {
                return Err(Error::InvalidConfig(
                    "`classLabels` must be non-empty when specified".to_string(),
                ));
            }
        }
        if let Some(f) = self.min_observed_fraction {
            if !f.is_finite() || !(0.0..=1.0).contains(&f) {
                return Err(Error::InvalidConfig(
                    "`minObservedFraction` must be finite in [0.0, 1.0]".to_string(),
                ));
            }
        }
        if let Some(p) = self.min_top_probability {
            if !p.is_finite() || !(0.0..=1.0).contains(&p) {
                return Err(Error::InvalidConfig(
                    "`minTopProbability` must be finite in [0.0, 1.0]".to_string(),
                ));
            }
        }
        if let Some(m) = self.min_top_margin {
            if !m.is_finite() || !(0.0..=1.0).contains(&m) {
                return Err(Error::InvalidConfig(
                    "`minTopMargin` must be finite in [0.0, 1.0]".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// Non-scientific execution limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_header_bytes: usize,
    pub max_model_bytes: usize,
    pub max_input_bytes: usize,
    pub max_line_bytes: usize,
    pub max_records: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: 4 * 1024 * 1024,
            max_model_bytes: 256 * 1024 * 1024,
            max_input_bytes: 256 * 1024 * 1024,
            max_line_bytes: 4 * 1024 * 1024,
            max_records: 1_000_000,
        }
    }
}

impl Limits {
    pub const fn new(
        max_header_bytes: usize,
        max_model_bytes: usize,
        max_input_bytes: usize,
        max_line_bytes: usize,
        max_records: usize,
    ) -> Self {
        Self {
            max_header_bytes,
            max_model_bytes,
            max_input_bytes,
            max_line_bytes,
            max_records,
        }
    }
}

/// Structured PHI-safe error type.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    CompressedInput {
        port: &'static str,
        format: &'static str,
    },
    InvalidModel(String),
    InvalidFeatures {
        line: usize,
        detail: String,
    },
    NonFiniteFeature {
        line: usize,
    },
    DimensionMismatch(String),
    LimitExceeded(String),
    Io(io::Error),
}

impl Error {
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::CompressedInput { .. } => "compressed_input",
            Self::InvalidModel(_) => "invalid_model",
            Self::InvalidFeatures { .. } => "invalid_features",
            Self::NonFiniteFeature { .. } => "non_finite_feature",
            Self::DimensionMismatch(_) => "dimension_mismatch",
            Self::LimitExceeded(_) => "limit_exceeded",
            Self::Io(_) => "io_error",
        }
    }

    pub const fn is_config(&self) -> bool {
        matches!(self, Self::InvalidConfig(_))
    }

    pub const fn is_limit(&self) -> bool {
        matches!(self, Self::LimitExceeded(_) | Self::Io(_))
    }

    pub const fn line(&self) -> Option<u64> {
        match self {
            Self::InvalidFeatures { line, .. } | Self::NonFiniteFeature { line } => {
                Some(*line as u64)
            }
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Self::CompressedInput { port, format } => write!(
                f,
                "compressed {format} stream rejected on port `{port}`; decompress explicitly"
            ),
            Self::InvalidModel(msg) => write!(f, "invalid safetensors model: {msg}"),
            Self::InvalidFeatures { line, detail } => {
                write!(f, "invalid feature table at line {line}: {detail}")
            }
            Self::NonFiniteFeature { line } => {
                write!(f, "non-finite (NaN/Inf) feature value at line {line}")
            }
            Self::DimensionMismatch(msg) => write!(f, "feature/model dimension mismatch: {msg}"),
            Self::LimitExceeded(msg) => write!(f, "execution limit exceeded: {msg}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// One evaluated sample prediction.
#[derive(Debug, Clone, PartialEq)]
pub struct SamplePrediction {
    pub sample_id: String,
    pub observed_features: usize,
    pub total_features: usize,
    pub observed_fraction: f64,
    pub logits: Option<Vec<f64>>,
    pub probabilities: Vec<f64>,
    pub raw_weights: Option<Vec<f64>>,
    pub residual_l2: Option<f64>,
    pub abstain: bool,
    pub abstain_reasons: Vec<&'static str>,
    pub predicted_index: Option<usize>,
    pub predicted_class: Option<String>,
    pub top_probability: f64,
    pub top_margin: f64,
}

/// Complete prediction report.
#[derive(Debug, Clone, PartialEq)]
pub struct InferenceReport {
    pub model_sha256: String,
    pub mode: ModelMode,
    pub activation: Activation,
    pub input_dim: usize,
    pub output_dim: usize,
    pub sample_count: usize,
    pub predictions: Vec<SamplePrediction>,
}

impl InferenceReport {
    /// Emit deterministic canonical JSON with trailing `\n` (identical across CLI & WASM).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::new();
        out.push('{');
        let _ = write!(
            out,
            "\"activation\":\"{}\",\"inputDim\":{},\"mode\":\"{}\",\"modelSha256\":\"{}\",\"outputDim\":{},\"predictions\":[",
            self.activation.as_str(),
            self.input_dim,
            self.mode.as_str(),
            self.model_sha256,
            self.output_dim
        );
        for (i, pred) in self.predictions.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('{');
            let _ = write!(out, "\"abstain\":{},\"abstainReasons\":[", pred.abstain);
            for (r_i, reason) in pred.abstain_reasons.iter().enumerate() {
                if r_i > 0 {
                    out.push(',');
                }
                write_json_str(&mut out, reason);
            }
            out.push(']');
            if let Some(ref logits) = pred.logits {
                out.push_str(",\"logits\":[");
                for (j, &v) in logits.iter().enumerate() {
                    if j > 0 {
                        out.push(',');
                    }
                    out.push_str(&format_f64_6dp(v));
                }
                out.push(']');
            }
            let _ = write!(
                out,
                ",\"observedFeatures\":{},\"observedFraction\":{},\"predictedClass\":",
                pred.observed_features,
                format_f64_6dp(pred.observed_fraction)
            );
            match &pred.predicted_class {
                Some(lbl) => write_json_str(&mut out, lbl),
                None => out.push_str("null"),
            }
            out.push_str(",\"predictedIndex\":");
            match pred.predicted_index {
                Some(idx) => {
                    let _ = write!(out, "{idx}");
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"probabilities\":[");
            for (j, &v) in pred.probabilities.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                out.push_str(&format_f64_6dp(v));
            }
            out.push(']');
            if let Some(ref rw) = pred.raw_weights {
                out.push_str(",\"rawWeights\":[");
                for (j, &v) in rw.iter().enumerate() {
                    if j > 0 {
                        out.push(',');
                    }
                    out.push_str(&format_f64_6dp(v));
                }
                out.push(']');
            }
            if let Some(res) = pred.residual_l2 {
                out.push_str(",\"residualL2\":");
                out.push_str(&format_f64_6dp(res));
            }
            out.push_str(",\"sampleId\":");
            write_json_str(&mut out, &pred.sample_id);
            let _ = write!(
                out,
                ",\"topMargin\":{},\"topProbability\":{},\"totalFeatures\":{}}}",
                format_f64_6dp(pred.top_margin),
                format_f64_6dp(pred.top_probability),
                pred.total_features
            );
        }
        let _ = writeln!(
            out,
            "],\"sampleCount\":{},\"scientificValidation\":\"not-provided\"}}",
            self.sample_count
        );
        out.into_bytes()
    }
}

/// Format finite `f64` to 6 decimal places using round-half-to-even (`-0.000000` -> `0.000000`).
pub fn format_f64_6dp(val: f64) -> String {
    let scaled = val * 1_000_000.0;
    let rounded = scaled.round_ties_even();
    let v = rounded / 1_000_000.0;
    let normalized = if v == 0.0 { 0.0 } else { v };
    format!("{normalized:.6}")
}

fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn detect_compressed_magic(buf: &[u8]) -> Option<&'static str> {
    if buf.len() >= 2 && buf[0] == 0x1f && buf[1] == 0x8b {
        return Some("gzip/BGZF");
    }
    if buf.len() >= 4 && buf[0] == 0x28 && buf[1] == 0xb5 && buf[2] == 0x2f && buf[3] == 0xfd {
        return Some("zstd");
    }
    if buf.len() >= 3 && &buf[..3] == b"BZh" {
        return Some("bzip2");
    }
    if buf.len() >= 6 && &buf[..6] == b"\xfd7zXZ\x00" {
        return Some("xz");
    }
    None
}

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256 (0 external dependencies)
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for block in padded.chunks_exact(64) {
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let off = i * 4;
            *word =
                u32::from_be_bytes([block[off], block[off + 1], block[off + 2], block[off + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut hex = String::with_capacity(64);
    for word in h {
        let _ = write!(hex, "{word:08x}");
    }
    hex
}

// ============================================================================
// Strict Safetensors Parser (F32 / F64)
// ============================================================================

#[derive(Debug, Clone)]
struct Tensor {
    shape: Vec<usize>,
    values: Vec<f64>,
}

#[derive(Debug, Clone)]
struct CompiledModel {
    model_sha256: String,
    input_dim: usize,
    output_dim: usize,
    /// In `Linear` mode: `[C, D]` row-major; in `Nnls` mode: `[D, K]` row-major.
    weights: Vec<f64>,
    /// In `Linear` mode: `[C]`; empty in `Nnls` mode.
    bias: Vec<f64>,
}

fn parse_safetensors_model(
    raw: &[u8],
    config: &Config,
    limits: &Limits,
) -> Result<CompiledModel, Error> {
    if raw.len() > limits.max_model_bytes {
        return Err(Error::LimitExceeded(format!(
            "model exceeds max_model_bytes ({})",
            limits.max_model_bytes
        )));
    }
    if raw.len() < 8 {
        return Err(Error::InvalidModel(
            "safetensors file is shorter than 8-byte header length prefix".to_string(),
        ));
    }
    let header_len_u64 = u64::from_le_bytes(raw[..8].try_into().unwrap());
    let header_len = usize::try_from(header_len_u64).map_err(|_| {
        Error::InvalidModel("safetensors header length overflows usize".to_string())
    })?;
    if header_len == 0 || header_len > limits.max_header_bytes {
        return Err(Error::InvalidModel(format!(
            "safetensors header length {header_len} out of allowed bounds (1..={})",
            limits.max_header_bytes
        )));
    }
    let data_start = 8usize
        .checked_add(header_len)
        .ok_or_else(|| Error::InvalidModel("safetensors header offset overflow".to_string()))?;
    if data_start > raw.len() {
        return Err(Error::InvalidModel(
            "safetensors header length exceeds total file size".to_string(),
        ));
    }
    let header_bytes = &raw[8..data_start];
    let payload = &raw[data_start..];

    let mut parser = JsonParser::new(header_bytes);
    let root = parser
        .parse_val(0)
        .map_err(|e| Error::InvalidModel(format!("malformed safetensors JSON header: {e}")))?;
    parser.skip_ws();
    if parser.pos != header_bytes.len() {
        return Err(Error::InvalidModel(
            "trailing bytes in safetensors JSON header".to_string(),
        ));
    }
    let header_map = match root {
        JsonVal::Obj(m) => m,
        _ => {
            return Err(Error::InvalidModel(
                "safetensors header must be a JSON object".to_string(),
            ))
        }
    };

    let extract_tensor = |name: &str| -> Result<Tensor, Error> {
        let entry = header_map
            .get(name)
            .ok_or_else(|| Error::InvalidModel(format!("missing tensor `{name}`")))?;
        let obj = match entry {
            JsonVal::Obj(m) => m,
            _ => {
                return Err(Error::InvalidModel(format!(
                    "tensor `{name}` header entry must be a JSON object"
                )))
            }
        };
        let dtype = match obj.get("dtype") {
            Some(JsonVal::Str(s)) => s.as_str(),
            _ => {
                return Err(Error::InvalidModel(format!(
                    "tensor `{name}` missing string `dtype`"
                )))
            }
        };
        let elem_bytes = match dtype {
            "F32" => 4usize,
            "F64" => 8usize,
            other => {
                return Err(Error::InvalidModel(format!(
                    "unsupported dtype `{other}` for tensor `{name}`; expected `F32` or `F64`"
                )))
            }
        };
        let shape_arr = match obj.get("shape") {
            Some(JsonVal::Arr(a)) => a,
            _ => {
                return Err(Error::InvalidModel(format!(
                    "tensor `{name}` missing `shape` array"
                )))
            }
        };
        let mut shape = Vec::with_capacity(shape_arr.len());
        let mut num_elems: usize = 1;
        for item in shape_arr {
            match item {
                JsonVal::Num(_, Some(u)) => {
                    let dim = usize::try_from(*u).map_err(|_| {
                        Error::InvalidModel(format!("tensor `{name}` dimension overflow"))
                    })?;
                    if dim == 0 {
                        return Err(Error::InvalidModel(format!(
                            "tensor `{name}` has zero dimension"
                        )));
                    }
                    shape.push(dim);
                    num_elems = num_elems.checked_mul(dim).ok_or_else(|| {
                        Error::InvalidModel(format!("tensor `{name}` element count overflow"))
                    })?;
                }
                _ => {
                    return Err(Error::InvalidModel(format!(
                        "tensor `{name}` shape dimensions must be positive integers"
                    )))
                }
            }
        }
        let offsets = match obj.get("data_offsets") {
            Some(JsonVal::Arr(a)) if a.len() == 2 => a,
            _ => {
                return Err(Error::InvalidModel(format!(
                    "tensor `{name}` missing 2-element `data_offsets`"
                )))
            }
        };
        let start = match &offsets[0] {
            JsonVal::Num(_, Some(u)) => usize::try_from(*u).map_err(|_| {
                Error::InvalidModel(format!("tensor `{name}` start offset overflow"))
            })?,
            _ => {
                return Err(Error::InvalidModel(format!(
                    "tensor `{name}` invalid start data_offset"
                )))
            }
        };
        let end = match &offsets[1] {
            JsonVal::Num(_, Some(u)) => usize::try_from(*u)
                .map_err(|_| Error::InvalidModel(format!("tensor `{name}` end offset overflow")))?,
            _ => {
                return Err(Error::InvalidModel(format!(
                    "tensor `{name}` invalid end data_offset"
                )))
            }
        };
        let expected_bytes = num_elems
            .checked_mul(elem_bytes)
            .ok_or_else(|| Error::InvalidModel(format!("tensor `{name}` byte size overflow")))?;
        if start > end || end > payload.len() || (end - start) != expected_bytes {
            return Err(Error::InvalidModel(format!(
                "tensor `{name}` data_offsets [{start}, {end}] invalid for {expected_bytes} bytes (payload len {})",
                payload.len()
            )));
        }
        let slice = &payload[start..end];
        let mut values = Vec::with_capacity(num_elems);
        if elem_bytes == 4 {
            for chunk in slice.chunks_exact(4) {
                let v = f64::from(f32::from_le_bytes(chunk.try_into().unwrap()));
                if !v.is_finite() {
                    return Err(Error::InvalidModel(format!(
                        "tensor `{name}` contains non-finite (NaN/Inf) weight"
                    )));
                }
                values.push(v);
            }
        } else {
            for chunk in slice.chunks_exact(8) {
                let v = f64::from_le_bytes(chunk.try_into().unwrap());
                if !v.is_finite() {
                    return Err(Error::InvalidModel(format!(
                        "tensor `{name}` contains non-finite (NaN/Inf) weight"
                    )));
                }
                values.push(v);
            }
        }
        Ok(Tensor { shape, values })
    };

    let w_tensor = extract_tensor(&config.weight_tensor)?;
    if w_tensor.shape.len() != 2 {
        return Err(Error::InvalidModel(format!(
            "tensor `{}` must be 2D, got shape {:?}",
            config.weight_tensor, w_tensor.shape
        )));
    }

    let (input_dim, output_dim, bias) = match config.mode {
        ModelMode::Linear => {
            let out_dim = w_tensor.shape[0];
            let in_dim = w_tensor.shape[1];
            let bias_vec = if let Some(ref b_name) = config.bias_tensor {
                let b_tensor = extract_tensor(b_name)?;
                if b_tensor.shape != [out_dim] {
                    return Err(Error::InvalidModel(format!(
                        "bias tensor `{b_name}` shape {:?} does not match [{out_dim}]",
                        b_tensor.shape
                    )));
                }
                b_tensor.values
            } else {
                vec![0.0; out_dim]
            };
            (in_dim, out_dim, bias_vec)
        }
        ModelMode::Nnls => {
            // Signature matrix A has shape [D, K]: D features x K cell types / signatures.
            let in_dim = w_tensor.shape[0];
            let out_dim = w_tensor.shape[1];
            (in_dim, out_dim, Vec::new())
        }
    };

    if let Some(ref names) = config.feature_names {
        if names.len() != input_dim {
            return Err(Error::DimensionMismatch(format!(
                "config.featureNames length ({}) does not match model inputDim ({input_dim})",
                names.len()
            )));
        }
    }
    if let Some(ref labels) = config.class_labels {
        if labels.len() != output_dim {
            return Err(Error::DimensionMismatch(format!(
                "config.classLabels length ({}) does not match model outputDim ({output_dim})",
                labels.len()
            )));
        }
    }

    Ok(CompiledModel {
        model_sha256: sha256_hex(raw),
        input_dim,
        output_dim,
        weights: w_tensor.values,
        bias,
    })
}

// ============================================================================
// Deterministic Linear / Softmax / Sigmoid & Lawson-Hanson Active-Set NNLS
// ============================================================================

/// Deterministic Gaussian elimination with partial pivoting (strict `>` tie-breaking).
fn solve_linear_system(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    if n == 0 {
        return Some(Vec::new());
    }
    for col in 0..n {
        let mut pivot_row = col;
        let mut max_abs = a[col][col].abs();
        for (r, row) in a.iter().enumerate().skip(col + 1) {
            let v = row[col].abs();
            if v > max_abs {
                max_abs = v;
                pivot_row = r;
            }
        }
        if max_abs <= NNLS_PIVOT_EPS || !max_abs.is_finite() {
            return None;
        }
        if pivot_row != col {
            a.swap(col, pivot_row);
            b.swap(col, pivot_row);
        }
        let pivot = a[col][col];
        let (top, bottom) = a.split_at_mut(col + 1);
        let pivot_vals = &top[col];
        for (offset, row) in bottom.iter_mut().enumerate() {
            let r = col + 1 + offset;
            let factor = row[col] / pivot;
            row[col] = 0.0;
            for (dst, &pv) in row[(col + 1)..n].iter_mut().zip(&pivot_vals[(col + 1)..n]) {
                *dst -= factor * pv;
            }
            b[r] -= factor * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for r in (0..n).rev() {
        let mut sum = b[r];
        for c in (r + 1)..n {
            sum -= a[r][c] * x[c];
        }
        let val = sum / a[r][r];
        if !val.is_finite() {
            return None;
        }
        x[r] = val;
    }
    Some(x)
}

/// Deterministic Lawson-Hanson active-set NNLS: `min_{w >= 0} ||A_obs w - y_obs||_2^2`.
///
/// `a_full` is row-major `[D, K]`, `obs_rows` lists observed row indices in ascending order.
pub fn solve_nnls_observed(
    a_full: &[f64],
    k: usize,
    obs_rows: &[usize],
    y_obs: &[f64],
    max_iter: usize,
) -> (Vec<f64>, f64) {
    if obs_rows.is_empty() || k == 0 {
        return (vec![0.0; k], 0.0);
    }
    let m = obs_rows.len();
    let mut w = vec![0.0; k];
    let mut passive = vec![false; k];

    // Precompute A^T A (K x K) and A^T y (K) over observed rows.
    let mut ata = vec![vec![0.0; k]; k];
    let mut aty = vec![0.0; k];
    for (&row_idx, &yv) in obs_rows.iter().zip(y_obs.iter()) {
        let row = &a_full[row_idx * k..(row_idx + 1) * k];
        for c in 0..k {
            aty[c] += row[c] * yv;
            for c2 in 0..k {
                ata[c][c2] += row[c] * row[c2];
            }
        }
    }

    let mut total_iters = 0usize;
    while total_iters < max_iter {
        total_iters += 1;
        // Gradient g = A^T (y - A w) = A^T y - (A^T A) w
        let mut best_j: Option<usize> = None;
        let mut best_g = NNLS_GRAD_TOL;
        for j in 0..k {
            if passive[j] {
                continue;
            }
            let mut ataw_j = 0.0;
            for c in 0..k {
                ataw_j += ata[j][c] * w[c];
            }
            let g_j = aty[j] - ataw_j;
            // Strict `>` guarantees deterministic lowest-index tie-breaking.
            if g_j > best_g {
                best_g = g_j;
                best_j = Some(j);
            }
        }
        let Some(enter_j) = best_j else {
            break;
        };
        passive[enter_j] = true;

        loop {
            let p_indices: Vec<usize> = (0..k).filter(|&j| passive[j]).collect();
            let p_len = p_indices.len();
            let mut sub_a = vec![vec![0.0; p_len]; p_len];
            let mut sub_b = vec![0.0; p_len];
            for (r, &ri) in p_indices.iter().enumerate() {
                sub_b[r] = aty[ri];
                for (c, &ci) in p_indices.iter().enumerate() {
                    sub_a[r][c] = ata[ri][ci];
                }
            }
            let Some(s_p) = solve_linear_system(sub_a, sub_b) else {
                passive[enter_j] = false;
                break;
            };
            let mut s = vec![0.0; k];
            for (&pi, &sv) in p_indices.iter().zip(s_p.iter()) {
                s[pi] = sv;
            }
            let all_pos = p_indices.iter().all(|&pi| s[pi] > 0.0);
            if all_pos {
                w = s;
                break;
            }
            let mut alpha = f64::INFINITY;
            for &pi in &p_indices {
                if s[pi] <= 0.0 {
                    let denom = w[pi] - s[pi];
                    if denom > 0.0 {
                        let cand = w[pi] / denom;
                        if cand < alpha {
                            alpha = cand;
                        }
                    }
                }
            }
            if !alpha.is_finite() {
                passive[enter_j] = false;
                break;
            }
            for &pi in &p_indices {
                w[pi] += alpha * (s[pi] - w[pi]);
                if w[pi] <= NNLS_PIVOT_EPS {
                    w[pi] = 0.0;
                    passive[pi] = false;
                }
            }
            total_iters += 1;
            if total_iters >= max_iter {
                break;
            }
        }
    }

    // Clamp tiny negatives and compute exact L2 residual ||A_obs w - y_obs||_2.
    for v in &mut w {
        if *v < 0.0 {
            *v = 0.0;
        }
    }
    let mut sq_err = 0.0;
    for r in 0..m {
        let row_idx = obs_rows[r];
        let row = &a_full[row_idx * k..(row_idx + 1) * k];
        let mut pred = 0.0;
        for c in 0..k {
            pred += row[c] * w[c];
        }
        let diff = pred - y_obs[r];
        sq_err += diff * diff;
    }
    (w, sq_err.sqrt())
}

fn evaluate_sample(
    model: &CompiledModel,
    config: &Config,
    sample_id: String,
    values: &[f64],
    observed: &[bool],
) -> SamplePrediction {
    let total_features = model.input_dim;
    let obs_indices: Vec<usize> = observed
        .iter()
        .enumerate()
        .filter_map(|(j, &is_obs)| is_obs.then_some(j))
        .collect();
    let observed_features = obs_indices.len();
    let observed_fraction = (observed_features as f64) / (total_features as f64);

    let (logits, probabilities, raw_weights, residual_l2) = match config.mode {
        ModelMode::Linear => {
            let scale = if config.renormalize_missing && observed_features > 0 {
                (total_features as f64) / (observed_features as f64)
            } else {
                1.0
            };
            let mut logits = Vec::with_capacity(model.output_dim);
            for c in 0..model.output_dim {
                let row_off = c * total_features;
                let mut dot = 0.0;
                for &j in &obs_indices {
                    dot += model.weights[row_off + j] * values[j];
                }
                let scaled = dot * scale + model.bias[c];
                logits.push(scaled / config.temperature);
            }
            let probs = match config.activation {
                Activation::Identity => logits.clone(),
                Activation::Sigmoid => logits.iter().map(|&z| 1.0 / (1.0 + (-z).exp())).collect(),
                Activation::Softmax => {
                    let max_z = logits.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                    let exps: Vec<f64> = logits.iter().map(|&z| (z - max_z).exp()).collect();
                    let sum: f64 = exps.iter().sum();
                    exps.into_iter().map(|e| e / sum).collect()
                }
            };
            (Some(logits), probs, None, None)
        }
        ModelMode::Nnls => {
            let y_obs: Vec<f64> = obs_indices.iter().map(|&j| values[j]).collect();
            let (raw_w, res_l2) = solve_nnls_observed(
                &model.weights,
                model.output_dim,
                &obs_indices,
                &y_obs,
                config.nnls_max_iterations,
            );
            let probs = if config.normalize_weights {
                let sum: f64 = raw_w.iter().sum();
                if sum > 0.0 {
                    raw_w.iter().map(|&v| v / sum).collect()
                } else {
                    vec![0.0; raw_w.len()]
                }
            } else {
                raw_w.clone()
            };
            (None, probs, Some(raw_w), Some(res_l2))
        }
    };

    // Lowest-index argmax tie-breaking.
    let mut top_idx = 0usize;
    let mut top_prob = probabilities[0];
    for (idx, &p) in probabilities.iter().enumerate().skip(1) {
        if p > top_prob {
            top_prob = p;
            top_idx = idx;
        }
    }
    let top_margin = if probabilities.len() >= 2 {
        let mut second = f64::NEG_INFINITY;
        for (idx, &p) in probabilities.iter().enumerate() {
            if idx != top_idx && p > second {
                second = p;
            }
        }
        (top_prob - second).max(0.0)
    } else {
        top_prob
    };

    let mut abstain_reasons: Vec<&'static str> = Vec::new();
    if let Some(min_f) = config.min_observed_features {
        if observed_features < min_f {
            abstain_reasons.push("insufficient_observed_features");
        }
    }
    if let Some(min_frac) = config.min_observed_fraction {
        if observed_fraction < min_frac {
            abstain_reasons.push("insufficient_observed_fraction");
        }
    }
    if let Some(min_p) = config.min_top_probability {
        if top_prob < min_p {
            abstain_reasons.push("low_top_probability");
        }
    }
    if let Some(min_m) = config.min_top_margin {
        if top_margin < min_m {
            abstain_reasons.push("low_top_margin");
        }
    }

    let abstain = !abstain_reasons.is_empty();
    let (predicted_index, predicted_class) = if abstain {
        (None, None)
    } else {
        let lbl = config
            .class_labels
            .as_ref()
            .map(|v| v[top_idx].clone())
            .unwrap_or_else(|| format!("class_{top_idx}"));
        (Some(top_idx), Some(lbl))
    };

    SamplePrediction {
        sample_id,
        observed_features,
        total_features,
        observed_fraction,
        logits,
        probabilities,
        raw_weights,
        residual_l2,
        abstain,
        abstain_reasons,
        predicted_index,
        predicted_class,
        top_probability: top_prob,
        top_margin,
    }
}

// ============================================================================
// Streaming Session (`moonwater-stream-v1`, port order `["model", "features"]`)
// ============================================================================

/// Stateful streaming inference runner (`moonwater-stream-v1`).
pub struct LinearInferStream {
    config: Config,
    limits: Limits,
    model_buf: Vec<u8>,
    model_done: bool,
    compiled: Option<CompiledModel>,
    feat_buf: Vec<u8>,
    feat_bytes_seen: usize,
    feat_magic: Vec<u8>,
    feat_magic_checked: bool,
    feat_line_no: usize,
    feat_done: bool,
    // FeatureTsv accumulator (single sample)
    feature_name_to_idx: Option<HashMap<String, usize>>,
    single_values: Vec<f64>,
    single_observed: Vec<bool>,
    single_seen: Vec<bool>,
    single_rows: usize,
    // WideTsv state (multi-sample streaming)
    wide_col_map: Option<Vec<Option<usize>>>,
    predictions: Vec<SamplePrediction>,
}

impl LinearInferStream {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            config,
            limits,
            model_buf: Vec::new(),
            model_done: false,
            compiled: None,
            feat_buf: Vec::new(),
            feat_bytes_seen: 0,
            feat_magic: Vec::new(),
            feat_magic_checked: false,
            feat_line_no: 0,
            feat_done: false,
            feature_name_to_idx: None,
            single_values: Vec::new(),
            single_observed: Vec::new(),
            single_seen: Vec::new(),
            single_rows: 0,
            wide_col_map: None,
            predictions: Vec::new(),
        })
    }

    pub fn push_model(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.model_done {
            return Err(Error::InvalidConfig(
                "received bytes on `model` after port ended".to_string(),
            ));
        }
        if self.model_buf.len().saturating_add(chunk.len()) > self.limits.max_model_bytes {
            return Err(Error::LimitExceeded(format!(
                "model exceeds max_model_bytes ({})",
                self.limits.max_model_bytes
            )));
        }
        self.model_buf.extend_from_slice(chunk);
        Ok(())
    }

    pub fn end_model(&mut self) -> Result<(), Error> {
        if self.model_done {
            return Ok(());
        }
        let raw = std::mem::take(&mut self.model_buf);
        let compiled = parse_safetensors_model(&raw, &self.config, &self.limits)?;
        let d = compiled.input_dim;
        if let Some(ref names) = self.config.feature_names {
            let mut map = HashMap::with_capacity(names.len());
            for (i, n) in names.iter().enumerate() {
                map.insert(n.clone(), i);
            }
            self.feature_name_to_idx = Some(map);
        }
        self.single_values = vec![0.0; d];
        self.single_observed = vec![false; d];
        self.single_seen = vec![false; d];
        self.compiled = Some(compiled);
        self.model_done = true;
        Ok(())
    }

    pub fn push_features(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if !self.model_done {
            return Err(Error::InvalidConfig(
                "port `model` must be ended before pushing `features`".to_string(),
            ));
        }
        if self.feat_done {
            return Err(Error::InvalidConfig(
                "received bytes on `features` after port ended".to_string(),
            ));
        }
        if chunk.is_empty() {
            return Ok(());
        }
        self.feat_bytes_seen = self.feat_bytes_seen.saturating_add(chunk.len());
        if self.feat_bytes_seen > self.limits.max_input_bytes {
            return Err(Error::LimitExceeded(format!(
                "features exceed max_input_bytes ({})",
                self.limits.max_input_bytes
            )));
        }
        if !self.feat_magic_checked {
            let need = MAGIC_LEN.saturating_sub(self.feat_magic.len());
            let take = need.min(chunk.len());
            self.feat_magic.extend_from_slice(&chunk[..take]);
            if self.feat_magic.len() >= MAGIC_LEN {
                self.feat_magic_checked = true;
                if let Some(fmt) = detect_compressed_magic(&self.feat_magic) {
                    return Err(Error::CompressedInput {
                        port: "features",
                        format: fmt,
                    });
                }
            }
        }

        let mut start = 0usize;
        while start < chunk.len() {
            if let Some(rel) = chunk[start..].iter().position(|&b| b == b'\n') {
                let end = start + rel;
                let part = &chunk[start..end];
                if self.feat_buf.len().saturating_add(part.len()) > self.limits.max_line_bytes {
                    return Err(Error::LimitExceeded(format!(
                        "feature line exceeds max_line_bytes ({})",
                        self.limits.max_line_bytes
                    )));
                }
                if self.feat_buf.is_empty() {
                    self.process_feature_line(part)?;
                } else {
                    self.feat_buf.extend_from_slice(part);
                    let line = std::mem::take(&mut self.feat_buf);
                    self.process_feature_line(&line)?;
                }
                start = end + 1;
            } else {
                let rem = &chunk[start..];
                if self.feat_buf.len().saturating_add(rem.len()) > self.limits.max_line_bytes {
                    return Err(Error::LimitExceeded(format!(
                        "feature line exceeds max_line_bytes ({})",
                        self.limits.max_line_bytes
                    )));
                }
                self.feat_buf.extend_from_slice(rem);
                break;
            }
        }
        Ok(())
    }

    pub fn end_features(&mut self) -> Result<(), Error> {
        if !self.model_done {
            return Err(Error::InvalidConfig(
                "port `model` must be ended before ending `features`".to_string(),
            ));
        }
        if self.feat_done {
            return Ok(());
        }
        if !self.feat_magic_checked {
            self.feat_magic_checked = true;
            if let Some(fmt) = detect_compressed_magic(&self.feat_magic) {
                return Err(Error::CompressedInput {
                    port: "features",
                    format: fmt,
                });
            }
        }
        if !self.feat_buf.is_empty() {
            let line = std::mem::take(&mut self.feat_buf);
            self.process_feature_line(&line)?;
        }
        self.feat_done = true;
        Ok(())
    }

    fn process_feature_line(&mut self, raw: &[u8]) -> Result<(), Error> {
        let stripped = raw.strip_suffix(b"\r").unwrap_or(raw);
        self.feat_line_no += 1;
        let line_no = self.feat_line_no;
        if stripped.is_empty() {
            return Err(Error::InvalidFeatures {
                line: line_no,
                detail: "unexpected empty line in feature table".to_string(),
            });
        }
        let text = std::str::from_utf8(stripped).map_err(|_| Error::InvalidFeatures {
            line: line_no,
            detail: "feature line is not valid UTF-8".to_string(),
        })?;
        let cols: Vec<&str> = text.split('\t').collect();

        match self.config.format {
            FeatureFormat::FeatureTsv => {
                if line_no == 1 {
                    if cols.len() < 3
                        || cols[0] != "feature_id"
                        || cols[1] != "value"
                        || cols[2] != "observed"
                    {
                        return Err(Error::InvalidFeatures {
                            line: 1,
                            detail: "expected `feature_tsv` header starting with `feature_id\\tvalue\\tobserved`".to_string(),
                        });
                    }
                    return Ok(());
                }
                if cols.len() < 3 {
                    return Err(Error::InvalidFeatures {
                        line: line_no,
                        detail: "expected at least 3 tab-separated columns (`feature_id`, `value`, `observed`)".to_string(),
                    });
                }
                let model = self.compiled.as_ref().unwrap();
                let feat_id = cols[0];
                let val_s = cols[1];
                let obs_s = cols[2];
                let obs = match obs_s {
                    "1" => true,
                    "0" => false,
                    _ => {
                        return Err(Error::InvalidFeatures {
                            line: line_no,
                            detail: "`observed` column must be `0` or `1`".to_string(),
                        })
                    }
                };
                let target_idx = if let Some(ref map) = self.feature_name_to_idx {
                    let Some(&idx) = map.get(feat_id) else {
                        return Ok(()); // Extra features outside model's `featureNames` are ignored cleanly.
                    };
                    idx
                } else {
                    let idx = self.single_rows;
                    if idx >= model.input_dim {
                        return Err(Error::DimensionMismatch(format!(
                            "feature_tsv row count exceeds model inputDim ({})",
                            model.input_dim
                        )));
                    }
                    idx
                };
                if self.single_seen[target_idx] {
                    return Err(Error::InvalidFeatures {
                        line: line_no,
                        detail: "duplicate feature row for model input index".to_string(),
                    });
                }
                self.single_seen[target_idx] = true;
                self.single_rows += 1;
                if obs {
                    let v: f64 = val_s.parse().map_err(|_| Error::InvalidFeatures {
                        line: line_no,
                        detail: "invalid numeric feature value".to_string(),
                    })?;
                    if !v.is_finite() {
                        return Err(Error::NonFiniteFeature { line: line_no });
                    }
                    self.single_values[target_idx] = v;
                    self.single_observed[target_idx] = true;
                }
                Ok(())
            }
            FeatureFormat::WideTsv => {
                let model = self.compiled.as_ref().unwrap();
                if line_no == 1 {
                    if cols.len() < 2 || cols[0] != "sample_id" {
                        return Err(Error::InvalidFeatures {
                            line: 1,
                            detail: "expected `wide_tsv` header `sample_id\\t<f1>\\t...`"
                                .to_string(),
                        });
                    }
                    let header_feats = &cols[1..];
                    let col_map: Vec<Option<usize>> =
                        if let Some(ref map) = self.feature_name_to_idx {
                            let mut seen = vec![false; model.input_dim];
                            let mut mapping = Vec::with_capacity(header_feats.len());
                            for &col_name in header_feats {
                                if let Some(&idx) = map.get(col_name) {
                                    if seen[idx] {
                                        return Err(Error::InvalidFeatures {
                                            line: 1,
                                            detail: "duplicate feature column in wide_tsv header"
                                                .to_string(),
                                        });
                                    }
                                    seen[idx] = true;
                                    mapping.push(Some(idx));
                                } else {
                                    mapping.push(None);
                                }
                            }
                            mapping
                        } else {
                            if header_feats.len() != model.input_dim {
                                return Err(Error::DimensionMismatch(format!(
                                    "wide_tsv has {} feature columns, model expects inputDim={}",
                                    header_feats.len(),
                                    model.input_dim
                                )));
                            }
                            (0..model.input_dim).map(Some).collect()
                        };
                    self.wide_col_map = Some(col_map);
                    return Ok(());
                }

                let col_map = self.wide_col_map.as_ref().unwrap();
                if cols.len() != col_map.len() + 1 {
                    return Err(Error::InvalidFeatures {
                        line: line_no,
                        detail: format!(
                            "expected {} tab-separated columns, found {}",
                            col_map.len() + 1,
                            cols.len()
                        ),
                    });
                }
                if self.predictions.len() >= self.limits.max_records {
                    return Err(Error::LimitExceeded(format!(
                        "sample count exceeds max_records ({})",
                        self.limits.max_records
                    )));
                }
                let sample_id = cols[0];
                if sample_id.is_empty() {
                    return Err(Error::InvalidFeatures {
                        line: line_no,
                        detail: "empty sample_id".to_string(),
                    });
                }
                let mut vals = vec![0.0; model.input_dim];
                let mut obs = vec![false; model.input_dim];
                for (&raw_val, &mapped) in cols[1..].iter().zip(col_map.iter()) {
                    let Some(idx) = mapped else {
                        continue;
                    };
                    if raw_val.is_empty() || raw_val == "NA" || raw_val == "." {
                        continue;
                    }
                    let v: f64 = raw_val.parse().map_err(|_| Error::InvalidFeatures {
                        line: line_no,
                        detail: "invalid numeric feature value".to_string(),
                    })?;
                    if !v.is_finite() {
                        return Err(Error::NonFiniteFeature { line: line_no });
                    }
                    vals[idx] = v;
                    obs[idx] = true;
                }
                let pred = evaluate_sample(model, &self.config, sample_id.to_string(), &vals, &obs);
                self.predictions.push(pred);
                Ok(())
            }
        }
    }

    pub fn finish(mut self) -> Result<InferenceReport, Error> {
        if !self.model_done {
            self.end_model()?;
        }
        if !self.feat_done {
            self.end_features()?;
        }
        let model = self.compiled.take().unwrap();
        if self.feat_line_no == 0 {
            return Err(Error::InvalidFeatures {
                line: 1,
                detail: "features input is empty".to_string(),
            });
        }
        match self.config.format {
            FeatureFormat::FeatureTsv => {
                if self.feature_name_to_idx.is_none() && self.single_rows != model.input_dim {
                    return Err(Error::DimensionMismatch(format!(
                        "feature_tsv had {} rows, model expects inputDim={} (or supply config.featureNames)",
                        self.single_rows, model.input_dim
                    )));
                }
                let pred = evaluate_sample(
                    &model,
                    &self.config,
                    self.config.sample_id.clone(),
                    &self.single_values,
                    &self.single_observed,
                );
                self.predictions.push(pred);
            }
            FeatureFormat::WideTsv => {
                if self.predictions.is_empty() {
                    return Err(Error::InvalidFeatures {
                        line: 1,
                        detail: "wide_tsv contains header only and 0 sample rows".to_string(),
                    });
                }
            }
        }
        let sample_count = self.predictions.len();
        Ok(InferenceReport {
            model_sha256: model.model_sha256,
            mode: self.config.mode,
            activation: self.config.activation,
            input_dim: model.input_dim,
            output_dim: model.output_dim,
            sample_count,
            predictions: self.predictions,
        })
    }
}

/// One-shot inference over `model` and `features` readers.
pub fn infer<RM: Read, RF: Read>(
    mut model: RM,
    mut features: RF,
    config: &Config,
    limits: &Limits,
) -> Result<InferenceReport, Error> {
    let mut stream = LinearInferStream::new(config.clone(), *limits)?;
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    loop {
        let n = model.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push_model(&buf[..n])?;
    }
    stream.end_model()?;
    loop {
        let n = features.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push_features(&buf[..n])?;
    }
    stream.end_features()?;
    stream.finish()
}

// ============================================================================
// Minimal Strict Zero-Dependency JSON Parser
// ============================================================================

#[derive(Debug)]
enum JsonVal {
    Null,
    Bool(bool),
    Num(f64, Option<u64>),
    Str(String),
    Obj(BTreeMap<String, JsonVal>),
    Arr(Vec<JsonVal>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn parse_val(&mut self, depth: usize) -> Result<JsonVal, Error> {
        if depth > MAX_JSON_DEPTH {
            return Err(Error::InvalidConfig("JSON nesting too deep".to_string()));
        }
        self.skip_ws();
        let b = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| Error::InvalidConfig("unexpected end of JSON".to_string()))?;
        match b {
            b'{' => self.parse_obj(depth + 1),
            b'[' => self.parse_arr(depth + 1),
            b'"' => self.parse_str().map(JsonVal::Str),
            b't' => self.expect_lit(b"true", JsonVal::Bool(true)),
            b'f' => self.expect_lit(b"false", JsonVal::Bool(false)),
            b'n' => self.expect_lit(b"null", JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_num(),
            _ => Err(Error::InvalidConfig("unexpected JSON token".to_string())),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, Error> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(Error::InvalidConfig("invalid JSON literal".to_string()))
        }
    }

    fn parse_obj(&mut self, depth: usize) -> Result<JsonVal, Error> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonVal::Obj(map));
        }
        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(Error::InvalidConfig("expected JSON key".to_string()));
            }
            let key = self.parse_str()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(Error::InvalidConfig(
                    "expected `:` after JSON key".to_string(),
                ));
            }
            self.pos += 1;
            let val = self.parse_val(depth)?;
            if map.insert(key, val).is_some() {
                return Err(Error::InvalidConfig("duplicate JSON key".to_string()));
            }
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(map));
                }
                _ => return Err(Error::InvalidConfig("expected `,` or `}`".to_string())),
            }
        }
    }

    fn parse_arr(&mut self, depth: usize) -> Result<JsonVal, Error> {
        self.pos += 1;
        let mut arr = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonVal::Arr(arr));
        }
        loop {
            arr.push(self.parse_val(depth)?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(arr));
                }
                _ => return Err(Error::InvalidConfig("expected `,` or `]`".to_string())),
            }
        }
    }

    fn parse_str(&mut self) -> Result<String, Error> {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| Error::InvalidConfig("unterminated escape".to_string()))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            if self.pos + 4 > self.bytes.len() {
                                return Err(Error::InvalidConfig("short \\u escape".to_string()));
                            }
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .map_err(|_| Error::InvalidConfig("bad \\u escape".to_string()))?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| Error::InvalidConfig("bad \\u hex".to_string()))?;
                            self.pos += 4;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                Error::InvalidConfig("bad unicode scalar".to_string())
                            })?;
                            out.push(ch);
                        }
                        _ => {
                            return Err(Error::InvalidConfig("unsupported JSON escape".to_string()))
                        }
                    }
                }
                b if b < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "control char in JSON string".to_string(),
                    ));
                }
                _ => {
                    let start = self.pos - 1;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                        && self.bytes[self.pos] >= 0x20
                    {
                        self.pos += 1;
                    }
                    let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in JSON string".to_string())
                    })?;
                    out.push_str(s);
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }

    fn parse_num(&mut self) -> Result<JsonVal, Error> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len()
            && matches!(
                self.bytes[self.pos],
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
            )
        {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig("invalid number".to_string()))?;
        let f: f64 = s
            .parse()
            .map_err(|_| Error::InvalidConfig(format!("invalid JSON number `{s}`")))?;
        if !f.is_finite() {
            return Err(Error::InvalidConfig("non-finite JSON number".to_string()));
        }
        let u = if !s.contains('.') && !s.contains('e') && !s.contains('E') && !s.starts_with('-') {
            s.parse::<u64>().ok()
        } else {
            None
        };
        Ok(JsonVal::Num(f, u))
    }
}

fn parse_string_array(val: JsonVal, field: &str) -> Result<Option<Vec<String>>, Error> {
    match val {
        JsonVal::Null => Ok(None),
        JsonVal::Arr(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    JsonVal::Str(s) => out.push(s),
                    _ => {
                        return Err(Error::InvalidConfig(format!(
                            "`{field}` elements must be strings"
                        )))
                    }
                }
            }
            Ok(Some(out))
        }
        _ => Err(Error::InvalidConfig(format!(
            "`{field}` must be an array of strings or null"
        ))),
    }
}

/// Parse strict JSON configuration for `moonwater.linear-infer@0.1.0`.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let trimmed = bytes
        .iter()
        .copied()
        .skip_while(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .collect::<Vec<_>>();
    if trimmed.is_empty() {
        return Ok(Config::default());
    }
    let mut parser = JsonParser::new(bytes);
    let root = parser.parse_val(0)?;
    parser.skip_ws();
    if parser.pos != bytes.len() {
        return Err(Error::InvalidConfig(
            "trailing bytes after JSON config".to_string(),
        ));
    }
    let map = match root {
        JsonVal::Obj(m) => m,
        _ => {
            return Err(Error::InvalidConfig(
                "config must be a JSON object".to_string(),
            ))
        }
    };
    let mut cfg = Config::default();
    for (key, val) in map {
        match key.as_str() {
            "mode" => match val {
                JsonVal::Str(s) => cfg.mode = ModelMode::parse(&s)?,
                _ => return Err(Error::InvalidConfig("`mode` must be a string".to_string())),
            },
            "format" => match val {
                JsonVal::Str(s) => cfg.format = FeatureFormat::parse(&s)?,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`format` must be a string".to_string(),
                    ))
                }
            },
            "weightTensor" => match val {
                JsonVal::Str(s) => cfg.weight_tensor = s,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`weightTensor` must be a string".to_string(),
                    ))
                }
            },
            "biasTensor" => match val {
                JsonVal::Null => cfg.bias_tensor = None,
                JsonVal::Str(s) => cfg.bias_tensor = Some(s),
                _ => {
                    return Err(Error::InvalidConfig(
                        "`biasTensor` must be a string or null".to_string(),
                    ))
                }
            },
            "activation" => match val {
                JsonVal::Str(s) => cfg.activation = Activation::parse(&s)?,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`activation` must be a string".to_string(),
                    ))
                }
            },
            "renormalizeMissing" => match val {
                JsonVal::Bool(b) => cfg.renormalize_missing = b,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`renormalizeMissing` must be a boolean".to_string(),
                    ))
                }
            },
            "temperature" => match val {
                JsonVal::Num(f, _) => cfg.temperature = f,
                JsonVal::Str(s) => {
                    cfg.temperature = s.parse::<f64>().map_err(|_| {
                        Error::InvalidConfig(
                            "`temperature` must be a valid decimal number".to_string(),
                        )
                    })?;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`temperature` must be a number or decimal string".to_string(),
                    ))
                }
            },
            "normalizeWeights" => match val {
                JsonVal::Bool(b) => cfg.normalize_weights = b,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`normalizeWeights` must be a boolean".to_string(),
                    ))
                }
            },
            "nnlsMaxIterations" => match val {
                JsonVal::Num(_, Some(u)) => {
                    cfg.nnls_max_iterations = usize::try_from(u).map_err(|_| {
                        Error::InvalidConfig("`nnlsMaxIterations` overflows usize".to_string())
                    })?;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`nnlsMaxIterations` must be a positive integer".to_string(),
                    ))
                }
            },
            "featureNames" => cfg.feature_names = parse_string_array(val, "featureNames")?,
            "classLabels" => cfg.class_labels = parse_string_array(val, "classLabels")?,
            "sampleId" => match val {
                JsonVal::Str(s) => cfg.sample_id = s,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`sampleId` must be a string".to_string(),
                    ))
                }
            },
            "minObservedFeatures" => match val {
                JsonVal::Null => cfg.min_observed_features = None,
                JsonVal::Num(_, Some(u)) => {
                    cfg.min_observed_features = Some(usize::try_from(u).map_err(|_| {
                        Error::InvalidConfig("`minObservedFeatures` overflows usize".to_string())
                    })?);
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`minObservedFeatures` must be a non-negative integer or null".to_string(),
                    ))
                }
            },
            "minObservedFraction" => match val {
                JsonVal::Null => cfg.min_observed_fraction = None,
                JsonVal::Num(f, _) => cfg.min_observed_fraction = Some(f),
                JsonVal::Str(s) => {
                    let f = s.parse::<f64>().map_err(|_| {
                        Error::InvalidConfig(
                            "`minObservedFraction` must be a valid decimal number".to_string(),
                        )
                    })?;
                    cfg.min_observed_fraction = Some(f);
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`minObservedFraction` must be a number, decimal string, or null"
                            .to_string(),
                    ))
                }
            },
            "minTopProbability" => match val {
                JsonVal::Null => cfg.min_top_probability = None,
                JsonVal::Num(f, _) => cfg.min_top_probability = Some(f),
                JsonVal::Str(s) => {
                    let f = s.parse::<f64>().map_err(|_| {
                        Error::InvalidConfig(
                            "`minTopProbability` must be a valid decimal number".to_string(),
                        )
                    })?;
                    cfg.min_top_probability = Some(f);
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`minTopProbability` must be a number, decimal string, or null".to_string(),
                    ))
                }
            },
            "minTopMargin" => match val {
                JsonVal::Null => cfg.min_top_margin = None,
                JsonVal::Num(f, _) => cfg.min_top_margin = Some(f),
                JsonVal::Str(s) => {
                    let f = s.parse::<f64>().map_err(|_| {
                        Error::InvalidConfig(
                            "`minTopMargin` must be a valid decimal number".to_string(),
                        )
                    })?;
                    cfg.min_top_margin = Some(f);
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`minTopMargin` must be a number, decimal string, or null".to_string(),
                    ))
                }
            },
            other => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config field `{other}`"
                )));
            }
        }
    }
    cfg.validate()?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_safetensors(tensors: &[(&str, &[usize], &[f64])]) -> Vec<u8> {
        let mut payload = Vec::new();
        let mut hdr = String::from("{");
        for (i, &(name, shape, vals)) in tensors.iter().enumerate() {
            if i > 0 {
                hdr.push(',');
            }
            let start = payload.len();
            for &v in vals {
                payload.extend_from_slice(&v.to_le_bytes());
            }
            let end = payload.len();
            let shape_s = shape
                .iter()
                .map(|d| d.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let _ = write!(
                hdr,
                "\"{name}\":{{\"dtype\":\"F64\",\"shape\":[{shape_s}],\"data_offsets\":[{start},{end}]}}"
            );
        }
        hdr.push('}');
        let mut out = Vec::new();
        out.extend_from_slice(&(hdr.len() as u64).to_le_bytes());
        out.extend_from_slice(hdr.as_bytes());
        out.extend_from_slice(&payload);
        out
    }

    #[test]
    fn masked_linear_renormalization_and_abstention_gates() {
        // 2 classes x 4 features
        let model = build_safetensors(&[
            (
                "weight",
                &[2, 4],
                &[2.0, 2.0, -1.0, -1.0, -2.0, -2.0, 1.0, 1.0],
            ),
            ("bias", &[2], &[0.0, 0.0]),
        ]);
        let feats = b"\
feature_id\tvalue\tobserved\tvalid_cov\tmod_count\n\
cg1\t1.000000\t1\t5\t5\n\
cg2\t0.800000\t1\t5\t4\n\
cg3\tNA\t0\t0\t0\n\
cg4\tNA\t0\t0\t0\n";

        // 2 of 4 observed -> renormalized by 4/2 = 2.0
        let cfg = parse_config(
            br#"{"classLabels":["subtype_A","subtype_B"],"featureNames":["cg1","cg2","cg3","cg4"],"minObservedFeatures":2,"minTopProbability":0.9}"#,
        )
        .unwrap();
        let rep = infer(model.as_slice(), &feats[..], &cfg, &Limits::default()).unwrap();
        assert_eq!(rep.sample_count, 1);
        let p = &rep.predictions[0];
        assert!(!p.abstain);
        assert_eq!(p.predicted_class.as_deref(), Some("subtype_A"));
        assert_eq!(p.observed_features, 2);
        // dot = 2.0*1.0 + 2.0*0.8 = 3.6; scaled by 4/2 = 7.2
        assert!((p.logits.as_ref().unwrap()[0] - 7.2).abs() < 1e-12);

        // Abstain cleanly (exit 0 equivalent) when minObservedFeatures=3
        let ab_cfg = parse_config(
            br#"{"classLabels":["subtype_A","subtype_B"],"featureNames":["cg1","cg2","cg3","cg4"],"minObservedFeatures":3,"minObservedFraction":0.75}"#,
        )
        .unwrap();
        let ab_rep = infer(model.as_slice(), &feats[..], &ab_cfg, &Limits::default()).unwrap();
        let ap = &ab_rep.predictions[0];
        assert!(ap.abstain);
        assert_eq!(ap.predicted_class, None);
        assert_eq!(ap.predicted_index, None);
        assert_eq!(
            ap.abstain_reasons,
            vec![
                "insufficient_observed_features",
                "insufficient_observed_fraction"
            ]
        );

        // Chunk-size invariance
        let expected = rep.to_canonical_json();
        for chunk in [1usize, 7, 67, 4096] {
            let mut st = LinearInferStream::new(cfg.clone(), Limits::default()).unwrap();
            for c in model.chunks(chunk) {
                st.push_model(c).unwrap();
            }
            st.end_model().unwrap();
            for c in feats.chunks(chunk) {
                st.push_features(c).unwrap();
            }
            st.end_features().unwrap();
            assert_eq!(
                st.finish().unwrap().to_canonical_json(),
                expected,
                "chunk={chunk}"
            );
        }
    }

    #[test]
    fn nnls_deconvolution_recovers_exact_mixture_proportions() {
        // 4 CpG markers x 3 reference cell types (A, B, C)
        // True mixture: w = [0.6, 0.4, 0.0]
        // A = [1, 0, 0, 1], B = [0, 1, 0, 1], C = [0, 0, 1, 0]
        // y = 0.6*A + 0.4*B = [0.6, 0.4, 0.0, 1.0]
        let a_mat = vec![
            1.0, 0.0, 0.0, // cg1
            0.0, 1.0, 0.0, // cg2
            0.0, 0.0, 1.0, // cg3
            1.0, 1.0, 0.0, // cg4
        ];
        let model = build_safetensors(&[("signature", &[4, 3], &a_mat)]);
        let feats = b"\
sample_id\tcg1\tcg2\tcg3\tcg4\n\
mix1\t0.6\t0.4\t0.0\t1.0\n\
partial\t0.6\t0.4\tNA\t1.0\n";
        let cfg = parse_config(
            br#"{"mode":"nnls","format":"wide_tsv","weightTensor":"signature","biasTensor":null,"classLabels":["cell_A","cell_B","cell_C"]}"#,
        )
        .unwrap();
        let rep = infer(model.as_slice(), &feats[..], &cfg, &Limits::default()).unwrap();
        assert_eq!(rep.sample_count, 2);
        for p in &rep.predictions {
            assert!((p.probabilities[0] - 0.6).abs() < 1e-9);
            assert!((p.probabilities[1] - 0.4).abs() < 1e-9);
            assert!(p.probabilities[2].abs() < 1e-9);
            assert!(p.residual_l2.unwrap() < 1e-9);
            assert_eq!(p.predicted_class.as_deref(), Some("cell_A"));
        }
    }

    #[test]
    fn sha256_matches_nist_empty_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
