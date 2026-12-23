//! Moonwater Microtool: `moonwater.bam-stats`
//! Version: `1.0.0`
//! Contract: `specs/tools/bam-stats-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional read-only format adapter (Constitution Article 10,
//! ADR-0012 Option 2A reusing `moonwater-bamio` and ADR-0004 `flate2 1.1.11` /
//! `miniz_oxide 0.9.1`).
//! External dependency (via `moonwater-bamio`): `flate2`
//! (`default-features = false, features = ["rust_backend"]`), pure-Rust DEFLATE
//! via `miniz_oxide` + `crc32fast`, zero C dependencies, portable across native,
//! `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! Data-flow: `O(1)-streaming`; inputs `alignments` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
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
//! use moonwater_bam_stats::{analyze, Config, Limits, BGZF_EOF_BLOCK};
//!
//! // Build a minimal valid BGZF-compressed header-only BAM (0 references, 0 records).
//! let bam_bytes: &[u8] = &[
//!     // BGZF block containing: b"BAM\x01" + l_text=0 (4B) + n_ref=0 (4B) = 12 bytes
//!     0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00,
//!     0x42, 0x43, 0x02, 0x00, 0x21, 0x00, 0x73, 0x72, 0xf4, 0x65, 0x64, 0x80,
//!     0x02, 0x00, 0x7c, 0xb1, 0x74, 0xcc, 0x0c, 0x00, 0x00, 0x00,
//! ];
//! let mut full = bam_bytes.to_vec();
//! full.extend_from_slice(&BGZF_EOF_BLOCK);
//! let stats = analyze(full.as_slice(), &Config::default(), Limits::default()).unwrap();
//! assert!(stats.header.bgzf_eof_present);
//! assert_eq!(stats.header.reference_count, 0);
//! assert_eq!(stats.qc_pass.total, 0);
//! ```

#![forbid(unsafe_code)]

use std::fmt::{self, Write as _};
use std::io::{self, Read};

use moonwater_bamio::{
    BamError, BamHeader, BamReader, BamRecordBuf, CigarOp, PushBamDecoder, PushBamError,
};

pub use moonwater_bamio::{
    BGZF_EOF_BLOCK, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_REF_NAME_BYTES,
};

/// Default maximum reference sequences permitted in a BAM header dictionary.
pub const DEFAULT_MAX_REFERENCES: usize = moonwater_bamio::DEFAULT_MAX_REFERENCES as usize;

/// Explicit scientific configuration for `moonwater.bam-stats` v0.1.0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Config {
    /// When `true`, fail closed with [`Error::MissingBgzfEof`] if the trailing
    /// 28-byte SAMv1 §4.1.2 BGZF EOF marker is absent. Default `false` matches
    /// `samtools` tolerance for gzipped or legacy BAMs while still verifying
    /// every RFC 1952 member's CRC32/ISIZE and exact SAMv1 record framing.
    pub require_bgzf_eof: bool,
}

/// Defensive execution limits (not scientific configuration; never alter valid outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum decompressed BAM bytes permitted before failing with [`Error::DecompressedTooLarge`].
    pub max_decompressed_bytes: u64,
    /// Maximum reference entries (`n_ref`) permitted in the BAM header dictionary.
    pub max_references: usize,
    /// Maximum byte length (`l_name`) permitted for a single reference sequence name.
    pub max_ref_name_bytes: usize,
    /// Explicit worker thread count (`>= 1`) for deterministic parallel BGZF inflation.
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            threads: moonwater_bamio::DEFAULT_THREADS,
        }
    }
}

impl Limits {
    /// Construct execution limits with an explicit decompressed byte ceiling.
    pub const fn new(max_decompressed_bytes: u64) -> Self {
        Self {
            max_decompressed_bytes,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            threads: moonwater_bamio::DEFAULT_THREADS,
        }
    }

    /// Return a copy of these limits with an explicit worker thread count (`>= 1`).
    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }

    fn to_bamio(self) -> moonwater_bamio::Limits {
        moonwater_bamio::Limits {
            max_decompressed_bytes: self.max_decompressed_bytes,
            max_references: u32::try_from(self.max_references).unwrap_or(u32::MAX),
            max_ref_name_bytes: self.max_ref_name_bytes,
            max_header_text_bytes: usize::MAX,
            threads: self.threads,
        }
    }
}

/// BAM header summary metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderSummary {
    /// Whether the trailing 28-byte SAMv1 §4.1.2 BGZF EOF block was present.
    pub bgzf_eof_present: bool,
    /// Exact byte length of the SAM header text (`l_text`).
    pub header_text_bytes: u64,
    /// Exact number of reference sequences in the BAM header dictionary (`n_ref`).
    pub reference_count: u64,
    /// Sort order (`SO:<val>`) extracted from the first `@HD` header line, if present.
    pub sort_order: Option<String>,
}

/// Exact `samtools flagstat 1.19.2` counters for one QC partition (`qcPass` or `qcFail`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FlagStats {
    pub total: u64,
    pub primary: u64,
    pub secondary: u64,
    pub supplementary: u64,
    pub duplicates: u64,
    pub primary_duplicates: u64,
    pub mapped: u64,
    pub primary_mapped: u64,
    pub paired: u64,
    pub read1: u64,
    pub read2: u64,
    pub properly_paired: u64,
    pub with_itself_and_mate_mapped: u64,
    pub singletons: u64,
    pub with_mate_mapped_to_different_chr: u64,
    pub with_mate_mapped_to_different_chr_mapq_ge5: u64,
}

impl FlagStats {
    fn record(&mut self, rec: &BamRecordBuf) -> Result<(), Error> {
        let is_secondary = rec.is_secondary();
        let is_supplementary = rec.is_supplementary();
        let is_mapped = !rec.is_unmapped();
        let is_dup = rec.is_duplicate();

        inc(&mut self.total)?;
        if is_dup {
            inc(&mut self.duplicates)?;
        }
        if is_mapped {
            inc(&mut self.mapped)?;
        }

        if is_secondary {
            inc(&mut self.secondary)?;
        } else if is_supplementary {
            inc(&mut self.supplementary)?;
        } else {
            inc(&mut self.primary)?;
            if is_dup {
                inc(&mut self.primary_duplicates)?;
            }
            if is_mapped {
                inc(&mut self.primary_mapped)?;
            }
            if rec.is_paired() {
                inc(&mut self.paired)?;
                if rec.is_read1() {
                    inc(&mut self.read1)?;
                }
                if rec.is_read2() {
                    inc(&mut self.read2)?;
                }
                if rec.is_proper_pair() && is_mapped {
                    inc(&mut self.properly_paired)?;
                }
                if is_mapped && !rec.is_mate_unmapped() {
                    inc(&mut self.with_itself_and_mate_mapped)?;
                    if rec.ref_id() != rec.next_ref_id() {
                        inc(&mut self.with_mate_mapped_to_different_chr)?;
                        if rec.mapq() >= 5 {
                            inc(&mut self.with_mate_mapped_to_different_chr_mapq_ge5)?;
                        }
                    }
                }
                if is_mapped && rec.is_mate_unmapped() {
                    inc(&mut self.singletons)?;
                }
            }
        }
        Ok(())
    }

    fn write_canonical_json(&self, out: &mut String) {
        let _ = write!(
            out,
            "{{\"duplicates\":{},\"mapped\":{},\"paired\":{},\"primary\":{},\"primaryDuplicates\":{},\"primaryMapped\":{},\"properlyPaired\":{},\"read1\":{},\"read2\":{},\"secondary\":{},\"singletons\":{},\"supplementary\":{},\"total\":{},\"withItselfAndMateMapped\":{},\"withMateMappedToDifferentChr\":{},\"withMateMappedToDifferentChrMapqGe5\":{}}}",
            self.duplicates,
            self.mapped,
            self.paired,
            self.primary,
            self.primary_duplicates,
            self.primary_mapped,
            self.properly_paired,
            self.read1,
            self.read2,
            self.secondary,
            self.singletons,
            self.supplementary,
            self.total,
            self.with_itself_and_mate_mapped,
            self.with_mate_mapped_to_different_chr,
            self.with_mate_mapped_to_different_chr_mapq_ge5,
        );
    }
}

/// Per-reference alignment counts matching `samtools idxstats 1.19.2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceStats {
    pub name: String,
    pub length: u64,
    pub mapped: u64,
    pub unmapped: u64,
}

/// Exact read-length summary across all alignment records.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadLengthStats {
    pub min: Option<u64>,
    pub max: Option<u64>,
    pub total_bases: u64,
}

impl ReadLengthStats {
    fn observe(&mut self, len: u64) -> Result<(), Error> {
        self.total_bases = self.total_bases.checked_add(len).ok_or(Error::Overflow)?;
        self.min = Some(match self.min {
            Some(cur) => cur.min(len),
            None => len,
        });
        self.max = Some(match self.max {
            Some(cur) => cur.max(len),
            None => len,
        });
        Ok(())
    }
}

/// Exact MAPQ summary across all mapped alignment records (`(flag & 0x4) == 0`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MapqStats {
    pub mapped_count: u64,
    pub mapq0_count: u64,
    pub mapq255_unavailable_count: u64,
    pub mapq_ge20_count: u64,
    pub mapq_ge30_count: u64,
    pub min: Option<u64>,
    pub max: Option<u64>,
}

impl MapqStats {
    fn observe_mapped(&mut self, mapq: u8) -> Result<(), Error> {
        inc(&mut self.mapped_count)?;
        if mapq == 255 {
            inc(&mut self.mapq255_unavailable_count)?;
            return Ok(());
        }
        let q = u64::from(mapq);
        if mapq == 0 {
            inc(&mut self.mapq0_count)?;
        }
        if mapq >= 20 {
            inc(&mut self.mapq_ge20_count)?;
        }
        if mapq >= 30 {
            inc(&mut self.mapq_ge30_count)?;
        }
        self.min = Some(match self.min {
            Some(cur) => cur.min(q),
            None => q,
        });
        self.max = Some(match self.max {
            Some(cur) => cur.max(q),
            None => q,
        });
        Ok(())
    }
}

/// Exact CIGAR operation base-length sums across all alignment records.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CigarOpsStats {
    pub m: u64,
    pub i: u64,
    pub d: u64,
    pub n: u64,
    pub s: u64,
    pub h: u64,
    pub p: u64,
    pub eq: u64,
    pub x: u64,
}

impl CigarOpsStats {
    fn add_op(&mut self, op: CigarOp, len: u32) -> Result<(), Error> {
        let slot = match op {
            CigarOp::Match => &mut self.m,
            CigarOp::Ins => &mut self.i,
            CigarOp::Del => &mut self.d,
            CigarOp::RefSkip => &mut self.n,
            CigarOp::SoftClip => &mut self.s,
            CigarOp::HardClip => &mut self.h,
            CigarOp::Pad => &mut self.p,
            CigarOp::Equal => &mut self.eq,
            CigarOp::Diff => &mut self.x,
        };
        *slot = slot.checked_add(u64::from(len)).ok_or(Error::Overflow)?;
        Ok(())
    }
}

/// Complete exact summary produced by `moonwater.bam-stats` v0.1.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BamStats {
    pub header: HeaderSummary,
    pub qc_pass: FlagStats,
    pub qc_fail: FlagStats,
    pub references: Vec<ReferenceStats>,
    pub unplaced_unmapped: u64,
    pub read_length: ReadLengthStats,
    pub mapq: MapqStats,
    pub cigar_ops: CigarOpsStats,
}

impl BamStats {
    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys at every
    /// object level, exact integers/booleans/strings/nulls only, no insignificant
    /// whitespace, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(512 + self.references.len() * 64);
        let _ = write!(
            out,
            "{{\"cigarOps\":{{\"D\":{},\"H\":{},\"I\":{},\"M\":{},\"N\":{},\"P\":{},\"S\":{},\"X\":{},\"eq\":{}}},\"header\":{{\"bgzfEofPresent\":{},\"headerTextBytes\":{},\"referenceCount\":{},\"sortOrder\":",
            self.cigar_ops.d,
            self.cigar_ops.h,
            self.cigar_ops.i,
            self.cigar_ops.m,
            self.cigar_ops.n,
            self.cigar_ops.p,
            self.cigar_ops.s,
            self.cigar_ops.x,
            self.cigar_ops.eq,
            self.header.bgzf_eof_present,
            self.header.header_text_bytes,
            self.header.reference_count,
        );
        match &self.header.sort_order {
            Some(so) => push_json_string(&mut out, so),
            None => out.push_str("null"),
        }
        out.push_str("},\"mapq\":{\"mappedCount\":");
        let _ = write!(
            out,
            "{},\"mapq0Count\":{},\"mapq255UnavailableCount\":{},\"mapqGe20Count\":{},\"mapqGe30Count\":{},\"max\":",
            self.mapq.mapped_count,
            self.mapq.mapq0_count,
            self.mapq.mapq255_unavailable_count,
            self.mapq.mapq_ge20_count,
            self.mapq.mapq_ge30_count,
        );
        push_opt_u64(&mut out, self.mapq.max);
        out.push_str(",\"min\":");
        push_opt_u64(&mut out, self.mapq.min);
        out.push_str("},\"qcFail\":");
        self.qc_fail.write_canonical_json(&mut out);
        out.push_str(",\"qcPass\":");
        self.qc_pass.write_canonical_json(&mut out);
        out.push_str(",\"readLength\":{\"max\":");
        push_opt_u64(&mut out, self.read_length.max);
        out.push_str(",\"min\":");
        push_opt_u64(&mut out, self.read_length.min);
        let _ = write!(
            out,
            ",\"totalBases\":{}}},\"references\":[",
            self.read_length.total_bases
        );
        for (idx, r) in self.references.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"length\":{},\"mapped\":{},\"name\":",
                r.length, r.mapped
            );
            push_json_string(&mut out, &r.name);
            let _ = write!(out, ",\"unmapped\":{}}}", r.unmapped);
        }
        let _ = write!(out, "],\"unplacedUnmapped\":{}}}", self.unplaced_unmapped);
        out.into_bytes()
    }
}

fn push_opt_u64(out: &mut String, val: Option<u64>) {
    match val {
        Some(v) => {
            let _ = write!(out, "{v}");
        }
        None => out.push_str("null"),
    }
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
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

fn inc(slot: &mut u64) -> Result<(), Error> {
    *slot = slot.checked_add(1).ok_or(Error::Overflow)?;
    Ok(())
}

/// Structured PHI-safe error returned by [`analyze`] and [`parse_config`].
#[derive(Debug)]
pub enum Error {
    /// Invalid or malformed JSON scientific configuration (exit code 3).
    InvalidConfig(String),
    /// Empty input, plain-text SAM, CRAM, non-gzip bytes, or invalid `BAM\x01` magic (exit code 2).
    InvalidBamMagic(String),
    /// Corrupt DEFLATE payload, CRC32/ISIZE mismatch, truncated gzip member, or trailing garbage (exit code 2).
    InvalidGzip(String),
    /// Trailing 28-byte SAMv1 §4.1.2 BGZF EOF block missing while `requireBgzfEof: true` (exit code 2).
    MissingBgzfEof,
    /// Unexpected EOF while reading the BAM header (exit code 2).
    TruncatedBamHeader(String),
    /// Malformed BAM header field (exit code 2).
    InvalidBamHeader(String),
    /// Unexpected EOF while reading a BAM alignment record (exit code 2).
    TruncatedBamRecord { record: u64 },
    /// Malformed BAM alignment record framing or bounds (exit code 2).
    InvalidBamRecord { record: u64, message: String },
    /// Out-of-range `ref_id` or `next_ref_id` (exit code 2).
    InvalidRefId {
        record: u64,
        field: &'static str,
        value: i32,
        reference_count: u32,
    },
    /// Unknown CIGAR operation code `> 8` (exit code 2).
    InvalidCigarOp { record: u64, op: u32 },
    /// Malformed auxiliary tag framing while scanning a `CG` long-CIGAR candidate (exit code 2).
    InvalidAuxData { record: u64 },
    /// Decompressed byte stream exceeded [`Limits::max_decompressed_bytes`] (exit code 4).
    DecompressedTooLarge { limit: u64 },
    /// BAM header reference count exceeded [`Limits::max_references`] (exit code 4).
    TooManyReferences { limit: usize },
    /// BAM header reference name length exceeded [`Limits::max_ref_name_bytes`] (exit code 4).
    RefNameTooLong { limit: usize },
    /// Exact `u64` accumulator overflowed (exit code 4).
    Overflow,
    /// Underlying input/output failure (exit code 1).
    Io(io::Error),
}

impl From<BamError> for Error {
    fn from(err: BamError) -> Self {
        match err {
            BamError::InvalidBamMagic(msg) => Error::InvalidBamMagic(msg),
            BamError::InvalidGzip(msg) => Error::InvalidGzip(msg),
            BamError::MissingBgzfEof => Error::MissingBgzfEof,
            BamError::TruncatedBamHeader(msg) => Error::TruncatedBamHeader(msg),
            BamError::InvalidRefName(msg) => Error::InvalidBamHeader(msg),
            BamError::TruncatedBamRecord { record } => Error::TruncatedBamRecord { record },
            BamError::InvalidRecordFraming { record, message }
            | BamError::InvalidReadName { record, message } => {
                Error::InvalidBamRecord { record, message }
            }
            BamError::InvalidRefId {
                record,
                field,
                value,
                reference_count,
            } => Error::InvalidRefId {
                record,
                field,
                value,
                reference_count,
            },
            BamError::InvalidCigarOp { record, op } => Error::InvalidCigarOp { record, op },
            BamError::InvalidAuxData { record } => Error::InvalidAuxData { record },
            BamError::DecompressedTooLarge { limit } => Error::DecompressedTooLarge { limit },
            BamError::HeaderTextTooLarge { limit } => Error::DecompressedTooLarge {
                limit: limit as u64,
            },
            BamError::TooManyReferences { limit } => Error::TooManyReferences {
                limit: limit as usize,
            },
            BamError::RefNameTooLong { limit } => Error::RefNameTooLong { limit },
            BamError::Overflow => Error::Overflow,
            BamError::Io(e) => Error::Io(e),
        }
    }
}

impl Error {
    /// Contract CLI exit code (`1` = I/O, `2` = invalid input, `3` = invalid config, `4` = limit).
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::Io(_) => 1,
            Error::InvalidBamMagic(_)
            | Error::InvalidGzip(_)
            | Error::MissingBgzfEof
            | Error::TruncatedBamHeader(_)
            | Error::InvalidBamHeader(_)
            | Error::TruncatedBamRecord { .. }
            | Error::InvalidBamRecord { .. }
            | Error::InvalidRefId { .. }
            | Error::InvalidCigarOp { .. }
            | Error::InvalidAuxData { .. } => 2,
            Error::InvalidConfig(_) => 3,
            Error::DecompressedTooLarge { .. }
            | Error::TooManyReferences { .. }
            | Error::RefNameTooLong { .. }
            | Error::Overflow => 4,
        }
    }

    /// Stable machine-readable snake_case error kind identifier.
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::InvalidBamMagic(_) => "invalid_bam_magic",
            Error::InvalidGzip(_) => "invalid_gzip",
            Error::MissingBgzfEof => "missing_bgzf_eof",
            Error::TruncatedBamHeader(_) => "truncated_bam_header",
            Error::InvalidBamHeader(_) => "invalid_bam_header",
            Error::TruncatedBamRecord { .. } => "truncated_bam_record",
            Error::InvalidBamRecord { .. } => "invalid_bam_record",
            Error::InvalidRefId { .. } => "invalid_ref_id",
            Error::InvalidCigarOp { .. } => "invalid_cigar_op",
            Error::InvalidAuxData { .. } => "invalid_aux_data",
            Error::DecompressedTooLarge { .. } => "decompressed_too_large",
            Error::TooManyReferences { .. } => "too_many_references",
            Error::RefNameTooLong { .. } => "ref_name_too_long",
            Error::Overflow => "overflow",
            Error::Io(_) => "io_error",
        }
    }

    /// Optional 0-based alignment record index when known.
    pub const fn record_index(&self) -> Option<u64> {
        match self {
            Error::TruncatedBamRecord { record }
            | Error::InvalidBamRecord { record, .. }
            | Error::InvalidRefId { record, .. }
            | Error::InvalidCigarOp { record, .. }
            | Error::InvalidAuxData { record } => Some(*record),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::InvalidBamMagic(msg) => write!(f, "invalid BAM magic: {msg}"),
            Error::InvalidGzip(msg) => write!(f, "invalid gzip/BGZF stream: {msg}"),
            Error::MissingBgzfEof => write!(
                f,
                "missing 28-byte SAMv1 BGZF EOF marker (required because requireBgzfEof=true)"
            ),
            Error::TruncatedBamHeader(msg) => write!(f, "truncated BAM header: {msg}"),
            Error::InvalidBamHeader(msg) => write!(f, "invalid BAM header: {msg}"),
            Error::TruncatedBamRecord { record } => {
                write!(f, "truncated BAM alignment record (record {record})")
            }
            Error::InvalidBamRecord { record, message } => {
                write!(f, "invalid BAM alignment record: {message} (record {record})")
            }
            Error::InvalidRefId {
                record,
                field,
                value,
                reference_count,
            } => write!(
                f,
                "out-of-range {field} ({value}) for BAM header with {reference_count} reference(s) (record {record})"
            ),
            Error::InvalidCigarOp { record, op } => {
                write!(
                    f,
                    "invalid CIGAR operation code {op}; expected 0..=8 (record {record})"
                )
            }
            Error::InvalidAuxData { record } => {
                write!(
                    f,
                    "malformed auxiliary tag framing in BAM record (record {record})"
                )
            }
            Error::DecompressedTooLarge { limit } => write!(
                f,
                "decompressed BAM stream exceeds max_decompressed_bytes limit ({limit} bytes)"
            ),
            Error::TooManyReferences { limit } => write!(
                f,
                "BAM header reference count exceeds max_references limit ({limit})"
            ),
            Error::RefNameTooLong { limit } => write!(
                f,
                "BAM reference name length exceeds max_ref_name_bytes limit ({limit} bytes)"
            ),
            Error::Overflow => write!(f, "alignment counter overflowed u64"),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(err) => Some(err),
            _ => None,
        }
    }
}

fn build_reference_stats(header: &BamHeader) -> Vec<ReferenceStats> {
    header
        .references
        .iter()
        .map(|r| ReferenceStats {
            name: r.name.clone(),
            length: u64::from(r.length),
            mapped: 0,
            unmapped: 0,
        })
        .collect()
}

/// Shared incremental record accumulator used by both [`analyze`] and [`BamStatsStream`].
#[derive(Default)]
struct StatsAccumulator {
    references: Option<Vec<ReferenceStats>>,
    qc_pass: FlagStats,
    qc_fail: FlagStats,
    unplaced_unmapped: u64,
    read_length: ReadLengthStats,
    mapq: MapqStats,
    cigar_ops: CigarOpsStats,
}

impl StatsAccumulator {
    fn ensure_references(&mut self, header: &BamHeader) -> &mut [ReferenceStats] {
        self.references
            .get_or_insert_with(|| build_reference_stats(header))
            .as_mut_slice()
    }

    fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        for (op, len) in rec.effective_cigar_ops()? {
            self.cigar_ops.add_op(op, len)?;
        }

        if rec.is_qc_fail() {
            self.qc_fail.record(rec)?;
        } else {
            self.qc_pass.record(rec)?;
        }

        let is_mapped = !rec.is_unmapped();
        let ref_id = rec.ref_id();
        if ref_id >= 0 {
            let references = self.ensure_references(header);
            let entry = &mut references[ref_id as usize];
            if is_mapped {
                inc(&mut entry.mapped)?;
            } else {
                inc(&mut entry.unmapped)?;
            }
        } else {
            inc(&mut self.unplaced_unmapped)?;
        }

        self.read_length.observe(u64::from(rec.l_seq()))?;
        if is_mapped {
            self.mapq.observe_mapped(rec.mapq())?;
        }
        Ok(())
    }

    fn finish(self, header: &BamHeader, bgzf_eof_present: bool) -> BamStats {
        let references = self
            .references
            .unwrap_or_else(|| build_reference_stats(header));
        BamStats {
            header: HeaderSummary {
                bgzf_eof_present,
                header_text_bytes: header.header_text_bytes,
                reference_count: header.references.len() as u64,
                sort_order: header.sort_order.clone(),
            },
            qc_pass: self.qc_pass,
            qc_fail: self.qc_fail,
            references,
            unplaced_unmapped: self.unplaced_unmapped,
            read_length: self.read_length,
            mapq: self.mapq,
            cigar_ops: self.cigar_ops,
        }
    }
}

fn map_push_error(err: PushBamError<Error>) -> Error {
    match err {
        PushBamError::Bam(bam_err) => Error::from(bam_err),
        PushBamError::Callback(cb_err) => cb_err,
    }
}

/// Push-based incremental `moonwater.bam-stats` session (`ADR-0013` / `moonwater-stream-v1`).
///
/// Streams arbitrarily chunked BGZF/gzip BAM bytes via [`Self::push`] and finalizes
/// via [`Self::finish`], sharing 100% of record accumulation and canonical JSON logic
/// with [`analyze`] while keeping working memory bounded to `O(n_ref)`.
pub struct BamStatsStream {
    decoder: PushBamDecoder,
    acc: StatsAccumulator,
}

impl BamStatsStream {
    /// Create a new push-streaming BAM statistics session with explicit scientific
    /// [`Config`] and execution [`Limits`].
    pub fn new(config: Config, limits: Limits) -> Self {
        Self {
            decoder: PushBamDecoder::with_require_bgzf_eof(
                limits.to_bamio(),
                config.require_bgzf_eof,
            ),
            acc: StatsAccumulator::default(),
        }
    }

    /// Push the next chunk of compressed BAM bytes and accumulate any decoded records.
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let acc = &mut self.acc;
        self.decoder
            .push(chunk, &mut |header, rec| acc.observe_record(header, rec))
            .map_err(map_push_error)
    }

    /// Signal EOF on the BAM stream, validate trailers and `requireBgzfEof`, and
    /// return the exact [`BamStats`] summary.
    pub fn finish(mut self) -> Result<BamStats, Error> {
        let acc = &mut self.acc;
        let (header, bgzf_eof_present) = self
            .decoder
            .finish(&mut |header, rec| acc.observe_record(header, rec))
            .map_err(map_push_error)?;
        Ok(self.acc.finish(&header, bgzf_eof_present))
    }
}

/// Record-level `moonwater.bam-stats` sink for fused multi-consumer BAM pipelines
/// (Constitution Article 13).
///
/// Shares 100% of record accumulation and canonical JSON logic with [`analyze`]
/// and [`BamStatsStream`] while allowing an upstream fused reader to decompress
/// BGZF and decode each [`BamRecordBuf`] once across multiple sinks.
pub struct BamStatsRecordSink {
    config: Config,
    acc: StatsAccumulator,
}

impl BamStatsRecordSink {
    /// Construct a new record-level BAM statistics sink.
    pub fn new(config: Config) -> Self {
        Self {
            config,
            acc: StatsAccumulator::default(),
        }
    }

    /// Initialize per-reference counters from a shared decoded [`BamHeader`].
    pub fn init_header(&mut self, header: &BamHeader) {
        self.acc.ensure_references(header);
    }

    /// Observe one already-decoded [`BamRecordBuf`] from a shared BAM stream.
    pub fn observe_record(&mut self, header: &BamHeader, rec: &BamRecordBuf) -> Result<(), Error> {
        self.acc.observe_record(header, rec)
    }

    /// Finalize exact [`BamStats`], enforcing `config.require_bgzf_eof`.
    pub fn finish(self, header: &BamHeader, bgzf_eof_present: bool) -> Result<BamStats, Error> {
        if self.config.require_bgzf_eof && !bgzf_eof_present {
            return Err(Error::MissingBgzfEof);
        }
        Ok(self.acc.finish(header, bgzf_eof_present))
    }
}

/// Stream-analyze a SAMv1 §4.2 BAM stream (BGZF or RFC 1952 gzip) and return
/// exact integer alignment summary statistics.
///
/// - Memory is `O(n_ref)` (reuses a single [`BamRecordBuf`] with zero per-read heap retention).
/// - Validates RFC 1952 / BGZF CRC32/ISIZE, exact `BAM\x01` magic, header
///   reference dictionary, checked record bounds, NUL-terminated read names,
///   valid `ref_id`/`next_ref_id`, and CIGAR operation codes `0..=8` (including
///   SAMv1 §4.2.2 `CG:B,I` long-CIGAR tags).
/// - Enforces [`Limits::max_decompressed_bytes`] incrementally per chunk.
pub fn analyze<R: Read>(reader: R, config: &Config, limits: Limits) -> Result<BamStats, Error> {
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }
    let mut bam = BamReader::new(reader, limits.to_bamio())?;
    let header = bam.header().clone();
    let mut acc = StatsAccumulator::default();
    acc.ensure_references(&header);

    let mut rec = BamRecordBuf::new();
    while bam.next_record(&mut rec)? {
        acc.observe_record(&header, &rec)?;
    }

    let bgzf_eof_present = bam.finish(config.require_bgzf_eof)?;
    Ok(acc.finish(&header, bgzf_eof_present))
}

/// Strict zero-dependency JSON configuration parser for `moonwater.bam-stats` v0.1.0.
///
/// Accepts `{}` (defaults `requireBgzfEof` to `false`) or `{"requireBgzfEof": <bool>}`.
/// Rejects unknown keys, duplicate keys, wrong types, non-object JSON, invalid
/// UTF-8, and trailing bytes with [`Error::InvalidConfig`].
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut require_bgzf_eof: Option<bool> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "requireBgzfEof" => {
                    if require_bgzf_eof.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `requireBgzfEof`".to_string(),
                        ));
                    }
                    require_bgzf_eof = Some(p.parse_bool("requireBgzfEof")?);
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}`"
                    )));
                }
            }
            p.skip_ws();
            match p.peek() {
                Some(b',') => p.pos += 1,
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
            "unexpected trailing bytes after config JSON object".to_string(),
        ));
    }

    Ok(Config {
        require_bgzf_eof: require_bgzf_eof.unwrap_or(false),
    })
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
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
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

    fn parse_string(&mut self) -> Result<String, Error> {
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
                            "unterminated escape in config string".to_string(),
                        ));
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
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
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in config string".to_string(),
                    ));
                }
                _ => {
                    let start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.bytes[start..]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in config string".to_string())
                    })?;
                    let ch = rest.chars().next().ok_or_else(|| {
                        Error::InvalidConfig("unexpected end of config string".to_string())
                    })?;
                    self.pos = start + ch.len_utf8();
                    out.push(ch);
                }
            }
        }
        Err(Error::InvalidConfig(
            "unterminated string in config JSON".to_string(),
        ))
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
                "`{field}` must be a boolean (`true` or `false`)"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_config_defaults_and_rejects_invalid() {
        assert_eq!(
            parse_config(b"{}").unwrap(),
            Config {
                require_bgzf_eof: false
            }
        );
        assert_eq!(
            parse_config(b" { \"requireBgzfEof\" : true } ").unwrap(),
            Config {
                require_bgzf_eof: true
            }
        );
        assert_eq!(
            parse_config(b"{\"requireBgzfEof\":false}").unwrap(),
            Config {
                require_bgzf_eof: false
            }
        );

        for bad in [
            b"" as &[u8],
            b"[]",
            b"{\"unknown\":true}",
            b"{\"requireBgzfEof\":\"true\"}",
            b"{\"requireBgzfEof\":1}",
            b"{\"requireBgzfEof\":true,\"requireBgzfEof\":false}",
            b"{} trailing",
        ] {
            let err = parse_config(bad).unwrap_err();
            assert_eq!(err.exit_code(), 3);
            assert_eq!(err.kind_name(), "invalid_config");
        }
    }
}
