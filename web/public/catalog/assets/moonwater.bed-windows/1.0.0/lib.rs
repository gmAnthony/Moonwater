//! Moonwater Microtool: `moonwater.bed-windows`
//! Version: `1.0.0`
//! Contract: `specs/tools/bed-windows-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `genome` (materialize-index); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `expanding`, compute: `light`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bed_windows::{generate_windows, Config, Limits};
//!
//! let genome: &[u8] = b"chr1\t100\nchr2\t75\n";
//! let config = Config::with_options(50, 25, 1, false);
//! let mut out = Vec::new();
//! let report = generate_windows(genome, &mut out, &config, &Limits::default())?;
//! assert_eq!(
//!     out,
//!     b"chr1\t0\t50\nchr1\t25\t75\nchr1\t50\t100\nchr2\t0\t50\nchr2\t25\t75\n"
//! );
//! assert_eq!(report.genome_chroms, 2);
//! assert_eq!(report.windows_emitted, 5);
//! # Ok::<(), moonwater_bed_windows::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, BufRead, Read, Write};

use moonwater_bedio::{Genome, GenomeError, GenomeErrorKind, Limits as BedIoLimits};

/// Scientific configuration for `moonwater.bed-windows` v0.1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Target window size in base pairs (`>= 1`).
    pub window_size: u64,
    /// Step size in base pairs (`>= 1`). Defaults to `window_size`.
    pub step_size: u64,
    /// Minimum emitted window length (`1..=window_size`). Defaults to `1`.
    pub min_window_size: u64,
    /// Emit BED4 with 1-based per-contig `{chrom}_{idx}` name when `true`.
    pub emit_name: bool,
}

impl Config {
    /// Construct a contiguous non-overlapping tiling configuration with
    /// documented defaults (`step_size = window_size`, `min_window_size = 1`,
    /// `emit_name = false`).
    pub const fn new(window_size: u64) -> Self {
        Self {
            window_size,
            step_size: window_size,
            min_window_size: 1,
            emit_name: false,
        }
    }

    /// Construct a fully explicit configuration.
    pub const fn with_options(
        window_size: u64,
        step_size: u64,
        min_window_size: u64,
        emit_name: bool,
    ) -> Self {
        Self {
            window_size,
            step_size,
            min_window_size,
            emit_name,
        }
    }

    /// Validate all scientific configuration invariants fail-closed.
    pub fn validate(&self) -> Result<(), Error> {
        if self.window_size == 0 {
            return Err(Error::InvalidConfig(
                "`windowSize` must be an integer >= 1".to_string(),
            ));
        }
        if self.step_size == 0 {
            return Err(Error::InvalidConfig(
                "`stepSize` must be an integer >= 1".to_string(),
            ));
        }
        if self.min_window_size == 0 {
            return Err(Error::InvalidConfig(
                "`minWindowSize` must be an integer >= 1".to_string(),
            ));
        }
        if self.min_window_size > self.window_size {
            return Err(Error::InvalidConfig(format!(
                "`minWindowSize` ({}) cannot exceed `windowSize` ({})",
                self.min_window_size, self.window_size
            )));
        }
        Ok(())
    }
}

/// Execution limits (Constitution Articles 4 & 6).
///
/// Bound input size, genome contig count, line length, and generated output
/// size without altering valid scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single `genome` input line.
    pub max_line_bytes: usize,
    /// Maximum number of contigs allowed in `genome`.
    pub max_records: usize,
    /// Maximum total bytes read from `genome`.
    pub max_input_bytes: usize,
    /// Maximum total BED output bytes allowed.
    pub max_output_bytes: usize,
}

impl Limits {
    /// Default per-line byte limit (1 MiB).
    pub const DEFAULT_MAX_LINE_BYTES: usize = BedIoLimits::DEFAULT_MAX_LINE_BYTES;
    /// Default maximum contig count (50,000,000).
    pub const DEFAULT_MAX_RECORDS: usize = BedIoLimits::DEFAULT_MAX_RECORDS;
    /// Default maximum genome input size (256 MiB).
    pub const DEFAULT_MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;
    /// Default maximum BED output size (1 GiB).
    pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024 * 1024;

    pub const fn new(
        max_line_bytes: usize,
        max_records: usize,
        max_input_bytes: usize,
        max_output_bytes: usize,
    ) -> Self {
        Self {
            max_line_bytes,
            max_records,
            max_input_bytes,
            max_output_bytes,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(
            Self::DEFAULT_MAX_LINE_BYTES,
            Self::DEFAULT_MAX_RECORDS,
            Self::DEFAULT_MAX_INPUT_BYTES,
            Self::DEFAULT_MAX_OUTPUT_BYTES,
        )
    }
}

/// Exact accounting report returned alongside the BED3/BED4 window stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowsReport {
    pub genome_chroms: u64,
    pub windows_emitted: u64,
    pub bytes_written: u64,
}

/// Structured, PHI-safe error returned by `moonwater.bed-windows`.
#[derive(Debug)]
pub enum Error {
    /// Malformed, empty, duplicate-contig, zero-length, or compressed `genome` input.
    Genome(GenomeError),
    /// Invalid scientific configuration JSON or parameter relationship.
    InvalidConfig(String),
    /// Input `genome` stream exceeded [`Limits::max_input_bytes`].
    InputTooLarge { limit: usize },
    /// Generated BED output would exceed [`Limits::max_output_bytes`].
    OutputTooLarge { limit: usize },
    /// Underlying host I/O error while writing output.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::InputTooLarge { .. } | Error::OutputTooLarge { .. } => true,
            Error::Genome(err) => err.is_limit(),
            Error::InvalidConfig(_) | Error::Io(_) => false,
        }
    }

    /// Returns `true` when the failure was caused by a host I/O error.
    pub fn is_io(&self) -> bool {
        match self {
            Error::Io(_) => true,
            Error::Genome(err) => err.kind() == GenomeErrorKind::Io,
            Error::InvalidConfig(_)
            | Error::InputTooLarge { .. }
            | Error::OutputTooLarge { .. } => false,
        }
    }

    /// Returns `true` when the failure was caused by invalid configuration.
    pub fn is_config(&self) -> bool {
        matches!(self, Error::InvalidConfig(_))
    }

    /// Canonical machine-readable ADR-0010 / WASM ABI error kind string.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::InputTooLarge { .. } => "input_too_large",
            Error::OutputTooLarge { .. } => "output_too_large",
            Error::Io(_) => "io_error",
            Error::Genome(err) => match err.kind() {
                GenomeErrorKind::CompressedInput => "compressed_input",
                GenomeErrorKind::EmptyGenome => "empty_genome",
                GenomeErrorKind::TooFewFields { .. } => "too_few_fields",
                GenomeErrorKind::InvalidChrom => "invalid_chrom",
                GenomeErrorKind::InvalidSize => "invalid_chrom_size",
                GenomeErrorKind::DuplicateChrom => "duplicate_chrom",
                GenomeErrorKind::LineTooLong { .. } => "line_too_long",
                GenomeErrorKind::TooManyRecords { .. } => "too_many_records",
                GenomeErrorKind::Io => "io_error",
                _ => "input_error",
            },
        }
    }

    /// 1-based input line number when applicable.
    pub fn line(&self) -> Option<u64> {
        match self {
            Error::Genome(err) => err.line(),
            _ => None,
        }
    }

    /// 0-based contig record index when applicable.
    pub fn record_index(&self) -> Option<u64> {
        match self {
            Error::Genome(err) => err.record_index(),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Genome(err) => write!(f, "{err}"),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::InputTooLarge { limit } => {
                write!(
                    f,
                    "genome input exceeds max_input_bytes limit ({limit} bytes)"
                )
            }
            Error::OutputTooLarge { limit } => {
                write!(
                    f,
                    "generated windows exceed max_output_bytes limit ({limit} bytes)"
                )
            }
            Error::Io(err) => write!(f, "output I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Genome(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::InvalidConfig(_)
            | Error::InputTooLarge { .. }
            | Error::OutputTooLarge { .. } => None,
        }
    }
}

impl From<GenomeError> for Error {
    fn from(err: GenomeError) -> Self {
        Error::Genome(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

struct BoundedInputReader<'a, R> {
    inner: R,
    remaining: usize,
    exceeded: &'a mut bool,
}

impl<'a, R> BoundedInputReader<'a, R> {
    fn new(inner: R, max_bytes: usize, exceeded: &'a mut bool) -> Self {
        Self {
            inner,
            remaining: max_bytes,
            exceeded,
        }
    }
}

impl<R: BufRead> Read for BoundedInputReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let avail = self.fill_buf()?;
        if avail.is_empty() {
            return Ok(0);
        }
        let n = avail.len().min(buf.len());
        buf[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for BoundedInputReader<'_, R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let buf = self.inner.fill_buf()?;
        if buf.is_empty() {
            return Ok(buf);
        }
        if self.remaining == 0 {
            *self.exceeded = true;
            return Err(io::Error::other("genome input exceeds max_input_bytes"));
        }
        let take = buf.len().min(self.remaining);
        Ok(&buf[..take])
    }

    fn consume(&mut self, amt: usize) {
        self.remaining = self.remaining.saturating_sub(amt);
        self.inner.consume(amt);
    }
}

/// Exact number of emitted windows for a contig of length `len` under Decision 1A.
fn count_contig_windows(len: u64, config: &Config) -> u128 {
    let l = u128::from(len);
    let w = u128::from(config.window_size);
    let s = u128::from(config.step_size);
    let m = u128::from(config.min_window_size);
    if l <= w {
        return u128::from(l >= m);
    }
    let k_max = (l - w - 1) / s;
    let full = k_max + 1;
    let pos_last = (k_max + 1) * s;
    if pos_last < l && (l - pos_last) >= m {
        full + 1
    } else {
        full
    }
}

/// Exact base-10 ASCII digit count for `u64`.
#[inline]
const fn decimal_len(mut n: u64) -> usize {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

/// Format an unsigned 64-bit integer into `out` without heap allocation.
#[inline]
fn push_u64(out: &mut Vec<u8>, mut n: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
}

/// Pre-check exact output byte length against `limits.max_output_bytes` so that
/// exceeding `max_output_bytes` ALWAYS fails closed with 0 bytes written.
fn check_output_byte_budget(
    genome: &Genome,
    config: &Config,
    max_output_bytes: usize,
) -> Result<u64, Error> {
    let max_out_u128 = max_output_bytes as u128;

    // 1. O(G) analytical lower-bound check to reject adversarial inputs immediately
    //    (e.g., chr1\t1000000000000000 with windowSize=1).
    let mut min_total_bytes: u128 = 0;
    for (chrom, len) in genome.entries() {
        let count = count_contig_windows(*len, config);
        let min_line_bytes = if config.emit_name {
            // "{chrom}\t0\t1\t{chrom}_1\n"
            (chrom.len() as u128).saturating_mul(2).saturating_add(8)
        } else {
            // "{chrom}\t0\t1\n"
            (chrom.len() as u128).saturating_add(5)
        };
        min_total_bytes = min_total_bytes.saturating_add(count.saturating_mul(min_line_bytes));
        if min_total_bytes > max_out_u128 {
            return Err(Error::OutputTooLarge {
                limit: max_output_bytes,
            });
        }
    }

    // 2. Exact byte-accurate pre-pass bounded by O(max_output_bytes).
    let mut exact_bytes: usize = 0;
    for (chrom, len) in genome.entries() {
        let chrom_len = chrom.len();
        let len = *len;
        let mut pos: u64 = 0;
        let mut idx: u64 = 0;
        while pos < len {
            let end = pos.saturating_add(config.window_size).min(len);
            if end - pos >= config.min_window_size {
                idx += 1;
                let mut line_bytes = chrom_len + 1 + decimal_len(pos) + 1 + decimal_len(end) + 1;
                if config.emit_name {
                    line_bytes += 1 + chrom_len + 1 + decimal_len(idx);
                }
                exact_bytes = exact_bytes
                    .checked_add(line_bytes)
                    .ok_or(Error::OutputTooLarge {
                        limit: max_output_bytes,
                    })?;
                if exact_bytes > max_output_bytes {
                    return Err(Error::OutputTooLarge {
                        limit: max_output_bytes,
                    });
                }
            }
            if end == len {
                break;
            }
            pos = match pos.checked_add(config.step_size) {
                Some(next) => next,
                None => break,
            };
        }
    }

    Ok(exact_bytes as u64)
}

/// Partition every chromosome in a plain-text `.chrom.sizes` or `.fa.fai`
/// genome table into exact 0-based half-open BED3 (or BED4 when `emitName: true`)
/// genomic windows under Approved Decision 1A.
///
/// Strictly fail-closed: validates configuration, parses and validates the
/// entire `genome` stream, and verifies exact output byte count against
/// `limits.max_output_bytes` before writing a single byte to `writer`.
pub fn generate_windows<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<WindowsReport, Error> {
    config.validate()?;

    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut input_too_large = false;
    let genome = {
        let bounded = BoundedInputReader::new(reader, limits.max_input_bytes, &mut input_too_large);
        Genome::from_reader(bounded, bed_limits)
    };
    let genome = match genome {
        Ok(g) => g,
        Err(_) if input_too_large => {
            return Err(Error::InputTooLarge {
                limit: limits.max_input_bytes,
            });
        }
        Err(err) => return Err(Error::Genome(err)),
    };

    let expected_bytes = check_output_byte_budget(&genome, config, limits.max_output_bytes)?;

    let mut line_buf: Vec<u8> = Vec::with_capacity(128);
    let mut windows_emitted: u64 = 0;
    let mut bytes_written: u64 = 0;

    for (chrom, len) in genome.entries() {
        let chrom_bytes = chrom.as_bytes();
        let len = *len;
        let mut pos: u64 = 0;
        let mut idx: u64 = 0;
        while pos < len {
            let end = pos.saturating_add(config.window_size).min(len);
            if end - pos >= config.min_window_size {
                idx += 1;
                line_buf.clear();
                line_buf.extend_from_slice(chrom_bytes);
                line_buf.push(b'\t');
                push_u64(&mut line_buf, pos);
                line_buf.push(b'\t');
                push_u64(&mut line_buf, end);
                if config.emit_name {
                    line_buf.push(b'\t');
                    line_buf.extend_from_slice(chrom_bytes);
                    line_buf.push(b'_');
                    push_u64(&mut line_buf, idx);
                }
                line_buf.push(b'\n');
                writer.write_all(&line_buf)?;
                bytes_written += line_buf.len() as u64;
                windows_emitted += 1;
            }
            if end == len {
                break;
            }
            pos = match pos.checked_add(config.step_size) {
                Some(next) => next,
                None => break,
            };
        }
    }
    writer.flush()?;
    debug_assert_eq!(bytes_written, expected_bytes);

    Ok(WindowsReport {
        genome_chroms: genome.len() as u64,
        windows_emitted,
        bytes_written,
    })
}

/// Parse scientific configuration JSON for `moonwater.bed-windows` v0.1.0
/// (`schema.moonwater.bed-windows.v1`).
///
/// Requires explicit `"windowSize"` (`u64 >= 1`), with optional `"stepSize"`
/// (`u64 >= 1`, default `windowSize`), `"minWindowSize"` (`1..=windowSize`,
/// default `1`), and `"emitName"` (`bool`, default `false`).
/// Rejects missing required fields, unknown keys, duplicate keys, wrong JSON
/// types, zero/negative/non-integer numbers, integer overflow,
/// `minWindowSize > windowSize`, non-object JSON, invalid UTF-8, and trailing
/// bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut window_size: Option<u64> = None;
    let mut step_size: Option<u64> = None;
    let mut min_window_size: Option<u64> = None;
    let mut emit_name: Option<bool> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "windowSize" => {
                    if window_size.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `windowSize`".to_string(),
                        ));
                    }
                    window_size = Some(p.parse_u64("windowSize")?);
                }
                "stepSize" => {
                    if step_size.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `stepSize`".to_string()));
                    }
                    step_size = Some(p.parse_u64("stepSize")?);
                }
                "minWindowSize" => {
                    if min_window_size.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `minWindowSize`".to_string(),
                        ));
                    }
                    min_window_size = Some(p.parse_u64("minWindowSize")?);
                }
                "emitName" => {
                    if emit_name.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `emitName`".to_string()));
                    }
                    emit_name = Some(p.parse_bool("emitName")?);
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

    let window_size = window_size.ok_or_else(|| {
        Error::InvalidConfig("missing required config key `windowSize`".to_string())
    })?;
    let config = Config::with_options(
        window_size,
        step_size.unwrap_or(window_size),
        min_window_size.unwrap_or(1),
        emit_name.unwrap_or(false),
    );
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

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be a positive integer >= 1"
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
                    "`{field}` must be a positive integer >= 1"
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
