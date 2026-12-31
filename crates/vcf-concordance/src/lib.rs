//! Moonwater Microtool: `moonwater.vcf-concordance`
//! Version: `1.0.0`
//! Contract: `specs/tools/vcf-concordance-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-vcfio` (internal, 0 external dependencies)
//! Data-flow: `full-reference-or-sort`; inputs `truth` (materialize-all), `query` (materialize-all); emission `summary-at-finish` (pipelineBreaker: `true`,
//! volume: `fixed-summary`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! Scope notice: `moonwater.vcf-concordance` performs exact coordinate/allele
//! and genotype set comparison—it is NOT a haplotype-graph benchmarking engine
//! (such as `hap.py` or `rtg vcfeval`). Normalize both VCFs against the same
//! reference FASTA with `moonwater.vcf-normalize` prior to comparison.
//!
//! # Example
//!
//! ```
//! use moonwater_vcf_concordance::{compare_vcf, Config, Limits};
//!
//! let truth: &[u8] = b"##fileformat=VCFv4.2\n\
//!                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
//!                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n\
//!                      chr1\t20\t.\tC\tT\t50\tPASS\t.\tGT\t1/1\n";
//! let query: &[u8] = b"##fileformat=VCFv4.2\n\
//!                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
//!                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t1/0\n\
//!                      chr1\t30\t.\tG\tA\t50\tPASS\t.\tGT\t0/1\n";
//! let report = compare_vcf(truth, query, &Config::default(), &Limits::default())?;
//! assert_eq!(report.true_positives, 1);
//! assert_eq!(report.false_positives, 1);
//! assert_eq!(report.false_negatives, 1);
//! assert_eq!(report.truth_count, 2);
//! assert_eq!(report.query_count, 2);
//! let gt = report.genotype_stats.as_ref().unwrap();
//! assert_eq!(gt.concordant, 1);
//! assert_eq!(gt.discordant, 0);
//! assert_eq!(gt.missing, 0);
//! # Ok::<(), moonwater_vcf_concordance::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::io::{self, BufRead, Read};
use std::sync::{Arc, Mutex};

use moonwater_vcfio::{Error as VcfIoError, Limits as VcfIoLimits, VcfReader, VcfRecord};

/// Named VCF input port for error attribution (ADR-0010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Port {
    Truth,
    Query,
}

impl Port {
    pub const fn as_str(self) -> &'static str {
        match self {
            Port::Truth => "truth",
            Port::Query => "query",
        }
    }
}

impl fmt::Display for Port {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Variant key matching mode for `moonwater.vcf-concordance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatchMode {
    /// Distinct `(CHROM, POS, REF_upper, ALT_upper)` keys across all non-`.` `ALT` alleles.
    #[default]
    ExactAllele,
    /// Distinct `(CHROM, POS)` coordinate keys across all records with non-`.` `ALT`.
    SitePos,
}

impl MatchMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            MatchMode::ExactAllele => "exact_allele",
            MatchMode::SitePos => "site_pos",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "exact_allele" => Ok(MatchMode::ExactAllele),
            "site_pos" => Ok(MatchMode::SitePos),
            other => Err(Error::InvalidConfig(format!(
                "invalid matchMode `{other}` (expected `exact_allele` or `site_pos`)"
            ))),
        }
    }
}

/// Explicit guardrail policy for silent chromosome-naming mismatches between
/// `truth` and `query` (e.g. `chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`/`M`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Reject with [`Error::ChromNamingMismatch`] when both `truth` and `query`
    /// have `>= 1` included variant, share 0 exact chromosomes, and at least one
    /// pair matches after canonical contig normalization.
    #[default]
    Reject,
    /// Bypass the contig-naming guardrail and compare strictly by exact names.
    Ignore,
}

impl ChromMismatchPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            ChromMismatchPolicy::Reject => "reject",
            ChromMismatchPolicy::Ignore => "ignore",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "reject" => Ok(ChromMismatchPolicy::Reject),
            "ignore" => Ok(ChromMismatchPolicy::Ignore),
            other => Err(Error::InvalidConfig(format!(
                "invalid chromMismatchPolicy `{other}` (expected `reject` or `ignore`)"
            ))),
        }
    }
}

/// Scientific configuration for `moonwater.vcf-concordance` v1.0.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub match_mode: MatchMode,
    pub pass_only: bool,
    pub compare_genotypes: bool,
    pub sample_index: u64,
    pub phase_sensitive: bool,
    pub chrom_mismatch_policy: ChromMismatchPolicy,
    pub assume_sorted: bool,
}

impl Config {
    pub const fn new(
        match_mode: MatchMode,
        pass_only: bool,
        compare_genotypes: bool,
        sample_index: u64,
        phase_sensitive: bool,
        chrom_mismatch_policy: ChromMismatchPolicy,
    ) -> Self {
        Self {
            match_mode,
            pass_only,
            compare_genotypes,
            sample_index,
            phase_sensitive,
            chrom_mismatch_policy,
            assume_sorted: false,
        }
    }

    /// Enable or disable opt-in coordinate-sorted streaming mode (`assumeSorted`).
    pub const fn with_assume_sorted(mut self, assume_sorted: bool) -> Self {
        self.assume_sorted = assume_sorted;
        self
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            match_mode: MatchMode::ExactAllele,
            pass_only: false,
            compare_genotypes: true,
            sample_index: 0,
            phase_sensitive: false,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            assume_sorted: false,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Enforced independently per
/// input port (`truth` and `query`) to bound memory without changing scientific
/// results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single VCF input line.
    pub max_line_bytes: usize,
    /// Maximum number of VCF data records permitted per input port (`truth` or `query`).
    pub max_records: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = VcfIoLimits::DEFAULT_MAX_LINE_BYTES;
    pub const DEFAULT_MAX_RECORDS: usize = VcfIoLimits::DEFAULT_MAX_RECORDS;

    pub const fn new(max_line_bytes: usize, max_records: usize) -> Self {
        Self {
            max_line_bytes,
            max_records,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_LINE_BYTES, Self::DEFAULT_MAX_RECORDS)
    }
}

/// Per-chromosome exact concordance breakdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromConcordance {
    pub chrom: String,
    pub true_positives: u64,
    pub false_positives: u64,
    pub false_negatives: u64,
}

/// Single-sample genotype concordance counts over matched (`truePositives`) variants.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GenotypeStats {
    pub compared: u64,
    pub concordant: u64,
    pub discordant: u64,
    pub missing: u64,
}

impl GenotypeStats {
    /// Derived genotype concordance rate (`concordant / compared`), or `None`
    /// when `compared == 0`.
    pub fn concordance_rate(&self) -> Option<f64> {
        if self.compared == 0 {
            None
        } else {
            Some(self.concordant as f64 / self.compared as f64)
        }
    }
}

/// Exact VCF concordance report produced by `moonwater.vcf-concordance` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConcordanceReport {
    pub match_mode: MatchMode,
    pub truth_count: u64,
    pub query_count: u64,
    pub true_positives: u64,
    pub false_positives: u64,
    pub false_negatives: u64,
    pub by_chrom: Vec<ChromConcordance>,
    pub genotype_stats: Option<GenotypeStats>,
}

impl ConcordanceReport {
    /// Derived precision (`TP / (TP + FP)`), or `None` when `TP + FP == 0`.
    pub fn precision(&self) -> Option<f64> {
        let den = u128::from(self.true_positives) + u128::from(self.false_positives);
        if den == 0 {
            None
        } else {
            Some(self.true_positives as f64 / den as f64)
        }
    }

    /// Derived recall (`TP / (TP + FN)`), or `None` when `TP + FN == 0`.
    pub fn recall(&self) -> Option<f64> {
        let den = u128::from(self.true_positives) + u128::from(self.false_negatives);
        if den == 0 {
            None
        } else {
            Some(self.true_positives as f64 / den as f64)
        }
    }

    /// Derived F1 score (`2 * TP / (2 * TP + FP + FN)`), or `None` when `2*TP + FP + FN == 0`.
    pub fn f1(&self) -> Option<f64> {
        let tp2 = u128::from(self.true_positives) * 2;
        let den = tp2 + u128::from(self.false_positives) + u128::from(self.false_negatives);
        if den == 0 {
            None
        } else {
            Some(tp2 as f64 / den as f64)
        }
    }

    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys,
    /// deterministic 6-decimal-place round-half-to-even rates computed via exact
    /// `u128` arithmetic, no insignificant whitespace, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256 + self.by_chrom.len() * 96);
        out.push_str("{\"byChrom\":[");
        for (i, c) in self.by_chrom.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"chrom\":");
            push_json_string(&mut out, &c.chrom);
            let _ = write!(
                out,
                ",\"falseNegatives\":{},\"falsePositives\":{},\"truePositives\":{}}}",
                c.false_negatives, c.false_positives, c.true_positives
            );
        }
        out.push_str("],\"f1\":");
        let tp = u128::from(self.true_positives);
        let fp = u128::from(self.false_positives);
        let fn_ = u128::from(self.false_negatives);
        push_rate_json(&mut out, tp * 2, tp * 2 + fp + fn_);
        let _ = write!(
            out,
            ",\"falseNegatives\":{},\"falsePositives\":{},\"genotypeStats\":",
            self.false_negatives, self.false_positives
        );
        match &self.genotype_stats {
            None => out.push_str("null"),
            Some(gt) => {
                let _ = write!(out, "{{\"compared\":{},\"concordanceRate\":", gt.compared);
                push_rate_json(&mut out, u128::from(gt.concordant), u128::from(gt.compared));
                let _ = write!(
                    out,
                    ",\"concordant\":{},\"discordant\":{},\"missing\":{}}}",
                    gt.concordant, gt.discordant, gt.missing
                );
            }
        }
        out.push_str(",\"matchMode\":");
        push_json_string(&mut out, self.match_mode.as_str());
        out.push_str(",\"precision\":");
        push_rate_json(&mut out, tp, tp + fp);
        let _ = write!(out, ",\"queryCount\":{},\"recall\":", self.query_count);
        push_rate_json(&mut out, tp, tp + fn_);
        let _ = write!(
            out,
            ",\"truePositives\":{},\"truthCount\":{}}}",
            self.true_positives, self.truth_count
        );
        out.into_bytes()
    }

    /// Serialize as canonical UTF-8 JSON terminated by a single `\n` newline.
    pub fn to_canonical_json_line(&self) -> Vec<u8> {
        let mut bytes = self.to_canonical_json();
        bytes.push(b'\n');
        bytes
    }
}

/// Format an exact rational `num / den` (`0 <= num <= den`) to 6 decimal places
/// using exact `u128` round-half-to-even arithmetic, or `"null"` when `den == 0`.
fn push_rate_json(out: &mut String, num: u128, den: u128) {
    if den == 0 {
        out.push_str("null");
        return;
    }
    const SCALE: u128 = 1_000_000;
    let scaled = num * SCALE;
    let mut q = scaled / den;
    let r = scaled % den;
    let twice_r = r * 2;
    if twice_r > den || (twice_r == den && q % 2 == 1) {
        q += 1;
    }
    let whole = q / SCALE;
    let frac = q % SCALE;
    let _ = write!(out, "{whole}.{frac:06}");
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Structured error returned by `moonwater.vcf-concordance`.
#[derive(Debug)]
pub enum Error {
    /// Malformed VCF 4.x input, compressed input, limit exceeded in `vcfio`, or reader I/O error.
    VcfIo { port: Port, source: VcfIoError },
    /// `compareGenotypes == true`, but the VCF on `port` has `sample_count <= sample_index`.
    MissingSample {
        port: Port,
        sample_index: u64,
        sample_count: usize,
    },
    /// `truth` and `query` both have `>= 1` included variant, share 0 exact chromosomes,
    /// and at least one pair matches after canonical contig normalization under
    /// [`ChromMismatchPolicy::Reject`].
    ChromNamingMismatch {
        truth_chrom: String,
        query_chrom: String,
    },
    /// `assumeSorted == true`, but a data record on `port` violates non-decreasing
    /// ASCII `(CHROM, POS)` order.
    UnsortedInput {
        port: Port,
        line: u64,
        record: u64,
        prev_chrom: String,
        prev_pos: u64,
        chrom: String,
        pos: u64,
    },
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// Exact integer counter overflowed `u64`.
    Overflow,
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::VcfIo { source, .. } => source.is_limit(),
            Error::MissingSample { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::UnsortedInput { .. }
            | Error::InvalidConfig(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::VcfIo { port, source } => write!(f, "port `{port}`: {source}"),
            Error::MissingSample {
                port,
                sample_index,
                sample_count,
            } => write!(
                f,
                "port `{port}`: missing sample at index {sample_index} (VCF declares {sample_count} sample column(s); set compareGenotypes to false or choose a valid sampleIndex)"
            ),
            Error::ChromNamingMismatch {
                truth_chrom,
                query_chrom,
            } => write!(
                f,
                "chromosome naming mismatch: truth and query share 0 exact chromosomes, \
                 but truth `{truth_chrom}` and query `{query_chrom}` match after canonical normalization \
                 (harmonize contig names or set chromMismatchPolicy to `ignore`)"
            ),
            Error::UnsortedInput {
                port,
                line,
                record,
                prev_chrom,
                prev_pos,
                chrom,
                pos,
            } => write!(
                f,
                "port `{port}`: unsorted input at line {line} (record {record}): \
                 `{chrom}:{pos}` precedes previous `{prev_chrom}:{prev_pos}` \
                 (inputs must be sorted in non-decreasing ASCII (CHROM, POS) order when assumeSorted is true)"
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "variant counter overflowed u64"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::VcfIo { source, .. } => Some(source),
            Error::MissingSample { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::UnsortedInput { .. }
            | Error::InvalidConfig(_)
            | Error::Overflow => None,
        }
    }
}

/// Deterministic canonical contig normalization used by the
/// [`ChromMismatchPolicy::Reject`] silent-mismatch guardrail.
///
/// 1. ASCII-lowercase `chrom`.
/// 2. If the lowercased string starts with `"chr"` and has length `> 3`, strip
///    the leading `"chr"`.
/// 3. Normalize mitochondrial alias `"mt"` to `"m"` so `"chrM"`, `"M"`, `"MT"`,
///    and `"chrMT"` all map to `"m"`.
pub fn normalize_chrom(chrom: &str) -> String {
    let lower = chrom.to_ascii_lowercase();
    let stripped = if lower.len() > 3 && lower.starts_with("chr") {
        &lower[3..]
    } else {
        lower.as_str()
    };
    if stripped == "mt" {
        "m".to_string()
    } else {
        stripped.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum VariantKey {
    ExactAllele {
        chrom: String,
        pos: u64,
        ref_upper: String,
        alt_upper: String,
    },
    SitePos {
        chrom: String,
        pos: u64,
    },
}

impl VariantKey {
    fn chrom(&self) -> &str {
        match self {
            VariantKey::ExactAllele { chrom, .. } => chrom,
            VariantKey::SitePos { chrom, .. } => chrom,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum AlleleRole {
    Ref,
    TargetAlt,
    OtherAlt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GenotypeState {
    NotCompared,
    Missing,
    ExactUnphased(Vec<AlleleRole>),
    ExactPhased {
        seps: Vec<u8>,
        roles: Vec<AlleleRole>,
    },
    SiteUnphased(Vec<String>),
    SitePhased {
        seps: Vec<u8>,
        alleles: Vec<String>,
    },
}

struct ParsedGt {
    alleles: Vec<usize>,
    seps: Vec<u8>,
}

fn parse_gt_from_line(raw_line: &[u8], sample_index: usize) -> Option<ParsedGt> {
    let mut format_col: Option<&[u8]> = None;
    let mut sample_col: Option<&[u8]> = None;
    let target_col = 9usize.checked_add(sample_index)?;

    for (idx, col) in raw_line.split(|&b| b == b'\t').enumerate() {
        if idx == 8 {
            format_col = Some(col);
        } else if idx == target_col {
            sample_col = Some(col);
            break;
        }
    }

    let format_col = format_col?;
    let sample_col = sample_col?;
    let gt_idx = format_col
        .split(|&b| b == b':')
        .position(|field| field == b"GT")?;
    let gt_raw = sample_col.split(|&b| b == b':').nth(gt_idx)?;

    parse_gt_token(gt_raw)
}

fn parse_gt_token(gt_raw: &[u8]) -> Option<ParsedGt> {
    if gt_raw.is_empty() || gt_raw == b"." {
        return None;
    }

    let mut alleles = Vec::with_capacity(2);
    let mut seps = Vec::with_capacity(1);
    let mut start = 0usize;

    for (i, &b) in gt_raw.iter().enumerate() {
        if b == b'/' || b == b'|' {
            let tok = &gt_raw[start..i];
            alleles.push(parse_allele_index(tok)?);
            seps.push(b);
            start = i + 1;
        }
    }
    let last_tok = &gt_raw[start..];
    alleles.push(parse_allele_index(last_tok)?);

    Some(ParsedGt { alleles, seps })
}

fn parse_allele_index(tok: &[u8]) -> Option<usize> {
    if tok.is_empty() || tok == b"." {
        return None;
    }
    let mut val: usize = 0;
    for &b in tok {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add(usize::from(b - b'0'))?;
    }
    Some(val)
}

fn classify_exact_allele_gt(
    parsed: Option<&ParsedGt>,
    a_idx: usize,
    phase_sensitive: bool,
) -> GenotypeState {
    let Some(gt) = parsed else {
        return GenotypeState::Missing;
    };

    let map_role = |idx: usize| -> AlleleRole {
        if idx == 0 {
            AlleleRole::Ref
        } else if idx == a_idx {
            AlleleRole::TargetAlt
        } else {
            AlleleRole::OtherAlt
        }
    };

    if phase_sensitive {
        let roles = gt.alleles.iter().copied().map(map_role).collect();
        GenotypeState::ExactPhased {
            seps: gt.seps.clone(),
            roles,
        }
    } else {
        let mut roles: Vec<AlleleRole> = gt.alleles.iter().copied().map(map_role).collect();
        roles.sort_unstable();
        GenotypeState::ExactUnphased(roles)
    }
}

fn classify_site_pos_gt(
    parsed: Option<&ParsedGt>,
    ref_upper: &str,
    alts_upper: &[String],
    phase_sensitive: bool,
) -> GenotypeState {
    let Some(gt) = parsed else {
        return GenotypeState::Missing;
    };

    let mut resolved = Vec::with_capacity(gt.alleles.len());
    for &idx in &gt.alleles {
        if idx == 0 {
            resolved.push(ref_upper.to_string());
        } else if let Some(alt) = alts_upper.get(idx - 1) {
            if alt == "." {
                return GenotypeState::Missing;
            }
            resolved.push(alt.clone());
        } else {
            return GenotypeState::Missing;
        }
    }

    if phase_sensitive {
        GenotypeState::SitePhased {
            seps: gt.seps.clone(),
            alleles: resolved,
        }
    } else {
        resolved.sort();
        GenotypeState::SiteUnphased(resolved)
    }
}

fn check_sample_availability(
    port: Port,
    sample_count: usize,
    config: &Config,
) -> Result<usize, Error> {
    if config.compare_genotypes {
        if (sample_count as u64) <= config.sample_index {
            return Err(Error::MissingSample {
                port,
                sample_index: config.sample_index,
                sample_count,
            });
        }
        Ok(config.sample_index as usize)
    } else {
        Ok(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum PosKey {
    ExactAllele {
        ref_upper: String,
        alt_upper: String,
    },
    SitePos,
}

#[derive(Default)]
struct SortOrderTracker {
    prev_chrom: String,
    prev_pos: u64,
    has_prev: bool,
}

impl SortOrderTracker {
    fn observe(
        &mut self,
        port: Port,
        line: u64,
        record: u64,
        chrom: &str,
        pos: u64,
    ) -> Result<(), Error> {
        if self.has_prev {
            let ord = self
                .prev_chrom
                .as_bytes()
                .cmp(chrom.as_bytes())
                .then_with(|| self.prev_pos.cmp(&pos));
            if ord == Ordering::Greater {
                return Err(Error::UnsortedInput {
                    port,
                    line,
                    record,
                    prev_chrom: self.prev_chrom.clone(),
                    prev_pos: self.prev_pos,
                    chrom: chrom.to_string(),
                    pos,
                });
            }
        }
        if !self.has_prev || self.prev_chrom.as_str() != chrom {
            self.prev_chrom.clear();
            self.prev_chrom.push_str(chrom);
        }
        self.prev_pos = pos;
        self.has_prev = true;
        Ok(())
    }
}

#[derive(Default)]
struct ConcordanceAccumulator {
    per_chrom: BTreeMap<String, (u64, u64, u64)>,
    true_positives: u64,
    false_positives: u64,
    false_negatives: u64,
    gt_concordant: u64,
    gt_discordant: u64,
    gt_missing: u64,
}

impl ConcordanceAccumulator {
    fn chrom_entry(&mut self, chrom: &str) -> &mut (u64, u64, u64) {
        if !self.per_chrom.contains_key(chrom) {
            self.per_chrom.insert(chrom.to_string(), (0, 0, 0));
        }
        self.per_chrom
            .get_mut(chrom)
            .expect("chrom entry was just ensured")
    }

    fn record_tp(
        &mut self,
        chrom: &str,
        compare_genotypes: bool,
        truth_gt: &GenotypeState,
        query_gt: &GenotypeState,
    ) -> Result<(), Error> {
        self.true_positives = self.true_positives.checked_add(1).ok_or(Error::Overflow)?;
        let entry = self.chrom_entry(chrom);
        entry.0 = entry.0.checked_add(1).ok_or(Error::Overflow)?;

        if compare_genotypes {
            if *truth_gt == GenotypeState::Missing || *query_gt == GenotypeState::Missing {
                self.gt_missing = self.gt_missing.checked_add(1).ok_or(Error::Overflow)?;
            } else if truth_gt == query_gt {
                self.gt_concordant = self.gt_concordant.checked_add(1).ok_or(Error::Overflow)?;
            } else {
                self.gt_discordant = self.gt_discordant.checked_add(1).ok_or(Error::Overflow)?;
            }
        }
        Ok(())
    }

    fn record_fp(&mut self, chrom: &str, count: u64) -> Result<(), Error> {
        if count == 0 {
            return Ok(());
        }
        self.false_positives = self
            .false_positives
            .checked_add(count)
            .ok_or(Error::Overflow)?;
        let entry = self.chrom_entry(chrom);
        entry.1 = entry.1.checked_add(count).ok_or(Error::Overflow)?;
        Ok(())
    }

    fn record_fn(&mut self, chrom: &str, count: u64) -> Result<(), Error> {
        if count == 0 {
            return Ok(());
        }
        self.false_negatives = self
            .false_negatives
            .checked_add(count)
            .ok_or(Error::Overflow)?;
        let entry = self.chrom_entry(chrom);
        entry.2 = entry.2.checked_add(count).ok_or(Error::Overflow)?;
        Ok(())
    }

    fn into_report(self, config: &Config) -> Result<ConcordanceReport, Error> {
        let truth_count = self
            .true_positives
            .checked_add(self.false_negatives)
            .ok_or(Error::Overflow)?;
        let query_count = self
            .true_positives
            .checked_add(self.false_positives)
            .ok_or(Error::Overflow)?;

        let by_chrom = self
            .per_chrom
            .into_iter()
            .map(|(chrom, (tp, fp, fn_))| ChromConcordance {
                chrom,
                true_positives: tp,
                false_positives: fp,
                false_negatives: fn_,
            })
            .collect();

        let genotype_stats = if config.compare_genotypes {
            let compared = self
                .gt_concordant
                .checked_add(self.gt_discordant)
                .ok_or(Error::Overflow)?;
            Some(GenotypeStats {
                compared,
                concordant: self.gt_concordant,
                discordant: self.gt_discordant,
                missing: self.gt_missing,
            })
        } else {
            None
        };

        Ok(ConcordanceReport {
            match_mode: config.match_mode,
            truth_count,
            query_count,
            true_positives: self.true_positives,
            false_positives: self.false_positives,
            false_negatives: self.false_negatives,
            by_chrom,
            genotype_stats,
        })
    }
}

struct ParsedCallset {
    variants: HashMap<VariantKey, GenotypeState>,
    chroms: BTreeSet<String>,
}

fn read_callset<R: BufRead>(
    reader_in: R,
    port: Port,
    config: &Config,
    limits: &Limits,
) -> Result<ParsedCallset, Error> {
    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut reader = VcfReader::with_limits(reader_in, vcf_limits)
        .map_err(|source| Error::VcfIo { port, source })?;

    let sample_idx_usize = check_sample_availability(port, reader.header().sample_count, config)?;

    let mut variants: HashMap<VariantKey, GenotypeState> = HashMap::new();
    let mut chroms: BTreeSet<String> = BTreeSet::new();
    let mut record = VcfRecord::default();

    while reader
        .read_record(&mut record)
        .map_err(|source| Error::VcfIo { port, source })?
    {
        if config.pass_only && !record.is_pass() {
            continue;
        }
        if record.alt_raw == "." {
            continue;
        }

        let parsed_gt = if config.compare_genotypes {
            parse_gt_from_line(reader.last_line(), sample_idx_usize)
        } else {
            None
        };

        match config.match_mode {
            MatchMode::ExactAllele => {
                let mut ref_upper: Option<String> = None;
                for (zero_idx, alt) in record.alt_alleles().enumerate() {
                    if alt == "." {
                        continue;
                    }
                    let a_idx = zero_idx + 1;
                    let ref_u = ref_upper
                        .get_or_insert_with(|| record.ref_allele.to_ascii_uppercase())
                        .clone();
                    let key = VariantKey::ExactAllele {
                        chrom: record.chrom.clone(),
                        pos: record.pos,
                        ref_upper: ref_u,
                        alt_upper: alt.to_ascii_uppercase(),
                    };
                    if !chroms.contains(record.chrom.as_str()) {
                        chroms.insert(record.chrom.clone());
                    }
                    variants.entry(key).or_insert_with(|| {
                        if config.compare_genotypes {
                            classify_exact_allele_gt(
                                parsed_gt.as_ref(),
                                a_idx,
                                config.phase_sensitive,
                            )
                        } else {
                            GenotypeState::NotCompared
                        }
                    });
                }
            }
            MatchMode::SitePos => {
                let has_non_dot_alt = record.alt_alleles().any(|alt| alt != ".");
                if !has_non_dot_alt {
                    continue;
                }
                let key = VariantKey::SitePos {
                    chrom: record.chrom.clone(),
                    pos: record.pos,
                };
                if !chroms.contains(record.chrom.as_str()) {
                    chroms.insert(record.chrom.clone());
                }
                variants.entry(key).or_insert_with(|| {
                    if config.compare_genotypes {
                        let ref_upper = record.ref_allele.to_ascii_uppercase();
                        let alts_upper: Vec<String> = record
                            .alt_alleles()
                            .map(|a| a.to_ascii_uppercase())
                            .collect();
                        classify_site_pos_gt(
                            parsed_gt.as_ref(),
                            &ref_upper,
                            &alts_upper,
                            config.phase_sensitive,
                        )
                    } else {
                        GenotypeState::NotCompared
                    }
                });
            }
        }
    }

    Ok(ParsedCallset { variants, chroms })
}

fn collect_record_into_pos_map(
    record: &VcfRecord,
    raw_line: &[u8],
    config: &Config,
    sample_idx: usize,
    pos_map: &mut HashMap<PosKey, GenotypeState>,
    chroms: &mut BTreeSet<String>,
) {
    if config.pass_only && !record.is_pass() {
        return;
    }
    if record.alt_raw == "." {
        return;
    }

    let parsed_gt = if config.compare_genotypes {
        parse_gt_from_line(raw_line, sample_idx)
    } else {
        None
    };

    match config.match_mode {
        MatchMode::ExactAllele => {
            let mut ref_upper: Option<String> = None;
            for (zero_idx, alt) in record.alt_alleles().enumerate() {
                if alt == "." {
                    continue;
                }
                let a_idx = zero_idx + 1;
                let ref_u = ref_upper
                    .get_or_insert_with(|| record.ref_allele.to_ascii_uppercase())
                    .clone();
                let key = PosKey::ExactAllele {
                    ref_upper: ref_u,
                    alt_upper: alt.to_ascii_uppercase(),
                };
                if !chroms.contains(record.chrom.as_str()) {
                    chroms.insert(record.chrom.clone());
                }
                pos_map.entry(key).or_insert_with(|| {
                    if config.compare_genotypes {
                        classify_exact_allele_gt(parsed_gt.as_ref(), a_idx, config.phase_sensitive)
                    } else {
                        GenotypeState::NotCompared
                    }
                });
            }
        }
        MatchMode::SitePos => {
            if !record.alt_alleles().any(|alt| alt != ".") {
                return;
            }
            if !chroms.contains(record.chrom.as_str()) {
                chroms.insert(record.chrom.clone());
            }
            pos_map.entry(PosKey::SitePos).or_insert_with(|| {
                if config.compare_genotypes {
                    let ref_upper = record.ref_allele.to_ascii_uppercase();
                    let alts_upper: Vec<String> = record
                        .alt_alleles()
                        .map(|a| a.to_ascii_uppercase())
                        .collect();
                    classify_site_pos_gt(
                        parsed_gt.as_ref(),
                        &ref_upper,
                        &alts_upper,
                        config.phase_sensitive,
                    )
                } else {
                    GenotypeState::NotCompared
                }
            });
        }
    }
}

struct SortedVcfCursor<R> {
    reader: VcfReader<R>,
    port: Port,
    record: VcfRecord,
    has_record: bool,
    sort_tracker: SortOrderTracker,
}

impl<R: BufRead> SortedVcfCursor<R> {
    fn new(reader: VcfReader<R>, port: Port) -> Self {
        Self {
            reader,
            port,
            record: VcfRecord::default(),
            has_record: false,
            sort_tracker: SortOrderTracker::default(),
        }
    }

    fn coord(&self) -> Option<(&str, u64)> {
        if self.has_record {
            Some((self.record.chrom.as_str(), self.record.pos))
        } else {
            None
        }
    }

    fn advance(&mut self) -> Result<bool, Error> {
        let ok = self
            .reader
            .read_record(&mut self.record)
            .map_err(|source| Error::VcfIo {
                port: self.port,
                source,
            })?;
        if !ok {
            self.has_record = false;
            return Ok(false);
        }
        self.sort_tracker.observe(
            self.port,
            self.reader.lines_read(),
            self.reader.records_read().saturating_sub(1),
            &self.record.chrom,
            self.record.pos,
        )?;
        self.has_record = true;
        Ok(true)
    }
}

fn check_chrom_mismatch(
    truth_chroms: &BTreeSet<String>,
    query_chroms: &BTreeSet<String>,
) -> Result<(), Error> {
    if truth_chroms.is_empty() || query_chroms.is_empty() {
        return Ok(());
    }
    // Any shared exact chromosome means contig naming matches.
    if truth_chroms.iter().any(|c| query_chroms.contains(c)) {
        return Ok(());
    }

    // Build normalized -> lexicographically smallest query chrom map.
    let mut norm_query: HashMap<String, &str> = HashMap::with_capacity(query_chroms.len());
    for qc in query_chroms {
        norm_query.entry(normalize_chrom(qc)).or_insert(qc.as_str());
    }

    // Because `truth_chroms` is a BTreeSet, the first hit yields the
    // lexicographically smallest `(truth_chrom, query_chrom)` pair.
    for tc in truth_chroms {
        if let Some(&qc) = norm_query.get(&normalize_chrom(tc)) {
            return Err(Error::ChromNamingMismatch {
                truth_chrom: tc.clone(),
                query_chrom: qc.to_string(),
            });
        }
    }

    Ok(())
}

fn compare_vcf_unsorted<Rt: BufRead, Rq: BufRead>(
    truth_reader: Rt,
    query_reader: Rq,
    config: &Config,
    limits: &Limits,
) -> Result<ConcordanceReport, Error> {
    let truth = read_callset(truth_reader, Port::Truth, config, limits)?;
    let query = read_callset(query_reader, Port::Query, config, limits)?;

    if config.chrom_mismatch_policy == ChromMismatchPolicy::Reject {
        check_chrom_mismatch(&truth.chroms, &query.chroms)?;
    }

    let mut acc = ConcordanceAccumulator::default();

    for (key, truth_gt) in &truth.variants {
        if let Some(query_gt) = query.variants.get(key) {
            acc.record_tp(key.chrom(), config.compare_genotypes, truth_gt, query_gt)?;
        } else {
            acc.record_fn(key.chrom(), 1)?;
        }
    }

    for key in query.variants.keys() {
        if !truth.variants.contains_key(key) {
            acc.record_fp(key.chrom(), 1)?;
        }
    }

    acc.into_report(config)
}

fn compare_vcf_sorted<Rt: BufRead, Rq: BufRead>(
    truth_reader_in: Rt,
    query_reader_in: Rq,
    config: &Config,
    limits: &Limits,
) -> Result<ConcordanceReport, Error> {
    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);

    let truth_vcf =
        VcfReader::with_limits(truth_reader_in, vcf_limits).map_err(|source| Error::VcfIo {
            port: Port::Truth,
            source,
        })?;
    let truth_sample_idx =
        check_sample_availability(Port::Truth, truth_vcf.header().sample_count, config)?;

    let query_vcf =
        VcfReader::with_limits(query_reader_in, vcf_limits).map_err(|source| Error::VcfIo {
            port: Port::Query,
            source,
        })?;
    let query_sample_idx =
        check_sample_availability(Port::Query, query_vcf.header().sample_count, config)?;

    let mut truth_cursor = SortedVcfCursor::new(truth_vcf, Port::Truth);
    let mut query_cursor = SortedVcfCursor::new(query_vcf, Port::Query);

    truth_cursor.advance()?;
    query_cursor.advance()?;

    let mut truth_chroms: BTreeSet<String> = BTreeSet::new();
    let mut query_chroms: BTreeSet<String> = BTreeSet::new();
    let mut active_chrom = String::new();
    let mut truth_pos_map: HashMap<PosKey, GenotypeState> = HashMap::new();
    let mut query_pos_map: HashMap<PosKey, GenotypeState> = HashMap::new();
    let mut acc = ConcordanceAccumulator::default();

    while truth_cursor.has_record || query_cursor.has_record {
        let (take_truth, take_query) = match (truth_cursor.coord(), query_cursor.coord()) {
            (Some((tc, tp)), Some((qc, qp))) => {
                match tc.as_bytes().cmp(qc.as_bytes()).then_with(|| tp.cmp(&qp)) {
                    Ordering::Less => (true, false),
                    Ordering::Greater => (false, true),
                    Ordering::Equal => (true, true),
                }
            }
            (Some(_), None) => (true, false),
            (None, Some(_)) => (false, true),
            (None, None) => break,
        };

        let active_pos = if take_truth {
            active_chrom.clear();
            active_chrom.push_str(&truth_cursor.record.chrom);
            truth_cursor.record.pos
        } else {
            active_chrom.clear();
            active_chrom.push_str(&query_cursor.record.chrom);
            query_cursor.record.pos
        };

        truth_pos_map.clear();
        query_pos_map.clear();

        if take_truth {
            while truth_cursor.has_record
                && truth_cursor.record.chrom == active_chrom
                && truth_cursor.record.pos == active_pos
            {
                collect_record_into_pos_map(
                    &truth_cursor.record,
                    truth_cursor.reader.last_line(),
                    config,
                    truth_sample_idx,
                    &mut truth_pos_map,
                    &mut truth_chroms,
                );
                truth_cursor.advance()?;
            }
        }

        if take_query {
            while query_cursor.has_record
                && query_cursor.record.chrom == active_chrom
                && query_cursor.record.pos == active_pos
            {
                collect_record_into_pos_map(
                    &query_cursor.record,
                    query_cursor.reader.last_line(),
                    config,
                    query_sample_idx,
                    &mut query_pos_map,
                    &mut query_chroms,
                );
                query_cursor.advance()?;
            }
        }

        if truth_pos_map.is_empty() && query_pos_map.is_empty() {
            continue;
        }

        for (key, truth_gt) in truth_pos_map.drain() {
            if let Some(query_gt) = query_pos_map.remove(&key) {
                acc.record_tp(
                    &active_chrom,
                    config.compare_genotypes,
                    &truth_gt,
                    &query_gt,
                )?;
            } else {
                acc.record_fn(&active_chrom, 1)?;
            }
        }

        if !query_pos_map.is_empty() {
            let fp_here = query_pos_map.len() as u64;
            query_pos_map.clear();
            acc.record_fp(&active_chrom, fp_here)?;
        }
    }

    if config.chrom_mismatch_policy == ChromMismatchPolicy::Reject {
        check_chrom_mismatch(&truth_chroms, &query_chroms)?;
    }

    acc.into_report(config)
}

/// Compare two plain-text VCF 4.x streams (`truth` and `query`) and compute
/// exact variant and optional genotype concordance metrics.
///
/// When `config.assume_sorted == false` (default), accepts unsorted inputs in
/// `O(L_max + K_t + K_q + C)` memory. When `config.assume_sorted == true`,
/// runs a two-cursor merge-join in `O(L_max + K_pos + C)` memory and fails
/// closed with [`Error::UnsortedInput`] if either stream violates
/// non-decreasing ASCII `(CHROM, POS)` order.
pub fn compare_vcf<Rt: BufRead, Rq: BufRead>(
    truth_reader: Rt,
    query_reader: Rq,
    config: &Config,
    limits: &Limits,
) -> Result<ConcordanceReport, Error> {
    if config.assume_sorted {
        compare_vcf_sorted(truth_reader, query_reader, config, limits)
    } else {
        compare_vcf_unsorted(truth_reader, query_reader, config, limits)
    }
}

// ============================================================================
// Push-based incremental streaming (`moonwater-stream-v1`)
// ============================================================================

const VCF_MAGIC_LEN: usize = 6;

fn vcf_looks_compressed(prefix: &[u8]) -> bool {
    const SIGS: [&[u8]; 4] = [
        &[0x1f, 0x8b],                         // gzip
        b"BZh",                                // bzip2
        &[0x28, 0xb5, 0x2f, 0xfd],             // zstd
        &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], // xz
    ];
    SIGS.iter().any(|sig| prefix.starts_with(sig))
}

fn is_valid_fileformat_line(trimmed: &[u8]) -> bool {
    trimmed.strip_prefix(b"##fileformat=").is_some_and(|fmt| {
        fmt.starts_with(b"VCFv")
            && fmt.len() > b"VCFv".len()
            && fmt.iter().all(|&b| (0x21..=0x7E).contains(&b))
    })
}

struct SharedLineFeed {
    inbox: Arc<Mutex<Vec<u8>>>,
    local: Vec<u8>,
    pos: usize,
}

impl SharedLineFeed {
    fn new(inbox: Arc<Mutex<Vec<u8>>>) -> Self {
        Self {
            inbox,
            local: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for SharedLineFeed {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let avail = self.fill_buf()?;
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for SharedLineFeed {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.local.len() {
            self.local.clear();
            self.pos = 0;
            let mut inbox = self
                .inbox
                .lock()
                .expect("vcf-concordance line feed poisoned");
            std::mem::swap(&mut self.local, &mut *inbox);
        }
        Ok(&self.local[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos += amt;
    }
}

struct VcfPortBody {
    inbox: Arc<Mutex<Vec<u8>>>,
    reader: VcfReader<SharedLineFeed>,
    record: VcfRecord,
    pending_line: Vec<u8>,
    sample_idx: usize,
    sort_tracker: SortOrderTracker,
}

enum IncrementalVcfPort {
    Header {
        port: Port,
        vcf_limits: VcfIoLimits,
        prefix: [u8; VCF_MAGIC_LEN],
        prefix_len: usize,
        magic_checked: bool,
        seen_fileformat: bool,
        header_lines: usize,
        header_bytes: usize,
        header_buf: Vec<u8>,
        pending_line: Vec<u8>,
    },
    Body {
        port: Port,
        vcf_limits: VcfIoLimits,
        body: Box<VcfPortBody>,
    },
    Ended,
    Poisoned,
}

impl IncrementalVcfPort {
    fn new(port: Port, limits: &Limits) -> Self {
        Self::Header {
            port,
            vcf_limits: VcfIoLimits::new(limits.max_line_bytes, limits.max_records),
            prefix: [0u8; VCF_MAGIC_LEN],
            prefix_len: 0,
            magic_checked: false,
            seen_fileformat: false,
            header_lines: 0,
            header_bytes: 0,
            header_buf: Vec::new(),
            pending_line: Vec::new(),
        }
    }

    fn drain_body_lines<F>(
        port: Port,
        body: &mut VcfPortBody,
        config: &Config,
        on_record: &mut F,
    ) -> Result<(), Error>
    where
        F: FnMut(&VcfRecord, &[u8], usize) -> Result<(), Error>,
    {
        while body
            .reader
            .read_record(&mut body.record)
            .map_err(|source| Error::VcfIo { port, source })?
        {
            if config.assume_sorted {
                body.sort_tracker.observe(
                    port,
                    body.reader.lines_read(),
                    body.reader.records_read().saturating_sub(1),
                    &body.record.chrom,
                    body.record.pos,
                )?;
            }
            on_record(&body.record, body.reader.last_line(), body.sample_idx)?;
        }
        Ok(())
    }

    fn push<F>(&mut self, mut chunk: &[u8], config: &Config, on_record: &mut F) -> Result<(), Error>
    where
        F: FnMut(&VcfRecord, &[u8], usize) -> Result<(), Error>,
    {
        let state = std::mem::replace(self, Self::Poisoned);
        let next = Self::push_state(state, &mut chunk, config, on_record)?;
        *self = next;
        Ok(())
    }

    fn push_state<F>(
        mut state: Self,
        chunk: &mut &[u8],
        config: &Config,
        on_record: &mut F,
    ) -> Result<Self, Error>
    where
        F: FnMut(&VcfRecord, &[u8], usize) -> Result<(), Error>,
    {
        while !chunk.is_empty() {
            match state {
                Self::Header {
                    port,
                    vcf_limits,
                    mut prefix,
                    mut prefix_len,
                    mut magic_checked,
                    mut seen_fileformat,
                    mut header_lines,
                    mut header_bytes,
                    mut header_buf,
                    mut pending_line,
                } => {
                    let max_line = vcf_limits.max_line_bytes;
                    let mut feed_prefix: Option<[u8; VCF_MAGIC_LEN]> = None;

                    if !magic_checked {
                        let need = VCF_MAGIC_LEN - prefix_len;
                        let take = chunk.len().min(need);
                        prefix[prefix_len..prefix_len + take].copy_from_slice(&chunk[..take]);
                        prefix_len += take;
                        *chunk = &chunk[take..];
                        if prefix_len < VCF_MAGIC_LEN {
                            return Ok(Self::Header {
                                port,
                                vcf_limits,
                                prefix,
                                prefix_len,
                                magic_checked,
                                seen_fileformat,
                                header_lines,
                                header_bytes,
                                header_buf,
                                pending_line,
                            });
                        }
                        if vcf_looks_compressed(&prefix) {
                            let source = VcfReader::with_limits(&prefix[..], vcf_limits)
                                .err()
                                .expect("compressed magic must fail VcfReader");
                            return Err(Error::VcfIo { port, source });
                        }
                        magic_checked = true;
                        feed_prefix = Some(prefix);
                    }

                    let process_header_slice = |mut slice: &[u8],
                                                header_buf: &mut Vec<u8>,
                                                pending_line: &mut Vec<u8>,
                                                seen_fileformat: &mut bool,
                                                header_lines: &mut usize,
                                                header_bytes: &mut usize|
                     -> Result<
                        (usize, Option<Box<VcfPortBody>>),
                        Error,
                    > {
                        let orig_len = slice.len();
                        while !slice.is_empty() {
                            match slice.iter().position(|&b| b == b'\n') {
                                None => {
                                    let exceed = pending_line
                                        .len()
                                        .checked_add(slice.len())
                                        .is_none_or(|n| {
                                            !(n <= max_line
                                                || (max_line < usize::MAX
                                                    && n == max_line + 1
                                                    && slice.last() == Some(&b'\r')))
                                        });
                                    if exceed {
                                        let take = max_line
                                            .saturating_sub(pending_line.len())
                                            .saturating_add(2)
                                            .min(slice.len());
                                        header_buf.extend_from_slice(pending_line);
                                        header_buf.extend_from_slice(&slice[..take]);
                                        let source =
                                            VcfReader::with_limits(&header_buf[..], vcf_limits)
                                                .err()
                                                .expect(
                                                    "oversized header line must fail VcfReader",
                                                );
                                        return Err(Error::VcfIo { port, source });
                                    }
                                    pending_line.extend_from_slice(slice);
                                    return Ok((orig_len, None));
                                }
                                Some(nl) => {
                                    let trailing_cr = (nl > 0 && slice[nl - 1] == b'\r')
                                        || (nl == 0 && pending_line.last() == Some(&b'\r'));
                                    if pending_line
                                        .len()
                                        .checked_add(nl)
                                        .map(|n| n - usize::from(trailing_cr))
                                        .is_none_or(|n| n > max_line)
                                    {
                                        let take = max_line
                                            .saturating_sub(pending_line.len())
                                            .saturating_add(2)
                                            .min(nl);
                                        header_buf.extend_from_slice(pending_line);
                                        header_buf.extend_from_slice(&slice[..take]);
                                        let source =
                                            VcfReader::with_limits(&header_buf[..], vcf_limits)
                                                .err()
                                                .expect(
                                                    "oversized header line must fail VcfReader",
                                                );
                                        return Err(Error::VcfIo { port, source });
                                    }
                                    pending_line.extend_from_slice(&slice[..nl]);
                                    slice = &slice[nl + 1..];

                                    header_buf.extend_from_slice(pending_line);
                                    header_buf.push(b'\n');

                                    let trimmed = pending_line
                                        .strip_suffix(b"\r")
                                        .unwrap_or(pending_line.as_slice());

                                    if !*seen_fileformat {
                                        if trimmed.is_empty() {
                                            pending_line.clear();
                                            continue;
                                        }
                                        if !is_valid_fileformat_line(trimmed) {
                                            let source =
                                                VcfReader::with_limits(&header_buf[..], vcf_limits)
                                                    .err()
                                                    .expect(
                                                        "invalid fileformat must fail VcfReader",
                                                    );
                                            return Err(Error::VcfIo { port, source });
                                        }
                                        *header_lines = header_lines.saturating_add(1);
                                        let line_cost = trimmed.len().saturating_add(1);
                                        let next_bytes = header_bytes.checked_add(line_cost);
                                        *header_bytes = next_bytes.unwrap_or(usize::MAX);
                                        if *header_lines > vcf_limits.max_header_lines
                                            || next_bytes
                                                .is_none_or(|b| b > vcf_limits.max_header_bytes)
                                        {
                                            let source =
                                                VcfReader::with_limits(&header_buf[..], vcf_limits)
                                                    .err()
                                                    .expect("oversized header must fail VcfReader");
                                            return Err(Error::VcfIo { port, source });
                                        }
                                        *seen_fileformat = true;
                                        pending_line.clear();
                                        continue;
                                    }

                                    if trimmed.is_empty() {
                                        let source =
                                            VcfReader::with_limits(&header_buf[..], vcf_limits)
                                                .err()
                                                .expect("empty line in header must fail VcfReader");
                                        return Err(Error::VcfIo { port, source });
                                    }
                                    if trimmed.starts_with(b"##") {
                                        *header_lines = header_lines.saturating_add(1);
                                        let line_cost = trimmed.len().saturating_add(1);
                                        let next_bytes = header_bytes.checked_add(line_cost);
                                        *header_bytes = next_bytes.unwrap_or(usize::MAX);
                                        if *header_lines > vcf_limits.max_header_lines
                                            || next_bytes
                                                .is_none_or(|b| b > vcf_limits.max_header_bytes)
                                        {
                                            let source =
                                                VcfReader::with_limits(&header_buf[..], vcf_limits)
                                                    .err()
                                                    .expect("oversized header must fail VcfReader");
                                            return Err(Error::VcfIo { port, source });
                                        }
                                        pending_line.clear();
                                        continue;
                                    }
                                    if trimmed.starts_with(b"#") {
                                        pending_line.clear();
                                        let inbox =
                                            Arc::new(Mutex::new(std::mem::take(header_buf)));
                                        let feed = SharedLineFeed::new(Arc::clone(&inbox));
                                        let reader = VcfReader::with_limits(feed, vcf_limits)
                                            .map_err(|source| Error::VcfIo { port, source })?;
                                        let sample_idx = check_sample_availability(
                                            port,
                                            reader.header().sample_count,
                                            config,
                                        )?;
                                        return Ok((
                                            orig_len - slice.len(),
                                            Some(Box::new(VcfPortBody {
                                                inbox,
                                                reader,
                                                record: VcfRecord::default(),
                                                pending_line: Vec::new(),
                                                sample_idx,
                                                sort_tracker: SortOrderTracker::default(),
                                            })),
                                        ));
                                    }

                                    let source =
                                        VcfReader::with_limits(&header_buf[..], vcf_limits)
                                            .err()
                                            .expect("missing #CHROM header must fail VcfReader");
                                    return Err(Error::VcfIo { port, source });
                                }
                            }
                        }
                        Ok((orig_len, None))
                    };

                    if let Some(pref) = feed_prefix {
                        let (consumed, transition) = process_header_slice(
                            &pref[..],
                            &mut header_buf,
                            &mut pending_line,
                            &mut seen_fileformat,
                            &mut header_lines,
                            &mut header_bytes,
                        )?;
                        if let Some(body) = transition {
                            state = Self::Body {
                                port,
                                vcf_limits,
                                body,
                            };
                            let leftover = &pref[consumed..];
                            if !leftover.is_empty() {
                                let mut leftover_slice = leftover;
                                state = Self::push_state(
                                    state,
                                    &mut leftover_slice,
                                    config,
                                    on_record,
                                )?;
                            }
                            continue;
                        }
                    }

                    if !chunk.is_empty() {
                        let (consumed, transition) = process_header_slice(
                            chunk,
                            &mut header_buf,
                            &mut pending_line,
                            &mut seen_fileformat,
                            &mut header_lines,
                            &mut header_bytes,
                        )?;
                        *chunk = &chunk[consumed..];
                        if let Some(body) = transition {
                            state = Self::Body {
                                port,
                                vcf_limits,
                                body,
                            };
                            continue;
                        }
                    }

                    state = Self::Header {
                        port,
                        vcf_limits,
                        prefix,
                        prefix_len,
                        magic_checked,
                        seen_fileformat,
                        header_lines,
                        header_bytes,
                        header_buf,
                        pending_line,
                    };
                }

                Self::Body {
                    port,
                    vcf_limits,
                    mut body,
                } => {
                    let max_line = vcf_limits.max_line_bytes;
                    let bytes = *chunk;
                    *chunk = &[];

                    let tail = if let Some(last_nl) = bytes.iter().rposition(|&b| b == b'\n') {
                        {
                            let mut buf = body
                                .inbox
                                .lock()
                                .expect("vcf-concordance line feed poisoned");
                            buf.extend_from_slice(&body.pending_line);
                            buf.extend_from_slice(&bytes[..=last_nl]);
                        }
                        body.pending_line.clear();
                        Self::drain_body_lines(port, &mut body, config, on_record)?;
                        &bytes[last_nl + 1..]
                    } else {
                        bytes
                    };

                    if !tail.is_empty() {
                        let exceed =
                            body.pending_line
                                .len()
                                .checked_add(tail.len())
                                .is_none_or(|n| {
                                    !(n <= max_line
                                        || (max_line < usize::MAX
                                            && n == max_line + 1
                                            && tail.last() == Some(&b'\r')))
                                });
                        if exceed {
                            let take = max_line
                                .saturating_sub(body.pending_line.len())
                                .saturating_add(2)
                                .min(tail.len());
                            {
                                let mut buf = body
                                    .inbox
                                    .lock()
                                    .expect("vcf-concordance line feed poisoned");
                                buf.extend_from_slice(&body.pending_line);
                                buf.extend_from_slice(&tail[..take]);
                            }
                            body.pending_line.clear();
                            Self::drain_body_lines(port, &mut body, config, on_record)?;
                        } else {
                            body.pending_line.extend_from_slice(tail);
                        }
                    }

                    state = Self::Body {
                        port,
                        vcf_limits,
                        body,
                    };
                }

                Self::Ended | Self::Poisoned => {
                    return Err(Error::InvalidConfig(
                        "streaming VCF port is not active".to_string(),
                    ));
                }
            }
        }
        Ok(state)
    }

    fn end<F>(&mut self, config: &Config, on_record: &mut F) -> Result<(), Error>
    where
        F: FnMut(&VcfRecord, &[u8], usize) -> Result<(), Error>,
    {
        let state = std::mem::replace(self, Self::Poisoned);
        match state {
            Self::Header {
                port,
                vcf_limits,
                prefix,
                prefix_len,
                magic_checked,
                mut header_buf,
                pending_line,
                ..
            } => {
                let raw = if !magic_checked {
                    &prefix[..prefix_len]
                } else {
                    header_buf.extend_from_slice(&pending_line);
                    &header_buf[..]
                };
                let reader = VcfReader::with_limits(raw, vcf_limits)
                    .map_err(|source| Error::VcfIo { port, source })?;
                let _ = check_sample_availability(port, reader.header().sample_count, config)?;
                *self = Self::Ended;
                Ok(())
            }
            Self::Body { port, mut body, .. } => {
                if !body.pending_line.is_empty() {
                    {
                        let mut buf = body
                            .inbox
                            .lock()
                            .expect("vcf-concordance line feed poisoned");
                        buf.extend_from_slice(&body.pending_line);
                    }
                    body.pending_line.clear();
                    Self::drain_body_lines(port, &mut body, config, on_record)?;
                }
                *self = Self::Ended;
                Ok(())
            }
            Self::Ended | Self::Poisoned => Err(Error::InvalidConfig(
                "streaming VCF port has already ended or failed".to_string(),
            )),
        }
    }
}

struct TruthEntry {
    gt: GenotypeState,
    matched: bool,
}

enum QueryDedup {
    /// Under `assumeSorted == true`, duplicates within `query` can only occur at
    /// the current `(CHROM, POS)` coordinate, bounding query-side dedup memory to
    /// `O(K_pos)`.
    SortedPos {
        active_chrom: String,
        active_pos: u64,
        has_active: bool,
        seen_at_pos: HashSet<PosKey>,
    },
    /// Under `assumeSorted == false`, matched keys are deduplicated via
    /// `TruthEntry::matched`, and only distinct unmatched FP keys are stored.
    UnsortedFp { seen_fps: HashSet<VariantKey> },
}

fn ingest_truth_record(
    record: &VcfRecord,
    raw_line: &[u8],
    sample_idx: usize,
    config: &Config,
    truth_variants: &mut HashMap<VariantKey, TruthEntry>,
    truth_chroms: &mut BTreeSet<String>,
) -> Result<(), Error> {
    if config.pass_only && !record.is_pass() {
        return Ok(());
    }
    if record.alt_raw == "." {
        return Ok(());
    }

    let parsed_gt = if config.compare_genotypes {
        parse_gt_from_line(raw_line, sample_idx)
    } else {
        None
    };

    match config.match_mode {
        MatchMode::ExactAllele => {
            let mut ref_upper: Option<String> = None;
            for (zero_idx, alt) in record.alt_alleles().enumerate() {
                if alt == "." {
                    continue;
                }
                let a_idx = zero_idx + 1;
                let ref_u = ref_upper
                    .get_or_insert_with(|| record.ref_allele.to_ascii_uppercase())
                    .clone();
                let key = VariantKey::ExactAllele {
                    chrom: record.chrom.clone(),
                    pos: record.pos,
                    ref_upper: ref_u,
                    alt_upper: alt.to_ascii_uppercase(),
                };
                if !truth_chroms.contains(record.chrom.as_str()) {
                    truth_chroms.insert(record.chrom.clone());
                }
                truth_variants.entry(key).or_insert_with(|| TruthEntry {
                    gt: if config.compare_genotypes {
                        classify_exact_allele_gt(parsed_gt.as_ref(), a_idx, config.phase_sensitive)
                    } else {
                        GenotypeState::NotCompared
                    },
                    matched: false,
                });
            }
        }
        MatchMode::SitePos => {
            if !record.alt_alleles().any(|alt| alt != ".") {
                return Ok(());
            }
            let key = VariantKey::SitePos {
                chrom: record.chrom.clone(),
                pos: record.pos,
            };
            if !truth_chroms.contains(record.chrom.as_str()) {
                truth_chroms.insert(record.chrom.clone());
            }
            truth_variants.entry(key).or_insert_with(|| TruthEntry {
                gt: if config.compare_genotypes {
                    let ref_upper = record.ref_allele.to_ascii_uppercase();
                    let alts_upper: Vec<String> = record
                        .alt_alleles()
                        .map(|a| a.to_ascii_uppercase())
                        .collect();
                    classify_site_pos_gt(
                        parsed_gt.as_ref(),
                        &ref_upper,
                        &alts_upper,
                        config.phase_sensitive,
                    )
                } else {
                    GenotypeState::NotCompared
                },
                matched: false,
            });
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn ingest_query_record(
    record: &VcfRecord,
    raw_line: &[u8],
    sample_idx: usize,
    config: &Config,
    truth_variants: &mut HashMap<VariantKey, TruthEntry>,
    query_chroms: &mut BTreeSet<String>,
    query_dedup: &mut QueryDedup,
    acc: &mut ConcordanceAccumulator,
) -> Result<(), Error> {
    if config.pass_only && !record.is_pass() {
        return Ok(());
    }
    if record.alt_raw == "." {
        return Ok(());
    }

    if let QueryDedup::SortedPos {
        active_chrom,
        active_pos,
        has_active,
        seen_at_pos,
    } = query_dedup
    {
        if !*has_active
            || active_chrom.as_str() != record.chrom.as_str()
            || *active_pos != record.pos
        {
            seen_at_pos.clear();
            if !*has_active || active_chrom.as_str() != record.chrom.as_str() {
                active_chrom.clear();
                active_chrom.push_str(&record.chrom);
            }
            *active_pos = record.pos;
            *has_active = true;
        }
    }

    let parsed_gt = if config.compare_genotypes {
        parse_gt_from_line(raw_line, sample_idx)
    } else {
        None
    };

    match config.match_mode {
        MatchMode::ExactAllele => {
            let mut ref_upper: Option<String> = None;
            for (zero_idx, alt) in record.alt_alleles().enumerate() {
                if alt == "." {
                    continue;
                }
                let a_idx = zero_idx + 1;
                let ref_u = ref_upper
                    .get_or_insert_with(|| record.ref_allele.to_ascii_uppercase())
                    .clone();
                let alt_u = alt.to_ascii_uppercase();
                if !query_chroms.contains(record.chrom.as_str()) {
                    query_chroms.insert(record.chrom.clone());
                }

                match query_dedup {
                    QueryDedup::SortedPos { seen_at_pos, .. } => {
                        let pos_key = PosKey::ExactAllele {
                            ref_upper: ref_u.clone(),
                            alt_upper: alt_u.clone(),
                        };
                        if !seen_at_pos.insert(pos_key) {
                            continue;
                        }
                        let key = VariantKey::ExactAllele {
                            chrom: record.chrom.clone(),
                            pos: record.pos,
                            ref_upper: ref_u,
                            alt_upper: alt_u,
                        };
                        if let Some(entry) = truth_variants.get_mut(&key) {
                            entry.matched = true;
                            let query_gt = if config.compare_genotypes {
                                classify_exact_allele_gt(
                                    parsed_gt.as_ref(),
                                    a_idx,
                                    config.phase_sensitive,
                                )
                            } else {
                                GenotypeState::NotCompared
                            };
                            acc.record_tp(
                                &record.chrom,
                                config.compare_genotypes,
                                &entry.gt,
                                &query_gt,
                            )?;
                        } else {
                            acc.record_fp(&record.chrom, 1)?;
                        }
                    }
                    QueryDedup::UnsortedFp { seen_fps } => {
                        let key = VariantKey::ExactAllele {
                            chrom: record.chrom.clone(),
                            pos: record.pos,
                            ref_upper: ref_u,
                            alt_upper: alt_u,
                        };
                        if let Some(entry) = truth_variants.get_mut(&key) {
                            if !entry.matched {
                                entry.matched = true;
                                let query_gt = if config.compare_genotypes {
                                    classify_exact_allele_gt(
                                        parsed_gt.as_ref(),
                                        a_idx,
                                        config.phase_sensitive,
                                    )
                                } else {
                                    GenotypeState::NotCompared
                                };
                                acc.record_tp(
                                    &record.chrom,
                                    config.compare_genotypes,
                                    &entry.gt,
                                    &query_gt,
                                )?;
                            }
                        } else if seen_fps.insert(key) {
                            acc.record_fp(&record.chrom, 1)?;
                        }
                    }
                }
            }
        }
        MatchMode::SitePos => {
            if !record.alt_alleles().any(|alt| alt != ".") {
                return Ok(());
            }
            if !query_chroms.contains(record.chrom.as_str()) {
                query_chroms.insert(record.chrom.clone());
            }

            let compute_site_gt = || {
                if config.compare_genotypes {
                    let ref_upper = record.ref_allele.to_ascii_uppercase();
                    let alts_upper: Vec<String> = record
                        .alt_alleles()
                        .map(|a| a.to_ascii_uppercase())
                        .collect();
                    classify_site_pos_gt(
                        parsed_gt.as_ref(),
                        &ref_upper,
                        &alts_upper,
                        config.phase_sensitive,
                    )
                } else {
                    GenotypeState::NotCompared
                }
            };

            match query_dedup {
                QueryDedup::SortedPos { seen_at_pos, .. } => {
                    if !seen_at_pos.insert(PosKey::SitePos) {
                        return Ok(());
                    }
                    let key = VariantKey::SitePos {
                        chrom: record.chrom.clone(),
                        pos: record.pos,
                    };
                    if let Some(entry) = truth_variants.get_mut(&key) {
                        entry.matched = true;
                        let query_gt = compute_site_gt();
                        acc.record_tp(
                            &record.chrom,
                            config.compare_genotypes,
                            &entry.gt,
                            &query_gt,
                        )?;
                    } else {
                        acc.record_fp(&record.chrom, 1)?;
                    }
                }
                QueryDedup::UnsortedFp { seen_fps } => {
                    let key = VariantKey::SitePos {
                        chrom: record.chrom.clone(),
                        pos: record.pos,
                    };
                    if let Some(entry) = truth_variants.get_mut(&key) {
                        if !entry.matched {
                            entry.matched = true;
                            let query_gt = compute_site_gt();
                            acc.record_tp(
                                &record.chrom,
                                config.compare_genotypes,
                                &entry.gt,
                                &query_gt,
                            )?;
                        }
                    } else if seen_fps.insert(key) {
                        acc.record_fp(&record.chrom, 1)?;
                    }
                }
            }
        }
    }

    Ok(())
}

enum ConcordanceStreamPhase {
    ReceivingTruth {
        config: Config,
        limits: Limits,
        truth_port: IncrementalVcfPort,
        truth_variants: HashMap<VariantKey, TruthEntry>,
        truth_chroms: BTreeSet<String>,
    },
    ReceivingQuery {
        config: Config,
        query_port: IncrementalVcfPort,
        truth_variants: HashMap<VariantKey, TruthEntry>,
        truth_chroms: BTreeSet<String>,
        query_chroms: BTreeSet<String>,
        query_dedup: QueryDedup,
        acc: ConcordanceAccumulator,
    },
    Finished(ConcordanceReport),
    Poisoned,
}

/// Push-based incremental `moonwater.vcf-concordance` session (`moonwater-stream-v1`).
///
/// Streams plain-text VCF 4.x bytes on port `truth` incrementally line-by-line
/// until [`Self::end_truth`], then streams port `query` incrementally line-by-line
/// probing against `truth`'s index until [`Self::end_query`], and emits the exact
/// [`ConcordanceReport`] from [`Self::finish`].
///
/// Produces byte-for-byte identical output to [`compare_vcf`] across arbitrary
/// chunk boundaries and enforces `max_line_bytes`, `max_records`,
/// `missing_sample`, `chrom_naming_mismatch`, and (when `assume_sorted == true`)
/// `unsorted_input`.
pub struct VcfConcordanceStream {
    phase: ConcordanceStreamPhase,
}

impl VcfConcordanceStream {
    /// Construct a push-streaming concordance session.
    pub fn new(config: Config, limits: Limits) -> Self {
        let truth_port = IncrementalVcfPort::new(Port::Truth, &limits);
        Self {
            phase: ConcordanceStreamPhase::ReceivingTruth {
                config,
                limits,
                truth_port,
                truth_variants: HashMap::new(),
                truth_chroms: BTreeSet::new(),
            },
        }
    }

    /// Push a chunk of plain-text VCF 4.x bytes to port `truth`.
    pub fn push_truth(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, ConcordanceStreamPhase::Poisoned);
        match phase {
            ConcordanceStreamPhase::ReceivingTruth {
                config,
                limits,
                mut truth_port,
                mut truth_variants,
                mut truth_chroms,
            } => {
                truth_port.push(chunk, &config, &mut |record, raw_line, sample_idx| {
                    ingest_truth_record(
                        record,
                        raw_line,
                        sample_idx,
                        &config,
                        &mut truth_variants,
                        &mut truth_chroms,
                    )
                })?;
                self.phase = ConcordanceStreamPhase::ReceivingTruth {
                    config,
                    limits,
                    truth_port,
                    truth_variants,
                    truth_chroms,
                };
                Ok(())
            }
            _ => Err(Error::InvalidConfig(
                "cannot push port `truth`: port is not active".to_string(),
            )),
        }
    }

    /// Signal EOF on port `truth` and transition to receiving port `query`.
    pub fn end_truth(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, ConcordanceStreamPhase::Poisoned);
        match phase {
            ConcordanceStreamPhase::ReceivingTruth {
                config,
                limits,
                mut truth_port,
                mut truth_variants,
                mut truth_chroms,
            } => {
                truth_port.end(&config, &mut |record, raw_line, sample_idx| {
                    ingest_truth_record(
                        record,
                        raw_line,
                        sample_idx,
                        &config,
                        &mut truth_variants,
                        &mut truth_chroms,
                    )
                })?;
                let query_port = IncrementalVcfPort::new(Port::Query, &limits);
                let query_dedup = if config.assume_sorted {
                    QueryDedup::SortedPos {
                        active_chrom: String::new(),
                        active_pos: 0,
                        has_active: false,
                        seen_at_pos: HashSet::new(),
                    }
                } else {
                    QueryDedup::UnsortedFp {
                        seen_fps: HashSet::new(),
                    }
                };
                self.phase = ConcordanceStreamPhase::ReceivingQuery {
                    config,
                    query_port,
                    truth_variants,
                    truth_chroms,
                    query_chroms: BTreeSet::new(),
                    query_dedup,
                    acc: ConcordanceAccumulator::default(),
                };
                Ok(())
            }
            _ => Err(Error::InvalidConfig(
                "cannot end port `truth`: port is not active".to_string(),
            )),
        }
    }

    /// Push a chunk of plain-text VCF 4.x bytes to port `query`.
    pub fn push_query(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, ConcordanceStreamPhase::Poisoned);
        match phase {
            ConcordanceStreamPhase::ReceivingQuery {
                config,
                mut query_port,
                mut truth_variants,
                truth_chroms,
                mut query_chroms,
                mut query_dedup,
                mut acc,
            } => {
                query_port.push(chunk, &config, &mut |record, raw_line, sample_idx| {
                    ingest_query_record(
                        record,
                        raw_line,
                        sample_idx,
                        &config,
                        &mut truth_variants,
                        &mut query_chroms,
                        &mut query_dedup,
                        &mut acc,
                    )
                })?;
                self.phase = ConcordanceStreamPhase::ReceivingQuery {
                    config,
                    query_port,
                    truth_variants,
                    truth_chroms,
                    query_chroms,
                    query_dedup,
                    acc,
                };
                Ok(())
            }
            _ => Err(Error::InvalidConfig(
                "cannot push port `query`: port is not active".to_string(),
            )),
        }
    }

    /// Signal EOF on port `query`, validate any trailing record, evaluate the
    /// chromosome-mismatch guardrail, and finalize exact concordance counts.
    pub fn end_query(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, ConcordanceStreamPhase::Poisoned);
        match phase {
            ConcordanceStreamPhase::ReceivingQuery {
                config,
                mut query_port,
                mut truth_variants,
                truth_chroms,
                mut query_chroms,
                mut query_dedup,
                mut acc,
            } => {
                query_port.end(&config, &mut |record, raw_line, sample_idx| {
                    ingest_query_record(
                        record,
                        raw_line,
                        sample_idx,
                        &config,
                        &mut truth_variants,
                        &mut query_chroms,
                        &mut query_dedup,
                        &mut acc,
                    )
                })?;

                if config.chrom_mismatch_policy == ChromMismatchPolicy::Reject {
                    check_chrom_mismatch(&truth_chroms, &query_chroms)?;
                }

                for (key, entry) in &truth_variants {
                    if !entry.matched {
                        acc.record_fn(key.chrom(), 1)?;
                    }
                }

                let report = acc.into_report(&config)?;
                self.phase = ConcordanceStreamPhase::Finished(report);
                Ok(())
            }
            _ => Err(Error::InvalidConfig(
                "cannot end port `query`: port is not active".to_string(),
            )),
        }
    }

    /// Return the final [`ConcordanceReport`] after both `truth` and `query` reached EOF.
    pub fn finish(self) -> Result<ConcordanceReport, Error> {
        match self.phase {
            ConcordanceStreamPhase::Finished(report) => Ok(report),
            _ => Err(Error::InvalidConfig(
                "cannot finish vcf-concordance stream before both `truth` and `query` reach EOF"
                    .to_string(),
            )),
        }
    }
}

/// Parse scientific configuration JSON for `moonwater.vcf-concordance` v1.0.0.
///
/// Accepts a JSON object with optional keys:
/// - `"matchMode"`: `"exact_allele"` | `"site_pos"` (default `"exact_allele"`)
/// - `"passOnly"`: `bool` (default `false`)
/// - `"compareGenotypes"`: `bool` (default `true`)
/// - `"sampleIndex"`: non-negative integer `u64` (default `0`)
/// - `"phaseSensitive"`: `bool` (default `false`)
/// - `"chromMismatchPolicy"`: `"reject"` | `"ignore"` (default `"reject"`)
/// - `"assumeSorted"`: `bool` (default `false`)
///
/// Rejects unknown keys, duplicate keys, wrong JSON types, negative or
/// non-integer numbers, overflow, non-object JSON, invalid UTF-8, and trailing
/// bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut match_mode: Option<MatchMode> = None;
    let mut pass_only: Option<bool> = None;
    let mut compare_genotypes: Option<bool> = None;
    let mut sample_index: Option<u64> = None;
    let mut phase_sensitive: Option<bool> = None;
    let mut chrom_mismatch_policy: Option<ChromMismatchPolicy> = None;
    let mut assume_sorted: Option<bool> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "matchMode" => {
                    if match_mode.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `matchMode`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    match_mode = Some(MatchMode::parse(&raw)?);
                }
                "passOnly" => {
                    if pass_only.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `passOnly`".to_string()));
                    }
                    pass_only = Some(p.parse_bool("passOnly")?);
                }
                "compareGenotypes" => {
                    if compare_genotypes.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `compareGenotypes`".to_string(),
                        ));
                    }
                    compare_genotypes = Some(p.parse_bool("compareGenotypes")?);
                }
                "sampleIndex" => {
                    if sample_index.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `sampleIndex`".to_string(),
                        ));
                    }
                    sample_index = Some(p.parse_u64("sampleIndex")?);
                }
                "phaseSensitive" => {
                    if phase_sensitive.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `phaseSensitive`".to_string(),
                        ));
                    }
                    phase_sensitive = Some(p.parse_bool("phaseSensitive")?);
                }
                "chromMismatchPolicy" => {
                    if chrom_mismatch_policy.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `chromMismatchPolicy`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    chrom_mismatch_policy = Some(ChromMismatchPolicy::parse(&raw)?);
                }
                "assumeSorted" => {
                    if assume_sorted.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `assumeSorted`".to_string(),
                        ));
                    }
                    assume_sorted = Some(p.parse_bool("assumeSorted")?);
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}`"
                    )));
                }
            }
            p.skip_ws();
            match p.peek() {
                Some(b',') => {
                    p.pos += 1;
                }
                Some(b'}') => break,
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in config object".to_string(),
                    ));
                }
            }
        }
    }

    p.expect_byte(b'}')?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing bytes after config object".to_string(),
        ));
    }

    let defaults = Config::default();
    Ok(Config::new(
        match_mode.unwrap_or(defaults.match_mode),
        pass_only.unwrap_or(defaults.pass_only),
        compare_genotypes.unwrap_or(defaults.compare_genotypes),
        sample_index.unwrap_or(defaults.sample_index),
        phase_sensitive.unwrap_or(defaults.phase_sensitive),
        chrom_mismatch_policy.unwrap_or(defaults.chrom_mismatch_policy),
    )
    .with_assume_sorted(assume_sorted.unwrap_or(defaults.assume_sorted)))
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), Error> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{}` in config JSON",
                expected as char
            ))),
        }
    }

    fn parse_bool(&mut self, field: &str) -> Result<bool, Error> {
        let rest = &self.bytes[self.pos..];
        if rest.starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if rest.starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "field `{field}` must be a JSON boolean"
            )))
        }
    }

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(Error::InvalidConfig(format!(
                        "field `{field}` must not have leading zeros"
                    )));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(Error::InvalidConfig(format!(
                    "field `{field}` must be a non-negative JSON integer"
                )));
            }
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be a non-negative JSON integer"
            )));
        }
        let digits = &self.bytes[start..self.pos];
        let mut val: u64 = 0;
        for &b in digits {
            val = val
                .checked_mul(10)
                .and_then(|v| v.checked_add(u64::from(b - b'0')))
                .ok_or_else(|| Error::InvalidConfig(format!("field `{field}` integer overflow")))?;
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.peek().ok_or_else(|| {
                        Error::InvalidConfig("unterminated escape in JSON string".to_string())
                    })?;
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
                            let hex = self.bytes.get(self.pos..self.pos + 4).ok_or_else(|| {
                                Error::InvalidConfig("truncated \\uXXXX escape".to_string())
                            })?;
                            let hex_str = std::str::from_utf8(hex).map_err(|_| {
                                Error::InvalidConfig("invalid \\uXXXX escape".to_string())
                            })?;
                            let code = u32::from_str_radix(hex_str, 16).map_err(|_| {
                                Error::InvalidConfig(format!("invalid \\u escape `\\u{hex_str}`"))
                            })?;
                            self.pos += 4;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                Error::InvalidConfig(format!(
                                    "unsupported scalar U+{code:04X} in config"
                                ))
                            })?;
                            out.push(ch);
                        }
                        other => {
                            return Err(Error::InvalidConfig(format!(
                                "unsupported JSON escape `\\{}`",
                                other as char
                            )));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                _ => {
                    let slice = &self.bytes[self.pos - 1..];
                    let ch = std::str::from_utf8(slice)
                        .ok()
                        .and_then(|s| s.chars().next())
                        .ok_or_else(|| {
                            Error::InvalidConfig("invalid UTF-8 in config string".to_string())
                        })?;
                    self.pos += ch.len_utf8() - 1;
                    out.push(ch);
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_formatting_exact_half_to_even() {
        let fmt = |n: u128, d: u128| {
            let mut s = String::new();
            push_rate_json(&mut s, n, d);
            s
        };
        assert_eq!(fmt(0, 0), "null");
        assert_eq!(fmt(0, 5), "0.000000");
        assert_eq!(fmt(5, 5), "1.000000");
        assert_eq!(fmt(1, 2), "0.500000");
        assert_eq!(fmt(1, 3), "0.333333");
        assert_eq!(fmt(2, 3), "0.666667");
        assert_eq!(fmt(3, 4), "0.750000");
        // Round-half-to-even boundary tests
        assert_eq!(fmt(1, 2_000_000), "0.000000");
        assert_eq!(fmt(3, 2_000_000), "0.000002");
        assert_eq!(fmt(5, 2_000_000), "0.000002");
        assert_eq!(fmt(7, 2_000_000), "0.000004");
        assert_eq!(fmt(1_999_999, 2_000_000), "1.000000");
    }

    #[test]
    fn normalize_chrom_handles_chr_and_mito() {
        assert_eq!(normalize_chrom("chr1"), "1");
        assert_eq!(normalize_chrom("CHR1"), "1");
        assert_eq!(normalize_chrom("1"), "1");
        assert_eq!(normalize_chrom("chrX"), "x");
        assert_eq!(normalize_chrom("chrM"), "m");
        assert_eq!(normalize_chrom("MT"), "m");
        assert_eq!(normalize_chrom("chrMT"), "m");
        assert_eq!(normalize_chrom("chr"), "chr");
    }

    #[test]
    fn parse_config_defaults_and_rejects_malformed() {
        assert_eq!(parse_config(b"{}").unwrap(), Config::default());
        assert!(!Config::default().assume_sorted);

        let full = parse_config(
            br#"{"assumeSorted":true,"chromMismatchPolicy":"ignore","compareGenotypes":false,"matchMode":"site_pos","passOnly":true,"phaseSensitive":true,"sampleIndex":2}"#,
        )
        .unwrap();
        assert_eq!(
            full,
            Config::new(
                MatchMode::SitePos,
                true,
                false,
                2,
                true,
                ChromMismatchPolicy::Ignore
            )
            .with_assume_sorted(true)
        );

        let explicit_false = parse_config(br#"{"assumeSorted":false}"#).unwrap();
        assert_eq!(explicit_false, Config::default());

        for bad in [
            br#""not-obj""#.as_slice(),
            br#"{"unknown":1}"#,
            br#"{"matchMode":"fuzzy"}"#,
            br#"{"chromMismatchPolicy":"warn"}"#,
            br#"{"passOnly":"true"}"#,
            br#"{"assumeSorted":"true"}"#,
            br#"{"assumeSorted":1}"#,
            br#"{"assumeSorted":true,"assumeSorted":false}"#,
            br#"{"sampleIndex":-1}"#,
            br#"{"sampleIndex":1.5}"#,
            br#"{"sampleIndex":01}"#,
            br#"{"passOnly":true,"passOnly":false}"#,
            br#"{} trailing"#,
        ] {
            assert!(
                parse_config(bad).is_err(),
                "expected error for {:?}",
                std::str::from_utf8(bad)
            );
        }
    }

    fn run_stream_chunked(
        truth: &[u8],
        query: &[u8],
        config: &Config,
        limits: &Limits,
        chunk_size: usize,
    ) -> Result<ConcordanceReport, Error> {
        let mut stream = VcfConcordanceStream::new(*config, *limits);
        for chunk in truth.chunks(chunk_size.max(1)) {
            stream.push_truth(chunk)?;
        }
        stream.end_truth()?;
        for chunk in query.chunks(chunk_size.max(1)) {
            stream.push_query(chunk)?;
        }
        stream.end_query()?;
        stream.finish()
    }

    #[test]
    fn sorted_mode_matches_unsorted_byte_for_byte_across_edge_cases() {
        let truth = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n\
                      chr1\t10\t.\tA\tG,C\t90\tPASS\t.\tGT\t0|1\t1/1\n\
                      chr1\t10\t.\tA\tG\t80\tPASS\t.\tGT\t1|1\t0/0\n\
                      chr1\t10\t.\tAT\tA\t70\tLowQual\t.\tGT\t0/1\t0/1\n\
                      chr1\t20\t.\tC\t.\t50\tPASS\t.\tGT\t0/0\t0/0\n\
                      chr1\t20\t.\tG\t.,.\t50\tPASS\t.\tGT\t0/0\t0/0\n\
                      chr1\t30\t.\tT\tA,A\t60\tPASS\t.\tGT\t0/1\t1/1\n\
                      chr10\t5\t.\tG\tT\t95\tPASS\t.\tGT\t./.\t0/1\n\
                      chr2\t100\t.\tC\tT\t40\tLowQual\t.\tGT\t1/1\t1/1\n";
        let query = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n\
                      chr1\t10\t.\tA\tG\t90\tPASS\t.\tGT\t1|0\t1/1\n\
                      chr1\t10\t.\tA\tG\t80\tPASS\t.\tGT\t0|1\t0/0\n\
                      chr1\t10\t.\tAT\tA\t70\tLowQual\t.\tGT\t0/1\t0/1\n\
                      chr1\t15\t.\tG\tA\t60\tPASS\t.\tGT\t0/1\t0/1\n\
                      chr1\t15\t.\tG\tA\t60\tPASS\t.\tGT\t1/1\t1/1\n\
                      chr1\t30\t.\tT\tA\t60\tPASS\t.\tGT\t0/1\t1/1\n\
                      chr10\t5\t.\tG\tT\t95\tPASS\t.\tGT\t0/1\t0/1\n\
                      chr2\t200\t.\tA\tC\t50\tPASS\t.\tGT\t0/1\t0/1\n";

        let header_only =
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\n";

        for (t, q) in [
            (truth.as_slice(), query.as_slice()),
            (header_only.as_slice(), query.as_slice()),
            (truth.as_slice(), header_only.as_slice()),
            (header_only.as_slice(), header_only.as_slice()),
        ] {
            for mode in [MatchMode::ExactAllele, MatchMode::SitePos] {
                for pass_only in [false, true] {
                    for compare_genotypes in [false, true] {
                        for phase_sensitive in [false, true] {
                            for sample_index in [0, 1] {
                                let cfg_unsorted = Config::new(
                                    mode,
                                    pass_only,
                                    compare_genotypes,
                                    sample_index,
                                    phase_sensitive,
                                    ChromMismatchPolicy::Reject,
                                );
                                let cfg_sorted = cfg_unsorted.with_assume_sorted(true);

                                let r_unsorted =
                                    compare_vcf(t, q, &cfg_unsorted, &Limits::default()).unwrap();
                                let r_sorted =
                                    compare_vcf(t, q, &cfg_sorted, &Limits::default()).unwrap();
                                assert_eq!(
                                    r_sorted.to_canonical_json_line(),
                                    r_unsorted.to_canonical_json_line(),
                                    "sorted != unsorted for {cfg_sorted:?}"
                                );

                                for chunk_size in [1, 13, 65536] {
                                    let s_unsorted = run_stream_chunked(
                                        t,
                                        q,
                                        &cfg_unsorted,
                                        &Limits::default(),
                                        chunk_size,
                                    )
                                    .unwrap();
                                    let s_sorted = run_stream_chunked(
                                        t,
                                        q,
                                        &cfg_sorted,
                                        &Limits::default(),
                                        chunk_size,
                                    )
                                    .unwrap();
                                    assert_eq!(
                                        s_unsorted.to_canonical_json_line(),
                                        r_unsorted.to_canonical_json_line()
                                    );
                                    assert_eq!(
                                        s_sorted.to_canonical_json_line(),
                                        r_unsorted.to_canonical_json_line()
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sorted_mode_rejects_unsorted_pos_and_chrom_on_both_ports() {
        let valid = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n\
                      chr2\t20\t.\tC\tT\t50\tPASS\t.\tGT\t1/1\n";
        let unsorted_pos = b"##fileformat=VCFv4.2\n\
                             #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                             chr1\t20\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n\
                             chr1\t10\t.\tC\tT\t50\tLowQual\t.\tGT\t1/1\n";
        let unsorted_chrom = b"##fileformat=VCFv4.2\n\
                               #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                               chr2\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n\
                               chr10\t5\t.\tC\t.\t50\tPASS\t.\tGT\t0/0\n";

        // Even with pass_only=true, out-of-order LowQual or ALT=. records fail closed!
        let cfg = Config {
            pass_only: true,
            assume_sorted: true,
            ..Config::default()
        };

        // Truth out-of-order POS
        let err = compare_vcf(
            unsorted_pos.as_slice(),
            valid.as_slice(),
            &cfg,
            &Limits::default(),
        )
        .unwrap_err();
        assert!(!err.is_limit());
        match err {
            Error::UnsortedInput {
                port,
                line,
                record,
                prev_chrom,
                prev_pos,
                chrom,
                pos,
            } => {
                assert_eq!(port, Port::Truth);
                assert_eq!(line, 4);
                assert_eq!(record, 1);
                assert_eq!(prev_chrom, "chr1");
                assert_eq!(prev_pos, 20);
                assert_eq!(chrom, "chr1");
                assert_eq!(pos, 10);
            }
            other => panic!("expected UnsortedInput on truth POS, got {other:?}"),
        }

        // Query out-of-order POS
        let err = compare_vcf(
            valid.as_slice(),
            unsorted_pos.as_slice(),
            &cfg,
            &Limits::default(),
        )
        .unwrap_err();
        assert!(matches!(
            err,
            Error::UnsortedInput {
                port: Port::Query,
                line: 4,
                record: 1,
                prev_pos: 20,
                pos: 10,
                ..
            }
        ));

        // Truth out-of-order CHROM (ASCII: "chr10" < "chr2")
        let err = compare_vcf(
            unsorted_chrom.as_slice(),
            valid.as_slice(),
            &cfg,
            &Limits::default(),
        )
        .unwrap_err();
        match err {
            Error::UnsortedInput {
                port,
                line,
                record,
                prev_chrom,
                prev_pos,
                chrom,
                pos,
            } => {
                assert_eq!(port, Port::Truth);
                assert_eq!(line, 4);
                assert_eq!(record, 1);
                assert_eq!(prev_chrom, "chr2");
                assert_eq!(prev_pos, 10);
                assert_eq!(chrom, "chr10");
                assert_eq!(pos, 5);
            }
            other => panic!("expected UnsortedInput on truth CHROM, got {other:?}"),
        }

        // Query out-of-order CHROM
        let err = compare_vcf(
            valid.as_slice(),
            unsorted_chrom.as_slice(),
            &cfg,
            &Limits::default(),
        )
        .unwrap_err();
        assert!(matches!(
            err,
            Error::UnsortedInput {
                port: Port::Query,
                line: 4,
                record: 1,
                prev_pos: 10,
                pos: 5,
                ..
            }
        ));

        // Streaming engine enforces identical UnsortedInput on both ports across chunk sizes
        for chunk_size in [1, 13, 65536] {
            let e_t = run_stream_chunked(unsorted_pos, valid, &cfg, &Limits::default(), chunk_size)
                .unwrap_err();
            assert!(matches!(
                e_t,
                Error::UnsortedInput {
                    port: Port::Truth,
                    line: 4,
                    record: 1,
                    ..
                }
            ));
            let e_q =
                run_stream_chunked(valid, unsorted_chrom, &cfg, &Limits::default(), chunk_size)
                    .unwrap_err();
            assert!(matches!(
                e_q,
                Error::UnsortedInput {
                    port: Port::Query,
                    line: 4,
                    record: 1,
                    ..
                }
            ));
        }
    }

    #[test]
    fn sorted_mode_preserves_chrom_mismatch_and_missing_sample_guardrails() {
        let truth = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n";
        let mismatch = b"##fileformat=VCFv4.2\n\
                         #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                         1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n";
        let sites_only = b"##fileformat=VCFv4.2\n\
                           #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                           chr1\t10\t.\tA\tG\t50\tPASS\t.\n";

        let sorted_cfg = Config {
            assume_sorted: true,
            ..Config::default()
        };
        assert!(matches!(
            compare_vcf(
                truth.as_slice(),
                mismatch.as_slice(),
                &sorted_cfg,
                &Limits::default()
            )
            .unwrap_err(),
            Error::ChromNamingMismatch {
                truth_chrom,
                query_chrom
            } if truth_chrom == "chr1" && query_chrom == "1"
        ));
        assert!(matches!(
            compare_vcf(
                sites_only.as_slice(),
                truth.as_slice(),
                &sorted_cfg,
                &Limits::default()
            )
            .unwrap_err(),
            Error::MissingSample {
                port: Port::Truth,
                sample_index: 0,
                sample_count: 0
            }
        ));
        assert!(matches!(
            compare_vcf(
                truth.as_slice(),
                sites_only.as_slice(),
                &sorted_cfg,
                &Limits::default()
            )
            .unwrap_err(),
            Error::MissingSample {
                port: Port::Query,
                sample_index: 0,
                sample_count: 0
            }
        ));
    }

    #[test]
    fn seeded_randomized_sorted_vcfs_match_unsorted_and_stream_byte_for_byte() {
        let mut state: u64 = 0x50A7_ED57_AA12_9835;
        let mut next_u64 = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let chroms = ["chr1", "chr10", "chr2", "chrX"];
        let bases = ["A", "C", "G", "T"];
        let gts = [
            "0/0", "0/1", "1/0", "1/1", "0|1", "1|0", "1/2", "./.", "0/.",
        ];

        for _trial in 0..32 {
            let n_t = (next_u64() % 30) as usize;
            let n_q = (next_u64() % 30) as usize;

            let mut build_sorted_vcf = |n: usize| -> Vec<u8> {
                let mut rows: Vec<(&str, u64, String)> = Vec::with_capacity(n);
                for _ in 0..n {
                    let c = chroms[(next_u64() as usize) % chroms.len()];
                    let pos = 1 + (next_u64() % 15);
                    let r = bases[(next_u64() as usize) % 4];
                    let alt = match next_u64() % 6 {
                        0 => ".".to_string(),
                        1 => {
                            let a1 = bases[(next_u64() as usize) % 4];
                            let a2 = bases[(next_u64() as usize) % 4];
                            format!("{a1},{a2}")
                        }
                        _ => bases[(next_u64() as usize) % 4].to_string(),
                    };
                    let filter = if next_u64() % 3 == 0 {
                        "LowQual"
                    } else {
                        "PASS"
                    };
                    let gt = gts[(next_u64() as usize) % gts.len()];
                    rows.push((
                        c,
                        pos,
                        format!("{c}\t{pos}\t.\t{r}\t{alt}\t50\t{filter}\t.\tGT\t{gt}\n"),
                    ));
                }
                rows.sort_by(|a, b| {
                    a.0.as_bytes()
                        .cmp(b.0.as_bytes())
                        .then_with(|| a.1.cmp(&b.1))
                });
                let mut out = String::from(
                    "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
                );
                for (_, _, line) in rows {
                    out.push_str(&line);
                }
                out.into_bytes()
            };

            let truth = build_sorted_vcf(n_t);
            let query = build_sorted_vcf(n_q);

            for mode in [MatchMode::ExactAllele, MatchMode::SitePos] {
                for pass_only in [false, true] {
                    for phase_sensitive in [false, true] {
                        let cfg_unsorted = Config::new(
                            mode,
                            pass_only,
                            true,
                            0,
                            phase_sensitive,
                            ChromMismatchPolicy::Ignore,
                        );
                        let cfg_sorted = cfg_unsorted.with_assume_sorted(true);

                        let r_unsorted = compare_vcf(
                            truth.as_slice(),
                            query.as_slice(),
                            &cfg_unsorted,
                            &Limits::default(),
                        )
                        .unwrap();
                        let r_sorted = compare_vcf(
                            truth.as_slice(),
                            query.as_slice(),
                            &cfg_sorted,
                            &Limits::default(),
                        )
                        .unwrap();
                        let s_sorted =
                            run_stream_chunked(&truth, &query, &cfg_sorted, &Limits::default(), 13)
                                .unwrap();
                        let s_unsorted = run_stream_chunked(
                            &truth,
                            &query,
                            &cfg_unsorted,
                            &Limits::default(),
                            13,
                        )
                        .unwrap();

                        let expected = r_unsorted.to_canonical_json_line();
                        assert_eq!(r_sorted.to_canonical_json_line(), expected);
                        assert_eq!(s_sorted.to_canonical_json_line(), expected);
                        assert_eq!(s_unsorted.to_canonical_json_line(), expected);
                    }
                }
            }
        }
    }
}
