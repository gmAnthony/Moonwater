//! Moonwater Microtool: `moonwater.bed-slop`
//! Version: `1.0.0`
//! Contract: `specs/tools/bed-slop-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `genome` (materialize-index), `intervals` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `preserving`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bed_slop::{slop_intervals, ChromMismatchPolicy, Config, Limits};
//!
//! let genome: &[u8] = b"chr1\t50\n";
//! let intervals: &[u8] = b"chr1\t10\t20\tfeat1\t100\t+\nchr1\t5\t15\tfeat2\t200\t-\n";
//! let mut out = Vec::new();
//! let config = Config::new(5, 10, true, ChromMismatchPolicy::Reject);
//! let report = slop_intervals(intervals, genome, &mut out, &config, &Limits::default())?;
//! assert_eq!(
//!     out,
//!     b"chr1\t5\t30\tfeat1\t100\t+\nchr1\t0\t20\tfeat2\t200\t-\n"
//! );
//! assert_eq!(report.intervals_read, 2);
//! assert_eq!(report.emitted_records, 2);
//! # Ok::<(), moonwater_bed_slop::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, BufRead, Write};

use moonwater_bedio::{
    normalize_chrom, write_bed_with_extra, BedReader, BedRecord, Error as BedIoError, Genome,
    GenomeError, Limits as BedIoLimits,
};

/// Explicit guardrail policy for silent chromosome-naming mismatches between
/// `intervals` and `genome` (e.g. `chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Fail closed with [`Error::ChromNamingMismatch`] when an unmatched contig
    /// occurs before any exact contig match and matches `genome` after canonical
    /// normalization.
    #[default]
    Reject,
    /// Bypass the naming-convention guardrail; unknown contigs still fail with
    /// [`Error::UnknownChrom`].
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

/// Scientific configuration for `moonwater.bed-slop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    /// Bases to extend upstream (towards 0, or 5' when `strand_aware` is `true`).
    pub left: u64,
    /// Bases to extend downstream (towards `chrom_size`, or 3' when `strand_aware` is `true`).
    pub right: u64,
    /// When `true`, require BED6+ with strand `+` or `-` and swap `(left, right)` on `-`.
    pub strand_aware: bool,
    /// Guardrail for silent chromosome-naming convention mismatches.
    pub chrom_mismatch_policy: ChromMismatchPolicy,
}

impl Config {
    pub const fn new(
        left: u64,
        right: u64,
        strand_aware: bool,
        chrom_mismatch_policy: ChromMismatchPolicy,
    ) -> Self {
        Self {
            left,
            right,
            strand_aware,
            chrom_mismatch_policy,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Enforced independently per
/// input stream (`intervals` and `genome`) to bound memory without altering
/// scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single input line.
    pub max_line_bytes: usize,
    /// Maximum number of entries permitted per input stream (`genome` or `intervals`).
    pub max_records: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = BedIoLimits::DEFAULT_MAX_LINE_BYTES;
    pub const DEFAULT_MAX_RECORDS: usize = BedIoLimits::DEFAULT_MAX_RECORDS;

    pub const fn new(max_line_bytes: usize, max_records: usize) -> Self {
        Self {
            max_line_bytes,
            max_records,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_LINE_BYTES, Self::DEFAULT_MAX_RECORDS)
    }
}

/// Exact execution summary returned alongside the slopped BED3+ stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SlopReport {
    pub genome_chroms: u64,
    pub intervals_read: u64,
    pub emitted_records: u64,
}

/// Structured error returned by `moonwater.bed-slop`.
#[derive(Debug)]
pub enum Error {
    /// Malformed BED3+ input, compressed input, limit exceeded in `bedio`, or I/O error on a port.
    BedIo {
        port: &'static str,
        source: BedIoError,
    },
    /// Malformed `.chrom.sizes` / `.fa.fai` input, compressed input, limit exceeded, or I/O error on `genome`.
    Genome(GenomeError),
    /// `intervals` and `genome` share 0 exact chromosomes so far while a contig
    /// matches after canonical normalization under [`ChromMismatchPolicy::Reject`].
    ChromNamingMismatch {
        intervals_chrom: String,
        genome_chrom: String,
    },
    /// An interval references a chromosome absent from `genome`.
    UnknownChrom {
        chrom: String,
        line: u64,
        record: u64,
    },
    /// An interval's `end` coordinate exceeds the chromosome length in `genome`.
    CoordinateOutOfBounds {
        chrom: String,
        end: u64,
        chrom_size: u64,
        line: u64,
        record: u64,
    },
    /// `strandAware` mode encountered a record with fewer than 6 columns or column 6 not `+`/`-`.
    InvalidStrand { line: u64, record: u64 },
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// Output writer I/O error.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::BedIo { source, .. } => source.is_limit(),
            Error::Genome(source) => source.is_limit(),
            Error::ChromNamingMismatch { .. }
            | Error::UnknownChrom { .. }
            | Error::CoordinateOutOfBounds { .. }
            | Error::InvalidStrand { .. }
            | Error::InvalidConfig(_)
            | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BedIo { port, source } => write!(f, "port `{port}`: {source}"),
            Error::Genome(source) => write!(f, "port `genome`: {source}"),
            Error::ChromNamingMismatch {
                intervals_chrom,
                genome_chrom,
            } => write!(
                f,
                "chromosome naming mismatch: intervals and genome share 0 exact chromosomes, \
                 but intervals `{intervals_chrom}` and genome `{genome_chrom}` match after canonical normalization \
                 (harmonize contig names or set chromMismatchPolicy to `ignore`)"
            ),
            Error::UnknownChrom {
                chrom,
                line,
                record,
            } => write!(
                f,
                "port `intervals`: chromosome `{chrom}` not found in genome (line {line}) (record {record})"
            ),
            Error::CoordinateOutOfBounds {
                chrom,
                end,
                chrom_size,
                line,
                record,
            } => write!(
                f,
                "port `intervals`: interval end {end} exceeds genome size {chrom_size} for `{chrom}` (line {line}) (record {record})"
            ),
            // PHI-safe diagnostic (ADR-0010): never echo unvalidated raw column 6 text.
            Error::InvalidStrand { line, record } => write!(
                f,
                "port `intervals`: strandAware mode requires at least 6 tab-separated BED columns with strand column 6 equal to `+` or `-` (line {line}) (record {record})"
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Io(err) => write!(f, "output I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::BedIo { source, .. } => Some(source),
            Error::Genome(source) => Some(source),
            Error::Io(err) => Some(err),
            Error::ChromNamingMismatch { .. }
            | Error::UnknownChrom { .. }
            | Error::CoordinateOutOfBounds { .. }
            | Error::InvalidStrand { .. }
            | Error::InvalidConfig(_) => None,
        }
    }
}

fn extract_strand(extra_fields: Option<&[u8]>) -> Option<&[u8]> {
    let mut fields = extra_fields?.split(|&b| b == b'\t');
    let _col4 = fields.next()?;
    let _col5 = fields.next()?;
    fields.next()
}

/// Stream-extend plain-text BED3+ intervals from `intervals_reader` by
/// `(config.left, config.right)` bases clamped strictly to `[0, L_c]` from
/// `genome_reader`, preserving input record order and verbatim BED4+ columns.
///
/// Time: `O(B_g + B_i)`.
/// Space: `O(G + L_max)` (`O(1)` interval records in memory).
pub fn slop_intervals<RI: BufRead, RG: BufRead, W: Write>(
    intervals_reader: RI,
    genome_reader: RG,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<SlopReport, Error> {
    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);

    // 1. Parse and validate the entire genome chromosome-size table.
    let genome = Genome::from_reader(genome_reader, bed_limits).map_err(Error::Genome)?;
    let check_mismatch = config.chrom_mismatch_policy == ChromMismatchPolicy::Reject;
    let genome_norm = if check_mismatch {
        Some(genome.canonical_index())
    } else {
        None
    };

    // 2. Stream intervals in O(G + L_max) memory.
    let mut bed = BedReader::with_limits(intervals_reader, bed_limits);
    let mut record = BedRecord::default();
    let mut matched_exact = false;
    let mut emitted_records: u64 = 0;

    while bed
        .read_record(&mut record)
        .map_err(|source| Error::BedIo {
            port: "intervals",
            source,
        })?
    {
        let line = bed.lines_read();
        let rec_idx = bed.records_read() - 1;

        let chrom_size = match genome.get(&record.chrom) {
            Some(size) => {
                matched_exact = true;
                size
            }
            None => {
                if !matched_exact {
                    if let Some(ref norm_map) = genome_norm {
                        let norm = normalize_chrom(&record.chrom);
                        if let Some(genome_chrom) = norm_map.get(&norm) {
                            return Err(Error::ChromNamingMismatch {
                                intervals_chrom: record.chrom.clone(),
                                genome_chrom: genome_chrom.clone(),
                            });
                        }
                    }
                }
                return Err(Error::UnknownChrom {
                    chrom: record.chrom.clone(),
                    line,
                    record: rec_idx,
                });
            }
        };

        if record.end > chrom_size {
            return Err(Error::CoordinateOutOfBounds {
                chrom: record.chrom.clone(),
                end: record.end,
                chrom_size,
                line,
                record: rec_idx,
            });
        }

        let extra_fields = bed.current_extra_fields();
        let (add_left, add_right) = if config.strand_aware {
            match extract_strand(extra_fields) {
                Some(b"+") => (config.left, config.right),
                Some(b"-") => (config.right, config.left),
                _ => {
                    return Err(Error::InvalidStrand {
                        line,
                        record: rec_idx,
                    });
                }
            }
        } else {
            (config.left, config.right)
        };

        let new_start = record.start.saturating_sub(add_left);
        let new_end = record.end.saturating_add(add_right).min(chrom_size);

        write_bed_with_extra(&mut writer, &record.chrom, new_start, new_end, extra_fields)
            .map_err(|source| Error::BedIo {
                port: "slopped",
                source,
            })?;
        emitted_records += 1;
    }

    writer.flush().map_err(Error::Io)?;

    Ok(SlopReport {
        genome_chroms: genome.len() as u64,
        intervals_read: bed.records_read(),
        emitted_records,
    })
}

/// Parse scientific configuration JSON for `moonwater.bed-slop` v0.1.0.
///
/// Accepts a JSON object with optional `"left"` (`u64`, default `0`), `"right"`
/// (`u64`, default `0`), `"strandAware"` (`bool`, default `false`), and
/// `"chromMismatchPolicy"` (`"reject"` | `"ignore"`, default `"reject"`).
/// Rejects unknown keys, duplicate keys, wrong JSON types, negative/non-integer
/// numbers, integer overflow, non-object JSON, invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut left: Option<u64> = None;
    let mut right: Option<u64> = None;
    let mut strand_aware: Option<bool> = None;
    let mut chrom_mismatch_policy: Option<ChromMismatchPolicy> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "left" => {
                    if left.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `left`".to_string()));
                    }
                    left = Some(p.parse_u64("left")?);
                }
                "right" => {
                    if right.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `right`".to_string()));
                    }
                    right = Some(p.parse_u64("right")?);
                }
                "strandAware" => {
                    if strand_aware.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `strandAware`".to_string(),
                        ));
                    }
                    strand_aware = Some(p.parse_bool("strandAware")?);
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
        left.unwrap_or(0),
        right.unwrap_or(0),
        strand_aware.unwrap_or(false),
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

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be a non-negative integer"
            )));
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(Error::InvalidConfig(format!(
                        "`{field}` has leading zero in JSON integer"
                    )));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(Error::InvalidConfig(format!(
                    "`{field}` must be a non-negative integer"
                )));
            }
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be an integer, not a floating-point number"
            )));
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig("invalid UTF-8".to_string()))?;
        slice
            .parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("`{field}` exceeds u64 range (`{slice}`)")))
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
                "`{field}` must be a boolean (`true` or `false`)"
            )))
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
