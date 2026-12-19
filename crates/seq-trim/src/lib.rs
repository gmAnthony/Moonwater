//! Moonwater Microtool: `moonwater.seq-trim`
//! Version: `1.0.0`
//! Contract: `specs/tools/seq-trim-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-seqio` (internal, 0 external dependencies)
//! Data-flow: `O(1)-streaming`; inputs `reads` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `filtering`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_seq_trim::{trim_reads, Config, Limits, QualityTrimMode};
//!
//! let fastq: &[u8] = b"@r1\nACGTACGTAGATCGGAAGTT\n+\nIIIIIIIIIIIIIIIIIIII\n";
//! let config = Config {
//!     phred_offset: 33,
//!     adapter_3_prime: Some("AGATCGGAAG".to_string()),
//!     quality_trim_mode: QualityTrimMode::Mott,
//!     quality_threshold: 20,
//!     min_length: 4,
//!     ..Config::default()
//! };
//! let mut out = Vec::new();
//! let report = trim_reads(fastq, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.records_read, 1);
//! assert_eq!(report.records_kept, 1);
//! assert_eq!(out, b"@r1\nACGTACGT\n+\nIIIIIIII\n");
//! # Ok::<(), moonwater_seq_trim::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{BufRead, Write};

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastqReader, FastqRecord, FastqWriter,
    Format as PushFormat, PushSeqDecoder, PushSeqError, ReaderLimits,
};

/// Quality trimming algorithm applied in Stage 4. Explicit scientific choice—never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityTrimMode {
    /// Do not perform quality-based trimming.
    None,
    /// Trim trailing 3' bases (and optionally leading 5' bases) with `Q < quality_threshold`.
    TailThreshold,
    /// Cutadapt full right-to-left global argmax 3' Mott algorithm in exact `i64` arithmetic.
    Mott,
}

impl QualityTrimMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            QualityTrimMode::None => "none",
            QualityTrimMode::TailThreshold => "tail_threshold",
            QualityTrimMode::Mott => "mott",
        }
    }
}

/// Read end from which inline UMI bases are extracted when `umi_length > 0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UmiReadEnd {
    /// Extract the UMI from the 5' start of the read (default).
    FivePrime,
    /// Extract the UMI from the 3' end of the read.
    ThreePrime,
}

impl UmiReadEnd {
    pub const fn as_str(self) -> &'static str {
        match self {
            UmiReadEnd::FivePrime => "5prime",
            UmiReadEnd::ThreePrime => "3prime",
        }
    }
}

/// Scientific configuration for `moonwater.seq-trim`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Explicit Phred ASCII quality offset (`33` or `64`). Never auto-guessed.
    pub phred_offset: u8,
    /// Inline UMI length in bases (`0` = disabled; `1..=64` extracts UMI into the read header
    /// before fixed/poly-G/adapter/quality trimming, ADR-0019 Phase 2B).
    pub umi_length: u64,
    /// Optional fixed spacer bases skipped immediately interior to the extracted UMI (`0..=64`).
    pub umi_skip: u64,
    /// Read end for inline UMI extraction (`5prime` or `3prime`; default `5prime`).
    pub umi_read_end: UmiReadEnd,
    /// Non-empty printable non-whitespace ASCII separator (1..=8 bytes) inserted between read ID
    /// and extracted UMI token (default `"_"`).
    pub umi_header_separator: String,
    /// Fixed number of bases to crop from the 5' end.
    pub trim_left: u64,
    /// Fixed number of bases to crop from the 3' end.
    pub trim_right: u64,
    /// Optional minimum 3' poly-G tail length for two-color chemistry trimming
    /// (Illumina NextSeq/NovaSeq, Element Aviti; `None` disables poly-G trimming).
    pub poly_g_min_len: Option<u64>,
    /// Maximum non-G mismatch bases permitted inside a trimmed 3' poly-G tail
    /// (`0` = strictly contiguous `G` run; must be `< poly_g_min_len` when enabled,
    /// and `0` when `poly_g_min_len` is `None`).
    pub poly_g_max_mismatches: u64,
    /// Optional explicit 3' adapter sequence (non-empty ASCII `A/C/G/T/U/N`, case-insensitive).
    pub adapter_3_prime: Option<String>,
    /// Minimum suffix-prefix overlap length when matching a partial 3' adapter (`>= 1`).
    pub adapter_min_overlap: u64,
    /// Maximum Levenshtein edit distance permitted for 3' adapter matching (`0` = exact
    /// 1.0.0 matching; `1..=63` enables pure-Rust Myers bit-vector semi-global matching
    /// for adapters of length `<= 64`, with proportional `floor(k * p / m)` cap on partial
    /// 3' overlaps).
    pub adapter_max_edits: u64,
    /// Quality trimming algorithm (`none`, `tail_threshold`, or `mott`).
    pub quality_trim_mode: QualityTrimMode,
    /// Phred quality threshold `T` (`0..=93`).
    pub quality_threshold: u8,
    /// Also trim leading 5' bases with `Q < quality_threshold` (valid only for `tail_threshold`).
    pub trim_5_prime_quality: bool,
    /// Minimum trimmed read length required to retain the read (`0` retains empty reads).
    pub min_length: u64,
}

/// Precompiled 3' adapter matcher (exact or `u64` Myers bit-vector for `m <= 64`).
#[derive(Debug, Clone)]
struct AdapterMatcher {
    upper: Vec<u8>,
    max_edits: usize,
    peq_fwd: [u64; 256],
    peq_rev: [u64; 256],
}

impl AdapterMatcher {
    fn new(upper: Vec<u8>, max_edits: usize) -> Self {
        let mut peq_fwd = [0u64; 256];
        let mut peq_rev = [0u64; 256];
        if max_edits > 0 {
            let m = upper.len();
            debug_assert!((1..=Config::MAX_MYERS_ADAPTER_LEN).contains(&m));
            for (i, &b) in upper.iter().enumerate() {
                peq_fwd[usize::from(b)] |= 1u64 << i;
                peq_rev[usize::from(b)] |= 1u64 << (m - 1 - i);
            }
        }
        Self {
            upper,
            max_edits,
            peq_fwd,
            peq_rev,
        }
    }
}

impl Config {
    /// Maximum declared bound for fixed crop, poly-G length, and minimum-length parameters.
    pub const MAX_BOUND: u64 = 1_000_000_000;
    /// Maximum declared inline UMI length or spacer skip length in bases.
    pub const MAX_UMI_LEN: u64 = 64;
    /// Maximum length in bytes of `umiHeaderSeparator`.
    pub const MAX_UMI_SEPARATOR_LEN: usize = 8;
    /// Maximum declared 3' adapter length (and `adapterMinOverlap` bound).
    pub const MAX_ADAPTER_LEN: usize = 256;
    /// Maximum 3' adapter length supported by single-word `u64` Myers bit-vector matching.
    pub const MAX_MYERS_ADAPTER_LEN: usize = 64;
    /// Maximum valid Phred quality score under ASCII 33..=126 (`126 - 33 = 93`).
    pub const MAX_QUALITY_THRESHOLD: u8 = 93;

    /// Validate all scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        let _ = self.validate_and_compile_adapter()?;
        Ok(())
    }

    fn validate_and_compile_adapter(&self) -> Result<Option<AdapterMatcher>, Error> {
        if self.phred_offset != 33 && self.phred_offset != 64 {
            return Err(Error::InvalidConfig(format!(
                "phredOffset must be 33 or 64, got {}",
                self.phred_offset
            )));
        }
        if self.umi_length > Self::MAX_UMI_LEN {
            return Err(Error::InvalidConfig(format!(
                "umiLength must be from 0 through {}",
                Self::MAX_UMI_LEN
            )));
        }
        if self.umi_skip > Self::MAX_UMI_LEN {
            return Err(Error::InvalidConfig(format!(
                "umiSkip must be from 0 through {}",
                Self::MAX_UMI_LEN
            )));
        }
        if self.umi_skip > 0 && self.umi_length == 0 {
            return Err(Error::InvalidConfig(
                "umiSkip > 0 requires umiLength >= 1".to_string(),
            ));
        }
        if self.umi_header_separator.is_empty()
            || self.umi_header_separator.len() > Self::MAX_UMI_SEPARATOR_LEN
        {
            return Err(Error::InvalidConfig(format!(
                "umiHeaderSeparator length must be from 1 through {}",
                Self::MAX_UMI_SEPARATOR_LEN
            )));
        }
        if !self
            .umi_header_separator
            .bytes()
            .all(|b| (0x21..=0x7E).contains(&b))
        {
            return Err(Error::InvalidConfig(
                "umiHeaderSeparator must contain only printable non-whitespace ASCII bytes (0x21..=0x7E)"
                    .to_string(),
            ));
        }
        if self.trim_left > Self::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "trimLeft must be from 0 through {}",
                Self::MAX_BOUND
            )));
        }
        if self.trim_right > Self::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "trimRight must be from 0 through {}",
                Self::MAX_BOUND
            )));
        }
        if self.min_length > Self::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "minLength must be from 0 through {}",
                Self::MAX_BOUND
            )));
        }
        match self.poly_g_min_len {
            None => {
                if self.poly_g_max_mismatches > 0 {
                    return Err(Error::InvalidConfig(
                        "polyGMaxMismatches > 0 requires polyGMinLen to be set".to_string(),
                    ));
                }
            }
            Some(min_len) => {
                if !(1..=Self::MAX_BOUND).contains(&min_len) {
                    return Err(Error::InvalidConfig(format!(
                        "polyGMinLen must be from 1 through {}",
                        Self::MAX_BOUND
                    )));
                }
                if self.poly_g_max_mismatches > Self::MAX_ADAPTER_LEN as u64 {
                    return Err(Error::InvalidConfig(format!(
                        "polyGMaxMismatches must be from 0 through {}",
                        Self::MAX_ADAPTER_LEN
                    )));
                }
                if self.poly_g_max_mismatches >= min_len {
                    return Err(Error::InvalidConfig(format!(
                        "polyGMaxMismatches ({}) must be strictly less than polyGMinLen ({min_len})",
                        self.poly_g_max_mismatches
                    )));
                }
            }
        }
        if self.adapter_min_overlap < 1 || self.adapter_min_overlap > Self::MAX_ADAPTER_LEN as u64 {
            return Err(Error::InvalidConfig(format!(
                "adapterMinOverlap must be from 1 through {}",
                Self::MAX_ADAPTER_LEN
            )));
        }
        if self.adapter_max_edits >= Self::MAX_MYERS_ADAPTER_LEN as u64 {
            return Err(Error::InvalidConfig(format!(
                "adapterMaxEdits must be from 0 through {}",
                Self::MAX_MYERS_ADAPTER_LEN - 1
            )));
        }
        if self.quality_threshold > Self::MAX_QUALITY_THRESHOLD {
            return Err(Error::InvalidConfig(format!(
                "qualityThreshold must be from 0 through {}",
                Self::MAX_QUALITY_THRESHOLD
            )));
        }
        if self.trim_5_prime_quality && self.quality_trim_mode != QualityTrimMode::TailThreshold {
            return Err(Error::InvalidConfig(format!(
                "trim5PrimeQuality=true is only supported when qualityTrimMode is `tail_threshold` (got `{}`)",
                self.quality_trim_mode.as_str()
            )));
        }

        match &self.adapter_3_prime {
            None => {
                if self.adapter_max_edits > 0 {
                    return Err(Error::InvalidConfig(
                        "adapterMaxEdits > 0 requires adapter3Prime to be set".to_string(),
                    ));
                }
                Ok(None)
            }
            Some(raw) => {
                if raw.is_empty() {
                    return Err(Error::InvalidConfig(
                        "adapter3Prime must be null or a non-empty nucleotide string".to_string(),
                    ));
                }
                if raw.len() > Self::MAX_ADAPTER_LEN {
                    return Err(Error::InvalidConfig(format!(
                        "adapter3Prime length ({}) exceeds maximum {}",
                        raw.len(),
                        Self::MAX_ADAPTER_LEN
                    )));
                }
                if self.adapter_max_edits > 0 {
                    if raw.len() > Self::MAX_MYERS_ADAPTER_LEN {
                        return Err(Error::InvalidConfig(format!(
                            "adapterMaxEdits > 0 supports adapter3Prime lengths up to {} bp (got {})",
                            Self::MAX_MYERS_ADAPTER_LEN,
                            raw.len()
                        )));
                    }
                    if self.adapter_max_edits >= raw.len() as u64 {
                        return Err(Error::InvalidConfig(format!(
                            "adapterMaxEdits ({}) must be strictly less than adapter3Prime length ({})",
                            self.adapter_max_edits,
                            raw.len()
                        )));
                    }
                }
                let mut upper = Vec::with_capacity(raw.len());
                for (pos, &b) in raw.as_bytes().iter().enumerate() {
                    let u = b.to_ascii_uppercase();
                    if !matches!(u, b'A' | b'C' | b'G' | b'T' | b'U' | b'N') {
                        return Err(Error::InvalidConfig(format!(
                            "adapter3Prime contains invalid byte 0x{b:02X} at position {pos}; expected ASCII A/C/G/T/U/N"
                        )));
                    }
                    upper.push(u);
                }
                Ok(Some(AdapterMatcher::new(
                    upper,
                    self.adapter_max_edits as usize,
                )))
            }
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            phred_offset: 33,
            umi_length: 0,
            umi_skip: 0,
            umi_read_end: UmiReadEnd::FivePrime,
            umi_header_separator: "_".to_string(),
            trim_left: 0,
            trim_right: 0,
            poly_g_min_len: None,
            poly_g_max_mismatches: 0,
            adapter_3_prime: None,
            adapter_min_overlap: 5,
            adapter_max_edits: 0,
            quality_trim_mode: QualityTrimMode::None,
            quality_threshold: 20,
            trim_5_prime_quality: false,
            min_length: 1,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Bound memory, record count,
/// and concurrency without changing scientific results of accepted inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single FASTQ record by `moonwater-seqio`.
    pub max_record_bytes: usize,
    /// Maximum number of FASTQ records processed before failing with `TooManyRecords`.
    pub max_records: usize,
    /// Explicit worker thread count (`>= 1`). Default `1` uses the single-threaded fast path.
    pub threads: usize,
}

impl Limits {
    /// Default record cap (50 million records).
    pub const DEFAULT_MAX_RECORDS: usize = 50_000_000;
    /// Default explicit worker thread count (single-threaded fast path).
    pub const DEFAULT_THREADS: usize = 1;

    pub const fn new(max_record_bytes: usize, max_records: usize) -> Self {
        Self {
            max_record_bytes,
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
        Self::new(
            ReaderLimits::DEFAULT_MAX_RECORD_BYTES,
            Self::DEFAULT_MAX_RECORDS,
        )
    }
}

/// Exact accounting report returned alongside the trimmed FASTQ byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrimReport {
    pub records_read: u64,
    pub records_kept: u64,
    pub records_dropped: u64,
    pub bases_read: u64,
    pub bases_kept: u64,
}

/// Structured error returned by `moonwater.seq-trim`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTQ input, compressed input, or underlying I/O error.
    SeqIo(SeqIoError),
    /// A quality byte fell outside the configured Phred ASCII range `phred_offset..=126`.
    InvalidQualityScore {
        phred_offset: u8,
        byte: u8,
        record: u64,
        position: usize,
    },
    /// Input exceeded `Limits::max_records`.
    TooManyRecords { limit: usize },
    /// Invalid scientific configuration or execution setting.
    InvalidConfig(String),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::TooManyRecords { .. } => true,
            Error::SeqIo(err) => matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. }),
            Error::InvalidQualityScore { .. } | Error::InvalidConfig(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "{err}"),
            Error::InvalidQualityScore {
                phred_offset,
                byte,
                record,
                position,
            } => {
                if byte.is_ascii_graphic() {
                    write!(
                        f,
                        "quality byte '{}' (0x{byte:02X}) at record {record} position {position} is outside valid Phred+{phred_offset} range ({phred_offset}..=126)",
                        *byte as char
                    )
                } else {
                    write!(
                        f,
                        "quality byte 0x{byte:02X} at record {record} position {position} is outside valid Phred+{phred_offset} range ({phred_offset}..=126)"
                    )
                }
            }
            Error::TooManyRecords { limit } => {
                write!(f, "input exceeded max_records execution limit ({limit})")
            }
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::InvalidQualityScore { .. }
            | Error::TooManyRecords { .. }
            | Error::InvalidConfig(_) => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

/// Evaluate all deterministic trimming stages on one FASTQ record.
///
/// Returns `Ok(Some((start, end)))` when the trimmed slice `seq[start..end]`
/// satisfies `minLength`, `Ok(None)` when the read is dropped by `minLength`,
/// or `Err(Error::InvalidQualityScore)` if any byte of the original `qual`
/// falls outside `config.phred_offset..=126`.
pub fn trim_read_bounds(
    seq: &[u8],
    qual: &[u8],
    config: &Config,
    record: u64,
) -> Result<Option<(usize, usize)>, Error> {
    let adapter = config.validate_and_compile_adapter()?;
    if seq.len() != qual.len() {
        return Err(Error::InvalidConfig(format!(
            "sequence length ({}) does not match quality length ({})",
            seq.len(),
            qual.len()
        )));
    }
    Ok(
        trim_read_bounds_validated(seq, qual, config, adapter.as_ref(), record)?
            .map(|b| (b.start, b.end)),
    )
}

#[inline]
fn validate_phred_bytes(qual: &[u8], phred_offset: u8, record: u64) -> Result<(), Error> {
    for (position, &byte) in qual.iter().enumerate() {
        if byte < phred_offset || byte > 126 {
            return Err(Error::InvalidQualityScore {
                phred_offset,
                byte,
                record,
                position,
            });
        }
    }
    Ok(())
}

/// Stage 2b: two-color chemistry 3' poly-G tail trimming (Illumina NextSeq/NovaSeq,
/// Element Aviti).
///
/// Finds the longest 3' suffix starting on a `G`/`g` base of length `>= min_len`
/// containing at most `max_mismatches` non-`G` bases, and returns the new length
/// `<= seq.len()`.
#[inline]
fn trim_poly_g_tail_len(seq: &[u8], min_len: u64, max_mismatches: u64) -> usize {
    let n = seq.len();
    if (n as u64) < min_len {
        return n;
    }
    let mut mismatches: u64 = 0;
    let mut best_cut = n;
    let mut idx = n;
    while idx > 0 {
        idx -= 1;
        if seq[idx].eq_ignore_ascii_case(&b'G') {
            let tail_len = (n - idx) as u64;
            if tail_len >= min_len {
                best_cut = idx;
            }
        } else {
            mismatches += 1;
            if mismatches > max_mismatches {
                break;
            }
        }
    }
    best_cut
}

/// Stage 3 (exact `adapterMaxEdits == 0`): exact 3' adapter cut (leftmost full exact
/// occurrence; else longest exact suffix-prefix overlap `>= min_overlap`).
#[inline]
fn find_adapter_cut_len_exact(seq: &[u8], adapter_upper: &[u8], min_overlap: usize) -> usize {
    let n = seq.len();
    let m = adapter_upper.len();
    debug_assert!(m >= 1);

    // 3a. Leftmost exact full occurrence R[i..i+m] == A[0..m] (case-insensitive).
    if n >= m {
        let first = adapter_upper[0];
        let limit = n - m;
        for i in 0..=limit {
            if seq[i].to_ascii_uppercase() == first {
                let mut matched = true;
                for j in 1..m {
                    if seq[i + j].to_ascii_uppercase() != adapter_upper[j] {
                        matched = false;
                        break;
                    }
                }
                if matched {
                    return i;
                }
            }
        }
    }

    // 3b. Longest exact suffix-prefix overlap R[n-ov..n] == A[0..ov] for ov in [min_overlap, min(n, m-1)].
    let max_ov = n.min(m - 1);
    if min_overlap <= max_ov {
        let first = adapter_upper[0];
        for ov in (min_overlap..=max_ov).rev() {
            let start = n - ov;
            if seq[start].to_ascii_uppercase() == first {
                let mut matched = true;
                for j in 1..ov {
                    if seq[start + j].to_ascii_uppercase() != adapter_upper[j] {
                        matched = false;
                        break;
                    }
                }
                if matched {
                    return start;
                }
            }
        }
    }

    n
}

/// Global Myers (1999) `u64` bit-vector reverse scan finding the largest suffix length
/// `L in 1..=min(end_pos, prefix_len + target_dist)` such that
/// `edit_dist(A[0..prefix_len], seq[end_pos - L .. end_pos]) == target_dist`.
///
/// Reuses `matcher.peq_rev` shifted right by `m - prefix_len` with zero heap allocations.
#[inline]
fn myers_reverse_global_max_len(
    seq: &[u8],
    end_pos: usize,
    matcher: &AdapterMatcher,
    prefix_len: usize,
    target_dist: i64,
) -> Option<usize> {
    let m = matcher.upper.len();
    debug_assert!(prefix_len >= 1 && prefix_len <= m && m <= 64);
    let shift = m - prefix_len;
    let mask = if prefix_len == 64 {
        !0u64
    } else {
        (1u64 << prefix_len) - 1
    };
    let high_bit = 1u64 << (prefix_len - 1);

    let mut pv = !0u64;
    let mut mv = 0u64;
    let mut score = prefix_len as i64;
    let max_len = end_pos.min(prefix_len + target_dist as usize);
    let mut best_len: Option<usize> = None;

    for l in 1..=max_len {
        let b = seq[end_pos - l].to_ascii_uppercase();
        let eq = (matcher.peq_rev[usize::from(b)] >> shift) & mask;
        let xv = eq | mv;
        let xh = (((eq & pv).wrapping_add(pv)) ^ pv) | eq;
        let mut ph = mv | !(xh | pv);
        let mut mh = pv & xh;
        if (ph & high_bit) != 0 {
            score += 1;
        } else if (mh & high_bit) != 0 {
            score -= 1;
        }
        if score == target_dist {
            best_len = Some(l);
        }
        // Global recurrence D(0, l) = l => horizontal delta +1 at row 0.
        ph = (ph << 1) | 1;
        mh <<= 1;
        pv = mh | !(xv | ph);
        mv = ph & xv;
    }

    best_len
}

/// Stage 3 (approximate `1 <= adapterMaxEdits < m <= 64`): pure-Rust Myers (1999)
/// `u64` bit-vector semi-global 3' adapter matching in `O(n)` integer operations.
///
/// - **Stage 3a (Full adapter):** finds the minimum Levenshtein edit distance
///   `d = D(m, end_pos) <= max_edits` across all `end_pos in 1..=n` (ties broken by
///   leftmost `end_pos`), then locates the leftmost start `cut = end_pos - L` achieving
///   `edit_dist(A[0..m], seq[cut..end_pos]) == d`.
/// - **Stage 3b (Partial 3' overlap):** if Stage 3a found no match, extracts exact
///   `D(p, n) = min_start edit_dist(A[0..p], seq[start..n])` directly from the final
///   `(pv, mv)` column for `p` from `m - 1` down to `min_overlap`, accepting the longest
///   adapter prefix `p` satisfying `D(p, n) <= floor(max_edits * p / m)` whose leftmost
///   achieving 3' suffix length `L` satisfies `L >= min_overlap`.
#[inline]
fn find_adapter_cut_len_myers(seq: &[u8], matcher: &AdapterMatcher, min_overlap: usize) -> usize {
    let n = seq.len();
    let m = matcher.upper.len();
    let k = matcher.max_edits as i64;
    debug_assert!((1..=Config::MAX_MYERS_ADAPTER_LEN).contains(&m) && (k as usize) < m);

    let high_bit = 1u64 << (m - 1);
    let mut pv = !0u64;
    let mut mv = 0u64;
    let mut score = m as i64;

    let mut best_dist = k + 1;
    let mut best_end = 0usize;

    for (j, &raw_b) in seq.iter().enumerate() {
        let eq = matcher.peq_fwd[usize::from(raw_b.to_ascii_uppercase())];
        let xv = eq | mv;
        let xh = (((eq & pv).wrapping_add(pv)) ^ pv) | eq;
        let mut ph = mv | !(xh | pv);
        let mut mh = pv & xh;
        if (ph & high_bit) != 0 {
            score += 1;
        } else if (mh & high_bit) != 0 {
            score -= 1;
        }
        if score < best_dist {
            best_dist = score;
            best_end = j + 1;
        }
        // Semi-global recurrence D(0, j) = 0 => horizontal delta 0 at row 0.
        ph <<= 1;
        mh <<= 1;
        pv = mh | !(xv | ph);
        mv = ph & xv;
    }

    // Stage 3a: full adapter match with edit distance <= max_edits.
    if best_dist <= k {
        if let Some(best_len) = myers_reverse_global_max_len(seq, best_end, matcher, m, best_dist) {
            return best_end - best_len;
        }
    }

    // Stage 3b: partial 3' suffix-prefix overlap with proportional integer edit cap.
    if n >= min_overlap && min_overlap < m {
        let mut d_col = [0i64; Config::MAX_MYERS_ADAPTER_LEN + 1];
        for p in 1..=m {
            let bit = 1u64 << (p - 1);
            let delta = i64::from((pv & bit) != 0) - i64::from((mv & bit) != 0);
            d_col[p] = d_col[p - 1] + delta;
        }
        let k_u64 = matcher.max_edits as u64;
        let m_u64 = m as u64;
        for p in (min_overlap..m).rev() {
            let budget = ((k_u64 * (p as u64)) / m_u64) as i64;
            let dist = d_col[p];
            if dist <= budget {
                if let Some(best_len) = myers_reverse_global_max_len(seq, n, matcher, p, dist) {
                    if best_len >= min_overlap {
                        return n - best_len;
                    }
                }
            }
        }
    }

    n
}

#[inline]
fn find_adapter_cut_len(seq: &[u8], matcher: &AdapterMatcher, min_overlap: usize) -> usize {
    if matcher.max_edits == 0 {
        find_adapter_cut_len_exact(seq, &matcher.upper, min_overlap)
    } else {
        find_adapter_cut_len_myers(seq, matcher, min_overlap)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrimBounds {
    start: usize,
    end: usize,
    umi: Option<(usize, usize)>,
}

/// Append `<separator><umi>` to the read identifier (before the first ASCII space or tab,
/// preserving any trailing description / Casava suffix verbatim).
#[inline]
fn format_umi_header<'a>(
    header: &'a [u8],
    separator: &[u8],
    umi: &[u8],
    buf: &'a mut Vec<u8>,
) -> &'a [u8] {
    buf.clear();
    let split = header
        .iter()
        .position(|&b| b == b' ' || b == b'\t')
        .unwrap_or(header.len());
    buf.reserve(header.len() + separator.len() + umi.len());
    buf.extend_from_slice(&header[..split]);
    buf.extend_from_slice(separator);
    buf.extend_from_slice(umi);
    buf.extend_from_slice(&header[split..]);
    buf.as_slice()
}

#[inline]
fn trim_read_bounds_validated(
    seq: &[u8],
    qual: &[u8],
    config: &Config,
    adapter: Option<&AdapterMatcher>,
    record: u64,
) -> Result<Option<TrimBounds>, Error> {
    // Stage 1: fail-closed Phred validation across the ENTIRE original read.
    validate_phred_bytes(qual, config.phred_offset, record)?;

    // Stage 1b: optional inline UMI extraction (ADR-0019 Phase 2B).
    let n = seq.len();
    let (body_lo, body_hi, umi) = if config.umi_length > 0 {
        let umi_len = config.umi_length as usize;
        let umi_skip = config.umi_skip as usize;
        let consumed = umi_len.saturating_add(umi_skip);
        if n < consumed {
            return Ok(None);
        }
        match config.umi_read_end {
            UmiReadEnd::FivePrime => (consumed, n, Some((0usize, umi_len))),
            UmiReadEnd::ThreePrime => (0usize, n - consumed, Some((n - umi_len, n))),
        }
    } else {
        (0usize, n, None)
    };

    // Stage 2: fixed 5'/3' end cropping on the post-UMI read body.
    let body_len = body_hi - body_lo;
    let left = usize::try_from(config.trim_left)
        .unwrap_or(usize::MAX)
        .min(body_len);
    let right = usize::try_from(config.trim_right)
        .unwrap_or(usize::MAX)
        .min(body_len);
    let (mut start, mut end) = if left.saturating_add(right) >= body_len {
        (body_lo, body_lo)
    } else {
        (body_lo + left, body_hi - right)
    };

    // Stage 2b: optional two-color chemistry 3' poly-G tail trimming.
    if let Some(poly_g_min_len) = config.poly_g_min_len {
        if end > start {
            let cut = trim_poly_g_tail_len(
                &seq[start..end],
                poly_g_min_len,
                config.poly_g_max_mismatches,
            );
            end = start + cut;
        }
    }

    // Stage 3: 3' adapter trimming (exact or Myers bit-vector approximate).
    if let Some(matcher) = adapter {
        if end > start {
            let min_ov = usize::try_from(config.adapter_min_overlap).unwrap_or(usize::MAX);
            let cut = find_adapter_cut_len(&seq[start..end], matcher, min_ov);
            end = start + cut;
        }
    }

    // Stage 4: exact integer quality trimming.
    if end > start {
        let offset = config.phred_offset;
        let thresh = config.quality_threshold;
        match config.quality_trim_mode {
            QualityTrimMode::None => {}
            QualityTrimMode::TailThreshold => {
                while end > start && (qual[end - 1] - offset) < thresh {
                    end -= 1;
                }
                if config.trim_5_prime_quality {
                    while start < end && (qual[start] - offset) < thresh {
                        start += 1;
                    }
                }
            }
            QualityTrimMode::Mott => {
                // Cutadapt full right-to-left global argmax Mott 3' recurrence in exact i64.
                let q_slice = &qual[start..end];
                let len = q_slice.len();
                let thresh_i64 = i64::from(thresh);
                let mut running: i64 = 0;
                let mut max_sum: i64 = 0;
                let mut cut_len: usize = len;
                let mut idx = len;
                while idx > 0 {
                    idx -= 1;
                    let q = i64::from(q_slice[idx] - offset);
                    running += thresh_i64 - q;
                    if running > max_sum {
                        max_sum = running;
                        cut_len = idx;
                    }
                }
                end = start + cut_len;
            }
        }
    }

    // Stage 5: minimum length filter.
    let trimmed_len = (end - start) as u64;
    if trimmed_len >= config.min_length {
        Ok(Some(TrimBounds { start, end, umi }))
    } else {
        Ok(None)
    }
}

/// Target payload bytes packed per work batch when `Limits::threads > 1` (ADR-0006).
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_TARGET_BYTES: usize = 256 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_BATCH_MAX_RECORDS: usize = 16_384;

#[cfg(not(target_arch = "wasm32"))]
struct TrimWorkBatch {
    batch_id: u64,
    first_record: u64,
    headers: Vec<u8>,
    header_ends: Vec<usize>,
    seqs: Vec<u8>,
    seq_ends: Vec<usize>,
    quals: Vec<u8>,
    qual_ends: Vec<usize>,
    out_buf: Vec<u8>,
}

#[cfg(not(target_arch = "wasm32"))]
impl TrimWorkBatch {
    fn new() -> Self {
        Self {
            batch_id: 0,
            first_record: 0,
            headers: Vec::with_capacity(64 * 1024),
            header_ends: Vec::with_capacity(2048),
            seqs: Vec::with_capacity(PARALLEL_BATCH_TARGET_BYTES),
            seq_ends: Vec::with_capacity(2048),
            quals: Vec::with_capacity(PARALLEL_BATCH_TARGET_BYTES),
            qual_ends: Vec::with_capacity(2048),
            out_buf: Vec::new(),
        }
    }

    fn reset(&mut self, batch_id: u64, first_record: u64, out_buf: Vec<u8>) {
        self.batch_id = batch_id;
        self.first_record = first_record;
        self.headers.clear();
        self.header_ends.clear();
        self.seqs.clear();
        self.seq_ends.clear();
        self.quals.clear();
        self.qual_ends.clear();
        self.out_buf = out_buf;
    }

    fn push_fastq(&mut self, rec: &FastqRecord) {
        self.headers.extend_from_slice(&rec.header);
        self.header_ends.push(self.headers.len());
        self.seqs.extend_from_slice(&rec.seq);
        self.seq_ends.push(self.seqs.len());
        self.quals.extend_from_slice(&rec.qual);
        self.qual_ends.push(self.quals.len());
    }

    fn payload_bytes(&self) -> usize {
        self.headers.len() + self.seqs.len() + self.quals.len()
    }

    fn record_count(&self) -> usize {
        self.header_ends.len()
    }

    fn is_full(&self) -> bool {
        self.payload_bytes() >= PARALLEL_BATCH_TARGET_BYTES
            || self.header_ends.len() >= PARALLEL_BATCH_MAX_RECORDS
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct FormattedBatch {
    bytes: Vec<u8>,
    report: TrimReport,
}

#[cfg(not(target_arch = "wasm32"))]
fn process_trim_batch(
    batch: &TrimWorkBatch,
    config: &Config,
    adapter: Option<&AdapterMatcher>,
    out_buf: &mut Vec<u8>,
) -> Result<TrimReport, Error> {
    out_buf.clear();
    let mut w = FastqWriter::new(out_buf);
    let mut report = TrimReport::default();
    let mut header_buf = Vec::new();
    let umi_sep = config.umi_header_separator.as_bytes();

    let mut h_start = 0usize;
    let mut s_start = 0usize;
    let mut q_start = 0usize;
    for (idx, ((&h_end, &s_end), &q_end)) in batch
        .header_ends
        .iter()
        .zip(batch.seq_ends.iter())
        .zip(batch.qual_ends.iter())
        .enumerate()
    {
        let record_idx = batch.first_record + idx as u64;
        let header = &batch.headers[h_start..h_end];
        let seq = &batch.seqs[s_start..s_end];
        let qual = &batch.quals[q_start..q_end];

        report.records_read += 1;
        report.bases_read += seq.len() as u64;

        if let Some(bounds) = trim_read_bounds_validated(seq, qual, config, adapter, record_idx)? {
            let trimmed_seq = &seq[bounds.start..bounds.end];
            let trimmed_qual = &qual[bounds.start..bounds.end];
            let out_header = match bounds.umi {
                Some((u_lo, u_hi)) => {
                    format_umi_header(header, umi_sep, &seq[u_lo..u_hi], &mut header_buf)
                }
                None => header,
            };
            w.write_record(out_header, trimmed_seq, trimmed_qual)?;
            report.records_kept += 1;
            report.bases_kept += trimmed_seq.len() as u64;
        } else {
            report.records_dropped += 1;
        }

        h_start = h_end;
        s_start = s_end;
        q_start = q_end;
    }

    Ok(report)
}

#[cfg(not(target_arch = "wasm32"))]
enum BatchReadStatus {
    Full,
    Eof,
    TooManyRecords,
    Err(SeqIoError),
}

#[cfg(not(target_arch = "wasm32"))]
fn read_fastq_batch<R: BufRead>(
    fq: &mut FastqReader<R>,
    rec: &mut FastqRecord,
    batch: &mut TrimWorkBatch,
    total_read: &mut u64,
    max_records: usize,
) -> BatchReadStatus {
    let max_records_u64 = max_records as u64;
    loop {
        match fq.read_record(rec) {
            Ok(true) => {
                if *total_read >= max_records_u64 {
                    return BatchReadStatus::TooManyRecords;
                }
                batch.push_fastq(rec);
                *total_read += 1;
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
fn seqio_io_error(err: std::io::Error) -> SeqIoError {
    struct FailFlush(Option<std::io::Error>);
    impl Write for FailFlush {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(self
                .0
                .take()
                .unwrap_or_else(|| std::io::Error::other("I/O error")))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(self
                .0
                .take()
                .unwrap_or_else(|| std::io::Error::other("I/O error")))
        }
    }
    FastqWriter::new(FailFlush(Some(err)))
        .flush()
        .expect_err("FailFlush always returns Err")
}

/// Deterministic order-preserving parallel FASTQ trimmer (`Limits::threads > 1`,
/// ADR-0006 Pattern 2).
///
/// The calling thread owns both `reader` and `writer` (no `Send` bounds required)
/// and enforces the strict global in-flight budget `in_flight + reorder_buf.len()
/// <= 2 * threads`, making reorder-buffer deadlock impossible, bounding memory to
/// `O(threads * batch_size + L_max)`, and preserving exact single-thread output
/// bytes and exact lowest-record-index error precedence.
#[cfg(not(target_arch = "wasm32"))]
fn trim_reads_parallel<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    adapter: Option<&AdapterMatcher>,
    limits: &Limits,
) -> Result<TrimReport, Error> {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    let threads = limits.threads;
    let max_in_flight = threads.saturating_mul(2).max(2);
    let reader_limits = ReaderLimits::new(limits.max_record_bytes);

    let loop_res: Result<TrimReport, Error> = std::thread::scope(|scope| {
        let (work_tx, work_rx) = mpsc::sync_channel::<TrimWorkBatch>(max_in_flight);
        let work_rx = Arc::new(Mutex::new(work_rx));
        let (out_tx, out_rx) =
            mpsc::sync_channel::<(u64, Result<FormattedBatch, Error>)>(max_in_flight);
        let (recycle_tx, recycle_rx) =
            mpsc::sync_channel::<TrimWorkBatch>(max_in_flight.saturating_add(threads));
        let earliest_error_batch = Arc::new(AtomicU64::new(u64::MAX));

        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let rx = Arc::clone(&work_rx);
            let tx = out_tx.clone();
            let rec_tx = recycle_tx.clone();
            let err_fence = Arc::clone(&earliest_error_batch);
            handles.push(scope.spawn(move || loop {
                let batch = {
                    let guard = rx.lock().expect("seq-trim work queue poisoned");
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
                                report: TrimReport::default(),
                            }),
                        ))
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }

                let outcome = match process_trim_batch(&batch, config, adapter, &mut out_buf) {
                    Ok(report) => Ok(FormattedBatch {
                        bytes: out_buf,
                        report,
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
        let mut fq = FastqReader::with_limits(reader, reader_limits);
        let mut rec = FastqRecord::default();

        let mut next_read_batch: u64 = 0;
        let mut next_write_batch: u64 = 0;
        let mut total_read: u64 = 0;
        let mut in_flight: usize = 0;
        let mut reader_done = false;
        let mut reader_err: Option<Error> = None;
        let mut reorder_buf: BTreeMap<u64, Result<FormattedBatch, Error>> = BTreeMap::new();
        let mut free_out_bufs: Vec<Vec<u8>> = Vec::with_capacity(max_in_flight);
        let mut report = TrimReport::default();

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
                                emit_err = Some(Error::SeqIo(seqio_io_error(io_err)));
                                break;
                            }
                        }
                        report.records_read += formatted.report.records_read;
                        report.records_kept += formatted.report.records_kept;
                        report.records_dropped += formatted.report.records_dropped;
                        report.bases_read += formatted.report.bases_read;
                        report.bases_kept += formatted.report.bases_kept;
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
                    .unwrap_or_else(|_| TrimWorkBatch::new());
                let first_record = total_read;
                batch.reset(next_read_batch, first_record, out_buf);

                let status = read_fastq_batch(
                    &mut fq,
                    &mut rec,
                    &mut batch,
                    &mut total_read,
                    limits.max_records,
                );
                let rec_count = batch.record_count();
                if rec_count > 0 {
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
                    BatchReadStatus::TooManyRecords => {
                        reader_err = Some(Error::TooManyRecords {
                            limit: limits.max_records,
                        });
                        reader_done = true;
                        work_tx = None;
                    }
                    BatchReadStatus::Err(seq_err) => {
                        reader_err = Some(Error::SeqIo(seq_err));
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
            handle.join().expect("seq-trim worker thread panicked");
        }
        result
    });

    let report = loop_res?;
    writer
        .flush()
        .map_err(|e| Error::SeqIo(seqio_io_error(e)))?;
    Ok(report)
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn trim_fastq_record<W: Write>(
    header: &[u8],
    seq: &[u8],
    qual: &[u8],
    config: &Config,
    adapter: Option<&AdapterMatcher>,
    max_records: usize,
    writer: &mut FastqWriter<W>,
    header_buf: &mut Vec<u8>,
    report: &mut TrimReport,
) -> Result<(), Error> {
    if report.records_read >= max_records as u64 {
        return Err(Error::TooManyRecords { limit: max_records });
    }
    let record_idx = report.records_read;
    report.records_read += 1;
    report.bases_read += seq.len() as u64;

    if let Some(bounds) = trim_read_bounds_validated(seq, qual, config, adapter, record_idx)? {
        let trimmed_seq = &seq[bounds.start..bounds.end];
        let trimmed_qual = &qual[bounds.start..bounds.end];
        let out_header = match bounds.umi {
            Some((u_lo, u_hi)) => format_umi_header(
                header,
                config.umi_header_separator.as_bytes(),
                &seq[u_lo..u_hi],
                header_buf,
            ),
            None => header,
        };
        writer.write_record(out_header, trimmed_seq, trimmed_qual)?;
        report.records_kept += 1;
        report.bases_kept += trimmed_seq.len() as u64;
    } else {
        report.records_dropped += 1;
    }
    Ok(())
}

/// Stream-trim plain-text FASTQ records deterministically with `O(1)` record
/// memory (single-threaded) or bounded ADR-0006 parallel batches (`threads > 1`).
pub fn trim_reads<R: BufRead, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<TrimReport, Error> {
    let adapter = config.validate_and_compile_adapter()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    if limits.threads > 1 {
        return trim_reads_parallel(reader, writer, config, adapter.as_ref(), limits);
    }

    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut fq = FastqReader::with_limits(reader, reader_limits);
    let mut w = FastqWriter::new(writer);
    let mut rec = FastqRecord::default();
    let mut header_buf = Vec::new();
    let mut report = TrimReport::default();

    while fq.read_record(&mut rec)? {
        trim_fastq_record(
            &rec.header,
            &rec.seq,
            &rec.qual,
            config,
            adapter.as_ref(),
            limits.max_records,
            &mut w,
            &mut header_buf,
            &mut report,
        )?;
    }
    w.flush()?;

    Ok(report)
}

fn map_push_error(err: PushSeqError<Error>) -> Error {
    match err {
        PushSeqError::Seq(seq_err) => Error::SeqIo(seq_err),
        PushSeqError::Callback(err) => err,
    }
}

/// Push-based incremental FASTQ trimming session (`moonwater-stream-v1`).
///
/// Shares all deterministic trimming stages and canonical FASTQ formatting with
/// [`trim_reads`], emitting kept reads incrementally on each [`Self::push`] call
/// so peak memory remains `O(1)` in record count.
pub struct TrimStream {
    config: Config,
    adapter: Option<AdapterMatcher>,
    max_records: usize,
    decoder: PushSeqDecoder,
    header_buf: Vec<u8>,
    report: TrimReport,
}

impl TrimStream {
    /// Validate `config` and construct a push-streaming FASTQ trimming session.
    pub fn new(config: Config, limits: &Limits) -> Result<Self, Error> {
        let adapter = config.validate_and_compile_adapter()?;
        let reader_limits = ReaderLimits::new(limits.max_record_bytes);
        Ok(Self {
            config,
            adapter,
            max_records: limits.max_records,
            decoder: PushSeqDecoder::with_limits(PushFormat::Fastq, reader_limits),
            header_buf: Vec::new(),
            report: TrimReport::default(),
        })
    }

    /// Push the next FASTQ byte chunk, appending newly trimmed records directly to `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let config = &self.config;
        let adapter = self.adapter.as_ref();
        let max_records = self.max_records;
        let header_buf = &mut self.header_buf;
        let report = &mut self.report;
        let mut writer = FastqWriter::new(out);
        self.decoder
            .push(chunk, &mut |rec| {
                let fq = rec
                    .as_fastq()
                    .expect("FASTQ push decoder always emits FASTQ records");
                trim_fastq_record(
                    &fq.header,
                    &fq.seq,
                    &fq.qual,
                    config,
                    adapter,
                    max_records,
                    &mut writer,
                    header_buf,
                    report,
                )
            })
            .map_err(map_push_error)
    }

    /// Signal EOF, flush any trailing pending record into `out`, and return [`TrimReport`].
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<TrimReport, Error> {
        let config = &self.config;
        let adapter = self.adapter.as_ref();
        let max_records = self.max_records;
        let header_buf = &mut self.header_buf;
        let report = &mut self.report;
        let mut writer = FastqWriter::new(out);
        self.decoder
            .finish(&mut |rec| {
                let fq = rec
                    .as_fastq()
                    .expect("FASTQ push decoder always emits FASTQ records");
                trim_fastq_record(
                    &fq.header,
                    &fq.seq,
                    &fq.qual,
                    config,
                    adapter,
                    max_records,
                    &mut writer,
                    header_buf,
                    report,
                )
            })
            .map_err(map_push_error)?;
        Ok(self.report)
    }
}

/// Parse scientific configuration JSON for `moonwater.seq-trim`.
///
/// Requires explicit `phredOffset` (`33` or `64`). Optional scientific fields
/// (`trimLeft`, `trimRight`, `polyGMinLen`, `polyGMaxMismatches`, `adapter3Prime`,
/// `adapterMinOverlap`, `adapterMaxEdits`, `qualityTrimMode`, `qualityThreshold`,
/// `trim5PrimeQuality`, `minLength`) take their documented contract defaults when
/// omitted. Rejects unknown keys, duplicate keys, wrong JSON types, invalid UTF-8,
/// and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "config is missing required field `phredOffset`".to_string(),
        ));
    }

    let mut phred_offset: Option<u8> = None;
    let mut umi_length: Option<u64> = None;
    let mut umi_skip: Option<u64> = None;
    let mut umi_read_end: Option<UmiReadEnd> = None;
    let mut umi_header_separator: Option<String> = None;
    let mut trim_left: Option<u64> = None;
    let mut trim_right: Option<u64> = None;
    let mut poly_g_min_len: Option<Option<u64>> = None;
    let mut poly_g_max_mismatches: Option<u64> = None;
    let mut adapter_3_prime: Option<Option<String>> = None;
    let mut adapter_min_overlap: Option<u64> = None;
    let mut adapter_max_edits: Option<u64> = None;
    let mut quality_trim_mode: Option<QualityTrimMode> = None;
    let mut quality_threshold: Option<u8> = None;
    let mut trim_5_prime_quality: Option<bool> = None;
    let mut min_length: Option<u64> = None;

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect(':')?;
        p.skip_ws();
        match key.as_str() {
            "phredOffset" => {
                if phred_offset.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `phredOffset`".to_string(),
                    ));
                }
                let val = p.parse_u64()?;
                phred_offset = Some(u8::try_from(val).map_err(|_| {
                    Error::InvalidConfig(format!("phredOffset must be 33 or 64, got {val}"))
                })?);
            }
            "umiLength" => {
                if umi_length.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `umiLength`".to_string(),
                    ));
                }
                umi_length = Some(p.parse_u64()?);
            }
            "umiSkip" => {
                if umi_skip.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `umiSkip`".to_string(),
                    ));
                }
                umi_skip = Some(p.parse_u64()?);
            }
            "umiReadEnd" => {
                if umi_read_end.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `umiReadEnd`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                umi_read_end = Some(match val.as_str() {
                    "5prime" => UmiReadEnd::FivePrime,
                    "3prime" => UmiReadEnd::ThreePrime,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported umiReadEnd `{other}`; expected `5prime` or `3prime`"
                        )));
                    }
                });
            }
            "umiHeaderSeparator" => {
                if umi_header_separator.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `umiHeaderSeparator`".to_string(),
                    ));
                }
                umi_header_separator = Some(p.parse_string()?);
            }
            "trimLeft" => {
                if trim_left.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `trimLeft`".to_string(),
                    ));
                }
                trim_left = Some(p.parse_u64()?);
            }
            "trimRight" => {
                if trim_right.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `trimRight`".to_string(),
                    ));
                }
                trim_right = Some(p.parse_u64()?);
            }
            "polyGMinLen" => {
                if poly_g_min_len.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `polyGMinLen`".to_string(),
                    ));
                }
                if p.try_parse_null() {
                    poly_g_min_len = Some(None);
                } else {
                    poly_g_min_len = Some(Some(p.parse_u64()?));
                }
            }
            "polyGMaxMismatches" => {
                if poly_g_max_mismatches.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `polyGMaxMismatches`".to_string(),
                    ));
                }
                poly_g_max_mismatches = Some(p.parse_u64()?);
            }
            "adapter3Prime" => {
                if adapter_3_prime.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `adapter3Prime`".to_string(),
                    ));
                }
                if p.try_parse_null() {
                    adapter_3_prime = Some(None);
                } else {
                    adapter_3_prime = Some(Some(p.parse_string()?));
                }
            }
            "adapterMinOverlap" => {
                if adapter_min_overlap.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `adapterMinOverlap`".to_string(),
                    ));
                }
                adapter_min_overlap = Some(p.parse_u64()?);
            }
            "adapterMaxEdits" => {
                if adapter_max_edits.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `adapterMaxEdits`".to_string(),
                    ));
                }
                adapter_max_edits = Some(p.parse_u64()?);
            }
            "qualityTrimMode" => {
                if quality_trim_mode.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `qualityTrimMode`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                quality_trim_mode = Some(match val.as_str() {
                    "none" => QualityTrimMode::None,
                    "tail_threshold" => QualityTrimMode::TailThreshold,
                    "mott" => QualityTrimMode::Mott,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported qualityTrimMode `{other}`; expected `none`, `tail_threshold`, or `mott`"
                        )));
                    }
                });
            }
            "qualityThreshold" => {
                if quality_threshold.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `qualityThreshold`".to_string(),
                    ));
                }
                let val = p.parse_u64()?;
                quality_threshold = Some(u8::try_from(val).map_err(|_| {
                    Error::InvalidConfig(format!(
                        "qualityThreshold must be from 0 through {}, got {val}",
                        Config::MAX_QUALITY_THRESHOLD
                    ))
                })?);
            }
            "trim5PrimeQuality" => {
                if trim_5_prime_quality.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `trim5PrimeQuality`".to_string(),
                    ));
                }
                trim_5_prime_quality = Some(p.parse_bool()?);
            }
            "minLength" => {
                if min_length.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `minLength`".to_string(),
                    ));
                }
                min_length = Some(p.parse_u64()?);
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
            "unexpected trailing content after JSON object".to_string(),
        ));
    }

    let phred_offset = phred_offset
        .ok_or_else(|| Error::InvalidConfig("missing required field `phredOffset`".to_string()))?;

    let defaults = Config::default();
    let config = Config {
        phred_offset,
        umi_length: umi_length.unwrap_or(defaults.umi_length),
        umi_skip: umi_skip.unwrap_or(defaults.umi_skip),
        umi_read_end: umi_read_end.unwrap_or(defaults.umi_read_end),
        umi_header_separator: umi_header_separator.unwrap_or(defaults.umi_header_separator),
        trim_left: trim_left.unwrap_or(defaults.trim_left),
        trim_right: trim_right.unwrap_or(defaults.trim_right),
        poly_g_min_len: poly_g_min_len.unwrap_or(defaults.poly_g_min_len),
        poly_g_max_mismatches: poly_g_max_mismatches.unwrap_or(defaults.poly_g_max_mismatches),
        adapter_3_prime: adapter_3_prime.unwrap_or(defaults.adapter_3_prime),
        adapter_min_overlap: adapter_min_overlap.unwrap_or(defaults.adapter_min_overlap),
        adapter_max_edits: adapter_max_edits.unwrap_or(defaults.adapter_max_edits),
        quality_trim_mode: quality_trim_mode.unwrap_or(defaults.quality_trim_mode),
        quality_threshold: quality_threshold.unwrap_or(defaults.quality_threshold),
        trim_5_prime_quality: trim_5_prime_quality.unwrap_or(defaults.trim_5_prime_quality),
        min_length: min_length.unwrap_or(defaults.min_length),
    };
    config.validate()?;
    Ok(config)
}

struct JsonParser<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> JsonParser<'a> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if matches!(c, ' ' | '\t' | '\n' | '\r') {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), Error> {
        match self.peek() {
            Some(c) if c == expected => {
                self.i += c.len_utf8();
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{expected}` in JSON config"
            ))),
        }
    }

    fn try_parse_null(&mut self) -> bool {
        if self.s[self.i..].starts_with("null") {
            let after = self.i + 4;
            if after == self.s.len()
                || matches!(
                    self.s.as_bytes()[after],
                    b' ' | b'\t' | b'\n' | b'\r' | b',' | b'}'
                )
            {
                self.i = after;
                return true;
            }
        }
        false
    }

    fn parse_bool(&mut self) -> Result<bool, Error> {
        if self.s[self.i..].starts_with("true") {
            self.i += 4;
            Ok(true)
        } else if self.s[self.i..].starts_with("false") {
            self.i += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(
                "expected boolean (`true` or `false`) in JSON config".to_string(),
            ))
        }
    }

    fn parse_u64(&mut self) -> Result<u64, Error> {
        let start = self.i;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.i += 1;
            } else {
                break;
            }
        }
        if self.i == start {
            return Err(Error::InvalidConfig(
                "expected non-negative integer in JSON config".to_string(),
            ));
        }
        let raw = &self.s[start..self.i];
        if raw.len() > 1 && raw.starts_with('0') {
            return Err(Error::InvalidConfig(
                "leading zeros are not valid in JSON integers".to_string(),
            ));
        }
        // Reject decimal/scientific floats immediately so they don't produce confusing delimiter errors.
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err(Error::InvalidConfig(
                "expected integer (not floating-point number) in JSON config".to_string(),
            ));
        }
        raw.parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("integer `{raw}` out of u64 range")))
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect('"')?;
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.i += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(esc) = self.peek() else {
                        return Err(Error::InvalidConfig("unterminated escape in JSON".into()));
                    };
                    self.i += esc.len_utf8();
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported JSON string escape".into(),
                            ));
                        }
                    }
                }
                c if (c as u32) < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".into(),
                    ));
                }
                c => out.push(c),
            }
        }
        Err(Error::InvalidConfig(
            "unterminated JSON string in config".to_string(),
        ))
    }
}
