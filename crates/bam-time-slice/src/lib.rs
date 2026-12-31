//! Deterministic streaming SAMv1 §4.2 BAM read start-time (`st:Z:`) window slicer (`moonwater.bam-time-slice`).
//!
//! Tool ID: `moonwater.bam-time-slice`
//! Version: `0.1.0`
//! Contract: `specs/tools/bam-time-slice-v1.md` (ADR-0036)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter (Constitution Article 10, ADR-0036
//! reusing ADR-0004/ADR-0012 `moonwater-bamio` pure-Rust `flate2` / `miniz_oxide` + `crc32fast`).
//! Data-flow: `O(1)-streaming`; inputs `alignments` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `filtering`, compute: `heavy`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//! Provenance notice: upstream Moonwater conformance evidence applies only to the
//! unmodified `0.1.0` source. If you copy and edit this file, update this header
//! and re-validate against your own tests.
//!
//! Scientific validation: `not-provided`.
//!
//! ```
//! use moonwater_bam_time_slice::{slice_to_vec, Config, Limits, Mode, BGZF_EOF_BLOCK};
//! use moonwater_bamio::{BamWriter, ReferenceSeq};
//!
//! let refs = vec![ReferenceSeq { name: "chr1".to_string(), length: 100 }];
//! let header = b"@HD\tVN:1.6\n@RG\tID:rg1\tDT:2026-01-01T00:00:00Z\n";
//! let bam = BamWriter::new(Vec::new(), header, &refs, 6).unwrap().finish().unwrap();
//! let cfg = Config {
//!     mode: Mode::ElapsedSeconds,
//!     max_elapsed_seconds: Some(900),
//!     ..Config::default()
//! };
//! let sliced = slice_to_vec(bam.as_slice(), &cfg, Limits::default()).unwrap();
//! assert!(sliced.ends_with(&BGZF_EOF_BLOCK));
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{Read, Write};

use moonwater_bamio::{
    AuxValue, BamError, BamHeader, BamReader, BamRecordBuf, BamWriter, PushBamDecoder,
    PushBamError, DEFAULT_COMPRESSION_LEVEL, MAX_COMPRESSION_LEVEL,
};

pub use moonwater_bamio::{
    Limits, BGZF_EOF_BLOCK, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES,
    DEFAULT_MAX_REFERENCES, DEFAULT_MAX_REF_NAME_BYTES,
};

const NANOS_PER_SEC: i128 = 1_000_000_000;

/// Time-window specification mode for `moonwater.bam-time-slice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Half-open window `[runStartUtc + minElapsedSeconds, runStartUtc + maxElapsedSeconds)`.
    #[default]
    ElapsedSeconds,
    /// Half-open UTC window `[startUtc, endUtc)`.
    UtcWindow,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Mode::ElapsedSeconds => "elapsed_seconds",
            Mode::UtcWindow => "utc_window",
        }
    }

    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "elapsed_seconds" => Some(Mode::ElapsedSeconds),
            "utc_window" => Some(Mode::UtcWindow),
            _ => None,
        }
    }
}

/// Policy when a BAM record lacks an `st:Z:` start-time auxiliary tag (ADR-0036 §4 Decision #2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MissingTagPolicy {
    /// Fail closed with exit code `2` (`missing_st_tag`).
    #[default]
    Reject,
    /// Drop records lacking `st:Z:`.
    Drop,
    /// Keep records lacking `st:Z:` unconditionally.
    Keep,
}

impl MissingTagPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            MissingTagPolicy::Reject => "reject",
            MissingTagPolicy::Drop => "drop",
            MissingTagPolicy::Keep => "keep",
        }
    }

    pub fn from_config_str(s: &str) -> Option<Self> {
        match s {
            "reject" => Some(MissingTagPolicy::Reject),
            "drop" => Some(MissingTagPolicy::Drop),
            "keep" => Some(MissingTagPolicy::Keep),
            _ => None,
        }
    }
}

/// Explicit scientific configuration for `moonwater.bam-time-slice` v0.1.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Time-window evaluation mode (`"elapsed_seconds"` default, or `"utc_window"`).
    pub mode: Mode,
    /// Optional explicit RFC 3339 run start timestamp for `elapsed_seconds` mode.
    /// When `None`, resolved strictly from unique `@RG DT:` header entries (ADR-0036 §4 Decision #1).
    pub run_start_utc: Option<String>,
    /// Inclusive lower elapsed seconds bound in `elapsed_seconds` mode (default `0`).
    pub min_elapsed_seconds: u64,
    /// Optional exclusive upper elapsed seconds bound in `elapsed_seconds` mode (`None` = unbounded).
    pub max_elapsed_seconds: Option<u64>,
    /// Optional inclusive UTC lower bound in `utc_window` mode (`None` = unbounded).
    pub start_utc: Option<String>,
    /// Optional exclusive UTC upper bound in `utc_window` mode (`None` = unbounded).
    pub end_utc: Option<String>,
    /// Policy for BAM records lacking an `st:Z:` tag (default `Reject`).
    pub missing_tag_policy: MissingTagPolicy,
    /// Output BGZF DEFLATE compression level in `0..=9` (default `6`, ADR-0029).
    pub compression_level: u32,
    /// Require trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK` on input (default `false`).
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::ElapsedSeconds,
            run_start_utc: None,
            min_elapsed_seconds: 0,
            max_elapsed_seconds: None,
            start_utc: None,
            end_utc: None,
            missing_tag_policy: MissingTagPolicy::Reject,
            compression_level: DEFAULT_COMPRESSION_LEVEL,
            require_bgzf_eof: false,
        }
    }
}

impl Config {
    /// Validate all configuration invariants and pre-parse configured timestamps.
    pub fn validate(&self) -> Result<(), Error> {
        let _ = self.validate_and_prepare()?;
        Ok(())
    }

    fn validate_and_prepare(&self) -> Result<PreparedConfig, Error> {
        if self.compression_level > MAX_COMPRESSION_LEVEL {
            return Err(Error::InvalidConfig(format!(
                "compressionLevel {} out of range; expected integer in 0..=9",
                self.compression_level
            )));
        }
        match self.mode {
            Mode::ElapsedSeconds => {
                if self.start_utc.is_some() || self.end_utc.is_some() {
                    return Err(Error::InvalidConfig(
                        "`startUtc` and `endUtc` are only valid when `mode` is \"utc_window\""
                            .to_string(),
                    ));
                }
                if let Some(max_s) = self.max_elapsed_seconds {
                    if self.min_elapsed_seconds >= max_s {
                        return Err(Error::InvalidConfig(format!(
                            "minElapsedSeconds ({}) must be strictly less than maxElapsedSeconds ({max_s})",
                            self.min_elapsed_seconds
                        )));
                    }
                }
                let run_start_ns = match &self.run_start_utc {
                    Some(ts) => Some(parse_rfc3339_nanos(ts.as_bytes()).ok_or_else(|| {
                        Error::InvalidConfig(
                            "`runStartUtc` must be a valid RFC 3339 timestamp with explicit UTC/offset"
                                .to_string(),
                        )
                    })?),
                    None => None,
                };
                Ok(PreparedConfig {
                    mode: Mode::ElapsedSeconds,
                    run_start_ns,
                    min_elapsed_seconds: self.min_elapsed_seconds,
                    max_elapsed_seconds: self.max_elapsed_seconds,
                    start_utc_ns: None,
                    end_utc_ns: None,
                })
            }
            Mode::UtcWindow => {
                if self.run_start_utc.is_some()
                    || self.max_elapsed_seconds.is_some()
                    || self.min_elapsed_seconds != 0
                {
                    return Err(Error::InvalidConfig(
                        "`runStartUtc`, `minElapsedSeconds`, and `maxElapsedSeconds` are only valid when `mode` is \"elapsed_seconds\""
                            .to_string(),
                    ));
                }
                let start_utc_ns = match &self.start_utc {
                    Some(ts) => Some(parse_rfc3339_nanos(ts.as_bytes()).ok_or_else(|| {
                        Error::InvalidConfig(
                            "`startUtc` must be a valid RFC 3339 timestamp with explicit UTC/offset"
                                .to_string(),
                        )
                    })?),
                    None => None,
                };
                let end_utc_ns = match &self.end_utc {
                    Some(ts) => Some(parse_rfc3339_nanos(ts.as_bytes()).ok_or_else(|| {
                        Error::InvalidConfig(
                            "`endUtc` must be a valid RFC 3339 timestamp with explicit UTC/offset"
                                .to_string(),
                        )
                    })?),
                    None => None,
                };
                if let (Some(lo), Some(hi)) = (start_utc_ns, end_utc_ns) {
                    if lo >= hi {
                        return Err(Error::InvalidConfig(
                            "`startUtc` must be strictly earlier than `endUtc`".to_string(),
                        ));
                    }
                }
                Ok(PreparedConfig {
                    mode: Mode::UtcWindow,
                    run_start_ns: None,
                    min_elapsed_seconds: 0,
                    max_elapsed_seconds: None,
                    start_utc_ns,
                    end_utc_ns,
                })
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PreparedConfig {
    mode: Mode,
    run_start_ns: Option<i128>,
    min_elapsed_seconds: u64,
    max_elapsed_seconds: Option<u64>,
    start_utc_ns: Option<i128>,
    end_utc_ns: Option<i128>,
}

#[derive(Debug, Clone, Copy)]
struct ResolvedWindow {
    lo_ns: Option<i128>,
    hi_ns: Option<i128>,
}

impl ResolvedWindow {
    #[inline]
    fn contains(self, ts_ns: i128) -> bool {
        if let Some(lo) = self.lo_ns {
            if ts_ns < lo {
                return false;
            }
        }
        if let Some(hi) = self.hi_ns {
            if ts_ns >= hi {
                return false;
            }
        }
        true
    }
}

/// Structured PHI-safe error for `moonwater.bam-time-slice`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    MissingRunStart,
    AmbiguousRunStart,
    MissingStTag { record_index: u64 },
    InvalidTimestamp { record_index: Option<u64> },
    Bam(BamError),
}

impl From<BamError> for Error {
    fn from(err: BamError) -> Self {
        Error::Bam(err)
    }
}

impl Error {
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::InvalidConfig(_) => 3,
            Error::MissingRunStart
            | Error::AmbiguousRunStart
            | Error::MissingStTag { .. }
            | Error::InvalidTimestamp { .. } => 2,
            Error::Bam(err) => err.exit_code(),
        }
    }

    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::MissingRunStart => "missing_run_start",
            Error::AmbiguousRunStart => "ambiguous_run_start",
            Error::MissingStTag { .. } => "missing_st_tag",
            Error::InvalidTimestamp { .. } => "invalid_timestamp",
            Error::Bam(err) => err.kind_name(),
        }
    }

    pub const fn record_index(&self) -> Option<u64> {
        match self {
            Error::MissingStTag { record_index } => Some(*record_index),
            Error::InvalidTimestamp { record_index } => *record_index,
            Error::Bam(err) => err.record_index(),
            Error::InvalidConfig(_) | Error::MissingRunStart | Error::AmbiguousRunStart => None,
        }
    }

    pub const fn is_limit(&self) -> bool {
        match self {
            Error::Bam(err) => err.is_limit(),
            _ => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::MissingRunStart => write!(
                f,
                "missing run start timestamp: `runStartUtc` was omitted and no `@RG DT:` header entry was found"
            ),
            Error::AmbiguousRunStart => write!(
                f,
                "ambiguous run start timestamp: multiple distinct `@RG DT:` header timestamps found; specify `runStartUtc` explicitly"
            ),
            Error::MissingStTag { record_index } => write!(
                f,
                "alignment record {record_index} is missing required `st:Z:` start timestamp tag (set `missingTagPolicy` to \"drop\" or \"keep\" to override)"
            ),
            Error::InvalidTimestamp {
                record_index: Some(idx),
            } => write!(
                f,
                "alignment record {idx} has an invalid `st` start timestamp tag (expected RFC 3339 string with explicit UTC/offset)"
            ),
            Error::InvalidTimestamp { record_index: None } => write!(
                f,
                "BAM `@RG DT:` header entry contains an invalid RFC 3339 timestamp (expected explicit UTC/offset)"
            ),
            Error::Bam(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Bam(err) => Some(err),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Exact zero-dependency RFC 3339 / ISO-8601 UTC nanosecond parser
// ---------------------------------------------------------------------------

#[inline]
const fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

#[inline]
const fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's exact civil-from-proleptic-Gregorian days since `1970-01-01`.
#[inline]
const fn days_from_civil(year: i64, month: u8, day: u8) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64; // [0, 399]
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + (doe as i64) - 719_468
}

fn parse_digits(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let mut val: u64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(val)
}

/// Parse an explicit RFC 3339 timestamp with UTC `Z` or `±HH:MM` / `±HHMM` offset
/// into exact signed nanoseconds since `1970-01-01T00:00:00Z`.
///
/// Format: `YYYY-MM-DD(T|t)HH:MM:SS[.f{1..9}](Z|z|+HH:MM|-HH:MM|+HHMM|-HHMM)`.
pub fn parse_rfc3339_nanos(input: &[u8]) -> Option<i128> {
    // Minimum length: "YYYY-MM-DDTHH:MM:SSZ" = 20 bytes
    if input.len() < 20 {
        return None;
    }
    if input[4] != b'-'
        || input[7] != b'-'
        || !matches!(input[10], b'T' | b't')
        || input[13] != b':'
        || input[16] != b':'
    {
        return None;
    }

    let year = parse_digits(&input[0..4])? as i64;
    let month = parse_digits(&input[5..7])? as u8;
    let day = parse_digits(&input[8..10])? as u8;
    let hour = parse_digits(&input[11..13])? as u8;
    let minute = parse_digits(&input[14..16])? as u8;
    let second = parse_digits(&input[17..19])? as u8;

    if !(1..=12).contains(&month) {
        return None;
    }
    let max_day = days_in_month(year, month);
    if day < 1 || day > max_day {
        return None;
    }
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    let mut pos = 19usize;
    let mut nanos: i128 = 0;
    if pos < input.len() && input[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        let mut scale: i128 = 100_000_000;
        let mut digit_count = 0usize;
        while pos < input.len() && input[pos].is_ascii_digit() {
            if digit_count >= 9 {
                return None;
            }
            nanos += i128::from(input[pos] - b'0') * scale;
            scale /= 10;
            digit_count += 1;
            pos += 1;
        }
        if pos == frac_start {
            return None;
        }
    }

    let tz = &input[pos..];
    let tz_offset_secs: i64 = match tz {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let oh = parse_digits(&[*h1, *h2])? as i64;
            let om = parse_digits(&[*m1, *m2])? as i64;
            if oh > 23 || om > 59 {
                return None;
            }
            let mag = oh * 3600 + om * 60;
            if *sign == b'-' {
                -mag
            } else {
                mag
            }
        }
        [sign @ (b'+' | b'-'), h1, h2, m1, m2] => {
            let oh = parse_digits(&[*h1, *h2])? as i64;
            let om = parse_digits(&[*m1, *m2])? as i64;
            if oh > 23 || om > 59 {
                return None;
            }
            let mag = oh * 3600 + om * 60;
            if *sign == b'-' {
                -mag
            } else {
                mag
            }
        }
        _ => return None,
    };

    let days = days_from_civil(year, month, day);
    let local_secs =
        days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    let utc_secs = i128::from(local_secs) - i128::from(tz_offset_secs);
    Some(utc_secs * NANOS_PER_SEC + nanos)
}

/// Extract the unique `@RG DT:` timestamp from SAM header text per ADR-0036 §4 Decision #1.
fn resolve_rg_dt_nanos(header_text: &[u8]) -> Result<i128, Error> {
    let mut found: Option<i128> = None;
    for raw_line in header_text.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if !line.starts_with(b"@RG\t") {
            continue;
        }
        for field in line[4..].split(|&b| b == b'\t') {
            if let Some(dt_val) = field.strip_prefix(b"DT:") {
                let parsed = parse_rfc3339_nanos(dt_val)
                    .ok_or(Error::InvalidTimestamp { record_index: None })?;
                match found {
                    None => found = Some(parsed),
                    Some(prev) if prev == parsed => {}
                    Some(_) => return Err(Error::AmbiguousRunStart),
                }
            }
        }
    }
    found.ok_or(Error::MissingRunStart)
}

fn resolve_window(prepared: &PreparedConfig, header: &BamHeader) -> Result<ResolvedWindow, Error> {
    match prepared.mode {
        Mode::ElapsedSeconds => {
            let run_start_ns = match prepared.run_start_ns {
                Some(ts) => ts,
                None => {
                    let raw_header = header.header_text.as_deref().unwrap_or(b"");
                    resolve_rg_dt_nanos(raw_header)?
                }
            };
            let lo_ns = run_start_ns + i128::from(prepared.min_elapsed_seconds) * NANOS_PER_SEC;
            let hi_ns = prepared
                .max_elapsed_seconds
                .map(|m| run_start_ns + i128::from(m) * NANOS_PER_SEC);
            Ok(ResolvedWindow {
                lo_ns: Some(lo_ns),
                hi_ns,
            })
        }
        Mode::UtcWindow => Ok(ResolvedWindow {
            lo_ns: prepared.start_utc_ns,
            hi_ns: prepared.end_utc_ns,
        }),
    }
}

fn record_passes(
    rec: &BamRecordBuf,
    record_index: u64,
    window: ResolvedWindow,
    missing_policy: MissingTagPolicy,
) -> Result<bool, Error> {
    let mut found_st: Option<AuxValue<'_>> = None;
    for field in rec.aux_iter() {
        let field = field?;
        if field.tag == *b"st" {
            found_st = Some(field.value);
            break;
        }
    }

    match found_st {
        None => match missing_policy {
            MissingTagPolicy::Reject => Err(Error::MissingStTag { record_index }),
            MissingTagPolicy::Drop => Ok(false),
            MissingTagPolicy::Keep => Ok(true),
        },
        Some(AuxValue::String(bytes)) => {
            let ts_ns = parse_rfc3339_nanos(bytes).ok_or(Error::InvalidTimestamp {
                record_index: Some(record_index),
            })?;
            Ok(window.contains(ts_ns))
        }
        Some(_) => Err(Error::InvalidTimestamp {
            record_index: Some(record_index),
        }),
    }
}

// ---------------------------------------------------------------------------
// Streaming Reader -> Writer API
// ---------------------------------------------------------------------------

/// Stream-slice a BGZF/gzip BAM from `reader` by `st:Z:` timestamp window and emit
/// a deterministic BGZF BAM to `writer`.
pub fn slice<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: Limits,
) -> Result<(), Error> {
    let prepared = config.validate_and_prepare()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }
    let mut bam_reader = BamReader::new_with_header_text(reader, limits)?;
    let window = resolve_window(&prepared, bam_reader.header())?;

    let raw_header = bam_reader.header().header_text.as_deref().unwrap_or(b"");
    let mut bam_writer = BamWriter::with_threads(
        writer,
        raw_header,
        &bam_reader.header().references,
        config.compression_level,
        limits.threads,
    )?;

    let mut rec = BamRecordBuf::new();
    let mut record_index: u64 = 0;
    while bam_reader.next_record(&mut rec)? {
        let idx = record_index;
        record_index += 1;
        if record_passes(&rec, idx, window, config.missing_tag_policy)? {
            bam_writer.write_record(&rec)?;
        }
    }

    bam_reader.finish(config.require_bgzf_eof)?;
    bam_writer.finish()?;
    Ok(())
}

/// Convenience helper slicing a BAM reader into an in-memory BGZF BAM byte vector.
pub fn slice_to_vec<R: Read>(reader: R, config: &Config, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    slice(reader, &mut out, config, limits)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// Push-streaming engine (`ADR-0013` / `moonwater-stream-v1`)
// ---------------------------------------------------------------------------

struct StreamWriterState {
    writer: BamWriter<Vec<u8>>,
    window: ResolvedWindow,
}

/// Incremental push-based streaming BAM time slicer (`O(1)` steady-state RAM,
/// emitting completed BGZF blocks into `out` during [`Self::push`]).
pub struct BamTimeSliceStream {
    prepared: PreparedConfig,
    missing_tag_policy: MissingTagPolicy,
    compression_level: u32,
    decoder: PushBamDecoder,
    writer_state: Option<StreamWriterState>,
    record_index: u64,
}

impl BamTimeSliceStream {
    /// Construct a new streaming BAM time slicer with explicit configuration and limits.
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        let prepared = config.validate_and_prepare()?;
        let decoder = PushBamDecoder::with_options(limits, config.require_bgzf_eof, true);
        Ok(Self {
            prepared,
            missing_tag_policy: config.missing_tag_policy,
            compression_level: config.compression_level,
            decoder,
            writer_state: None,
            record_index: 0,
        })
    }

    fn ensure_writer<'a>(
        writer_state: &'a mut Option<StreamWriterState>,
        header: &BamHeader,
        prepared: &PreparedConfig,
        compression_level: u32,
    ) -> Result<&'a mut StreamWriterState, Error> {
        if writer_state.is_none() {
            let window = resolve_window(prepared, header)?;
            let raw_header = header.header_text.as_deref().unwrap_or(b"");
            let writer = BamWriter::new(
                Vec::new(),
                raw_header,
                &header.references,
                compression_level,
            )?;
            *writer_state = Some(StreamWriterState { writer, window });
        }
        Ok(writer_state.as_mut().expect("writer initialized"))
    }

    /// Push a chunk of compressed BAM bytes and drain any completed output BGZF blocks into `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let prepared = &self.prepared;
        let missing_policy = self.missing_tag_policy;
        let compression_level = self.compression_level;
        let writer_state = &mut self.writer_state;
        let record_index = &mut self.record_index;

        let mut on_rec = |header: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            let state = Self::ensure_writer(writer_state, header, prepared, compression_level)?;
            let idx = *record_index;
            *record_index += 1;
            if record_passes(rec, idx, state.window, missing_policy)? {
                state.writer.write_record(rec)?;
                let inner = state.writer.inner_mut();
                if !inner.is_empty() {
                    out.extend_from_slice(inner);
                    inner.clear();
                }
            }
            Ok(())
        };

        self.decoder.push(chunk, &mut on_rec).map_err(map_push_err)
    }

    /// Finalize the BAM stream, flushing the final BGZF block and 28-byte EOF marker into `out`.
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        let prepared = &self.prepared;
        let missing_policy = self.missing_tag_policy;
        let compression_level = self.compression_level;
        let writer_state = &mut self.writer_state;
        let record_index = &mut self.record_index;

        let mut on_rec = |header: &BamHeader, rec: &BamRecordBuf| -> Result<(), Error> {
            let state = Self::ensure_writer(writer_state, header, prepared, compression_level)?;
            let idx = *record_index;
            *record_index += 1;
            if record_passes(rec, idx, state.window, missing_policy)? {
                state.writer.write_record(rec)?;
                let inner = state.writer.inner_mut();
                if !inner.is_empty() {
                    out.extend_from_slice(inner);
                    inner.clear();
                }
            }
            Ok(())
        };

        let (header, _has_eof) = self.decoder.finish(&mut on_rec).map_err(map_push_err)?;
        let _ = Self::ensure_writer(writer_state, &header, prepared, compression_level)?;
        let state = writer_state.take().expect("writer initialized");
        let tail = state.writer.finish()?;
        out.extend_from_slice(&tail);
        Ok(())
    }
}

fn map_push_err(err: PushBamError<Error>) -> Error {
    match err {
        PushBamError::Bam(b) => Error::Bam(b),
        PushBamError::Callback(e) => e,
    }
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser (`schema.moonwater.bam-time-slice.v1`)
// ---------------------------------------------------------------------------

/// Parse strict JSON configuration (`schema.moonwater.bam-time-slice.v1`).
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8 JSON".to_string()))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Config::default());
    }
    let mut parser = JsonParser::new(trimmed.as_bytes());
    let cfg = parser.parse_config_object()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing tokens after JSON config object".to_string(),
        ));
    }
    cfg.validate()?;
    Ok(cfg)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), Error> {
        self.skip_ws();
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{}` in JSON config",
                expected as char
            ))),
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.skip_ws();
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(Error::InvalidConfig(
                            "unterminated escape in JSON string".to_string(),
                        ));
                    }
                    let esc = self.bytes[self.pos];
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
                                "unsupported escape sequence in JSON string".to_string(),
                            ));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".to_string(),
                    ));
                }
                _ => {
                    let start = self.pos - 1;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                        && self.bytes[self.pos] >= 0x20
                    {
                        self.pos += 1;
                    }
                    let seg = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
                        Error::InvalidConfig("invalid UTF-8 in JSON string".to_string())
                    })?;
                    out.push_str(seg);
                }
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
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
            Err(Error::InvalidConfig("expected boolean value".to_string()))
        }
    }

    fn parse_u64(&mut self) -> Result<u64, Error> {
        self.skip_ws();
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(
                "expected non-negative integer".to_string(),
            ));
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(Error::InvalidConfig("expected integer value".to_string()));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(
                "expected integer value, got floating-point number".to_string(),
            ));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig("invalid integer token".to_string()))?;
        if s.len() > 1 && s.starts_with('0') {
            return Err(Error::InvalidConfig(
                "leading zeros are not allowed in JSON integers".to_string(),
            ));
        }
        s.parse::<u64>()
            .map_err(|_| Error::InvalidConfig("integer out of u64 range".to_string()))
    }

    fn parse_opt_string(&mut self) -> Result<Option<String>, Error> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            Ok(None)
        } else {
            Ok(Some(self.parse_string()?))
        }
    }

    fn parse_opt_u64(&mut self) -> Result<Option<u64>, Error> {
        self.skip_ws();
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            Ok(None)
        } else {
            Ok(Some(self.parse_u64()?))
        }
    }

    fn parse_config_object(&mut self) -> Result<Config, Error> {
        self.expect_byte(b'{')?;
        let mut cfg = Config::default();
        let mut seen: Vec<String> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(cfg);
        }
        loop {
            let key = self.parse_string()?;
            if seen.iter().any(|k| k == &key) {
                return Err(Error::InvalidConfig(format!(
                    "duplicate config key `{key}`"
                )));
            }
            seen.push(key.clone());
            self.expect_byte(b':')?;
            match key.as_str() {
                "mode" => {
                    let s = self.parse_string()?;
                    cfg.mode = Mode::from_config_str(&s).ok_or_else(|| {
                        Error::InvalidConfig(format!(
                            "invalid `mode` `{s}` (expected \"elapsed_seconds\" or \"utc_window\")"
                        ))
                    })?;
                }
                "runStartUtc" => cfg.run_start_utc = self.parse_opt_string()?,
                "minElapsedSeconds" => cfg.min_elapsed_seconds = self.parse_u64()?,
                "maxElapsedSeconds" => cfg.max_elapsed_seconds = self.parse_opt_u64()?,
                "startUtc" => cfg.start_utc = self.parse_opt_string()?,
                "endUtc" => cfg.end_utc = self.parse_opt_string()?,
                "missingTagPolicy" => {
                    let s = self.parse_string()?;
                    cfg.missing_tag_policy =
                        MissingTagPolicy::from_config_str(&s).ok_or_else(|| {
                            Error::InvalidConfig(format!(
                                "invalid `missingTagPolicy` `{s}` (expected \"reject\", \"drop\", or \"keep\")"
                            ))
                        })?;
                }
                "compressionLevel" => {
                    let v = self.parse_u64()?;
                    cfg.compression_level = u32::try_from(v).map_err(|_| {
                        Error::InvalidConfig(
                            "compressionLevel out of range; expected 0..=9".to_string(),
                        )
                    })?;
                }
                "requireBgzfEof" => cfg.require_bgzf_eof = self.parse_bool()?,
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}` for moonwater.bam-time-slice"
                    )));
                }
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in JSON config object".to_string(),
                    ));
                }
            }
        }
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bamio::{BamRecordWriteRef, ReferenceSeq};

    fn make_st_aux(ts: &str) -> Vec<u8> {
        let mut aux = Vec::with_capacity(3 + ts.len() + 1);
        aux.extend_from_slice(b"stZ");
        aux.extend_from_slice(ts.as_bytes());
        aux.push(0);
        aux
    }

    fn make_bam(header: &[u8], reads: &[(&str, Option<&str>)]) -> Vec<u8> {
        let refs = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 1000,
        }];
        let mut w = BamWriter::new(Vec::new(), header, &refs, 6).unwrap();
        for (i, &(qname, st)) in reads.iter().enumerate() {
            let aux = st.map(make_st_aux).unwrap_or_default();
            let cigar = [4u32 << 4]; // 4M
            let seq = [0x12u8, 0x48u8]; // ACGT
            let qual = [30u8; 4];
            w.write_record_parts(&BamRecordWriteRef {
                ref_id: 0,
                pos: (i as i32) * 10,
                mapq: 60,
                bin: 4680,
                flag: 0,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                read_name: qname.as_bytes(),
                cigar: &cigar,
                l_seq: 4,
                seq_packed: &seq,
                qual: &qual,
                aux: &aux,
            })
            .unwrap();
        }
        w.finish().unwrap()
    }

    fn read_qnames(bam: &[u8]) -> Vec<String> {
        let mut r = BamReader::new(bam, Limits::default()).unwrap();
        let mut rec = BamRecordBuf::new();
        let mut out = Vec::new();
        while r.next_record(&mut rec).unwrap() {
            out.push(String::from_utf8(rec.read_name_bytes().to_vec()).unwrap());
        }
        r.finish(true).unwrap();
        out
    }

    #[test]
    fn rfc3339_exact_parsing_and_tz_offsets() {
        assert_eq!(parse_rfc3339_nanos(b"1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_nanos(b"1970-01-01T00:00:01.25Z"),
            Some(1_250_000_000)
        );
        assert_eq!(
            parse_rfc3339_nanos(b"2024-02-29T12:00:00+02:00"),
            parse_rfc3339_nanos(b"2024-02-29T10:00:00Z")
        );
        assert_eq!(
            parse_rfc3339_nanos(b"2026-01-01T00:15:00-0500"),
            parse_rfc3339_nanos(b"2026-01-01T05:15:00Z")
        );
        // Leap-year checks and malformed inputs
        assert_eq!(parse_rfc3339_nanos(b"2023-02-29T00:00:00Z"), None);
        assert_eq!(parse_rfc3339_nanos(b"2026-01-01T00:00:00"), None);
        assert_eq!(parse_rfc3339_nanos(b"2026-01-01T24:00:00Z"), None);
        assert_eq!(parse_rfc3339_nanos(b"2026-01-01T00:00:00.Z"), None);
    }

    #[test]
    fn elapsed_seconds_uses_rg_dt_and_half_open_bounds() {
        let header = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\n@RG\tID:rg1\tDT:2026-01-01T10:00:00Z\n";
        let bam = make_bam(
            header,
            &[
                ("r_before", Some("2026-01-01T09:59:59.999999999Z")),
                ("r_start", Some("2026-01-01T10:00:00Z")),
                ("r_mid", Some("2026-01-01T10:14:59.500Z")),
                ("r_end_excl", Some("2026-01-01T10:15:00Z")),
                ("r_after", Some("2026-01-01T10:30:00Z")),
            ],
        );
        let cfg = parse_config(br#"{"maxElapsedSeconds":900}"#).unwrap();
        let out = slice_to_vec(bam.as_slice(), &cfg, Limits::default()).unwrap();
        assert_eq!(read_qnames(&out), vec!["r_start", "r_mid"]);

        // Streaming chunk invariance across 1B, 7B, 67B, 4096B
        for chunk in [1usize, 7, 67, 4096] {
            let mut stream = BamTimeSliceStream::new(cfg.clone(), Limits::default()).unwrap();
            let mut streamed = Vec::new();
            for c in bam.chunks(chunk) {
                stream.push(c, &mut streamed).unwrap();
            }
            stream.finish(&mut streamed).unwrap();
            assert_eq!(streamed, out, "chunk={chunk}");
        }
    }

    #[test]
    fn rg_dt_missing_and_ambiguous_fail_closed() {
        let no_rg = make_bam(b"@HD\tVN:1.6\n", &[("r1", Some("2026-01-01T10:00:00Z"))]);
        let cfg = Config::default();
        let err = slice_to_vec(no_rg.as_slice(), &cfg, Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "missing_run_start");
        assert_eq!(err.exit_code(), 2);

        let ambig_rg = make_bam(
            b"@HD\tVN:1.6\n@RG\tID:a\tDT:2026-01-01T10:00:00Z\n@RG\tID:b\tDT:2026-01-01T11:00:00Z\n",
            &[("r1", Some("2026-01-01T10:05:00Z"))],
        );
        let err2 = slice_to_vec(ambig_rg.as_slice(), &cfg, Limits::default()).unwrap_err();
        assert_eq!(err2.kind_name(), "ambiguous_run_start");
        assert_eq!(err2.exit_code(), 2);

        // Explicit runStartUtc overrides ambiguous @RG DT:
        let cfg_explicit =
            parse_config(br#"{"runStartUtc":"2026-01-01T10:00:00Z","maxElapsedSeconds":600}"#)
                .unwrap();
        let out = slice_to_vec(ambig_rg.as_slice(), &cfg_explicit, Limits::default()).unwrap();
        assert_eq!(read_qnames(&out), vec!["r1"]);
    }

    #[test]
    fn missing_st_tag_policies_and_utc_window_mode() {
        let header = b"@HD\tVN:1.6\n@RG\tID:rg1\tDT:2026-01-01T10:00:00Z\n";
        let bam = make_bam(
            header,
            &[
                ("r_tagged", Some("2026-01-01T10:05:00Z")),
                ("r_untagged", None),
            ],
        );

        // Default reject
        let err = slice_to_vec(bam.as_slice(), &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "missing_st_tag");
        assert_eq!(err.record_index(), Some(1));
        assert_eq!(err.exit_code(), 2);

        // Drop
        let cfg_drop = parse_config(br#"{"missingTagPolicy":"drop"}"#).unwrap();
        let out_drop = slice_to_vec(bam.as_slice(), &cfg_drop, Limits::default()).unwrap();
        assert_eq!(read_qnames(&out_drop), vec!["r_tagged"]);

        // Keep + utc_window
        let cfg_keep = parse_config(
            br#"{"mode":"utc_window","startUtc":"2026-01-01T10:00:00Z","endUtc":"2026-01-01T10:10:00Z","missingTagPolicy":"keep"}"#,
        )
        .unwrap();
        let out_keep = slice_to_vec(bam.as_slice(), &cfg_keep, Limits::default()).unwrap();
        assert_eq!(read_qnames(&out_keep), vec!["r_tagged", "r_untagged"]);
    }
}
