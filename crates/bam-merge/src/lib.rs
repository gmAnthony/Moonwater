//! Moonwater Microtool: `moonwater.bam-merge`
//! Version: `0.1.0`
//! Contract: `specs/tools/bam-merge-v1.md` (ADR-0038)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter reusing `moonwater-bamio` (ADR-0004/ADR-0012/ADR-0031
//! pure-Rust `flate2` / `miniz_oxide` + `crc32fast`, 0 new external crates,
//! `#![forbid(unsafe_code)]`, 0 WASM host imports).
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! Scientific validation: `not-provided`.

#![forbid(unsafe_code)]

use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use moonwater_bamio::{
    encode_record_into, BamError, BamHeader, BamReader, BamRecordBuf, BamRecordWriteRef, BamWriter,
    PushBamDecoder, PushBamError,
};

pub use moonwater_bamio::{
    Limits as BamIoLimits, ReferenceSeq, BGZF_EOF_BLOCK, BGZF_MAX_BLOCK_SIZE,
    DEFAULT_COMPRESSION_LEVEL, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES,
    DEFAULT_MAX_REFERENCES, DEFAULT_MAX_REF_NAME_BYTES, DEFAULT_THREADS, MAX_COMPRESSION_LEVEL,
};

/// Default maximum merge fan-in per pass before triggering contiguous-group multi-pass spill (`64`).
pub const DEFAULT_MAX_MERGE_FAN_IN: usize = 64;

/// Minimum legal merge fan-in (`2`).
pub const MIN_MERGE_FAN_IN: usize = 2;

/// Default maximum active temporary spill bytes (`16 GiB`).
pub const DEFAULT_MAX_SPILL_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// Default temporary spill BGZF compression level (`1`).
pub const DEFAULT_SPILL_COMPRESSION_LEVEL: u32 = 1;

/// Maximum permitted temporary spill BGZF compression level (`1`).
pub const MAX_SPILL_COMPRESSION_LEVEL: u32 = 1;

/// Default maximum variadic shard items permitted (`100,000`).
pub const DEFAULT_MAX_ITEMS: u64 = 100_000;

/// Compressed output flush threshold in demand-paged merge mode (`64 KiB`).
const DEMAND_OUTPUT_FLUSH_BYTES: usize = 64 * 1024;

// ============================================================================
// Scientific Configuration (`schema.moonwater.bam-merge.v1`)
// ============================================================================

/// Alignment sort order for `bam-merge` and `bam-sort` (ADR-0038).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortOrder {
    /// SAMv1 §1.3 coordinate order: `(ref_id_rank, pos)` with `ref_id == -1` placed last.
    #[default]
    Coordinate,
    /// SAMv1 queryname order governed by [`QuerynameOrder`].
    Queryname,
}

impl SortOrder {
    pub const fn as_str(self) -> &'static str {
        match self {
            SortOrder::Coordinate => "coordinate",
            SortOrder::Queryname => "queryname",
        }
    }

    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "coordinate" => Some(SortOrder::Coordinate),
            "queryname" => Some(SortOrder::Queryname),
            _ => None,
        }
    }
}

/// Queryname comparison order when [`SortOrder::Queryname`] is active (ADR-0038 §4 #3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QuerynameOrder {
    /// SAMv1 `SS:queryname:natural` (`samtools` `strnum_cmp` numeric-run order).
    #[default]
    Natural,
    /// Strict unsigned UTF-8 byte order (`SS:queryname:lexicographical`).
    Lexicographical,
}

impl QuerynameOrder {
    pub const fn as_str(self) -> &'static str {
        match self {
            QuerynameOrder::Natural => "natural",
            QuerynameOrder::Lexicographical => "lexicographical",
        }
    }

    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "natural" => Some(QuerynameOrder::Natural),
            "lexicographical" => Some(QuerynameOrder::Lexicographical),
            _ => None,
        }
    }
}

/// Reference sequence dictionary (`@SQ`) validation policy across merged shards.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RefDictPolicy {
    /// Require exact `@SQ` `(SN, LN)` equality and identical `ref_id` ordering across all shards.
    #[default]
    Strict,
}

impl RefDictPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            RefDictPolicy::Strict => "strict",
        }
    }

    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "strict" => Some(RefDictPolicy::Strict),
            _ => None,
        }
    }
}

/// `@RG` header collision policy across merged shards.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RgCollisionPolicy {
    /// Deduplicate byte-identical `@RG` lines and fail closed on same `@RG ID:` with differing fields.
    #[default]
    Reject,
}

impl RgCollisionPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            RgCollisionPolicy::Reject => "reject",
        }
    }

    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "reject" => Some(RgCollisionPolicy::Reject),
            _ => None,
        }
    }
}

/// `@PG` header collision policy across merged shards.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PgCollisionPolicy {
    /// Deduplicate byte-identical `@PG` lines and suffix colliding `@PG ID:` entries with `.s<shard_idx>`.
    #[default]
    DeduplicateOrSuffix,
}

impl PgCollisionPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            PgCollisionPolicy::DeduplicateOrSuffix => "deduplicate_or_suffix",
        }
    }

    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "deduplicate_or_suffix" => Some(PgCollisionPolicy::DeduplicateOrSuffix),
            _ => None,
        }
    }
}

/// Explicit scientific configuration for `moonwater.bam-merge` (`schema.moonwater.bam-merge.v1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub sort_order: SortOrder,
    pub queryname_order: QuerynameOrder,
    pub ref_dict_policy: RefDictPolicy,
    pub rg_collision_policy: RgCollisionPolicy,
    pub pg_collision_policy: PgCollisionPolicy,
    pub compression_level: u32,
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            sort_order: SortOrder::Coordinate,
            queryname_order: QuerynameOrder::Natural,
            ref_dict_policy: RefDictPolicy::Strict,
            rg_collision_policy: RgCollisionPolicy::Reject,
            pg_collision_policy: PgCollisionPolicy::DeduplicateOrSuffix,
            compression_level: DEFAULT_COMPRESSION_LEVEL,
            require_bgzf_eof: false,
        }
    }
}

impl Config {
    /// Validate scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.compression_level > MAX_COMPRESSION_LEVEL {
            return Err(Error::InvalidConfig(format!(
                "compressionLevel {} exceeds maximum {MAX_COMPRESSION_LEVEL}",
                self.compression_level
            )));
        }
        Ok(())
    }
}

/// Defensive execution limits for `moonwater.bam-merge` (never alter scientific output bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_decompressed_bytes: u64,
    pub max_references: u32,
    pub max_ref_name_bytes: usize,
    pub max_header_text_bytes: usize,
    pub max_merge_fan_in: usize,
    pub max_spill_bytes: u64,
    pub spill_compression_level: u32,
    pub max_items: u64,
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_merge_fan_in: DEFAULT_MAX_MERGE_FAN_IN,
            max_spill_bytes: DEFAULT_MAX_SPILL_BYTES,
            spill_compression_level: DEFAULT_SPILL_COMPRESSION_LEVEL,
            max_items: DEFAULT_MAX_ITEMS,
            threads: DEFAULT_THREADS,
        }
    }
}

impl Limits {
    pub const fn new(max_decompressed_bytes: u64) -> Self {
        Self {
            max_decompressed_bytes,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_merge_fan_in: DEFAULT_MAX_MERGE_FAN_IN,
            max_spill_bytes: DEFAULT_MAX_SPILL_BYTES,
            spill_compression_level: DEFAULT_SPILL_COMPRESSION_LEVEL,
            max_items: DEFAULT_MAX_ITEMS,
            threads: DEFAULT_THREADS,
        }
    }

    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }

    pub const fn with_max_merge_fan_in(mut self, max_merge_fan_in: usize) -> Self {
        self.max_merge_fan_in = max_merge_fan_in;
        self
    }

    pub const fn with_max_spill_bytes(mut self, max_spill_bytes: u64) -> Self {
        self.max_spill_bytes = max_spill_bytes;
        self
    }

    pub const fn with_spill_compression_level(mut self, level: u32) -> Self {
        self.spill_compression_level = level;
        self
    }

    pub const fn with_max_items(mut self, max_items: u64) -> Self {
        self.max_items = max_items;
        self
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.max_merge_fan_in < MIN_MERGE_FAN_IN {
            return Err(Error::InvalidConfig(format!(
                "maxMergeFanIn {} must be >= {MIN_MERGE_FAN_IN}",
                self.max_merge_fan_in
            )));
        }
        if self.spill_compression_level > MAX_SPILL_COMPRESSION_LEVEL {
            return Err(Error::InvalidConfig(format!(
                "spillCompressionLevel {} out of range (expected 0..={MAX_SPILL_COMPRESSION_LEVEL})",
                self.spill_compression_level
            )));
        }
        if self.threads == 0 {
            return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
        }
        if self.max_items == 0 {
            return Err(Error::InvalidConfig("maxItems must be >= 1".to_string()));
        }
        Ok(())
    }

    pub fn to_bamio_limits(&self) -> BamIoLimits {
        BamIoLimits {
            max_decompressed_bytes: self.max_decompressed_bytes,
            max_references: self.max_references,
            max_ref_name_bytes: self.max_ref_name_bytes,
            max_header_text_bytes: self.max_header_text_bytes,
            threads: self.threads,
        }
    }
}

/// Summary metrics returned by merge operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeStats {
    pub shards_merged: usize,
    pub records_written: u64,
    pub merge_passes: usize,
}

// ============================================================================
// Structured PHI-Safe Errors (ADR-0010 / ADR-0038)
// ============================================================================

/// Structured PHI-safe error returned by `moonwater.bam-merge`.
///
/// Error messages never echo read names (`QNAME`), sequences (`SEQ`), quality
/// scores (`QUAL`), reference names, `@RG`/`@PG`/`@CO` values, or auxiliary
/// tag payloads.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    TooFewInputItems,
    UnterminatedStreamItem,
    InvalidBgzf {
        shard: usize,
        message: String,
    },
    InvalidBam {
        shard: usize,
        message: String,
        record: Option<u64>,
    },
    MissingBgzfEof {
        shard: usize,
    },
    HeaderSqMismatch {
        shard: usize,
        message: String,
    },
    HeaderReadGroupConflict {
        shard: usize,
    },
    HeaderSortOrderMismatch {
        shard: usize,
    },
    UnsortedBam {
        shard: usize,
        record: u64,
    },
    TruncatedInput {
        shard: usize,
        message: String,
    },
    SpillLimitExceeded {
        limit: u64,
    },
    LimitExceeded {
        message: String,
    },
    Overflow,
    Io(io::Error),
}

impl Error {
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::TooFewInputItems => "too_few_input_items",
            Error::UnterminatedStreamItem => "unterminated_stream_item",
            Error::InvalidBgzf { .. } => "invalid_bgzf",
            Error::InvalidBam { .. } => "invalid_bam",
            Error::MissingBgzfEof { .. } => "missing_bgzf_eof",
            Error::HeaderSqMismatch { .. } => "header_sq_mismatch",
            Error::HeaderReadGroupConflict { .. } => "header_read_group_conflict",
            Error::HeaderSortOrderMismatch { .. } => "header_sort_order_mismatch",
            Error::UnsortedBam { .. } => "unsorted_bam",
            Error::TruncatedInput { .. } => "truncated_input",
            Error::SpillLimitExceeded { .. } => "spill_limit_exceeded",
            Error::LimitExceeded { .. } => "limit_exceeded",
            Error::Overflow => "overflow",
            Error::Io(_) => "io_error",
        }
    }

    pub const fn record_index(&self) -> Option<u64> {
        match self {
            Error::UnsortedBam { record, .. } => Some(*record),
            Error::InvalidBam { record, .. } => *record,
            _ => None,
        }
    }

    pub const fn is_limit(&self) -> bool {
        matches!(
            self,
            Error::SpillLimitExceeded { .. } | Error::LimitExceeded { .. } | Error::Overflow
        )
    }

    /// Contract CLI exit code (`1` = I/O, `2` = invalid input, `3` = invalid config, `4` = limit).
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::Io(_) => 1,
            Error::InvalidConfig(_) | Error::TooFewInputItems | Error::UnterminatedStreamItem => 3,
            Error::SpillLimitExceeded { .. } | Error::LimitExceeded { .. } | Error::Overflow => 4,
            Error::InvalidBgzf { .. }
            | Error::InvalidBam { .. }
            | Error::MissingBgzfEof { .. }
            | Error::HeaderSqMismatch { .. }
            | Error::HeaderReadGroupConflict { .. }
            | Error::HeaderSortOrderMismatch { .. }
            | Error::UnsortedBam { .. }
            | Error::TruncatedInput { .. } => 2,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid configuration: {msg}"),
            Error::TooFewInputItems => write!(f, "bam-merge requires at least 1 input BAM shard"),
            Error::UnterminatedStreamItem => write!(
                f,
                "cannot finish bam-merge while an input BAM shard is still open"
            ),
            Error::InvalidBgzf { shard, message } => {
                write!(f, "shardIndex {shard}: invalid BGZF/gzip stream: {message}")
            }
            Error::InvalidBam {
                shard,
                message,
                record,
            } => match record {
                Some(rec) => write!(
                    f,
                    "shardIndex {shard}, recordIndex {rec}: invalid BAM stream: {message}"
                ),
                None => write!(f, "shardIndex {shard}: invalid BAM stream: {message}"),
            },
            Error::MissingBgzfEof { shard } => write!(
                f,
                "shardIndex {shard}: missing trailing 28-byte SAMv1 BGZF EOF marker"
            ),
            Error::HeaderSqMismatch { shard, message } => write!(
                f,
                "shardIndex {shard}: @SQ reference dictionary mismatch: {message}"
            ),
            Error::HeaderReadGroupConflict { shard } => write!(
                f,
                "shardIndex {shard}: conflicting @RG header line for an existing read-group ID"
            ),
            Error::HeaderSortOrderMismatch { shard } => write!(
                f,
                "shardIndex {shard}: @HD SO header tag contradicts configured merge sortOrder"
            ),
            Error::UnsortedBam { shard, record } => write!(
                f,
                "shardIndex {shard}, recordIndex {record}: out-of-order alignment record violates configured sortOrder"
            ),
            Error::TruncatedInput { shard, message } => {
                write!(f, "shardIndex {shard}: truncated input: {message}")
            }
            Error::SpillLimitExceeded { limit } => {
                write!(f, "temporary spill storage exceeded maxSpillBytes ({limit} bytes)")
            }
            Error::LimitExceeded { message } => write!(f, "execution limit exceeded: {message}"),
            Error::Overflow => write!(f, "exact integer counter overflowed"),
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

impl From<SpillError> for Error {
    fn from(err: SpillError) -> Self {
        match err {
            SpillError::LimitExceeded { limit } => Error::SpillLimitExceeded { limit },
            SpillError::Io(io_err) => Error::Io(io_err),
        }
    }
}

/// Format an [`Error`] as canonical compact Error Contract v2 JSON (`ADR-0010`).
pub fn format_error_json(err: &Error) -> String {
    let mut out = String::new();
    out.push_str("{\"kind\":");
    push_json_string(&mut out, err.kind_name());
    out.push_str(",\"message\":");
    push_json_string(&mut out, &err.to_string());
    if let Some(record) = err.record_index() {
        use std::fmt::Write as _;
        let _ = write!(out, ",\"record\":{record}");
    }
    out.push('}');
    out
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
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn map_bam_error(shard: usize, err: BamError) -> Error {
    match err {
        BamError::InvalidGzip(msg) => Error::InvalidBgzf {
            shard,
            message: msg,
        },
        BamError::MissingBgzfEof => Error::MissingBgzfEof { shard },
        BamError::TruncatedBamHeader(msg) => Error::TruncatedInput {
            shard,
            message: msg,
        },
        BamError::TruncatedBamRecord { record } => Error::TruncatedInput {
            shard,
            message: format!("truncated BAM record {record}"),
        },
        BamError::InvalidBamMagic(msg) | BamError::InvalidRefName(msg) => Error::InvalidBam {
            shard,
            message: msg,
            record: None,
        },
        BamError::InvalidRecordFraming { record, message }
        | BamError::InvalidReadName { record, message } => Error::InvalidBam {
            shard,
            message,
            record: Some(record),
        },
        BamError::InvalidRefId { record, .. }
        | BamError::InvalidCigarOp { record, .. }
        | BamError::InvalidAuxData { record } => Error::InvalidBam {
            shard,
            message: err.to_string(),
            record: Some(record),
        },
        BamError::DecompressedTooLarge { .. }
        | BamError::HeaderTextTooLarge { .. }
        | BamError::TooManyReferences { .. }
        | BamError::RefNameTooLong { .. } => Error::LimitExceeded {
            message: err.to_string(),
        },
        BamError::Overflow => Error::Overflow,
        BamError::Io(io_err) => {
            if let Some(limit) = extract_spill_limit_error(&io_err) {
                Error::SpillLimitExceeded { limit }
            } else {
                Error::Io(io_err)
            }
        }
    }
}

// ============================================================================
// Exact SAMv1 Comparators (`coord` & `strnum_cmp`)
// ============================================================================

/// Map BAM `ref_id` to unsigned coordinate rank (`ref_id >= 0 => ref_id as u32`, `-1 => u32::MAX`).
#[inline]
pub const fn coord_ref_rank(ref_id: i32) -> u32 {
    if ref_id < 0 {
        u32::MAX
    } else {
        ref_id as u32
    }
}

/// Compare two SAMv1 §1.3 coordinate keys `(ref_id, pos)`.
#[inline]
pub fn compare_coord(ref_id_a: i32, pos_a: i32, ref_id_b: i32, pos_b: i32) -> Ordering {
    (coord_ref_rank(ref_id_a), pos_a).cmp(&(coord_ref_rank(ref_id_b), pos_b))
}

/// Exact SAMv1 `SS:queryname:natural` (`strnum_cmp`) comparator.
///
/// Compares byte-by-byte; when both current bytes are ASCII digits (`0..=9`),
/// skips leading `'0'`s in each numeric run, compares the remaining non-zero
/// digit runs by length first and then byte-by-byte, and continues after both
/// numeric runs when numerically equal.
pub fn strnum_cmp(a: &[u8], b: &[u8]) -> Ordering {
    let mut i = 0usize;
    let mut j = 0usize;
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            while i < a.len() && a[i] == b'0' {
                i += 1;
            }
            while j < b.len() && b[j] == b'0' {
                j += 1;
            }
            let start_i = i;
            let start_j = j;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let run_a = &a[start_i..i];
            let run_b = &b[start_j..j];
            match run_a.len().cmp(&run_b.len()) {
                Ordering::Equal => {
                    let ord = run_a.cmp(run_b);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                ord => return ord,
            }
        } else {
            match a[i].cmp(&b[j]) {
                Ordering::Equal => {
                    i += 1;
                    j += 1;
                }
                ord => return ord,
            }
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

/// Compare two queryname slices under [`QuerynameOrder`].
#[inline]
pub fn compare_qname(a: &[u8], b: &[u8], order: QuerynameOrder) -> Ordering {
    match order {
        QuerynameOrder::Natural => strnum_cmp(a, b),
        QuerynameOrder::Lexicographical => a.cmp(b),
    }
}

/// Owned sort key extracted from a BAM alignment record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SortKey {
    Coordinate { ref_id: i32, pos: i32 },
    Queryname(Vec<u8>),
}

impl SortKey {
    pub fn from_record(rec: &BamRecordBuf, sort_order: SortOrder) -> Self {
        match sort_order {
            SortOrder::Coordinate => SortKey::Coordinate {
                ref_id: rec.ref_id(),
                pos: rec.pos(),
            },
            SortOrder::Queryname => SortKey::Queryname(rec.read_name_bytes().to_vec()),
        }
    }

    pub fn cmp_with(&self, other: &Self, queryname_order: QuerynameOrder) -> Ordering {
        match (self, other) {
            (
                SortKey::Coordinate {
                    ref_id: r1,
                    pos: p1,
                },
                SortKey::Coordinate {
                    ref_id: r2,
                    pos: p2,
                },
            ) => compare_coord(*r1, *p1, *r2, *p2),
            (SortKey::Queryname(a), SortKey::Queryname(b)) => compare_qname(a, b, queryname_order),
            (SortKey::Coordinate { .. }, SortKey::Queryname(_)) => Ordering::Less,
            (SortKey::Queryname(_), SortKey::Coordinate { .. }) => Ordering::Greater,
        }
    }
}

// ============================================================================
// SpillStore Trait + MemorySpillStore + FsSpillStore (ADR-0038 §3.3)
// ============================================================================

/// Error returned by [`SpillStore`] implementations.
#[derive(Debug)]
pub enum SpillError {
    /// Total active temporary spill bytes exceeded `maxSpillBytes`.
    LimitExceeded { limit: u64 },
    /// Underlying host I/O error.
    Io(io::Error),
}

impl fmt::Display for SpillError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpillError::LimitExceeded { limit } => {
                write!(f, "spill storage exceeded maxSpillBytes ({limit} bytes)")
            }
            SpillError::Io(err) => write!(f, "spill I/O error: {err}"),
        }
    }
}

impl std::error::Error for SpillError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SpillError::Io(err) => Some(err),
            SpillError::LimitExceeded { .. } => None,
        }
    }
}

/// Internal marker payload embedded inside `io::Error` when a spill writer hits `maxSpillBytes`.
#[derive(Debug)]
struct SpillLimitMarker {
    limit: u64,
}

impl fmt::Display for SpillLimitMarker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "temporary spill storage exceeded maxSpillBytes ({} bytes)",
            self.limit
        )
    }
}

impl std::error::Error for SpillLimitMarker {}

fn spill_limit_io_error(limit: u64) -> io::Error {
    io::Error::other(SpillLimitMarker { limit })
}

/// Inspect an `io::Error` to see if it originated from a [`SpillStore`] byte-budget breach.
pub fn extract_spill_limit_error(err: &io::Error) -> Option<u64> {
    err.get_ref()
        .and_then(|e| e.downcast_ref::<SpillLimitMarker>())
        .map(|m| m.limit)
}

/// Pure trait abstracting temporary sorted-run storage for external sort and multi-pass merge.
pub trait SpillStore {
    type Handle: Clone + Eq;
    type Writer: Write;
    type Reader: Read;

    fn create_run(&mut self) -> Result<Self::Writer, SpillError>;
    fn finish_run(&mut self, writer: Self::Writer) -> Result<Self::Handle, SpillError>;
    fn open_run(&self, handle: &Self::Handle) -> Result<Self::Reader, SpillError>;
    fn remove_run(&mut self, handle: &Self::Handle) -> Result<(), SpillError>;
    fn active_bytes(&self) -> u64;
    fn peak_bytes(&self) -> u64;
}

/// Opaque handle for [`MemorySpillStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MemorySpillHandle(u64);

/// Budget-checked writer for [`MemorySpillStore`].
pub struct MemorySpillWriter {
    buf: Vec<u8>,
    remaining_budget: u64,
    limit: u64,
    budget_exceeded: bool,
}

impl Write for MemorySpillWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let next = (self.buf.len() as u64).checked_add(data.len() as u64);
        match next {
            Some(total) if total <= self.remaining_budget => {
                self.buf.extend_from_slice(data);
                Ok(data.len())
            }
            _ => {
                self.budget_exceeded = true;
                Err(spill_limit_io_error(self.limit))
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Bounded in-memory [`SpillStore`] for WASI, tests, and WASM fallback execution.
pub struct MemorySpillStore {
    runs: BTreeMap<u64, Vec<u8>>,
    next_id: u64,
    max_spill_bytes: u64,
    active_bytes: u64,
    peak_bytes: u64,
}

impl MemorySpillStore {
    pub fn new(max_spill_bytes: u64) -> Self {
        Self {
            runs: BTreeMap::new(),
            next_id: 1,
            max_spill_bytes,
            active_bytes: 0,
            peak_bytes: 0,
        }
    }
}

impl SpillStore for MemorySpillStore {
    type Handle = MemorySpillHandle;
    type Writer = MemorySpillWriter;
    type Reader = Cursor<Vec<u8>>;

    fn create_run(&mut self) -> Result<Self::Writer, SpillError> {
        let remaining_budget = self.max_spill_bytes.saturating_sub(self.active_bytes);
        Ok(MemorySpillWriter {
            buf: Vec::new(),
            remaining_budget,
            limit: self.max_spill_bytes,
            budget_exceeded: false,
        })
    }

    fn finish_run(&mut self, writer: Self::Writer) -> Result<Self::Handle, SpillError> {
        if writer.budget_exceeded {
            return Err(SpillError::LimitExceeded {
                limit: self.max_spill_bytes,
            });
        }
        let len = writer.buf.len() as u64;
        let next_active = self
            .active_bytes
            .checked_add(len)
            .ok_or(SpillError::LimitExceeded {
                limit: self.max_spill_bytes,
            })?;
        if next_active > self.max_spill_bytes {
            return Err(SpillError::LimitExceeded {
                limit: self.max_spill_bytes,
            });
        }
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| SpillError::Io(io::Error::other("spill run ID counter overflowed")))?;
        self.runs.insert(id, writer.buf);
        self.active_bytes = next_active;
        if self.active_bytes > self.peak_bytes {
            self.peak_bytes = self.active_bytes;
        }
        Ok(MemorySpillHandle(id))
    }

    fn open_run(&self, handle: &Self::Handle) -> Result<Self::Reader, SpillError> {
        let bytes = self.runs.get(&handle.0).ok_or_else(|| {
            SpillError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "spill run handle not found",
            ))
        })?;
        Ok(Cursor::new(bytes.clone()))
    }

    fn remove_run(&mut self, handle: &Self::Handle) -> Result<(), SpillError> {
        if let Some(bytes) = self.runs.remove(&handle.0) {
            self.active_bytes = self.active_bytes.saturating_sub(bytes.len() as u64);
        }
        Ok(())
    }

    fn active_bytes(&self) -> u64 {
        self.active_bytes
    }

    fn peak_bytes(&self) -> u64 {
        self.peak_bytes
    }
}

/// Opaque handle for [`FsSpillStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FsSpillHandle(u64);

/// Budget-checked RAII temporary file writer for [`FsSpillStore`].
pub struct FsSpillWriter {
    run_id: u64,
    path: PathBuf,
    inner: Option<BufWriter<File>>,
    written: u64,
    remaining_budget: u64,
    limit: u64,
    budget_exceeded: bool,
    finished: bool,
}

impl Write for FsSpillWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let next = self.written.checked_add(data.len() as u64);
        match next {
            Some(total) if total <= self.remaining_budget => {
                let inner = self
                    .inner
                    .as_mut()
                    .ok_or_else(|| io::Error::other("spill writer already finalized"))?;
                let n = inner.write(data)?;
                self.written += n as u64;
                Ok(n)
            }
            _ => {
                self.budget_exceeded = true;
                Err(spill_limit_io_error(self.limit))
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(inner) = self.inner.as_mut() {
            inner.flush()?;
        }
        Ok(())
    }
}

impl Drop for FsSpillWriter {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.inner.take();
            let _ = fs::remove_file(&self.path);
        }
    }
}

static FS_SPILL_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Native filesystem [`SpillStore`] with private process-scoped temp directory,
/// opaque PHI-safe filenames (`mw-run-000001.tmp`), `maxSpillBytes` accounting,
/// and unconditional RAII cleanup on [`Drop`].
pub struct FsSpillStore {
    dir_path: PathBuf,
    run_sizes: BTreeMap<u64, u64>,
    next_id: u64,
    max_spill_bytes: u64,
    active_bytes: u64,
    peak_bytes: u64,
}

impl FsSpillStore {
    /// Create a new private temporary spill directory under `temp_dir` (or OS temp dir).
    pub fn new(temp_dir: Option<&Path>, max_spill_bytes: u64) -> Result<Self, SpillError> {
        let base = match temp_dir {
            Some(dir) => dir.to_path_buf(),
            None => std::env::temp_dir(),
        };
        fs::create_dir_all(&base).map_err(SpillError::Io)?;

        #[cfg(not(target_arch = "wasm32"))]
        let pid = std::process::id();
        #[cfg(target_arch = "wasm32")]
        let pid: u32 = 0;

        for _ in 0..10_000 {
            let seq = FS_SPILL_DIR_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let candidate = base.join(format!("moonwater-spill-{pid}-{seq:06}"));
            match fs::create_dir(&candidate) {
                Ok(()) => {
                    return Ok(Self {
                        dir_path: candidate,
                        run_sizes: BTreeMap::new(),
                        next_id: 1,
                        max_spill_bytes,
                        active_bytes: 0,
                        peak_bytes: 0,
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(SpillError::Io(err)),
            }
        }

        Err(SpillError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "unable to allocate unique temporary spill directory",
        )))
    }

    /// Path to the private temporary directory managed by this spill store.
    pub fn dir_path(&self) -> &Path {
        &self.dir_path
    }

    fn run_path(&self, id: u64) -> PathBuf {
        self.dir_path.join(format!("mw-run-{id:06}.tmp"))
    }
}

impl SpillStore for FsSpillStore {
    type Handle = FsSpillHandle;
    type Writer = FsSpillWriter;
    type Reader = BufReader<File>;

    fn create_run(&mut self) -> Result<Self::Writer, SpillError> {
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| SpillError::Io(io::Error::other("spill run ID counter overflowed")))?;
        let path = self.run_path(id);
        let file = File::create(&path).map_err(SpillError::Io)?;
        let remaining_budget = self.max_spill_bytes.saturating_sub(self.active_bytes);
        Ok(FsSpillWriter {
            run_id: id,
            path,
            inner: Some(BufWriter::with_capacity(64 * 1024, file)),
            written: 0,
            remaining_budget,
            limit: self.max_spill_bytes,
            budget_exceeded: false,
            finished: false,
        })
    }

    fn finish_run(&mut self, mut writer: Self::Writer) -> Result<Self::Handle, SpillError> {
        if writer.budget_exceeded {
            return Err(SpillError::LimitExceeded {
                limit: self.max_spill_bytes,
            });
        }
        if let Some(mut inner) = writer.inner.take() {
            inner.flush().map_err(SpillError::Io)?;
        }
        let next_active =
            self.active_bytes
                .checked_add(writer.written)
                .ok_or(SpillError::LimitExceeded {
                    limit: self.max_spill_bytes,
                })?;
        if next_active > self.max_spill_bytes {
            return Err(SpillError::LimitExceeded {
                limit: self.max_spill_bytes,
            });
        }
        writer.finished = true;
        self.run_sizes.insert(writer.run_id, writer.written);
        self.active_bytes = next_active;
        if self.active_bytes > self.peak_bytes {
            self.peak_bytes = self.active_bytes;
        }
        Ok(FsSpillHandle(writer.run_id))
    }

    fn open_run(&self, handle: &Self::Handle) -> Result<Self::Reader, SpillError> {
        if !self.run_sizes.contains_key(&handle.0) {
            return Err(SpillError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "spill run handle not found",
            )));
        }
        let file = File::open(self.run_path(handle.0)).map_err(SpillError::Io)?;
        Ok(BufReader::with_capacity(64 * 1024, file))
    }

    fn remove_run(&mut self, handle: &Self::Handle) -> Result<(), SpillError> {
        if let Some(bytes) = self.run_sizes.remove(&handle.0) {
            self.active_bytes = self.active_bytes.saturating_sub(bytes);
            match fs::remove_file(self.run_path(handle.0)) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(SpillError::Io(err)),
            }
        }
        Ok(())
    }

    fn active_bytes(&self) -> u64 {
        self.active_bytes
    }

    fn peak_bytes(&self) -> u64 {
        self.peak_bytes
    }
}

impl Drop for FsSpillStore {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir_path);
    }
}

// ============================================================================
// Header Validation & Canonical Header Merging (ADR-0038 §3.1)
// ============================================================================

/// Build the canonical `@HD` header line for the given sort settings.
pub fn canonical_hd_line(sort_order: SortOrder, queryname_order: QuerynameOrder) -> String {
    match sort_order {
        SortOrder::Coordinate => "@HD\tVN:1.6\tSO:coordinate".to_string(),
        SortOrder::Queryname => format!(
            "@HD\tVN:1.6\tSO:queryname\tSS:queryname:{}",
            queryname_order.as_str()
        ),
    }
}

/// Build a minimal valid SAM header text for ephemeral intermediate spill files.
fn minimal_spill_header_text(
    sort_order: SortOrder,
    queryname_order: QuerynameOrder,
    references: &[ReferenceSeq],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(canonical_hd_line(sort_order, queryname_order).as_bytes());
    out.push(b'\n');
    for r in references {
        out.extend_from_slice(b"@SQ\tSN:");
        out.extend_from_slice(r.name.as_bytes());
        out.extend_from_slice(b"\tLN:");
        out.extend_from_slice(r.length.to_string().as_bytes());
        out.push(b'\n');
    }
    out
}

fn validate_shard_sort_order(
    shard: usize,
    header_so: Option<&str>,
    target: SortOrder,
) -> Result<(), Error> {
    let Some(so) = header_so else {
        return Ok(());
    };
    let compatible = match target {
        SortOrder::Coordinate => matches!(so, "coordinate" | "unknown"),
        SortOrder::Queryname => matches!(so, "queryname" | "unknown"),
    };
    if compatible {
        Ok(())
    } else {
        Err(Error::HeaderSortOrderMismatch { shard })
    }
}

fn extract_tag_value<'a>(line: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    for field in line.split(|&b| b == b'\t').skip(1) {
        if let Some(val) = field.strip_prefix(prefix) {
            return Some(val);
        }
    }
    None
}

fn rewrite_pg_line(line: &[u8], new_id: &[u8], pp_renames: &BTreeMap<Vec<u8>, Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len() + 16);
    for (idx, field) in line.split(|&b| b == b'\t').enumerate() {
        if idx > 0 {
            out.push(b'\t');
        }
        if idx > 0 && field.starts_with(b"ID:") {
            out.extend_from_slice(b"ID:");
            out.extend_from_slice(new_id);
        } else if idx > 0 && field.starts_with(b"PP:") {
            let orig_pp = &field[3..];
            out.extend_from_slice(b"PP:");
            if let Some(mapped) = pp_renames.get(orig_pp) {
                out.extend_from_slice(mapped);
            } else {
                out.extend_from_slice(orig_pp);
            }
        } else {
            out.extend_from_slice(field);
        }
    }
    out
}

fn rewrite_pg_pp_only(line: &[u8], pp_renames: &BTreeMap<Vec<u8>, Vec<u8>>) -> Vec<u8> {
    if pp_renames.is_empty() {
        return line.to_vec();
    }
    let mut out = Vec::with_capacity(line.len() + 8);
    for (idx, field) in line.split(|&b| b == b'\t').enumerate() {
        if idx > 0 {
            out.push(b'\t');
        }
        if idx > 0 && field.starts_with(b"PP:") {
            let orig_pp = &field[3..];
            out.extend_from_slice(b"PP:");
            if let Some(mapped) = pp_renames.get(orig_pp) {
                out.extend_from_slice(mapped);
            } else {
                out.extend_from_slice(orig_pp);
            }
        } else {
            out.extend_from_slice(field);
        }
    }
    out
}

/// Deterministic incremental SAM/BAM header validator & merger across shards `0..K-1`.
pub struct HeaderMerger {
    sort_order: SortOrder,
    queryname_order: QuerynameOrder,
    references: Option<Vec<ReferenceSeq>>,
    sq_lines: Vec<Vec<u8>>,
    rg_by_id: BTreeMap<Vec<u8>, Vec<u8>>,
    rg_seen_exact: BTreeSet<Vec<u8>>,
    rg_lines: Vec<Vec<u8>>,
    pg_by_id: BTreeMap<Vec<u8>, Vec<u8>>,
    pg_seen_exact: BTreeSet<Vec<u8>>,
    pg_lines: Vec<Vec<u8>>,
    co_seen: BTreeSet<Vec<u8>>,
    co_lines: Vec<Vec<u8>>,
    other_seen: BTreeSet<Vec<u8>>,
    other_lines: Vec<Vec<u8>>,
}

impl HeaderMerger {
    pub fn new(config: &Config) -> Self {
        Self {
            sort_order: config.sort_order,
            queryname_order: config.queryname_order,
            references: None,
            sq_lines: Vec::new(),
            rg_by_id: BTreeMap::new(),
            rg_seen_exact: BTreeSet::new(),
            rg_lines: Vec::new(),
            pg_by_id: BTreeMap::new(),
            pg_seen_exact: BTreeSet::new(),
            pg_lines: Vec::new(),
            co_seen: BTreeSet::new(),
            co_lines: Vec::new(),
            other_seen: BTreeSet::new(),
            other_lines: Vec::new(),
        }
    }

    /// Validate and incorporate shard `shard_idx`'s parsed [`BamHeader`].
    pub fn add_shard_header(&mut self, shard_idx: usize, header: &BamHeader) -> Result<(), Error> {
        validate_shard_sort_order(shard_idx, header.sort_order.as_deref(), self.sort_order)?;

        match &self.references {
            None => {
                self.references = Some(header.references.clone());
            }
            Some(expected_refs) => {
                if expected_refs.len() != header.references.len() {
                    return Err(Error::HeaderSqMismatch {
                        shard: shard_idx,
                        message: format!(
                            "reference sequence count {} does not match shard 0 count {}",
                            header.references.len(),
                            expected_refs.len()
                        ),
                    });
                }
                for (ref_idx, (a, b)) in expected_refs.iter().zip(&header.references).enumerate() {
                    if a.name != b.name || a.length != b.length {
                        return Err(Error::HeaderSqMismatch {
                            shard: shard_idx,
                            message: format!(
                                "reference entry at ref_id {ref_idx} differs in name or length from shard 0"
                            ),
                        });
                    }
                }
            }
        }

        let is_first = shard_idx == 0 && self.sq_lines.is_empty();
        let mut shard_pg_renames: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();

        if let Some(raw_text) = header.header_text.as_deref() {
            for raw_line in raw_text.split(|&b| b == b'\n') {
                let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                if line.is_empty() {
                    continue;
                }
                if line.starts_with(b"@HD\t") || line == b"@HD" {
                    // Already validated via `header.sort_order`; canonical @HD is emitted at finish.
                    continue;
                } else if line.starts_with(b"@SQ\t") {
                    if is_first {
                        self.sq_lines.push(line.to_vec());
                    }
                } else if line.starts_with(b"@RG\t") {
                    if let Some(id) = extract_tag_value(line, b"ID:") {
                        if let Some(existing) = self.rg_by_id.get(id) {
                            if existing.as_slice() != line {
                                return Err(Error::HeaderReadGroupConflict { shard: shard_idx });
                            }
                        } else {
                            self.rg_by_id.insert(id.to_vec(), line.to_vec());
                            self.rg_seen_exact.insert(line.to_vec());
                            self.rg_lines.push(line.to_vec());
                        }
                    } else if self.rg_seen_exact.insert(line.to_vec()) {
                        self.rg_lines.push(line.to_vec());
                    }
                } else if line.starts_with(b"@PG\t") {
                    if let Some(id) = extract_tag_value(line, b"ID:") {
                        let candidate = rewrite_pg_pp_only(line, &shard_pg_renames);
                        if let Some(existing) = self.pg_by_id.get(id) {
                            if existing.as_slice() == candidate.as_slice() {
                                // Exact duplicate: deduplicate.
                                continue;
                            }
                            // Disambiguate colliding @PG ID deterministically with `.s<shard_idx>`.
                            let mut suffix_id = Vec::with_capacity(id.len() + 16);
                            suffix_id.extend_from_slice(id);
                            suffix_id.extend_from_slice(format!(".s{shard_idx}").as_bytes());
                            if self.pg_by_id.contains_key(&suffix_id) {
                                let base = suffix_id.clone();
                                let mut n = 1usize;
                                loop {
                                    suffix_id.clear();
                                    suffix_id.extend_from_slice(&base);
                                    suffix_id.extend_from_slice(format!(".{n}").as_bytes());
                                    if !self.pg_by_id.contains_key(&suffix_id) {
                                        break;
                                    }
                                    n += 1;
                                }
                            }
                            let rewritten = rewrite_pg_line(line, &suffix_id, &shard_pg_renames);
                            shard_pg_renames.insert(id.to_vec(), suffix_id.clone());
                            self.pg_by_id.insert(suffix_id, rewritten.clone());
                            self.pg_seen_exact.insert(rewritten.clone());
                            self.pg_lines.push(rewritten);
                        } else {
                            self.pg_by_id.insert(id.to_vec(), candidate.clone());
                            self.pg_seen_exact.insert(candidate.clone());
                            self.pg_lines.push(candidate);
                        }
                    } else if self.pg_seen_exact.insert(line.to_vec()) {
                        self.pg_lines.push(line.to_vec());
                    }
                } else if line.starts_with(b"@CO\t") || line == b"@CO" {
                    if self.co_seen.insert(line.to_vec()) {
                        self.co_lines.push(line.to_vec());
                    }
                } else if self.other_seen.insert(line.to_vec()) {
                    self.other_lines.push(line.to_vec());
                }
            }
        }

        Ok(())
    }

    /// Reference sequence dictionary validated across all shards.
    pub fn references(&self) -> &[ReferenceSeq] {
        self.references.as_deref().unwrap_or(&[])
    }

    /// Serialize the canonical merged SAM header text bytes.
    pub fn build_header_text(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(canonical_hd_line(self.sort_order, self.queryname_order).as_bytes());
        out.push(b'\n');

        if !self.sq_lines.is_empty() {
            for line in &self.sq_lines {
                out.extend_from_slice(line);
                out.push(b'\n');
            }
        } else {
            for r in self.references() {
                out.extend_from_slice(b"@SQ\tSN:");
                out.extend_from_slice(r.name.as_bytes());
                out.extend_from_slice(b"\tLN:");
                out.extend_from_slice(r.length.to_string().as_bytes());
                out.push(b'\n');
            }
        }

        for line in &self.rg_lines {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
        for line in &self.pg_lines {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
        for line in &self.co_lines {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
        for line in &self.other_lines {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
        out
    }
}

// ============================================================================
// Core Streaming k-Way Merge + Contiguous-Group Multi-Pass Merge Tree
// ============================================================================

struct HeapKeyEntry {
    key: SortKey,
    shard_index: usize,
    ordinal: u64,
    queryname_order: QuerynameOrder,
}

impl PartialEq for HeapKeyEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for HeapKeyEntry {}

impl PartialOrd for HeapKeyEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapKeyEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key
            .cmp_with(&other.key, self.queryname_order)
            .then_with(|| self.shard_index.cmp(&other.shard_index))
            .then_with(|| self.ordinal.cmp(&other.ordinal))
    }
}

struct ActiveShard<R: Read> {
    reader: Option<BamReader<R>>,
    global_shard_idx: usize,
    current: BamRecordBuf,
    prev_key: Option<SortKey>,
    ordinal: u64,
}

/// Core single-pass k-way merge over already-opened `BamReader`s.
///
/// If `header_text_override` is `Some`, uses it as the output SAM header text
/// instead of synthesizing from the shard headers (used by multi-pass merge trees
/// and `bam-sort` to preserve exact header invariance).
fn merge_open_readers<R: Read, W: Write>(
    mut bam_readers: Vec<(usize, BamReader<R>)>,
    header_text_override: Option<&[u8]>,
    shared_header_merger: Option<&mut HeaderMerger>,
    writer: W,
    config: &Config,
    compression_level: u32,
    threads: usize,
) -> Result<u64, Error> {
    if bam_readers.is_empty() {
        return Err(Error::TooFewInputItems);
    }

    let (output_header_text, references) = if let Some(shared) = shared_header_merger {
        for (global_idx, reader) in &bam_readers {
            shared.add_shard_header(*global_idx, reader.header())?;
        }
        let refs = shared.references().to_vec();
        let text = match header_text_override {
            Some(bytes) => bytes.to_vec(),
            None => minimal_spill_header_text(config.sort_order, config.queryname_order, &refs),
        };
        (text, refs)
    } else {
        let mut local_merger = HeaderMerger::new(config);
        for (global_idx, reader) in &bam_readers {
            local_merger.add_shard_header(*global_idx, reader.header())?;
        }
        let refs = local_merger.references().to_vec();
        let text = match header_text_override {
            Some(bytes) => bytes.to_vec(),
            None => local_merger.build_header_text(),
        };
        (text, refs)
    };

    let mut bam_writer = BamWriter::with_threads(
        writer,
        &output_header_text,
        &references,
        compression_level,
        threads,
    )
    .map_err(|e| map_bam_error(0, e))?;

    let mut shards: Vec<ActiveShard<R>> = Vec::with_capacity(bam_readers.len());
    let mut heap: BinaryHeap<Reverse<HeapKeyEntry>> = BinaryHeap::with_capacity(bam_readers.len());

    for (local_idx, (global_idx, mut reader)) in bam_readers.drain(..).enumerate() {
        let mut rec = BamRecordBuf::new();
        let has_first = reader
            .next_record(&mut rec)
            .map_err(|e| map_bam_error(global_idx, e))?;
        if has_first {
            let key = SortKey::from_record(&rec, config.sort_order);
            heap.push(Reverse(HeapKeyEntry {
                key: key.clone(),
                shard_index: local_idx,
                ordinal: 0,
                queryname_order: config.queryname_order,
            }));
            shards.push(ActiveShard {
                reader: Some(reader),
                global_shard_idx: global_idx,
                current: rec,
                prev_key: Some(key),
                ordinal: 0,
            });
        } else {
            // Valid 0-record (header-only) shard: still verify gzip trailer and optional BGZF EOF.
            reader
                .finish(config.require_bgzf_eof)
                .map_err(|e| map_bam_error(global_idx, e))?;
            shards.push(ActiveShard {
                reader: None,
                global_shard_idx: global_idx,
                current: rec,
                prev_key: None,
                ordinal: 0,
            });
        }
    }

    let mut records_written = 0u64;
    while let Some(Reverse(entry)) = heap.pop() {
        let shard = &mut shards[entry.shard_index];
        bam_writer
            .write_record(&shard.current)
            .map_err(|e| map_bam_error(shard.global_shard_idx, e))?;
        records_written = records_written.checked_add(1).ok_or(Error::Overflow)?;

        let has_next = if let Some(reader) = shard.reader.as_mut() {
            Some(
                reader
                    .next_record(&mut shard.current)
                    .map_err(|e| map_bam_error(shard.global_shard_idx, e))?,
            )
        } else {
            None
        };
        match has_next {
            Some(true) => {
                let next_ord = shard.ordinal.checked_add(1).ok_or(Error::Overflow)?;
                let next_key = SortKey::from_record(&shard.current, config.sort_order);
                if let Some(prev) = shard.prev_key.as_ref() {
                    if next_key.cmp_with(prev, config.queryname_order) == Ordering::Less {
                        return Err(Error::UnsortedBam {
                            shard: shard.global_shard_idx,
                            record: next_ord,
                        });
                    }
                }
                shard.ordinal = next_ord;
                shard.prev_key = Some(next_key.clone());
                heap.push(Reverse(HeapKeyEntry {
                    key: next_key,
                    shard_index: entry.shard_index,
                    ordinal: next_ord,
                    queryname_order: config.queryname_order,
                }));
            }
            Some(false) => {
                let finished_reader = shard.reader.take().expect("reader present");
                finished_reader
                    .finish(config.require_bgzf_eof)
                    .map_err(|e| map_bam_error(shard.global_shard_idx, e))?;
            }
            None => {}
        }
    }

    bam_writer.finish().map_err(|e| map_bam_error(0, e))?;
    Ok(records_written)
}

/// Merge `K >= 1` already-opened BAM readers in a single k-way pass.
pub fn merge_readers<R: Read, W: Write>(
    readers: Vec<R>,
    writer: W,
    config: &Config,
    limits: Limits,
) -> Result<MergeStats, Error> {
    config.validate()?;
    limits.validate()?;
    if readers.is_empty() {
        return Err(Error::TooFewInputItems);
    }
    if (readers.len() as u64) > limits.max_items {
        return Err(Error::LimitExceeded {
            message: format!(
                "input shard count {} exceeds maxItems ({})",
                readers.len(),
                limits.max_items
            ),
        });
    }
    let bamio_limits = limits.to_bamio_limits();
    let count = readers.len();
    let mut opened = Vec::with_capacity(count);
    for (idx, r) in readers.into_iter().enumerate() {
        let br =
            BamReader::new_with_header_text(r, bamio_limits).map_err(|e| map_bam_error(idx, e))?;
        opened.push((idx, br));
    }
    let records_written = merge_open_readers(
        opened,
        None,
        None,
        writer,
        config,
        config.compression_level,
        limits.threads,
    )?;
    Ok(MergeStats {
        shards_merged: count,
        records_written,
        merge_passes: 1,
    })
}

/// Merge `K >= 1` lazily opened BAM shards using a deterministic contiguous-group
/// multi-pass merge tree via `spill` whenever `K > limits.max_merge_fan_in`.
///
/// Output BAM bytes are guaranteed bit-for-bit invariant to `limits.max_merge_fan_in`,
/// `limits.spill_compression_level`, and `limits.threads`.
pub fn merge_openers_with_spill<F, R, W, S>(
    shard_count: usize,
    mut open_shard: F,
    writer: W,
    spill: &mut S,
    config: &Config,
    limits: Limits,
) -> Result<MergeStats, Error>
where
    F: FnMut(usize) -> Result<R, Error>,
    R: Read,
    W: Write,
    S: SpillStore,
{
    config.validate()?;
    limits.validate()?;
    if shard_count == 0 {
        return Err(Error::TooFewInputItems);
    }
    if (shard_count as u64) > limits.max_items {
        return Err(Error::LimitExceeded {
            message: format!(
                "input shard count {shard_count} exceeds maxItems ({})",
                limits.max_items
            ),
        });
    }

    let fan_in = limits.max_merge_fan_in;
    let bamio_limits = limits.to_bamio_limits();

    if shard_count <= fan_in {
        let mut opened = Vec::with_capacity(shard_count);
        for idx in 0..shard_count {
            let r = open_shard(idx)?;
            let br = BamReader::new_with_header_text(r, bamio_limits)
                .map_err(|e| map_bam_error(idx, e))?;
            opened.push((idx, br));
        }
        let records_written = merge_open_readers(
            opened,
            None,
            None,
            writer,
            config,
            config.compression_level,
            limits.threads,
        )?;
        return Ok(MergeStats {
            shards_merged: shard_count,
            records_written,
            merge_passes: 1,
        });
    }

    // Pass 1: merge contiguous groups `[0..F)`, `[F..2F)`, ... into temporary spill runs
    // while feeding all `0..K-1` headers in exact order into one shared `HeaderMerger`.
    let mut header_merger = HeaderMerger::new(config);
    let mut current_handles: Vec<S::Handle> = Vec::new();
    let mut start = 0usize;
    while start < shard_count {
        let end = (start + fan_in).min(shard_count);
        let mut opened = Vec::with_capacity(end - start);
        for idx in start..end {
            let r = open_shard(idx)?;
            let br = BamReader::new_with_header_text(r, bamio_limits)
                .map_err(|e| map_bam_error(idx, e))?;
            opened.push((idx, br));
        }

        let spill_writer = spill.create_run()?;
        let mut writer_cell = Some(spill_writer);
        merge_open_readers(
            opened,
            None,
            Some(&mut header_merger),
            writer_cell.as_mut().expect("spill writer present"),
            config,
            limits.spill_compression_level,
            limits.threads,
        )?;
        let handle = spill.finish_run(writer_cell.take().expect("spill writer present"))?;
        current_handles.push(handle);
        start = end;
    }

    let final_header_text = header_merger.build_header_text();
    let stats = merge_spill_handles_inner(
        spill,
        current_handles,
        Some(&final_header_text),
        writer,
        config,
        limits,
        1,
    )?;

    Ok(MergeStats {
        shards_merged: shard_count,
        records_written: stats.records_written,
        merge_passes: stats.merge_passes,
    })
}

/// Merge `R >= 1` already-spilled sorted BAM runs in `spill` into `writer`,
/// reducing via contiguous-group intermediate passes whenever `R > limits.max_merge_fan_in`.
///
/// Consumed temporary spill handles are removed promptly as each pass finishes.
pub fn merge_spill_handles<S: SpillStore, W: Write>(
    spill: &mut S,
    handles: Vec<S::Handle>,
    header_text_override: Option<&[u8]>,
    writer: W,
    config: &Config,
    limits: Limits,
) -> Result<MergeStats, Error> {
    config.validate()?;
    limits.validate()?;
    if handles.is_empty() {
        return Err(Error::TooFewInputItems);
    }
    merge_spill_handles_inner(
        spill,
        handles,
        header_text_override,
        writer,
        config,
        limits,
        0,
    )
}

fn merge_spill_handles_inner<S: SpillStore, W: Write>(
    spill: &mut S,
    mut current_handles: Vec<S::Handle>,
    header_text_override: Option<&[u8]>,
    writer: W,
    config: &Config,
    limits: Limits,
    prior_passes: usize,
) -> Result<MergeStats, Error> {
    let fan_in = limits.max_merge_fan_in;
    // Intermediate spill files are internally produced BGZF streams; relax per-shard
    // decompressed byte cap only? No: keep caller's `max_decompressed_bytes` ceiling
    // except note that merged intermediate files can hold up to the sum of all shards,
    // so use `u64::MAX` for internally-generated spill readers (original input shards
    // already enforced `max_decompressed_bytes` during Pass 1 / run generation!).
    let spill_bamio_limits = BamIoLimits {
        max_decompressed_bytes: u64::MAX,
        max_references: limits.max_references,
        max_ref_name_bytes: limits.max_ref_name_bytes,
        max_header_text_bytes: limits.max_header_text_bytes,
        threads: limits.threads,
    };

    let mut spill_config = config.clone();
    spill_config.require_bgzf_eof = true;

    let mut passes = prior_passes;
    while current_handles.len() > fan_in {
        passes += 1;
        let mut next_handles = Vec::new();
        let mut idx = 0usize;
        while idx < current_handles.len() {
            let end = (idx + fan_in).min(current_handles.len());
            let group = &current_handles[idx..end];
            let mut opened = Vec::with_capacity(group.len());
            for (local_i, handle) in group.iter().enumerate() {
                let reader = spill.open_run(handle)?;
                let br = BamReader::new_with_header_text(reader, spill_bamio_limits)
                    .map_err(|e| map_bam_error(local_i, e))?;
                opened.push((local_i, br));
            }
            let spill_writer = spill.create_run()?;
            let mut writer_cell = Some(spill_writer);
            merge_open_readers(
                opened,
                None,
                None,
                writer_cell.as_mut().expect("spill writer present"),
                &spill_config,
                limits.spill_compression_level,
                limits.threads,
            )?;
            let new_handle = spill.finish_run(writer_cell.take().expect("spill writer present"))?;
            next_handles.push(new_handle);
            for handle in group {
                spill.remove_run(handle)?;
            }
            idx = end;
        }
        current_handles = next_handles;
    }

    passes += 1;
    let shard_count = current_handles.len();
    let mut opened = Vec::with_capacity(shard_count);
    for (local_i, handle) in current_handles.iter().enumerate() {
        let reader = spill.open_run(handle)?;
        let br = BamReader::new_with_header_text(reader, spill_bamio_limits)
            .map_err(|e| map_bam_error(local_i, e))?;
        opened.push((local_i, br));
    }

    let records_written = merge_open_readers(
        opened,
        header_text_override,
        None,
        writer,
        &spill_config,
        config.compression_level,
        limits.threads,
    )?;

    for handle in &current_handles {
        spill.remove_run(handle)?;
    }

    Ok(MergeStats {
        shards_merged: shard_count,
        records_written,
        merge_passes: passes,
    })
}

/// Convenience helper: merge in-memory BAM byte slices into a deterministic BGZF BAM `Vec<u8>`.
///
/// Uses [`MemorySpillStore`] automatically when `shards.len() > limits.max_merge_fan_in`.
pub fn merge_slices(shards: &[&[u8]], config: &Config, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut spill = MemorySpillStore::new(limits.max_spill_bytes);
    merge_openers_with_spill(
        shards.len(),
        |idx| Ok(Cursor::new(shards[idx])),
        &mut out,
        &mut spill,
        config,
        limits,
    )?;
    Ok(out)
}

/// Convenience helper: merge BAM files from filesystem paths using [`FsSpillStore`] when
/// `paths.len() > limits.max_merge_fan_in`.
pub fn merge_paths<W: Write>(
    paths: &[PathBuf],
    writer: W,
    temp_dir: Option<&Path>,
    config: &Config,
    limits: Limits,
) -> Result<MergeStats, Error> {
    config.validate()?;
    limits.validate()?;
    if paths.is_empty() {
        return Err(Error::TooFewInputItems);
    }
    if paths.len() <= limits.max_merge_fan_in {
        let mut readers = Vec::with_capacity(paths.len());
        for p in paths {
            let f = File::open(p).map_err(Error::Io)?;
            readers.push(BufReader::with_capacity(64 * 1024, f));
        }
        return merge_readers(readers, writer, config, limits);
    }
    let mut spill = FsSpillStore::new(temp_dir, limits.max_spill_bytes)?;
    merge_openers_with_spill(
        paths.len(),
        |idx| {
            let f = File::open(&paths[idx]).map_err(Error::Io)?;
            Ok(BufReader::with_capacity(64 * 1024, f))
        },
        writer,
        &mut spill,
        config,
        limits,
    )
}

// ============================================================================
// Sequential Variadic Push Stream (`moonwater-stream-v2`)
// ============================================================================

/// Sequential variadic push-streaming session backing `moonwater-stream-v2`.
///
/// Buffers bounded shard byte streams (enforcing `max_input_bytes` and `max_items`)
/// and emits the merged BGZF BAM on [`Self::finish`]. For multi-gigabyte browser
/// OPFS merging in `O(K * 64 KiB)` RAM, use [`BamDemandMerge`].
pub struct BamMergeStream {
    config: Config,
    limits: Limits,
    max_input_bytes: u64,
    total_input_bytes: u64,
    shards: Vec<Vec<u8>>,
    current: Vec<u8>,
    item_open: bool,
}

impl BamMergeStream {
    pub fn new(config: Config, limits: Limits, max_input_bytes: u64) -> Result<Self, Error> {
        config.validate()?;
        limits.validate()?;
        Ok(Self {
            config,
            limits,
            max_input_bytes,
            total_input_bytes: 0,
            shards: Vec::new(),
            current: Vec::new(),
            item_open: false,
        })
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if !self.item_open {
            if (self.shards.len() as u64) >= self.limits.max_items {
                return Err(Error::LimitExceeded {
                    message: format!(
                        "input shard count exceeds maxItems ({})",
                        self.limits.max_items
                    ),
                });
            }
            self.item_open = true;
        }
        let next = self
            .total_input_bytes
            .checked_add(chunk.len() as u64)
            .ok_or(Error::Overflow)?;
        if next > self.max_input_bytes {
            return Err(Error::LimitExceeded {
                message: format!(
                    "buffered shard input exceeds maxInputBytes ({} bytes)",
                    self.max_input_bytes
                ),
            });
        }
        self.total_input_bytes = next;
        self.current.extend_from_slice(chunk);
        Ok(())
    }

    pub fn end_item(&mut self) -> Result<(), Error> {
        if !self.item_open && (self.shards.len() as u64) >= self.limits.max_items {
            return Err(Error::LimitExceeded {
                message: format!(
                    "input shard count exceeds maxItems ({})",
                    self.limits.max_items
                ),
            });
        }
        let item = std::mem::take(&mut self.current);
        self.shards.push(item);
        self.item_open = false;
        Ok(())
    }

    pub fn finish(self, out: &mut Vec<u8>) -> Result<MergeStats, Error> {
        if self.item_open {
            return Err(Error::UnterminatedStreamItem);
        }
        if self.shards.is_empty() {
            return Err(Error::TooFewInputItems);
        }
        let mut spill = MemorySpillStore::new(self.limits.max_spill_bytes);
        merge_openers_with_spill(
            self.shards.len(),
            |idx| Ok(Cursor::new(self.shards[idx].as_slice())),
            out,
            &mut spill,
            &self.config,
            self.limits,
        )
    }
}

// ============================================================================
// Zero-Host-Import Demand-Paged k-Way Merge State Machine (ADR-0038 §3.3)
// ============================================================================

/// Action returned by [`BamDemandMerge::step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemandMergeAction {
    /// Compressed BGZF bytes were appended to `out`; drain and call `step` again.
    OutputChunk,
    /// Shard `shard_index` requires more compressed bytes via `push_shard` or `end_shard`.
    NeedShard(u32),
    /// Merge completed; final BGZF bytes (including `BGZF_EOF_BLOCK`) were appended to `out`.
    Done,
}

struct QueuedRecord {
    key: SortKey,
    ordinal: u64,
    raw_bytes: Vec<u8>,
}

struct DemandHeapEntry {
    key: SortKey,
    shard_index: usize,
    ordinal: u64,
    raw_bytes: Vec<u8>,
    queryname_order: QuerynameOrder,
}

impl PartialEq for DemandHeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for DemandHeapEntry {}

impl PartialOrd for DemandHeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DemandHeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key
            .cmp_with(&other.key, self.queryname_order)
            .then_with(|| self.shard_index.cmp(&other.shard_index))
            .then_with(|| self.ordinal.cmp(&other.ordinal))
    }
}

struct DemandShard {
    decoder: PushBamDecoder,
    queue: VecDeque<QueuedRecord>,
    eof: bool,
    prev_key: Option<SortKey>,
    next_ordinal: u64,
}

/// Zero-host-import demand-paged k-way BAM merger (`O(K * 64 KiB)` RAM).
///
/// Uses one [`PushBamDecoder`] per shard so browser OPFS hosts can feed `64 KiB`
/// slices on demand with zero WASM host imports (`{}`) while producing output
/// bit-for-bit identical to native `merge_readers`.
pub struct BamDemandMerge {
    config: Config,
    shards: Vec<DemandShard>,
    header_merger: HeaderMerger,
    header_init_next: usize,
    prime_next: usize,
    pending_refill_shard: Option<usize>,
    heap: BinaryHeap<Reverse<DemandHeapEntry>>,
    writer: Option<BamWriter<Vec<u8>>>,
    finished: bool,
    poisoned: bool,
}

impl BamDemandMerge {
    pub fn new(shard_count: u32, config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        limits.validate()?;
        if shard_count == 0 {
            return Err(Error::TooFewInputItems);
        }
        if u64::from(shard_count) > limits.max_items {
            return Err(Error::LimitExceeded {
                message: format!(
                    "shard count {shard_count} exceeds maxItems ({})",
                    limits.max_items
                ),
            });
        }
        let bamio_limits = limits.to_bamio_limits();
        let count = shard_count as usize;
        let mut shards = Vec::with_capacity(count);
        for _ in 0..count {
            shards.push(DemandShard {
                decoder: PushBamDecoder::with_options(bamio_limits, config.require_bgzf_eof, true),
                queue: VecDeque::new(),
                eof: false,
                prev_key: None,
                next_ordinal: 0,
            });
        }
        let header_merger = HeaderMerger::new(&config);
        Ok(Self {
            config,
            shards,
            header_merger,
            header_init_next: 0,
            prime_next: 0,
            pending_refill_shard: None,
            heap: BinaryHeap::with_capacity(count),
            writer: None,
            finished: false,
            poisoned: false,
        })
    }

    /// Push compressed bytes for `shard_index`.
    pub fn push_shard(&mut self, shard_index: u32, chunk: &[u8]) -> Result<(), Error> {
        if self.poisoned || self.finished {
            return Err(Error::InvalidConfig(
                "demand-merge session has already finished or failed".to_string(),
            ));
        }
        let s = shard_index as usize;
        let Some(shard) = self.shards.get_mut(s) else {
            self.poisoned = true;
            return Err(Error::InvalidConfig(format!(
                "shardIndex {shard_index} out of range (shardCount={})",
                self.shards.len()
            )));
        };
        if shard.eof {
            self.poisoned = true;
            return Err(Error::InvalidConfig(format!(
                "shardIndex {shard_index} has already reached EOF"
            )));
        }

        let sort_order = self.config.sort_order;
        let queue = &mut shard.queue;
        let next_ordinal = &mut shard.next_ordinal;
        let mut on_record = |hdr: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            let mut raw = Vec::new();
            encode_record_into(
                &BamRecordWriteRef::from_record(rec),
                *next_ordinal,
                hdr.references.len() as u32,
                &mut raw,
            )
            .map_err(|e| map_bam_error(s, e))?;
            let key = SortKey::from_record(rec, sort_order);
            let ord = *next_ordinal;
            *next_ordinal = ord.checked_add(1).ok_or(Error::Overflow)?;
            queue.push_back(QueuedRecord {
                key,
                ordinal: ord,
                raw_bytes: raw,
            });
            Ok(())
        };

        if let Err(err) = shard.decoder.push(chunk, &mut on_record) {
            self.poisoned = true;
            return Err(match err {
                PushBamError::Bam(e) => map_bam_error(s, e),
                PushBamError::Callback(e) => e,
            });
        }
        Ok(())
    }

    /// Mark EOF for `shard_index`, finalizing its BGZF/gzip CRC32, ISIZE, and EOF checks.
    pub fn end_shard(&mut self, shard_index: u32) -> Result<(), Error> {
        if self.poisoned || self.finished {
            return Err(Error::InvalidConfig(
                "demand-merge session has already finished or failed".to_string(),
            ));
        }
        let s = shard_index as usize;
        let Some(shard) = self.shards.get_mut(s) else {
            self.poisoned = true;
            return Err(Error::InvalidConfig(format!(
                "shardIndex {shard_index} out of range (shardCount={})",
                self.shards.len()
            )));
        };
        if shard.eof {
            self.poisoned = true;
            return Err(Error::InvalidConfig(format!(
                "shardIndex {shard_index} has already reached EOF"
            )));
        }

        let sort_order = self.config.sort_order;
        let queue = &mut shard.queue;
        let next_ordinal = &mut shard.next_ordinal;
        let mut on_record = |hdr: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            let mut raw = Vec::new();
            encode_record_into(
                &BamRecordWriteRef::from_record(rec),
                *next_ordinal,
                hdr.references.len() as u32,
                &mut raw,
            )
            .map_err(|e| map_bam_error(s, e))?;
            let key = SortKey::from_record(rec, sort_order);
            let ord = *next_ordinal;
            *next_ordinal = ord.checked_add(1).ok_or(Error::Overflow)?;
            queue.push_back(QueuedRecord {
                key,
                ordinal: ord,
                raw_bytes: raw,
            });
            Ok(())
        };

        if let Err(err) = shard.decoder.finish(&mut on_record) {
            self.poisoned = true;
            return Err(match err {
                PushBamError::Bam(e) => map_bam_error(s, e),
                PushBamError::Callback(e) => e,
            });
        }
        shard.eof = true;
        Ok(())
    }

    fn drain_writer(writer: &mut BamWriter<Vec<u8>>, out: &mut Vec<u8>) -> bool {
        let buf = writer.inner_mut();
        if buf.is_empty() {
            return false;
        }
        out.extend_from_slice(buf);
        buf.clear();
        true
    }

    /// Advance the k-way merge state machine, emitting compressed BGZF chunks,
    /// requesting the next needed shard chunk, or finalizing output.
    pub fn step(&mut self, out: &mut Vec<u8>) -> Result<DemandMergeAction, Error> {
        if self.poisoned {
            return Err(Error::InvalidConfig(
                "demand-merge session failed and is poisoned".to_string(),
            ));
        }
        if self.finished {
            return Ok(DemandMergeAction::Done);
        }

        // Phase A: collect and validate every shard's BAM header in exact 0..K-1 order.
        while self.header_init_next < self.shards.len() {
            let s = self.header_init_next;
            if let Some(hdr) = self.shards[s].decoder.header().cloned() {
                if let Err(err) = self.header_merger.add_shard_header(s, &hdr) {
                    self.poisoned = true;
                    return Err(err);
                }
                self.header_init_next += 1;
            } else if self.shards[s].eof {
                self.poisoned = true;
                return Err(Error::TruncatedInput {
                    shard: s,
                    message: "unexpected EOF before BAM header completed".to_string(),
                });
            } else {
                return Ok(DemandMergeAction::NeedShard(s as u32));
            }
        }

        // Initialize BGZF BAM writer once all shard headers are validated and merged.
        if self.writer.is_none() {
            let merged_header = self.header_merger.build_header_text();
            let refs = self.header_merger.references();
            let mut w = BamWriter::new(
                Vec::new(),
                &merged_header,
                refs,
                self.config.compression_level,
            )
            .map_err(|e| {
                self.poisoned = true;
                map_bam_error(0, e)
            })?;
            let emitted = Self::drain_writer(&mut w, out);
            self.writer = Some(w);
            if emitted {
                return Ok(DemandMergeAction::OutputChunk);
            }
        }

        // Phase B: prime the min-heap with the first record from each non-empty shard.
        while self.prime_next < self.shards.len() {
            let s = self.prime_next;
            if let Some(rec) = self.shards[s].queue.pop_front() {
                self.shards[s].prev_key = Some(rec.key.clone());
                self.heap.push(Reverse(DemandHeapEntry {
                    key: rec.key,
                    shard_index: s,
                    ordinal: rec.ordinal,
                    raw_bytes: rec.raw_bytes,
                    queryname_order: self.config.queryname_order,
                }));
                self.prime_next += 1;
            } else if self.shards[s].eof {
                // Valid 0-record (header-only) shard.
                self.prime_next += 1;
            } else {
                return Ok(DemandMergeAction::NeedShard(s as u32));
            }
        }

        // Phase C: k-way merge loop with fail-closed per-shard monotonicity verification.
        loop {
            if let Some(s) = self.pending_refill_shard {
                if let Some(rec) = self.shards[s].queue.pop_front() {
                    if let Some(prev) = self.shards[s].prev_key.as_ref() {
                        if rec.key.cmp_with(prev, self.config.queryname_order) == Ordering::Less {
                            self.poisoned = true;
                            return Err(Error::UnsortedBam {
                                shard: s,
                                record: rec.ordinal,
                            });
                        }
                    }
                    self.shards[s].prev_key = Some(rec.key.clone());
                    self.heap.push(Reverse(DemandHeapEntry {
                        key: rec.key,
                        shard_index: s,
                        ordinal: rec.ordinal,
                        raw_bytes: rec.raw_bytes,
                        queryname_order: self.config.queryname_order,
                    }));
                    self.pending_refill_shard = None;
                } else if self.shards[s].eof {
                    self.pending_refill_shard = None;
                } else {
                    if let Some(w) = self.writer.as_mut() {
                        if Self::drain_writer(w, out) {
                            return Ok(DemandMergeAction::OutputChunk);
                        }
                    }
                    return Ok(DemandMergeAction::NeedShard(s as u32));
                }
            }

            let Some(Reverse(entry)) = self.heap.pop() else {
                let w = self.writer.take().expect("writer initialized");
                let tail = w.finish().map_err(|e| {
                    self.poisoned = true;
                    map_bam_error(0, e)
                })?;
                out.extend_from_slice(&tail);
                self.finished = true;
                return Ok(DemandMergeAction::Done);
            };

            let write_res = {
                let w = self.writer.as_mut().expect("writer initialized");
                w.write_raw_records(&entry.raw_bytes, 1)
            };
            if let Err(e) = write_res {
                self.poisoned = true;
                return Err(map_bam_error(entry.shard_index, e));
            }
            self.pending_refill_shard = Some(entry.shard_index);

            let w = self.writer.as_mut().expect("writer initialized");
            if w.inner_mut().len() >= DEMAND_OUTPUT_FLUSH_BYTES {
                Self::drain_writer(w, out);
                return Ok(DemandMergeAction::OutputChunk);
            }
        }
    }
}

// ============================================================================
// Strict Zero-Dependency JSON Config Parser (`schema.moonwater.bam-merge.v1`)
// ============================================================================

/// Parse strict UTF-8 JSON configuration bytes into [`Config`].
///
/// An empty byte slice or `{}` selects all defaults. Unknown keys, duplicate
/// keys, wrong types, out-of-range integers, or trailing bytes fail closed with
/// [`Error::InvalidConfig`].
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    if bytes.is_empty() {
        return Ok(Config::default());
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut cfg = Config::default();
    let mut seen_sort_order = false;
    let mut seen_qname_order = false;
    let mut seen_ref_dict = false;
    let mut seen_rg_policy = false;
    let mut seen_pg_policy = false;
    let mut seen_compression = false;
    let mut seen_require_eof = false;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();

            match key.as_str() {
                "sortOrder" => {
                    if seen_sort_order {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `sortOrder`".to_string(),
                        ));
                    }
                    seen_sort_order = true;
                    let val = p.parse_string()?;
                    cfg.sort_order = SortOrder::from_config_str(&val).ok_or_else(|| {
                        Error::InvalidConfig(format!(
                            "invalid sortOrder `{val}` (expected `coordinate` or `queryname`)"
                        ))
                    })?;
                }
                "querynameOrder" => {
                    if seen_qname_order {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `querynameOrder`".to_string(),
                        ));
                    }
                    seen_qname_order = true;
                    let val = p.parse_string()?;
                    cfg.queryname_order =
                        QuerynameOrder::from_config_str(&val).ok_or_else(|| {
                            Error::InvalidConfig(format!(
                                "invalid querynameOrder `{val}` (expected `natural` or `lexicographical`)"
                            ))
                        })?;
                }
                "refDictPolicy" => {
                    if seen_ref_dict {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `refDictPolicy`".to_string(),
                        ));
                    }
                    seen_ref_dict = true;
                    let val = p.parse_string()?;
                    cfg.ref_dict_policy =
                        RefDictPolicy::from_config_str(&val).ok_or_else(|| {
                            Error::InvalidConfig(format!(
                                "invalid refDictPolicy `{val}` (expected `strict`)"
                            ))
                        })?;
                }
                "rgCollisionPolicy" => {
                    if seen_rg_policy {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `rgCollisionPolicy`".to_string(),
                        ));
                    }
                    seen_rg_policy = true;
                    let val = p.parse_string()?;
                    cfg.rg_collision_policy =
                        RgCollisionPolicy::from_config_str(&val).ok_or_else(|| {
                            Error::InvalidConfig(format!(
                                "invalid rgCollisionPolicy `{val}` (expected `reject`)"
                            ))
                        })?;
                }
                "pgCollisionPolicy" => {
                    if seen_pg_policy {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `pgCollisionPolicy`".to_string(),
                        ));
                    }
                    seen_pg_policy = true;
                    let val = p.parse_string()?;
                    cfg.pg_collision_policy =
                        PgCollisionPolicy::from_config_str(&val).ok_or_else(|| {
                            Error::InvalidConfig(format!(
                                "invalid pgCollisionPolicy `{val}` (expected `deduplicate_or_suffix`)"
                            ))
                        })?;
                }
                "compressionLevel" => {
                    if seen_compression {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `compressionLevel`".to_string(),
                        ));
                    }
                    seen_compression = true;
                    let val = p.parse_u64("compressionLevel")?;
                    if val > u64::from(MAX_COMPRESSION_LEVEL) {
                        return Err(Error::InvalidConfig(format!(
                            "compressionLevel {val} out of range (expected 0..={MAX_COMPRESSION_LEVEL})"
                        )));
                    }
                    cfg.compression_level = val as u32;
                }
                "requireBgzfEof" => {
                    if seen_require_eof {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `requireBgzfEof`".to_string(),
                        ));
                    }
                    seen_require_eof = true;
                    cfg.require_bgzf_eof = p.parse_bool("requireBgzfEof")?;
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
                        "expected `,` or `}` in config JSON object".to_string(),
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
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.peek().ok_or_else(|| {
                        Error::InvalidConfig(
                            "unterminated string escape in config JSON".to_string(),
                        )
                    })?;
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
                        b'u' => {
                            if self.pos + 4 > self.bytes.len() {
                                return Err(Error::InvalidConfig(
                                    "truncated \\uXXXX escape in config JSON".to_string(),
                                ));
                            }
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .map_err(|_| {
                                    Error::InvalidConfig(
                                        "invalid \\uXXXX escape in config JSON".to_string(),
                                    )
                                })?;
                            let code = u32::from_str_radix(hex, 16).map_err(|_| {
                                Error::InvalidConfig(
                                    "invalid hex digits in \\uXXXX escape".to_string(),
                                )
                            })?;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                Error::InvalidConfig(
                                    "invalid unicode scalar in \\uXXXX escape".to_string(),
                                )
                            })?;
                            out.push(ch);
                            self.pos += 4;
                        }
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported escape sequence in config JSON".to_string(),
                            ));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in config JSON string".to_string(),
                    ));
                }
                _ => {
                    // Decode full UTF-8 scalar starting at `self.pos - 1`.
                    let start = self.pos - 1;
                    let tail = std::str::from_utf8(&self.bytes[start..]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in config JSON string".to_string())
                    })?;
                    let ch = tail.chars().next().expect("non-empty UTF-8 slice");
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err(Error::InvalidConfig(
            "unterminated string in config JSON".to_string(),
        ))
    }

    fn parse_bool(&mut self, field: &str) -> Result<bool, Error> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "expected boolean for `{field}`"
            )))
        }
    }

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be a non-negative integer"
            )));
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(Error::InvalidConfig(format!(
                "expected non-negative integer for `{field}`"
            )));
        }
        let slice = &self.bytes[start..self.pos];
        if slice.len() > 1 && slice[0] == b'0' {
            return Err(Error::InvalidConfig(format!(
                "leading zeros are not permitted in JSON integer `{field}`"
            )));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be an integer, not a float"
            )));
        }
        std::str::from_utf8(slice)
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| Error::InvalidConfig(format!("integer overflow for `{field}`")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bamio::reg2bin;

    fn build_bam(header: &[u8], refs: &[ReferenceSeq], recs: &[(i32, i32, &[u8], u16)]) -> Vec<u8> {
        let mut w = BamWriter::new(Vec::new(), header, refs, 6).unwrap();
        let cigar = [4u32 << 4]; // 4M
        let seq = [0x12u8, 0x48u8]; // ACGT
        let qual = [30u8; 4];
        for &(ref_id, pos, qname, flag) in recs {
            let (c, b) = if ref_id >= 0 && (flag & 4) == 0 {
                (cigar.as_slice(), reg2bin(pos, pos + 4))
            } else {
                (&[][..], reg2bin(pos, pos + 1))
            };
            w.write_record_parts(&BamRecordWriteRef {
                ref_id,
                pos,
                mapq: if (flag & 4) == 0 { 60 } else { 0 },
                bin: b,
                flag,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                read_name: qname,
                cigar: c,
                l_seq: 4,
                seq_packed: &seq,
                qual: &qual,
                aux: b"",
            })
            .unwrap();
        }
        w.finish().unwrap()
    }

    fn read_qnames_and_coords(bam: &[u8]) -> (String, Vec<(i32, i32, String)>) {
        let mut reader = BamReader::new_with_header_text(bam, BamIoLimits::default()).unwrap();
        let hdr = String::from_utf8(reader.header().header_text.clone().unwrap()).unwrap();
        let mut out = Vec::new();
        let mut rec = BamRecordBuf::new();
        while reader.next_record(&mut rec).unwrap() {
            out.push((
                rec.ref_id(),
                rec.pos(),
                String::from_utf8(rec.read_name_bytes().to_vec()).unwrap(),
            ));
        }
        assert!(reader.finish(true).unwrap());
        (hdr, out)
    }

    #[test]
    fn strnum_cmp_matches_natural_numeric_ordering() {
        assert_eq!(strnum_cmp(b"read2", b"read10"), Ordering::Less);
        assert_eq!(strnum_cmp(b"read10", b"read2"), Ordering::Greater);
        assert_eq!(strnum_cmp(b"read007", b"read7"), Ordering::Equal);
        assert_eq!(strnum_cmp(b"read0", b"read00"), Ordering::Equal);
        assert_eq!(strnum_cmp(b"read0", b"read1"), Ordering::Less);
        assert_eq!(strnum_cmp(b"r1_2", b"r1_10"), Ordering::Less);
        assert_eq!(strnum_cmp(b"a", b"a1"), Ordering::Less);
        assert_eq!(strnum_cmp(b"abc", b"abc"), Ordering::Equal);
    }

    #[test]
    fn coordinate_merge_ties_unplaced_and_empty_shard() {
        let refs = vec![
            ReferenceSeq {
                name: "chr1".to_string(),
                length: 1000,
            },
            ReferenceSeq {
                name: "chr2".to_string(),
                length: 500,
            },
        ];
        let h1 = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\n@SQ\tSN:chr2\tLN:500\n@RG\tID:rg1\tSM:S1\n@PG\tID:align\tPN:bwa\n@CO\tnoteA\n";
        let h2 = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\n@SQ\tSN:chr2\tLN:500\n@RG\tID:rg1\tSM:S1\n@PG\tID:align\tPN:minimap2\n@CO\tnoteA\n@CO\tnoteB\n";

        let s1 = build_bam(
            h1,
            &refs,
            &[
                (0, 10, b"s1_a", 0),
                (0, 50, b"s1_tie", 0),
                (1, 20, b"s1_c2", 0),
                (-1, -1, b"s1_unp", 4),
            ],
        );
        let s2 = build_bam(
            h2,
            &refs,
            &[
                (0, 5, b"s2_first", 0),
                (0, 50, b"s2_tie", 0),
                (-1, -1, b"s2_unp", 4),
            ],
        );
        let s3_empty = build_bam(h1, &refs, &[]);

        let merged = merge_slices(
            &[s1.as_slice(), s2.as_slice(), s3_empty.as_slice()],
            &Config::default(),
            Limits::default(),
        )
        .unwrap();
        assert!(merged.ends_with(&BGZF_EOF_BLOCK));

        let (hdr, recs) = read_qnames_and_coords(&merged);
        assert!(hdr.starts_with("@HD\tVN:1.6\tSO:coordinate\n"));
        assert!(hdr.contains("@PG\tID:align\tPN:bwa\n"));
        assert!(hdr.contains("@PG\tID:align.s1\tPN:minimap2\n"));
        assert_eq!(hdr.matches("@CO\tnoteA\n").count(), 1);
        assert!(hdr.contains("@CO\tnoteB\n"));

        let names: Vec<&str> = recs.iter().map(|r| r.2.as_str()).collect();
        assert_eq!(
            names,
            vec!["s2_first", "s1_a", "s1_tie", "s2_tie", "s1_c2", "s1_unp", "s2_unp"]
        );
    }

    #[test]
    fn fan_in_invariance_matches_single_pass_bit_for_bit() {
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 1000,
        }];
        let mut shards = Vec::new();
        for s in 0..7 {
            let hdr = format!(
                "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\n@PG\tID:tool\tPN:run{s}\n"
            );
            let q1 = format!("s{s}_r1");
            let q2 = format!("s{s}_tie");
            let q3 = format!("s{s}_r3");
            shards.push(build_bam(
                hdr.as_bytes(),
                &refs,
                &[
                    (0, s * 3, q1.as_bytes(), 0),
                    (0, 50, q2.as_bytes(), 0),
                    (0, 100 + (6 - s), q3.as_bytes(), 0),
                ],
            ));
        }
        let slice_refs: Vec<&[u8]> = shards.iter().map(|v| v.as_slice()).collect();
        let baseline = merge_slices(&slice_refs, &Config::default(), Limits::default()).unwrap();

        for fan_in in [2usize, 3, 4, 6, 7, 64] {
            let got = merge_slices(
                &slice_refs,
                &Config::default(),
                Limits::default().with_max_merge_fan_in(fan_in),
            )
            .unwrap();
            assert_eq!(got, baseline, "fan_in={fan_in} diverged from baseline");
        }
    }

    #[test]
    fn demand_merge_matches_native_bit_for_bit_across_chunk_sizes() {
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 1000,
        }];
        let hdr = b"@HD\tVN:1.6\tSO:queryname\n@SQ\tSN:chr1\tLN:1000\n";
        let s1 = build_bam(hdr, &refs, &[(0, 10, b"read2", 0), (0, 20, b"read10", 0)]);
        let s2 = build_bam(hdr, &refs, &[(0, 15, b"read1", 0), (0, 25, b"read10", 0)]);
        let cfg = Config {
            sort_order: SortOrder::Queryname,
            queryname_order: QuerynameOrder::Natural,
            ..Config::default()
        };
        let baseline = merge_slices(&[&s1, &s2], &cfg, Limits::default()).unwrap();

        for chunk_size in [1usize, 17, 113, 4096] {
            let mut dm = BamDemandMerge::new(2, cfg.clone(), Limits::default()).unwrap();
            let mut offsets = [0usize, 0usize];
            let inputs = [s1.as_slice(), s2.as_slice()];
            let mut out = Vec::new();
            loop {
                match dm.step(&mut out).unwrap() {
                    DemandMergeAction::OutputChunk => {}
                    DemandMergeAction::NeedShard(idx) => {
                        let s = idx as usize;
                        if offsets[s] >= inputs[s].len() {
                            dm.end_shard(idx).unwrap();
                        } else {
                            let end = (offsets[s] + chunk_size).min(inputs[s].len());
                            dm.push_shard(idx, &inputs[s][offsets[s]..end]).unwrap();
                            offsets[s] = end;
                        }
                    }
                    DemandMergeAction::Done => break,
                }
            }
            assert_eq!(out, baseline, "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn fails_closed_on_unsorted_sq_mismatch_rg_conflict_and_so_mismatch() {
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 1000,
        }];
        let h_coord = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\n@RG\tID:rg1\tSM:A\n";
        let h_rg_conflict =
            b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\n@RG\tID:rg1\tSM:B\n";
        let h_unsorted = b"@HD\tVN:1.6\tSO:unsorted\n@SQ\tSN:chr1\tLN:1000\n";

        let ok = build_bam(h_coord, &refs, &[(0, 10, b"r1", 0), (0, 20, b"r2", 0)]);
        let lying = build_bam(h_coord, &refs, &[(0, 20, b"r1", 0), (0, 10, b"r2", 0)]);
        let bad_rg = build_bam(h_rg_conflict, &refs, &[(0, 15, b"r3", 0)]);
        let bad_so = build_bam(h_unsorted, &refs, &[(0, 10, b"r1", 0)]);
        let bad_sq = build_bam(
            b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:999\n",
            &[ReferenceSeq {
                name: "chr1".to_string(),
                length: 999,
            }],
            &[(0, 10, b"r1", 0)],
        );

        let err = merge_slices(&[&lying], &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "unsorted_bam");
        assert_eq!(err.exit_code(), 2);

        let err = merge_slices(&[&ok, &bad_rg], &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "header_read_group_conflict");
        assert_eq!(err.exit_code(), 2);

        let err = merge_slices(&[&bad_so], &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "header_sort_order_mismatch");
        assert_eq!(err.exit_code(), 2);

        let err = merge_slices(&[&ok, &bad_sq], &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "header_sq_mismatch");
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn parse_config_strict_validation() {
        let cfg = parse_config(
            br#"{"sortOrder":"queryname","querynameOrder":"lexicographical","compressionLevel":1,"requireBgzfEof":true}"#,
        )
        .unwrap();
        assert_eq!(cfg.sort_order, SortOrder::Queryname);
        assert_eq!(cfg.queryname_order, QuerynameOrder::Lexicographical);
        assert_eq!(cfg.compression_level, 1);
        assert!(cfg.require_bgzf_eof);

        assert!(parse_config(br#"{"unknown":1}"#).is_err());
        assert!(parse_config(br#"{"compressionLevel":10}"#).is_err());
        assert!(parse_config(br#"{"sortOrder":"unsorted"}"#).is_err());
    }
}
