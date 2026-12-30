//! Moonwater Microtool: `moonwater.bed-subtract`
//! Version: `0.1.0`
//! Contract: `specs/tools/bed-subtract-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `b` (materialize-index), `a` (stream-probe);
//! emission `incremental-records` (pipelineBreaker: `false`, volume: `filtering`, compute: `light`).
//! Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bed_subtract::{subtract_intervals, Config, Limits};
//!
//! let a: &[u8] = b"chr1\t10\t50\texon1\nchr1\t60\t80\texon2\n";
//! let b: &[u8] = b"chr1\t20\t30\tmask1\nchr1\t40\t65\tmask2\n";
//! let mut out = Vec::new();
//! let report = subtract_intervals(b, a, &mut out, &Config::default(), &Limits::default())?;
//! assert_eq!(out, b"chr1\t10\t20\texon1\nchr1\t30\t40\texon1\nchr1\t65\t80\texon2\n");
//! assert_eq!(report.records_a, 2);
//! assert_eq!(report.records_b, 2);
//! assert_eq!(report.emitted_records, 3);
//! assert_eq!(report.emitted_bases, 35);
//! # Ok::<(), moonwater_bed_subtract::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{BufRead, Cursor, Write};

use moonwater_bedio::{
    normalize_chrom, write_bed3, write_bed_with_extra, BedReader, ErrorKind as BedIoErrorKind,
    Limits as BedIoLimits,
};

/// Subtraction mode for `moonwater.bed-subtract`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Remove overlapping portions of `b` from each `a` interval, emitting `0..=k` fragments.
    #[default]
    Trim,
    /// Remove the entire `a` interval if its union overlap with `b` meets `minOverlapFraction`.
    RemoveEntire,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Mode::Trim => "trim",
            Mode::RemoveEntire => "remove_entire",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "trim" => Ok(Mode::Trim),
            "remove_entire" => Ok(Mode::RemoveEntire),
            other => Err(Error::InvalidConfig(format!(
                "invalid mode `{other}` (expected `trim` or `remove_entire`)"
            ))),
        }
    }
}

/// Action when `a` and `b` are non-empty, share 0 exact contigs, and match after
/// `moonwater_bedio::normalize_chrom` (e.g. `chr1` vs `1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    #[default]
    Reject,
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

/// Exact base-10 rational fraction in `(0, 1]` evaluated via 128-bit integer cross-multiplication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinOverlapFraction {
    pub numerator: u128,
    pub denominator: u128,
}

impl MinOverlapFraction {
    /// Parse a strict base-10 decimal string in `(0, 1]` (up to 18 fractional digits).
    pub fn parse(raw: &str) -> Result<Self, Error> {
        if raw.is_empty() || raw.len() > 24 {
            return Err(Error::InvalidConfig(
                "minOverlapFraction must be a non-empty base-10 decimal in (0, 1]".to_string(),
            ));
        }
        let bytes = raw.as_bytes();
        if bytes.iter().any(|&b| !b.is_ascii_digit() && b != b'.') {
            return Err(Error::InvalidConfig(format!(
                "invalid minOverlapFraction `{raw}` (expected base-10 decimal in (0, 1])"
            )));
        }
        let mut parts = raw.split('.');
        let int_part = parts.next().unwrap_or("");
        let frac_part = parts.next();
        if parts.next().is_some() || int_part.is_empty() {
            return Err(Error::InvalidConfig(format!(
                "invalid minOverlapFraction `{raw}` (expected base-10 decimal in (0, 1])"
            )));
        }
        if let Some(frac) = frac_part {
            if frac.is_empty() || frac.len() > 18 {
                return Err(Error::InvalidConfig(format!(
                    "invalid minOverlapFraction `{raw}` (fractional part must have 1..=18 digits)"
                )));
            }
        }
        let int_val: u128 = int_part.parse().map_err(|_| {
            Error::InvalidConfig(format!(
                "invalid integer part in minOverlapFraction `{raw}`"
            ))
        })?;
        let (num, den) = if let Some(frac) = frac_part {
            let mut den: u128 = 1;
            for _ in 0..frac.len() {
                den = den
                    .checked_mul(10)
                    .ok_or_else(|| Error::InvalidConfig("minOverlapFraction overflow".into()))?;
            }
            let frac_val: u128 = frac.parse().map_err(|_| {
                Error::InvalidConfig(format!(
                    "invalid fractional part in minOverlapFraction `{raw}`"
                ))
            })?;
            let num = int_val
                .checked_mul(den)
                .and_then(|v| v.checked_add(frac_val))
                .ok_or_else(|| Error::InvalidConfig("minOverlapFraction overflow".into()))?;
            (num, den)
        } else {
            (int_val, 1u128)
        };
        if num == 0 || num > den {
            return Err(Error::InvalidConfig(format!(
                "minOverlapFraction `{raw}` must be strictly greater than 0 and <= 1"
            )));
        }
        Ok(Self {
            numerator: num,
            denominator: den,
        })
    }

    /// Exact integer check: `overlap_bases / interval_len >= numerator / denominator`.
    pub fn satisfies(self, overlap_bases: u64, interval_len: u64) -> bool {
        if overlap_bases == 0 || interval_len == 0 {
            return false;
        }
        let lhs = (overlap_bases as u128).saturating_mul(self.denominator);
        let rhs = (interval_len as u128).saturating_mul(self.numerator);
        lhs >= rhs
    }
}

/// Scientific configuration for `moonwater.bed-subtract`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub mode: Mode,
    pub min_overlap_fraction: Option<MinOverlapFraction>,
    pub chrom_mismatch_policy: ChromMismatchPolicy,
    pub preserve_extra_columns: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::Trim,
            min_overlap_fraction: None,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
            preserve_extra_columns: true,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Enforced independently per port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_line_bytes: usize,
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

/// Exact execution summary returned alongside the subtracted BED3+ stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubtractReport {
    pub records_a: u64,
    pub records_b: u64,
    pub emitted_records: u64,
    pub removed_records: u64,
    pub emitted_bases: u64,
}

/// Structured error returned by `moonwater.bed-subtract`.
#[derive(Debug)]
pub enum Error {
    BedParse {
        port: &'static str,
        kind: BedIoErrorKind,
        message: String,
        line: Option<u64>,
        record: Option<u64>,
    },
    CompressedInput {
        port: &'static str,
    },
    LineTooLong {
        port: &'static str,
        limit: usize,
        line: u64,
    },
    TooManyRecords {
        port: &'static str,
        limit: usize,
        line: u64,
        record: u64,
    },
    InvalidConfig(String),
    ChromNamingMismatch {
        a_chroms: usize,
        b_chroms: usize,
        normalized_overlap: usize,
    },
    InvalidStreamState(String),
    Overflow,
    Io(std::io::Error),
}

impl Error {
    pub fn is_config(&self) -> bool {
        matches!(self, Error::InvalidConfig(_) | Error::InvalidStreamState(_))
    }

    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow | Error::LineTooLong { .. } | Error::TooManyRecords { .. } => true,
            Error::BedParse { kind, .. } => matches!(
                kind,
                BedIoErrorKind::LineTooLong { .. } | BedIoErrorKind::TooManyRecords { .. }
            ),
            _ => false,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) | Error::InvalidStreamState(_) => "invalid_config",
            Error::CompressedInput { .. } => "compressed_input",
            Error::LineTooLong { .. } => "line_too_long",
            Error::TooManyRecords { .. } => "too_many_records",
            Error::ChromNamingMismatch { .. } => "chrom_naming_mismatch",
            Error::Overflow => "overflow",
            Error::Io(_) => "io_error",
            Error::BedParse { kind, .. } => match kind {
                BedIoErrorKind::CompressedInput => "compressed_input",
                BedIoErrorKind::TooFewFields { .. } => "too_few_fields",
                BedIoErrorKind::InvalidChrom => "invalid_chrom",
                BedIoErrorKind::InvalidStart => "invalid_start",
                BedIoErrorKind::InvalidEnd => "invalid_end",
                BedIoErrorKind::EmptyOrInvertedInterval { .. } => "empty_or_inverted_interval",
                BedIoErrorKind::LineTooLong { .. } => "line_too_long",
                BedIoErrorKind::TooManyRecords { .. } => "too_many_records",
                BedIoErrorKind::AfterError => "after_error",
                BedIoErrorKind::InvalidWrite => "invalid_write",
                BedIoErrorKind::Io => "io_error",
                _ => "input_error",
            },
        }
    }

    pub fn line(&self) -> Option<u64> {
        match self {
            Error::BedParse { line, .. } => *line,
            Error::CompressedInput { .. } => Some(1),
            Error::LineTooLong { line, .. } | Error::TooManyRecords { line, .. } => Some(*line),
            _ => None,
        }
    }

    pub fn record(&self) -> Option<u64> {
        match self {
            Error::BedParse { record, .. } => *record,
            Error::TooManyRecords { record, .. } => Some(*record),
            _ => None,
        }
    }

    pub fn exit_code(&self) -> u8 {
        if self.is_config() {
            3
        } else if self.is_limit() {
            4
        } else if matches!(self, Error::Io(_)) {
            1
        } else {
            2
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BedParse { port, message, .. } => write!(f, "port `{port}`: {message}"),
            Error::CompressedInput { port } => {
                write!(f, "port `{port}`: compressed input detected at byte 0")
            }
            Error::LineTooLong { port, limit, line } => {
                write!(
                    f,
                    "port `{port}`: line {line} exceeds max_line_bytes ({limit})"
                )
            }
            Error::TooManyRecords {
                port, limit, line, ..
            } => {
                write!(
                    f,
                    "port `{port}`: line {line} exceeds max_records ({limit})"
                )
            }
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::InvalidStreamState(msg) => write!(f, "invalid stream state: {msg}"),
            Error::ChromNamingMismatch {
                a_chroms,
                b_chroms,
                normalized_overlap,
            } => write!(
                f,
                "contig naming mismatch between port `a` ({a_chroms} contigs) and port `b` ({b_chroms} contigs): 0 exact matches but {normalized_overlap} matches after UCSC/Ensembl normalization (set chromMismatchPolicy=\"ignore\" to allow)"
            ),
            Error::Overflow => write!(f, "cumulative emitted base count overflowed u64"),
            Error::Io(err) => write!(f, "output I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {}

/// Merge raw `(start, end)` intervals on a single chromosome into canonical
/// sorted, disjoint, non-book-ended intervals.
fn merge_sorted_intervals(mut raw: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    if raw.is_empty() {
        return raw;
    }
    raw.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(raw.len());
    let mut cur = raw[0];
    for (s, e) in raw.into_iter().skip(1) {
        if s <= cur.1 {
            if e > cur.1 {
                cur.1 = e;
            }
        } else {
            merged.push(cur);
            cur = (s, e);
        }
    }
    merged.push(cur);
    merged
}

/// Pure exact half-open interval subtraction `[a_start, a_end) \ merged_b`.
///
/// Assumes `merged_b` is sorted and pairwise disjoint (`b[i].1 < b[i+1].0`).
/// Returns `(overlap_bases, first_overlap_idx)`.
fn compute_union_overlap(a_start: u64, a_end: u64, merged_b: &[(u64, u64)]) -> (u64, usize) {
    let idx = merged_b.partition_point(|&(_, be)| be <= a_start);
    let mut overlap: u64 = 0;
    for &(bs, be) in &merged_b[idx..] {
        if bs >= a_end {
            break;
        }
        let ov_s = a_start.max(bs);
        let ov_e = a_end.min(be);
        if ov_e > ov_s {
            overlap = overlap.saturating_add(ov_e - ov_s);
        }
    }
    (overlap, idx)
}

fn check_compressed_magic(buf: &[u8], port: &'static str) -> Result<(), Error> {
    if (buf.len() >= 2 && buf[0] == 0x1F && buf[1] == 0x8B)
        || (buf.len() >= 3 && &buf[..3] == b"BZh")
        || (buf.len() >= 6 && &buf[..6] == b"\xFD7zXZ\x00")
        || (buf.len() >= 4 && buf[..4] == [0x28, 0xB5, 0x2F, 0xFD])
    {
        return Err(Error::CompressedInput { port });
    }
    Ok(())
}

/// Incremental line-framed chunk feeder shared by ports `b` and `a`.
struct LineBuffer {
    port: &'static str,
    max_line_bytes: usize,
    buf: Vec<u8>,
    line_num: u64,
    checked_magic: bool,
    magic_probe: Vec<u8>,
}

impl LineBuffer {
    fn new(port: &'static str, max_line_bytes: usize) -> Self {
        Self {
            port,
            max_line_bytes,
            buf: Vec::new(),
            line_num: 0,
            checked_magic: false,
            magic_probe: Vec::with_capacity(6),
        }
    }

    fn push_and_drain<F>(&mut self, chunk: &[u8], mut on_line: F) -> Result<(), Error>
    where
        F: FnMut(&[u8], u64) -> Result<(), Error>,
    {
        if !self.checked_magic {
            let need = 6usize.saturating_sub(self.magic_probe.len());
            let take = need.min(chunk.len());
            self.magic_probe.extend_from_slice(&chunk[..take]);
            check_compressed_magic(&self.magic_probe, self.port)?;
            if self.magic_probe.len() >= 6 {
                self.checked_magic = true;
            }
        }
        let mut start = 0usize;
        while start < chunk.len() {
            if let Some(rel) = chunk[start..].iter().position(|&b| b == b'\n') {
                let end = start + rel + 1;
                if self.buf.is_empty() {
                    let line = &chunk[start..end];
                    self.line_num += 1;
                    if line.len() > self.max_line_bytes {
                        return Err(Error::LineTooLong {
                            port: self.port,
                            limit: self.max_line_bytes,
                            line: self.line_num,
                        });
                    }
                    on_line(line, self.line_num)?;
                } else {
                    if self.buf.len() + (end - start) > self.max_line_bytes {
                        return Err(Error::LineTooLong {
                            port: self.port,
                            limit: self.max_line_bytes,
                            line: self.line_num + 1,
                        });
                    }
                    self.buf.extend_from_slice(&chunk[start..end]);
                    self.line_num += 1;
                    on_line(&self.buf, self.line_num)?;
                    self.buf.clear();
                }
                start = end;
            } else {
                let rem = &chunk[start..];
                if self.buf.len() + rem.len() > self.max_line_bytes {
                    return Err(Error::LineTooLong {
                        port: self.port,
                        limit: self.max_line_bytes,
                        line: self.line_num + 1,
                    });
                }
                self.buf.extend_from_slice(rem);
                break;
            }
        }
        Ok(())
    }

    fn finish<F>(&mut self, mut on_line: F) -> Result<(), Error>
    where
        F: FnMut(&[u8], u64) -> Result<(), Error>,
    {
        if !self.checked_magic && !self.magic_probe.is_empty() {
            check_compressed_magic(&self.magic_probe, self.port)?;
            self.checked_magic = true;
        }
        if !self.buf.is_empty() {
            self.line_num += 1;
            on_line(&self.buf, self.line_num)?;
            self.buf.clear();
        }
        Ok(())
    }
}

struct ParsedLine {
    chrom: String,
    start: u64,
    end: u64,
    extra: Option<Vec<u8>>,
}

fn parse_single_bed_line(
    line: &[u8],
    line_num: u64,
    record_idx: u64,
    max_line_bytes: usize,
    port: &'static str,
) -> Result<Option<ParsedLine>, Error> {
    let mut reader = BedReader::with_limits(Cursor::new(line), BedIoLimits::new(max_line_bytes, 2));
    let mut rec = moonwater_bedio::BedRecord::default();
    match reader.read_record(&mut rec) {
        Ok(true) => Ok(Some(ParsedLine {
            chrom: rec.chrom,
            start: rec.start,
            end: rec.end,
            extra: reader.current_extra_fields().map(|s| s.to_vec()),
        })),
        Ok(false) => Ok(None),
        Err(err) => Err(Error::BedParse {
            port,
            kind: err.kind(),
            message: err.to_string(),
            line: Some(line_num),
            record: Some(record_idx),
        }),
    }
}

/// Streaming state machine implementing `moonwater-stream-v1` (port order `["b", "a"]`).
pub struct BedSubtractStream {
    config: Config,
    limits: Limits,
    b_lines: LineBuffer,
    a_lines: LineBuffer,
    b_raw: HashMap<String, Vec<(u64, u64)>>,
    b_merged: HashMap<String, Vec<(u64, u64)>>,
    b_norm_chroms: HashSet<String>,
    a_chroms: HashSet<String>,
    a_norm_chroms: HashSet<String>,
    exact_chrom_matches: u64,
    b_ended: bool,
    a_ended: bool,
    report: SubtractReport,
}

impl BedSubtractStream {
    pub fn new(config: Config, limits: Limits) -> Self {
        Self {
            config,
            limits,
            b_lines: LineBuffer::new("b", limits.max_line_bytes),
            a_lines: LineBuffer::new("a", limits.max_line_bytes),
            b_raw: HashMap::new(),
            b_merged: HashMap::new(),
            b_norm_chroms: HashSet::new(),
            a_chroms: HashSet::new(),
            a_norm_chroms: HashSet::new(),
            exact_chrom_matches: 0,
            b_ended: false,
            a_ended: false,
            report: SubtractReport::default(),
        }
    }

    pub fn push_b(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.b_ended {
            return Err(Error::InvalidStreamState(
                "port `b` has already reached EOF".to_string(),
            ));
        }
        let max_line = self.limits.max_line_bytes;
        let max_records = self.limits.max_records;
        let b_raw = &mut self.b_raw;
        let report = &mut self.report;
        self.b_lines.push_and_drain(chunk, |line, line_num| {
            if let Some(rec) =
                parse_single_bed_line(line, line_num, report.records_b, max_line, "b")?
            {
                if report.records_b as usize >= max_records {
                    return Err(Error::TooManyRecords {
                        port: "b",
                        limit: max_records,
                        line: line_num,
                        record: report.records_b,
                    });
                }
                report.records_b += 1;
                b_raw
                    .entry(rec.chrom)
                    .or_default()
                    .push((rec.start, rec.end));
            }
            Ok(())
        })
    }

    pub fn end_b(&mut self) -> Result<(), Error> {
        if self.b_ended {
            return Err(Error::InvalidStreamState(
                "port `b` has already reached EOF".to_string(),
            ));
        }
        let max_line = self.limits.max_line_bytes;
        let max_records = self.limits.max_records;
        let b_raw = &mut self.b_raw;
        let report = &mut self.report;
        self.b_lines.finish(|line, line_num| {
            if let Some(rec) =
                parse_single_bed_line(line, line_num, report.records_b, max_line, "b")?
            {
                if report.records_b as usize >= max_records {
                    return Err(Error::TooManyRecords {
                        port: "b",
                        limit: max_records,
                        line: line_num,
                        record: report.records_b,
                    });
                }
                report.records_b += 1;
                b_raw
                    .entry(rec.chrom)
                    .or_default()
                    .push((rec.start, rec.end));
            }
            Ok(())
        })?;

        for (chrom, ivs) in std::mem::take(&mut self.b_raw) {
            self.b_norm_chroms.insert(normalize_chrom(&chrom));
            self.b_merged.insert(chrom, merge_sorted_intervals(ivs));
        }
        self.b_ended = true;
        Ok(())
    }

    pub fn push_a<W: Write>(&mut self, chunk: &[u8], out: &mut W) -> Result<(), Error> {
        if !self.b_ended {
            return Err(Error::InvalidStreamState(
                "port `b` must reach EOF before pushing port `a`".to_string(),
            ));
        }
        if self.a_ended {
            return Err(Error::InvalidStreamState(
                "port `a` has already reached EOF".to_string(),
            ));
        }
        let config = self.config;
        let max_line = self.limits.max_line_bytes;
        let max_records = self.limits.max_records;
        let b_merged = &self.b_merged;
        let a_chroms = &mut self.a_chroms;
        let a_norm_chroms = &mut self.a_norm_chroms;
        let exact_matches = &mut self.exact_chrom_matches;
        let report = &mut self.report;

        self.a_lines.push_and_drain(chunk, |line, line_num| {
            Self::process_a_line(
                line,
                line_num,
                config,
                max_line,
                max_records,
                b_merged,
                a_chroms,
                a_norm_chroms,
                exact_matches,
                report,
                out,
            )
        })
    }

    pub fn end_a<W: Write>(&mut self, out: &mut W) -> Result<(), Error> {
        if !self.b_ended {
            return Err(Error::InvalidStreamState(
                "port `b` must reach EOF before ending port `a`".to_string(),
            ));
        }
        if self.a_ended {
            return Err(Error::InvalidStreamState(
                "port `a` has already reached EOF".to_string(),
            ));
        }
        let config = self.config;
        let max_line = self.limits.max_line_bytes;
        let max_records = self.limits.max_records;
        let b_merged = &self.b_merged;
        let a_chroms = &mut self.a_chroms;
        let a_norm_chroms = &mut self.a_norm_chroms;
        let exact_matches = &mut self.exact_chrom_matches;
        let report = &mut self.report;

        self.a_lines.finish(|line, line_num| {
            Self::process_a_line(
                line,
                line_num,
                config,
                max_line,
                max_records,
                b_merged,
                a_chroms,
                a_norm_chroms,
                exact_matches,
                report,
                out,
            )
        })?;
        self.a_ended = true;
        Ok(())
    }

    pub fn finish(self) -> Result<SubtractReport, Error> {
        if !self.b_ended || !self.a_ended {
            return Err(Error::InvalidStreamState(
                "both `b` and `a` ports must reach EOF before finishing".to_string(),
            ));
        }
        if self.config.chrom_mismatch_policy == ChromMismatchPolicy::Reject
            && self.report.records_a > 0
            && self.report.records_b > 0
            && self.exact_chrom_matches == 0
        {
            let norm_overlap = self.a_norm_chroms.intersection(&self.b_norm_chroms).count();
            if norm_overlap > 0 {
                return Err(Error::ChromNamingMismatch {
                    a_chroms: self.a_chroms.len(),
                    b_chroms: self.b_merged.len(),
                    normalized_overlap: norm_overlap,
                });
            }
        }
        Ok(self.report)
    }

    #[allow(clippy::too_many_arguments)]
    fn process_a_line<W: Write>(
        line: &[u8],
        line_num: u64,
        config: Config,
        max_line: usize,
        max_records: usize,
        b_merged: &HashMap<String, Vec<(u64, u64)>>,
        a_chroms: &mut HashSet<String>,
        a_norm_chroms: &mut HashSet<String>,
        exact_matches: &mut u64,
        report: &mut SubtractReport,
        out: &mut W,
    ) -> Result<(), Error> {
        let Some(rec) = parse_single_bed_line(line, line_num, report.records_a, max_line, "a")?
        else {
            return Ok(());
        };
        if report.records_a as usize >= max_records {
            return Err(Error::TooManyRecords {
                port: "a",
                limit: max_records,
                line: line_num,
                record: report.records_a,
            });
        }
        report.records_a += 1;

        if a_chroms.insert(rec.chrom.clone()) {
            a_norm_chroms.insert(normalize_chrom(&rec.chrom));
        }

        let extra = if config.preserve_extra_columns {
            rec.extra.as_deref()
        } else {
            None
        };

        let emit = |out: &mut W,
                    report: &mut SubtractReport,
                    chrom: &str,
                    s: u64,
                    e: u64|
         -> Result<(), Error> {
            let len = e - s;
            report.emitted_bases = report
                .emitted_bases
                .checked_add(len)
                .ok_or(Error::Overflow)?;
            report.emitted_records += 1;
            let res = if let Some(ex) = extra {
                write_bed_with_extra(out, chrom, s, e, Some(ex))
            } else {
                write_bed3(out, chrom, s, e)
            };
            res.map_err(|err| Error::Io(std::io::Error::other(err.to_string())))
        };

        let Some(b_ivs) = b_merged.get(&rec.chrom) else {
            return emit(out, report, &rec.chrom, rec.start, rec.end);
        };
        *exact_matches += 1;

        let (overlap_bases, first_idx) = compute_union_overlap(rec.start, rec.end, b_ivs);
        let a_len = rec.end - rec.start;
        let threshold_met = match config.min_overlap_fraction {
            None => overlap_bases > 0,
            Some(frac) => frac.satisfies(overlap_bases, a_len),
        };

        if !threshold_met {
            return emit(out, report, &rec.chrom, rec.start, rec.end);
        }

        match config.mode {
            Mode::RemoveEntire => {
                report.removed_records += 1;
                Ok(())
            }
            Mode::Trim => {
                let mut cursor = rec.start;
                let mut emitted_any = false;
                for &(bs, be) in &b_ivs[first_idx..] {
                    if bs >= rec.end {
                        break;
                    }
                    if bs > cursor {
                        emit(out, report, &rec.chrom, cursor, bs)?;
                        emitted_any = true;
                    }
                    if be > cursor {
                        cursor = be;
                    }
                    if cursor >= rec.end {
                        break;
                    }
                }
                if cursor < rec.end {
                    emit(out, report, &rec.chrom, cursor, rec.end)?;
                    emitted_any = true;
                }
                if !emitted_any {
                    report.removed_records += 1;
                }
                Ok(())
            }
        }
    }
}

/// Subtract `b` intervals from `a` intervals using `BufRead` inputs and a `Write` output.
pub fn subtract_intervals<Rb: BufRead, Ra: BufRead, W: Write>(
    mut b_reader: Rb,
    mut a_reader: Ra,
    out: &mut W,
    config: &Config,
    limits: &Limits,
) -> Result<SubtractReport, Error> {
    let mut stream = BedSubtractStream::new(*config, *limits);
    loop {
        let chunk = b_reader.fill_buf().map_err(Error::Io)?;
        if chunk.is_empty() {
            break;
        }
        let n = chunk.len();
        stream.push_b(chunk)?;
        b_reader.consume(n);
    }
    stream.end_b()?;

    loop {
        let chunk = a_reader.fill_buf().map_err(Error::Io)?;
        if chunk.is_empty() {
            break;
        }
        let n = chunk.len();
        stream.push_a(chunk, out)?;
        a_reader.consume(n);
    }
    stream.end_a(out)?;
    stream.finish()
}

/// Convenience in-memory helper returning subtracted BED3+ bytes.
pub fn subtract_intervals_bytes(
    b_bytes: &[u8],
    a_bytes: &[u8],
    config: &Config,
    limits: &Limits,
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    subtract_intervals(b_bytes, a_bytes, &mut out, config, limits)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser (`schema.moonwater.bed-subtract.v1`)
// ---------------------------------------------------------------------------

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, ch: u8) -> Result<(), Error> {
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&ch) {
            self.pos += 1;
            Ok(())
        } else {
            Err(Error::InvalidConfig(format!(
                "expected `{}` at byte {}",
                ch as char, self.pos
            )))
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => {
                    return String::from_utf8(out).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in config string".into())
                    });
                }
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(Error::InvalidConfig("unterminated escape in config".into()));
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        _ => {
                            return Err(Error::InvalidConfig(format!(
                                "unsupported escape `\\{}` in config string",
                                esc as char
                            )))
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in config string".into(),
                    ))
                }
                _ => out.push(b),
            }
        }
        Err(Error::InvalidConfig("unterminated string in config".into()))
    }

    fn parse_bool(&mut self) -> Result<bool, Error> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "expected boolean at byte {}",
                self.pos
            )))
        }
    }

    fn parse_optional_string(&mut self) -> Result<Option<String>, Error> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            Ok(None)
        } else {
            self.parse_string().map(Some)
        }
    }
}

/// Parse strict JSON configuration (`schema.moonwater.bed-subtract.v1`).
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    if bytes
        .iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        return Ok(Config::default());
    }
    let mut parser = JsonParser::new(bytes);
    parser.expect(b'{')?;
    let mut config = Config::default();
    let mut seen = HashSet::new();

    if parser.peek() != Some(b'}') {
        loop {
            let key = parser.parse_string()?;
            if !seen.insert(key.clone()) {
                return Err(Error::InvalidConfig(format!(
                    "duplicate config key `{key}`"
                )));
            }
            parser.expect(b':')?;
            match key.as_str() {
                "mode" => {
                    let s = parser.parse_string()?;
                    config.mode = Mode::parse(&s)?;
                }
                "minOverlapFraction" => {
                    let opt = parser.parse_optional_string()?;
                    config.min_overlap_fraction = match opt {
                        None => None,
                        Some(raw) => Some(MinOverlapFraction::parse(&raw)?),
                    };
                }
                "chromMismatchPolicy" => {
                    let s = parser.parse_string()?;
                    config.chrom_mismatch_policy = ChromMismatchPolicy::parse(&s)?;
                }
                "preserveExtraColumns" => {
                    config.preserve_extra_columns = parser.parse_bool()?;
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}` for moonwater.bed-subtract"
                    )))
                }
            }
            match parser.peek() {
                Some(b',') => {
                    parser.pos += 1;
                }
                Some(b'}') => break,
                _ => {
                    return Err(Error::InvalidConfig(format!(
                        "expected `,` or `}}` at byte {}",
                        parser.pos
                    )))
                }
            }
        }
    }
    parser.expect(b'}')?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing bytes after config object".into(),
        ));
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_interior_prefix_suffix_and_complete_removal() {
        let a = b"chr1\t10\t50\tmulti\t100\t+\n\
                  chr1\t60\t80\tsuffix\t200\t-\n\
                  chr1\t90\t110\tfull_drop\t300\t+\n\
                  chr2\t0\t20\tuntouched\t400\t.\n";
        let b = b"chr1\t20\t30\n\
                  chr1\t40\t65\n\
                  chr1\t85\t120\n";
        let out = subtract_intervals_bytes(b, a, &Config::default(), &Limits::default()).unwrap();
        let expected = b"chr1\t10\t20\tmulti\t100\t+\n\
                         chr1\t30\t40\tmulti\t100\t+\n\
                         chr1\t65\t80\tsuffix\t200\t-\n\
                         chr2\t0\t20\tuntouched\t400\t.\n";
        assert_eq!(out, expected);
    }

    #[test]
    fn remove_entire_and_exact_union_min_overlap_fraction() {
        let a = b"chr1\t0\t100\tA1\nchr1\t200\t300\tA2\n";
        // A1 has 20 + 30 = 50 bp overlap (= 0.50 exact); A2 has 49 bp overlap (< 0.50)
        let b = b"chr1\t10\t30\nchr1\t50\t80\nchr1\t200\t249\n";

        let cfg_remove =
            parse_config(br#"{"mode":"remove_entire","minOverlapFraction":"0.5"}"#).unwrap();
        let out_remove = subtract_intervals_bytes(b, a, &cfg_remove, &Limits::default()).unwrap();
        assert_eq!(out_remove, b"chr1\t200\t300\tA2\n");

        let cfg_trim = parse_config(
            br#"{"mode":"trim","minOverlapFraction":"0.5","preserveExtraColumns":false}"#,
        )
        .unwrap();
        let out_trim = subtract_intervals_bytes(b, a, &cfg_trim, &Limits::default()).unwrap();
        assert_eq!(
            out_trim,
            b"chr1\t0\t10\nchr1\t30\t50\nchr1\t80\t100\nchr1\t200\t300\n"
        );
    }

    #[test]
    fn chrom_mismatch_guardrail_rejects_and_ignores() {
        let a = b"chr1\t10\t50\n";
        let b = b"1\t20\t30\n";
        let err =
            subtract_intervals_bytes(b, a, &Config::default(), &Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "chrom_naming_mismatch");
        assert_eq!(err.exit_code(), 2);

        let cfg_ignore = parse_config(br#"{"chromMismatchPolicy":"ignore"}"#).unwrap();
        let out = subtract_intervals_bytes(b, a, &cfg_ignore, &Limits::default()).unwrap();
        assert_eq!(out, a);
    }

    #[test]
    fn stream_chunk_invariance_matches_single_shot() {
        let a = b"chr1\t10\t50\trec1\nchr1\t60\t80\trec2\n";
        let b = b"chr1\t20\t30\nchr1\t40\t65\n";
        let expected =
            subtract_intervals_bytes(b, a, &Config::default(), &Limits::default()).unwrap();
        for chunk_sz in [1usize, 2, 7, 19, 1024] {
            let mut stream = BedSubtractStream::new(Config::default(), Limits::default());
            for c in b.chunks(chunk_sz) {
                stream.push_b(c).unwrap();
            }
            stream.end_b().unwrap();
            let mut out = Vec::new();
            for c in a.chunks(chunk_sz) {
                stream.push_a(c, &mut out).unwrap();
            }
            stream.end_a(&mut out).unwrap();
            stream.finish().unwrap();
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn rejects_compressed_input_and_invalid_config() {
        let gz = b"\x1f\x8b\x08\x00hello";
        let err_b =
            subtract_intervals_bytes(gz, b"chr1\t0\t10\n", &Config::default(), &Limits::default())
                .unwrap_err();
        assert_eq!(err_b.kind_name(), "compressed_input");
        let err_a =
            subtract_intervals_bytes(b"chr1\t0\t10\n", gz, &Config::default(), &Limits::default())
                .unwrap_err();
        assert_eq!(err_a.kind_name(), "compressed_input");

        assert!(parse_config(br#"{"minOverlapFraction":"0"}"#).is_err());
        assert!(parse_config(br#"{"minOverlapFraction":"1.0001"}"#).is_err());
        assert!(parse_config(br#"{"unknown":true}"#).is_err());
    }
}
