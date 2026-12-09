//! Moonwater Microtool: `moonwater.vcf-filter`
//! Version: `0.1.0`
//! Contract: `specs/tools/vcf-filter-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-vcfio` (internal, 0 external dependencies)
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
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
use std::io::{self, BufRead, Write};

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
}

impl Config {
    /// Maximum declared bound for `minQual`.
    pub const MAX_MIN_QUAL: u64 = 1_000_000_000;
    /// Maximum allowed byte length for `chrom`.
    pub const MAX_CHROM_LEN: usize = 256;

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
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Bound memory and work without
/// changing scientific results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single VCF input line.
    pub max_line_bytes: usize,
    /// Maximum number of VCF data records processed.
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
            Error::InvalidQual { .. } | Error::InvalidConfig(_) | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::VcfIo(err) => write!(f, "{err}"),
            Error::InvalidQual {
                line,
                record,
                value,
            } => write!(
                f,
                "invalid VCF QUAL value `{value}`; expected `.` or a non-negative finite decimal number (line {line}) (record {record})"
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
            Error::InvalidQual { .. } | Error::InvalidConfig(_) => None,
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

/// Exact allele classification matching `moonwater.vcf-stats` v0.1.0.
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

fn matches_variant_type(record: &VcfRecord, expected: VariantType) -> bool {
    let target = match expected {
        VariantType::All => return true,
        VariantType::Snp => AlleleClass::Snp,
        VariantType::Indel => AlleleClass::Indel,
        VariantType::Mnp => AlleleClass::Mnp,
        VariantType::Other => AlleleClass::Other,
    };

    if record.alt_raw == "." {
        return target == AlleleClass::Other;
    }

    let ref_bytes = record.ref_allele.as_bytes();
    record
        .alt_alleles()
        .all(|alt| classify_allele(ref_bytes, alt.as_bytes()) == target)
}

/// Evaluate exact `moonwater.vcf-filter` predicates on one validated [`VcfRecord`].
///
/// Validates `record.qual` unconditionally so malformed `QUAL` values are rejected
/// deterministically regardless of filter thresholds.
pub fn keep_record(record: &VcfRecord, config: &Config) -> Result<bool, InvalidQualError> {
    let qual_pass = match exact_qual_ge(&record.qual, config.min_qual)? {
        None => config.missing_qual_policy == MissingQualPolicy::Keep,
        Some(ge) => ge,
    };
    if !qual_pass {
        return Ok(false);
    }
    if config.pass_only && !record.is_pass() {
        return Ok(false);
    }
    if config.biallelic_only && (record.alt_raw == "." || record.alt_raw.contains(',')) {
        return Ok(false);
    }
    if !config.chrom.is_empty() && record.chrom != config.chrom {
        return Ok(false);
    }
    if !matches_variant_type(record, config.variant_type) {
        return Ok(false);
    }
    Ok(true)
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
    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader = VcfReader::with_limits(reader, vcf_limits)?;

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
        let keep = keep_record(&record, config).map_err(|_| Error::InvalidQual {
            line: line_no,
            record: rec_idx,
            value: record.qual.clone(),
        })?;
        report.records_read += 1;
        if keep {
            writer.write_all(vcf_reader.last_line())?;
            writer.write_all(b"\n")?;
            report.records_kept += 1;
        } else {
            report.records_dropped += 1;
        }
    }

    writer.flush()?;
    Ok(report)
}

/// Parse scientific configuration JSON for `moonwater.vcf-filter` v0.1.0.
///
/// Requires `passOnly`, `biallelicOnly`, `variantType`, `minQual`,
/// `missingQualPolicy`, and `chrom`. Rejects missing fields, unknown keys,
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
