//! Moonwater Microtool: `moonwater.bam-index`
//! Version: `1.0.0`
//! Contract: `specs/tools/bam-index-v1.md` (ADR-0026)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter reusing `moonwater-bamio` (ADR-0004/ADR-0012
//! pure-Rust `flate2` / `miniz_oxide` + `crc32fast`, 0 new external crates,
//! `#![forbid(unsafe_code)]`, 0 WASM host imports).
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! Single-pass streaming SAMv1 §5.2 `.bai` and CSIv1 `.csi` BAM indexer with
//! strict coordinate sort-order verification (`moonwater.bam-index@1.0.0`).
//!
//! Streams a SAMv1 §4.1 BGZF-compressed SAMv1 §4.2 binary BAM file in a single
//! forward pass, tracks exact 48+16-bit BGZF virtual offsets, verifies strict
//! coordinate sort order, supports SAMv1 §4.2.2 `CG:B,I` long CIGARs and
//! unaligned `n_ref == 0` BAMs, and emits a deterministic `.bai` or
//! BGZF-compressed `.csi` index compatible with `samtools view`, `htslib`, and
//! `moonwater slice`.
//!
//! ```
//! use moonwater_bam_index::{index_to_vec, Config, Limits};
//! use moonwater_bamio::BamWriter;
//!
//! let mut bam = Vec::new();
//! let writer = BamWriter::new(&mut bam, b"@HD\tVN:1.6\n", &[], 6).unwrap();
//! writer.finish().unwrap();
//!
//! let bai = index_to_vec(&bam, &Config::default(), Limits::default()).unwrap();
//! assert_eq!(&bai[..4], b"BAI\x01");
//! ```

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::{self, Read, Write};

use moonwater_bamio::index::{meta_bin_id, Chunk, VirtualOffset, DEFAULT_MAX_INDEX_BYTES};
use moonwater_bamio::{
    compress_bgzf_bytes_into, inflate_bgzf_block, probe_bgzf_block_len, BamError, BgzfHeaderStatus,
    FLAG_UNMAPPED,
};

pub use moonwater_bamio::BGZF_EOF_BLOCK;

/// Default maximum SAM header text bytes (64 MiB).
pub const DEFAULT_MAX_HEADER_TEXT_BYTES: usize = 64 * 1024 * 1024;
/// Default maximum reference sequence count (10,000,000).
pub const DEFAULT_MAX_REFERENCES: usize = 10_000_000;
/// Default maximum single reference name bytes (1 MiB).
pub const DEFAULT_MAX_REF_NAME_BYTES: usize = 1024 * 1024;
/// Default maximum decompressed BAM stream bytes (4 GiB).
pub const DEFAULT_MAX_DECOMPRESSED_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Default maximum serialized uncompressed index bytes (256 MiB).
pub const DEFAULT_MAX_OUTPUT_INDEX_BYTES: usize = DEFAULT_MAX_INDEX_BYTES;
/// Maximum single BAM alignment record `block_size` (64 MiB).
const MAX_SINGLE_RECORD_BYTES: usize = 64 * 1024 * 1024;
/// Maximum compressed file offset representable in a SAMv1 §4.1.1 virtual offset (`2^48 - 1`).
const MAX_BGZF_COFFSET: u64 = (1u64 << 48) - 1;
/// Hard SAMv1 §5.2 `.bai` coordinate ceiling (`2^29 = 536,870,912` bp).
pub const BAI_MAX_COORD: u64 = 1u64 << 29;

/// Target binary index format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IndexFormat {
    /// Uncompressed SAMv1 §5.2 `.bai` (`BAI\x01`, `minShift = 14`, `depth = 5`).
    #[default]
    Bai,
    /// BGZF-compressed CSIv1 `.csi` (`CSI\x01`).
    Csi,
}

impl IndexFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            IndexFormat::Bai => "bai",
            IndexFormat::Csi => "csi",
        }
    }
}

/// Explicit scientific configuration for `moonwater.bam-index@1.0.0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Target binary index format (`"bai"` or `"csi"`).
    pub format: IndexFormat,
    /// Lowest-level bin size exponent ($2^{\text{minShift}}$ bp, `1..=30`, default `14`).
    pub min_shift: u32,
    /// Number of binning levels below the root (`1..=10`, default `5`).
    pub depth: u32,
    /// BGZF DEFLATE compression level for `format: "csi"` (`0..=9`, default `6`).
    pub compression_level: u32,
    /// When `true`, reject BAM inputs missing the trailing 28-byte `BGZF_EOF_BLOCK`.
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format: IndexFormat::Bai,
            min_shift: 14,
            depth: 5,
            compression_level: 6,
            require_bgzf_eof: false,
        }
    }
}

impl Config {
    /// Validate scientific configuration invariants.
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
        if self.format == IndexFormat::Bai && (self.min_shift != 14 || self.depth != 5) {
            return Err(Error::InvalidConfig(format!(
                "format \"bai\" requires minShift=14 and depth=5 (got minShift={}, depth={})",
                self.min_shift, self.depth
            )));
        }
        Ok(())
    }

    /// Maximum reference/alignment coordinate representable by this index geometry.
    #[inline]
    pub const fn max_coord(&self) -> u64 {
        match self.format {
            IndexFormat::Bai => BAI_MAX_COORD,
            IndexFormat::Csi => 1u64 << (self.min_shift + 3 * self.depth),
        }
    }
}

/// Defensive execution limits (not scientific configuration).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_header_text_bytes: usize,
    pub max_references: usize,
    pub max_ref_name_bytes: usize,
    pub max_decompressed_bytes: u64,
    pub max_index_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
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

    pub fn with_max_index_bytes(mut self, max_index_bytes: usize) -> Self {
        self.max_index_bytes = max_index_bytes;
        self
    }
}

/// Non-scientific summary counters returned alongside a completed index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IndexStats {
    pub reference_count: usize,
    pub mapped_records: u64,
    pub placed_unmapped_records: u64,
    pub unplaced_unmapped_records: u64,
    pub total_records: u64,
    pub decompressed_bytes: u64,
    pub output_bytes: u64,
}

/// Structured, PHI-safe error type for `moonwater.bam-index`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    Io(io::Error),
    InvalidBgzf(String),
    InvalidBam {
        record: Option<u64>,
        message: String,
    },
    MissingBgzfEof,
    TruncatedInput(String),
    UnsortedBam {
        record: u64,
        message: String,
    },
    CoordinateExceedsBaiLimit {
        record: Option<u64>,
        coord: u64,
    },
    CoordinateExceedsCsiLimit {
        record: Option<u64>,
        coord: u64,
        limit: u64,
    },
    DecompressedTooLarge {
        limit: u64,
    },
    HeaderTextTooLarge {
        limit: usize,
    },
    TooManyReferences {
        limit: usize,
    },
    RefNameTooLong {
        limit: usize,
    },
    IndexTooLarge {
        limit: usize,
    },
    Overflow(&'static str),
}

impl Error {
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::InvalidConfig(_) => 3,
            Error::Io(_) => 1,
            Error::InvalidBgzf(_)
            | Error::InvalidBam { .. }
            | Error::MissingBgzfEof
            | Error::TruncatedInput(_)
            | Error::UnsortedBam { .. }
            | Error::CoordinateExceedsBaiLimit { .. }
            | Error::CoordinateExceedsCsiLimit { .. } => 2,
            Error::DecompressedTooLarge { .. }
            | Error::HeaderTextTooLarge { .. }
            | Error::TooManyReferences { .. }
            | Error::RefNameTooLong { .. }
            | Error::IndexTooLarge { .. }
            | Error::Overflow(_) => 4,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::Io(_) => "io_error",
            Error::InvalidBgzf(_) => "invalid_bgzf",
            Error::InvalidBam { .. } => "invalid_bam",
            Error::MissingBgzfEof => "missing_bgzf_eof",
            Error::TruncatedInput(_) => "truncated_input",
            Error::UnsortedBam { .. } => "unsorted_bam",
            Error::CoordinateExceedsBaiLimit { .. } => "coordinate_exceeds_bai_limit",
            Error::CoordinateExceedsCsiLimit { .. } => "coordinate_exceeds_csi_limit",
            Error::DecompressedTooLarge { .. } => "decompressed_too_large",
            Error::HeaderTextTooLarge { .. } => "header_text_too_large",
            Error::TooManyReferences { .. } => "too_many_references",
            Error::RefNameTooLong { .. } => "ref_name_too_long",
            Error::IndexTooLarge { .. } => "limit_exceeded",
            Error::Overflow(_) => "overflow",
        }
    }

    pub fn is_limit(&self) -> bool {
        self.exit_code() == 4
    }

    pub fn record_index(&self) -> Option<u64> {
        match self {
            Error::InvalidBam { record, .. }
            | Error::CoordinateExceedsBaiLimit { record, .. }
            | Error::CoordinateExceedsCsiLimit { record, .. } => *record,
            Error::UnsortedBam { record, .. } => Some(*record),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::InvalidBgzf(msg) => write!(f, "invalid BGZF stream: {msg}"),
            Error::InvalidBam {
                record: Some(rec),
                message,
            } => write!(f, "invalid BAM at record {rec}: {message}"),
            Error::InvalidBam {
                record: None,
                message,
            } => write!(f, "invalid BAM: {message}"),
            Error::MissingBgzfEof => write!(
                f,
                "BAM stream is missing trailing 28-byte SAMv1 BGZF EOF block"
            ),
            Error::TruncatedInput(msg) => write!(f, "truncated BAM input: {msg}"),
            Error::UnsortedBam { record, message } => {
                write!(f, "unsorted BAM at record {record}: {message}")
            }
            Error::CoordinateExceedsBaiLimit {
                record: Some(rec),
                coord,
            } => write!(
                f,
                "alignment coordinate {coord} at record {rec} exceeds BAI 2^29 ({BAI_MAX_COORD}) limit; use format \"csi\""
            ),
            Error::CoordinateExceedsBaiLimit {
                record: None,
                coord,
            } => write!(
                f,
                "reference length {coord} exceeds BAI 2^29 ({BAI_MAX_COORD}) limit; use format \"csi\""
            ),
            Error::CoordinateExceedsCsiLimit {
                record: Some(rec),
                coord,
                limit,
            } => write!(
                f,
                "alignment coordinate {coord} at record {rec} exceeds CSI limit ({limit}); increase minShift or depth"
            ),
            Error::CoordinateExceedsCsiLimit {
                record: None,
                coord,
                limit,
            } => write!(
                f,
                "reference length {coord} exceeds CSI limit ({limit}); increase minShift or depth"
            ),
            Error::DecompressedTooLarge { limit } => {
                write!(f, "decompressed BAM exceeds limit of {limit} bytes")
            }
            Error::HeaderTextTooLarge { limit } => {
                write!(f, "BAM header text exceeds limit of {limit} bytes")
            }
            Error::TooManyReferences { limit } => {
                write!(f, "BAM reference count exceeds limit of {limit}")
            }
            Error::RefNameTooLong { limit } => {
                write!(f, "BAM reference name exceeds limit of {limit} bytes")
            }
            Error::IndexTooLarge { limit } => {
                write!(f, "serialized index exceeds limit of {limit} bytes")
            }
            Error::Overflow(ctx) => write!(f, "numeric overflow: {ctx}"),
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

impl From<BamError> for Error {
    fn from(err: BamError) -> Self {
        match err {
            BamError::Io(e) => Error::Io(e),
            BamError::InvalidGzip(msg) => Error::InvalidBgzf(msg),
            BamError::MissingBgzfEof => Error::MissingBgzfEof,
            BamError::DecompressedTooLarge { limit } => Error::DecompressedTooLarge { limit },
            BamError::HeaderTextTooLarge { limit } => Error::HeaderTextTooLarge { limit },
            BamError::TooManyReferences { limit } => Error::TooManyReferences {
                limit: limit as usize,
            },
            BamError::RefNameTooLong { limit } => Error::RefNameTooLong { limit },
            BamError::Overflow => Error::Overflow("BAM size arithmetic"),
            other => Error::InvalidBam {
                record: other.record_index(),
                message: other.to_string(),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser (schema.moonwater.bam-index.v1)
// ---------------------------------------------------------------------------

/// Strictly parse `schema.moonwater.bam-index.v1` JSON configuration bytes.
///
/// Rejects unknown fields, duplicate keys, trailing tokens, non-UTF-8 bytes,
/// wrong JSON types, and invalid `.bai`/`.csi` geometry combinations.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8 JSON".to_string()))?;
    let mut p = JsonParser::new(text);
    p.skip_ws();
    if p.peek() != Some(b'{') {
        return Err(Error::InvalidConfig(
            "config must be a JSON object".to_string(),
        ));
    }
    p.pos += 1;
    p.skip_ws();

    let mut config = Config::default();
    let mut seen_format = false;
    let mut seen_min_shift = false;
    let mut seen_depth = false;
    let mut seen_compression_level = false;
    let mut seen_require_bgzf_eof = false;

    if p.peek() == Some(b'}') {
        p.pos += 1;
        p.skip_ws();
        if !p.is_eof() {
            return Err(Error::InvalidConfig(
                "unexpected trailing tokens after config JSON object".to_string(),
            ));
        }
        config.validate()?;
        return Ok(config);
    }

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        if p.peek() != Some(b':') {
            return Err(Error::InvalidConfig(format!(
                "expected ':' after key `{key}`"
            )));
        }
        p.pos += 1;
        p.skip_ws();

        match key.as_str() {
            "format" => {
                if seen_format {
                    return Err(Error::InvalidConfig("duplicate key `format`".to_string()));
                }
                seen_format = true;
                let val = p.parse_string()?;
                config.format = match val.as_str() {
                    "bai" => IndexFormat::Bai,
                    "csi" => IndexFormat::Csi,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported format `{other}` (expected \"bai\" or \"csi\")"
                        )));
                    }
                };
            }
            "minShift" => {
                if seen_min_shift {
                    return Err(Error::InvalidConfig("duplicate key `minShift`".to_string()));
                }
                seen_min_shift = true;
                config.min_shift = p.parse_u32("minShift")?;
            }
            "depth" => {
                if seen_depth {
                    return Err(Error::InvalidConfig("duplicate key `depth`".to_string()));
                }
                seen_depth = true;
                config.depth = p.parse_u32("depth")?;
            }
            "compressionLevel" => {
                if seen_compression_level {
                    return Err(Error::InvalidConfig(
                        "duplicate key `compressionLevel`".to_string(),
                    ));
                }
                seen_compression_level = true;
                config.compression_level = p.parse_u32("compressionLevel")?;
            }
            "requireBgzfEof" => {
                if seen_require_bgzf_eof {
                    return Err(Error::InvalidConfig(
                        "duplicate key `requireBgzfEof`".to_string(),
                    ));
                }
                seen_require_bgzf_eof = true;
                config.require_bgzf_eof = p.parse_bool("requireBgzfEof")?;
            }
            unknown => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config key `{unknown}`"
                )));
            }
        }

        p.skip_ws();
        match p.peek() {
            Some(b',') => {
                p.pos += 1;
            }
            Some(b'}') => {
                p.pos += 1;
                break;
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "expected ',' or '}' in config JSON object".to_string(),
                ));
            }
        }
    }

    p.skip_ws();
    if !p.is_eof() {
        return Err(Error::InvalidConfig(
            "unexpected trailing tokens after config JSON object".to_string(),
        ));
    }

    config.validate()?;
    Ok(config)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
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

    fn parse_string(&mut self) -> Result<String, Error> {
        if self.peek() != Some(b'"') {
            return Err(Error::InvalidConfig("expected JSON string".to_string()));
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.peek().ok_or_else(|| {
                        Error::InvalidConfig("unterminated escape in JSON string".to_string())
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
                            let hex = self.read_hex4()?;
                            let ch = char::from_u32(hex).ok_or_else(|| {
                                Error::InvalidConfig(
                                    "invalid unicode escape in JSON string".to_string(),
                                )
                            })?;
                            out.push(ch);
                        }
                        _ => {
                            return Err(Error::InvalidConfig(
                                "invalid escape sequence in JSON string".to_string(),
                            ));
                        }
                    }
                }
                0x00..=0x1f => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                _ => {
                    // Valid UTF-8 slice: advance through multi-byte char cleanly.
                    let start = self.pos - 1;
                    let s = std::str::from_utf8(&self.bytes[start..]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in JSON string".to_string())
                    })?;
                    let ch = s.chars().next().unwrap();
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }

    fn read_hex4(&mut self) -> Result<u32, Error> {
        if self.pos + 4 > self.bytes.len() {
            return Err(Error::InvalidConfig(
                "truncated \\u escape in JSON string".to_string(),
            ));
        }
        let slice = &self.bytes[self.pos..self.pos + 4];
        self.pos += 4;
        let mut val = 0u32;
        for &b in slice {
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u32,
                b'a'..=b'f' => (b - b'a' + 10) as u32,
                b'A'..=b'F' => (b - b'A' + 10) as u32,
                _ => {
                    return Err(Error::InvalidConfig(
                        "invalid hex digit in \\u escape".to_string(),
                    ));
                }
            };
            val = (val << 4) | d;
        }
        Ok(val)
    }

    fn parse_bool(&mut self, field: &str) -> Result<bool, Error> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!("`{field}` must be a boolean")))
        }
    }

    fn parse_u32(&mut self, field: &str) -> Result<u32, Error> {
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
                "`{field}` must be an integer"
            )));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be an integer, not a floating-point number"
            )));
        }
        let digits = &self.bytes[start..self.pos];
        if digits.len() > 1 && digits[0] == b'0' {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must not have leading zeros"
            )));
        }
        let s = std::str::from_utf8(digits)
            .map_err(|_| Error::InvalidConfig(format!("invalid integer for `{field}`")))?;
        s.parse::<u32>()
            .map_err(|_| Error::InvalidConfig(format!("`{field}` integer out of range")))
    }
}

// ---------------------------------------------------------------------------
// Exact CSIv1 / SAMv1 §5.3 binning & linear index helpers
// ---------------------------------------------------------------------------

/// Compute exact CSIv1 §3 `reg2bin(beg, end, min_shift, depth)` for a 0-based
/// half-open alignment span `[beg, end)` (`beg < end`).
///
/// With `min_shift = 14, depth = 5`, this matches SAMv1 §5.3 `reg2bin`
/// identically (`0`, `1..=8`, `9..=72`, `73..=584`, `585..=4680`,
/// `4681..=37448`).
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

/// Given a regular (non-metadata) bin ID `bin` and `depth`, return the first
/// `min_shift`-width linear window index covered by `bin`.
///
/// Matches htslib's `hts_bin_first` / `set_loffset` mapping for CSIv1 `.csi`.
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

// ---------------------------------------------------------------------------
// Per-reference index accumulator
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct RefIndexBuilder {
    bins: BTreeMap<u32, Vec<Chunk>>,
    ioffset: Vec<VirtualOffset>,
    /// Prefix-maximum `(max_w_end, first_voffset)` frontier used for CSI `loffset`
    /// without allocating a dense `ioffset` vector over large `u64` coordinate spaces.
    csi_frontiers: Vec<(u64, VirtualOffset)>,
    first_voffset: Option<VirtualOffset>,
    last_voffset: VirtualOffset,
    mapped_count: u64,
    unmapped_count: u64,
    last_bin: Option<u32>,
}

impl RefIndexBuilder {
    #[allow(clippy::too_many_arguments)]
    fn push_record(
        &mut self,
        beg: u64,
        end: u64,
        is_mapped: bool,
        chunk: Chunk,
        min_shift: u32,
        depth: u32,
        build_linear_index: bool,
    ) {
        if self.first_voffset.is_none() {
            self.first_voffset = Some(chunk.start);
        }
        self.last_voffset = chunk.end;
        if is_mapped {
            self.mapped_count += 1;
        } else {
            self.unmapped_count += 1;
        }

        // Update binning index chunks (coalesce adjacent or same-BGZF-block spans in the same bin).
        let bin = reg2bin(beg, end, min_shift, depth);
        let entry = self.bins.entry(bin).or_default();
        if self.last_bin == Some(bin) {
            if let Some(last) = entry.last_mut() {
                last.end = chunk.end;
            } else {
                entry.push(chunk);
            }
        } else if let Some(last) = entry.last_mut() {
            if last.end == chunk.start || last.end.coffset() == chunk.start.coffset() {
                last.end = chunk.end;
            } else {
                entry.push(chunk);
            }
        } else {
            entry.push(chunk);
        }
        self.last_bin = Some(bin);

        if build_linear_index {
            // Update linear index windows [beg >> min_shift ..= (end - 1) >> min_shift].
            let w_start = (beg >> min_shift) as usize;
            let w_end = (end.saturating_sub(1) >> min_shift) as usize;
            if self.ioffset.len() <= w_end {
                self.ioffset.resize(w_end + 1, VirtualOffset(0));
            }
            for slot in &mut self.ioffset[w_start..=w_end] {
                if slot.raw() == 0 {
                    *slot = chunk.start;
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
    }

    /// Fill interior/leading zero entries in `ioffset` from right to left so
    /// every window carries the tightest safe virtual-offset lower bound
    /// (matching htslib's `fill_missing`).
    fn finalize_linear_index(&mut self) {
        if self.ioffset.len() <= 1 {
            return;
        }
        for i in (0..self.ioffset.len() - 1).rev() {
            if self.ioffset[i].raw() == 0 {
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
// Virtual-offset-aware BGZF + BAM incremental push stream
// ---------------------------------------------------------------------------

struct InflatedSpan {
    coffset: u64,
    next_coffset: u64,
    data: Vec<u8>,
    pos: usize,
}

struct VirtualByteQueue {
    spans: VecDeque<InflatedSpan>,
    available: usize,
    last_consumed_voffset: VirtualOffset,
}

impl VirtualByteQueue {
    fn new() -> Self {
        Self {
            spans: VecDeque::new(),
            available: 0,
            last_consumed_voffset: VirtualOffset(0),
        }
    }

    fn push_span(&mut self, coffset: u64, next_coffset: u64, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        self.available += data.len();
        self.spans.push_back(InflatedSpan {
            coffset,
            next_coffset,
            data,
            pos: 0,
        });
    }

    #[inline]
    fn len(&self) -> usize {
        self.available
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.available == 0
    }

    /// Virtual offset of the very next unread uncompressed byte.
    #[inline]
    fn current_voffset(&self) -> Option<VirtualOffset> {
        let front = self.spans.front()?;
        debug_assert!(front.pos < front.data.len());
        Some(VirtualOffset::from_parts(front.coffset, front.pos as u16))
    }

    /// Virtual offset immediately following the last consumed byte (matches
    /// `htslib` `bgzf_tell()` semantics across BGZF block boundaries).
    #[inline]
    fn last_end_voffset(&self) -> VirtualOffset {
        self.last_consumed_voffset
    }

    /// Peek a little-endian `u32` at the front without consuming bytes.
    fn peek_u32_le(&self) -> Option<u32> {
        if self.available < 4 {
            return None;
        }
        let mut out = [0u8; 4];
        let mut filled = 0usize;
        for span in &self.spans {
            let rem = &span.data[span.pos..];
            let take = rem.len().min(4 - filled);
            out[filled..filled + take].copy_from_slice(&rem[..take]);
            filled += take;
            if filled == 4 {
                break;
            }
        }
        Some(u32::from_le_bytes(out))
    }

    /// Consume exactly `n` bytes, copying them into `dst` (which is cleared first).
    fn take_into(&mut self, n: usize, dst: &mut Vec<u8>) -> bool {
        if self.available < n {
            return false;
        }
        dst.clear();
        dst.reserve(n);
        let mut left = n;
        while left > 0 {
            let front = self.spans.front_mut().unwrap();
            let rem = front.data.len() - front.pos;
            let take = rem.min(left);
            dst.extend_from_slice(&front.data[front.pos..front.pos + take]);
            front.pos += take;
            self.available -= take;
            left -= take;
            if front.pos == front.data.len() {
                self.last_consumed_voffset = VirtualOffset::from_parts(front.next_coffset, 0);
                self.spans.pop_front();
            } else {
                self.last_consumed_voffset =
                    VirtualOffset::from_parts(front.coffset, front.pos as u16);
            }
        }
        true
    }

    /// Skip up to `max_skip` available bytes, returning the number skipped.
    fn skip_up_to(&mut self, max_skip: usize) -> usize {
        let to_skip = max_skip.min(self.available);
        let mut left = to_skip;
        while left > 0 {
            let front = self.spans.front_mut().unwrap();
            let rem = front.data.len() - front.pos;
            let take = rem.min(left);
            front.pos += take;
            self.available -= take;
            left -= take;
            if front.pos == front.data.len() {
                self.last_consumed_voffset = VirtualOffset::from_parts(front.next_coffset, 0);
                self.spans.pop_front();
            } else {
                self.last_consumed_voffset =
                    VirtualOffset::from_parts(front.coffset, front.pos as u16);
            }
        }
        to_skip
    }

    fn take_array<const N: usize>(&mut self) -> Option<[u8; N]> {
        if self.available < N {
            return None;
        }
        let mut out = [0u8; N];
        let mut filled = 0usize;
        while filled < N {
            let front = self.spans.front_mut().unwrap();
            let rem = front.data.len() - front.pos;
            let take = rem.min(N - filled);
            out[filled..filled + take].copy_from_slice(&front.data[front.pos..front.pos + take]);
            front.pos += take;
            self.available -= take;
            filled += take;
            if front.pos == front.data.len() {
                self.last_consumed_voffset = VirtualOffset::from_parts(front.next_coffset, 0);
                self.spans.pop_front();
            } else {
                self.last_consumed_voffset =
                    VirtualOffset::from_parts(front.coffset, front.pos as u16);
            }
        }
        Some(out)
    }

    fn take_u32_le(&mut self) -> Option<u32> {
        self.take_array::<4>().map(u32::from_le_bytes)
    }

    fn take_i32_le(&mut self) -> Option<i32> {
        self.take_array::<4>().map(i32::from_le_bytes)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BamParsePhase {
    Magic,
    HeaderTextLen,
    HeaderTextSkip { remaining: usize },
    RefCount,
    RefNameLen { idx: usize },
    RefNameBody { idx: usize, l_name: usize },
    RefLength { idx: usize },
    Records,
}

/// Single-pass streaming BAM indexer (`moonwater.bam-index@1.0.0`).
pub struct BamIndexStream {
    config: Config,
    limits: Limits,
    max_coord: u64,

    // Compressed BGZF framing buffer
    block_buf: Vec<u8>,
    block_pos: usize,
    compressed_pos: u64,
    decompressed_bytes: u64,
    saw_any_block: bool,
    last_block_was_eof: bool,

    // Uncompressed virtual-offset-tracked BAM byte stream
    queue: VirtualByteQueue,
    phase: BamParsePhase,
    n_ref: usize,
    scratch: Vec<u8>,

    // Indexing & sort-order verification state
    refs: Vec<RefIndexBuilder>,
    n_no_coor: u64,
    prev_sort_key: Option<(u8, u32, u32)>,
    stats: IndexStats,
}

impl BamIndexStream {
    /// Create a new streaming BAM indexer with validated configuration and limits.
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        config.validate()?;
        let max_coord = config.max_coord();
        Ok(Self {
            config,
            limits,
            max_coord,
            block_buf: Vec::with_capacity(65_536),
            block_pos: 0,
            compressed_pos: 0,
            decompressed_bytes: 0,
            saw_any_block: false,
            last_block_was_eof: false,
            queue: VirtualByteQueue::new(),
            phase: BamParsePhase::Magic,
            n_ref: 0,
            scratch: Vec::with_capacity(4096),
            refs: Vec::new(),
            n_no_coor: 0,
            prev_sort_key: None,
            stats: IndexStats::default(),
        })
    }

    /// Push an arbitrarily chunked slice of BGZF-compressed BAM bytes into the indexer.
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if chunk.is_empty() {
            return Ok(());
        }
        self.block_buf.extend_from_slice(chunk);

        loop {
            let unread = &self.block_buf[self.block_pos..];
            match probe_bgzf_block_len(unread) {
                Ok(BgzfHeaderStatus::NeedMore) => break,
                Ok(BgzfHeaderStatus::Ready { total_len }) => {
                    if unread.len() < total_len {
                        break;
                    }
                    if self.compressed_pos > MAX_BGZF_COFFSET {
                        return Err(Error::Overflow(
                            "BGZF compressed offset exceeds 48-bit limit",
                        ));
                    }
                    let next_coffset = self
                        .compressed_pos
                        .checked_add(total_len as u64)
                        .ok_or(Error::Overflow("BGZF compressed offset overflow"))?;
                    if next_coffset > MAX_BGZF_COFFSET + 1 {
                        return Err(Error::Overflow(
                            "BGZF compressed offset exceeds 48-bit limit",
                        ));
                    }

                    let raw_block = &self.block_buf[self.block_pos..self.block_pos + total_len];
                    let is_eof_block = total_len == 28 && raw_block == BGZF_EOF_BLOCK;
                    let mut inflated = Vec::new();
                    inflate_bgzf_block(raw_block, &mut inflated)?;

                    let new_decomp = self
                        .decompressed_bytes
                        .checked_add(inflated.len() as u64)
                        .ok_or(Error::Overflow("decompressed byte count overflow"))?;
                    if new_decomp > self.limits.max_decompressed_bytes {
                        return Err(Error::DecompressedTooLarge {
                            limit: self.limits.max_decompressed_bytes,
                        });
                    }
                    self.decompressed_bytes = new_decomp;
                    self.saw_any_block = true;
                    self.last_block_was_eof = is_eof_block;

                    if !inflated.is_empty() {
                        self.queue
                            .push_span(self.compressed_pos, next_coffset, inflated);
                    }
                    self.compressed_pos = next_coffset;
                    self.block_pos += total_len;

                    self.drain_bam()?;
                }
                Err(bam_err) => return Err(Error::from(bam_err)),
            }
        }

        // Compact consumed compressed prefix without O(N^2) shifting.
        if self.block_pos >= self.block_buf.len() {
            self.block_buf.clear();
            self.block_pos = 0;
        } else if self.block_pos >= 65_536 && self.block_pos * 2 >= self.block_buf.len() {
            self.block_buf.copy_within(self.block_pos.., 0);
            self.block_buf
                .truncate(self.block_buf.len() - self.block_pos);
            self.block_pos = 0;
        }

        Ok(())
    }

    fn drain_bam(&mut self) -> Result<(), Error> {
        loop {
            match self.phase {
                BamParsePhase::Magic => {
                    let Some(magic) = self.queue.take_array::<4>() else {
                        return Ok(());
                    };
                    if &magic != b"BAM\x01" {
                        return Err(Error::InvalidBam {
                            record: None,
                            message: "expected 4-byte BAM magic `BAM\\x01`".to_string(),
                        });
                    }
                    self.phase = BamParsePhase::HeaderTextLen;
                }
                BamParsePhase::HeaderTextLen => {
                    let Some(l_text) = self.queue.take_u32_le() else {
                        return Ok(());
                    };
                    let l_text_usize = l_text as usize;
                    if l_text_usize > self.limits.max_header_text_bytes {
                        return Err(Error::HeaderTextTooLarge {
                            limit: self.limits.max_header_text_bytes,
                        });
                    }
                    self.phase = BamParsePhase::HeaderTextSkip {
                        remaining: l_text_usize,
                    };
                }
                BamParsePhase::HeaderTextSkip { mut remaining } => {
                    if remaining > 0 {
                        let skipped = self.queue.skip_up_to(remaining);
                        remaining -= skipped;
                        if remaining > 0 {
                            self.phase = BamParsePhase::HeaderTextSkip { remaining };
                            return Ok(());
                        }
                    }
                    self.phase = BamParsePhase::RefCount;
                }
                BamParsePhase::RefCount => {
                    let Some(n_ref_i32) = self.queue.take_i32_le() else {
                        return Ok(());
                    };
                    if n_ref_i32 < 0 {
                        return Err(Error::InvalidBam {
                            record: None,
                            message: format!("negative n_ref ({n_ref_i32}) in BAM header"),
                        });
                    }
                    let n_ref = n_ref_i32 as usize;
                    if n_ref > self.limits.max_references {
                        return Err(Error::TooManyReferences {
                            limit: self.limits.max_references,
                        });
                    }
                    self.n_ref = n_ref;
                    self.stats.reference_count = n_ref;
                    self.refs = Vec::with_capacity(n_ref.min(4096));
                    if n_ref == 0 {
                        self.phase = BamParsePhase::Records;
                    } else {
                        self.phase = BamParsePhase::RefNameLen { idx: 0 };
                    }
                }
                BamParsePhase::RefNameLen { idx } => {
                    let Some(l_name_u32) = self.queue.take_u32_le() else {
                        return Ok(());
                    };
                    let l_name = l_name_u32 as usize;
                    if l_name == 0 {
                        return Err(Error::InvalidBam {
                            record: None,
                            message: format!("zero l_name for reference {idx}"),
                        });
                    }
                    if l_name > self.limits.max_ref_name_bytes {
                        return Err(Error::RefNameTooLong {
                            limit: self.limits.max_ref_name_bytes,
                        });
                    }
                    self.phase = BamParsePhase::RefNameBody { idx, l_name };
                }
                BamParsePhase::RefNameBody { idx, l_name } => {
                    if !self.queue.take_into(l_name, &mut self.scratch) {
                        return Ok(());
                    }
                    if self.scratch.last() != Some(&0) {
                        return Err(Error::InvalidBam {
                            record: None,
                            message: format!(
                                "reference {idx} name is missing trailing NUL terminator"
                            ),
                        });
                    }
                    self.phase = BamParsePhase::RefLength { idx };
                }
                BamParsePhase::RefLength { idx } => {
                    let Some(l_ref_i32) = self.queue.take_i32_le() else {
                        return Ok(());
                    };
                    if l_ref_i32 < 0 {
                        return Err(Error::InvalidBam {
                            record: None,
                            message: format!("negative l_ref ({l_ref_i32}) for reference {idx}"),
                        });
                    }
                    let l_ref = l_ref_i32 as u64;
                    if l_ref > self.max_coord {
                        return Err(self.coord_limit_error(None, l_ref));
                    }
                    self.refs.push(RefIndexBuilder::default());
                    if idx + 1 < self.n_ref {
                        self.phase = BamParsePhase::RefNameLen { idx: idx + 1 };
                    } else {
                        self.phase = BamParsePhase::Records;
                    }
                }
                BamParsePhase::Records => {
                    let Some(block_size_u32) = self.queue.peek_u32_le() else {
                        return Ok(());
                    };
                    let block_size = block_size_u32 as usize;
                    if block_size < 32 {
                        return Err(Error::InvalidBam {
                            record: Some(self.stats.total_records + 1),
                            message: format!(
                                "BAM record block_size {block_size} is smaller than 32-byte core"
                            ),
                        });
                    }
                    if block_size > MAX_SINGLE_RECORD_BYTES {
                        return Err(Error::InvalidBam {
                            record: Some(self.stats.total_records + 1),
                            message: format!(
                                "BAM record block_size {block_size} exceeds maximum {MAX_SINGLE_RECORD_BYTES}"
                            ),
                        });
                    }
                    let total_needed = 4usize
                        .checked_add(block_size)
                        .ok_or(Error::Overflow("BAM record size overflow"))?;
                    if self.queue.len() < total_needed {
                        return Ok(());
                    }

                    // Exact start virtual offset of this BAM record (the first byte of `block_size`).
                    let rec_beg = self
                        .queue
                        .current_voffset()
                        .ok_or(Error::Overflow("missing virtual offset"))?;
                    let _ = self.queue.take_u32_le();
                    let took = self.queue.take_into(block_size, &mut self.scratch);
                    debug_assert!(took);
                    // Exact end virtual offset (immediately after the last byte of this record).
                    let rec_end = self.queue.last_end_voffset();

                    self.index_record(rec_beg, rec_end)?;
                }
            }
        }
    }

    fn index_record(
        &mut self,
        rec_beg: VirtualOffset,
        rec_end: VirtualOffset,
    ) -> Result<(), Error> {
        let rec_num = self
            .stats
            .total_records
            .checked_add(1)
            .ok_or(Error::Overflow("record counter overflow"))?;
        let buf = &self.scratch;
        debug_assert!(buf.len() >= 32);

        let ref_id = i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let pos = i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let l_read_name = buf[8] as usize;
        let bin_mq_nl_flag = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
        let n_cigar_op = (bin_mq_nl_flag & 0xffff) as usize;
        let flag = (bin_mq_nl_flag >> 16) as u16;
        let l_seq = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);

        let n_ref_i32 = i32::try_from(self.n_ref).unwrap_or(i32::MAX);
        if ref_id < -1 || ref_id >= n_ref_i32 {
            return Err(Error::InvalidBam {
                record: Some(rec_num),
                message: format!(
                    "refID {ref_id} out of range for reference count {}",
                    self.n_ref
                ),
            });
        }
        if l_read_name == 0 {
            return Err(Error::InvalidBam {
                record: Some(rec_num),
                message: "l_read_name must be >= 1".to_string(),
            });
        }

        let seq_bytes = (l_seq as usize).div_ceil(2);
        let cigar_bytes = n_cigar_op
            .checked_mul(4)
            .ok_or(Error::Overflow("CIGAR byte length overflow"))?;
        let qname_end = 32usize
            .checked_add(l_read_name)
            .ok_or(Error::Overflow("QNAME offset overflow"))?;
        let cigar_end = qname_end
            .checked_add(cigar_bytes)
            .ok_or(Error::Overflow("CIGAR offset overflow"))?;
        let seq_end = cigar_end
            .checked_add(seq_bytes)
            .ok_or(Error::Overflow("SEQ offset overflow"))?;
        let qual_end = seq_end
            .checked_add(l_seq as usize)
            .ok_or(Error::Overflow("QUAL offset overflow"))?;
        if qual_end > buf.len() {
            return Err(Error::InvalidBam {
                record: Some(rec_num),
                message: "BAM record fixed/variable fields exceed block_size".to_string(),
            });
        }
        if buf[qname_end - 1] != 0 {
            return Err(Error::InvalidBam {
                record: Some(rec_num),
                message: "BAM read name is missing trailing NUL byte".to_string(),
            });
        }

        if ref_id == -1 {
            // Unplaced unmapped record.
            let sort_key = (1u8, u32::MAX, u32::MAX);
            if let Some(prev) = self.prev_sort_key {
                if sort_key < prev {
                    return Err(Error::UnsortedBam {
                        record: rec_num,
                        message: "unplaced record sort order violation".to_string(),
                    });
                }
            }
            self.prev_sort_key = Some(sort_key);
            self.n_no_coor = self
                .n_no_coor
                .checked_add(1)
                .ok_or(Error::Overflow("n_no_coor overflow"))?;
            self.stats.unplaced_unmapped_records += 1;
            self.stats.total_records = rec_num;
            return Ok(());
        }

        // Placed record (0 <= ref_id < n_ref).
        if pos < 0 {
            return Err(Error::InvalidBam {
                record: Some(rec_num),
                message: format!("placed record has negative pos ({pos}) with refID {ref_id}"),
            });
        }
        let ref_idx = ref_id as usize;
        let pos_u32 = pos as u32;
        let sort_key = (0u8, ref_id as u32, pos_u32);
        if let Some(prev) = self.prev_sort_key {
            if sort_key < prev {
                let reason = if prev.0 == 1 {
                    format!(
                        "placed record on refID {ref_id} at pos {pos} appears after unplaced unmapped records"
                    )
                } else if sort_key.1 < prev.1 {
                    format!(
                        "refID {ref_id} appears after refID {} (not coordinate-sorted)",
                        prev.1
                    )
                } else {
                    format!(
                        "pos {pos} appears after pos {} on refID {ref_id} (not coordinate-sorted)",
                        prev.2
                    )
                };
                return Err(Error::UnsortedBam {
                    record: rec_num,
                    message: reason,
                });
            }
        }
        self.prev_sort_key = Some(sort_key);

        let is_mapped = (flag & FLAG_UNMAPPED) == 0;
        let cigar_slice = &buf[qname_end..cigar_end];
        let aux_slice = &buf[qual_end..];
        let rlen = if is_mapped {
            compute_reference_span(cigar_slice, n_cigar_op, l_seq, aux_slice, rec_num)?
        } else {
            0
        };
        let span = rlen.max(1);
        let beg = u64::from(pos_u32);
        let end = beg
            .checked_add(span)
            .ok_or(Error::Overflow("alignment end coordinate overflow"))?;
        if end > self.max_coord {
            return Err(self.coord_limit_error(Some(rec_num), end));
        }

        self.refs[ref_idx].push_record(
            beg,
            end,
            is_mapped,
            Chunk {
                start: rec_beg,
                end: rec_end,
            },
            self.config.min_shift,
            self.config.depth,
            self.config.format == IndexFormat::Bai,
        );
        if is_mapped {
            self.stats.mapped_records += 1;
        } else {
            self.stats.placed_unmapped_records += 1;
        }
        self.stats.total_records = rec_num;
        Ok(())
    }

    fn coord_limit_error(&self, record: Option<u64>, coord: u64) -> Error {
        match self.config.format {
            IndexFormat::Bai => Error::CoordinateExceedsBaiLimit { record, coord },
            IndexFormat::Csi => Error::CoordinateExceedsCsiLimit {
                record,
                coord,
                limit: self.max_coord,
            },
        }
    }

    /// Finalize the BAM stream, verify completeness and optional `BGZF_EOF_BLOCK`,
    /// and serialize the `.bai` or BGZF-compressed `.csi` index into `writer`.
    pub fn finish<W: Write>(mut self, mut writer: W) -> Result<IndexStats, Error> {
        let trailing_compressed = self.block_buf.len() - self.block_pos;
        if !self.saw_any_block && trailing_compressed == 0 {
            return Err(Error::InvalidBgzf("empty input stream".to_string()));
        }
        if trailing_compressed > 0 {
            // Re-probe to surface invalid magic cleanly rather than generic truncation.
            let unread = &self.block_buf[self.block_pos..];
            match probe_bgzf_block_len(unread) {
                Err(bam_err) => return Err(Error::from(bam_err)),
                Ok(_) => {
                    return Err(Error::TruncatedInput(format!(
                        "truncated BGZF block at EOF ({trailing_compressed} trailing compressed bytes)"
                    )));
                }
            }
        }
        if self.config.require_bgzf_eof && !self.last_block_was_eof {
            return Err(Error::MissingBgzfEof);
        }
        if self.phase != BamParsePhase::Records {
            return Err(Error::TruncatedInput(
                "BAM header ended prematurely before alignment records".to_string(),
            ));
        }
        if !self.queue.is_empty() {
            return Err(Error::TruncatedInput(format!(
                "truncated BAM alignment record at EOF ({} trailing uncompressed bytes)",
                self.queue.len()
            )));
        }

        for ref_builder in &mut self.refs {
            ref_builder.finalize_linear_index();
        }

        let payload = match self.config.format {
            IndexFormat::Bai => self.serialize_bai()?,
            IndexFormat::Csi => {
                let raw_csi = self.serialize_csi_uncompressed()?;
                let mut bgzf_out = Vec::with_capacity(raw_csi.len() / 2 + 64);
                compress_bgzf_bytes_into(&raw_csi, self.config.compression_level, &mut bgzf_out)?;
                bgzf_out.extend_from_slice(&BGZF_EOF_BLOCK);
                bgzf_out
            }
        };

        writer.write_all(&payload).map_err(Error::Io)?;
        writer.flush().map_err(Error::Io)?;

        self.stats.decompressed_bytes = self.decompressed_bytes;
        self.stats.output_bytes = payload.len() as u64;
        Ok(self.stats)
    }

    /// Finalize into an owned `Vec<u8>` buffer alongside [`IndexStats`].
    pub fn finish_to_vec(self) -> Result<(Vec<u8>, IndexStats), Error> {
        let mut out = Vec::new();
        let stats = self.finish(&mut out)?;
        Ok((out, stats))
    }

    fn serialize_bai(&self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(256);
        let limit = self.limits.max_index_bytes;
        let meta_bin = meta_bin_id(5);

        push_checked(&mut out, b"BAI\x01", limit)?;
        let n_ref_i32 =
            i32::try_from(self.refs.len()).map_err(|_| Error::Overflow("n_ref i32 overflow"))?;
        push_checked(&mut out, &n_ref_i32.to_le_bytes(), limit)?;

        for r in &self.refs {
            let has_meta = r.first_voffset.is_some();
            let n_bin_usize = r.bins.len() + usize::from(has_meta);
            let n_bin =
                i32::try_from(n_bin_usize).map_err(|_| Error::Overflow("n_bin i32 overflow"))?;
            push_checked(&mut out, &n_bin.to_le_bytes(), limit)?;

            for (&bin_id, chunks) in &r.bins {
                push_checked(&mut out, &bin_id.to_le_bytes(), limit)?;
                let n_chunk = i32::try_from(chunks.len())
                    .map_err(|_| Error::Overflow("n_chunk i32 overflow"))?;
                push_checked(&mut out, &n_chunk.to_le_bytes(), limit)?;
                for chunk in chunks {
                    push_checked(&mut out, &chunk.start.raw().to_le_bytes(), limit)?;
                    push_checked(&mut out, &chunk.end.raw().to_le_bytes(), limit)?;
                }
            }

            if let Some(first_off) = r.first_voffset {
                push_checked(&mut out, &meta_bin.to_le_bytes(), limit)?;
                push_checked(&mut out, &2i32.to_le_bytes(), limit)?;
                push_checked(&mut out, &first_off.raw().to_le_bytes(), limit)?;
                push_checked(&mut out, &r.last_voffset.raw().to_le_bytes(), limit)?;
                push_checked(&mut out, &r.mapped_count.to_le_bytes(), limit)?;
                push_checked(&mut out, &r.unmapped_count.to_le_bytes(), limit)?;
            }

            let n_intv = i32::try_from(r.ioffset.len())
                .map_err(|_| Error::Overflow("n_intv i32 overflow"))?;
            push_checked(&mut out, &n_intv.to_le_bytes(), limit)?;
            for off in &r.ioffset {
                push_checked(&mut out, &off.raw().to_le_bytes(), limit)?;
            }
        }

        push_checked(&mut out, &self.n_no_coor.to_le_bytes(), limit)?;
        Ok(out)
    }

    fn serialize_csi_uncompressed(&self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(256);
        let limit = self.limits.max_index_bytes;
        let depth = self.config.depth;
        let meta_bin = meta_bin_id(depth as i32);

        push_checked(&mut out, b"CSI\x01", limit)?;
        push_checked(
            &mut out,
            &(self.config.min_shift as i32).to_le_bytes(),
            limit,
        )?;
        push_checked(&mut out, &(depth as i32).to_le_bytes(), limit)?;
        push_checked(&mut out, &0i32.to_le_bytes(), limit)?; // l_aux = 0 for BAM CSI

        let n_ref_i32 =
            i32::try_from(self.refs.len()).map_err(|_| Error::Overflow("n_ref i32 overflow"))?;
        push_checked(&mut out, &n_ref_i32.to_le_bytes(), limit)?;

        for r in &self.refs {
            let has_meta = r.first_voffset.is_some();
            let n_bin_usize = r.bins.len() + usize::from(has_meta);
            let n_bin =
                i32::try_from(n_bin_usize).map_err(|_| Error::Overflow("n_bin i32 overflow"))?;
            push_checked(&mut out, &n_bin.to_le_bytes(), limit)?;

            for (&bin_id, chunks) in &r.bins {
                let first_win = bin_first_window(bin_id, depth);
                let loffset = r.csi_loffset(first_win);
                push_checked(&mut out, &bin_id.to_le_bytes(), limit)?;
                push_checked(&mut out, &loffset.raw().to_le_bytes(), limit)?;
                let n_chunk = i32::try_from(chunks.len())
                    .map_err(|_| Error::Overflow("n_chunk i32 overflow"))?;
                push_checked(&mut out, &n_chunk.to_le_bytes(), limit)?;
                for chunk in chunks {
                    push_checked(&mut out, &chunk.start.raw().to_le_bytes(), limit)?;
                    push_checked(&mut out, &chunk.end.raw().to_le_bytes(), limit)?;
                }
            }

            if let Some(first_off) = r.first_voffset {
                push_checked(&mut out, &meta_bin.to_le_bytes(), limit)?;
                push_checked(&mut out, &0u64.to_le_bytes(), limit)?; // meta_bin loffset = 0
                push_checked(&mut out, &2i32.to_le_bytes(), limit)?;
                push_checked(&mut out, &first_off.raw().to_le_bytes(), limit)?;
                push_checked(&mut out, &r.last_voffset.raw().to_le_bytes(), limit)?;
                push_checked(&mut out, &r.mapped_count.to_le_bytes(), limit)?;
                push_checked(&mut out, &r.unmapped_count.to_le_bytes(), limit)?;
            }
        }

        push_checked(&mut out, &self.n_no_coor.to_le_bytes(), limit)?;
        Ok(out)
    }
}

#[inline]
fn push_checked(out: &mut Vec<u8>, bytes: &[u8], limit: usize) -> Result<(), Error> {
    if out.len().saturating_add(bytes.len()) > limit {
        return Err(Error::IndexTooLarge { limit });
    }
    out.extend_from_slice(bytes);
    Ok(())
}

/// Compute reference-consuming CIGAR span, transparently supporting SAMv1 §4.2.2
/// `CG:B,I` long CIGARs for ONT ultra-long reads.
fn compute_reference_span(
    cigar_slice: &[u8],
    n_cigar_op: usize,
    l_seq: u32,
    aux_slice: &[u8],
    rec_num: u64,
) -> Result<u64, Error> {
    // Check SAMv1 §4.2.2 CG:B,I sentinel: n_cigar_op == 2, op0 == (l_seq << 4 | S=4), op1 == (_ << 4 | N=3).
    if n_cigar_op == 2 {
        let op0 = u32::from_le_bytes([
            cigar_slice[0],
            cigar_slice[1],
            cigar_slice[2],
            cigar_slice[3],
        ]);
        let op1 = u32::from_le_bytes([
            cigar_slice[4],
            cigar_slice[5],
            cigar_slice[6],
            cigar_slice[7],
        ]);
        if (op0 & 0x0f) == 4 && (op0 >> 4) == l_seq && (op1 & 0x0f) == 3 {
            if let Some(real_cigar) = find_cg_b_i_aux(aux_slice, rec_num)? {
                return sum_cigar_ref_len(real_cigar, rec_num);
            }
        }
    }
    sum_cigar_ref_len(cigar_slice, rec_num)
}

fn find_cg_b_i_aux(aux: &[u8], rec_num: u64) -> Result<Option<&[u8]>, Error> {
    let mut pos = 0usize;
    while pos < aux.len() {
        if pos + 3 > aux.len() {
            return Err(Error::InvalidBam {
                record: Some(rec_num),
                message: "truncated auxiliary tag header".to_string(),
            });
        }
        let tag = [aux[pos], aux[pos + 1]];
        let vtype = aux[pos + 2];
        pos += 3;
        match vtype {
            b'A' | b'c' | b'C' => {
                if pos + 1 > aux.len() {
                    return Err(Error::InvalidBam {
                        record: Some(rec_num),
                        message: "truncated 1-byte auxiliary value".to_string(),
                    });
                }
                pos += 1;
            }
            b's' | b'S' => {
                if pos + 2 > aux.len() {
                    return Err(Error::InvalidBam {
                        record: Some(rec_num),
                        message: "truncated 2-byte auxiliary value".to_string(),
                    });
                }
                pos += 2;
            }
            b'i' | b'I' | b'f' => {
                if pos + 4 > aux.len() {
                    return Err(Error::InvalidBam {
                        record: Some(rec_num),
                        message: "truncated 4-byte auxiliary value".to_string(),
                    });
                }
                pos += 4;
            }
            b'Z' | b'H' => {
                let Some(rel) = aux[pos..].iter().position(|&b| b == 0) else {
                    return Err(Error::InvalidBam {
                        record: Some(rec_num),
                        message: "unterminated string/hex auxiliary value".to_string(),
                    });
                };
                pos += rel + 1;
            }
            b'B' => {
                if pos + 5 > aux.len() {
                    return Err(Error::InvalidBam {
                        record: Some(rec_num),
                        message: "truncated array auxiliary header".to_string(),
                    });
                }
                let subtype = aux[pos];
                let count =
                    u32::from_le_bytes([aux[pos + 1], aux[pos + 2], aux[pos + 3], aux[pos + 4]])
                        as usize;
                pos += 5;
                let elem_size: usize = match subtype {
                    b'c' | b'C' => 1,
                    b's' | b'S' => 2,
                    b'i' | b'I' | b'f' => 4,
                    _ => {
                        return Err(Error::InvalidBam {
                            record: Some(rec_num),
                            message: format!("invalid array auxiliary subtype byte {subtype:#04x}"),
                        });
                    }
                };
                let byte_len = count
                    .checked_mul(elem_size)
                    .ok_or(Error::Overflow("auxiliary array length overflow"))?;
                let end = pos
                    .checked_add(byte_len)
                    .ok_or(Error::Overflow("auxiliary array offset overflow"))?;
                if end > aux.len() {
                    return Err(Error::InvalidBam {
                        record: Some(rec_num),
                        message: "truncated array auxiliary payload".to_string(),
                    });
                }
                if tag == *b"CG" && subtype == b'I' {
                    return Ok(Some(&aux[pos..end]));
                }
                pos = end;
            }
            _ => {
                return Err(Error::InvalidBam {
                    record: Some(rec_num),
                    message: format!("unknown auxiliary value type byte {vtype:#04x}"),
                });
            }
        }
    }
    Ok(None)
}

fn sum_cigar_ref_len(cigar_bytes: &[u8], rec_num: u64) -> Result<u64, Error> {
    let mut rlen = 0u64;
    for chunk in cigar_bytes.chunks_exact(4) {
        let op = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let code = op & 0x0f;
        let len = u64::from(op >> 4);
        if code > 8 {
            return Err(Error::InvalidBam {
                record: Some(rec_num),
                message: format!("invalid BAM CIGAR operation code {code}"),
            });
        }
        // Reference-consuming CIGAR ops: M(0), D(2), N(3), =(7), X(8).
        if matches!(code, 0 | 2 | 3 | 7 | 8) {
            rlen = rlen
                .checked_add(len)
                .ok_or(Error::Overflow("CIGAR reference length overflow"))?;
        }
    }
    Ok(rlen)
}

// ---------------------------------------------------------------------------
// High-level reader / slice entry points
// ---------------------------------------------------------------------------

/// Stream a BGZF-compressed coordinate-sorted BAM from `reader` and write a
/// `.bai` or `.csi` index to `writer`.
pub fn index_reader<R: Read, W: Write>(
    mut reader: R,
    writer: W,
    config: &Config,
    limits: Limits,
) -> Result<IndexStats, Error> {
    let mut stream = BamIndexStream::new(config.clone(), limits)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(Error::Io)?;
        if n == 0 {
            break;
        }
        stream.push(&buf[..n])?;
    }
    stream.finish(writer)
}

/// Index an in-memory BGZF-compressed BAM slice and return the serialized
/// `.bai` or `.csi` bytes.
pub fn index_to_vec(bam_bytes: &[u8], config: &Config, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut stream = BamIndexStream::new(config.clone(), limits)?;
    stream.push(bam_bytes)?;
    stream.finish(&mut out)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bamio::index::{slice_bam_region, BaiIndex, CsiIndex, GenomicIndex};
    use moonwater_bamio::{BamReader, BamRecordWriteRef, BamWriter, ReferenceSeq};
    use std::io::Cursor;

    fn pack_seq(seq: &[u8]) -> Vec<u8> {
        let mut packed = vec![0u8; seq.len().div_ceil(2)];
        for (i, &b) in seq.iter().enumerate() {
            let code: u8 = match b {
                b'=' => 0,
                b'A' | b'a' => 1,
                b'C' | b'c' => 2,
                b'M' | b'm' => 3,
                b'G' | b'g' => 4,
                b'R' | b'r' => 5,
                b'S' | b's' => 6,
                b'V' | b'v' => 7,
                b'T' | b't' => 8,
                b'W' | b'w' => 9,
                b'Y' | b'y' => 10,
                b'H' | b'h' => 11,
                b'K' | b'k' => 12,
                b'D' | b'd' => 13,
                b'B' | b'b' => 14,
                _ => 15,
            };
            if i % 2 == 0 {
                packed[i / 2] |= code << 4;
            } else {
                packed[i / 2] |= code;
            }
        }
        packed
    }

    type TestRec<'a> = (&'a str, i32, i32, u16, &'a [u32], &'a [u8], &'a [u8]);

    fn build_bam(header: &str, refs: &[ReferenceSeq], records: &[TestRec<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut writer = BamWriter::new(&mut out, header.as_bytes(), refs, 6).unwrap();
        for &(qname, ref_id, pos, flag, cigar, seq, aux) in records {
            let packed = pack_seq(seq);
            let qual = vec![30u8; seq.len()];
            let rlen: u64 = if flag & FLAG_UNMAPPED == 0 {
                cigar
                    .iter()
                    .filter(|&&op| matches!(op & 0xf, 0 | 2 | 3 | 7 | 8))
                    .map(|&op| u64::from(op >> 4))
                    .sum()
            } else {
                0
            };
            let bin = if pos >= 0 {
                reg2bin(pos as u64, pos as u64 + rlen.max(1), 14, 5) as u16
            } else {
                4680
            };
            let rec = BamRecordWriteRef {
                ref_id,
                pos,
                mapq: if flag & FLAG_UNMAPPED == 0 { 60 } else { 0 },
                bin,
                flag,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                read_name: qname.as_bytes(),
                cigar,
                l_seq: seq.len() as u32,
                seq_packed: &packed,
                qual: &qual,
                aux,
            };
            writer.write_record_parts(&rec).unwrap();
        }
        writer.finish().unwrap();
        out
    }

    fn read_names(bam: &[u8]) -> Vec<String> {
        let mut reader =
            BamReader::new(Cursor::new(bam), moonwater_bamio::Limits::default()).unwrap();
        let mut names = Vec::new();
        let mut rec = moonwater_bamio::BamRecordBuf::default();
        while reader.next_record(&mut rec).unwrap() {
            names.push(
                std::str::from_utf8(rec.read_name_bytes())
                    .unwrap()
                    .to_string(),
            );
        }
        names
    }

    #[test]
    fn parse_config_accepts_valid_and_rejects_invalid() {
        assert_eq!(parse_config(b"{}").unwrap(), Config::default());
        let csi = parse_config(
            br#"{"format":"csi","minShift":15,"depth":6,"compressionLevel":3,"requireBgzfEof":true}"#,
        )
        .unwrap();
        assert_eq!(csi.format, IndexFormat::Csi);
        assert_eq!(csi.min_shift, 15);
        assert_eq!(csi.depth, 6);
        assert_eq!(csi.compression_level, 3);
        assert!(csi.require_bgzf_eof);

        for bad in [
            br#"{"format":"tbi"}"#.as_slice(),
            br#"{"format":"bai","minShift":15}"#.as_slice(),
            br#"{"format":"bai","depth":6}"#.as_slice(),
            br#"{"format":"csi","minShift":0}"#.as_slice(),
            br#"{"format":"csi","depth":11}"#.as_slice(),
            br#"{"format":"csi","minShift":30,"depth":11}"#.as_slice(),
            br#"{"compressionLevel":10}"#.as_slice(),
            br#"{"unknown":1}"#.as_slice(),
            br#"{"format":"bai","format":"bai"}"#.as_slice(),
            br#"{} trailing"#.as_slice(),
        ] {
            assert_eq!(
                parse_config(bad).unwrap_err().exit_code(),
                3,
                "expected config error for {}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn indexes_unaligned_zero_ref_dorado_bam_for_bai_and_csi() {
        let bam = build_bam(
            "@HD\tVN:1.6\n@RG\tID:run1\tPL:ONT\n",
            &[],
            &[
                ("read1", -1, -1, FLAG_UNMAPPED, &[], b"ACGTACGT", &[]),
                ("read2", -1, -1, FLAG_UNMAPPED, &[], b"TGCATGCA", &[]),
                ("read3", -1, -1, FLAG_UNMAPPED, &[], b"GGGGCCCC", &[]),
            ],
        );

        let bai_bytes = index_to_vec(&bam, &Config::default(), Limits::default()).unwrap();
        let bai = BaiIndex::parse(&bai_bytes).unwrap();
        assert_eq!(bai.references.len(), 0);
        assert_eq!(bai.n_no_coor, Some(3));
        assert_eq!(bai_bytes.len(), 4 + 4 + 8); // BAI\x01 + n_ref(0) + n_no_coor(3)

        let csi_cfg = Config {
            format: IndexFormat::Csi,
            ..Config::default()
        };
        let csi_bytes = index_to_vec(&bam, &csi_cfg, Limits::default()).unwrap();
        let csi = CsiIndex::parse(&csi_bytes).unwrap();
        assert_eq!(csi.min_shift, 14);
        assert_eq!(csi.depth, 5);
        assert_eq!(csi.references.len(), 0);
        assert_eq!(csi.n_no_coor, Some(3));
    }

    #[test]
    fn round_trips_bai_and_csi_with_bamio_slice_across_regions_and_chunk_sizes() {
        let refs = vec![
            ReferenceSeq {
                name: "chr1".to_string(),
                length: 200_000,
            },
            ReferenceSeq {
                name: "chr2".to_string(),
                length: 100_000,
            },
            ReferenceSeq {
                name: "chr3".to_string(),
                length: 50_000,
            },
        ];
        let c10m = [10u32 << 4]; // 10M
        let c20m = [20u32 << 4]; // 20M
        let bam = build_bam(
            "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:200000\n@SQ\tSN:chr2\tLN:100000\n@SQ\tSN:chr3\tLN:50000\n",
            &refs,
            &[
                ("r1_w0", 0, 100, 0, &c10m, b"ACGTACGTAC", &[]),
                ("r2_unm_placed", 0, 100, FLAG_UNMAPPED, &[], b"ACGT", &[]),
                ("r3_w3", 0, 50_000, 0, &c10m, b"ACGTACGTAC", &[]),
                (
                    "r4_span",
                    0,
                    65_530,
                    0,
                    &c20m,
                    b"ACGTACGTACGTACGTACGT",
                    &[],
                ),
                ("r5_chr2", 1, 35_000, 0, &c10m, b"ACGTACGTAC", &[]),
                ("r6_unplaced", -1, -1, FLAG_UNMAPPED, &[], b"ACGT", &[]),
            ],
        );

        let bai_full = index_to_vec(&bam, &Config::default(), Limits::default()).unwrap();
        let csi_cfg = Config {
            format: IndexFormat::Csi,
            ..Config::default()
        };
        let csi_full = index_to_vec(&bam, &csi_cfg, Limits::default()).unwrap();

        // Prime-size chunk invariance (1 B, 7 B, 67 B) MUST match whole-slice byte-for-byte.
        for chunk_sz in [1usize, 7, 67] {
            let mut s_bai = BamIndexStream::new(Config::default(), Limits::default()).unwrap();
            let mut s_csi = BamIndexStream::new(csi_cfg.clone(), Limits::default()).unwrap();
            for ch in bam.chunks(chunk_sz) {
                s_bai.push(ch).unwrap();
                s_csi.push(ch).unwrap();
            }
            assert_eq!(s_bai.finish_to_vec().unwrap().0, bai_full);
            assert_eq!(s_csi.finish_to_vec().unwrap().0, csi_full);
        }

        let bai = GenomicIndex::Bai(BaiIndex::parse(&bai_full).unwrap());
        let csi = GenomicIndex::Csi(CsiIndex::parse(&csi_full).unwrap());
        let bam_lim = moonwater_bamio::Limits::default();

        for idx in [&bai, &csi] {
            let mut sliced = Vec::new();
            slice_bam_region(
                Cursor::new(&bam),
                idx,
                "chr1",
                Some((0, 1000)),
                &mut sliced,
                &bam_lim,
            )
            .unwrap();
            assert_eq!(read_names(&sliced), vec!["r1_w0", "r2_unm_placed"]);

            sliced.clear();
            slice_bam_region(
                Cursor::new(&bam),
                idx,
                "chr1",
                Some((65_535, 65_550)),
                &mut sliced,
                &bam_lim,
            )
            .unwrap();
            assert_eq!(read_names(&sliced), vec!["r4_span"]);

            sliced.clear();
            slice_bam_region(
                Cursor::new(&bam),
                idx,
                "chr2",
                Some((34_000, 36_000)),
                &mut sliced,
                &bam_lim,
            )
            .unwrap();
            assert_eq!(read_names(&sliced), vec!["r5_chr2"]);

            sliced.clear();
            slice_bam_region(
                Cursor::new(&bam),
                idx,
                "chr3",
                Some((0, 10_000)),
                &mut sliced,
                &bam_lim,
            )
            .unwrap();
            assert!(read_names(&sliced).is_empty());
        }
    }

    #[test]
    fn supports_samv1_cg_b_i_long_cigar_span() {
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 200_000,
        }];
        let seq = b"ACGTACGT";
        // Sentinel CIGAR: 8S 70000N (spans across 65,536 boundary into bin 585!).
        let sentinel_cigar = [(seq.len() as u32) << 4 | 4, (70_000u32 << 4) | 3];
        // Real CG:B,I aux tag: 4M 69992N 4M -> total ref span = 70,000!
        let mut aux = Vec::new();
        aux.extend_from_slice(b"CGBI");
        aux.extend_from_slice(&3u32.to_le_bytes());
        aux.extend_from_slice(&(4u32 << 4).to_le_bytes());
        aux.extend_from_slice(&((69_992u32 << 4) | 3).to_le_bytes());
        aux.extend_from_slice(&(4u32 << 4).to_le_bytes());

        let bam = build_bam(
            "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:200000\n",
            &refs,
            &[("ont_ultra_long", 0, 1000, 0, &sentinel_cigar, seq, &aux)],
        );

        let bai_bytes = index_to_vec(&bam, &Config::default(), Limits::default()).unwrap();
        let bai = BaiIndex::parse(&bai_bytes).unwrap();
        // [1000, 71000) crosses 65,536 -> bin 585, and ioffset covers windows 0..=4 (len 5)!
        assert!(bai.references[0].bins.contains_key(&585));
        assert_eq!(bai.references[0].ioffset.len(), 5);
    }

    #[test]
    fn rejects_unsorted_bam_and_exceeding_bai_limit_and_plain_gzip() {
        let refs = vec![
            ReferenceSeq {
                name: "chr1".to_string(),
                length: 10_000,
            },
            ReferenceSeq {
                name: "chr2".to_string(),
                length: 10_000,
            },
        ];
        let c4m = [4u32 << 4];

        // 1. Out-of-order pos on same chrom
        let unsorted_pos = build_bam(
            "@HD\tVN:1.6\tSO:coordinate\n",
            &refs,
            &[
                ("r1", 0, 500, 0, &c4m, b"ACGT", &[]),
                ("r2", 0, 400, 0, &c4m, b"ACGT", &[]),
            ],
        );
        let err = index_to_vec(&unsorted_pos, &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "unsorted_bam");
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.record_index(), Some(2));

        // 2. Placed record after unplaced unmapped record
        let after_unplaced = build_bam(
            "@HD\tVN:1.6\tSO:coordinate\n",
            &refs,
            &[
                ("u1", -1, -1, FLAG_UNMAPPED, &[], b"ACGT", &[]),
                ("r1", 0, 10, 0, &c4m, b"ACGT", &[]),
            ],
        );
        let err2 =
            index_to_vec(&after_unplaced, &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err2.kind_name(), "unsorted_bam");
        assert_eq!(err2.exit_code(), 2);

        // 3. Contig > 2^29 fails for BAI, succeeds for CSI (minShift=14, depth=6 -> 2^32)
        let huge_refs = vec![ReferenceSeq {
            name: "chrHuge".to_string(),
            length: 600_000_000,
        }];
        let huge_bam = build_bam(
            "@HD\tVN:1.6\tSO:coordinate\n",
            &huge_refs,
            &[("r_far", 0, 550_000_000, 0, &c4m, b"ACGT", &[])],
        );
        let err_bai = index_to_vec(&huge_bam, &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err_bai.kind_name(), "coordinate_exceeds_bai_limit");
        assert_eq!(err_bai.exit_code(), 2);

        let csi_cfg = Config {
            format: IndexFormat::Csi,
            min_shift: 14,
            depth: 6,
            ..Config::default()
        };
        let csi_bytes = index_to_vec(&huge_bam, &csi_cfg, Limits::default()).unwrap();
        let csi = CsiIndex::parse(&csi_bytes).unwrap();
        assert_eq!(csi.references.len(), 1);
        assert_eq!(csi.references[0].meta.unwrap().mapped_count, 1);

        // 4. Plain non-BGZF gzip header (no FEXTRA/BC) rejected as invalid_bgzf
        let plain_gz = [
            0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0, 0xff, 0x03, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let err_gz = index_to_vec(&plain_gz, &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err_gz.kind_name(), "invalid_bgzf");
        assert_eq!(err_gz.exit_code(), 2);
    }
}
