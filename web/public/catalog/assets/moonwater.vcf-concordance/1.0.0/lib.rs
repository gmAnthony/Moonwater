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

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::{self, Write as _};
use std::io::BufRead;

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

/// Scientific configuration for `moonwater.vcf-concordance` v0.1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub match_mode: MatchMode,
    pub pass_only: bool,
    pub compare_genotypes: bool,
    pub sample_index: u64,
    pub phase_sensitive: bool,
    pub chrom_mismatch_policy: ChromMismatchPolicy,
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
        }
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

/// Exact VCF concordance report produced by `moonwater.vcf-concordance` v0.1.0.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlleleRole {
    Ref,
    TargetAlt,
    OtherAlt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GenotypeState {
    NotCompared,
    Missing,
    ExactUnphased(UnphasedExactClass),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnphasedExactClass {
    HomRef,
    Het,
    HomAlt,
    Other,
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
    } else if gt.alleles.len() == 2 {
        let r1 = map_role(gt.alleles[0]);
        let r2 = map_role(gt.alleles[1]);
        let class = match (r1, r2) {
            (AlleleRole::Ref, AlleleRole::Ref) => UnphasedExactClass::HomRef,
            (AlleleRole::Ref, AlleleRole::TargetAlt) | (AlleleRole::TargetAlt, AlleleRole::Ref) => {
                UnphasedExactClass::Het
            }
            (AlleleRole::TargetAlt, AlleleRole::TargetAlt) => UnphasedExactClass::HomAlt,
            _ => UnphasedExactClass::Other,
        };
        GenotypeState::ExactUnphased(class)
    } else {
        GenotypeState::ExactUnphased(UnphasedExactClass::Other)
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

    let sample_count = reader.header().sample_count;
    let sample_idx_usize = if config.compare_genotypes {
        if (sample_count as u64) <= config.sample_index {
            return Err(Error::MissingSample {
                port,
                sample_index: config.sample_index,
                sample_count,
            });
        }
        config.sample_index as usize
    } else {
        0
    };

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
                    chroms.insert(record.chrom.clone());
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
                chroms.insert(record.chrom.clone());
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

/// Compare two plain-text VCF 4.x streams (`truth` and `query`) and compute
/// exact variant and optional genotype concordance metrics.
pub fn compare_vcf<Rt: BufRead, Rq: BufRead>(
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

    let mut per_chrom: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    let mut true_positives: u64 = 0;
    let mut false_negatives: u64 = 0;
    let mut false_positives: u64 = 0;

    let mut gt_concordant: u64 = 0;
    let mut gt_discordant: u64 = 0;
    let mut gt_missing: u64 = 0;

    for (key, truth_gt) in &truth.variants {
        if let Some(query_gt) = query.variants.get(key) {
            true_positives = true_positives.checked_add(1).ok_or(Error::Overflow)?;
            let entry = per_chrom
                .entry(key.chrom().to_string())
                .or_insert((0, 0, 0));
            entry.0 = entry.0.checked_add(1).ok_or(Error::Overflow)?;

            if config.compare_genotypes {
                if *truth_gt == GenotypeState::Missing || *query_gt == GenotypeState::Missing {
                    gt_missing = gt_missing.checked_add(1).ok_or(Error::Overflow)?;
                } else if truth_gt == query_gt {
                    gt_concordant = gt_concordant.checked_add(1).ok_or(Error::Overflow)?;
                } else {
                    gt_discordant = gt_discordant.checked_add(1).ok_or(Error::Overflow)?;
                }
            }
        } else {
            false_negatives = false_negatives.checked_add(1).ok_or(Error::Overflow)?;
            let entry = per_chrom
                .entry(key.chrom().to_string())
                .or_insert((0, 0, 0));
            entry.2 = entry.2.checked_add(1).ok_or(Error::Overflow)?;
        }
    }

    for key in query.variants.keys() {
        if !truth.variants.contains_key(key) {
            false_positives = false_positives.checked_add(1).ok_or(Error::Overflow)?;
            let entry = per_chrom
                .entry(key.chrom().to_string())
                .or_insert((0, 0, 0));
            entry.1 = entry.1.checked_add(1).ok_or(Error::Overflow)?;
        }
    }

    let truth_count = true_positives
        .checked_add(false_negatives)
        .ok_or(Error::Overflow)?;
    let query_count = true_positives
        .checked_add(false_positives)
        .ok_or(Error::Overflow)?;

    let by_chrom = per_chrom
        .into_iter()
        .map(|(chrom, (tp, fp, fn_))| ChromConcordance {
            chrom,
            true_positives: tp,
            false_positives: fp,
            false_negatives: fn_,
        })
        .collect();

    let genotype_stats = if config.compare_genotypes {
        let compared = gt_concordant
            .checked_add(gt_discordant)
            .ok_or(Error::Overflow)?;
        Some(GenotypeStats {
            compared,
            concordant: gt_concordant,
            discordant: gt_discordant,
            missing: gt_missing,
        })
    } else {
        None
    };

    Ok(ConcordanceReport {
        match_mode: config.match_mode,
        truth_count,
        query_count,
        true_positives,
        false_positives,
        false_negatives,
        by_chrom,
        genotype_stats,
    })
}

/// Parse scientific configuration JSON for `moonwater.vcf-concordance` v0.1.0.
///
/// Accepts a JSON object with optional keys:
/// - `"matchMode"`: `"exact_allele"` | `"site_pos"` (default `"exact_allele"`)
/// - `"passOnly"`: `bool` (default `false`)
/// - `"compareGenotypes"`: `bool` (default `true`)
/// - `"sampleIndex"`: non-negative integer `u64` (default `0`)
/// - `"phaseSensitive"`: `bool` (default `false`)
/// - `"chromMismatchPolicy"`: `"reject"` | `"ignore"` (default `"reject"`)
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
    ))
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
        let full = parse_config(
            br#"{"chromMismatchPolicy":"ignore","compareGenotypes":false,"matchMode":"site_pos","passOnly":true,"phaseSensitive":true,"sampleIndex":2}"#,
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
        );

        for bad in [
            br#""not-obj""#.as_slice(),
            br#"{"unknown":1}"#,
            br#"{"matchMode":"fuzzy"}"#,
            br#"{"chromMismatchPolicy":"warn"}"#,
            br#"{"passOnly":"true"}"#,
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
}
