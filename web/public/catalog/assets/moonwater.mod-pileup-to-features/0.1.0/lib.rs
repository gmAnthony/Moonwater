//! Moonwater Microtool: `moonwater.mod-pileup-to-features`
//! Version: `0.1.0`
//! Contract: `specs/tools/mod-pileup-to-features-v1.md` (Numerical profile: Exact; `u64` count sums + `u128` 6-decimal round-half-to-even)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` only (`0` external crates)
//! Data-flow: `O(targets)-bounded-state`; inputs `manifest` (materialize-index), `pileup` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! Scientific honesty notice: `moonwater.mod-pileup-to-features` is a Tier A
//! deterministic bedMethyl-to-probe feature projection microtool
//! (`scientificValidation: "not-provided"`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::io::{self, Read};

use moonwater_bedio::normalize_chrom;

const MAGIC_LEN: usize = 6;
const READ_CHUNK_BYTES: usize = 256 * 1024;
const MAX_JSON_DEPTH: usize = 32;

/// Aggregation strategy across bedMethyl sites overlapping a manifest probe interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Aggregation {
    /// Exact coverage-weighted beta: `sum(n_mod) / sum(n_valid)` (associative across `mod-pileup-merge` batches).
    #[default]
    WeightedBeta,
    /// Thresholded binary call: `1.000000` if `weighted_beta >= binaryThreshold` else `0.000000`.
    BinaryCall,
}

impl Aggregation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WeightedBeta => "weighted_beta",
            Self::BinaryCall => "binary_call",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "weighted_beta" => Ok(Self::WeightedBeta),
            "binary_call" => Ok(Self::BinaryCall),
            other => Err(Error::InvalidConfig(format!(
                "invalid `aggregation` value `{other}`; expected `weighted_beta` or `binary_call`"
            ))),
        }
    }
}

/// Handling of manifest probes whose total valid coverage is `< minValidCoverage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MissingPolicy {
    /// Emit `missingValue` (default `"NA"`) with `observed = 0`.
    #[default]
    MaskAndEmitNa,
    /// Emit `imputeValue` formatted to 6 decimals with `observed = 0`.
    ImputeConstant,
    /// Fail closed with exit code `2` (`missing_features`) when any probe is unobserved.
    Reject,
}

impl MissingPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MaskAndEmitNa => "mask_and_emit_na",
            Self::ImputeConstant => "impute_constant",
            Self::Reject => "reject",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "mask_and_emit_na" => Ok(Self::MaskAndEmitNa),
            "impute_constant" => Ok(Self::ImputeConstant),
            "reject" => Ok(Self::Reject),
            other => Err(Error::InvalidConfig(format!(
                "invalid `missingPolicy` value `{other}`; expected `mask_and_emit_na`, `impute_constant`, or `reject`"
            ))),
        }
    }
}

/// Output serialization format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputFormat {
    /// 5-column TSV: `feature_id\tvalue\tobserved\tvalid_cov\tmod_count` (directly consumed by `moonwater.linear-infer`).
    #[default]
    Tsv,
    /// 2-line wide TSV (`sample_id\t<f1>\t...`) compatible with `moonwater.mlp-infer` (`tsv` format) and `linear-infer` (`wide_tsv`).
    MlpTsv,
    /// Canonical JSON projection report with `observedCount`, `observedFraction`, `belowMinObserved`, and ordered `features[]`.
    Json,
}

impl OutputFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tsv => "tsv",
            Self::MlpTsv => "mlp_tsv",
            Self::Json => "json",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "tsv" => Ok(Self::Tsv),
            "mlp_tsv" => Ok(Self::MlpTsv),
            "json" => Ok(Self::Json),
            other => Err(Error::InvalidConfig(format!(
                "invalid `outputFormat` value `{other}`; expected `tsv`, `mlp_tsv`, or `json`"
            ))),
        }
    }
}

/// Policy when `minObservedFraction` is configured and observed fraction falls below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BelowMinObservedPolicy {
    /// Exit `0` and record `belowMinObserved: true` in JSON metadata.
    #[default]
    Warn,
    /// Fail closed with exit code `2` (`below_min_observed`).
    Reject,
}

impl BelowMinObservedPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Reject => "reject",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "warn" => Ok(Self::Warn),
            "reject" => Ok(Self::Reject),
            other => Err(Error::InvalidConfig(format!(
                "invalid `belowMinObservedPolicy` value `{other}`; expected `warn` or `reject`"
            ))),
        }
    }
}

/// Guardrail policy for UCSC (`chr1`) vs. Ensembl (`1`) contig-naming mismatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    #[default]
    Reject,
    Ignore,
}

impl ChromMismatchPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Ignore => "ignore",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "reject" => Ok(Self::Reject),
            "ignore" => Ok(Self::Ignore),
            other => Err(Error::InvalidConfig(format!(
                "invalid `chromMismatchPolicy` value `{other}`; expected `reject` or `ignore`"
            ))),
        }
    }
}

/// Scientific configuration (`schema.moonwater.mod-pileup-to-features.v1`).
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub min_valid_coverage: u64,
    pub aggregation: Aggregation,
    pub binary_threshold: f64,
    pub missing_policy: MissingPolicy,
    pub missing_value: String,
    pub impute_value: f64,
    pub output_format: OutputFormat,
    pub sample_id: String,
    pub min_observed_fraction: Option<f64>,
    pub below_min_observed_policy: BelowMinObservedPolicy,
    pub chrom_mismatch_policy: ChromMismatchPolicy,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_valid_coverage: 1,
            aggregation: Aggregation::WeightedBeta,
            binary_threshold: 0.5,
            missing_policy: MissingPolicy::MaskAndEmitNa,
            missing_value: "NA".to_string(),
            impute_value: 0.0,
            output_format: OutputFormat::Tsv,
            sample_id: "sample_1".to_string(),
            min_observed_fraction: None,
            below_min_observed_policy: BelowMinObservedPolicy::Warn,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        if self.min_valid_coverage == 0 {
            return Err(Error::InvalidConfig(
                "`minValidCoverage` must be >= 1".to_string(),
            ));
        }
        if !self.binary_threshold.is_finite() || !(0.0..=1.0).contains(&self.binary_threshold) {
            return Err(Error::InvalidConfig(
                "`binaryThreshold` must be finite in [0.0, 1.0]".to_string(),
            ));
        }
        if self.missing_value.is_empty()
            || self.missing_value.contains('\t')
            || self.missing_value.contains('\n')
            || self.missing_value.contains('\r')
        {
            return Err(Error::InvalidConfig(
                "`missingValue` must be non-empty and contain no tabs or newlines".to_string(),
            ));
        }
        if !self.impute_value.is_finite() {
            return Err(Error::InvalidConfig(
                "`imputeValue` must be finite".to_string(),
            ));
        }
        if self.sample_id.is_empty()
            || self.sample_id.contains('\t')
            || self.sample_id.contains('\n')
            || self.sample_id.contains('\r')
        {
            return Err(Error::InvalidConfig(
                "`sampleId` must be non-empty and contain no tabs or newlines".to_string(),
            ));
        }
        if let Some(frac) = self.min_observed_fraction {
            if !frac.is_finite() || !(0.0..=1.0).contains(&frac) {
                return Err(Error::InvalidConfig(
                    "`minObservedFraction` must be finite in [0.0, 1.0]".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// Execution limits (non-scientific guardrails; never silently alter valid outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_manifest_features: usize,
    pub max_pileup_records: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: 4 * 1024 * 1024,
            max_manifest_features: 5_000_000,
            max_pileup_records: 100_000_000,
        }
    }
}

impl Limits {
    pub const fn new(
        max_line_bytes: usize,
        max_manifest_features: usize,
        max_pileup_records: usize,
    ) -> Self {
        Self {
            max_line_bytes,
            max_manifest_features,
            max_pileup_records,
        }
    }
}

/// Structured, PHI-safe error type (never echoes raw feature IDs or coordinates from patient data).
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    CompressedInput {
        port: &'static str,
        format: &'static str,
    },
    EmptyManifest,
    MissingFeatureId {
        line: usize,
    },
    DuplicateFeatureId {
        line: usize,
    },
    InvalidManifest {
        line: usize,
        detail: String,
    },
    InvalidPileup {
        line: usize,
        detail: String,
    },
    ChromNamingMismatch,
    MissingFeatures {
        missing_count: usize,
        total_features: usize,
    },
    BelowMinObserved {
        observed: usize,
        total_features: usize,
    },
    LimitExceeded {
        detail: String,
    },
    Io(io::Error),
}

impl Error {
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::CompressedInput { .. } => "compressed_input",
            Self::EmptyManifest => "empty_manifest",
            Self::MissingFeatureId { .. } => "missing_feature_id",
            Self::DuplicateFeatureId { .. } => "duplicate_feature_id",
            Self::InvalidManifest { .. } => "invalid_manifest",
            Self::InvalidPileup { .. } => "invalid_pileup",
            Self::ChromNamingMismatch => "chrom_naming_mismatch",
            Self::MissingFeatures { .. } => "missing_features",
            Self::BelowMinObserved { .. } => "below_min_observed",
            Self::LimitExceeded { .. } => "limit_exceeded",
            Self::Io(_) => "io_error",
        }
    }

    pub const fn is_config(&self) -> bool {
        matches!(self, Self::InvalidConfig(_))
    }

    pub const fn is_limit(&self) -> bool {
        matches!(self, Self::LimitExceeded { .. } | Self::Io(_))
    }

    pub const fn line(&self) -> Option<u64> {
        match self {
            Self::MissingFeatureId { line }
            | Self::DuplicateFeatureId { line }
            | Self::InvalidManifest { line, .. }
            | Self::InvalidPileup { line, .. } => Some(*line as u64),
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
                "compressed {format} stream rejected on port `{port}`; decompress explicitly before projection"
            ),
            Self::EmptyManifest => write!(f, "manifest port contains zero probe features"),
            Self::MissingFeatureId { line } => {
                write!(f, "manifest line {line} is missing required column 4 (`feature_id`)")
            }
            Self::DuplicateFeatureId { line } => {
                write!(f, "manifest line {line} contains a duplicate `feature_id`")
            }
            Self::InvalidManifest { line, detail } => {
                write!(f, "invalid BED4+ manifest record at line {line}: {detail}")
            }
            Self::InvalidPileup { line, detail } => {
                write!(f, "invalid bedMethyl pileup record at line {line}: {detail}")
            }
            Self::ChromNamingMismatch => write!(
                f,
                "manifest and pileup share 0 exact chromosomes but match after UCSC/Ensembl chr normalization (`chrom_naming_mismatch`)"
            ),
            Self::MissingFeatures {
                missing_count,
                total_features,
            } => write!(
                f,
                "{missing_count} of {total_features} manifest features have valid coverage below `minValidCoverage` (`missingPolicy = reject`)"
            ),
            Self::BelowMinObserved {
                observed,
                total_features,
            } => write!(
                f,
                "observed feature fraction ({observed}/{total_features}) is below `minObservedFraction`"
            ),
            Self::LimitExceeded { detail } => write!(f, "execution limit exceeded: {detail}"),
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

/// One projected feature row in exact manifest order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedFeature {
    pub feature_id: String,
    pub value_str: String,
    pub observed: bool,
    pub valid_cov: u64,
    pub mod_count: u64,
}

/// Complete deterministic projection result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectionResult {
    pub sample_id: String,
    pub total_features: usize,
    pub observed_count: usize,
    pub observed_fraction: String,
    pub below_min_observed: bool,
    pub features: Vec<ProjectedFeature>,
}

impl ProjectionResult {
    /// Serialize output in the configured format (`tsv`, `mlp_tsv`, or `json`).
    pub fn to_output_bytes(&self, config: &Config) -> Vec<u8> {
        match config.output_format {
            OutputFormat::Tsv => {
                let mut out = String::from("feature_id\tvalue\tobserved\tvalid_cov\tmod_count\n");
                for feat in &self.features {
                    let obs = if feat.observed { 1 } else { 0 };
                    let _ = writeln!(
                        out,
                        "{}\t{}\t{}\t{}\t{}",
                        feat.feature_id, feat.value_str, obs, feat.valid_cov, feat.mod_count
                    );
                }
                out.into_bytes()
            }
            OutputFormat::MlpTsv => {
                let mut out = String::from("sample_id");
                for feat in &self.features {
                    out.push('\t');
                    out.push_str(&feat.feature_id);
                }
                out.push('\n');
                out.push_str(&self.sample_id);
                for feat in &self.features {
                    out.push('\t');
                    out.push_str(&feat.value_str);
                }
                out.push('\n');
                out.into_bytes()
            }
            OutputFormat::Json => {
                let mut out = String::from("{");
                let _ = write!(
                    out,
                    "\"belowMinObserved\":{},\"features\":[",
                    self.below_min_observed
                );
                for (idx, feat) in self.features.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    out.push('{');
                    out.push_str("\"featureId\":");
                    write_json_str(&mut out, &feat.feature_id);
                    let _ = write!(
                        out,
                        ",\"modCount\":{},\"observed\":{},\"validCov\":{},\"value\":",
                        feat.mod_count, feat.observed, feat.valid_cov
                    );
                    if feat.observed || config.missing_policy == MissingPolicy::ImputeConstant {
                        out.push_str(&feat.value_str);
                    } else {
                        out.push_str("null");
                    }
                    out.push('}');
                }
                out.push_str("],\"observedCount\":");
                let _ = write!(out, "{}", self.observed_count);
                out.push_str(",\"observedFraction\":");
                out.push_str(&self.observed_fraction);
                out.push_str(",\"sampleId\":");
                write_json_str(&mut out, &self.sample_id);
                out.push_str(",\"scientificValidation\":\"not-provided\",\"totalFeatures\":");
                let _ = writeln!(out, "{}}}", self.total_features);
                out.into_bytes()
            }
        }
    }
}

/// Exact `u128` 6-decimal round-half-to-even formatting for `num / den`.
pub fn format_ratio_6dp(num: u64, den: u64) -> String {
    if den == 0 {
        return "0.000000".to_string();
    }
    let scale: u128 = 1_000_000;
    let scaled_num = u128::from(num) * scale;
    let d = u128::from(den);
    let q = scaled_num / d;
    let r = scaled_num % d;
    let twice_r = r * 2;
    let rounded = if twice_r > d || (twice_r == d && (q & 1) == 1) {
        q + 1
    } else {
        q
    };
    let int_part = rounded / scale;
    let frac_part = rounded % scale;
    format!("{int_part}.{frac_part:06}")
}

/// Format a finite `f64` to 6 decimal places using round-half-to-even, normalizing `-0.000000`.
pub fn format_f64_6dp(val: f64) -> String {
    let scaled = val * 1_000_000.0;
    let rounded = scaled.round_ties_even();
    let v = rounded / 1_000_000.0;
    let normalized = if v == 0.0 { 0.0 } else { v };
    format!("{normalized:.6}")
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

#[derive(Debug, Clone)]
struct ProbeInterval {
    start: u64,
    end: u64,
    probe_idx: usize,
    max_end_prefix: u64,
}

#[derive(Debug, Clone)]
struct ProbeAccum {
    feature_id: String,
    valid_cov: u64,
    mod_count: u64,
}

/// Stateful streaming projector (`moonwater-stream-v1`, port order `["manifest", "pileup"]`).
pub struct ModPileupToFeaturesStream {
    config: Config,
    limits: Limits,
    manifest_buf: Vec<u8>,
    manifest_done: bool,
    pileup_buf: Vec<u8>,
    pileup_magic: Vec<u8>,
    pileup_magic_checked: bool,
    pileup_line_no: usize,
    pileup_records: usize,
    pileup_done: bool,
    probes: Vec<ProbeAccum>,
    manifest_chroms: BTreeSet<String>,
    pileup_chroms: BTreeSet<String>,
    by_chrom: HashMap<String, Vec<ProbeInterval>>,
    any_exact_chrom_hit: bool,
}

impl ModPileupToFeaturesStream {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            config,
            limits,
            manifest_buf: Vec::new(),
            manifest_done: false,
            pileup_buf: Vec::new(),
            pileup_magic: Vec::new(),
            pileup_magic_checked: false,
            pileup_line_no: 0,
            pileup_records: 0,
            pileup_done: false,
            probes: Vec::new(),
            manifest_chroms: BTreeSet::new(),
            pileup_chroms: BTreeSet::new(),
            by_chrom: HashMap::new(),
            any_exact_chrom_hit: false,
        })
    }

    pub fn push_manifest(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.manifest_done {
            return Err(Error::InvalidConfig(
                "received bytes on `manifest` after port ended".to_string(),
            ));
        }
        let max_manifest_bytes = self
            .limits
            .max_manifest_features
            .saturating_mul(256)
            .max(16 * 1024 * 1024);
        if self.manifest_buf.len().saturating_add(chunk.len()) > max_manifest_bytes {
            return Err(Error::LimitExceeded {
                detail: format!("manifest exceeds {max_manifest_bytes} bytes"),
            });
        }
        self.manifest_buf.extend_from_slice(chunk);
        if self.manifest_buf.len() >= MAGIC_LEN {
            if let Some(fmt) = detect_compressed_magic(&self.manifest_buf) {
                return Err(Error::CompressedInput {
                    port: "manifest",
                    format: fmt,
                });
            }
        }
        Ok(())
    }

    pub fn end_manifest(&mut self) -> Result<(), Error> {
        if self.manifest_done {
            return Ok(());
        }
        if let Some(fmt) = detect_compressed_magic(&self.manifest_buf) {
            return Err(Error::CompressedInput {
                port: "manifest",
                format: fmt,
            });
        }
        let raw = std::mem::take(&mut self.manifest_buf);
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut by_chrom_tmp: HashMap<String, Vec<ProbeInterval>> = HashMap::new();

        for (idx0, raw_line) in raw.split(|&b| b == b'\n').enumerate() {
            let line = idx0 + 1;
            let stripped = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if stripped.len() > self.limits.max_line_bytes {
                return Err(Error::LimitExceeded {
                    detail: format!("manifest line {line} exceeds max_line_bytes"),
                });
            }
            if stripped.is_empty() {
                continue;
            }
            if stripped.starts_with(b"#")
                || stripped.starts_with(b"track ")
                || stripped.starts_with(b"track\t")
                || stripped.starts_with(b"browser ")
                || stripped.starts_with(b"browser\t")
            {
                continue;
            }
            let text = std::str::from_utf8(stripped).map_err(|_| Error::InvalidManifest {
                line,
                detail: "manifest line is not valid UTF-8".to_string(),
            })?;
            let mut cols = text.split('\t');
            let chrom = cols.next().unwrap_or("");
            let start_s = cols.next().ok_or_else(|| Error::InvalidManifest {
                line,
                detail: "expected at least 4 tab-separated columns (BED4+)".to_string(),
            })?;
            let end_s = cols.next().ok_or_else(|| Error::InvalidManifest {
                line,
                detail: "expected at least 4 tab-separated columns (BED4+)".to_string(),
            })?;
            let name = match cols.next() {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => return Err(Error::MissingFeatureId { line }),
            };
            if chrom.is_empty() || !chrom.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
                return Err(Error::InvalidManifest {
                    line,
                    detail: "invalid chromosome token".to_string(),
                });
            }
            let start: u64 = start_s.parse().map_err(|_| Error::InvalidManifest {
                line,
                detail: "invalid integer `start`".to_string(),
            })?;
            let end: u64 = end_s.parse().map_err(|_| Error::InvalidManifest {
                line,
                detail: "invalid integer `end`".to_string(),
            })?;
            if start >= end {
                return Err(Error::InvalidManifest {
                    line,
                    detail: "interval requires start < end".to_string(),
                });
            }
            if !seen_ids.insert(name.clone()) {
                return Err(Error::DuplicateFeatureId { line });
            }
            if self.probes.len() >= self.limits.max_manifest_features {
                return Err(Error::LimitExceeded {
                    detail: format!(
                        "manifest feature count exceeds limit ({})",
                        self.limits.max_manifest_features
                    ),
                });
            }
            let probe_idx = self.probes.len();
            self.probes.push(ProbeAccum {
                feature_id: name,
                valid_cov: 0,
                mod_count: 0,
            });
            self.manifest_chroms.insert(chrom.to_string());
            by_chrom_tmp
                .entry(chrom.to_string())
                .or_default()
                .push(ProbeInterval {
                    start,
                    end,
                    probe_idx,
                    max_end_prefix: 0,
                });
        }

        if self.probes.is_empty() {
            return Err(Error::EmptyManifest);
        }

        for intervals in by_chrom_tmp.values_mut() {
            intervals.sort_by_key(|iv| (iv.start, iv.end, iv.probe_idx));
            let mut running_max = 0u64;
            for iv in intervals.iter_mut() {
                if iv.end > running_max {
                    running_max = iv.end;
                }
                iv.max_end_prefix = running_max;
            }
        }
        self.by_chrom = by_chrom_tmp;
        self.manifest_done = true;
        Ok(())
    }

    pub fn push_pileup(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if !self.manifest_done {
            return Err(Error::InvalidConfig(
                "port `manifest` must be ended before pushing `pileup`".to_string(),
            ));
        }
        if self.pileup_done {
            return Err(Error::InvalidConfig(
                "received bytes on `pileup` after port ended".to_string(),
            ));
        }
        if chunk.is_empty() {
            return Ok(());
        }
        if !self.pileup_magic_checked {
            let need = MAGIC_LEN.saturating_sub(self.pileup_magic.len());
            let take = need.min(chunk.len());
            self.pileup_magic.extend_from_slice(&chunk[..take]);
            if self.pileup_magic.len() >= MAGIC_LEN {
                self.pileup_magic_checked = true;
                if let Some(fmt) = detect_compressed_magic(&self.pileup_magic) {
                    return Err(Error::CompressedInput {
                        port: "pileup",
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
                if self.pileup_buf.len().saturating_add(part.len()) > self.limits.max_line_bytes {
                    return Err(Error::LimitExceeded {
                        detail: format!(
                            "pileup line exceeds max_line_bytes ({})",
                            self.limits.max_line_bytes
                        ),
                    });
                }
                if self.pileup_buf.is_empty() {
                    self.process_pileup_line(part)?;
                } else {
                    self.pileup_buf.extend_from_slice(part);
                    let line = std::mem::take(&mut self.pileup_buf);
                    self.process_pileup_line(&line)?;
                }
                start = end + 1;
            } else {
                let rem = &chunk[start..];
                if self.pileup_buf.len().saturating_add(rem.len()) > self.limits.max_line_bytes {
                    return Err(Error::LimitExceeded {
                        detail: format!(
                            "pileup line exceeds max_line_bytes ({})",
                            self.limits.max_line_bytes
                        ),
                    });
                }
                self.pileup_buf.extend_from_slice(rem);
                break;
            }
        }
        Ok(())
    }

    pub fn end_pileup(&mut self) -> Result<(), Error> {
        if !self.manifest_done {
            return Err(Error::InvalidConfig(
                "port `manifest` must be ended before ending `pileup`".to_string(),
            ));
        }
        if self.pileup_done {
            return Ok(());
        }
        if !self.pileup_magic_checked {
            self.pileup_magic_checked = true;
            if let Some(fmt) = detect_compressed_magic(&self.pileup_magic) {
                return Err(Error::CompressedInput {
                    port: "pileup",
                    format: fmt,
                });
            }
        }
        if !self.pileup_buf.is_empty() {
            let line = std::mem::take(&mut self.pileup_buf);
            self.process_pileup_line(&line)?;
        }
        self.pileup_done = true;
        Ok(())
    }

    fn process_pileup_line(&mut self, raw: &[u8]) -> Result<(), Error> {
        let stripped = raw.strip_suffix(b"\r").unwrap_or(raw);
        self.pileup_line_no += 1;
        let line_no = self.pileup_line_no;
        if stripped.is_empty() {
            return Err(Error::InvalidPileup {
                line: line_no,
                detail: "unexpected empty line in bedMethyl pileup".to_string(),
            });
        }
        let text = std::str::from_utf8(stripped).map_err(|_| Error::InvalidPileup {
            line: line_no,
            detail: "pileup line is not valid UTF-8".to_string(),
        })?;
        let mut fields = text.split('\t');
        let chrom = fields.next().unwrap_or("");
        let start_s = fields.next().ok_or_else(|| Error::InvalidPileup {
            line: line_no,
            detail: "expected at least 8 tab-separated bedMethyl columns".to_string(),
        })?;
        let end_s = fields.next().ok_or_else(|| Error::InvalidPileup {
            line: line_no,
            detail: "expected at least 8 tab-separated bedMethyl columns".to_string(),
        })?;
        let _mod_frac_s = fields.next().ok_or_else(|| Error::InvalidPileup {
            line: line_no,
            detail: "expected at least 8 tab-separated bedMethyl columns".to_string(),
        })?;
        let valid_cov_s = fields.next().ok_or_else(|| Error::InvalidPileup {
            line: line_no,
            detail: "expected at least 8 tab-separated bedMethyl columns".to_string(),
        })?;
        let mod_count_s = fields.next().ok_or_else(|| Error::InvalidPileup {
            line: line_no,
            detail: "expected at least 8 tab-separated bedMethyl columns".to_string(),
        })?;
        let unmod_count_s = fields.next().ok_or_else(|| Error::InvalidPileup {
            line: line_no,
            detail: "expected at least 8 tab-separated bedMethyl columns".to_string(),
        })?;
        let strand = fields.next().ok_or_else(|| Error::InvalidPileup {
            line: line_no,
            detail: "expected at least 8 tab-separated bedMethyl columns".to_string(),
        })?;

        if chrom.is_empty() {
            return Err(Error::InvalidPileup {
                line: line_no,
                detail: "empty chromosome name".to_string(),
            });
        }
        let start: u64 = start_s.parse().map_err(|_| Error::InvalidPileup {
            line: line_no,
            detail: "invalid integer `start`".to_string(),
        })?;
        let end: u64 = end_s.parse().map_err(|_| Error::InvalidPileup {
            line: line_no,
            detail: "invalid integer `end`".to_string(),
        })?;
        if start >= end {
            return Err(Error::InvalidPileup {
                line: line_no,
                detail: "bedMethyl interval requires start < end".to_string(),
            });
        }
        let valid_cov: u64 = valid_cov_s.parse().map_err(|_| Error::InvalidPileup {
            line: line_no,
            detail: "invalid integer `n_valid` (column 5)".to_string(),
        })?;
        let mod_count: u64 = mod_count_s.parse().map_err(|_| Error::InvalidPileup {
            line: line_no,
            detail: "invalid integer `n_mod` (column 6)".to_string(),
        })?;
        let unmod_count: u64 = unmod_count_s.parse().map_err(|_| Error::InvalidPileup {
            line: line_no,
            detail: "invalid integer `n_unmod` (column 7)".to_string(),
        })?;
        if mod_count > valid_cov || unmod_count > valid_cov {
            return Err(Error::InvalidPileup {
                line: line_no,
                detail: "n_mod and n_unmod must not exceed n_valid".to_string(),
            });
        }
        if !matches!(strand, "+" | "-" | ".") {
            return Err(Error::InvalidPileup {
                line: line_no,
                detail: "column 8 strand must be `+`, `-`, or `.`".to_string(),
            });
        }

        self.pileup_records += 1;
        if self.pileup_records > self.limits.max_pileup_records {
            return Err(Error::LimitExceeded {
                detail: format!(
                    "pileup record count exceeds limit ({})",
                    self.limits.max_pileup_records
                ),
            });
        }

        if !self.pileup_chroms.contains(chrom) {
            self.pileup_chroms.insert(chrom.to_string());
        }

        if let Some(intervals) = self.by_chrom.get(chrom) {
            self.any_exact_chrom_hit = true;
            // First interval with iv.start >= end cannot overlap [start, end).
            let hi = intervals.partition_point(|iv| iv.start < end);
            let mut idx = hi;
            while idx > 0 {
                idx -= 1;
                let iv = &intervals[idx];
                if iv.max_end_prefix <= start {
                    break;
                }
                if iv.end > start {
                    let acc = &mut self.probes[iv.probe_idx];
                    acc.valid_cov = acc.valid_cov.checked_add(valid_cov).ok_or_else(|| {
                        Error::LimitExceeded {
                            detail: "valid coverage sum overflowed u64".to_string(),
                        }
                    })?;
                    acc.mod_count = acc.mod_count.checked_add(mod_count).ok_or_else(|| {
                        Error::LimitExceeded {
                            detail: "mod count sum overflowed u64".to_string(),
                        }
                    })?;
                }
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<ProjectionResult, Error> {
        if !self.manifest_done {
            self.end_manifest()?;
        }
        if !self.pileup_done {
            self.end_pileup()?;
        }

        // Guardrail against silent UCSC vs. Ensembl naming mismatch.
        if self.config.chrom_mismatch_policy == ChromMismatchPolicy::Reject
            && !self.any_exact_chrom_hit
            && !self.pileup_chroms.is_empty()
        {
            let norm_manifest: HashSet<String> = self
                .manifest_chroms
                .iter()
                .map(|c| normalize_chrom(c))
                .collect();
            let has_norm_match = self
                .pileup_chroms
                .iter()
                .any(|c| norm_manifest.contains(&normalize_chrom(c)));
            if has_norm_match {
                return Err(Error::ChromNamingMismatch);
            }
        }

        let total_features = self.probes.len();
        let mut observed_count = 0usize;
        let mut missing_count = 0usize;
        let mut features = Vec::with_capacity(total_features);

        for acc in self.probes {
            let observed = acc.valid_cov >= self.config.min_valid_coverage;
            let value_str = if observed {
                observed_count += 1;
                match self.config.aggregation {
                    Aggregation::WeightedBeta => format_ratio_6dp(acc.mod_count, acc.valid_cov),
                    Aggregation::BinaryCall => {
                        let beta = (acc.mod_count as f64) / (acc.valid_cov as f64);
                        if beta >= self.config.binary_threshold {
                            "1.000000".to_string()
                        } else {
                            "0.000000".to_string()
                        }
                    }
                }
            } else {
                missing_count += 1;
                match self.config.missing_policy {
                    MissingPolicy::MaskAndEmitNa => self.config.missing_value.clone(),
                    MissingPolicy::ImputeConstant => format_f64_6dp(self.config.impute_value),
                    MissingPolicy::Reject => String::new(),
                }
            };
            features.push(ProjectedFeature {
                feature_id: acc.feature_id,
                value_str,
                observed,
                valid_cov: acc.valid_cov,
                mod_count: acc.mod_count,
            });
        }

        if self.config.missing_policy == MissingPolicy::Reject && missing_count > 0 {
            return Err(Error::MissingFeatures {
                missing_count,
                total_features,
            });
        }

        let obs_frac_f64 = (observed_count as f64) / (total_features as f64);
        let below_min_observed = self
            .config
            .min_observed_fraction
            .is_some_and(|min_f| obs_frac_f64 < min_f);
        if below_min_observed
            && self.config.below_min_observed_policy == BelowMinObservedPolicy::Reject
        {
            return Err(Error::BelowMinObserved {
                observed: observed_count,
                total_features,
            });
        }

        Ok(ProjectionResult {
            sample_id: self.config.sample_id,
            total_features,
            observed_count,
            observed_fraction: format_ratio_6dp(observed_count as u64, total_features as u64),
            below_min_observed,
            features,
        })
    }
}

/// One-shot convenience projection over two readers (`manifest`, `pileup`).
pub fn project<R1: Read, R2: Read>(
    mut manifest: R1,
    mut pileup: R2,
    config: &Config,
    limits: &Limits,
) -> Result<ProjectionResult, Error> {
    let mut stream = ModPileupToFeaturesStream::new(config.clone(), *limits)?;
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    loop {
        let n = manifest.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push_manifest(&buf[..n])?;
    }
    stream.end_manifest()?;
    loop {
        let n = pileup.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push_pileup(&buf[..n])?;
    }
    stream.end_pileup()?;
    stream.finish()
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

// ============================================================================
// Minimal Strict Zero-Dependency JSON Config Parser
// ============================================================================

#[derive(Debug)]
#[allow(dead_code)]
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
            .ok_or_else(|| Error::InvalidConfig("unexpected end of JSON config".to_string()))?;
        match b {
            b'{' => self.parse_obj(depth + 1),
            b'[' => self.parse_arr(depth + 1),
            b'"' => self.parse_str().map(JsonVal::Str),
            b't' => self.expect_lit(b"true", JsonVal::Bool(true)),
            b'f' => self.expect_lit(b"false", JsonVal::Bool(false)),
            b'n' => self.expect_lit(b"null", JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_num(),
            _ => Err(Error::InvalidConfig(
                "unexpected token in JSON config".to_string(),
            )),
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
                return Err(Error::InvalidConfig("expected JSON object key".to_string()));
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
                return Err(Error::InvalidConfig(
                    "duplicate JSON key in config".to_string(),
                ));
            }
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(map));
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in JSON object".to_string(),
                    ))
                }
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
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `]` in JSON array".to_string(),
                    ))
                }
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
                                Error::InvalidConfig("invalid unicode scalar".to_string())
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

/// Parse strict JSON configuration for `moonwater.mod-pileup-to-features@0.1.0`.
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
            "minValidCoverage" => match val {
                JsonVal::Num(_, Some(u)) => cfg.min_valid_coverage = u,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`minValidCoverage` must be a positive integer".to_string(),
                    ))
                }
            },
            "aggregation" => match val {
                JsonVal::Str(s) => cfg.aggregation = Aggregation::parse(&s)?,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`aggregation` must be a string".to_string(),
                    ))
                }
            },
            "binaryThreshold" => match val {
                JsonVal::Num(f, _) => cfg.binary_threshold = f,
                JsonVal::Str(s) => {
                    cfg.binary_threshold = s.parse::<f64>().map_err(|_| {
                        Error::InvalidConfig(
                            "`binaryThreshold` must be a valid decimal number".to_string(),
                        )
                    })?;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`binaryThreshold` must be a number or decimal string".to_string(),
                    ))
                }
            },
            "missingPolicy" => match val {
                JsonVal::Str(s) => cfg.missing_policy = MissingPolicy::parse(&s)?,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`missingPolicy` must be a string".to_string(),
                    ))
                }
            },
            "missingValue" => match val {
                JsonVal::Str(s) => cfg.missing_value = s,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`missingValue` must be a string".to_string(),
                    ))
                }
            },
            "imputeValue" => match val {
                JsonVal::Num(f, _) => cfg.impute_value = f,
                JsonVal::Str(s) => {
                    cfg.impute_value = s.parse::<f64>().map_err(|_| {
                        Error::InvalidConfig(
                            "`imputeValue` must be a valid decimal number".to_string(),
                        )
                    })?;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`imputeValue` must be a number or decimal string".to_string(),
                    ))
                }
            },
            "outputFormat" => match val {
                JsonVal::Str(s) => cfg.output_format = OutputFormat::parse(&s)?,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`outputFormat` must be a string".to_string(),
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
            "belowMinObservedPolicy" => match val {
                JsonVal::Str(s) => {
                    cfg.below_min_observed_policy = BelowMinObservedPolicy::parse(&s)?
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`belowMinObservedPolicy` must be a string".to_string(),
                    ))
                }
            },
            "chromMismatchPolicy" => match val {
                JsonVal::Str(s) => cfg.chrom_mismatch_policy = ChromMismatchPolicy::parse(&s)?,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`chromMismatchPolicy` must be a string".to_string(),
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

    const SAMPLE_MANIFEST: &[u8] = b"\
chr1\t10\t12\tcg0001\n\
chr1\t14\t18\tcg0002\n\
chr1\t24\t26\tcg0003\n\
chr2\t5\t7\tcg0004\n\
chr2\t100\t102\tcg_uncovered\n";

    const SAMPLE_PILEUP: &[u8] = b"\
chr1\t10\t11\t1.000000\t2\t2\t0\t+\n\
chr1\t11\t12\t0.500000\t2\t1\t1\t-\n\
chr1\t14\t15\t0.000000\t1\t0\t1\t+\n\
chr1\t15\t16\t0.500000\t2\t1\t1\t-\n\
chr1\t16\t17\t0.500000\t2\t1\t1\t+\n\
chr1\t17\t18\t0.500000\t2\t1\t1\t+\n\
chr1\t24\t25\t0.000000\t1\t0\t1\t+\n\
chr1\t25\t26\t0.500000\t2\t1\t1\t-\n\
chr2\t5\t6\t1.000000\t1\t1\t0\t+\n\
chr2\t6\t7\t1.000000\t1\t1\t0\t-\n";

    #[test]
    fn weighted_beta_exact_and_chunk_invariant() {
        let cfg = Config::default();
        let limits = Limits::default();
        let res = project(SAMPLE_MANIFEST, SAMPLE_PILEUP, &cfg, &limits).unwrap();
        assert_eq!(res.total_features, 5);
        assert_eq!(res.observed_count, 4);
        assert_eq!(res.observed_fraction, "0.800000");
        assert_eq!(res.features[0].feature_id, "cg0001");
        assert_eq!(res.features[0].value_str, "0.750000"); // (2+1)/(2+2)
        assert_eq!(res.features[1].value_str, "0.428571"); // (0+1+1+1)/(1+2+2+2) = 3/7
        assert_eq!(res.features[2].value_str, "0.333333"); // 1/3
        assert_eq!(res.features[3].value_str, "1.000000"); // 2/2
        assert!(!res.features[4].observed);
        assert_eq!(res.features[4].value_str, "NA");

        let expected = res.to_output_bytes(&cfg);
        for chunk in [1usize, 7, 67, 4096] {
            let mut st = ModPileupToFeaturesStream::new(cfg.clone(), limits).unwrap();
            for c in SAMPLE_MANIFEST.chunks(chunk) {
                st.push_manifest(c).unwrap();
            }
            st.end_manifest().unwrap();
            for c in SAMPLE_PILEUP.chunks(chunk) {
                st.push_pileup(c).unwrap();
            }
            st.end_pileup().unwrap();
            let got = st.finish().unwrap().to_output_bytes(&cfg);
            assert_eq!(got, expected, "chunk={chunk}");
        }
    }

    #[test]
    fn binary_call_and_impute_and_mlp_tsv_and_json() {
        let cfg = parse_config(
            br#"{"minValidCoverage":3,"aggregation":"binary_call","binaryThreshold":0.5,"missingPolicy":"impute_constant","imputeValue":0.25,"outputFormat":"mlp_tsv","sampleId":"s_demo"}"#,
        )
        .unwrap();
        let res = project(SAMPLE_MANIFEST, SAMPLE_PILEUP, &cfg, &Limits::default()).unwrap();
        assert_eq!(res.observed_count, 3); // cg0001 (4), cg0002 (7), cg0003 (3); cg0004 has 2 < 3
        let out = String::from_utf8(res.to_output_bytes(&cfg)).unwrap();
        assert_eq!(
            out,
            "sample_id\tcg0001\tcg0002\tcg0003\tcg0004\tcg_uncovered\ns_demo\t1.000000\t0.000000\t0.000000\t0.250000\t0.250000\n"
        );

        let jcfg = parse_config(br#"{"outputFormat":"json","minObservedFraction":0.9}"#).unwrap();
        let jres = project(SAMPLE_MANIFEST, SAMPLE_PILEUP, &jcfg, &Limits::default()).unwrap();
        assert!(jres.below_min_observed);
        let jtxt = String::from_utf8(jres.to_output_bytes(&jcfg)).unwrap();
        assert!(jtxt.contains("\"belowMinObserved\":true"));
        assert!(jtxt.contains("\"scientificValidation\":\"not-provided\""));
    }

    #[test]
    fn fail_closed_errors() {
        // Duplicate feature ID
        let dup = b"chr1\t10\t12\tcg1\nchr1\t20\t22\tcg1\n";
        let err = project(
            &dup[..],
            SAMPLE_PILEUP,
            &Config::default(),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "duplicate_feature_id");

        // Missing feature ID (BED3)
        let bed3 = b"chr1\t10\t12\n";
        let err = project(
            &bed3[..],
            SAMPLE_PILEUP,
            &Config::default(),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "missing_feature_id");

        // UCSC vs Ensembl chrom naming mismatch
        let ens = b"1\t10\t12\tcg1\n";
        let err = project(
            &ens[..],
            SAMPLE_PILEUP,
            &Config::default(),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "chrom_naming_mismatch");

        // Missing policy reject
        let rcfg = parse_config(br#"{"missingPolicy":"reject"}"#).unwrap();
        let err = project(SAMPLE_MANIFEST, SAMPLE_PILEUP, &rcfg, &Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "missing_features");

        // Below min observed reject
        let bcfg =
            parse_config(br#"{"minObservedFraction":0.9,"belowMinObservedPolicy":"reject"}"#)
                .unwrap();
        let err = project(SAMPLE_MANIFEST, SAMPLE_PILEUP, &bcfg, &Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "below_min_observed");

        // Gzip magic rejected
        let gz = b"\x1f\x8b\x08\x00\x00\x00\x00\x00";
        let err = project(
            SAMPLE_MANIFEST,
            &gz[..],
            &Config::default(),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "compressed_input");
    }

    #[test]
    fn manifest_permutation_equivariance() {
        let rev_manifest = b"\
chr2\t100\t102\tcg_uncovered\n\
chr2\t5\t7\tcg0004\n\
chr1\t24\t26\tcg0003\n\
chr1\t14\t18\tcg0002\n\
chr1\t10\t12\tcg0001\n";
        let cfg = Config::default();
        let r1 = project(SAMPLE_MANIFEST, SAMPLE_PILEUP, &cfg, &Limits::default()).unwrap();
        let r2 = project(&rev_manifest[..], SAMPLE_PILEUP, &cfg, &Limits::default()).unwrap();
        let m1: BTreeMap<_, _> = r1.features.iter().map(|f| (&f.feature_id, f)).collect();
        let m2: BTreeMap<_, _> = r2.features.iter().map(|f| (&f.feature_id, f)).collect();
        assert_eq!(m1, m2);
    }
}
