//! Moonwater Microtool: `moonwater.gff-to-bed`
//! Version: `1.0.0`
//! Contract: `specs/tools/gff-to-bed-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-gffio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `annotations` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `filtering`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_gff_to_bed::{gff_to_bed, Config, Format, Limits};
//!
//! let gff3 = concat!(
//!     "##gff-version 3\n",
//!     "chr1\tref\texon\t101\t200\t.\t+\t.\tID=ex1\n",
//!     "chr1\tref\tCDS\t121\t180\t50\t?\t0\tID=cds1\n",
//! );
//! let mut out = Vec::new();
//! let cfg = Config::new(Format::Gff3);
//! let summary = gff_to_bed(gff3.as_bytes(), &mut out, &cfg, &Limits::default())?;
//! assert_eq!(summary.records_read, 2);
//! assert_eq!(summary.records_written, 2);
//! assert_eq!(
//!     std::str::from_utf8(&out).unwrap(),
//!     "chr1\t100\t200\tex1\t0\t+\nchr1\t120\t180\tcds1\t50\t.\n"
//! );
//! # Ok::<(), moonwater_gff_to_bed::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, BufRead, Write};

pub use moonwater_gffio::Format;
use moonwater_gffio::{Error as GffIoError, GffReader, GffRecord, Limits as GffIoLimits};

/// Scientific configuration for `moonwater.gff-to-bed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Explicit annotation grammar (`Format::Gff3` or `Format::Gtf`).
    pub format: Format,
    /// Optional exact column-3 `feature_type` filter. Empty string retains all features.
    pub feature_type: String,
    /// Number of BED output columns: strictly `3` or `6` (default: `6`).
    pub bed_columns: u8,
    /// Column-9 attribute key used for BED6 column 4 (`name`). Default: `"ID"`.
    pub name_attribute: String,
}

impl Config {
    /// Construct a default BED6 projection config for `format` (all feature types, `nameAttribute = "ID"`).
    pub fn new(format: Format) -> Self {
        Self {
            format,
            feature_type: String::new(),
            bed_columns: 6,
            name_attribute: "ID".to_string(),
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Bound memory without changing
/// scientific results of valid inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single GFF/GTF input line.
    pub max_line_bytes: usize,
    /// Maximum number of input feature records processed.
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

/// Record accounting returned by [`gff_to_bed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConvertSummary {
    pub records_read: u64,
    pub records_written: u64,
}

/// Structured error returned by `moonwater.gff-to-bed`.
#[derive(Debug)]
pub enum Error {
    /// Malformed GFF3/GTF input, compressed input, limit exceeded in `gffio`, or reader I/O error.
    GffIo(GffIoError),
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// Output writer I/O error.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::GffIo(err) => err.is_limit(),
            Error::InvalidConfig(_) | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::GffIo(err) => write!(f, "{err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::GffIo(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::InvalidConfig(_) => None,
        }
    }
}

impl From<GffIoError> for Error {
    fn from(err: GffIoError) -> Self {
        Error::GffIo(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

/// Stream-project plain-text GFF3 or GTF annotations to canonical BED3 or BED6.
///
/// Time: `O(B)` where `B` = total input bytes.
/// Space: `O(L_max)` where `L_max` = largest single input line (bounded by `limits`).
pub fn gff_to_bed<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<ConvertSummary, Error> {
    if config.bed_columns != 3 && config.bed_columns != 6 {
        return Err(Error::InvalidConfig(format!(
            "unsupported bedColumns `{}`; expected `3` or `6`",
            config.bed_columns
        )));
    }

    let gff_limits = GffIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut gff_reader = GffReader::with_limits(reader, config.format, gff_limits);
    let mut record = GffRecord::default();
    let mut summary = ConvertSummary::default();

    while gff_reader.read_record(&mut record)? {
        summary.records_read += 1;
        if !config.feature_type.is_empty() && record.feature_type != config.feature_type {
            continue;
        }

        let bed_start = record.bed_start();
        let bed_end = record.bed_end();

        if config.bed_columns == 3 {
            writeln!(writer, "{}\t{}\t{}", record.seqid, bed_start, bed_end)?;
        } else {
            let extracted_name = if config.name_attribute.is_empty() {
                None
            } else {
                record
                    .attribute(&config.name_attribute)
                    .filter(|val| is_valid_bed_name(val))
            };
            let name = extracted_name.as_deref().unwrap_or(".");
            let score = if record.score == "." {
                "0"
            } else {
                record.score.as_str()
            };
            let strand = record.strand.as_bed6_str();
            writeln!(
                writer,
                "{}\t{}\t{}\t{}\t{}\t{}",
                record.seqid, bed_start, bed_end, name, score, strand
            )?;
        }
        summary.records_written += 1;
    }

    writer.flush()?;
    Ok(summary)
}

/// Returns `true` when `name` is safe for BED column 4: non-empty with no ASCII
/// whitespace (`' '`, `'\t'`, `'\r'`, `'\n'`, `'\x0c'`) or control bytes (`< 0x20`, `0x7F`).
fn is_valid_bed_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| !b.is_ascii_whitespace() && b >= 0x20 && b != 0x7F)
}

/// Parse scientific configuration JSON for `moonwater.gff-to-bed` v0.1.0.
///
/// Requires `format` (`"gff3"` or `"gtf"`), with optional `featureType` (default `""`),
/// `bedColumns` (default `6`, strictly `3` or `6`), and `nameAttribute` (default `"ID"`).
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
    let mut feature_type: Option<String> = None;
    let mut bed_columns: Option<u8> = None;
    let mut name_attribute: Option<String> = None;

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
            "featureType" => {
                if feature_type.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `featureType`".to_string(),
                    ));
                }
                feature_type = Some(p.parse_string()?);
            }
            "bedColumns" => {
                if bed_columns.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `bedColumns`".to_string(),
                    ));
                }
                let val = p.parse_u64()?;
                match val {
                    3 => bed_columns = Some(3),
                    6 => bed_columns = Some(6),
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported bedColumns `{other}`; expected `3` or `6`"
                        )));
                    }
                }
            }
            "nameAttribute" => {
                if name_attribute.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `nameAttribute`".to_string(),
                    ));
                }
                name_attribute = Some(p.parse_string()?);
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

    Ok(Config {
        format,
        feature_type: feature_type.unwrap_or_default(),
        bed_columns: bed_columns.unwrap_or(6),
        name_attribute: name_attribute.unwrap_or_else(|| "ID".to_string()),
    })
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

    fn parse_u64(&mut self) -> Result<u64, Error> {
        let start = self.i;
        if let Some('0') = self.peek() {
            self.bump();
            if matches!(self.peek(), Some('0'..='9')) {
                return Err(Error::InvalidConfig(
                    "leading zero not allowed in JSON integer".to_string(),
                ));
            }
        } else {
            while matches!(self.peek(), Some('0'..='9')) {
                self.bump();
            }
        }
        if self.i == start {
            return Err(Error::InvalidConfig(
                "expected unsigned integer".to_string(),
            ));
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err(Error::InvalidConfig(
                "expected integer, found floating-point number".to_string(),
            ));
        }
        self.s[start..self.i]
            .parse::<u64>()
            .map_err(|_| Error::InvalidConfig("integer out of range".to_string()))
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
