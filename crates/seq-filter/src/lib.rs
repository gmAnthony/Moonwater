//! Moonwater Microtool: `moonwater.seq-filter`
//! Version: `0.1.0`
//! Contract: `specs/tools/seq-filter-v1.md` (Numerical profile: Exact)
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
//! use moonwater_seq_filter::{filter_sequences, Config, Format, Limits};
//!
//! let fasta: &[u8] = b">short\nACG\n>gapped\nGGCCNNNNNN\n>clean\nACGTACGT\n";
//! let config = Config {
//!     format: Format::Fasta,
//!     min_length: 5,
//!     max_length: Config::MAX_BOUND,
//!     max_n_bases: 2,
//!     line_width: 0,
//! };
//! let mut out = Vec::new();
//! let report = filter_sequences(fasta, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.records_read, 3);
//! assert_eq!(report.records_kept, 1);
//! assert_eq!(out, b">clean\nACGTACGT\n");
//! # Ok::<(), moonwater_seq_filter::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{BufRead, Write};
use std::num::NonZeroUsize;

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastaReader, FastaRecord, FastaWriter,
    FastqReader, FastqRecord, FastqWriter, LineWidth, ReaderLimits,
};

/// Input and output sequence format. Explicit scientific choice—never guessed.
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

/// Scientific configuration for `moonwater.seq-filter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub format: Format,
    /// Inclusive lower bound on sequence length.
    pub min_length: u64,
    /// Inclusive upper bound on sequence length (must be >= `min_length`).
    pub max_length: u64,
    /// Inclusive upper bound on case-insensitive `N`/`n` bases.
    pub max_n_bases: u64,
    /// FASTA sequence line wrap width (`0` = unwrapped; must be `0` for FASTQ).
    pub line_width: usize,
}

impl Config {
    /// Maximum declared bound for length and N-count parameters.
    pub const MAX_BOUND: u64 = 1_000_000_000;
    /// Maximum declared FASTA wrap width.
    pub const MAX_LINE_WIDTH: usize = 1_000_000;

    /// Validate scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.min_length > Self::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "minLength must be from 0 through {}",
                Self::MAX_BOUND
            )));
        }
        if self.max_length > Self::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "maxLength must be from 0 through {}",
                Self::MAX_BOUND
            )));
        }
        if self.max_length < self.min_length {
            return Err(Error::InvalidConfig(format!(
                "maxLength ({}) must be >= minLength ({})",
                self.max_length, self.min_length
            )));
        }
        if self.max_n_bases > Self::MAX_BOUND {
            return Err(Error::InvalidConfig(format!(
                "maxNBases must be from 0 through {}",
                Self::MAX_BOUND
            )));
        }
        if self.line_width > Self::MAX_LINE_WIDTH {
            return Err(Error::InvalidConfig(format!(
                "lineWidth must be from 0 through {}",
                Self::MAX_LINE_WIDTH
            )));
        }
        if self.format == Format::Fastq && self.line_width != 0 {
            return Err(Error::InvalidConfig(
                "lineWidth must be 0 when format is `fastq` (FASTQ is always four-line unwrapped)"
                    .to_string(),
            ));
        }
        Ok(())
    }

    fn fasta_line_width(&self) -> LineWidth {
        match NonZeroUsize::new(self.line_width) {
            Some(width) => LineWidth::Wrap(width),
            None => LineWidth::Unwrapped,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format: Format::Fasta,
            min_length: 0,
            max_length: Self::MAX_BOUND,
            max_n_bases: Self::MAX_BOUND,
            line_width: 0,
        }
    }
}

/// Execution limits (Article 4 & 6). Bound memory without changing scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single record by `moonwater-seqio`.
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

/// Exact accounting report returned alongside the filtered byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FilterReport {
    pub records_read: u64,
    pub records_kept: u64,
    pub records_dropped: u64,
    pub bases_kept: u64,
}

/// Structured error returned by `moonwater.seq-filter`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTA/FASTQ input, compressed input, or underlying I/O error.
    SeqIo(SeqIoError),
    /// Invalid scientific configuration.
    InvalidConfig(String),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            Error::SeqIo(err) if matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. })
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "{err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::InvalidConfig(_) => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

/// Evaluate exact length and case-insensitive `N`/`n` count predicates on one sequence.
#[inline]
pub fn keep_sequence(seq: &[u8], config: &Config) -> bool {
    let len = seq.len() as u64;
    if len < config.min_length || len > config.max_length {
        return false;
    }
    let mut n_bases: u64 = 0;
    for &byte in seq {
        if byte == b'N' || byte == b'n' {
            n_bases += 1;
            if n_bases > config.max_n_bases {
                return false;
            }
        }
    }
    true
}

/// Stream-filter plain-text FASTA or FASTQ records with O(1) record memory.
pub fn filter_sequences<R: BufRead, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<FilterReport, Error> {
    config.validate()?;
    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut report = FilterReport::default();

    match config.format {
        Format::Fasta => {
            let mut r = FastaReader::with_limits(reader, reader_limits);
            let mut w = FastaWriter::new(writer, config.fasta_line_width());
            let mut rec = FastaRecord::default();
            while r.read_record(&mut rec)? {
                report.records_read += 1;
                if keep_sequence(&rec.seq, config) {
                    w.write(&rec)?;
                    report.records_kept += 1;
                    report.bases_kept += rec.seq.len() as u64;
                } else {
                    report.records_dropped += 1;
                }
            }
            w.flush()?;
        }
        Format::Fastq => {
            let mut r = FastqReader::with_limits(reader, reader_limits);
            let mut w = FastqWriter::new(writer);
            let mut rec = FastqRecord::default();
            while r.read_record(&mut rec)? {
                report.records_read += 1;
                if keep_sequence(&rec.seq, config) {
                    w.write(&rec)?;
                    report.records_kept += 1;
                    report.bases_kept += rec.seq.len() as u64;
                } else {
                    report.records_dropped += 1;
                }
            }
            w.flush()?;
        }
    }

    Ok(report)
}

/// Parse scientific configuration JSON for `moonwater.seq-filter`.
///
/// Requires `format`, `minLength`, `maxLength`, `maxNBases`, and `lineWidth`.
/// Rejects unknown keys, duplicate keys, nested values, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "config is missing format, minLength, maxLength, maxNBases, and lineWidth".to_string(),
        ));
    }

    let mut format: Option<Format> = None;
    let mut min_length: Option<u64> = None;
    let mut max_length: Option<u64> = None;
    let mut max_n_bases: Option<u64> = None;
    let mut line_width: Option<usize> = None;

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
            "minLength" => {
                if min_length.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `minLength`".to_string(),
                    ));
                }
                min_length = Some(p.parse_u64()?);
            }
            "maxLength" => {
                if max_length.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `maxLength`".to_string(),
                    ));
                }
                max_length = Some(p.parse_u64()?);
            }
            "maxNBases" => {
                if max_n_bases.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `maxNBases`".to_string(),
                    ));
                }
                max_n_bases = Some(p.parse_u64()?);
            }
            "lineWidth" => {
                if line_width.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `lineWidth`".to_string(),
                    ));
                }
                let val = p.parse_u64()?;
                let width = usize::try_from(val)
                    .map_err(|_| Error::InvalidConfig("lineWidth exceeds usize".to_string()))?;
                line_width = Some(width);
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

    let config = Config {
        format: format
            .ok_or_else(|| Error::InvalidConfig("missing required field `format`".to_string()))?,
        min_length: min_length.ok_or_else(|| {
            Error::InvalidConfig("missing required field `minLength`".to_string())
        })?,
        max_length: max_length.ok_or_else(|| {
            Error::InvalidConfig("missing required field `maxLength`".to_string())
        })?,
        max_n_bases: max_n_bases.ok_or_else(|| {
            Error::InvalidConfig("missing required field `maxNBases`".to_string())
        })?,
        line_width: line_width.ok_or_else(|| {
            Error::InvalidConfig("missing required field `lineWidth`".to_string())
        })?,
    };
    config.validate()?;
    Ok(config)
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

    fn parse_u64(&mut self) -> Result<u64, Error> {
        self.skip_ws();
        match self.peek() {
            Some('{' | '[') => {
                return Err(Error::InvalidConfig(
                    "nested config values are not supported".to_string(),
                ));
            }
            Some('"') => return Err(Error::InvalidConfig("expected an integer".to_string())),
            _ => {}
        }
        let start = self.i;
        if self.peek() == Some('0') {
            self.bump();
            if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return Err(Error::InvalidConfig(
                    "leading zeros are not accepted".to_string(),
                ));
            }
        } else if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.bump();
            }
        } else {
            return Err(Error::InvalidConfig(
                "expected a non-negative integer".to_string(),
            ));
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E' | '+' | '-')) {
            return Err(Error::InvalidConfig(
                "only non-negative integers are accepted".to_string(),
            ));
        }
        let text = &self.s[start..self.i];
        text.parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("`{text}` exceeds u64")))
    }
}
