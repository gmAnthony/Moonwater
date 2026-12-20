//! Moonwater Microtool: `moonwater.mod-pileup-merge`
//! Version: `1.0.0`
//! Contract: `specs/tools/mod-pileup-merge-v1.md` (Numerical profile: Exact; `u128` round-half-to-even)
//! License: `MIT OR Apache-2.0`
//! Dependencies: none (pure Rust `std` only; 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `left` (materialize-index), `right` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `preserving`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! Scientific honesty notice: `moonwater.mod-pileup-merge` is a deterministic
//! commutative monoid pileup accumulator (`scientificValidation: "not-provided"`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write as FmtWrite};
use std::io::{self, Read, Write};

const MAGIC_LEN: usize = 6;
const READ_CHUNK_BYTES: usize = 256 * 1024;

// ============================================================================
// Configuration & Execution Limits
// ============================================================================

/// Policy for detecting silent UCSC (`chr1`) vs Ensembl (`1`) chromosome-naming mismatches.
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

/// Policy when the same `(chrom, start, strand)` appears more than once within one input stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateSitePolicy {
    Reject,
    Sum,
}

impl DuplicateSitePolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Sum => "sum",
        }
    }

    fn parse(s: &str) -> Result<Self, Error> {
        match s {
            "reject" => Ok(Self::Reject),
            "sum" => Ok(Self::Sum),
            other => Err(Error::InvalidConfig(format!(
                "invalid `duplicateSitePolicy` value `{other}`; expected `reject` or `sum`"
            ))),
        }
    }
}

/// Output chromosome ordering policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromOrder {
    /// UTF-8 byte lexicographic order (`merge(A, B) == merge(B, A)` byte-for-byte).
    Lexicographic,
    /// First-seen chromosome order across `left` then `right`.
    FirstSeen,
}

impl ChromOrder {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lexicographic => "lexicographic",
            Self::FirstSeen => "first_seen",
        }
    }

    fn parse(s: &str) -> Result<Self, Error> {
        match s {
            "lexicographic" => Ok(Self::Lexicographic),
            "first_seen" => Ok(Self::FirstSeen),
            other => Err(Error::InvalidConfig(format!(
                "invalid `chromOrder` value `{other}`; expected `lexicographic` or `first_seen`"
            ))),
        }
    }
}

/// Scientific configuration (`schema.moonwater.mod-pileup-merge.v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub min_valid_cov: u64,
    pub chrom_mismatch_policy: ChromMismatchPolicy,
    pub duplicate_site_policy: DuplicateSitePolicy,
    pub chrom_order: ChromOrder,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_valid_cov: 1,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            duplicate_site_policy: DuplicateSitePolicy::Reject,
            chrom_order: ChromOrder::Lexicographic,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        if self.min_valid_cov < 1 {
            return Err(Error::InvalidConfig(
                "`minValidCov` must be an integer >= 1".to_string(),
            ));
        }
        Ok(())
    }
}

/// Execution limits (never change valid scientific outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_records: u64,
    pub max_sites: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
    pub const DEFAULT_MAX_RECORDS: u64 = 50_000_000;
    pub const DEFAULT_MAX_SITES: usize = 50_000_000;

    pub const fn new(max_line_bytes: usize, max_records: u64, max_sites: usize) -> Self {
        Self {
            max_line_bytes,
            max_records,
            max_sites,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: Self::DEFAULT_MAX_LINE_BYTES,
            max_records: Self::DEFAULT_MAX_RECORDS,
            max_sites: Self::DEFAULT_MAX_SITES,
        }
    }
}

// ============================================================================
// Errors (PHI-safe: never echo raw chrom names or line contents)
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
    EmptyLine {
        port: &'static str,
        line: u64,
    },
    MalformedRow {
        port: &'static str,
        line: u64,
        record: u64,
        message: String,
    },
    InvalidChrom {
        port: &'static str,
        line: u64,
        record: u64,
    },
    InvalidCoord {
        port: &'static str,
        line: u64,
        record: u64,
        message: String,
    },
    InvalidFraction {
        port: &'static str,
        line: u64,
        record: u64,
    },
    InvalidCount {
        port: &'static str,
        line: u64,
        record: u64,
        message: String,
    },
    InconsistentCounts {
        port: &'static str,
        line: u64,
        record: u64,
    },
    InvalidStrand {
        port: &'static str,
        line: u64,
        record: u64,
    },
    DuplicateSite {
        port: &'static str,
        line: u64,
        record: u64,
    },
    ChromNamingMismatch {
        message: String,
    },
    LineTooLong {
        port: &'static str,
        line: u64,
        limit: usize,
    },
    TooManyRecords {
        port: &'static str,
        limit: u64,
    },
    TooManySites {
        limit: usize,
    },
    Overflow {
        message: String,
    },
    Io(io::Error),
}

impl Error {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::CompressedInput { .. } => "compressed_input",
            Self::InvalidUtf8 { .. } => "invalid_utf8",
            Self::EmptyLine { .. } => "empty_line",
            Self::MalformedRow { .. } => "malformed_row",
            Self::InvalidChrom { .. } => "invalid_chrom",
            Self::InvalidCoord { .. } => "invalid_coord",
            Self::InvalidFraction { .. } => "invalid_fraction",
            Self::InvalidCount { .. } => "invalid_count",
            Self::InconsistentCounts { .. } => "inconsistent_counts",
            Self::InvalidStrand { .. } => "invalid_strand",
            Self::DuplicateSite { .. } => "duplicate_site",
            Self::ChromNamingMismatch { .. } => "chrom_naming_mismatch",
            Self::LineTooLong { .. } => "line_too_long",
            Self::TooManyRecords { .. } => "too_many_records",
            Self::TooManySites { .. } => "too_many_sites",
            Self::Overflow { .. } => "overflow",
            Self::Io(_) => "io_error",
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Io(_) => 1,
            Self::InvalidConfig(_) => 3,
            Self::LineTooLong { .. }
            | Self::TooManyRecords { .. }
            | Self::TooManySites { .. }
            | Self::Overflow { .. } => 4,
            _ => 2,
        }
    }

    pub fn is_config(&self) -> bool {
        matches!(self, Self::InvalidConfig(_))
    }

    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            Self::LineTooLong { .. }
                | Self::TooManyRecords { .. }
                | Self::TooManySites { .. }
                | Self::Overflow { .. }
        )
    }

    pub fn port(&self) -> Option<&'static str> {
        match self {
            Self::CompressedInput { port, .. }
            | Self::InvalidUtf8 { port, .. }
            | Self::EmptyLine { port, .. }
            | Self::MalformedRow { port, .. }
            | Self::InvalidChrom { port, .. }
            | Self::InvalidCoord { port, .. }
            | Self::InvalidFraction { port, .. }
            | Self::InvalidCount { port, .. }
            | Self::InconsistentCounts { port, .. }
            | Self::InvalidStrand { port, .. }
            | Self::DuplicateSite { port, .. }
            | Self::LineTooLong { port, .. }
            | Self::TooManyRecords { port, .. } => Some(port),
            _ => None,
        }
    }

    pub fn line(&self) -> Option<u64> {
        match self {
            Self::InvalidUtf8 { line, .. }
            | Self::EmptyLine { line, .. }
            | Self::MalformedRow { line, .. }
            | Self::InvalidChrom { line, .. }
            | Self::InvalidCoord { line, .. }
            | Self::InvalidFraction { line, .. }
            | Self::InvalidCount { line, .. }
            | Self::InconsistentCounts { line, .. }
            | Self::InvalidStrand { line, .. }
            | Self::DuplicateSite { line, .. }
            | Self::LineTooLong { line, .. } => Some(*line),
            _ => None,
        }
    }

    pub fn record(&self) -> Option<u64> {
        match self {
            Self::MalformedRow { record, .. }
            | Self::InvalidChrom { record, .. }
            | Self::InvalidCoord { record, .. }
            | Self::InvalidFraction { record, .. }
            | Self::InvalidCount { record, .. }
            | Self::InconsistentCounts { record, .. }
            | Self::InvalidStrand { record, .. }
            | Self::DuplicateSite { record, .. } => Some(*record),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Self::CompressedInput { port, message } => {
                write!(f, "port `{port}`: {message}")
            }
            Self::InvalidUtf8 {
                port,
                line,
                message,
            } => write!(f, "port `{port}` line {line}: {message}"),
            Self::EmptyLine { port, line } => {
                write!(f, "port `{port}` line {line}: unexpected empty line")
            }
            Self::MalformedRow {
                port,
                line,
                record,
                message,
            } => write!(f, "port `{port}` line {line} (record {record}): {message}"),
            Self::InvalidChrom { port, line, record } => write!(
                f,
                "port `{port}` line {line} (record {record}): chromosome field must be non-empty printable non-whitespace ASCII"
            ),
            Self::InvalidCoord {
                port,
                line,
                record,
                message,
            } => write!(f, "port `{port}` line {line} (record {record}): {message}"),
            Self::InvalidFraction { port, line, record } => write!(
                f,
                "port `{port}` line {line} (record {record}): invalid modFraction decimal in column 4"
            ),
            Self::InvalidCount {
                port,
                line,
                record,
                message,
            } => write!(f, "port `{port}` line {line} (record {record}): {message}"),
            Self::InconsistentCounts { port, line, record } => write!(
                f,
                "port `{port}` line {line} (record {record}): validCov does not equal modCount + unmodCount"
            ),
            Self::InvalidStrand { port, line, record } => write!(
                f,
                "port `{port}` line {line} (record {record}): strand in column 8 must be `+` or `-`"
            ),
            Self::DuplicateSite { port, line, record } => write!(
                f,
                "port `{port}` line {line} (record {record}): duplicate (chrom, start, strand) site within the same input stream"
            ),
            Self::ChromNamingMismatch { message } => write!(f, "{message}"),
            Self::LineTooLong { port, line, limit } => write!(
                f,
                "port `{port}` line {line}: exceeds max_line_bytes ({limit})"
            ),
            Self::TooManyRecords { port, limit } => {
                write!(f, "port `{port}`: record count exceeds max_records ({limit})")
            }
            Self::TooManySites { limit } => {
                write!(f, "distinct site count exceeds max_sites ({limit})")
            }
            Self::Overflow { message } => write!(f, "exact integer overflow: {message}"),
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
                c => {
                    if c < 0x80 {
                        out.push(c as char);
                    } else {
                        // Rewind one byte and decode valid UTF-8 sequence.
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
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        let mut val: u16 = 0;
        for _ in 0..4 {
            let b = self.next_byte().ok_or_else(|| {
                Error::InvalidConfig("truncated \\u escape in config JSON".to_string())
            })?;
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => {
                    return Err(Error::InvalidConfig(
                        "invalid hex digit in \\u escape".to_string(),
                    ));
                }
            };
            val = (val << 4) | digit;
        }
        Ok(val)
    }

    fn parse_u64(&mut self) -> Result<u64, Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(
                "expected non-negative integer in config".to_string(),
            ));
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(Error::InvalidConfig(
                "expected unsigned integer in config".to_string(),
            ));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(
                "expected integer (not floating-point number) in config".to_string(),
            ));
        }
        let raw = &self.bytes[start..self.pos];
        if raw.len() > 1 && raw[0] == b'0' {
            return Err(Error::InvalidConfig(
                "leading zeros are not allowed in JSON integers".to_string(),
            ));
        }
        let s = std::str::from_utf8(raw)
            .map_err(|_| Error::InvalidConfig("invalid UTF-8 in integer".to_string()))?;
        s.parse::<u64>()
            .map_err(|_| Error::InvalidConfig("integer out of u64 range in config".to_string()))
    }
}

/// Parse strict JSON configuration (`schema.moonwater.mod-pileup-merge.v1`).
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    if bytes.is_empty() {
        return Ok(Config::default());
    }
    if std::str::from_utf8(bytes).is_err() {
        return Err(Error::InvalidConfig(
            "config JSON must be valid UTF-8".to_string(),
        ));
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
                "minValidCov" => {
                    cfg.min_valid_cov = parser.parse_u64()?;
                }
                "chromMismatchPolicy" => {
                    let s = parser.parse_string()?;
                    cfg.chrom_mismatch_policy = ChromMismatchPolicy::parse(&s)?;
                }
                "duplicateSitePolicy" => {
                    let s = parser.parse_string()?;
                    cfg.duplicate_site_policy = DuplicateSitePolicy::parse(&s)?;
                }
                "chromOrder" => {
                    let s = parser.parse_string()?;
                    cfg.chrom_order = ChromOrder::parse(&s)?;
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

    cfg.validate()?;
    Ok(cfg)
}

// ============================================================================
// Exact Arithmetic, Validation & Contig Naming Guardrails
// ============================================================================

/// Exact 6-decimal round-half-to-even formatting of `num / den` (`u128`, zero floats).
/// Identical to `moonwater.bam-mod-pileup`.
pub fn format_fraction_6(num: u64, den: u64) -> String {
    debug_assert!(den > 0);
    let scale: u128 = 1_000_000;
    let scaled_num = (num as u128) * scale;
    let den128 = den as u128;
    let mut q = scaled_num / den128;
    let r = scaled_num % den128;
    let twice_r = r * 2;
    if twice_r > den128 || (twice_r == den128 && (q & 1) == 1) {
        q += 1;
    }
    let whole = q / scale;
    let frac = q % scale;
    format!("{whole}.{frac:06}")
}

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

fn validate_mod_fraction(s: &str) -> bool {
    if s.is_empty() || s.bytes().any(|b| b.is_ascii_whitespace()) {
        return false;
    }
    match s.parse::<f64>() {
        Ok(v) => v.is_finite() && (0.0..=1.0).contains(&v),
        Err(_) => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NamingStyle {
    Ucsc,
    Ensembl,
}

fn canonical_chrom_style(chrom: &str) -> Option<(NamingStyle, &'static str)> {
    let (style, core) = if let Some(rest) = chrom.strip_prefix("chr") {
        (NamingStyle::Ucsc, rest)
    } else {
        (NamingStyle::Ensembl, chrom)
    };
    let canonical = match core {
        "1" => "1",
        "2" => "2",
        "3" => "3",
        "4" => "4",
        "5" => "5",
        "6" => "6",
        "7" => "7",
        "8" => "8",
        "9" => "9",
        "10" => "10",
        "11" => "11",
        "12" => "12",
        "13" => "13",
        "14" => "14",
        "15" => "15",
        "16" => "16",
        "17" => "17",
        "18" => "18",
        "19" => "19",
        "20" => "20",
        "21" => "21",
        "22" => "22",
        "X" => "X",
        "Y" => "Y",
        "M" | "MT" => "M",
        _ => return None,
    };
    Some((style, canonical))
}

fn check_chrom_mismatch(left_chroms: &HashSet<String>, right_chroms: &HashSet<String>) -> bool {
    if left_chroms.is_empty() || right_chroms.is_empty() {
        return false;
    }
    // If there is any exact chromosome overlap, styles are compatible.
    if left_chroms.iter().any(|c| right_chroms.contains(c)) {
        return false;
    }
    let mut left_styles: HashMap<&'static str, NamingStyle> = HashMap::new();
    for c in left_chroms {
        if let Some((style, core)) = canonical_chrom_style(c) {
            left_styles.insert(core, style);
        }
    }
    for c in right_chroms {
        if let Some((r_style, core)) = canonical_chrom_style(c) {
            if let Some(&l_style) = left_styles.get(core) {
                if l_style != r_style {
                    return true;
                }
            }
        }
    }
    false
}

// ============================================================================
// Site Key, Counts & Streaming Monoid Accumulator (`ModPileupMergeStream`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Strand {
    Plus,
    Minus,
}

impl Strand {
    const fn as_char(self) -> char {
        match self {
            Self::Plus => '+',
            Self::Minus => '-',
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct SiteKey {
    chrom: String,
    start: u64,
    strand: Strand,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SiteCounts {
    mod_count: u64,
    unmod_count: u64,
}

impl SiteCounts {
    fn add(&mut self, mod_c: u64, unmod_c: u64) -> Result<(), Error> {
        let next_mod = self
            .mod_count
            .checked_add(mod_c)
            .ok_or_else(|| Error::Overflow {
                message: "modCount overflowed u64 during pileup merge".to_string(),
            })?;
        let next_unmod = self
            .unmod_count
            .checked_add(unmod_c)
            .ok_or_else(|| Error::Overflow {
                message: "unmodCount overflowed u64 during pileup merge".to_string(),
            })?;
        // Ensure validCov = modCount + unmodCount fits in u64.
        let _ = next_mod
            .checked_add(next_unmod)
            .ok_or_else(|| Error::Overflow {
                message: "validCov (modCount + unmodCount) overflowed u64".to_string(),
            })?;
        self.mod_count = next_mod;
        self.unmod_count = next_unmod;
        Ok(())
    }
}

#[derive(Debug)]
struct PortParserState {
    port: &'static str,
    ended: bool,
    preamble_checked: bool,
    preamble: Vec<u8>,
    line_buf: Vec<u8>,
    line_num: u64,
    record_count: u64,
    seen_sites: HashSet<SiteKey>,
    chroms: HashSet<String>,
}

impl PortParserState {
    fn new(port: &'static str) -> Self {
        Self {
            port,
            ended: false,
            preamble_checked: false,
            preamble: Vec::with_capacity(MAGIC_LEN),
            line_buf: Vec::new(),
            line_num: 0,
            record_count: 0,
            seen_sites: HashSet::new(),
            chroms: HashSet::new(),
        }
    }
}

/// Push-based streaming monoid accumulator (`moonwater-stream-v1`, ports `["left", "right"]`).
pub struct ModPileupMergeStream {
    config: Config,
    limits: Limits,
    left: PortParserState,
    right: PortParserState,
    sites: BTreeMap<SiteKey, SiteCounts>,
    chrom_order: Vec<String>,
    chrom_rank: HashMap<String, usize>,
}

impl ModPileupMergeStream {
    pub fn new(config: Config, limits: Limits) -> Self {
        Self {
            config,
            limits,
            left: PortParserState::new("left"),
            right: PortParserState::new("right"),
            sites: BTreeMap::new(),
            chrom_order: Vec::new(),
            chrom_rank: HashMap::new(),
        }
    }

    pub fn push_left(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.left.ended {
            return Err(Error::InvalidConfig(
                "`left` port already ended".to_string(),
            ));
        }
        self.push_port(true, chunk)
    }

    pub fn end_left(&mut self) -> Result<(), Error> {
        if self.left.ended {
            return Err(Error::InvalidConfig(
                "`left` port already ended".to_string(),
            ));
        }
        self.end_port(true)?;
        // Free per-port duplicate tracking set once `left` is complete.
        self.left.seen_sites = HashSet::new();
        Ok(())
    }

    pub fn push_right(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if !self.left.ended {
            return Err(Error::InvalidConfig(
                "`left` port must be ended before pushing `right`".to_string(),
            ));
        }
        if self.right.ended {
            return Err(Error::InvalidConfig(
                "`right` port already ended".to_string(),
            ));
        }
        self.push_port(false, chunk)
    }

    pub fn end_right(&mut self) -> Result<(), Error> {
        if !self.left.ended {
            return Err(Error::InvalidConfig(
                "`left` port must be ended before ending `right`".to_string(),
            ));
        }
        if self.right.ended {
            return Err(Error::InvalidConfig(
                "`right` port already ended".to_string(),
            ));
        }
        self.end_port(false)?;
        self.right.seen_sites = HashSet::new();
        Ok(())
    }

    /// Finalize the merge and write canonical 8-column BED3+ TSV bytes to `out`.
    pub fn finish_into<W: Write>(self, mut out: W) -> Result<(), Error> {
        self.config.validate()?;
        if !self.left.ended {
            return Err(Error::InvalidConfig(
                "`left` port was not ended before finish".to_string(),
            ));
        }
        if !self.right.ended {
            return Err(Error::InvalidConfig(
                "`right` port was not ended before finish".to_string(),
            ));
        }
        if self.config.chrom_mismatch_policy == ChromMismatchPolicy::Reject
            && check_chrom_mismatch(&self.left.chroms, &self.right.chroms)
        {
            return Err(Error::ChromNamingMismatch {
                message: "chromosome naming mismatch between `left` and `right` pileups (UCSC `chr`-prefixed vs Ensembl unprefixed contigs with zero overlap); harmonize with `moonwater.chrom-rename` or set `chromMismatchPolicy` to `ignore`".to_string(),
            });
        }

        let mut line_buf = String::new();
        match self.config.chrom_order {
            ChromOrder::Lexicographic => {
                for (key, counts) in &self.sites {
                    emit_site_line(
                        key,
                        *counts,
                        self.config.min_valid_cov,
                        &mut line_buf,
                        &mut out,
                    )?;
                }
            }
            ChromOrder::FirstSeen => {
                let mut entries: Vec<(&SiteKey, SiteCounts)> =
                    self.sites.iter().map(|(k, &v)| (k, v)).collect();
                entries.sort_by(|(a, _), (b, _)| {
                    let ra = self.chrom_rank.get(&a.chrom).copied().unwrap_or(usize::MAX);
                    let rb = self.chrom_rank.get(&b.chrom).copied().unwrap_or(usize::MAX);
                    ra.cmp(&rb)
                        .then_with(|| a.start.cmp(&b.start))
                        .then_with(|| a.strand.cmp(&b.strand))
                });
                for (key, counts) in entries {
                    emit_site_line(
                        key,
                        counts,
                        self.config.min_valid_cov,
                        &mut line_buf,
                        &mut out,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Finalize the merge and return canonical 8-column BED3+ TSV bytes.
    pub fn finish(self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        self.finish_into(&mut out)?;
        Ok(out)
    }

    fn push_port(&mut self, is_left: bool, chunk: &[u8]) -> Result<(), Error> {
        let (preamble_done, need_len, port_name) = {
            let p = if is_left { &self.left } else { &self.right };
            (p.preamble_checked, MAGIC_LEN - p.preamble.len(), p.port)
        };

        if !preamble_done {
            let take = need_len.min(chunk.len());
            let (ready, pre) = {
                let p = if is_left {
                    &mut self.left
                } else {
                    &mut self.right
                };
                p.preamble.extend_from_slice(&chunk[..take]);
                check_compressed_magic(port_name, &p.preamble)?;
                if p.preamble.len() < MAGIC_LEN {
                    (false, Vec::new())
                } else {
                    p.preamble_checked = true;
                    (true, std::mem::take(&mut p.preamble))
                }
            };
            if !ready {
                return Ok(());
            }
            self.feed_bytes(is_left, &pre)?;
            self.feed_bytes(is_left, &chunk[take..])?;
        } else {
            self.feed_bytes(is_left, chunk)?;
        }
        Ok(())
    }

    fn end_port(&mut self, is_left: bool) -> Result<(), Error> {
        let pre = {
            let p = if is_left {
                &mut self.left
            } else {
                &mut self.right
            };
            if !p.preamble_checked {
                check_compressed_magic(p.port, &p.preamble)?;
                p.preamble_checked = true;
                Some(std::mem::take(&mut p.preamble))
            } else {
                None
            }
        };
        if let Some(bytes) = pre {
            if !bytes.is_empty() {
                self.feed_bytes(is_left, &bytes)?;
            }
        }
        let trailing = {
            let p = if is_left {
                &mut self.left
            } else {
                &mut self.right
            };
            if p.line_buf.is_empty() {
                None
            } else {
                let mut line = std::mem::take(&mut p.line_buf);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.len() > self.limits.max_line_bytes {
                    return Err(Error::LineTooLong {
                        port: p.port,
                        line: p.line_num + 1,
                        limit: self.limits.max_line_bytes,
                    });
                }
                p.line_num += 1;
                Some((p.port, p.line_num, line))
            }
        };
        if let Some((port, line_num, line)) = trailing {
            self.process_line(is_left, port, line_num, &line)?;
        }
        let p = if is_left {
            &mut self.left
        } else {
            &mut self.right
        };
        p.ended = true;
        Ok(())
    }

    fn feed_bytes(&mut self, is_left: bool, mut bytes: &[u8]) -> Result<(), Error> {
        let allowed = self.limits.max_line_bytes.saturating_add(1);
        while !bytes.is_empty() {
            if let Some(nl_pos) = bytes.iter().position(|&b| b == b'\n') {
                let seg = &bytes[..nl_pos];
                let (port, line_num, line) = {
                    let p = if is_left {
                        &mut self.left
                    } else {
                        &mut self.right
                    };
                    if p.line_buf.len().saturating_add(seg.len()) > allowed {
                        return Err(Error::LineTooLong {
                            port: p.port,
                            line: p.line_num + 1,
                            limit: self.limits.max_line_bytes,
                        });
                    }
                    p.line_buf.extend_from_slice(seg);
                    let mut line = std::mem::take(&mut p.line_buf);
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    if line.len() > self.limits.max_line_bytes {
                        return Err(Error::LineTooLong {
                            port: p.port,
                            line: p.line_num + 1,
                            limit: self.limits.max_line_bytes,
                        });
                    }
                    p.line_num += 1;
                    (p.port, p.line_num, line)
                };
                self.process_line(is_left, port, line_num, &line)?;
                bytes = &bytes[nl_pos + 1..];
            } else {
                let p = if is_left {
                    &mut self.left
                } else {
                    &mut self.right
                };
                if p.line_buf.len().saturating_add(bytes.len()) > allowed {
                    return Err(Error::LineTooLong {
                        port: p.port,
                        line: p.line_num + 1,
                        limit: self.limits.max_line_bytes,
                    });
                }
                p.line_buf.extend_from_slice(bytes);
                break;
            }
        }
        Ok(())
    }

    fn process_line(
        &mut self,
        is_left: bool,
        port: &'static str,
        line_num: u64,
        raw: &[u8],
    ) -> Result<(), Error> {
        if raw.contains(&0u8) {
            return Err(Error::InvalidUtf8 {
                port,
                line: line_num,
                message: "NUL byte encountered in pileup input".to_string(),
            });
        }
        let line = std::str::from_utf8(raw).map_err(|_| Error::InvalidUtf8 {
            port,
            line: line_num,
            message: "invalid UTF-8 sequence in pileup input".to_string(),
        })?;
        if line.is_empty() {
            return Err(Error::EmptyLine {
                port,
                line: line_num,
            });
        }

        let record_idx = {
            let p = if is_left {
                &mut self.left
            } else {
                &mut self.right
            };
            if p.record_count >= self.limits.max_records {
                return Err(Error::TooManyRecords {
                    port,
                    limit: self.limits.max_records,
                });
            }
            let idx = p.record_count;
            p.record_count += 1;
            idx
        };

        let mut cols = line.split('\t');
        let chrom = cols.next().unwrap_or("");
        let start_s = cols.next().ok_or_else(|| Error::MalformedRow {
            port,
            line: line_num,
            record: record_idx,
            message: "expected 8 tab-separated columns (bam-mod-pileup BED3+ format)".to_string(),
        })?;
        let end_s = cols.next().ok_or_else(|| Error::MalformedRow {
            port,
            line: line_num,
            record: record_idx,
            message: "expected 8 tab-separated columns (bam-mod-pileup BED3+ format)".to_string(),
        })?;
        let frac_s = cols.next().ok_or_else(|| Error::MalformedRow {
            port,
            line: line_num,
            record: record_idx,
            message: "expected 8 tab-separated columns (bam-mod-pileup BED3+ format)".to_string(),
        })?;
        let cov_s = cols.next().ok_or_else(|| Error::MalformedRow {
            port,
            line: line_num,
            record: record_idx,
            message: "expected 8 tab-separated columns (bam-mod-pileup BED3+ format)".to_string(),
        })?;
        let mod_s = cols.next().ok_or_else(|| Error::MalformedRow {
            port,
            line: line_num,
            record: record_idx,
            message: "expected 8 tab-separated columns (bam-mod-pileup BED3+ format)".to_string(),
        })?;
        let unmod_s = cols.next().ok_or_else(|| Error::MalformedRow {
            port,
            line: line_num,
            record: record_idx,
            message: "expected 8 tab-separated columns (bam-mod-pileup BED3+ format)".to_string(),
        })?;
        let strand_s = cols.next().ok_or_else(|| Error::MalformedRow {
            port,
            line: line_num,
            record: record_idx,
            message: "expected 8 tab-separated columns (bam-mod-pileup BED3+ format)".to_string(),
        })?;
        if cols.next().is_some() {
            return Err(Error::MalformedRow {
                port,
                line: line_num,
                record: record_idx,
                message: "expected exactly 8 tab-separated columns, found extra column(s)"
                    .to_string(),
            });
        }

        if !is_printable_non_ws_ascii(chrom) {
            return Err(Error::InvalidChrom {
                port,
                line: line_num,
                record: record_idx,
            });
        }

        let start = parse_strict_u64(start_s).ok_or_else(|| Error::InvalidCoord {
            port,
            line: line_num,
            record: record_idx,
            message: "invalid unsigned integer `start` in column 2".to_string(),
        })?;
        let end = parse_strict_u64(end_s).ok_or_else(|| Error::InvalidCoord {
            port,
            line: line_num,
            record: record_idx,
            message: "invalid unsigned integer `end` in column 3".to_string(),
        })?;
        let expected_end = start.checked_add(1).ok_or_else(|| Error::Overflow {
            message: "genomic site `start + 1` overflowed u64".to_string(),
        })?;
        if end != expected_end {
            return Err(Error::InvalidCoord {
                port,
                line: line_num,
                record: record_idx,
                message: "expected 1 bp base-modification site with `end == start + 1`".to_string(),
            });
        }

        if !validate_mod_fraction(frac_s) {
            return Err(Error::InvalidFraction {
                port,
                line: line_num,
                record: record_idx,
            });
        }

        let valid_cov = parse_strict_u64(cov_s).ok_or_else(|| Error::InvalidCount {
            port,
            line: line_num,
            record: record_idx,
            message: "invalid unsigned integer `validCov` in column 5".to_string(),
        })?;
        if valid_cov == 0 {
            return Err(Error::InvalidCount {
                port,
                line: line_num,
                record: record_idx,
                message: "`validCov` in column 5 must be >= 1".to_string(),
            });
        }
        let mod_count = parse_strict_u64(mod_s).ok_or_else(|| Error::InvalidCount {
            port,
            line: line_num,
            record: record_idx,
            message: "invalid unsigned integer `modCount` in column 6".to_string(),
        })?;
        let unmod_count = parse_strict_u64(unmod_s).ok_or_else(|| Error::InvalidCount {
            port,
            line: line_num,
            record: record_idx,
            message: "invalid unsigned integer `unmodCount` in column 7".to_string(),
        })?;
        let sum_cov = mod_count
            .checked_add(unmod_count)
            .ok_or(Error::InconsistentCounts {
                port,
                line: line_num,
                record: record_idx,
            })?;
        if sum_cov != valid_cov {
            return Err(Error::InconsistentCounts {
                port,
                line: line_num,
                record: record_idx,
            });
        }

        let strand = match strand_s {
            "+" => Strand::Plus,
            "-" => Strand::Minus,
            _ => {
                return Err(Error::InvalidStrand {
                    port,
                    line: line_num,
                    record: record_idx,
                });
            }
        };

        let key = SiteKey {
            chrom: chrom.to_string(),
            start,
            strand,
        };

        {
            let p = if is_left {
                &mut self.left
            } else {
                &mut self.right
            };
            if !p.chroms.contains(&key.chrom) {
                p.chroms.insert(key.chrom.clone());
            }
            if self.config.duplicate_site_policy == DuplicateSitePolicy::Reject
                && !p.seen_sites.insert(key.clone())
            {
                return Err(Error::DuplicateSite {
                    port,
                    line: line_num,
                    record: record_idx,
                });
            }
        }

        if !self.chrom_rank.contains_key(&key.chrom) {
            let rank = self.chrom_order.len();
            self.chrom_order.push(key.chrom.clone());
            self.chrom_rank.insert(key.chrom.clone(), rank);
        }

        if let Some(counts) = self.sites.get_mut(&key) {
            counts.add(mod_count, unmod_count)?;
        } else {
            if self.sites.len() >= self.limits.max_sites {
                return Err(Error::TooManySites {
                    limit: self.limits.max_sites,
                });
            }
            let mut counts = SiteCounts::default();
            counts.add(mod_count, unmod_count)?;
            self.sites.insert(key, counts);
        }

        Ok(())
    }
}

fn emit_site_line<W: Write>(
    key: &SiteKey,
    counts: SiteCounts,
    min_valid_cov: u64,
    line_buf: &mut String,
    out: &mut W,
) -> Result<(), Error> {
    let valid_cov = counts.mod_count + counts.unmod_count;
    if valid_cov < min_valid_cov {
        return Ok(());
    }
    let end = key.start.checked_add(1).ok_or_else(|| Error::Overflow {
        message: "genomic site `start + 1` overflowed u64".to_string(),
    })?;
    let frac = format_fraction_6(counts.mod_count, valid_cov);
    line_buf.clear();
    let _ = writeln!(
        line_buf,
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        key.chrom,
        key.start,
        end,
        frac,
        valid_cov,
        counts.mod_count,
        counts.unmod_count,
        key.strand.as_char()
    );
    out.write_all(line_buf.as_bytes())?;
    Ok(())
}

/// Merge two `bam-mod-pileup` streams (`left` and `right`) into canonical 8-column BED3+ TSV.
pub fn merge_pileups<R1: Read, R2: Read, W: Write>(
    mut left: R1,
    mut right: R2,
    out: W,
    config: &Config,
    limits: &Limits,
) -> Result<(), Error> {
    config.validate()?;
    let mut stream = ModPileupMergeStream::new(*config, *limits);
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    loop {
        let n = left.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push_left(&buf[..n])?;
    }
    stream.end_left()?;
    loop {
        let n = right.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.push_right(&buf[..n])?;
    }
    stream.end_right()?;
    stream.finish_into(out)
}

/// Convenience slice-based merge entrypoint.
pub fn merge_pileups_bytes(
    left: &[u8],
    right: &[u8],
    config: &Config,
    limits: &Limits,
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    merge_pileups(left, right, &mut out, config, limits)?;
    Ok(out)
}

// ============================================================================
// Unit Tests (Monoid Laws, Rounding, Guardrails, Chunk Invariance)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_A: &[u8] = b"\
chr1\t100\t101\t1.000000\t2\t2\t0\t+\n\
chr1\t200\t201\t0.000000\t1\t0\t1\t+\n\
chr2\t50\t51\t0.500000\t2\t1\t1\t-\n";

    const SAMPLE_B: &[u8] = b"\
chr1\t100\t101\t0.000000\t1\t0\t1\t+\n\
chr1\t100\t101\t1.000000\t1\t1\t0\t-\n\
chr1\t300\t301\t1.000000\t3\t3\t0\t+\n";

    const SAMPLE_C: &[u8] = b"\
chr1\t200\t201\t1.000000\t2\t2\t0\t+\n\
chr2\t50\t51\t1.000000\t1\t1\t0\t-\n";

    #[test]
    fn monoid_identity_commutativity_and_associativity() {
        let cfg = Config::default();
        let lim = Limits::default();

        // Identity: merge(empty, A) == A and merge(A, empty) == A
        assert_eq!(
            merge_pileups_bytes(b"", SAMPLE_A, &cfg, &lim).unwrap(),
            SAMPLE_A
        );
        assert_eq!(
            merge_pileups_bytes(SAMPLE_A, b"", &cfg, &lim).unwrap(),
            SAMPLE_A
        );
        assert_eq!(merge_pileups_bytes(b"", b"", &cfg, &lim).unwrap(), b"");

        // Commutativity: merge(A, B) == merge(B, A)
        let ab = merge_pileups_bytes(SAMPLE_A, SAMPLE_B, &cfg, &lim).unwrap();
        let ba = merge_pileups_bytes(SAMPLE_B, SAMPLE_A, &cfg, &lim).unwrap();
        assert_eq!(ab, ba);
        assert_eq!(
            std::str::from_utf8(&ab).unwrap(),
            "chr1\t100\t101\t0.666667\t3\t2\t1\t+\n\
             chr1\t100\t101\t1.000000\t1\t1\t0\t-\n\
             chr1\t200\t201\t0.000000\t1\t0\t1\t+\n\
             chr1\t300\t301\t1.000000\t3\t3\t0\t+\n\
             chr2\t50\t51\t0.500000\t2\t1\t1\t-\n"
        );

        // Associativity: merge(merge(A, B), C) == merge(A, merge(B, C))
        let ab_c = merge_pileups_bytes(&ab, SAMPLE_C, &cfg, &lim).unwrap();
        let bc = merge_pileups_bytes(SAMPLE_B, SAMPLE_C, &cfg, &lim).unwrap();
        let a_bc = merge_pileups_bytes(SAMPLE_A, &bc, &cfg, &lim).unwrap();
        assert_eq!(ab_c, a_bc);
    }

    #[test]
    fn exact_round_half_to_even_matches_bam_mod_pileup() {
        assert_eq!(format_fraction_6(0, 1), "0.000000");
        assert_eq!(format_fraction_6(1, 1), "1.000000");
        assert_eq!(format_fraction_6(1, 2), "0.500000");
        assert_eq!(format_fraction_6(1, 3), "0.333333");
        assert_eq!(format_fraction_6(2, 3), "0.666667");
        // Halfway ties: 0.0000005 -> even 0.000000; 0.0000015 -> even 0.000002
        assert_eq!(format_fraction_6(1, 2_000_000), "0.000000");
        assert_eq!(format_fraction_6(3, 2_000_000), "0.000002");
    }

    #[test]
    fn min_valid_cov_and_first_seen_order() {
        let cfg = parse_config(br#"{"minValidCov":3,"chromOrder":"first_seen"}"#).unwrap();
        let lim = Limits::default();
        let out = merge_pileups_bytes(SAMPLE_A, SAMPLE_B, &cfg, &lim).unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            "chr1\t100\t101\t0.666667\t3\t2\t1\t+\n\
             chr1\t300\t301\t1.000000\t3\t3\t0\t+\n"
        );
    }

    #[test]
    fn chunk_boundary_invariance_and_crlf() {
        let cfg = Config::default();
        let lim = Limits::default();
        let expected = merge_pileups_bytes(SAMPLE_A, SAMPLE_B, &cfg, &lim).unwrap();

        let crlf_a: Vec<u8> = SAMPLE_A
            .iter()
            .flat_map(|&b| {
                if b == b'\n' {
                    vec![b'\r', b'\n']
                } else {
                    vec![b]
                }
            })
            .collect();
        let no_nl_b = &SAMPLE_B[..SAMPLE_B.len() - 1];

        for chunk_size in [1usize, 3, 7, 19, 67] {
            let mut s = ModPileupMergeStream::new(cfg, lim);
            for chunk in crlf_a.chunks(chunk_size) {
                s.push_left(chunk).unwrap();
            }
            s.end_left().unwrap();
            for chunk in no_nl_b.chunks(chunk_size) {
                s.push_right(chunk).unwrap();
            }
            s.end_right().unwrap();
            assert_eq!(s.finish().unwrap(), expected);
        }
    }

    #[test]
    fn fail_closed_validation_and_guardrails() {
        let cfg = Config::default();
        let lim = Limits::default();

        // Chrom naming mismatch (chr1 vs 1)
        let ensembl = b"1\t100\t101\t0.500000\t2\t1\t1\t+\n";
        let err = merge_pileups_bytes(SAMPLE_A, ensembl, &cfg, &lim).unwrap_err();
        assert_eq!(err.kind_name(), "chrom_naming_mismatch");
        assert_eq!(err.exit_code(), 2);

        // Ignored when chromMismatchPolicy = "ignore"
        let ignore_cfg = parse_config(br#"{"chromMismatchPolicy":"ignore"}"#).unwrap();
        assert!(merge_pileups_bytes(SAMPLE_A, ensembl, &ignore_cfg, &lim).is_ok());

        // Inconsistent validCov != modCount + unmodCount
        let bad_cov = b"chr1\t100\t101\t0.500000\t5\t1\t1\t+\n";
        assert_eq!(
            merge_pileups_bytes(bad_cov, b"", &cfg, &lim)
                .unwrap_err()
                .kind_name(),
            "inconsistent_counts"
        );

        // Duplicate site within a single stream rejected by default, summed when configured
        let dup = b"chr1\t100\t101\t1.000000\t1\t1\t0\t+\nchr1\t100\t101\t0.000000\t1\t0\t1\t+\n";
        assert_eq!(
            merge_pileups_bytes(dup, b"", &cfg, &lim)
                .unwrap_err()
                .kind_name(),
            "duplicate_site"
        );
        let sum_cfg = parse_config(br#"{"duplicateSitePolicy":"sum"}"#).unwrap();
        let summed = merge_pileups_bytes(dup, b"", &sum_cfg, &lim).unwrap();
        assert_eq!(
            std::str::from_utf8(&summed).unwrap(),
            "chr1\t100\t101\t0.500000\t2\t1\t1\t+\n"
        );

        // Compressed gzip input rejected
        assert_eq!(
            merge_pileups_bytes(&[0x1f, 0x8b, 0x08, 0x00], b"", &cfg, &lim)
                .unwrap_err()
                .kind_name(),
            "compressed_input"
        );

        // Invalid config rejected
        assert_eq!(
            parse_config(br#"{"minValidCov":0}"#)
                .unwrap_err()
                .exit_code(),
            3
        );
        assert_eq!(
            parse_config(br#"{"unknown":true}"#)
                .unwrap_err()
                .exit_code(),
            3
        );

        // u64 overflow fails closed with exit 4
        let max_row = format!(
            "chr1\t100\t101\t1.000000\t{}\t{}\t0\t+\n",
            u64::MAX,
            u64::MAX
        );
        let one_row = b"chr1\t100\t101\t1.000000\t1\t1\t0\t+\n";
        let ov = merge_pileups_bytes(max_row.as_bytes(), one_row, &cfg, &lim).unwrap_err();
        assert_eq!(ov.kind_name(), "overflow");
        assert_eq!(ov.exit_code(), 4);
    }
}
