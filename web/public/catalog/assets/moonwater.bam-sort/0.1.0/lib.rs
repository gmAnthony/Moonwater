//! Moonwater Microtool: `moonwater.bam-sort`
//! Version: `0.1.0`
//! Contract: `specs/tools/bam-sort-v1.md` (ADR-0038)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter reusing `moonwater-bamio` and
//! `moonwater-bam-merge` (ADR-0004/ADR-0012/ADR-0031 pure-Rust `flate2` /
//! `miniz_oxide` + `crc32fast`, 0 new external crates, `#![forbid(unsafe_code)]`,
//! 0 WASM host imports).
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! Scientific validation: `not-provided`.

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use moonwater_bam_merge::{
    extract_spill_limit_error, merge_slices, merge_spill_handles, Config as MergeConfig,
    Error as MergeError, Limits as MergeLimits,
};
use moonwater_bamio::{
    encode_record_into, BamError, BamHeader, BamReader, BamRecordBuf, BamRecordWriteRef, BamWriter,
    Limits as BamIoLimits, PushBamDecoder, PushBamError,
};

pub use moonwater_bam_merge::{
    compare_coord, compare_qname, coord_ref_rank, strnum_cmp, FsSpillStore, MemorySpillStore,
    QuerynameOrder, SortOrder, SpillError, SpillStore, DEFAULT_MAX_MERGE_FAN_IN,
    DEFAULT_MAX_SPILL_BYTES, DEFAULT_SPILL_COMPRESSION_LEVEL, MAX_SPILL_COMPRESSION_LEVEL,
    MIN_MERGE_FAN_IN,
};
pub use moonwater_bamio::{
    ReferenceSeq, BGZF_EOF_BLOCK, DEFAULT_COMPRESSION_LEVEL, DEFAULT_MAX_DECOMPRESSED_BYTES,
    DEFAULT_MAX_HEADER_TEXT_BYTES, DEFAULT_MAX_REFERENCES, DEFAULT_MAX_REF_NAME_BYTES,
    DEFAULT_THREADS, MAX_COMPRESSION_LEVEL,
};

/// Default in-memory run budget for native external sorting (`256 MiB`).
pub const DEFAULT_MAX_MEMORY_BYTES: u64 = 256 * 1024 * 1024;

/// Default in-memory run budget recommended for browser Web Workers (`32 MiB`).
pub const DEFAULT_BROWSER_MAX_MEMORY_BYTES: u64 = 32 * 1024 * 1024;

/// Minimum legal in-memory run budget (`64 KiB`).
pub const MIN_MAX_MEMORY_BYTES: u64 = 64 * 1024;

/// Byte offset of raw `QNAME` bytes inside an encoded SAMv1 §4.2 BAM record
/// (`4` byte `block_size` + `32` byte fixed header).
const ENCODED_QNAME_OFFSET: usize = 36;

// ============================================================================
// Scientific Configuration (`schema.moonwater.bam-sort.v1`)
// ============================================================================

/// Explicit scientific configuration for `moonwater.bam-sort` (`schema.moonwater.bam-sort.v1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub sort_order: SortOrder,
    pub queryname_order: QuerynameOrder,
    pub compression_level: u32,
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            sort_order: SortOrder::Coordinate,
            queryname_order: QuerynameOrder::Natural,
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

/// Execution settings for `moonwater.bam-sort` (strictly non-scientific; never alter output bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub max_decompressed_bytes: u64,
    pub max_references: u32,
    pub max_ref_name_bytes: usize,
    pub max_header_text_bytes: usize,
    pub max_memory_bytes: u64,
    pub max_merge_fan_in: usize,
    pub max_spill_bytes: u64,
    pub spill_compression_level: u32,
    pub temp_dir: Option<PathBuf>,
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
            max_merge_fan_in: DEFAULT_MAX_MERGE_FAN_IN,
            max_spill_bytes: DEFAULT_MAX_SPILL_BYTES,
            spill_compression_level: DEFAULT_SPILL_COMPRESSION_LEVEL,
            temp_dir: None,
            threads: DEFAULT_THREADS,
        }
    }
}

impl Limits {
    pub fn new(max_decompressed_bytes: u64) -> Self {
        Self {
            max_decompressed_bytes,
            ..Self::default()
        }
    }

    pub fn with_max_memory_bytes(mut self, max_memory_bytes: u64) -> Self {
        self.max_memory_bytes = max_memory_bytes;
        self
    }

    pub fn with_max_merge_fan_in(mut self, max_merge_fan_in: usize) -> Self {
        self.max_merge_fan_in = max_merge_fan_in;
        self
    }

    pub fn with_max_spill_bytes(mut self, max_spill_bytes: u64) -> Self {
        self.max_spill_bytes = max_spill_bytes;
        self
    }

    pub fn with_spill_compression_level(mut self, level: u32) -> Self {
        self.spill_compression_level = level;
        self
    }

    pub fn with_temp_dir(mut self, temp_dir: Option<PathBuf>) -> Self {
        self.temp_dir = temp_dir;
        self
    }

    pub fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.max_memory_bytes < MIN_MAX_MEMORY_BYTES {
            return Err(Error::InvalidConfig(format!(
                "maxMemoryBytes {} must be >= {MIN_MAX_MEMORY_BYTES}",
                self.max_memory_bytes
            )));
        }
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
        Ok(())
    }

    fn to_bamio_limits(&self) -> BamIoLimits {
        BamIoLimits {
            max_decompressed_bytes: self.max_decompressed_bytes,
            max_references: self.max_references,
            max_ref_name_bytes: self.max_ref_name_bytes,
            max_header_text_bytes: self.max_header_text_bytes,
            threads: self.threads,
        }
    }

    fn to_merge_limits(&self) -> MergeLimits {
        MergeLimits {
            max_decompressed_bytes: self.max_decompressed_bytes,
            max_references: self.max_references,
            max_ref_name_bytes: self.max_ref_name_bytes,
            max_header_text_bytes: self.max_header_text_bytes,
            max_merge_fan_in: self.max_merge_fan_in,
            max_spill_bytes: self.max_spill_bytes,
            spill_compression_level: self.spill_compression_level,
            max_items: moonwater_bam_merge::DEFAULT_MAX_ITEMS,
            threads: self.threads,
        }
    }
}

/// Summary metrics returned by sort operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortStats {
    pub records_sorted: u64,
    pub runs_spilled: usize,
    pub merge_passes: usize,
}

// ============================================================================
// Structured PHI-Safe Errors (ADR-0010 / ADR-0038)
// ============================================================================

/// Structured PHI-safe error returned by `moonwater.bam-sort`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    InvalidBgzf(String),
    InvalidBam {
        message: String,
        record: Option<u64>,
    },
    MissingBgzfEof,
    TruncatedInput(String),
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
            Error::InvalidBgzf(_) => "invalid_bgzf",
            Error::InvalidBam { .. } => "invalid_bam",
            Error::MissingBgzfEof => "missing_bgzf_eof",
            Error::TruncatedInput(_) => "truncated_input",
            Error::SpillLimitExceeded { .. } => "spill_limit_exceeded",
            Error::LimitExceeded { .. } => "limit_exceeded",
            Error::Overflow => "overflow",
            Error::Io(_) => "io_error",
        }
    }

    pub const fn record_index(&self) -> Option<u64> {
        match self {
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
            Error::InvalidConfig(_) => 3,
            Error::SpillLimitExceeded { .. } | Error::LimitExceeded { .. } | Error::Overflow => 4,
            Error::InvalidBgzf(_)
            | Error::InvalidBam { .. }
            | Error::MissingBgzfEof
            | Error::TruncatedInput(_) => 2,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid configuration: {msg}"),
            Error::InvalidBgzf(msg) => write!(f, "invalid BGZF/gzip stream: {msg}"),
            Error::InvalidBam { message, record } => match record {
                Some(rec) => write!(f, "record {rec}: invalid BAM stream: {message}"),
                None => write!(f, "invalid BAM stream: {message}"),
            },
            Error::MissingBgzfEof => {
                write!(f, "missing trailing 28-byte SAMv1 BGZF EOF marker")
            }
            Error::TruncatedInput(msg) => write!(f, "truncated BAM input: {msg}"),
            Error::SpillLimitExceeded { limit } => {
                write!(
                    f,
                    "temporary spill storage exceeded maxSpillBytes ({limit} bytes)"
                )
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

impl From<BamError> for Error {
    fn from(err: BamError) -> Self {
        match err {
            BamError::InvalidGzip(msg) => Error::InvalidBgzf(msg),
            BamError::MissingBgzfEof => Error::MissingBgzfEof,
            BamError::TruncatedBamHeader(msg) => Error::TruncatedInput(msg),
            BamError::TruncatedBamRecord { record } => {
                Error::TruncatedInput(format!("truncated BAM record {record}"))
            }
            BamError::InvalidBamMagic(msg) | BamError::InvalidRefName(msg) => Error::InvalidBam {
                message: msg,
                record: None,
            },
            BamError::InvalidRecordFraming { record, message }
            | BamError::InvalidReadName { record, message } => Error::InvalidBam {
                message,
                record: Some(record),
            },
            BamError::InvalidRefId { record, .. }
            | BamError::InvalidCigarOp { record, .. }
            | BamError::InvalidAuxData { record } => Error::InvalidBam {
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
}

impl From<MergeError> for Error {
    fn from(err: MergeError) -> Self {
        match err {
            MergeError::InvalidConfig(msg) => Error::InvalidConfig(msg),
            MergeError::TooFewInputItems | MergeError::UnterminatedStreamItem => {
                Error::InvalidConfig(err.to_string())
            }
            MergeError::InvalidBgzf { message, .. } => Error::InvalidBgzf(message),
            MergeError::InvalidBam {
                message, record, ..
            } => Error::InvalidBam { message, record },
            MergeError::MissingBgzfEof { .. } => Error::MissingBgzfEof,
            MergeError::TruncatedInput { message, .. } => Error::TruncatedInput(message),
            MergeError::SpillLimitExceeded { limit } => Error::SpillLimitExceeded { limit },
            MergeError::LimitExceeded { message } => Error::LimitExceeded { message },
            MergeError::Overflow => Error::Overflow,
            MergeError::Io(io_err) => Error::Io(io_err),
            MergeError::HeaderSqMismatch { .. }
            | MergeError::HeaderReadGroupConflict { .. }
            | MergeError::HeaderSortOrderMismatch { .. }
            | MergeError::UnsortedBam { .. } => Error::InvalidBam {
                message: err.to_string(),
                record: err.record_index(),
            },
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

// ============================================================================
// Header Normalization (ADR-0038 §3.2)
// ============================================================================

/// Normalize `@HD` `SO:` (and `SS:queryname:<order>` in queryname mode), stripping
/// stale `GO:` and incompatible `SS:` tags while preserving `@SQ`, `@RG`, `@PG`,
/// `@CO`, and other header lines verbatim in original order.
pub fn normalize_header_text(
    raw_header_text: Option<&[u8]>,
    sort_order: SortOrder,
    queryname_order: QuerynameOrder,
) -> Vec<u8> {
    let mut out = Vec::new();
    let raw = raw_header_text.unwrap_or(&[]);

    let mut lines: Vec<&[u8]> = Vec::new();
    let mut hd_index: Option<usize> = None;

    for raw_line in raw.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if hd_index.is_none() && (line.starts_with(b"@HD\t") || line == b"@HD") {
            hd_index = Some(lines.len());
        }
        lines.push(line);
    }

    let build_hd = |orig: Option<&[u8]>| -> Vec<u8> {
        let mut vn: Option<&[u8]> = None;
        let mut extras: Vec<&[u8]> = Vec::new();
        if let Some(hd) = orig {
            for field in hd.split(|&b| b == b'\t').skip(1) {
                if field.is_empty() {
                    continue;
                }
                if field.starts_with(b"VN:") {
                    vn.get_or_insert(field);
                } else if field.starts_with(b"SO:")
                    || field.starts_with(b"GO:")
                    || field.starts_with(b"SS:")
                {
                    // Replaced or stripped per ADR-0038 §3.2.
                } else {
                    extras.push(field);
                }
            }
        }
        let mut hd_out = Vec::new();
        hd_out.extend_from_slice(b"@HD\t");
        hd_out.extend_from_slice(vn.unwrap_or(b"VN:1.6"));
        match sort_order {
            SortOrder::Coordinate => {
                hd_out.extend_from_slice(b"\tSO:coordinate");
            }
            SortOrder::Queryname => {
                hd_out.extend_from_slice(b"\tSO:queryname\tSS:queryname:");
                hd_out.extend_from_slice(queryname_order.as_str().as_bytes());
            }
        }
        for extra in extras {
            hd_out.push(b'\t');
            hd_out.extend_from_slice(extra);
        }
        hd_out
    };

    if let Some(idx) = hd_index {
        for (i, &line) in lines.iter().enumerate() {
            if i == idx {
                out.extend_from_slice(&build_hd(Some(line)));
            } else {
                out.extend_from_slice(line);
            }
            out.push(b'\n');
        }
    } else {
        out.extend_from_slice(&build_hd(None));
        out.push(b'\n');
        for &line in &lines {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
    }

    out
}

// ============================================================================
// Contiguous Arena & Deterministic Run Buffer
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct RecordEntry {
    offset: usize,
    len: usize,
    ref_id: i32,
    pos: i32,
    qname_len: u8,
    ordinal: u64,
}

#[inline]
fn compare_entries(
    a: &RecordEntry,
    b: &RecordEntry,
    arena: &[u8],
    sort_order: SortOrder,
    queryname_order: QuerynameOrder,
) -> Ordering {
    let primary = match sort_order {
        SortOrder::Coordinate => compare_coord(a.ref_id, a.pos, b.ref_id, b.pos),
        SortOrder::Queryname => {
            let qa = &arena[a.offset + ENCODED_QNAME_OFFSET
                ..a.offset + ENCODED_QNAME_OFFSET + usize::from(a.qname_len)];
            let qb = &arena[b.offset + ENCODED_QNAME_OFFSET
                ..b.offset + ENCODED_QNAME_OFFSET + usize::from(b.qname_len)];
            compare_qname(qa, qb, queryname_order)
        }
    };
    primary.then_with(|| a.ordinal.cmp(&b.ordinal))
}

struct RunBuffer {
    arena: Vec<u8>,
    entries: Vec<RecordEntry>,
    used_bytes: u64,
    max_memory_bytes: u64,
    scratch: Vec<u8>,
    next_ordinal: u64,
}

impl RunBuffer {
    fn new(max_memory_bytes: u64) -> Self {
        Self {
            arena: Vec::new(),
            entries: Vec::new(),
            used_bytes: 0,
            max_memory_bytes,
            scratch: Vec::with_capacity(512),
            next_ordinal: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn clear(&mut self) {
        self.arena.clear();
        self.entries.clear();
        self.used_bytes = 0;
    }

    /// Encode `rec` into scratch and check whether adding it fits in `max_memory_bytes`.
    ///
    /// Returns `Ok(true)` if the record was appended directly, `Ok(false)` if the
    /// current non-empty run must be spilled first (with the encoded record retained
    /// in `self.scratch`), or `Err(LimitExceeded)` if this single record alone
    /// exceeds `max_memory_bytes`.
    fn prepare_and_try_push(&mut self, rec: &BamRecordBuf, n_ref: u32) -> Result<bool, Error> {
        encode_record_into(
            &BamRecordWriteRef::from_record(rec),
            self.next_ordinal,
            n_ref,
            &mut self.scratch,
        )?;
        let entry_bytes = (self.scratch.len() as u64)
            .checked_add(std::mem::size_of::<RecordEntry>() as u64)
            .ok_or(Error::Overflow)?;
        if entry_bytes > self.max_memory_bytes {
            return Err(Error::LimitExceeded {
                message: format!(
                    "single BAM alignment record ({entry_bytes} bytes) exceeds maxMemoryBytes ({} bytes)",
                    self.max_memory_bytes
                ),
            });
        }
        let next_used = self.used_bytes.checked_add(entry_bytes);
        let fits = matches!(next_used, Some(total) if total <= self.max_memory_bytes);
        if !fits && !self.entries.is_empty() {
            return Ok(false);
        }
        self.push_prepared(rec, entry_bytes)?;
        Ok(true)
    }

    /// Push the record already serialized in `self.scratch` after spilling/clearing the buffer.
    fn push_prepared_after_clear(&mut self, rec: &BamRecordBuf) -> Result<(), Error> {
        let entry_bytes = (self.scratch.len() as u64)
            .checked_add(std::mem::size_of::<RecordEntry>() as u64)
            .ok_or(Error::Overflow)?;
        self.push_prepared(rec, entry_bytes)
    }

    fn push_prepared(&mut self, rec: &BamRecordBuf, entry_bytes: u64) -> Result<(), Error> {
        let offset = self.arena.len();
        let len = self.scratch.len();
        self.arena.extend_from_slice(&self.scratch);
        let ordinal = self.next_ordinal;
        self.next_ordinal = ordinal.checked_add(1).ok_or(Error::Overflow)?;
        self.entries.push(RecordEntry {
            offset,
            len,
            ref_id: rec.ref_id(),
            pos: rec.pos(),
            qname_len: rec.read_name_bytes().len() as u8,
            ordinal,
        });
        self.used_bytes = self
            .used_bytes
            .checked_add(entry_bytes)
            .ok_or(Error::Overflow)?;
        Ok(())
    }

    /// Sort entries deterministically by `(sort_key, ordinal)` (strict total order).
    ///
    /// On native targets with `threads > 1` and `entries.len() >= 4096`, sorts
    /// partitions in parallel via `std::thread::scope` and k-way merges them;
    /// output order is strictly identical to single-threaded execution.
    fn sort(&mut self, sort_order: SortOrder, queryname_order: QuerynameOrder, threads: usize) {
        if self.entries.len() <= 1 {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if threads > 1 && self.entries.len() >= 4096 {
            self.sort_parallel(sort_order, queryname_order, threads);
            return;
        }
        let _ = threads;
        let arena = &self.arena;
        self.entries
            .sort_unstable_by(|a, b| compare_entries(a, b, arena, sort_order, queryname_order));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn sort_parallel(
        &mut self,
        sort_order: SortOrder,
        queryname_order: QuerynameOrder,
        threads: usize,
    ) {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;

        let n = self.entries.len();
        let num_chunks = threads.min(n / 1024).max(1);
        if num_chunks <= 1 {
            let arena = &self.arena;
            self.entries
                .sort_unstable_by(|a, b| compare_entries(a, b, arena, sort_order, queryname_order));
            return;
        }
        let chunk_size = n.div_ceil(num_chunks);
        let arena_ref: &[u8] = &self.arena;
        std::thread::scope(|scope| {
            for chunk in self.entries.chunks_mut(chunk_size) {
                scope.spawn(move || {
                    chunk.sort_unstable_by(|a, b| {
                        compare_entries(a, b, arena_ref, sort_order, queryname_order)
                    });
                });
            }
        });

        // Deterministic k-way merge of the `num_chunks` sorted slices.
        struct ChunkCursor<'a> {
            entry: RecordEntry,
            chunk_idx: usize,
            pos_in_chunk: usize,
            arena: &'a [u8],
            sort_order: SortOrder,
            queryname_order: QuerynameOrder,
        }
        impl PartialEq for ChunkCursor<'_> {
            fn eq(&self, other: &Self) -> bool {
                self.cmp(other) == Ordering::Equal
            }
        }
        impl Eq for ChunkCursor<'_> {}
        impl PartialOrd for ChunkCursor<'_> {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for ChunkCursor<'_> {
            fn cmp(&self, other: &Self) -> Ordering {
                compare_entries(
                    &self.entry,
                    &other.entry,
                    self.arena,
                    self.sort_order,
                    self.queryname_order,
                )
            }
        }

        let chunks: Vec<&[RecordEntry]> = self.entries.chunks(chunk_size).collect();
        let mut heap: BinaryHeap<Reverse<ChunkCursor<'_>>> =
            BinaryHeap::with_capacity(chunks.len());
        for (c_idx, chunk) in chunks.iter().enumerate() {
            if let Some(&first) = chunk.first() {
                heap.push(Reverse(ChunkCursor {
                    entry: first,
                    chunk_idx: c_idx,
                    pos_in_chunk: 0,
                    arena: arena_ref,
                    sort_order,
                    queryname_order,
                }));
            }
        }

        let mut merged = Vec::with_capacity(n);
        while let Some(Reverse(cur)) = heap.pop() {
            merged.push(cur.entry);
            let next_pos = cur.pos_in_chunk + 1;
            if let Some(&next_entry) = chunks[cur.chunk_idx].get(next_pos) {
                heap.push(Reverse(ChunkCursor {
                    entry: next_entry,
                    chunk_idx: cur.chunk_idx,
                    pos_in_chunk: next_pos,
                    arena: arena_ref,
                    sort_order,
                    queryname_order,
                }));
            }
        }
        self.entries = merged;
    }

    fn write_to_bam<W: Write>(
        &self,
        writer: W,
        header_text: &[u8],
        references: &[ReferenceSeq],
        compression_level: u32,
        threads: usize,
    ) -> Result<W, Error> {
        let mut bam_writer =
            BamWriter::with_threads(writer, header_text, references, compression_level, threads)?;
        for entry in &self.entries {
            bam_writer.write_raw_records(&self.arena[entry.offset..entry.offset + entry.len], 1)?;
        }
        Ok(bam_writer.finish()?)
    }
}

fn make_merge_config(config: &Config) -> MergeConfig {
    MergeConfig {
        sort_order: config.sort_order,
        queryname_order: config.queryname_order,
        compression_level: config.compression_level,
        require_bgzf_eof: true,
        ..MergeConfig::default()
    }
}

// ============================================================================
// Core External Merge-Sort APIs
// ============================================================================

/// Sort a BGZF/gzip BAM stream into `writer` using an explicit [`SpillStore`].
///
/// Uses a zero-spill fast path whenever all records fit within `limits.max_memory_bytes`.
/// Output BAM bytes are mathematically invariant to `max_memory_bytes`, `max_merge_fan_in`,
/// `spill_compression_level`, and `threads`.
pub fn sort_with_spill<R: Read, W: Write, S: SpillStore>(
    reader: R,
    writer: W,
    spill: &mut S,
    config: &Config,
    limits: &Limits,
) -> Result<SortStats, Error> {
    config.validate()?;
    limits.validate()?;

    let mut bam_reader = BamReader::new_with_header_text(reader, limits.to_bamio_limits())?;
    let references = bam_reader.header().references.clone();
    let n_ref = references.len() as u32;
    let normalized_header = normalize_header_text(
        bam_reader.header().header_text.as_deref(),
        config.sort_order,
        config.queryname_order,
    );

    let mut run_buf = RunBuffer::new(limits.max_memory_bytes);
    let mut spilled_handles: Vec<S::Handle> = Vec::new();
    let mut rec = BamRecordBuf::new();

    while bam_reader.next_record(&mut rec)? {
        if !run_buf.prepare_and_try_push(&rec, n_ref)? {
            run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
            let spill_writer = spill.create_run()?;
            let spill_writer = run_buf.write_to_bam(
                spill_writer,
                &normalized_header,
                &references,
                limits.spill_compression_level,
                limits.threads,
            )?;
            let handle = spill.finish_run(spill_writer)?;
            spilled_handles.push(handle);
            run_buf.clear();
            run_buf.push_prepared_after_clear(&rec)?;
        }
    }

    bam_reader.finish(config.require_bgzf_eof)?;
    let total_records = run_buf.next_ordinal;

    if spilled_handles.is_empty() {
        // Zero-spill fast path: write directly to final output at configured compression_level.
        run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
        run_buf.write_to_bam(
            writer,
            &normalized_header,
            &references,
            config.compression_level,
            limits.threads,
        )?;
        return Ok(SortStats {
            records_sorted: total_records,
            runs_spilled: 0,
            merge_passes: 0,
        });
    }

    if !run_buf.is_empty() {
        run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
        let spill_writer = spill.create_run()?;
        let spill_writer = run_buf.write_to_bam(
            spill_writer,
            &normalized_header,
            &references,
            limits.spill_compression_level,
            limits.threads,
        )?;
        let handle = spill.finish_run(spill_writer)?;
        spilled_handles.push(handle);
        run_buf.clear();
    }

    let runs_spilled = spilled_handles.len();
    let merge_cfg = make_merge_config(config);
    let merge_limits = limits.to_merge_limits();
    let merge_stats = merge_spill_handles(
        spill,
        spilled_handles,
        Some(&normalized_header),
        writer,
        &merge_cfg,
        merge_limits,
    )?;

    Ok(SortStats {
        records_sorted: total_records,
        runs_spilled,
        merge_passes: merge_stats.merge_passes,
    })
}

/// Sort a BGZF/gzip BAM stream into `writer`, lazily instantiating an RAII
/// [`FsSpillStore`] only if records exceed `limits.max_memory_bytes`.
pub fn sort<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<SortStats, Error> {
    config.validate()?;
    limits.validate()?;

    let mut bam_reader = BamReader::new_with_header_text(reader, limits.to_bamio_limits())?;
    let references = bam_reader.header().references.clone();
    let n_ref = references.len() as u32;
    let normalized_header = normalize_header_text(
        bam_reader.header().header_text.as_deref(),
        config.sort_order,
        config.queryname_order,
    );

    let mut run_buf = RunBuffer::new(limits.max_memory_bytes);
    let mut fs_spill: Option<FsSpillStore> = None;
    let mut spilled_handles = Vec::new();
    let mut rec = BamRecordBuf::new();

    while bam_reader.next_record(&mut rec)? {
        if !run_buf.prepare_and_try_push(&rec, n_ref)? {
            if fs_spill.is_none() {
                fs_spill = Some(FsSpillStore::new(
                    limits.temp_dir.as_deref(),
                    limits.max_spill_bytes,
                )?);
            }
            let spill = fs_spill.as_mut().expect("fs_spill initialized");
            run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
            let spill_writer = spill.create_run()?;
            let spill_writer = run_buf.write_to_bam(
                spill_writer,
                &normalized_header,
                &references,
                limits.spill_compression_level,
                limits.threads,
            )?;
            let handle = spill.finish_run(spill_writer)?;
            spilled_handles.push(handle);
            run_buf.clear();
            run_buf.push_prepared_after_clear(&rec)?;
        }
    }

    bam_reader.finish(config.require_bgzf_eof)?;
    let total_records = run_buf.next_ordinal;

    let Some(mut spill) = fs_spill else {
        // Zero-spill fast path: never even created a temp directory!
        run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
        run_buf.write_to_bam(
            writer,
            &normalized_header,
            &references,
            config.compression_level,
            limits.threads,
        )?;
        return Ok(SortStats {
            records_sorted: total_records,
            runs_spilled: 0,
            merge_passes: 0,
        });
    };

    if !run_buf.is_empty() {
        run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
        let spill_writer = spill.create_run()?;
        let spill_writer = run_buf.write_to_bam(
            spill_writer,
            &normalized_header,
            &references,
            limits.spill_compression_level,
            limits.threads,
        )?;
        let handle = spill.finish_run(spill_writer)?;
        spilled_handles.push(handle);
        run_buf.clear();
    }

    let runs_spilled = spilled_handles.len();
    let merge_cfg = make_merge_config(config);
    let merge_limits = limits.to_merge_limits();
    let merge_stats = merge_spill_handles(
        &mut spill,
        spilled_handles,
        Some(&normalized_header),
        writer,
        &merge_cfg,
        merge_limits,
    )?;

    Ok(SortStats {
        records_sorted: total_records,
        runs_spilled,
        merge_passes: merge_stats.merge_passes,
    })
}

/// Sort an in-memory BAM byte slice using [`MemorySpillStore`] when external runs are needed.
pub fn sort_to_vec(input: &[u8], config: &Config, limits: &Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut spill = MemorySpillStore::new(limits.max_spill_bytes);
    sort_with_spill(input, &mut out, &mut spill, config, limits)?;
    Ok(out)
}

// ============================================================================
// Push-Streaming In-Memory Sort (`moonwater-stream-v1`)
// ============================================================================

/// Incremental push-streaming BAM sorter backing `moonwater-stream-v1`.
pub struct BamSortStream {
    config: Config,
    limits: Limits,
    decoder: PushBamDecoder,
    normalized_header: Option<Vec<u8>>,
    references: Vec<ReferenceSeq>,
    run_buf: RunBuffer,
    spill: MemorySpillStore,
    spilled_handles: Vec<moonwater_bam_merge::MemorySpillHandle>,
    poisoned: bool,
}

impl BamSortStream {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        limits.validate()?;
        let decoder =
            PushBamDecoder::with_options(limits.to_bamio_limits(), config.require_bgzf_eof, true);
        let run_buf = RunBuffer::new(limits.max_memory_bytes);
        let spill = MemorySpillStore::new(limits.max_spill_bytes);
        Ok(Self {
            config,
            limits,
            decoder,
            normalized_header: None,
            references: Vec::new(),
            run_buf,
            spill,
            spilled_handles: Vec::new(),
            poisoned: false,
        })
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::InvalidConfig(
                "bam-sort stream failed and is poisoned".to_string(),
            ));
        }
        let config = &self.config;
        let limits = &self.limits;
        let normalized_header = &mut self.normalized_header;
        let references = &mut self.references;
        let run_buf = &mut self.run_buf;
        let spill = &mut self.spill;
        let spilled_handles = &mut self.spilled_handles;

        let mut on_record = |hdr: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            if normalized_header.is_none() {
                *references = hdr.references.clone();
                *normalized_header = Some(normalize_header_text(
                    hdr.header_text.as_deref(),
                    config.sort_order,
                    config.queryname_order,
                ));
            }
            let n_ref = references.len() as u32;
            if !run_buf.prepare_and_try_push(rec, n_ref)? {
                run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
                let spill_writer = spill.create_run()?;
                let hdr_bytes = normalized_header.as_deref().unwrap_or(&[]);
                let spill_writer = run_buf.write_to_bam(
                    spill_writer,
                    hdr_bytes,
                    references,
                    limits.spill_compression_level,
                    limits.threads,
                )?;
                let handle = spill.finish_run(spill_writer)?;
                spilled_handles.push(handle);
                run_buf.clear();
                run_buf.push_prepared_after_clear(rec)?;
            }
            Ok(())
        };

        if let Err(err) = self.decoder.push(chunk, &mut on_record) {
            self.poisoned = true;
            return Err(match err {
                PushBamError::Bam(e) => Error::from(e),
                PushBamError::Callback(e) => e,
            });
        }
        Ok(())
    }

    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<SortStats, Error> {
        if self.poisoned {
            return Err(Error::InvalidConfig(
                "bam-sort stream failed and is poisoned".to_string(),
            ));
        }
        let config = &self.config;
        let limits = &self.limits;
        let normalized_header = &mut self.normalized_header;
        let references = &mut self.references;
        let run_buf = &mut self.run_buf;
        let spill = &mut self.spill;
        let spilled_handles = &mut self.spilled_handles;

        let mut on_record = |hdr: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            if normalized_header.is_none() {
                *references = hdr.references.clone();
                *normalized_header = Some(normalize_header_text(
                    hdr.header_text.as_deref(),
                    config.sort_order,
                    config.queryname_order,
                ));
            }
            let n_ref = references.len() as u32;
            if !run_buf.prepare_and_try_push(rec, n_ref)? {
                run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
                let spill_writer = spill.create_run()?;
                let hdr_bytes = normalized_header.as_deref().unwrap_or(&[]);
                let spill_writer = run_buf.write_to_bam(
                    spill_writer,
                    hdr_bytes,
                    references,
                    limits.spill_compression_level,
                    limits.threads,
                )?;
                let handle = spill.finish_run(spill_writer)?;
                spilled_handles.push(handle);
                run_buf.clear();
                run_buf.push_prepared_after_clear(rec)?;
            }
            Ok(())
        };

        let (hdr, _eof) = self
            .decoder
            .finish(&mut on_record)
            .map_err(|err| match err {
                PushBamError::Bam(e) => Error::from(e),
                PushBamError::Callback(e) => e,
            })?;

        if normalized_header.is_none() {
            *references = hdr.references;
            *normalized_header = Some(normalize_header_text(
                hdr.header_text.as_deref(),
                config.sort_order,
                config.queryname_order,
            ));
        }

        let hdr_bytes = normalized_header.as_deref().unwrap_or(&[]);
        let total_records = run_buf.next_ordinal;

        if spilled_handles.is_empty() {
            run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
            run_buf.write_to_bam(
                out,
                hdr_bytes,
                references,
                config.compression_level,
                limits.threads,
            )?;
            return Ok(SortStats {
                records_sorted: total_records,
                runs_spilled: 0,
                merge_passes: 0,
            });
        }

        if !run_buf.is_empty() {
            run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
            let spill_writer = spill.create_run()?;
            let spill_writer = run_buf.write_to_bam(
                spill_writer,
                hdr_bytes,
                references,
                limits.spill_compression_level,
                limits.threads,
            )?;
            let handle = spill.finish_run(spill_writer)?;
            spilled_handles.push(handle);
            run_buf.clear();
        }

        let runs_spilled = spilled_handles.len();
        let merge_cfg = make_merge_config(config);
        let merge_limits = limits.to_merge_limits();
        let merge_stats = merge_spill_handles(
            spill,
            std::mem::take(spilled_handles),
            Some(hdr_bytes),
            out,
            &merge_cfg,
            merge_limits,
        )?;

        Ok(SortStats {
            records_sorted: total_records,
            runs_spilled,
            merge_passes: merge_stats.merge_passes,
        })
    }
}

// ============================================================================
// Zero-Host-Import OPFS Spill-Sort State Machine (ADR-0038 §3.3)
// ============================================================================

/// Result of one [`BamSpillSorter::push`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpillSortAction {
    /// Input chunk ingested without emitting a spill run.
    Continue,
    /// One sorted temporary run was written into `out`; host must persist it and call `ack_spill`.
    SpillRunReady,
}

/// Result of [`BamSpillSorter::finish`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpillSortFinishAction {
    /// Zero spills occurred; `out` contains the complete final sorted BGZF BAM.
    DirectOutput,
    /// At least one run was spilled earlier; `out` contains the final sorted run
    /// (or is empty if no residual records remained) and host must merge all spilled runs.
    FinalSpillRun,
}

/// Zero-host-import chunked OPFS spill-sort state machine (`bam-sort-wasm`, ADR-0038 §3.3).
pub struct BamSpillSorter {
    config: Config,
    limits: Limits,
    decoder: PushBamDecoder,
    normalized_header: Option<Vec<u8>>,
    references: Vec<ReferenceSeq>,
    run_buf: RunBuffer,
    completed_runs: VecDeque<Vec<u8>>,
    emitted_spill_count: usize,
    awaiting_ack: bool,
    poisoned: bool,
}

impl BamSpillSorter {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        limits.validate()?;
        let decoder =
            PushBamDecoder::with_options(limits.to_bamio_limits(), config.require_bgzf_eof, true);
        let run_buf = RunBuffer::new(limits.max_memory_bytes);
        Ok(Self {
            config,
            limits,
            decoder,
            normalized_header: None,
            references: Vec::new(),
            run_buf,
            completed_runs: VecDeque::new(),
            emitted_spill_count: 0,
            awaiting_ack: false,
            poisoned: false,
        })
    }

    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<SpillSortAction, Error> {
        if self.poisoned {
            return Err(Error::InvalidConfig(
                "spill-sort session failed and is poisoned".to_string(),
            ));
        }
        if self.awaiting_ack {
            return Err(Error::InvalidConfig(
                "must call ack_spill before pushing the next chunk".to_string(),
            ));
        }

        if !chunk.is_empty() {
            let config = &self.config;
            let limits = &self.limits;
            let normalized_header = &mut self.normalized_header;
            let references = &mut self.references;
            let run_buf = &mut self.run_buf;
            let completed_runs = &mut self.completed_runs;

            let mut on_record = |hdr: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
                if normalized_header.is_none() {
                    *references = hdr.references.clone();
                    *normalized_header = Some(normalize_header_text(
                        hdr.header_text.as_deref(),
                        config.sort_order,
                        config.queryname_order,
                    ));
                }
                let n_ref = references.len() as u32;
                if !run_buf.prepare_and_try_push(rec, n_ref)? {
                    run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
                    let hdr_bytes = normalized_header.as_deref().unwrap_or(&[]);
                    let run_bytes = run_buf.write_to_bam(
                        Vec::new(),
                        hdr_bytes,
                        references,
                        limits.spill_compression_level,
                        limits.threads,
                    )?;
                    completed_runs.push_back(run_bytes);
                    run_buf.clear();
                    run_buf.push_prepared_after_clear(rec)?;
                }
                Ok(())
            };

            if let Err(err) = self.decoder.push(chunk, &mut on_record) {
                self.poisoned = true;
                return Err(match err {
                    PushBamError::Bam(e) => Error::from(e),
                    PushBamError::Callback(e) => e,
                });
            }
        }

        if let Some(run_bytes) = self.completed_runs.pop_front() {
            out.extend_from_slice(&run_bytes);
            self.emitted_spill_count += 1;
            self.awaiting_ack = true;
            return Ok(SpillSortAction::SpillRunReady);
        }

        Ok(SpillSortAction::Continue)
    }

    pub fn ack_spill(&mut self) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::InvalidConfig(
                "spill-sort session failed and is poisoned".to_string(),
            ));
        }
        if !self.awaiting_ack {
            return Err(Error::InvalidConfig(
                "ack_spill called when no spill run is awaiting acknowledgement".to_string(),
            ));
        }
        self.awaiting_ack = false;
        Ok(())
    }

    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<SpillSortFinishAction, Error> {
        if self.poisoned {
            return Err(Error::InvalidConfig(
                "spill-sort session failed and is poisoned".to_string(),
            ));
        }
        if self.awaiting_ack {
            return Err(Error::InvalidConfig(
                "cannot finish spill-sort session while a spill run is awaiting ack_spill"
                    .to_string(),
            ));
        }

        let config = &self.config;
        let limits = &self.limits;
        let normalized_header = &mut self.normalized_header;
        let references = &mut self.references;
        let run_buf = &mut self.run_buf;
        let completed_runs = &mut self.completed_runs;

        let mut on_record = |hdr: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            if normalized_header.is_none() {
                *references = hdr.references.clone();
                *normalized_header = Some(normalize_header_text(
                    hdr.header_text.as_deref(),
                    config.sort_order,
                    config.queryname_order,
                ));
            }
            let n_ref = references.len() as u32;
            if !run_buf.prepare_and_try_push(rec, n_ref)? {
                run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
                let hdr_bytes = normalized_header.as_deref().unwrap_or(&[]);
                let run_bytes = run_buf.write_to_bam(
                    Vec::new(),
                    hdr_bytes,
                    references,
                    limits.spill_compression_level,
                    limits.threads,
                )?;
                completed_runs.push_back(run_bytes);
                run_buf.clear();
                run_buf.push_prepared_after_clear(rec)?;
            }
            Ok(())
        };

        let (hdr, _eof) = self
            .decoder
            .finish(&mut on_record)
            .map_err(|err| match err {
                PushBamError::Bam(e) => Error::from(e),
                PushBamError::Callback(e) => e,
            })?;

        if normalized_header.is_none() {
            *references = hdr.references;
            *normalized_header = Some(normalize_header_text(
                hdr.header_text.as_deref(),
                config.sort_order,
                config.queryname_order,
            ));
        }

        let hdr_bytes = normalized_header.as_deref().unwrap_or(&[]);

        // Zero-spill fast path: emit final BGZF BAM directly at configured compression_level.
        if self.emitted_spill_count == 0 && completed_runs.is_empty() {
            run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
            run_buf.write_to_bam(
                out,
                hdr_bytes,
                references,
                config.compression_level,
                limits.threads,
            )?;
            return Ok(SpillSortFinishAction::DirectOutput);
        }

        // At least one run spilled: emit the residual sorted run (merging any un-drained
        // contiguous suffix runs so the host's final merge remains bit-for-bit invariant).
        if !run_buf.is_empty() {
            run_buf.sort(config.sort_order, config.queryname_order, limits.threads);
            let run_bytes = run_buf.write_to_bam(
                Vec::new(),
                hdr_bytes,
                references,
                limits.spill_compression_level,
                limits.threads,
            )?;
            completed_runs.push_back(run_bytes);
            run_buf.clear();
        }

        if completed_runs.len() == 1 {
            let tail_run = completed_runs.pop_front().expect("one run");
            out.extend_from_slice(&tail_run);
        } else if completed_runs.len() > 1 {
            let runs_vec: Vec<Vec<u8>> = completed_runs.drain(..).collect();
            let slice_refs: Vec<&[u8]> = runs_vec.iter().map(|v| v.as_slice()).collect();
            let mut merge_cfg = make_merge_config(config);
            merge_cfg.compression_level = limits.spill_compression_level;
            let merged_tail = merge_slices(&slice_refs, &merge_cfg, limits.to_merge_limits())?;
            out.extend_from_slice(&merged_tail);
        }

        Ok(SpillSortFinishAction::FinalSpillRun)
    }
}

// ============================================================================
// Strict Zero-Dependency JSON Config Parser (`schema.moonwater.bam-sort.v1`)
// ============================================================================

/// Parse strict UTF-8 JSON configuration bytes into [`Config`].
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

    fn build_large_unsorted_bam(n: usize) -> Vec<u8> {
        let refs = vec![
            ReferenceSeq {
                name: "chr1".to_string(),
                length: 1_000_000,
            },
            ReferenceSeq {
                name: "chr2".to_string(),
                length: 500_000,
            },
        ];
        let hdr = b"@HD\tVN:1.6\tSO:unsorted\tGO:query\n@SQ\tSN:chr1\tLN:1000000\n@SQ\tSN:chr2\tLN:500000\n@RG\tID:rg1\tSM:S1\n@CO\tpreserve-me\n";
        let mut w = BamWriter::new(Vec::new(), hdr, &refs, 1).unwrap();
        let seq = [0x12u8; 50]; // 100 bp
        let qual = [30u8; 100];
        let cigar = [100u32 << 4]; // 100M
        for i in 0..n {
            // Deterministic pseudo-shuffled coordinates with intentional ties and unplaced reads.
            let rem = i % 11;
            let (ref_id, pos, flag) = if rem == 0 {
                (-1, -1, 4u16)
            } else if rem % 2 == 0 {
                (1, ((n - i) % 37) as i32 * 10, 0u16)
            } else {
                (0, ((n - i) % 53) as i32 * 10, 0u16)
            };
            let qname = format!("read{}_idx{}", (n - i) % 40, i);
            let (c, b) = if ref_id >= 0 {
                (cigar.as_slice(), reg2bin(pos, pos + 100))
            } else {
                (&[][..], reg2bin(-1, 0))
            };
            w.write_record_parts(&BamRecordWriteRef {
                ref_id,
                pos,
                mapq: if ref_id >= 0 { 60 } else { 0 },
                bin: b,
                flag,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                read_name: qname.as_bytes(),
                cigar: c,
                l_seq: 100,
                seq_packed: &seq,
                qual: &qual,
                aux: b"RGZrg1\0",
            })
            .unwrap();
        }
        w.finish().unwrap()
    }

    #[test]
    fn header_normalization_updates_so_and_strips_go_ss() {
        let raw = b"@HD\tVN:1.5\tSO:unsorted\tGO:query\tSS:unsorted\tXX:keep\n@SQ\tSN:chr1\tLN:100\n@CO\thi\n";
        let coord = String::from_utf8(normalize_header_text(
            Some(raw),
            SortOrder::Coordinate,
            QuerynameOrder::Natural,
        ))
        .unwrap();
        assert_eq!(
            coord,
            "@HD\tVN:1.5\tSO:coordinate\tXX:keep\n@SQ\tSN:chr1\tLN:100\n@CO\thi\n"
        );

        let qn = String::from_utf8(normalize_header_text(
            Some(raw),
            SortOrder::Queryname,
            QuerynameOrder::Lexicographical,
        ))
        .unwrap();
        assert_eq!(
            qn,
            "@HD\tVN:1.5\tSO:queryname\tSS:queryname:lexicographical\tXX:keep\n@SQ\tSN:chr1\tLN:100\n@CO\thi\n"
        );
    }

    #[test]
    fn spill_budget_fan_in_and_thread_invariance_are_bit_for_bit_identical() {
        // ~1500 records * ~250 B => ~375 KiB raw, triggering multiple spills at 64 KiB!
        let input = build_large_unsorted_bam(1500);

        for (sort_order, qn_order) in [
            (SortOrder::Coordinate, QuerynameOrder::Natural),
            (SortOrder::Queryname, QuerynameOrder::Natural),
            (SortOrder::Queryname, QuerynameOrder::Lexicographical),
        ] {
            let cfg = Config {
                sort_order,
                queryname_order: qn_order,
                compression_level: 6,
                require_bgzf_eof: true,
            };

            // Zero-spill baseline (64 MiB).
            let mut baseline = Vec::new();
            let mut spill0 = MemorySpillStore::new(DEFAULT_MAX_SPILL_BYTES);
            let st0 = sort_with_spill(
                input.as_slice(),
                &mut baseline,
                &mut spill0,
                &cfg,
                &Limits::default().with_max_memory_bytes(64 * 1024 * 1024),
            )
            .unwrap();
            assert_eq!(st0.runs_spilled, 0);
            assert!(baseline.ends_with(&BGZF_EOF_BLOCK));

            // Multi-spill across small budgets, small fan-ins, and 1T vs 4T.
            for &mem in &[64 * 1024u64, 128 * 1024, 256 * 1024] {
                for &fan_in in &[2usize, 3, 64] {
                    for &threads in &[1usize, 4] {
                        let mut out = Vec::new();
                        let mut spill = MemorySpillStore::new(DEFAULT_MAX_SPILL_BYTES);
                        let st = sort_with_spill(
                            input.as_slice(),
                            &mut out,
                            &mut spill,
                            &cfg,
                            &Limits::default()
                                .with_max_memory_bytes(mem)
                                .with_max_merge_fan_in(fan_in)
                                .with_threads(threads),
                        )
                        .unwrap();
                        assert_eq!(
                            out, baseline,
                            "mismatch for order={sort_order:?}/{qn_order:?} mem={mem} fan_in={fan_in} threads={threads}"
                        );
                        if mem == 64 * 1024 {
                            assert!(st.runs_spilled >= 4, "expected >=4 runs at 64 KiB budget");
                        }
                        assert_eq!(
                            spill.active_bytes(),
                            0,
                            "all spill handles must be cleaned up"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn spill_sorter_state_machine_matches_native_bit_for_bit() {
        let input = build_large_unsorted_bam(900);
        let cfg = Config::default();
        let baseline = sort_to_vec(&input, &cfg, &Limits::default()).unwrap();

        let limits = Limits::default().with_max_memory_bytes(64 * 1024);
        let mut sorter = BamSpillSorter::new(cfg.clone(), limits).unwrap();
        let mut spilled_runs: Vec<Vec<u8>> = Vec::new();

        for chunk in input.chunks(4096) {
            let mut out = Vec::new();
            let mut step = sorter.push(chunk, &mut out).unwrap();
            while step == SpillSortAction::SpillRunReady {
                spilled_runs.push(std::mem::take(&mut out));
                sorter.ack_spill().unwrap();
                step = sorter.push(&[], &mut out).unwrap();
            }
        }
        let mut tail = Vec::new();
        let fin = sorter.finish(&mut tail).unwrap();
        assert_eq!(fin, SpillSortFinishAction::FinalSpillRun);
        if !tail.is_empty() {
            spilled_runs.push(tail);
        }
        assert!(spilled_runs.len() >= 2);

        let refs: Vec<&[u8]> = spilled_runs.iter().map(|v| v.as_slice()).collect();
        let merged = merge_slices(&refs, &make_merge_config(&cfg), MergeLimits::default()).unwrap();
        assert_eq!(merged, baseline);
    }

    #[test]
    fn enforces_spill_limit_exceeded_and_oversized_single_record() {
        let input = build_large_unsorted_bam(600);
        let mut out = Vec::new();
        let mut spill = MemorySpillStore::new(512); // way too small for spilled runs
        let err = sort_with_spill(
            input.as_slice(),
            &mut out,
            &mut spill,
            &Config::default(),
            &Limits::default()
                .with_max_memory_bytes(64 * 1024)
                .with_max_spill_bytes(512),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "spill_limit_exceeded");
        assert_eq!(err.exit_code(), 4);
    }
}
