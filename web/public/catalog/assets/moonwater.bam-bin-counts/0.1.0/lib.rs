//! Moonwater Microtool: `moonwater.bam-bin-counts`
//! Version: `0.1.0`
//! Contract: `specs/tools/bam-bin-counts-v1.md` (Numerical profile: Exact integer fragment midpoints + `u128` 6-decimal round-half-to-even)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bamio` + `moonwater-bedio` (`0` new external crates; ADR-0037)
//! Data-flow: `O(targets)-bounded-state`; inputs `windows` (materialize-index), `alignments` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `heavy`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! Scientific honesty notice: `moonwater.bam-bin-counts` is a Tier A
//! deterministic fixed-window BAM read/fragment binner and cfDNA fragment-length
//! QC reducer (`scientificValidation: "not-provided"`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::io::{self, BufRead, Read};

use moonwater_bamio::{
    BamError, BamHeader, BamReader, BamRecordBuf, CigarOp, Limits as BamLimits, PushBamDecoder,
    PushBamError,
};
use moonwater_bedio::normalize_chrom;

pub use moonwater_bamio::{
    BGZF_EOF_BLOCK, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES,
    DEFAULT_MAX_REFERENCES, DEFAULT_MAX_REF_NAME_BYTES,
};

const MAX_JSON_DEPTH: usize = 32;
const DEFAULT_EXCLUDE_FLAGS: u16 = 0x0704; // unmapped | secondary | qcfail | dup

/// Fragment-counting mode for paired-end cfDNA vs. single-end / long-read BAMs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PairedEndMode {
    /// Count each proper first-in-pair fragment once at its integer fragment midpoint using `abs(TLEN)` (ADR-0037 §4 #4).
    #[default]
    ProperFirstInPair,
    /// Count every passing alignment record at its alignment midpoint `pos + ref_len / 2`.
    AllReads,
}

impl PairedEndMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProperFirstInPair => "proper_first_in_pair",
            Self::AllReads => "all_reads",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "proper_first_in_pair" => Ok(Self::ProperFirstInPair),
            "all_reads" => Ok(Self::AllReads),
            other => Err(Error::InvalidConfig(format!(
                "invalid `pairedEndMode` value `{other}`; expected `proper_first_in_pair` or `all_reads`"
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

/// Scientific configuration (`schema.moonwater.bam-bin-counts.v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub bin_size_bp: u64,
    pub min_mapq: u8,
    pub exclude_flags: u16,
    pub paired_end_mode: PairedEndMode,
    pub short_fragment_range: [u32; 2],
    pub long_fragment_range: [u32; 2],
    pub max_fragment_length: u32,
    pub chrom_mismatch_policy: ChromMismatchPolicy,
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bin_size_bp: 100_000,
            min_mapq: 20,
            exclude_flags: DEFAULT_EXCLUDE_FLAGS,
            paired_end_mode: PairedEndMode::ProperFirstInPair,
            short_fragment_range: [90, 150],
            long_fragment_range: [151, 220],
            max_fragment_length: 1000,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            require_bgzf_eof: false,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        if self.bin_size_bp < 1_000 {
            return Err(Error::InvalidConfig(
                "`binSizeBp` must be >= 1000".to_string(),
            ));
        }
        if self.short_fragment_range[0] == 0
            || self.short_fragment_range[0] > self.short_fragment_range[1]
        {
            return Err(Error::InvalidConfig(
                "`shortFragmentRange` must satisfy 1 <= min <= max".to_string(),
            ));
        }
        if self.long_fragment_range[0] == 0
            || self.long_fragment_range[0] > self.long_fragment_range[1]
        {
            return Err(Error::InvalidConfig(
                "`longFragmentRange` must satisfy 1 <= min <= max".to_string(),
            ));
        }
        if self.max_fragment_length == 0 {
            return Err(Error::InvalidConfig(
                "`maxFragmentLength` must be >= 1".to_string(),
            ));
        }
        Ok(())
    }
}

/// Execution limits (non-scientific guardrails).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_decompressed_bytes: u64,
    pub max_line_bytes: usize,
    pub max_windows: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_line_bytes: 4 * 1024 * 1024,
            max_windows: 5_000_000,
        }
    }
}

impl Limits {
    pub const fn new(
        max_decompressed_bytes: u64,
        max_line_bytes: usize,
        max_windows: usize,
    ) -> Self {
        Self {
            max_decompressed_bytes,
            max_line_bytes,
            max_windows,
        }
    }
}

/// Structured PHI-safe error type.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    BamIo(BamError),
    InvalidWindows { line: usize, detail: String },
    ChromNamingMismatch,
    LimitExceeded { detail: String },
    Io(io::Error),
}

impl Error {
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::BamIo(err) => err.kind_name(),
            Self::InvalidWindows { .. } => "invalid_windows",
            Self::ChromNamingMismatch => "chrom_naming_mismatch",
            Self::LimitExceeded { .. } => "limit_exceeded",
            Self::Io(_) => "io_error",
        }
    }

    pub const fn is_config(&self) -> bool {
        matches!(self, Self::InvalidConfig(_))
    }

    pub const fn is_limit(&self) -> bool {
        match self {
            Self::LimitExceeded { .. } | Self::Io(_) => true,
            Self::BamIo(err) => err.is_limit(),
            _ => false,
        }
    }

    pub const fn line(&self) -> Option<u64> {
        match self {
            Self::InvalidWindows { line, .. } => Some(*line as u64),
            _ => None,
        }
    }

    pub const fn record_index(&self) -> Option<u64> {
        match self {
            Self::BamIo(err) => err.record_index(),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Self::BamIo(err) => write!(f, "{err}"),
            Self::InvalidWindows { line, detail } => {
                write!(f, "invalid BED3+ window at line {line}: {detail}")
            }
            Self::ChromNamingMismatch => write!(
                f,
                "windows BED and BAM @SQ header share 0 exact chromosomes but match after UCSC/Ensembl chr normalization (`chrom_naming_mismatch`)"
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

impl From<BamError> for Error {
    fn from(value: BamError) -> Self {
        Self::BamIo(value)
    }
}

fn map_push_err(err: PushBamError<Error>) -> Error {
    match err {
        PushBamError::Bam(b) => Error::BamIo(b),
        PushBamError::Callback(e) => e,
    }
}

/// One output genomic bin row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinRow {
    pub chrom: String,
    pub start: u64,
    pub end: u64,
    pub count: u64,
    pub short_count: u64,
    pub long_count: u64,
    pub gc: Option<String>,
    pub mappability: Option<String>,
}

/// Complete fixed-window bin-count table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinCountsResult {
    pub has_annotations: bool,
    pub rows: Vec<BinRow>,
}

impl BinCountsResult {
    /// Emit canonical TSV bytes (`chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio[\tgc\tmappability]`).
    pub fn to_tsv_bytes(&self) -> Vec<u8> {
        let mut out = if self.has_annotations {
            String::from(
                "chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio\tgc\tmappability\n",
            )
        } else {
            String::from("chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio\n")
        };
        for row in &self.rows {
            let ratio = format_ratio_6dp(row.short_count, row.long_count);
            if self.has_annotations {
                let gc = row.gc.as_deref().unwrap_or(".");
                let map = row.mappability.as_deref().unwrap_or(".");
                let _ = writeln!(
                    out,
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    row.chrom,
                    row.start,
                    row.end,
                    row.count,
                    row.short_count,
                    row.long_count,
                    ratio,
                    gc,
                    map
                );
            } else {
                let _ = writeln!(
                    out,
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    row.chrom,
                    row.start,
                    row.end,
                    row.count,
                    row.short_count,
                    row.long_count,
                    ratio
                );
            }
        }
        out.into_bytes()
    }
}

/// Exact `u128` 6-decimal round-half-to-even ratio formatter (`0.000000` when `den == 0`).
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

/// Exact integer fragment midpoint per ADR-0037 §4 Decision #4.
#[inline]
pub fn compute_paired_midpoint(pos: i32, ref_len: u64, tlen: i32, contig_len: u64) -> u64 {
    let frag_len = tlen.unsigned_abs();
    let half = i64::from(frag_len / 2);
    let raw_mid = if tlen > 0 {
        i64::from(pos) + half
    } else {
        (i64::from(pos) + ref_len as i64) - half
    };
    let max_coord = contig_len.saturating_sub(1) as i64;
    raw_mid.clamp(0, max_coord) as u64
}

fn cigar_ref_len(rec: &BamRecordBuf) -> Result<u64, Error> {
    let mut len = 0u64;
    for (op, count) in rec.effective_cigar_ops()? {
        if matches!(
            op,
            CigarOp::Match | CigarOp::Del | CigarOp::RefSkip | CigarOp::Equal | CigarOp::Diff
        ) {
            len = len.saturating_add(u64::from(count));
        }
    }
    Ok(len)
}

#[derive(Debug, Clone)]
struct WindowEntry {
    chrom: String,
    start: u64,
    end: u64,
    gc: Option<String>,
    mappability: Option<String>,
}

#[derive(Debug, Clone)]
struct IndexedWindow {
    start: u64,
    end: u64,
    row_idx: usize,
    max_end_prefix: u64,
}

#[derive(Debug)]
enum BinStorage {
    /// Uniform bins generated from BAM `@SQ` header: per-contig `(start_row_idx, num_bins, contig_len)`.
    Uniform {
        contig_layout: Vec<(usize, usize, u64)>,
        rows: Vec<BinRow>,
    },
    /// Explicit BED3+ windows indexed per `ref_id`.
    Explicit {
        by_ref_id: Vec<Vec<IndexedWindow>>,
        contig_lens: Vec<u64>,
        rows: Vec<BinRow>,
        has_annotations: bool,
    },
}

struct BinAccumulator {
    config: Config,
    limits: Limits,
    parsed_windows: Vec<WindowEntry>,
    has_annotations: bool,
    storage: Option<BinStorage>,
}

impl BinAccumulator {
    fn new(
        config: Config,
        limits: Limits,
        parsed_windows: Vec<WindowEntry>,
        has_annotations: bool,
    ) -> Self {
        Self {
            config,
            limits,
            parsed_windows,
            has_annotations,
            storage: None,
        }
    }

    fn is_header_initialized(&self) -> bool {
        self.storage.is_some()
    }

    fn init_header(&mut self, header: &BamHeader) -> Result<(), Error> {
        if self.storage.is_some() {
            return Ok(());
        }
        let refs = &header.references;
        if self.parsed_windows.is_empty() {
            // Auto-generate uniform fixed-size bins directly from BAM @SQ header.
            let bin_size = self.config.bin_size_bp;
            let mut rows = Vec::new();
            let mut contig_layout = Vec::with_capacity(refs.len());
            for r in refs {
                let clen = u64::from(r.length);
                let start_idx = rows.len();
                let num_bins = if clen == 0 {
                    0usize
                } else {
                    usize::try_from(clen.div_ceil(bin_size)).map_err(|_| Error::LimitExceeded {
                        detail: "auto-generated bin count overflowed usize".to_string(),
                    })?
                };
                if rows.len().saturating_add(num_bins) > self.limits.max_windows {
                    return Err(Error::LimitExceeded {
                        detail: format!(
                            "auto-generated bin count exceeds limit ({})",
                            self.limits.max_windows
                        ),
                    });
                }
                for b in 0..num_bins {
                    let s = (b as u64).saturating_mul(bin_size);
                    let e = s.saturating_add(bin_size).min(clen);
                    rows.push(BinRow {
                        chrom: r.name.clone(),
                        start: s,
                        end: e,
                        count: 0,
                        short_count: 0,
                        long_count: 0,
                        gc: None,
                        mappability: None,
                    });
                }
                contig_layout.push((start_idx, num_bins, clen));
            }
            self.storage = Some(BinStorage::Uniform {
                contig_layout,
                rows,
            });
            return Ok(());
        }

        // Explicit windows BED3+: map chrom names to BAM ref_ids and check naming mismatch.
        let mut ref_name_to_id: HashMap<&str, usize> = HashMap::with_capacity(refs.len());
        let mut contig_lens = Vec::with_capacity(refs.len());
        for (i, r) in refs.iter().enumerate() {
            ref_name_to_id.insert(r.name.as_str(), i);
            contig_lens.push(u64::from(r.length));
        }

        let mut by_ref_id: Vec<Vec<IndexedWindow>> = vec![Vec::new(); refs.len()];
        let mut rows = Vec::with_capacity(self.parsed_windows.len());
        let mut any_exact_match = false;

        for (row_idx, w) in self.parsed_windows.iter().enumerate() {
            rows.push(BinRow {
                chrom: w.chrom.clone(),
                start: w.start,
                end: w.end,
                count: 0,
                short_count: 0,
                long_count: 0,
                gc: w.gc.clone(),
                mappability: w.mappability.clone(),
            });
            if let Some(&rid) = ref_name_to_id.get(w.chrom.as_str()) {
                any_exact_match = true;
                by_ref_id[rid].push(IndexedWindow {
                    start: w.start,
                    end: w.end,
                    row_idx,
                    max_end_prefix: 0,
                });
            }
        }

        if self.config.chrom_mismatch_policy == ChromMismatchPolicy::Reject
            && !any_exact_match
            && !refs.is_empty()
        {
            let norm_bam: HashSet<String> = refs.iter().map(|r| normalize_chrom(&r.name)).collect();
            let has_norm = self
                .parsed_windows
                .iter()
                .any(|w| norm_bam.contains(&normalize_chrom(&w.chrom)));
            if has_norm {
                return Err(Error::ChromNamingMismatch);
            }
        }

        for list in &mut by_ref_id {
            list.sort_by_key(|iv| (iv.start, iv.end, iv.row_idx));
            let mut max_end = 0u64;
            for iv in list.iter_mut() {
                if iv.end > max_end {
                    max_end = iv.end;
                }
                iv.max_end_prefix = max_end;
            }
        }

        self.storage = Some(BinStorage::Explicit {
            by_ref_id,
            contig_lens,
            rows,
            has_annotations: self.has_annotations,
        });
        Ok(())
    }

    fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        if self.storage.is_none() {
            self.init_header(header)?;
        }
        let flag = rec.flag();
        if (flag & self.config.exclude_flags) != 0 {
            return Ok(());
        }
        if rec.mapq() < self.config.min_mapq {
            return Ok(());
        }
        let ref_id = rec.ref_id();
        let pos = rec.pos();
        if ref_id < 0 || pos < 0 {
            return Ok(());
        }
        let rid = ref_id as usize;

        let (mid_u64, frag_len) = match self.config.paired_end_mode {
            PairedEndMode::ProperFirstInPair => {
                // Proper pair (0x2), first in pair (0x40), non-zero TLEN
                if (flag & 0x2) == 0 || (flag & 0x40) == 0 || rec.tlen() == 0 {
                    return Ok(());
                }
                let flen = rec.tlen().unsigned_abs();
                if flen > self.config.max_fragment_length {
                    return Ok(());
                }
                let contig_len = match self.storage.as_ref().unwrap() {
                    BinStorage::Uniform { contig_layout, .. } => {
                        contig_layout.get(rid).map_or(0, |x| x.2)
                    }
                    BinStorage::Explicit { contig_lens, .. } => {
                        contig_lens.get(rid).copied().unwrap_or(0)
                    }
                };
                if contig_len == 0 {
                    return Ok(());
                }
                let ref_len = if rec.tlen() < 0 {
                    cigar_ref_len(rec)?
                } else {
                    0
                };
                let mid = compute_paired_midpoint(pos, ref_len, rec.tlen(), contig_len);
                (mid, flen)
            }
            PairedEndMode::AllReads => {
                let contig_len = match self.storage.as_ref().unwrap() {
                    BinStorage::Uniform { contig_layout, .. } => {
                        contig_layout.get(rid).map_or(0, |x| x.2)
                    }
                    BinStorage::Explicit { contig_lens, .. } => {
                        contig_lens.get(rid).copied().unwrap_or(0)
                    }
                };
                if contig_len == 0 {
                    return Ok(());
                }
                let ref_len = cigar_ref_len(rec)?;
                let flen = if ref_len > 0 {
                    u32::try_from(ref_len).unwrap_or(u32::MAX)
                } else {
                    rec.l_seq()
                };
                let mid = (pos as u64)
                    .saturating_add(ref_len / 2)
                    .min(contig_len.saturating_sub(1));
                (mid, flen)
            }
        };

        let is_short = frag_len >= self.config.short_fragment_range[0]
            && frag_len <= self.config.short_fragment_range[1];
        let is_long = frag_len >= self.config.long_fragment_range[0]
            && frag_len <= self.config.long_fragment_range[1];

        match self.storage.as_mut().unwrap() {
            BinStorage::Uniform {
                contig_layout,
                rows,
            } => {
                if let Some(&(start_idx, num_bins, _)) = contig_layout.get(rid) {
                    let b = (mid_u64 / self.config.bin_size_bp) as usize;
                    if b < num_bins {
                        let row = &mut rows[start_idx + b];
                        row.count += 1;
                        if is_short {
                            row.short_count += 1;
                        }
                        if is_long {
                            row.long_count += 1;
                        }
                    }
                }
            }
            BinStorage::Explicit {
                by_ref_id, rows, ..
            } => {
                if let Some(list) = by_ref_id.get(rid) {
                    let hi = list.partition_point(|iv| iv.start <= mid_u64);
                    let mut idx = hi;
                    while idx > 0 {
                        idx -= 1;
                        let iv = &list[idx];
                        if iv.max_end_prefix <= mid_u64 {
                            break;
                        }
                        if iv.end > mid_u64 {
                            let row = &mut rows[iv.row_idx];
                            row.count += 1;
                            if is_short {
                                row.short_count += 1;
                            }
                            if is_long {
                                row.long_count += 1;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn finish(self, bgzf_eof_present: bool) -> Result<BinCountsResult, Error> {
        if self.config.require_bgzf_eof && !bgzf_eof_present {
            return Err(Error::BamIo(BamError::MissingBgzfEof));
        }
        match self.storage {
            Some(BinStorage::Uniform { rows, .. }) => Ok(BinCountsResult {
                has_annotations: false,
                rows,
            }),
            Some(BinStorage::Explicit {
                rows,
                has_annotations,
                ..
            }) => Ok(BinCountsResult {
                has_annotations,
                rows,
            }),
            None => Ok(BinCountsResult {
                has_annotations: self.has_annotations,
                rows: Vec::new(),
            }),
        }
    }
}

fn parse_windows_bed<R: Read>(
    mut reader: R,
    limits: &Limits,
) -> Result<(Vec<WindowEntry>, bool), Error> {
    let mut raw = Vec::new();
    reader.read_to_end(&mut raw)?;
    if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        return Err(Error::InvalidWindows {
            line: 1,
            detail: "compressed gzip/BGZF stream rejected on port `windows`".to_string(),
        });
    }
    let mut entries = Vec::new();
    let mut has_annotations = false;
    for (idx0, raw_line) in raw.split(|&b| b == b'\n').enumerate() {
        let line = idx0 + 1;
        let stripped = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if stripped.len() > limits.max_line_bytes {
            return Err(Error::LimitExceeded {
                detail: format!("windows line {line} exceeds max_line_bytes"),
            });
        }
        if stripped.is_empty()
            || stripped.starts_with(b"#")
            || stripped.starts_with(b"track ")
            || stripped.starts_with(b"track\t")
            || stripped.starts_with(b"browser ")
            || stripped.starts_with(b"browser\t")
        {
            continue;
        }
        let text = std::str::from_utf8(stripped).map_err(|_| Error::InvalidWindows {
            line,
            detail: "window line is not valid UTF-8".to_string(),
        })?;
        let mut cols = text.split('\t');
        let chrom = cols.next().unwrap_or("");
        let start_s = cols.next().ok_or_else(|| Error::InvalidWindows {
            line,
            detail: "expected at least 3 tab-separated BED columns".to_string(),
        })?;
        let end_s = cols.next().ok_or_else(|| Error::InvalidWindows {
            line,
            detail: "expected at least 3 tab-separated BED columns".to_string(),
        })?;
        if chrom.is_empty() || !chrom.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
            return Err(Error::InvalidWindows {
                line,
                detail: "invalid chromosome token".to_string(),
            });
        }
        let start: u64 = start_s.parse().map_err(|_| Error::InvalidWindows {
            line,
            detail: "invalid integer `start`".to_string(),
        })?;
        let end: u64 = end_s.parse().map_err(|_| Error::InvalidWindows {
            line,
            detail: "invalid integer `end`".to_string(),
        })?;
        if start >= end {
            return Err(Error::InvalidWindows {
                line,
                detail: "interval requires start < end".to_string(),
            });
        }
        let gc = cols.next().filter(|s| !s.is_empty()).map(str::to_string);
        let mappability = cols.next().filter(|s| !s.is_empty()).map(str::to_string);
        if gc.is_some() || mappability.is_some() {
            has_annotations = true;
        }
        if entries.len() >= limits.max_windows {
            return Err(Error::LimitExceeded {
                detail: format!("windows count exceeds limit ({})", limits.max_windows),
            });
        }
        entries.push(WindowEntry {
            chrom: chrom.to_string(),
            start,
            end,
            gc,
            mappability,
        });
    }
    Ok((entries, has_annotations))
}

/// Record-level BAM consumer sink for Phase E single-pass `BamFanoutKernel` fusion (ADR-0025, ADR-0037).
pub struct BamBinCountsRecordSink {
    acc: BinAccumulator,
}

impl BamBinCountsRecordSink {
    pub fn new<RW: BufRead>(
        windows_reader: RW,
        config: Config,
        limits: &Limits,
    ) -> Result<Self, Error> {
        config.validate()?;
        let (parsed_windows, has_annotations) = parse_windows_bed(windows_reader, limits)?;
        Ok(Self {
            acc: BinAccumulator::new(config, *limits, parsed_windows, has_annotations),
        })
    }

    pub fn init_header(&mut self, header: &BamHeader) -> Result<(), Error> {
        self.acc.init_header(header)
    }

    pub fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        self.acc.observe_record(header, rec)
    }

    pub fn finish(
        mut self,
        header: &BamHeader,
        bgzf_eof_present: bool,
    ) -> Result<BinCountsResult, Error> {
        if !self.acc.is_header_initialized() {
            self.acc.init_header(header)?;
        }
        self.acc.finish(bgzf_eof_present)
    }
}

/// Stateful streaming binner (`moonwater-stream-v1`, port order `["windows", "alignments"]`).
pub struct BamBinCountsStream {
    config: Config,
    limits: Limits,
    windows_buf: Vec<u8>,
    windows_done: bool,
    decoder: PushBamDecoder,
    acc: Option<BinAccumulator>,
    alignments_done: bool,
    bgzf_eof_present: bool,
}

impl BamBinCountsStream {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        let bam_limits = BamLimits {
            max_decompressed_bytes: limits.max_decompressed_bytes,
            ..BamLimits::default()
        };
        Ok(Self {
            config,
            limits,
            windows_buf: Vec::new(),
            windows_done: false,
            decoder: PushBamDecoder::with_options(bam_limits, config.require_bgzf_eof, false),
            acc: None,
            alignments_done: false,
            bgzf_eof_present: false,
        })
    }

    pub fn push_windows(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.windows_done {
            return Err(Error::InvalidConfig(
                "received bytes on `windows` after port ended".to_string(),
            ));
        }
        let max_bytes = self
            .limits
            .max_windows
            .saturating_mul(256)
            .max(16 * 1024 * 1024);
        if self.windows_buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(Error::LimitExceeded {
                detail: format!("windows BED exceeds {max_bytes} bytes"),
            });
        }
        self.windows_buf.extend_from_slice(chunk);
        Ok(())
    }

    pub fn end_windows(&mut self) -> Result<(), Error> {
        if self.windows_done {
            return Ok(());
        }
        let raw = std::mem::take(&mut self.windows_buf);
        let (entries, has_annotations) = parse_windows_bed(raw.as_slice(), &self.limits)?;
        self.acc = Some(BinAccumulator::new(
            self.config,
            self.limits,
            entries,
            has_annotations,
        ));
        self.windows_done = true;
        Ok(())
    }

    pub fn push_alignments(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if !self.windows_done {
            return Err(Error::InvalidConfig(
                "port `windows` must be ended before pushing `alignments`".to_string(),
            ));
        }
        if self.alignments_done {
            return Err(Error::InvalidConfig(
                "received bytes on `alignments` after port ended".to_string(),
            ));
        }
        let acc = self.acc.as_mut().unwrap();
        let mut on_rec = |header: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            acc.observe_record(header, rec)
        };
        self.decoder
            .push(chunk, &mut on_rec)
            .map_err(map_push_err)?;
        if let Some(header) = self.decoder.header() {
            if !acc.is_header_initialized() {
                acc.init_header(header)?;
            }
        }
        Ok(())
    }

    pub fn end_alignments(&mut self) -> Result<(), Error> {
        if !self.windows_done {
            return Err(Error::InvalidConfig(
                "port `windows` must be ended before ending `alignments`".to_string(),
            ));
        }
        if self.alignments_done {
            return Ok(());
        }
        let acc = self.acc.as_mut().unwrap();
        let mut on_rec = |header: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            acc.observe_record(header, rec)
        };
        let (header, eof) = self.decoder.finish(&mut on_rec).map_err(map_push_err)?;
        if !acc.is_header_initialized() {
            acc.init_header(&header)?;
        }
        self.bgzf_eof_present = eof;
        self.alignments_done = true;
        Ok(())
    }

    pub fn finish(mut self) -> Result<BinCountsResult, Error> {
        if !self.windows_done {
            self.end_windows()?;
        }
        if !self.alignments_done {
            self.end_alignments()?;
        }
        let acc = self.acc.take().unwrap();
        acc.finish(self.bgzf_eof_present)
    }
}

/// One-shot convenience binner over BAM + optional BED3+ windows readers.
pub fn count_bins<RA: Read, RW: Read>(
    alignments: RA,
    windows: RW,
    config: &Config,
    limits: &Limits,
) -> Result<BinCountsResult, Error> {
    config.validate()?;
    let (entries, has_annotations) = parse_windows_bed(windows, limits)?;
    let bam_limits = BamLimits {
        max_decompressed_bytes: limits.max_decompressed_bytes,
        ..BamLimits::default()
    };
    let mut reader = BamReader::new(alignments, bam_limits)?;
    let header = reader.header().clone();
    let mut acc = BinAccumulator::new(*config, *limits, entries, has_annotations);
    acc.init_header(&header)?;
    let mut rec = BamRecordBuf::new();
    while reader.next_record(&mut rec)? {
        acc.observe_record(&header, &rec)?;
    }
    let eof = reader.finish(config.require_bgzf_eof)?;
    acc.finish(eof)
}

// ============================================================================
// Minimal Strict Zero-Dependency JSON Config Parser
// ============================================================================

#[derive(Debug)]
enum JsonVal {
    Bool(bool),
    Int(u64),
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
            b'0'..=b'9' => self.parse_uint(),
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
                return Err(Error::InvalidConfig("duplicate JSON key".to_string()));
            }
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(map));
                }
                _ => return Err(Error::InvalidConfig("expected `,` or `}`".to_string())),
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
                _ => return Err(Error::InvalidConfig("expected `,` or `]`".to_string())),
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
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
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
                    let s = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| Error::InvalidConfig("invalid UTF-8".to_string()))?;
                    out.push_str(s);
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }

    fn parse_uint(&mut self) -> Result<JsonVal, Error> {
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig("invalid integer".to_string()))?;
        let u = s
            .parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("invalid integer `{s}`")))?;
        Ok(JsonVal::Int(u))
    }
}

fn parse_range_u32(val: JsonVal, field: &str) -> Result<[u32; 2], Error> {
    let arr = match val {
        JsonVal::Arr(a) if a.len() == 2 => a,
        _ => {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be a 2-element integer array [min, max]"
            )))
        }
    };
    let mut out = [0u32; 2];
    for (i, item) in arr.into_iter().enumerate() {
        match item {
            JsonVal::Int(u) => {
                out[i] = u32::try_from(u).map_err(|_| {
                    Error::InvalidConfig(format!("`{field}` value out of u32 range"))
                })?;
            }
            _ => {
                return Err(Error::InvalidConfig(format!(
                    "`{field}` elements must be non-negative integers"
                )))
            }
        }
    }
    Ok(out)
}

/// Parse strict JSON configuration for `moonwater.bam-bin-counts@0.1.0`.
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
            "binSizeBp" => match val {
                JsonVal::Int(u) => cfg.bin_size_bp = u,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`binSizeBp` must be an integer".to_string(),
                    ))
                }
            },
            "minMapq" => match val {
                JsonVal::Int(u) => {
                    cfg.min_mapq = u8::try_from(u).map_err(|_| {
                        Error::InvalidConfig("`minMapq` must be in 0..=255".to_string())
                    })?;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`minMapq` must be an integer".to_string(),
                    ))
                }
            },
            "excludeFlags" => match val {
                JsonVal::Int(u) => {
                    cfg.exclude_flags = u16::try_from(u).map_err(|_| {
                        Error::InvalidConfig("`excludeFlags` must be in 0..=65535".to_string())
                    })?;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`excludeFlags` must be an integer".to_string(),
                    ))
                }
            },
            "pairedEndMode" => match val {
                JsonVal::Str(s) => cfg.paired_end_mode = PairedEndMode::parse(&s)?,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`pairedEndMode` must be a string".to_string(),
                    ))
                }
            },
            "shortFragmentRange" => {
                cfg.short_fragment_range = parse_range_u32(val, "shortFragmentRange")?;
            }
            "longFragmentRange" => {
                cfg.long_fragment_range = parse_range_u32(val, "longFragmentRange")?;
            }
            "maxFragmentLength" => match val {
                JsonVal::Int(u) => {
                    cfg.max_fragment_length = u32::try_from(u).map_err(|_| {
                        Error::InvalidConfig("`maxFragmentLength` out of u32 range".to_string())
                    })?;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "`maxFragmentLength` must be an integer".to_string(),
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
            "requireBgzfEof" => match val {
                JsonVal::Bool(b) => cfg.require_bgzf_eof = b,
                _ => {
                    return Err(Error::InvalidConfig(
                        "`requireBgzfEof` must be a boolean".to_string(),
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
    use moonwater_bamio::compress_bgzf_bytes_into;

    fn encode_bam_record(
        ref_id: i32,
        pos: i32,
        mapq: u8,
        flag: u16,
        tlen: i32,
        qname: &[u8],
        seq_len: usize,
    ) -> Vec<u8> {
        let l_read_name = (qname.len() + 1) as u8;
        let cigar_word: u32 = (seq_len as u32) << 4; // M (op 0)
        let n_cigar_op: u16 = 1;
        let bin: u16 = 4680;
        let mut body = Vec::new();
        body.extend_from_slice(&ref_id.to_le_bytes());
        body.extend_from_slice(&pos.to_le_bytes());
        body.push(l_read_name);
        body.push(mapq);
        body.extend_from_slice(&bin.to_le_bytes());
        body.extend_from_slice(&n_cigar_op.to_le_bytes());
        body.extend_from_slice(&flag.to_le_bytes());
        body.extend_from_slice(&(seq_len as u32).to_le_bytes());
        body.extend_from_slice(&ref_id.to_le_bytes());
        body.extend_from_slice(&pos.to_le_bytes());
        body.extend_from_slice(&tlen.to_le_bytes());
        body.extend_from_slice(qname);
        body.push(0);
        body.extend_from_slice(&cigar_word.to_le_bytes());
        let seq_bytes = seq_len.div_ceil(2);
        body.resize(body.len() + seq_bytes, 0x11); // A bases
        body.resize(body.len() + seq_len, 30); // Q30
        let mut rec = Vec::with_capacity(4 + body.len());
        rec.extend_from_slice(&(body.len() as u32).to_le_bytes());
        rec.extend_from_slice(&body);
        rec
    }

    fn build_test_bam(refs: &[(&str, u32)], records: &[Vec<u8>]) -> Vec<u8> {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"BAM\x01");
        let mut hdr = String::from("@HD\tVN:1.6\tSO:coordinate\n");
        for &(name, len) in refs {
            let _ = writeln!(hdr, "@SQ\tSN:{name}\tLN:{len}");
        }
        raw.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
        raw.extend_from_slice(hdr.as_bytes());
        raw.extend_from_slice(&(refs.len() as u32).to_le_bytes());
        for &(name, len) in refs {
            raw.extend_from_slice(&((name.len() + 1) as u32).to_le_bytes());
            raw.extend_from_slice(name.as_bytes());
            raw.push(0);
            raw.extend_from_slice(&len.to_le_bytes());
        }
        for r in records {
            raw.extend_from_slice(r);
        }
        let mut bgzf = Vec::new();
        compress_bgzf_bytes_into(&raw, 6, &mut bgzf).unwrap();
        bgzf.extend_from_slice(&BGZF_EOF_BLOCK);
        bgzf
    }

    #[test]
    fn uniform_bins_and_paired_end_midpoint_and_streaming_parity() {
        // chr1 len 2500 -> binSizeBp 1000 => [0,1000), [1000,2000), [2000,2500)
        let r1 = encode_bam_record(0, 100, 60, 0x43, 120, b"short_fwd", 50); // mid = 100 + 60 = 160 -> bin 0, short
        let r2 = encode_bam_record(0, 200, 60, 0x43, 180, b"long_fwd", 50); // mid = 200 + 90 = 290 -> bin 0, long
        let r3 = encode_bam_record(0, 1050, 60, 0x53, -140, b"short_rev", 50); // mid = (1050+50) - 70 = 1030 -> bin 1, short
        let r_dup = encode_bam_record(0, 100, 60, 0x443, 120, b"dup_excluded", 50); // 0x400 excluded
        let r_r2 = encode_bam_record(0, 100, 60, 0x83, -120, b"second_in_pair", 50); // not 0x40 -> skipped
        let r_outlier = encode_bam_record(0, 100, 60, 0x43, 2500, b"too_long", 50); // > 1000 -> skipped
        let bam = build_test_bam(&[("chr1", 2500)], &[r1, r2, r3, r_dup, r_r2, r_outlier]);

        let cfg = parse_config(br#"{"binSizeBp":1000}"#).unwrap();
        let limits = Limits::default();
        let res = count_bins(bam.as_slice(), &b""[..], &cfg, &limits).unwrap();
        assert_eq!(res.rows.len(), 3);
        assert_eq!(res.rows[0].count, 2);
        assert_eq!(res.rows[0].short_count, 1);
        assert_eq!(res.rows[0].long_count, 1);
        assert_eq!(res.rows[1].count, 1);
        assert_eq!(res.rows[1].short_count, 1);
        assert_eq!(res.rows[1].long_count, 0);
        assert_eq!(res.rows[2].count, 0);

        let expected = res.to_tsv_bytes();
        for chunk in [1usize, 7, 67, 4096] {
            let mut st = BamBinCountsStream::new(cfg, limits).unwrap();
            st.end_windows().unwrap();
            for c in bam.chunks(chunk) {
                st.push_alignments(c).unwrap();
            }
            st.end_alignments().unwrap();
            assert_eq!(
                st.finish().unwrap().to_tsv_bytes(),
                expected,
                "chunk={chunk}"
            );
        }
    }

    #[test]
    fn explicit_annotated_windows_and_chrom_mismatch_guardrail() {
        let r1 = encode_bam_record(0, 100, 60, 0x43, 120, b"short_fwd", 50);
        let bam = build_test_bam(&[("chr1", 2500)], &[r1]);
        let windows = b"chr1\t0\t1000\t0.42\t0.98\nchr1\t1000\t2000\t0.51\t0.95\n";
        let res = count_bins(
            bam.as_slice(),
            &windows[..],
            &Config::default(),
            &Limits::default(),
        )
        .unwrap();
        assert!(res.has_annotations);
        let tsv = String::from_utf8(res.to_tsv_bytes()).unwrap();
        assert!(tsv.starts_with(
            "chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio\tgc\tmappability\n"
        ));
        assert!(tsv.contains("chr1\t0\t1000\t1\t1\t0\t0.000000\t0.42\t0.98\n"));

        let bad_win = b"1\t0\t1000\n";
        let err = count_bins(
            bam.as_slice(),
            &bad_win[..],
            &Config::default(),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "chrom_naming_mismatch");
    }
}
