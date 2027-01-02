//! Moonwater Microtool: `moonwater.tree-infer`
//! Version: `0.1.0`
//! Contract: `specs/tools/tree-infer-v1.md` (Numerical profile: Numerically equivalent; deterministic IEEE-754 `f64`)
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
//! Scientific honesty notice: `moonwater.tree-infer` is a Tier B generic
//! frozen-model axis-aligned decision-tree ensemble inference runner
//! (`scientificValidation: "not-provided"`). Project Moonwater ships zero
//! clinical model weights.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::io::{self, Read};

const MAGIC_LEN: usize = 6;
const READ_CHUNK_BYTES: usize = 256 * 1024;
const MAX_JSON_DEPTH: usize = 64;

const NODE_FLAG_DEFAULT_LEFT: u8 = 0x01;
const NODE_FLAG_SPLIT_STRICT_LT: u8 = 0x02;
const NODE_FLAG_ALLOWED_MASK: u8 = NODE_FLAG_DEFAULT_LEFT | NODE_FLAG_SPLIT_STRICT_LT;

/// Explicit frozen tree model serialization format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModelFormat {
    /// HuggingFace `.safetensors` (`semantic.inference.safetensors-v1`, primary).
    #[default]
    Safetensors,
    /// Canonical human-inspectable JSON (`moonwater-tree-json-v1`).
    Json,
}

impl ModelFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Safetensors => "safetensors",
            Self::Json => "json",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "safetensors" => Ok(Self::Safetensors),
            "json" => Ok(Self::Json),
            other => Err(Error::InvalidConfig(format!(
                "unsupported modelFormat `{other}`; expected `safetensors` or `json`"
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
    /// Multi-sample headered wide TSV (`sample_id\t<f1>\t<f2>...`, with `NA`, `.`, or empty cells for unobserved entries).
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

/// Explicit model-declared split comparison operator (never silently defaulted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitOperator {
    /// Go left iff `x <= threshold` (`scikit-learn` / `LightGBM` convention).
    Le,
    /// Go left iff `x < threshold` (`XGBoost` convention).
    Lt,
    /// Consult bit `1` (`0x02`) of `node_flags[u]` (`1` -> `<`, `0` -> `<=`).
    PerNode,
}

impl SplitOperator {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Le => "le",
            Self::Lt => "lt",
            Self::PerNode => "per_node",
        }
    }

    pub fn parse_model(raw: &str) -> Result<Self, Error> {
        match raw {
            "le" => Ok(Self::Le),
            "lt" => Ok(Self::Lt),
            "per_node" => Ok(Self::PerNode),
            other => Err(Error::InvalidModel(format!(
                "unsupported split_operator `{other}`; expected `le`, `lt`, or `per_node`"
            ))),
        }
    }
}

/// Ensemble output link function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// Raw scores preserved (`probabilities: null`; regression / log-odds mode).
    Identity,
    /// Binary logistic sigmoid (`n_outputs == 1`, emits 2-class probabilities `[1 - p1, p1]`).
    Sigmoid,
    /// Multi-class max-shifted softmax (`n_outputs >= 2`).
    Softmax,
    /// Weighted average of non-negative per-tree probabilities (`n_outputs >= 2`).
    MeanProba,
}

impl Link {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Sigmoid => "sigmoid",
            Self::Softmax => "softmax",
            Self::MeanProba => "mean_proba",
        }
    }

    pub fn parse_config(raw: &str) -> Result<Self, Error> {
        match raw {
            "identity" => Ok(Self::Identity),
            "sigmoid" => Ok(Self::Sigmoid),
            "softmax" => Ok(Self::Softmax),
            "mean_proba" => Ok(Self::MeanProba),
            other => Err(Error::InvalidConfig(format!(
                "unsupported linkOverride `{other}`; expected `identity`, `sigmoid`, `softmax`, or `mean_proba`"
            ))),
        }
    }

    pub fn parse_model(raw: &str) -> Result<Self, Error> {
        match raw {
            "identity" => Ok(Self::Identity),
            "sigmoid" => Ok(Self::Sigmoid),
            "softmax" => Ok(Self::Softmax),
            "mean_proba" => Ok(Self::MeanProba),
            other => Err(Error::InvalidModel(format!(
                "unsupported link `{other}`; expected `identity`, `sigmoid`, `softmax`, or `mean_proba`"
            ))),
        }
    }
}

/// Policy when a split node references an unobserved feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MissingFeaturePolicy {
    /// Branch via `node_flags[u] & 0x01` (`default_left`) and count `missingSplitsTraversed`.
    #[default]
    RouteDefault,
    /// Fail closed with `missing_required_feature` (exit code 2).
    Reject,
}

impl MissingFeaturePolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RouteDefault => "route_default",
            Self::Reject => "reject",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "route_default" => Ok(Self::RouteDefault),
            "reject" => Ok(Self::Reject),
            other => Err(Error::InvalidConfig(format!(
                "unsupported missingFeaturePolicy `{other}`; expected `route_default` or `reject`"
            ))),
        }
    }
}

/// Scientific configuration (`schema.moonwater.tree-infer.v1`).
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub model_format: ModelFormat,
    pub format: FeatureFormat,
    pub link_override: Option<Link>,
    pub missing_feature_policy: MissingFeaturePolicy,
    pub treat_nan_as_missing: bool,
    pub sample_id: String,
    pub min_observed_features: Option<usize>,
    pub min_observed_fraction: Option<f64>,
    pub max_missing_splits_fraction: Option<f64>,
    pub min_top_probability: Option<f64>,
    pub min_top_margin: Option<f64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            model_format: ModelFormat::Safetensors,
            format: FeatureFormat::FeatureTsv,
            link_override: None,
            missing_feature_policy: MissingFeaturePolicy::RouteDefault,
            treat_nan_as_missing: false,
            sample_id: "sample_1".to_string(),
            min_observed_features: None,
            min_observed_fraction: None,
            max_missing_splits_fraction: None,
            min_top_probability: None,
            min_top_margin: None,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        if self.sample_id.is_empty() {
            return Err(Error::InvalidConfig(
                "`sampleId` must be non-empty".to_string(),
            ));
        }
        if let Some(f) = self.min_observed_fraction {
            if !f.is_finite() || !(0.0..=1.0).contains(&f) {
                return Err(Error::InvalidConfig(
                    "`minObservedFraction` must be finite in [0.0, 1.0]".to_string(),
                ));
            }
        }
        if let Some(f) = self.max_missing_splits_fraction {
            if !f.is_finite() || !(0.0..=1.0).contains(&f) {
                return Err(Error::InvalidConfig(
                    "`maxMissingSplitsFraction` must be finite in [0.0, 1.0]".to_string(),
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

/// Non-scientific execution limits (never alter valid scientific predictions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_header_bytes: usize,
    pub max_model_bytes: usize,
    pub max_nodes: usize,
    pub max_trees: usize,
    pub max_tree_depth: usize,
    pub max_input_bytes: usize,
    pub max_line_bytes: usize,
    pub max_records: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: 4 * 1024 * 1024,
            max_model_bytes: 256 * 1024 * 1024,
            max_nodes: 4_000_000,
            max_trees: 100_000,
            max_tree_depth: 1_024,
            max_input_bytes: 256 * 1024 * 1024,
            max_line_bytes: 4 * 1024 * 1024,
            max_records: 1_000_000,
        }
    }
}

impl Limits {
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        max_header_bytes: usize,
        max_model_bytes: usize,
        max_nodes: usize,
        max_trees: usize,
        max_tree_depth: usize,
        max_input_bytes: usize,
        max_line_bytes: usize,
        max_records: usize,
    ) -> Self {
        Self {
            max_header_bytes,
            max_model_bytes,
            max_nodes,
            max_trees,
            max_tree_depth,
            max_input_bytes,
            max_line_bytes,
            max_records,
        }
    }
}

/// Structured PHI-safe error type (never echoes raw sample IDs or feature values).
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
    MissingRequiredFeature,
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
            Self::MissingRequiredFeature => "missing_required_feature",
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
            Self::InvalidModel(msg) => write!(f, "invalid tree ensemble model: {msg}"),
            Self::InvalidFeatures { line, detail } => {
                write!(f, "invalid feature table at line {line}: {detail}")
            }
            Self::NonFiniteFeature { line } => {
                write!(f, "non-finite (NaN/Inf) feature value at line {line}")
            }
            Self::MissingRequiredFeature => write!(
                f,
                "missing required feature encountered during tree traversal under missingFeaturePolicy=reject"
            ),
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
    pub observed_feature_count: usize,
    pub total_model_features: usize,
    pub observed_fraction: f64,
    pub missing_splits_traversed: u64,
    pub total_splits_traversed: u64,
    pub missing_splits_fraction: f64,
    pub raw_scores: Vec<f64>,
    pub probabilities: Option<Vec<f64>>,
    pub abstain: bool,
    pub abstain_reasons: Vec<&'static str>,
    pub predicted_index: Option<usize>,
    pub predicted_class: Option<String>,
    pub top_probability: Option<f64>,
    pub top_margin: Option<f64>,
}

/// Complete prediction report.
#[derive(Debug, Clone, PartialEq)]
pub struct InferenceReport {
    pub model_sha256: String,
    pub model_format: ModelFormat,
    pub split_operator: SplitOperator,
    pub link: Link,
    pub n_features: usize,
    pub n_outputs: usize,
    pub n_trees: usize,
    pub n_nodes: usize,
    pub sample_count: usize,
    pub predictions: Vec<SamplePrediction>,
}

impl InferenceReport {
    /// Emit deterministic canonical JSON with lexicographically sorted keys and trailing `\n`.
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::new();
        out.push('{');
        let _ = write!(
            out,
            "\"link\":\"{}\",\"modelFormat\":\"{}\",\"modelSha256\":\"{}\",\"nFeatures\":{},\"nNodes\":{},\"nOutputs\":{},\"nTrees\":{},\"predictions\":[",
            self.link.as_str(),
            self.model_format.as_str(),
            self.model_sha256,
            self.n_features,
            self.n_nodes,
            self.n_outputs,
            self.n_trees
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
            let _ = write!(
                out,
                "],\"missingSplitsFraction\":{},\"missingSplitsTraversed\":{},\"observedFeatureCount\":{},\"observedFraction\":{},\"predictedClass\":",
                format_f64_6dp(pred.missing_splits_fraction),
                pred.missing_splits_traversed,
                pred.observed_feature_count,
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
            out.push_str(",\"probabilities\":");
            match &pred.probabilities {
                Some(probs) => {
                    out.push('[');
                    for (j, &v) in probs.iter().enumerate() {
                        if j > 0 {
                            out.push(',');
                        }
                        out.push_str(&format_f64_6dp(v));
                    }
                    out.push(']');
                }
                None => out.push_str("null"),
            }
            out.push_str(",\"rawScores\":[");
            for (j, &v) in pred.raw_scores.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                out.push_str(&format_f64_6dp(v));
            }
            out.push_str("],\"sampleId\":");
            write_json_str(&mut out, &pred.sample_id);
            out.push_str(",\"topMargin\":");
            match pred.top_margin {
                Some(v) => out.push_str(&format_f64_6dp(v)),
                None => out.push_str("null"),
            }
            out.push_str(",\"topProbability\":");
            match pred.top_probability {
                Some(v) => out.push_str(&format_f64_6dp(v)),
                None => out.push_str("null"),
            }
            let _ = write!(
                out,
                ",\"totalModelFeatures\":{},\"totalSplitsTraversed\":{}}}",
                pred.total_model_features, pred.total_splits_traversed
            );
        }
        let _ = writeln!(
            out,
            "],\"sampleCount\":{},\"scientificValidation\":\"not-provided\",\"splitOperator\":\"{}\"}}",
            self.sample_count,
            self.split_operator.as_str()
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
    for block in padded.as_chunks::<64>().0 {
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
// Frozen Decision-Tree Ensemble Representation & Load-Time Verification
// ============================================================================

#[derive(Debug, Clone)]
struct RawEnsemble {
    feature_names: Vec<String>,
    class_labels: Option<Vec<String>>,
    split_operator: SplitOperator,
    declared_link: Link,
    tree_roots: Vec<i32>,
    tree_class_index: Vec<i32>,
    tree_weights: Vec<f64>,
    base_scores: Vec<f64>,
    feature_indices: Vec<i32>,
    thresholds: Vec<f64>,
    left_children: Vec<i32>,
    right_children: Vec<i32>,
    node_flags: Vec<u8>,
    /// Optional row-major `[n_leaves, n_outputs]` vector leaf values.
    leaf_values: Option<(usize, Vec<f64>)>,
    /// Optional length `n_nodes` mapping from leaf node index to row in `leaf_values`.
    leaf_indices: Option<Vec<i32>>,
}

#[derive(Debug, Clone)]
struct CompiledEnsemble {
    model_sha256: String,
    model_format: ModelFormat,
    n_features: usize,
    n_outputs: usize,
    n_trees: usize,
    n_nodes: usize,
    split_operator: SplitOperator,
    effective_link: Link,
    feature_name_to_idx: HashMap<String, usize>,
    class_labels: Option<Vec<String>>,
    tree_roots: Vec<usize>,
    /// `None` for vector-leaf trees (`tree_class_index == -1`), else `Some(channel)`.
    tree_class_index: Vec<Option<usize>>,
    tree_weights: Vec<f64>,
    base_scores: Vec<f64>,
    /// Per-output weight sum for `mean_proba` normalization.
    mean_proba_weight_sums: Vec<f64>,
    feature_indices: Vec<i32>,
    thresholds: Vec<f64>,
    left_children: Vec<i32>,
    right_children: Vec<i32>,
    node_flags: Vec<u8>,
    leaf_values: Option<Vec<f64>>,
    leaf_indices: Option<Vec<i32>>,
}

fn compile_ensemble(
    raw_model: RawEnsemble,
    model_sha256: String,
    config: &Config,
    limits: &Limits,
) -> Result<CompiledEnsemble, Error> {
    let n_features = raw_model.feature_names.len();
    if n_features == 0 {
        return Err(Error::InvalidModel(
            "`feature_names` must be non-empty".to_string(),
        ));
    }
    let mut feature_name_to_idx = HashMap::with_capacity(n_features);
    for (idx, name) in raw_model.feature_names.iter().enumerate() {
        if name.is_empty() {
            return Err(Error::InvalidModel(
                "`feature_names` must not contain empty feature identifiers".to_string(),
            ));
        }
        if feature_name_to_idx.insert(name.clone(), idx).is_some() {
            return Err(Error::InvalidModel(
                "`feature_names` contains duplicate feature identifier".to_string(),
            ));
        }
    }

    let n_trees = raw_model.tree_roots.len();
    if n_trees == 0 {
        return Err(Error::InvalidModel(
            "`tree_roots` must contain at least 1 tree".to_string(),
        ));
    }
    if n_trees > limits.max_trees {
        return Err(Error::LimitExceeded(format!(
            "tree count {n_trees} exceeds max_trees ({})",
            limits.max_trees
        )));
    }
    if raw_model.tree_class_index.len() != n_trees {
        return Err(Error::InvalidModel(format!(
            "`tree_class_index` length ({}) does not match `tree_roots` ({n_trees})",
            raw_model.tree_class_index.len()
        )));
    }
    if raw_model.tree_weights.len() != n_trees {
        return Err(Error::InvalidModel(format!(
            "`tree_weights` length ({}) does not match `tree_roots` ({n_trees})",
            raw_model.tree_weights.len()
        )));
    }

    let n_outputs = raw_model.base_scores.len();
    if n_outputs == 0 {
        return Err(Error::InvalidModel(
            "`base_scores` must contain at least 1 output".to_string(),
        ));
    }

    let n_nodes = raw_model.feature_indices.len();
    if n_nodes == 0 {
        return Err(Error::InvalidModel(
            "`feature_indices` must contain at least 1 node".to_string(),
        ));
    }
    if n_nodes > limits.max_nodes {
        return Err(Error::LimitExceeded(format!(
            "node count {n_nodes} exceeds max_nodes ({})",
            limits.max_nodes
        )));
    }
    if raw_model.thresholds.len() != n_nodes
        || raw_model.left_children.len() != n_nodes
        || raw_model.right_children.len() != n_nodes
        || raw_model.node_flags.len() != n_nodes
    {
        return Err(Error::InvalidModel(
            "node array lengths (`feature_indices`, `thresholds`, `left_children`, `right_children`, `node_flags`) must match".to_string(),
        ));
    }

    // Finite checks on all float arrays.
    if raw_model.tree_weights.iter().any(|v| !v.is_finite()) {
        return Err(Error::InvalidModel(
            "`tree_weights` contains non-finite value".to_string(),
        ));
    }
    if raw_model.base_scores.iter().any(|v| !v.is_finite()) {
        return Err(Error::InvalidModel(
            "`base_scores` contains non-finite value".to_string(),
        ));
    }
    if raw_model.thresholds.iter().any(|v| !v.is_finite()) {
        return Err(Error::InvalidModel(
            "`thresholds` contains non-finite value".to_string(),
        ));
    }

    // Optional vector leaves: both present or both absent.
    let n_leaves = match (&raw_model.leaf_values, &raw_model.leaf_indices) {
        (Some((nl, vals)), Some(idxs)) => {
            if *nl == 0 {
                return Err(Error::InvalidModel(
                    "`leaf_values` must have at least 1 leaf row".to_string(),
                ));
            }
            if vals.len() != nl.saturating_mul(n_outputs) {
                return Err(Error::InvalidModel(format!(
                    "`leaf_values` shape [{nl}, ?] does not match n_outputs={n_outputs}"
                )));
            }
            if vals.iter().any(|v| !v.is_finite()) {
                return Err(Error::InvalidModel(
                    "`leaf_values` contains non-finite value".to_string(),
                ));
            }
            if idxs.len() != n_nodes {
                return Err(Error::InvalidModel(format!(
                    "`leaf_indices` length ({}) does not match n_nodes ({n_nodes})",
                    idxs.len()
                )));
            }
            Some(*nl)
        }
        (None, None) => None,
        _ => {
            return Err(Error::InvalidModel(
                "`leaf_values` and `leaf_indices` must be both present or both omitted".to_string(),
            ));
        }
    };

    let effective_link = config.link_override.unwrap_or(raw_model.declared_link);
    match effective_link {
        Link::Sigmoid => {
            if n_outputs != 1 {
                return Err(Error::InvalidModel(format!(
                    "`sigmoid` link requires n_outputs == 1, got {n_outputs}"
                )));
            }
        }
        Link::Softmax | Link::MeanProba => {
            if n_outputs < 2 {
                return Err(Error::InvalidModel(format!(
                    "`{}` link requires n_outputs >= 2, got {n_outputs}",
                    effective_link.as_str()
                )));
            }
        }
        Link::Identity => {}
    }

    if let Some(ref labels) = raw_model.class_labels {
        if labels.iter().any(|s| s.is_empty()) {
            return Err(Error::InvalidModel(
                "`class_labels` must not contain empty labels".to_string(),
            ));
        }
        let valid_len = match effective_link {
            Link::Sigmoid => labels.len() == 2,
            Link::Softmax | Link::MeanProba => labels.len() == n_outputs,
            Link::Identity => {
                labels.len() == n_outputs
                    || (raw_model.declared_link == Link::Sigmoid
                        && n_outputs == 1
                        && labels.len() == 2)
            }
        };
        if !valid_len {
            return Err(Error::InvalidModel(format!(
                "`class_labels` length ({}) incompatible with link `{}` and n_outputs={n_outputs}",
                labels.len(),
                effective_link.as_str()
            )));
        }
    }

    // Per-node invariants: strict topological acyclicity, leaf/internal structure, reserved flags.
    for u in 0..n_nodes {
        let flags = raw_model.node_flags[u];
        if (flags & !NODE_FLAG_ALLOWED_MASK) != 0 {
            return Err(Error::InvalidModel(format!(
                "node {u} has non-zero reserved bits in `node_flags` (0x{flags:02x})"
            )));
        }
        let f_idx = raw_model.feature_indices[u];
        let lc = raw_model.left_children[u];
        let rc = raw_model.right_children[u];
        if f_idx == -1 {
            if lc != -1 || rc != -1 {
                return Err(Error::InvalidModel(format!(
                    "leaf node {u} must have left_children=-1 and right_children=-1"
                )));
            }
            if let (Some(nl), Some(ref l_idxs)) = (n_leaves, &raw_model.leaf_indices) {
                let li = l_idxs[u];
                if li != -1 && (li < 0 || (li as usize) >= nl) {
                    return Err(Error::InvalidModel(format!(
                        "leaf node {u} has out-of-range leaf_indices={li} (n_leaves={nl})"
                    )));
                }
            }
        } else if f_idx >= 0 {
            if (f_idx as usize) >= n_features {
                return Err(Error::InvalidModel(format!(
                    "internal node {u} feature_index {f_idx} out of range 0..{n_features}"
                )));
            }
            let u_i32 = i32::try_from(u)
                .map_err(|_| Error::InvalidModel("node index exceeds i32::MAX".to_string()))?;
            if lc <= u_i32 || (lc as usize) >= n_nodes {
                return Err(Error::InvalidModel(format!(
                    "internal node {u} violates topological acyclicity or bounds: left_child={lc}, n_nodes={n_nodes}"
                )));
            }
            if rc <= u_i32 || (rc as usize) >= n_nodes {
                return Err(Error::InvalidModel(format!(
                    "internal node {u} violates topological acyclicity or bounds: right_child={rc}, n_nodes={n_nodes}"
                )));
            }
            if let Some(ref l_idxs) = raw_model.leaf_indices {
                if l_idxs[u] != -1 {
                    return Err(Error::InvalidModel(format!(
                        "internal node {u} must have leaf_indices=-1"
                    )));
                }
            }
        } else {
            return Err(Error::InvalidModel(format!(
                "node {u} has invalid feature_index {f_idx} (must be -1 for leaf or >= 0)"
            )));
        }
    }

    // Bottom-up O(n_nodes) topological pass: exact subtree depth + leaf reachability invariants.
    let mut subtree_depth = vec![0usize; n_nodes];
    let mut all_leaves_vec = vec![false; n_nodes];
    let mut all_scalar_nonneg = vec![false; n_nodes];
    let mut all_vec_nonneg = vec![false; n_nodes];

    for u in (0..n_nodes).rev() {
        if raw_model.feature_indices[u] == -1 {
            subtree_depth[u] = 0;
            all_scalar_nonneg[u] = raw_model.thresholds[u] >= 0.0;
            if let (Some((_, ref lvals)), Some(ref lidxs)) =
                (&raw_model.leaf_values, &raw_model.leaf_indices)
            {
                let li = lidxs[u];
                if li >= 0 {
                    all_leaves_vec[u] = true;
                    let off = (li as usize) * n_outputs;
                    all_vec_nonneg[u] = lvals[off..off + n_outputs].iter().all(|&v| v >= 0.0);
                }
            }
        } else {
            let l = raw_model.left_children[u] as usize;
            let r = raw_model.right_children[u] as usize;
            subtree_depth[u] = 1 + subtree_depth[l].max(subtree_depth[r]);
            all_leaves_vec[u] = all_leaves_vec[l] && all_leaves_vec[r];
            all_scalar_nonneg[u] = all_scalar_nonneg[l] && all_scalar_nonneg[r];
            all_vec_nonneg[u] = all_vec_nonneg[l] && all_vec_nonneg[r];
        }
    }

    // Validate tree roots, tree_class_index, tree depths, and mean_proba invariants.
    let mut tree_roots = Vec::with_capacity(n_trees);
    let mut tree_class_index = Vec::with_capacity(n_trees);
    let mut mean_proba_weight_sums = vec![0.0_f64; n_outputs];

    if effective_link == Link::MeanProba && raw_model.base_scores.iter().any(|&b| b < 0.0) {
        return Err(Error::InvalidModel(
            "`mean_proba` link requires non-negative `base_scores`".to_string(),
        ));
    }

    for t in 0..n_trees {
        let root_raw = raw_model.tree_roots[t];
        if root_raw < 0 || (root_raw as usize) >= n_nodes {
            return Err(Error::InvalidModel(format!(
                "tree {t} root {root_raw} out of bounds 0..{n_nodes}"
            )));
        }
        let root = root_raw as usize;
        if subtree_depth[root] > limits.max_tree_depth {
            return Err(Error::LimitExceeded(format!(
                "tree {t} depth ({}) exceeds max_tree_depth ({})",
                subtree_depth[root], limits.max_tree_depth
            )));
        }

        let w = raw_model.tree_weights[t];
        if effective_link == Link::MeanProba && w < 0.0 {
            return Err(Error::InvalidModel(format!(
                "`mean_proba` link requires non-negative `tree_weights` (tree {t})"
            )));
        }

        let tc = raw_model.tree_class_index[t];
        if tc == -1 {
            if n_leaves.is_none() {
                return Err(Error::InvalidModel(format!(
                    "tree {t} has tree_class_index=-1 but vector leaf tensors (`leaf_values`, `leaf_indices`) are absent"
                )));
            }
            if !all_leaves_vec[root] {
                return Err(Error::InvalidModel(format!(
                    "vector-leaf tree {t} reaches a leaf node without a valid `leaf_indices` entry"
                )));
            }
            if effective_link == Link::MeanProba && !all_vec_nonneg[root] {
                return Err(Error::InvalidModel(format!(
                    "`mean_proba` link rejects negative leaf probability in vector-leaf tree {t}"
                )));
            }
            for s in &mut mean_proba_weight_sums {
                *s += w;
            }
            tree_class_index.push(None);
        } else if tc >= 0 && (tc as usize) < n_outputs {
            let ch = tc as usize;
            if effective_link == Link::MeanProba && !all_scalar_nonneg[root] {
                return Err(Error::InvalidModel(format!(
                    "`mean_proba` link rejects negative leaf probability in scalar-leaf tree {t}"
                )));
            }
            mean_proba_weight_sums[ch] += w;
            tree_class_index.push(Some(ch));
        } else {
            return Err(Error::InvalidModel(format!(
                "tree {t} has out-of-range tree_class_index {tc} (n_outputs={n_outputs})"
            )));
        }
        tree_roots.push(root);
    }

    if effective_link == Link::MeanProba {
        for (c, &ws) in mean_proba_weight_sums.iter().enumerate() {
            if ws <= 0.0 || !ws.is_finite() {
                return Err(Error::InvalidModel(format!(
                    "`mean_proba` link requires positive finite tree weight sum for output {c}"
                )));
            }
        }
    }

    Ok(CompiledEnsemble {
        model_sha256,
        model_format: config.model_format,
        n_features,
        n_outputs,
        n_trees,
        n_nodes,
        split_operator: raw_model.split_operator,
        effective_link,
        feature_name_to_idx,
        class_labels: raw_model.class_labels,
        tree_roots,
        tree_class_index,
        tree_weights: raw_model.tree_weights,
        base_scores: raw_model.base_scores,
        mean_proba_weight_sums,
        feature_indices: raw_model.feature_indices,
        thresholds: raw_model.thresholds,
        left_children: raw_model.left_children,
        right_children: raw_model.right_children,
        node_flags: raw_model.node_flags,
        leaf_values: raw_model.leaf_values.map(|(_, v)| v),
        leaf_indices: raw_model.leaf_indices,
    })
}

// ============================================================================
// Strict Safetensors Parser (`moonwater.tree-ensemble.v1`)
// ============================================================================

fn parse_safetensors_tensor_slice<'a>(
    header_map: &BTreeMap<String, JsonVal>,
    payload: &'a [u8],
    name: &str,
    expected_dtypes: &[&str],
) -> Result<(&'static str, Vec<usize>, &'a [u8]), Error> {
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
    let dtype_str = match obj.get("dtype") {
        Some(JsonVal::Str(s)) => s.as_str(),
        _ => {
            return Err(Error::InvalidModel(format!(
                "tensor `{name}` missing string `dtype`"
            )))
        }
    };
    if !expected_dtypes.contains(&dtype_str) {
        return Err(Error::InvalidModel(format!(
            "unsupported dtype `{dtype_str}` for tensor `{name}`; expected one of {expected_dtypes:?}"
        )));
    }
    let (dtype_static, elem_bytes): (&'static str, usize) = match dtype_str {
        "F32" => ("F32", 4),
        "F64" => ("F64", 8),
        "I32" => ("I32", 4),
        "U8" => ("U8", 1),
        other => {
            return Err(Error::InvalidModel(format!(
                "unsupported dtype `{other}` for tensor `{name}`"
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
    if shape_arr.is_empty() {
        return Err(Error::InvalidModel(format!(
            "tensor `{name}` shape must be at least 1D"
        )));
    }
    let mut shape = Vec::with_capacity(shape_arr.len());
    let mut num_elems: usize = 1;
    for item in shape_arr {
        match item {
            JsonVal::Num(_, Some(i)) if *i > 0 => {
                let dim = usize::try_from(*i).map_err(|_| {
                    Error::InvalidModel(format!("tensor `{name}` dimension overflow"))
                })?;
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
        JsonVal::Num(_, Some(i)) if *i >= 0 => usize::try_from(*i)
            .map_err(|_| Error::InvalidModel(format!("tensor `{name}` start offset overflow")))?,
        _ => {
            return Err(Error::InvalidModel(format!(
                "tensor `{name}` invalid start data_offset"
            )))
        }
    };
    let end = match &offsets[1] {
        JsonVal::Num(_, Some(i)) if *i >= 0 => usize::try_from(*i)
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
    Ok((dtype_static, shape, &payload[start..end]))
}

fn read_f64_tensor_1d(
    header_map: &BTreeMap<String, JsonVal>,
    payload: &[u8],
    name: &str,
) -> Result<Vec<f64>, Error> {
    let (dtype, shape, slice) =
        parse_safetensors_tensor_slice(header_map, payload, name, &["F32", "F64"])?;
    if shape.len() != 1 {
        return Err(Error::InvalidModel(format!(
            "tensor `{name}` must be 1D, got shape {shape:?}"
        )));
    }
    decode_f64_bytes(dtype, slice, name)
}

fn read_f64_tensor_2d(
    header_map: &BTreeMap<String, JsonVal>,
    payload: &[u8],
    name: &str,
) -> Result<(usize, usize, Vec<f64>), Error> {
    let (dtype, shape, slice) =
        parse_safetensors_tensor_slice(header_map, payload, name, &["F32", "F64"])?;
    if shape.len() != 2 {
        return Err(Error::InvalidModel(format!(
            "tensor `{name}` must be 2D, got shape {shape:?}"
        )));
    }
    let vals = decode_f64_bytes(dtype, slice, name)?;
    Ok((shape[0], shape[1], vals))
}

fn decode_f64_bytes(dtype: &str, slice: &[u8], name: &str) -> Result<Vec<f64>, Error> {
    if dtype == "F32" {
        let mut out = Vec::with_capacity(slice.len() / 4);
        for &chunk in slice.as_chunks::<4>().0 {
            let v = f64::from(f32::from_le_bytes(chunk));
            if !v.is_finite() {
                return Err(Error::InvalidModel(format!(
                    "tensor `{name}` contains non-finite (NaN/Inf) value"
                )));
            }
            out.push(v);
        }
        Ok(out)
    } else {
        let mut out = Vec::with_capacity(slice.len() / 8);
        for &chunk in slice.as_chunks::<8>().0 {
            let v = f64::from_le_bytes(chunk);
            if !v.is_finite() {
                return Err(Error::InvalidModel(format!(
                    "tensor `{name}` contains non-finite (NaN/Inf) value"
                )));
            }
            out.push(v);
        }
        Ok(out)
    }
}

fn read_i32_tensor_1d(
    header_map: &BTreeMap<String, JsonVal>,
    payload: &[u8],
    name: &str,
) -> Result<Vec<i32>, Error> {
    let (_, shape, slice) = parse_safetensors_tensor_slice(header_map, payload, name, &["I32"])?;
    if shape.len() != 1 {
        return Err(Error::InvalidModel(format!(
            "tensor `{name}` must be 1D, got shape {shape:?}"
        )));
    }
    let mut out = Vec::with_capacity(slice.len() / 4);
    for &chunk in slice.as_chunks::<4>().0 {
        out.push(i32::from_le_bytes(chunk));
    }
    Ok(out)
}

fn read_u8_tensor_1d(
    header_map: &BTreeMap<String, JsonVal>,
    payload: &[u8],
    name: &str,
) -> Result<Vec<u8>, Error> {
    let (_, shape, slice) = parse_safetensors_tensor_slice(header_map, payload, name, &["U8"])?;
    if shape.len() != 1 {
        return Err(Error::InvalidModel(format!(
            "tensor `{name}` must be 1D, got shape {shape:?}"
        )));
    }
    Ok(slice.to_vec())
}

fn parse_metadata_string_array(raw_json: &str, key: &str) -> Result<Vec<String>, Error> {
    let bytes = raw_json.as_bytes();
    let mut parser = JsonParser::new(bytes);
    let val = parser
        .parse_val(0)
        .map_err(|e| Error::InvalidModel(format!("malformed JSON in `__metadata__.{key}`: {e}")))?;
    parser.skip_ws();
    if parser.pos != bytes.len() {
        return Err(Error::InvalidModel(format!(
            "trailing bytes in `__metadata__.{key}`"
        )));
    }
    match val {
        JsonVal::Arr(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    JsonVal::Str(s) => out.push(s),
                    _ => {
                        return Err(Error::InvalidModel(format!(
                            "`__metadata__.{key}` elements must be strings"
                        )))
                    }
                }
            }
            Ok(out)
        }
        _ => Err(Error::InvalidModel(format!(
            "`__metadata__.{key}` must be a JSON string array"
        ))),
    }
}

fn parse_safetensors_model(
    raw: &[u8],
    config: &Config,
    limits: &Limits,
) -> Result<CompiledEnsemble, Error> {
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
    let header_len_u64 = u64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]);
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

    let meta_map = match header_map.get("__metadata__") {
        Some(JsonVal::Obj(m)) => m,
        _ => {
            return Err(Error::InvalidModel(
                "safetensors header missing required `__metadata__` object".to_string(),
            ))
        }
    };
    let get_meta_str = |key: &str| -> Result<&str, Error> {
        match meta_map.get(key) {
            Some(JsonVal::Str(s)) => Ok(s.as_str()),
            _ => Err(Error::InvalidModel(format!(
                "missing required string `__metadata__.{key}`"
            ))),
        }
    };

    let fmt = get_meta_str("format")?;
    if fmt != "moonwater.tree-ensemble.v1" {
        return Err(Error::InvalidModel(format!(
            "unsupported `__metadata__.format` `{fmt}`; expected `moonwater.tree-ensemble.v1`"
        )));
    }
    let feature_names =
        parse_metadata_string_array(get_meta_str("feature_names")?, "feature_names")?;
    let split_operator = SplitOperator::parse_model(get_meta_str("split_operator")?)?;
    let declared_link = Link::parse_model(get_meta_str("link")?)?;
    let class_labels = match meta_map.get("class_labels") {
        None => None,
        Some(JsonVal::Str(s)) => Some(parse_metadata_string_array(s, "class_labels")?),
        Some(_) => {
            return Err(Error::InvalidModel(
                "`__metadata__.class_labels` must be a JSON-encoded string".to_string(),
            ))
        }
    };

    let tree_roots = read_i32_tensor_1d(&header_map, payload, "tree_roots")?;
    let tree_class_index = read_i32_tensor_1d(&header_map, payload, "tree_class_index")?;
    let tree_weights = read_f64_tensor_1d(&header_map, payload, "tree_weights")?;
    let base_scores = read_f64_tensor_1d(&header_map, payload, "base_scores")?;
    let feature_indices = read_i32_tensor_1d(&header_map, payload, "feature_indices")?;
    let thresholds = read_f64_tensor_1d(&header_map, payload, "thresholds")?;
    let left_children = read_i32_tensor_1d(&header_map, payload, "left_children")?;
    let right_children = read_i32_tensor_1d(&header_map, payload, "right_children")?;
    let node_flags = read_u8_tensor_1d(&header_map, payload, "node_flags")?;

    let has_leaf_values = header_map.contains_key("leaf_values");
    let has_leaf_indices = header_map.contains_key("leaf_indices");
    let (leaf_values, leaf_indices) = match (has_leaf_values, has_leaf_indices) {
        (true, true) => {
            let (nl, no, vals) = read_f64_tensor_2d(&header_map, payload, "leaf_values")?;
            if no != base_scores.len() {
                return Err(Error::InvalidModel(format!(
                    "`leaf_values` second dimension ({no}) does not match `base_scores` length ({})",
                    base_scores.len()
                )));
            }
            let idxs = read_i32_tensor_1d(&header_map, payload, "leaf_indices")?;
            (Some((nl, vals)), Some(idxs))
        }
        (false, false) => (None, None),
        _ => {
            return Err(Error::InvalidModel(
                "`leaf_values` and `leaf_indices` must be both present or both omitted".to_string(),
            ));
        }
    };

    let raw_ensemble = RawEnsemble {
        feature_names,
        class_labels,
        split_operator,
        declared_link,
        tree_roots,
        tree_class_index,
        tree_weights,
        base_scores,
        feature_indices,
        thresholds,
        left_children,
        right_children,
        node_flags,
        leaf_values,
        leaf_indices,
    };

    compile_ensemble(raw_ensemble, sha256_hex(raw), config, limits)
}

// ============================================================================
// Canonical JSON Model Parser (`moonwater-tree-json-v1`)
// ============================================================================

fn json_req_i32_vec(map: &BTreeMap<String, JsonVal>, key: &str) -> Result<Vec<i32>, Error> {
    let items = match map.get(key) {
        Some(JsonVal::Arr(a)) => a,
        _ => {
            return Err(Error::InvalidModel(format!(
                "missing integer array `{key}`"
            )))
        }
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            JsonVal::Num(_, Some(i)) => {
                let v = i32::try_from(*i).map_err(|_| {
                    Error::InvalidModel(format!("element in `{key}` overflows i32"))
                })?;
                out.push(v);
            }
            _ => {
                return Err(Error::InvalidModel(format!(
                    "all elements of `{key}` must be integers"
                )))
            }
        }
    }
    Ok(out)
}

fn json_req_u8_vec(map: &BTreeMap<String, JsonVal>, key: &str) -> Result<Vec<u8>, Error> {
    let items = match map.get(key) {
        Some(JsonVal::Arr(a)) => a,
        _ => return Err(Error::InvalidModel(format!("missing byte array `{key}`"))),
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            JsonVal::Num(_, Some(i)) if (0..=255).contains(i) => out.push(*i as u8),
            _ => {
                return Err(Error::InvalidModel(format!(
                    "all elements of `{key}` must be integers in 0..=255"
                )))
            }
        }
    }
    Ok(out)
}

fn json_req_f64_vec(map: &BTreeMap<String, JsonVal>, key: &str) -> Result<Vec<f64>, Error> {
    let items = match map.get(key) {
        Some(JsonVal::Arr(a)) => a,
        _ => {
            return Err(Error::InvalidModel(format!(
                "missing numeric array `{key}`"
            )))
        }
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            JsonVal::Num(f, _) if f.is_finite() => out.push(*f),
            _ => {
                return Err(Error::InvalidModel(format!(
                    "all elements of `{key}` must be finite numbers"
                )))
            }
        }
    }
    Ok(out)
}

fn json_req_string_vec(map: &BTreeMap<String, JsonVal>, key: &str) -> Result<Vec<String>, Error> {
    let items = match map.get(key) {
        Some(JsonVal::Arr(a)) => a,
        _ => return Err(Error::InvalidModel(format!("missing string array `{key}`"))),
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            JsonVal::Str(s) => out.push(s.clone()),
            _ => {
                return Err(Error::InvalidModel(format!(
                    "all elements of `{key}` must be strings"
                )))
            }
        }
    }
    Ok(out)
}

fn parse_json_model(
    raw: &[u8],
    config: &Config,
    limits: &Limits,
) -> Result<CompiledEnsemble, Error> {
    if raw.len() > limits.max_model_bytes {
        return Err(Error::LimitExceeded(format!(
            "model exceeds max_model_bytes ({})",
            limits.max_model_bytes
        )));
    }
    if let Some(fmt) = detect_compressed_magic(raw) {
        return Err(Error::CompressedInput {
            port: "model",
            format: fmt,
        });
    }
    let mut parser = JsonParser::new(raw);
    let root = parser
        .parse_val(0)
        .map_err(|e| Error::InvalidModel(format!("malformed JSON model: {e}")))?;
    parser.skip_ws();
    if parser.pos != raw.len() {
        return Err(Error::InvalidModel(
            "trailing bytes after JSON model".to_string(),
        ));
    }
    let map = match root {
        JsonVal::Obj(m) => m,
        _ => {
            return Err(Error::InvalidModel(
                "JSON model root must be an object".to_string(),
            ))
        }
    };

    const KNOWN_KEYS: &[&str] = &[
        "format",
        "featureNames",
        "classLabels",
        "splitOperator",
        "link",
        "treeRoots",
        "treeClassIndex",
        "treeWeights",
        "baseScores",
        "featureIndices",
        "thresholds",
        "leftChildren",
        "rightChildren",
        "nodeFlags",
        "leafValues",
        "leafIndices",
        "exporter",
        "sourceFramework",
    ];
    for key in map.keys() {
        if !KNOWN_KEYS.contains(&key.as_str()) {
            return Err(Error::InvalidModel(format!(
                "unknown field `{key}` in JSON model"
            )));
        }
    }

    match map.get("format") {
        Some(JsonVal::Str(s)) if s == "moonwater-tree-json-v1" => {}
        Some(JsonVal::Str(other)) => {
            return Err(Error::InvalidModel(format!(
                "unsupported JSON model format `{other}`; expected `moonwater-tree-json-v1`"
            )))
        }
        _ => {
            return Err(Error::InvalidModel(
                "JSON model missing required string `format`".to_string(),
            ))
        }
    }

    let split_operator = match map.get("splitOperator") {
        Some(JsonVal::Str(s)) => SplitOperator::parse_model(s)?,
        _ => {
            return Err(Error::InvalidModel(
                "JSON model missing required string `splitOperator`".to_string(),
            ))
        }
    };
    let declared_link = match map.get("link") {
        Some(JsonVal::Str(s)) => Link::parse_model(s)?,
        _ => {
            return Err(Error::InvalidModel(
                "JSON model missing required string `link`".to_string(),
            ))
        }
    };

    let feature_names = json_req_string_vec(&map, "featureNames")?;
    let class_labels = match map.get("classLabels") {
        None | Some(JsonVal::Null) => None,
        Some(JsonVal::Arr(_)) => Some(json_req_string_vec(&map, "classLabels")?),
        Some(_) => {
            return Err(Error::InvalidModel(
                "`classLabels` must be a string array or null".to_string(),
            ))
        }
    };

    let tree_roots = json_req_i32_vec(&map, "treeRoots")?;
    let tree_class_index = json_req_i32_vec(&map, "treeClassIndex")?;
    let tree_weights = json_req_f64_vec(&map, "treeWeights")?;
    let base_scores = json_req_f64_vec(&map, "baseScores")?;
    let feature_indices = json_req_i32_vec(&map, "featureIndices")?;
    let thresholds = json_req_f64_vec(&map, "thresholds")?;
    let left_children = json_req_i32_vec(&map, "leftChildren")?;
    let right_children = json_req_i32_vec(&map, "rightChildren")?;
    let node_flags = json_req_u8_vec(&map, "nodeFlags")?;

    let leaf_values = match map.get("leafValues") {
        None | Some(JsonVal::Null) => None,
        Some(JsonVal::Arr(rows)) => {
            let nl = rows.len();
            let n_outputs = base_scores.len();
            let mut flat = Vec::with_capacity(nl.saturating_mul(n_outputs));
            for (r_idx, row) in rows.iter().enumerate() {
                let cols = match row {
                    JsonVal::Arr(a) => a,
                    _ => {
                        return Err(Error::InvalidModel(format!(
                            "`leafValues[{r_idx}]` must be a numeric array"
                        )))
                    }
                };
                if cols.len() != n_outputs {
                    return Err(Error::InvalidModel(format!(
                        "`leafValues[{r_idx}]` length ({}) does not match baseScores ({n_outputs})",
                        cols.len()
                    )));
                }
                for item in cols {
                    match item {
                        JsonVal::Num(f, _) if f.is_finite() => flat.push(*f),
                        _ => {
                            return Err(Error::InvalidModel(
                                "`leafValues` elements must be finite numbers".to_string(),
                            ))
                        }
                    }
                }
            }
            Some((nl, flat))
        }
        Some(_) => {
            return Err(Error::InvalidModel(
                "`leafValues` must be a 2D numeric array or null".to_string(),
            ))
        }
    };

    let leaf_indices = match map.get("leafIndices") {
        None | Some(JsonVal::Null) => None,
        Some(JsonVal::Arr(_)) => Some(json_req_i32_vec(&map, "leafIndices")?),
        Some(_) => {
            return Err(Error::InvalidModel(
                "`leafIndices` must be an integer array or null".to_string(),
            ))
        }
    };

    let raw_ensemble = RawEnsemble {
        feature_names,
        class_labels,
        split_operator,
        declared_link,
        tree_roots,
        tree_class_index,
        tree_weights,
        base_scores,
        feature_indices,
        thresholds,
        left_children,
        right_children,
        node_flags,
        leaf_values,
        leaf_indices,
    };

    compile_ensemble(raw_ensemble, sha256_hex(raw), config, limits)
}

// ============================================================================
// Deterministic Tree Traversal, Aggregation, Link Functions, & Abstention
// ============================================================================

fn stable_sigmoid(z: f64) -> f64 {
    if z >= 0.0 {
        1.0 / (1.0 + (-z).exp())
    } else {
        let ez = z.exp();
        ez / (1.0 + ez)
    }
}

fn evaluate_sample(
    model: &CompiledEnsemble,
    config: &Config,
    sample_id: String,
    values: &[f64],
    observed: &[bool],
) -> Result<SamplePrediction, Error> {
    let total_model_features = model.n_features;
    let observed_feature_count = observed.iter().filter(|&&b| b).count();
    let observed_fraction = (observed_feature_count as f64) / (total_model_features as f64);

    let mut raw_scores = model.base_scores.clone();
    let mut total_splits_traversed: u64 = 0;
    let mut missing_splits_traversed: u64 = 0;

    // Strictly ascending tree order t = 0..n_trees-1 for deterministic f64 accumulation.
    for t in 0..model.n_trees {
        let mut u = model.tree_roots[t];
        loop {
            let f_idx = model.feature_indices[u];
            if f_idx == -1 {
                break;
            }
            let f = f_idx as usize;
            total_splits_traversed += 1;
            let flags = model.node_flags[u];
            let go_left = if observed[f] {
                let x = values[f]; // already normalized: -0.0 -> +0.0
                let thr = model.thresholds[u];
                match model.split_operator {
                    SplitOperator::Le => x <= thr,
                    SplitOperator::Lt => x < thr,
                    SplitOperator::PerNode => {
                        if (flags & NODE_FLAG_SPLIT_STRICT_LT) != 0 {
                            x < thr
                        } else {
                            x <= thr
                        }
                    }
                }
            } else {
                match config.missing_feature_policy {
                    MissingFeaturePolicy::RouteDefault => {
                        missing_splits_traversed += 1;
                        (flags & NODE_FLAG_DEFAULT_LEFT) != 0
                    }
                    MissingFeaturePolicy::Reject => {
                        return Err(Error::MissingRequiredFeature);
                    }
                }
            };
            u = if go_left {
                model.left_children[u] as usize
            } else {
                model.right_children[u] as usize
            };
        }

        let w = model.tree_weights[t];
        match model.tree_class_index[t] {
            Some(ch) => {
                raw_scores[ch] += w * model.thresholds[u];
                if !raw_scores[ch].is_finite() {
                    return Err(Error::InvalidModel(
                        "accumulated raw score overflowed finite f64".to_string(),
                    ));
                }
            }
            None => {
                let leaf_idx = model.leaf_indices.as_ref().unwrap()[u] as usize;
                let leaf_vals = model.leaf_values.as_ref().unwrap();
                let off = leaf_idx * model.n_outputs;
                for c in 0..model.n_outputs {
                    raw_scores[c] += w * leaf_vals[off + c];
                    if !raw_scores[c].is_finite() {
                        return Err(Error::InvalidModel(
                            "accumulated raw score overflowed finite f64".to_string(),
                        ));
                    }
                }
            }
        }
    }

    let missing_splits_fraction = if total_splits_traversed > 0 {
        (missing_splits_traversed as f64) / (total_splits_traversed as f64)
    } else {
        0.0
    };

    let probabilities: Option<Vec<f64>> = match model.effective_link {
        Link::Identity => None,
        Link::Sigmoid => {
            let p1 = stable_sigmoid(raw_scores[0]);
            Some(vec![1.0 - p1, p1])
        }
        Link::Softmax => {
            let max_z = raw_scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let exps: Vec<f64> = raw_scores.iter().map(|&z| (z - max_z).exp()).collect();
            let sum: f64 = exps.iter().sum();
            if sum <= 0.0 || !sum.is_finite() {
                return Err(Error::InvalidModel(
                    "softmax denominator is non-positive or non-finite".to_string(),
                ));
            }
            Some(exps.into_iter().map(|e| e / sum).collect())
        }
        Link::MeanProba => {
            let mut probs = Vec::with_capacity(model.n_outputs);
            let mut total_mass = 0.0_f64;
            for (&score, &w_sum) in raw_scores.iter().zip(&model.mean_proba_weight_sums) {
                let p = score / w_sum;
                if !p.is_finite() || p < 0.0 {
                    return Err(Error::InvalidModel(
                        "`mean_proba` produced negative or non-finite probability".to_string(),
                    ));
                }
                total_mass += p;
                probs.push(p);
            }
            if total_mass <= 0.0 || !total_mass.is_finite() {
                return Err(Error::InvalidModel(
                    "`mean_proba` total probability mass must be > 0".to_string(),
                ));
            }
            Some(probs)
        }
    };

    // Lowest-index argmax tie-breaking for classification link modes.
    let (top_idx_opt, top_probability, top_margin) = match &probabilities {
        Some(probs) => {
            let mut top_idx = 0usize;
            let mut top_prob = probs[0];
            for (idx, &p) in probs.iter().enumerate().skip(1) {
                if p > top_prob {
                    top_prob = p;
                    top_idx = idx;
                }
            }
            let margin = if probs.len() >= 2 {
                let mut second = f64::NEG_INFINITY;
                for (idx, &p) in probs.iter().enumerate() {
                    if idx != top_idx && p > second {
                        second = p;
                    }
                }
                (top_prob - second).max(0.0)
            } else {
                top_prob
            };
            (Some(top_idx), Some(top_prob), Some(margin))
        }
        None => (None, None, None),
    };

    // Canonical abstention gate order (ADR-0039 §3.4).
    let mut abstain_reasons: Vec<&'static str> = Vec::new();
    if let Some(min_f) = config.min_observed_features {
        if observed_feature_count < min_f {
            abstain_reasons.push("insufficient_observed_features");
        }
    }
    if let Some(min_frac) = config.min_observed_fraction {
        if observed_fraction < min_frac {
            abstain_reasons.push("low_observed_fraction");
        }
    }
    if let Some(max_msf) = config.max_missing_splits_fraction {
        if total_splits_traversed > 0 && missing_splits_fraction > max_msf {
            abstain_reasons.push("excessive_missing_splits");
        }
    }
    if let (Some(min_p), Some(tp)) = (config.min_top_probability, top_probability) {
        if tp < min_p {
            abstain_reasons.push("low_top_probability");
        }
    }
    if let (Some(min_m), Some(tm)) = (config.min_top_margin, top_margin) {
        if tm < min_m {
            abstain_reasons.push("low_top_margin");
        }
    }

    let abstain = !abstain_reasons.is_empty();
    let (predicted_index, predicted_class) = if abstain {
        (None, None)
    } else if let Some(top_idx) = top_idx_opt {
        let lbl = model
            .class_labels
            .as_ref()
            .map(|v| v[top_idx].clone())
            .unwrap_or_else(|| format!("class_{top_idx}"));
        (Some(top_idx), Some(lbl))
    } else {
        (None, None)
    };

    Ok(SamplePrediction {
        sample_id,
        observed_feature_count,
        total_model_features,
        observed_fraction,
        missing_splits_traversed,
        total_splits_traversed,
        missing_splits_fraction,
        raw_scores,
        probabilities,
        abstain,
        abstain_reasons,
        predicted_index,
        predicted_class,
        top_probability,
        top_margin,
    })
}

// ============================================================================
// Streaming Session (`moonwater-stream-v1`, port order `["model", "features"]`)
// ============================================================================

/// Stateful streaming inference runner (`moonwater-stream-v1`).
pub struct TreeInferStream {
    config: Config,
    limits: Limits,
    model_buf: Vec<u8>,
    model_done: bool,
    compiled: Option<CompiledEnsemble>,
    feat_buf: Vec<u8>,
    feat_bytes_seen: usize,
    feat_magic: Vec<u8>,
    feat_magic_checked: bool,
    feat_line_no: usize,
    feat_done: bool,
    // FeatureTsv accumulator (single sample)
    single_values: Vec<f64>,
    single_observed: Vec<bool>,
    single_seen: Vec<bool>,
    // WideTsv state (multi-sample streaming)
    wide_col_map: Option<Vec<Option<usize>>>,
    predictions: Vec<SamplePrediction>,
}

impl TreeInferStream {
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
            single_values: Vec::new(),
            single_observed: Vec::new(),
            single_seen: Vec::new(),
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
        let compiled = match self.config.model_format {
            ModelFormat::Safetensors => parse_safetensors_model(&raw, &self.config, &self.limits)?,
            ModelFormat::Json => parse_json_model(&raw, &self.config, &self.limits)?,
        };
        let d = compiled.n_features;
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

    fn parse_observed_float(&self, raw_val: &str, line_no: usize) -> Result<Option<f64>, Error> {
        let v: f64 = raw_val.parse().map_err(|_| Error::InvalidFeatures {
            line: line_no,
            detail: "invalid numeric feature value".to_string(),
        })?;
        if v.is_nan() {
            if self.config.treat_nan_as_missing {
                return Ok(None);
            }
            return Err(Error::NonFiniteFeature { line: line_no });
        }
        if !v.is_finite() {
            return Err(Error::NonFiniteFeature { line: line_no });
        }
        // Normalize -0.0 to +0.0.
        Ok(Some(if v == 0.0 { 0.0 } else { v }))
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
                let target_idx = {
                    let model = self.compiled.as_ref().unwrap();
                    let Some(&idx) = model.feature_name_to_idx.get(feat_id) else {
                        return Ok(()); // Extra features outside model's `feature_names` are ignored cleanly.
                    };
                    idx
                };
                if self.single_seen[target_idx] {
                    return Err(Error::InvalidFeatures {
                        line: line_no,
                        detail: "duplicate feature row for model input index".to_string(),
                    });
                }
                self.single_seen[target_idx] = true;
                if obs {
                    if let Some(v) = self.parse_observed_float(val_s, line_no)? {
                        self.single_values[target_idx] = v;
                        self.single_observed[target_idx] = true;
                    }
                }
                Ok(())
            }
            FeatureFormat::WideTsv => {
                if line_no == 1 {
                    if cols.len() < 2 || cols[0] != "sample_id" {
                        return Err(Error::InvalidFeatures {
                            line: 1,
                            detail: "expected `wide_tsv` header `sample_id\\t<f1>\\t...`"
                                .to_string(),
                        });
                    }
                    let model = self.compiled.as_ref().unwrap();
                    let header_feats = &cols[1..];
                    let mut seen = HashSet::with_capacity(header_feats.len());
                    let mut mapping = Vec::with_capacity(header_feats.len());
                    for &col_name in header_feats {
                        if let Some(&idx) = model.feature_name_to_idx.get(col_name) {
                            if !seen.insert(idx) {
                                return Err(Error::InvalidFeatures {
                                    line: 1,
                                    detail: "duplicate feature column in wide_tsv header"
                                        .to_string(),
                                });
                            }
                            mapping.push(Some(idx));
                        } else {
                            mapping.push(None);
                        }
                    }
                    self.wide_col_map = Some(mapping);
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
                let n_features = self.compiled.as_ref().unwrap().n_features;
                let mut vals = vec![0.0; n_features];
                let mut obs = vec![false; n_features];
                for (&raw_val, &mapped) in cols[1..].iter().zip(col_map.iter()) {
                    let Some(idx) = mapped else {
                        continue;
                    };
                    if raw_val.is_empty() || raw_val == "NA" || raw_val == "." {
                        continue;
                    }
                    if let Some(v) = self.parse_observed_float(raw_val, line_no)? {
                        vals[idx] = v;
                        obs[idx] = true;
                    }
                }
                let model = self.compiled.as_ref().unwrap();
                let pred =
                    evaluate_sample(model, &self.config, sample_id.to_string(), &vals, &obs)?;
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
                let pred = evaluate_sample(
                    &model,
                    &self.config,
                    self.config.sample_id.clone(),
                    &self.single_values,
                    &self.single_observed,
                )?;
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
            model_format: model.model_format,
            split_operator: model.split_operator,
            link: model.effective_link,
            n_features: model.n_features,
            n_outputs: model.n_outputs,
            n_trees: model.n_trees,
            n_nodes: model.n_nodes,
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
    let mut stream = TreeInferStream::new(config.clone(), *limits)?;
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
    Num(f64, Option<i64>),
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
        let i = if !s.contains('.') && !s.contains('e') && !s.contains('E') {
            s.parse::<i64>().ok()
        } else {
            None
        };
        Ok(JsonVal::Num(f, i))
    }
}

fn parse_nullable_f64(val: JsonVal, field: &str) -> Result<Option<f64>, Error> {
    match val {
        JsonVal::Null => Ok(None),
        JsonVal::Num(f, _) => Ok(Some(f)),
        JsonVal::Str(s) => {
            let f = s.parse::<f64>().map_err(|_| {
                Error::InvalidConfig(format!("`{field}` must be a valid decimal number"))
            })?;
            Ok(Some(f))
        }
        _ => Err(Error::InvalidConfig(format!(
            "`{field}` must be a number, decimal string, or null"
        ))),
    }
}

/// Parse strict JSON configuration for `moonwater.tree-infer@0.1.0`.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let is_blank = bytes
        .iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'));
    if is_blank {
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
            "modelFormat" => match val {
                JsonVal::Str(s) => cfg.model_format = ModelFormat::parse(&s)?,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`modelFormat` must be a string".to_string(),
                    ))
                }
            },
            "format" => match val {
                JsonVal::Str(s) => cfg.format = FeatureFormat::parse(&s)?,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`format` must be a string".to_string(),
                    ))
                }
            },
            "linkOverride" => match val {
                JsonVal::Null => cfg.link_override = None,
                JsonVal::Str(s) => cfg.link_override = Some(Link::parse_config(&s)?),
                _ => {
                    return Err(Error::InvalidConfig(
                        "`linkOverride` must be a string or null".to_string(),
                    ))
                }
            },
            "missingFeaturePolicy" => match val {
                JsonVal::Str(s) => cfg.missing_feature_policy = MissingFeaturePolicy::parse(&s)?,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`missingFeaturePolicy` must be a string".to_string(),
                    ))
                }
            },
            "treatNanAsMissing" => match val {
                JsonVal::Bool(b) => cfg.treat_nan_as_missing = b,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`treatNanAsMissing` must be a boolean".to_string(),
                    ))
                }
            },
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
                JsonVal::Num(_, Some(i)) if i >= 0 => {
                    cfg.min_observed_features = Some(usize::try_from(i).map_err(|_| {
                        Error::InvalidConfig("`minObservedFeatures` overflows usize".to_string())
                    })?);
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`minObservedFeatures` must be a non-negative integer or null".to_string(),
                    ))
                }
            },
            "minObservedFraction" => {
                cfg.min_observed_fraction = parse_nullable_f64(val, "minObservedFraction")?;
            }
            "maxMissingSplitsFraction" => {
                cfg.max_missing_splits_fraction =
                    parse_nullable_f64(val, "maxMissingSplitsFraction")?;
            }
            "minTopProbability" => {
                cfg.min_top_probability = parse_nullable_f64(val, "minTopProbability")?;
            }
            "minTopMargin" => {
                cfg.min_top_margin = parse_nullable_f64(val, "minTopMargin")?;
            }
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

    enum TestTensor<'a> {
        I32(&'a [usize], &'a [i32]),
        F64(&'a [usize], &'a [f64]),
        F32(&'a [usize], &'a [f32]),
        U8(&'a [usize], &'a [u8]),
    }

    fn build_safetensors(meta: &[(&str, &str)], tensors: &[(&str, TestTensor<'_>)]) -> Vec<u8> {
        let mut payload = Vec::new();
        let mut hdr = String::from("{\"__metadata__\":{");
        for (i, &(k, v)) in meta.iter().enumerate() {
            if i > 0 {
                hdr.push(',');
            }
            write_json_str(&mut hdr, k);
            hdr.push(':');
            write_json_str(&mut hdr, v);
        }
        hdr.push('}');
        for (name, t) in tensors {
            hdr.push(',');
            write_json_str(&mut hdr, name);
            let start = payload.len();
            let (dtype, shape): (&str, &[usize]) = match t {
                TestTensor::I32(sh, vals) => {
                    for &v in *vals {
                        payload.extend_from_slice(&v.to_le_bytes());
                    }
                    ("I32", sh)
                }
                TestTensor::F64(sh, vals) => {
                    for &v in *vals {
                        payload.extend_from_slice(&v.to_le_bytes());
                    }
                    ("F64", sh)
                }
                TestTensor::F32(sh, vals) => {
                    for &v in *vals {
                        payload.extend_from_slice(&v.to_le_bytes());
                    }
                    ("F32", sh)
                }
                TestTensor::U8(sh, vals) => {
                    payload.extend_from_slice(vals);
                    ("U8", sh)
                }
            };
            let end = payload.len();
            let shape_s = shape
                .iter()
                .map(|d| d.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let _ = write!(
                hdr,
                ":{{\"dtype\":\"{dtype}\",\"shape\":[{shape_s}],\"data_offsets\":[{start},{end}]}}"
            );
        }
        hdr.push('}');
        let mut out = Vec::new();
        out.extend_from_slice(&(hdr.len() as u64).to_le_bytes());
        out.extend_from_slice(hdr.as_bytes());
        out.extend_from_slice(&payload);
        out
    }

    fn demo_gbdt_safetensors(split_op: &str) -> Vec<u8> {
        build_safetensors(
            &[
                ("format", "moonwater.tree-ensemble.v1"),
                ("feature_names", r#"["cg0001","cg0002","cg0003","cg0004"]"#),
                ("class_labels", r#"["synthetic_neg","synthetic_pos"]"#),
                ("split_operator", split_op),
                ("link", "sigmoid"),
            ],
            &[
                ("tree_roots", TestTensor::I32(&[2], &[0, 5])),
                ("tree_class_index", TestTensor::I32(&[2], &[0, 0])),
                ("tree_weights", TestTensor::F64(&[2], &[1.0, 1.0])),
                ("base_scores", TestTensor::F64(&[1], &[0.0])),
                (
                    "feature_indices",
                    TestTensor::I32(&[8], &[0, -1, 1, -1, -1, 2, -1, -1]),
                ),
                (
                    "thresholds",
                    TestTensor::F64(&[8], &[0.5, -1.5, 0.75, 0.5, 2.0, 0.5, -0.5, 1.0]),
                ),
                (
                    "left_children",
                    TestTensor::I32(&[8], &[1, -1, 3, -1, -1, 6, -1, -1]),
                ),
                (
                    "right_children",
                    TestTensor::I32(&[8], &[2, -1, 4, -1, -1, 7, -1, -1]),
                ),
                (
                    "node_flags",
                    TestTensor::U8(&[8], &[1, 0, 0, 0, 0, 1, 0, 0]),
                ),
            ],
        )
    }

    #[test]
    fn gbdt_boundary_lt_vs_le_and_streaming_parity() {
        let feats = b"\
feature_id\tvalue\tobserved\tvalid_cov\tmod_count\n\
cg0001\t0.500000\t1\t10\t5\n\
cg0002\t0.800000\t1\t10\t8\n\
cg0003\t0.600000\t1\t10\t6\n\
cg0004\t0.200000\t1\t10\t2\n";

        // Under "lt": cg0001 == 0.5 goes RIGHT -> node 2 -> node 4 (+2.0), tree 1 -> +1.0 => score 3.0
        let model_lt = demo_gbdt_safetensors("lt");
        let cfg = Config::default();
        let rep_lt = infer(model_lt.as_slice(), &feats[..], &cfg, &Limits::default()).unwrap();
        let p_lt = &rep_lt.predictions[0];
        assert!(!p_lt.abstain);
        assert_eq!(p_lt.predicted_class.as_deref(), Some("synthetic_pos"));
        assert_eq!(p_lt.predicted_index, Some(1));
        assert!((p_lt.raw_scores[0] - 3.0).abs() < 1e-12);
        assert_eq!(p_lt.total_splits_traversed, 3);
        assert_eq!(p_lt.missing_splits_traversed, 0);

        // Under "le": cg0001 == 0.5 goes LEFT -> node 1 (-1.5), tree 1 -> +1.0 => score -0.5
        let model_le = demo_gbdt_safetensors("le");
        let rep_le = infer(model_le.as_slice(), &feats[..], &cfg, &Limits::default()).unwrap();
        let p_le = &rep_le.predictions[0];
        assert_eq!(p_le.predicted_class.as_deref(), Some("synthetic_neg"));
        assert_eq!(p_le.predicted_index, Some(0));
        assert!((p_le.raw_scores[0] - (-0.5)).abs() < 1e-12);
        assert_eq!(p_le.total_splits_traversed, 2);

        // Chunk-size invariance
        let expected = rep_lt.to_canonical_json();
        for chunk in [1usize, 7, 67, 4096] {
            let mut st = TreeInferStream::new(cfg.clone(), Limits::default()).unwrap();
            for c in model_lt.chunks(chunk) {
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
    fn missing_routing_all_five_abstention_gates_and_reject_policy() {
        let model = demo_gbdt_safetensors("lt");
        let feats = b"\
feature_id\tvalue\tobserved\tvalid_cov\tmod_count\n\
cg0001\t0.800000\t1\t10\t8\n\
cg0002\tNA\t0\t0\t0\n\
cg0003\tNA\t0\t0\t0\n\
cg0004\t0.100000\t1\t10\t1\n";

        let cfg = parse_config(
            br#"{"minObservedFeatures":3,"minObservedFraction":"0.75","maxMissingSplitsFraction":"0.5","minTopProbability":"0.9","minTopMargin":"0.7"}"#,
        )
        .unwrap();
        let rep = infer(model.as_slice(), &feats[..], &cfg, &Limits::default()).unwrap();
        let p = &rep.predictions[0];
        assert!(p.abstain);
        assert_eq!(p.predicted_class, None);
        assert_eq!(p.predicted_index, None);
        assert!((p.raw_scores[0] - 1.5).abs() < 1e-12);
        assert_eq!(p.missing_splits_traversed, 2);
        assert_eq!(p.total_splits_traversed, 3);
        assert_eq!(
            p.abstain_reasons,
            vec![
                "insufficient_observed_features",
                "low_observed_fraction",
                "excessive_missing_splits",
                "low_top_probability",
                "low_top_margin",
            ]
        );

        // Under missingFeaturePolicy=reject, fail closed with missing_required_feature
        let rej_cfg = parse_config(br#"{"missingFeaturePolicy":"reject"}"#).unwrap();
        let err = infer(model.as_slice(), &feats[..], &rej_cfg, &Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "missing_required_feature");
    }

    #[test]
    fn vector_leaf_random_forest_mean_proba_and_permutation_invariance() {
        let model = build_safetensors(
            &[
                ("format", "moonwater.tree-ensemble.v1"),
                ("feature_names", r#"["f0","f1","f2"]"#),
                ("class_labels", r#"["class_A","class_B","class_C"]"#),
                ("split_operator", "le"),
                ("link", "mean_proba"),
            ],
            &[
                ("tree_roots", TestTensor::I32(&[2], &[0, 3])),
                ("tree_class_index", TestTensor::I32(&[2], &[-1, -1])),
                ("tree_weights", TestTensor::F32(&[2], &[0.5, 0.5])),
                ("base_scores", TestTensor::F64(&[3], &[0.0, 0.0, 0.0])),
                (
                    "feature_indices",
                    TestTensor::I32(&[6], &[0, -1, -1, 1, -1, -1]),
                ),
                (
                    "thresholds",
                    TestTensor::F64(&[6], &[0.5, 0.0, 0.0, 0.5, 0.0, 0.0]),
                ),
                (
                    "left_children",
                    TestTensor::I32(&[6], &[1, -1, -1, 4, -1, -1]),
                ),
                (
                    "right_children",
                    TestTensor::I32(&[6], &[2, -1, -1, 5, -1, -1]),
                ),
                ("node_flags", TestTensor::U8(&[6], &[1, 0, 0, 0, 0, 0])),
                (
                    "leaf_values",
                    TestTensor::F64(
                        &[4, 3],
                        &[0.8, 0.1, 0.1, 0.1, 0.7, 0.2, 0.6, 0.2, 0.2, 0.2, 0.2, 0.6],
                    ),
                ),
                ("leaf_indices", TestTensor::I32(&[6], &[-1, 0, 1, -1, 2, 3])),
            ],
        );

        let wide_a = b"sample_id\tf0\tf1\tf2\ns1\t0.5\t0.5\t0.0\ns2\tNA\tNA\t1.0\n";
        let wide_b = b"sample_id\tf2\tf1\tf0\ns1\t999.0\t0.5\t0.5\ns2\t-42.0\tNA\tNA\n";
        let cfg = parse_config(br#"{"format":"wide_tsv"}"#).unwrap();

        let rep_a = infer(model.as_slice(), &wide_a[..], &cfg, &Limits::default()).unwrap();
        let rep_b = infer(model.as_slice(), &wide_b[..], &cfg, &Limits::default()).unwrap();
        // Column permutation + unreferenced feature (f2) perturbation -> byte-identical JSON!
        assert_eq!(rep_a.to_canonical_json(), rep_b.to_canonical_json());
        assert_eq!(
            rep_a.predictions[0].predicted_class.as_deref(),
            Some("class_A")
        );
        assert!((rep_a.predictions[0].probabilities.as_ref().unwrap()[0] - 0.7).abs() < 1e-12);
        assert_eq!(rep_a.predictions[1].missing_splits_traversed, 2);
    }

    #[test]
    fn json_model_format_per_node_and_nan_policy() {
        let model_json = br#"{
            "format": "moonwater-tree-json-v1",
            "featureNames": ["x0", "x1"],
            "splitOperator": "per_node",
            "link": "identity",
            "treeRoots": [0],
            "treeClassIndex": [0],
            "treeWeights": [1.0],
            "baseScores": [1.0],
            "featureIndices": [0, -1, 1, -1, -1],
            "thresholds": [0.0, 10.0, 0.0, 20.0, 30.0],
            "leftChildren": [1, -1, 3, -1, -1],
            "rightChildren": [2, -1, 4, -1, -1],
            "nodeFlags": [2, 0, 1, 0, 0]
        }"#;
        // Node 0: flag 0x02 => strict `<`, threshold 0.0; x0 = -0.0 normalized to +0.0 => 0.0 < 0.0 false -> right (node 2)
        // Node 2: flag 0x01 => `<=` and default_left=true; x1 = NaN with treatNanAsMissing=true -> left (node 3 => 20.0)
        // Raw score: 1.0 + 20.0 = 21.0
        let feats = b"sample_id\tx0\tx1\ns1\t-0.0\tNaN\n";

        let cfg_reject_nan =
            parse_config(br#"{"modelFormat":"json","format":"wide_tsv"}"#).unwrap();
        let err = infer(
            &model_json[..],
            &feats[..],
            &cfg_reject_nan,
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "non_finite_feature");

        let cfg_allow_nan =
            parse_config(br#"{"modelFormat":"json","format":"wide_tsv","treatNanAsMissing":true}"#)
                .unwrap();
        let rep = infer(
            &model_json[..],
            &feats[..],
            &cfg_allow_nan,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(rep.predictions[0].probabilities, None);
        assert_eq!(rep.predictions[0].predicted_class, None);
        assert!((rep.predictions[0].raw_scores[0] - 21.0).abs() < 1e-12);
        assert_eq!(rep.predictions[0].missing_splits_traversed, 1);

        // Inf STILL fails closed even when treatNanAsMissing=true
        let inf_feats = b"sample_id\tx0\tx1\ns1\tinf\t0.0\n";
        let err_inf = infer(
            &model_json[..],
            &inf_feats[..],
            &cfg_allow_nan,
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err_inf.kind_name(), "non_finite_feature");
    }

    #[test]
    fn fail_closed_invalid_models() {
        let feats = b"feature_id\tvalue\tobserved\tvalid_cov\tmod_count\nf0\t0.0\t1\t1\t0\n";
        let cfg_json = parse_config(br#"{"modelFormat":"json"}"#).unwrap();

        // 1. Cycle / non-topological child (left_child <= u)
        let cyclic = br#"{"format":"moonwater-tree-json-v1","featureNames":["f0"],"splitOperator":"le","link":"identity","treeRoots":[0],"treeClassIndex":[0],"treeWeights":[1.0],"baseScores":[0.0],"featureIndices":[0,-1],"thresholds":[0.5,1.0],"leftChildren":[0,-1],"rightChildren":[1,-1],"nodeFlags":[0,0]}"#;
        assert_eq!(
            infer(&cyclic[..], &feats[..], &cfg_json, &Limits::default())
                .unwrap_err()
                .kind_name(),
            "invalid_model"
        );

        // 2. Non-zero reserved bits in node_flags
        let bad_flag = br#"{"format":"moonwater-tree-json-v1","featureNames":["f0"],"splitOperator":"le","link":"identity","treeRoots":[0],"treeClassIndex":[0],"treeWeights":[1.0],"baseScores":[0.0],"featureIndices":[0,-1,-1],"thresholds":[0.5,1.0,2.0],"leftChildren":[1,-1,-1],"rightChildren":[2,-1,-1],"nodeFlags":[4,0,0]}"#;
        assert_eq!(
            infer(&bad_flag[..], &feats[..], &cfg_json, &Limits::default())
                .unwrap_err()
                .kind_name(),
            "invalid_model"
        );

        // 3. Missing splitOperator
        let no_op = br#"{"format":"moonwater-tree-json-v1","featureNames":["f0"],"link":"identity","treeRoots":[0],"treeClassIndex":[0],"treeWeights":[1.0],"baseScores":[0.0],"featureIndices":[-1],"thresholds":[1.0],"leftChildren":[-1],"rightChildren":[-1],"nodeFlags":[0]}"#;
        assert_eq!(
            infer(&no_op[..], &feats[..], &cfg_json, &Limits::default())
                .unwrap_err()
                .kind_name(),
            "invalid_model"
        );
    }

    #[test]
    fn sha256_and_tie_breaking() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // Sigmoid at raw score 0.0 -> [0.5, 0.5] -> lowest class index 0 wins!
        let tie_model = br#"{"format":"moonwater-tree-json-v1","featureNames":["f0"],"classLabels":["c0","c1"],"splitOperator":"le","link":"sigmoid","treeRoots":[0],"treeClassIndex":[0],"treeWeights":[1.0],"baseScores":[0.0],"featureIndices":[-1],"thresholds":[0.0],"leftChildren":[-1],"rightChildren":[-1],"nodeFlags":[0]}"#;
        let feats = b"feature_id\tvalue\tobserved\tvalid_cov\tmod_count\nf0\t1.0\t1\t1\t1\n";
        let cfg = parse_config(br#"{"modelFormat":"json"}"#).unwrap();
        let rep = infer(&tie_model[..], &feats[..], &cfg, &Limits::default()).unwrap();
        assert_eq!(rep.predictions[0].predicted_index, Some(0));
        assert_eq!(rep.predictions[0].predicted_class.as_deref(), Some("c0"));
    }
}
