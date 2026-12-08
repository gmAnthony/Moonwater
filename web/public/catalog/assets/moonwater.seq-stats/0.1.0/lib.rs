//! Moonwater Microtool: `moonwater.seq-stats`
//! Version: `0.1.0`
//! Contract: `specs/tools/seq-stats-v1.md` (Numerical profile: Exact)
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
//! use moonwater_seq_stats::{compute_stats, Config, Format, Limits};
//!
//! let fasta: &[u8] = b">chr1\nGGCCNN\n>chr2\nACGT\n";
//! let stats = compute_stats(fasta, &Config::new(Format::Fasta), &Limits::default())?;
//! assert_eq!(stats.record_count, 2);
//! assert_eq!(stats.total_bases, 10);
//! assert_eq!(stats.n50, Some(6));
//! assert_eq!(stats.l50, Some(1));
//! assert_eq!(stats.gc_bases, 6);
//! assert_eq!(stats.called_bases, 8);
//! # Ok::<(), moonwater_seq_stats::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt::{self, Write as _};
use std::io::BufRead;

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastaReader, FastaRecord, FastqReader,
    FastqRecord, ReaderLimits,
};

/// Input sequence format. Explicit scientific choice—never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Fasta,
    Fastq,
}

impl Format {
    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Fasta => "fasta",
            Format::Fastq => "fastq",
        }
    }
}

/// Scientific configuration for `moonwater.seq-stats`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub format: Format,
}

impl Config {
    pub const fn new(format: Format) -> Self {
        Self { format }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::new(Format::Fasta)
    }
}

/// Execution limits (Article 4 & 6). These bound memory and arithmetic; they
/// never alter the scientific result of an accepted input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single record by `moonwater-seqio`.
    pub max_record_bytes: usize,
    /// Maximum number of sequence lengths stored for exact N50/L50 computation.
    pub max_records: usize,
}

impl Limits {
    /// Default record cap (50 million records ≈ 400 MiB for `Vec<u64>`).
    pub const DEFAULT_MAX_RECORDS: usize = 50_000_000;

    pub const fn new(max_record_bytes: usize, max_records: usize) -> Self {
        Self {
            max_record_bytes,
            max_records,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(
            ReaderLimits::DEFAULT_MAX_RECORD_BYTES,
            Self::DEFAULT_MAX_RECORDS,
        )
    }
}

/// Exact case-insensitive base composition counts across all sequence bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BaseCounts {
    pub a: u64,
    pub c: u64,
    pub g: u64,
    pub t: u64,
    pub u: u64,
    pub n: u64,
    /// All other printable ASCII sequence bytes (`0x21..=0x7E`), e.g. IUPAC
    /// ambiguity codes (`R`, `Y`, `S`, `W`, `K`, `M`, etc.) or gap symbols.
    pub other: u64,
}

impl BaseCounts {
    /// Collapse a 256-entry byte histogram into exact case-insensitive counts.
    fn from_histogram(hist: &[u64; 256], total_bases: u64) -> Self {
        let a = hist[b'A' as usize] + hist[b'a' as usize];
        let c = hist[b'C' as usize] + hist[b'c' as usize];
        let g = hist[b'G' as usize] + hist[b'g' as usize];
        let t = hist[b'T' as usize] + hist[b't' as usize];
        let u = hist[b'U' as usize] + hist[b'u' as usize];
        let n = hist[b'N' as usize] + hist[b'n' as usize];
        let known = a + c + g + t + u + n;
        Self {
            a,
            c,
            g,
            t,
            u,
            n,
            other: total_bases - known,
        }
    }

    /// Exact sum `g + c`.
    pub const fn gc_bases(&self) -> u64 {
        self.g + self.c
    }

    /// Exact sum `a + c + g + t + u` (called canonical nucleotide bases).
    pub const fn called_bases(&self) -> u64 {
        self.a + self.c + self.g + self.t + self.u
    }
}

/// Exact summary statistics produced by `moonwater.seq-stats`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stats {
    pub record_count: u64,
    pub empty_record_count: u64,
    pub total_bases: u64,
    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    pub n50: Option<u64>,
    pub l50: Option<u64>,
    pub gc_bases: u64,
    pub called_bases: u64,
    pub base_counts: BaseCounts,
}

impl Stats {
    /// Derived mean sequence length (`total_bases / record_count`), or `None`
    /// when `record_count == 0`.
    pub fn mean_length(&self) -> Option<f64> {
        if self.record_count == 0 {
            None
        } else {
            Some(self.total_bases as f64 / self.record_count as f64)
        }
    }

    /// Derived GC fraction over all bases (`gc_bases / total_bases`), matching
    /// `seqkit stats`'s denominator. Returns `None` when `total_bases == 0`.
    pub fn gc_fraction_total(&self) -> Option<f64> {
        if self.total_bases == 0 {
            None
        } else {
            Some(self.gc_bases as f64 / self.total_bases as f64)
        }
    }

    /// Derived GC fraction over called canonical bases (`gc_bases / called_bases`),
    /// excluding `N` and `other`. Returns `None` when `called_bases == 0`.
    pub fn gc_fraction_called(&self) -> Option<f64> {
        if self.called_bases == 0 {
            None
        } else {
            Some(self.gc_bases as f64 / self.called_bases as f64)
        }
    }

    /// Render the exact canonical JSON output (keys sorted lexicographically,
    /// no insignificant whitespace).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::with_capacity(256);
        let b = &self.base_counts;
        let _ = write!(
            out,
            "{{\"baseCounts\":{{\"a\":{},\"c\":{},\"g\":{},\"n\":{},\"other\":{},\"t\":{},\"u\":{}}},\"calledBases\":{},\"emptyRecordCount\":{},\"gcBases\":{},\"l50\":{},\"maxLength\":{},\"minLength\":{},\"n50\":{},\"recordCount\":{},\"totalBases\":{}}}",
            b.a,
            b.c,
            b.g,
            b.n,
            b.other,
            b.t,
            b.u,
            self.called_bases,
            self.empty_record_count,
            self.gc_bases,
            opt_u64_json(self.l50),
            opt_u64_json(self.max_length),
            opt_u64_json(self.min_length),
            opt_u64_json(self.n50),
            self.record_count,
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

/// Structured error returned by `moonwater.seq-stats`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTA/FASTQ input, compressed input, or underlying I/O error.
    SeqIo(SeqIoError),
    /// Invalid scientific configuration JSON.
    InvalidConfig(String),
    /// Record count exceeded `Limits::max_records`.
    TooManyRecords { limit: usize },
    /// Cumulative base count overflowed `u64`.
    LengthOverflow,
}

impl Error {
    /// Returns `true` when the error was caused by an execution resource or
    /// arithmetic limit rather than malformed scientific input.
    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            Error::TooManyRecords { .. } | Error::LengthOverflow | Error::SeqIo(_)
        ) && match self {
            Error::SeqIo(err) => matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. }),
            _ => true,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "{err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::TooManyRecords { limit } => {
                write!(f, "record count exceeds execution limit ({limit})")
            }
            Error::LengthOverflow => write!(f, "total base count overflowed u64"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            _ => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

struct Accumulator {
    record_count: u64,
    empty_record_count: u64,
    total_bases: u64,
    min_length: Option<u64>,
    max_length: Option<u64>,
    hist: [u64; 256],
    lengths: Vec<u64>,
    max_records: usize,
}

impl Accumulator {
    fn new(max_records: usize) -> Self {
        Self {
            record_count: 0,
            empty_record_count: 0,
            total_bases: 0,
            min_length: None,
            max_length: None,
            hist: [0u64; 256],
            lengths: Vec::new(),
            max_records,
        }
    }

    fn push(&mut self, seq: &[u8]) -> Result<(), Error> {
        if self.lengths.len() >= self.max_records {
            return Err(Error::TooManyRecords {
                limit: self.max_records,
            });
        }
        let len = seq.len() as u64;
        self.total_bases = self
            .total_bases
            .checked_add(len)
            .ok_or(Error::LengthOverflow)?;
        self.record_count += 1;
        if len == 0 {
            self.empty_record_count += 1;
        }
        self.min_length = Some(self.min_length.map_or(len, |m| m.min(len)));
        self.max_length = Some(self.max_length.map_or(len, |m| m.max(len)));
        for &byte in seq {
            self.hist[byte as usize] += 1;
        }
        self.lengths.push(len);
        Ok(())
    }

    fn finish(mut self) -> Stats {
        let (n50, l50) = compute_n50_l50(&mut self.lengths, self.total_bases);
        let base_counts = BaseCounts::from_histogram(&self.hist, self.total_bases);
        let gc_bases = base_counts.gc_bases();
        let called_bases = base_counts.called_bases();
        Stats {
            record_count: self.record_count,
            empty_record_count: self.empty_record_count,
            total_bases: self.total_bases,
            min_length: self.min_length,
            max_length: self.max_length,
            n50,
            l50,
            gc_bases,
            called_bases,
            base_counts,
        }
    }
}

/// Exact integer N50 and L50: sort lengths descending and pick the smallest
/// prefix covering at least half of `total_bases` (`2 * cum >= total_bases`).
fn compute_n50_l50(lengths: &mut [u64], total_bases: u64) -> (Option<u64>, Option<u64>) {
    if total_bases == 0 {
        return (None, None);
    }
    lengths.sort_unstable_by(|a, b| b.cmp(a));
    let total = u128::from(total_bases);
    let mut cum: u128 = 0;
    for (idx, &len) in lengths.iter().enumerate() {
        cum += u128::from(len);
        if cum * 2 >= total {
            return (Some(len), Some((idx as u64) + 1));
        }
    }
    unreachable!("sum of lengths equals total_bases > 0")
}

/// Compute exact summary statistics over a buffered plain-text FASTA or FASTQ stream.
pub fn compute_stats<R: BufRead>(
    reader: R,
    config: &Config,
    limits: &Limits,
) -> Result<Stats, Error> {
    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut acc = Accumulator::new(limits.max_records);

    match config.format {
        Format::Fasta => {
            let mut r = FastaReader::with_limits(reader, reader_limits);
            let mut rec = FastaRecord::default();
            while r.read_record(&mut rec)? {
                acc.push(&rec.seq)?;
            }
        }
        Format::Fastq => {
            let mut r = FastqReader::with_limits(reader, reader_limits);
            let mut rec = FastqRecord::default();
            while r.read_record(&mut rec)? {
                acc.push(&rec.seq)?;
            }
        }
    }

    Ok(acc.finish())
}

/// Parse scientific configuration JSON (`{"format":"fasta"}` or `{"format":"fastq"}`).
///
/// Rejects unknown keys, missing `format`, duplicate keys, nested values,
/// non-UTF-8 bytes, and trailing data.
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
                format = Some(match val.as_str() {
                    "fasta" => Format::Fasta,
                    "fastq" => Format::Fastq,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported format `{other}`; expected `fasta` or `fastq`"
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
            Some(',') => {
                p.bump();
            }
            Some('}') => {
                p.bump();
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
            "unexpected trailing data after config object".to_string(),
        ));
    }

    Ok(Config {
        format: format
            .ok_or_else(|| Error::InvalidConfig("missing required field `format`".to_string()))?,
    })
}

struct JsonParser<'a> {
    s: &'a str,
    i: usize,
}

impl JsonParser<'_> {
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
            Some(ch) if ch == expected => Ok(()),
            _ => Err(Error::InvalidConfig(format!("expected `{expected}`"))),
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        if matches!(self.peek(), Some('{' | '[')) {
            return Err(Error::InvalidConfig(
                "nested config values are not supported".to_string(),
            ));
        }
        if self.bump() != Some('"') {
            return Err(Error::InvalidConfig("expected a JSON string".to_string()));
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                Some('"') => return Ok(out),
                Some('\\') => {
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
                        _ => {
                            return Err(Error::InvalidConfig(format!(
                                "unsupported string escape `\\{esc}`"
                            )));
                        }
                    }
                }
                Some(ch) if (ch as u32) < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                Some(ch) => out.push(ch),
                None => {
                    return Err(Error::InvalidConfig("unterminated JSON string".to_string()));
                }
            }
        }
    }
}
