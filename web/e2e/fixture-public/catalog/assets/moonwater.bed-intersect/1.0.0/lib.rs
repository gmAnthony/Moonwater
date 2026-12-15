//! Moonwater Microtool: `moonwater.bed-intersect`
//! Version: `1.0.0`
//! Contract: `specs/tools/bed-intersect-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` (internal, 0 external dependencies)
//! Data-flow: `full-reference-or-sort`; inputs `b` (materialize-index), `a` (materialize-all); emission `on-port-eof` (pipelineBreaker: `true`,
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
//! use moonwater_bed_intersect::{intersect_intervals, Config, Limits, Mode};
//!
//! let a: &[u8] = b"chr2\t50\t80\nchr1\t10\t20\nchr1\t30\t40\n";
//! let b: &[u8] = b"chr1\t15\t30\nchr2\t60\t70\nchr2\t70\t90\n";
//! let mut out = Vec::new();
//! let report = intersect_intervals(a, b, &mut out, &Config::new(Mode::Intersect), &Limits::default())?;
//! assert_eq!(out, b"chr1\t15\t20\nchr2\t60\t80\n");
//! assert_eq!(report.records_a, 3);
//! assert_eq!(report.records_b, 3);
//! assert_eq!(report.emitted_records, 2);
//! assert_eq!(report.emitted_bases, 25);
//! # Ok::<(), moonwater_bed_intersect::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;
use std::io::{BufRead, Write};

use moonwater_bedio::{
    write_bed3, BedReader, BedRecord, Error as BedIoError, Limits as BedIoLimits,
};

/// Exact set/filtering mode for `moonwater.bed-intersect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Canonical disjoint intersection `union(A) ∩ union(B)`.
    #[default]
    Intersect,
    /// Sorted raw `A` intervals overlapping at least one interval in `B` (emitted once per `A` record).
    KeepA,
    /// Sorted raw `A` intervals overlapping no interval in `B`.
    ExcludeA,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Mode::Intersect => "intersect",
            Mode::KeepA => "keep-a",
            Mode::ExcludeA => "exclude-a",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "intersect" => Ok(Mode::Intersect),
            "keep-a" => Ok(Mode::KeepA),
            "exclude-a" => Ok(Mode::ExcludeA),
            other => Err(Error::InvalidConfig(format!(
                "invalid mode `{other}` (expected `intersect`, `keep-a`, or `exclude-a`)"
            ))),
        }
    }
}

/// Scientific configuration for `moonwater.bed-intersect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    pub mode: Mode,
}

impl Config {
    pub const fn new(mode: Mode) -> Self {
        Self { mode }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Enforced independently per
/// input stream (`a` and `b`) to bound memory without altering scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single BED input line.
    pub max_line_bytes: usize,
    /// Maximum number of BED intervals permitted per input stream (`a` or `b`).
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

/// Exact execution summary returned alongside the canonical BED3 byte stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntersectReport {
    pub records_a: u64,
    pub records_b: u64,
    pub emitted_records: u64,
    pub emitted_bases: u64,
    pub chrom_count: u64,
}

/// Structured error returned by `moonwater.bed-intersect`.
#[derive(Debug)]
pub enum Error {
    /// Malformed BED3+ input, compressed input, limit exceeded in `bedio`, or I/O error on a port.
    BedIo {
        port: &'static str,
        source: BedIoError,
    },
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// Cumulative emitted base count overflowed `u64`.
    Overflow,
    /// Output writer I/O error.
    Io(std::io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::BedIo { source, .. } => source.is_limit(),
            Error::InvalidConfig(_) | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BedIo { port, source } => write!(f, "port `{port}`: {source}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "cumulative emitted base count overflowed u64"),
            Error::Io(err) => write!(f, "output I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::BedIo { source, .. } => Some(source),
            Error::Io(err) => Some(err),
            Error::InvalidConfig(_) | Error::Overflow => None,
        }
    }
}

/// Merge sorted half-open `[start, end)` intervals in-place into strictly disjoint
/// canonical intervals (`next.start <= cur.end` merges overlapping and book-ended intervals).
fn merge_sorted_in_place(intervals: &mut Vec<(u64, u64)>) {
    if intervals.len() <= 1 {
        return;
    }
    let mut write_idx: usize = 0;
    for read_idx in 1..intervals.len() {
        let (start, end) = intervals[read_idx];
        let cur_end = &mut intervals[write_idx].1;
        if start <= *cur_end {
            if end > *cur_end {
                *cur_end = end;
            }
        } else {
            write_idx += 1;
            intervals[write_idx] = (start, end);
        }
    }
    intervals.truncate(write_idx + 1);
}

/// Intersect or overlap-filter unsorted plain-text BED3+ intervals from `reader_a`
/// against `reader_b`, writing canonical sorted BED3 to `writer`.
///
/// Both streams are always completely parsed and validated against `limits` even
/// when one stream is empty.
///
/// Time: `O(B_a + B_b + N_a log N_a + N_b log N_b)`.
/// Space: `O(N_a + N_b)` intervals interned per chromosome, bounded by `limits`.
pub fn intersect_intervals<RA: BufRead, RB: BufRead, W: Write>(
    reader_a: RA,
    reader_b: RB,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<IntersectReport, Error> {
    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);

    // 1. Parse and validate all records from port `a`.
    let mut bed_a = BedReader::with_limits(reader_a, bed_limits);
    let mut record = BedRecord::default();
    let mut a_chrom_to_id: HashMap<String, usize> = HashMap::new();
    let mut a_chroms: Vec<String> = Vec::new();
    let mut a_per_chrom: Vec<Vec<(u64, u64)>> = Vec::new();

    while bed_a
        .read_record(&mut record)
        .map_err(|source| Error::BedIo { port: "a", source })?
    {
        let chrom_id = if let Some(&id) = a_chrom_to_id.get(record.chrom.as_str()) {
            id
        } else {
            let id = a_chroms.len();
            let owned = record.chrom.clone();
            a_chrom_to_id.insert(owned.clone(), id);
            a_chroms.push(owned);
            a_per_chrom.push(Vec::new());
            id
        };
        a_per_chrom[chrom_id].push((record.start, record.end));
    }
    let records_a = bed_a.records_read();

    // 2. Parse and validate all records from port `b` (even when `a` is empty).
    let mut bed_b = BedReader::with_limits(reader_b, bed_limits);
    let mut b_by_chrom: HashMap<String, Vec<(u64, u64)>> = HashMap::new();

    while bed_b
        .read_record(&mut record)
        .map_err(|source| Error::BedIo { port: "b", source })?
    {
        if let Some(vec) = b_by_chrom.get_mut(record.chrom.as_str()) {
            vec.push((record.start, record.end));
        } else {
            b_by_chrom.insert(record.chrom.clone(), vec![(record.start, record.end)]);
        }
    }
    let records_b = bed_b.records_read();

    if records_a == 0 {
        writer.flush().map_err(Error::Io)?;
        return Ok(IntersectReport {
            records_a: 0,
            records_b,
            emitted_records: 0,
            emitted_bases: 0,
            chrom_count: 0,
        });
    }

    // 3. Sort `a`'s chromosomes by exact ascending ASCII lexicographical order.
    let mut chrom_order: Vec<usize> = (0..a_chroms.len()).collect();
    chrom_order.sort_unstable_by(|&i, &j| a_chroms[i].as_bytes().cmp(a_chroms[j].as_bytes()));

    let mut emitted_records: u64 = 0;
    let mut emitted_bases: u64 = 0;
    let mut chrom_count: u64 = 0;

    for chrom_id in chrom_order {
        let chrom = &a_chroms[chrom_id];
        let a_ivs = &mut a_per_chrom[chrom_id];
        let b_ivs_opt = b_by_chrom.get_mut(chrom.as_str());

        let b_union: &[(u64, u64)] = match b_ivs_opt {
            Some(b_ivs) if !b_ivs.is_empty() => {
                b_ivs.sort_unstable();
                merge_sorted_in_place(b_ivs);
                b_ivs.as_slice()
            }
            _ => &[],
        };

        let mut chrom_emitted = false;

        match config.mode {
            Mode::Intersect => {
                if b_union.is_empty() {
                    continue;
                }
                a_ivs.sort_unstable();
                merge_sorted_in_place(a_ivs);

                let mut ia: usize = 0;
                let mut ib: usize = 0;
                while ia < a_ivs.len() && ib < b_union.len() {
                    let (a_start, a_end) = a_ivs[ia];
                    let (b_start, b_end) = b_union[ib];
                    let lo = a_start.max(b_start);
                    let hi = a_end.min(b_end);
                    if lo < hi {
                        write_bed3(&mut writer, chrom, lo, hi).map_err(|source| Error::BedIo {
                            port: "intersected",
                            source,
                        })?;
                        emitted_records += 1;
                        emitted_bases =
                            emitted_bases.checked_add(hi - lo).ok_or(Error::Overflow)?;
                        chrom_emitted = true;
                    }
                    if a_end <= b_end {
                        ia += 1;
                    } else {
                        ib += 1;
                    }
                }
            }
            Mode::KeepA => {
                if b_union.is_empty() {
                    continue;
                }
                a_ivs.sort_unstable();

                let mut ib: usize = 0;
                for &(a_start, a_end) in a_ivs.iter() {
                    while ib < b_union.len() && b_union[ib].1 <= a_start {
                        ib += 1;
                    }
                    if ib < b_union.len() && b_union[ib].0 < a_end {
                        write_bed3(&mut writer, chrom, a_start, a_end).map_err(|source| {
                            Error::BedIo {
                                port: "intersected",
                                source,
                            }
                        })?;
                        emitted_records += 1;
                        emitted_bases = emitted_bases
                            .checked_add(a_end - a_start)
                            .ok_or(Error::Overflow)?;
                        chrom_emitted = true;
                    }
                }
            }
            Mode::ExcludeA => {
                a_ivs.sort_unstable();

                let mut ib: usize = 0;
                for &(a_start, a_end) in a_ivs.iter() {
                    while ib < b_union.len() && b_union[ib].1 <= a_start {
                        ib += 1;
                    }
                    let overlaps = ib < b_union.len() && b_union[ib].0 < a_end;
                    if !overlaps {
                        write_bed3(&mut writer, chrom, a_start, a_end).map_err(|source| {
                            Error::BedIo {
                                port: "intersected",
                                source,
                            }
                        })?;
                        emitted_records += 1;
                        emitted_bases = emitted_bases
                            .checked_add(a_end - a_start)
                            .ok_or(Error::Overflow)?;
                        chrom_emitted = true;
                    }
                }
            }
        }

        if chrom_emitted {
            chrom_count += 1;
        }
    }

    writer.flush().map_err(Error::Io)?;

    Ok(IntersectReport {
        records_a,
        records_b,
        emitted_records,
        emitted_bases,
        chrom_count,
    })
}

/// Parse scientific configuration JSON for `moonwater.bed-intersect` v0.1.0.
///
/// Requires an exact JSON object containing `"mode"` (`"intersect"`, `"keep-a"`,
/// or `"exclude-a"`). Rejects missing keys, unknown keys, duplicate keys,
/// non-string values, non-object JSON, invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut mode: Option<Mode> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "mode" => {
                    if mode.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `mode`".to_string()));
                    }
                    let raw_mode = p.parse_string()?;
                    mode = Some(Mode::parse(&raw_mode)?);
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

    let mode =
        mode.ok_or_else(|| Error::InvalidConfig("missing required key `mode`".to_string()))?;
    Ok(Config::new(mode))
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
