//! Moonwater Microtool: `moonwater.vcf-stats`
//! Version: `1.0.0`
//! Contract: `specs/tools/vcf-stats-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-vcfio` (internal, 0 external dependencies)
//! Data-flow: `O(1)-streaming`; inputs `variants` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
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

use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write as _};
use std::io::{self, BufRead, Read};
use std::sync::{Arc, Mutex};

use moonwater_vcfio::{Error as VcfIoError, Limits as VcfIoLimits, VcfReader, VcfRecord};

/// Scientific configuration for `moonwater.vcf-stats`.
///
/// Defaults to `{}` (`include_sv_breakdown: false`), preserving byte-identical
/// `1.0.0` canonical JSON output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    /// When `true`, emit additive `bndCount` and `svTypeCounts` summary fields
    /// derived from `INFO/SVTYPE`, symbolic `<TYPE>` ALT alleles, and VCF 4.x
    /// bracketed breakend (`BND`) alleles. Defaults to `false`.
    pub include_sv_breakdown: bool,
}

impl Config {
    /// Return a copy of this configuration with opt-in SV/BND breakdown enabled/disabled.
    pub const fn with_sv_breakdown(mut self, include_sv_breakdown: bool) -> Self {
        self.include_sv_breakdown = include_sv_breakdown;
        self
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
    /// Whether opt-in SV/BND breakdown (`includeSvBreakdown: true`) was requested.
    pub include_sv_breakdown: bool,
    /// Exact count of breakend (`BND`) records when `include_sv_breakdown` is `true`.
    pub bnd_count: u64,
    /// Exact per-SV-type record counts when `include_sv_breakdown` is `true` (sorted keys).
    pub sv_type_counts: BTreeMap<String, u64>,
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
        out.push('{');
        if self.include_sv_breakdown {
            let _ = write!(out, "\"bndCount\":{},", self.bnd_count);
        }
        let _ = write!(out, "\"chromCount\":{},\"chromosomes\":[", self.chrom_count);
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
            "],\"indelCount\":{},\"mnpCount\":{},\"multiallelicCount\":{},\"otherCount\":{},\"passCount\":{},\"recordCount\":{},\"sampleCount\":{},\"snpCount\":{}",
            self.indel_count,
            self.mnp_count,
            self.multiallelic_count,
            self.other_count,
            self.pass_count,
            self.record_count,
            self.sample_count,
            self.snp_count,
        );
        if self.include_sv_breakdown {
            out.push_str(",\"svTypeCounts\":{");
            for (i, (sv_type, count)) in self.sv_type_counts.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_json_string(&mut out, sv_type);
                let _ = write!(out, ":{count}");
            }
            out.push('}');
        }
        let _ = write!(
            out,
            ",\"tsCount\":{},\"tvCount\":{}}}",
            self.ts_count, self.tv_count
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

#[inline]
fn add_checked(slot: &mut u64, delta: u64) -> Result<(), Error> {
    *slot = slot.checked_add(delta).ok_or(Error::Overflow)?;
    Ok(())
}

fn extract_info_field(raw_line: &[u8]) -> &str {
    std::str::from_utf8(raw_line)
        .ok()
        .and_then(|s| s.split('\t').nth(7))
        .unwrap_or(".")
}

fn parse_info_svtype(info: &str) -> Option<&str> {
    if info == "." {
        return None;
    }
    for entry in info.split(';') {
        if let Some(val) = entry.strip_prefix("SVTYPE=") {
            if !val.is_empty() && val != "." {
                return Some(val);
            }
        }
    }
    None
}

fn is_bnd_alt(alt: &str) -> bool {
    let bracket = if alt.contains('[') {
        '['
    } else if alt.contains(']') {
        ']'
    } else {
        return false;
    };
    let other = if bracket == '[' { ']' } else { '[' };
    if alt.contains(other) {
        return false;
    }
    let Some(first) = alt.find(bracket) else {
        return false;
    };
    let Some(rel_second) = alt[first + 1..].find(bracket) else {
        return false;
    };
    let second = first + 1 + rel_second;
    if alt[second + 1..].contains(bracket) {
        return false;
    }
    let prefix = &alt[..first];
    let suffix = &alt[second + 1..];
    if prefix.is_empty() == suffix.is_empty() {
        return false;
    }
    let interior = &alt[first + 1..second];
    let Some((mate_chrom, pos_str)) = interior.rsplit_once(':') else {
        return false;
    };
    !mate_chrom.is_empty() && pos_str.parse::<u64>().is_ok_and(|p| p >= 1)
}

fn symbolic_base_type(alt: &str) -> Option<&str> {
    if alt.len() < 3 || !alt.starts_with('<') || !alt.ends_with('>') {
        return None;
    }
    let inner = &alt[1..alt.len() - 1];
    let base = inner.split(':').next().unwrap_or("");
    if base.is_empty() {
        None
    } else {
        Some(base)
    }
}

struct VcfStatsAccumulator {
    chrom_to_idx: HashMap<String, usize>,
    chroms: Vec<ChromStats>,
    record_count: u64,
    pass_count: u64,
    snp_count: u64,
    ts_count: u64,
    tv_count: u64,
    indel_count: u64,
    mnp_count: u64,
    multiallelic_count: u64,
    other_count: u64,
    include_sv_breakdown: bool,
    bnd_count: u64,
    sv_type_counts: BTreeMap<String, u64>,
}

impl VcfStatsAccumulator {
    fn new(include_sv_breakdown: bool) -> Self {
        Self {
            chrom_to_idx: HashMap::new(),
            chroms: Vec::new(),
            record_count: 0,
            pass_count: 0,
            snp_count: 0,
            ts_count: 0,
            tv_count: 0,
            indel_count: 0,
            mnp_count: 0,
            multiallelic_count: 0,
            other_count: 0,
            include_sv_breakdown,
            bnd_count: 0,
            sv_type_counts: BTreeMap::new(),
        }
    }

    fn push_fields(
        &mut self,
        chrom: &str,
        ref_allele: &str,
        alt_raw: &str,
        is_pass: bool,
        info_raw: &str,
    ) -> Result<(), Error> {
        let chrom_idx = if let Some(&idx) = self.chrom_to_idx.get(chrom) {
            idx
        } else {
            let idx = self.chroms.len();
            let owned = chrom.to_owned();
            self.chrom_to_idx.insert(owned.clone(), idx);
            self.chroms.push(ChromStats::new(owned));
            idx
        };
        let cs = &mut self.chroms[chrom_idx];

        inc(&mut self.record_count)?;
        inc(&mut cs.record_count)?;

        if is_pass {
            inc(&mut self.pass_count)?;
            inc(&mut cs.pass_count)?;
        }

        if self.include_sv_breakdown {
            let info_svtype = parse_info_svtype(info_raw);
            let mut has_bnd_alt = false;
            let mut symbolic_types: Vec<&str> = Vec::new();
            if alt_raw != "." {
                for alt in alt_raw.split(',') {
                    if is_bnd_alt(alt) {
                        has_bnd_alt = true;
                    } else if let Some(sym) = symbolic_base_type(alt) {
                        if !symbolic_types.contains(&sym) {
                            symbolic_types.push(sym);
                        }
                    }
                }
            }
            let is_bnd = info_svtype == Some("BND") || has_bnd_alt;
            if is_bnd {
                inc(&mut self.bnd_count)?;
            }
            if let Some(svtype) = info_svtype {
                let slot = self.sv_type_counts.entry(svtype.to_owned()).or_insert(0);
                inc(slot)?;
            } else if is_bnd {
                let slot = self.sv_type_counts.entry("BND".to_owned()).or_insert(0);
                inc(slot)?;
            } else {
                for sym in symbolic_types {
                    let slot = self.sv_type_counts.entry(sym.to_owned()).or_insert(0);
                    inc(slot)?;
                }
            }
        }

        if alt_raw == "." {
            inc(&mut self.other_count)?;
            inc(&mut cs.other_count)?;
            return Ok(());
        }

        let ref_bytes = ref_allele.as_bytes();
        let mut allele_count: usize = 0;
        for alt in alt_raw.split(',') {
            allele_count += 1;
            match classify_allele(ref_bytes, alt.as_bytes()) {
                AlleleClass::SnpTs => {
                    inc(&mut self.snp_count)?;
                    inc(&mut cs.snp_count)?;
                    inc(&mut self.ts_count)?;
                    inc(&mut cs.ts_count)?;
                }
                AlleleClass::SnpTv => {
                    inc(&mut self.snp_count)?;
                    inc(&mut cs.snp_count)?;
                    inc(&mut self.tv_count)?;
                    inc(&mut cs.tv_count)?;
                }
                AlleleClass::Indel => {
                    inc(&mut self.indel_count)?;
                    inc(&mut cs.indel_count)?;
                }
                AlleleClass::Mnp => {
                    inc(&mut self.mnp_count)?;
                    inc(&mut cs.mnp_count)?;
                }
                AlleleClass::Other => {
                    inc(&mut self.other_count)?;
                    inc(&mut cs.other_count)?;
                }
            }
        }

        if allele_count > 1 {
            inc(&mut self.multiallelic_count)?;
            inc(&mut cs.multiallelic_count)?;
        }

        Ok(())
    }

    fn merge_from(&mut self, other: VcfStatsAccumulator) -> Result<(), Error> {
        add_checked(&mut self.record_count, other.record_count)?;
        add_checked(&mut self.pass_count, other.pass_count)?;
        add_checked(&mut self.snp_count, other.snp_count)?;
        add_checked(&mut self.ts_count, other.ts_count)?;
        add_checked(&mut self.tv_count, other.tv_count)?;
        add_checked(&mut self.indel_count, other.indel_count)?;
        add_checked(&mut self.mnp_count, other.mnp_count)?;
        add_checked(&mut self.multiallelic_count, other.multiallelic_count)?;
        add_checked(&mut self.other_count, other.other_count)?;
        add_checked(&mut self.bnd_count, other.bnd_count)?;
        for (k, v) in other.sv_type_counts {
            let slot = self.sv_type_counts.entry(k).or_insert(0);
            add_checked(slot, v)?;
        }

        for ocs in other.chroms {
            if let Some(&idx) = self.chrom_to_idx.get(ocs.chrom.as_str()) {
                let cs = &mut self.chroms[idx];
                add_checked(&mut cs.record_count, ocs.record_count)?;
                add_checked(&mut cs.pass_count, ocs.pass_count)?;
                add_checked(&mut cs.snp_count, ocs.snp_count)?;
                add_checked(&mut cs.ts_count, ocs.ts_count)?;
                add_checked(&mut cs.tv_count, ocs.tv_count)?;
                add_checked(&mut cs.indel_count, ocs.indel_count)?;
                add_checked(&mut cs.mnp_count, ocs.mnp_count)?;
                add_checked(&mut cs.multiallelic_count, ocs.multiallelic_count)?;
                add_checked(&mut cs.other_count, ocs.other_count)?;
            } else {
                let idx = self.chroms.len();
                self.chrom_to_idx.insert(ocs.chrom.clone(), idx);
                self.chroms.push(ocs);
            }
        }

        Ok(())
    }

    fn finish(mut self, sample_count: u64) -> VcfStats {
        // Sort chromosomes by exact ASCII lexicographical order.
        self.chroms
            .sort_unstable_by(|a, b| a.chrom.as_bytes().cmp(b.chrom.as_bytes()));

        VcfStats {
            sample_count,
            chrom_count: self.chroms.len() as u64,
            record_count: self.record_count,
            pass_count: self.pass_count,
            snp_count: self.snp_count,
            ts_count: self.ts_count,
            tv_count: self.tv_count,
            indel_count: self.indel_count,
            mnp_count: self.mnp_count,
            multiallelic_count: self.multiallelic_count,
            other_count: self.other_count,
            chromosomes: self.chroms,
            include_sv_breakdown: self.include_sv_breakdown,
            bnd_count: self.bnd_count,
            sv_type_counts: self.sv_type_counts,
        }
    }
}

/// Target input VCF bytes packed per work batch when `Limits::threads > 1` (ADR-0006).
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_TARGET_BYTES: usize = 256 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_MAX_RECORDS: usize = 16_384;

#[cfg(not(target_arch = "wasm32"))]
struct VcfStatsBatch {
    first_record: u64,
    source_bytes: usize,
    chroms: String,
    chrom_ends: Vec<usize>,
    refs: String,
    ref_ends: Vec<usize>,
    alts: String,
    alt_ends: Vec<usize>,
    infos: String,
    info_ends: Vec<usize>,
    is_pass: Vec<bool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl VcfStatsBatch {
    fn new() -> Self {
        Self {
            first_record: 0,
            source_bytes: 0,
            chroms: String::with_capacity(32 * 1024),
            chrom_ends: Vec::with_capacity(4096),
            refs: String::with_capacity(32 * 1024),
            ref_ends: Vec::with_capacity(4096),
            alts: String::with_capacity(32 * 1024),
            alt_ends: Vec::with_capacity(4096),
            infos: String::new(),
            info_ends: Vec::new(),
            is_pass: Vec::with_capacity(4096),
        }
    }

    fn reset(&mut self, first_record: u64) {
        self.first_record = first_record;
        self.source_bytes = 0;
        self.chroms.clear();
        self.chrom_ends.clear();
        self.refs.clear();
        self.ref_ends.clear();
        self.alts.clear();
        self.alt_ends.clear();
        self.infos.clear();
        self.info_ends.clear();
        self.is_pass.clear();
    }

    fn push(&mut self, record: &VcfRecord, raw_line: &[u8], include_sv: bool) {
        self.chroms.push_str(&record.chrom);
        self.chrom_ends.push(self.chroms.len());
        self.refs.push_str(&record.ref_allele);
        self.ref_ends.push(self.refs.len());
        self.alts.push_str(&record.alt_raw);
        self.alt_ends.push(self.alts.len());
        if include_sv {
            self.infos.push_str(extract_info_field(raw_line));
            self.info_ends.push(self.infos.len());
        }
        self.is_pass.push(record.is_pass());
        self.source_bytes = self
            .source_bytes
            .saturating_add(raw_line.len().saturating_add(1).max(1));
    }

    fn is_empty(&self) -> bool {
        self.is_pass.is_empty()
    }

    fn is_full(&self) -> bool {
        self.source_bytes >= PARALLEL_BATCH_TARGET_BYTES
            || self.is_pass.len() >= PARALLEL_BATCH_MAX_RECORDS
    }
}

/// Deterministic parallel VCF stats reducer (`Limits::threads > 1`, ADR-0006 Pattern 1).
///
/// The calling thread owns `reader` (no `Send` bound required), validates the
/// VCF header, and streams validated record fields in flat recycled batches over
/// a bounded `sync_channel(2 * threads)`. Workers accumulate into thread-local
/// chromosome maps without lock contention and merge deterministically at EOF.
#[cfg(not(target_arch = "wasm32"))]
fn compute_vcf_stats_parallel<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<VcfStats, Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader = VcfReader::with_limits(reader, vcf_limits)?;
    let sample_count = vcf_reader.header().sample_count as u64;
    let include_sv = config.include_sv_breakdown;

    let threads = limits.threads;
    let channel_cap = threads.saturating_mul(2).max(2);
    let (work_tx, work_rx) = mpsc::sync_channel::<VcfStatsBatch>(channel_cap);
    let work_rx = Arc::new(Mutex::new(work_rx));
    let (recycle_tx, recycle_rx) =
        mpsc::sync_channel::<VcfStatsBatch>(channel_cap.saturating_add(threads));
    let earliest_error = Arc::new(AtomicU64::new(u64::MAX));

    let (reader_err, mut worker_results) = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let rec_tx = recycle_tx.clone();
            let err_fence = Arc::clone(&earliest_error);
            handles.push(scope.spawn(move || {
                let mut acc = VcfStatsAccumulator::new(include_sv);
                let mut first_err: Option<(u64, Error)> = None;

                loop {
                    let batch = {
                        let guard = rx.lock().expect("vcf-stats work queue poisoned");
                        guard.recv()
                    };
                    let Ok(batch) = batch else {
                        break;
                    };

                    if batch.first_record >= err_fence.load(Ordering::Acquire) {
                        let _ = rec_tx.try_send(batch);
                        break;
                    }

                    let mut c_start = 0usize;
                    let mut r_start = 0usize;
                    let mut a_start = 0usize;
                    let mut i_start = 0usize;
                    let mut hit_err = false;
                    for (offset, &is_pass) in batch.is_pass.iter().enumerate() {
                        let record_idx = batch.first_record + offset as u64;
                        if record_idx >= err_fence.load(Ordering::Acquire) {
                            hit_err = true;
                            break;
                        }
                        let c_end = batch.chrom_ends[offset];
                        let r_end = batch.ref_ends[offset];
                        let a_end = batch.alt_ends[offset];
                        let chrom = &batch.chroms[c_start..c_end];
                        let ref_allele = &batch.refs[r_start..r_end];
                        let alt_raw = &batch.alts[a_start..a_end];
                        let info_raw = if include_sv {
                            let i_end = batch.info_ends[offset];
                            let s = &batch.infos[i_start..i_end];
                            i_start = i_end;
                            s
                        } else {
                            "."
                        };
                        c_start = c_end;
                        r_start = r_end;
                        a_start = a_end;

                        if let Err(err) =
                            acc.push_fields(chrom, ref_allele, alt_raw, is_pass, info_raw)
                        {
                            err_fence.fetch_min(record_idx, Ordering::AcqRel);
                            first_err = Some((record_idx, err));
                            hit_err = true;
                            break;
                        }
                    }

                    let _ = rec_tx.try_send(batch);
                    if hit_err {
                        break;
                    }
                }

                (acc, first_err)
            }));
        }

        // Drop coordinator's worker-side handles immediately so early worker exit unblocks `send`.
        drop(work_rx);
        drop(recycle_tx);

        let take_batch = |first_record: u64| -> VcfStatsBatch {
            let mut b = recycle_rx
                .try_recv()
                .unwrap_or_else(|_| VcfStatsBatch::new());
            b.reset(first_record);
            b
        };

        let mut reader_err: Option<(u64, Error)> = None;
        let mut next_record: u64 = 0;
        let mut batch = take_batch(0);
        let mut record = VcfRecord::default();

        loop {
            if next_record >= earliest_error.load(Ordering::Acquire) {
                break;
            }
            match vcf_reader.read_record(&mut record) {
                Ok(true) => {
                    batch.push(&record, vcf_reader.last_line(), include_sv);
                    next_record += 1;
                    if batch.is_full() {
                        let filled = std::mem::replace(&mut batch, take_batch(next_record));
                        if work_tx.send(filled).is_err() {
                            break;
                        }
                    }
                }
                Ok(false) => {
                    if !batch.is_empty()
                        && batch.first_record < earliest_error.load(Ordering::Acquire)
                    {
                        let _ = work_tx.send(batch);
                    }
                    break;
                }
                Err(vcf_err) => {
                    if !batch.is_empty()
                        && batch.first_record < earliest_error.load(Ordering::Acquire)
                    {
                        let _ = work_tx.send(batch);
                    }
                    earliest_error.fetch_min(next_record, Ordering::AcqRel);
                    reader_err = Some((next_record, Error::VcfIo(vcf_err)));
                    break;
                }
            }
        }

        drop(work_tx);

        let mut results = Vec::with_capacity(handles.len());
        for handle in handles {
            results.push(handle.join().expect("vcf-stats worker thread panicked"));
        }
        (reader_err, results)
    });

    // Exact single-thread error precedence: globally smallest `record_idx` wins.
    let mut earliest: Option<(u64, Error)> = reader_err;
    for (_, worker_err) in &mut worker_results {
        if let Some((rec_idx, err)) = worker_err.take() {
            match &earliest {
                Some((best_rec, _)) if *best_rec <= rec_idx => {}
                _ => earliest = Some((rec_idx, err)),
            }
        }
    }
    if let Some((_, err)) = earliest {
        return Err(err);
    }

    let largest_idx = worker_results
        .iter()
        .enumerate()
        .max_by_key(|(_, (acc, _))| acc.chroms.len())
        .map(|(i, _)| i)
        .unwrap_or(0);
    let (mut merged, _) = worker_results.swap_remove(largest_idx);
    for (other, _) in worker_results {
        merged.merge_from(other)?;
    }

    Ok(merged.finish(sample_count))
}

/// Compute exact genome-wide and per-chromosome summary statistics over plain-text VCF 4.x input.
///
/// Time: `O(B + C log C)` where `B` = input bytes and `C` = distinct chromosomes.
/// Space: `O(L_max + C)` where `L_max` = maximum line bytes and `C` = distinct chromosomes.
pub fn compute_vcf_stats<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<VcfStats, Error> {
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        return compute_vcf_stats_parallel(reader, config, limits);
    }

    let vcf_limits = VcfIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut vcf_reader = VcfReader::with_limits(reader, vcf_limits)?;
    let sample_count = vcf_reader.header().sample_count as u64;
    let mut record = VcfRecord::default();
    let mut acc = VcfStatsAccumulator::new(config.include_sv_breakdown);

    while vcf_reader.read_record(&mut record)? {
        let info_raw = if config.include_sv_breakdown {
            extract_info_field(vcf_reader.last_line())
        } else {
            "."
        };
        acc.push_fields(
            &record.chrom,
            &record.ref_allele,
            &record.alt_raw,
            record.is_pass(),
            info_raw,
        )?;
    }

    Ok(acc.finish(sample_count))
}

/// Record-level `moonwater.vcf-stats` sink for fused single-pass VCF pipelines
/// (Constitution Article 13 Phase E).
///
/// Shares 100% of allele classification, Ti/Tv accounting, per-chromosome stats,
/// and SVTYPE breakdown logic with [`compute_vcf_stats`] without intermediate VCF
/// serialization or re-parsing.
pub struct VcfStatsRecordSink {
    include_sv_breakdown: bool,
    acc: VcfStatsAccumulator,
}

impl VcfStatsRecordSink {
    /// Construct a record-level VCF statistics sink with explicit scientific [`Config`].
    pub fn new(config: &Config) -> Self {
        Self {
            include_sv_breakdown: config.include_sv_breakdown,
            acc: VcfStatsAccumulator::new(config.include_sv_breakdown),
        }
    }

    /// Observe one decoded [`VcfRecord`] and its backing `raw_line` (for optional `SVTYPE` lookup).
    pub fn observe_record(&mut self, record: &VcfRecord, raw_line: &[u8]) -> Result<(), Error> {
        let info_raw = if self.include_sv_breakdown {
            extract_info_field(raw_line)
        } else {
            "."
        };
        self.acc.push_fields(
            &record.chrom,
            &record.ref_allele,
            &record.alt_raw,
            record.is_pass(),
            info_raw,
        )
    }

    /// Merge another [`VcfStatsRecordSink`] into `self` associatively (deterministic across thread counts).
    pub fn merge(&mut self, other: Self) -> Result<(), Error> {
        self.acc.merge_from(other.acc)
    }

    /// Finalize exact [`VcfStats`] using the header's `sample_count`.
    pub fn finish(self, sample_count: u64) -> VcfStats {
        self.acc.finish(sample_count)
    }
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

struct VcfStatsBody {
    inbox: Arc<Mutex<Vec<u8>>>,
    reader: VcfReader<SharedLineFeed>,
    record: VcfRecord,
    sample_count: u64,
    pending_line: Vec<u8>,
}

enum VcfStatsPhase {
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
    Body(Box<VcfStatsBody>),
    Done,
}

/// Push-based incremental plain-text VCF 4.x statistics session (`moonwater-stream-v1`).
///
/// Shares [`VcfReader`] validation and [`VcfStatsAccumulator`] with [`compute_vcf_stats`],
/// producing bit-for-bit identical [`VcfStats`] across arbitrary push chunk boundaries.
pub struct VcfStatsStream {
    vcf_limits: VcfIoLimits,
    phase: VcfStatsPhase,
    acc: VcfStatsAccumulator,
}

impl VcfStatsStream {
    /// Construct a push-streaming VCF statistics session with explicit limits.
    pub fn new(config: &Config, limits: &Limits) -> Self {
        Self {
            vcf_limits: VcfIoLimits::new(limits.max_line_bytes, limits.max_records),
            phase: VcfStatsPhase::Header {
                prefix: [0u8; VCF_MAGIC_LEN],
                prefix_len: 0,
                magic_checked: false,
                seen_fileformat: false,
                header_lines: 0,
                header_bytes: 0,
                header_buf: Vec::new(),
                pending_line: Vec::new(),
            },
            acc: VcfStatsAccumulator::new(config.include_sv_breakdown),
        }
    }

    fn drain_body_lines(
        reader: &mut VcfReader<SharedLineFeed>,
        record: &mut VcfRecord,
        acc: &mut VcfStatsAccumulator,
    ) -> Result<(), Error> {
        while reader.read_record(record)? {
            let info_raw = if acc.include_sv_breakdown {
                extract_info_field(reader.last_line())
            } else {
                "."
            };
            acc.push_fields(
                &record.chrom,
                &record.ref_allele,
                &record.alt_raw,
                record.is_pass(),
                info_raw,
            )?;
        }
        Ok(())
    }

    /// Push the next chunk of plain-text VCF 4.x bytes.
    pub fn push(&mut self, mut chunk: &[u8]) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, VcfStatsPhase::Done);
        match self.push_phase(phase, &mut chunk) {
            Ok(next_phase) => {
                self.phase = next_phase;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    fn push_phase(
        &mut self,
        mut phase: VcfStatsPhase,
        chunk: &mut &[u8],
    ) -> Result<VcfStatsPhase, Error> {
        let max_line = self.vcf_limits.max_line_bytes;

        while !chunk.is_empty() {
            match &mut phase {
                VcfStatsPhase::Header {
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
                                         header_bytes: &mut usize|
                     -> Result<(usize, Option<Box<VcfStatsBody>>), Error> {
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
                                        let sample_count = reader.header().sample_count as u64;
                                        return Ok((
                                            orig_len - slice.len(),
                                            Some(Box::new(VcfStatsBody {
                                                inbox,
                                                reader,
                                                record: VcfRecord::default(),
                                                sample_count,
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
                        )?;
                        if let Some(body) = transition {
                            phase = VcfStatsPhase::Body(body);
                            let leftover = &pref[consumed..];
                            if !leftover.is_empty() {
                                let mut leftover_slice = leftover;
                                phase = self.push_phase(phase, &mut leftover_slice)?;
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
                        )?;
                        *chunk = &chunk[consumed..];
                        if let Some(body) = transition {
                            phase = VcfStatsPhase::Body(body);
                        }
                    }
                }

                VcfStatsPhase::Body(body) => {
                    let bytes = *chunk;
                    *chunk = &[];

                    let tail = if let Some(last_nl) = bytes.iter().rposition(|&b| b == b'\n') {
                        {
                            let mut buf = body.inbox.lock().expect("vcf line feed poisoned");
                            buf.extend_from_slice(&body.pending_line);
                            buf.extend_from_slice(&bytes[..=last_nl]);
                        }
                        body.pending_line.clear();
                        Self::drain_body_lines(&mut body.reader, &mut body.record, &mut self.acc)?;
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
                                &mut self.acc,
                            )?;
                        } else {
                            body.pending_line.extend_from_slice(tail);
                        }
                    }
                }

                VcfStatsPhase::Done => {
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

    /// Signal EOF, validate any trailing unterminated header or data line, and
    /// return exact [`VcfStats`].
    pub fn finish(mut self) -> Result<VcfStats, Error> {
        let phase = std::mem::replace(&mut self.phase, VcfStatsPhase::Done);
        match phase {
            VcfStatsPhase::Header {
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
                let sample_count = reader.header().sample_count as u64;
                Ok(self.acc.finish(sample_count))
            }
            VcfStatsPhase::Body(mut body) => {
                if !body.pending_line.is_empty() {
                    {
                        let mut buf = body.inbox.lock().expect("vcf line feed poisoned");
                        buf.extend_from_slice(&body.pending_line);
                    }
                    Self::drain_body_lines(&mut body.reader, &mut body.record, &mut self.acc)?;
                }
                Ok(self.acc.finish(body.sample_count))
            }
            VcfStatsPhase::Done => Err(Error::VcfIo(
                VcfReader::with_limits(&b""[..], self.vcf_limits)
                    .err()
                    .expect("empty buffer fails VcfReader"),
            )),
        }
    }
}

/// Parse scientific configuration JSON for `moonwater.vcf-stats`.
///
/// Accepts `{}` (default `includeSvBreakdown: false`) or `{"includeSvBreakdown": true|false}`.
/// Rejects unknown keys, duplicate keys, non-boolean values, non-object JSON,
/// invalid UTF-8, or trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let skip_ws = |p: &mut usize| {
        while matches!(bytes.get(*p), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            *p += 1;
        }
    };

    skip_ws(&mut pos);
    if bytes.get(pos) != Some(&b'{') {
        return Err(Error::InvalidConfig(
            "config must be a JSON object `{}`".to_string(),
        ));
    }
    pos += 1;
    skip_ws(&mut pos);

    let mut include_sv_breakdown: Option<bool> = None;
    if bytes.get(pos) != Some(&b'}') {
        loop {
            skip_ws(&mut pos);
            if bytes.get(pos) != Some(&b'"') {
                return Err(Error::InvalidConfig(
                    "expected string key in config object".to_string(),
                ));
            }
            pos += 1;
            let key_start = pos;
            while let Some(&b) = bytes.get(pos) {
                if b == b'"' {
                    break;
                }
                if b == b'\\' || b < 0x20 {
                    return Err(Error::InvalidConfig(
                        "invalid character in config key".to_string(),
                    ));
                }
                pos += 1;
            }
            if bytes.get(pos) != Some(&b'"') {
                return Err(Error::InvalidConfig(
                    "unterminated key string in config".to_string(),
                ));
            }
            let key = &text[key_start..pos];
            pos += 1;
            skip_ws(&mut pos);
            if bytes.get(pos) != Some(&b':') {
                return Err(Error::InvalidConfig(
                    "expected `:` after config key".to_string(),
                ));
            }
            pos += 1;
            skip_ws(&mut pos);

            match key {
                "includeSvBreakdown" => {
                    if include_sv_breakdown.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `includeSvBreakdown`".to_string(),
                        ));
                    }
                    if bytes[pos..].starts_with(b"true") {
                        pos += 4;
                        include_sv_breakdown = Some(true);
                    } else if bytes[pos..].starts_with(b"false") {
                        pos += 5;
                        include_sv_breakdown = Some(false);
                    } else {
                        return Err(Error::InvalidConfig(
                            "key `includeSvBreakdown` must be a JSON boolean".to_string(),
                        ));
                    }
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}`"
                    )));
                }
            }

            skip_ws(&mut pos);
            match bytes.get(pos) {
                Some(&b',') => pos += 1,
                Some(&b'}') => break,
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in config object".to_string(),
                    ));
                }
            }
        }
    }

    if bytes.get(pos) != Some(&b'}') {
        return Err(Error::InvalidConfig(
            "expected `}` at end of config object".to_string(),
        ));
    }
    pos += 1;
    skip_ws(&mut pos);
    if pos != bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing bytes after config object".to_string(),
        ));
    }

    Ok(Config {
        include_sv_breakdown: include_sv_breakdown.unwrap_or(false),
    })
}
