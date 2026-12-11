//! Moonwater Microtool: `moonwater.bed-sample`
//! Version: `0.1.0`
//! Contract: `specs/tools/bed-sample-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` (internal, 0 external dependencies)
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bed_sample::{sample_intervals, Config, Limits, Order, WhenFewer};
//!
//! let input: &[u8] = concat!(
//!     "chr1\t100\t200\tGAIN\tP001\n",
//!     "chr1\t300\t450\tNEUTRAL\tP002\n",
//!     "chr2\t50\t125\tLOSS\tP003\n",
//!     "chr2\t500\t600\tNEUTRAL\tP004\n",
//! )
//! .as_bytes();
//! let config = Config::with_options(2, 42, Order::Input, WhenFewer::KeepAll);
//! let mut out = Vec::new();
//! let report = sample_intervals(input, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.records_read, 4);
//! assert_eq!(report.records_emitted, 2);
//! assert_eq!(out.iter().filter(|&&b| b == b'\n').count(), 2);
//! # Ok::<(), moonwater_bed_sample::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, BufRead, Write};

use moonwater_bedio::{BedReader, BedRecord, Error as BedIoError, Limits as BedIoLimits};

/// Output ordering policy for sampled BED3+ intervals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    /// Emit surviving records in their original ascending input record order.
    #[default]
    Input,
    /// Emit surviving records in canonical Fisher-Yates shuffled order using the
    /// continued `SplitMix64` stream after sorting by original input index.
    Shuffled,
}

impl Order {
    pub const fn as_str(self) -> &'static str {
        match self {
            Order::Input => "input",
            Order::Shuffled => "shuffled",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "input" => Ok(Order::Input),
            "shuffled" => Ok(Order::Shuffled),
            other => Err(Error::InvalidConfig(format!(
                "invalid order `{other}` (expected `input` or `shuffled`)"
            ))),
        }
    }
}

/// Policy when the input stream contains fewer valid BED records than `sampleSize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhenFewer {
    /// Return all available records according to `order`.
    #[default]
    KeepAll,
    /// Fail closed with [`Error::InsufficientRecords`] and emit 0 output bytes.
    Reject,
}

impl WhenFewer {
    pub const fn as_str(self) -> &'static str {
        match self {
            WhenFewer::KeepAll => "keep_all",
            WhenFewer::Reject => "reject",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "keep_all" => Ok(WhenFewer::KeepAll),
            "reject" => Ok(WhenFewer::Reject),
            other => Err(Error::InvalidConfig(format!(
                "invalid whenFewer `{other}` (expected `keep_all` or `reject`)"
            ))),
        }
    }
}

/// Scientific configuration for `moonwater.bed-sample` v0.1.0.
///
/// Both `sample_size` and `seed` are required explicit choices (zero ambient
/// randomness and zero hidden defaults, Constitution Article 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Exact target number of BED3+ records to sample without replacement (`>= 0`).
    pub sample_size: u64,
    /// Explicit unsigned 64-bit `SplitMix64` PRNG seed.
    pub seed: u64,
    /// Output record ordering (`input` or `shuffled`).
    pub order: Order,
    /// Short-input policy (`keep_all` or `reject`).
    pub when_fewer: WhenFewer,
}

impl Config {
    /// Construct a configuration with explicit `sample_size` and `seed` and
    /// documented defaults (`order = Input`, `when_fewer = KeepAll`).
    pub const fn new(sample_size: u64, seed: u64) -> Self {
        Self {
            sample_size,
            seed,
            order: Order::Input,
            when_fewer: WhenFewer::KeepAll,
        }
    }

    /// Construct a fully explicit configuration.
    pub const fn with_options(
        sample_size: u64,
        seed: u64,
        order: Order,
        when_fewer: WhenFewer,
    ) -> Self {
        Self {
            sample_size,
            seed,
            order,
            when_fewer,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6).
///
/// Bound memory and stream length without altering valid scientific outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single input line.
    pub max_line_bytes: usize,
    /// Maximum total valid BED records read from the input stream.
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

/// Exact accounting report returned alongside the sampled BED3+ byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SampleReport {
    pub records_read: u64,
    pub records_emitted: u64,
}

/// Structured, PHI-safe error returned by `moonwater.bed-sample`.
///
/// Never echoes BED4+ annotation payloads or unvalidated raw column text.
#[derive(Debug)]
pub enum Error {
    /// Malformed or compressed BED3+ input, line/record limit violation, or reader I/O error.
    BedIo(BedIoError),
    /// Input had fewer valid BED records than `sampleSize` under `whenFewer: "reject"`.
    InsufficientRecords { requested: u64, available: u64 },
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// Host I/O error while writing sampled output.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::BedIo(err) => err.is_limit(),
            Error::InsufficientRecords { .. } | Error::InvalidConfig(_) | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BedIo(err) => write!(f, "{err}"),
            Error::InsufficientRecords {
                requested,
                available,
            } => write!(
                f,
                "insufficient records: requested sampleSize {requested} but input contains only {available} valid BED record(s)"
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Io(err) => write!(f, "output I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::BedIo(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::InsufficientRecords { .. } | Error::InvalidConfig(_) => None,
        }
    }
}

impl From<BedIoError> for Error {
    fn from(err: BedIoError) -> Self {
        Error::BedIo(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

/// Exact bit-for-bit 64-bit SplitMix64 PRNG (`specs/tools/bed-sample-v1.md` §4.1).
///
/// Identical to `moonwater_redact::SplitMix64`, extended with Lemire's exact
/// unbiased 128-bit bounded integer draw (`next_bounded`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// Initialize SplitMix64 with an explicit 64-bit seed.
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Advance the generator and return the next 64-bit pseudorandom word.
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Return an exact unbiased uniform integer in `0..bound` using Lemire's
    /// 128-bit multiply-high rejection method (ACM TOMACS 2019, Algorithm 5).
    ///
    /// # Panics
    /// Panics if `bound == 0`.
    #[inline]
    pub fn next_bounded(&mut self, bound: u64) -> u64 {
        assert!(bound > 0, "next_bounded requires bound > 0");
        let mut x = self.next_u64();
        let mut m = u128::from(x) * u128::from(bound);
        let mut l = m as u64;
        if l < bound {
            let t = bound.wrapping_neg() % bound;
            while l < t {
                x = self.next_u64();
                m = u128::from(x) * u128::from(bound);
                l = m as u64;
            }
        }
        (m >> 64) as u64
    }
}

/// Deterministically sample `config.sample_size` plain-text BED3+ records
/// without replacement in a single pass using Algorithm R and `SplitMix64`,
/// preserving all BED3+ columns verbatim.
///
/// Time: `O(B + K log K)` where `K = min(N, sampleSize)`.
/// Space: `O(K * L_max)` (`O(L_max)` when `sampleSize == 0`).
pub fn sample_intervals<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<SampleReport, Error> {
    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
    let mut bed = BedReader::with_limits(reader, bed_limits);
    let mut record = BedRecord::default();
    let mut rng = SplitMix64::new(config.seed);
    let mut reservoir: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut total_records: u64 = 0;

    while bed.read_record(&mut record)? {
        let i = total_records;
        if config.sample_size > 0 {
            if i < config.sample_size {
                reservoir.push((i, bed.current_line().to_vec()));
            } else {
                let j = rng.next_bounded(i + 1);
                if j < config.sample_size {
                    reservoir[j as usize] = (i, bed.current_line().to_vec());
                }
            }
        }
        total_records += 1;
    }

    if config.when_fewer == WhenFewer::Reject && total_records < config.sample_size {
        return Err(Error::InsufficientRecords {
            requested: config.sample_size,
            available: total_records,
        });
    }

    // Canonical input-order sort by distinct 0-based input record index.
    reservoir.sort_unstable_by_key(|(idx, _)| *idx);

    if config.order == Order::Shuffled && reservoir.len() > 1 {
        for idx in (1..reservoir.len()).rev() {
            let swap_idx = rng.next_bounded((idx as u64) + 1) as usize;
            reservoir.swap(idx, swap_idx);
        }
    }

    let records_emitted = reservoir.len() as u64;
    for (_, line) in &reservoir {
        writer.write_all(line)?;
        writer.write_all(b"\n")?;
    }
    writer.flush()?;

    Ok(SampleReport {
        records_read: total_records,
        records_emitted,
    })
}

/// Parse scientific configuration JSON for `moonwater.bed-sample` v0.1.0.
///
/// Requires explicit `"sampleSize"` (`u64 >= 0`) and `"seed"` (`u64`), with
/// optional `"order"` (`"input"` | `"shuffled"`, default `"input"`) and
/// `"whenFewer"` (`"keep_all"` | `"reject"`, default `"keep_all"`).
/// Rejects missing required fields, unknown keys, duplicate keys, wrong JSON
/// types, negative/non-integer numbers, integer overflow, non-object JSON,
/// invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut sample_size: Option<u64> = None;
    let mut seed: Option<u64> = None;
    let mut order: Option<Order> = None;
    let mut when_fewer: Option<WhenFewer> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "sampleSize" => {
                    if sample_size.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `sampleSize`".to_string(),
                        ));
                    }
                    sample_size = Some(p.parse_u64("sampleSize")?);
                }
                "seed" => {
                    if seed.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `seed`".to_string()));
                    }
                    seed = Some(p.parse_u64("seed")?);
                }
                "order" => {
                    if order.is_some() {
                        return Err(Error::InvalidConfig("duplicate key `order`".to_string()));
                    }
                    let raw = p.parse_string()?;
                    order = Some(Order::parse(&raw)?);
                }
                "whenFewer" => {
                    if when_fewer.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `whenFewer`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    when_fewer = Some(WhenFewer::parse(&raw)?);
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

    let sample_size = sample_size.ok_or_else(|| {
        Error::InvalidConfig("missing required config key `sampleSize`".to_string())
    })?;
    let seed =
        seed.ok_or_else(|| Error::InvalidConfig("missing required config key `seed`".to_string()))?;

    Ok(Config::with_options(
        sample_size,
        seed,
        order.unwrap_or_default(),
        when_fewer.unwrap_or_default(),
    ))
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

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be a non-negative integer"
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
                    "`{field}` must be a non-negative integer"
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
