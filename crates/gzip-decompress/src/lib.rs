//! Exact streaming RFC 1952 gzip and BGZF decompression adapter (`moonwater.gzip-decompress`).
//!
//! Tool ID: `moonwater.gzip-decompress`
//! Version: `1.0.0`
//! Contract: `specs/tools/gzip-decompress-v1.md`
//! License: `MIT OR Apache-2.0`
//! Classification: Optional I/O boundary adapter (Constitution Article 10, ADR-0004).
//! External dependency: `flate2` (`default-features = false, features = ["rust_backend"]`),
//! pure-Rust DEFLATE via `miniz_oxide` + `crc32fast`, zero C dependencies, portable
//! across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! Data-flow: `O(1)-streaming`; inputs `compressed` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `expanding`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//! Provenance notice: upstream Moonwater conformance evidence applies only to the
//! unmodified `1.0.0` source. If you copy and edit this file, update this header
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

/// Compressed sub-chunk size fed per inflate step during push decompression (8 KiB).
const PUSH_FEED_STEP: usize = 8 * 1024;

struct PushDecompSink {
    out: Vec<u8>,
    output_bytes: u64,
    max_output_bytes: u64,
    limit_exceeded: bool,
}

impl PushDecompSink {
    fn new(max_output_bytes: u64) -> Self {
        Self {
            out: Vec::new(),
            output_bytes: 0,
            max_output_bytes,
            limit_exceeded: false,
        }
    }
}

impl Write for PushDecompSink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        match self.output_bytes.checked_add(data.len() as u64) {
            Some(next) if next <= self.max_output_bytes => {
                self.output_bytes = next;
                self.out.extend_from_slice(data);
                Ok(data.len())
            }
            _ => {
                self.limit_exceeded = true;
                Err(io::Error::other(
                    "decompressed output exceeds max_output_bytes limit",
                ))
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Push-based incremental RFC 1952 gzip and BGZF decompressor (`moonwater-stream-v1`).
///
/// Decodes arbitrarily chunked single-member gzip, concatenated multi-member gzip,
/// and BGZF streams via `flate2::write::MultiGzDecoder`, draining decompressed bytes
/// on every [`Self::push`] call so memory stays `O(chunk)` while enforcing a `u64`
/// `max_output_bytes` ceiling (supporting `>= 4 GiB` streams on 32-bit WebAssembly).
pub struct PushDecompressor {
    max_output_bytes: u64,
    input_bytes: u64,
    prefix: [u8; 2],
    prefix_len: usize,
    decoder: Option<flate2::write::MultiGzDecoder<PushDecompSink>>,
    failed: bool,
    finished: bool,
}

impl PushDecompressor {
    /// Construct a push decompressor with an explicit `u64` decompressed-byte ceiling.
    pub fn new(max_output_bytes: u64) -> Self {
        Self {
            max_output_bytes,
            input_bytes: 0,
            prefix: [0u8; 2],
            prefix_len: 0,
            decoder: None,
            failed: false,
            finished: false,
        }
    }

    /// Construct a push decompressor from [`Limits`].
    pub fn with_limits(limits: &Limits) -> Self {
        Self::new(limits.max_output_bytes as u64)
    }

    fn limit_error(&self) -> Error {
        Error::OutputTooLarge {
            limit: usize::try_from(self.max_output_bytes).unwrap_or(usize::MAX),
        }
    }

    fn feed_compressed(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let limit_err = self.limit_error();
        let decoder = self
            .decoder
            .as_mut()
            .expect("MultiGzDecoder initialized before feeding");

        for sub in bytes.chunks(PUSH_FEED_STEP) {
            let mut offset = 0usize;
            while offset < sub.len() {
                match decoder.write(&sub[offset..]) {
                    Ok(0) => {
                        self.failed = true;
                        return Err(Error::InvalidGzip(
                            "unexpected zero-byte progress while decoding gzip stream".to_string(),
                        ));
                    }
                    Ok(n) => {
                        offset += n;
                    }
                    Err(err) => {
                        self.failed = true;
                        if decoder.get_ref().limit_exceeded {
                            return Err(limit_err);
                        }
                        return Err(Error::InvalidGzip(err.to_string()));
                    }
                }
            }
            if decoder.header().is_some() {
                if let Err(err) = decoder.flush() {
                    self.failed = true;
                    if decoder.get_ref().limit_exceeded {
                        return Err(limit_err);
                    }
                    return Err(Error::InvalidGzip(err.to_string()));
                }
            }
        }
        Ok(())
    }

    /// Push the next compressed byte chunk and return all newly decompressed bytes.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        self.push_into(chunk, &mut out)?;
        Ok(out)
    }

    /// Push the next compressed byte chunk, writing all newly decompressed bytes into `out`.
    pub fn push_into(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        out.clear();
        if self.failed || self.finished {
            return Err(Error::InvalidGzip(
                "gzip push decompressor has already finished or failed".to_string(),
            ));
        }
        if chunk.is_empty() {
            return Ok(());
        }
        self.input_bytes = self.input_bytes.saturating_add(chunk.len() as u64);

        let mut remaining = chunk;
        if self.decoder.is_none() {
            let need = 2 - self.prefix_len;
            let take = remaining.len().min(need);
            self.prefix[self.prefix_len..self.prefix_len + take]
                .copy_from_slice(&remaining[..take]);
            self.prefix_len += take;
            remaining = &remaining[take..];

            if self.prefix_len < 2 {
                return Ok(());
            }
            if self.prefix != [0x1f, 0x8b] {
                self.failed = true;
                return Err(Error::InvalidGzip(
                    "input does not start with RFC 1952 gzip magic bytes 0x1f 0x8b".to_string(),
                ));
            }
            let sink = PushDecompSink::new(self.max_output_bytes);
            self.decoder = Some(flate2::write::MultiGzDecoder::new(sink));
            let prefix = self.prefix;
            self.feed_compressed(&prefix)?;
        }

        if !remaining.is_empty() {
            self.feed_compressed(remaining)?;
        }

        let decoder = self.decoder.as_mut().expect("decoder initialized");
        std::mem::swap(&mut decoder.get_mut().out, out);
        Ok(())
    }

    /// Signal EOF, verify final CRC32/ISIZE trailers and absence of trailing garbage,
    /// and return any remaining decompressed bytes alongside [`Report`].
    pub fn finish(mut self) -> Result<(Vec<u8>, Report), Error> {
        if self.failed || self.finished {
            return Err(Error::InvalidGzip(
                "gzip push decompressor has already finished or failed".to_string(),
            ));
        }
        if self.decoder.is_none() {
            self.failed = true;
            if self.prefix_len == 0 {
                return Err(Error::EmptyInput);
            }
            return Err(Error::InvalidGzip(
                "input does not start with RFC 1952 gzip magic bytes 0x1f 0x8b".to_string(),
            ));
        }

        let limit_err = self.limit_error();
        let decoder = self.decoder.as_mut().expect("decoder initialized");
        if let Err(err) = decoder.try_finish() {
            self.failed = true;
            if decoder.get_ref().limit_exceeded {
                return Err(limit_err);
            }
            return Err(Error::InvalidGzip(err.to_string()));
        }

        let remaining = std::mem::take(&mut decoder.get_mut().out);
        let output_bytes = decoder.get_ref().output_bytes;
        self.finished = true;
        Ok((
            remaining,
            Report {
                input_bytes: self.input_bytes,
                output_bytes,
            },
        ))
    }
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
