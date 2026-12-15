//! Moonwater Microtool: `moonwater.fastq-pair-check`
//! Version: `1.0.0`
//! Contract: `specs/tools/fastq-pair-check-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-seqio` (internal, 0 external dependencies)
//! Data-flow: `O(1)-streaming`; inputs `r1` (lockstep-stream), `r2` (lockstep-stream); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_fastq_pair_check::{
//!     check_fastq_pairs, Config, IdMatching, Limits, MismatchPolicy,
//! };
//!
//! let r1: &[u8] = b"@read_1/1\nACGT\n+\nIIII\n@read_2 1:N:0:ATCG\nTGCA\n+\nHHHH\n";
//! let r2: &[u8] = b"@read_1/2\nTTAA\n+\nIIII\n@read_2 2:N:0:ATCG\nGGCC\n+\nHHHH\n";
//! let report = check_fastq_pairs(
//!     r1,
//!     r2,
//!     &Config::new(IdMatching::Illumina, MismatchPolicy::Report),
//!     &Limits::default(),
//! )?;
//! assert!(report.synchronized);
//! assert_eq!(report.matched_pairs, 2);
//! assert_eq!(report.mismatch_count, 0);
//! assert_eq!(report.r1_bases, 8);
//! assert_eq!(report.r2_bases, 8);
//! # Ok::<(), moonwater_fastq_pair_check::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt::{self, Write as _};
use std::io::BufRead;

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastqReader, FastqRecord,
    Format as PushFormat, PushSeqDecoder, PushSeqError, ReaderLimits, Record as PushRecord,
};

/// Input port identifier for `moonwater.fastq-pair-check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Port {
    R1,
    R2,
}

impl Port {
    pub const fn as_str(self) -> &'static str {
        match self {
            Port::R1 => "r1",
            Port::R2 => "r2",
        }
    }
}

impl fmt::Display for Port {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Read identifier matching strategy for paired-end FASTQ headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdMatching {
    /// Handles modern Illumina Casava 1.8+ (`@ID 1:N:0:...` / `@ID 2:N:0:...`)
    /// and legacy `/1` & `/2` suffixes while rejecting swapped mate suffixes
    /// (`/2` in `r1` or `/1` in `r2`) and bare `/1` or `/2` tokens.
    Illumina,
    /// Exact byte-for-byte equality on the primary header token before the
    /// first ASCII space or tab.
    Exact,
}

impl IdMatching {
    pub const fn as_str(self) -> &'static str {
        match self {
            IdMatching::Illumina => "illumina",
            IdMatching::Exact => "exact",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "illumina" => Ok(IdMatching::Illumina),
            "exact" => Ok(IdMatching::Exact),
            other => Err(Error::InvalidConfig(format!(
                "invalid `idMatching` `{other}` (expected `illumina` or `exact`)"
            ))),
        }
    }
}

/// Behavior when a synchronization mismatch is encountered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MismatchPolicy {
    /// Stream both files to EOF and emit a complete audit JSON report.
    Report,
    /// Fail fast at the first mismatch with [`Error::PairMismatch`].
    Reject,
}

impl MismatchPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            MismatchPolicy::Report => "report",
            MismatchPolicy::Reject => "reject",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "report" => Ok(MismatchPolicy::Report),
            "reject" => Ok(MismatchPolicy::Reject),
            other => Err(Error::InvalidConfig(format!(
                "invalid `mismatchPolicy` `{other}` (expected `report` or `reject`)"
            ))),
        }
    }
}

/// Scientific configuration for `moonwater.fastq-pair-check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub id_matching: IdMatching,
    pub mismatch_policy: MismatchPolicy,
}

impl Config {
    pub const fn new(id_matching: IdMatching, mismatch_policy: MismatchPolicy) -> Self {
        Self {
            id_matching,
            mismatch_policy,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::new(IdMatching::Illumina, MismatchPolicy::Report)
    }
}

/// Execution limits (Constitution Articles 4 & 6).
///
/// These bound memory and stream length without altering valid scientific outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single FASTQ record by `moonwater-seqio`.
    pub max_record_bytes: usize,
    /// Maximum FASTQ records permitted per input stream (`r1` and `r2` independently).
    pub max_records: usize,
}

impl Limits {
    /// Default single-record limit (1 GiB, matching `moonwater-seqio`).
    pub const DEFAULT_MAX_RECORD_BYTES: usize = ReaderLimits::DEFAULT_MAX_RECORD_BYTES;
    /// Default per-stream record cap (50,000,000 records).
    pub const DEFAULT_MAX_RECORDS: usize = 50_000_000;

    pub const fn new(max_record_bytes: usize, max_records: usize) -> Self {
        Self {
            max_record_bytes,
            max_records,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_RECORD_BYTES, Self::DEFAULT_MAX_RECORDS)
    }
}

/// Classification of a paired-end synchronization divergence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MismatchKind {
    /// Primary read IDs (after optional Illumina suffix stripping) differ.
    IdMismatch,
    /// Swapped or malformed mate suffix under `idMatching = "illumina"`
    /// (`/2` or bare `/1` in `r1`, or `/1` or bare `/2` in `r2`).
    InvalidMateSuffix,
    /// `r2` reached EOF before `r1`.
    R1ExtraRecords,
    /// `r1` reached EOF before `r2`.
    R2ExtraRecords,
}

impl MismatchKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            MismatchKind::IdMismatch => "id_mismatch",
            MismatchKind::InvalidMateSuffix => "invalid_mate_suffix",
            MismatchKind::R1ExtraRecords => "r1_extra_records",
            MismatchKind::R2ExtraRecords => "r2_extra_records",
        }
    }
}

impl fmt::Display for MismatchKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Details of one paired-end synchronization mismatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairMismatch {
    pub kind: MismatchKind,
    /// 0-based lockstep record index where the mismatch occurred.
    pub record: u64,
    /// Primary read ID token from `r1`, or `None` if `r1` reached EOF early.
    pub r1_id: Option<String>,
    /// Primary read ID token from `r2`, or `None` if `r2` reached EOF early.
    pub r2_id: Option<String>,
}

impl fmt::Display for PairMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r1 = self.r1_id.as_deref().unwrap_or("<EOF>");
        let r2 = self.r2_id.as_deref().unwrap_or("<EOF>");
        write!(
            f,
            "pair mismatch ({}) at record {}: r1={} r2={}",
            self.kind, self.record, r1, r2
        )
    }
}

/// Exact paired-end FASTQ pre-flight audit report emitted by `moonwater.fastq-pair-check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairAuditReport {
    pub id_matching: IdMatching,
    pub mismatch_policy: MismatchPolicy,
    pub r1_records: u64,
    pub r2_records: u64,
    pub r1_bases: u64,
    pub r2_bases: u64,
    pub matched_pairs: u64,
    pub mismatch_count: u64,
    pub synchronized: bool,
    pub first_mismatch: Option<PairMismatch>,
}

impl PairAuditReport {
    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys,
    /// exact unsigned integers, booleans, JSON-escaped strings, explicit `null`,
    /// no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256);
        out.push_str("{\"firstMismatch\":");
        match &self.first_mismatch {
            None => out.push_str("null"),
            Some(m) => {
                out.push_str("{\"kind\":");
                push_json_string(&mut out, m.kind.as_str());
                out.push_str(",\"r1Id\":");
                push_opt_json_string(&mut out, m.r1_id.as_deref());
                out.push_str(",\"r2Id\":");
                push_opt_json_string(&mut out, m.r2_id.as_deref());
                let _ = write!(out, ",\"record\":{}}}", m.record);
            }
        }
        let _ = write!(
            out,
            ",\"idMatching\":\"{}\",\"matchedPairs\":{},\"mismatchCount\":{},\"mismatchPolicy\":\"{}\",\"r1Bases\":{},\"r1Records\":{},\"r2Bases\":{},\"r2Records\":{},\"synchronized\":{}}}",
            self.id_matching.as_str(),
            self.matched_pairs,
            self.mismatch_count,
            self.mismatch_policy.as_str(),
            self.r1_bases,
            self.r1_records,
            self.r2_bases,
            self.r2_records,
            if self.synchronized { "true" } else { "false" },
        );
        out.into_bytes()
    }
}

fn push_opt_json_string(out: &mut String, value: Option<&str>) {
    match value {
        Some(s) => push_json_string(out, s),
        None => out.push_str("null"),
    }
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Structured error returned by `moonwater.fastq-pair-check`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTQ input, compressed input, record-size limit, or I/O error.
    SeqIo { port: Port, source: SeqIoError },
    /// Empty or non-UTF-8 primary read ID token in a FASTQ header.
    InvalidReadId {
        port: Port,
        record: u64,
        reason: &'static str,
    },
    /// First pair divergence encountered under `mismatchPolicy = "reject"`.
    PairMismatch(PairMismatch),
    /// Input stream exceeded `Limits::max_records`.
    TooManyRecords { port: Port, limit: usize },
    /// Cumulative record or base counter overflowed `u64`.
    Overflow,
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::TooManyRecords { .. } | Error::Overflow => true,
            Error::SeqIo { source, .. } => {
                matches!(source.kind(), SeqIoErrorKind::RecordTooLarge { .. })
            }
            Error::InvalidReadId { .. } | Error::PairMismatch(_) | Error::InvalidConfig(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo { port, source } => write!(f, "port `{port}`: {source}"),
            Error::InvalidReadId {
                port,
                record,
                reason,
            } => write!(
                f,
                "port `{port}` record {record}: invalid read ID ({reason})"
            ),
            Error::PairMismatch(mismatch) => write!(f, "{mismatch}"),
            Error::TooManyRecords { port, limit } => {
                write!(f, "port `{port}` exceeded the {limit}-record limit")
            }
            Error::Overflow => write!(f, "record or base count overflowed u64"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo { source, .. } => Some(source),
            Error::InvalidReadId { .. }
            | Error::PairMismatch(_)
            | Error::TooManyRecords { .. }
            | Error::Overflow
            | Error::InvalidConfig(_) => None,
        }
    }
}

fn validate_read_id(rec: &FastqRecord, port: Port, record: u64) -> Result<&str, Error> {
    let raw = rec.id();
    if raw.is_empty() {
        return Err(Error::InvalidReadId {
            port,
            record,
            reason: "empty primary read ID",
        });
    }
    std::str::from_utf8(raw).map_err(|_| Error::InvalidReadId {
        port,
        record,
        reason: "read ID is not valid UTF-8",
    })
}

fn compare_pair_ids(r1_token: &str, r2_token: &str, mode: IdMatching) -> Option<MismatchKind> {
    match mode {
        IdMatching::Exact => {
            if r1_token == r2_token {
                None
            } else {
                Some(MismatchKind::IdMismatch)
            }
        }
        IdMatching::Illumina => {
            if r1_token.ends_with("/2") || r1_token == "/1" {
                return Some(MismatchKind::InvalidMateSuffix);
            }
            if r2_token.ends_with("/1") || r2_token == "/2" {
                return Some(MismatchKind::InvalidMateSuffix);
            }
            let r1_base = r1_token.strip_suffix("/1").unwrap_or(r1_token);
            let r2_base = r2_token.strip_suffix("/2").unwrap_or(r2_token);
            if r1_base == r2_base {
                None
            } else {
                Some(MismatchKind::IdMismatch)
            }
        }
    }
}

/// Stream `r1` and `r2` in lockstep (`O(L_max)` RAM) and audit paired-end FASTQ synchronization.
pub fn check_fastq_pairs<R1: BufRead, R2: BufRead>(
    r1: R1,
    r2: R2,
    config: &Config,
    limits: &Limits,
) -> Result<PairAuditReport, Error> {
    let seq_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut r1_reader = FastqReader::with_limits(r1, seq_limits);
    let mut r2_reader = FastqReader::with_limits(r2, seq_limits);
    let mut r1_rec = FastqRecord::default();
    let mut r2_rec = FastqRecord::default();

    let mut r1_eof = false;
    let mut r2_eof = false;

    let mut r1_records: u64 = 0;
    let mut r2_records: u64 = 0;
    let mut r1_bases: u64 = 0;
    let mut r2_bases: u64 = 0;
    let mut matched_pairs: u64 = 0;
    let mut mismatch_count: u64 = 0;
    let mut first_mismatch: Option<PairMismatch> = None;
    let mut record_index: u64 = 0;

    let max_records_u64 = limits.max_records as u64;

    loop {
        let has_r1 = if r1_eof {
            false
        } else {
            let got = r1_reader
                .read_record(&mut r1_rec)
                .map_err(|source| Error::SeqIo {
                    port: Port::R1,
                    source,
                })?;
            if got {
                if r1_records >= max_records_u64 {
                    return Err(Error::TooManyRecords {
                        port: Port::R1,
                        limit: limits.max_records,
                    });
                }
                true
            } else {
                r1_eof = true;
                false
            }
        };

        let has_r2 = if r2_eof {
            false
        } else {
            let got = r2_reader
                .read_record(&mut r2_rec)
                .map_err(|source| Error::SeqIo {
                    port: Port::R2,
                    source,
                })?;
            if got {
                if r2_records >= max_records_u64 {
                    return Err(Error::TooManyRecords {
                        port: Port::R2,
                        limit: limits.max_records,
                    });
                }
                true
            } else {
                r2_eof = true;
                false
            }
        };

        match (has_r1, has_r2) {
            (false, false) => break,
            (true, true) => {
                let r1_id = validate_read_id(&r1_rec, Port::R1, record_index)?;
                let r2_id = validate_read_id(&r2_rec, Port::R2, record_index)?;

                r1_records = r1_records.checked_add(1).ok_or(Error::Overflow)?;
                r2_records = r2_records.checked_add(1).ok_or(Error::Overflow)?;
                r1_bases = r1_bases
                    .checked_add(r1_rec.seq.len() as u64)
                    .ok_or(Error::Overflow)?;
                r2_bases = r2_bases
                    .checked_add(r2_rec.seq.len() as u64)
                    .ok_or(Error::Overflow)?;

                if let Some(kind) = compare_pair_ids(r1_id, r2_id, config.id_matching) {
                    if config.mismatch_policy == MismatchPolicy::Reject {
                        return Err(Error::PairMismatch(PairMismatch {
                            kind,
                            record: record_index,
                            r1_id: Some(r1_id.to_string()),
                            r2_id: Some(r2_id.to_string()),
                        }));
                    }
                    mismatch_count = mismatch_count.checked_add(1).ok_or(Error::Overflow)?;
                    if first_mismatch.is_none() {
                        first_mismatch = Some(PairMismatch {
                            kind,
                            record: record_index,
                            r1_id: Some(r1_id.to_string()),
                            r2_id: Some(r2_id.to_string()),
                        });
                    }
                } else {
                    matched_pairs = matched_pairs.checked_add(1).ok_or(Error::Overflow)?;
                }
            }
            (true, false) => {
                let r1_id = validate_read_id(&r1_rec, Port::R1, record_index)?;
                r1_records = r1_records.checked_add(1).ok_or(Error::Overflow)?;
                r1_bases = r1_bases
                    .checked_add(r1_rec.seq.len() as u64)
                    .ok_or(Error::Overflow)?;

                if config.mismatch_policy == MismatchPolicy::Reject {
                    return Err(Error::PairMismatch(PairMismatch {
                        kind: MismatchKind::R1ExtraRecords,
                        record: record_index,
                        r1_id: Some(r1_id.to_string()),
                        r2_id: None,
                    }));
                }
                mismatch_count = mismatch_count.checked_add(1).ok_or(Error::Overflow)?;
                if first_mismatch.is_none() {
                    first_mismatch = Some(PairMismatch {
                        kind: MismatchKind::R1ExtraRecords,
                        record: record_index,
                        r1_id: Some(r1_id.to_string()),
                        r2_id: None,
                    });
                }
            }
            (false, true) => {
                let r2_id = validate_read_id(&r2_rec, Port::R2, record_index)?;
                r2_records = r2_records.checked_add(1).ok_or(Error::Overflow)?;
                r2_bases = r2_bases
                    .checked_add(r2_rec.seq.len() as u64)
                    .ok_or(Error::Overflow)?;

                if config.mismatch_policy == MismatchPolicy::Reject {
                    return Err(Error::PairMismatch(PairMismatch {
                        kind: MismatchKind::R2ExtraRecords,
                        record: record_index,
                        r1_id: None,
                        r2_id: Some(r2_id.to_string()),
                    }));
                }
                mismatch_count = mismatch_count.checked_add(1).ok_or(Error::Overflow)?;
                if first_mismatch.is_none() {
                    first_mismatch = Some(PairMismatch {
                        kind: MismatchKind::R2ExtraRecords,
                        record: record_index,
                        r1_id: None,
                        r2_id: Some(r2_id.to_string()),
                    });
                }
            }
        }

        record_index = record_index.checked_add(1).ok_or(Error::Overflow)?;
    }

    let synchronized = mismatch_count == 0;
    Ok(PairAuditReport {
        id_matching: config.id_matching,
        mismatch_policy: config.mismatch_policy,
        r1_records,
        r2_records,
        r1_bases,
        r2_bases,
        matched_pairs,
        mismatch_count,
        synchronized,
        first_mismatch,
    })
}

fn map_push_seq_error(port: Port, err: PushSeqError<Error>) -> Error {
    match err {
        PushSeqError::Seq(source) => Error::SeqIo { port, source },
        PushSeqError::Callback(err) => err,
    }
}

/// Push-based incremental two-port paired-end FASTQ auditor (`moonwater-stream-v1`).
///
/// Ingests `r1` completely first, discarding sequence and quality bytes while retaining
/// only compact UTF-8 primary read IDs, then streams `r2` and audits pair synchronization
/// against the retained `r1` IDs. Produces canonical [`PairAuditReport`] JSON bit-for-bit
/// identical to [`check_fastq_pairs`] across arbitrary chunk boundaries.
pub struct FastqPairCheckStream {
    config: Config,
    max_records: usize,
    seq_limits: ReaderLimits,
    r1_decoder: Option<PushSeqDecoder>,
    r2_decoder: Option<PushSeqDecoder>,
    r1_id_bytes: Vec<u8>,
    r1_id_ends: Vec<usize>,
    r1_records: u64,
    r2_records: u64,
    r1_bases: u64,
    r2_bases: u64,
    matched_pairs: u64,
    mismatch_count: u64,
    first_mismatch: Option<PairMismatch>,
}

impl FastqPairCheckStream {
    /// Construct a new push-streaming paired-end FASTQ audit session (`r1` -> `r2`).
    pub fn new(config: Config, limits: &Limits) -> Self {
        let seq_limits = ReaderLimits::new(limits.max_record_bytes);
        Self {
            config,
            max_records: limits.max_records,
            seq_limits,
            r1_decoder: Some(PushSeqDecoder::with_limits(PushFormat::Fastq, seq_limits)),
            r2_decoder: None,
            r1_id_bytes: Vec::new(),
            r1_id_ends: Vec::new(),
            r1_records: 0,
            r2_records: 0,
            r1_bases: 0,
            r2_bases: 0,
            matched_pairs: 0,
            mismatch_count: 0,
            first_mismatch: None,
        }
    }

    fn r1_id_at<'a>(r1_id_bytes: &'a [u8], r1_id_ends: &[usize], idx: usize) -> &'a str {
        let start = if idx == 0 { 0 } else { r1_id_ends[idx - 1] };
        let end = r1_id_ends[idx];
        std::str::from_utf8(&r1_id_bytes[start..end])
            .expect("r1_id_bytes only stores validated UTF-8 read IDs")
    }

    fn observe_r1_record(
        rec: &PushRecord,
        max_records: usize,
        r1_id_bytes: &mut Vec<u8>,
        r1_id_ends: &mut Vec<usize>,
        r1_records: &mut u64,
        r1_bases: &mut u64,
    ) -> Result<(), Error> {
        let PushRecord::Fastq(fq) = rec else {
            return Ok(());
        };
        if *r1_records >= max_records as u64 {
            return Err(Error::TooManyRecords {
                port: Port::R1,
                limit: max_records,
            });
        }
        let r1_id = validate_read_id(fq, Port::R1, *r1_records)?;
        *r1_records = r1_records.checked_add(1).ok_or(Error::Overflow)?;
        *r1_bases = r1_bases
            .checked_add(fq.seq.len() as u64)
            .ok_or(Error::Overflow)?;
        r1_id_bytes
            .try_reserve(r1_id.len())
            .map_err(|_| Error::TooManyRecords {
                port: Port::R1,
                limit: max_records,
            })?;
        r1_id_ends
            .try_reserve(1)
            .map_err(|_| Error::TooManyRecords {
                port: Port::R1,
                limit: max_records,
            })?;
        r1_id_bytes.extend_from_slice(r1_id.as_bytes());
        r1_id_ends.push(r1_id_bytes.len());
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn observe_r2_record(
        rec: &PushRecord,
        config: &Config,
        max_records: usize,
        r1_id_bytes: &[u8],
        r1_id_ends: &[usize],
        r1_records: u64,
        r2_records: &mut u64,
        r2_bases: &mut u64,
        matched_pairs: &mut u64,
        mismatch_count: &mut u64,
        first_mismatch: &mut Option<PairMismatch>,
    ) -> Result<(), Error> {
        let PushRecord::Fastq(fq) = rec else {
            return Ok(());
        };
        if *r2_records >= max_records as u64 {
            return Err(Error::TooManyRecords {
                port: Port::R2,
                limit: max_records,
            });
        }
        let record_index = *r2_records;
        let r2_id = validate_read_id(fq, Port::R2, record_index)?;
        *r2_records = r2_records.checked_add(1).ok_or(Error::Overflow)?;
        *r2_bases = r2_bases
            .checked_add(fq.seq.len() as u64)
            .ok_or(Error::Overflow)?;

        if record_index < r1_records {
            let r1_id = Self::r1_id_at(r1_id_bytes, r1_id_ends, record_index as usize);
            if let Some(kind) = compare_pair_ids(r1_id, r2_id, config.id_matching) {
                if config.mismatch_policy == MismatchPolicy::Reject {
                    return Err(Error::PairMismatch(PairMismatch {
                        kind,
                        record: record_index,
                        r1_id: Some(r1_id.to_string()),
                        r2_id: Some(r2_id.to_string()),
                    }));
                }
                *mismatch_count = mismatch_count.checked_add(1).ok_or(Error::Overflow)?;
                if first_mismatch.is_none() {
                    *first_mismatch = Some(PairMismatch {
                        kind,
                        record: record_index,
                        r1_id: Some(r1_id.to_string()),
                        r2_id: Some(r2_id.to_string()),
                    });
                }
            } else {
                *matched_pairs = matched_pairs.checked_add(1).ok_or(Error::Overflow)?;
            }
        } else {
            if config.mismatch_policy == MismatchPolicy::Reject {
                return Err(Error::PairMismatch(PairMismatch {
                    kind: MismatchKind::R2ExtraRecords,
                    record: record_index,
                    r1_id: None,
                    r2_id: Some(r2_id.to_string()),
                }));
            }
            *mismatch_count = mismatch_count.checked_add(1).ok_or(Error::Overflow)?;
            if first_mismatch.is_none() {
                *first_mismatch = Some(PairMismatch {
                    kind: MismatchKind::R2ExtraRecords,
                    record: record_index,
                    r1_id: None,
                    r2_id: Some(r2_id.to_string()),
                });
            }
        }
        Ok(())
    }

    /// Push the next chunk of `r1` FASTQ bytes.
    pub fn push_r1(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let Some(decoder) = self.r1_decoder.as_mut() else {
            return Err(Error::InvalidConfig(
                "streaming port `r1` already ended".to_string(),
            ));
        };
        let max_records = self.max_records;
        let r1_id_bytes = &mut self.r1_id_bytes;
        let r1_id_ends = &mut self.r1_id_ends;
        let r1_records = &mut self.r1_records;
        let r1_bases = &mut self.r1_bases;
        decoder
            .push(chunk, &mut |rec| {
                Self::observe_r1_record(
                    rec,
                    max_records,
                    r1_id_bytes,
                    r1_id_ends,
                    r1_records,
                    r1_bases,
                )
            })
            .map_err(|e| map_push_seq_error(Port::R1, e))
    }

    /// Signal EOF on `r1` and prepare `r2` ingestion.
    pub fn end_r1(&mut self) -> Result<(), Error> {
        let Some(mut decoder) = self.r1_decoder.take() else {
            return Err(Error::InvalidConfig(
                "streaming port `r1` already ended".to_string(),
            ));
        };
        let max_records = self.max_records;
        let r1_id_bytes = &mut self.r1_id_bytes;
        let r1_id_ends = &mut self.r1_id_ends;
        let r1_records = &mut self.r1_records;
        let r1_bases = &mut self.r1_bases;
        decoder
            .finish(&mut |rec| {
                Self::observe_r1_record(
                    rec,
                    max_records,
                    r1_id_bytes,
                    r1_id_ends,
                    r1_records,
                    r1_bases,
                )
            })
            .map_err(|e| map_push_seq_error(Port::R1, e))?;
        self.r2_decoder = Some(PushSeqDecoder::with_limits(
            PushFormat::Fastq,
            self.seq_limits,
        ));
        Ok(())
    }

    /// Push the next chunk of `r2` FASTQ bytes.
    pub fn push_r2(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let Some(decoder) = self.r2_decoder.as_mut() else {
            return Err(Error::InvalidConfig(
                "streaming port `r2` requires `r1` to end first (or `r2` already ended)"
                    .to_string(),
            ));
        };
        let config = &self.config;
        let max_records = self.max_records;
        let r1_id_bytes = &self.r1_id_bytes;
        let r1_id_ends = &self.r1_id_ends;
        let r1_records = self.r1_records;
        let r2_records = &mut self.r2_records;
        let r2_bases = &mut self.r2_bases;
        let matched_pairs = &mut self.matched_pairs;
        let mismatch_count = &mut self.mismatch_count;
        let first_mismatch = &mut self.first_mismatch;
        decoder
            .push(chunk, &mut |rec| {
                Self::observe_r2_record(
                    rec,
                    config,
                    max_records,
                    r1_id_bytes,
                    r1_id_ends,
                    r1_records,
                    r2_records,
                    r2_bases,
                    matched_pairs,
                    mismatch_count,
                    first_mismatch,
                )
            })
            .map_err(|e| map_push_seq_error(Port::R2, e))
    }

    /// Signal EOF on `r2`, flushing any trailing pending `r2` record.
    pub fn end_r2(&mut self) -> Result<(), Error> {
        let Some(mut decoder) = self.r2_decoder.take() else {
            return Err(Error::InvalidConfig(
                "streaming port `r2` not active or already ended".to_string(),
            ));
        };
        let config = &self.config;
        let max_records = self.max_records;
        let r1_id_bytes = &self.r1_id_bytes;
        let r1_id_ends = &self.r1_id_ends;
        let r1_records = self.r1_records;
        let r2_records = &mut self.r2_records;
        let r2_bases = &mut self.r2_bases;
        let matched_pairs = &mut self.matched_pairs;
        let mismatch_count = &mut self.mismatch_count;
        let first_mismatch = &mut self.first_mismatch;
        decoder
            .finish(&mut |rec| {
                Self::observe_r2_record(
                    rec,
                    config,
                    max_records,
                    r1_id_bytes,
                    r1_id_ends,
                    r1_records,
                    r2_records,
                    r2_bases,
                    matched_pairs,
                    mismatch_count,
                    first_mismatch,
                )
            })
            .map_err(|e| map_push_seq_error(Port::R2, e))
    }

    /// Finalize the pair audit after both `r1` and `r2` have ended and return [`PairAuditReport`].
    pub fn finish(mut self) -> Result<PairAuditReport, Error> {
        if self.r1_decoder.is_some() {
            self.end_r1()?;
        }
        if self.r2_decoder.is_some() {
            self.end_r2()?;
        }
        if self.r2_records < self.r1_records {
            let first_extra = self.r2_records;
            let r1_id = Self::r1_id_at(&self.r1_id_bytes, &self.r1_id_ends, first_extra as usize)
                .to_string();
            if self.config.mismatch_policy == MismatchPolicy::Reject {
                return Err(Error::PairMismatch(PairMismatch {
                    kind: MismatchKind::R1ExtraRecords,
                    record: first_extra,
                    r1_id: Some(r1_id),
                    r2_id: None,
                }));
            }
            let extra = self.r1_records - self.r2_records;
            self.mismatch_count = self
                .mismatch_count
                .checked_add(extra)
                .ok_or(Error::Overflow)?;
            if self.first_mismatch.is_none() {
                self.first_mismatch = Some(PairMismatch {
                    kind: MismatchKind::R1ExtraRecords,
                    record: first_extra,
                    r1_id: Some(r1_id),
                    r2_id: None,
                });
            }
        }

        let synchronized = self.mismatch_count == 0;
        Ok(PairAuditReport {
            id_matching: self.config.id_matching,
            mismatch_policy: self.config.mismatch_policy,
            r1_records: self.r1_records,
            r2_records: self.r2_records,
            r1_bases: self.r1_bases,
            r2_bases: self.r2_bases,
            matched_pairs: self.matched_pairs,
            mismatch_count: self.mismatch_count,
            synchronized,
            first_mismatch: self.first_mismatch,
        })
    }
}

/// Parse scientific configuration JSON for `moonwater.fastq-pair-check` v0.1.0.
///
/// Requires an exact JSON object containing `"idMatching"` (`"illumina"` or `"exact"`)
/// and `"mismatchPolicy"` (`"report"` or `"reject"`). Rejects missing keys, unknown
/// keys, duplicate keys, non-string values, non-object JSON, invalid UTF-8, and
/// trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut id_matching: Option<IdMatching> = None;
    let mut mismatch_policy: Option<MismatchPolicy> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "idMatching" => {
                    if id_matching.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `idMatching`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    id_matching = Some(IdMatching::parse(&raw)?);
                }
                "mismatchPolicy" => {
                    if mismatch_policy.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `mismatchPolicy`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    mismatch_policy = Some(MismatchPolicy::parse(&raw)?);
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

    let id_matching = id_matching
        .ok_or_else(|| Error::InvalidConfig("missing required key `idMatching`".to_string()))?;
    let mismatch_policy = mismatch_policy
        .ok_or_else(|| Error::InvalidConfig("missing required key `mismatchPolicy`".to_string()))?;
    Ok(Config::new(id_matching, mismatch_policy))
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
                        out.push(ch);
                        self.pos = start + ch.len_utf8();
                    }
                }
            }
        }
        Err(Error::InvalidConfig(
            "unterminated string in config".to_string(),
        ))
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;

    fn run_stream_chunked(
        r1: &[u8],
        r2: &[u8],
        config: Config,
        limits: &Limits,
        chunk_size: usize,
    ) -> Result<PairAuditReport, Error> {
        let mut stream = FastqPairCheckStream::new(config, limits);
        for chunk in r1.chunks(chunk_size) {
            stream.push_r1(chunk)?;
        }
        stream.end_r1()?;
        for chunk in r2.chunks(chunk_size) {
            stream.push_r2(chunk)?;
        }
        stream.end_r2()?;
        stream.finish()
    }

    #[test]
    fn fastq_pair_check_stream_matches_lockstep_across_chunk_sizes() {
        let limits = Limits::default();
        let cases: &[(&str, Config, &[u8], &[u8])] = &[
            (
                "sync_illumina_crlf",
                Config::new(IdMatching::Illumina, MismatchPolicy::Report),
                b"@r1/1\r\nACGT\r\n+\r\nIIII\r\n@r2 1:N:0:ATCG\nTTAA\n+\nHHHH",
                b"@r1/2\nTGCA\n+\nIIII\n@r2 2:N:0:ATCG\r\nGGCC\r\n+\r\nHHHH\r\n",
            ),
            (
                "r1_extra_records_report",
                Config::new(IdMatching::Illumina, MismatchPolicy::Report),
                b"@r1/1\nACGT\n+\nIIII\n@r2/1\nTGCA\n+\nHHHH\n@r3/1\nAAAA\n+\nIIII\n",
                b"@r1/2\nTGCA\n+\nIIII\n",
            ),
            (
                "r2_extra_records_report",
                Config::new(IdMatching::Exact, MismatchPolicy::Report),
                b"@r1\nACGT\n+\nIIII\n",
                b"@r1\nTGCA\n+\nIIII\n@r2\nGGGG\n+\nHHHH\n",
            ),
            (
                "swapped_mates_report",
                Config::new(IdMatching::Illumina, MismatchPolicy::Report),
                b"@r1/2\nACGT\n+\nIIII\n@r2/1\nTGCA\n+\nHHHH\n",
                b"@r1/1\nTGCA\n+\nIIII\n@r9/2\nGGGG\n+\nHHHH\n",
            ),
            (
                "empty_pair",
                Config::new(IdMatching::Illumina, MismatchPolicy::Reject),
                b"",
                b"",
            ),
        ];

        for &(label, config, r1, r2) in cases {
            let expected = check_fastq_pairs(r1, r2, &config, &limits)
                .unwrap_or_else(|e| panic!("{label}: lockstep failed: {e}"));
            for chunk_size in [1usize, 3, 7, 19, 64] {
                let actual = run_stream_chunked(r1, r2, config, &limits, chunk_size)
                    .unwrap_or_else(|e| panic!("{label} chunk={chunk_size}: stream failed: {e}"));
                assert_eq!(
                    actual.to_canonical_json(),
                    expected.to_canonical_json(),
                    "{label} diverged at chunk_size={chunk_size}"
                );
            }
        }
    }

    #[test]
    fn fastq_pair_check_stream_reject_policy_matches_lockstep_errors() {
        let limits = Limits::default();
        let reject_cfg = Config::new(IdMatching::Illumina, MismatchPolicy::Reject);

        let err_cases: &[(&[u8], &[u8], MismatchKind, u64)] = &[
            (
                b"@r1/1\nACGT\n+\nIIII\n@r2/1\nTGCA\n+\nHHHH\n",
                b"@r1/2\nTGCA\n+\nIIII\n@r9/2\nGGGG\n+\nHHHH\n",
                MismatchKind::IdMismatch,
                1,
            ),
            (
                b"@r1/1\nACGT\n+\nIIII\n@r2/1\nTGCA\n+\nHHHH\n",
                b"@r1/2\nTGCA\n+\nIIII\n",
                MismatchKind::R1ExtraRecords,
                1,
            ),
            (
                b"@r1/1\nACGT\n+\nIIII\n",
                b"@r1/2\nTGCA\n+\nIIII\n@r2/2\nGGGG\n+\nHHHH\n",
                MismatchKind::R2ExtraRecords,
                1,
            ),
        ];

        for &(r1, r2, expected_kind, expected_record) in err_cases {
            let err = run_stream_chunked(r1, r2, reject_cfg, &limits, 5).unwrap_err();
            match err {
                Error::PairMismatch(m) => {
                    assert_eq!(m.kind, expected_kind);
                    assert_eq!(m.record, expected_record);
                }
                other => panic!("expected PairMismatch, got {other:?}"),
            }
        }
    }
}
