//! Moonwater Microtool: `moonwater.bed-stats`
//! Version: `1.0.0`
//! Contract: `specs/tools/bed-stats-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `intervals` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
//! volume: `fixed-summary`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bed_stats::{compute_bed_stats, Config, Limits};
//!
//! let bed: &[u8] = b"chr2\t50\t80\nchr1\t10\t20\nchr1\t15\t25\n";
//! let stats = compute_bed_stats(bed, &Config::default(), &Limits::default())?;
//! assert_eq!(stats.chrom_count, 2);
//! assert_eq!(stats.interval_count, 3);
//! assert_eq!(stats.total_bases, 50);
//! assert_eq!(stats.merged_interval_count, 2);
//! assert_eq!(stats.merged_bases, 45);
//! assert_eq!(stats.min_length, Some(10));
//! assert_eq!(stats.median_length, Some(10));
//! assert_eq!(stats.max_length, Some(30));
//! # Ok::<(), moonwater_bed_stats::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io::BufRead;

use moonwater_bedio::{BedReader, BedRecord, Error as BedIoError, Limits as BedIoLimits};

/// Scientific configuration for `moonwater.bed-stats` (empty object `{}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {}

/// Execution limits (Constitution Articles 4 & 6). Bound memory without changing
/// scientific results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single BED input line.
    pub max_line_bytes: usize,
    /// Maximum number of BED intervals retained in memory.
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

/// Exact per-chromosome interval summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromStats {
    pub chrom: String,
    pub interval_count: u64,
    pub total_bases: u64,
    pub merged_interval_count: u64,
    pub merged_bases: u64,
}

/// Exact genome-wide and per-chromosome BED3+ interval summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BedStats {
    pub chrom_count: u64,
    pub interval_count: u64,
    pub total_bases: u64,
    pub merged_interval_count: u64,
    pub merged_bases: u64,
    pub min_length: Option<u64>,
    pub median_length: Option<u64>,
    pub max_length: Option<u64>,
    pub chromosomes: Vec<ChromStats>,
}

impl BedStats {
    /// Derived mean input interval length (`total_bases / interval_count`), or `None` when empty.
    pub fn mean_length(&self) -> Option<f64> {
        if self.interval_count == 0 {
            None
        } else {
            Some(self.total_bases as f64 / self.interval_count as f64)
        }
    }

    /// Derived mean merged interval length (`merged_bases / merged_interval_count`), or `None` when empty.
    pub fn mean_merged_length(&self) -> Option<f64> {
        if self.merged_interval_count == 0 {
            None
        } else {
            Some(self.merged_bases as f64 / self.merged_interval_count as f64)
        }
    }

    /// Derived redundancy ratio (`total_bases / merged_bases`), or `None` when empty.
    pub fn redundancy_ratio(&self) -> Option<f64> {
        if self.merged_bases == 0 {
            None
        } else {
            Some(self.total_bases as f64 / self.merged_bases as f64)
        }
    }

    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys,
    /// exact integers, explicit `null` for undefined summary fields, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256 + self.chromosomes.len() * 96);
        let _ = write!(
            out,
            "{{\"chromCount\":{},\"chromosomes\":[",
            self.chrom_count
        );
        for (i, c) in self.chromosomes.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"chrom\":");
            push_json_string(&mut out, &c.chrom);
            let _ = write!(
                out,
                ",\"intervalCount\":{},\"mergedBases\":{},\"mergedIntervalCount\":{},\"totalBases\":{}}}",
                c.interval_count, c.merged_bases, c.merged_interval_count, c.total_bases
            );
        }
        let _ = write!(
            out,
            "],\"intervalCount\":{},\"maxLength\":{},\"medianLength\":{},\"mergedBases\":{},\"mergedIntervalCount\":{},\"minLength\":{},\"totalBases\":{}}}",
            self.interval_count,
            opt_u64_json(self.max_length),
            opt_u64_json(self.median_length),
            self.merged_bases,
            self.merged_interval_count,
            opt_u64_json(self.min_length),
            self.total_bases,
        );
        out.into_bytes()
    }
}

fn opt_u64_json(value: Option<u64>) -> String {
    match value {
        Some(v) => v.to_string(),
        None => "null".to_string(),
    }
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Structured error returned by `moonwater.bed-stats`.
#[derive(Debug)]
pub enum Error {
    /// Malformed BED3+ input, compressed input, limit exceeded in `bedio`, or I/O error.
    BedIo(BedIoError),
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
    /// Cumulative base sum overflowed `u64`.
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
            Error::Overflow => write!(f, "cumulative base count overflowed u64"),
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

/// Compute exact genome-wide and per-chromosome summary statistics over plain-text BED3+ input.
///
/// Time: `O(B + N log N)` where `B` = input bytes and `N` = interval count.
/// Space: `O(N)` intervals and lengths, bounded by `limits`.
pub fn compute_bed_stats<R: BufRead>(
    reader: R,
    _config: &Config,
    limits: &Limits,
) -> Result<BedStats, Error> {
    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut bed_reader = BedReader::with_limits(reader, bed_limits);
    let mut record = BedRecord::default();

    let mut chrom_to_id: HashMap<String, usize> = HashMap::new();
    let mut chroms: Vec<String> = Vec::new();
    let mut per_chrom: Vec<Vec<(u64, u64)>> = Vec::new();
    let mut per_chrom_bases: Vec<u64> = Vec::new();
    let mut lengths: Vec<u64> = Vec::new();

    let mut total_bases: u64 = 0;
    let mut min_length: Option<u64> = None;
    let mut max_length: Option<u64> = None;

    while bed_reader.read_record(&mut record)? {
        let len = record.end - record.start;
        total_bases = total_bases.checked_add(len).ok_or(Error::Overflow)?;
        min_length = Some(min_length.map_or(len, |m| m.min(len)));
        max_length = Some(max_length.map_or(len, |m| m.max(len)));
        lengths.push(len);

        let chrom_id = if let Some(&id) = chrom_to_id.get(record.chrom.as_str()) {
            id
        } else {
            let id = chroms.len();
            let owned = record.chrom.clone();
            chrom_to_id.insert(owned.clone(), id);
            chroms.push(owned);
            per_chrom.push(Vec::new());
            per_chrom_bases.push(0);
            id
        };
        per_chrom_bases[chrom_id] = per_chrom_bases[chrom_id]
            .checked_add(len)
            .ok_or(Error::Overflow)?;
        per_chrom[chrom_id].push((record.start, record.end));
    }

    let interval_count = lengths.len() as u64;
    if interval_count == 0 {
        return Ok(BedStats {
            chrom_count: 0,
            interval_count: 0,
            total_bases: 0,
            merged_interval_count: 0,
            merged_bases: 0,
            min_length: None,
            median_length: None,
            max_length: None,
            chromosomes: Vec::new(),
        });
    }

    // Exact discrete lower median: element at index (n - 1) / 2 in ascending order.
    let mid_idx = (lengths.len() - 1) / 2;
    let (_, &mut median_val, _) = lengths.select_nth_unstable(mid_idx);

    // Sort chromosomes by exact ASCII lexicographical order.
    let mut chrom_order: Vec<usize> = (0..chroms.len()).collect();
    chrom_order.sort_unstable_by(|&a, &b| chroms[a].as_bytes().cmp(chroms[b].as_bytes()));

    let mut chromosomes = Vec::with_capacity(chroms.len());
    let mut merged_interval_count: u64 = 0;
    let mut merged_bases: u64 = 0;

    for chrom_id in chrom_order {
        let intervals = &mut per_chrom[chrom_id];
        let chrom_interval_count = intervals.len() as u64;
        let chrom_total_bases = per_chrom_bases[chrom_id];
        intervals.sort_unstable();

        let (mut cur_start, mut cur_end) = intervals[0];
        let mut chrom_merged_count: u64 = 0;
        let mut chrom_merged_bases: u64 = 0;

        for &(start, end) in &intervals[1..] {
            if start <= cur_end {
                if end > cur_end {
                    cur_end = end;
                }
            } else {
                chrom_merged_count += 1;
                chrom_merged_bases = chrom_merged_bases
                    .checked_add(cur_end - cur_start)
                    .ok_or(Error::Overflow)?;
                cur_start = start;
                cur_end = end;
            }
        }
        chrom_merged_count += 1;
        chrom_merged_bases = chrom_merged_bases
            .checked_add(cur_end - cur_start)
            .ok_or(Error::Overflow)?;

        merged_interval_count += chrom_merged_count;
        merged_bases = merged_bases
            .checked_add(chrom_merged_bases)
            .ok_or(Error::Overflow)?;

        chromosomes.push(ChromStats {
            chrom: std::mem::take(&mut chroms[chrom_id]),
            interval_count: chrom_interval_count,
            total_bases: chrom_total_bases,
            merged_interval_count: chrom_merged_count,
            merged_bases: chrom_merged_bases,
        });
    }

    Ok(BedStats {
        chrom_count: chromosomes.len() as u64,
        interval_count,
        total_bases,
        merged_interval_count,
        merged_bases,
        min_length,
        median_length: Some(median_val),
        max_length,
        chromosomes,
    })
}

/// Parse scientific configuration JSON for `moonwater.bed-stats` v0.1.0.
///
/// Accepts strictly the empty JSON object `{}` (with optional JSON whitespace)
/// and rejects unknown keys, non-object JSON, invalid UTF-8, or trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let trimmed = text.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'));
    let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return Err(Error::InvalidConfig(
            "config must be an empty JSON object `{}`".to_string(),
        ));
    };
    if inner
        .trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
        .is_empty()
    {
        Ok(Config {})
    } else {
        Err(Error::InvalidConfig(
            "moonwater.bed-stats accepts no configuration fields; expected `{}`".to_string(),
        ))
    }
}
