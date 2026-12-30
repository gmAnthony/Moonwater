//! Moonwater Microtool: `moonwater.mlp-infer`
//! Version: `1.0.0`
//! Contract: `specs/tools/mlp-infer-v1.md` (Numerical profile: Numerically equivalent; deterministic IEEE-754 `f64`)
//! License: `MIT OR Apache-2.0`
//! Dependencies: none (pure Rust `std` only; 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `model` (materialize-index), `features` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! Scientific honesty notice: `moonwater.mlp-infer` is a Tier B generic
//! frozen-model MLP/dense inference runner (`scientificValidation: "not-provided"`).
//! Project Moonwater ships zero clinical model weights.
//!
//! # Example
//!
//! ```
//! use moonwater_mlp_infer::{infer, parse_config, Limits};
//!
//! // Build a minimal 1-layer safetensors model (1x2 linear, F64)
//! let header = r#"{"w":{"dtype":"F64","shape":[1,2],"data_offsets":[0,16]}}"#;
//! let mut model = Vec::new();
//! model.extend_from_slice(&(header.len() as u64).to_le_bytes());
//! model.extend_from_slice(header.as_bytes());
//! model.extend_from_slice(&2.0_f64.to_le_bytes());
//! model.extend_from_slice(&3.0_f64.to_le_bytes());
//!
//! let config = parse_config(
//!     br#"{"format":"tsv","layers":[{"type":"linear","weight":"w"}],"outputActivation":"none"}"#,
//! )?;
//! let features: &[u8] = b"sample_id\tf1\tf2\ns1\t1.0\t2.0\n";
//! let mut out = Vec::new();
//! let report = infer(model.as_slice(), features, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.sample_count, 1);
//! assert_eq!(report.predictions[0].logits, vec![8.0]);
//! # Ok::<(), moonwater_mlp_infer::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::io::{self, Read, Write};

const MAGIC_LEN: usize = 6;
const MAX_JSON_DEPTH: usize = 64;
const SQRT_2_OVER_PI: f64 = 0.797_884_560_802_865_4;
const FRAC_1_SQRT_PI: f64 = 0.564_189_583_547_756_3;

/// Explicit input feature format (never auto-detected or sniffed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FeatureFormat {
    /// Headered UTF-8 TSV: `sample_id\t<col1>\t<col2>...`
    #[default]
    Tsv,
    /// Single-sample BED4+ genomic feature table (e.g. `bed-map` / `bed-sample` output).
    BedValues,
}

impl FeatureFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            FeatureFormat::Tsv => "tsv",
            FeatureFormat::BedValues => "bed_values",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "tsv" => Ok(FeatureFormat::Tsv),
            "bed_values" => Ok(FeatureFormat::BedValues),
            other => Err(Error::InvalidConfig(format!(
                "unsupported format `{other}`; expected `tsv` or `bed_values`"
            ))),
        }
    }
}

/// Supported elementwise activation functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationFn {
    Relu,
    Gelu,
    GeluTanh,
    Sigmoid,
    Tanh,
}

impl ActivationFn {
    pub const fn as_str(self) -> &'static str {
        match self {
            ActivationFn::Relu => "relu",
            ActivationFn::Gelu => "gelu",
            ActivationFn::GeluTanh => "gelu_tanh",
            ActivationFn::Sigmoid => "sigmoid",
            ActivationFn::Tanh => "tanh",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "relu" => Ok(ActivationFn::Relu),
            "gelu" => Ok(ActivationFn::Gelu),
            "gelu_tanh" => Ok(ActivationFn::GeluTanh),
            "sigmoid" => Ok(ActivationFn::Sigmoid),
            "tanh" => Ok(ActivationFn::Tanh),
            other => Err(Error::InvalidConfig(format!(
                "unsupported activation fn `{other}`; expected `relu`, `gelu`, `gelu_tanh`, `sigmoid`, or `tanh`"
            ))),
        }
    }
}

/// Output probability transformation applied to final logits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputActivation {
    None,
    #[default]
    Softmax,
    Sigmoid,
}

impl OutputActivation {
    pub const fn as_str(self) -> &'static str {
        match self {
            OutputActivation::None => "none",
            OutputActivation::Softmax => "softmax",
            OutputActivation::Sigmoid => "sigmoid",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "none" => Ok(OutputActivation::None),
            "softmax" => Ok(OutputActivation::Softmax),
            "sigmoid" => Ok(OutputActivation::Sigmoid),
            other => Err(Error::InvalidConfig(format!(
                "unsupported outputActivation `{other}`; expected `none`, `softmax`, or `sigmoid`"
            ))),
        }
    }
}

/// Policy for missing features or `.` values in `bed_values` format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MissingFeaturePolicy {
    #[default]
    Reject,
    Zero,
}

impl MissingFeaturePolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            MissingFeaturePolicy::Reject => "reject",
            MissingFeaturePolicy::Zero => "zero",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "reject" => Ok(MissingFeaturePolicy::Reject),
            "zero" => Ok(MissingFeaturePolicy::Zero),
            other => Err(Error::InvalidConfig(format!(
                "unsupported missingFeaturePolicy `{other}`; expected `reject` or `zero`"
            ))),
        }
    }
}

/// Policy for duplicate matching feature names in `bed_values` format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DuplicateFeaturePolicy {
    #[default]
    Reject,
    Last,
}

impl DuplicateFeaturePolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            DuplicateFeaturePolicy::Reject => "reject",
            DuplicateFeaturePolicy::Last => "last",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "reject" => Ok(DuplicateFeaturePolicy::Reject),
            "last" => Ok(DuplicateFeaturePolicy::Last),
            other => Err(Error::InvalidConfig(format!(
                "unsupported duplicateFeaturePolicy `{other}`; expected `reject` or `last`"
            ))),
        }
    }
}

/// Input feature encoding mode (ADR-0018).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FeatureEncoding {
    /// Pass observed numeric feature values directly to the first layer.
    #[default]
    Raw,
    /// Map observed values `>= bipolarThreshold` to `+1.0`, `< bipolarThreshold` to `-1.0`,
    /// and missing/`.` values (under `missingFeaturePolicy == "zero"`) to `0.0`.
    BipolarThreshold,
}

impl FeatureEncoding {
    pub const fn as_str(self) -> &'static str {
        match self {
            FeatureEncoding::Raw => "raw",
            FeatureEncoding::BipolarThreshold => "bipolar_threshold",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "raw" => Ok(FeatureEncoding::Raw),
            "bipolar_threshold" => Ok(FeatureEncoding::BipolarThreshold),
            other => Err(Error::InvalidConfig(format!(
                "unsupported featureEncoding `{other}`; expected `raw` or `bipolar_threshold`"
            ))),
        }
    }
}

/// Aggregation policy across submodels when `ensembleModels` is configured (ADR-0018).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EnsembleAggregation {
    /// Average per-submodel probabilities (and average logits for reporting).
    #[default]
    MeanProbabilities,
    /// Average per-submodel logits first, then apply output activation once.
    MeanLogits,
}

impl EnsembleAggregation {
    pub const fn as_str(self) -> &'static str {
        match self {
            EnsembleAggregation::MeanProbabilities => "mean_probabilities",
            EnsembleAggregation::MeanLogits => "mean_logits",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "mean_probabilities" => Ok(EnsembleAggregation::MeanProbabilities),
            "mean_logits" => Ok(EnsembleAggregation::MeanLogits),
            other => Err(Error::InvalidConfig(format!(
                "unsupported ensembleAggregation `{other}`; expected `mean_probabilities` or `mean_logits`"
            ))),
        }
    }
}

/// Optional intraoperative abstention gate configuration (ADR-0018).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AbstentionConfig {
    pub min_covered_features: usize,
    pub min_confidence: f64,
    pub min_margin: f64,
}

impl Default for AbstentionConfig {
    fn default() -> Self {
        Self {
            min_covered_features: 0,
            min_confidence: 0.0,
            min_margin: 0.0,
        }
    }
}

/// Explicit specification of one layer in the frozen MLP stack.
#[derive(Debug, Clone, PartialEq)]
pub enum LayerSpec {
    Linear {
        weight: String,
        bias: Option<String>,
    },
    LayerNorm {
        weight: Option<String>,
        bias: Option<String>,
        eps: f64,
    },
    BatchNorm {
        weight: Option<String>,
        bias: Option<String>,
        running_mean: String,
        running_var: String,
        eps: f64,
    },
    Activation {
        function: ActivationFn,
    },
}

fn validate_layer_stack(stack: &[LayerSpec], prefix: &str) -> Result<(), Error> {
    if stack.is_empty() {
        return Err(Error::InvalidConfig(format!(
            "`{prefix}` must be a non-empty array"
        )));
    }
    let mut has_linear = false;
    for (idx, layer) in stack.iter().enumerate() {
        match layer {
            LayerSpec::Linear { weight, bias } => {
                has_linear = true;
                if weight.is_empty() {
                    return Err(Error::InvalidConfig(format!(
                        "{prefix}[{idx}].weight must be a non-empty tensor name"
                    )));
                }
                if let Some(b) = bias {
                    if b.is_empty() {
                        return Err(Error::InvalidConfig(format!(
                            "{prefix}[{idx}].bias must be non-empty when present"
                        )));
                    }
                }
            }
            LayerSpec::LayerNorm { weight, bias, eps } => {
                if !eps.is_finite() || *eps <= 0.0 {
                    return Err(Error::InvalidConfig(format!(
                        "{prefix}[{idx}].eps must be a finite positive number"
                    )));
                }
                if let Some(w) = weight {
                    if w.is_empty() {
                        return Err(Error::InvalidConfig(format!(
                            "{prefix}[{idx}].weight must be non-empty when present"
                        )));
                    }
                }
                if let Some(b) = bias {
                    if b.is_empty() {
                        return Err(Error::InvalidConfig(format!(
                            "{prefix}[{idx}].bias must be non-empty when present"
                        )));
                    }
                }
            }
            LayerSpec::BatchNorm {
                weight,
                bias,
                running_mean,
                running_var,
                eps,
            } => {
                if !eps.is_finite() || *eps <= 0.0 {
                    return Err(Error::InvalidConfig(format!(
                        "{prefix}[{idx}].eps must be a finite positive number"
                    )));
                }
                if running_mean.is_empty() {
                    return Err(Error::InvalidConfig(format!(
                        "{prefix}[{idx}].runningMean must be a non-empty tensor name"
                    )));
                }
                if running_var.is_empty() {
                    return Err(Error::InvalidConfig(format!(
                        "{prefix}[{idx}].runningVar must be a non-empty tensor name"
                    )));
                }
                if let Some(w) = weight {
                    if w.is_empty() {
                        return Err(Error::InvalidConfig(format!(
                            "{prefix}[{idx}].weight must be non-empty when present"
                        )));
                    }
                }
                if let Some(b) = bias {
                    if b.is_empty() {
                        return Err(Error::InvalidConfig(format!(
                            "{prefix}[{idx}].bias must be non-empty when present"
                        )));
                    }
                }
            }
            LayerSpec::Activation { .. } => {}
        }
    }
    if !has_linear {
        return Err(Error::InvalidConfig(format!(
            "`{prefix}` must contain at least one `linear` layer"
        )));
    }
    Ok(())
}

/// Typed scientific configuration (`schema.moonwater.mlp-infer.v1`).
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub format: FeatureFormat,
    pub layers: Vec<LayerSpec>,
    pub ensemble_models: Option<Vec<Vec<LayerSpec>>>,
    pub ensemble_aggregation: EnsembleAggregation,
    pub output_activation: OutputActivation,
    pub temperature: f64,
    pub feature_encoding: FeatureEncoding,
    pub bipolar_threshold: f64,
    pub abstention: Option<AbstentionConfig>,
    pub feature_names: Option<Vec<String>>,
    pub class_labels: Option<Vec<String>>,
    pub sample_id: String,
    pub feature_name_column: usize,
    pub value_column: usize,
    pub missing_feature_policy: MissingFeaturePolicy,
    pub duplicate_feature_policy: DuplicateFeaturePolicy,
}

impl Config {
    /// Validate invariants that do not depend on the loaded `safetensors` model.
    pub fn validate(&self) -> Result<(), Error> {
        match (&self.layers.is_empty(), &self.ensemble_models) {
            (false, Some(_)) => {
                return Err(Error::InvalidConfig(
                    "`layers` and `ensembleModels` are mutually exclusive".to_string(),
                ));
            }
            (true, None) => {
                return Err(Error::InvalidConfig(
                    "`layers` must be a non-empty array (or provide `ensembleModels`)".to_string(),
                ));
            }
            (false, None) => {
                validate_layer_stack(&self.layers, "layers")?;
            }
            (true, Some(stacks)) => {
                if stacks.is_empty() {
                    return Err(Error::InvalidConfig(
                        "`ensembleModels` must contain at least one model layer stack".to_string(),
                    ));
                }
                for (m_idx, stack) in stacks.iter().enumerate() {
                    validate_layer_stack(stack, &format!("ensembleModels[{m_idx}]"))?;
                }
            }
        }

        if !self.temperature.is_finite() || self.temperature <= 0.0 {
            return Err(Error::InvalidConfig(
                "`temperature` must be a finite positive number".to_string(),
            ));
        }
        if !self.bipolar_threshold.is_finite() {
            return Err(Error::InvalidConfig(
                "`bipolarThreshold` must be a finite number".to_string(),
            ));
        }
        if let Some(ref abs) = self.abstention {
            if !abs.min_confidence.is_finite() || !(0.0..=1.0).contains(&abs.min_confidence) {
                return Err(Error::InvalidConfig(
                    "`abstention.minConfidence` must be a finite number in [0.0, 1.0]".to_string(),
                ));
            }
            if !abs.min_margin.is_finite() || !(0.0..=1.0).contains(&abs.min_margin) {
                return Err(Error::InvalidConfig(
                    "`abstention.minMargin` must be a finite number in [0.0, 1.0]".to_string(),
                ));
            }
        }

        if let Some(ref names) = self.feature_names {
            if names.is_empty() {
                return Err(Error::InvalidConfig(
                    "`featureNames` must be non-empty when provided".to_string(),
                ));
            }
            let mut seen = HashSet::with_capacity(names.len());
            for (idx, name) in names.iter().enumerate() {
                if name.is_empty() {
                    return Err(Error::InvalidConfig(format!(
                        "featureNames[{idx}] must be non-empty"
                    )));
                }
                if !seen.insert(name.as_str()) {
                    return Err(Error::InvalidConfig(format!(
                        "duplicate feature name `{name}` in `featureNames`"
                    )));
                }
            }
        } else if self.format == FeatureFormat::BedValues {
            return Err(Error::InvalidConfig(
                "`featureNames` is required when `format` is `bed_values`".to_string(),
            ));
        }

        if let Some(ref labels) = self.class_labels {
            if labels.is_empty() {
                return Err(Error::InvalidConfig(
                    "`classLabels` must be non-empty when provided".to_string(),
                ));
            }
            for (idx, label) in labels.iter().enumerate() {
                if label.is_empty() {
                    return Err(Error::InvalidConfig(format!(
                        "classLabels[{idx}] must be non-empty"
                    )));
                }
            }
        }

        if self.sample_id.is_empty() {
            return Err(Error::InvalidConfig(
                "`sampleId` must be a non-empty string".to_string(),
            ));
        }
        if self.feature_name_column == 0 {
            return Err(Error::InvalidConfig(
                "`featureNameColumn` must be a 1-based column index >= 1".to_string(),
            ));
        }
        if self.value_column == 0 {
            return Err(Error::InvalidConfig(
                "`valueColumn` must be a 1-based column index >= 1".to_string(),
            ));
        }
        if self.feature_name_column == self.value_column {
            return Err(Error::InvalidConfig(
                "`featureNameColumn` and `valueColumn` must be distinct columns".to_string(),
            ));
        }

        Ok(())
    }
}

/// Execution limits (never change scientific outputs of valid inputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_header_bytes: usize,
    pub max_model_bytes: usize,
    pub max_input_bytes: usize,
    pub max_line_bytes: usize,
    pub max_records: usize,
    pub max_output_bytes: usize,
}

impl Limits {
    pub const DEFAULT_MAX_HEADER_BYTES: usize = 16 * 1024 * 1024;
    pub const DEFAULT_MAX_MODEL_BYTES: usize = 256 * 1024 * 1024;
    pub const DEFAULT_MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;
    pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
    pub const DEFAULT_MAX_RECORDS: usize = 50_000_000;
    pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024 * 1024;

    pub const fn new(
        max_header_bytes: usize,
        max_model_bytes: usize,
        max_input_bytes: usize,
        max_line_bytes: usize,
        max_records: usize,
        max_output_bytes: usize,
    ) -> Self {
        Self {
            max_header_bytes,
            max_model_bytes,
            max_input_bytes,
            max_line_bytes,
            max_records,
            max_output_bytes,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: Self::DEFAULT_MAX_HEADER_BYTES,
            max_model_bytes: Self::DEFAULT_MAX_MODEL_BYTES,
            max_input_bytes: Self::DEFAULT_MAX_INPUT_BYTES,
            max_line_bytes: Self::DEFAULT_MAX_LINE_BYTES,
            max_records: Self::DEFAULT_MAX_RECORDS,
            max_output_bytes: Self::DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

/// Structured errors aligned with Moonwater exit codes (`1`, `2`, `3`, `4`).
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    InvalidConfig(String),
    MalformedSafetensors(String),
    UnsupportedDtype(String),
    NonFiniteWeight(String),
    MissingTensor(String),
    ShapeMismatch(String),
    InvalidBatchNormVar(String),
    FeatureDimMismatch(String),
    ClassLabelsMismatch(String),
    CompressedInput(String),
    InvalidUtf8 {
        line: Option<u64>,
        message: String,
    },
    EmptyInput(String),
    MalformedHeader {
        line: u64,
        message: String,
    },
    DuplicateFeatureColumn {
        line: u64,
        message: String,
    },
    MissingFeature {
        line: Option<u64>,
        message: String,
    },
    MalformedRow {
        line: u64,
        record: u64,
        message: String,
    },
    MalformedBed {
        line: u64,
        record: u64,
        message: String,
    },
    DuplicateFeature {
        line: u64,
        record: u64,
        message: String,
    },
    MissingFeatureValue {
        line: u64,
        record: u64,
        message: String,
    },
    NonFiniteFeature {
        line: u64,
        record: Option<u64>,
        message: String,
    },
    InvalidFeatureValue {
        line: u64,
        record: Option<u64>,
        message: String,
    },
    NonFiniteOutput {
        record: u64,
        message: String,
    },
    HeaderTooLarge(String),
    ModelTooLarge(String),
    InputTooLarge(String),
    LineTooLong(String),
    TooManyRecords(String),
    OutputTooLarge(String),
}

impl Error {
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::Io(_) => 1,
            Error::InvalidConfig(_) => 3,
            Error::HeaderTooLarge(_)
            | Error::ModelTooLarge(_)
            | Error::InputTooLarge(_)
            | Error::LineTooLong(_)
            | Error::TooManyRecords(_)
            | Error::OutputTooLarge(_) => 4,
            _ => 2,
        }
    }

    pub const fn is_config(&self) -> bool {
        matches!(self, Error::InvalidConfig(_))
    }

    pub const fn is_limit(&self) -> bool {
        matches!(
            self,
            Error::HeaderTooLarge(_)
                | Error::ModelTooLarge(_)
                | Error::InputTooLarge(_)
                | Error::LineTooLong(_)
                | Error::TooManyRecords(_)
                | Error::OutputTooLarge(_)
        )
    }

    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::Io(_) => "io_error",
            Error::InvalidConfig(_) => "invalid_config",
            Error::MalformedSafetensors(_) => "malformed_safetensors",
            Error::UnsupportedDtype(_) => "unsupported_dtype",
            Error::NonFiniteWeight(_) => "non_finite_weight",
            Error::MissingTensor(_) => "missing_tensor",
            Error::ShapeMismatch(_) => "shape_mismatch",
            Error::InvalidBatchNormVar(_) => "invalid_batch_norm_var",
            Error::FeatureDimMismatch(_) => "feature_dim_mismatch",
            Error::ClassLabelsMismatch(_) => "class_labels_mismatch",
            Error::CompressedInput(_) => "compressed_input",
            Error::InvalidUtf8 { .. } => "invalid_utf8",
            Error::EmptyInput(_) => "empty_input",
            Error::MalformedHeader { .. } => "malformed_header",
            Error::DuplicateFeatureColumn { .. } => "duplicate_feature_column",
            Error::MissingFeature { .. } => "missing_feature",
            Error::MalformedRow { .. } => "malformed_row",
            Error::MalformedBed { .. } => "malformed_bed",
            Error::DuplicateFeature { .. } => "duplicate_feature",
            Error::MissingFeatureValue { .. } => "missing_feature_value",
            Error::NonFiniteFeature { .. } => "non_finite_feature",
            Error::InvalidFeatureValue { .. } => "invalid_feature_value",
            Error::NonFiniteOutput { .. } => "non_finite_output",
            Error::HeaderTooLarge(_) => "header_too_large",
            Error::ModelTooLarge(_) => "model_too_large",
            Error::InputTooLarge(_) => "input_too_large",
            Error::LineTooLong(_) => "line_too_long",
            Error::TooManyRecords(_) => "too_many_records",
            Error::OutputTooLarge(_) => "output_too_large",
        }
    }

    pub const fn line(&self) -> Option<u64> {
        match self {
            Error::InvalidUtf8 { line, .. } | Error::MissingFeature { line, .. } => *line,
            Error::MalformedHeader { line, .. }
            | Error::DuplicateFeatureColumn { line, .. }
            | Error::MalformedRow { line, .. }
            | Error::MalformedBed { line, .. }
            | Error::DuplicateFeature { line, .. }
            | Error::MissingFeatureValue { line, .. }
            | Error::NonFiniteFeature { line, .. }
            | Error::InvalidFeatureValue { line, .. } => Some(*line),
            _ => None,
        }
    }

    pub const fn record(&self) -> Option<u64> {
        match self {
            Error::MalformedRow { record, .. }
            | Error::MalformedBed { record, .. }
            | Error::DuplicateFeature { record, .. }
            | Error::MissingFeatureValue { record, .. }
            | Error::NonFiniteOutput { record, .. } => Some(*record),
            Error::NonFiniteFeature { record, .. } | Error::InvalidFeatureValue { record, .. } => {
                *record
            }
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::InvalidConfig(m)
            | Error::MalformedSafetensors(m)
            | Error::UnsupportedDtype(m)
            | Error::NonFiniteWeight(m)
            | Error::MissingTensor(m)
            | Error::ShapeMismatch(m)
            | Error::InvalidBatchNormVar(m)
            | Error::FeatureDimMismatch(m)
            | Error::ClassLabelsMismatch(m)
            | Error::CompressedInput(m)
            | Error::EmptyInput(m)
            | Error::HeaderTooLarge(m)
            | Error::ModelTooLarge(m)
            | Error::InputTooLarge(m)
            | Error::LineTooLong(m)
            | Error::TooManyRecords(m)
            | Error::OutputTooLarge(m) => f.write_str(m),
            Error::InvalidUtf8 { message, .. }
            | Error::MalformedHeader { message, .. }
            | Error::DuplicateFeatureColumn { message, .. }
            | Error::MissingFeature { message, .. }
            | Error::MalformedRow { message, .. }
            | Error::MalformedBed { message, .. }
            | Error::DuplicateFeature { message, .. }
            | Error::MissingFeatureValue { message, .. }
            | Error::NonFiniteFeature { message, .. }
            | Error::InvalidFeatureValue { message, .. }
            | Error::NonFiniteOutput { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256 (0 external dependencies)
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

#[derive(Debug, Clone)]
struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Sha256 {
    const fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().enumerate().take(16) {
            let j = i * 4;
            *slot = u32::from_be_bytes([block[j], block[j + 1], block[j + 2], block[j + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            Self::compress(&mut self.state, &block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            Self::compress(&mut self.state, &block);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.state, &block);

        let mut hex = String::with_capacity(64);
        for word in self.state {
            let _ = write!(hex, "{word:08x}");
        }
        hex
    }
}

/// Compute lowercase 64-character hex FIPS 180-4 SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize_hex()
}

// ============================================================================
// Pure-Rust IEEE-754 f64 math helpers (Cody 1969 erf, stable activations)
// ============================================================================

/// Pure-Rust IEEE-754 `f64` error function using W. J. Cody's (1969)
/// rational Chebyshev approximations (`< 1e-15` max absolute error vs `math.erf`).
pub fn erf_f64(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    let sign = if x.is_sign_negative() { -1.0 } else { 1.0 };
    let ax = x.abs();
    if ax >= 26.543 {
        return sign;
    }
    if ax <= 0.46875 {
        const A: [f64; 5] = [
            3.161_123_743_870_565_6e00,
            1.138_641_541_510_501_6e02,
            3.774_852_376_853_02e2,
            3.209_377_589_138_469_5e03,
            1.857_777_061_846_031_5e-1,
        ];
        const B: [f64; 4] = [
            2.360_129_095_234_412e01,
            2.440_246_379_344_441_7e02,
            1.282_616_526_077_372_3e03,
            2.844_236_833_439_171e3,
        ];
        let y = ax * ax;
        let mut xnum = A[4] * y;
        let mut xden = y;
        for i in 0..3 {
            xnum = (xnum + A[i]) * y;
            xden = (xden + B[i]) * y;
        }
        let res = ax * (xnum + A[3]) / (xden + B[3]);
        return sign * res;
    }
    if ax <= 4.0 {
        const C: [f64; 9] = [
            5.641_884_969_886_701e-1,
            8.883_149_794_388_376e00,
            6.611_919_063_714_163e01,
            2.986_351_381_974_001e2,
            8.819_522_212_417_69e2,
            1.712_047_612_634_070_6e03,
            2.051_078_377_826_071_5e03,
            1.230_339_354_797_997_3e03,
            2.153_115_354_744_038_5e-8,
        ];
        const D: [f64; 8] = [
            1.574_492_611_070_983_5e01,
            1.176_939_508_913_125e02,
            5.371_811_018_620_099e02,
            1.621_389_574_566_690_2e03,
            3.290_799_235_733_459_6e03,
            4.362_619_090_143_247e03,
            3.439_367_674_143_721_6e03,
            1.230_339_354_803_749_4e03,
        ];
        let mut xnum = C[8] * ax;
        let mut xden = ax;
        for i in 0..7 {
            xnum = (xnum + C[i]) * ax;
            xden = (xden + D[i]) * ax;
        }
        let res = (xnum + C[7]) / (xden + D[7]);
        let ysq = (ax * 16.0).trunc() / 16.0;
        let del = (ax - ysq) * (ax + ysq);
        let erfc_val = (-ysq * ysq).exp() * (-del).exp() * res;
        return sign * (1.0 - erfc_val);
    }
    const P: [f64; 6] = [
        3.053_266_349_612_323_4e-1,
        3.603_448_999_498_044_4e-1,
        1.257_817_261_112_292_5e-1,
        1.608_378_514_874_228e-2,
        6.587_491_615_298_378e-4,
        1.631_538_713_730_209_8e-2,
    ];
    const Q: [f64; 5] = [
        2.568_520_192_289_822,
        1.872_952_849_923_460_5e00,
        5.279_051_029_514_284e-1,
        6.051_834_131_244_132e-2,
        2.335_204_976_268_692e-3,
    ];
    let ysq = 1.0 / (ax * ax);
    let mut xnum = P[5] * ysq;
    let mut xden = ysq;
    for i in 0..4 {
        xnum = (xnum + P[i]) * ysq;
        xden = (xden + Q[i]) * ysq;
    }
    let res = ysq * (xnum + P[4]) / (xden + Q[4]);
    let res = (FRAC_1_SQRT_PI - res) / ax;
    let ysq2 = (ax * 16.0).trunc() / 16.0;
    let del = (ax - ysq2) * (ax + ysq2);
    let erfc_val = (-ysq2 * ysq2).exp() * (-del).exp() * res;
    sign * (1.0 - erfc_val)
}

#[inline]
fn sigmoid_f64(x: f64) -> f64 {
    if x >= 0.0 {
        1.0 / (1.0 + (-x).exp())
    } else {
        let ex = x.exp();
        ex / (1.0 + ex)
    }
}

#[inline]
fn apply_activation(x: f64, func: ActivationFn) -> f64 {
    match func {
        ActivationFn::Relu => {
            if x > 0.0 {
                x
            } else {
                0.0
            }
        }
        ActivationFn::Sigmoid => sigmoid_f64(x),
        ActivationFn::Tanh => x.tanh(),
        ActivationFn::GeluTanh => {
            let inner = SQRT_2_OVER_PI * (x + 0.044_715 * x * x * x);
            0.5 * x * (1.0 + inner.tanh())
        }
        ActivationFn::Gelu => 0.5 * x * (1.0 + erf_f64(x * std::f64::consts::FRAC_1_SQRT_2)),
    }
}

/// Format an IEEE-754 `f64` to exactly 6 decimal places using round-half-to-even,
/// normalizing `"-0.000000"` to `"0.000000"`.
pub fn format_f64_6(x: f64) -> String {
    let s = format!("{x:.6}");
    if s == "-0.000000" {
        "0.000000".to_string()
    } else {
        s
    }
}

// ============================================================================
// Pure-Rust strict RFC 8259 JSON parser (0 external dependencies)
// ============================================================================

#[derive(Debug, Clone)]
enum JsonVal {
    Null,
    Bool,
    Number { raw: String, float: f64 },
    String(String),
    Array(Vec<JsonVal>),
    Object(Vec<(String, JsonVal)>),
}

impl JsonVal {
    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_u64_exact(&self) -> Option<u64> {
        match self {
            JsonVal::Number { raw, .. } => {
                if raw.starts_with('-')
                    || raw.contains('.')
                    || raw.contains('e')
                    || raw.contains('E')
                {
                    return None;
                }
                raw.parse::<u64>().ok()
            }
            _ => None,
        }
    }

    fn as_usize_exact(&self) -> Option<usize> {
        self.as_u64_exact().and_then(|v| usize::try_from(v).ok())
    }

    fn as_array(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    fn as_object(&self) -> Option<&[(String, JsonVal)]> {
        match self {
            JsonVal::Object(o) => Some(o.as_slice()),
            _ => None,
        }
    }
}

struct StrictJsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> StrictJsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_root(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        let val = self.parse_value()?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err("unexpected trailing bytes after JSON value".to_string());
        }
        Ok(val)
    }

    fn parse_value(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err("unexpected end of JSON input".to_string());
        };
        match b {
            b'n' => {
                self.expect_literal(b"null")?;
                Ok(JsonVal::Null)
            }
            b't' => {
                self.expect_literal(b"true")?;
                Ok(JsonVal::Bool)
            }
            b'f' => {
                self.expect_literal(b"false")?;
                Ok(JsonVal::Bool)
            }
            b'"' => Ok(JsonVal::String(self.parse_string()?)),
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(format!("unexpected byte `{}` in JSON", b as char)),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(format!(
                "expected JSON literal `{}`",
                String::from_utf8_lossy(lit)
            ))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected `\"` to start JSON string".to_string());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "unterminated escape in JSON string".to_string())?;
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
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate must be followed by \uXXXX low surrogate
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err("unpaired UTF-16 high surrogate in JSON string".into());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid UTF-16 low surrogate in JSON string".into());
                            }
                            let cp = 0x10000
                                + (((u32::from(code) - 0xD800) << 10) | (u32::from(low) - 0xDC00));
                            let ch = char::from_u32(cp).ok_or_else(|| {
                                "invalid Unicode scalar in JSON string".to_string()
                            })?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err("unpaired UTF-16 low surrogate in JSON string".into());
                        } else {
                            let ch = char::from_u32(u32::from(code)).ok_or_else(|| {
                                "invalid Unicode escape in JSON string".to_string()
                            })?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("invalid escape sequence in JSON string".to_string()),
                }
            } else if b < 0x20 {
                return Err("unescaped control character in JSON string".to_string());
            } else {
                // Consume valid UTF-8 sequence directly from pre-validated UTF-8 slice
                let start = self.pos;
                let rest = std::str::from_utf8(&self.bytes[start..])
                    .map_err(|_| "invalid UTF-8 in JSON string".to_string())?;
                let ch = rest
                    .chars()
                    .next()
                    .ok_or_else(|| "unexpected EOF in JSON string".to_string())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "truncated \\uXXXX escape in JSON string".to_string())?;
        self.pos += 4;
        let mut val: u16 = 0;
        for &b in slice {
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err("invalid hex digit in \\uXXXX escape".to_string()),
            };
            val = (val << 4) | d;
        }
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<JsonVal, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err("leading zero not allowed in JSON number".to_string());
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err("invalid JSON number".to_string()),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("expected digit after `.` in JSON number".to_string());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("expected exponent digit in JSON number".to_string());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid UTF-8 in JSON number".to_string())?
            .to_string();
        let float = raw
            .parse::<f64>()
            .map_err(|_| format!("invalid JSON number at byte {start}"))?;
        if !float.is_finite() {
            return Err(format!("non-finite JSON number at byte {start}"));
        }
        Ok(JsonVal::Number { raw, float })
    }

    fn parse_array(&mut self) -> Result<JsonVal, String> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth limit exceeded".to_string());
        }
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() != Some(b']') {
            loop {
                items.push(self.parse_value()?);
                self.skip_ws();
                match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                    }
                    Some(b']') => break,
                    _ => return Err("expected `,` or `]` in JSON array".to_string()),
                }
            }
        }
        self.pos += 1; // ']'
        self.depth -= 1;
        Ok(JsonVal::Array(items))
    }

    fn parse_object(&mut self) -> Result<JsonVal, String> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth limit exceeded".to_string());
        }
        self.pos += 1; // '{'
        self.skip_ws();
        let mut pairs: Vec<(String, JsonVal)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        if self.peek() != Some(b'}') {
            loop {
                self.skip_ws();
                let key_offset = self.pos;
                let key = self.parse_string()?;
                if !seen.insert(key.clone()) {
                    return Err(format!("duplicate JSON object key at byte {key_offset}"));
                }
                self.skip_ws();
                if self.peek() != Some(b':') {
                    return Err(format!(
                        "expected `:` after JSON object key at byte {key_offset}"
                    ));
                }
                self.pos += 1;
                let val = self.parse_value()?;
                pairs.push((key, val));
                self.skip_ws();
                match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                    }
                    Some(b'}') => break,
                    _ => return Err("expected `,` or `}` in JSON object".to_string()),
                }
            }
        }
        self.pos += 1; // '}'
        self.depth -= 1;
        Ok(JsonVal::Object(pairs))
    }
}

fn parse_strict_json(bytes: &[u8]) -> Result<JsonVal, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "JSON must be valid UTF-8".to_string())?;
    StrictJsonParser::new(text.as_bytes()).parse_root()
}

// ============================================================================
// Scientific configuration JSON parser
// ============================================================================

fn parse_optional_nonempty_string(val: &JsonVal, field: &str) -> Result<Option<String>, Error> {
    match val {
        JsonVal::Null => Ok(None),
        JsonVal::String(s) => {
            if s.is_empty() {
                Err(Error::InvalidConfig(format!(
                    "`{field}` must be non-empty when provided"
                )))
            } else {
                Ok(Some(s.clone()))
            }
        }
        _ => Err(Error::InvalidConfig(format!(
            "`{field}` must be a string or null"
        ))),
    }
}

fn parse_optional_string_array(val: &JsonVal, field: &str) -> Result<Option<Vec<String>>, Error> {
    match val {
        JsonVal::Null => Ok(None),
        JsonVal::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for (idx, item) in arr.iter().enumerate() {
                let s = item.as_str().ok_or_else(|| {
                    Error::InvalidConfig(format!("{field}[{idx}] must be a string"))
                })?;
                out.push(s.to_string());
            }
            Ok(Some(out))
        }
        _ => Err(Error::InvalidConfig(format!(
            "`{field}` must be an array of strings or null"
        ))),
    }
}

fn parse_eps(val: &JsonVal, idx: usize) -> Result<f64, Error> {
    match val {
        JsonVal::Number { float, .. } => Ok(*float),
        JsonVal::String(s) => {
            if s.is_empty() || s.as_bytes().iter().any(u8::is_ascii_whitespace) {
                return Err(Error::InvalidConfig(format!(
                    "layers[{idx}].eps must be a finite positive number"
                )));
            }
            s.parse::<f64>().map_err(|_| {
                Error::InvalidConfig(format!(
                    "layers[{idx}].eps must be a finite positive number"
                ))
            })
        }
        _ => Err(Error::InvalidConfig(format!(
            "layers[{idx}].eps must be a number or numeric string"
        ))),
    }
}

fn parse_layer_spec(val: &JsonVal, idx: usize) -> Result<LayerSpec, Error> {
    let entries = val
        .as_object()
        .ok_or_else(|| Error::InvalidConfig(format!("layers[{idx}] must be a JSON object")))?;
    let mut layer_type: Option<&str> = None;
    for (k, v) in entries {
        if k == "type" {
            layer_type = Some(v.as_str().ok_or_else(|| {
                Error::InvalidConfig(format!("layers[{idx}].type must be a string"))
            })?);
        }
    }
    let layer_type = layer_type.ok_or_else(|| {
        Error::InvalidConfig(format!("layers[{idx}] missing required field `type`"))
    })?;

    match layer_type {
        "linear" => {
            let mut weight: Option<String> = None;
            let mut bias: Option<String> = None;
            for (k, v) in entries {
                match k.as_str() {
                    "type" => {}
                    "weight" => {
                        let s = v.as_str().ok_or_else(|| {
                            Error::InvalidConfig(format!("layers[{idx}].weight must be a string"))
                        })?;
                        weight = Some(s.to_string());
                    }
                    "bias" => {
                        bias = parse_optional_nonempty_string(v, &format!("layers[{idx}].bias"))?;
                    }
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unknown key `{other}` in linear layer layers[{idx}]"
                        )));
                    }
                }
            }
            let weight = weight.ok_or_else(|| {
                Error::InvalidConfig(format!(
                    "linear layer layers[{idx}] missing required `weight`"
                ))
            })?;
            Ok(LayerSpec::Linear { weight, bias })
        }
        "layer_norm" => {
            let mut weight: Option<String> = None;
            let mut bias: Option<String> = None;
            let mut eps: f64 = 1e-5;
            for (k, v) in entries {
                match k.as_str() {
                    "type" => {}
                    "weight" => {
                        weight =
                            parse_optional_nonempty_string(v, &format!("layers[{idx}].weight"))?;
                    }
                    "bias" => {
                        bias = parse_optional_nonempty_string(v, &format!("layers[{idx}].bias"))?;
                    }
                    "eps" => {
                        eps = parse_eps(v, idx)?;
                    }
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unknown key `{other}` in layer_norm layer layers[{idx}]"
                        )));
                    }
                }
            }
            Ok(LayerSpec::LayerNorm { weight, bias, eps })
        }
        "batch_norm" => {
            let mut weight: Option<String> = None;
            let mut bias: Option<String> = None;
            let mut running_mean: Option<String> = None;
            let mut running_var: Option<String> = None;
            let mut eps: f64 = 1e-5;
            for (k, v) in entries {
                match k.as_str() {
                    "type" => {}
                    "weight" => {
                        weight =
                            parse_optional_nonempty_string(v, &format!("layers[{idx}].weight"))?;
                    }
                    "bias" => {
                        bias = parse_optional_nonempty_string(v, &format!("layers[{idx}].bias"))?;
                    }
                    "runningMean" => {
                        let s = v.as_str().ok_or_else(|| {
                            Error::InvalidConfig(format!(
                                "layers[{idx}].runningMean must be a string"
                            ))
                        })?;
                        running_mean = Some(s.to_string());
                    }
                    "runningVar" => {
                        let s = v.as_str().ok_or_else(|| {
                            Error::InvalidConfig(format!(
                                "layers[{idx}].runningVar must be a string"
                            ))
                        })?;
                        running_var = Some(s.to_string());
                    }
                    "eps" => {
                        eps = parse_eps(v, idx)?;
                    }
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unknown key `{other}` in batch_norm layer layers[{idx}]"
                        )));
                    }
                }
            }
            let running_mean = running_mean.ok_or_else(|| {
                Error::InvalidConfig(format!(
                    "batch_norm layer layers[{idx}] missing required `runningMean`"
                ))
            })?;
            let running_var = running_var.ok_or_else(|| {
                Error::InvalidConfig(format!(
                    "batch_norm layer layers[{idx}] missing required `runningVar`"
                ))
            })?;
            Ok(LayerSpec::BatchNorm {
                weight,
                bias,
                running_mean,
                running_var,
                eps,
            })
        }
        "activation" => {
            let mut func: Option<ActivationFn> = None;
            for (k, v) in entries {
                match k.as_str() {
                    "type" => {}
                    "fn" => {
                        let s = v.as_str().ok_or_else(|| {
                            Error::InvalidConfig(format!("layers[{idx}].fn must be a string"))
                        })?;
                        func = Some(ActivationFn::parse(s)?);
                    }
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unknown key `{other}` in activation layer layers[{idx}]"
                        )));
                    }
                }
            }
            let function = func.ok_or_else(|| {
                Error::InvalidConfig(format!(
                    "activation layer layers[{idx}] missing required `fn`"
                ))
            })?;
            Ok(LayerSpec::Activation { function })
        }
        other => Err(Error::InvalidConfig(format!(
            "unsupported layer type `{other}` at layers[{idx}]; expected `linear`, `layer_norm`, `batch_norm`, or `activation`"
        ))),
    }
}

fn parse_json_f64(val: &JsonVal, field: &str) -> Result<f64, Error> {
    match val {
        JsonVal::Number { float, .. } => Ok(*float),
        JsonVal::String(s) => {
            if s.is_empty() || s.as_bytes().iter().any(u8::is_ascii_whitespace) {
                return Err(Error::InvalidConfig(format!(
                    "`{field}` must be a finite number"
                )));
            }
            s.parse::<f64>()
                .map_err(|_| Error::InvalidConfig(format!("`{field}` must be a finite number")))
        }
        _ => Err(Error::InvalidConfig(format!(
            "`{field}` must be a number or numeric string"
        ))),
    }
}

fn parse_abstention_config(val: &JsonVal) -> Result<Option<AbstentionConfig>, Error> {
    match val {
        JsonVal::Null => Ok(None),
        JsonVal::Object(entries) => {
            let mut abs = AbstentionConfig::default();
            for (k, v) in entries {
                match k.as_str() {
                    "minCoveredFeatures" => {
                        abs.min_covered_features = v.as_usize_exact().ok_or_else(|| {
                            Error::InvalidConfig(
                                "`abstention.minCoveredFeatures` must be a non-negative integer"
                                    .to_string(),
                            )
                        })?;
                    }
                    "minConfidence" => {
                        abs.min_confidence = parse_json_f64(v, "abstention.minConfidence")?;
                    }
                    "minMargin" => {
                        abs.min_margin = parse_json_f64(v, "abstention.minMargin")?;
                    }
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unknown key `{other}` in `abstention` object"
                        )));
                    }
                }
            }
            Ok(Some(abs))
        }
        _ => Err(Error::InvalidConfig(
            "`abstention` must be a JSON object or null".to_string(),
        )),
    }
}

/// Parse strict scientific configuration JSON (`schema.moonwater.mlp-infer.v1`).
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    if bytes.is_empty() {
        return Err(Error::InvalidConfig(
            "config JSON must be a non-empty object specifying `layers` or `ensembleModels`"
                .to_string(),
        ));
    }
    let root = parse_strict_json(bytes).map_err(Error::InvalidConfig)?;
    let entries = root
        .as_object()
        .ok_or_else(|| Error::InvalidConfig("config must be a JSON object".to_string()))?;

    let mut format = FeatureFormat::Tsv;
    let mut layers: Option<Vec<LayerSpec>> = None;
    let mut ensemble_models: Option<Vec<Vec<LayerSpec>>> = None;
    let mut ensemble_aggregation = EnsembleAggregation::MeanProbabilities;
    let mut output_activation = OutputActivation::Softmax;
    let mut temperature: f64 = 1.0;
    let mut feature_encoding = FeatureEncoding::Raw;
    let mut bipolar_threshold: f64 = 0.5;
    let mut abstention: Option<AbstentionConfig> = None;
    let mut feature_names: Option<Vec<String>> = None;
    let mut class_labels: Option<Vec<String>> = None;
    let mut sample_id = "sample_1".to_string();
    let mut feature_name_column: usize = 4;
    let mut value_column: usize = 5;
    let mut missing_feature_policy = MissingFeaturePolicy::Reject;
    let mut duplicate_feature_policy = DuplicateFeaturePolicy::Reject;

    for (key, val) in entries {
        match key.as_str() {
            "format" => {
                let s = val
                    .as_str()
                    .ok_or_else(|| Error::InvalidConfig("`format` must be a string".to_string()))?;
                format = FeatureFormat::parse(s)?;
            }
            "layers" => match val {
                JsonVal::Null => {
                    layers = None;
                }
                JsonVal::Array(arr) => {
                    let mut parsed = Vec::with_capacity(arr.len());
                    for (idx, item) in arr.iter().enumerate() {
                        parsed.push(parse_layer_spec(item, idx)?);
                    }
                    layers = Some(parsed);
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`layers` must be a JSON array".to_string(),
                    ));
                }
            },
            "ensembleModels" => match val {
                JsonVal::Null => {
                    ensemble_models = None;
                }
                JsonVal::Array(models) => {
                    let mut parsed_models = Vec::with_capacity(models.len());
                    for (m_idx, stack_val) in models.iter().enumerate() {
                        let arr = stack_val.as_array().ok_or_else(|| {
                            Error::InvalidConfig(format!(
                                "`ensembleModels[{m_idx}]` must be a JSON array of layer specs"
                            ))
                        })?;
                        let mut parsed = Vec::with_capacity(arr.len());
                        for (l_idx, item) in arr.iter().enumerate() {
                            parsed.push(parse_layer_spec(item, l_idx)?);
                        }
                        parsed_models.push(parsed);
                    }
                    ensemble_models = Some(parsed_models);
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`ensembleModels` must be an array of layer arrays or null".to_string(),
                    ));
                }
            },
            "ensembleAggregation" => {
                let s = val.as_str().ok_or_else(|| {
                    Error::InvalidConfig("`ensembleAggregation` must be a string".to_string())
                })?;
                ensemble_aggregation = EnsembleAggregation::parse(s)?;
            }
            "outputActivation" => {
                let s = val.as_str().ok_or_else(|| {
                    Error::InvalidConfig("`outputActivation` must be a string".to_string())
                })?;
                output_activation = OutputActivation::parse(s)?;
            }
            "temperature" => {
                temperature = parse_json_f64(val, "temperature")?;
            }
            "featureEncoding" => {
                let s = val.as_str().ok_or_else(|| {
                    Error::InvalidConfig("`featureEncoding` must be a string".to_string())
                })?;
                feature_encoding = FeatureEncoding::parse(s)?;
            }
            "bipolarThreshold" => {
                bipolar_threshold = parse_json_f64(val, "bipolarThreshold")?;
            }
            "abstention" => {
                abstention = parse_abstention_config(val)?;
            }
            "featureNames" => {
                feature_names = parse_optional_string_array(val, "featureNames")?;
            }
            "classLabels" => {
                class_labels = parse_optional_string_array(val, "classLabels")?;
            }
            "sampleId" => {
                let s = val.as_str().ok_or_else(|| {
                    Error::InvalidConfig("`sampleId` must be a string".to_string())
                })?;
                sample_id = s.to_string();
            }
            "featureNameColumn" => {
                feature_name_column = val.as_usize_exact().ok_or_else(|| {
                    Error::InvalidConfig(
                        "`featureNameColumn` must be a positive integer".to_string(),
                    )
                })?;
            }
            "valueColumn" => {
                value_column = val.as_usize_exact().ok_or_else(|| {
                    Error::InvalidConfig("`valueColumn` must be a positive integer".to_string())
                })?;
            }
            "missingFeaturePolicy" => {
                let s = val.as_str().ok_or_else(|| {
                    Error::InvalidConfig("`missingFeaturePolicy` must be a string".to_string())
                })?;
                missing_feature_policy = MissingFeaturePolicy::parse(s)?;
            }
            "duplicateFeaturePolicy" => {
                let s = val.as_str().ok_or_else(|| {
                    Error::InvalidConfig("`duplicateFeaturePolicy` must be a string".to_string())
                })?;
                duplicate_feature_policy = DuplicateFeaturePolicy::parse(s)?;
            }
            other => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config key `{other}`"
                )));
            }
        }
    }

    let layers = match (layers, &ensemble_models) {
        (Some(l), None) => l,
        (None, Some(_)) => Vec::new(),
        (Some(_), Some(_)) => {
            return Err(Error::InvalidConfig(
                "`layers` and `ensembleModels` are mutually exclusive".to_string(),
            ));
        }
        (None, None) => {
            return Err(Error::InvalidConfig(
                "missing required config key `layers` (or `ensembleModels`)".to_string(),
            ));
        }
    };

    let config = Config {
        format,
        layers,
        ensemble_models,
        ensemble_aggregation,
        output_activation,
        temperature,
        feature_encoding,
        bipolar_threshold,
        abstention,
        feature_names,
        class_labels,
        sample_id,
        feature_name_column,
        value_column,
        missing_feature_policy,
        duplicate_feature_policy,
    };
    config.validate()?;
    Ok(config)
}

// ============================================================================
// Pure-Rust safetensors parser & compiled model representation
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TensorDtype {
    F32,
    F64,
}

impl TensorDtype {
    const fn byte_size(self) -> usize {
        match self {
            TensorDtype::F32 => 4,
            TensorDtype::F64 => 8,
        }
    }
}

#[derive(Debug, Clone)]
struct TensorEntry {
    dtype: TensorDtype,
    shape: Vec<usize>,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone)]
enum WeightData {
    F32(Vec<f32>),
    F64(Vec<f64>),
}

#[derive(Debug, Clone)]
enum CompiledLayer {
    Linear {
        in_features: usize,
        out_features: usize,
        weight: WeightData,
        bias: Option<Vec<f64>>,
    },
    LayerNorm {
        weight: Option<Vec<f64>>,
        bias: Option<Vec<f64>>,
        eps: f64,
    },
    BatchNorm {
        weight: Option<Vec<f64>>,
        bias: Option<Vec<f64>>,
        running_mean: Vec<f64>,
        /// Precomputed `(running_var[i] + eps).sqrt()` so division stays bit-identical
        /// to `(*v - running_mean[i]) / (running_var[i] + eps).sqrt()` without repeating `sqrt`.
        denom: Vec<f64>,
    },
    Activation {
        function: ActivationFn,
    },
}

#[derive(Debug, Clone)]
struct CompiledModel {
    input_dim: usize,
    output_dim: usize,
    submodels: Vec<Vec<CompiledLayer>>,
}

fn validate_tensor_bytes_finite(
    tensor_idx: usize,
    entry: &TensorEntry,
    payload: &[u8],
) -> Result<(), Error> {
    let slice = &payload[entry.start..entry.end];
    match entry.dtype {
        TensorDtype::F32 => {
            for (idx, chunk) in slice.chunks_exact(4).enumerate() {
                let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if !v.is_finite() {
                    return Err(Error::NonFiniteWeight(format!(
                        "non-finite F32 weight at index {idx} in tensor descriptor #{tensor_idx}"
                    )));
                }
            }
        }
        TensorDtype::F64 => {
            for (idx, chunk) in slice.chunks_exact(8).enumerate() {
                let v = f64::from_le_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ]);
                if !v.is_finite() {
                    return Err(Error::NonFiniteWeight(format!(
                        "non-finite F64 weight at index {idx} in tensor descriptor #{tensor_idx}"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn decode_tensor_f64(entry: &TensorEntry, payload: &[u8]) -> Vec<f64> {
    let slice = &payload[entry.start..entry.end];
    match entry.dtype {
        TensorDtype::F32 => slice
            .chunks_exact(4)
            .map(|c| f64::from(f32::from_le_bytes([c[0], c[1], c[2], c[3]])))
            .collect(),
        TensorDtype::F64 => slice
            .chunks_exact(8)
            .map(|c| f64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]))
            .collect(),
    }
}

fn decode_weight_data(entry: &TensorEntry, payload: &[u8]) -> WeightData {
    let slice = &payload[entry.start..entry.end];
    match entry.dtype {
        TensorDtype::F32 => WeightData::F32(
            slice
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect(),
        ),
        TensorDtype::F64 => WeightData::F64(
            slice
                .chunks_exact(8)
                .map(|c| f64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]))
                .collect(),
        ),
    }
}

fn parse_safetensors_header(
    raw: &[u8],
    limits: &Limits,
) -> Result<(HashMap<String, TensorEntry>, usize), Error> {
    if raw.len() < 8 {
        return Err(Error::MalformedSafetensors(
            "safetensors model shorter than 8-byte header length prefix".to_string(),
        ));
    }
    let header_len_u64 = u64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]);
    let available = (raw.len() - 8) as u64;
    if header_len_u64 == 0 || header_len_u64 > available {
        return Err(Error::MalformedSafetensors(format!(
            "safetensors header length {header_len_u64} out of bounds for {}-byte file",
            raw.len()
        )));
    }
    if header_len_u64 > limits.max_header_bytes as u64 {
        return Err(Error::HeaderTooLarge(format!(
            "safetensors header length {header_len_u64} exceeds max_header_bytes ({})",
            limits.max_header_bytes
        )));
    }
    let header_len = usize::try_from(header_len_u64).map_err(|_| {
        Error::HeaderTooLarge("safetensors header length exceeds platform usize".to_string())
    })?;
    let payload_offset = 8 + header_len;
    let header_bytes = &raw[8..payload_offset];
    let payload = &raw[payload_offset..];

    let header_json = parse_strict_json(header_bytes).map_err(|msg| {
        Error::MalformedSafetensors(format!("invalid safetensors header JSON: {msg}"))
    })?;
    let entries = header_json.as_object().ok_or_else(|| {
        Error::MalformedSafetensors("safetensors header must be a JSON object".to_string())
    })?;

    let mut tensors = HashMap::with_capacity(entries.len());
    let mut tensor_idx: usize = 0;
    for (name, desc) in entries {
        if name == "__metadata__" {
            if desc.as_object().is_none() {
                return Err(Error::MalformedSafetensors(
                    "safetensors `__metadata__` must be a JSON object".to_string(),
                ));
            }
            continue;
        }
        tensor_idx += 1;
        let obj = desc.as_object().ok_or_else(|| {
            Error::MalformedSafetensors(format!(
                "safetensors tensor descriptor #{tensor_idx} must be a JSON object"
            ))
        })?;
        let mut dtype: Option<TensorDtype> = None;
        let mut shape: Option<Vec<usize>> = None;
        let mut offsets: Option<(usize, usize)> = None;
        for (k, v) in obj {
            match k.as_str() {
                "dtype" => {
                    let s = v.as_str().ok_or_else(|| {
                        Error::MalformedSafetensors(format!(
                            "tensor descriptor #{tensor_idx} dtype must be string"
                        ))
                    })?;
                    dtype = Some(match s {
                        "F32" => TensorDtype::F32,
                        "F64" => TensorDtype::F64,
                        _ => {
                            return Err(Error::UnsupportedDtype(format!(
                                "tensor descriptor #{tensor_idx} uses unsupported dtype; only `F32` and `F64` are supported"
                            )));
                        }
                    });
                }
                "shape" => {
                    let arr = v.as_array().ok_or_else(|| {
                        Error::MalformedSafetensors(format!(
                            "tensor descriptor #{tensor_idx} shape must be an array"
                        ))
                    })?;
                    let mut dims = Vec::with_capacity(arr.len());
                    for d in arr {
                        let dim = d.as_usize_exact().ok_or_else(|| {
                            Error::MalformedSafetensors(format!(
                                "tensor descriptor #{tensor_idx} shape contains non-integer dimension"
                            ))
                        })?;
                        dims.push(dim);
                    }
                    shape = Some(dims);
                }
                "data_offsets" => {
                    let arr = v.as_array().ok_or_else(|| {
                        Error::MalformedSafetensors(format!(
                            "tensor descriptor #{tensor_idx} data_offsets must be a 2-element array"
                        ))
                    })?;
                    if arr.len() != 2 {
                        return Err(Error::MalformedSafetensors(format!(
                            "tensor descriptor #{tensor_idx} data_offsets must have length 2"
                        )));
                    }
                    let start = arr[0].as_usize_exact().ok_or_else(|| {
                        Error::MalformedSafetensors(format!(
                            "tensor descriptor #{tensor_idx} data_offsets[0] must be a non-negative integer"
                        ))
                    })?;
                    let end = arr[1].as_usize_exact().ok_or_else(|| {
                        Error::MalformedSafetensors(format!(
                            "tensor descriptor #{tensor_idx} data_offsets[1] must be a non-negative integer"
                        ))
                    })?;
                    offsets = Some((start, end));
                }
                _ => {
                    return Err(Error::MalformedSafetensors(format!(
                        "unexpected key in tensor descriptor #{tensor_idx}"
                    )));
                }
            }
        }
        let dtype = dtype.ok_or_else(|| {
            Error::MalformedSafetensors(format!("tensor descriptor #{tensor_idx} missing `dtype`"))
        })?;
        let shape = shape.ok_or_else(|| {
            Error::MalformedSafetensors(format!("tensor descriptor #{tensor_idx} missing `shape`"))
        })?;
        let (start, end) = offsets.ok_or_else(|| {
            Error::MalformedSafetensors(format!(
                "tensor descriptor #{tensor_idx} missing `data_offsets`"
            ))
        })?;
        if start > end || end > payload.len() {
            return Err(Error::MalformedSafetensors(format!(
                "tensor descriptor #{tensor_idx} data_offsets [{start}, {end}] out of bounds for {}-byte payload",
                payload.len()
            )));
        }
        let mut num_elems: usize = 1;
        for &d in &shape {
            num_elems = num_elems.checked_mul(d).ok_or_else(|| {
                Error::MalformedSafetensors(format!(
                    "tensor descriptor #{tensor_idx} shape product overflowed"
                ))
            })?;
        }
        let expected_bytes = num_elems.checked_mul(dtype.byte_size()).ok_or_else(|| {
            Error::MalformedSafetensors(format!(
                "tensor descriptor #{tensor_idx} byte size overflowed"
            ))
        })?;
        if end - start != expected_bytes {
            return Err(Error::MalformedSafetensors(format!(
                "tensor descriptor #{tensor_idx} byte span {} does not match shape {:?} * {} bytes ({expected_bytes})",
                end - start,
                shape,
                dtype.byte_size()
            )));
        }
        let entry = TensorEntry {
            dtype,
            shape,
            start,
            end,
        };
        validate_tensor_bytes_finite(tensor_idx, &entry, payload)?;
        tensors.insert(name.clone(), entry);
    }

    Ok((tensors, payload_offset))
}

fn require_tensor<'a>(
    tensors: &'a HashMap<String, TensorEntry>,
    name: &str,
) -> Result<&'a TensorEntry, Error> {
    tensors.get(name).ok_or_else(|| {
        Error::MissingTensor(format!(
            "tensor `{name}` referenced in config not found in safetensors model"
        ))
    })
}

fn require_1d_tensor(
    tensors: &HashMap<String, TensorEntry>,
    payload: &[u8],
    name: &str,
    expected_dim: Option<usize>,
) -> Result<(usize, Vec<f64>), Error> {
    let entry = require_tensor(tensors, name)?;
    if entry.shape.len() != 1 || entry.shape[0] == 0 {
        return Err(Error::ShapeMismatch(format!(
            "tensor `{name}` must have 1D non-empty shape [dim], got {:?}",
            entry.shape
        )));
    }
    let dim = entry.shape[0];
    if let Some(exp) = expected_dim {
        if dim != exp {
            return Err(Error::ShapeMismatch(format!(
                "tensor `{name}` expected shape [{exp}], got [{dim}]"
            )));
        }
    }
    Ok((dim, decode_tensor_f64(entry, payload)))
}

fn compile_layer_stack(
    stack: &[LayerSpec],
    prefix: &str,
    tensors: &HashMap<String, TensorEntry>,
    payload: &[u8],
) -> Result<(usize, usize, Vec<CompiledLayer>), Error> {
    let mut input_dim: Option<usize> = None;
    let mut current_dim: Option<usize> = None;
    let mut compiled_layers = Vec::with_capacity(stack.len());

    for (idx, layer) in stack.iter().enumerate() {
        match layer {
            LayerSpec::Linear { weight, bias } => {
                let w_entry = require_tensor(tensors, weight)?;
                if w_entry.shape.len() != 2 || w_entry.shape[0] == 0 || w_entry.shape[1] == 0 {
                    return Err(Error::ShapeMismatch(format!(
                        "{prefix}[{idx}] linear weight `{weight}` must have 2D positive shape [out, in], got {:?}",
                        w_entry.shape
                    )));
                }
                let out_features = w_entry.shape[0];
                let in_features = w_entry.shape[1];
                if let Some(cur) = current_dim {
                    if in_features != cur {
                        return Err(Error::ShapeMismatch(format!(
                            "{prefix}[{idx}] linear weight `{weight}` expects in_features={in_features}, but previous layer outputs dim={cur}"
                        )));
                    }
                } else {
                    input_dim = Some(in_features);
                }
                let weight_vec = decode_weight_data(w_entry, payload);
                let bias_vec = if let Some(b_name) = bias {
                    let (_, bv) = require_1d_tensor(tensors, payload, b_name, Some(out_features))?;
                    Some(bv)
                } else {
                    None
                };
                current_dim = Some(out_features);
                compiled_layers.push(CompiledLayer::Linear {
                    in_features,
                    out_features,
                    weight: weight_vec,
                    bias: bias_vec,
                });
            }
            LayerSpec::LayerNorm { weight, bias, eps } => {
                let w_vec = if let Some(w_name) = weight {
                    let (dim, wv) = require_1d_tensor(tensors, payload, w_name, current_dim)?;
                    if current_dim.is_none() {
                        input_dim = Some(dim);
                        current_dim = Some(dim);
                    }
                    Some(wv)
                } else {
                    None
                };
                let b_vec = if let Some(b_name) = bias {
                    let (dim, bv) = require_1d_tensor(tensors, payload, b_name, current_dim)?;
                    if current_dim.is_none() {
                        input_dim = Some(dim);
                        current_dim = Some(dim);
                    }
                    Some(bv)
                } else {
                    None
                };
                compiled_layers.push(CompiledLayer::LayerNorm {
                    weight: w_vec,
                    bias: b_vec,
                    eps: *eps,
                });
            }
            LayerSpec::BatchNorm {
                weight,
                bias,
                running_mean,
                running_var,
                eps,
            } => {
                let (dim, mean_vec) =
                    require_1d_tensor(tensors, payload, running_mean, current_dim)?;
                if current_dim.is_none() {
                    input_dim = Some(dim);
                    current_dim = Some(dim);
                }
                let (_, var_vec) = require_1d_tensor(tensors, payload, running_var, Some(dim))?;
                let mut denom = Vec::with_capacity(var_vec.len());
                for (i, &v) in var_vec.iter().enumerate() {
                    if v < 0.0 {
                        return Err(Error::InvalidBatchNormVar(format!(
                            "{prefix}[{idx}] batch_norm `{running_var}` has negative variance {v} at index {i}"
                        )));
                    }
                    denom.push((v + *eps).sqrt());
                }
                let w_vec = if let Some(w_name) = weight {
                    Some(require_1d_tensor(tensors, payload, w_name, Some(dim))?.1)
                } else {
                    None
                };
                let b_vec = if let Some(b_name) = bias {
                    Some(require_1d_tensor(tensors, payload, b_name, Some(dim))?.1)
                } else {
                    None
                };
                compiled_layers.push(CompiledLayer::BatchNorm {
                    weight: w_vec,
                    bias: b_vec,
                    running_mean: mean_vec,
                    denom,
                });
            }
            LayerSpec::Activation { function } => {
                compiled_layers.push(CompiledLayer::Activation {
                    function: *function,
                });
            }
        }
    }

    let input_dim = input_dim.ok_or_else(|| {
        Error::InvalidConfig(format!(
            "`{prefix}` stack failed to establish input dimension"
        ))
    })?;
    let output_dim = current_dim.ok_or_else(|| {
        Error::InvalidConfig(format!(
            "`{prefix}` stack failed to establish output dimension"
        ))
    })?;
    Ok((input_dim, output_dim, compiled_layers))
}

fn compile_model(raw: &[u8], config: &Config, limits: &Limits) -> Result<CompiledModel, Error> {
    let (tensors, payload_offset) = parse_safetensors_header(raw, limits)?;
    let payload = &raw[payload_offset..];

    let mut submodels: Vec<Vec<CompiledLayer>> = Vec::new();
    let mut input_dim: Option<usize> = None;
    let mut output_dim: Option<usize> = None;

    if let Some(ref stacks) = config.ensemble_models {
        for (m_idx, stack) in stacks.iter().enumerate() {
            let (in_d, out_d, compiled) = compile_layer_stack(
                stack,
                &format!("ensembleModels[{m_idx}]"),
                &tensors,
                payload,
            )?;
            if let Some(exp_in) = input_dim {
                if in_d != exp_in {
                    return Err(Error::ShapeMismatch(format!(
                        "ensembleModels[{m_idx}] inputDim={in_d} does not match ensembleModels[0] inputDim={exp_in}"
                    )));
                }
            } else {
                input_dim = Some(in_d);
            }
            if let Some(exp_out) = output_dim {
                if out_d != exp_out {
                    return Err(Error::ShapeMismatch(format!(
                        "ensembleModels[{m_idx}] outputDim={out_d} does not match ensembleModels[0] outputDim={exp_out}"
                    )));
                }
            } else {
                output_dim = Some(out_d);
            }
            submodels.push(compiled);
        }
    } else {
        let (in_d, out_d, compiled) =
            compile_layer_stack(&config.layers, "layers", &tensors, payload)?;
        input_dim = Some(in_d);
        output_dim = Some(out_d);
        submodels.push(compiled);
    }

    let input_dim = input_dim.ok_or_else(|| {
        Error::InvalidConfig("model stack failed to establish input dimension".to_string())
    })?;
    let output_dim = output_dim.ok_or_else(|| {
        Error::InvalidConfig("model stack failed to establish output dimension".to_string())
    })?;

    if let Some(ref names) = config.feature_names {
        if names.len() != input_dim {
            return Err(Error::FeatureDimMismatch(format!(
                "config `featureNames` has {} feature(s), but model expects inputDim={input_dim}",
                names.len()
            )));
        }
    }
    if let Some(ref labels) = config.class_labels {
        if labels.len() != output_dim {
            return Err(Error::ClassLabelsMismatch(format!(
                "config `classLabels` has {} label(s), but model outputs outputDim={output_dim}",
                labels.len()
            )));
        }
    }

    Ok(CompiledModel {
        input_dim,
        output_dim,
        submodels,
    })
}

#[derive(Debug, Default)]
struct ForwardScratch {
    cur: Vec<f64>,
    next: Vec<f64>,
}

fn forward_stack_into(
    layers: &[CompiledLayer],
    input: &[f64],
    record_idx: u64,
    scratch: &mut ForwardScratch,
) -> Result<(), Error> {
    scratch.cur.clear();
    scratch.cur.extend_from_slice(input);
    for layer in layers {
        match layer {
            CompiledLayer::Linear {
                in_features,
                out_features,
                weight,
                bias,
            } => {
                let in_f = *in_features;
                let out_f = *out_features;
                scratch.next.clear();
                scratch.next.reserve(out_f);
                let cur = scratch.cur.as_slice();
                match weight {
                    WeightData::F32(w) => {
                        for o in 0..out_f {
                            let row = &w[o * in_f..(o + 1) * in_f];
                            let mut acc = 0.0_f64;
                            for (&wij, &xj) in row.iter().zip(cur.iter()) {
                                acc += f64::from(wij) * xj;
                            }
                            if let Some(ref b) = bias {
                                acc += b[o];
                            }
                            if !acc.is_finite() {
                                return Err(Error::NonFiniteOutput {
                                    record: record_idx,
                                    message: format!(
                                        "non-finite activation produced during linear layer at sample record {record_idx}"
                                    ),
                                });
                            }
                            scratch.next.push(acc);
                        }
                    }
                    WeightData::F64(w) => {
                        for o in 0..out_f {
                            let row = &w[o * in_f..(o + 1) * in_f];
                            let mut acc = 0.0_f64;
                            for (&wij, &xj) in row.iter().zip(cur.iter()) {
                                acc += wij * xj;
                            }
                            if let Some(ref b) = bias {
                                acc += b[o];
                            }
                            if !acc.is_finite() {
                                return Err(Error::NonFiniteOutput {
                                    record: record_idx,
                                    message: format!(
                                        "non-finite activation produced during linear layer at sample record {record_idx}"
                                    ),
                                });
                            }
                            scratch.next.push(acc);
                        }
                    }
                }
                std::mem::swap(&mut scratch.cur, &mut scratch.next);
            }
            CompiledLayer::LayerNorm { weight, bias, eps } => {
                let d = scratch.cur.len() as f64;
                let mut sum = 0.0_f64;
                for &v in &scratch.cur {
                    sum += v;
                }
                let mean = sum / d;
                let mut var_sum = 0.0_f64;
                for &v in &scratch.cur {
                    let diff = v - mean;
                    var_sum += diff * diff;
                }
                let inv_std = 1.0_f64 / (var_sum / d + *eps).sqrt();
                for (i, v) in scratch.cur.iter_mut().enumerate() {
                    let mut y = (*v - mean) * inv_std;
                    if let Some(ref w) = weight {
                        y *= w[i];
                    }
                    if let Some(ref b) = bias {
                        y += b[i];
                    }
                    if !y.is_finite() {
                        return Err(Error::NonFiniteOutput {
                            record: record_idx,
                            message: format!(
                                "non-finite value produced during layer_norm at sample record {record_idx}"
                            ),
                        });
                    }
                    *v = y;
                }
            }
            CompiledLayer::BatchNorm {
                weight,
                bias,
                running_mean,
                denom,
            } => {
                for (i, v) in scratch.cur.iter_mut().enumerate() {
                    let mut y = (*v - running_mean[i]) / denom[i];
                    if let Some(ref w) = weight {
                        y *= w[i];
                    }
                    if let Some(ref b) = bias {
                        y += b[i];
                    }
                    if !y.is_finite() {
                        return Err(Error::NonFiniteOutput {
                            record: record_idx,
                            message: format!(
                                "non-finite value produced during batch_norm at sample record {record_idx}"
                            ),
                        });
                    }
                    *v = y;
                }
            }
            CompiledLayer::Activation { function } => {
                for v in &mut scratch.cur {
                    let y = apply_activation(*v, *function);
                    if !y.is_finite() {
                        return Err(Error::NonFiniteOutput {
                            record: record_idx,
                            message: format!(
                                "non-finite value produced during `{}` activation at sample record {record_idx}",
                                function.as_str()
                            ),
                        });
                    }
                    *v = y;
                }
            }
        }
    }
    Ok(())
}

// ============================================================================
// Output types & canonical JSON serialization
// ============================================================================

/// Deterministic intraoperative abstention evaluation emitted when `config.abstention` is set.
#[derive(Debug, Clone, PartialEq)]
pub struct AbstentionSummary {
    pub covered_feature_count: usize,
    pub confidence: f64,
    pub top_margin: f64,
    pub abstained: bool,
    pub reasons: Vec<&'static str>,
}

/// Deterministic prediction emitted for a single sample.
#[derive(Debug, Clone, PartialEq)]
pub struct SamplePrediction {
    pub sample_id: String,
    pub logits: Vec<f64>,
    pub probabilities: Option<Vec<f64>>,
    pub predicted_index: usize,
    pub predicted_label: Option<String>,
    pub abstention: Option<AbstentionSummary>,
}

/// Complete inference report (`moonwater.mlp-infer.predictions` v1).
#[derive(Debug, Clone, PartialEq)]
pub struct InferenceReport {
    pub model_sha256: String,
    pub input_dim: usize,
    pub output_dim: usize,
    pub output_activation: OutputActivation,
    pub class_labels: Option<Vec<String>>,
    pub sample_count: usize,
    pub predictions: Vec<SamplePrediction>,
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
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

fn push_f64_str_array(out: &mut String, values: &[f64]) {
    out.push('[');
    for (i, &v) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&format_f64_6(v));
        out.push('"');
    }
    out.push(']');
}

impl InferenceReport {
    /// Serialize to compact canonical JSON with lexicographically sorted keys.
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::new();
        out.push('{');

        out.push_str("\"classLabels\":");
        match &self.class_labels {
            None => out.push_str("null"),
            Some(labels) => {
                out.push('[');
                for (i, lbl) in labels.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    push_json_string(&mut out, lbl);
                }
                out.push(']');
            }
        }

        let _ = write!(out, ",\"inputDim\":{}", self.input_dim);
        out.push_str(",\"modelSha256\":");
        push_json_string(&mut out, &self.model_sha256);
        out.push_str(",\"outputActivation\":");
        push_json_string(&mut out, self.output_activation.as_str());
        let _ = write!(out, ",\"outputDim\":{}", self.output_dim);

        out.push_str(",\"predictions\":[");
        for (i, pred) in self.predictions.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('{');
            if let Some(ref abs) = pred.abstention {
                let _ = write!(
                    out,
                    "\"abstained\":{},\"abstentionReasons\":[",
                    abs.abstained
                );
                for (r_idx, reason) in abs.reasons.iter().enumerate() {
                    if r_idx > 0 {
                        out.push(',');
                    }
                    push_json_string(&mut out, reason);
                }
                out.push_str("],\"confidence\":\"");
                out.push_str(&format_f64_6(abs.confidence));
                let _ = write!(
                    out,
                    "\",\"coveredFeatureCount\":{},\"logits\":",
                    abs.covered_feature_count
                );
            } else {
                out.push_str("\"logits\":");
            }
            push_f64_str_array(&mut out, &pred.logits);
            let _ = write!(out, ",\"predictedIndex\":{}", pred.predicted_index);
            out.push_str(",\"predictedLabel\":");
            match &pred.predicted_label {
                None => out.push_str("null"),
                Some(lbl) => push_json_string(&mut out, lbl),
            }
            out.push_str(",\"probabilities\":");
            match &pred.probabilities {
                None => out.push_str("null"),
                Some(probs) => push_f64_str_array(&mut out, probs),
            }
            out.push_str(",\"sampleId\":");
            push_json_string(&mut out, &pred.sample_id);
            if let Some(ref abs) = pred.abstention {
                out.push_str(",\"topMargin\":\"");
                out.push_str(&format_f64_6(abs.top_margin));
                out.push('"');
            }
            out.push('}');
        }
        out.push(']');

        let _ = write!(out, ",\"sampleCount\":{}}}", self.sample_count);
        out.into_bytes()
    }

    /// Serialize to compact canonical JSON terminated with a single LF (`\n`).
    pub fn to_canonical_json_line(&self) -> Vec<u8> {
        let mut bytes = self.to_canonical_json();
        bytes.push(b'\n');
        bytes
    }
}

fn apply_output_activation(
    logits: &[f64],
    output_activation: OutputActivation,
    temperature: f64,
    record_idx: u64,
) -> Result<Option<Vec<f64>>, Error> {
    let scale = |l: f64| -> f64 {
        if temperature == 1.0 {
            l
        } else {
            l / temperature
        }
    };
    match output_activation {
        OutputActivation::None => {
            if logits.iter().any(|v| !v.is_finite()) {
                return Err(Error::NonFiniteOutput {
                    record: record_idx,
                    message: format!("non-finite logit at sample record {record_idx}"),
                });
            }
            Ok(None)
        }
        OutputActivation::Softmax => {
            let scaled: Vec<f64> = logits.iter().map(|&l| scale(l)).collect();
            if scaled.iter().any(|v| !v.is_finite()) {
                return Err(Error::NonFiniteOutput {
                    record: record_idx,
                    message: format!(
                        "non-finite temperature-scaled logit at sample record {record_idx}"
                    ),
                });
            }
            let max_l = scaled.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let mut exps = Vec::with_capacity(scaled.len());
            let mut sum = 0.0_f64;
            for &l in &scaled {
                let e = (l - max_l).exp();
                exps.push(e);
                sum += e;
            }
            let probs: Vec<f64> = exps.into_iter().map(|e| e / sum).collect();
            if probs.iter().any(|p| !p.is_finite()) {
                return Err(Error::NonFiniteOutput {
                    record: record_idx,
                    message: format!(
                        "non-finite softmax probability at sample record {record_idx}"
                    ),
                });
            }
            Ok(Some(probs))
        }
        OutputActivation::Sigmoid => {
            let probs: Vec<f64> = logits.iter().map(|&l| sigmoid_f64(scale(l))).collect();
            if probs.iter().any(|p| !p.is_finite()) {
                return Err(Error::NonFiniteOutput {
                    record: record_idx,
                    message: format!(
                        "non-finite sigmoid probability at sample record {record_idx}"
                    ),
                });
            }
            Ok(Some(probs))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn predict_sample(
    model: &CompiledModel,
    config: &Config,
    sample_id: String,
    features: &[f64],
    covered_feature_count: usize,
    record_idx: u64,
    scratch: &mut ForwardScratch,
    ensemble_threads: usize,
) -> Result<SamplePrediction, Error> {
    let (logits, probabilities) = if model.submodels.len() == 1 {
        forward_stack_into(&model.submodels[0], features, record_idx, scratch)?;
        let logits = scratch.cur.clone();
        let probs = apply_output_activation(
            &logits,
            config.output_activation,
            config.temperature,
            record_idx,
        )?;
        (logits, probs)
    } else {
        let m = model.submodels.len() as f64;
        let out_d = model.output_dim;
        let want_mean_probs = config.ensemble_aggregation == EnsembleAggregation::MeanProbabilities
            && config.output_activation != OutputActivation::None;
        let mut sum_logits = vec![0.0_f64; out_d];
        let mut sum_probs = if want_mean_probs {
            Some(vec![0.0_f64; out_d])
        } else {
            None
        };

        #[cfg(not(target_arch = "wasm32"))]
        let parallel_ensemble = ensemble_threads > 1 && model.submodels.len() >= 2;
        #[cfg(target_arch = "wasm32")]
        let parallel_ensemble = false;

        if parallel_ensemble {
            #[cfg(not(target_arch = "wasm32"))]
            {
                type SubmodelEval = (Vec<f64>, Option<Vec<f64>>);
                let n_sub = model.submodels.len();
                let workers = ensemble_threads.min(n_sub);
                let chunk_size = n_sub.div_ceil(workers);
                let sub_outputs: Vec<Result<Vec<SubmodelEval>, Error>> =
                    std::thread::scope(|scope| {
                        let mut handles = Vec::with_capacity(workers);
                        for chunk in model.submodels.chunks(chunk_size) {
                            handles.push(scope.spawn(move || {
                                let mut local_scratch = ForwardScratch::default();
                                let mut out = Vec::with_capacity(chunk.len());
                                for stack in chunk {
                                    forward_stack_into(
                                        stack,
                                        features,
                                        record_idx,
                                        &mut local_scratch,
                                    )?;
                                    let l_k = local_scratch.cur.clone();
                                    let p_k = if want_mean_probs {
                                        apply_output_activation(
                                            &l_k,
                                            config.output_activation,
                                            config.temperature,
                                            record_idx,
                                        )?
                                    } else {
                                        None
                                    };
                                    out.push((l_k, p_k));
                                }
                                Ok(out)
                            }));
                        }
                        handles
                            .into_iter()
                            .map(|h| h.join().expect("mlp-infer ensemble worker panicked"))
                            .collect()
                    });
                // Accumulate strictly in submodel order 0..n_sub for bit-identical f64 summation.
                for chunk_res in sub_outputs {
                    for (l_k, p_k) in chunk_res? {
                        for (dst, &src) in sum_logits.iter_mut().zip(l_k.iter()) {
                            *dst += src;
                        }
                        if let (Some(ref mut acc_p), Some(p_vec)) = (&mut sum_probs, p_k) {
                            for (dst, &src) in acc_p.iter_mut().zip(p_vec.iter()) {
                                *dst += src;
                            }
                        }
                    }
                }
            }
        } else {
            let _ = ensemble_threads;
            for stack in &model.submodels {
                forward_stack_into(stack, features, record_idx, scratch)?;
                for (dst, &src) in sum_logits.iter_mut().zip(scratch.cur.iter()) {
                    *dst += src;
                }
                if let Some(ref mut acc_p) = sum_probs {
                    if let Some(p_k) = apply_output_activation(
                        &scratch.cur,
                        config.output_activation,
                        config.temperature,
                        record_idx,
                    )? {
                        for (dst, &src) in acc_p.iter_mut().zip(p_k.iter()) {
                            *dst += src;
                        }
                    }
                }
            }
        }
        let mean_logits: Vec<f64> = sum_logits.into_iter().map(|s| s / m).collect();
        let probs = match sum_probs {
            Some(acc_p) => Some(acc_p.into_iter().map(|s| s / m).collect()),
            None => apply_output_activation(
                &mean_logits,
                config.output_activation,
                config.temperature,
                record_idx,
            )?,
        };
        (mean_logits, probs)
    };

    // Ranking vector: probabilities when averaging probabilities in an ensemble, else logits
    // (preserving exact single-model argmax tie-breaking).
    let rank_scores: &[f64] = if model.submodels.len() > 1
        && config.ensemble_aggregation == EnsembleAggregation::MeanProbabilities
    {
        probabilities.as_deref().unwrap_or(&logits)
    } else {
        &logits
    };

    // Deterministic argmax breaking ties by lowest index.
    let mut best_idx = 0usize;
    let mut best_val = rank_scores[0];
    for (idx, &v) in rank_scores.iter().enumerate().skip(1) {
        if v > best_val {
            best_val = v;
            best_idx = idx;
        }
    }
    let predicted_label = config
        .class_labels
        .as_ref()
        .map(|labels| labels[best_idx].clone());

    let abstention = config.abstention.map(|gate| {
        let conf_scores: &[f64] = probabilities.as_deref().unwrap_or(&logits);
        let mut top1 = f64::NEG_INFINITY;
        let mut top2 = f64::NEG_INFINITY;
        for &v in conf_scores {
            if v >= top1 {
                top2 = top1;
                top1 = v;
            } else if v > top2 {
                top2 = v;
            }
        }
        let confidence = top1;
        let top_margin = if conf_scores.len() >= 2 {
            top1 - top2
        } else {
            0.0
        };
        let mut reasons: Vec<&'static str> = Vec::new();
        if covered_feature_count < gate.min_covered_features {
            reasons.push("insufficient_covered_features");
        }
        if confidence < gate.min_confidence {
            reasons.push("low_confidence");
        }
        if top_margin < gate.min_margin {
            reasons.push("low_margin");
        }
        let abstained = !reasons.is_empty();
        AbstentionSummary {
            covered_feature_count,
            confidence,
            top_margin,
            abstained,
            reasons,
        }
    });

    Ok(SamplePrediction {
        sample_id,
        logits,
        probabilities,
        predicted_index: best_idx,
        predicted_label,
        abstention,
    })
}

// ============================================================================
// Feature stream parsing helpers (TSV + BED4+)
// ============================================================================

fn check_compressed_magic(bytes: &[u8]) -> Result<(), Error> {
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        return Err(Error::CompressedInput(
            "compressed gzip/BGZF stream detected on `features` port; decompress first".to_string(),
        ));
    }
    if bytes.len() >= 3 && &bytes[..3] == b"BZh" {
        return Err(Error::CompressedInput(
            "compressed bzip2 stream detected on `features` port; decompress first".to_string(),
        ));
    }
    if bytes.len() >= 4 && bytes[..4] == [0x28, 0xb5, 0x2f, 0xfd] {
        return Err(Error::CompressedInput(
            "compressed zstd stream detected on `features` port; decompress first".to_string(),
        ));
    }
    if bytes.len() >= 6 && bytes[..6] == [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00] {
        return Err(Error::CompressedInput(
            "compressed xz stream detected on `features` port; decompress first".to_string(),
        ));
    }
    Ok(())
}

fn parse_finite_f64(
    raw: &str,
    line: u64,
    record: Option<u64>,
    col_desc: &str,
) -> Result<f64, Error> {
    if raw.is_empty() || raw.as_bytes().iter().any(u8::is_ascii_whitespace) {
        return Err(Error::InvalidFeatureValue {
            line,
            record,
            message: format!("invalid numeric feature value in {col_desc} at line {line}"),
        });
    }
    match raw.parse::<f64>() {
        Ok(v) if v.is_finite() => Ok(v),
        Ok(_) => Err(Error::NonFiniteFeature {
            line,
            record,
            message: format!("non-finite feature value in {col_desc} at line {line}"),
        }),
        Err(_) => Err(Error::InvalidFeatureValue {
            line,
            record,
            message: format!("invalid numeric feature value in {col_desc} at line {line}"),
        }),
    }
}

fn is_printable_non_ws_ascii(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| (0x21..=0x7E).contains(&b))
}

fn is_ucsc_bed_header(line: &str) -> bool {
    line.starts_with('#')
        || line == "track"
        || line.starts_with("track ")
        || line.starts_with("track\t")
        || line == "browser"
        || line.starts_with("browser ")
        || line.starts_with("browser\t")
}

// ============================================================================
// Push-based streaming session (`MlpInferStream`, Class 2 bounded-state)
// ============================================================================

#[derive(Debug)]
enum FeatureState {
    Tsv {
        header_parsed: bool,
        header_col_count: usize,
        selected_cols: Vec<usize>,
        col_spans: Vec<(usize, usize)>,
        scratch: Vec<f64>,
        pending_meta: Vec<(String, u64)>,
        pending_features: Vec<f64>,
        sample_records: u64,
    },
    BedValues {
        name_to_idx: HashMap<String, usize>,
        values: Vec<f64>,
        seen: Vec<bool>,
        covered: Vec<bool>,
        bed_records: u64,
    },
}

fn split_tab_spans(line: &str, spans: &mut Vec<(usize, usize)>) {
    spans.clear();
    let bytes = line.as_bytes();
    let mut start = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\t' {
            spans.push((start, idx));
            start = idx + 1;
        }
    }
    spans.push((start, bytes.len()));
}

/// Incremental push-based streaming inference engine (`moonwater-stream-v1`).
///
/// Port order: `["model", "features"]`.
/// - `model` chunks are hashed incrementally and validated/compiled on
///   `end_model()`, after which the raw safetensors byte buffer is released.
/// - `features` chunks are scanned line-by-line in `O(inputDim)` working memory.
pub struct MlpInferStream {
    config: Config,
    limits: Limits,
    threads: usize,
    model_hasher: Option<Sha256>,
    model_buf: Vec<u8>,
    model_sha256: Option<String>,
    model: Option<CompiledModel>,
    features_ended: bool,
    feature_bytes_seen: usize,
    preamble_checked: bool,
    preamble: Vec<u8>,
    line_buf: Vec<u8>,
    line_num: u64,
    feature_state: Option<FeatureState>,
    forward_scratch: ForwardScratch,
    predictions: Vec<SamplePrediction>,
}

impl MlpInferStream {
    /// Initialize a new push streaming inference session (single-threaded).
    pub fn new(config: Config, limits: Limits) -> Self {
        Self {
            config,
            limits,
            threads: 1,
            model_hasher: Some(Sha256::new()),
            model_buf: Vec::new(),
            model_sha256: None,
            model: None,
            features_ended: false,
            feature_bytes_seen: 0,
            preamble_checked: false,
            preamble: Vec::with_capacity(MAGIC_LEN),
            line_buf: Vec::new(),
            line_num: 0,
            feature_state: None,
            forward_scratch: ForwardScratch::default(),
            predictions: Vec::new(),
        }
    }

    /// Initialize a new push streaming inference session with an explicit
    /// worker-thread count (`>= 1`; always clamped to `1` on `wasm32`).
    ///
    /// Thread count is strictly an execution setting and never alters valid
    /// scientific outputs, `modelSha256`, or error precedence.
    pub fn with_threads(config: Config, limits: Limits, threads: usize) -> Result<Self, Error> {
        if threads == 0 {
            return Err(Error::InvalidConfig("`threads` must be >= 1".to_string()));
        }
        #[cfg(target_arch = "wasm32")]
        let effective_threads = 1;
        #[cfg(not(target_arch = "wasm32"))]
        let effective_threads = threads;
        let mut s = Self::new(config, limits);
        s.threads = effective_threads;
        Ok(s)
    }

    /// Push a chunk of raw `safetensors` bytes for the `model` port.
    pub fn push_model(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.model.is_some() {
            return Err(Error::InvalidConfig(
                "`model` port already ended".to_string(),
            ));
        }
        let next_len = self
            .model_buf
            .len()
            .checked_add(chunk.len())
            .ok_or_else(|| Error::ModelTooLarge("model byte count overflowed".to_string()))?;
        if next_len > self.limits.max_model_bytes {
            return Err(Error::ModelTooLarge(format!(
                "model size exceeds max_model_bytes ({})",
                self.limits.max_model_bytes
            )));
        }
        if let Some(ref mut hasher) = self.model_hasher {
            hasher.update(chunk);
        }
        self.model_buf.extend_from_slice(chunk);
        Ok(())
    }

    /// Finalize the `model` port: validate & compile safetensors, compute
    /// `modelSha256`, and immediately free the raw model byte buffer.
    pub fn end_model(&mut self) -> Result<(), Error> {
        if self.model.is_some() {
            return Err(Error::InvalidConfig(
                "`model` port already ended".to_string(),
            ));
        }
        self.config.validate()?;
        let hasher = self
            .model_hasher
            .take()
            .ok_or_else(|| Error::InvalidConfig("model hasher already finalized".to_string()))?;
        let sha256 = hasher.finalize_hex();
        let compiled = compile_model(&self.model_buf, &self.config, &self.limits)?;
        // Free raw safetensors bytes immediately after compiling layer weights.
        self.model_buf = Vec::new();

        let state = match self.config.format {
            FeatureFormat::Tsv => FeatureState::Tsv {
                header_parsed: false,
                header_col_count: 0,
                selected_cols: Vec::with_capacity(compiled.input_dim),
                col_spans: Vec::with_capacity(compiled.input_dim + 1),
                scratch: Vec::with_capacity(compiled.input_dim),
                pending_meta: Vec::new(),
                pending_features: Vec::new(),
                sample_records: 0,
            },
            FeatureFormat::BedValues => {
                let names = self.config.feature_names.as_ref().ok_or_else(|| {
                    Error::InvalidConfig(
                        "`featureNames` is required when `format` is `bed_values`".to_string(),
                    )
                })?;
                let mut name_to_idx = HashMap::with_capacity(names.len());
                for (idx, name) in names.iter().enumerate() {
                    name_to_idx.insert(name.clone(), idx);
                }
                FeatureState::BedValues {
                    name_to_idx,
                    values: vec![0.0; compiled.input_dim],
                    seen: vec![false; compiled.input_dim],
                    covered: vec![false; compiled.input_dim],
                    bed_records: 0,
                }
            }
        };

        self.model_sha256 = Some(sha256);
        self.model = Some(compiled);
        self.feature_state = Some(state);
        Ok(())
    }

    /// Push a chunk of raw bytes for the `features` port.
    pub fn push_features(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.model.is_none() {
            return Err(Error::InvalidConfig(
                "`model` port must be ended before pushing `features`".to_string(),
            ));
        }
        if self.features_ended {
            return Err(Error::InvalidConfig(
                "`features` port already ended".to_string(),
            ));
        }
        let next_bytes = self
            .feature_bytes_seen
            .checked_add(chunk.len())
            .ok_or_else(|| Error::InputTooLarge("features byte count overflowed".to_string()))?;
        if next_bytes > self.limits.max_input_bytes {
            return Err(Error::InputTooLarge(format!(
                "features input exceeds max_input_bytes ({})",
                self.limits.max_input_bytes
            )));
        }
        self.feature_bytes_seen = next_bytes;

        if !self.preamble_checked {
            let need = MAGIC_LEN - self.preamble.len();
            let take = need.min(chunk.len());
            self.preamble.extend_from_slice(&chunk[..take]);
            if self.preamble.len() < MAGIC_LEN {
                // Early reject as soon as 2+ bytes match a compressed signature.
                check_compressed_magic(&self.preamble)?;
                return Ok(());
            }
            check_compressed_magic(&self.preamble)?;
            self.preamble_checked = true;
            let pre = std::mem::take(&mut self.preamble);
            self.feed_feature_bytes(&pre)?;
            self.feed_feature_bytes(&chunk[take..])?;
        } else {
            self.feed_feature_bytes(chunk)?;
        }
        Ok(())
    }

    /// Signal EOF on the `features` port, flushing any final line and evaluating
    /// any queued TSV batch or the assembled feature vector in `bed_values` mode.
    pub fn end_features(&mut self) -> Result<(), Error> {
        if self.model.is_none() {
            return Err(Error::InvalidConfig(
                "`model` port must be ended before ending `features`".to_string(),
            ));
        }
        if self.features_ended {
            return Err(Error::InvalidConfig(
                "`features` port already ended".to_string(),
            ));
        }
        if !self.preamble_checked {
            check_compressed_magic(&self.preamble)?;
            self.preamble_checked = true;
            let pre = std::mem::take(&mut self.preamble);
            if !pre.is_empty() {
                self.feed_feature_bytes(&pre)?;
            }
        }
        if !self.line_buf.is_empty() {
            let mut line = std::mem::take(&mut self.line_buf);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.len() > self.limits.max_line_bytes {
                return Err(Error::LineTooLong(format!(
                    "line {} exceeds max_line_bytes ({})",
                    self.line_num + 1,
                    self.limits.max_line_bytes
                )));
            }
            self.line_num += 1;
            self.process_line(&line)?;
        }

        self.flush_pending_tsv()?;

        let model = self
            .model
            .as_ref()
            .ok_or_else(|| Error::InvalidConfig("model not compiled".to_string()))?;
        let state = self
            .feature_state
            .as_mut()
            .ok_or_else(|| Error::InvalidConfig("feature state uninitialized".to_string()))?;

        match state {
            FeatureState::Tsv { header_parsed, .. } => {
                if !*header_parsed {
                    return Err(Error::EmptyInput(
                        "TSV features input is empty (missing header row)".to_string(),
                    ));
                }
            }
            FeatureState::BedValues {
                values,
                seen,
                covered,
                ..
            } => {
                let names = self
                    .config
                    .feature_names
                    .as_ref()
                    .expect("validated featureNames in bed_values mode");
                for (idx, was_seen) in seen.iter().enumerate() {
                    if !*was_seen {
                        match self.config.missing_feature_policy {
                            MissingFeaturePolicy::Reject => {
                                return Err(Error::MissingFeature {
                                    line: None,
                                    message: format!(
                                        "required feature `{}` not found in BED values input",
                                        names[idx]
                                    ),
                                });
                            }
                            MissingFeaturePolicy::Zero => {
                                values[idx] = 0.0;
                                covered[idx] = false;
                            }
                        }
                    }
                }
                let covered_count = covered.iter().filter(|&&c| c).count();
                let pred = predict_sample(
                    model,
                    &self.config,
                    self.config.sample_id.clone(),
                    values,
                    covered_count,
                    0,
                    &mut self.forward_scratch,
                    self.threads,
                )?;
                self.predictions.push(pred);
            }
        }

        self.features_ended = true;
        Ok(())
    }

    /// Finalize the session, returning the structured [`InferenceReport`] and
    /// its canonical JSON bytes (bounded by `max_output_bytes`).
    pub fn finish(self) -> Result<(InferenceReport, Vec<u8>), Error> {
        let model = self.model.ok_or_else(|| {
            Error::InvalidConfig("`model` port was not ended before finish".to_string())
        })?;
        if !self.features_ended {
            return Err(Error::InvalidConfig(
                "`features` port was not ended before finish".to_string(),
            ));
        }
        let model_sha256 = self.model_sha256.unwrap_or_default();
        let report = InferenceReport {
            model_sha256,
            input_dim: model.input_dim,
            output_dim: model.output_dim,
            output_activation: self.config.output_activation,
            class_labels: self.config.class_labels,
            sample_count: self.predictions.len(),
            predictions: self.predictions,
        };
        let json = report.to_canonical_json_line();
        if json.len() > self.limits.max_output_bytes {
            return Err(Error::OutputTooLarge(format!(
                "serialized output ({} bytes) exceeds max_output_bytes ({})",
                json.len(),
                self.limits.max_output_bytes
            )));
        }
        Ok((report, json))
    }

    fn flush_pending_tsv(&mut self) -> Result<(), Error> {
        let Some(FeatureState::Tsv {
            pending_meta,
            pending_features,
            ..
        }) = self.feature_state.as_mut()
        else {
            return Ok(());
        };
        if pending_meta.is_empty() {
            return Ok(());
        }
        let model = self.model.as_ref().expect("model compiled before features");
        let in_dim = model.input_dim;
        #[cfg(not(target_arch = "wasm32"))]
        let count = pending_meta.len();
        let meta = std::mem::take(pending_meta);
        let feats = std::mem::take(pending_features);

        #[cfg(not(target_arch = "wasm32"))]
        let use_parallel = self.threads > 1 && count >= 2;
        #[cfg(target_arch = "wasm32")]
        let use_parallel = false;

        if use_parallel {
            #[cfg(not(target_arch = "wasm32"))]
            {
                let workers = self.threads.min(count);
                let chunk_size = count.div_ceil(workers);
                let config = &self.config;
                let worker_results: Vec<Result<Vec<SamplePrediction>, Error>> =
                    std::thread::scope(|scope| {
                        let mut handles = Vec::with_capacity(workers);
                        let mut meta_iter = meta.into_iter();
                        for w_idx in 0..workers {
                            let start = w_idx * chunk_size;
                            if start >= count {
                                break;
                            }
                            let end = (start + chunk_size).min(count);
                            let sub_meta: Vec<(String, u64)> =
                                (&mut meta_iter).take(end - start).collect();
                            let sub_feats = &feats[start * in_dim..end * in_dim];
                            handles.push(scope.spawn(move || {
                                let mut local_scratch = ForwardScratch::default();
                                let mut out = Vec::with_capacity(sub_meta.len());
                                for (local_i, (sample_id, rec_idx)) in
                                    sub_meta.into_iter().enumerate()
                                {
                                    let row = &sub_feats[local_i * in_dim..(local_i + 1) * in_dim];
                                    let pred = predict_sample(
                                        model,
                                        config,
                                        sample_id,
                                        row,
                                        in_dim,
                                        rec_idx,
                                        &mut local_scratch,
                                        1,
                                    )?;
                                    out.push(pred);
                                }
                                Ok(out)
                            }));
                        }
                        handles
                            .into_iter()
                            .map(|h| h.join().expect("mlp-infer worker thread panicked"))
                            .collect()
                    });
                // Check errors and push outputs strictly in worker / record order.
                for res in worker_results {
                    self.predictions.extend(res?);
                }
            }
        } else {
            for (i, (sample_id, rec_idx)) in meta.into_iter().enumerate() {
                let row = &feats[i * in_dim..(i + 1) * in_dim];
                let pred = predict_sample(
                    model,
                    &self.config,
                    sample_id,
                    row,
                    in_dim,
                    rec_idx,
                    &mut self.forward_scratch,
                    self.threads,
                )?;
                self.predictions.push(pred);
            }
        }
        Ok(())
    }

    fn feed_feature_bytes(&mut self, mut bytes: &[u8]) -> Result<(), Error> {
        while !bytes.is_empty() {
            if let Some(nl_pos) = bytes.iter().position(|&b| b == b'\n') {
                let seg = &bytes[..nl_pos];
                let allowed = self.limits.max_line_bytes.saturating_add(1);
                if self.line_buf.is_empty() {
                    let trimmed = if seg.last() == Some(&b'\r') {
                        &seg[..seg.len() - 1]
                    } else {
                        seg
                    };
                    if trimmed.len() > self.limits.max_line_bytes {
                        return Err(Error::LineTooLong(format!(
                            "line {} exceeds max_line_bytes ({})",
                            self.line_num + 1,
                            self.limits.max_line_bytes
                        )));
                    }
                    self.line_num += 1;
                    self.process_line(trimmed)?;
                } else {
                    if self.line_buf.len().saturating_add(seg.len()) > allowed {
                        return Err(Error::LineTooLong(format!(
                            "line {} exceeds max_line_bytes ({})",
                            self.line_num + 1,
                            self.limits.max_line_bytes
                        )));
                    }
                    self.line_buf.extend_from_slice(seg);
                    let mut line = std::mem::take(&mut self.line_buf);
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    if line.len() > self.limits.max_line_bytes {
                        return Err(Error::LineTooLong(format!(
                            "line {} exceeds max_line_bytes ({})",
                            self.line_num + 1,
                            self.limits.max_line_bytes
                        )));
                    }
                    self.line_num += 1;
                    self.process_line(&line)?;
                    line.clear();
                    self.line_buf = line;
                }
                bytes = &bytes[nl_pos + 1..];
            } else {
                let allowed = self.limits.max_line_bytes.saturating_add(1);
                if self.line_buf.len().saturating_add(bytes.len()) > allowed {
                    return Err(Error::LineTooLong(format!(
                        "line {} exceeds max_line_bytes ({})",
                        self.line_num + 1,
                        self.limits.max_line_bytes
                    )));
                }
                self.line_buf.extend_from_slice(bytes);
                break;
            }
        }
        Ok(())
    }

    fn process_line(&mut self, raw_line: &[u8]) -> Result<(), Error> {
        let line_num = self.line_num;
        if raw_line.contains(&0u8) {
            return Err(Error::InvalidUtf8 {
                line: Some(line_num),
                message: format!("NUL byte encountered on line {line_num} of features input"),
            });
        }
        let line = std::str::from_utf8(raw_line).map_err(|_| Error::InvalidUtf8 {
            line: Some(line_num),
            message: format!("invalid UTF-8 on line {line_num} of features input"),
        })?;

        let mut should_flush_tsv = false;
        let threads = self.threads;

        {
            let model = self.model.as_ref().expect("model compiled before features");
            let state = self
                .feature_state
                .as_mut()
                .expect("feature state initialized before features");

            match state {
                FeatureState::Tsv {
                    header_parsed,
                    header_col_count,
                    selected_cols,
                    col_spans,
                    scratch,
                    pending_meta,
                    pending_features,
                    sample_records,
                } => {
                    if !*header_parsed {
                        if line.is_empty() {
                            return Err(Error::MalformedHeader {
                                line: line_num,
                                message: format!(
                                    "expected non-empty TSV header row on line {line_num}"
                                ),
                            });
                        }
                        split_tab_spans(line, col_spans);
                        if col_spans.len() < 2 {
                            return Err(Error::MalformedHeader {
                                line: line_num,
                                message: format!(
                                    "TSV header on line {line_num} must have at least 2 tab-separated columns"
                                ),
                            });
                        }
                        let (s0, e0) = col_spans[0];
                        if s0 == e0 {
                            return Err(Error::MalformedHeader {
                                line: line_num,
                                message: format!(
                                    "TSV header sample_id column name on line {line_num} must be non-empty"
                                ),
                            });
                        }
                        let mut col_map: HashMap<&str, usize> =
                            HashMap::with_capacity(col_spans.len() - 1);
                        for (idx, &(cs, ce)) in col_spans.iter().enumerate().skip(1) {
                            let col_name = &line[cs..ce];
                            if col_name.is_empty() {
                                return Err(Error::MalformedHeader {
                                    line: line_num,
                                    message: format!(
                                        "empty feature column name at column {} on line {line_num}",
                                        idx + 1
                                    ),
                                });
                            }
                            if let Some(first_idx) = col_map.insert(col_name, idx) {
                                return Err(Error::DuplicateFeatureColumn {
                                    line: line_num,
                                    message: format!(
                                        "duplicate feature column at column {} (matches column {}) in TSV header at line {line_num}",
                                        idx + 1,
                                        first_idx + 1
                                    ),
                                });
                            }
                        }

                        selected_cols.clear();
                        if let Some(ref req_names) = self.config.feature_names {
                            for name in req_names {
                                let Some(&col_idx) = col_map.get(name.as_str()) else {
                                    return Err(Error::MissingFeature {
                                        line: Some(line_num),
                                        message: format!(
                                            "required feature column `{name}` missing from TSV header at line {line_num}"
                                        ),
                                    });
                                };
                                selected_cols.push(col_idx);
                            }
                        } else {
                            let avail = col_spans.len() - 1;
                            if avail != model.input_dim {
                                return Err(Error::FeatureDimMismatch(format!(
                                    "TSV header has {avail} feature column(s), but model expects inputDim={}",
                                    model.input_dim
                                )));
                            }
                            for idx in 1..col_spans.len() {
                                selected_cols.push(idx);
                            }
                        }
                        *header_col_count = col_spans.len();
                        *header_parsed = true;
                        return Ok(());
                    }

                    // Skip empty lines after header.
                    if line.is_empty() {
                        return Ok(());
                    }
                    let rec_idx = *sample_records;
                    if (*sample_records as usize) >= self.limits.max_records {
                        return Err(Error::TooManyRecords(format!(
                            "sample record count exceeds max_records ({})",
                            self.limits.max_records
                        )));
                    }
                    split_tab_spans(line, col_spans);
                    if col_spans.len() != *header_col_count {
                        return Err(Error::MalformedRow {
                            line: line_num,
                            record: rec_idx,
                            message: format!(
                                "TSV row at line {line_num} has {} column(s), expected {}",
                                col_spans.len(),
                                *header_col_count
                            ),
                        });
                    }
                    let (s0, e0) = col_spans[0];
                    if s0 == e0 {
                        return Err(Error::MalformedRow {
                            line: line_num,
                            record: rec_idx,
                            message: format!("empty sample_id at line {line_num}"),
                        });
                    }
                    let sample_id = &line[s0..e0];
                    scratch.clear();
                    for &col_idx in selected_cols.iter() {
                        let (cs, ce) = col_spans[col_idx];
                        let raw_v = parse_finite_f64(
                            &line[cs..ce],
                            line_num,
                            Some(rec_idx),
                            &format!("column {}", col_idx + 1),
                        )?;
                        let encoded = match self.config.feature_encoding {
                            FeatureEncoding::Raw => raw_v,
                            FeatureEncoding::BipolarThreshold => {
                                if raw_v >= self.config.bipolar_threshold {
                                    1.0
                                } else {
                                    -1.0
                                }
                            }
                        };
                        scratch.push(encoded);
                    }
                    *sample_records += 1;

                    #[cfg(not(target_arch = "wasm32"))]
                    let batch_parallel = threads > 1;
                    #[cfg(target_arch = "wasm32")]
                    let batch_parallel = false;

                    if batch_parallel {
                        pending_meta.push((sample_id.to_string(), rec_idx));
                        pending_features.extend_from_slice(scratch);
                        let batch_cap = (threads * 64).max(256);
                        if pending_meta.len() >= batch_cap {
                            should_flush_tsv = true;
                        }
                    } else {
                        let covered_count = scratch.len();
                        let pred = predict_sample(
                            model,
                            &self.config,
                            sample_id.to_string(),
                            scratch,
                            covered_count,
                            rec_idx,
                            &mut self.forward_scratch,
                            1,
                        )?;
                        self.predictions.push(pred);
                    }
                }
                FeatureState::BedValues {
                    name_to_idx,
                    values,
                    seen,
                    covered,
                    bed_records,
                } => {
                    if line.is_empty() || is_ucsc_bed_header(line) {
                        return Ok(());
                    }
                    let rec_idx = *bed_records;
                    if (*bed_records as usize) >= self.limits.max_records {
                        return Err(Error::TooManyRecords(format!(
                            "BED record count exceeds max_records ({})",
                            self.limits.max_records
                        )));
                    }
                    let cols: Vec<&str> = line.split('\t').collect();
                    let min_cols = 3
                        .max(self.config.feature_name_column)
                        .max(self.config.value_column);
                    if cols.len() < min_cols {
                        return Err(Error::MalformedBed {
                            line: line_num,
                            record: rec_idx,
                            message: format!(
                                "BED row at line {line_num} has {} column(s), need at least {min_cols}",
                                cols.len()
                            ),
                        });
                    }
                    if !is_printable_non_ws_ascii(cols[0]) {
                        return Err(Error::MalformedBed {
                            line: line_num,
                            record: rec_idx,
                            message: format!("invalid BED chrom at line {line_num}"),
                        });
                    }
                    let start = cols[1].parse::<u64>().map_err(|_| Error::MalformedBed {
                        line: line_num,
                        record: rec_idx,
                        message: format!("invalid BED start at line {line_num}"),
                    })?;
                    let end = cols[2].parse::<u64>().map_err(|_| Error::MalformedBed {
                        line: line_num,
                        record: rec_idx,
                        message: format!("invalid BED end at line {line_num}"),
                    })?;
                    if start >= end {
                        return Err(Error::MalformedBed {
                            line: line_num,
                            record: rec_idx,
                            message: format!(
                                "invalid BED interval [{start}, {end}) (start >= end) at line {line_num}"
                            ),
                        });
                    }

                    let feat_name = cols[self.config.feature_name_column - 1];
                    let raw_val = cols[self.config.value_column - 1];

                    if let Some(&idx) = name_to_idx.get(feat_name) {
                        if seen[idx]
                            && self.config.duplicate_feature_policy
                                == DuplicateFeaturePolicy::Reject
                        {
                            return Err(Error::DuplicateFeature {
                                line: line_num,
                                record: rec_idx,
                                message: format!(
                                    "duplicate feature `{feat_name}` at BED line {line_num}"
                                ),
                            });
                        }
                        let (val, is_observed) = if raw_val == "." {
                            match self.config.missing_feature_policy {
                                MissingFeaturePolicy::Reject => {
                                    return Err(Error::MissingFeatureValue {
                                        line: line_num,
                                        record: rec_idx,
                                        message: format!(
                                            "missing value `.` for feature `{feat_name}` at BED line {line_num}"
                                        ),
                                    });
                                }
                                MissingFeaturePolicy::Zero => (0.0, false),
                            }
                        } else {
                            let parsed = parse_finite_f64(
                                raw_val,
                                line_num,
                                Some(rec_idx),
                                &format!("feature `{feat_name}`"),
                            )?;
                            let encoded = match self.config.feature_encoding {
                                FeatureEncoding::Raw => parsed,
                                FeatureEncoding::BipolarThreshold => {
                                    if parsed >= self.config.bipolar_threshold {
                                        1.0
                                    } else {
                                        -1.0
                                    }
                                }
                            };
                            (encoded, true)
                        };
                        values[idx] = val;
                        seen[idx] = true;
                        covered[idx] = is_observed;
                    }

                    *bed_records += 1;
                }
            }
        }

        if should_flush_tsv {
            self.flush_pending_tsv()?;
        }
        Ok(())
    }
}

/// Run deterministic frozen-model MLP inference reading `model_reader` and
/// `features_reader` and writing canonical JSON predictions to `output`.
pub fn infer<RM: Read, RF: Read, W: Write>(
    model_reader: RM,
    features_reader: RF,
    output: W,
    config: &Config,
    limits: &Limits,
) -> Result<InferenceReport, Error> {
    infer_with_threads(model_reader, features_reader, output, config, limits, 1)
}

/// Run deterministic frozen-model MLP inference using `threads` (`>= 1`; always
/// clamped to `1` on `wasm32`) worker threads on native multi-sample TSV batches
/// and multi-submodel ensembles. Outputs and errors are bit-for-bit identical to
/// single-threaded [`infer`].
pub fn infer_with_threads<RM: Read, RF: Read, W: Write>(
    mut model_reader: RM,
    mut features_reader: RF,
    mut output: W,
    config: &Config,
    limits: &Limits,
    threads: usize,
) -> Result<InferenceReport, Error> {
    config.validate()?;
    let mut stream = MlpInferStream::with_threads(config.clone(), *limits, threads)?;
    let mut buf = [0u8; 64 * 1024];

    loop {
        let n = model_reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push_model(&buf[..n])?;
    }
    stream.end_model()?;

    loop {
        let n = features_reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push_features(&buf[..n])?;
    }
    stream.end_features()?;

    let (report, json) = stream.finish()?;
    output.write_all(&json)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_safetensors_f32(tensors: &[(&str, &[usize], &[f32])]) -> Vec<u8> {
        let mut header_parts = Vec::new();
        let mut payload = Vec::new();
        for &(name, shape, data) in tensors {
            let start = payload.len();
            for &v in data {
                payload.extend_from_slice(&v.to_le_bytes());
            }
            let end = payload.len();
            let shape_str = shape
                .iter()
                .map(|d| d.to_string())
                .collect::<Vec<_>>()
                .join(",");
            header_parts.push(format!(
                "\"{name}\":{{\"dtype\":\"F32\",\"shape\":[{shape_str}],\"data_offsets\":[{start},{end}]}}"
            ));
        }
        let header = format!("{{{}}}", header_parts.join(","));
        let mut out = Vec::with_capacity(8 + header.len() + payload.len());
        out.extend_from_slice(&(header.len() as u64).to_le_bytes());
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(&payload);
        out
    }

    fn build_safetensors_f64(tensors: &[(&str, &[usize], &[f64])]) -> Vec<u8> {
        let mut header_parts = Vec::new();
        let mut payload = Vec::new();
        for &(name, shape, data) in tensors {
            let start = payload.len();
            for &v in data {
                payload.extend_from_slice(&v.to_le_bytes());
            }
            let end = payload.len();
            let shape_str = shape
                .iter()
                .map(|d| d.to_string())
                .collect::<Vec<_>>()
                .join(",");
            header_parts.push(format!(
                "\"{name}\":{{\"dtype\":\"F64\",\"shape\":[{shape_str}],\"data_offsets\":[{start},{end}]}}"
            ));
        }
        let header = format!("{{{}}}", header_parts.join(","));
        let mut out = Vec::with_capacity(8 + header.len() + payload.len());
        out.extend_from_slice(&(header.len() as u64).to_le_bytes());
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(&payload);
        out
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn erf_f64_matches_reference_values() {
        assert!((erf_f64(0.0) - 0.0).abs() < 1e-15);
        assert!((erf_f64(0.25) - 0.276_326_390_168_236_9).abs() < 1e-15);
        assert!((erf_f64(1.0) - 0.842_700_792_949_714_9).abs() < 1e-15);
        assert!((erf_f64(-1.0) + 0.842_700_792_949_714_9).abs() < 1e-15);
        assert!((erf_f64(3.5) - 0.999_999_256_901_627_6).abs() < 1e-15);
        assert!((erf_f64(5.0) - 0.999_999_999_998_462_6).abs() < 1e-15);
        assert_eq!(erf_f64(30.0), 1.0);
        assert_eq!(erf_f64(-30.0), -1.0);
    }

    #[test]
    fn format_f64_6_normalizes_negative_zero() {
        assert_eq!(format_f64_6(-0.0), "0.000000");
        assert_eq!(format_f64_6(-1e-9), "0.000000");
        assert_eq!(format_f64_6(0.123_456_4), "0.123456");
        assert_eq!(format_f64_6(0.123_456_6), "0.123457");
    }

    #[test]
    fn two_layer_mlp_with_layer_norm_and_gelu_runs_and_breaks_ties() {
        let model = build_safetensors_f32(&[
            ("fc1.weight", &[2, 2], &[1.0, 0.0, 0.0, 1.0]),
            ("fc1.bias", &[2], &[0.0, 0.0]),
            ("ln1.weight", &[2], &[1.0, 1.0]),
            ("ln1.bias", &[2], &[0.0, 0.0]),
            ("fc2.weight", &[2, 2], &[1.0, 1.0, 1.0, 1.0]),
            ("fc2.bias", &[2], &[0.0, 0.0]),
        ]);
        let cfg = parse_config(
            br#"{
                "format":"tsv",
                "layers":[
                    {"type":"linear","weight":"fc1.weight","bias":"fc1.bias"},
                    {"type":"layer_norm","weight":"ln1.weight","bias":"ln1.bias","eps":1e-5},
                    {"type":"activation","fn":"gelu"},
                    {"type":"linear","weight":"fc2.weight","bias":"fc2.bias"}
                ],
                "outputActivation":"softmax",
                "classLabels":["A","B"]
            }"#,
        )
        .unwrap();
        let tsv = b"sample_id\tf1\tf2\ns_tie\t1.0\t2.0\n";
        let mut out = Vec::new();
        let report = infer(
            model.as_slice(),
            tsv.as_slice(),
            &mut out,
            &cfg,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(report.sample_count, 1);
        assert_eq!(report.model_sha256, sha256_hex(&model));
        // Exact tie -> lowest index 0 ("A")
        assert_eq!(report.predictions[0].predicted_index, 0);
        assert_eq!(report.predictions[0].predicted_label.as_deref(), Some("A"));
        let probs = report.predictions[0].probabilities.as_ref().unwrap();
        assert!((probs[0] - 0.5).abs() < 1e-12);
        assert!((probs[1] - 0.5).abs() < 1e-12);
    }

    #[test]
    fn batch_norm_negative_var_and_non_finite_weights_rejected() {
        let neg_bn = build_safetensors_f64(&[
            ("bn.mean", &[2], &[0.0, 0.0]),
            ("bn.var", &[2], &[1.0, -0.1]),
            ("fc.w", &[1, 2], &[1.0, 1.0]),
        ]);
        let cfg = parse_config(
            br#"{"layers":[{"type":"batch_norm","runningMean":"bn.mean","runningVar":"bn.var"},{"type":"linear","weight":"fc.w"}]}"#,
        )
        .unwrap();
        let err = infer(
            neg_bn.as_slice(),
            b"sample_id\ta\tb\ns1\t1\t2\n".as_slice(),
            &mut Vec::new(),
            &cfg,
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.kind_name(), "invalid_batch_norm_var");

        let nan_model = build_safetensors_f32(&[("fc.w", &[1, 2], &[1.0, f32::NAN])]);
        let cfg2 = parse_config(br#"{"layers":[{"type":"linear","weight":"fc.w"}]}"#).unwrap();
        let err2 = infer(
            nan_model.as_slice(),
            b"sample_id\ta\tb\ns1\t1\t2\n".as_slice(),
            &mut Vec::new(),
            &cfg2,
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err2.exit_code(), 2);
        assert_eq!(err2.kind_name(), "non_finite_weight");
    }

    #[test]
    fn bed_values_missing_and_duplicate_policies_work() {
        let model = build_safetensors_f64(&[("w", &[2, 2], &[2.0, -1.0, -2.0, 1.0])]);
        let cfg_zero = parse_config(
            br#"{
                "format":"bed_values",
                "layers":[{"type":"linear","weight":"w"}],
                "featureNames":["cg1","cg2"],
                "sampleId":"patient_demo",
                "missingFeaturePolicy":"zero",
                "duplicateFeaturePolicy":"last"
            }"#,
        )
        .unwrap();
        let bed = b"track name=demo\n# comment\nchr1\t0\t10\tcg1\t0.5\nchr1\t10\t20\tcg1\t1.0\nchr1\t20\t30\tcg_extra\t9.0\n";
        let mut out = Vec::new();
        let report = infer(
            model.as_slice(),
            bed.as_slice(),
            &mut out,
            &cfg_zero,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(report.sample_count, 1);
        assert_eq!(report.predictions[0].sample_id, "patient_demo");
        assert_eq!(report.predictions[0].logits, vec![2.0, -2.0]);
        assert_eq!(report.predictions[0].predicted_index, 0);
    }

    #[test]
    fn stream_1b_chunking_matches_single_shot_and_compressed_magic() {
        let model = build_safetensors_f32(&[("w", &[2, 2], &[1.0, -1.0, -1.0, 1.0])]);
        let cfg = parse_config(
            br#"{"format":"tsv","layers":[{"type":"linear","weight":"w"}],"featureNames":["b","a"]}"#,
        )
        .unwrap();
        let tsv = b"sample_id\ta\tb\r\ns1\t2.0\t5.0\r\ns2\t4.0\t1.0";
        let mut single = Vec::new();
        infer(
            model.as_slice(),
            tsv.as_slice(),
            &mut single,
            &cfg,
            &Limits::default(),
        )
        .unwrap();

        let mut stream = MlpInferStream::new(cfg.clone(), Limits::default());
        for c in model.chunks(7) {
            stream.push_model(c).unwrap();
        }
        stream.end_model().unwrap();
        for c in tsv.chunks(1) {
            stream.push_features(c).unwrap();
        }
        stream.end_features().unwrap();
        let (_, streamed) = stream.finish().unwrap();
        assert_eq!(single, streamed);

        // 1-byte chunked gzip rejection
        let mut stream_gz = MlpInferStream::new(cfg, Limits::default());
        stream_gz.push_model(&model).unwrap();
        stream_gz.end_model().unwrap();
        let gz = [0x1f_u8, 0x8b, 0x08, 0x00, 0x0a, 0x00];
        let mut saw_err = None;
        for c in gz.chunks(1) {
            if let Err(e) = stream_gz.push_features(c) {
                saw_err = Some(e);
                break;
            }
        }
        let err = saw_err.expect("gzip must fail");
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.kind_name(), "compressed_input");
    }

    #[test]
    fn bipolar_threshold_separates_unmethylated_missing_and_methylated() {
        // Weight matrix maps feature vector x directly to logits:
        // logit0 = x[0] + x[1] + x[2], logit1 = -x[0] - x[1] - x[2]
        let model = build_safetensors_f32(&[("w", &[2, 3], &[1.0, 1.0, 1.0, -1.0, -1.0, -1.0])]);
        let cfg = parse_config(
            br#"{
                "format": "bed_values",
                "layers": [{"type": "linear", "weight": "w"}],
                "featureNames": ["cg_meth", "cg_unmeth", "cg_missing"],
                "missingFeaturePolicy": "zero",
                "featureEncoding": "bipolar_threshold",
                "bipolarThreshold": "0.5",
                "abstention": {"minCoveredFeatures": 2, "minConfidence": 0.5, "minMargin": 0.0}
            }"#,
        )
        .unwrap();
        // cg_meth=0.8 -> +1.0, cg_unmeth=0.1 -> -1.0, cg_missing=. -> 0.0 (not covered!)
        // sum = +1 + (-1) + 0 = 0.0 => logits [0.0, 0.0], probs [0.5, 0.5], covered=2
        let bed = b"chr1\t0\t1\tcg_meth\t0.8\nchr1\t10\t11\tcg_unmeth\t0.1\nchr1\t20\t21\tcg_missing\t.\n";
        let mut out = Vec::new();
        let report = infer(
            model.as_slice(),
            bed.as_slice(),
            &mut out,
            &cfg,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(report.predictions[0].logits, vec![0.0, 0.0]);
        let abs = report.predictions[0].abstention.as_ref().unwrap();
        assert_eq!(abs.covered_feature_count, 2);
        assert!(!abs.abstained);

        // Now enforce stricter abstention gates (minCoveredFeatures=3, minConfidence=0.8, minMargin=0.2)
        let strict_cfg = parse_config(
            br#"{
                "format": "bed_values",
                "layers": [{"type": "linear", "weight": "w"}],
                "featureNames": ["cg_meth", "cg_unmeth", "cg_missing"],
                "missingFeaturePolicy": "zero",
                "featureEncoding": "bipolar_threshold",
                "bipolarThreshold": 0.5,
                "abstention": {"minCoveredFeatures": 3, "minConfidence": 0.8, "minMargin": 0.2}
            }"#,
        )
        .unwrap();
        let mut out2 = Vec::new();
        let rep2 = infer(
            model.as_slice(),
            bed.as_slice(),
            &mut out2,
            &strict_cfg,
            &Limits::default(),
        )
        .unwrap();
        let abs2 = rep2.predictions[0].abstention.as_ref().unwrap();
        assert!(abs2.abstained);
        assert_eq!(
            abs2.reasons,
            vec![
                "insufficient_covered_features",
                "low_confidence",
                "low_margin"
            ]
        );
        let json_str = std::str::from_utf8(&out2).unwrap();
        assert!(json_str.contains("\"abstained\":true"));
        assert!(json_str.contains("\"coveredFeatureCount\":2"));
        assert!(json_str.contains("\"topMargin\":\"0.000000\""));
    }

    #[test]
    fn ensemble_models_and_temperature_calibration_work() {
        // Two 1-layer submodels packed in one safetensors artifact
        let model = build_safetensors_f32(&[
            ("m0.w", &[2, 2], &[2.0, 0.0, 0.0, 2.0]),
            ("m1.w", &[2, 2], &[4.0, 0.0, 0.0, 0.0]),
        ]);
        let tsv = b"sample_id\tf1\tf2\ns1\t1.0\t1.0\n";

        // Submodel 0 logits: [2, 2] -> softmax(T=2) = [0.5, 0.5]
        // Submodel 1 logits: [4, 0] -> softmax(T=2) = softmax([2, 0]) = [e^2/(e^2+1), 1/(e^2+1)]
        let cfg_mean_prob = parse_config(
            br#"{
                "format": "tsv",
                "ensembleModels": [
                    [{"type": "linear", "weight": "m0.w"}],
                    [{"type": "linear", "weight": "m1.w"}]
                ],
                "ensembleAggregation": "mean_probabilities",
                "outputActivation": "softmax",
                "temperature": 2.0,
                "classLabels": ["tumor_a", "tumor_b"]
            }"#,
        )
        .unwrap();
        let mut out_p = Vec::new();
        let rep_p = infer(
            model.as_slice(),
            tsv.as_slice(),
            &mut out_p,
            &cfg_mean_prob,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(rep_p.predictions[0].logits, vec![3.0, 1.0]);
        let e2 = 2.0_f64.exp();
        let p1_0 = e2 / (e2 + 1.0);
        let exp_p0 = 0.5 * (0.5 + p1_0);
        assert!((rep_p.predictions[0].probabilities.as_ref().unwrap()[0] - exp_p0).abs() < 1e-12);
        assert_eq!(
            rep_p.predictions[0].predicted_label.as_deref(),
            Some("tumor_a")
        );

        // Under mean_logits: mean logits = [3, 1], softmax([3/2, 1/2]) = softmax([1.5, 0.5]) = [e/(e+1), 1/(e+1)]
        let cfg_mean_logit = parse_config(
            br#"{
                "format": "tsv",
                "ensembleModels": [
                    [{"type": "linear", "weight": "m0.w"}],
                    [{"type": "linear", "weight": "m1.w"}]
                ],
                "ensembleAggregation": "mean_logits",
                "outputActivation": "softmax",
                "temperature": 2.0
            }"#,
        )
        .unwrap();
        let mut out_l = Vec::new();
        let rep_l = infer(
            model.as_slice(),
            tsv.as_slice(),
            &mut out_l,
            &cfg_mean_logit,
            &Limits::default(),
        )
        .unwrap();
        let e1 = 1.0_f64.exp();
        let exp_l0 = e1 / (e1 + 1.0);
        assert!((rep_l.predictions[0].probabilities.as_ref().unwrap()[0] - exp_l0).abs() < 1e-12);

        // Mutually exclusive layers + ensembleModels rejected with exit 3
        let both_err = parse_config(
            br#"{
                "layers": [{"type": "linear", "weight": "m0.w"}],
                "ensembleModels": [[{"type": "linear", "weight": "m0.w"}]]
            }"#,
        )
        .unwrap_err();
        assert_eq!(both_err.exit_code(), 3);

        // Non-positive temperature rejected with exit 3
        let temp_err = parse_config(
            br#"{"layers": [{"type": "linear", "weight": "m0.w"}], "temperature": 0.0}"#,
        )
        .unwrap_err();
        assert_eq!(temp_err.exit_code(), 3);
    }

    #[test]
    fn errors_never_echo_phi_from_features_header_or_safetensors_header() {
        let sentinel = "PATIENT_MRN_9948210";
        let cfg =
            parse_config(br#"{"format":"tsv","layers":[{"type":"linear","weight":"w"}]}"#).unwrap();
        let valid_model = build_safetensors_f64(&[("w", &[1, 1], &[1.0])]);

        // Duplicate TSV header column must not echo column text.
        let dup_tsv = format!("sample_id\t{sentinel}\t{sentinel}\ns0\t1.0\t2.0\n");
        let mut out = Vec::new();
        let err = infer(
            valid_model.as_slice(),
            dup_tsv.as_bytes(),
            &mut out,
            &cfg,
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "duplicate_feature_column");
        assert!(out.is_empty());
        assert!(!err.to_string().contains(sentinel), "{err}");
        assert!(err.to_string().contains("column 3"), "{err}");

        // Helper to pack raw safetensors JSON header + empty payload.
        let pack_st = |header: &str, payload: &[u8]| -> Vec<u8> {
            let mut bytes = Vec::with_capacity(8 + header.len() + payload.len());
            bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
            bytes.extend_from_slice(header.as_bytes());
            bytes.extend_from_slice(payload);
            bytes
        };

        let cases = [
            // Non-object descriptor with PHI tensor key
            pack_st(&format!("{{\"{sentinel}\":123}}"), &[]),
            // Unsupported dtype containing PHI
            pack_st(
                &format!(
                    "{{\"{sentinel}\":{{\"dtype\":\"{sentinel}\",\"shape\":[1],\"data_offsets\":[0,4]}}}}"
                ),
                &[0u8; 4],
            ),
            // Unexpected key inside descriptor containing PHI
            pack_st(
                &format!(
                    "{{\"{sentinel}\":{{\"dtype\":\"F32\",\"shape\":[1],\"data_offsets\":[0,4],\"{sentinel}\":1}}}}"
                ),
                &[0u8; 4],
            ),
            // Duplicate JSON object key containing PHI
            pack_st(
                &format!(
                    "{{\"{sentinel}\":{{}},\"{sentinel}\":{{}}}}"
                ),
                &[],
            ),
        ];

        for bad_model in &cases {
            let mut out_buf = Vec::new();
            let err = infer(
                bad_model.as_slice(),
                &b"sample_id\tf0\ns0\t1.0\n"[..],
                &mut out_buf,
                &cfg,
                &Limits::default(),
            )
            .unwrap_err();
            assert_eq!(err.exit_code(), 2);
            assert!(out_buf.is_empty());
            assert!(
                !err.to_string().contains(sentinel),
                "leaked sentinel in error: {err}"
            );
        }
    }

    #[test]
    fn parallel_threads_and_f32_compact_weights_match_single_thread_bit_for_bit() {
        // 1. Verify compact F32 linear weights produce bit-identical predictions to F64-promoted weights.
        let w1_f32: Vec<f32> = (0..64)
            .map(|i| ((i as f32) * 0.137 - 4.25).sin() * 0.5)
            .collect();
        let b1_f32: Vec<f32> = (0..8).map(|i| (i as f32) * 0.05 - 0.15).collect();
        let bn_m_f32: Vec<f32> = (0..8).map(|i| (i as f32) * 0.02).collect();
        let bn_v_f32: Vec<f32> = (0..8).map(|i| 0.5 + (i as f32) * 0.1).collect();
        let w2_f32: Vec<f32> = (0..24)
            .map(|i| ((i as f32) * 0.271 - 2.0).cos() * 0.4)
            .collect();
        let b2_f32: Vec<f32> = vec![0.1, -0.2, 0.05];

        let model_f32 = build_safetensors_f32(&[
            ("fc1.weight", &[8, 8], &w1_f32),
            ("fc1.bias", &[8], &b1_f32),
            ("bn1.mean", &[8], &bn_m_f32),
            ("bn1.var", &[8], &bn_v_f32),
            ("fc2.weight", &[3, 8], &w2_f32),
            ("fc2.bias", &[3], &b2_f32),
        ]);
        let w1_f64: Vec<f64> = w1_f32.iter().map(|&v| f64::from(v)).collect();
        let b1_f64: Vec<f64> = b1_f32.iter().map(|&v| f64::from(v)).collect();
        let bn_m_f64: Vec<f64> = bn_m_f32.iter().map(|&v| f64::from(v)).collect();
        let bn_v_f64: Vec<f64> = bn_v_f32.iter().map(|&v| f64::from(v)).collect();
        let w2_f64: Vec<f64> = w2_f32.iter().map(|&v| f64::from(v)).collect();
        let b2_f64: Vec<f64> = b2_f32.iter().map(|&v| f64::from(v)).collect();
        let model_f64 = build_safetensors_f64(&[
            ("fc1.weight", &[8, 8], &w1_f64),
            ("fc1.bias", &[8], &b1_f64),
            ("bn1.mean", &[8], &bn_m_f64),
            ("bn1.var", &[8], &bn_v_f64),
            ("fc2.weight", &[3, 8], &w2_f64),
            ("fc2.bias", &[3], &b2_f64),
        ]);

        let cfg = parse_config(
            br#"{
                "format": "tsv",
                "layers": [
                    {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
                    {"type": "batch_norm", "runningMean": "bn1.mean", "runningVar": "bn1.var", "eps": 1e-5},
                    {"type": "activation", "fn": "gelu"},
                    {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"}
                ],
                "outputActivation": "softmax",
                "classLabels": ["c0", "c1", "c2"]
            }"#,
        )
        .unwrap();

        let mut tsv = String::from("sample_id\tf0\tf1\tf2\tf3\tf4\tf5\tf6\tf7\n");
        for s in 0..600usize {
            tsv.push_str(&format!("s{s}"));
            for f in 0..8usize {
                let val = ((s * 7 + f * 13) % 97) as f64 / 31.0 - 1.5;
                tsv.push_str(&format!("\t{val:.6}"));
            }
            tsv.push('\n');
        }

        let mut out_1t = Vec::new();
        let rep_1t = infer_with_threads(
            model_f32.as_slice(),
            tsv.as_bytes(),
            &mut out_1t,
            &cfg,
            &Limits::default(),
            1,
        )
        .unwrap();
        let mut out_f64 = Vec::new();
        let rep_f64 = infer_with_threads(
            model_f64.as_slice(),
            tsv.as_bytes(),
            &mut out_f64,
            &cfg,
            &Limits::default(),
            1,
        )
        .unwrap();
        assert_eq!(rep_1t.predictions, rep_f64.predictions);

        for threads in [2usize, 4usize] {
            let mut out_mt = Vec::new();
            let rep_mt = infer_with_threads(
                model_f32.as_slice(),
                tsv.as_bytes(),
                &mut out_mt,
                &cfg,
                &Limits::default(),
                threads,
            )
            .unwrap();
            assert_eq!(out_1t, out_mt, "threads={threads} diverged from 1T");
            assert_eq!(rep_1t, rep_mt);
        }

        // 2. Verify multi-submodel ensemble parity across 1T vs 4T on bed_values.
        let ens_model = build_safetensors_f32(&[
            ("m0.w", &[2, 3], &[0.5, -0.3, 0.8, -0.2, 0.7, 0.1]),
            ("m1.w", &[2, 3], &[0.2, 0.6, -0.4, 0.9, -0.5, 0.3]),
            ("m2.w", &[2, 3], &[-0.1, 0.4, 0.7, 0.3, 0.2, -0.6]),
            ("m3.w", &[2, 3], &[0.8, -0.1, 0.2, -0.4, 0.5, 0.9]),
        ]);
        let ens_cfg = parse_config(
            br#"{
                "format": "bed_values",
                "featureNames": ["p0", "p1", "p2"],
                "ensembleModels": [
                    [{"type": "linear", "weight": "m0.w"}],
                    [{"type": "linear", "weight": "m1.w"}],
                    [{"type": "linear", "weight": "m2.w"}],
                    [{"type": "linear", "weight": "m3.w"}]
                ],
                "ensembleAggregation": "mean_probabilities",
                "outputActivation": "softmax",
                "temperature": 1.5
            }"#,
        )
        .unwrap();
        let bed = b"chr1\t0\t10\tp0\t0.25\nchr1\t20\t30\tp1\t0.75\nchr1\t40\t50\tp2\t0.50\n";
        let mut ens_1t = Vec::new();
        let mut ens_4t = Vec::new();
        infer_with_threads(
            ens_model.as_slice(),
            bed.as_slice(),
            &mut ens_1t,
            &ens_cfg,
            &Limits::default(),
            1,
        )
        .unwrap();
        infer_with_threads(
            ens_model.as_slice(),
            bed.as_slice(),
            &mut ens_4t,
            &ens_cfg,
            &Limits::default(),
            4,
        )
        .unwrap();
        assert_eq!(ens_1t, ens_4t);

        // 3. Verify deterministic earliest-record error reporting across threads.
        let overflow_model = build_safetensors_f64(&[("w", &[1, 1], &[1e308])]);
        let overflow_cfg = parse_config(
            br#"{"format":"tsv","layers":[{"type":"linear","weight":"w"}],"outputActivation":"none"}"#,
        )
        .unwrap();
        let mut bad_tsv = String::from("sample_id\tx\n");
        for i in 0..300usize {
            let v = if i == 3 || i == 250 { "1e10" } else { "1.0" };
            bad_tsv.push_str(&format!("s{i}\t{v}\n"));
        }
        let mut scratch_out = Vec::new();
        let err_1t = infer_with_threads(
            overflow_model.as_slice(),
            bad_tsv.as_bytes(),
            &mut scratch_out,
            &overflow_cfg,
            &Limits::default(),
            1,
        )
        .unwrap_err();
        let err_4t = infer_with_threads(
            overflow_model.as_slice(),
            bad_tsv.as_bytes(),
            &mut scratch_out,
            &overflow_cfg,
            &Limits::default(),
            4,
        )
        .unwrap_err();
        assert_eq!(err_1t.record(), Some(3));
        assert_eq!(err_4t.record(), Some(3));
        assert_eq!(err_1t.to_string(), err_4t.to_string());
    }

    #[test]
    fn output_activation_none_rejects_non_finite_logits() {
        let err = apply_output_activation(&[0.5, f64::INFINITY], OutputActivation::None, 1.0, 7)
            .unwrap_err();
        assert_eq!(err.kind_name(), "non_finite_output");
        assert_eq!(err.record(), Some(7));

        let err_nan =
            apply_output_activation(&[f64::NAN], OutputActivation::None, 1.0, 9).unwrap_err();
        assert_eq!(err_nan.kind_name(), "non_finite_output");
        assert_eq!(err_nan.record(), Some(9));
    }
}
