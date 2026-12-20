//! Moonwater Microtool: `moonwater.bed-liftover`
//! Version: `1.0.0`
//! Contract: `specs/tools/bed-liftover-v1.md` (Numerical profile: Exact; `u128` base-10 `minMatch`, zero floats)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` (internal pure Rust; 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `chains` (materialize-index), `intervals` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `filtering`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! Scientific honesty notice: `moonwater.bed-liftover` is a deterministic UCSC
//! `.chain` coordinate projection utility (`scientificValidation: "not-provided"`).

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Read, Write};

use moonwater_bedio::{
    normalize_chrom, write_bed3, write_bed_with_extra, BedReader, BedRecord, Error as BedIoError,
    ErrorKind as BedIoErrorKind, Limits as BedLimits,
};

const MAGIC_LEN: usize = 6;
const READ_CHUNK_BYTES: usize = 256 * 1024;
const MAX_MIN_MATCH_FRAC_DIGITS: usize = 9;

// ============================================================================
// Configuration & Execution Limits
// ============================================================================

/// Exact positive rational `num / den` in `(0, 1]` representing `minMatch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinMatch {
    pub num: u64,
    pub den: u64,
}

impl MinMatch {
    /// Default UCSC `liftOver` parity threshold (`0.95` = `95 / 100`).
    pub const DEFAULT: Self = Self { num: 95, den: 100 };

    /// Parse an exact base-10 decimal string in `(0, 1]` (up to 9 fractional digits).
    pub fn parse(raw: &str) -> Result<Self, Error> {
        let s = raw.trim();
        if s.is_empty() || s.starts_with('+') || s.starts_with('-') {
            return Err(Error::InvalidConfig(format!(
                "invalid `minMatch` decimal `{raw}`; expected a positive decimal in (0, 1] such as \"0.95\""
            )));
        }
        let (int_part, frac_part) = match s.split_once('.') {
            Some((a, b)) => {
                if a.is_empty() || b.is_empty() || b.contains('.') {
                    return Err(Error::InvalidConfig(format!(
                        "invalid `minMatch` decimal `{raw}`; expected digits around `.`"
                    )));
                }
                (a, b)
            }
            None => (s, ""),
        };
        if !int_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(Error::InvalidConfig(format!(
                "invalid `minMatch` decimal `{raw}`; non-digit character"
            )));
        }
        if frac_part.len() > MAX_MIN_MATCH_FRAC_DIGITS {
            return Err(Error::InvalidConfig(format!(
                "`minMatch` `{raw}` exceeds maximum precision of {MAX_MIN_MATCH_FRAC_DIGITS} fractional digits"
            )));
        }
        let int_val = int_part.parse::<u64>().map_err(|_| {
            Error::InvalidConfig(format!("invalid `minMatch` integer component in `{raw}`"))
        })?;
        let mut den: u64 = 1;
        for _ in 0..frac_part.len() {
            den = den.checked_mul(10).ok_or_else(|| {
                Error::InvalidConfig("`minMatch` denominator overflow".to_string())
            })?;
        }
        let frac_val = if frac_part.is_empty() {
            0u64
        } else {
            frac_part.parse::<u64>().map_err(|_| {
                Error::InvalidConfig(format!(
                    "invalid `minMatch` fractional component in `{raw}`"
                ))
            })?
        };
        let num = int_val
            .checked_mul(den)
            .and_then(|v| v.checked_add(frac_val))
            .ok_or_else(|| Error::InvalidConfig("`minMatch` numerator overflow".to_string()))?;
        if num == 0 || num > den {
            return Err(Error::InvalidConfig(format!(
                "`minMatch` `{raw}` must be strictly greater than 0 and at most 1"
            )));
        }
        Ok(Self { num, den })
    }

    /// Exact integer check: `matched_bases / interval_len >= num / den`.
    #[inline]
    pub fn satisfied_by(self, matched_bases: u64, interval_len: u64) -> bool {
        if matched_bases == 0 || interval_len == 0 {
            return false;
        }
        (matched_bases as u128) * (self.den as u128) >= (interval_len as u128) * (self.num as u128)
    }
}

impl Default for MinMatch {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Action when zero chains cover an interval at `>= minMatch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnmappedPolicy {
    Drop,
    Reject,
}

impl UnmappedPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Drop => "drop",
            Self::Reject => "reject",
        }
    }

    fn parse(s: &str) -> Result<Self, Error> {
        match s {
            "drop" => Ok(Self::Drop),
            "reject" => Ok(Self::Reject),
            other => Err(Error::InvalidConfig(format!(
                "invalid `unmappedPolicy` value `{other}`; expected `drop` or `reject`"
            ))),
        }
    }
}

/// Action when `>= 2` distinct chains satisfy `minMatch` for the same interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultipleMatchPolicy {
    HighestChainScore,
    RejectAmbiguous,
}

impl MultipleMatchPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HighestChainScore => "highest_chain_score",
            Self::RejectAmbiguous => "reject_ambiguous",
        }
    }

    fn parse(s: &str) -> Result<Self, Error> {
        match s {
            "highest_chain_score" => Ok(Self::HighestChainScore),
            "reject_ambiguous" => Ok(Self::RejectAmbiguous),
            other => Err(Error::InvalidConfig(format!(
                "invalid `multipleMatchPolicy` value `{other}`; expected `highest_chain_score` or `reject_ambiguous`"
            ))),
        }
    }
}

/// Policy for detecting silent UCSC (`chr1`) vs Ensembl (`1` / `MT`) contig-naming mismatches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromMismatchPolicy {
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

    fn parse(s: &str) -> Result<Self, Error> {
        match s {
            "reject" => Ok(Self::Reject),
            "ignore" => Ok(Self::Ignore),
            other => Err(Error::InvalidConfig(format!(
                "invalid `chromMismatchPolicy` value `{other}`; expected `reject` or `ignore`"
            ))),
        }
    }
}

/// Scientific configuration (`schema.moonwater.bed-liftover.v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub min_match: MinMatch,
    pub unmapped_policy: UnmappedPolicy,
    pub multiple_match_policy: MultipleMatchPolicy,
    pub chrom_mismatch_policy: ChromMismatchPolicy,
    pub preserve_extra_columns: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_match: MinMatch::DEFAULT,
            unmapped_policy: UnmappedPolicy::Drop,
            multiple_match_policy: MultipleMatchPolicy::HighestChainScore,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            preserve_extra_columns: true,
        }
    }
}

/// Execution limits (never alter valid scientific outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_records: usize,
    pub max_chains: usize,
    pub max_chain_blocks: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
    pub const DEFAULT_MAX_RECORDS: usize = 50_000_000;
    pub const DEFAULT_MAX_CHAINS: usize = 2_000_000;
    pub const DEFAULT_MAX_CHAIN_BLOCKS: usize = 20_000_000;

    pub const fn new(
        max_line_bytes: usize,
        max_records: usize,
        max_chains: usize,
        max_chain_blocks: usize,
    ) -> Self {
        Self {
            max_line_bytes,
            max_records,
            max_chains,
            max_chain_blocks,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: Self::DEFAULT_MAX_LINE_BYTES,
            max_records: Self::DEFAULT_MAX_RECORDS,
            max_chains: Self::DEFAULT_MAX_CHAINS,
            max_chain_blocks: Self::DEFAULT_MAX_CHAIN_BLOCKS,
        }
    }
}

// ============================================================================
// Structured Errors (PHI-safe)
// ============================================================================

#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    CompressedInput {
        port: &'static str,
        message: String,
    },
    InvalidUtf8 {
        port: &'static str,
        line: u64,
        message: String,
    },
    MalformedChainHeader {
        line: u64,
        message: String,
    },
    MalformedChainBlock {
        line: u64,
        message: String,
    },
    ChainCoordMismatch {
        line: u64,
        message: String,
    },
    UnmappedInterval {
        line: u64,
        record: u64,
    },
    AmbiguousLiftover {
        line: u64,
        record: u64,
        matching_chains: usize,
    },
    ChromNamingMismatch {
        message: String,
    },
    LineTooLong {
        port: &'static str,
        line: u64,
        limit: usize,
    },
    TooManyChains {
        limit: usize,
    },
    TooManyChainBlocks {
        limit: usize,
    },
    BedIo(BedIoError),
    Io(io::Error),
}

impl Error {
    pub fn is_config(&self) -> bool {
        matches!(self, Self::InvalidConfig(_))
    }

    pub fn is_limit(&self) -> bool {
        match self {
            Self::LineTooLong { .. }
            | Self::TooManyChains { .. }
            | Self::TooManyChainBlocks { .. } => true,
            Self::BedIo(err) => matches!(
                err.kind(),
                BedIoErrorKind::LineTooLong { .. } | BedIoErrorKind::TooManyRecords { .. }
            ),
            _ => false,
        }
    }

    pub fn is_io(&self) -> bool {
        match self {
            Self::Io(_) => true,
            Self::BedIo(err) => matches!(err.kind(), BedIoErrorKind::Io),
            _ => false,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::CompressedInput { .. } => "compressed_input",
            Self::InvalidUtf8 { .. } => "invalid_utf8",
            Self::MalformedChainHeader { .. } => "malformed_chain_header",
            Self::MalformedChainBlock { .. } => "malformed_chain_block",
            Self::ChainCoordMismatch { .. } => "chain_coord_mismatch",
            Self::UnmappedInterval { .. } => "unmapped_interval",
            Self::AmbiguousLiftover { .. } => "ambiguous_liftover",
            Self::ChromNamingMismatch { .. } => "chrom_naming_mismatch",
            Self::LineTooLong { .. } => "line_too_long",
            Self::TooManyChains { .. } => "too_many_chains",
            Self::TooManyChainBlocks { .. } => "too_many_chain_blocks",
            Self::BedIo(err) => match err.kind() {
                BedIoErrorKind::CompressedInput => "compressed_input",
                BedIoErrorKind::TooFewFields { .. } => "too_few_fields",
                BedIoErrorKind::InvalidChrom => "invalid_chrom",
                BedIoErrorKind::InvalidStart => "invalid_start",
                BedIoErrorKind::InvalidEnd => "invalid_end",
                BedIoErrorKind::EmptyOrInvertedInterval { .. } => "empty_or_inverted_interval",
                BedIoErrorKind::LineTooLong { .. } => "line_too_long",
                BedIoErrorKind::TooManyRecords { .. } => "too_many_records",
                BedIoErrorKind::Io => "io_error",
                _ => "invalid_bed",
            },
            Self::Io(_) => "io_error",
        }
    }

    pub fn line(&self) -> Option<u64> {
        match self {
            Self::InvalidUtf8 { line, .. }
            | Self::MalformedChainHeader { line, .. }
            | Self::MalformedChainBlock { line, .. }
            | Self::ChainCoordMismatch { line, .. }
            | Self::UnmappedInterval { line, .. }
            | Self::AmbiguousLiftover { line, .. }
            | Self::LineTooLong { line, .. } => Some(*line),
            Self::BedIo(err) => err.line(),
            _ => None,
        }
    }

    pub fn record(&self) -> Option<u64> {
        match self {
            Self::UnmappedInterval { record, .. } | Self::AmbiguousLiftover { record, .. } => {
                Some(*record)
            }
            Self::BedIo(err) => err.record_index(),
            _ => None,
        }
    }

    pub fn port(&self) -> Option<&'static str> {
        match self {
            Self::CompressedInput { port, .. }
            | Self::InvalidUtf8 { port, .. }
            | Self::LineTooLong { port, .. } => Some(*port),
            Self::MalformedChainHeader { .. }
            | Self::MalformedChainBlock { .. }
            | Self::ChainCoordMismatch { .. }
            | Self::TooManyChains { .. }
            | Self::TooManyChainBlocks { .. } => Some("chains"),
            Self::UnmappedInterval { .. } | Self::AmbiguousLiftover { .. } | Self::BedIo(_) => {
                Some("intervals")
            }
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Self::CompressedInput { port, message } => write!(f, "port `{port}`: {message}"),
            Self::InvalidUtf8 {
                port,
                line,
                message,
            } => write!(f, "port `{port}` line {line}: {message}"),
            Self::MalformedChainHeader { line, message } => {
                write!(f, "port `chains` line {line}: malformed chain header: {message}")
            }
            Self::MalformedChainBlock { line, message } => {
                write!(f, "port `chains` line {line}: malformed chain block: {message}")
            }
            Self::ChainCoordMismatch { line, message } => {
                write!(f, "port `chains` line {line}: chain coordinate mismatch: {message}")
            }
            Self::UnmappedInterval { line, record } => write!(
                f,
                "port `intervals` line {line} (record {record}): interval could not be lifted at required minMatch"
            ),
            Self::AmbiguousLiftover {
                line,
                record,
                matching_chains,
            } => write!(
                f,
                "port `intervals` line {line} (record {record}): interval matched {matching_chains} distinct chains under multipleMatchPolicy=reject_ambiguous"
            ),
            Self::ChromNamingMismatch { message } => write!(f, "{message}"),
            Self::LineTooLong { port, line, limit } => {
                write!(f, "port `{port}` line {line}: exceeds max_line_bytes ({limit})")
            }
            Self::TooManyChains { limit } => {
                write!(f, "port `chains`: chain count exceeds max_chains ({limit})")
            }
            Self::TooManyChainBlocks { limit } => write!(
                f,
                "port `chains`: chain block count exceeds max_chain_blocks ({limit})"
            ),
            Self::BedIo(err) => write!(f, "port `intervals`: {err}"),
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

impl From<BedIoError> for Error {
    fn from(value: BedIoError) -> Self {
        Self::BedIo(value)
    }
}

// ============================================================================
// Strict Zero-Dependency JSON Config Parser
// ============================================================================

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let b = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        Some(b)
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        if self.next_byte() != Some(b'"') {
            return Err(Error::InvalidConfig("expected JSON string".to_string()));
        }
        let mut out = String::new();
        while let Some(b) = self.next_byte() {
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.next_byte().ok_or_else(|| {
                        Error::InvalidConfig("unterminated escape in JSON string".to_string())
                    })?;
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
                            let cp = self.parse_hex4()?;
                            let ch = char::from_u32(cp as u32).ok_or_else(|| {
                                Error::InvalidConfig("invalid unicode escape in config".to_string())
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
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                c if c < 0x80 => out.push(c as char),
                _ => {
                    self.pos -= 1;
                    let rem = std::str::from_utf8(&self.bytes[self.pos..]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in config JSON".to_string())
                    })?;
                    let ch = rem.chars().next().ok_or_else(|| {
                        Error::InvalidConfig("unexpected EOF in JSON string".to_string())
                    })?;
                    self.pos += ch.len_utf8();
                    out.push(ch);
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        let mut v = 0u16;
        for _ in 0..4 {
            let b = self.next_byte().ok_or_else(|| {
                Error::InvalidConfig("truncated \\uXXXX escape in config".to_string())
            })?;
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => {
                    return Err(Error::InvalidConfig(
                        "invalid hex digit in \\uXXXX escape".to_string(),
                    ));
                }
            };
            v = (v << 4) | d;
        }
        Ok(v)
    }

    fn parse_bool(&mut self) -> Result<bool, Error> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig("expected JSON boolean".to_string()))
        }
    }
}

/// Parse strict JSON configuration for `moonwater.bed-liftover` (`schema.moonwater.bed-liftover.v1`).
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    if bytes.is_empty() || bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(Config::default());
    }
    let mut parser = JsonParser::new(bytes);
    parser.skip_ws();
    if parser.next_byte() != Some(b'{') {
        return Err(Error::InvalidConfig(
            "config must be a JSON object".to_string(),
        ));
    }

    let mut cfg = Config::default();
    let mut seen_keys: HashSet<String> = HashSet::new();

    parser.skip_ws();
    if parser.peek() == Some(b'}') {
        parser.pos += 1;
    } else {
        loop {
            parser.skip_ws();
            let key = parser.parse_string()?;
            if !seen_keys.insert(key.clone()) {
                return Err(Error::InvalidConfig(format!(
                    "duplicate config key `{key}`"
                )));
            }
            parser.skip_ws();
            if parser.next_byte() != Some(b':') {
                return Err(Error::InvalidConfig(
                    "expected `:` after config key".to_string(),
                ));
            }
            parser.skip_ws();
            match key.as_str() {
                "minMatch" => {
                    let s = parser.parse_string()?;
                    cfg.min_match = MinMatch::parse(&s)?;
                }
                "unmappedPolicy" => {
                    let s = parser.parse_string()?;
                    cfg.unmapped_policy = UnmappedPolicy::parse(&s)?;
                }
                "multipleMatchPolicy" => {
                    let s = parser.parse_string()?;
                    cfg.multiple_match_policy = MultipleMatchPolicy::parse(&s)?;
                }
                "chromMismatchPolicy" => {
                    let s = parser.parse_string()?;
                    cfg.chrom_mismatch_policy = ChromMismatchPolicy::parse(&s)?;
                }
                "preserveExtraColumns" => {
                    cfg.preserve_extra_columns = parser.parse_bool()?;
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}`"
                    )));
                }
            }
            parser.skip_ws();
            match parser.next_byte() {
                Some(b',') => continue,
                Some(b'}') => break,
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in config JSON object".to_string(),
                    ));
                }
            }
        }
    }

    parser.skip_ws();
    if parser.pos != bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing bytes after config JSON object".to_string(),
        ));
    }

    Ok(cfg)
}

// ============================================================================
// Compressed Magic & Contig Naming Guardrails
// ============================================================================

fn check_compressed_magic(port: &'static str, bytes: &[u8]) -> Result<(), Error> {
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        return Err(Error::CompressedInput {
            port,
            message: "compressed gzip/BGZF stream detected; decompress first".to_string(),
        });
    }
    if bytes.len() >= 3 && &bytes[..3] == b"BZh" {
        return Err(Error::CompressedInput {
            port,
            message: "compressed bzip2 stream detected; decompress first".to_string(),
        });
    }
    if bytes.len() >= 4 && bytes[..4] == [0x28, 0xb5, 0x2f, 0xfd] {
        return Err(Error::CompressedInput {
            port,
            message: "compressed zstd stream detected; decompress first".to_string(),
        });
    }
    if bytes.len() >= 6 && bytes[..6] == [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00] {
        return Err(Error::CompressedInput {
            port,
            message: "compressed xz stream detected; decompress first".to_string(),
        });
    }
    Ok(())
}

fn is_printable_non_ws_ascii(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| (0x21..=0x7E).contains(&b))
}

fn parse_strict_u64(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

fn has_chrom_naming_mismatch(
    chain_chroms: &HashSet<String>,
    interval_chroms: &HashSet<String>,
) -> bool {
    if chain_chroms.is_empty() || interval_chroms.is_empty() {
        return false;
    }
    if interval_chroms.iter().any(|c| chain_chroms.contains(c)) {
        return false;
    }
    let mut chain_norm: HashMap<String, &str> = HashMap::new();
    for c in chain_chroms {
        let norm = normalize_chrom(c);
        chain_norm.entry(norm).or_insert(c.as_str());
    }
    for ic in interval_chroms {
        let norm = normalize_chrom(ic);
        if let Some(&cc) = chain_norm.get(&norm) {
            if cc != ic.as_str() {
                return true;
            }
        }
    }
    false
}

// ============================================================================
// UCSC `.chain` Index & Projection Engine
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChainBlock {
    t_start: u64,
    t_end: u64,
    q_start: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Chain {
    score: u64,
    id: u64,
    order: usize,
    t_start: u64,
    t_end: u64,
    q_name: String,
    q_size: u64,
    q_minus: bool,
    blocks: Vec<ChainBlock>,
}

impl Chain {
    /// Project source interval `[s, e)` through this chain's ungapped blocks.
    /// Returns `Some((matched_bases, q_min_start, q_max_end))` if `matched_bases > 0`.
    fn project(&self, s: u64, e: u64) -> Option<(u64, u64, u64)> {
        if s >= self.t_end || e <= self.t_start || self.blocks.is_empty() {
            return None;
        }
        // Binary search for the first block with `t_end > s`.
        let first_idx = self.blocks.partition_point(|b| b.t_end <= s);
        let mut matched: u64 = 0;
        let mut q_min = u64::MAX;
        let mut q_max = 0u64;

        for blk in &self.blocks[first_idx..] {
            if blk.t_start >= e {
                break;
            }
            let ov_s = s.max(blk.t_start);
            let ov_e = e.min(blk.t_end);
            if ov_s >= ov_e {
                continue;
            }
            let d0 = ov_s - blk.t_start;
            let d1 = ov_e - blk.t_start;
            matched = matched.saturating_add(ov_e - ov_s);
            let (qs, qe) = if self.q_minus {
                (
                    self.q_size - (blk.q_start + d1),
                    self.q_size - (blk.q_start + d0),
                )
            } else {
                (blk.q_start + d0, blk.q_start + d1)
            };
            if qs < q_min {
                q_min = qs;
            }
            if qe > q_max {
                q_max = qe;
            }
        }
        if matched == 0 || q_min >= q_max {
            None
        } else {
            Some((matched, q_min, q_max))
        }
    }
}

struct ChromChains {
    chains: Vec<Chain>,
    prefix_max_end: Vec<u64>,
}

impl ChromChains {
    fn build(mut chains: Vec<Chain>) -> Self {
        chains.sort_by_key(|c| (c.t_start, c.t_end, c.order));
        let mut prefix_max_end = Vec::with_capacity(chains.len());
        let mut cur_max = 0u64;
        for c in &chains {
            if c.t_end > cur_max {
                cur_max = c.t_end;
            }
            prefix_max_end.push(cur_max);
        }
        Self {
            chains,
            prefix_max_end,
        }
    }

    /// Find all chains on this source chromosome overlapping `[s, e)` and satisfying `min_match`.
    fn lift(&self, s: u64, e: u64, config: &Config) -> Result<Option<LiftedHit<'_>>, usize> {
        let interval_len = e - s;
        // Chains with `t_start >= e` cannot overlap `[s, e)`.
        let upper = self.chains.partition_point(|c| c.t_start < e);
        if upper == 0 {
            return Ok(None);
        }

        let mut best: Option<LiftedHit<'_>> = None;
        let mut match_count: usize = 0;

        // Walk backward from `upper - 1`, stopping early when `prefix_max_end[i] <= s`.
        let mut i = upper;
        while i > 0 {
            i -= 1;
            if self.prefix_max_end[i] <= s {
                break;
            }
            let chain = &self.chains[i];
            if chain.t_end <= s {
                continue;
            }
            let Some((matched, q_start, q_end)) = chain.project(s, e) else {
                continue;
            };
            if !config.min_match.satisfied_by(matched, interval_len) {
                continue;
            }
            match_count += 1;
            let cand = LiftedHit {
                q_name: chain.q_name.as_str(),
                q_start,
                q_end,
                q_minus: chain.q_minus,
                score: chain.score,
                id: chain.id,
                order: chain.order,
            };
            let is_better = match best {
                None => true,
                Some(ref cur) => {
                    (cand.score > cur.score)
                        || (cand.score == cur.score
                            && (cand.id < cur.id || (cand.id == cur.id && cand.order < cur.order)))
                }
            };
            if is_better {
                best = Some(cand);
            }
        }

        if match_count >= 2 && config.multiple_match_policy == MultipleMatchPolicy::RejectAmbiguous
        {
            return Err(match_count);
        }
        Ok(best)
    }
}

struct LiftedHit<'a> {
    q_name: &'a str,
    q_start: u64,
    q_end: u64,
    q_minus: bool,
    score: u64,
    id: u64,
    order: usize,
}

#[derive(Debug)]
struct ActiveChain {
    header_line: u64,
    score: u64,
    id: u64,
    order: usize,
    t_name: String,
    t_start: u64,
    t_end: u64,
    q_name: String,
    q_size: u64,
    q_minus: bool,
    q_end: u64,
    cur_t: u64,
    cur_q: u64,
    blocks: Vec<ChainBlock>,
}

struct ChainParser {
    limits: Limits,
    preamble_checked: bool,
    preamble: Vec<u8>,
    line_buf: Vec<u8>,
    line_num: u64,
    chain_count: usize,
    block_count: usize,
    active: Option<ActiveChain>,
    by_chrom: HashMap<String, Vec<Chain>>,
    source_chroms: HashSet<String>,
}

impl ChainParser {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            preamble_checked: false,
            preamble: Vec::with_capacity(MAGIC_LEN),
            line_buf: Vec::new(),
            line_num: 0,
            chain_count: 0,
            block_count: 0,
            active: None,
            by_chrom: HashMap::new(),
            source_chroms: HashSet::new(),
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if !self.preamble_checked {
            let need = MAGIC_LEN.saturating_sub(self.preamble.len());
            let take = need.min(chunk.len());
            self.preamble.extend_from_slice(&chunk[..take]);
            check_compressed_magic("chains", &self.preamble)?;
            if self.preamble.len() >= MAGIC_LEN {
                self.preamble_checked = true;
            }
        }

        let mut start = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'\n' {
                let seg = &chunk[start..i];
                if self.line_buf.len().saturating_add(seg.len()) > self.limits.max_line_bytes {
                    return Err(Error::LineTooLong {
                        port: "chains",
                        line: self.line_num + 1,
                        limit: self.limits.max_line_bytes,
                    });
                }
                self.line_buf.extend_from_slice(seg);
                let mut line = std::mem::take(&mut self.line_buf);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                self.line_num += 1;
                self.process_line(&line)?;
                start = i + 1;
            }
        }
        let rem = &chunk[start..];
        if !rem.is_empty() {
            if self.line_buf.len().saturating_add(rem.len()) > self.limits.max_line_bytes {
                return Err(Error::LineTooLong {
                    port: "chains",
                    line: self.line_num + 1,
                    limit: self.limits.max_line_bytes,
                });
            }
            self.line_buf.extend_from_slice(rem);
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(HashMap<String, ChromChains>, HashSet<String>), Error> {
        if !self.preamble_checked {
            check_compressed_magic("chains", &self.preamble)?;
            self.preamble_checked = true;
        }
        if !self.line_buf.is_empty() {
            let mut line = std::mem::take(&mut self.line_buf);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            self.line_num += 1;
            self.process_line(&line)?;
        }
        if let Some(active) = self.active.take() {
            return Err(Error::ChainCoordMismatch {
                line: active.header_line,
                message: "unterminated chain block list at EOF (missing final single-column block)"
                    .to_string(),
            });
        }
        let index = self
            .by_chrom
            .into_iter()
            .map(|(chrom, chains)| (chrom, ChromChains::build(chains)))
            .collect();
        Ok((index, self.source_chroms))
    }

    fn process_line(&mut self, raw: &[u8]) -> Result<(), Error> {
        let line_str = std::str::from_utf8(raw).map_err(|_| Error::InvalidUtf8 {
            port: "chains",
            line: self.line_num,
            message: "invalid UTF-8 in UCSC .chain stream".to_string(),
        })?;
        let trimmed = line_str.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return Ok(());
        }
        if self.active.is_none() {
            self.parse_header(trimmed)
        } else {
            self.parse_block(trimmed)
        }
    }

    fn parse_header(&mut self, line: &str) -> Result<(), Error> {
        let cols: Vec<&str> = line.split_ascii_whitespace().collect();
        if cols.len() != 13 || cols[0] != "chain" {
            return Err(Error::MalformedChainHeader {
                line: self.line_num,
                message: format!(
                    "expected 13 whitespace-separated fields starting with `chain`, found {}",
                    cols.len()
                ),
            });
        }
        if self.chain_count >= self.limits.max_chains {
            return Err(Error::TooManyChains {
                limit: self.limits.max_chains,
            });
        }

        let score = parse_strict_u64(cols[1]).ok_or_else(|| Error::MalformedChainHeader {
            line: self.line_num,
            message: "invalid unsigned integer chain score".to_string(),
        })?;
        let t_name = cols[2];
        if !is_printable_non_ws_ascii(t_name) {
            return Err(Error::MalformedChainHeader {
                line: self.line_num,
                message: "invalid target chromosome name".to_string(),
            });
        }
        let t_size = parse_strict_u64(cols[3]).ok_or_else(|| Error::MalformedChainHeader {
            line: self.line_num,
            message: "invalid tSize".to_string(),
        })?;
        if cols[4] != "+" {
            return Err(Error::MalformedChainHeader {
                line: self.line_num,
                message: "tStrand must be `+` per UCSC .chain specification".to_string(),
            });
        }
        let t_start = parse_strict_u64(cols[5]).ok_or_else(|| Error::MalformedChainHeader {
            line: self.line_num,
            message: "invalid tStart".to_string(),
        })?;
        let t_end = parse_strict_u64(cols[6]).ok_or_else(|| Error::MalformedChainHeader {
            line: self.line_num,
            message: "invalid tEnd".to_string(),
        })?;
        if t_start >= t_end || t_end > t_size {
            return Err(Error::ChainCoordMismatch {
                line: self.line_num,
                message: "target coordinates must satisfy tStart < tEnd <= tSize".to_string(),
            });
        }

        let q_name = cols[7];
        if !is_printable_non_ws_ascii(q_name) {
            return Err(Error::MalformedChainHeader {
                line: self.line_num,
                message: "invalid query chromosome name".to_string(),
            });
        }
        let q_size = parse_strict_u64(cols[8]).ok_or_else(|| Error::MalformedChainHeader {
            line: self.line_num,
            message: "invalid qSize".to_string(),
        })?;
        let q_minus = match cols[9] {
            "+" => false,
            "-" => true,
            _ => {
                return Err(Error::MalformedChainHeader {
                    line: self.line_num,
                    message: "qStrand must be `+` or `-`".to_string(),
                });
            }
        };
        let q_start = parse_strict_u64(cols[10]).ok_or_else(|| Error::MalformedChainHeader {
            line: self.line_num,
            message: "invalid qStart".to_string(),
        })?;
        let q_end = parse_strict_u64(cols[11]).ok_or_else(|| Error::MalformedChainHeader {
            line: self.line_num,
            message: "invalid qEnd".to_string(),
        })?;
        if q_start >= q_end || q_end > q_size {
            return Err(Error::ChainCoordMismatch {
                line: self.line_num,
                message: "query coordinates must satisfy qStart < qEnd <= qSize".to_string(),
            });
        }
        let id = parse_strict_u64(cols[12]).ok_or_else(|| Error::MalformedChainHeader {
            line: self.line_num,
            message: "invalid unsigned integer chain id".to_string(),
        })?;

        let order = self.chain_count;
        self.chain_count += 1;
        self.source_chroms.insert(t_name.to_string());
        self.active = Some(ActiveChain {
            header_line: self.line_num,
            score,
            id,
            order,
            t_name: t_name.to_string(),
            t_start,
            t_end,
            q_name: q_name.to_string(),
            q_size,
            q_minus,
            q_end,
            cur_t: t_start,
            cur_q: q_start,
            blocks: Vec::new(),
        });
        Ok(())
    }

    fn parse_block(&mut self, line: &str) -> Result<(), Error> {
        let cols: Vec<&str> = line.split_ascii_whitespace().collect();
        if cols.len() != 1 && cols.len() != 3 {
            return Err(Error::MalformedChainBlock {
                line: self.line_num,
                message: format!(
                    "expected 3 fields (`size dt dq`) or final 1 field (`size`), found {}",
                    cols.len()
                ),
            });
        }
        if self.block_count >= self.limits.max_chain_blocks {
            return Err(Error::TooManyChainBlocks {
                limit: self.limits.max_chain_blocks,
            });
        }
        let size = parse_strict_u64(cols[0]).ok_or_else(|| Error::MalformedChainBlock {
            line: self.line_num,
            message: "invalid unsigned integer block size".to_string(),
        })?;
        if size == 0 {
            return Err(Error::MalformedChainBlock {
                line: self.line_num,
                message: "chain block size must be > 0".to_string(),
            });
        }

        let active = self.active.as_mut().expect("active chain present");
        let next_t = active
            .cur_t
            .checked_add(size)
            .ok_or_else(|| Error::ChainCoordMismatch {
                line: self.line_num,
                message: "target block coordinate overflow".to_string(),
            })?;
        let next_q = active
            .cur_q
            .checked_add(size)
            .ok_or_else(|| Error::ChainCoordMismatch {
                line: self.line_num,
                message: "query block coordinate overflow".to_string(),
            })?;
        if next_t > active.t_end || next_q > active.q_end {
            return Err(Error::ChainCoordMismatch {
                line: self.line_num,
                message: "chain block exceeds declared header tEnd or qEnd".to_string(),
            });
        }

        active.blocks.push(ChainBlock {
            t_start: active.cur_t,
            t_end: next_t,
            q_start: active.cur_q,
        });
        self.block_count += 1;

        if cols.len() == 3 {
            let dt = parse_strict_u64(cols[1]).ok_or_else(|| Error::MalformedChainBlock {
                line: self.line_num,
                message: "invalid unsigned integer dt gap".to_string(),
            })?;
            let dq = parse_strict_u64(cols[2]).ok_or_else(|| Error::MalformedChainBlock {
                line: self.line_num,
                message: "invalid unsigned integer dq gap".to_string(),
            })?;
            active.cur_t = next_t
                .checked_add(dt)
                .ok_or_else(|| Error::ChainCoordMismatch {
                    line: self.line_num,
                    message: "target gap coordinate overflow".to_string(),
                })?;
            active.cur_q = next_q
                .checked_add(dq)
                .ok_or_else(|| Error::ChainCoordMismatch {
                    line: self.line_num,
                    message: "query gap coordinate overflow".to_string(),
                })?;
            if active.cur_t >= active.t_end || active.cur_q >= active.q_end {
                return Err(Error::ChainCoordMismatch {
                    line: self.line_num,
                    message: "non-final chain gap reaches or exceeds header tEnd/qEnd".to_string(),
                });
            }
        } else {
            // Final block of chain: must land exactly at (t_end, q_end).
            let done = self.active.take().expect("active chain present");
            if next_t != done.t_end || next_q != done.q_end {
                return Err(Error::ChainCoordMismatch {
                    line: self.line_num,
                    message: "final chain block does not end at declared (tEnd, qEnd)".to_string(),
                });
            }
            self.by_chrom.entry(done.t_name).or_default().push(Chain {
                score: done.score,
                id: done.id,
                order: done.order,
                t_start: done.t_start,
                t_end: done.t_end,
                q_name: done.q_name,
                q_size: done.q_size,
                q_minus: done.q_minus,
                blocks: done.blocks,
            });
        }
        Ok(())
    }
}

/// Flip BED6 strand token (3rd extra column, i.e., column 6 overall) when lifting onto `-`.
fn maybe_flip_extra_strand(extra: &[u8], flip: bool) -> Vec<u8> {
    if !flip || extra.is_empty() {
        return extra.to_vec();
    }
    // `extra` holds columns 4..N separated by `\t`.
    // Column 4 = idx 0, Column 5 = idx 1, Column 6 (strand) = idx 2.
    let mut tab_positions = [0usize; 3];
    let mut tabs_found = 0usize;
    for (idx, &b) in extra.iter().enumerate() {
        if b == b'\t' {
            if tabs_found < 3 {
                tab_positions[tabs_found] = idx;
            }
            tabs_found += 1;
            if tabs_found == 3 {
                break;
            }
        }
    }
    if tabs_found < 2 {
        // Fewer than 6 BED columns -> no strand column to flip.
        return extra.to_vec();
    }
    let col6_start = tab_positions[1] + 1;
    let col6_end = if tabs_found >= 3 {
        tab_positions[2]
    } else {
        extra.len()
    };
    if col6_end - col6_start != 1 {
        return extra.to_vec();
    }
    let mut out = extra.to_vec();
    match out[col6_start] {
        b'+' => out[col6_start] = b'-',
        b'-' => out[col6_start] = b'+',
        _ => {}
    }
    out
}

fn emit_lifted_record(
    out: &mut impl Write,
    extra: Option<&[u8]>,
    hit: &LiftedHit<'_>,
    preserve_extra: bool,
) -> Result<(), Error> {
    if preserve_extra {
        if let Some(extra_bytes) = extra {
            if hit.q_minus {
                let flipped = maybe_flip_extra_strand(extra_bytes, true);
                write_bed_with_extra(out, hit.q_name, hit.q_start, hit.q_end, Some(&flipped))?;
            } else {
                write_bed_with_extra(out, hit.q_name, hit.q_start, hit.q_end, Some(extra_bytes))?;
            }
            return Ok(());
        }
    }
    write_bed3(out, hit.q_name, hit.q_start, hit.q_end)?;
    Ok(())
}

// ============================================================================
// Streaming Push/Drain Processor (`moonwater-stream-v1`, ports `["chains", "intervals"]`)
// ============================================================================

/// Streaming UCSC `.chain` BED liftover engine.
/// Materializes `chains` into a per-chromosome sorted chain index, then streams
/// `intervals` record-by-record in $O(1)$ per-record memory.
pub struct BedLiftoverStream {
    config: Config,
    limits: Limits,
    chain_parser: Option<ChainParser>,
    chains_ended: bool,
    intervals_ended: bool,
    chain_index: HashMap<String, ChromChains>,
    chain_chroms: HashSet<String>,
    interval_chroms: HashSet<String>,
    interval_preamble_checked: bool,
    interval_preamble: Vec<u8>,
    interval_line_buf: Vec<u8>,
    interval_line_num: u64,
    interval_record_num: u64,
}

impl BedLiftoverStream {
    pub fn new(config: Config, limits: Limits) -> Self {
        Self {
            config,
            limits,
            chain_parser: Some(ChainParser::new(limits)),
            chains_ended: false,
            intervals_ended: false,
            chain_index: HashMap::new(),
            chain_chroms: HashSet::new(),
            interval_chroms: HashSet::new(),
            interval_preamble_checked: false,
            interval_preamble: Vec::with_capacity(MAGIC_LEN),
            interval_line_buf: Vec::new(),
            interval_line_num: 0,
            interval_record_num: 0,
        }
    }

    pub fn push_chains(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.chains_ended {
            return Err(Error::InvalidConfig(
                "received data on port `chains` after end_port".to_string(),
            ));
        }
        self.chain_parser
            .as_mut()
            .expect("chain parser active")
            .push(chunk)
    }

    pub fn end_chains(&mut self) -> Result<(), Error> {
        if self.chains_ended {
            return Ok(());
        }
        let parser = self.chain_parser.take().expect("chain parser active");
        let (index, chroms) = parser.finish()?;
        self.chain_index = index;
        self.chain_chroms = chroms;
        self.chains_ended = true;
        Ok(())
    }

    pub fn push_intervals(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        if !self.chains_ended {
            return Err(Error::InvalidConfig(
                "port `chains` must finish before streaming port `intervals`".to_string(),
            ));
        }
        if self.intervals_ended {
            return Err(Error::InvalidConfig(
                "received data on port `intervals` after end_port".to_string(),
            ));
        }
        if !self.interval_preamble_checked {
            let need = MAGIC_LEN.saturating_sub(self.interval_preamble.len());
            let take = need.min(chunk.len());
            self.interval_preamble.extend_from_slice(&chunk[..take]);
            check_compressed_magic("intervals", &self.interval_preamble)?;
            if self.interval_preamble.len() >= MAGIC_LEN {
                self.interval_preamble_checked = true;
            }
        }

        let mut start = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'\n' {
                let seg = &chunk[start..i];
                if self.interval_line_buf.len().saturating_add(seg.len())
                    > self.limits.max_line_bytes
                {
                    return Err(Error::LineTooLong {
                        port: "intervals",
                        line: self.interval_line_num + 1,
                        limit: self.limits.max_line_bytes,
                    });
                }
                self.interval_line_buf.extend_from_slice(seg);
                let mut line = std::mem::take(&mut self.interval_line_buf);
                line.push(b'\n');
                self.interval_line_num += 1;
                self.process_interval_line(&line, out)?;
                start = i + 1;
            }
        }
        let rem = &chunk[start..];
        if !rem.is_empty() {
            if self.interval_line_buf.len().saturating_add(rem.len()) > self.limits.max_line_bytes {
                return Err(Error::LineTooLong {
                    port: "intervals",
                    line: self.interval_line_num + 1,
                    limit: self.limits.max_line_bytes,
                });
            }
            self.interval_line_buf.extend_from_slice(rem);
        }
        Ok(())
    }

    pub fn end_intervals(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        if self.intervals_ended {
            return Ok(());
        }
        if !self.chains_ended {
            return Err(Error::InvalidConfig(
                "port `chains` must finish before ending port `intervals`".to_string(),
            ));
        }
        if !self.interval_preamble_checked {
            check_compressed_magic("intervals", &self.interval_preamble)?;
            self.interval_preamble_checked = true;
        }
        if !self.interval_line_buf.is_empty() {
            let mut line = std::mem::take(&mut self.interval_line_buf);
            line.push(b'\n');
            self.interval_line_num += 1;
            self.process_interval_line(&line, out)?;
        }
        self.intervals_ended = true;
        Ok(())
    }

    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        if !self.chains_ended {
            self.end_chains()?;
        }
        if !self.intervals_ended {
            self.end_intervals(out)?;
        }
        if self.config.chrom_mismatch_policy == ChromMismatchPolicy::Reject
            && has_chrom_naming_mismatch(&self.chain_chroms, &self.interval_chroms)
        {
            return Err(Error::ChromNamingMismatch {
                message: "contig naming mismatch detected between `chains` source contigs and `intervals` (for example, `chr1` vs `1`); harmonize with moonwater.chrom-rename or set chromMismatchPolicy to \"ignore\"".to_string(),
            });
        }
        Ok(())
    }

    fn process_interval_line(
        &mut self,
        line_with_nl: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        // Use moonwater-bedio to parse & validate this single BED3+ line cleanly.
        let single_limits = BedLimits::new(self.limits.max_line_bytes, 1);
        let mut reader = BedReader::with_limits(line_with_nl, single_limits);
        let mut rec = BedRecord::default();
        let has_rec = match reader.read_record(&mut rec) {
            Ok(b) => b,
            Err(err) => {
                // Re-map line/record numbers to the full stream positions.
                return Err(Error::BedIo(err));
            }
        };
        if !has_rec {
            return Ok(());
        }
        if self.interval_record_num as usize >= self.limits.max_records {
            return Err(Error::BedIo(
                BedReader::with_limits(line_with_nl, BedLimits::new(self.limits.max_line_bytes, 0))
                    .read_record(&mut BedRecord::default())
                    .unwrap_err(),
            ));
        }
        let rec_idx = self.interval_record_num;
        self.interval_record_num += 1;

        let chrom = rec.chrom.as_str();
        let extra = reader.current_extra_fields();
        self.interval_chroms.insert(chrom.to_string());

        let lifted = match self.chain_index.get(chrom) {
            Some(chrom_chains) => chrom_chains.lift(rec.start, rec.end, &self.config),
            None => Ok(None),
        };

        match lifted {
            Ok(Some(hit)) => {
                emit_lifted_record(out, extra, &hit, self.config.preserve_extra_columns)?;
            }
            Ok(None) => {
                if self.config.unmapped_policy == UnmappedPolicy::Reject {
                    // Check if chrom naming mismatch explains the failure first if policy is Reject.
                    if self.config.chrom_mismatch_policy == ChromMismatchPolicy::Reject
                        && has_chrom_naming_mismatch(&self.chain_chroms, &self.interval_chroms)
                    {
                        return Err(Error::ChromNamingMismatch {
                            message: "contig naming mismatch detected between `chains` source contigs and `intervals` (for example, `chr1` vs `1`); harmonize with moonwater.chrom-rename or set chromMismatchPolicy to \"ignore\"".to_string(),
                        });
                    }
                    return Err(Error::UnmappedInterval {
                        line: self.interval_line_num,
                        record: rec_idx,
                    });
                }
            }
            Err(matching_chains) => {
                return Err(Error::AmbiguousLiftover {
                    line: self.interval_line_num,
                    record: rec_idx,
                    matching_chains,
                });
            }
        }
        Ok(())
    }
}

// ============================================================================
// High-Level Reader/Writer & Byte-Slice Entry Points
// ============================================================================

/// Lift BED3+ intervals from `intervals_reader` using UCSC `.chain` data from `chains_reader`.
pub fn liftover_intervals<R1: Read, R2: Read, W: Write>(
    mut chains_reader: R1,
    mut intervals_reader: R2,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<(), Error> {
    let mut stream = BedLiftoverStream::new(*config, *limits);
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    loop {
        let n = chains_reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push_chains(&buf[..n])?;
    }
    stream.end_chains()?;

    let mut out_chunk = Vec::with_capacity(64 * 1024);
    loop {
        let n = intervals_reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push_intervals(&buf[..n], &mut out_chunk)?;
        if !out_chunk.is_empty() {
            writer.write_all(&out_chunk)?;
            out_chunk.clear();
        }
    }
    stream.end_intervals(&mut out_chunk)?;
    stream.finish(&mut out_chunk)?;
    if !out_chunk.is_empty() {
        writer.write_all(&out_chunk)?;
    }
    writer.flush()?;
    Ok(())
}

/// Convenience byte-slice entry point (used by WASM `moonwater-abi-v2` and tests).
pub fn liftover_intervals_bytes(
    chains: &[u8],
    intervals: &[u8],
    config: &Config,
    limits: &Limits,
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    liftover_intervals(chains, intervals, &mut out, config, limits)?;
    Ok(out)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_CHAIN: &[u8] = b"\
# hg19 -> hg38 synthetic test chain
chain 50000 chr1 1000 + 100 350 chr1 2000 + 1100 1360 1
100 10 20
140

chain 30000 chr2 1000 + 200 400 chr2 1000 - 100 300 2
200
";

    #[test]
    fn lifts_plus_and_minus_chains_with_strand_flip() {
        let bed = b"\
chr1\t110\t160\texon1\t100\t+
chr1\t190\t220\tspan_gap\t50\t+
chr2\t210\t260\tinv_exon\t200\t+
chr2\t210\t260\tinv_minus\t200\t-
chr2\t210\t260\tinv_dot\t200\t.
";
        let cfg = parse_config(br#"{"minMatch":"0.60"}"#).unwrap();
        let out = liftover_intervals_bytes(SAMPLE_CHAIN, bed, &cfg, &Limits::default()).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        // chr1 [110,160) in block 1 (t:[100,200) -> q:[1100,1200)) => [1110,1160)
        // chr1 [190,220): 10 bp in blk1 ([1190,1200)) + 10 bp in blk2 (t:[210,350)->q:[1220,1360), [1220,1230))
        //   matched = 20/30 = 0.666 >= 0.60 => bounding [1190, 1230)
        // chr2 [210,260) on minus chain (qSize=1000, q:[100,300), d0=10, d1=60):
        //   forward = [1000-(100+60), 1000-(100+10)) = [840, 890), strand flipped!
        assert_eq!(
            text,
            "\
chr1\t1110\t1160\texon1\t100\t+
chr1\t1190\t1230\tspan_gap\t50\t+
chr2\t840\t890\tinv_exon\t200\t-
chr2\t840\t890\tinv_minus\t200\t+
chr2\t840\t890\tinv_dot\t200\t.
"
        );
    }

    #[test]
    fn enforces_exact_min_match_and_unmapped_policy() {
        // [190, 220) has 20 / 30 aligned bases (< 0.95)
        let bed = b"chr1\t190\t220\tgap\n";
        let drop_out =
            liftover_intervals_bytes(SAMPLE_CHAIN, bed, &Config::default(), &Limits::default())
                .unwrap();
        assert!(drop_out.is_empty());

        let reject_cfg = parse_config(br#"{"unmappedPolicy":"reject"}"#).unwrap();
        let err = liftover_intervals_bytes(SAMPLE_CHAIN, bed, &reject_cfg, &Limits::default())
            .unwrap_err();
        assert_eq!(err.kind_name(), "unmapped_interval");
    }

    #[test]
    fn resolves_or_rejects_multiple_chains() {
        let multi_chain = b"\
chain 1000 chr1 1000 + 100 200 chr1 1000 + 500 600 10
100

chain 9000 chr1 1000 + 100 200 chr9 1000 + 700 800 20
100
";
        let bed = b"chr1\t110\t150\tdup\n";
        let best =
            liftover_intervals_bytes(multi_chain, bed, &Config::default(), &Limits::default())
                .unwrap();
        assert_eq!(best, b"chr9\t710\t750\tdup\n");

        let ambig_cfg = parse_config(br#"{"multipleMatchPolicy":"reject_ambiguous"}"#).unwrap();
        let err =
            liftover_intervals_bytes(multi_chain, bed, &ambig_cfg, &Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "ambiguous_liftover");
    }

    #[test]
    fn catches_ucsc_vs_ensembl_chrom_mismatch() {
        let bed = b"1\t110\t150\n";
        let err =
            liftover_intervals_bytes(SAMPLE_CHAIN, bed, &Config::default(), &Limits::default())
                .unwrap_err();
        assert_eq!(err.kind_name(), "chrom_naming_mismatch");

        let ignore_cfg = parse_config(br#"{"chromMismatchPolicy":"ignore"}"#).unwrap();
        let out =
            liftover_intervals_bytes(SAMPLE_CHAIN, bed, &ignore_cfg, &Limits::default()).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn streaming_chunk_invariance_matches_one_shot() {
        let bed = b"chr1\t110\t160\ta\t0\t+\nchr2\t210\t260\tb\t0\t-\n";
        let cfg = Config::default();
        let expected =
            liftover_intervals_bytes(SAMPLE_CHAIN, bed, &cfg, &Limits::default()).unwrap();

        let mut stream = BedLiftoverStream::new(cfg, Limits::default());
        for c in SAMPLE_CHAIN.chunks(7) {
            stream.push_chains(c).unwrap();
        }
        stream.end_chains().unwrap();
        let mut streamed = Vec::new();
        for c in bed.chunks(5) {
            stream.push_intervals(c, &mut streamed).unwrap();
        }
        stream.end_intervals(&mut streamed).unwrap();
        stream.finish(&mut streamed).unwrap();
        assert_eq!(streamed, expected);
    }

    #[test]
    fn rejects_malformed_and_compressed_chains() {
        let gz = [0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00];
        let err = liftover_intervals_bytes(
            &gz,
            b"chr1\t0\t10\n",
            &Config::default(),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "compressed_input");

        let bad_end = b"chain 100 chr1 1000 + 100 200 chr1 1000 + 100 200 1\n90\n";
        let err = liftover_intervals_bytes(
            bad_end,
            b"chr1\t100\t110\n",
            &Config::default(),
            &Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "chain_coord_mismatch");
    }
}
