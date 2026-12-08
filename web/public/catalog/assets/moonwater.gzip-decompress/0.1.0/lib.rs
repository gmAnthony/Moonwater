//! Exact streaming RFC 1952 gzip and BGZF decompression adapter (`moonwater.gzip-decompress`).
//!
//! Tool ID: `moonwater.gzip-decompress`
//! Version: `0.1.0`
//! Contract: `specs/tools/gzip-decompress-v1.md`
//! License: `MIT OR Apache-2.0`
//! Classification: Optional I/O boundary adapter (Constitution Article 10, ADR-0004).
//! External dependency: `flate2` (`default-features = false, features = ["rust_backend"]`),
//! pure-Rust DEFLATE via `miniz_oxide` + `crc32fast`, zero C dependencies, portable
//! across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! Provenance notice: upstream Moonwater conformance evidence applies only to the
//! unmodified `0.1.0` source. If you copy and edit this file, update this header
//! and re-validate against your own tests.
//!
//! ```
//! use moonwater_gzip_decompress::{decompress, Config, Limits};
//!
//! // Minimal valid RFC 1952 empty gzip member (0 uncompressed bytes).
//! let empty_gz: &[u8] = &[
//!     0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03,
//!     0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
//! ];
//! let mut out = Vec::new();
//! let report = decompress(empty_gz, &mut out, &Config::default(), &Limits::default()).unwrap();
//! assert_eq!(out, b"");
//! assert_eq!(report.output_bytes, 0);
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, BufReader, Cursor, Read, Write};

use flate2::bufread::MultiGzDecoder;

/// Default maximum decompressed output bytes for native CLI execution (1 GiB).
///
/// Guards against gzip decompression bombs; never alters valid outputs within the limit.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024 * 1024;

/// Streaming chunk size (64 KiB) for bounded auxiliary memory.
const IO_CHUNK_BYTES: usize = 64 * 1024;

/// Exact scientific configuration for `moonwater.gzip-decompress` v0.1.0.
///
/// RFC 1952 gzip decompression has no scientific tuning knobs: single-member gzip,
/// concatenated multi-member gzip, and BGZF streams are decoded identically and
/// trailing non-gzip bytes are always rejected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Config {}

/// Defensive execution limits (not scientific configuration; never alter valid outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum allowed decompressed output bytes before failing with [`Error::OutputTooLarge`].
    pub max_output_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

impl Limits {
    /// Construct execution limits with an explicit output-byte ceiling.
    pub const fn new(max_output_bytes: usize) -> Self {
        Self { max_output_bytes }
    }
}

/// Exact byte-count summary returned after successful decompression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// Total compressed input bytes consumed.
    pub input_bytes: u64,
    /// Total uncompressed output bytes written.
    pub output_bytes: u64,
}

impl Report {
    /// Canonical JSON representation (alphabetical keys, exact integers).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        format!(
            "{{\"inputBytes\":{},\"outputBytes\":{}}}",
            self.input_bytes, self.output_bytes
        )
        .into_bytes()
    }
}

/// Structured error returned by [`decompress`] and [`parse_config`].
#[derive(Debug)]
pub enum Error {
    /// Invalid or malformed JSON scientific configuration (exit code 3).
    InvalidConfig(String),
    /// Empty 0-byte input; valid RFC 1952 gzip requires at least one member (exit code 2).
    EmptyInput,
    /// Missing gzip magic, truncated stream, corrupt DEFLATE/CRC32/ISIZE, or trailing garbage (exit code 2).
    InvalidGzip(String),
    /// Decompressed output would exceed [`Limits::max_output_bytes`] (exit code 4).
    OutputTooLarge { limit: usize },
    /// Underlying input or output I/O failure (exit code 1).
    Io(io::Error),
}

impl Error {
    /// Contract CLI exit code (`1` = I/O, `2` = invalid input, `3` = invalid config, `4` = limit).
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::Io(_) => 1,
            Error::EmptyInput | Error::InvalidGzip(_) => 2,
            Error::InvalidConfig(_) => 3,
            Error::OutputTooLarge { .. } => 4,
        }
    }

    /// Stable machine-readable error kind identifier.
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::EmptyInput => "empty_input",
            Error::InvalidGzip(_) => "invalid_gzip",
            Error::OutputTooLarge { .. } => "output_too_large",
            Error::Io(_) => "io_error",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::EmptyInput => {
                write!(
                    f,
                    "empty input: valid RFC 1952 gzip requires at least one member"
                )
            }
            Error::InvalidGzip(msg) => write!(f, "invalid gzip stream: {msg}"),
            Error::OutputTooLarge { limit } => {
                write!(
                    f,
                    "decompressed output exceeds max_output_bytes limit ({limit} bytes)"
                )
            }
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(err) => Some(err),
            _ => None,
        }
    }
}

/// Wrapper around the underlying reader that counts consumed input bytes and
/// distinguishes genuine underlying I/O errors from decoder format errors.
struct TrackedReader<R> {
    inner: R,
    bytes_read: u64,
    io_error: Option<io::Error>,
}

impl<R: Read> TrackedReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            bytes_read: 0,
            io_error: None,
        }
    }
}

impl<R: Read> Read for TrackedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.inner.read(buf) {
                Ok(n) => {
                    self.bytes_read = self.bytes_read.saturating_add(n as u64);
                    return Ok(n);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    let kind = err.kind();
                    let msg = err.to_string();
                    self.io_error = Some(io::Error::new(kind, msg));
                    return Err(err);
                }
            }
        }
    }
}

/// Read up to 2 leading bytes from `reader`, retrying `Interrupted` and handling
/// arbitrarily small chunks (e.g. 1-byte `BufReader`).
fn read_prefix_two<R: Read>(reader: &mut R) -> io::Result<([u8; 2], usize)> {
    let mut prefix = [0u8; 2];
    let mut filled = 0usize;
    while filled < 2 {
        match reader.read(&mut prefix[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok((prefix, filled))
}

/// Stream-decompress an RFC 1952 gzip or BGZF byte stream from `reader` into `writer`.
///
/// - Supports single-member gzip, concatenated multi-member gzip, and BGZF (including
///   the standard 28-byte empty BGZF EOF block).
/// - Rejects empty input (`0` bytes), non-gzip magic, truncated streams, corrupt
///   DEFLATE payloads, CRC32/ISIZE mismatches, and trailing non-gzip bytes.
/// - Enforces [`Limits::max_output_bytes`] incrementally per chunk to prevent
///   unbounded memory growth on decompression bombs.
pub fn decompress<R: Read, W: Write>(
    reader: R,
    mut writer: W,
    _config: &Config,
    limits: &Limits,
) -> Result<Report, Error> {
    let mut tracked = TrackedReader::new(reader);
    let (prefix, filled) = read_prefix_two(&mut tracked).map_err(|err| {
        if let Some(orig) = tracked.io_error.take() {
            Error::Io(orig)
        } else {
            Error::Io(err)
        }
    })?;

    if filled == 0 {
        return Err(Error::EmptyInput);
    }
    if filled < 2 || prefix != [0x1f, 0x8b] {
        return Err(Error::InvalidGzip(
            "input does not start with RFC 1952 gzip magic bytes 0x1f 0x8b".to_string(),
        ));
    }

    let chained = Cursor::new(prefix).chain(&mut tracked);
    let buffered = BufReader::with_capacity(IO_CHUNK_BYTES, chained);
    let mut decoder = MultiGzDecoder::new(buffered);

    let mut buf = [0u8; IO_CHUNK_BYTES];
    let mut output_bytes: u64 = 0;
    let max_output = limits.max_output_bytes as u64;

    loop {
        match decoder.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let next_total =
                    output_bytes
                        .checked_add(n as u64)
                        .ok_or(Error::OutputTooLarge {
                            limit: limits.max_output_bytes,
                        })?;
                if next_total > max_output {
                    return Err(Error::OutputTooLarge {
                        limit: limits.max_output_bytes,
                    });
                }
                writer.write_all(&buf[..n]).map_err(Error::Io)?;
                output_bytes = next_total;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                let buffered_back = decoder.into_inner();
                let (_, tracked_ref) = buffered_back.into_inner().into_inner();
                if let Some(io_err) = tracked_ref.io_error.take() {
                    return Err(Error::Io(io_err));
                }
                return Err(Error::InvalidGzip(err.to_string()));
            }
        }
    }

    let buffered_back = decoder.into_inner();
    let (_, tracked_ref) = buffered_back.into_inner().into_inner();
    let input_bytes = tracked_ref.bytes_read;

    Ok(Report {
        input_bytes,
        output_bytes,
    })
}

/// Convenience helper decompressing `input` into a `Vec<u8>` under `limits`.
pub fn decompress_to_vec(
    input: &[u8],
    config: &Config,
    limits: &Limits,
) -> Result<(Vec<u8>, Report), Error> {
    let mut out = Vec::new();
    let report = decompress(input, &mut out, config, limits)?;
    Ok((out, report))
}

/// Parse the strict JSON configuration object for `moonwater.gzip-decompress` v0.1.0.
///
/// Only `{}` (an empty JSON object with optional JSON whitespace) is accepted.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8".to_string()))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidConfig(
            "expected JSON object `{}`".to_string(),
        ));
    }
    let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return Err(Error::InvalidConfig(
            "expected JSON object `{}`".to_string(),
        ));
    };
    if !inner.trim().is_empty() {
        return Err(Error::InvalidConfig(
            "unknown config field; `moonwater.gzip-decompress` expects `{}`".to_string(),
        ));
    }
    Ok(Config {})
}
