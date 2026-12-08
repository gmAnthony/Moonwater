//! Moonwater Microtool: `moonwater.seq-qual`
//! Version: `0.1.0`
//! Contract: `specs/tools/seq-qual-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-seqio` (internal, 0 external dependencies)
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_seq_qual::{compute_qual_summary, Config, Encoding, Limits};
//!
//! let fastq: &[u8] = b"@r1\nACGT\n+\n!5?I\n";
//! let summary = compute_qual_summary(fastq, &Config::new(Encoding::Phred33), &Limits::default())?;
//! assert_eq!(summary.record_count, 1);
//! assert_eq!(summary.total_bases, 4);
//! assert_eq!(summary.min_q, Some(0));
//! assert_eq!(summary.max_q, Some(40));
//! assert_eq!(summary.q20_bases, 3);
//! assert_eq!(summary.q30_bases, 2);
//! assert_eq!(summary.sum_q, 90);
//! # Ok::<(), moonwater_seq_qual::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt::{self, Write as _};
use std::io::BufRead;

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastqReader, FastqRecord, ReaderLimits,
};

/// Phred ASCII quality encoding. Explicit scientific choice—never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// Sanger / modern Illumina 1.8+ (`ASCII 33..=126` → `Q 0..=93`).
    Phred33,
    /// Legacy Illumina 1.3–1.7 (`ASCII 64..=126` → `Q 0..=62`).
    Phred64,
}

impl Encoding {
    pub const fn as_str(self) -> &'static str {
        match self {
            Encoding::Phred33 => "phred33",
            Encoding::Phred64 => "phred64",
        }
    }

    pub const fn ascii_offset(self) -> u8 {
        match self {
            Encoding::Phred33 => 33,
            Encoding::Phred64 => 64,
        }
    }
}

/// Scientific configuration for `moonwater.seq-qual`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub encoding: Encoding,
}

impl Config {
    pub const fn new(encoding: Encoding) -> Self {
        Self { encoding }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::new(Encoding::Phred33)
    }
}

/// Execution limits (Article 4 & 6). Bound memory without changing scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single FASTQ record by `moonwater-seqio`.
    pub max_record_bytes: usize,
}

impl Limits {
    pub const fn new(max_record_bytes: usize) -> Self {
        Self { max_record_bytes }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(ReaderLimits::DEFAULT_MAX_RECORD_BYTES)
    }
}

/// One non-zero bin in the exact Phred score histogram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QBin {
    pub q: u8,
    pub count: u64,
}

/// Exact Phred quality summary produced by `moonwater.seq-qual`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualSummary {
    pub encoding: Encoding,
    pub record_count: u64,
    pub empty_record_count: u64,
    pub total_bases: u64,
    pub min_q: Option<u8>,
    pub max_q: Option<u8>,
    pub median_q: Option<u8>,
    pub sum_q: u64,
    pub q20_bases: u64,
    pub q30_bases: u64,
    pub q_histogram: Vec<QBin>,
}

impl QualSummary {
    /// Derived mean Phred score (`sum_q / total_bases`), or `None` when `total_bases == 0`.
    pub fn mean_q(&self) -> Option<f64> {
        if self.total_bases == 0 {
            None
        } else {
            Some(self.sum_q as f64 / self.total_bases as f64)
        }
    }

    /// Derived fraction of bases with `Q >= 20`, or `None` when `total_bases == 0`.
    pub fn q20_fraction(&self) -> Option<f64> {
        if self.total_bases == 0 {
            None
        } else {
            Some(self.q20_bases as f64 / self.total_bases as f64)
        }
    }

    /// Derived fraction of bases with `Q >= 30`, or `None` when `total_bases == 0`.
    pub fn q30_fraction(&self) -> Option<f64> {
        if self.total_bases == 0 {
            None
        } else {
            Some(self.q30_bases as f64 / self.total_bases as f64)
        }
    }

    /// Serialize as canonical UTF-8 JSON (lexicographically sorted keys,
    /// exact integers, explicit `null` for undefined summary fields, no trailing newline).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256 + self.q_histogram.len() * 24);
        let _ = write!(
            out,
            "{{\"emptyRecordCount\":{},\"encoding\":\"{}\",\"maxQ\":{},\"medianQ\":{},\"minQ\":{},\"q20Bases\":{},\"q30Bases\":{},\"qHistogram\":[",
            self.empty_record_count,
            self.encoding.as_str(),
            opt_u8_json(self.max_q),
            opt_u8_json(self.median_q),
            opt_u8_json(self.min_q),
            self.q20_bases,
            self.q30_bases,
        );
        for (i, bin) in self.q_histogram.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"count\":{},\"q\":{}}}", bin.count, bin.q);
        }
        let _ = write!(
            out,
            "],\"recordCount\":{},\"sumQ\":{},\"totalBases\":{}}}",
            self.record_count, self.sum_q, self.total_bases
        );
        out.into_bytes()
    }
}

fn opt_u8_json(value: Option<u8>) -> String {
    match value {
        Some(v) => v.to_string(),
        None => "null".to_string(),
    }
}

/// Structured error returned by `moonwater.seq-qual`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTQ input, compressed input, or underlying I/O error.
    SeqIo(SeqIoError),
    /// A quality byte fell below the configured Phred encoding's ASCII offset.
    InvalidQualityScore {
        encoding: Encoding,
        byte: u8,
        record: u64,
        position: usize,
    },
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
    /// Cumulative base count or quality sum overflowed `u64`.
    Overflow,
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::SeqIo(err) => matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. }),
            Error::InvalidQualityScore { .. } | Error::InvalidConfig(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "{err}"),
            Error::InvalidQualityScore {
                encoding,
                byte,
                record,
                position,
            } => write!(
                f,
                "quality byte '{}' (0x{byte:02X}) at record {record} position {position} is below {} ASCII offset {}",
                *byte as char,
                encoding.as_str(),
                encoding.ascii_offset()
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "cumulative base count or quality sum overflowed u64"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::InvalidQualityScore { .. } | Error::InvalidConfig(_) | Error::Overflow => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

/// Stream-compute exact Phred quality summary statistics over plain-text FASTQ
/// in `O(B)` time and `O(L_max)` space (single reused record buffer + fixed
/// 256-entry stack histogram).
pub fn compute_qual_summary<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<QualSummary, Error> {
    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut fq = FastqReader::with_limits(reader, reader_limits);
    let mut rec = FastqRecord::default();

    let offset = config.encoding.ascii_offset();
    let mut record_count: u64 = 0;
    let mut empty_record_count: u64 = 0;
    let mut total_bases: u64 = 0;
    let mut hist = [0u64; 256];

    while fq.read_record(&mut rec)? {
        let len = rec.qual.len() as u64;
        total_bases = total_bases.checked_add(len).ok_or(Error::Overflow)?;
        if len == 0 {
            empty_record_count += 1;
        } else {
            // `moonwater-seqio` already guarantees every quality byte is in `0x21..=0x7E`.
            // For `phred64` (offset 64), reject any byte `< 64` deterministically at lowest index.
            if offset > 33 {
                if let Some(position) = rec.qual.iter().position(|&b| b < offset) {
                    return Err(Error::InvalidQualityScore {
                        encoding: config.encoding,
                        byte: rec.qual[position],
                        record: record_count,
                        position,
                    });
                }
            }
            for &byte in &rec.qual {
                hist[byte as usize] += 1;
            }
        }
        record_count += 1;
    }

    let mut min_q: Option<u8> = None;
    let mut max_q: Option<u8> = None;
    let mut median_q: Option<u8> = None;
    let mut sum_q: u64 = 0;
    let mut q20_bases: u64 = 0;
    let mut q30_bases: u64 = 0;
    let mut q_histogram = Vec::new();

    let mut cum: u128 = 0;
    let total_u128 = u128::from(total_bases);

    for ascii in offset..=126u8 {
        let count = hist[ascii as usize];
        if count == 0 {
            continue;
        }
        let q = ascii - offset;
        if min_q.is_none() {
            min_q = Some(q);
        }
        max_q = Some(q);

        cum += u128::from(count);
        if median_q.is_none() && cum * 2 >= total_u128 {
            median_q = Some(q);
        }

        let contrib = u64::from(q).checked_mul(count).ok_or(Error::Overflow)?;
        sum_q = sum_q.checked_add(contrib).ok_or(Error::Overflow)?;
        if q >= 20 {
            q20_bases += count;
        }
        if q >= 30 {
            q30_bases += count;
        }
        q_histogram.push(QBin { q, count });
    }

    Ok(QualSummary {
        encoding: config.encoding,
        record_count,
        empty_record_count,
        total_bases,
        min_q,
        max_q,
        median_q,
        sum_q,
        q20_bases,
        q30_bases,
        q_histogram,
    })
}

/// Parse scientific configuration JSON for `moonwater.seq-qual`.
///
/// Requires `{"encoding":"phred33"|"phred64"}`; rejects unknown keys, duplicate
/// keys, nested values, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "config is missing required field `encoding`".to_string(),
        ));
    }

    let mut encoding: Option<Encoding> = None;

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect(':')?;
        p.skip_ws();
        match key.as_str() {
            "encoding" => {
                if encoding.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `encoding`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                encoding = Some(match val.as_str() {
                    "phred33" => Encoding::Phred33,
                    "phred64" => Encoding::Phred64,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported encoding `{other}`; expected `phred33` or `phred64`"
                        )));
                    }
                });
            }
            other => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config field `{other}`"
                )));
            }
        }
        p.skip_ws();
        match p.peek() {
            Some(',') => p.i += 1,
            Some('}') => {
                p.i += 1;
                break;
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "expected `,` or `}` in config object".to_string(),
                ));
            }
        }
    }

    p.skip_ws();
    if p.i != p.s.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing content after JSON object".to_string(),
        ));
    }

    let encoding =
        encoding.ok_or_else(|| Error::InvalidConfig("missing required `encoding`".to_string()))?;
    Ok(Config::new(encoding))
}

struct JsonParser<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> JsonParser<'a> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if matches!(c, ' ' | '\t' | '\n' | '\r') {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), Error> {
        match self.peek() {
            Some(c) if c == expected => {
                self.i += c.len_utf8();
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{expected}` in JSON config"
            ))),
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect('"')?;
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.i += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(esc) = self.peek() else {
                        return Err(Error::InvalidConfig("unterminated escape in JSON".into()));
                    };
                    self.i += esc.len_utf8();
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported JSON string escape".into(),
                            ));
                        }
                    }
                }
                c if (c as u32) < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".into(),
                    ));
                }
                c => out.push(c),
            }
        }
        Err(Error::InvalidConfig(
            "unterminated JSON string in config".to_string(),
        ))
    }
}
