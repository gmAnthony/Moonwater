//! Moonwater Microtool: `moonwater.vcf-filter`
//! Version: `1.0.0`
//! Contract: `specs/tools/vcf-filter-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-vcfio` (internal, 0 external dependencies)
//! Data-flow: `O(1)-streaming`; inputs `variants` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `filtering`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_vcf_filter::{filter_vcf, Config, Limits, MissingQualPolicy, VariantType};
//!
//! let vcf: &[u8] = b"##fileformat=VCFv4.2\n\
//!                    #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
//!                    chr1\t10\trs1\tA\tG\t50\tPASS\t.\n\
//!                    chr1\t20\trs2\tC\tT\t29.9999999999999999\tPASS\t.\n\
//!                    chr1\t30\trs3\tA\tG,T\t80\tPASS\t.\n";
//! let config = Config {
//!     pass_only: true,
//!     biallelic_only: true,
//!     variant_type: VariantType::Snp,
//!     min_qual: 30,
//!     missing_qual_policy: MissingQualPolicy::Drop,
//!     chrom: String::new(),
//!     ..Config::default()
//! };
//! let mut out = Vec::new();
//! let report = filter_vcf(vcf, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.records_read, 3);
//! assert_eq!(report.records_kept, 1);
//! assert_eq!(report.records_dropped, 2);
//! assert_eq!(
//!     out,
//!     b"##fileformat=VCFv4.2\n\
//!       #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
//!       chr1\t10\trs1\tA\tG\t50\tPASS\t.\n"
//! );
//! # Ok::<(), moonwater_vcf_filter::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::sync::{Arc, Mutex};

use moonwater_vcfio::{Error as VcfIoError, Limits as VcfIoLimits, VcfReader, VcfRecord};

/// Strict/pure site variant type filter.
///
/// When not [`VariantType::All`], every comma-separated `ALT` allele in a record
/// must classify into the requested allele class under `moonwater.vcf-stats` rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariantType {
    All,
    Snp,
    Indel,
    Mnp,
    Other,
}

impl VariantType {
    pub const fn as_str(self) -> &'static str {
        match self {
            VariantType::All => "all",
            VariantType::Snp => "snp",
            VariantType::Indel => "indel",
            VariantType::Mnp => "mnp",
            VariantType::Other => "other",
        }
    }
}

/// Explicit policy for records with missing `QUAL` (`"."`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingQualPolicy {
    Keep,
    Drop,
}

impl MissingQualPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            MissingQualPolicy::Keep => "keep",
            MissingQualPolicy::Drop => "drop",
        }
    }
}

/// Explicit policy when required somatic `FORMAT` fields (`AF`, `AD`) are absent or `.`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingFormatPolicy {
    Drop,
    Keep,
}

impl MissingFormatPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            MissingFormatPolicy::Drop => "drop",
            MissingFormatPolicy::Keep => "keep",
        }
    }
}

/// Fixed-point scale for exact `[0, 1]` VAF thresholds (`10^12`).
const VAF_SCALE: u128 = 1_000_000_000_000;

/// Parse an optional exact `[0, 1]` decimal VAF config threshold into `0..=10^12`.
///
/// Accepts `""` (disabled) or a non-negative ASCII decimal matching
/// `^(?:[0-9]+(?:\.[0-9]+)?|\.[0-9]+)$` with at most 12 fractional digits and value `<= 1`.
fn parse_vaf_threshold(raw: &str, field: &str) -> Result<Option<u128>, Error> {
    if raw.is_empty() {
        return Ok(None);
    }
    let bytes = raw.as_bytes();
    let (int_part, frac_part) = match bytes.iter().position(|&b| b == b'.') {
        Some(pos) => {
            let frac = &bytes[pos + 1..];
            if frac.is_empty() {
                return Err(Error::InvalidConfig(format!(
                    "{field} must be a decimal number in [0, 1] without a trailing dot"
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
    if frac_part.len() > Config::MAX_VAF_FRAC_DIGITS {
        return Err(Error::InvalidConfig(format!(
            "{field} may have at most {} fractional digits",
            Config::MAX_VAF_FRAC_DIGITS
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
    for _ in frac_part.len()..Config::MAX_VAF_FRAC_DIGITS {
        frac_scaled *= 10;
    }
    let scaled = int_val * VAF_SCALE + frac_scaled;
    if scaled > VAF_SCALE {
        return Err(Error::InvalidConfig(format!(
            "{field} must be in the inclusive range [0, 1]"
        )));
    }
    Ok(Some(scaled))
}

/// Scientific configuration for `moonwater.vcf-filter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// When `true`, keep only records where exact `FILTER == "PASS"`.
    pub pass_only: bool,
    /// When `true`, keep only records with exactly one non-`.` alternate allele.
    pub biallelic_only: bool,
    /// Strict/pure site variant class filter.
    pub variant_type: VariantType,
    /// Exact inclusive minimum `QUAL` threshold (`0..=1_000_000_000`).
    pub min_qual: u64,
    /// Explicit policy when `QUAL == "."` (orthogonal to `min_qual`).
    pub missing_qual_policy: MissingQualPolicy,
    /// Optional exact case-sensitive chromosome filter (`""` keeps all chromosomes).
    pub chrom: String,
    /// 0-based sample column index (after `FORMAT`) used when somatic `FORMAT` filters are active.
    pub sample_index: usize,
    /// Optional exact inclusive minimum somatic VAF (`[0, 1]` decimal string; `""` disables).
    pub min_vaf: String,
    /// Optional exact inclusive maximum somatic VAF (`[0, 1]` decimal string; `""` disables).
    pub max_vaf: String,
    /// Exact inclusive minimum alternate-allele read count from `FORMAT/AD` (`0` disables).
    pub min_alt_reads: u64,
    /// Explicit policy when required somatic `FORMAT/AF` or `FORMAT/AD` values are missing (default `Drop`).
    pub missing_format_policy: MissingFormatPolicy,
}

impl Config {
    /// Maximum declared bound for `minQual`.
    pub const MAX_MIN_QUAL: u64 = 1_000_000_000;
    /// Maximum allowed byte length for `chrom`.
    pub const MAX_CHROM_LEN: usize = 256;
    /// Maximum declared bound for `sampleIndex`.
    pub const MAX_SAMPLE_INDEX: usize = 1_000_000;
    /// Maximum declared bound for `minAltReads`.
    pub const MAX_MIN_ALT_READS: u64 = 1_000_000_000;
    /// Maximum allowed fractional decimal digits for `minVaf` / `maxVaf`.
    pub const MAX_VAF_FRAC_DIGITS: usize = 12;

    /// Returns `true` when any somatic `FORMAT/AF` or `FORMAT/AD` filter is enabled.
    pub fn has_somatic_format_filters(&self) -> bool {
        !self.min_vaf.is_empty() || !self.max_vaf.is_empty() || self.min_alt_reads > 0
    }

    /// Validate scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.min_qual > Self::MAX_MIN_QUAL {
            return Err(Error::InvalidConfig(format!(
                "minQual must be from 0 through {}",
                Self::MAX_MIN_QUAL
            )));
        }
        if self.chrom.len() > Self::MAX_CHROM_LEN {
            return Err(Error::InvalidConfig(format!(
                "chrom length must be at most {} bytes",
                Self::MAX_CHROM_LEN
            )));
        }
        if !self.chrom.is_empty()
            && !self
                .chrom
                .as_bytes()
                .iter()
                .all(|&b| (0x21..=0x7E).contains(&b))
        {
            return Err(Error::InvalidConfig(
                "non-empty chrom must contain only printable non-whitespace ASCII (0x21..=0x7E)"
                    .to_string(),
            ));
        }
        if self.sample_index > Self::MAX_SAMPLE_INDEX {
            return Err(Error::InvalidConfig(format!(
                "sampleIndex must be from 0 through {}",
                Self::MAX_SAMPLE_INDEX
            )));
        }
        if self.min_alt_reads > Self::MAX_MIN_ALT_READS {
            return Err(Error::InvalidConfig(format!(
                "minAltReads must be from 0 through {}",
                Self::MAX_MIN_ALT_READS
            )));
        }
        let min_vaf = parse_vaf_threshold(&self.min_vaf, "minVaf")?;
        let max_vaf = parse_vaf_threshold(&self.max_vaf, "maxVaf")?;
        if let (Some(lo), Some(hi)) = (min_vaf, max_vaf) {
            if lo > hi {
                return Err(Error::InvalidConfig(
                    "minVaf must be less than or equal to maxVaf".to_string(),
                ));
            }
        }
        Ok(())
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            pass_only: false,
            biallelic_only: false,
            variant_type: VariantType::All,
            min_qual: 0,
            missing_qual_policy: MissingQualPolicy::Keep,
            chrom: String::new(),
            sample_index: 0,
            min_vaf: String::new(),
            max_vaf: String::new(),
            min_alt_reads: 0,
            missing_format_policy: MissingFormatPolicy::Drop,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Bound memory and concurrency
/// without changing scientific results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single VCF input line.
    pub max_line_bytes: usize,
    /// Maximum number of VCF data records processed.
    pub max_records: usize,
    /// Explicit worker thread count (`>= 1`). Default `1` uses the single-threaded fast path.
    pub threads: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = VcfIoLimits::DEFAULT_MAX_LINE_BYTES;
    pub const DEFAULT_MAX_RECORDS: usize = VcfIoLimits::DEFAULT_MAX_RECORDS;
    /// Default explicit worker thread count (single-threaded fast path).
    pub const DEFAULT_THREADS: usize = 1;

    pub const fn new(max_line_bytes: usize, max_records: usize) -> Self {
        Self {
            max_line_bytes,
            max_records,
            threads: Self::DEFAULT_THREADS,
        }
    }

    /// Return a copy of these limits with an explicit worker thread count (`>= 1`).
    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_LINE_BYTES, Self::DEFAULT_MAX_RECORDS)
    }
}

/// Exact accounting report returned alongside the filtered VCF byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FilterReport {
    pub records_read: u64,
    pub records_kept: u64,
    pub records_dropped: u64,
}

/// Structured error returned by `moonwater.vcf-filter`.
#[derive(Debug)]
pub enum Error {
    /// Malformed VCF 4.x input, compressed input, limit exceeded in `vcfio`, or reader I/O error.
    VcfIo(VcfIoError),
    /// Invalid VCF `QUAL` token (not `.` and not a valid non-negative finite decimal number).
    InvalidQual {
        line: u64,
        record: u64,
        value: String,
    },
    /// Requested `sampleIndex` is not present in the VCF `#CHROM` header.
    MissingSample {
        sample_index: usize,
        sample_count: usize,
    },
    /// Malformed somatic `FORMAT/AF` or `FORMAT/AD` value on a VCF data record (PHI-safe).
    InvalidFormatValue {
        line: u64,
        record: u64,
        field: &'static str,
    },
    /// Invalid scientific configuration.
    InvalidConfig(String),
    /// Underlying output writer I/O error.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::VcfIo(err) => err.is_limit(),
            Error::InvalidQual { .. }
            | Error::MissingSample { .. }
            | Error::InvalidFormatValue { .. }
            | Error::InvalidConfig(_)
            | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::VcfIo(err) => write!(f, "{err}"),
            Error::InvalidQual { line, record, .. } => write!(
                f,
                "invalid VCF QUAL value; expected `.` or a non-negative finite decimal number (line {line}) (record {record})"
            ),
            Error::MissingSample {
                sample_index,
                sample_count,
            } => write!(
                f,
                "somatic FORMAT filtering requires sampleIndex {sample_index}, but VCF header declares {sample_count} sample column(s)"
            ),
            Error::InvalidFormatValue {
                line,
                record,
                field,
            } => write!(
                f,
                "invalid VCF FORMAT/{field} value (line {line}) (record {record})"
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::VcfIo(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::InvalidQual { .. }
            | Error::MissingSample { .. }
            | Error::InvalidFormatValue { .. }
            | Error::InvalidConfig(_) => None,
        }
    }
}

impl From<VcfIoError> for Error {
    fn from(err: VcfIoError) -> Self {
        Error::VcfIo(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

/// Exact allele classification matching `moonwater.vcf-stats` v1.0.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlleleClass {
    Snp,
    Indel,
    Mnp,
    Other,
}

#[inline]
fn is_acgt_allele(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes
            .iter()
            .all(|&b| matches!(b.to_ascii_uppercase(), b'A' | b'C' | b'G' | b'T'))
}

/// Classify a single `(REF, ALT)` allele pair using the exact `moonwater.vcf-stats` rules.
pub fn classify_allele(ref_bytes: &[u8], alt_bytes: &[u8]) -> AlleleClass {
    if !is_acgt_allele(ref_bytes) || !is_acgt_allele(alt_bytes) {
        return AlleleClass::Other;
    }
    if ref_bytes.len() == 1 && alt_bytes.len() == 1 {
        if ref_bytes[0].eq_ignore_ascii_case(&alt_bytes[0]) {
            return AlleleClass::Other;
        }
        return AlleleClass::Snp;
    }
    if ref_bytes.len() != alt_bytes.len() {
        return AlleleClass::Indel;
    }
    let equal_ignore_case = ref_bytes
        .iter()
        .zip(alt_bytes.iter())
        .all(|(&r, &a)| r.eq_ignore_ascii_case(&a));
    if equal_ignore_case {
        AlleleClass::Other
    } else {
        AlleleClass::Mnp
    }
}

/// Error returned when a VCF `QUAL` token is neither `.` nor a valid non-negative
/// finite ASCII decimal number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidQualError;

impl fmt::Display for InvalidQualError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid VCF QUAL value; expected `.` or a non-negative finite decimal number")
    }
}

impl std::error::Error for InvalidQualError {}

/// Parse a VCF `QUAL` token and compare it exactly against `min_qual` without
/// floating-point arithmetic.
///
/// - Returns `Ok(None)` when `qual == "."` (missing).
/// - Returns `Ok(Some(qual >= min_qual))` for any valid non-negative finite
///   ASCII decimal token matching
///   `^(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$`.
/// - Returns `Err(InvalidQualError)` for negative numbers, leading `+`, `NaN`,
///   `Inf`, or any other invalid token.
pub fn exact_qual_ge(qual: &str, min_qual: u64) -> Result<Option<bool>, InvalidQualError> {
    if qual == "." {
        return Ok(None);
    }
    let bytes = qual.as_bytes();
    if bytes.is_empty() {
        return Err(InvalidQualError);
    }

    // Split optional exponent at the first `e` or `E`.
    let (mantissa, exp_part) = match bytes.iter().position(|&b| b == b'e' || b == b'E') {
        Some(pos) => (&bytes[..pos], Some(&bytes[pos + 1..])),
        None => (bytes, None),
    };

    // Split mantissa at optional `.`.
    let (int_part, frac_part) = match mantissa.iter().position(|&b| b == b'.') {
        Some(pos) => (&mantissa[..pos], &mantissa[pos + 1..]),
        None => (mantissa, &[][..]),
    };

    // Validate mantissa digits (at least one digit; no second `.`, signs, or junk).
    if int_part.is_empty() && frac_part.is_empty() {
        return Err(InvalidQualError);
    }
    if !int_part.iter().all(u8::is_ascii_digit) || !frac_part.iter().all(u8::is_ascii_digit) {
        return Err(InvalidQualError);
    }

    // Validate and parse exponent with saturation far beyond any u64 magnitude.
    const EXP_CAP: i128 = 1_000_000_000_000_000_000_000_000_000_000; // 10^30
    let exp: i128 = match exp_part {
        None => 0,
        Some(raw_exp) => {
            if raw_exp.is_empty() {
                return Err(InvalidQualError);
            }
            let (neg, digits) = match raw_exp[0] {
                b'-' => (true, &raw_exp[1..]),
                b'+' => (false, &raw_exp[1..]),
                _ => (false, raw_exp),
            };
            if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
                return Err(InvalidQualError);
            }
            let mut acc: i128 = 0;
            for &d in digits {
                acc = acc
                    .saturating_mul(10)
                    .saturating_add(i128::from(d - b'0'))
                    .min(EXP_CAP);
            }
            if neg {
                -acc
            } else {
                acc
            }
        }
    };

    // Locate the first and last non-zero digits across int_part || frac_part.
    let mut first_nz: Option<usize> = None;
    let mut last_nz: usize = 0;
    for (idx, &d) in int_part.iter().chain(frac_part.iter()).enumerate() {
        if d != b'0' {
            if first_nz.is_none() {
                first_nz = Some(idx);
            }
            last_nz = idx;
        }
    }

    let Some(first_nz) = first_nz else {
        // Exact numeric value is zero.
        return Ok(Some(min_qual == 0));
    };

    if min_qual == 0 {
        // Any positive value is strictly greater than 0.
        return Ok(Some(true));
    }

    // Format min_qual (> 0) into a stack buffer with zero heap allocation.
    let mut min_buf = [0u8; 20];
    let mut min_start = min_buf.len();
    let mut rem = min_qual;
    while rem > 0 {
        min_start -= 1;
        min_buf[min_start] = b'0' + (rem % 10) as u8;
        rem /= 10;
    }
    let min_digits = &min_buf[min_start..];
    let min_mag: i128 = (min_digits.len() as i128) - 1;

    // Magnitude of the most significant non-zero digit of `qual`.
    let base_mag: i128 = (int_part.len() as i128) - 1 - (first_nz as i128);
    let mag: i128 = base_mag + exp;

    if mag > min_mag {
        return Ok(Some(true));
    }
    if mag < min_mag {
        return Ok(Some(false));
    }

    // Same order of magnitude: compare significant digits lexicographically.
    let sig_len = last_nz - first_nz + 1;
    let cmp_len = sig_len.max(min_digits.len());
    let int_len = int_part.len();
    for k in 0..cmp_len {
        let d_val = if k < sig_len {
            let pos = first_nz + k;
            if pos < int_len {
                int_part[pos]
            } else {
                frac_part[pos - int_len]
            }
        } else {
            b'0'
        };
        let d_min = min_digits.get(k).copied().unwrap_or(b'0');
        if d_val != d_min {
            return Ok(Some(d_val > d_min));
        }
    }

    Ok(Some(true))
}

fn matches_variant_type_fields(ref_allele: &str, alt_raw: &str, expected: VariantType) -> bool {
    let target = match expected {
        VariantType::All => return true,
        VariantType::Snp => AlleleClass::Snp,
        VariantType::Indel => AlleleClass::Indel,
        VariantType::Mnp => AlleleClass::Mnp,
        VariantType::Other => AlleleClass::Other,
    };

    if alt_raw == "." {
        return target == AlleleClass::Other;
    }

    let ref_bytes = ref_allele.as_bytes();
    alt_raw
        .split(',')
        .all(|alt| classify_allele(ref_bytes, alt.as_bytes()) == target)
}

fn keep_fields(
    chrom: &str,
    ref_allele: &str,
    alt_raw: &str,
    qual: &str,
    filter: &str,
    config: &Config,
) -> Result<bool, InvalidQualError> {
    let qual_pass = match exact_qual_ge(qual, config.min_qual)? {
        None => config.missing_qual_policy == MissingQualPolicy::Keep,
        Some(ge) => ge,
    };
    if !qual_pass {
        return Ok(false);
    }
    if config.pass_only && filter != "PASS" {
        return Ok(false);
    }
    if config.biallelic_only && (alt_raw == "." || alt_raw.contains(',')) {
        return Ok(false);
    }
    if !config.chrom.is_empty() && chrom != config.chrom {
        return Ok(false);
    }
    if !matches_variant_type_fields(ref_allele, alt_raw, config.variant_type) {
        return Ok(false);
    }
    Ok(true)
}

/// Evaluate exact `moonwater.vcf-filter` predicates on one validated [`VcfRecord`].
///
/// Validates `record.qual` unconditionally so malformed `QUAL` values are rejected
/// deterministically regardless of filter thresholds.
pub fn keep_record(record: &VcfRecord, config: &Config) -> Result<bool, InvalidQualError> {
    keep_fields(
        &record.chrom,
        &record.ref_allele,
        &record.alt_raw,
        &record.qual,
        &record.filter,
        config,
    )
}

#[derive(Debug, Clone, Copy)]
struct CompiledSomaticFilter {
    sample_index: usize,
    min_vaf: Option<u128>,
    max_vaf: Option<u128>,
    min_alt_reads: u64,
    missing_policy: MissingFormatPolicy,
}

impl CompiledSomaticFilter {
    fn from_config(config: &Config) -> Result<Option<Self>, Error> {
        if !config.has_somatic_format_filters() {
            return Ok(None);
        }
        let min_vaf = parse_vaf_threshold(&config.min_vaf, "minVaf")?;
        let max_vaf = parse_vaf_threshold(&config.max_vaf, "maxVaf")?;
        Ok(Some(Self {
            sample_index: config.sample_index,
            min_vaf,
            max_vaf,
            min_alt_reads: config.min_alt_reads,
            missing_policy: config.missing_format_policy,
        }))
    }
}

fn validate_header_samples(
    header: &moonwater_vcfio::VcfHeader,
    somatic: Option<CompiledSomaticFilter>,
) -> Result<(), Error> {
    if let Some(sf) = somatic {
        if sf.sample_index >= header.samples.len() {
            return Err(Error::MissingSample {
                sample_index: sf.sample_index,
                sample_count: header.samples.len(),
            });
        }
    }
    Ok(())
}

/// Compare an arbitrary non-negative finite ASCII decimal VCF token against
/// `threshold_scaled / 10^12` with zero floating-point arithmetic.
fn exact_decimal_cmp_scaled(
    token: &[u8],
    threshold_scaled: u128,
) -> Result<std::cmp::Ordering, ()> {
    if token.is_empty() {
        return Err(());
    }
    let (mantissa, exp_part) = match token.iter().position(|&b| b == b'e' || b == b'E') {
        Some(pos) => (&token[..pos], Some(&token[pos + 1..])),
        None => (token, None),
    };
    let (int_part, frac_part) = match mantissa.iter().position(|&b| b == b'.') {
        Some(pos) => (&mantissa[..pos], &mantissa[pos + 1..]),
        None => (mantissa, &[][..]),
    };
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.iter().all(u8::is_ascii_digit)
        || !frac_part.iter().all(u8::is_ascii_digit)
    {
        return Err(());
    }

    const EXP_CAP: i128 = 1_000_000_000_000_000_000_000_000_000_000;
    let exp: i128 = match exp_part {
        None => 0,
        Some(raw_exp) => {
            if raw_exp.is_empty() {
                return Err(());
            }
            let (neg, digits) = match raw_exp[0] {
                b'-' => (true, &raw_exp[1..]),
                b'+' => (false, &raw_exp[1..]),
                _ => (false, raw_exp),
            };
            if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
                return Err(());
            }
            let mut acc: i128 = 0;
            for &d in digits {
                acc = acc
                    .saturating_mul(10)
                    .saturating_add(i128::from(d - b'0'))
                    .min(EXP_CAP);
            }
            if neg {
                -acc
            } else {
                acc
            }
        }
    };

    let mut first_nz: Option<usize> = None;
    let mut last_nz: usize = 0;
    for (idx, &d) in int_part.iter().chain(frac_part.iter()).enumerate() {
        if d != b'0' {
            if first_nz.is_none() {
                first_nz = Some(idx);
            }
            last_nz = idx;
        }
    }

    let Some(first_nz) = first_nz else {
        return Ok(if threshold_scaled == 0 {
            std::cmp::Ordering::Equal
        } else {
            std::cmp::Ordering::Less
        });
    };

    if threshold_scaled == 0 {
        return Ok(std::cmp::Ordering::Greater);
    }

    // Format threshold_scaled (> 0) into stack buffer. Value is threshold_scaled * 10^-12.
    let mut t_buf = [0u8; 39];
    let mut t_start = t_buf.len();
    let mut rem = threshold_scaled;
    while rem > 0 {
        t_start -= 1;
        t_buf[t_start] = b'0' + (rem % 10) as u8;
        rem /= 10;
    }
    let t_raw = &t_buf[t_start..];
    let t_mag: i128 = (t_raw.len() as i128) - 1 - (Config::MAX_VAF_FRAC_DIGITS as i128);
    // Strip trailing zeros from t_raw for canonical significant digits.
    let mut t_end = t_raw.len();
    while t_end > 1 && t_raw[t_end - 1] == b'0' {
        t_end -= 1;
    }
    let t_digits = &t_raw[..t_end];

    let base_mag: i128 = (int_part.len() as i128) - 1 - (first_nz as i128);
    let mag: i128 = base_mag + exp;
    if mag != t_mag {
        return Ok(mag.cmp(&t_mag));
    }

    let sig_len = last_nz - first_nz + 1;
    let cmp_len = sig_len.max(t_digits.len());
    let int_len = int_part.len();
    for k in 0..cmp_len {
        let d_val = if k < sig_len {
            let pos = first_nz + k;
            if pos < int_len {
                int_part[pos]
            } else {
                frac_part[pos - int_len]
            }
        } else {
            b'0'
        };
        let d_t = t_digits.get(k).copied().unwrap_or(b'0');
        if d_val != d_t {
            return Ok(d_val.cmp(&d_t));
        }
    }

    Ok(std::cmp::Ordering::Equal)
}

#[derive(Debug, Clone, Copy)]
struct ParsedAd {
    ref_ad: Option<u64>,
    max_alt_ad: Option<u64>,
    sum_alt_ad: u128,
}

fn parse_ascii_u64(token: &[u8]) -> Result<u64, ()> {
    if token.is_empty() || !token.iter().all(u8::is_ascii_digit) {
        return Err(());
    }
    let mut acc: u64 = 0;
    for &b in token {
        acc = acc
            .checked_mul(10)
            .and_then(|v| v.checked_add(u64::from(b - b'0')))
            .ok_or(())?;
    }
    Ok(acc)
}

fn parse_format_ad(token: &[u8]) -> Result<Option<ParsedAd>, ()> {
    if token.is_empty() || token == b"." {
        return Ok(None);
    }
    let mut ref_ad: Option<u64> = None;
    let mut max_alt_ad: Option<u64> = None;
    let mut sum_alt_ad: u128 = 0;
    let mut part_count = 0usize;

    for (idx, part) in token.split(|&b| b == b',').enumerate() {
        part_count += 1;
        if part == b"." {
            continue;
        }
        let val = parse_ascii_u64(part)?;
        if idx == 0 {
            ref_ad = Some(val);
        } else {
            max_alt_ad = Some(max_alt_ad.map_or(val, |cur| cur.max(val)));
            sum_alt_ad = sum_alt_ad.checked_add(u128::from(val)).ok_or(())?;
        }
    }

    if part_count < 2 || max_alt_ad.is_none() {
        return Ok(None);
    }
    Ok(Some(ParsedAd {
        ref_ad,
        max_alt_ad,
        sum_alt_ad,
    }))
}

fn eval_format_af(
    token: &[u8],
    min_vaf: Option<u128>,
    max_vaf: Option<u128>,
) -> Result<Option<bool>, ()> {
    if token.is_empty() || token == b"." {
        return Ok(None);
    }
    let mut has_value = false;
    let mut any_ge_min = false;
    let mut all_le_max = true;

    for part in token.split(|&b| b == b',') {
        if part == b"." {
            continue;
        }
        has_value = true;
        if let Some(lo) = min_vaf {
            let ord = exact_decimal_cmp_scaled(part, lo)?;
            if ord != std::cmp::Ordering::Less {
                any_ge_min = true;
            }
        } else {
            // Still validate syntax unconditionally when only maxVaf is configured.
            let _ = exact_decimal_cmp_scaled(part, 0)?;
        }
        if let Some(hi) = max_vaf {
            let ord = exact_decimal_cmp_scaled(part, hi)?;
            if ord == std::cmp::Ordering::Greater {
                all_le_max = false;
            }
        }
    }

    if !has_value {
        return Ok(None);
    }
    let pass_min = min_vaf.is_none() || any_ge_min;
    let pass_max = max_vaf.is_none() || all_le_max;
    Ok(Some(pass_min && pass_max))
}

fn extract_format_and_sample<'a>(raw_line: &'a [u8], sample_index: usize) -> (&'a [u8], &'a [u8]) {
    let mut format_col: &'a [u8] = &[];
    let mut sample_col: &'a [u8] = &[];
    let target_col = 9 + sample_index;
    for (col_idx, col) in raw_line.split(|&b| b == b'\t').enumerate() {
        if col_idx == 8 {
            format_col = col;
        } else if col_idx == target_col {
            sample_col = col;
            break;
        }
    }
    (format_col, sample_col)
}

/// Evaluate exact somatic `FORMAT/AF` & `FORMAT/AD` predicates on one validated VCF line.
///
/// Validates active `FORMAT/AF` / `FORMAT/AD` tokens unconditionally so malformed numeric
/// encodings are rejected deterministically with PHI-safe `Error::InvalidFormatValue`.
fn keep_somatic_format_fields(
    raw_line: &[u8],
    line_no: u64,
    rec_idx: u64,
    sf: CompiledSomaticFilter,
) -> Result<bool, Error> {
    let (format_col, sample_col) = extract_format_and_sample(raw_line, sf.sample_index);

    let mut af_idx: Option<usize> = None;
    let mut ad_idx: Option<usize> = None;
    for (idx, key) in format_col.split(|&b| b == b':').enumerate() {
        if key == b"AF" && af_idx.is_none() {
            af_idx = Some(idx);
        } else if key == b"AD" && ad_idx.is_none() {
            ad_idx = Some(idx);
        }
    }

    let mut af_val: Option<&[u8]> = None;
    let mut ad_val: Option<&[u8]> = None;
    if af_idx.is_some() || ad_idx.is_some() {
        for (idx, val) in sample_col.split(|&b| b == b':').enumerate() {
            if af_idx == Some(idx) {
                af_val = Some(val);
            }
            if ad_idx == Some(idx) {
                ad_val = Some(val);
            }
        }
    }

    let need_vaf = sf.min_vaf.is_some() || sf.max_vaf.is_some();
    let need_alt_reads = sf.min_alt_reads > 0;

    // Validate AF if present and VAF filtering is active.
    let af_result = if need_vaf {
        match af_val {
            Some(tok) => eval_format_af(tok, sf.min_vaf, sf.max_vaf).map_err(|_| {
                Error::InvalidFormatValue {
                    line: line_no,
                    record: rec_idx,
                    field: "AF",
                }
            })?,
            None => None,
        }
    } else {
        None
    };

    // Parse/validate AD when needed for minAltReads OR as VAF fallback when AF is absent/missing.
    let parsed_ad = if need_alt_reads || (need_vaf && af_result.is_none()) {
        match ad_val {
            Some(tok) => parse_format_ad(tok).map_err(|_| Error::InvalidFormatValue {
                line: line_no,
                record: rec_idx,
                field: "AD",
            })?,
            None => None,
        }
    } else {
        None
    };

    // 1. Evaluate minAltReads predicate against FORMAT/AD.
    if need_alt_reads {
        let alt_pass = match parsed_ad.and_then(|ad| ad.max_alt_ad) {
            Some(max_alt) => max_alt >= sf.min_alt_reads,
            None => sf.missing_policy == MissingFormatPolicy::Keep,
        };
        if !alt_pass {
            return Ok(false);
        }
    }

    // 2. Evaluate minVaf / maxVaf predicate (FORMAT/AF first, exact u128 FORMAT/AD fallback).
    if need_vaf {
        let vaf_pass = match af_result {
            Some(pass) => pass,
            None => {
                let ad_vaf_pass = parsed_ad.and_then(|ad| {
                    let ref_ad = ad.ref_ad?;
                    let max_alt = ad.max_alt_ad?;
                    let total = u128::from(ref_ad).checked_add(ad.sum_alt_ad)?;
                    if total == 0 {
                        return None;
                    }
                    let lhs = u128::from(max_alt).checked_mul(VAF_SCALE)?;
                    if let Some(lo) = sf.min_vaf {
                        let rhs = lo.checked_mul(total)?;
                        if lhs < rhs {
                            return Some(false);
                        }
                    }
                    if let Some(hi) = sf.max_vaf {
                        let rhs = hi.checked_mul(total)?;
                        if lhs > rhs {
                            return Some(false);
                        }
                    }
                    Some(true)
                });
                match ad_vaf_pass {
                    Some(pass) => pass,
                    None => sf.missing_policy == MissingFormatPolicy::Keep,
                }
            }
        };
        if !vaf_pass {
            return Ok(false);
        }
    }

    Ok(true)
}

/// Target raw VCF payload bytes packed per work batch when `Limits::threads > 1` (ADR-0006).
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_TARGET_BYTES: usize = 256 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_MAX_RECORDS: usize = 16_384;

#[cfg(not(target_arch = "wasm32"))]
struct VcfFilterWorkBatch {
    batch_id: u64,
    first_record: u64,
    line_nos: Vec<u64>,
    chroms: String,
    chrom_ends: Vec<usize>,
    refs: String,
    ref_ends: Vec<usize>,
    alts: String,
    alt_ends: Vec<usize>,
    quals: String,
    qual_ends: Vec<usize>,
    filters: String,
    filter_ends: Vec<usize>,
    raw_lines: Vec<u8>,
    raw_line_ends: Vec<usize>,
    out_buf: Vec<u8>,
}

#[cfg(not(target_arch = "wasm32"))]
impl VcfFilterWorkBatch {
    fn new() -> Self {
        Self {
            batch_id: 0,
            first_record: 0,
            line_nos: Vec::with_capacity(4096),
            chroms: String::with_capacity(32 * 1024),
            chrom_ends: Vec::with_capacity(4096),
            refs: String::with_capacity(32 * 1024),
            ref_ends: Vec::with_capacity(4096),
            alts: String::with_capacity(32 * 1024),
            alt_ends: Vec::with_capacity(4096),
            quals: String::with_capacity(32 * 1024),
            qual_ends: Vec::with_capacity(4096),
            filters: String::with_capacity(32 * 1024),
            filter_ends: Vec::with_capacity(4096),
            raw_lines: Vec::with_capacity(PARALLEL_BATCH_TARGET_BYTES),
            raw_line_ends: Vec::with_capacity(4096),
            out_buf: Vec::new(),
        }
    }

    fn reset(&mut self, batch_id: u64, first_record: u64, out_buf: Vec<u8>) {
        self.batch_id = batch_id;
        self.first_record = first_record;
        self.line_nos.clear();
        self.chroms.clear();
        self.chrom_ends.clear();
        self.refs.clear();
        self.ref_ends.clear();
        self.alts.clear();
        self.alt_ends.clear();
        self.quals.clear();
        self.qual_ends.clear();
        self.filters.clear();
        self.filter_ends.clear();
        self.raw_lines.clear();
        self.raw_line_ends.clear();
        self.out_buf = out_buf;
    }

    fn push(&mut self, record: &VcfRecord, line_no: u64, raw_line: &[u8]) {
        self.line_nos.push(line_no);
        self.chroms.push_str(&record.chrom);
        self.chrom_ends.push(self.chroms.len());
        self.refs.push_str(&record.ref_allele);
        self.ref_ends.push(self.refs.len());
        self.alts.push_str(&record.alt_raw);
        self.alt_ends.push(self.alts.len());
        self.quals.push_str(&record.qual);
        self.qual_ends.push(self.quals.len());
        self.filters.push_str(&record.filter);
        self.filter_ends.push(self.filters.len());
        self.raw_lines.extend_from_slice(raw_line);
        self.raw_line_ends.push(self.raw_lines.len());
    }

    fn record_count(&self) -> usize {
        self.line_nos.len()
    }

    fn is_full(&self) -> bool {
        self.raw_lines.len() >= PARALLEL_BATCH_TARGET_BYTES
            || self.line_nos.len() >= PARALLEL_BATCH_MAX_RECORDS
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct FormattedBatch {
    bytes: Vec<u8>,
    records_read: u64,
    records_kept: u64,
    records_dropped: u64,
}

#[cfg(not(target_arch = "wasm32"))]
enum BatchReadStatus {
    Full,
    Eof,
    Err(VcfIoError),
}

#[cfg(not(target_arch = "wasm32"))]
fn read_vcf_batch<R: BufRead>(
    vcf_reader: &mut VcfReader<R>,
    rec: &mut VcfRecord,
    batch: &mut VcfFilterWorkBatch,
) -> BatchReadStatus {
    loop {
        match vcf_reader.read_record(rec) {
            Ok(true) => {
                let line_no = vcf_reader.lines_read();
                batch.push(rec, line_no, vcf_reader.last_line());
                if batch.is_full() {
                    return BatchReadStatus::Full;
                }
            }
            Ok(false) => return BatchReadStatus::Eof,
            Err(err) => return BatchReadStatus::Err(err),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn process_vcf_filter_batch(
    batch: &VcfFilterWorkBatch,
    config: &Config,
    somatic: Option<CompiledSomaticFilter>,
    out_buf: &mut Vec<u8>,
) -> Result<(u64, u64, u64), Error> {
    out_buf.clear();
    let count = batch.record_count();
    let mut kept: u64 = 0;
    let mut dropped: u64 = 0;

    let mut c_start = 0usize;
    let mut r_start = 0usize;
    let mut a_start = 0usize;
    let mut q_start = 0usize;
    let mut f_start = 0usize;
    let mut l_start = 0usize;

    for idx in 0..count {
        let rec_idx = batch.first_record + idx as u64;
        let line_no = batch.line_nos[idx];
        let c_end = batch.chrom_ends[idx];
        let r_end = batch.ref_ends[idx];
        let a_end = batch.alt_ends[idx];
        let q_end = batch.qual_ends[idx];
        let f_end = batch.filter_ends[idx];
        let l_end = batch.raw_line_ends[idx];

        let chrom = &batch.chroms[c_start..c_end];
        let ref_allele = &batch.refs[r_start..r_end];
        let alt_raw = &batch.alts[a_start..a_end];
        let qual = &batch.quals[q_start..q_end];
        let filter = &batch.filters[f_start..f_end];
        let raw_line = &batch.raw_lines[l_start..l_end];

        c_start = c_end;
        r_start = r_end;
        a_start = a_end;
        q_start = q_end;
        f_start = f_end;
        l_start = l_end;

        let site_keep =
            keep_fields(chrom, ref_allele, alt_raw, qual, filter, config).map_err(|_| {
                Error::InvalidQual {
                    line: line_no,
                    record: rec_idx,
                    value: qual.to_owned(),
                }
            })?;
        let somatic_keep = match somatic {
            Some(sf) => keep_somatic_format_fields(raw_line, line_no, rec_idx, sf)?,
            None => true,
        };
        if site_keep && somatic_keep {
            out_buf.extend_from_slice(raw_line);
            out_buf.push(b'\n');
            kept += 1;
        } else {
            dropped += 1;
        }
    }

    Ok((count as u64, kept, dropped))
}

/// Deterministic order-preserving parallel VCF filter (`Limits::threads > 1`,
/// ADR-0006 Pattern 2).
///
/// The calling thread owns both `reader` and `writer` (requiring no `Send` bounds)
/// and enforces the strict global in-flight budget `in_flight + reorder_buf.len()
/// <= 2 * threads`, ensuring deadlock freedom, bounded `O(threads)` batch memory,
/// exact input-order emission, and exact earliest-error precedence.
#[cfg(not(target_arch = "wasm32"))]
fn filter_vcf_parallel<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    somatic: Option<CompiledSomaticFilter>,
    limits: &Limits,
) -> Result<FilterReport, Error> {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader = VcfReader::with_limits(reader, vcf_limits)?;
    validate_header_samples(vcf_reader.header(), somatic)?;

    // Emit validated header verbatim with LF line endings.
    for line in &vcf_reader.header().header_lines {
        writer.write_all(line)?;
        writer.write_all(b"\n")?;
    }

    let threads = limits.threads;
    let max_in_flight = threads.saturating_mul(2).max(2);

    let loop_res: Result<FilterReport, Error> = std::thread::scope(|scope| {
        let (work_tx, work_rx) = mpsc::sync_channel::<VcfFilterWorkBatch>(max_in_flight);
        let work_rx = Arc::new(Mutex::new(work_rx));
        let (out_tx, out_rx) =
            mpsc::sync_channel::<(u64, Result<FormattedBatch, Error>)>(max_in_flight);
        let (recycle_tx, recycle_rx) =
            mpsc::sync_channel::<VcfFilterWorkBatch>(max_in_flight.saturating_add(threads));
        let earliest_error_batch = Arc::new(AtomicU64::new(u64::MAX));

        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let tx = out_tx.clone();
            let rec_tx = recycle_tx.clone();
            let err_fence = Arc::clone(&earliest_error_batch);
            handles.push(scope.spawn(move || loop {
                let batch = {
                    let guard = rx.lock().expect("vcf-filter work queue poisoned");
                    guard.recv()
                };
                let Ok(mut batch) = batch else {
                    break;
                };

                let batch_id = batch.batch_id;
                let mut out_buf = std::mem::take(&mut batch.out_buf);

                if batch_id > err_fence.load(Ordering::Acquire) {
                    let _ = rec_tx.try_send(batch);
                    if tx
                        .send((
                            batch_id,
                            Ok(FormattedBatch {
                                bytes: out_buf,
                                records_read: 0,
                                records_kept: 0,
                                records_dropped: 0,
                            }),
                        ))
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }

                let outcome = match process_vcf_filter_batch(&batch, config, somatic, &mut out_buf)
                {
                    Ok((records_read, records_kept, records_dropped)) => Ok(FormattedBatch {
                        bytes: out_buf,
                        records_read,
                        records_kept,
                        records_dropped,
                    }),
                    Err(err) => {
                        err_fence.fetch_min(batch_id, Ordering::AcqRel);
                        Err(err)
                    }
                };

                let _ = rec_tx.try_send(batch);
                if tx.send((batch_id, outcome)).is_err() {
                    break;
                }
            }));
        }

        // Drop coordinator's worker-side handles before entering the loop.
        drop(work_rx);
        drop(out_tx);
        drop(recycle_tx);

        let mut work_tx = Some(work_tx);
        let mut rec = VcfRecord::default();

        let mut next_read_batch: u64 = 0;
        let mut next_write_batch: u64 = 0;
        let mut next_record: u64 = 0;
        let mut in_flight: usize = 0;
        let mut reader_done = false;
        let mut reader_err: Option<Error> = None;
        let mut reorder_buf: BTreeMap<u64, Result<FormattedBatch, Error>> = BTreeMap::new();
        let mut free_out_bufs: Vec<Vec<u8>> = Vec::with_capacity(max_in_flight);
        let mut report = FilterReport::default();

        let result = loop {
            // 1. Drain any ready worker outputs without blocking.
            while let Ok((bid, outcome)) = out_rx.try_recv() {
                in_flight -= 1;
                reorder_buf.insert(bid, outcome);
            }

            // 2. Emit completed batches strictly in input order (`next_write_batch`).
            let mut emit_err: Option<Error> = None;
            while let Some(outcome) = reorder_buf.remove(&next_write_batch) {
                match outcome {
                    Ok(mut formatted) => {
                        if !formatted.bytes.is_empty() {
                            if let Err(io_err) = writer.write_all(&formatted.bytes) {
                                emit_err = Some(Error::Io(io_err));
                                break;
                            }
                        }
                        report.records_read += formatted.records_read;
                        report.records_kept += formatted.records_kept;
                        report.records_dropped += formatted.records_dropped;
                        formatted.bytes.clear();
                        if free_out_bufs.len() < max_in_flight {
                            free_out_bufs.push(formatted.bytes);
                        }
                        next_write_batch += 1;
                    }
                    Err(err) => {
                        // All earlier batches succeeded; this is the exact earliest error.
                        emit_err = Some(err);
                        break;
                    }
                }
            }
            if let Some(err) = emit_err {
                break Err(err);
            }

            // 3. Stop reading further batches once an earlier worker batch errored.
            if !reader_done && next_read_batch > earliest_error_batch.load(Ordering::Acquire) {
                reader_done = true;
                work_tx = None;
            }

            // 4. All read batches written -> surface any trailing reader error or finish.
            if reader_done && next_write_batch == next_read_batch {
                if let Some(err) = reader_err.take() {
                    break Err(err);
                }
                break Ok(report);
            }

            // 5. Dispatch another batch if within the global in-flight budget,
            //    otherwise block on `out_rx.recv()` (`in_flight > 0` guaranteed).
            if !reader_done && (in_flight + reorder_buf.len()) < max_in_flight {
                let out_buf = free_out_bufs
                    .pop()
                    .unwrap_or_else(|| Vec::with_capacity(PARALLEL_BATCH_TARGET_BYTES + 64 * 1024));
                let mut batch = recycle_rx
                    .try_recv()
                    .unwrap_or_else(|_| VcfFilterWorkBatch::new());
                batch.reset(next_read_batch, next_record, out_buf);

                let status = read_vcf_batch(&mut vcf_reader, &mut rec, &mut batch);
                let rec_count = batch.record_count() as u64;
                if rec_count > 0 {
                    next_record += rec_count;
                    if let Some(tx) = work_tx.as_ref() {
                        if tx.send(batch).is_ok() {
                            next_read_batch += 1;
                            in_flight += 1;
                        }
                    }
                } else if free_out_bufs.len() < max_in_flight {
                    free_out_bufs.push(std::mem::take(&mut batch.out_buf));
                }

                match status {
                    BatchReadStatus::Full => {}
                    BatchReadStatus::Eof => {
                        reader_done = true;
                        work_tx = None;
                    }
                    BatchReadStatus::Err(vcf_err) => {
                        reader_err = Some(Error::VcfIo(vcf_err));
                        reader_done = true;
                        work_tx = None;
                    }
                }
            } else {
                match out_rx.recv() {
                    Ok((bid, outcome)) => {
                        in_flight -= 1;
                        reorder_buf.insert(bid, outcome);
                    }
                    Err(_) => {
                        break Ok(report);
                    }
                }
            }
        };

        // Close channels explicitly before joining workers so none can block.
        drop(work_tx);
        drop(out_rx);
        for handle in handles {
            handle.join().expect("vcf-filter worker thread panicked");
        }
        result
    });

    let report = loop_res?;
    writer.flush()?;
    Ok(report)
}

#[inline]
fn filter_vcf_record<W: Write>(
    record: &VcfRecord,
    (line_no, rec_idx): (u64, u64),
    raw_line: &[u8],
    config: &Config,
    somatic: Option<CompiledSomaticFilter>,
    writer: &mut W,
    report: &mut FilterReport,
) -> Result<(), Error> {
    let site_keep = keep_record(record, config).map_err(|_| Error::InvalidQual {
        line: line_no,
        record: rec_idx,
        value: record.qual.clone(),
    })?;
    let somatic_keep = match somatic {
        Some(sf) => keep_somatic_format_fields(raw_line, line_no, rec_idx, sf)?,
        None => true,
    };
    report.records_read += 1;
    if site_keep && somatic_keep {
        writer.write_all(raw_line)?;
        writer.write_all(b"\n")?;
        report.records_kept += 1;
    } else {
        report.records_dropped += 1;
    }
    Ok(())
}

/// Record-level `moonwater.vcf-filter` predicate stage for fused single-pass VCF
/// pipelines (Constitution Article 13 Phase E).
///
/// Shares 100% of header validation, exact decimal `QUAL` filtering, site allele
/// classification, and somatic `FORMAT` sample filtering with [`filter_vcf`] without
/// intermediate VCF serialization or re-parsing.
pub struct VcfFilterRecordStage {
    config: Config,
    somatic: Option<CompiledSomaticFilter>,
}

impl VcfFilterRecordStage {
    /// Validate `config` and construct a record-level VCF filter stage.
    pub fn new(config: Config) -> Result<Self, Error> {
        config.validate()?;
        let somatic = CompiledSomaticFilter::from_config(&config)?;
        Ok(Self { config, somatic })
    }

    /// Validate sample columns in the shared decoded [`moonwater_vcfio::VcfHeader`].
    pub fn validate_header(&self, header: &moonwater_vcfio::VcfHeader) -> Result<(), Error> {
        validate_header_samples(header, self.somatic)
    }

    /// Evaluate all site and somatic `FORMAT` predicates for one decoded VCF record.
    pub fn keep(
        &self,
        record: &VcfRecord,
        raw_line: &[u8],
        line_no: u64,
        rec_idx: u64,
    ) -> Result<bool, Error> {
        let site_keep = keep_record(record, &self.config).map_err(|_| Error::InvalidQual {
            line: line_no,
            record: rec_idx,
            value: record.qual.clone(),
        })?;
        let somatic_keep = match self.somatic {
            Some(sf) => keep_somatic_format_fields(raw_line, line_no, rec_idx, sf)?,
            None => true,
        };
        Ok(site_keep && somatic_keep)
    }
}

/// Stream-filter plain-text VCF 4.x records in `O(H + L_max)` memory.
///
/// Preserves all original `##` meta-information lines and the `#CHROM\t...`
/// column header verbatim (normalized to `\n`), followed by matching data rows
/// verbatim in input order (normalized to `\n`).
pub fn filter_vcf<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<FilterReport, Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }
    let somatic = CompiledSomaticFilter::from_config(config)?;

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        return filter_vcf_parallel(reader, writer, config, somatic, limits);
    }

    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader = VcfReader::with_limits(reader, vcf_limits)?;
    validate_header_samples(vcf_reader.header(), somatic)?;

    // Emit validated header verbatim with LF line endings.
    for line in &vcf_reader.header().header_lines {
        writer.write_all(line)?;
        writer.write_all(b"\n")?;
    }

    let mut report = FilterReport::default();
    let mut record = VcfRecord::default();

    while vcf_reader.read_record(&mut record)? {
        let line_no = vcf_reader.lines_read();
        let rec_idx = vcf_reader.records_read() - 1;
        filter_vcf_record(
            &record,
            (line_no, rec_idx),
            vcf_reader.last_line(),
            config,
            somatic,
            &mut writer,
            &mut report,
        )?;
    }

    writer.flush()?;
    Ok(report)
}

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
            let mut inbox = self.inbox.lock().expect("vcf line feed poisoned");
            std::mem::swap(&mut self.local, &mut *inbox);
        }
        Ok(&self.local[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos += amt;
    }
}

struct VcfFilterBody {
    inbox: Arc<Mutex<Vec<u8>>>,
    reader: VcfReader<SharedLineFeed>,
    record: VcfRecord,
    pending_line: Vec<u8>,
}

enum VcfFilterPhase {
    Header {
        prefix: [u8; VCF_MAGIC_LEN],
        prefix_len: usize,
        magic_checked: bool,
        seen_fileformat: bool,
        header_lines: usize,
        header_bytes: usize,
        header_buf: Vec<u8>,
        pending_line: Vec<u8>,
    },
    Body(Box<VcfFilterBody>),
    Done,
}

/// Push-based incremental plain-text VCF 4.x filter session (`moonwater-stream-v1`).
///
/// Buffers header lines only until `#CHROM` is validated by [`VcfReader`] (guaranteeing
/// zero output on invalid headers), emits the validated header verbatim, and then
/// streams matching variant rows incrementally on each [`Self::push`] call in
/// `O(L_max)` memory.
pub struct VcfFilterStream {
    config: Config,
    somatic: Option<CompiledSomaticFilter>,
    vcf_limits: VcfIoLimits,
    phase: VcfFilterPhase,
    report: FilterReport,
}

impl VcfFilterStream {
    /// Validate `config` and construct a push-streaming VCF filter session.
    pub fn new(config: Config, limits: &Limits) -> Result<Self, Error> {
        config.validate()?;
        let somatic = CompiledSomaticFilter::from_config(&config)?;
        Ok(Self {
            config,
            somatic,
            vcf_limits: VcfIoLimits::new(limits.max_line_bytes, limits.max_records),
            phase: VcfFilterPhase::Header {
                prefix: [0u8; VCF_MAGIC_LEN],
                prefix_len: 0,
                magic_checked: false,
                seen_fileformat: false,
                header_lines: 0,
                header_bytes: 0,
                header_buf: Vec::new(),
                pending_line: Vec::new(),
            },
            report: FilterReport::default(),
        })
    }

    fn drain_body_lines(
        reader: &mut VcfReader<SharedLineFeed>,
        record: &mut VcfRecord,
        config: &Config,
        somatic: Option<CompiledSomaticFilter>,
        out: &mut Vec<u8>,
        report: &mut FilterReport,
    ) -> Result<(), Error> {
        while reader.read_record(record)? {
            let line_no = reader.lines_read();
            let rec_idx = reader.records_read() - 1;
            filter_vcf_record(
                record,
                (line_no, rec_idx),
                reader.last_line(),
                config,
                somatic,
                out,
                report,
            )?;
        }
        Ok(())
    }

    /// Push the next chunk of plain-text VCF bytes, appending newly emitted header
    /// or matching variant lines directly to `out`.
    pub fn push(&mut self, mut chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, VcfFilterPhase::Done);
        match self.push_phase(phase, &mut chunk, out) {
            Ok(next_phase) => {
                self.phase = next_phase;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    fn push_phase(
        &mut self,
        mut phase: VcfFilterPhase,
        chunk: &mut &[u8],
        out: &mut Vec<u8>,
    ) -> Result<VcfFilterPhase, Error> {
        let max_line = self.vcf_limits.max_line_bytes;

        while !chunk.is_empty() {
            match &mut phase {
                VcfFilterPhase::Header {
                    prefix,
                    prefix_len,
                    magic_checked,
                    seen_fileformat,
                    header_lines,
                    header_bytes,
                    header_buf,
                    pending_line,
                } => {
                    let mut feed_prefix: Option<[u8; VCF_MAGIC_LEN]> = None;
                    if !*magic_checked {
                        let need = VCF_MAGIC_LEN - *prefix_len;
                        let take = chunk.len().min(need);
                        prefix[*prefix_len..*prefix_len + take].copy_from_slice(&chunk[..take]);
                        *prefix_len += take;
                        *chunk = &chunk[take..];
                        if *prefix_len < VCF_MAGIC_LEN {
                            return Ok(phase);
                        }
                        if vcf_looks_compressed(prefix) {
                            let err = VcfReader::with_limits(&prefix[..], self.vcf_limits)
                                .err()
                                .expect("compressed magic must fail VcfReader");
                            return Err(Error::VcfIo(err));
                        }
                        *magic_checked = true;
                        feed_prefix = Some(*prefix);
                    }

                    let process_slice = |mut slice: &[u8],
                                         header_buf: &mut Vec<u8>,
                                         pending_line: &mut Vec<u8>,
                                         seen_fileformat: &mut bool,
                                         header_lines: &mut usize,
                                         header_bytes: &mut usize,
                                         out: &mut Vec<u8>|
                     -> Result<(usize, Option<Box<VcfFilterBody>>), Error> {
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
                                        let err = VcfReader::with_limits(
                                            &header_buf[..],
                                            self.vcf_limits,
                                        )
                                        .err()
                                        .expect("oversized header line must fail VcfReader");
                                        return Err(Error::VcfIo(err));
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
                                        let err = VcfReader::with_limits(
                                            &header_buf[..],
                                            self.vcf_limits,
                                        )
                                        .err()
                                        .expect("oversized header line must fail VcfReader");
                                        return Err(Error::VcfIo(err));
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
                                            let err = VcfReader::with_limits(
                                                &header_buf[..],
                                                self.vcf_limits,
                                            )
                                            .err()
                                            .expect("invalid fileformat must fail VcfReader");
                                            return Err(Error::VcfIo(err));
                                        }
                                        *header_lines = header_lines.saturating_add(1);
                                        let line_cost = trimmed.len().saturating_add(1);
                                        let next_bytes = header_bytes.checked_add(line_cost);
                                        *header_bytes = next_bytes.unwrap_or(usize::MAX);
                                        if *header_lines > self.vcf_limits.max_header_lines
                                            || next_bytes
                                                .is_none_or(|b| b > self.vcf_limits.max_header_bytes)
                                        {
                                            let err = VcfReader::with_limits(
                                                &header_buf[..],
                                                self.vcf_limits,
                                            )
                                            .err()
                                            .expect("oversized header must fail VcfReader");
                                            return Err(Error::VcfIo(err));
                                        }
                                        *seen_fileformat = true;
                                        pending_line.clear();
                                        continue;
                                    }

                                    if trimmed.is_empty() {
                                        let err = VcfReader::with_limits(
                                            &header_buf[..],
                                            self.vcf_limits,
                                        )
                                        .err()
                                        .expect("empty line in header must fail VcfReader");
                                        return Err(Error::VcfIo(err));
                                    }
                                    if trimmed.starts_with(b"##") {
                                        *header_lines = header_lines.saturating_add(1);
                                        let line_cost = trimmed.len().saturating_add(1);
                                        let next_bytes = header_bytes.checked_add(line_cost);
                                        *header_bytes = next_bytes.unwrap_or(usize::MAX);
                                        if *header_lines > self.vcf_limits.max_header_lines
                                            || next_bytes
                                                .is_none_or(|b| b > self.vcf_limits.max_header_bytes)
                                        {
                                            let err = VcfReader::with_limits(
                                                &header_buf[..],
                                                self.vcf_limits,
                                            )
                                            .err()
                                            .expect("oversized header must fail VcfReader");
                                            return Err(Error::VcfIo(err));
                                        }
                                        pending_line.clear();
                                        continue;
                                    }
                                    if trimmed.starts_with(b"#") {
                                        pending_line.clear();
                                        let inbox =
                                            Arc::new(Mutex::new(std::mem::take(header_buf)));
                                        let feed = SharedLineFeed::new(Arc::clone(&inbox));
                                        let reader = VcfReader::with_limits(feed, self.vcf_limits)?;
                                        validate_header_samples(reader.header(), self.somatic)?;
                                        for line in &reader.header().header_lines {
                                            out.extend_from_slice(line);
                                            out.push(b'\n');
                                        }
                                        return Ok((
                                            orig_len - slice.len(),
                                            Some(Box::new(VcfFilterBody {
                                                inbox,
                                                reader,
                                                record: VcfRecord::default(),
                                                pending_line: Vec::new(),
                                            })),
                                        ));
                                    }

                                    let err =
                                        VcfReader::with_limits(&header_buf[..], self.vcf_limits)
                                            .err()
                                            .expect("missing #CHROM header must fail VcfReader");
                                    return Err(Error::VcfIo(err));
                                }
                            }
                        }
                        Ok((orig_len, None))
                    };

                    if let Some(pref) = feed_prefix {
                        let (consumed, transition) = process_slice(
                            &pref[..],
                            header_buf,
                            pending_line,
                            seen_fileformat,
                            header_lines,
                            header_bytes,
                            out,
                        )?;
                        if let Some(body) = transition {
                            phase = VcfFilterPhase::Body(body);
                            let leftover = &pref[consumed..];
                            if !leftover.is_empty() {
                                let mut leftover_slice = leftover;
                                phase = self.push_phase(phase, &mut leftover_slice, out)?;
                            }
                            continue;
                        }
                    }

                    if !chunk.is_empty() {
                        let (consumed, transition) = process_slice(
                            chunk,
                            header_buf,
                            pending_line,
                            seen_fileformat,
                            header_lines,
                            header_bytes,
                            out,
                        )?;
                        *chunk = &chunk[consumed..];
                        if let Some(body) = transition {
                            phase = VcfFilterPhase::Body(body);
                        }
                    }
                }

                VcfFilterPhase::Body(body) => {
                    let bytes = *chunk;
                    *chunk = &[];

                    let tail = if let Some(last_nl) = bytes.iter().rposition(|&b| b == b'\n') {
                        {
                            let mut buf = body.inbox.lock().expect("vcf line feed poisoned");
                            buf.extend_from_slice(&body.pending_line);
                            buf.extend_from_slice(&bytes[..=last_nl]);
                        }
                        body.pending_line.clear();
                        Self::drain_body_lines(
                            &mut body.reader,
                            &mut body.record,
                            &self.config,
                            self.somatic,
                            out,
                            &mut self.report,
                        )?;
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
                                let mut buf = body.inbox.lock().expect("vcf line feed poisoned");
                                buf.extend_from_slice(&body.pending_line);
                                buf.extend_from_slice(&tail[..take]);
                            }
                            body.pending_line.clear();
                            Self::drain_body_lines(
                                &mut body.reader,
                                &mut body.record,
                                &self.config,
                                self.somatic,
                                out,
                                &mut self.report,
                            )?;
                        } else {
                            body.pending_line.extend_from_slice(tail);
                        }
                    }
                }

                VcfFilterPhase::Done => {
                    return Err(Error::VcfIo(
                        VcfReader::with_limits(&b""[..], self.vcf_limits)
                            .err()
                            .expect("empty buffer fails VcfReader"),
                    ));
                }
            }
        }

        Ok(phase)
    }

    /// Signal EOF, validate any trailing unterminated header or data line, flush any
    /// remaining output into `out`, and return [`FilterReport`].
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<FilterReport, Error> {
        let phase = std::mem::replace(&mut self.phase, VcfFilterPhase::Done);
        match phase {
            VcfFilterPhase::Header {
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
                let reader = VcfReader::with_limits(raw, self.vcf_limits)?;
                validate_header_samples(reader.header(), self.somatic)?;
                for line in &reader.header().header_lines {
                    out.extend_from_slice(line);
                    out.push(b'\n');
                }
                Ok(self.report)
            }
            VcfFilterPhase::Body(mut body) => {
                if !body.pending_line.is_empty() {
                    {
                        let mut buf = body.inbox.lock().expect("vcf line feed poisoned");
                        buf.extend_from_slice(&body.pending_line);
                    }
                    Self::drain_body_lines(
                        &mut body.reader,
                        &mut body.record,
                        &self.config,
                        self.somatic,
                        out,
                        &mut self.report,
                    )?;
                }
                Ok(self.report)
            }
            VcfFilterPhase::Done => Ok(self.report),
        }
    }
}

/// Parse scientific configuration JSON for `moonwater.vcf-filter`.
///
/// Requires `passOnly`, `biallelicOnly`, `variantType`, `minQual`,
/// `missingQualPolicy`, and `chrom`. Optionally accepts additive somatic
/// `FORMAT` filter keys (`sampleIndex`, `minVaf`, `maxVaf`, `minAltReads`,
/// `missingFormatPolicy`). Rejects missing required fields, unknown keys,
/// duplicate keys, nested objects/arrays, invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "config is missing passOnly, biallelicOnly, variantType, minQual, missingQualPolicy, and chrom"
                .to_string(),
        ));
    }

    let mut pass_only: Option<bool> = None;
    let mut biallelic_only: Option<bool> = None;
    let mut variant_type: Option<VariantType> = None;
    let mut min_qual: Option<u64> = None;
    let mut missing_qual_policy: Option<MissingQualPolicy> = None;
    let mut chrom: Option<String> = None;
    let mut sample_index: Option<usize> = None;
    let mut min_vaf: Option<String> = None;
    let mut max_vaf: Option<String> = None;
    let mut min_alt_reads: Option<u64> = None;
    let mut missing_format_policy: Option<MissingFormatPolicy> = None;

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect(':')?;
        p.skip_ws();
        match key.as_str() {
            "passOnly" => {
                if pass_only.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `passOnly`".to_string(),
                    ));
                }
                pass_only = Some(p.parse_bool()?);
            }
            "biallelicOnly" => {
                if biallelic_only.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `biallelicOnly`".to_string(),
                    ));
                }
                biallelic_only = Some(p.parse_bool()?);
            }
            "variantType" => {
                if variant_type.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `variantType`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                variant_type = Some(match val.as_str() {
                    "all" => VariantType::All,
                    "snp" => VariantType::Snp,
                    "indel" => VariantType::Indel,
                    "mnp" => VariantType::Mnp,
                    "other" => VariantType::Other,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported variantType `{other}`; expected `all`, `snp`, `indel`, `mnp`, or `other`"
                        )));
                    }
                });
            }
            "minQual" => {
                if min_qual.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `minQual`".to_string(),
                    ));
                }
                min_qual = Some(p.parse_u64()?);
            }
            "missingQualPolicy" => {
                if missing_qual_policy.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `missingQualPolicy`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                missing_qual_policy = Some(match val.as_str() {
                    "keep" => MissingQualPolicy::Keep,
                    "drop" => MissingQualPolicy::Drop,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported missingQualPolicy `{other}`; expected `keep` or `drop`"
                        )));
                    }
                });
            }
            "chrom" => {
                if chrom.is_some() {
                    return Err(Error::InvalidConfig("duplicate field `chrom`".to_string()));
                }
                chrom = Some(p.parse_string()?);
            }
            "sampleIndex" => {
                if sample_index.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `sampleIndex`".to_string(),
                    ));
                }
                let raw = p.parse_u64()?;
                let idx = usize::try_from(raw)
                    .map_err(|_| Error::InvalidConfig("sampleIndex exceeds usize".to_string()))?;
                sample_index = Some(idx);
            }
            "minVaf" => {
                if min_vaf.is_some() {
                    return Err(Error::InvalidConfig("duplicate field `minVaf`".to_string()));
                }
                min_vaf = Some(p.parse_string()?);
            }
            "maxVaf" => {
                if max_vaf.is_some() {
                    return Err(Error::InvalidConfig("duplicate field `maxVaf`".to_string()));
                }
                max_vaf = Some(p.parse_string()?);
            }
            "minAltReads" => {
                if min_alt_reads.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `minAltReads`".to_string(),
                    ));
                }
                min_alt_reads = Some(p.parse_u64()?);
            }
            "missingFormatPolicy" => {
                if missing_format_policy.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `missingFormatPolicy`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                missing_format_policy = Some(match val.as_str() {
                    "drop" => MissingFormatPolicy::Drop,
                    "keep" => MissingFormatPolicy::Keep,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported missingFormatPolicy `{other}`; expected `drop` or `keep`"
                        )));
                    }
                });
            }
            other => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config field `{other}`"
                )));
            }
        }
        p.skip_ws();
        match p.peek() {
            Some(',') => p.i += 1,
            Some('}') => {
                p.i += 1;
                break;
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "expected `,` or `}` in config object".to_string(),
                ));
            }
        }
    }

    p.skip_ws();
    if p.i != p.s.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing data after config object".to_string(),
        ));
    }

    let config = Config {
        pass_only: pass_only
            .ok_or_else(|| Error::InvalidConfig("missing required field `passOnly`".to_string()))?,
        biallelic_only: biallelic_only.ok_or_else(|| {
            Error::InvalidConfig("missing required field `biallelicOnly`".to_string())
        })?,
        variant_type: variant_type.ok_or_else(|| {
            Error::InvalidConfig("missing required field `variantType`".to_string())
        })?,
        min_qual: min_qual
            .ok_or_else(|| Error::InvalidConfig("missing required field `minQual`".to_string()))?,
        missing_qual_policy: missing_qual_policy.ok_or_else(|| {
            Error::InvalidConfig("missing required field `missingQualPolicy`".to_string())
        })?,
        chrom: chrom
            .ok_or_else(|| Error::InvalidConfig("missing required field `chrom`".to_string()))?,
        sample_index: sample_index.unwrap_or(0),
        min_vaf: min_vaf.unwrap_or_default(),
        max_vaf: max_vaf.unwrap_or_default(),
        min_alt_reads: min_alt_reads.unwrap_or(0),
        missing_format_policy: missing_format_policy.unwrap_or(MissingFormatPolicy::Drop),
    };
    config.validate()?;
    Ok(config)
}

struct JsonParser<'a> {
    s: &'a str,
    i: usize,
}

impl JsonParser<'_> {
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

    fn expect(&mut self, expected: char) -> Result<(), Error> {
        match self.bump() {
            Some(ch) if ch == expected => Ok(()),
            _ => Err(Error::InvalidConfig(format!("expected `{expected}`"))),
        }
    }

    fn parse_bool(&mut self) -> Result<bool, Error> {
        if matches!(self.peek(), Some('{' | '[')) {
            return Err(Error::InvalidConfig(
                "nested config values are not supported".to_string(),
            ));
        }
        let rest = &self.s[self.i..];
        if rest.starts_with("true") {
            self.i += 4;
            Ok(true)
        } else if rest.starts_with("false") {
            self.i += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(
                "expected boolean `true` or `false`".to_string(),
            ))
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        if matches!(self.peek(), Some('{' | '[')) {
            return Err(Error::InvalidConfig(
                "nested config values are not supported".to_string(),
            ));
        }
        if self.bump() != Some('"') {
            return Err(Error::InvalidConfig("expected a JSON string".to_string()));
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                Some('"') => return Ok(out),
                Some('\\') => {
                    let esc = self.bump().ok_or_else(|| {
                        Error::InvalidConfig("unterminated escape sequence".to_string())
                    })?;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        _ => {
                            return Err(Error::InvalidConfig(format!(
                                "unsupported string escape `\\{esc}`"
                            )));
                        }
                    }
                }
                Some(ch) if (ch as u32) < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                Some(ch) => out.push(ch),
                None => {
                    return Err(Error::InvalidConfig("unterminated JSON string".to_string()));
                }
            }
        }
    }

    fn parse_u64(&mut self) -> Result<u64, Error> {
        self.skip_ws();
        match self.peek() {
            Some('{' | '[') => {
                return Err(Error::InvalidConfig(
                    "nested config values are not supported".to_string(),
                ));
            }
            Some('"') => return Err(Error::InvalidConfig("expected an integer".to_string())),
            _ => {}
        }
        let start = self.i;
        if self.peek() == Some('0') {
            self.bump();
            if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return Err(Error::InvalidConfig(
                    "leading zeros are not accepted".to_string(),
                ));
            }
        } else if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.bump();
            }
        } else {
            return Err(Error::InvalidConfig(
                "expected a non-negative integer".to_string(),
            ));
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E' | '+' | '-')) {
            return Err(Error::InvalidConfig(
                "only non-negative integers are accepted".to_string(),
            ));
        }
        let text = &self.s[start..self.i];
        text.parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("`{text}` exceeds u64")))
    }
}
