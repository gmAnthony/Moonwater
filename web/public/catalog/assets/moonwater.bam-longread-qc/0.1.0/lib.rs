//! Deterministic streaming long-read & adaptive-sampling enrichment QC (`moonwater.bam-longread-qc`).
//!
//! Tool ID: `moonwater.bam-longread-qc`
//! Version: `0.1.0`
//! Contract: `specs/tools/bam-longread-qc-v1.md` (ADR-0036)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional read-only format adapter (Constitution Article 10, ADR-0036
//! reusing ADR-0004/ADR-0012 `moonwater-bamio` and zero-dependency `moonwater-bedio`).
//! Data-flow: `O(targets)-bounded-state`; inputs `targets` (materialize-index), `alignments` (stream-probe);
//! emission `summary-at-finish` (pipelineBreaker: `false`, volume: `fixed-summary`, compute: `heavy`).
//! Provenance notice: upstream Moonwater conformance evidence applies only to the
//! unmodified `0.1.0` source. If you copy and edit this file, update this header
//! and re-validate against your own tests.
//!
//! Scientific validation: `not-provided`.
//!
//! ```
//! use moonwater_bam_longread_qc::{compute_qc, Config, Limits, BGZF_EOF_BLOCK};
//! use moonwater_bamio::{BamWriter, ReferenceSeq};
//!
//! let refs = vec![ReferenceSeq { name: "chr1".to_string(), length: 10000 }];
//! let bam = BamWriter::new(Vec::new(), b"@HD\tVN:1.6\n", &refs, 6).unwrap().finish().unwrap();
//! let summary = compute_qc(bam.as_slice(), b"".as_slice(), &Config::default(), &Limits::default()).unwrap();
//! assert!(summary.bgzf_eof_present);
//! assert_eq!(summary.read_count, 0);
//! assert!(summary.adaptive_sampling.is_none());
//! ```

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::io::{self, Read};

use moonwater_bamio::{
    AuxValue, BamError, BamHeader, BamReader, BamRecordBuf, Limits as BamLimits, PushBamDecoder,
    PushBamError, FLAG_SECONDARY, FLAG_SUPPLEMENTARY,
};
use moonwater_bedio::{
    normalize_chrom, BedReader, BedRecord, Error as BedIoError, ErrorKind as BedIoErrorKind,
    Limits as BedIoLimits, PushBedDecoder, PushBedError,
};

pub use moonwater_bamio::{
    BGZF_EOF_BLOCK, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES,
    DEFAULT_MAX_REFERENCES, DEFAULT_MAX_REF_NAME_BYTES,
};

/// Default read-length yield thresholds (`[1000, 5000, 10000, 20000, 50000, 100000]`).
pub const DEFAULT_LENGTH_THRESHOLDS: &[u64] = &[1_000, 5_000, 10_000, 20_000, 50_000, 100_000];

/// Exact fixed histogram bucket limit (identical to `moonwater.seq-stats` ADR-0020).
const HIST_FAST_LEN: usize = 65_536;

/// Guardrail policy for UCSC vs. Ensembl contig naming mismatch between `targets` and BAM header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Fail closed with exit code `2` (`chrom_naming_mismatch`) and 0 output bytes.
    #[default]
    Reject,
    /// Bypass the naming-convention guardrail and match strictly by exact names.
    Ignore,
}

impl ChromMismatchPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            ChromMismatchPolicy::Reject => "reject",
            ChromMismatchPolicy::Ignore => "ignore",
        }
    }

    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "reject" => Some(ChromMismatchPolicy::Reject),
            "ignore" => Some(ChromMismatchPolicy::Ignore),
            _ => None,
        }
    }
}

/// Explicit scientific configuration for `moonwater.bam-longread-qc` v0.1.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Minimum MAPQ (`0..=255`, default `0`) for `mappedQcPass` and `adaptiveSampling` enrichment.
    /// Reads below `minMapq` remain in overall `readCount`/`totalBases`/`n50`/`n90` totals.
    pub min_mapq: u8,
    /// Include secondary (`0x100`) alignments in read metrics (default `false`).
    pub include_secondary: bool,
    /// Include supplementary (`0x800`) alignments in read metrics (default `false`).
    pub include_supplementary: bool,
    /// Non-empty strictly ascending unique positive read-length yield thresholds.
    pub length_thresholds: Vec<u64>,
    /// Minimum overlapping reference bases with merged `targets` to classify as `onTarget` (default `1`).
    pub min_target_overlap_bp: u64,
    /// Silent chromosome-naming mismatch guardrail when `targets` is non-empty (default `Reject`).
    pub chrom_mismatch_policy: ChromMismatchPolicy,
    /// Require trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` on input (default `false`).
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_mapq: 0,
            include_secondary: false,
            include_supplementary: false,
            length_thresholds: DEFAULT_LENGTH_THRESHOLDS.to_vec(),
            min_target_overlap_bp: 1,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            require_bgzf_eof: false,
        }
    }
}

impl Config {
    /// Validate all configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.length_thresholds.is_empty() {
            return Err(Error::InvalidConfig(
                "`lengthThresholds` must contain at least one positive integer".to_string(),
            ));
        }
        let mut prev: Option<u64> = None;
        for &t in &self.length_thresholds {
            if t == 0 {
                return Err(Error::InvalidConfig(
                    "`lengthThresholds` entries must be >= 1".to_string(),
                ));
            }
            if let Some(p) = prev {
                if t <= p {
                    return Err(Error::InvalidConfig(
                        "`lengthThresholds` must be strictly ascending with unique values"
                            .to_string(),
                    ));
                }
            }
            prev = Some(t);
        }
        if self.min_target_overlap_bp == 0 {
            return Err(Error::InvalidConfig(
                "`minTargetOverlapBp` must be >= 1".to_string(),
            ));
        }
        Ok(())
    }
}

/// Execution limits (not scientific configuration; never alter valid outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Limits {
    pub bam: BamLimits,
    pub bed: BedIoLimits,
}

impl Limits {
    pub const fn new(
        max_decompressed_bytes: u64,
        max_line_bytes: usize,
        max_records: usize,
    ) -> Self {
        Self {
            bam: BamLimits::new(max_decompressed_bytes),
            bed: BedIoLimits::new(max_line_bytes, max_records),
        }
    }

    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.bam = self.bam.with_threads(threads);
        self
    }
}

/// Structured PHI-safe error for `moonwater.bam-longread-qc`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    ChromNamingMismatch,
    Overflow,
    Bam(BamError),
    Bed(BedIoError),
    Io(io::Error),
}

impl From<BamError> for Error {
    fn from(err: BamError) -> Self {
        Error::Bam(err)
    }
}

impl From<BedIoError> for Error {
    fn from(err: BedIoError) -> Self {
        Error::Bed(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

impl Error {
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::InvalidConfig(_) => 3,
            Error::ChromNamingMismatch => 2,
            Error::Overflow => 4,
            Error::Bam(err) => err.exit_code(),
            Error::Bed(err) => match err.kind() {
                BedIoErrorKind::LineTooLong { .. } | BedIoErrorKind::TooManyRecords { .. } => 4,
                BedIoErrorKind::Io => 1,
                _ => 2,
            },
            Error::Io(_) => 1,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::ChromNamingMismatch => "chrom_naming_mismatch",
            Error::Overflow => "overflow",
            Error::Bam(err) => err.kind_name(),
            Error::Bed(err) => match err.kind() {
                BedIoErrorKind::CompressedInput => "compressed_bed_input",
                BedIoErrorKind::LineTooLong { .. } => "bed_line_too_long",
                BedIoErrorKind::TooManyRecords { .. } => "bed_too_many_records",
                BedIoErrorKind::Io => "io_error",
                _ => "invalid_bed",
            },
            Error::Io(_) => "io_error",
        }
    }

    pub fn line(&self) -> Option<u64> {
        match self {
            Error::Bed(err) => err.line(),
            _ => None,
        }
    }

    pub const fn record_index(&self) -> Option<u64> {
        match self {
            Error::Bam(err) => err.record_index(),
            _ => None,
        }
    }

    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::Bam(err) => err.is_limit(),
            Error::Bed(err) => matches!(
                err.kind(),
                BedIoErrorKind::LineTooLong { .. } | BedIoErrorKind::TooManyRecords { .. }
            ),
            _ => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::ChromNamingMismatch => write!(
                f,
                "chromosome naming mismatch detected between BED targets and BAM header (e.g. chr1 vs 1); harmonize contig names or set chromMismatchPolicy to \"ignore\""
            ),
            Error::Overflow => write!(f, "exact integer counter or base total overflowed u64"),
            Error::Bam(err) => fmt::Display::fmt(err, f),
            Error::Bed(err) => fmt::Display::fmt(err, f),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Bam(err) => Some(err),
            Error::Bed(err) => Some(err),
            Error::Io(err) => Some(err),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Output summary data model & exact 6-decimal round-half-to-even formatting
// ---------------------------------------------------------------------------

/// Yield metrics for reads with length `>= min_length`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdYield {
    pub min_length: u64,
    pub read_count: u64,
    pub total_bases: u64,
}

/// Haplotype phasing tag (`HP:i:` / `PS:i:`) summary across eligible reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhasingSummary {
    pub hp_tagged_reads: u64,
    pub hp1_reads: u64,
    pub hp2_reads: u64,
    pub hp_other_reads: u64,
    pub ps_tagged_reads: u64,
    pub phased_fraction: String,
}

/// Adaptive-sampling on-target vs. off-target enrichment metrics (when `targets` is non-empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptiveSamplingSummary {
    pub target_span_bp: u64,
    pub on_target_reads: u64,
    pub on_target_bases: u64,
    pub off_target_reads: u64,
    pub off_target_bases: u64,
    pub on_target_mean_length: String,
    pub off_target_mean_length: String,
    pub on_target_base_fraction: String,
    pub base_enrichment_ratio: Option<String>,
}

/// Canonical long-read & adaptive-sampling QC summary emitted by `moonwater.bam-longread-qc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub bgzf_eof_present: bool,
    pub read_count: u64,
    pub total_bases: u64,
    pub mapped_reads: u64,
    pub mapped_bases: u64,
    pub mapped_qc_pass_reads: u64,
    pub mapped_qc_pass_bases: u64,
    pub unmapped_reads: u64,
    pub min_length: u64,
    pub max_length: u64,
    pub mean_length: String,
    pub n50: u64,
    pub n90: u64,
    pub threshold_yields: Vec<ThresholdYield>,
    pub phasing: PhasingSummary,
    pub adaptive_sampling: Option<AdaptiveSamplingSummary>,
}

/// Format exact `num / den` to 6 decimal places using round-half-to-even `u128` arithmetic.
pub fn format_ratio_6dp(num: u128, den: u128) -> String {
    if den == 0 {
        return "0.000000".to_string();
    }
    const SCALE: u128 = 1_000_000;
    let scaled_num = num.saturating_mul(SCALE);
    let mut q = scaled_num / den;
    let r = scaled_num % den;
    let twice_r = r.saturating_mul(2);
    if twice_r > den || (twice_r == den && (q & 1) == 1) {
        q += 1;
    }
    let whole = q / SCALE;
    let frac = q % SCALE;
    format!("{whole}.{frac:06}")
}

impl Summary {
    /// Serialize to exact canonical JSON (alphabetically sorted keys, compact UTF-8 + trailing `\n`).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut s = String::with_capacity(512);
        s.push('{');
        s.push_str("\"adaptiveSampling\":");
        match &self.adaptive_sampling {
            None => s.push_str("null"),
            Some(a) => {
                s.push_str("{\"baseEnrichmentRatio\":");
                match &a.base_enrichment_ratio {
                    None => s.push_str("null"),
                    Some(v) => {
                        let _ = write!(s, "\"{v}\"");
                    }
                }
                let _ = write!(
                    s,
                    ",\"offTargetBases\":{},\"offTargetMeanLength\":\"{}\",\"offTargetReads\":{},\"onTargetBaseFraction\":\"{}\",\"onTargetBases\":{},\"onTargetMeanLength\":\"{}\",\"onTargetReads\":{},\"targetSpanBp\":{}}}",
                    a.off_target_bases,
                    a.off_target_mean_length,
                    a.off_target_reads,
                    a.on_target_base_fraction,
                    a.on_target_bases,
                    a.on_target_mean_length,
                    a.on_target_reads,
                    a.target_span_bp
                );
            }
        }
        let _ = write!(
            s,
            ",\"bgzfEofPresent\":{},\"mappedBases\":{},\"mappedQcPassBases\":{},\"mappedQcPassReads\":{},\"mappedReads\":{},\"maxLength\":{},\"meanLength\":\"{}\",\"minLength\":{},\"n50\":{},\"n90\":{},\"phasing\":{{\"hp1Reads\":{},\"hp2Reads\":{},\"hpOtherReads\":{},\"hpTaggedReads\":{},\"phasedFraction\":\"{}\",\"psTaggedReads\":{}}},\"readCount\":{},\"thresholdYields\":[",
            self.bgzf_eof_present,
            self.mapped_bases,
            self.mapped_qc_pass_bases,
            self.mapped_qc_pass_reads,
            self.mapped_reads,
            self.max_length,
            self.mean_length,
            self.min_length,
            self.n50,
            self.n90,
            self.phasing.hp1_reads,
            self.phasing.hp2_reads,
            self.phasing.hp_other_reads,
            self.phasing.hp_tagged_reads,
            self.phasing.phased_fraction,
            self.phasing.ps_tagged_reads,
            self.read_count
        );
        for (i, t) in self.threshold_yields.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(
                s,
                "{{\"minLength\":{},\"readCount\":{},\"totalBases\":{}}}",
                t.min_length, t.read_count, t.total_bases
            );
        }
        let _ = write!(
            s,
            "],\"totalBases\":{},\"unmappedReads\":{}}}",
            self.total_bases, self.unmapped_reads
        );
        s.into_bytes()
    }

    /// Serialize to exact canonical JSON with a trailing `\n` for CLI stdout.
    pub fn to_canonical_json_line(&self) -> Vec<u8> {
        let mut out = self.to_canonical_json();
        out.push(b'\n');
        out
    }
}

// ---------------------------------------------------------------------------
// Merged BED target index & exact overlap calculation
// ---------------------------------------------------------------------------

struct RawTargetSet {
    by_chrom: BTreeMap<String, Vec<(u64, u64)>>,
    target_span_bp: u64,
}

impl RawTargetSet {
    fn from_bed_reader<R: io::BufRead>(
        reader: R,
        limits: BedIoLimits,
    ) -> Result<Option<Self>, Error> {
        let mut bed_reader = BedReader::with_limits(reader, limits);
        let mut rec = BedRecord::default();
        let mut by_chrom: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
        while bed_reader.read_record(&mut rec)? {
            by_chrom
                .entry(rec.chrom.clone())
                .or_default()
                .push((rec.start, rec.end));
        }
        Self::from_by_chrom(by_chrom)
    }

    fn from_by_chrom(
        mut by_chrom: BTreeMap<String, Vec<(u64, u64)>>,
    ) -> Result<Option<Self>, Error> {
        if by_chrom.is_empty() {
            return Ok(None);
        }
        let mut target_span_bp: u64 = 0;
        for intervals in by_chrom.values_mut() {
            intervals.sort_unstable();
            let mut merged: Vec<(u64, u64)> = Vec::with_capacity(intervals.len());
            for &(s, e) in intervals.iter() {
                if let Some(last) = merged.last_mut() {
                    if s <= last.1 {
                        if e > last.1 {
                            last.1 = e;
                        }
                        continue;
                    }
                }
                merged.push((s, e));
            }
            for &(s, e) in &merged {
                let len = e.checked_sub(s).ok_or(Error::Overflow)?;
                target_span_bp = target_span_bp.checked_add(len).ok_or(Error::Overflow)?;
            }
            *intervals = merged;
        }
        Ok(Some(Self {
            by_chrom,
            target_span_bp,
        }))
    }

    fn bind_to_header(
        &self,
        header: &BamHeader,
        policy: ChromMismatchPolicy,
    ) -> Result<BoundTargetIndex, Error> {
        let mut by_ref: Vec<Vec<(u64, u64)>> = vec![Vec::new(); header.references.len()];
        let mut matched_any = false;
        for (idx, r) in header.references.iter().enumerate() {
            if let Some(intervals) = self.by_chrom.get(r.name.as_str()) {
                matched_any = true;
                by_ref[idx] = intervals.clone();
            }
        }
        if !header.references.is_empty() && !matched_any && policy == ChromMismatchPolicy::Reject {
            let bam_norm: BTreeSet<String> = header
                .references
                .iter()
                .map(|r| normalize_chrom(&r.name))
                .collect();
            let has_mismatch = self
                .by_chrom
                .keys()
                .any(|c| bam_norm.contains(&normalize_chrom(c)));
            if has_mismatch {
                return Err(Error::ChromNamingMismatch);
            }
        }
        Ok(BoundTargetIndex {
            by_ref,
            target_span_bp: self.target_span_bp,
        })
    }
}

struct BoundTargetIndex {
    by_ref: Vec<Vec<(u64, u64)>>,
    target_span_bp: u64,
}

impl BoundTargetIndex {
    #[inline]
    fn overlap_bp(&self, ref_id: usize, read_start: u64, read_end: u64) -> Result<u64, Error> {
        if read_end <= read_start {
            return Ok(0);
        }
        let Some(intervals) = self.by_ref.get(ref_id) else {
            return Ok(0);
        };
        if intervals.is_empty() {
            return Ok(0);
        }
        let mut idx = intervals.partition_point(|&(_, end)| end <= read_start);
        let mut total: u64 = 0;
        while idx < intervals.len() {
            let (s, e) = intervals[idx];
            if s >= read_end {
                break;
            }
            let ov_s = s.max(read_start);
            let ov_e = e.min(read_end);
            if ov_e > ov_s {
                total = total.checked_add(ov_e - ov_s).ok_or(Error::Overflow)?;
            }
            idx += 1;
        }
        Ok(total)
    }
}

// ---------------------------------------------------------------------------
// Accumulator (shared by pull Reader and push Stream)
// ---------------------------------------------------------------------------

struct QcAccumulator {
    config: Config,
    hist_fast: Box<[u64; HIST_FAST_LEN]>,
    hist_long: BTreeMap<u64, u64>,
    read_count: u64,
    total_bases: u64,
    mapped_reads: u64,
    mapped_bases: u64,
    mapped_qc_pass_reads: u64,
    mapped_qc_pass_bases: u64,
    unmapped_reads: u64,
    min_length: u64,
    max_length: u64,
    threshold_counts: Vec<u64>,
    threshold_bases: Vec<u64>,
    hp_tagged_reads: u64,
    hp1_reads: u64,
    hp2_reads: u64,
    hp_other_reads: u64,
    ps_tagged_reads: u64,
    on_target_reads: u64,
    on_target_bases: u64,
    off_target_reads: u64,
    off_target_bases: u64,
}

impl QcAccumulator {
    fn new(config: Config) -> Self {
        let n_thr = config.length_thresholds.len();
        Self {
            config,
            hist_fast: Box::new([0u64; HIST_FAST_LEN]),
            hist_long: BTreeMap::new(),
            read_count: 0,
            total_bases: 0,
            mapped_reads: 0,
            mapped_bases: 0,
            mapped_qc_pass_reads: 0,
            mapped_qc_pass_bases: 0,
            unmapped_reads: 0,
            min_length: u64::MAX,
            max_length: 0,
            threshold_counts: vec![0u64; n_thr],
            threshold_bases: vec![0u64; n_thr],
            hp_tagged_reads: 0,
            hp1_reads: 0,
            hp2_reads: 0,
            hp_other_reads: 0,
            ps_tagged_reads: 0,
            on_target_reads: 0,
            on_target_bases: 0,
            off_target_reads: 0,
            off_target_bases: 0,
        }
    }

    fn push_record(
        &mut self,
        rec: &BamRecordBuf,
        targets: Option<&BoundTargetIndex>,
    ) -> Result<(), Error> {
        let flag = rec.flag();
        if !self.config.include_secondary && (flag & FLAG_SECONDARY) != 0 {
            return Ok(());
        }
        if !self.config.include_supplementary && (flag & FLAG_SUPPLEMENTARY) != 0 {
            return Ok(());
        }

        let len = u64::from(rec.l_seq());
        self.read_count = self.read_count.checked_add(1).ok_or(Error::Overflow)?;
        self.total_bases = self.total_bases.checked_add(len).ok_or(Error::Overflow)?;
        if len < self.min_length {
            self.min_length = len;
        }
        if len > self.max_length {
            self.max_length = len;
        }
        if (len as usize) < HIST_FAST_LEN {
            let slot = &mut self.hist_fast[len as usize];
            *slot = slot.checked_add(1).ok_or(Error::Overflow)?;
        } else {
            let slot = self.hist_long.entry(len).or_insert(0);
            *slot = slot.checked_add(1).ok_or(Error::Overflow)?;
        }

        for (i, &thr) in self.config.length_thresholds.iter().enumerate() {
            if len >= thr {
                self.threshold_counts[i] = self.threshold_counts[i]
                    .checked_add(1)
                    .ok_or(Error::Overflow)?;
                self.threshold_bases[i] = self.threshold_bases[i]
                    .checked_add(len)
                    .ok_or(Error::Overflow)?;
            } else {
                // Thresholds are strictly ascending.
                break;
            }
        }

        // Phasing tags (HP:i: / PS:i:)
        let mut saw_hp = false;
        let mut saw_ps = false;
        for field in rec.aux_iter() {
            let field = field?;
            if !saw_hp && field.tag == *b"HP" {
                if let AuxValue::Int(v) = field.value {
                    saw_hp = true;
                    self.hp_tagged_reads =
                        self.hp_tagged_reads.checked_add(1).ok_or(Error::Overflow)?;
                    match v {
                        1 => {
                            self.hp1_reads = self.hp1_reads.checked_add(1).ok_or(Error::Overflow)?
                        }
                        2 => {
                            self.hp2_reads = self.hp2_reads.checked_add(1).ok_or(Error::Overflow)?
                        }
                        _ => {
                            self.hp_other_reads =
                                self.hp_other_reads.checked_add(1).ok_or(Error::Overflow)?
                        }
                    }
                }
            } else if !saw_ps && field.tag == *b"PS" {
                if let AuxValue::Int(_) = field.value {
                    saw_ps = true;
                    self.ps_tagged_reads =
                        self.ps_tagged_reads.checked_add(1).ok_or(Error::Overflow)?;
                }
            }
            if saw_hp && saw_ps {
                break;
            }
        }

        if rec.is_unmapped() {
            self.unmapped_reads = self.unmapped_reads.checked_add(1).ok_or(Error::Overflow)?;
            return Ok(());
        }

        self.mapped_reads = self.mapped_reads.checked_add(1).ok_or(Error::Overflow)?;
        self.mapped_bases = self.mapped_bases.checked_add(len).ok_or(Error::Overflow)?;

        let passes_mapq =
            self.config.min_mapq == 0 || (rec.mapq() != 255 && rec.mapq() >= self.config.min_mapq);
        if !passes_mapq || rec.ref_id() < 0 || rec.pos() < 0 {
            return Ok(());
        }

        self.mapped_qc_pass_reads = self
            .mapped_qc_pass_reads
            .checked_add(1)
            .ok_or(Error::Overflow)?;
        self.mapped_qc_pass_bases = self
            .mapped_qc_pass_bases
            .checked_add(len)
            .ok_or(Error::Overflow)?;

        if let Some(target_idx) = targets {
            let mut ref_consumed: u64 = 0;
            for (op, op_len) in rec.effective_cigar_ops()? {
                if op.consumes_reference() {
                    ref_consumed = ref_consumed
                        .checked_add(u64::from(op_len))
                        .ok_or(Error::Overflow)?;
                }
            }
            let read_start = rec.pos() as u64;
            let read_end = read_start
                .checked_add(ref_consumed)
                .ok_or(Error::Overflow)?;
            let overlap = target_idx.overlap_bp(rec.ref_id() as usize, read_start, read_end)?;
            if overlap >= self.config.min_target_overlap_bp {
                self.on_target_reads =
                    self.on_target_reads.checked_add(1).ok_or(Error::Overflow)?;
                self.on_target_bases = self
                    .on_target_bases
                    .checked_add(len)
                    .ok_or(Error::Overflow)?;
            } else {
                self.off_target_reads = self
                    .off_target_reads
                    .checked_add(1)
                    .ok_or(Error::Overflow)?;
                self.off_target_bases = self
                    .off_target_bases
                    .checked_add(len)
                    .ok_or(Error::Overflow)?;
            }
        }

        Ok(())
    }

    fn compute_n50_n90(&self) -> (u64, u64) {
        if self.total_bases == 0 {
            return (0, 0);
        }
        let target_50 = u128::from(self.total_bases).div_ceil(2);
        let target_90 = (u128::from(self.total_bases) * 90).div_ceil(100);
        let mut cum: u128 = 0;
        let mut n50: Option<u64> = None;
        let mut n90: Option<u64> = None;

        for (&len, &count) in self.hist_long.iter().rev() {
            if count == 0 {
                continue;
            }
            cum += u128::from(len) * u128::from(count);
            if n50.is_none() && cum >= target_50 {
                n50 = Some(len);
            }
            if n90.is_none() && cum >= target_90 {
                n90 = Some(len);
                break;
            }
        }

        if n90.is_none() {
            for len in (0..HIST_FAST_LEN).rev() {
                let count = self.hist_fast[len];
                if count == 0 {
                    continue;
                }
                let len_u64 = len as u64;
                cum += u128::from(len_u64) * u128::from(count);
                if n50.is_none() && cum >= target_50 {
                    n50 = Some(len_u64);
                }
                if n90.is_none() && cum >= target_90 {
                    n90 = Some(len_u64);
                    break;
                }
            }
        }

        (n50.unwrap_or(0), n90.unwrap_or(0))
    }

    fn finish(self, bgzf_eof_present: bool, target_span_bp: Option<u64>) -> Summary {
        let (n50, n90) = self.compute_n50_n90();
        let min_length = if self.read_count == 0 {
            0
        } else {
            self.min_length
        };
        let mean_length =
            format_ratio_6dp(u128::from(self.total_bases), u128::from(self.read_count));
        let threshold_yields = self
            .config
            .length_thresholds
            .iter()
            .enumerate()
            .map(|(i, &min_len)| ThresholdYield {
                min_length: min_len,
                read_count: self.threshold_counts[i],
                total_bases: self.threshold_bases[i],
            })
            .collect();

        let phasing = PhasingSummary {
            hp_tagged_reads: self.hp_tagged_reads,
            hp1_reads: self.hp1_reads,
            hp2_reads: self.hp2_reads,
            hp_other_reads: self.hp_other_reads,
            ps_tagged_reads: self.ps_tagged_reads,
            phased_fraction: format_ratio_6dp(
                u128::from(self.hp_tagged_reads),
                u128::from(self.read_count),
            ),
        };

        let adaptive_sampling = target_span_bp.map(|span_bp| {
            let total_eval_bases =
                u128::from(self.on_target_bases) + u128::from(self.off_target_bases);
            let on_target_mean = format_ratio_6dp(
                u128::from(self.on_target_bases),
                u128::from(self.on_target_reads),
            );
            let off_target_mean = format_ratio_6dp(
                u128::from(self.off_target_bases),
                u128::from(self.off_target_reads),
            );
            let on_target_base_fraction =
                format_ratio_6dp(u128::from(self.on_target_bases), total_eval_bases);
            // Mean on-target length / mean off-target length = (on_bases * off_reads) / (on_reads * off_bases)
            let base_enrichment_ratio = if self.on_target_reads > 0 && self.off_target_bases > 0 {
                let num = u128::from(self.on_target_bases) * u128::from(self.off_target_reads);
                let den = u128::from(self.on_target_reads) * u128::from(self.off_target_bases);
                Some(format_ratio_6dp(num, den))
            } else {
                None
            };
            AdaptiveSamplingSummary {
                target_span_bp: span_bp,
                on_target_reads: self.on_target_reads,
                on_target_bases: self.on_target_bases,
                off_target_reads: self.off_target_reads,
                off_target_bases: self.off_target_bases,
                on_target_mean_length: on_target_mean,
                off_target_mean_length: off_target_mean,
                on_target_base_fraction,
                base_enrichment_ratio,
            }
        });

        Summary {
            bgzf_eof_present,
            read_count: self.read_count,
            total_bases: self.total_bases,
            mapped_reads: self.mapped_reads,
            mapped_bases: self.mapped_bases,
            mapped_qc_pass_reads: self.mapped_qc_pass_reads,
            mapped_qc_pass_bases: self.mapped_qc_pass_bases,
            unmapped_reads: self.unmapped_reads,
            min_length,
            max_length: self.max_length,
            mean_length,
            n50,
            n90,
            threshold_yields,
            phasing,
            adaptive_sampling,
        }
    }
}

// ---------------------------------------------------------------------------
// Pull Reader API
// ---------------------------------------------------------------------------

/// Compute exact long-read & adaptive-sampling QC over `alignments` BAM and optional `targets` BED.
pub fn compute_qc<R1: Read, R2: Read>(
    alignments: R1,
    mut targets: R2,
    config: &Config,
    limits: &Limits,
) -> Result<Summary, Error> {
    config.validate()?;
    if limits.bam.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }
    let raw_targets = RawTargetSet::from_bed_reader(io::BufReader::new(&mut targets), limits.bed)?;

    let mut bam_reader = BamReader::new(alignments, limits.bam)?;
    let bound_targets = match &raw_targets {
        Some(raw) => Some(raw.bind_to_header(bam_reader.header(), config.chrom_mismatch_policy)?),
        None => None,
    };

    let mut acc = QcAccumulator::new(config.clone());
    let mut rec = BamRecordBuf::new();
    while bam_reader.next_record(&mut rec)? {
        acc.push_record(&rec, bound_targets.as_ref())?;
    }
    let bgzf_eof_present = bam_reader.finish(config.require_bgzf_eof)?;
    let target_span_bp = bound_targets.as_ref().map(|t| t.target_span_bp);
    Ok(acc.finish(bgzf_eof_present, target_span_bp))
}

/// Record-level BAM consumer sink for Phase E single-pass `BamFanoutKernel` fusion (ADR-0025, ADR-0037).
pub struct BamLongreadQcRecordSink {
    config: Config,
    raw_targets: Option<RawTargetSet>,
    bound_targets: Option<BoundTargetIndex>,
    bound_checked: bool,
    acc: QcAccumulator,
}

impl BamLongreadQcRecordSink {
    pub fn new<RT: Read>(targets: RT, config: Config, limits: &Limits) -> Result<Self, Error> {
        config.validate()?;
        let raw_targets = RawTargetSet::from_bed_reader(io::BufReader::new(targets), limits.bed)?;
        let acc = QcAccumulator::new(config.clone());
        Ok(Self {
            config,
            raw_targets,
            bound_targets: None,
            bound_checked: false,
            acc,
        })
    }

    pub fn init_header(&mut self, header: &BamHeader) -> Result<(), Error> {
        if !self.bound_checked {
            if let Some(ref raw) = self.raw_targets {
                self.bound_targets =
                    Some(raw.bind_to_header(header, self.config.chrom_mismatch_policy)?);
            }
            self.bound_checked = true;
        }
        Ok(())
    }

    pub fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        if !self.bound_checked {
            self.init_header(header)?;
        }
        self.acc.push_record(rec, self.bound_targets.as_ref())
    }

    pub fn finish(mut self, header: &BamHeader, bgzf_eof_present: bool) -> Result<Summary, Error> {
        if self.config.require_bgzf_eof && !bgzf_eof_present {
            return Err(Error::from(BamError::MissingBgzfEof));
        }
        if !self.bound_checked {
            self.init_header(header)?;
        }
        let span = self.bound_targets.as_ref().map(|t| t.target_span_bp);
        Ok(self.acc.finish(bgzf_eof_present, span))
    }
}

// ---------------------------------------------------------------------------
// Push-streaming engine (`moonwater-stream-v1`, ports `["targets", "alignments"]`)
// ---------------------------------------------------------------------------

/// Incremental push-based streaming long-read QC session.
pub struct BamLongreadQcStream {
    config: Config,
    targets_decoder: Option<PushBedDecoder>,
    pending_targets: BTreeMap<String, Vec<(u64, u64)>>,
    targets_ended: bool,
    raw_targets: Option<RawTargetSet>,
    bound_targets: Option<BoundTargetIndex>,
    bound_checked: bool,
    decoder: PushBamDecoder,
    acc: QcAccumulator,
    alignments_ended: bool,
    bgzf_eof_present: bool,
    failed: bool,
}

impl BamLongreadQcStream {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        let decoder = PushBamDecoder::with_options(limits.bam, config.require_bgzf_eof, false);
        let acc = QcAccumulator::new(config.clone());
        Ok(Self {
            config,
            targets_decoder: Some(PushBedDecoder::with_limits(limits.bed)),
            pending_targets: BTreeMap::new(),
            targets_ended: false,
            raw_targets: None,
            bound_targets: None,
            bound_checked: false,
            decoder,
            acc,
            alignments_ended: false,
            bgzf_eof_present: false,
            failed: false,
        })
    }

    pub fn push_targets(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.failed {
            return Err(Error::InvalidConfig(
                "bam-longread-qc stream has already failed".to_string(),
            ));
        }
        if self.targets_ended {
            return Err(Error::InvalidConfig(
                "port `targets` has already reached EOF".to_string(),
            ));
        }
        let Some(bed_dec) = self.targets_decoder.as_mut() else {
            return Err(Error::InvalidConfig(
                "port `targets` has already reached EOF".to_string(),
            ));
        };
        let pending = &mut self.pending_targets;
        let res = bed_dec
            .push(chunk, &mut |rec, _raw, _line, _idx| -> Result<(), Error> {
                pending
                    .entry(rec.chrom.clone())
                    .or_default()
                    .push((rec.start, rec.end));
                Ok(())
            })
            .map_err(|e| match e {
                PushBedError::Decode(be) => Error::Bed(be),
                PushBedError::Callback(ce) => ce,
            });
        if res.is_err() {
            self.failed = true;
        }
        res
    }

    pub fn end_targets(&mut self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::InvalidConfig(
                "bam-longread-qc stream has already failed".to_string(),
            ));
        }
        if self.targets_ended {
            return Err(Error::InvalidConfig(
                "port `targets` has already reached EOF".to_string(),
            ));
        }
        let Some(mut bed_dec) = self.targets_decoder.take() else {
            return Err(Error::InvalidConfig(
                "port `targets` has already reached EOF".to_string(),
            ));
        };
        let pending = &mut self.pending_targets;
        let res = bed_dec
            .finish(&mut |rec, _raw, _line, _idx| -> Result<(), Error> {
                pending
                    .entry(rec.chrom.clone())
                    .or_default()
                    .push((rec.start, rec.end));
                Ok(())
            })
            .map_err(|e| match e {
                PushBedError::Decode(be) => Error::Bed(be),
                PushBedError::Callback(ce) => ce,
            });
        if let Err(err) = res {
            self.failed = true;
            return Err(err);
        }
        let by_chrom = std::mem::take(&mut self.pending_targets);
        match RawTargetSet::from_by_chrom(by_chrom) {
            Ok(raw) => {
                self.raw_targets = raw;
                self.targets_ended = true;
                Ok(())
            }
            Err(err) => {
                self.failed = true;
                Err(err)
            }
        }
    }

    fn ensure_bound<'a>(
        raw_targets: &Option<RawTargetSet>,
        bound_targets: &'a mut Option<BoundTargetIndex>,
        bound_checked: &mut bool,
        header: &BamHeader,
        policy: ChromMismatchPolicy,
    ) -> Result<Option<&'a BoundTargetIndex>, Error> {
        if !*bound_checked {
            if let Some(raw) = raw_targets {
                *bound_targets = Some(raw.bind_to_header(header, policy)?);
            }
            *bound_checked = true;
        }
        Ok(bound_targets.as_ref())
    }

    pub fn push_alignments(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.failed {
            return Err(Error::InvalidConfig(
                "bam-longread-qc stream has already failed".to_string(),
            ));
        }
        if !self.targets_ended {
            return Err(Error::InvalidConfig(
                "port `targets` must end before streaming `alignments`".to_string(),
            ));
        }
        if self.alignments_ended {
            return Err(Error::InvalidConfig(
                "port `alignments` has already reached EOF".to_string(),
            ));
        }
        let raw_targets = &self.raw_targets;
        let bound_targets = &mut self.bound_targets;
        let bound_checked = &mut self.bound_checked;
        let policy = self.config.chrom_mismatch_policy;
        let acc = &mut self.acc;

        let mut on_rec = |header: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            let bound =
                Self::ensure_bound(raw_targets, bound_targets, bound_checked, header, policy)?;
            acc.push_record(rec, bound)
        };

        let res = self.decoder.push(chunk, &mut on_rec).map_err(map_push_err);
        if res.is_err() {
            self.failed = true;
        }
        res
    }

    pub fn end_alignments(&mut self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::InvalidConfig(
                "bam-longread-qc stream has already failed".to_string(),
            ));
        }
        if !self.targets_ended {
            return Err(Error::InvalidConfig(
                "port `targets` must end before ending `alignments`".to_string(),
            ));
        }
        if self.alignments_ended {
            return Err(Error::InvalidConfig(
                "port `alignments` has already reached EOF".to_string(),
            ));
        }
        let raw_targets = &self.raw_targets;
        let bound_targets = &mut self.bound_targets;
        let bound_checked = &mut self.bound_checked;
        let policy = self.config.chrom_mismatch_policy;
        let acc = &mut self.acc;

        let mut on_rec = |header: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            let bound =
                Self::ensure_bound(raw_targets, bound_targets, bound_checked, header, policy)?;
            acc.push_record(rec, bound)
        };

        let (header, has_eof) = match self.decoder.finish(&mut on_rec).map_err(map_push_err) {
            Ok(v) => v,
            Err(err) => {
                self.failed = true;
                return Err(err);
            }
        };
        if let Err(err) =
            Self::ensure_bound(raw_targets, bound_targets, bound_checked, &header, policy)
        {
            self.failed = true;
            return Err(err);
        }
        self.bgzf_eof_present = has_eof;
        self.alignments_ended = true;
        Ok(())
    }

    pub fn finish(self) -> Result<Summary, Error> {
        if self.failed {
            return Err(Error::InvalidConfig(
                "bam-longread-qc stream has already failed".to_string(),
            ));
        }
        if !self.targets_ended || !self.alignments_ended {
            return Err(Error::InvalidConfig(
                "cannot finish streaming session before `targets` and `alignments` have ended"
                    .to_string(),
            ));
        }
        let target_span_bp = self.bound_targets.as_ref().map(|t| t.target_span_bp);
        Ok(self.acc.finish(self.bgzf_eof_present, target_span_bp))
    }
}

fn map_push_err(err: PushBamError<Error>) -> Error {
    match err {
        PushBamError::Bam(b) => Error::Bam(b),
        PushBamError::Callback(e) => e,
    }
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser (`schema.moonwater.bam-longread-qc.v1`)
// ---------------------------------------------------------------------------

pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8 JSON".to_string()))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Config::default());
    }
    let mut parser = JsonParser::new(trimmed.as_bytes());
    let cfg = parser.parse_config_object()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing tokens after JSON config object".to_string(),
        ));
    }
    cfg.validate()?;
    Ok(cfg)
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
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), Error> {
        self.skip_ws();
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{}` in JSON config",
                expected as char
            ))),
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        if self.pos + 4 > self.bytes.len() {
            return Err(Error::InvalidConfig(
                "incomplete \\u escape in JSON string".to_string(),
            ));
        }
        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| Error::InvalidConfig("invalid \\u escape in JSON string".to_string()))?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidConfig(
                "invalid hex digit in \\u escape".to_string(),
            ));
        }
        let code = u16::from_str_radix(hex, 16)
            .map_err(|_| Error::InvalidConfig("invalid hex digit in \\u escape".to_string()))?;
        self.pos += 4;
        Ok(code)
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.skip_ws();
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(Error::InvalidConfig(
                            "unterminated escape in JSON string".to_string(),
                        ));
                    }
                    let esc = self.bytes[self.pos];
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
                            let hi = self.parse_hex4()?;
                            let ch = if (0xD800..=0xDBFF).contains(&hi) {
                                if !self.bytes[self.pos..].starts_with(b"\\u") {
                                    return Err(Error::InvalidConfig(
                                        "unpaired UTF-16 high surrogate in JSON string".to_string(),
                                    ));
                                }
                                self.pos += 2;
                                let lo = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return Err(Error::InvalidConfig(
                                        "invalid UTF-16 low surrogate in JSON string".to_string(),
                                    ));
                                }
                                let code = 0x10000
                                    + (((u32::from(hi) - 0xD800) << 10) | (u32::from(lo) - 0xDC00));
                                char::from_u32(code).ok_or_else(|| {
                                    Error::InvalidConfig("invalid unicode codepoint".to_string())
                                })?
                            } else if (0xDC00..=0xDFFF).contains(&hi) {
                                return Err(Error::InvalidConfig(
                                    "unexpected UTF-16 low surrogate in JSON string".to_string(),
                                ));
                            } else {
                                char::from_u32(u32::from(hi)).ok_or_else(|| {
                                    Error::InvalidConfig("invalid unicode codepoint".to_string())
                                })?
                            };
                            out.push(ch);
                        }
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported escape sequence in JSON string".to_string(),
                            ));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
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
                    let seg = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in JSON string".to_string())
                    })?;
                    out.push_str(seg);
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }

    fn parse_bool(&mut self) -> Result<bool, Error> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig("expected boolean value".to_string()))
        }
    }

    fn parse_u64(&mut self) -> Result<u64, Error> {
        self.skip_ws();
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(
                "expected non-negative integer".to_string(),
            ));
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(Error::InvalidConfig("expected integer value".to_string()));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(
                "expected integer value, got floating-point number".to_string(),
            ));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig("invalid integer token".to_string()))?;
        if s.len() > 1 && s.starts_with('0') {
            return Err(Error::InvalidConfig(
                "leading zeros are not allowed in JSON integers".to_string(),
            ));
        }
        s.parse::<u64>()
            .map_err(|_| Error::InvalidConfig("integer out of u64 range".to_string()))
    }

    fn parse_u64_array(&mut self) -> Result<Vec<u64>, Error> {
        self.expect_byte(b'[')?;
        let mut out = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(out);
        }
        loop {
            out.push(self.parse_u64()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `]` in integer array".to_string(),
                    ));
                }
            }
        }
        Ok(out)
    }

    fn parse_config_object(&mut self) -> Result<Config, Error> {
        self.expect_byte(b'{')?;
        let mut cfg = Config::default();
        let mut seen: Vec<String> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(cfg);
        }
        loop {
            let key = self.parse_string()?;
            if seen.iter().any(|k| k == &key) {
                return Err(Error::InvalidConfig(format!(
                    "duplicate config key `{key}`"
                )));
            }
            seen.push(key.clone());
            self.expect_byte(b':')?;
            match key.as_str() {
                "minMapq" => {
                    let v = self.parse_u64()?;
                    cfg.min_mapq = u8::try_from(v).map_err(|_| {
                        Error::InvalidConfig("minMapq out of range; expected 0..=255".to_string())
                    })?;
                }
                "includeSecondary" => cfg.include_secondary = self.parse_bool()?,
                "includeSupplementary" => cfg.include_supplementary = self.parse_bool()?,
                "lengthThresholds" => cfg.length_thresholds = self.parse_u64_array()?,
                "minTargetOverlapBp" => cfg.min_target_overlap_bp = self.parse_u64()?,
                "chromMismatchPolicy" => {
                    let s = self.parse_string()?;
                    cfg.chrom_mismatch_policy =
                        ChromMismatchPolicy::from_config_str(&s).ok_or_else(|| {
                            Error::InvalidConfig(format!(
                                "invalid `chromMismatchPolicy` `{s}` (expected \"reject\" or \"ignore\")"
                            ))
                        })?;
                }
                "requireBgzfEof" => cfg.require_bgzf_eof = self.parse_bool()?,
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}` for moonwater.bam-longread-qc"
                    )));
                }
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in JSON config object".to_string(),
                    ));
                }
            }
        }
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bamio::{BamRecordWriteRef, BamWriter, ReferenceSeq, FLAG_UNMAPPED};

    fn aux_i32(tag: [u8; 2], val: i32) -> Vec<u8> {
        let mut out = Vec::with_capacity(7);
        out.extend_from_slice(&tag);
        out.push(b'i');
        out.extend_from_slice(&val.to_le_bytes());
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn write_read(
        w: &mut BamWriter<Vec<u8>>,
        qname: &str,
        ref_id: i32,
        pos: i32,
        mapq: u8,
        flag: u16,
        len: u32,
        aux: &[u8],
    ) {
        let cigar = if (flag & FLAG_UNMAPPED) != 0 {
            vec![]
        } else {
            vec![len << 4] // <len>M
        };
        let seq = vec![0x11u8; (len as usize).div_ceil(2)];
        let qual = vec![30u8; len as usize];
        w.write_record_parts(&BamRecordWriteRef {
            ref_id,
            pos,
            mapq,
            bin: 4680,
            flag,
            next_ref_id: -1,
            next_pos: -1,
            tlen: 0,
            read_name: qname.as_bytes(),
            cigar: &cigar,
            l_seq: len,
            seq_packed: &seq,
            qual: &qual,
            aux,
        })
        .unwrap();
    }

    fn make_longread_bam() -> Vec<u8> {
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 200_000,
        }];
        let mut w = BamWriter::new(
            Vec::new(),
            b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:200000\n",
            &refs,
            6,
        )
        .unwrap();

        let mut hp1_ps = aux_i32(*b"HP", 1);
        hp1_ps.extend_from_slice(&aux_i32(*b"PS", 1000));
        let mut hp2_ps = aux_i32(*b"HP", 2);
        hp2_ps.extend_from_slice(&aux_i32(*b"PS", 1000));

        // 1. On-target long read: 10_000 bp at chr1:1000..11000, HP:1, PS:1000
        write_read(&mut w, "r1", 0, 1000, 60, 0, 10_000, &hp1_ps);
        // 2. On-target long read: 6_000 bp at chr1:2000..8000, HP:2, PS:1000
        write_read(&mut w, "r2", 0, 2000, 60, 0, 6_000, &hp2_ps);
        // 3. Off-target short rejected adaptive-sampling read: 500 bp at chr1:50000..50500
        write_read(&mut w, "r3", 0, 50_000, 60, 0, 500, b"");
        // 4. Off-target low-MAPQ read: 1_500 bp at chr1:60000..61500, mapq=5
        write_read(&mut w, "r4", 0, 60_000, 5, 0, 1_500, b"");
        // 5. Unmapped read: 2_000 bp
        write_read(&mut w, "r5", -1, -1, 0, FLAG_UNMAPPED, 2_000, b"");
        // 6. Secondary read (excluded by default): 8_000 bp
        write_read(&mut w, "r6_sec", 0, 1000, 60, FLAG_SECONDARY, 8_000, b"");

        w.finish().unwrap()
    }

    #[test]
    fn exact_n50_n90_phasing_and_adaptive_sampling_enrichment() {
        let bam = make_longread_bam();
        let targets = b"chr1\t0\t15000\tpanel_region\n";
        let cfg = parse_config(br#"{"minMapq":20,"lengthThresholds":[1000,5000,10000]}"#).unwrap();
        let summary =
            compute_qc(bam.as_slice(), targets.as_slice(), &cfg, &Limits::default()).unwrap();

        // Eligible lengths: [10000, 6000, 2000, 1500, 500] -> total 20000
        // half = 10000 -> cum(10000)=10000 => N50=10000
        // 90% = 18000 -> 10000+6000+2000=18000 => N90=2000
        assert_eq!(summary.read_count, 5);
        assert_eq!(summary.total_bases, 20_000);
        assert_eq!(summary.mapped_reads, 4);
        assert_eq!(summary.mapped_bases, 18_000);
        assert_eq!(summary.mapped_qc_pass_reads, 3);
        assert_eq!(summary.mapped_qc_pass_bases, 16_500);
        assert_eq!(summary.unmapped_reads, 1);
        assert_eq!(summary.min_length, 500);
        assert_eq!(summary.max_length, 10_000);
        assert_eq!(summary.mean_length, "4000.000000");
        assert_eq!(summary.n50, 10_000);
        assert_eq!(summary.n90, 2_000);

        assert_eq!(summary.phasing.hp_tagged_reads, 2);
        assert_eq!(summary.phasing.hp1_reads, 1);
        assert_eq!(summary.phasing.hp2_reads, 1);
        assert_eq!(summary.phasing.ps_tagged_reads, 2);
        assert_eq!(summary.phasing.phased_fraction, "0.400000");

        let adapt = summary.adaptive_sampling.as_ref().unwrap();
        assert_eq!(adapt.target_span_bp, 15_000);
        assert_eq!(adapt.on_target_reads, 2);
        assert_eq!(adapt.on_target_bases, 16_000);
        assert_eq!(adapt.off_target_reads, 1);
        assert_eq!(adapt.off_target_bases, 500);
        assert_eq!(adapt.on_target_mean_length, "8000.000000");
        assert_eq!(adapt.off_target_mean_length, "500.000000");
        // 8000 / 500 = 16.000000x enrichment
        assert_eq!(adapt.base_enrichment_ratio.as_deref(), Some("16.000000"));

        // Streaming chunk invariance
        for chunk in [1usize, 7, 67, 4096] {
            let mut stream = BamLongreadQcStream::new(cfg.clone(), Limits::default()).unwrap();
            for c in targets.chunks(chunk) {
                stream.push_targets(c).unwrap();
            }
            stream.end_targets().unwrap();
            for c in bam.chunks(chunk) {
                stream.push_alignments(c).unwrap();
            }
            stream.end_alignments().unwrap();
            let streamed = stream.finish().unwrap();
            assert_eq!(streamed.to_canonical_json(), summary.to_canonical_json());
        }
    }

    #[test]
    fn empty_targets_and_chrom_mismatch_guardrail() {
        let bam = make_longread_bam();
        let summary = compute_qc(
            bam.as_slice(),
            b"".as_slice(),
            &Config::default(),
            &Limits::default(),
        )
        .unwrap();
        assert!(summary.adaptive_sampling.is_none());

        let bad_bed = b"1\t0\t15000\n";
        let err = compute_qc(
            bam.as_slice(),
            bad_bed.as_slice(),
            &Config::default(),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "chrom_naming_mismatch");
        assert_eq!(err.exit_code(), 2);
    }
}
