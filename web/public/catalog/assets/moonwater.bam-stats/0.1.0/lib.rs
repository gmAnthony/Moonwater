//! Moonwater Microtool: `moonwater.bam-stats`
//! Version: `0.1.0`
//! Contract: `specs/tools/bam-stats-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional read-only format adapter (Constitution Article 10,
//! ADR-0012 Option 2A reusing ADR-0004 `flate2 1.1.11` / `miniz_oxide 0.9.1`).
//! External dependency: `flate2` (`default-features = false, features = ["rust_backend"]`),
//! pure-Rust DEFLATE via `miniz_oxide` + `crc32fast`, zero C dependencies, portable
//! across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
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
use std::io::{self, BufReader, Cursor, Read};

use flate2::bufread::MultiGzDecoder;

/// Standard 28-byte SAMv1 §4.1.2 empty BGZF EOF block.
pub const BGZF_EOF_BLOCK: [u8; 28] = [
    0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
    0x1b, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Default maximum decompressed BAM bytes for native CLI execution (4 GiB).
///
/// Guards against gzip/BGZF decompression bombs; never alters valid outputs within the limit.
pub const DEFAULT_MAX_DECOMPRESSED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Default maximum reference sequences permitted in a BAM header dictionary.
pub const DEFAULT_MAX_REFERENCES: usize = 10_000_000;

/// Default maximum byte length for a single BAM reference sequence name (1 MiB).
pub const DEFAULT_MAX_REF_NAME_BYTES: usize = 1024 * 1024;

/// Streaming I/O buffer size (64 KiB).
const IO_CHUNK_BYTES: usize = 64 * 1024;

/// Fixed scratch buffer size (8 KiB) used for zero-allocation skipping.
const SCRATCH_BYTES: usize = 8 * 1024;

/// Maximum buffered `@HD` line length when scanning SAM header text for `SO:`.
const MAX_HD_LINE_BYTES: usize = 64 * 1024;

/// SAMv1 bitwise FLAG constants.
const FLAG_PAIRED: u16 = 0x1;
const FLAG_PROPER_PAIR: u16 = 0x2;
const FLAG_UNMAPPED: u16 = 0x4;
const FLAG_MATE_UNMAPPED: u16 = 0x8;
const FLAG_READ1: u16 = 0x40;
const FLAG_READ2: u16 = 0x80;
const FLAG_SECONDARY: u16 = 0x100;
const FLAG_QC_FAIL: u16 = 0x200;
const FLAG_DUPLICATE: u16 = 0x400;
const FLAG_SUPPLEMENTARY: u16 = 0x800;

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
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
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
    fn record(&mut self, flag: u16, mapq: u8, ref_id: i32, next_ref_id: i32) -> Result<(), Error> {
        let is_secondary = (flag & FLAG_SECONDARY) != 0;
        let is_supplementary = (flag & FLAG_SUPPLEMENTARY) != 0;
        let is_mapped = (flag & FLAG_UNMAPPED) == 0;
        let is_dup = (flag & FLAG_DUPLICATE) != 0;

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
            if (flag & FLAG_PAIRED) != 0 {
                inc(&mut self.paired)?;
                if (flag & FLAG_READ1) != 0 {
                    inc(&mut self.read1)?;
                }
                if (flag & FLAG_READ2) != 0 {
                    inc(&mut self.read2)?;
                }
                if (flag & FLAG_PROPER_PAIR) != 0 && is_mapped {
                    inc(&mut self.properly_paired)?;
                }
                if is_mapped && (flag & FLAG_MATE_UNMAPPED) == 0 {
                    inc(&mut self.with_itself_and_mate_mapped)?;
                    if ref_id != next_ref_id {
                        inc(&mut self.with_mate_mapped_to_different_chr)?;
                        if mapq >= 5 {
                            inc(&mut self.with_mate_mapped_to_different_chr_mapq_ge5)?;
                        }
                    }
                }
                if is_mapped && (flag & FLAG_MATE_UNMAPPED) != 0 {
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
    fn add_word(&mut self, word: u32, record: u64) -> Result<(), Error> {
        let op = word & 0xF;
        let len = u64::from(word >> 4);
        let slot = match op {
            0 => &mut self.m,
            1 => &mut self.i,
            2 => &mut self.d,
            3 => &mut self.n,
            4 => &mut self.s,
            5 => &mut self.h,
            6 => &mut self.p,
            7 => &mut self.eq,
            8 => &mut self.x,
            _ => return Err(Error::InvalidCigarOp { record, op }),
        };
        *slot = slot.checked_add(len).ok_or(Error::Overflow)?;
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

/// Wrapper around the raw compressed input stream that maintains a fixed
/// 28-byte rolling tail window for BGZF EOF marker detection and captures any
/// genuine underlying I/O error.
struct BgzfTailReader<R> {
    inner: R,
    tail: [u8; 28],
    tail_len: usize,
    io_error: Option<io::Error>,
}

impl<R: Read> BgzfTailReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            tail: [0u8; 28],
            tail_len: 0,
            io_error: None,
        }
    }

    fn has_bgzf_eof(&self) -> bool {
        self.tail_len == 28 && self.tail == BGZF_EOF_BLOCK
    }

    fn push_tail(&mut self, bytes: &[u8]) {
        let n = bytes.len();
        if n == 0 {
            return;
        }
        if n >= 28 {
            self.tail.copy_from_slice(&bytes[n - 28..]);
            self.tail_len = 28;
        } else if self.tail_len + n <= 28 {
            self.tail[self.tail_len..self.tail_len + n].copy_from_slice(bytes);
            self.tail_len += n;
        } else {
            let keep = 28 - n;
            self.tail
                .copy_within(self.tail_len - keep..self.tail_len, 0);
            self.tail[keep..28].copy_from_slice(bytes);
            self.tail_len = 28;
        }
    }
}

impl<R: Read> Read for BgzfTailReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.inner.read(buf) {
                Ok(n) => {
                    self.push_tail(&buf[..n]);
                    return Ok(n);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    let kind = err.kind();
                    let msg = err.to_string();
                    self.io_error = Some(io::Error::new(kind, msg));
                    return Err(err);
                }
            }
        }
    }
}

type PrefixedBgzfReader<'a, R> = io::Chain<Cursor<[u8; 4]>, &'a mut BgzfTailReader<R>>;

/// Decompressed byte-stream reader enforcing [`Limits::max_decompressed_bytes`]
/// incrementally on every chunk read from `MultiGzDecoder`.
struct BamStream<'a, R: Read> {
    decoder: MultiGzDecoder<BufReader<PrefixedBgzfReader<'a, R>>>,
    decompressed_bytes: u64,
    max_decompressed_bytes: u64,
}

impl<'a, R: Read> BamStream<'a, R> {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        loop {
            match self.decoder.read(buf) {
                Ok(0) => return Ok(0),
                Ok(n) => {
                    let next = self.decompressed_bytes.checked_add(n as u64).ok_or(
                        Error::DecompressedTooLarge {
                            limit: self.max_decompressed_bytes,
                        },
                    )?;
                    if next > self.max_decompressed_bytes {
                        return Err(Error::DecompressedTooLarge {
                            limit: self.max_decompressed_bytes,
                        });
                    }
                    self.decompressed_bytes = next;
                    return Ok(n);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    if let Some(io_err) = self.take_underlying_io_error() {
                        return Err(Error::Io(io_err));
                    }
                    return Err(Error::InvalidGzip(err.to_string()));
                }
            }
        }
    }

    fn take_underlying_io_error(&mut self) -> Option<io::Error> {
        let (_, tail_reader) = self.decoder.get_mut().get_mut().get_mut();
        tail_reader.io_error.take()
    }

    /// Read exact `buf.len()` bytes; returns `Ok(true)` if filled, `Ok(false)` if
    /// clean EOF occurred at byte 0 (`allow_clean_eof`), or `Err` on truncation.
    fn read_exact_or_eof(&mut self, buf: &mut [u8]) -> Result<Option<usize>, Error> {
        let mut filled = 0usize;
        while filled < buf.len() {
            let n = self.read_chunk(&mut buf[filled..])?;
            if n == 0 {
                return Ok(Some(filled));
            }
            filled += n;
        }
        Ok(None)
    }

    fn read_exact_header(&mut self, buf: &mut [u8], what: &str) -> Result<(), Error> {
        if self.read_exact_or_eof(buf)?.is_some() {
            return Err(Error::TruncatedBamHeader(format!(
                "unexpected EOF while reading {what}"
            )));
        }
        Ok(())
    }

    fn read_exact_record(&mut self, buf: &mut [u8], record: u64) -> Result<(), Error> {
        if self.read_exact_or_eof(buf)?.is_some() {
            return Err(Error::TruncatedBamRecord { record });
        }
        Ok(())
    }

    fn read_u32_header(&mut self, what: &str) -> Result<u32, Error> {
        let mut b = [0u8; 4];
        self.read_exact_header(&mut b, what)?;
        Ok(u32::from_le_bytes(b))
    }

    fn skip_exact_record(&mut self, mut remaining: u64, record: u64) -> Result<(), Error> {
        let mut scratch = [0u8; SCRATCH_BYTES];
        while remaining > 0 {
            let want = remaining.min(SCRATCH_BYTES as u64) as usize;
            self.read_exact_record(&mut scratch[..want], record)?;
            remaining -= want as u64;
        }
        Ok(())
    }

    fn into_bgzf_eof_present(self) -> bool {
        let buffered = self.decoder.into_inner();
        let (_, tail_reader) = buffered.into_inner().into_inner();
        tail_reader.has_bgzf_eof()
    }
}

/// Read up to 4 leading bytes from `reader`, handling arbitrarily small chunks.
fn read_prefix_four<R: Read>(reader: &mut R) -> io::Result<([u8; 4], usize)> {
    let mut prefix = [0u8; 4];
    let mut filled = 0usize;
    while filled < 4 {
        match reader.read(&mut prefix[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok((prefix, filled))
}

/// Stream-read exact `l_text` SAM header bytes in `O(1)` memory and extract
/// `SO:<val>` from the first `@HD\t...` line if present.
fn read_sam_header_sort_order<R: Read>(
    stream: &mut BamStream<'_, R>,
    l_text: u32,
) -> Result<Option<String>, Error> {
    let mut remaining = u64::from(l_text);
    let mut buf = [0u8; SCRATCH_BYTES];

    let mut at_line_start = true;
    let mut in_hd_line = false;
    let mut found_hd = false;
    let mut hd_prefix = [0u8; 4];
    let mut hd_prefix_len = 0usize;
    let mut hd_line: Vec<u8> = Vec::new();
    let mut sort_order: Option<String> = None;

    while remaining > 0 {
        let want = remaining.min(SCRATCH_BYTES as u64) as usize;
        stream.read_exact_header(&mut buf[..want], "SAM header text")?;
        remaining -= want as u64;

        if found_hd {
            continue;
        }

        for &b in &buf[..want] {
            if b == b'\n' {
                if in_hd_line {
                    sort_order = extract_so_token(&hd_line);
                    found_hd = true;
                    break;
                }
                at_line_start = true;
                in_hd_line = false;
                hd_prefix_len = 0;
            } else if in_hd_line {
                if hd_line.len() < MAX_HD_LINE_BYTES {
                    hd_line.push(b);
                }
            } else if at_line_start {
                if hd_prefix_len == 0 && b != b'@' {
                    at_line_start = false;
                } else {
                    hd_prefix[hd_prefix_len] = b;
                    hd_prefix_len += 1;
                    if hd_prefix_len == 4 {
                        if &hd_prefix == b"@HD\t" {
                            in_hd_line = true;
                            hd_line.clear();
                        } else {
                            at_line_start = false;
                        }
                    }
                }
            }
        }
    }

    if !found_hd && in_hd_line {
        sort_order = extract_so_token(&hd_line);
    }

    Ok(sort_order)
}

fn extract_so_token(hd_rest: &[u8]) -> Option<String> {
    let trimmed = hd_rest.strip_suffix(b"\r").unwrap_or(hd_rest);
    for field in trimmed.split(|&b| b == b'\t') {
        if let Some(val) = field.strip_prefix(b"SO:") {
            if !val.is_empty() {
                if let Ok(s) = std::str::from_utf8(val) {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

/// Scan `aux_bytes` of a SAMv1 §4.2.2 `CG`-candidate record for a `CG:B,I,...`
/// long-CIGAR array without allocating unbounded memory.
///
/// Returns `Ok(true)` if a valid `CG:B,I` tag was found and its CIGAR operations
/// were accumulated into `cigar_ops`; `Ok(false)` if no `CG:B,I` tag was present.
/// Always consumes exact `aux_bytes` from `stream` on success.
fn scan_aux_for_cg_cigar<R: Read>(
    stream: &mut BamStream<'_, R>,
    mut remaining: u64,
    cigar_ops: &mut CigarOpsStats,
    record: u64,
) -> Result<bool, Error> {
    while remaining > 0 {
        if remaining < 3 {
            return Err(Error::InvalidAuxData { record });
        }
        let mut tag_hdr = [0u8; 3];
        stream.read_exact_record(&mut tag_hdr, record)?;
        remaining -= 3;
        let tag = [tag_hdr[0], tag_hdr[1]];
        let val_type = tag_hdr[2];

        match val_type {
            b'A' | b'c' | b'C' => {
                if remaining < 1 {
                    return Err(Error::InvalidAuxData { record });
                }
                let mut b = [0u8; 1];
                stream.read_exact_record(&mut b, record)?;
                remaining -= 1;
            }
            b's' | b'S' => {
                if remaining < 2 {
                    return Err(Error::InvalidAuxData { record });
                }
                let mut b = [0u8; 2];
                stream.read_exact_record(&mut b, record)?;
                remaining -= 2;
            }
            b'i' | b'I' | b'f' => {
                if remaining < 4 {
                    return Err(Error::InvalidAuxData { record });
                }
                let mut b = [0u8; 4];
                stream.read_exact_record(&mut b, record)?;
                remaining -= 4;
            }
            b'Z' | b'H' => {
                let mut found_nul = false;
                let mut b = [0u8; 1];
                while remaining > 0 {
                    stream.read_exact_record(&mut b, record)?;
                    remaining -= 1;
                    if b[0] == 0 {
                        found_nul = true;
                        break;
                    }
                }
                if !found_nul {
                    return Err(Error::InvalidAuxData { record });
                }
            }
            b'B' => {
                if remaining < 5 {
                    return Err(Error::InvalidAuxData { record });
                }
                let mut arr_hdr = [0u8; 5];
                stream.read_exact_record(&mut arr_hdr, record)?;
                remaining -= 5;
                let subtype = arr_hdr[0];
                let count = u32::from_le_bytes([arr_hdr[1], arr_hdr[2], arr_hdr[3], arr_hdr[4]]);
                let elem_size: u64 = match subtype {
                    b'c' | b'C' => 1,
                    b's' | b'S' => 2,
                    b'i' | b'I' | b'f' => 4,
                    _ => return Err(Error::InvalidAuxData { record }),
                };
                let payload_bytes = u64::from(count)
                    .checked_mul(elem_size)
                    .ok_or(Error::InvalidAuxData { record })?;
                if payload_bytes > remaining {
                    return Err(Error::InvalidAuxData { record });
                }
                remaining -= payload_bytes;

                if tag == *b"CG" && subtype == b'I' {
                    read_and_accumulate_cigar(stream, count, cigar_ops, record)?;
                    stream.skip_exact_record(remaining, record)?;
                    return Ok(true);
                } else {
                    stream.skip_exact_record(payload_bytes, record)?;
                }
            }
            _ => return Err(Error::InvalidAuxData { record }),
        }
    }
    Ok(false)
}

fn read_and_accumulate_cigar<R: Read>(
    stream: &mut BamStream<'_, R>,
    mut count: u32,
    cigar_ops: &mut CigarOpsStats,
    record: u64,
) -> Result<(), Error> {
    let mut buf = [0u8; 1024]; // 256 u32 CIGAR words per chunk
    while count > 0 {
        let batch = count.min(256) as usize;
        let byte_len = batch * 4;
        stream.read_exact_record(&mut buf[..byte_len], record)?;
        let (chunks, _) = buf[..byte_len].as_chunks::<4>();
        for &chunk in chunks {
            let word = u32::from_le_bytes(chunk);
            cigar_ops.add_word(word, record)?;
        }
        count -= batch as u32;
    }
    Ok(())
}

/// Stream-analyze a SAMv1 §4.2 BAM stream (BGZF or RFC 1952 gzip) and return
/// exact integer alignment summary statistics.
///
/// - Memory is `O(n_ref)` (zero per-read heap retention).
/// - Validates RFC 1952 / BGZF CRC32/ISIZE, exact `BAM\x01` magic, header
///   reference dictionary, checked record bounds, NUL-terminated read names,
///   valid `ref_id`/`next_ref_id`, and CIGAR operation codes `0..=8` (including
///   SAMv1 §4.2.2 `CG:B,I` long-CIGAR tags).
/// - Enforces [`Limits::max_decompressed_bytes`] incrementally per chunk.
pub fn analyze<R: Read>(reader: R, config: &Config, limits: Limits) -> Result<BamStats, Error> {
    let mut tail_reader = BgzfTailReader::new(reader);
    let (prefix, filled) = read_prefix_four(&mut tail_reader).map_err(|err| {
        if let Some(orig) = tail_reader.io_error.take() {
            Error::Io(orig)
        } else {
            Error::Io(err)
        }
    })?;

    if filled == 0 {
        return Err(Error::InvalidBamMagic(
            "input is empty; expected BGZF/gzip-compressed SAMv1 BAM stream".to_string(),
        ));
    }
    if prefix[0] == b'@' {
        return Err(Error::InvalidBamMagic(
            "input appears to be plain-text SAM, not binary BAM".to_string(),
        ));
    }
    if filled == 4 && &prefix == b"CRAM" {
        return Err(Error::InvalidBamMagic(
            "input appears to be CRAM, not binary BAM".to_string(),
        ));
    }
    if filled < 2 || prefix[0] != 0x1f || prefix[1] != 0x8b {
        return Err(Error::InvalidBamMagic(
            "input does not start with gzip/BGZF magic bytes 0x1f 0x8b".to_string(),
        ));
    }

    let mut prefix_cursor = Cursor::new(prefix);
    // If fewer than 4 bytes were read (impossible here since valid gzip >= 18B,
    // and we already ensured filled >= 2), slice via position would be needed;
    // since filled == 2 or 3 means EOF already occurred on tail_reader, chaining
    // with Cursor on an array would pad zeros! Guard explicitly:
    if filled < 4 {
        return Err(Error::InvalidGzip(
            "truncated gzip/BGZF stream (fewer than 4 bytes)".to_string(),
        ));
    }
    prefix_cursor.set_position(0);

    let chained = prefix_cursor.chain(&mut tail_reader);
    let buffered = BufReader::with_capacity(IO_CHUNK_BYTES, chained);
    let decoder = MultiGzDecoder::new(buffered);
    let mut stream = BamStream {
        decoder,
        decompressed_bytes: 0,
        max_decompressed_bytes: limits.max_decompressed_bytes,
    };

    // 1. Exact 4-byte BAM magic: b"BAM\x01".
    let mut magic = [0u8; 4];
    if stream.read_exact_or_eof(&mut magic)?.is_some() {
        return Err(Error::InvalidBamMagic(
            "decompressed stream shorter than 4-byte BAM\\x01 magic".to_string(),
        ));
    }
    if &magic != b"BAM\x01" {
        if magic[0] == b'@' {
            return Err(Error::InvalidBamMagic(
                "decompressed stream appears to be plain-text SAM, not binary BAM".to_string(),
            ));
        }
        return Err(Error::InvalidBamMagic(
            "decompressed stream does not start with SAMv1 magic BAM\\x01".to_string(),
        ));
    }

    // 2. SAM header text (`l_text: u32`) streamed in O(1) memory.
    let l_text = stream.read_u32_header("l_text")?;
    let sort_order = read_sam_header_sort_order(&mut stream, l_text)?;

    // 3. Reference dictionary (`n_ref: u32`).
    let n_ref = stream.read_u32_header("n_ref")?;
    if (n_ref as usize) > limits.max_references {
        return Err(Error::TooManyReferences {
            limit: limits.max_references,
        });
    }
    let mut references = Vec::with_capacity((n_ref as usize).min(4096));
    let mut name_buf = Vec::new();
    for _ in 0..n_ref {
        let l_name = stream.read_u32_header("reference l_name")?;
        if l_name < 2 {
            return Err(Error::InvalidBamHeader(
                "reference sequence name length must be >= 2 (including NUL terminator)"
                    .to_string(),
            ));
        }
        if (l_name as usize) > limits.max_ref_name_bytes {
            return Err(Error::RefNameTooLong {
                limit: limits.max_ref_name_bytes,
            });
        }
        name_buf.resize(l_name as usize, 0);
        stream.read_exact_header(&mut name_buf, "reference name")?;
        if name_buf[l_name as usize - 1] != 0 {
            return Err(Error::InvalidBamHeader(
                "reference sequence name is missing trailing NUL byte".to_string(),
            ));
        }
        let raw_name = &name_buf[..l_name as usize - 1];
        if raw_name.contains(&0) {
            return Err(Error::InvalidBamHeader(
                "reference sequence name contains interior NUL byte".to_string(),
            ));
        }
        let name = std::str::from_utf8(raw_name)
            .map_err(|_| {
                Error::InvalidBamHeader("reference sequence name is not valid UTF-8".to_string())
            })?
            .to_string();
        let l_ref = stream.read_u32_header("reference l_ref")?;
        references.push(ReferenceStats {
            name,
            length: u64::from(l_ref),
            mapped: 0,
            unmapped: 0,
        });
    }

    // 4. Stream alignment records until clean EOF.
    let mut qc_pass = FlagStats::default();
    let mut qc_fail = FlagStats::default();
    let mut unplaced_unmapped: u64 = 0;
    let mut read_length = ReadLengthStats::default();
    let mut mapq_stats = MapqStats::default();
    let mut cigar_ops = CigarOpsStats::default();

    let mut record_index: u64 = 0;
    let mut read_name_buf = [0u8; 256];
    let n_ref_i64 = i64::from(n_ref);

    loop {
        let mut block_size_bytes = [0u8; 4];
        match stream.read_exact_or_eof(&mut block_size_bytes)? {
            Some(0) => break, // Clean EOF at record boundary; trailing BGZF EOF block consumed.
            Some(_) => {
                return Err(Error::TruncatedBamRecord {
                    record: record_index,
                })
            }
            None => {}
        }

        let block_size = u32::from_le_bytes(block_size_bytes);
        if block_size < 32 {
            return Err(Error::InvalidBamRecord {
                record: record_index,
                message: format!("block_size ({block_size}) is smaller than fixed 32-byte header"),
            });
        }

        let mut hdr = [0u8; 32];
        stream.read_exact_record(&mut hdr, record_index)?;

        let ref_id = i32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let _pos = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let l_read_name = hdr[8];
        let mapq = hdr[9];
        let _bin = u16::from_le_bytes([hdr[10], hdr[11]]);
        let n_cigar_op = u16::from_le_bytes([hdr[12], hdr[13]]);
        let flag = u16::from_le_bytes([hdr[14], hdr[15]]);
        let l_seq = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
        let next_ref_id = i32::from_le_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]);
        let _next_pos = i32::from_le_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]);
        let _tlen = i32::from_le_bytes([hdr[28], hdr[29], hdr[30], hdr[31]]);

        if ref_id < -1 || i64::from(ref_id) >= n_ref_i64 {
            return Err(Error::InvalidRefId {
                record: record_index,
                field: "ref_id",
                value: ref_id,
                reference_count: n_ref,
            });
        }
        if next_ref_id < -1 || i64::from(next_ref_id) >= n_ref_i64 {
            return Err(Error::InvalidRefId {
                record: record_index,
                field: "next_ref_id",
                value: next_ref_id,
                reference_count: n_ref,
            });
        }
        if l_read_name == 0 {
            return Err(Error::InvalidBamRecord {
                record: record_index,
                message: "l_read_name must be >= 1".to_string(),
            });
        }

        let l_read_name_u64 = u64::from(l_read_name);
        let cigar_bytes = u64::from(n_cigar_op) * 4;
        let l_seq_u64 = u64::from(l_seq);
        let seq_bytes = l_seq_u64.div_ceil(2);
        let qual_bytes = l_seq_u64;
        let min_block_size = 32u64
            .checked_add(l_read_name_u64)
            .and_then(|v| v.checked_add(cigar_bytes))
            .and_then(|v| v.checked_add(seq_bytes))
            .and_then(|v| v.checked_add(qual_bytes))
            .ok_or_else(|| Error::InvalidBamRecord {
                record: record_index,
                message: "variable section sizes overflowed u64".to_string(),
            })?;
        let block_size_u64 = u64::from(block_size);
        if min_block_size > block_size_u64 {
            return Err(Error::InvalidBamRecord {
                record: record_index,
                message: "variable sections exceed block_size".to_string(),
            });
        }
        let aux_bytes = block_size_u64 - min_block_size;

        // Read & validate NUL-terminated read name (never echoed in errors).
        let rn_len = l_read_name as usize;
        stream.read_exact_record(&mut read_name_buf[..rn_len], record_index)?;
        if read_name_buf[rn_len - 1] != 0 {
            return Err(Error::InvalidBamRecord {
                record: record_index,
                message: "read name is missing trailing NUL byte".to_string(),
            });
        }

        // Read CIGAR operations (with SAMv1 §4.2.2 CG:B,I long-CIGAR support)
        // and skip SEQ + QUAL + auxiliary bytes without heap allocation.
        if n_cigar_op == 2 && aux_bytes > 0 {
            let mut two = [0u8; 8];
            stream.read_exact_record(&mut two, record_index)?;
            let w0 = u32::from_le_bytes([two[0], two[1], two[2], two[3]]);
            let w1 = u32::from_le_bytes([two[4], two[5], two[6], two[7]]);
            if (w0 & 0xF) > 8 {
                return Err(Error::InvalidCigarOp {
                    record: record_index,
                    op: w0 & 0xF,
                });
            }
            if (w1 & 0xF) > 8 {
                return Err(Error::InvalidCigarOp {
                    record: record_index,
                    op: w1 & 0xF,
                });
            }
            let is_cg_sentinel = (w0 & 0xF) == 4 && (w0 >> 4) == l_seq && (w1 & 0xF) == 3;
            stream.skip_exact_record(seq_bytes + qual_bytes, record_index)?;
            if is_cg_sentinel {
                let used_cg =
                    scan_aux_for_cg_cigar(&mut stream, aux_bytes, &mut cigar_ops, record_index)?;
                if !used_cg {
                    cigar_ops.add_word(w0, record_index)?;
                    cigar_ops.add_word(w1, record_index)?;
                }
            } else {
                cigar_ops.add_word(w0, record_index)?;
                cigar_ops.add_word(w1, record_index)?;
                stream.skip_exact_record(aux_bytes, record_index)?;
            }
        } else {
            read_and_accumulate_cigar(
                &mut stream,
                u32::from(n_cigar_op),
                &mut cigar_ops,
                record_index,
            )?;
            stream.skip_exact_record(seq_bytes + qual_bytes + aux_bytes, record_index)?;
        }

        // Accumulate exact flagstat, idxstats, read-length, and MAPQ counters.
        if (flag & FLAG_QC_FAIL) != 0 {
            qc_fail.record(flag, mapq, ref_id, next_ref_id)?;
        } else {
            qc_pass.record(flag, mapq, ref_id, next_ref_id)?;
        }

        let is_mapped = (flag & FLAG_UNMAPPED) == 0;
        if ref_id >= 0 {
            let entry = &mut references[ref_id as usize];
            if is_mapped {
                inc(&mut entry.mapped)?;
            } else {
                inc(&mut entry.unmapped)?;
            }
        } else {
            inc(&mut unplaced_unmapped)?;
        }

        read_length.observe(l_seq_u64)?;
        if is_mapped {
            mapq_stats.observe_mapped(mapq)?;
        }

        record_index = record_index.checked_add(1).ok_or(Error::Overflow)?;
    }

    let bgzf_eof_present = stream.into_bgzf_eof_present();
    if config.require_bgzf_eof && !bgzf_eof_present {
        return Err(Error::MissingBgzfEof);
    }

    Ok(BamStats {
        header: HeaderSummary {
            bgzf_eof_present,
            header_text_bytes: u64::from(l_text),
            reference_count: u64::from(n_ref),
            sort_order,
        },
        qc_pass,
        qc_fail,
        references,
        unplaced_unmapped,
        read_length,
        mapq: mapq_stats,
        cigar_ops,
    })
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

    #[test]
    fn bgzf_tail_reader_tracks_rolling_window_across_arbitrary_chunks() {
        let mut payload = vec![0xAAu8; 50];
        payload.extend_from_slice(&BGZF_EOF_BLOCK);

        for chunk_size in [1usize, 3, 7, 13, 28, 29, 64, 256] {
            let mut reader = BgzfTailReader::new(payload.as_slice());
            let mut buf = vec![0u8; chunk_size];
            while reader.read(&mut buf).unwrap() > 0 {}
            assert!(reader.has_bgzf_eof(), "failed for chunk_size={chunk_size}");
        }

        let mut short_reader = BgzfTailReader::new(&BGZF_EOF_BLOCK[..27]);
        let mut buf = [0u8; 64];
        while short_reader.read(&mut buf).unwrap() > 0 {}
        assert!(!short_reader.has_bgzf_eof());
    }
}
