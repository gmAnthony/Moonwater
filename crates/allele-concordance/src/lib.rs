//! Moonwater Microtool: `moonwater.allele-concordance`
//! Version: `1.0.0`
//! Contract: `specs/tools/allele-concordance-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: none (pure Rust `std` only, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `sampleA` (materialize-index), `sampleB` (stream-probe);
//! emission `summary-at-finish` (pipelineBreaker: `false`, volume: `fixed-summary`, compute: `light`).
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_allele_concordance::{compare_allele_counts_bytes, Config, Limits, Verdict};
//!
//! let sample_a = br#"{"sites":[
//!   {"chrom":"chr1","pos":100,"ref":"A","alt":"G","depth":100,"refCount":100,"altCount":0},
//!   {"chrom":"chr1","pos":200,"ref":"C","alt":"T","depth":100,"refCount":50,"altCount":50}
//! ]}"#;
//! let sample_b = br#"{"sites":[
//!   {"chrom":"chr1","pos":100,"ref":"A","alt":"G","depth":100,"refCount":99,"altCount":1},
//!   {"chrom":"chr1","pos":200,"ref":"C","alt":"T","depth":100,"refCount":0,"altCount":100}
//! ]}"#;
//! let cfg = Config {
//!     min_informative_sites: 2,
//!     ..Config::default()
//! };
//! let summary = compare_allele_counts_bytes(sample_a, sample_b, &cfg, &Limits::default())?;
//! assert_eq!(summary.informative_sites, 2);
//! assert_eq!(summary.exact_match_sites, 1);
//! assert_eq!(summary.loh_compatible_sites, 2);
//! assert_eq!(summary.opposite_hom_sites, 0);
//! assert_eq!(summary.verdict, Verdict::Matched);
//! # Ok::<(), moonwater_allele_concordance::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read;

/// Fixed-point decimal scale for `[0, 1]` configuration thresholds (`10^12`).
const RATIO_SCALE: u128 = 1_000_000_000_000;
/// Micro-unit scale for exact 6-decimal output ratios (`10^6`).
const MICRO_SCALE: u128 = 1_000_000;

/// Sample identity concordance verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Matched,
    SwappedOrUnrelated,
    InsufficientSites,
}

impl Verdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Verdict::Matched => "matched",
            Verdict::SwappedOrUnrelated => "swapped_or_unrelated",
            Verdict::InsufficientSites => "insufficient_sites",
        }
    }
}

/// Exact biallelic SNP genotype called from `(altCount, depth)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Genotype {
    HomRef,
    Het,
    HomAlt,
    Ambiguous,
}

/// Scientific configuration for `moonwater.allele-concordance`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Minimum site depth required in both `sampleA` and `sampleB` (`1..=1_000_000_000`, default `20`).
    pub min_depth: u64,
    /// Maximum AF (`[0, 1]`) for a `HomRef` (`0/0`) call (default `"0.10"`).
    pub hom_ref_max_af: String,
    /// Minimum AF (`[0, 1]`) for a `Het` (`0/1`) call (default `"0.25"`).
    pub het_min_af: String,
    /// Maximum AF (`[0, 1]`) for a `Het` (`0/1`) call (default `"0.75"`).
    pub het_max_af: String,
    /// Minimum AF (`[0, 1]`) for a `HomAlt` (`1/1`) call (default `"0.90"`).
    pub hom_alt_min_af: String,
    /// Minimum informative sites required to issue `"matched"` or `"swapped_or_unrelated"` (default `10`).
    pub min_informative_sites: u64,
    /// Minimum LOH-aware concordance (`[0, 1]`) required for `"matched"` (default `"0.90"`).
    pub min_concordance: String,
    /// Maximum opposite-homozygote sites allowed for `"matched"` (default `0`).
    pub max_opposite_hom_sites: u64,
}

impl Config {
    pub const MAX_BOUND: u64 = 1_000_000_000;
    pub const MAX_FRAC_DIGITS: usize = 12;

    /// Validate scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        let _ = CompiledConfig::try_from_config(self)?;
        Ok(())
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_depth: 20,
            hom_ref_max_af: "0.10".to_string(),
            het_min_af: "0.25".to_string(),
            het_max_af: "0.75".to_string(),
            hom_alt_min_af: "0.90".to_string(),
            min_informative_sites: 10,
            min_concordance: "0.90".to_string(),
            max_opposite_hom_sites: 0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct CompiledConfig {
    min_depth: u64,
    hom_ref_max_af: u128,
    het_min_af: u128,
    het_max_af: u128,
    hom_alt_min_af: u128,
    min_informative_sites: u64,
    min_concordance: u128,
    max_opposite_hom_sites: u64,
}

impl CompiledConfig {
    fn try_from_config(config: &Config) -> Result<Self, Error> {
        if config.min_depth == 0 || config.min_depth > Config::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "minDepth must be from 1 through {}",
                Config::MAX_BOUND
            )));
        }
        if config.min_informative_sites == 0 || config.min_informative_sites > Config::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "minInformativeSites must be from 1 through {}",
                Config::MAX_BOUND
            )));
        }
        if config.max_opposite_hom_sites > Config::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "maxOppositeHomSites must be from 0 through {}",
                Config::MAX_BOUND
            )));
        }

        let hom_ref_max_af = parse_unit_decimal(&config.hom_ref_max_af, "homRefMaxAf")?;
        let het_min_af = parse_unit_decimal(&config.het_min_af, "hetMinAf")?;
        let het_max_af = parse_unit_decimal(&config.het_max_af, "hetMaxAf")?;
        let hom_alt_min_af = parse_unit_decimal(&config.hom_alt_min_af, "homAltMinAf")?;
        let min_concordance = parse_unit_decimal(&config.min_concordance, "minConcordance")?;

        if !(hom_ref_max_af < het_min_af && het_min_af <= het_max_af && het_max_af < hom_alt_min_af)
        {
            return Err(Error::InvalidConfig(
                "AF thresholds must satisfy 0 <= homRefMaxAf < hetMinAf <= hetMaxAf < homAltMinAf <= 1"
                    .to_string(),
            ));
        }

        Ok(Self {
            min_depth: config.min_depth,
            hom_ref_max_af,
            het_min_af,
            het_max_af,
            hom_alt_min_af,
            min_informative_sites: config.min_informative_sites,
            min_concordance,
            max_opposite_hom_sites: config.max_opposite_hom_sites,
        })
    }

    fn call_genotype(&self, alt_count: u64, depth: u64) -> Genotype {
        let num = u128::from(alt_count) * RATIO_SCALE;
        let dep = u128::from(depth);
        if num <= self.hom_ref_max_af * dep {
            Genotype::HomRef
        } else if num >= self.het_min_af * dep && num <= self.het_max_af * dep {
            Genotype::Het
        } else if num >= self.hom_alt_min_af * dep {
            Genotype::HomAlt
        } else {
            Genotype::Ambiguous
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Never alter scientific results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum allowed bytes per input JSON report (`sampleA` and `sampleB` each).
    pub max_input_bytes: usize,
    /// Maximum allowed distinct fingerprint sites per sample.
    pub max_sites: usize,
}

impl Limits {
    pub const DEFAULT_MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
    pub const DEFAULT_MAX_SITES: usize = 1_000_000;

    pub const fn new(max_input_bytes: usize, max_sites: usize) -> Self {
        Self {
            max_input_bytes,
            max_sites,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_INPUT_BYTES, Self::DEFAULT_MAX_SITES)
    }
}

/// Exact concordance summary emitted by `moonwater.allele-concordance`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConcordanceSummary {
    pub sample_a_site_count: u64,
    pub sample_b_site_count: u64,
    pub shared_sites: u64,
    pub low_depth_sites: u64,
    pub depth_passing_sites: u64,
    pub ambiguous_af_sites: u64,
    pub informative_sites: u64,
    pub exact_match_sites: u64,
    pub loh_compatible_sites: u64,
    pub opposite_hom_sites: u64,
    pub exact_concordance: Option<String>,
    pub loh_aware_concordance: Option<String>,
    pub opposite_hom_rate: Option<String>,
    pub mean_abs_af_diff: Option<String>,
    pub verdict: Verdict,
}

impl ConcordanceSummary {
    /// Serialize into canonical compact JSON with strictly alphabetical keys and trailing `\n`.
    pub fn to_canonical_json(&self) -> String {
        let mut out = String::with_capacity(384);
        out.push_str("{\"ambiguousAfSites\":");
        out.push_str(&self.ambiguous_af_sites.to_string());
        out.push_str(",\"depthPassingSites\":");
        out.push_str(&self.depth_passing_sites.to_string());
        out.push_str(",\"exactConcordance\":");
        push_opt_json_str(&mut out, self.exact_concordance.as_deref());
        out.push_str(",\"exactMatchSites\":");
        out.push_str(&self.exact_match_sites.to_string());
        out.push_str(",\"informativeSites\":");
        out.push_str(&self.informative_sites.to_string());
        out.push_str(",\"lohAwareConcordance\":");
        push_opt_json_str(&mut out, self.loh_aware_concordance.as_deref());
        out.push_str(",\"lohCompatibleSites\":");
        out.push_str(&self.loh_compatible_sites.to_string());
        out.push_str(",\"lowDepthSites\":");
        out.push_str(&self.low_depth_sites.to_string());
        out.push_str(",\"meanAbsAfDiff\":");
        push_opt_json_str(&mut out, self.mean_abs_af_diff.as_deref());
        out.push_str(",\"oppositeHomRate\":");
        push_opt_json_str(&mut out, self.opposite_hom_rate.as_deref());
        out.push_str(",\"oppositeHomSites\":");
        out.push_str(&self.opposite_hom_sites.to_string());
        out.push_str(",\"sampleASiteCount\":");
        out.push_str(&self.sample_a_site_count.to_string());
        out.push_str(",\"sampleBSiteCount\":");
        out.push_str(&self.sample_b_site_count.to_string());
        out.push_str(",\"sharedSites\":");
        out.push_str(&self.shared_sites.to_string());
        out.push_str(",\"verdict\":\"");
        out.push_str(self.verdict.as_str());
        out.push_str("\"}\n");
        out
    }
}

fn push_opt_json_str(out: &mut String, val: Option<&str>) {
    match val {
        Some(s) => {
            out.push('"');
            out.push_str(s);
            out.push('"');
        }
        None => out.push_str("null"),
    }
}

/// Structured error returned by `moonwater.allele-concordance`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    InvalidInput {
        port: &'static str,
        kind: &'static str,
        message: String,
    },
    ChromMismatch {
        message: String,
    },
    LimitExceeded {
        port: &'static str,
        kind: &'static str,
        message: String,
    },
    Io(std::io::Error),
}

impl Error {
    pub fn is_config(&self) -> bool {
        matches!(self, Error::InvalidConfig(_))
    }

    pub fn is_limit(&self) -> bool {
        matches!(self, Error::LimitExceeded { .. })
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::InvalidInput { kind, .. } => kind,
            Error::ChromMismatch { .. } => "chrom_mismatch",
            Error::LimitExceeded { kind, .. } => kind,
            Error::Io(_) => "io_error",
        }
    }

    pub fn port(&self) -> Option<&'static str> {
        match self {
            Error::InvalidInput { port, .. } | Error::LimitExceeded { port, .. } => Some(port),
            Error::InvalidConfig(_) | Error::ChromMismatch { .. } | Error::Io(_) => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::InvalidInput { port, message, .. } => write!(f, "port `{port}`: {message}"),
            Error::ChromMismatch { message } => write!(f, "{message}"),
            Error::LimitExceeded { port, message, .. } => write!(f, "port `{port}`: {message}"),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err)
    }
}

/// Exact round-half-to-even integer division returning `round_half_even(num, den)`.
fn round_half_even(num: u128, den: u128) -> u128 {
    let q = num / den;
    let r = num % den;
    let twice_r = r.saturating_mul(2);
    if twice_r > den || (twice_r == den && (q & 1) == 1) {
        q + 1
    } else {
        q
    }
}

/// Format `num / den` to exact 6 decimal places using round-half-to-even.
fn format_ratio_6(num: u128, den: u128) -> String {
    let micro = round_half_even(num * MICRO_SCALE, den);
    format_micro_6(micro)
}

fn format_micro_6(micro: u128) -> String {
    let whole = micro / MICRO_SCALE;
    let frac = micro % MICRO_SCALE;
    format!("{whole}.{frac:06}")
}

fn parse_unit_decimal(raw: &str, field: &str) -> Result<u128, Error> {
    if raw.is_empty() {
        return Err(Error::InvalidConfig(format!(
            "{field} must be a decimal string in [0, 1]"
        )));
    }
    let bytes = raw.as_bytes();
    let (int_part, frac_part) = match bytes.iter().position(|&b| b == b'.') {
        Some(pos) => {
            let frac = &bytes[pos + 1..];
            if frac.is_empty() {
                return Err(Error::InvalidConfig(format!(
                    "{field} must be a decimal string in [0, 1] without a trailing dot"
                )));
            }
            (&bytes[..pos], frac)
        }
        None => (bytes, &[][..]),
    };
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.iter().all(u8::is_ascii_digit)
        || !frac_part.iter().all(u8::is_ascii_digit)
    {
        return Err(Error::InvalidConfig(format!(
            "{field} must be a non-negative decimal string in [0, 1]"
        )));
    }
    if frac_part.len() > Config::MAX_FRAC_DIGITS {
        return Err(Error::InvalidConfig(format!(
            "{field} may have at most {} fractional digits",
            Config::MAX_FRAC_DIGITS
        )));
    }
    let int_trimmed = int_part
        .iter()
        .position(|&b| b != b'0')
        .map_or(&[][..], |idx| &int_part[idx..]);
    let int_val: u128 = if int_trimmed.is_empty() {
        0
    } else if int_trimmed == b"1" {
        1
    } else {
        return Err(Error::InvalidConfig(format!(
            "{field} must be in the inclusive range [0, 1]"
        )));
    };
    let mut frac_scaled: u128 = 0;
    for &b in frac_part {
        frac_scaled = frac_scaled * 10 + u128::from(b - b'0');
    }
    for _ in frac_part.len()..Config::MAX_FRAC_DIGITS {
        frac_scaled *= 10;
    }
    let scaled = int_val * RATIO_SCALE + frac_scaled;
    if scaled > RATIO_SCALE {
        return Err(Error::InvalidConfig(format!(
            "{field} must be in the inclusive range [0, 1]"
        )));
    }
    Ok(scaled)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct SiteKey {
    chrom: String,
    pos: u64,
    ref_base: u8,
    alt_base: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SiteCounts {
    depth: u64,
    ref_count: u64,
    alt_count: u64,
}

fn normalize_acgt_base(s: &str) -> Option<u8> {
    if s.len() != 1 {
        return None;
    }
    match s.as_bytes()[0].to_ascii_uppercase() {
        b @ (b'A' | b'C' | b'G' | b'T') => Some(b),
        _ => None,
    }
}

fn normalize_chrom_for_mismatch_check(chrom: &str) -> &str {
    chrom.strip_prefix("chr").unwrap_or(chrom)
}

fn parse_allele_counts_report(
    bytes: &[u8],
    port: &'static str,
    limits: &Limits,
) -> Result<BTreeMap<SiteKey, SiteCounts>, Error> {
    if bytes.len() > limits.max_input_bytes {
        return Err(Error::LimitExceeded {
            port,
            kind: "input_too_large",
            message: format!(
                "input size {} exceeds max_input_bytes {}",
                bytes.len(),
                limits.max_input_bytes
            ),
        });
    }
    if bytes.is_empty() {
        return Err(Error::InvalidInput {
            port,
            kind: "empty_input",
            message: "empty input; expected moonwater.bam-allele-counts.summary JSON object"
                .to_string(),
        });
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::InvalidInput {
        port,
        kind: "invalid_utf8",
        message: "input is not valid UTF-8".to_string(),
    })?;
    let mut p = JsonCursor { s: text, i: 0 };
    p.skip_ws();
    if p.peek() != Some('{') {
        return Err(Error::InvalidInput {
            port,
            kind: "invalid_json",
            message: "expected top-level JSON object".to_string(),
        });
    }
    p.bump();
    p.skip_ws();

    let mut sites: Option<BTreeMap<SiteKey, SiteCounts>> = None;

    if p.peek() == Some('}') {
        p.bump();
    } else {
        loop {
            p.skip_ws();
            let key = p.parse_string().map_err(|msg| Error::InvalidInput {
                port,
                kind: "invalid_json",
                message: msg,
            })?;
            p.skip_ws();
            p.expect(':').map_err(|msg| Error::InvalidInput {
                port,
                kind: "invalid_json",
                message: msg,
            })?;
            p.skip_ws();
            if key == "sites" {
                if sites.is_some() {
                    return Err(Error::InvalidInput {
                        port,
                        kind: "invalid_json",
                        message: "duplicate top-level `sites` field".to_string(),
                    });
                }
                sites = Some(parse_sites_array(&mut p, port, limits)?);
            } else {
                p.skip_value(0).map_err(|msg| Error::InvalidInput {
                    port,
                    kind: "invalid_json",
                    message: msg,
                })?;
            }
            p.skip_ws();
            match p.peek() {
                Some(',') => {
                    p.bump();
                }
                Some('}') => {
                    p.bump();
                    break;
                }
                _ => {
                    return Err(Error::InvalidInput {
                        port,
                        kind: "invalid_json",
                        message: "expected `,` or `}` in top-level JSON object".to_string(),
                    });
                }
            }
        }
    }

    p.skip_ws();
    if p.i != p.s.len() {
        return Err(Error::InvalidInput {
            port,
            kind: "invalid_json",
            message: "unexpected trailing bytes after JSON object".to_string(),
        });
    }

    sites.ok_or_else(|| Error::InvalidInput {
        port,
        kind: "missing_sites",
        message: "JSON object is missing required `sites` array".to_string(),
    })
}

fn parse_sites_array(
    p: &mut JsonCursor<'_>,
    port: &'static str,
    limits: &Limits,
) -> Result<BTreeMap<SiteKey, SiteCounts>, Error> {
    p.expect('[').map_err(|msg| Error::InvalidInput {
        port,
        kind: "invalid_json",
        message: format!("`sites` must be a JSON array: {msg}"),
    })?;
    p.skip_ws();
    let mut map = BTreeMap::new();
    if p.peek() == Some(']') {
        p.bump();
        return Ok(map);
    }

    let mut idx = 0usize;
    loop {
        if map.len() >= limits.max_sites {
            return Err(Error::LimitExceeded {
                port,
                kind: "too_many_sites",
                message: format!("site count exceeds max_sites {}", limits.max_sites),
            });
        }
        p.skip_ws();
        let (key, counts) = parse_site_object(p, port, idx)?;
        if map.insert(key, counts).is_some() {
            return Err(Error::InvalidInput {
                port,
                kind: "duplicate_site",
                message: format!("duplicate (chrom, pos, ref, alt) site at index {idx}"),
            });
        }
        idx += 1;
        p.skip_ws();
        match p.peek() {
            Some(',') => {
                p.bump();
            }
            Some(']') => {
                p.bump();
                break;
            }
            _ => {
                return Err(Error::InvalidInput {
                    port,
                    kind: "invalid_json",
                    message: "expected `,` or `]` in `sites` array".to_string(),
                });
            }
        }
    }

    Ok(map)
}

fn parse_site_object(
    p: &mut JsonCursor<'_>,
    port: &'static str,
    idx: usize,
) -> Result<(SiteKey, SiteCounts), Error> {
    p.expect('{').map_err(|msg| Error::InvalidInput {
        port,
        kind: "invalid_json",
        message: format!("site {idx} must be a JSON object: {msg}"),
    })?;
    p.skip_ws();

    let mut chrom: Option<String> = None;
    let mut pos: Option<u64> = None;
    let mut ref_base: Option<u8> = None;
    let mut alt_base: Option<u8> = None;
    let mut depth: Option<u64> = None;
    let mut ref_count: Option<u64> = None;
    let mut alt_count: Option<u64> = None;

    if p.peek() == Some('}') {
        p.bump();
    } else {
        loop {
            p.skip_ws();
            let field = p.parse_string().map_err(|msg| Error::InvalidInput {
                port,
                kind: "invalid_json",
                message: msg,
            })?;
            p.skip_ws();
            p.expect(':').map_err(|msg| Error::InvalidInput {
                port,
                kind: "invalid_json",
                message: msg,
            })?;
            p.skip_ws();
            match field.as_str() {
                "chrom" => {
                    let v = p.parse_string().map_err(|msg| Error::InvalidInput {
                        port,
                        kind: "invalid_site",
                        message: format!("site {idx} `chrom`: {msg}"),
                    })?;
                    if v.is_empty() || !v.as_bytes().iter().all(|&b| (0x21..=0x7E).contains(&b)) {
                        return Err(Error::InvalidInput {
                            port,
                            kind: "invalid_site",
                            message: format!("site {idx} has invalid `chrom`"),
                        });
                    }
                    chrom = Some(v);
                }
                "pos" => {
                    let v = p.parse_u64().map_err(|msg| Error::InvalidInput {
                        port,
                        kind: "invalid_site",
                        message: format!("site {idx} `pos`: {msg}"),
                    })?;
                    if v == 0 {
                        return Err(Error::InvalidInput {
                            port,
                            kind: "invalid_site",
                            message: format!("site {idx} `pos` must be >= 1"),
                        });
                    }
                    pos = Some(v);
                }
                "ref" => {
                    let v = p.parse_string().map_err(|msg| Error::InvalidInput {
                        port,
                        kind: "invalid_site",
                        message: format!("site {idx} `ref`: {msg}"),
                    })?;
                    ref_base =
                        Some(normalize_acgt_base(&v).ok_or_else(|| Error::InvalidInput {
                            port,
                            kind: "invalid_site",
                            message: format!("site {idx} `ref` must be a single A/C/G/T base"),
                        })?);
                }
                "alt" => {
                    let v = p.parse_string().map_err(|msg| Error::InvalidInput {
                        port,
                        kind: "invalid_site",
                        message: format!("site {idx} `alt`: {msg}"),
                    })?;
                    alt_base =
                        Some(normalize_acgt_base(&v).ok_or_else(|| Error::InvalidInput {
                            port,
                            kind: "invalid_site",
                            message: format!("site {idx} `alt` must be a single A/C/G/T base"),
                        })?);
                }
                "depth" => {
                    depth = Some(p.parse_u64().map_err(|msg| Error::InvalidInput {
                        port,
                        kind: "invalid_site",
                        message: format!("site {idx} `depth`: {msg}"),
                    })?);
                }
                "refCount" => {
                    ref_count = Some(p.parse_u64().map_err(|msg| Error::InvalidInput {
                        port,
                        kind: "invalid_site",
                        message: format!("site {idx} `refCount`: {msg}"),
                    })?);
                }
                "altCount" => {
                    alt_count = Some(p.parse_u64().map_err(|msg| Error::InvalidInput {
                        port,
                        kind: "invalid_site",
                        message: format!("site {idx} `altCount`: {msg}"),
                    })?);
                }
                _ => {
                    // Cleanly ignore additional site metrics (e.g. a/c/g/t/n/del, altFraction,
                    // maf, and optional includeStrandCounts fields).
                    p.skip_value(0).map_err(|msg| Error::InvalidInput {
                        port,
                        kind: "invalid_json",
                        message: msg,
                    })?;
                }
            }
            p.skip_ws();
            match p.peek() {
                Some(',') => {
                    p.bump();
                }
                Some('}') => {
                    p.bump();
                    break;
                }
                _ => {
                    return Err(Error::InvalidInput {
                        port,
                        kind: "invalid_json",
                        message: format!("expected `,` or `}}` in site {idx}"),
                    });
                }
            }
        }
    }

    let chrom = chrom.ok_or_else(|| Error::InvalidInput {
        port,
        kind: "invalid_site",
        message: format!("site {idx} missing required `chrom`"),
    })?;
    let pos = pos.ok_or_else(|| Error::InvalidInput {
        port,
        kind: "invalid_site",
        message: format!("site {idx} missing required `pos`"),
    })?;
    let ref_base = ref_base.ok_or_else(|| Error::InvalidInput {
        port,
        kind: "invalid_site",
        message: format!("site {idx} missing required `ref`"),
    })?;
    let alt_base = alt_base.ok_or_else(|| Error::InvalidInput {
        port,
        kind: "invalid_site",
        message: format!("site {idx} missing required `alt`"),
    })?;
    if ref_base == alt_base {
        return Err(Error::InvalidInput {
            port,
            kind: "invalid_site",
            message: format!("site {idx} `ref` and `alt` bases must differ"),
        });
    }
    let depth = depth.ok_or_else(|| Error::InvalidInput {
        port,
        kind: "invalid_site",
        message: format!("site {idx} missing required `depth`"),
    })?;
    let ref_count = ref_count.ok_or_else(|| Error::InvalidInput {
        port,
        kind: "invalid_site",
        message: format!("site {idx} missing required `refCount`"),
    })?;
    let alt_count = alt_count.ok_or_else(|| Error::InvalidInput {
        port,
        kind: "invalid_site",
        message: format!("site {idx} missing required `altCount`"),
    })?;

    if u128::from(ref_count) + u128::from(alt_count) > u128::from(depth) {
        return Err(Error::InvalidInput {
            port,
            kind: "inconsistent_counts",
            message: format!("site {idx} has refCount + altCount > depth"),
        });
    }

    Ok((
        SiteKey {
            chrom,
            pos,
            ref_base,
            alt_base,
        },
        SiteCounts {
            depth,
            ref_count,
            alt_count,
        },
    ))
}

fn compare_site_maps(
    sample_a: &BTreeMap<SiteKey, SiteCounts>,
    sample_b: &BTreeMap<SiteKey, SiteCounts>,
    cfg: &CompiledConfig,
) -> Result<ConcordanceSummary, Error> {
    let sample_a_site_count = sample_a.len() as u64;
    let sample_b_site_count = sample_b.len() as u64;

    let mut shared_sites: u64 = 0;
    let mut low_depth_sites: u64 = 0;
    let mut depth_passing_sites: u64 = 0;
    let mut ambiguous_af_sites: u64 = 0;
    let mut informative_sites: u64 = 0;
    let mut exact_match_sites: u64 = 0;
    let mut loh_compatible_sites: u64 = 0;
    let mut opposite_hom_sites: u64 = 0;
    let mut sum_abs_af_diff_micro: u128 = 0;

    for (key, a) in sample_a {
        let Some(b) = sample_b.get(key) else {
            continue;
        };
        shared_sites += 1;
        if a.depth < cfg.min_depth || b.depth < cfg.min_depth {
            low_depth_sites += 1;
            continue;
        }
        depth_passing_sites += 1;
        let af_a_micro =
            round_half_even(u128::from(a.alt_count) * MICRO_SCALE, u128::from(a.depth));
        let af_b_micro =
            round_half_even(u128::from(b.alt_count) * MICRO_SCALE, u128::from(b.depth));
        sum_abs_af_diff_micro += af_a_micro.abs_diff(af_b_micro);

        let gt_a = cfg.call_genotype(a.alt_count, a.depth);
        let gt_b = cfg.call_genotype(b.alt_count, b.depth);
        if gt_a == Genotype::Ambiguous || gt_b == Genotype::Ambiguous {
            ambiguous_af_sites += 1;
            continue;
        }
        informative_sites += 1;
        if gt_a == gt_b {
            exact_match_sites += 1;
        }
        let is_opposite_hom = matches!(
            (gt_a, gt_b),
            (Genotype::HomRef, Genotype::HomAlt) | (Genotype::HomAlt, Genotype::HomRef)
        );
        if is_opposite_hom {
            opposite_hom_sites += 1;
        } else {
            loh_compatible_sites += 1;
        }
    }

    // Fail-closed UCSC (`chr1`) vs Ensembl (`1`) contig mismatch guardrail.
    if shared_sites == 0 && !sample_a.is_empty() && !sample_b.is_empty() {
        let norm_a: BTreeSet<(&str, u64, u8, u8)> = sample_a
            .keys()
            .map(|k| {
                (
                    normalize_chrom_for_mismatch_check(&k.chrom),
                    k.pos,
                    k.ref_base,
                    k.alt_base,
                )
            })
            .collect();
        let has_prefix_mismatch = sample_b.keys().any(|k| {
            norm_a.contains(&(
                normalize_chrom_for_mismatch_check(&k.chrom),
                k.pos,
                k.ref_base,
                k.alt_base,
            ))
        });
        if has_prefix_mismatch {
            return Err(Error::ChromMismatch {
                message: "zero exact shared sites between `sampleA` and `sampleB`, but sites match after stripping/adding `chr` prefixes; harmonize contig naming first (for example with moonwater.chrom-rename)".to_string(),
            });
        }
    }

    let (exact_concordance, loh_aware_concordance, opposite_hom_rate) = if informative_sites > 0 {
        let inf = u128::from(informative_sites);
        (
            Some(format_ratio_6(u128::from(exact_match_sites), inf)),
            Some(format_ratio_6(u128::from(loh_compatible_sites), inf)),
            Some(format_ratio_6(u128::from(opposite_hom_sites), inf)),
        )
    } else {
        (None, None, None)
    };

    let mean_abs_af_diff = if depth_passing_sites > 0 {
        let mean_micro = round_half_even(sum_abs_af_diff_micro, u128::from(depth_passing_sites));
        Some(format_micro_6(mean_micro))
    } else {
        None
    };

    let verdict = if informative_sites < cfg.min_informative_sites {
        Verdict::InsufficientSites
    } else if opposite_hom_sites <= cfg.max_opposite_hom_sites
        && u128::from(loh_compatible_sites) * RATIO_SCALE
            >= cfg.min_concordance * u128::from(informative_sites)
    {
        Verdict::Matched
    } else {
        Verdict::SwappedOrUnrelated
    };

    Ok(ConcordanceSummary {
        sample_a_site_count,
        sample_b_site_count,
        shared_sites,
        low_depth_sites,
        depth_passing_sites,
        ambiguous_af_sites,
        informative_sites,
        exact_match_sites,
        loh_compatible_sites,
        opposite_hom_sites,
        exact_concordance,
        loh_aware_concordance,
        opposite_hom_rate,
        mean_abs_af_diff,
        verdict,
    })
}

/// Compare two in-memory `moonwater.bam-allele-counts.summary` JSON byte slices.
pub fn compare_allele_counts_bytes(
    sample_a: &[u8],
    sample_b: &[u8],
    config: &Config,
    limits: &Limits,
) -> Result<ConcordanceSummary, Error> {
    let compiled = CompiledConfig::try_from_config(config)?;
    let map_a = parse_allele_counts_report(sample_a, "sampleA", limits)?;
    let map_b = parse_allele_counts_report(sample_b, "sampleB", limits)?;
    compare_site_maps(&map_a, &map_b, &compiled)
}

fn read_bounded<R: Read>(
    mut reader: R,
    port: &'static str,
    max_bytes: usize,
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_bytes {
            return Err(Error::LimitExceeded {
                port,
                kind: "input_too_large",
                message: format!("input exceeds max_input_bytes {max_bytes}"),
            });
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// Compare two `moonwater.bam-allele-counts.summary` JSON readers.
pub fn compare_allele_counts<RA: Read, RB: Read>(
    sample_a: RA,
    sample_b: RB,
    config: &Config,
    limits: &Limits,
) -> Result<ConcordanceSummary, Error> {
    let compiled = CompiledConfig::try_from_config(config)?;
    let bytes_a = read_bounded(sample_a, "sampleA", limits.max_input_bytes)?;
    let bytes_b = read_bounded(sample_b, "sampleB", limits.max_input_bytes)?;
    let map_a = parse_allele_counts_report(&bytes_a, "sampleA", limits)?;
    let map_b = parse_allele_counts_report(&bytes_b, "sampleB", limits)?;
    compare_site_maps(&map_a, &map_b, &compiled)
}

/// Push-based multi-input streaming session (`moonwater-stream-v1`, port order `["sampleA", "sampleB"]`).
pub struct AlleleConcordanceStream {
    compiled: CompiledConfig,
    limits: Limits,
    buf_a: Vec<u8>,
    buf_b: Vec<u8>,
    map_a: Option<BTreeMap<SiteKey, SiteCounts>>,
    map_b: Option<BTreeMap<SiteKey, SiteCounts>>,
}

impl AlleleConcordanceStream {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        let compiled = CompiledConfig::try_from_config(&config)?;
        Ok(Self {
            compiled,
            limits,
            buf_a: Vec::new(),
            buf_b: Vec::new(),
            map_a: None,
            map_b: None,
        })
    }

    pub fn push_sample_a(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.map_a.is_some() {
            return Err(Error::InvalidConfig(
                "streaming port `sampleA` already ended".to_string(),
            ));
        }
        if self.buf_a.len().saturating_add(chunk.len()) > self.limits.max_input_bytes {
            return Err(Error::LimitExceeded {
                port: "sampleA",
                kind: "input_too_large",
                message: format!(
                    "input exceeds max_input_bytes {}",
                    self.limits.max_input_bytes
                ),
            });
        }
        self.buf_a.extend_from_slice(chunk);
        Ok(())
    }

    pub fn end_sample_a(&mut self) -> Result<(), Error> {
        if self.map_a.is_some() {
            return Err(Error::InvalidConfig(
                "streaming port `sampleA` already ended".to_string(),
            ));
        }
        let raw = std::mem::take(&mut self.buf_a);
        self.map_a = Some(parse_allele_counts_report(&raw, "sampleA", &self.limits)?);
        Ok(())
    }

    pub fn push_sample_b(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.map_b.is_some() {
            return Err(Error::InvalidConfig(
                "streaming port `sampleB` already ended".to_string(),
            ));
        }
        if self.buf_b.len().saturating_add(chunk.len()) > self.limits.max_input_bytes {
            return Err(Error::LimitExceeded {
                port: "sampleB",
                kind: "input_too_large",
                message: format!(
                    "input exceeds max_input_bytes {}",
                    self.limits.max_input_bytes
                ),
            });
        }
        self.buf_b.extend_from_slice(chunk);
        Ok(())
    }

    pub fn end_sample_b(&mut self) -> Result<(), Error> {
        if self.map_b.is_some() {
            return Err(Error::InvalidConfig(
                "streaming port `sampleB` already ended".to_string(),
            ));
        }
        let raw = std::mem::take(&mut self.buf_b);
        self.map_b = Some(parse_allele_counts_report(&raw, "sampleB", &self.limits)?);
        Ok(())
    }

    pub fn finish(self) -> Result<ConcordanceSummary, Error> {
        let map_a = self.map_a.ok_or_else(|| {
            Error::InvalidConfig("streaming port `sampleA` was not ended".to_string())
        })?;
        let map_b = self.map_b.ok_or_else(|| {
            Error::InvalidConfig("streaming port `sampleB` was not ended".to_string())
        })?;
        compare_site_maps(&map_a, &map_b, &self.compiled)
    }
}

/// Parse scientific configuration JSON for `moonwater.allele-concordance`.
///
/// All fields are optional (defaults match `Config::default()`). Rejects unknown
/// keys, duplicate keys, nested objects/arrays, invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonCursor { s: text, i: 0 };
    p.skip_ws();
    p.expect('{').map_err(Error::InvalidConfig)?;
    p.skip_ws();

    let mut cfg = Config::default();
    let mut seen_min_depth = false;
    let mut seen_hom_ref_max = false;
    let mut seen_het_min = false;
    let mut seen_het_max = false;
    let mut seen_hom_alt_min = false;
    let mut seen_min_inf = false;
    let mut seen_min_conc = false;
    let mut seen_max_opp = false;

    if p.peek() == Some('}') {
        p.bump();
    } else {
        loop {
            p.skip_ws();
            let key = p.parse_string().map_err(Error::InvalidConfig)?;
            p.skip_ws();
            p.expect(':').map_err(Error::InvalidConfig)?;
            p.skip_ws();
            match key.as_str() {
                "minDepth" => {
                    if seen_min_depth {
                        return Err(Error::InvalidConfig(
                            "duplicate field `minDepth`".to_string(),
                        ));
                    }
                    seen_min_depth = true;
                    cfg.min_depth = p.parse_u64().map_err(Error::InvalidConfig)?;
                }
                "homRefMaxAf" => {
                    if seen_hom_ref_max {
                        return Err(Error::InvalidConfig(
                            "duplicate field `homRefMaxAf`".to_string(),
                        ));
                    }
                    seen_hom_ref_max = true;
                    cfg.hom_ref_max_af = p.parse_string().map_err(Error::InvalidConfig)?;
                }
                "hetMinAf" => {
                    if seen_het_min {
                        return Err(Error::InvalidConfig(
                            "duplicate field `hetMinAf`".to_string(),
                        ));
                    }
                    seen_het_min = true;
                    cfg.het_min_af = p.parse_string().map_err(Error::InvalidConfig)?;
                }
                "hetMaxAf" => {
                    if seen_het_max {
                        return Err(Error::InvalidConfig(
                            "duplicate field `hetMaxAf`".to_string(),
                        ));
                    }
                    seen_het_max = true;
                    cfg.het_max_af = p.parse_string().map_err(Error::InvalidConfig)?;
                }
                "homAltMinAf" => {
                    if seen_hom_alt_min {
                        return Err(Error::InvalidConfig(
                            "duplicate field `homAltMinAf`".to_string(),
                        ));
                    }
                    seen_hom_alt_min = true;
                    cfg.hom_alt_min_af = p.parse_string().map_err(Error::InvalidConfig)?;
                }
                "minInformativeSites" => {
                    if seen_min_inf {
                        return Err(Error::InvalidConfig(
                            "duplicate field `minInformativeSites`".to_string(),
                        ));
                    }
                    seen_min_inf = true;
                    cfg.min_informative_sites = p.parse_u64().map_err(Error::InvalidConfig)?;
                }
                "minConcordance" => {
                    if seen_min_conc {
                        return Err(Error::InvalidConfig(
                            "duplicate field `minConcordance`".to_string(),
                        ));
                    }
                    seen_min_conc = true;
                    cfg.min_concordance = p.parse_string().map_err(Error::InvalidConfig)?;
                }
                "maxOppositeHomSites" => {
                    if seen_max_opp {
                        return Err(Error::InvalidConfig(
                            "duplicate field `maxOppositeHomSites`".to_string(),
                        ));
                    }
                    seen_max_opp = true;
                    cfg.max_opposite_hom_sites = p.parse_u64().map_err(Error::InvalidConfig)?;
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config field `{other}`"
                    )));
                }
            }
            p.skip_ws();
            match p.peek() {
                Some(',') => {
                    p.bump();
                }
                Some('}') => {
                    p.bump();
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in config object".to_string(),
                    ));
                }
            }
        }
    }

    p.skip_ws();
    if p.i != p.s.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing data after config object".to_string(),
        ));
    }
    cfg.validate()?;
    Ok(cfg)
}

struct JsonCursor<'a> {
    s: &'a str,
    i: usize,
}

impl JsonCursor<'_> {
    const MAX_NESTING: usize = 32;

    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.i += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.bump();
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), String> {
        match self.bump() {
            Some(ch) if ch == expected => Ok(()),
            _ => Err(format!("expected `{expected}`")),
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if matches!(self.peek(), Some('{' | '[')) {
            return Err("nested config values are not supported".to_string());
        }
        if self.bump() != Some('"') {
            return Err("expected a JSON string".to_string());
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                Some('"') => return Ok(out),
                Some('\\') => {
                    let esc = self
                        .bump()
                        .ok_or_else(|| "unterminated escape sequence".to_string())?;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let hex = self
                                .s
                                .get(self.i..self.i + 4)
                                .ok_or_else(|| "truncated \\u escape".to_string())?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| "invalid \\u hex escape".to_string())?;
                            self.i += 4;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                "invalid unicode scalar in \\u escape".to_string()
                            })?;
                            out.push(ch);
                        }
                        _ => return Err(format!("unsupported string escape `\\{esc}`")),
                    }
                }
                Some(ch) if (ch as u32) < 0x20 => {
                    return Err("unescaped control character in JSON string".to_string());
                }
                Some(ch) => out.push(ch),
                None => return Err("unterminated JSON string".to_string()),
            }
        }
    }

    fn parse_u64(&mut self) -> Result<u64, String> {
        self.skip_ws();
        match self.peek() {
            Some('{' | '[') => return Err("nested config values are not supported".to_string()),
            Some('"') => return Err("expected an integer".to_string()),
            _ => {}
        }
        let start = self.i;
        if self.peek() == Some('0') {
            self.bump();
            if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return Err("leading zeros are not accepted".to_string());
            }
        } else if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.bump();
            }
        } else {
            return Err("expected a non-negative integer".to_string());
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E' | '+' | '-')) {
            return Err("only non-negative integers are accepted".to_string());
        }
        let text = &self.s[start..self.i];
        text.parse::<u64>()
            .map_err(|_| format!("`{text}` exceeds u64"))
    }

    fn skip_value(&mut self, depth: usize) -> Result<(), String> {
        if depth > Self::MAX_NESTING {
            return Err("JSON nesting depth exceeded".to_string());
        }
        self.skip_ws();
        match self.peek() {
            Some('"') => {
                let _ = self.parse_string()?;
                Ok(())
            }
            Some('{') => {
                self.bump();
                self.skip_ws();
                if self.peek() == Some('}') {
                    self.bump();
                    return Ok(());
                }
                loop {
                    self.skip_ws();
                    let _ = self.parse_string()?;
                    self.skip_ws();
                    self.expect(':')?;
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.bump();
                        }
                        Some('}') => {
                            self.bump();
                            return Ok(());
                        }
                        _ => return Err("expected `,` or `}` in JSON object".to_string()),
                    }
                }
            }
            Some('[') => {
                self.bump();
                self.skip_ws();
                if self.peek() == Some(']') {
                    self.bump();
                    return Ok(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.bump();
                        }
                        Some(']') => {
                            self.bump();
                            return Ok(());
                        }
                        _ => return Err("expected `,` or `]` in JSON array".to_string()),
                    }
                }
            }
            Some('t') => {
                if self.s[self.i..].starts_with("true") {
                    self.i += 4;
                    Ok(())
                } else {
                    Err("invalid JSON literal".to_string())
                }
            }
            Some('f') => {
                if self.s[self.i..].starts_with("false") {
                    self.i += 5;
                    Ok(())
                } else {
                    Err("invalid JSON literal".to_string())
                }
            }
            Some('n') => {
                if self.s[self.i..].starts_with("null") {
                    self.i += 4;
                    Ok(())
                } else {
                    Err("invalid JSON literal".to_string())
                }
            }
            Some('-' | '0'..='9') => self.skip_number(),
            _ => Err("unexpected token in JSON value".to_string()),
        }
    }

    fn skip_number(&mut self) -> Result<(), String> {
        if self.peek() == Some('-') {
            self.bump();
        }
        match self.peek() {
            Some('0') => {
                self.bump();
            }
            Some('1'..='9') => {
                while matches!(self.peek(), Some('0'..='9')) {
                    self.bump();
                }
            }
            _ => return Err("invalid JSON number".to_string()),
        }
        if self.peek() == Some('.') {
            self.bump();
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err("invalid JSON number fraction".to_string());
            }
            while matches!(self.peek(), Some('0'..='9')) {
                self.bump();
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err("invalid JSON number exponent".to_string());
            }
            while matches!(self.peek(), Some('0'..='9')) {
                self.bump();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_report(
        sites: &[(&str, u64, &str, &str, u64, u64, u64)],
        extra_strand: bool,
    ) -> Vec<u8> {
        let mut out = String::from("{\"alignedReads\":100,\"sites\":[");
        for (i, &(c, p, r, a, dep, rc, ac)) in sites.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if extra_strand {
                out.push_str(&format!(
                    "{{\"aForward\":0,\"alt\":\"{a}\",\"altCount\":{ac},\"altForward\":{ac},\"altForwardFraction\":\"1.000000\",\"altFraction\":\"0.500000\",\"chrom\":\"{c}\",\"depth\":{dep},\"pos\":{p},\"ref\":\"{r}\",\"refCount\":{rc}}}"
                ));
            } else {
                out.push_str(&format!(
                    "{{\"alt\":\"{a}\",\"altCount\":{ac},\"chrom\":\"{c}\",\"depth\":{dep},\"pos\":{p},\"ref\":\"{r}\",\"refCount\":{rc}}}"
                ));
            }
        }
        out.push_str("]}\n");
        out.into_bytes()
    }

    #[test]
    fn matched_tumor_normal_pair_with_somatic_loh_and_strand_fields() {
        let mut normal_sites = Vec::new();
        let mut tumor_sites = Vec::new();
        // 12 sites: 4 HomRef, 4 Het (1 undergoes somatic LOH to HomAlt in tumor!), 4 HomAlt.
        for i in 1..=4u64 {
            normal_sites.push(("chr1", i * 100, "A", "G", 100, 100, 0));
            tumor_sites.push(("chr1", i * 100, "A", "G", 100, 99, 1));
        }
        for i in 5..=7u64 {
            normal_sites.push(("chr1", i * 100, "C", "T", 100, 50, 50));
            tumor_sites.push(("chr1", i * 100, "C", "T", 100, 52, 48));
        }
        // Site 800: Germline Het (50/100) -> Somatic Tumor LOH (98/100 HomAlt)
        normal_sites.push(("chr1", 800, "C", "T", 100, 50, 50));
        tumor_sites.push(("chr1", 800, "C", "T", 100, 2, 98));
        for i in 9..=12u64 {
            normal_sites.push(("chr1", i * 100, "G", "A", 100, 0, 100));
            tumor_sites.push(("chr1", i * 100, "G", "A", 100, 2, 98));
        }

        let norm_json = make_report(&normal_sites, false);
        let tum_json = make_report(&tumor_sites, true);

        let summary = compare_allele_counts_bytes(
            &tum_json,
            &norm_json,
            &Config::default(),
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(summary.shared_sites, 12);
        assert_eq!(summary.depth_passing_sites, 12);
        assert_eq!(summary.informative_sites, 12);
        assert_eq!(summary.exact_match_sites, 11);
        assert_eq!(summary.loh_compatible_sites, 12);
        assert_eq!(summary.opposite_hom_sites, 0);
        assert_eq!(summary.exact_concordance.as_deref(), Some("0.916667"));
        assert_eq!(summary.loh_aware_concordance.as_deref(), Some("1.000000"));
        assert_eq!(summary.opposite_hom_rate.as_deref(), Some("0.000000"));
        assert_eq!(summary.verdict, Verdict::Matched);

        // Verify streaming parity across small chunk sizes.
        let mut stream =
            AlleleConcordanceStream::new(Config::default(), Limits::default()).unwrap();
        for chunk in tum_json.chunks(11) {
            stream.push_sample_a(chunk).unwrap();
        }
        stream.end_sample_a().unwrap();
        for chunk in norm_json.chunks(13) {
            stream.push_sample_b(chunk).unwrap();
        }
        stream.end_sample_b().unwrap();
        assert_eq!(stream.finish().unwrap(), summary);
    }

    #[test]
    fn swapped_unrelated_samples_fail_with_opposite_homozygotes() {
        let mut a = Vec::new();
        let mut b = Vec::new();
        for i in 1..=10u64 {
            if i <= 3 {
                // Opposite homozygotes: 0/0 vs 1/1
                a.push(("chr1", i * 100, "A", "G", 100, 100, 0));
                b.push(("chr1", i * 100, "A", "G", 100, 0, 100));
            } else {
                a.push(("chr1", i * 100, "C", "T", 100, 50, 50));
                b.push(("chr1", i * 100, "C", "T", 100, 50, 50));
            }
        }
        let s = compare_allele_counts_bytes(
            &make_report(&a, false),
            &make_report(&b, false),
            &Config::default(),
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(s.opposite_hom_sites, 3);
        assert_eq!(s.loh_compatible_sites, 7);
        assert_eq!(s.loh_aware_concordance.as_deref(), Some("0.700000"));
        assert_eq!(s.opposite_hom_rate.as_deref(), Some("0.300000"));
        assert_eq!(s.verdict, Verdict::SwappedOrUnrelated);
    }

    #[test]
    fn rejects_chrom_mismatch_duplicate_and_inconsistent_counts() {
        let a = make_report(&[("chr1", 100, "A", "G", 100, 100, 0)], false);
        let b = make_report(&[("1", 100, "A", "G", 100, 100, 0)], false);
        let err = compare_allele_counts_bytes(&a, &b, &Config::default(), &Limits::default())
            .unwrap_err();
        assert_eq!(err.kind_name(), "chrom_mismatch");

        let dup = make_report(
            &[
                ("chr1", 100, "A", "G", 100, 100, 0),
                ("chr1", 100, "A", "G", 100, 50, 50),
            ],
            false,
        );
        let err_dup = compare_allele_counts_bytes(&dup, &a, &Config::default(), &Limits::default())
            .unwrap_err();
        assert_eq!(err_dup.kind_name(), "duplicate_site");

        let bad_cnt = make_report(&[("chr1", 100, "A", "G", 10, 8, 5)], false);
        let err_cnt =
            compare_allele_counts_bytes(&bad_cnt, &a, &Config::default(), &Limits::default())
                .unwrap_err();
        assert_eq!(err_cnt.kind_name(), "inconsistent_counts");
    }

    #[test]
    fn config_parser_enforces_threshold_ordering() {
        assert_eq!(parse_config(b"{}").unwrap(), Config::default());
        assert!(parse_config(br#"{"homRefMaxAf":"0.30","hetMinAf":"0.25"}"#).is_err());
        assert!(parse_config(br#"{"unknown":1}"#).is_err());
    }
}
