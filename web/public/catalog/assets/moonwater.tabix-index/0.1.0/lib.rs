//! Moonwater Microtool: `moonwater.tabix-index`
//! Version: `0.1.0`
//! Contract: `specs/tools/tabix-index-v1.md` (ADR-0033)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter reusing `moonwater-bamio` / `moonwater-bgzf`
//! (ADR-0004/ADR-0012 pure-Rust `flate2` / `miniz_oxide` + `crc32fast`, 0 new external
//! crates, `#![forbid(unsafe_code)]`, 0 WASM host imports).
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! Single-pass streaming Tabix v1 (`.tbi`, `TBI\x01`) and CSIv1 (`.csi`, `CSI\x01`)
//! indexer for BGZF-compressed coordinate-sorted VCF, BED, and GFF3/GTF files.
//!
//! ```
//! use moonwater_bamio::{compress_bgzf_bytes_into, BGZF_EOF_BLOCK};
//! use moonwater_tabix_index::{index_to_vec, Config, Limits, Preset};
//!
//! let mut bgzf = Vec::new();
//! compress_bgzf_bytes_into(b"chr1\t100\t200\tfeat1\n", 6, &mut bgzf).unwrap();
//! bgzf.extend_from_slice(&BGZF_EOF_BLOCK);
//!
//! let cfg = Config::new(Preset::Bed);
//! let tbi = index_to_vec(&bgzf, &cfg, Limits::default()).unwrap();
//! assert!(tbi.ends_with(&BGZF_EOF_BLOCK));
//! ```

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::io::{self, Read, Write};

use moonwater_bamio::index::{meta_bin_id, Chunk, VirtualOffset, DEFAULT_MAX_INDEX_BYTES};
use moonwater_bamio::{
    compress_bgzf_bytes_into, inflate_bgzf_block, probe_bgzf_block_len, BgzfHeaderStatus,
};

pub use moonwater_bamio::BGZF_EOF_BLOCK;

/// Default maximum uncompressed record line length (4 MiB).
pub const DEFAULT_MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Default maximum distinct chromosome count (10,000,000).
pub const DEFAULT_MAX_REFERENCES: usize = 10_000_000;
/// Default maximum total decompressed bytes (4 GiB).
pub const DEFAULT_MAX_DECOMPRESSED_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Default maximum serialized uncompressed index bytes (256 MiB).
pub const DEFAULT_MAX_OUTPUT_INDEX_BYTES: usize = DEFAULT_MAX_INDEX_BYTES;
/// Maximum BGZF compressed file offset representable in a 48-bit virtual offset (`2^48 - 1`).
const MAX_BGZF_COFFSET: u64 = (1u64 << 48) - 1;
/// Hard Tabix v1 `.tbi` coordinate ceiling (`2^29 = 536,870,912` bp).
pub const TBI_MAX_COORD: u64 = 1u64 << 29;

/// Tabix preset (`vcf`, `bed`, or `gff`) — explicit format contract, never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// VCF 4.x (`format=0x2`, `col_seq=1`, `col_beg=2`, `col_end=0`, `meta='#'`, `skip=0`).
    Vcf,
    /// BED3+ (`format=0x10000` `TBX_UCSC`, `col_seq=1`, `col_beg=2`, `col_end=3`, `meta='#'`, `skip=0`).
    Bed,
    /// GFF3/GTF (`format=0x0`, `col_seq=1`, `col_beg=4`, `col_end=5`, `meta='#'`, `skip=0`).
    Gff,
}

impl Preset {
    pub const fn as_str(self) -> &'static str {
        match self {
            Preset::Vcf => "vcf",
            Preset::Bed => "bed",
            Preset::Gff => "gff",
        }
    }

    pub const fn format_flags(self) -> i32 {
        match self {
            Preset::Vcf => 0x0002,
            Preset::Bed => 0x10000,
            Preset::Gff => 0x0000,
        }
    }

    pub const fn col_seq(self) -> i32 {
        1
    }

    pub const fn col_beg(self) -> i32 {
        match self {
            Preset::Vcf | Preset::Bed => 2,
            Preset::Gff => 4,
        }
    }

    pub const fn col_end(self) -> i32 {
        match self {
            Preset::Vcf => 0,
            Preset::Bed => 3,
            Preset::Gff => 5,
        }
    }

    pub const fn meta_char(self) -> u8 {
        b'#'
    }

    pub const fn skip_lines(self) -> i32 {
        0
    }
}

/// Target binary index format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IndexFormat {
    /// BGZF-compressed Tabix v1 (`.tbi`, `TBI\x01`, `minShift=14`, `depth=5`).
    #[default]
    Tbi,
    /// BGZF-compressed CSIv1 (`.csi`, `CSI\x01`, Tabix auxiliary header).
    Csi,
}

impl IndexFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            IndexFormat::Tbi => "tbi",
            IndexFormat::Csi => "csi",
        }
    }
}

/// Explicit scientific configuration (`schema.moonwater.tabix-index.v1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub preset: Preset,
    pub index_format: IndexFormat,
    pub min_shift: u32,
    pub depth: u32,
    pub compression_level: u32,
    pub require_bgzf_eof: bool,
}

impl Config {
    pub const fn new(preset: Preset) -> Self {
        Self {
            preset,
            index_format: IndexFormat::Tbi,
            min_shift: 14,
            depth: 5,
            compression_level: 6,
            require_bgzf_eof: false,
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        if !(1..=30).contains(&self.min_shift) {
            return Err(Error::InvalidConfig(format!(
                "minShift must be in 1..=30, got {}",
                self.min_shift
            )));
        }
        if !(1..=10).contains(&self.depth) {
            return Err(Error::InvalidConfig(format!(
                "depth must be in 1..=10, got {}",
                self.depth
            )));
        }
        if self.min_shift + 3 * self.depth > 62 {
            return Err(Error::InvalidConfig(format!(
                "minShift + 3 * depth ({}) exceeds maximum 62",
                self.min_shift + 3 * self.depth
            )));
        }
        if self.compression_level > 9 {
            return Err(Error::InvalidConfig(format!(
                "compressionLevel must be in 0..=9, got {}",
                self.compression_level
            )));
        }
        if self.index_format == IndexFormat::Tbi && (self.min_shift != 14 || self.depth != 5) {
            return Err(Error::InvalidConfig(format!(
                "indexFormat \"tbi\" requires minShift=14 and depth=5 (got minShift={}, depth={})",
                self.min_shift, self.depth
            )));
        }
        Ok(())
    }

    #[inline]
    pub const fn max_coord(&self) -> u64 {
        match self.index_format {
            IndexFormat::Tbi => TBI_MAX_COORD,
            IndexFormat::Csi => 1u64 << (self.min_shift + 3 * self.depth),
        }
    }
}

/// Defensive execution limits (not scientific configuration).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_references: usize,
    pub max_decompressed_bytes: u64,
    pub max_index_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_references: DEFAULT_MAX_REFERENCES,
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_index_bytes: DEFAULT_MAX_OUTPUT_INDEX_BYTES,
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
}

/// Structured, PHI-safe error type (`specs/tools/tabix-index-v1.md` §5).
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    Io(io::Error),
    InvalidBgzf(String),
    MissingBgzfEof,
    TruncatedInput(String),
    InvalidRecord {
        line: u64,
        record: u64,
        message: String,
    },
    UnsortedRecords {
        line: u64,
        record: u64,
        message: String,
    },
    CoordinateExceedsTbiLimit {
        line: u64,
        record: u64,
        coord: u64,
    },
    CoordinateExceedsCsiLimit {
        line: u64,
        record: u64,
        coord: u64,
        limit: u64,
    },
    LineTooLong {
        line: u64,
        limit: usize,
    },
    DecompressedTooLarge {
        limit: u64,
    },
    TooManyReferences {
        limit: usize,
    },
    IndexTooLarge {
        limit: usize,
    },
    Overflow(&'static str),
}

impl Error {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::Io(_) => "io_error",
            Error::InvalidBgzf(_) => "invalid_bgzf",
            Error::MissingBgzfEof => "missing_bgzf_eof",
            Error::TruncatedInput(_) => "truncated_input",
            Error::InvalidRecord { .. } => "invalid_record",
            Error::UnsortedRecords { .. } => "unsorted_records",
            Error::CoordinateExceedsTbiLimit { .. } => "coordinate_exceeds_tbi_limit",
            Error::CoordinateExceedsCsiLimit { .. } => "coordinate_exceeds_csi_limit",
            Error::LineTooLong { .. } => "line_too_long",
            Error::DecompressedTooLarge { .. } => "decompressed_too_large",
            Error::TooManyReferences { .. } => "too_many_references",
            Error::IndexTooLarge { .. } => "index_too_large",
            Error::Overflow(_) => "overflow",
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Error::InvalidConfig(_) => 3,
            Error::Io(_) => 1,
            Error::InvalidBgzf(_)
            | Error::MissingBgzfEof
            | Error::TruncatedInput(_)
            | Error::InvalidRecord { .. }
            | Error::UnsortedRecords { .. }
            | Error::CoordinateExceedsTbiLimit { .. }
            | Error::CoordinateExceedsCsiLimit { .. }
            | Error::Overflow(_) => 2,
            Error::LineTooLong { .. }
            | Error::DecompressedTooLarge { .. }
            | Error::TooManyReferences { .. }
            | Error::IndexTooLarge { .. } => 4,
        }
    }

    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            Error::LineTooLong { .. }
                | Error::DecompressedTooLarge { .. }
                | Error::TooManyReferences { .. }
                | Error::IndexTooLarge { .. }
        )
    }

    pub fn line(&self) -> Option<u64> {
        match self {
            Error::InvalidRecord { line, .. }
            | Error::UnsortedRecords { line, .. }
            | Error::CoordinateExceedsTbiLimit { line, .. }
            | Error::CoordinateExceedsCsiLimit { line, .. }
            | Error::LineTooLong { line, .. } => Some(*line),
            _ => None,
        }
    }

    pub fn record_index(&self) -> Option<u64> {
        match self {
            Error::InvalidRecord { record, .. }
            | Error::UnsortedRecords { record, .. }
            | Error::CoordinateExceedsTbiLimit { record, .. }
            | Error::CoordinateExceedsCsiLimit { record, .. } => Some(*record),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::InvalidBgzf(msg) => write!(f, "invalid BGZF input: {msg}"),
            Error::MissingBgzfEof => write!(f, "missing trailing 28-byte BGZF EOF marker"),
            Error::TruncatedInput(msg) => write!(f, "truncated BGZF input: {msg}"),
            Error::InvalidRecord {
                line,
                record,
                message,
            } => write!(f, "invalid record #{record} at line {line}: {message}"),
            Error::UnsortedRecords {
                line,
                record,
                message,
            } => write!(f, "unsorted record #{record} at line {line}: {message}"),
            Error::CoordinateExceedsTbiLimit {
                line,
                record,
                coord,
            } => write!(
                f,
                "record #{record} at line {line}: coordinate {coord} exceeds .tbi 2^29 limit ({TBI_MAX_COORD}); use indexFormat=\"csi\""
            ),
            Error::CoordinateExceedsCsiLimit {
                line,
                record,
                coord,
                limit,
            } => write!(
                f,
                "record #{record} at line {line}: coordinate {coord} exceeds .csi limit ({limit})"
            ),
            Error::LineTooLong { line, limit } => {
                write!(f, "line {line} exceeds max_line_bytes ({limit})")
            }
            Error::DecompressedTooLarge { limit } => {
                write!(f, "decompressed stream exceeds max_decompressed_bytes ({limit})")
            }
            Error::TooManyReferences { limit } => {
                write!(f, "contig count exceeds max_references ({limit})")
            }
            Error::IndexTooLarge { limit } => {
                write!(f, "serialized index exceeds max_index_bytes ({limit})")
            }
            Error::Overflow(ctx) => write!(f, "integer overflow: {ctx}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

/// Parse `schema.moonwater.tabix-index.v1` JSON configuration.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| Error::InvalidConfig(format!("config is not valid UTF-8: {e}")))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidConfig(
            "config must specify required `preset` (\"vcf\", \"bed\", or \"gff\")".into(),
        ));
    }
    let mut parser = JsonParser::new(trimmed);
    let obj = parser.parse_object()?;
    parser.expect_eof()?;

    let mut preset: Option<Preset> = None;
    let mut index_format = IndexFormat::Tbi;
    let mut min_shift = 14u32;
    let mut depth = 5u32;
    let mut compression_level = 6u32;
    let mut require_bgzf_eof = false;

    for (k, v) in obj {
        match k.as_str() {
            "preset" => {
                let s = v
                    .as_str()
                    .ok_or_else(|| Error::InvalidConfig("`preset` must be a string".into()))?;
                preset = Some(match s {
                    "vcf" => Preset::Vcf,
                    "bed" => Preset::Bed,
                    "gff" => Preset::Gff,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "`preset` must be \"vcf\", \"bed\", or \"gff\", got \"{other}\""
                        )))
                    }
                });
            }
            "indexFormat" => {
                let s = v
                    .as_str()
                    .ok_or_else(|| Error::InvalidConfig("`indexFormat` must be a string".into()))?;
                index_format = match s {
                    "tbi" => IndexFormat::Tbi,
                    "csi" => IndexFormat::Csi,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "`indexFormat` must be \"tbi\" or \"csi\", got \"{other}\""
                        )))
                    }
                };
            }
            "minShift" => {
                min_shift = v
                    .as_u32()
                    .ok_or_else(|| Error::InvalidConfig("`minShift` must be an integer".into()))?;
            }
            "depth" => {
                depth = v
                    .as_u32()
                    .ok_or_else(|| Error::InvalidConfig("`depth` must be an integer".into()))?;
            }
            "compressionLevel" => {
                compression_level = v.as_u32().ok_or_else(|| {
                    Error::InvalidConfig("`compressionLevel` must be an integer".into())
                })?;
            }
            "requireBgzfEof" => {
                require_bgzf_eof = v.as_bool().ok_or_else(|| {
                    Error::InvalidConfig("`requireBgzfEof` must be a boolean".into())
                })?;
            }
            unknown => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config key `{unknown}`"
                )));
            }
        }
    }

    let preset = preset.ok_or_else(|| {
        Error::InvalidConfig(
            "missing required config key `preset` (\"vcf\", \"bed\", or \"gff\")".into(),
        )
    })?;
    let cfg = Config {
        preset,
        index_format,
        min_shift,
        depth,
        compression_level,
        require_bgzf_eof,
    };
    cfg.validate()?;
    Ok(cfg)
}

// ---------------------------------------------------------------------------
// Exact CSIv1 / Tabix binning & linear index helpers
// ---------------------------------------------------------------------------

/// Compute exact CSIv1 / Tabix `reg2bin(beg, end, min_shift, depth)` for 0-based
/// half-open `[beg, end)` (`beg < end`).
#[inline]
pub fn reg2bin(beg: u64, end: u64, min_shift: u32, depth: u32) -> u32 {
    let end_incl = end.saturating_sub(1);
    let mut s = min_shift;
    let mut t = ((1u64 << (3 * depth)) - 1) / 7;
    for l in (0..=depth).rev() {
        if (beg >> s) == (end_incl >> s) {
            return (t + (beg >> s)) as u32;
        }
        s += 3;
        if l > 0 {
            t -= 1u64 << (3 * (l - 1));
        }
    }
    0
}

#[inline]
fn bin_first_window(bin: u32, depth: u32) -> u64 {
    let b = u64::from(bin);
    let mut first_at_level = 0u64;
    for l in 0..=depth {
        let count_at_level = 1u64 << (3 * l);
        let next_level_start = first_at_level + count_at_level;
        if b < next_level_start {
            let idx_in_level = b - first_at_level;
            return idx_in_level << (3 * (depth - l));
        }
        first_at_level = next_level_start;
    }
    0
}

#[derive(Debug, Default)]
struct RefIndexBuilder {
    bins: BTreeMap<u32, Vec<Chunk>>,
    ioffset: Vec<Option<VirtualOffset>>,
    /// Prefix-maximum `(max_w_end, first_voffset)` frontier used for CSI `loffset`
    /// without allocating a dense `ioffset` vector over large `u64` coordinate spaces.
    csi_frontiers: Vec<(u64, VirtualOffset)>,
    first_voffset: Option<VirtualOffset>,
    last_voffset: VirtualOffset,
    record_count: u64,
    last_bin: Option<u32>,
}

impl RefIndexBuilder {
    fn push_record(
        &mut self,
        beg: u64,
        end: u64,
        chunk: Chunk,
        min_shift: u32,
        depth: u32,
        build_linear_index: bool,
    ) -> usize {
        if self.first_voffset.is_none() {
            self.first_voffset = Some(chunk.start);
        }
        self.last_voffset = chunk.end;
        self.record_count += 1;

        let mut delta_bytes = 0usize;
        let bin = reg2bin(beg, end, min_shift, depth);
        let is_new_bin = !self.bins.contains_key(&bin);
        let entry = self.bins.entry(bin).or_default();
        if is_new_bin {
            delta_bytes = delta_bytes.saturating_add(16);
        }
        if self.last_bin == Some(bin) {
            if let Some(last) = entry.last_mut() {
                last.end = chunk.end;
            } else {
                entry.push(chunk);
                delta_bytes = delta_bytes.saturating_add(16);
            }
        } else if let Some(last) = entry.last_mut() {
            if last.end == chunk.start || last.end.coffset() == chunk.start.coffset() {
                last.end = chunk.end;
            } else {
                entry.push(chunk);
                delta_bytes = delta_bytes.saturating_add(16);
            }
        } else {
            entry.push(chunk);
            delta_bytes = delta_bytes.saturating_add(16);
        }
        self.last_bin = Some(bin);

        if build_linear_index {
            let w_start = (beg >> min_shift) as usize;
            let w_end = (end.saturating_sub(1) >> min_shift) as usize;
            if self.ioffset.len() <= w_end {
                let added = (w_end + 1) - self.ioffset.len();
                self.ioffset.resize(w_end + 1, None);
                delta_bytes = delta_bytes.saturating_add(added.saturating_mul(8));
            }
            for slot in &mut self.ioffset[w_start..=w_end] {
                if slot.is_none() {
                    *slot = Some(chunk.start);
                }
            }
        } else {
            let w_end_u64 = end.saturating_sub(1) >> min_shift;
            if self
                .csi_frontiers
                .last()
                .is_none_or(|&(max_we, _)| w_end_u64 > max_we)
            {
                self.csi_frontiers.push((w_end_u64, chunk.start));
            }
        }
        delta_bytes
    }

    fn finalize_linear_index(&mut self) {
        if self.ioffset.len() <= 1 {
            return;
        }
        for i in (0..self.ioffset.len() - 1).rev() {
            if self.ioffset[i].is_none() {
                self.ioffset[i] = self.ioffset[i + 1];
            }
        }
    }

    fn csi_loffset(&self, first_w: u64) -> VirtualOffset {
        let idx = self.csi_frontiers.partition_point(|&(we, _)| we < first_w);
        self.csi_frontiers
            .get(idx)
            .map(|&(_, vo)| vo)
            .unwrap_or(VirtualOffset(0))
    }
}

// ---------------------------------------------------------------------------
// Single-pass streaming BGZF Tabix/CSI indexer
// ---------------------------------------------------------------------------

/// Streaming single-pass BGZF Tabix (`.tbi`) and CSIv1 (`.csi`) indexer.
pub struct TabixIndexStream {
    config: Config,
    limits: Limits,
    compressed_buf: Vec<u8>,
    compressed_pos: usize,
    total_compressed_consumed: u64,
    total_decompressed: u64,
    saw_bgzf_eof: bool,
    inflate_buf: Vec<u8>,

    // Current line accumulator with exact BGZF virtual offsets.
    line_buf: Vec<u8>,
    line_start_voffset: Option<VirtualOffset>,
    last_block_end_voffset: VirtualOffset,
    line_number: u64,
    record_index: u64,

    // Ordered reference state.
    ref_names: Vec<String>,
    ref_builders: Vec<RefIndexBuilder>,
    finished_chroms: HashSet<String>,
    current_chrom: Option<String>,
    last_beg: u64,
    estimated_index_bytes: usize,

    failed: bool,
    finished: bool,
}

impl TabixIndexStream {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            config,
            limits,
            compressed_buf: Vec::new(),
            compressed_pos: 0,
            total_compressed_consumed: 0,
            total_decompressed: 0,
            saw_bgzf_eof: false,
            inflate_buf: Vec::new(),
            line_buf: Vec::new(),
            line_start_voffset: None,
            last_block_end_voffset: VirtualOffset(0),
            line_number: 0,
            record_index: 0,
            ref_names: Vec::new(),
            ref_builders: Vec::new(),
            finished_chroms: HashSet::new(),
            current_chrom: None,
            last_beg: 0,
            estimated_index_bytes: 0,
            failed: false,
            finished: false,
        })
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.failed || self.finished {
            return Err(Error::InvalidConfig(
                "tabix-index stream is already finished or failed".into(),
            ));
        }
        let res = self.push_inner(chunk);
        if res.is_err() {
            self.failed = true;
        }
        res
    }

    fn push_inner(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if chunk.is_empty() {
            return Ok(());
        }
        self.compressed_buf.extend_from_slice(chunk);

        loop {
            let unread = &self.compressed_buf[self.compressed_pos..];
            if unread.is_empty() {
                self.compressed_buf.clear();
                self.compressed_pos = 0;
                break;
            }
            match probe_bgzf_block_len(unread).map_err(|e| Error::InvalidBgzf(e.to_string()))? {
                BgzfHeaderStatus::NeedMore => break,
                BgzfHeaderStatus::Ready {
                    total_len: block_len,
                } => {
                    if unread.len() < block_len {
                        break;
                    }
                    let coffset = self.total_compressed_consumed;
                    if coffset > MAX_BGZF_COFFSET {
                        return Err(Error::Overflow("BGZF coffset exceeds 2^48 - 1"));
                    }
                    let next_coffset = coffset
                        .checked_add(block_len as u64)
                        .ok_or(Error::Overflow("compressed offset overflow"))?;
                    let block =
                        &self.compressed_buf[self.compressed_pos..self.compressed_pos + block_len];
                    let is_eof_marker = block == BGZF_EOF_BLOCK;
                    inflate_bgzf_block(block, &mut self.inflate_buf)
                        .map_err(|e| Error::InvalidBgzf(e.to_string()))?;

                    self.compressed_pos += block_len;
                    self.total_compressed_consumed = next_coffset;
                    self.saw_bgzf_eof = is_eof_marker;

                    let block_plain_len = self.inflate_buf.len();
                    self.total_decompressed = self
                        .total_decompressed
                        .checked_add(block_plain_len as u64)
                        .ok_or(Error::Overflow("decompressed byte counter overflow"))?;
                    if self.total_decompressed > self.limits.max_decompressed_bytes {
                        return Err(Error::DecompressedTooLarge {
                            limit: self.limits.max_decompressed_bytes,
                        });
                    }

                    self.last_block_end_voffset = VirtualOffset::from_parts(next_coffset, 0);
                    if block_plain_len > 0 {
                        let plain = std::mem::take(&mut self.inflate_buf);
                        self.process_decompressed_block(coffset, next_coffset, &plain)?;
                        self.inflate_buf = plain;
                    }
                }
            }
        }

        if self.compressed_pos > 0 && self.compressed_pos >= self.compressed_buf.len() / 2 {
            self.compressed_buf.drain(..self.compressed_pos);
            self.compressed_pos = 0;
        }
        Ok(())
    }

    fn process_decompressed_block(
        &mut self,
        coffset: u64,
        next_coffset: u64,
        plain: &[u8],
    ) -> Result<(), Error> {
        let mut i = 0usize;
        while i < plain.len() {
            if self.line_start_voffset.is_none() {
                self.line_start_voffset = Some(VirtualOffset::from_parts(coffset, i as u16));
            }
            if let Some(rel_nl) = plain[i..].iter().position(|&b| b == b'\n') {
                let nl_pos = i + rel_nl;
                let seg = &plain[i..nl_pos];
                if self.line_buf.len() + seg.len() > self.limits.max_line_bytes {
                    return Err(Error::LineTooLong {
                        line: self.line_number + 1,
                        limit: self.limits.max_line_bytes,
                    });
                }
                self.line_buf.extend_from_slice(seg);
                let start_vo = self
                    .line_start_voffset
                    .take()
                    .expect("line start virtual offset set");
                let end_vo = if nl_pos + 1 < plain.len() {
                    VirtualOffset::from_parts(coffset, (nl_pos + 1) as u16)
                } else {
                    VirtualOffset::from_parts(next_coffset, 0)
                };
                self.index_completed_line(start_vo, end_vo)?;
                self.line_buf.clear();
                i = nl_pos + 1;
            } else {
                let seg = &plain[i..];
                if self.line_buf.len() + seg.len() > self.limits.max_line_bytes {
                    return Err(Error::LineTooLong {
                        line: self.line_number + 1,
                        limit: self.limits.max_line_bytes,
                    });
                }
                self.line_buf.extend_from_slice(seg);
                break;
            }
        }
        Ok(())
    }

    fn index_completed_line(
        &mut self,
        start_vo: VirtualOffset,
        end_vo: VirtualOffset,
    ) -> Result<(), Error> {
        self.line_number += 1;
        let line_no = self.line_number;

        let mut line = self.line_buf.as_slice();
        if line.ends_with(b"\r") {
            line = &line[..line.len() - 1];
        }
        if line.starts_with(&[self.config.preset.meta_char()]) {
            return Ok(());
        }
        if line.is_empty() {
            return Err(Error::InvalidRecord {
                line: line_no,
                record: self.record_index,
                message: "unexpected empty data line".into(),
            });
        }

        let rec_idx = self.record_index;
        let (chrom, beg, end) = parse_record_coords(self.config.preset, line, line_no, rec_idx)?;

        let max_coord = self.config.max_coord();
        if end > max_coord {
            return match self.config.index_format {
                IndexFormat::Tbi => Err(Error::CoordinateExceedsTbiLimit {
                    line: line_no,
                    record: rec_idx,
                    coord: end,
                }),
                IndexFormat::Csi => Err(Error::CoordinateExceedsCsiLimit {
                    line: line_no,
                    record: rec_idx,
                    coord: end,
                    limit: max_coord,
                }),
            };
        }

        // Enforce contiguous chromosome grouping and non-decreasing start coordinate.
        match &self.current_chrom {
            Some(cur) if cur == chrom => {
                if beg < self.last_beg {
                    return Err(Error::UnsortedRecords {
                        line: line_no,
                        record: rec_idx,
                        message: format!(
                            "contig moved backward from 0-based start {} to {beg}",
                            self.last_beg
                        ),
                    });
                }
                self.last_beg = beg;
            }
            Some(_) => {
                if self.finished_chroms.contains(chrom) {
                    return Err(Error::UnsortedRecords {
                        line: line_no,
                        record: rec_idx,
                        message: "contig reappeared after another contig had already started"
                            .into(),
                    });
                }
                if self.ref_names.len() >= self.limits.max_references {
                    return Err(Error::TooManyReferences {
                        limit: self.limits.max_references,
                    });
                }
                if let Some(prev) = self.current_chrom.replace(chrom.to_string()) {
                    self.finished_chroms.insert(prev);
                }
                self.ref_names.push(chrom.to_string());
                self.ref_builders.push(RefIndexBuilder::default());
                self.estimated_index_bytes = self
                    .estimated_index_bytes
                    .saturating_add(chrom.len().saturating_add(16));
                self.last_beg = beg;
            }
            None => {
                if self.limits.max_references == 0 {
                    return Err(Error::TooManyReferences { limit: 0 });
                }
                self.current_chrom = Some(chrom.to_string());
                self.ref_names.push(chrom.to_string());
                self.ref_builders.push(RefIndexBuilder::default());
                self.estimated_index_bytes = self
                    .estimated_index_bytes
                    .saturating_add(chrom.len().saturating_add(16));
                self.last_beg = beg;
            }
        }

        let builder = self.ref_builders.last_mut().expect("active ref builder");
        let delta = builder.push_record(
            beg,
            end,
            Chunk {
                start: start_vo,
                end: end_vo,
            },
            self.config.min_shift,
            self.config.depth,
            self.config.index_format == IndexFormat::Tbi,
        );
        self.estimated_index_bytes = self.estimated_index_bytes.saturating_add(delta);
        if self.estimated_index_bytes > self.limits.max_index_bytes {
            return Err(Error::IndexTooLarge {
                limit: self.limits.max_index_bytes,
            });
        }
        self.record_index += 1;
        Ok(())
    }

    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        if self.failed || self.finished {
            return Err(Error::InvalidConfig(
                "tabix-index stream is already finished or failed".into(),
            ));
        }
        self.finished = true;

        let unread = &self.compressed_buf[self.compressed_pos..];
        if !unread.is_empty() {
            return Err(Error::TruncatedInput(format!(
                "{} trailing byte(s) did not form a complete BGZF block",
                unread.len()
            )));
        }
        if self.total_compressed_consumed == 0 {
            return Err(Error::InvalidBgzf(
                "empty input; expected BGZF-compressed stream".into(),
            ));
        }
        if self.config.require_bgzf_eof && !self.saw_bgzf_eof {
            return Err(Error::MissingBgzfEof);
        }

        // Flush a final line without trailing '\n'.
        if !self.line_buf.is_empty() {
            let start_vo = self
                .line_start_voffset
                .take()
                .expect("line start virtual offset set");
            let end_vo = self.last_block_end_voffset;
            self.index_completed_line(start_vo, end_vo)?;
            self.line_buf.clear();
        }

        for builder in &mut self.ref_builders {
            builder.finalize_linear_index();
        }

        let mut payload = Vec::new();
        match self.config.index_format {
            IndexFormat::Tbi => self.serialize_tbi(&mut payload)?,
            IndexFormat::Csi => self.serialize_csi(&mut payload)?,
        }
        if payload.len() > self.limits.max_index_bytes {
            return Err(Error::IndexTooLarge {
                limit: self.limits.max_index_bytes,
            });
        }

        compress_bgzf_bytes_into(&payload, self.config.compression_level, out)
            .map_err(|e| Error::InvalidBgzf(e.to_string()))?;
        out.extend_from_slice(&BGZF_EOF_BLOCK);
        Ok(())
    }

    fn build_names_blob(&self) -> Result<Vec<u8>, Error> {
        let mut names = Vec::new();
        for name in &self.ref_names {
            names.extend_from_slice(name.as_bytes());
            names.push(0);
        }
        if i32::try_from(names.len()).is_err() {
            return Err(Error::Overflow(
                "tabix sequence name table exceeds i32::MAX",
            ));
        }
        Ok(names)
    }

    fn serialize_tbi(&self, buf: &mut Vec<u8>) -> Result<(), Error> {
        let n_ref = i32::try_from(self.ref_builders.len())
            .map_err(|_| Error::Overflow("reference count exceeds i32::MAX"))?;
        let names = self.build_names_blob()?;
        let p = self.config.preset;

        buf.extend_from_slice(b"TBI\x01");
        buf.extend_from_slice(&n_ref.to_le_bytes());
        buf.extend_from_slice(&p.format_flags().to_le_bytes());
        buf.extend_from_slice(&p.col_seq().to_le_bytes());
        buf.extend_from_slice(&p.col_beg().to_le_bytes());
        buf.extend_from_slice(&p.col_end().to_le_bytes());
        buf.extend_from_slice(&(p.meta_char() as i32).to_le_bytes());
        buf.extend_from_slice(&p.skip_lines().to_le_bytes());
        buf.extend_from_slice(&(names.len() as i32).to_le_bytes());
        buf.extend_from_slice(&names);

        let meta_bin = meta_bin_id(5); // 37450
        for r in &self.ref_builders {
            let has_meta = r.first_voffset.is_some();
            let n_bin = i32::try_from(r.bins.len() + usize::from(has_meta))
                .map_err(|_| Error::Overflow("n_bin exceeds i32::MAX"))?;
            buf.extend_from_slice(&n_bin.to_le_bytes());
            for (&bin_id, chunks) in &r.bins {
                buf.extend_from_slice(&bin_id.to_le_bytes());
                let n_chunk = i32::try_from(chunks.len())
                    .map_err(|_| Error::Overflow("n_chunk exceeds i32::MAX"))?;
                buf.extend_from_slice(&n_chunk.to_le_bytes());
                for c in chunks {
                    buf.extend_from_slice(&c.start.raw().to_le_bytes());
                    buf.extend_from_slice(&c.end.raw().to_le_bytes());
                }
            }
            if let Some(first_vo) = r.first_voffset {
                buf.extend_from_slice(&meta_bin.to_le_bytes());
                buf.extend_from_slice(&2i32.to_le_bytes());
                buf.extend_from_slice(&first_vo.raw().to_le_bytes());
                buf.extend_from_slice(&r.last_voffset.raw().to_le_bytes());
                buf.extend_from_slice(&r.record_count.to_le_bytes());
                buf.extend_from_slice(&0u64.to_le_bytes());
            }
            let n_intv = i32::try_from(r.ioffset.len())
                .map_err(|_| Error::Overflow("n_intv exceeds i32::MAX"))?;
            buf.extend_from_slice(&n_intv.to_le_bytes());
            for vo in &r.ioffset {
                buf.extend_from_slice(&vo.unwrap_or(VirtualOffset(0)).raw().to_le_bytes());
            }
            if buf.len() > self.limits.max_index_bytes {
                return Err(Error::IndexTooLarge {
                    limit: self.limits.max_index_bytes,
                });
            }
        }
        buf.extend_from_slice(&0u64.to_le_bytes()); // n_no_coor = 0
        Ok(())
    }

    fn serialize_csi(&self, buf: &mut Vec<u8>) -> Result<(), Error> {
        let n_ref = i32::try_from(self.ref_builders.len())
            .map_err(|_| Error::Overflow("reference count exceeds i32::MAX"))?;
        let names = self.build_names_blob()?;
        let p = self.config.preset;

        let mut aux = Vec::with_capacity(28 + names.len());
        aux.extend_from_slice(&p.format_flags().to_le_bytes());
        aux.extend_from_slice(&p.col_seq().to_le_bytes());
        aux.extend_from_slice(&p.col_beg().to_le_bytes());
        aux.extend_from_slice(&p.col_end().to_le_bytes());
        aux.extend_from_slice(&(p.meta_char() as i32).to_le_bytes());
        aux.extend_from_slice(&p.skip_lines().to_le_bytes());
        aux.extend_from_slice(&(names.len() as i32).to_le_bytes());
        aux.extend_from_slice(&names);
        let l_aux = i32::try_from(aux.len())
            .map_err(|_| Error::Overflow("CSI aux header exceeds i32::MAX"))?;

        buf.extend_from_slice(b"CSI\x01");
        buf.extend_from_slice(&(self.config.min_shift as i32).to_le_bytes());
        buf.extend_from_slice(&(self.config.depth as i32).to_le_bytes());
        buf.extend_from_slice(&l_aux.to_le_bytes());
        buf.extend_from_slice(&aux);
        buf.extend_from_slice(&n_ref.to_le_bytes());

        let meta_bin = meta_bin_id(self.config.depth as i32);
        for r in &self.ref_builders {
            let has_meta = r.first_voffset.is_some();
            let n_bin = i32::try_from(r.bins.len() + usize::from(has_meta))
                .map_err(|_| Error::Overflow("n_bin exceeds i32::MAX"))?;
            buf.extend_from_slice(&n_bin.to_le_bytes());
            for (&bin_id, chunks) in &r.bins {
                let first_w = bin_first_window(bin_id, self.config.depth);
                let loffset = r.csi_loffset(first_w);
                buf.extend_from_slice(&bin_id.to_le_bytes());
                buf.extend_from_slice(&loffset.raw().to_le_bytes());
                let n_chunk = i32::try_from(chunks.len())
                    .map_err(|_| Error::Overflow("n_chunk exceeds i32::MAX"))?;
                buf.extend_from_slice(&n_chunk.to_le_bytes());
                for c in chunks {
                    buf.extend_from_slice(&c.start.raw().to_le_bytes());
                    buf.extend_from_slice(&c.end.raw().to_le_bytes());
                }
            }
            if let Some(first_vo) = r.first_voffset {
                buf.extend_from_slice(&meta_bin.to_le_bytes());
                buf.extend_from_slice(&0u64.to_le_bytes()); // loffset
                buf.extend_from_slice(&2i32.to_le_bytes());
                buf.extend_from_slice(&first_vo.raw().to_le_bytes());
                buf.extend_from_slice(&r.last_voffset.raw().to_le_bytes());
                buf.extend_from_slice(&r.record_count.to_le_bytes());
                buf.extend_from_slice(&0u64.to_le_bytes());
            }
            if buf.len() > self.limits.max_index_bytes {
                return Err(Error::IndexTooLarge {
                    limit: self.limits.max_index_bytes,
                });
            }
        }
        buf.extend_from_slice(&0u64.to_le_bytes()); // n_no_coor = 0
        Ok(())
    }
}

/// Parse `(chrom, 0-based beg, 0-based half-open end)` for a single record line.
fn parse_record_coords(
    preset: Preset,
    line: &[u8],
    line_no: u64,
    rec_idx: u64,
) -> Result<(&str, u64, u64), Error> {
    let err = |msg: String| Error::InvalidRecord {
        line: line_no,
        record: rec_idx,
        message: msg,
    };
    let s = std::str::from_utf8(line).map_err(|_| err("line is not valid UTF-8".into()))?;
    let mut fields = s.split('\t');

    match preset {
        Preset::Vcf => {
            let chrom = fields
                .next()
                .ok_or_else(|| err("missing CHROM column".into()))?;
            let pos_s = fields
                .next()
                .ok_or_else(|| err("missing POS column".into()))?;
            let _id = fields
                .next()
                .ok_or_else(|| err("missing ID column".into()))?;
            let ref_a = fields
                .next()
                .ok_or_else(|| err("missing REF column".into()))?;
            let alt_a = fields
                .next()
                .ok_or_else(|| err("missing ALT column".into()))?;
            let _qual = fields
                .next()
                .ok_or_else(|| err("missing QUAL column".into()))?;
            let _filter = fields
                .next()
                .ok_or_else(|| err("missing FILTER column".into()))?;
            let info = fields
                .next()
                .ok_or_else(|| err("missing INFO column".into()))?;

            validate_chrom(chrom, line_no, rec_idx)?;
            let pos: u64 = pos_s
                .parse()
                .map_err(|_| err("invalid VCF POS integer".into()))?;
            if pos == 0 {
                return Err(err("VCF POS must be >= 1".into()));
            }
            if ref_a.is_empty() {
                return Err(err("VCF REF allele must be non-empty".into()));
            }
            let beg = pos - 1;
            let is_symbolic = alt_a
                .split(',')
                .any(|a| a.len() >= 3 && a.starts_with('<') && a.ends_with('>'));
            let end = if is_symbolic || alt_a == "." {
                if let Some(end_val) = find_info_end(info) {
                    let end_1based: u64 = end_val
                        .parse()
                        .map_err(|_| err("invalid VCF INFO/END integer".into()))?;
                    if end_1based < pos {
                        return Err(err(format!(
                            "VCF INFO/END ({end_1based}) is less than POS ({pos})"
                        )));
                    }
                    end_1based
                } else {
                    beg.checked_add(ref_a.len() as u64)
                        .ok_or(Error::Overflow("VCF interval end overflow"))?
                }
            } else {
                beg.checked_add(ref_a.len() as u64)
                    .ok_or(Error::Overflow("VCF interval end overflow"))?
            };
            Ok((chrom, beg, end))
        }
        Preset::Bed => {
            let chrom = fields
                .next()
                .ok_or_else(|| err("missing BED chrom column".into()))?;
            let start_s = fields
                .next()
                .ok_or_else(|| err("missing BED start column".into()))?;
            let end_s = fields
                .next()
                .ok_or_else(|| err("missing BED end column".into()))?;
            validate_chrom(chrom, line_no, rec_idx)?;
            let beg: u64 = start_s
                .parse()
                .map_err(|_| err("invalid BED start integer".into()))?;
            let end: u64 = end_s
                .parse()
                .map_err(|_| err("invalid BED end integer".into()))?;
            if end <= beg {
                return Err(err(format!(
                    "BED interval must have end > start (got [{beg}, {end}))"
                )));
            }
            Ok((chrom, beg, end))
        }
        Preset::Gff => {
            let chrom = fields
                .next()
                .ok_or_else(|| err("missing GFF seqid column".into()))?;
            let _src = fields
                .next()
                .ok_or_else(|| err("missing GFF source column".into()))?;
            let _ty = fields
                .next()
                .ok_or_else(|| err("missing GFF type column".into()))?;
            let start_s = fields
                .next()
                .ok_or_else(|| err("missing GFF start column".into()))?;
            let end_s = fields
                .next()
                .ok_or_else(|| err("missing GFF end column".into()))?;
            validate_chrom(chrom, line_no, rec_idx)?;
            let start: u64 = start_s
                .parse()
                .map_err(|_| err("invalid GFF start integer".into()))?;
            let end: u64 = end_s
                .parse()
                .map_err(|_| err("invalid GFF end integer".into()))?;
            if start == 0 || end < start {
                return Err(err(format!(
                    "GFF interval must have 1 <= start <= end (got {start}..={end})"
                )));
            }
            Ok((chrom, start - 1, end))
        }
    }
}

fn validate_chrom(chrom: &str, line_no: u64, rec_idx: u64) -> Result<(), Error> {
    if chrom.is_empty()
        || chrom
            .bytes()
            .any(|b| b == 0 || b.is_ascii_whitespace() || b < 0x21)
    {
        return Err(Error::InvalidRecord {
            line: line_no,
            record: rec_idx,
            message: "invalid sequence/contig name".into(),
        });
    }
    Ok(())
}

fn find_info_end(info: &str) -> Option<&str> {
    if info == "." || info.is_empty() {
        return None;
    }
    for part in info.split(';') {
        if let Some(val) = part.strip_prefix("END=") {
            return Some(val);
        }
    }
    None
}

/// Convenience helper: index an in-memory BGZF buffer into a `.tbi` or `.csi` byte vector.
pub fn index_to_vec(bgzf: &[u8], config: &Config, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut stream = TabixIndexStream::new(config.clone(), limits)?;
    stream.push(bgzf)?;
    let mut out = Vec::new();
    stream.finish(&mut out)?;
    Ok(out)
}

/// Streaming reader-to-writer convenience helper.
pub fn index_reader<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    config: &Config,
    limits: Limits,
) -> Result<(), Error> {
    let mut stream = TabixIndexStream::new(config.clone(), limits)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push(&buf[..n])?;
    }
    let mut out = Vec::new();
    stream.finish(&mut out)?;
    writer.write_all(&out)?;
    writer.flush()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal strict zero-dependency JSON parser for Config
// ---------------------------------------------------------------------------

const MAX_JSON_DEPTH: usize = 64;

enum JsonValue {
    Bool(bool),
    U32(u32),
    Str(String),
    Other,
}

impl JsonValue {
    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_u32(&self) -> Option<u32> {
        match self {
            Self::U32(n) => Some(*n),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    src: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            src: s.as_bytes(),
            pos: 0,
            depth: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len()
            && matches!(self.src[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn expect_eof(&mut self) -> Result<(), Error> {
        self.skip_ws();
        if self.pos != self.src.len() {
            return Err(Error::InvalidConfig(format!(
                "trailing characters at byte offset {}",
                self.pos
            )));
        }
        Ok(())
    }

    fn enter_container(&mut self) -> Result<(), Error> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            return Err(Error::InvalidConfig(format!(
                "JSON nesting exceeds maximum depth {MAX_JSON_DEPTH}"
            )));
        }
        Ok(())
    }

    fn parse_object(&mut self) -> Result<Vec<(String, JsonValue)>, Error> {
        self.skip_ws();
        if self.peek() != Some(b'{') {
            return Err(Error::InvalidConfig("config must be a JSON object".into()));
        }
        self.enter_container()?;
        self.pos += 1;
        self.skip_ws();
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(entries);
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if !seen.insert(key.clone()) {
                return Err(Error::InvalidConfig(format!(
                    "duplicate config key `{key}`"
                )));
            }
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(Error::InvalidConfig("expected ':' after object key".into()));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected ',' or '}' in JSON object".into(),
                    ))
                }
            }
        }
        self.depth -= 1;
        Ok(entries)
    }

    fn parse_value(&mut self) -> Result<JsonValue, Error> {
        self.skip_ws();
        match self.peek() {
            Some(b'"') => Ok(JsonValue::Str(self.parse_string()?)),
            Some(b't') if self.src[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') if self.src[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(JsonValue::Bool(false))
            }
            Some(b'n') if self.src[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(JsonValue::Other)
            }
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(b'[') => {
                self.skip_array()?;
                Ok(JsonValue::Other)
            }
            Some(b'{') => {
                let _ = self.parse_object()?;
                Ok(JsonValue::Other)
            }
            _ => Err(Error::InvalidConfig(format!(
                "invalid JSON value at byte offset {}",
                self.pos
            ))),
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, Error> {
        let start = self.pos;
        let is_neg = if self.peek() == Some(b'-') {
            self.pos += 1;
            true
        } else {
            false
        };

        let int_start = self.pos;
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(Error::InvalidConfig(
                        "leading zeros not allowed in JSON number".into(),
                    ));
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(Error::InvalidConfig("invalid JSON number".into())),
        }
        if self.pos == int_start {
            return Err(Error::InvalidConfig("invalid JSON number".into()));
        }

        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            let frac_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(Error::InvalidConfig("invalid JSON fraction".into()));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(Error::InvalidConfig("invalid JSON exponent".into()));
            }
        }
        if is_float || is_neg {
            return Ok(JsonValue::Other);
        }
        let raw = std::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| Error::InvalidConfig("invalid JSON number".into()))?;
        match raw.parse::<u32>() {
            Ok(n) => Ok(JsonValue::U32(n)),
            Err(_) => Ok(JsonValue::Other),
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        if self.pos + 4 > self.src.len() {
            return Err(Error::InvalidConfig("truncated \\uXXXX escape".into()));
        }
        let mut v: u16 = 0;
        for _ in 0..4 {
            let b = self.src[self.pos];
            self.pos += 1;
            let d = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a') + 10,
                b'A'..=b'F' => u16::from(b - b'A') + 10,
                _ => {
                    return Err(Error::InvalidConfig(
                        "invalid hex digit in \\u escape".into(),
                    ))
                }
            };
            v = (v << 4) | d;
        }
        Ok(v)
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        if self.peek() != Some(b'"') {
            return Err(Error::InvalidConfig("expected JSON string".into()));
        }
        self.pos += 1;
        let mut out = String::new();
        let mut span_start = self.pos;
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            match b {
                b'"' => {
                    let seg = std::str::from_utf8(&self.src[span_start..self.pos])
                        .map_err(|_| Error::InvalidConfig("invalid UTF-8 in JSON string".into()))?;
                    out.push_str(seg);
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    let seg = std::str::from_utf8(&self.src[span_start..self.pos])
                        .map_err(|_| Error::InvalidConfig("invalid UTF-8 in JSON string".into()))?;
                    out.push_str(seg);
                    self.pos += 1;
                    if self.pos >= self.src.len() {
                        return Err(Error::InvalidConfig("unterminated escape".into()));
                    }
                    let esc = self.src[self.pos];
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
                            let u1 = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&u1) {
                                if self.pos + 2 > self.src.len()
                                    || self.src[self.pos] != b'\\'
                                    || self.src[self.pos + 1] != b'u'
                                {
                                    return Err(Error::InvalidConfig(
                                        "unpaired UTF-16 high surrogate in JSON string".into(),
                                    ));
                                }
                                self.pos += 2;
                                let u2 = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&u2) {
                                    return Err(Error::InvalidConfig(
                                        "invalid UTF-16 low surrogate in JSON string".into(),
                                    ));
                                }
                                let code = 0x1_0000
                                    + (((u32::from(u1) - 0xD800) << 10) | (u32::from(u2) - 0xDC00));
                                let ch = char::from_u32(code).ok_or_else(|| {
                                    Error::InvalidConfig("invalid unicode scalar value".into())
                                })?;
                                out.push(ch);
                            } else if (0xDC00..=0xDFFF).contains(&u1) {
                                return Err(Error::InvalidConfig(
                                    "unpaired UTF-16 low surrogate in JSON string".into(),
                                ));
                            } else {
                                let ch = char::from_u32(u32::from(u1)).ok_or_else(|| {
                                    Error::InvalidConfig("invalid unicode scalar value".into())
                                })?;
                                out.push(ch);
                            }
                        }
                        _ => {
                            return Err(Error::InvalidConfig(
                                "invalid escape sequence in JSON string".into(),
                            ))
                        }
                    }
                    span_start = self.pos;
                }
                0x00..=0x1F => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".into(),
                    ))
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".into()))
    }

    fn skip_array(&mut self) -> Result<(), Error> {
        self.enter_container()?;
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(());
        }
        loop {
            let _ = self.parse_value()?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(Error::InvalidConfig("invalid JSON array".into())),
            }
        }
        self.depth -= 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bamio::index::{CsiIndex, TbiIndex};

    fn make_bgzf(plain: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        compress_bgzf_bytes_into(plain, 6, &mut out).unwrap();
        out.extend_from_slice(&BGZF_EOF_BLOCK);
        out
    }

    #[test]
    fn indexes_vcf_bed_and_gff_into_valid_tbi_and_csi() {
        let vcf = concat!(
            "##fileformat=VCFv4.2\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
            "chr1\t100\t.\tA\tG\t50\tPASS\t.\n",
            "chr1\t20000\t.\tA\t<DEL>\t50\tPASS\tEND=25000\n",
            "chr2\t50\t.\tC\tT\t60\tPASS\t.\n",
        );
        let bgzf = make_bgzf(vcf.as_bytes());
        let tbi_bytes = index_to_vec(&bgzf, &Config::new(Preset::Vcf), Limits::default()).unwrap();
        let tbi = TbiIndex::parse(&tbi_bytes).unwrap();
        assert_eq!(tbi.header.names, vec!["chr1", "chr2"]);
        assert_eq!(tbi.header.format, 2);
        assert_eq!(tbi.references[0].meta.unwrap().mapped_count, 2);
        assert_eq!(tbi.references[1].meta.unwrap().mapped_count, 1);

        let csi_cfg = parse_config(br#"{"preset":"vcf","indexFormat":"csi"}"#).unwrap();
        let csi_bytes = index_to_vec(&bgzf, &csi_cfg, Limits::default()).unwrap();
        let csi = CsiIndex::parse(&csi_bytes).unwrap();
        assert_eq!(
            csi.tabix_header.as_ref().unwrap().names,
            vec!["chr1", "chr2"]
        );
        assert_eq!(csi.references.len(), 2);

        // BED preset
        let bed_bgzf = make_bgzf(b"#comment\nchr1\t100\t200\tf1\nchr1\t17000\t17500\tf2\n");
        let bed_tbi =
            index_to_vec(&bed_bgzf, &Config::new(Preset::Bed), Limits::default()).unwrap();
        let parsed_bed = TbiIndex::parse(&bed_tbi).unwrap();
        assert!(parsed_bed.header.is_zero_based());
        assert_eq!(parsed_bed.header.col_beg, 2);
        assert_eq!(parsed_bed.header.col_end, 3);

        // GFF preset
        let gff_bgzf = make_bgzf(b"##gff-version 3\nchr1\tsrc\tgene\t100\t200\t.\t+\t.\tID=g1\n");
        let gff_tbi =
            index_to_vec(&gff_bgzf, &Config::new(Preset::Gff), Limits::default()).unwrap();
        let parsed_gff = TbiIndex::parse(&gff_tbi).unwrap();
        assert!(!parsed_gff.header.is_zero_based());
        assert_eq!(parsed_gff.header.col_beg, 4);
        assert_eq!(parsed_gff.header.col_end, 5);
    }

    #[test]
    fn rejects_unsorted_symbolic_bad_end_and_tbi_coord_overflow() {
        // Unsorted backward start
        let unsorted = make_bgzf(b"chr1\t200\t300\nchr1\t100\t150\n");
        let err =
            index_to_vec(&unsorted, &Config::new(Preset::Bed), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "unsorted_records");

        // Reappearing chromosome
        let reappearing = make_bgzf(b"chr1\t10\t20\nchr2\t10\t20\nchr1\t30\t40\n");
        let err =
            index_to_vec(&reappearing, &Config::new(Preset::Bed), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "unsorted_records");

        // Symbolic VCF with INFO/END < POS
        let bad_sv = make_bgzf(b"#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t500\t.\tA\t<DEL>\t50\tPASS\tEND=400\n");
        let err = index_to_vec(&bad_sv, &Config::new(Preset::Vcf), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "invalid_record");

        // Exceeds TBI 2^29 limit, succeeds under CSI
        let huge = make_bgzf(b"chr1\t536870910\t536870920\n");
        let err = index_to_vec(&huge, &Config::new(Preset::Bed), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "coordinate_exceeds_tbi_limit");

        let csi_cfg = parse_config(br#"{"preset":"bed","indexFormat":"csi","depth":6}"#).unwrap();
        let ok = index_to_vec(&huge, &csi_cfg, Limits::default()).unwrap();
        assert!(ok.ends_with(&BGZF_EOF_BLOCK));
    }

    #[test]
    fn chunk_invariance_from_1_byte_to_full() {
        let mut plain =
            String::from("##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n");
        for i in 0..200u64 {
            plain.push_str(&format!(
                "chr1\t{}\t.\tA\tG\t50\tPASS\tDP={}\n",
                10 + i * 500,
                i + 1
            ));
        }
        let bgzf = make_bgzf(plain.as_bytes());
        let expected = index_to_vec(&bgzf, &Config::new(Preset::Vcf), Limits::default()).unwrap();
        for chunk_sz in [1usize, 7, 29, 128, 4096] {
            let mut s = TabixIndexStream::new(Config::new(Preset::Vcf), Limits::default()).unwrap();
            for chunk in bgzf.chunks(chunk_sz) {
                s.push(chunk).unwrap();
            }
            let mut got = Vec::new();
            s.finish(&mut got).unwrap();
            assert_eq!(got, expected, "chunk_sz={chunk_sz}");
        }
    }
}
