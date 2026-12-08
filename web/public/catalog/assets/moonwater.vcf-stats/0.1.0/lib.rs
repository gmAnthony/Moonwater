//! Moonwater Microtool: `moonwater.vcf-stats`
//! Version: `0.1.0`
//! Contract: `specs/tools/vcf-stats-v1.md` (Numerical profile: Exact)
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
//! use moonwater_vcf_stats::{compute_vcf_stats, Config, Limits};
//!
//! let vcf: &[u8] = b"##fileformat=VCFv4.2\n\
//!                    #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
//!                    chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n\
//!                    chr1\t20\t.\tC\tA,CT\t40\tLowQual\t.\tGT\t1/2\n";
//! let stats = compute_vcf_stats(vcf, &Config::default(), &Limits::default())?;
//! assert_eq!(stats.sample_count, 1);
//! assert_eq!(stats.chrom_count, 1);
//! assert_eq!(stats.record_count, 2);
//! assert_eq!(stats.pass_count, 1);
//! assert_eq!(stats.snp_count, 2);
//! assert_eq!(stats.ts_count, 1);
//! assert_eq!(stats.tv_count, 1);
//! assert_eq!(stats.indel_count, 1);
//! assert_eq!(stats.multiallelic_count, 1);
//! # Ok::<(), moonwater_vcf_stats::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io::BufRead;

use moonwater_vcfio::{Error as VcfIoError, Limits as VcfIoLimits, VcfReader, VcfRecord};

/// Scientific configuration for `moonwater.vcf-stats` (empty object `{}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {}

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

/// Exact per-chromosome variant summary counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromStats {
    pub chrom: String,
    pub record_count: u64,
    pub pass_count: u64,
    pub snp_count: u64,
    pub ts_count: u64,
    pub tv_count: u64,
    pub indel_count: u64,
    pub mnp_count: u64,
    pub multiallelic_count: u64,
    pub other_count: u64,
}

impl ChromStats {
    fn new(chrom: String) -> Self {
        Self {
            chrom,
            record_count: 0,
            pass_count: 0,
            snp_count: 0,
            ts_count: 0,
            tv_count: 0,
            indel_count: 0,
            mnp_count: 0,
            multiallelic_count: 0,
            other_count: 0,
        }
    }
}

/// Exact genome-wide and per-chromosome VCF 4.x variant summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcfStats {
    pub sample_count: u64,
    pub chrom_count: u64,
    pub record_count: u64,
    pub pass_count: u64,
    pub snp_count: u64,
    pub ts_count: u64,
    pub tv_count: u64,
    pub indel_count: u64,
    pub mnp_count: u64,
    pub multiallelic_count: u64,
    pub other_count: u64,
    pub chromosomes: Vec<ChromStats>,
}

impl VcfStats {
    /// Derived transition-to-transversion ratio (`ts_count / tv_count`),
    /// or `None` when `tv_count == 0`.
    pub fn ti_tv_ratio(&self) -> Option<f64> {
        if self.tv_count == 0 {
            None
        } else {
            Some(self.ts_count as f64 / self.tv_count as f64)
        }
    }

    /// Derived fraction of records with `FILTER == "PASS"` (`pass_count / record_count`),
    /// or `None` when `record_count == 0`.
    pub fn pass_rate(&self) -> Option<f64> {
        if self.record_count == 0 {
            None
        } else {
            Some(self.pass_count as f64 / self.record_count as f64)
        }
    }

    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys,
    /// exact integers only, no insignificant whitespace, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256 + self.chromosomes.len() * 192);
        let _ = write!(
            out,
            "{{\"chromCount\":{},\"chromosomes\":[",
            self.chrom_count
        );
        for (i, c) in self.chromosomes.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"chrom\":");
            push_json_string(&mut out, &c.chrom);
            let _ = write!(
                out,
                ",\"indelCount\":{},\"mnpCount\":{},\"multiallelicCount\":{},\"otherCount\":{},\"passCount\":{},\"recordCount\":{},\"snpCount\":{},\"tsCount\":{},\"tvCount\":{}}}",
                c.indel_count,
                c.mnp_count,
                c.multiallelic_count,
                c.other_count,
                c.pass_count,
                c.record_count,
                c.snp_count,
                c.ts_count,
                c.tv_count,
            );
        }
        let _ = write!(
            out,
            "],\"indelCount\":{},\"mnpCount\":{},\"multiallelicCount\":{},\"otherCount\":{},\"passCount\":{},\"recordCount\":{},\"sampleCount\":{},\"snpCount\":{},\"tsCount\":{},\"tvCount\":{}}}",
            self.indel_count,
            self.mnp_count,
            self.multiallelic_count,
            self.other_count,
            self.pass_count,
            self.record_count,
            self.sample_count,
            self.snp_count,
            self.ts_count,
            self.tv_count,
        );
        out.into_bytes()
    }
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

/// Structured error returned by `moonwater.vcf-stats`.
#[derive(Debug)]
pub enum Error {
    /// Malformed VCF 4.x input, compressed input, limit exceeded in `vcfio`, or I/O error.
    VcfIo(VcfIoError),
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
    /// Exact integer counter overflowed `u64`.
    Overflow,
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::VcfIo(err) => err.is_limit(),
            Error::InvalidConfig(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::VcfIo(err) => write!(f, "{err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "variant counter overflowed u64"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::VcfIo(err) => Some(err),
            Error::InvalidConfig(_) | Error::Overflow => None,
        }
    }
}

impl From<VcfIoError> for Error {
    fn from(err: VcfIoError) -> Self {
        Error::VcfIo(err)
    }
}

#[inline]
fn inc(slot: &mut u64) -> Result<(), Error> {
    *slot = slot.checked_add(1).ok_or(Error::Overflow)?;
    Ok(())
}

#[inline]
fn is_acgt_allele(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes
            .iter()
            .all(|&b| matches!(b.to_ascii_uppercase(), b'A' | b'C' | b'G' | b'T'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlleleClass {
    SnpTs,
    SnpTv,
    Indel,
    Mnp,
    Other,
}

fn classify_allele(ref_bytes: &[u8], alt_bytes: &[u8]) -> AlleleClass {
    if !is_acgt_allele(ref_bytes) || !is_acgt_allele(alt_bytes) {
        return AlleleClass::Other;
    }
    if ref_bytes.len() == 1 && alt_bytes.len() == 1 {
        let r = ref_bytes[0].to_ascii_uppercase();
        let a = alt_bytes[0].to_ascii_uppercase();
        if r == a {
            return AlleleClass::Other;
        }
        return match (r, a) {
            (b'A', b'G') | (b'G', b'A') | (b'C', b'T') | (b'T', b'C') => AlleleClass::SnpTs,
            _ => AlleleClass::SnpTv,
        };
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

/// Compute exact genome-wide and per-chromosome summary statistics over plain-text VCF 4.x input.
///
/// Time: `O(B + C log C)` where `B` = input bytes and `C` = distinct chromosomes.
/// Space: `O(L_max + C)` where `L_max` = maximum line bytes and `C` = distinct chromosomes.
pub fn compute_vcf_stats<R: BufRead>(
    reader: R,
    _config: &Config,
    limits: &Limits,
) -> Result<VcfStats, Error> {
    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader = VcfReader::with_limits(reader, vcf_limits)?;
    let sample_count = vcf_reader.header().sample_count as u64;
    let mut record = VcfRecord::default();

    let mut chrom_to_idx: HashMap<String, usize> = HashMap::new();
    let mut chroms: Vec<ChromStats> = Vec::new();

    let mut record_count: u64 = 0;
    let mut pass_count: u64 = 0;
    let mut snp_count: u64 = 0;
    let mut ts_count: u64 = 0;
    let mut tv_count: u64 = 0;
    let mut indel_count: u64 = 0;
    let mut mnp_count: u64 = 0;
    let mut multiallelic_count: u64 = 0;
    let mut other_count: u64 = 0;

    while vcf_reader.read_record(&mut record)? {
        let chrom_idx = if let Some(&idx) = chrom_to_idx.get(record.chrom.as_str()) {
            idx
        } else {
            let idx = chroms.len();
            let owned = record.chrom.clone();
            chrom_to_idx.insert(owned.clone(), idx);
            chroms.push(ChromStats::new(owned));
            idx
        };
        let cs = &mut chroms[chrom_idx];

        inc(&mut record_count)?;
        inc(&mut cs.record_count)?;

        if record.is_pass() {
            inc(&mut pass_count)?;
            inc(&mut cs.pass_count)?;
        }

        if record.alt_raw == "." {
            inc(&mut other_count)?;
            inc(&mut cs.other_count)?;
            continue;
        }

        let ref_bytes = record.ref_allele.as_bytes();
        let mut allele_count: usize = 0;
        for alt in record.alt_alleles() {
            allele_count += 1;
            match classify_allele(ref_bytes, alt.as_bytes()) {
                AlleleClass::SnpTs => {
                    inc(&mut snp_count)?;
                    inc(&mut cs.snp_count)?;
                    inc(&mut ts_count)?;
                    inc(&mut cs.ts_count)?;
                }
                AlleleClass::SnpTv => {
                    inc(&mut snp_count)?;
                    inc(&mut cs.snp_count)?;
                    inc(&mut tv_count)?;
                    inc(&mut cs.tv_count)?;
                }
                AlleleClass::Indel => {
                    inc(&mut indel_count)?;
                    inc(&mut cs.indel_count)?;
                }
                AlleleClass::Mnp => {
                    inc(&mut mnp_count)?;
                    inc(&mut cs.mnp_count)?;
                }
                AlleleClass::Other => {
                    inc(&mut other_count)?;
                    inc(&mut cs.other_count)?;
                }
            }
        }

        if allele_count > 1 {
            inc(&mut multiallelic_count)?;
            inc(&mut cs.multiallelic_count)?;
        }
    }

    // Sort chromosomes by exact ASCII lexicographical order.
    chroms.sort_unstable_by(|a, b| a.chrom.as_bytes().cmp(b.chrom.as_bytes()));

    Ok(VcfStats {
        sample_count,
        chrom_count: chroms.len() as u64,
        record_count,
        pass_count,
        snp_count,
        ts_count,
        tv_count,
        indel_count,
        mnp_count,
        multiallelic_count,
        other_count,
        chromosomes: chroms,
    })
}

/// Parse scientific configuration JSON for `moonwater.vcf-stats` v0.1.0.
///
/// Accepts strictly the empty JSON object `{}` (with optional JSON whitespace)
/// and rejects unknown keys, non-object JSON, invalid UTF-8, or trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let trimmed = text.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'));
    let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return Err(Error::InvalidConfig(
            "config must be an empty JSON object `{}`".to_string(),
        ));
    };
    if inner
        .trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
        .is_empty()
    {
        Ok(Config {})
    } else {
        Err(Error::InvalidConfig(
            "moonwater.vcf-stats accepts no configuration fields; expected `{}`".to_string(),
        ))
    }
}
