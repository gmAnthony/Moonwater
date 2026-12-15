//! Moonwater Microtool: `moonwater.gff-stats`
//! Version: `1.0.0`
//! Contract: `specs/tools/gff-stats-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-gffio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `annotations` (stream-probe); emission `summary-at-finish` (pipelineBreaker: `false`,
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
//! use moonwater_gff_stats::{compute_gff_stats, Config, Format, Limits};
//!
//! let gff3 = concat!(
//!     "##gff-version 3\n",
//!     "chr1\tref\tgene\t11\t110\t.\t+\t.\tID=g1\n",
//!     "chr1\tref\texon\t11\t60\t.\t+\t.\tID=e1\n",
//!     "chr2\tref\tCDS\t5\t24\t.\t-\t0\tID=c1\n",
//! );
//! let stats = compute_gff_stats(gff3.as_bytes(), &Config::new(Format::Gff3), &Limits::default())?;
//! assert_eq!(stats.record_count, 3);
//! assert_eq!(stats.seqid_count, 2);
//! assert_eq!(stats.total_span_bases, 170);
//! assert_eq!(stats.min_length, Some(20));
//! assert_eq!(stats.median_length, Some(50));
//! assert_eq!(stats.max_length, Some(100));
//! # Ok::<(), moonwater_gff_stats::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io::BufRead;

pub use moonwater_gffio::Format;
use moonwater_gffio::{Error as GffIoError, GffReader, GffRecord, Limits as GffIoLimits, Strand};

/// Scientific configuration for `moonwater.gff-stats`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Explicit annotation grammar (`Format::Gff3` or `Format::Gtf`).
    pub format: Format,
}

impl Config {
    pub const fn new(format: Format) -> Self {
        Self { format }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Bound memory without changing
/// scientific results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single GFF/GTF input line.
    pub max_line_bytes: usize,
    /// Maximum number of feature records processed.
    pub max_records: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = GffIoLimits::DEFAULT_MAX_LINE_BYTES;
    pub const DEFAULT_MAX_RECORDS: usize = GffIoLimits::DEFAULT_MAX_RECORDS;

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

/// Exact per-feature-type record count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureTypeCount {
    pub feature_type: String,
    pub count: u64,
}

/// Exact per-`seqid` summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeqidStats {
    pub seqid: String,
    pub record_count: u64,
    pub total_span_bases: u64,
}

/// Exact strand counts across `+`, `-`, `?`, and `.`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StrandCounts {
    pub minus: u64,
    pub plus: u64,
    pub unknown: u64,
    pub unstranded: u64,
}

/// Exact genome-wide, per-`seqid`, and per-`featureType` GFF3/GTF annotation summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GffStats {
    pub feature_type_counts: Vec<FeatureTypeCount>,
    pub max_length: Option<u64>,
    pub median_length: Option<u64>,
    pub min_length: Option<u64>,
    pub record_count: u64,
    pub seqid_count: u64,
    pub seqids: Vec<SeqidStats>,
    pub strand_counts: StrandCounts,
    pub total_span_bases: u64,
}

impl GffStats {
    /// Derived mean feature length (`total_span_bases / record_count`), or `None` when empty.
    pub fn mean_length(&self) -> Option<f64> {
        if self.record_count == 0 {
            None
        } else {
            Some(self.total_span_bases as f64 / self.record_count as f64)
        }
    }

    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys,
    /// exact integers, explicit `null` for undefined summary fields, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(
            256 + self.feature_type_counts.len() * 48 + self.seqids.len() * 64,
        );
        out.push_str("{\"featureTypeCounts\":[");
        for (i, ft) in self.feature_type_counts.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"count\":{},\"featureType\":", ft.count);
            push_json_string(&mut out, &ft.feature_type);
            out.push('}');
        }
        let _ = write!(
            out,
            "],\"maxLength\":{},\"medianLength\":{},\"minLength\":{},\"recordCount\":{},\"seqidCount\":{},\"seqids\":[",
            opt_u64_json(self.max_length),
            opt_u64_json(self.median_length),
            opt_u64_json(self.min_length),
            self.record_count,
            self.seqid_count,
        );
        for (i, s) in self.seqids.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"recordCount\":{},\"seqid\":", s.record_count);
            push_json_string(&mut out, &s.seqid);
            let _ = write!(out, ",\"totalSpanBases\":{}}}", s.total_span_bases);
        }
        let _ = write!(
            out,
            "],\"strandCounts\":{{\"minus\":{},\"plus\":{},\"unknown\":{},\"unstranded\":{}}},\"totalSpanBases\":{}}}",
            self.strand_counts.minus,
            self.strand_counts.plus,
            self.strand_counts.unknown,
            self.strand_counts.unstranded,
            self.total_span_bases,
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

/// Structured error returned by `moonwater.gff-stats`.
#[derive(Debug)]
pub enum Error {
    /// Malformed GFF3/GTF input, compressed input, limit exceeded in `gffio`, or I/O error.
    GffIo(GffIoError),
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
    /// Cumulative base span overflowed `u64`.
    Overflow,
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::GffIo(err) => err.is_limit(),
            Error::InvalidConfig(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::GffIo(err) => write!(f, "{err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "cumulative feature span overflowed u64"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::GffIo(err) => Some(err),
            Error::InvalidConfig(_) | Error::Overflow => None,
        }
    }
}

impl From<GffIoError> for Error {
    fn from(err: GffIoError) -> Self {
        Error::GffIo(err)
    }
}

/// Compute exact summary statistics over plain-text GFF3 or GTF annotations.
///
/// Time: `O(B + N + K log K + S log S)` expected (`O(B + N log N)` worst-case selection).
/// Space: `O(N + K + S)`, bounded by `limits`.
pub fn compute_gff_stats<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<GffStats, Error> {
    let gff_limits = GffIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut gff_reader = GffReader::with_limits(reader, config.format, gff_limits);
    let mut record = GffRecord::default();

    let mut feature_counts: HashMap<String, u64> = HashMap::new();
    let mut seqid_map: HashMap<String, (u64, u64)> = HashMap::new();
    let mut lengths: Vec<u64> = Vec::new();
    let mut strand_counts = StrandCounts::default();

    let mut total_span_bases: u64 = 0;
    let mut min_length: Option<u64> = None;
    let mut max_length: Option<u64> = None;

    while gff_reader.read_record(&mut record)? {
        let len = record.len();
        total_span_bases = total_span_bases.checked_add(len).ok_or(Error::Overflow)?;
        min_length = Some(min_length.map_or(len, |m| m.min(len)));
        max_length = Some(max_length.map_or(len, |m| m.max(len)));
        lengths.push(len);

        match record.strand {
            Strand::Plus => strand_counts.plus += 1,
            Strand::Minus => strand_counts.minus += 1,
            Strand::Unknown => strand_counts.unknown += 1,
            Strand::Unstranded => strand_counts.unstranded += 1,
        }

        if let Some(count) = feature_counts.get_mut(record.feature_type.as_str()) {
            *count += 1;
        } else {
            feature_counts.insert(record.feature_type.clone(), 1);
        }

        if let Some((cnt, span)) = seqid_map.get_mut(record.seqid.as_str()) {
            *cnt += 1;
            *span = span.checked_add(len).ok_or(Error::Overflow)?;
        } else {
            seqid_map.insert(record.seqid.clone(), (1, len));
        }
    }

    let record_count = lengths.len() as u64;
    if record_count == 0 {
        return Ok(GffStats {
            feature_type_counts: Vec::new(),
            max_length: None,
            median_length: None,
            min_length: None,
            record_count: 0,
            seqid_count: 0,
            seqids: Vec::new(),
            strand_counts,
            total_span_bases: 0,
        });
    }

    // Exact discrete lower median: element at ascending index (n - 1) / 2 (matching bed-stats).
    let mid_idx = (lengths.len() - 1) / 2;
    let (_, &mut median_val, _) = lengths.select_nth_unstable(mid_idx);

    let mut feature_type_counts: Vec<FeatureTypeCount> = feature_counts
        .into_iter()
        .map(|(feature_type, count)| FeatureTypeCount {
            feature_type,
            count,
        })
        .collect();
    feature_type_counts
        .sort_unstable_by(|a, b| a.feature_type.as_bytes().cmp(b.feature_type.as_bytes()));

    let mut seqids: Vec<SeqidStats> = seqid_map
        .into_iter()
        .map(|(seqid, (cnt, span))| SeqidStats {
            seqid,
            record_count: cnt,
            total_span_bases: span,
        })
        .collect();
    seqids.sort_unstable_by(|a, b| a.seqid.as_bytes().cmp(b.seqid.as_bytes()));

    Ok(GffStats {
        feature_type_counts,
        max_length,
        median_length: Some(median_val),
        min_length,
        record_count,
        seqid_count: seqids.len() as u64,
        seqids,
        strand_counts,
        total_span_bases,
    })
}

/// Parse scientific configuration JSON for `moonwater.gff-stats` v0.1.0.
///
/// Requires `{"format":"gff3"}` or `{"format":"gtf"}` and rejects missing
/// `format`, unknown keys, duplicate keys, non-object JSON, invalid UTF-8, or
/// trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "missing required field `format`".to_string(),
        ));
    }

    let mut format: Option<Format> = None;
    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect(':')?;
        p.skip_ws();
        match key.as_str() {
            "format" => {
                if format.is_some() {
                    return Err(Error::InvalidConfig("duplicate field `format`".to_string()));
                }
                let val = p.parse_string()?;
                format = Some(Format::parse(&val).ok_or_else(|| {
                    Error::InvalidConfig(format!(
                        "unsupported format `{val}`; expected `gff3` or `gtf`"
                    ))
                })?);
            }
            other => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config field `{other}`"
                )));
            }
        }
        p.skip_ws();
        match p.peek() {
            Some(',') => {
                p.bump();
            }
            Some('}') => {
                p.bump();
                break;
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "expected `,` or `}` in config JSON object".to_string(),
                ));
            }
        }
    }

    p.skip_ws();
    if p.i != p.s.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing tokens after config JSON object".to_string(),
        ));
    }

    let format = format
        .ok_or_else(|| Error::InvalidConfig("missing required field `format`".to_string()))?;
    Ok(Config { format })
}

struct JsonParser<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> JsonParser<'a> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.i += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.bump();
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), Error> {
        match self.bump() {
            Some(c) if c == expected => Ok(()),
            _ => Err(Error::InvalidConfig(format!("expected `{expected}`"))),
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect('"')?;
        let mut out = String::new();
        while let Some(c) = self.bump() {
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let esc = self.bump().ok_or_else(|| {
                        Error::InvalidConfig("unterminated escape sequence".to_string())
                    })?;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let code = self.parse_hex4()?;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                Error::InvalidConfig(
                                    "unsupported unicode escape in config string".to_string(),
                                )
                            })?;
                            out.push(ch);
                        }
                        _ => {
                            return Err(Error::InvalidConfig(format!(
                                "invalid escape `\\{esc}` in config string"
                            )));
                        }
                    }
                }
                ctrl if (ctrl as u32) < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in config string".to_string(),
                    ));
                }
                other => out.push(other),
            }
        }
        Err(Error::InvalidConfig(
            "unterminated JSON string in config".to_string(),
        ))
    }

    fn parse_hex4(&mut self) -> Result<u32, Error> {
        let mut val = 0u32;
        for _ in 0..4 {
            let c = self
                .bump()
                .ok_or_else(|| Error::InvalidConfig("incomplete \\uXXXX escape".to_string()))?;
            let digit = c
                .to_digit(16)
                .ok_or_else(|| Error::InvalidConfig("invalid hex digit in \\uXXXX".to_string()))?;
            val = (val << 4) | digit;
        }
        Ok(val)
    }
}
