//! Moonwater Microtool: `moonwater.bed-nuc`
//! Version: `1.0.0`
//! Contract: `specs/tools/bed-nuc-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio`, `moonwater-seqio` (internal, 0 external dependencies)
//! Data-flow: `full-reference-or-sort`; inputs `reference` (materialize-index), `intervals` (stream-probe); emission `on-port-eof` (pipelineBreaker: `true`,
//! volume: `expanding`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bed_nuc::{profile_intervals, Config, GcDenominator, Limits};
//!
//! let reference: &[u8] = b">chr1\nACGTacgtNNNN\n";
//! let intervals: &[u8] = b"chr1\t0\t8\treg1\nchr1\t8\t12\tall_n\n";
//! let mut out = Vec::new();
//! let config = Config {
//!     gc_denominator: GcDenominator::Acgt,
//!     ..Config::default()
//! };
//! let report = profile_intervals(intervals, reference, &mut out, &config, &Limits::default())?;
//! assert_eq!(
//!     out,
//!     b"chr1\t0\t8\treg1\t0.500000\t0.500000\t2\t2\t2\t2\t0\t0\t4\t8\n\
//!       chr1\t8\t12\tall_n\t.\t.\t0\t0\t0\t0\t4\t0\t0\t4\n"
//! );
//! assert_eq!(report.reference_contigs, 1);
//! assert_eq!(report.intervals_read, 2);
//! assert_eq!(report.emitted_records, 2);
//! assert_eq!(report.total_bases, 12);
//! # Ok::<(), moonwater_bed_nuc::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io::{self, BufRead, Read, Seek, Write};

use moonwater_bedio::{
    normalize_chrom, BedReader, BedRecord, Error as BedIoError, ErrorKind as BedIoErrorKind,
    Limits as BedIoLimits,
};
use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FaiError, FaiIndex, FastaReader, FastaRecord,
    ReaderLimits as SeqReaderLimits,
};

/// Denominator mode for `atFraction` and `gcFraction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GcDenominator {
    /// Divide by total interval length `seqLen = end - start` (matches `bedtools nuc`).
    #[default]
    Total,
    /// Divide by unambiguous DNA bases `aCount + cCount + gCount + tCount`,
    /// emitting `"."` when that denominator is `0`.
    Acgt,
}

impl GcDenominator {
    pub const fn as_str(self) -> &'static str {
        match self {
            GcDenominator::Total => "total",
            GcDenominator::Acgt => "acgt",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "total" => Ok(GcDenominator::Total),
            "acgt" => Ok(GcDenominator::Acgt),
            other => Err(Error::InvalidConfig(format!(
                "invalid gcDenominator `{other}` (expected `total` or `acgt`)"
            ))),
        }
    }
}

/// Explicit guardrail policy for silent chromosome-naming mismatches between
/// `intervals` and `reference` (e.g. `chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Fail closed with [`Error::ChromNamingMismatch`] and 0 output bytes when
    /// `intervals` is non-empty, `reference` has `>= 1` contigs, 0 interval
    /// chromosomes match `reference` exactly, and at least one pair matches
    /// after canonical contig normalization.
    #[default]
    Reject,
    /// Bypass the naming-convention guardrail; missing contigs still fail
    /// closed with [`Error::UnknownChrom`].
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

/// Scientific configuration for `moonwater.bed-nuc` (`schema.moonwater.bed-nuc.v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    /// Denominator used for `atFraction` and `gcFraction`.
    pub gc_denominator: GcDenominator,
    /// Guardrail policy for silent chromosome-naming mismatches.
    pub chrom_mismatch_policy: ChromMismatchPolicy,
}

impl Config {
    pub const fn new(
        gc_denominator: GcDenominator,
        chrom_mismatch_policy: ChromMismatchPolicy,
    ) -> Self {
        Self {
            gc_denominator,
            chrom_mismatch_policy,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Bound memory and stream sizes
/// without altering scientific outputs of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single BED input line.
    pub max_line_bytes: usize,
    /// Maximum bytes allowed for a single FASTA contig record (header + sequence).
    pub max_record_bytes: usize,
    /// Maximum records permitted independently per stream (`reference` contigs and `intervals` rows).
    pub max_records: usize,
    /// Maximum input bytes permitted per port and combined across `reference` + `intervals`.
    pub max_input_bytes: usize,
    /// Maximum output bytes buffered/emitted on port `nuc`.
    pub max_output_bytes: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = BedIoLimits::DEFAULT_MAX_LINE_BYTES;
    pub const DEFAULT_MAX_RECORD_BYTES: usize = SeqReaderLimits::DEFAULT_MAX_RECORD_BYTES;
    pub const DEFAULT_MAX_RECORDS: usize = BedIoLimits::DEFAULT_MAX_RECORDS;

    #[cfg(target_pointer_width = "64")]
    pub const DEFAULT_MAX_INPUT_BYTES: usize = 4 * 1024 * 1024 * 1024;
    #[cfg(not(target_pointer_width = "64"))]
    pub const DEFAULT_MAX_INPUT_BYTES: usize = 1024 * 1024 * 1024;

    pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024 * 1024;

    pub const fn new(
        max_line_bytes: usize,
        max_record_bytes: usize,
        max_records: usize,
        max_input_bytes: usize,
        max_output_bytes: usize,
    ) -> Self {
        Self {
            max_line_bytes,
            max_record_bytes,
            max_records,
            max_input_bytes,
            max_output_bytes,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(
            Self::DEFAULT_MAX_LINE_BYTES,
            Self::DEFAULT_MAX_RECORD_BYTES,
            Self::DEFAULT_MAX_RECORDS,
            Self::DEFAULT_MAX_INPUT_BYTES,
            Self::DEFAULT_MAX_OUTPUT_BYTES,
        )
    }
}

/// Exact accounting summary returned alongside the profiled BED3+ TSV stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NucReport {
    pub reference_contigs: u64,
    pub intervals_read: u64,
    pub emitted_records: u64,
    pub total_bases: u64,
}

/// Structured error returned by `moonwater.bed-nuc`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTA input, compressed input, limit exceeded in `seqio`, or I/O error on `reference`.
    SeqIo(SeqIoError),
    /// Malformed BED3+ input, compressed input, limit exceeded in `bedio`, or I/O error on `intervals`.
    BedIo(BedIoError),
    /// Reference FASTA contains 0 contigs while `intervals` contains `>= 1` records.
    EmptyReference,
    /// Reference FASTA contig name is empty or contains non-printable ASCII bytes.
    InvalidRefChrom { record: u64 },
    /// Reference FASTA defines the same contig name more than once.
    DuplicateChrom { chrom: String, record: u64 },
    /// Reference FASTA contig count exceeded `Limits::max_records`.
    TooManyReferenceContigs { limit: usize },
    /// Per-port or combined input bytes exceeded `Limits::max_input_bytes`.
    InputTooLarge { port: &'static str, limit: usize },
    /// Output TSV bytes exceeded `Limits::max_output_bytes`.
    OutputTooLarge { limit: usize },
    /// `intervals` and `reference` share 0 exact chromosomes while at least one pair
    /// matches after canonical contig normalization under [`ChromMismatchPolicy::Reject`].
    ChromNamingMismatch {
        intervals_chrom: String,
        reference_chrom: String,
    },
    /// An interval references a chromosome absent from `reference`.
    UnknownChrom {
        chrom: String,
        line: u64,
        record: u64,
    },
    /// An interval's `end` coordinate exceeds the contig length in `reference`.
    OutOfBounds {
        chrom: String,
        start: u64,
        end: u64,
        chrom_size: u64,
        line: u64,
        record: u64,
    },
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// Malformed `.fai` index or mismatched FASTA slice during indexed reference access.
    Fai(FaiError),
    /// Underlying output writer I/O error.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::TooManyReferenceContigs { .. }
            | Error::InputTooLarge { .. }
            | Error::OutputTooLarge { .. } => true,
            Error::SeqIo(err) => matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. }),
            Error::BedIo(err) => err.is_limit(),
            Error::Fai(err) => err.is_limit(),
            Error::EmptyReference
            | Error::InvalidRefChrom { .. }
            | Error::DuplicateChrom { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::UnknownChrom { .. }
            | Error::OutOfBounds { .. }
            | Error::InvalidConfig(_)
            | Error::Io(_) => false,
        }
    }

    /// Returns `true` when the failure was caused by an underlying stream I/O error.
    pub fn is_io(&self) -> bool {
        match self {
            Error::Io(_) => true,
            Error::SeqIo(err) => err.kind() == SeqIoErrorKind::Io,
            Error::BedIo(err) => err.kind() == BedIoErrorKind::Io,
            Error::Fai(err) => err.is_io(),
            _ => false,
        }
    }

    /// Canonical machine-readable error kind for ADR-0010 / `moonwater-abi-v2`.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::EmptyReference => "empty_reference",
            Error::InvalidRefChrom { .. } => "invalid_chrom",
            Error::DuplicateChrom { .. } => "duplicate_chrom",
            Error::TooManyReferenceContigs { .. } => "too_many_records",
            Error::InputTooLarge { .. } => "input_too_large",
            Error::OutputTooLarge { .. } => "output_too_large",
            Error::ChromNamingMismatch { .. } => "chrom_naming_mismatch",
            Error::UnknownChrom { .. } => "unknown_chrom",
            Error::OutOfBounds { .. } => "out_of_bounds",
            Error::Fai(err) => {
                if err.is_io() {
                    "io_error"
                } else if err.is_limit() {
                    "limit_exceeded"
                } else {
                    "invalid_fai"
                }
            }
            Error::Io(_) => "io_error",
            Error::SeqIo(err) => match err.kind() {
                SeqIoErrorKind::CompressedInput => "compressed_input",
                SeqIoErrorKind::MissingHeader => "missing_header",
                SeqIoErrorKind::CommentLine => "comment_line",
                SeqIoErrorKind::InvalidSequenceByte { .. } => "invalid_sequence_byte",
                SeqIoErrorKind::InvalidQualityByte { .. } => "invalid_quality_byte",
                SeqIoErrorKind::InvalidHeader => "invalid_header",
                SeqIoErrorKind::TruncatedRecord => "truncated_record",
                SeqIoErrorKind::MissingSeparator => "missing_separator",
                SeqIoErrorKind::SeparatorMismatch => "separator_mismatch",
                SeqIoErrorKind::LengthMismatch { .. } => "length_mismatch",
                SeqIoErrorKind::RecordTooLarge { .. } => "record_too_large",
                SeqIoErrorKind::AfterError => "after_error",
                SeqIoErrorKind::Io => "io_error",
                _ => "input_error",
            },
            Error::BedIo(err) => match err.kind() {
                BedIoErrorKind::CompressedInput => "compressed_input",
                BedIoErrorKind::TooFewFields { .. } => "too_few_fields",
                BedIoErrorKind::InvalidChrom => "invalid_chrom",
                BedIoErrorKind::InvalidStart => "invalid_start",
                BedIoErrorKind::InvalidEnd => "invalid_end",
                BedIoErrorKind::EmptyOrInvertedInterval { .. } => "empty_or_inverted_interval",
                BedIoErrorKind::LineTooLong { .. } => "line_too_long",
                BedIoErrorKind::TooManyRecords { .. } => "too_many_records",
                BedIoErrorKind::AfterError => "after_error",
                BedIoErrorKind::InvalidWrite => "invalid_write",
                BedIoErrorKind::Io => "io_error",
                _ => "input_error",
            },
        }
    }

    /// Input port associated with the error, when applicable.
    pub fn port(&self) -> Option<&'static str> {
        match self {
            Error::SeqIo(_)
            | Error::Fai(_)
            | Error::EmptyReference
            | Error::InvalidRefChrom { .. }
            | Error::DuplicateChrom { .. }
            | Error::TooManyReferenceContigs { .. } => Some("reference"),
            Error::BedIo(_) | Error::UnknownChrom { .. } | Error::OutOfBounds { .. } => {
                Some("intervals")
            }
            Error::InputTooLarge { port, .. } => Some(port),
            Error::OutputTooLarge { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::InvalidConfig(_)
            | Error::Io(_) => None,
        }
    }

    /// 1-based line number associated with the error, when applicable.
    pub fn line(&self) -> Option<u64> {
        match self {
            Error::SeqIo(err) => err.line(),
            Error::BedIo(err) => err.line(),
            Error::UnknownChrom { line, .. } | Error::OutOfBounds { line, .. } => Some(*line),
            _ => None,
        }
    }

    /// 0-based record index associated with the error, when applicable.
    pub fn record(&self) -> Option<u64> {
        match self {
            Error::SeqIo(err) => err.record_index(),
            Error::BedIo(err) => err.record_index(),
            Error::InvalidRefChrom { record }
            | Error::DuplicateChrom { record, .. }
            | Error::UnknownChrom { record, .. }
            | Error::OutOfBounds { record, .. } => Some(*record),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "port `reference`: {err}"),
            Error::BedIo(err) => write!(f, "port `intervals`: {err}"),
            Error::EmptyReference => {
                write!(f, "port `reference`: FASTA reference contains no contigs")
            }
            Error::InvalidRefChrom { record } => write!(
                f,
                "port `reference`: FASTA contig name must be non-empty printable ASCII (record {record})"
            ),
            Error::DuplicateChrom { chrom, record } => write!(
                f,
                "port `reference`: duplicate contig `{chrom}` in FASTA reference (record {record})"
            ),
            Error::TooManyReferenceContigs { limit } => write!(
                f,
                "port `reference`: reference exceeds the {limit}-record limit"
            ),
            Error::InputTooLarge { port, limit } => write!(
                f,
                "port `{port}`: input exceeds the {limit}-byte max_input_bytes limit"
            ),
            Error::OutputTooLarge { limit } => write!(
                f,
                "output exceeds the {limit}-byte max_output_bytes limit"
            ),
            Error::ChromNamingMismatch {
                intervals_chrom,
                reference_chrom,
            } => write!(
                f,
                "chromosome naming mismatch: intervals and reference share 0 exact chromosomes, \
                 but intervals `{intervals_chrom}` and reference `{reference_chrom}` match after canonical normalization \
                 (harmonize contig names or set chromMismatchPolicy to `ignore`)"
            ),
            Error::UnknownChrom {
                chrom,
                line,
                record,
            } => write!(
                f,
                "port `intervals`: chromosome `{chrom}` not found in reference FASTA (line {line}) (record {record})"
            ),
            Error::OutOfBounds {
                chrom,
                start,
                end,
                chrom_size,
                line,
                record,
            } => write!(
                f,
                "port `intervals`: interval `{chrom}:{start}-{end}` exceeds reference contig length {chrom_size} (line {line}) (record {record})"
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Fai(err) => write!(f, "port `reference`: {err}"),
            Error::Io(err) => write!(f, "output I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::BedIo(err) => Some(err),
            Error::Fai(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::EmptyReference
            | Error::InvalidRefChrom { .. }
            | Error::DuplicateChrom { .. }
            | Error::TooManyReferenceContigs { .. }
            | Error::InputTooLarge { .. }
            | Error::OutputTooLarge { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::UnknownChrom { .. }
            | Error::OutOfBounds { .. }
            | Error::InvalidConfig(_) => None,
        }
    }
}

/// Bounded `BufRead` adapter enforcing an exact byte ceiling without losing
/// streaming compatibility with `FastaReader` or `BedReader`.
struct BoundedBufReader<R> {
    inner: R,
    bytes_read: usize,
    limit: usize,
    exceeded: bool,
}

impl<R> BoundedBufReader<R> {
    fn new(inner: R, limit: usize) -> Self {
        Self {
            inner,
            bytes_read: 0,
            limit,
            exceeded: false,
        }
    }
}

impl<R: BufRead> Read for BoundedBufReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let buf = self.fill_buf()?;
        let n = buf.len().min(out.len());
        out[..n].copy_from_slice(&buf[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for BoundedBufReader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let buf = self.inner.fill_buf()?;
        if buf.is_empty() {
            return Ok(buf);
        }
        let remaining = self.limit.saturating_sub(self.bytes_read);
        if remaining == 0 {
            self.exceeded = true;
            return Err(io::Error::other("input byte limit exceeded"));
        }
        let take = buf.len().min(remaining);
        Ok(&buf[..take])
    }

    fn consume(&mut self, amt: usize) {
        self.inner.consume(amt);
        self.bytes_read = self.bytes_read.saturating_add(amt);
    }
}

/// Exact nucleotide counts over one FASTA interval slice `[start, end)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct NucCounts {
    a: u64,
    c: u64,
    g: u64,
    t: u64,
    n: u64,
    other: u64,
    masked: u64,
}

#[inline]
fn count_slice(slice: &[u8]) -> NucCounts {
    let mut counts = NucCounts::default();
    for &b in slice {
        match b {
            b'A' => counts.a += 1,
            b'a' => {
                counts.a += 1;
                counts.masked += 1;
            }
            b'C' => counts.c += 1,
            b'c' => {
                counts.c += 1;
                counts.masked += 1;
            }
            b'G' => counts.g += 1,
            b'g' => {
                counts.g += 1;
                counts.masked += 1;
            }
            b'T' => counts.t += 1,
            b't' => {
                counts.t += 1;
                counts.masked += 1;
            }
            b'N' => counts.n += 1,
            b'n' => {
                counts.n += 1;
                counts.masked += 1;
            }
            // Any remaining lowercase ASCII letter (b'a'..=b'z' minus a/c/g/t/n)
            // is both soft-masked and an `other` base (including lowercase `u`).
            b'b'..=b'z' => {
                counts.other += 1;
                counts.masked += 1;
            }
            _ => counts.other += 1,
        }
    }
    counts
}

/// Format exact rational `numer / denom` (`0 <= numer <= denom`) to 6 decimal
/// places using exact `u128` `round-half-to-even` arithmetic (zero IEEE 754
/// floating-point instructions), or `"."` when `denom == 0`.
pub fn format_fraction_fixed6(numer: u64, denom: u64, out: &mut String) {
    if denom == 0 {
        out.push('.');
        return;
    }
    const SCALE: u128 = 1_000_000;
    let scaled = u128::from(numer) * SCALE;
    let den = u128::from(denom);
    let mut q = scaled / den;
    let r = scaled % den;
    let twice_r = r * 2;
    if twice_r > den || (twice_r == den && (q & 1) == 1) {
        q += 1;
    }
    let whole = q / SCALE;
    let frac = q % SCALE;
    let _ = write!(out, "{whole}.{frac:06}");
}

fn update_min_mismatch(
    best: &mut Option<(String, String)>,
    intervals_chrom: &str,
    reference_chrom: &str,
) {
    match best {
        Some((best_iv, best_ref)) => {
            if (intervals_chrom.as_bytes(), reference_chrom.as_bytes())
                < (best_iv.as_bytes(), best_ref.as_bytes())
            {
                best_iv.clear();
                best_iv.push_str(intervals_chrom);
                best_ref.clear();
                best_ref.push_str(reference_chrom);
            }
        }
        None => {
            *best = Some((intervals_chrom.to_string(), reference_chrom.to_string()));
        }
    }
}

/// Profile exact nucleotide composition of plain-text BED3+ intervals
/// (`intervals_reader`) against an explicit plain-text FASTA reference
/// (`reference_reader`).
///
/// Emits headerless BED3+ TSV preserving every input BED column verbatim and
/// appending 10 tab-separated columns:
/// `atFraction`, `gcFraction`, `aCount`, `cCount`, `gCount`, `tCount`,
/// `nCount`, `otherCount`, `maskedCount`, `seqLen`.
///
/// On any input, config, or execution limit error, **0 bytes** are written to
/// `writer`.
///
/// Time: `O(B_ref + B_iv + B_bases)`.
/// Space: `O(B_ref + B_out + L_max)` bounded by `limits`.
pub fn profile_intervals<RI: BufRead, RF: BufRead, W: Write>(
    intervals_reader: RI,
    reference_reader: RF,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<NucReport, Error> {
    // 1. Parse and index the entire FASTA reference preserving ASCII case for `maskedCount`.
    let seq_limits = SeqReaderLimits::new(limits.max_record_bytes);
    let mut bounded_ref = BoundedBufReader::new(reference_reader, limits.max_input_bytes);
    let mut reference: HashMap<String, Vec<u8>> = HashMap::new();

    {
        let mut fasta_reader = FastaReader::with_limits(&mut bounded_ref, seq_limits);
        let mut fasta_rec = FastaRecord::default();

        loop {
            match fasta_reader.read_record(&mut fasta_rec) {
                Ok(true) => {}
                Ok(false) => break,
                Err(err) => {
                    drop(fasta_reader);
                    if bounded_ref.exceeded {
                        return Err(Error::InputTooLarge {
                            port: "reference",
                            limit: limits.max_input_bytes,
                        });
                    }
                    return Err(Error::SeqIo(err));
                }
            }

            let rec_idx = fasta_reader.records_read() - 1;
            if rec_idx >= limits.max_records as u64 {
                return Err(Error::TooManyReferenceContigs {
                    limit: limits.max_records,
                });
            }

            // First ASCII-whitespace-delimited token of the FASTA header.
            let id_bytes = fasta_rec
                .header
                .split(u8::is_ascii_whitespace)
                .next()
                .unwrap_or(&[]);
            if id_bytes.is_empty() || !id_bytes.iter().all(|&b| (0x21..=0x7E).contains(&b)) {
                return Err(Error::InvalidRefChrom { record: rec_idx });
            }
            let chrom = std::str::from_utf8(id_bytes)
                .expect("validated printable ASCII contig name is valid UTF-8")
                .to_string();

            if reference.contains_key(&chrom) {
                return Err(Error::DuplicateChrom {
                    chrom,
                    record: rec_idx,
                });
            }

            let seq = std::mem::take(&mut fasta_rec.seq);
            reference.insert(chrom, seq);
        }
    }

    let reference_contigs = reference.len() as u64;
    let remaining_input_budget = limits
        .max_input_bytes
        .saturating_sub(bounded_ref.bytes_read);

    // Build deterministic canonical contig index for silent-mismatch guardrail.
    let check_mismatch =
        config.chrom_mismatch_policy == ChromMismatchPolicy::Reject && !reference.is_empty();
    let ref_norm_to_min_chrom: Option<HashMap<String, String>> = if check_mismatch {
        let mut map: HashMap<String, String> = HashMap::with_capacity(reference.len());
        for chrom in reference.keys() {
            let norm = normalize_chrom(chrom);
            match map.get_mut(&norm) {
                Some(existing) => {
                    if chrom.as_bytes() < existing.as_bytes() {
                        existing.clear();
                        existing.push_str(chrom);
                    }
                }
                None => {
                    map.insert(norm, chrom.clone());
                }
            }
        }
        Some(map)
    } else {
        None
    };

    // 2. Parse, validate, and format all BED3+ intervals into `output_buf`
    //    (bounded by `limits.max_output_bytes`) so any error leaves 0 bytes written.
    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut bounded_iv = BoundedBufReader::new(intervals_reader, remaining_input_budget);
    let mut output_buf: Vec<u8> = Vec::new();
    let mut suffix_buf = String::with_capacity(96);
    let mut emitted_records: u64 = 0;
    let mut total_bases: u64 = 0;

    let intervals_read: u64 = {
        let mut bed_reader = BedReader::with_limits(&mut bounded_iv, bed_limits);
        let mut record = BedRecord::default();
        let mut matched_exact = false;
        let mut first_unknown: Option<(String, u64, u64)> = None;
        let mut min_mismatch: Option<(String, String)> = None;

        loop {
            match bed_reader.read_record(&mut record) {
                Ok(true) => {}
                Ok(false) => break,
                Err(err) => {
                    drop(bed_reader);
                    if bounded_iv.exceeded {
                        return Err(Error::InputTooLarge {
                            port: "intervals",
                            limit: limits.max_input_bytes,
                        });
                    }
                    return Err(Error::BedIo(err));
                }
            }

            let line = bed_reader.lines_read();
            let rec_idx = bed_reader.records_read() - 1;

            // Empty FASTA is allowed ONLY if `intervals` is empty.
            if reference.is_empty() {
                return Err(Error::EmptyReference);
            }

            let Some(chrom_seq) = reference.get(record.chrom.as_str()) else {
                if !check_mismatch || matched_exact {
                    return Err(Error::UnknownChrom {
                        chrom: record.chrom.clone(),
                        line,
                        record: rec_idx,
                    });
                }
                if first_unknown.is_none() {
                    first_unknown = Some((record.chrom.clone(), line, rec_idx));
                }
                if let Some(ref norm_map) = ref_norm_to_min_chrom {
                    let norm = normalize_chrom(&record.chrom);
                    if let Some(ref_chrom) = norm_map.get(&norm) {
                        update_min_mismatch(&mut min_mismatch, &record.chrom, ref_chrom);
                    }
                }
                continue;
            };

            // If we previously saw an unknown chromosome while scanning for a
            // global naming mismatch, seeing an exact match here proves exact
            // match count > 0, so the earlier missing contig is a true UnknownChrom.
            if let Some((chrom, unk_line, unk_rec)) = first_unknown {
                return Err(Error::UnknownChrom {
                    chrom,
                    line: unk_line,
                    record: unk_rec,
                });
            }
            matched_exact = true;

            let chrom_size = chrom_seq.len() as u64;
            if record.end > chrom_size {
                return Err(Error::OutOfBounds {
                    chrom: record.chrom.clone(),
                    start: record.start,
                    end: record.end,
                    chrom_size,
                    line,
                    record: rec_idx,
                });
            }

            let start_idx = record.start as usize;
            let end_idx = record.end as usize;
            let seq_len = record.end - record.start;
            let counts = count_slice(&chrom_seq[start_idx..end_idx]);
            debug_assert_eq!(
                counts.a + counts.c + counts.g + counts.t + counts.n + counts.other,
                seq_len
            );

            let at_count = counts.a + counts.t;
            let gc_count = counts.g + counts.c;
            let denom = match config.gc_denominator {
                GcDenominator::Total => seq_len,
                GcDenominator::Acgt => at_count + gc_count,
            };

            suffix_buf.clear();
            suffix_buf.push('\t');
            format_fraction_fixed6(at_count, denom, &mut suffix_buf);
            suffix_buf.push('\t');
            format_fraction_fixed6(gc_count, denom, &mut suffix_buf);
            let _ = writeln!(
                suffix_buf,
                "\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                counts.a,
                counts.c,
                counts.g,
                counts.t,
                counts.n,
                counts.other,
                counts.masked,
                seq_len
            );

            let raw_line = bed_reader.current_line();
            let row_bytes =
                raw_line
                    .len()
                    .checked_add(suffix_buf.len())
                    .ok_or(Error::OutputTooLarge {
                        limit: limits.max_output_bytes,
                    })?;
            let new_total =
                output_buf
                    .len()
                    .checked_add(row_bytes)
                    .ok_or(Error::OutputTooLarge {
                        limit: limits.max_output_bytes,
                    })?;
            if new_total > limits.max_output_bytes {
                return Err(Error::OutputTooLarge {
                    limit: limits.max_output_bytes,
                });
            }

            output_buf.extend_from_slice(raw_line);
            output_buf.extend_from_slice(suffix_buf.as_bytes());
            emitted_records += 1;
            total_bases = total_bases.saturating_add(seq_len);
        }

        // Finalize pending mismatch / unknown_chrom error before emitting anything.
        if let Some((chrom, unk_line, unk_rec)) = first_unknown {
            if let Some((intervals_chrom, reference_chrom)) = min_mismatch {
                return Err(Error::ChromNamingMismatch {
                    intervals_chrom,
                    reference_chrom,
                });
            }
            return Err(Error::UnknownChrom {
                chrom,
                line: unk_line,
                record: unk_rec,
            });
        }

        bed_reader.records_read()
    };

    if !output_buf.is_empty() {
        writer.write_all(&output_buf).map_err(Error::Io)?;
    }
    writer.flush().map_err(Error::Io)?;

    Ok(NucReport {
        reference_contigs,
        intervals_read,
        emitted_records,
        total_bases,
    })
}

fn map_fai_err(err: FaiError) -> Error {
    match err {
        FaiError::TooManyContigs { limit } => Error::TooManyReferenceContigs { limit },
        FaiError::DuplicateContig { name, line } => Error::DuplicateChrom {
            chrom: name,
            record: line.saturating_sub(1),
        },
        other => Error::Fai(other),
    }
}

/// Profile exact nucleotide composition of plain-text BED3+ intervals
/// (`intervals_reader`) against a seekable plain-text FASTA reference
/// (`reference_fasta`) indexed by a SAMtools `.fai` index (`fai_reader`).
///
/// Produces **100% bit-for-bit identical** BED3+ TSV bytes and [`NucReport`]
/// counts as [`profile_intervals`], while streaming each interval from disk in
/// bounded 256 KiB slices (`O(1)` reference RAM; ADR-0017 Pillar 5, GRCh38-safe).
pub fn profile_intervals_indexed<RI: BufRead, RF: Read + Seek, FI: BufRead, W: Write>(
    intervals_reader: RI,
    mut reference_fasta: RF,
    fai_reader: FI,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<NucReport, Error> {
    const CHUNK_BASES: u64 = 262_144;

    let fai =
        match FaiIndex::parse_with_limits(fai_reader, limits.max_records, limits.max_line_bytes) {
            Ok(index) => Some(index),
            Err(FaiError::EmptyIndex) => None,
            Err(err) => return Err(map_fai_err(err)),
        };
    let reference_contigs = fai.as_ref().map_or(0, |idx| idx.len() as u64);

    let check_mismatch =
        config.chrom_mismatch_policy == ChromMismatchPolicy::Reject && fai.is_some();
    let ref_norm_to_min_chrom: Option<HashMap<String, String>> = if check_mismatch {
        let index = fai.as_ref().expect("checked is_some");
        let mut map: HashMap<String, String> = HashMap::with_capacity(index.len());
        for entry in index.entries() {
            let norm = normalize_chrom(&entry.name);
            match map.get_mut(&norm) {
                Some(existing) => {
                    if entry.name.as_bytes() < existing.as_bytes() {
                        existing.clear();
                        existing.push_str(&entry.name);
                    }
                }
                None => {
                    map.insert(norm, entry.name.clone());
                }
            }
        }
        Some(map)
    } else {
        None
    };

    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut bounded_iv = BoundedBufReader::new(intervals_reader, limits.max_input_bytes);
    let mut output_buf: Vec<u8> = Vec::new();
    let mut suffix_buf = String::with_capacity(96);
    let mut slice_buf: Vec<u8> = Vec::new();
    let mut emitted_records: u64 = 0;
    let mut total_bases: u64 = 0;

    let intervals_read: u64 = {
        let mut bed_reader = BedReader::with_limits(&mut bounded_iv, bed_limits);
        let mut record = BedRecord::default();
        let mut matched_exact = false;
        let mut first_unknown: Option<(String, u64, u64)> = None;
        let mut min_mismatch: Option<(String, String)> = None;

        loop {
            match bed_reader.read_record(&mut record) {
                Ok(true) => {}
                Ok(false) => break,
                Err(err) => {
                    drop(bed_reader);
                    if bounded_iv.exceeded {
                        return Err(Error::InputTooLarge {
                            port: "intervals",
                            limit: limits.max_input_bytes,
                        });
                    }
                    return Err(Error::BedIo(err));
                }
            }

            let line = bed_reader.lines_read();
            let rec_idx = bed_reader.records_read() - 1;

            let Some(ref index) = fai else {
                return Err(Error::EmptyReference);
            };

            let Some(entry) = index.get(record.chrom.as_str()) else {
                if !check_mismatch || matched_exact {
                    return Err(Error::UnknownChrom {
                        chrom: record.chrom.clone(),
                        line,
                        record: rec_idx,
                    });
                }
                if first_unknown.is_none() {
                    first_unknown = Some((record.chrom.clone(), line, rec_idx));
                }
                if let Some(ref norm_map) = ref_norm_to_min_chrom {
                    let norm = normalize_chrom(&record.chrom);
                    if let Some(ref_chrom) = norm_map.get(&norm) {
                        update_min_mismatch(&mut min_mismatch, &record.chrom, ref_chrom);
                    }
                }
                continue;
            };

            if let Some((chrom, unk_line, unk_rec)) = first_unknown {
                return Err(Error::UnknownChrom {
                    chrom,
                    line: unk_line,
                    record: unk_rec,
                });
            }
            matched_exact = true;

            let chrom_size = entry.length;
            if record.end > chrom_size {
                return Err(Error::OutOfBounds {
                    chrom: record.chrom.clone(),
                    start: record.start,
                    end: record.end,
                    chrom_size,
                    line,
                    record: rec_idx,
                });
            }

            let seq_len = record.end - record.start;
            let mut counts = NucCounts::default();
            let mut pos = record.start;
            while pos < record.end {
                let chunk_end = pos.saturating_add(CHUNK_BASES).min(record.end);
                slice_buf.clear();
                index
                    .extract_slice(
                        &mut reference_fasta,
                        &entry.name,
                        pos,
                        chunk_end,
                        &mut slice_buf,
                    )
                    .map_err(map_fai_err)?;
                let c = count_slice(&slice_buf);
                counts.a += c.a;
                counts.c += c.c;
                counts.g += c.g;
                counts.t += c.t;
                counts.n += c.n;
                counts.other += c.other;
                counts.masked += c.masked;
                pos = chunk_end;
            }
            debug_assert_eq!(
                counts.a + counts.c + counts.g + counts.t + counts.n + counts.other,
                seq_len
            );

            let at_count = counts.a + counts.t;
            let gc_count = counts.g + counts.c;
            let denom = match config.gc_denominator {
                GcDenominator::Total => seq_len,
                GcDenominator::Acgt => at_count + gc_count,
            };

            suffix_buf.clear();
            suffix_buf.push('\t');
            format_fraction_fixed6(at_count, denom, &mut suffix_buf);
            suffix_buf.push('\t');
            format_fraction_fixed6(gc_count, denom, &mut suffix_buf);
            let _ = writeln!(
                suffix_buf,
                "\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                counts.a,
                counts.c,
                counts.g,
                counts.t,
                counts.n,
                counts.other,
                counts.masked,
                seq_len
            );

            let raw_line = bed_reader.current_line();
            let row_bytes =
                raw_line
                    .len()
                    .checked_add(suffix_buf.len())
                    .ok_or(Error::OutputTooLarge {
                        limit: limits.max_output_bytes,
                    })?;
            let new_total =
                output_buf
                    .len()
                    .checked_add(row_bytes)
                    .ok_or(Error::OutputTooLarge {
                        limit: limits.max_output_bytes,
                    })?;
            if new_total > limits.max_output_bytes {
                return Err(Error::OutputTooLarge {
                    limit: limits.max_output_bytes,
                });
            }

            output_buf.extend_from_slice(raw_line);
            output_buf.extend_from_slice(suffix_buf.as_bytes());
            emitted_records += 1;
            total_bases = total_bases.saturating_add(seq_len);
        }

        if let Some((chrom, unk_line, unk_rec)) = first_unknown {
            if let Some((intervals_chrom, reference_chrom)) = min_mismatch {
                return Err(Error::ChromNamingMismatch {
                    intervals_chrom,
                    reference_chrom,
                });
            }
            return Err(Error::UnknownChrom {
                chrom,
                line: unk_line,
                record: unk_rec,
            });
        }

        bed_reader.records_read()
    };

    if !output_buf.is_empty() {
        writer.write_all(&output_buf).map_err(Error::Io)?;
    }
    writer.flush().map_err(Error::Io)?;

    Ok(NucReport {
        reference_contigs,
        intervals_read,
        emitted_records,
        total_bases,
    })
}

/// Parse scientific configuration JSON for `moonwater.bed-nuc` v0.1.0
/// (`schema.moonwater.bed-nuc.v1`).
///
/// Accepts a JSON object with optional:
/// - `"gcDenominator"`: `"total"` | `"acgt"` (default `"total"`)
/// - `"chromMismatchPolicy"`: `"reject"` | `"ignore"` (default `"reject"`)
///
/// Rejects unknown keys, duplicate keys, wrong JSON types, invalid enum values,
/// non-object JSON, invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut gc_denominator: Option<GcDenominator> = None;
    let mut chrom_mismatch_policy: Option<ChromMismatchPolicy> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "gcDenominator" => {
                    if gc_denominator.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `gcDenominator`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    gc_denominator = Some(GcDenominator::parse(&raw)?);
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

    Ok(Config::new(
        gc_denominator.unwrap_or_default(),
        chrom_mismatch_policy.unwrap_or_default(),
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
                "expected `{}` at byte {}",
                expected as char, self.pos
            ))),
        }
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
                        Error::InvalidConfig("unterminated escape in config string".to_string())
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
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported escape sequence in config string".to_string(),
                            ));
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in config string".to_string(),
                    ));
                }
                other => {
                    if other < 0x80 {
                        out.push(other as char);
                    } else {
                        let start = self.pos - 1;
                        let tail = std::str::from_utf8(&self.bytes[start..])
                            .map_err(|_| Error::InvalidConfig("invalid UTF-8".to_string()))?;
                        let ch = tail.chars().next().expect("non-empty UTF-8");
                        self.pos = start + ch.len_utf8();
                        out.push(ch);
                    }
                }
            }
        }
        Err(Error::InvalidConfig(
            "unterminated string in config".to_string(),
        ))
    }
}
