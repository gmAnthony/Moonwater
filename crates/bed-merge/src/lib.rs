//! Moonwater Microtool: `moonwater.bed-merge`
//! Version: `1.0.0`
//! Contract: `specs/tools/bed-merge-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` (internal, 0 external dependencies)
//! Data-flow: `full-reference-or-sort`; inputs `intervals` (materialize-all); emission `on-port-eof` (pipelineBreaker: `true`,
//! volume: `filtering`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bed_merge::{merge_intervals, Config, Limits};
//!
//! let bed: &[u8] = b"chr2\t50\t80\nchr1\t20\t25\nchr1\t10\t20\n";
//! let mut out = Vec::new();
//! let report = merge_intervals(bed, &mut out, &Config::new(0), &Limits::default())?;
//! assert_eq!(out, b"chr1\t10\t25\nchr2\t50\t80\n");
//! assert_eq!(report.records_read, 3);
//! assert_eq!(report.merged_records, 2);
//! assert_eq!(report.merged_bases, 45);
//! # Ok::<(), moonwater_bed_merge::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;
use std::io::{BufRead, Write};

use moonwater_bedio::{
    write_bed3, BedReader, BedRecord, Error as BedIoError, Limits as BedIoLimits,
};

/// Maximum permitted merge distance (`1_000_000_000` bp).
pub const MAX_DISTANCE: u64 = 1_000_000_000;

/// Scientific configuration for `moonwater.bed-merge`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    /// Maximum base-pair gap between consecutive intervals on the same
    /// chromosome to merge (`next.start <= current.end + distance`).
    /// `0` merges overlapping and book-ended intervals.
    pub distance: u64,
}

impl Config {
    pub const fn new(distance: u64) -> Self {
        Self { distance }
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.distance > MAX_DISTANCE {
            return Err(Error::InvalidConfig(format!(
                "distance {} exceeds maximum permitted value {}",
                self.distance, MAX_DISTANCE
            )));
        }
        Ok(())
    }
}

/// Execution limits (Constitution Articles 4 & 6). Bound memory without changing
/// scientific results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single BED input line.
    pub max_line_bytes: usize,
    /// Maximum number of BED intervals retained for sorting and merging.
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

/// Exact execution summary returned alongside the merged BED3 byte stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeReport {
    pub records_read: u64,
    pub merged_records: u64,
    pub chrom_count: u64,
    pub merged_bases: u64,
}

/// Structured error returned by `moonwater.bed-merge`.
#[derive(Debug)]
pub enum Error {
    /// Malformed BED3+ input, compressed input, limit exceeded in `bedio`, or I/O error.
    BedIo(BedIoError),
    /// Invalid scientific configuration JSON or parameter range.
    InvalidConfig(String),
    /// Cumulative merged base count overflowed `u64`.
    Overflow,
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::BedIo(err) => err.is_limit(),
            Error::InvalidConfig(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BedIo(err) => write!(f, "{err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "cumulative merged base count overflowed u64"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::BedIo(err) => Some(err),
            Error::InvalidConfig(_) | Error::Overflow => None,
        }
    }
}

impl From<BedIoError> for Error {
    fn from(err: BedIoError) -> Self {
        Error::BedIo(err)
    }
}

/// Sort and merge plain-text BED3+ intervals from `reader` into canonical BED3 on `writer`.
///
/// Time: `O(B + N log N)` where `B` = input bytes and `N` = interval count.
/// Space: `O(N)` intervals interned per chromosome, bounded by `limits`.
pub fn merge_intervals<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<MergeReport, Error> {
    config.validate()?;

    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut bed_reader = BedReader::with_limits(reader, bed_limits);
    let mut record = BedRecord::default();

    let mut chrom_to_id: HashMap<String, usize> = HashMap::new();
    let mut chroms: Vec<String> = Vec::new();
    let mut per_chrom: Vec<Vec<(u64, u64)>> = Vec::new();

    while bed_reader.read_record(&mut record)? {
        let chrom_id = if let Some(&id) = chrom_to_id.get(record.chrom.as_str()) {
            id
        } else {
            let id = chroms.len();
            let owned = record.chrom.clone();
            chrom_to_id.insert(owned.clone(), id);
            chroms.push(owned);
            per_chrom.push(Vec::new());
            id
        };
        per_chrom[chrom_id].push((record.start, record.end));
    }

    let records_read = bed_reader.records_read();
    if records_read == 0 {
        writer
            .flush()
            .map_err(|e| Error::BedIo(io_err_from_write(e)))?;
        return Ok(MergeReport {
            records_read: 0,
            merged_records: 0,
            chrom_count: 0,
            merged_bases: 0,
        });
    }

    // Sort chromosomes by exact ASCII lexicographical order.
    let mut chrom_order: Vec<usize> = (0..chroms.len()).collect();
    chrom_order.sort_unstable_by(|&a, &b| chroms[a].as_bytes().cmp(chroms[b].as_bytes()));

    let mut merged_records: u64 = 0;
    let mut merged_bases: u64 = 0;

    for chrom_id in chrom_order {
        let chrom = &chroms[chrom_id];
        let intervals = &mut per_chrom[chrom_id];
        intervals.sort_unstable();

        let (mut cur_start, mut cur_end) = intervals[0];
        for &(start, end) in &intervals[1..] {
            if start <= cur_end.saturating_add(config.distance) {
                if end > cur_end {
                    cur_end = end;
                }
            } else {
                write_bed3(&mut writer, chrom, cur_start, cur_end)?;
                merged_records += 1;
                merged_bases = merged_bases
                    .checked_add(cur_end - cur_start)
                    .ok_or(Error::Overflow)?;
                cur_start = start;
                cur_end = end;
            }
        }
        write_bed3(&mut writer, chrom, cur_start, cur_end)?;
        merged_records += 1;
        merged_bases = merged_bases
            .checked_add(cur_end - cur_start)
            .ok_or(Error::Overflow)?;
    }

    writer
        .flush()
        .map_err(|e| Error::BedIo(io_err_from_write(e)))?;

    Ok(MergeReport {
        records_read,
        merged_records,
        chrom_count: chroms.len() as u64,
        merged_bases,
    })
}

fn io_err_from_write(err: std::io::Error) -> BedIoError {
    // Route flush I/O errors through `bedio::write_bed3`-compatible error conversion
    // using a failing writer wrapper so `BedIoError` preserves the `io::Error`.
    struct FailingWriter(Option<std::io::Error>);
    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(self
                .0
                .take()
                .unwrap_or_else(|| std::io::Error::other("write failed")))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut fw = FailingWriter(Some(err));
    write_bed3(&mut fw, "x", 0, 1).expect_err("failing writer always errors")
}

/// Parse scientific configuration JSON for `moonwater.bed-merge` v0.1.0.
///
/// Requires an exact JSON object containing `"distance"` (integer `0..=1_000_000_000`).
/// Rejects missing fields, unknown keys, duplicate keys, non-integer numbers,
/// non-object JSON, invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut distance: Option<u64> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "distance" => {
                    if distance.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `distance`".to_string()));
                    }
                    distance = Some(p.parse_u64()?);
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

    let distance = distance
        .ok_or_else(|| Error::InvalidConfig("missing required key `distance`".to_string()))?;
    let config = Config::new(distance);
    config.validate()?;
    Ok(config)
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
                    // Valid UTF-8 input slice: decode full scalar when multi-byte.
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

    fn parse_u64(&mut self) -> Result<u64, Error> {
        let start = self.pos;
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(Error::InvalidConfig(
                        "leading zeros are not allowed in JSON integers".to_string(),
                    ));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(Error::InvalidConfig(format!(
                    "expected non-negative integer at byte {start}"
                )));
            }
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(
                "expected exact integer, not floating-point number".to_string(),
            ));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .expect("ASCII digits are valid UTF-8");
        s.parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("integer `{s}` overflowed u64")))
    }
}
