//! Deterministic streaming SAMv1 §4.1 BGZF and RFC 1952 gzip compression adapter
//! (`moonwater.bgzf-compress`).
//!
//! Tool ID: `moonwater.bgzf-compress`
//! Version: `1.0.0`
//! Contract: `specs/tools/bgzf-compress-v1.md`
//! License: `MIT OR Apache-2.0`
//! Classification: Optional I/O boundary adapter (Constitution Article 10, ADR-0012 Option 1A
//! reusing ADR-0004).
//! External dependency: `flate2` (`default-features = false, features = ["rust_backend"]`),
//! pure-Rust DEFLATE via `miniz_oxide` + `crc32fast`, zero C dependencies, portable
//! across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! Data-flow: `O(1)-streaming`; inputs `uncompressed` (stream-probe); emission `incremental-records` (pipelineBreaker: `false`,
//! volume: `filtering`, compute: `heavy`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//! Provenance notice: upstream Moonwater conformance evidence applies only to the
//! unmodified `1.0.0` source. If you copy and edit this file, update this header
//! and re-validate against your own tests.
//!
//! ```
//! use moonwater_bgzf_compress::{compress_to_vec, Config, Format, BGZF_EOF_BLOCK};
//!
//! let (compressed, stats) = compress_to_vec(b"", &Config::default()).unwrap();
//! assert_eq!(compressed, BGZF_EOF_BLOCK);
//! assert_eq!(stats.input_bytes, 0);
//! assert_eq!(stats.output_bytes, 28);
//! assert_eq!(stats.blocks, 1);
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, Read, Write};

use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
pub use moonwater_bgzf::{
    BGZF_EOF_BLOCK, BGZF_MAX_BLOCK_SIZE, BGZF_MAX_ISIZE, DEFAULT_COMPRESSION_LEVEL,
    MAX_COMPRESSION_LEVEL,
};

/// Canonical 20-byte empty RFC 1952 gzip member emitted for 0-byte input in `"gzip"` mode
/// (`MTIME = 0`, `XFL = 0`, `OS = 255`, no `FNAME`/`FCOMMENT`).
pub const EMPTY_GZIP_MEMBER: [u8; 20] = [
    0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// Deterministic 10-byte RFC 1952 gzip header for `"gzip"` mode (`FLG = 0`, `MTIME = 0`, `XFL = 0`, `OS = 255`).
const GZIP_FIXED_HEADER: [u8; 10] = [0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff];

/// Output container format for `moonwater.bgzf-compress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    /// SAMv1 §4.1 Blocked GNU Zip Format (multi-member blocks `<= 65,536` B + 28-byte EOF block).
    #[default]
    Bgzf,
    /// Single-member deterministic RFC 1952 gzip stream.
    Gzip,
}

impl Format {
    /// Canonical schema string representation (`"bgzf"` or `"gzip"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Bgzf => "bgzf",
            Format::Gzip => "gzip",
        }
    }

    /// Strict parser accepting only `"bgzf"` or `"gzip"`.
    pub fn from_str_strict(s: &str) -> Option<Self> {
        match s {
            "bgzf" => Some(Format::Bgzf),
            "gzip" => Some(Format::Gzip),
            _ => None,
        }
    }
}

/// Explicit scientific configuration for `moonwater.bgzf-compress` v1.0.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Output container format (`"bgzf"` or `"gzip"`, default `"bgzf"`).
    pub format: Format,
    /// DEFLATE compression level in `0..=9` (default `6`).
    pub compression_level: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format: Format::Bgzf,
            compression_level: DEFAULT_COMPRESSION_LEVEL,
        }
    }
}

impl Config {
    /// Validate configuration invariants (`compression_level <= 9`).
    pub fn validate(&self) -> Result<(), Error> {
        if self.compression_level > MAX_COMPRESSION_LEVEL {
            return Err(Error::InvalidConfig(format!(
                "compressionLevel {} out of range; expected integer in 0..=9",
                self.compression_level
            )));
        }
        Ok(())
    }
}

/// Execution limits (Constitution Articles 4 & 6; never alter compressed output bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Explicit worker thread count (`>= 1`) for deterministic parallel BGZF block deflation
    /// (ADR-0006 / ADR-0017 Pillar 4; ignored on `wasm32` and in single-member `"gzip"` mode).
    pub threads: usize,
}

impl Limits {
    /// Default explicit worker thread count (`1`, single-threaded fast path).
    pub const DEFAULT_THREADS: usize = 1;

    /// Construct execution limits with an explicit worker thread count (`>= 1`).
    pub const fn new(threads: usize) -> Self {
        Self { threads }
    }

    /// Return a copy of these limits with an explicit worker thread count (`>= 1`).
    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            threads: Self::DEFAULT_THREADS,
        }
    }
}

/// Exact byte and block counts returned after successful compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompressStats {
    /// Total uncompressed input bytes consumed.
    pub input_bytes: u64,
    /// Total compressed output bytes written.
    pub output_bytes: u64,
    /// Total RFC 1952 members emitted (for BGZF: data blocks + 1 EOF block; for gzip: 1).
    pub blocks: u64,
}

impl CompressStats {
    /// Canonical JSON representation (alphabetical keys, exact integers).
    pub fn to_canonical_json(&self) -> Vec<u8> {
        format!(
            "{{\"blocks\":{},\"inputBytes\":{},\"outputBytes\":{}}}",
            self.blocks, self.input_bytes, self.output_bytes
        )
        .into_bytes()
    }
}

/// Structured error returned by [`compress`], [`compress_to_vec`], and [`parse_config`].
#[derive(Debug)]
pub enum Error {
    /// Invalid or malformed JSON scientific configuration or out-of-range parameters (exit code 3).
    InvalidConfig(String),
    /// Underlying input or output I/O failure (exit code 1).
    Io(io::Error),
}

impl Error {
    /// Contract CLI exit code (`1` = I/O, `3` = invalid config).
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::Io(_) => 1,
            Error::InvalidConfig(_) => 3,
        }
    }

    /// Stable machine-readable error kind identifier.
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::Io(_) => "io_error",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(err) => Some(err),
            Error::InvalidConfig(_) => None,
        }
    }
}

/// Fill `buf` completely from `reader` unless EOF is reached, retrying `Interrupted`.
///
/// Guarantees deterministic block boundaries regardless of OS pipe or reader chunk sizes.
fn read_chunk_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

fn compress_bgzf_via_writer<R: Read, W: Write>(
    mut reader: R,
    writer: W,
    compression_level: u32,
    threads: usize,
) -> Result<CompressStats, Error> {
    let mut bgzf = moonwater_bgzf::BgzfWriter::with_threads(writer, compression_level, threads)
        .map_err(Error::Io)?;
    let mut buf = vec![0u8; BGZF_MAX_ISIZE];
    loop {
        let n = read_chunk_exact_or_eof(&mut reader, &mut buf).map_err(Error::Io)?;
        if n == 0 {
            break;
        }
        bgzf.write_all(&buf[..n]).map_err(Error::Io)?;
    }
    let (_, stats) = bgzf.finish_with_stats().map_err(Error::Io)?;
    Ok(CompressStats {
        input_bytes: stats.input_bytes,
        output_bytes: stats.output_bytes,
        blocks: stats.blocks,
    })
}

/// Counting writer wrapper tracking exact compressed bytes written in `"gzip"` mode.
struct CountingWriter<W> {
    inner: W,
    written: u64,
}

impl<W: Write> CountingWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner, written: 0 }
    }
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written = self.written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn compress_gzip<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    level: Compression,
) -> Result<CompressStats, Error> {
    let mut buf = vec![0u8; BGZF_MAX_ISIZE];
    let first = read_chunk_exact_or_eof(&mut reader, &mut buf).map_err(Error::Io)?;
    if first == 0 {
        writer.write_all(&EMPTY_GZIP_MEMBER).map_err(Error::Io)?;
        return Ok(CompressStats {
            input_bytes: 0,
            output_bytes: EMPTY_GZIP_MEMBER.len() as u64,
            blocks: 1,
        });
    }

    let mut counting = CountingWriter::new(writer);
    counting.write_all(&GZIP_FIXED_HEADER).map_err(Error::Io)?;

    let mut encoder = DeflateEncoder::new(counting, level);
    let mut crc = Crc::new();
    let mut input_bytes: u64 = 0;

    crc.update(&buf[..first]);
    encoder.write_all(&buf[..first]).map_err(Error::Io)?;
    input_bytes = input_bytes.saturating_add(first as u64);

    loop {
        let n = read_chunk_exact_or_eof(&mut reader, &mut buf).map_err(Error::Io)?;
        if n == 0 {
            break;
        }
        crc.update(&buf[..n]);
        encoder.write_all(&buf[..n]).map_err(Error::Io)?;
        input_bytes = input_bytes.saturating_add(n as u64);
    }

    let mut counting = encoder.finish().map_err(Error::Io)?;
    counting
        .write_all(&crc.sum().to_le_bytes())
        .map_err(Error::Io)?;
    counting
        .write_all(&(input_bytes as u32).to_le_bytes())
        .map_err(Error::Io)?;

    Ok(CompressStats {
        input_bytes,
        output_bytes: counting.written,
        blocks: 1,
    })
}

/// Stream-compress arbitrary bytes from `reader` into `writer` as deterministic
/// SAMv1 §4.1 BGZF or single-member RFC 1952 gzip using default single-threaded limits.
///
/// Uses fixed `O(1)` streaming auxiliary buffers (`65,280`-byte input chunk buffer)
/// and guarantees bit-for-bit identical output across native, `wasm32-wasip1`, and
/// `wasm32-unknown-unknown` targets with zero timestamps, filenames, or OS leakage.
pub fn compress<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
) -> Result<CompressStats, Error> {
    compress_with_limits(reader, writer, config, &Limits::default())
}

/// Stream-compress arbitrary bytes from `reader` into `writer` with explicit
/// execution [`Limits`] (including deterministic `--threads <N>` parallel BGZF
/// block deflation on native targets with bit-for-bit `1T == NT` output).
pub fn compress_with_limits<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<CompressStats, Error> {
    config.validate()?;
    if limits.threads == 0 {
        return Err(Error::InvalidConfig("threads must be >= 1".to_string()));
    }
    match config.format {
        Format::Bgzf => {
            compress_bgzf_via_writer(reader, writer, config.compression_level, limits.threads)
        }
        Format::Gzip => compress_gzip(reader, writer, Compression::new(config.compression_level)),
    }
}

/// Convenience helper compressing an in-memory byte slice into a `Vec<u8>`.
pub fn compress_to_vec(input: &[u8], config: &Config) -> Result<(Vec<u8>, CompressStats), Error> {
    let mut out = Vec::new();
    let stats = compress(input, &mut out, config)?;
    Ok((out, stats))
}

/// Parse the strict JSON configuration object for `moonwater.bgzf-compress` v1.0.0.
///
/// Accepted fields (both optional; defaults applied explicitly):
/// - `"format"`: `"bgzf"` (default) or `"gzip"`
/// - `"compressionLevel"`: integer `0..=9` (default `6`)
///
/// Unknown keys, duplicate keys, wrong JSON types, floats, or out-of-range values
/// fail with [`Error::InvalidConfig`].
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    if p.peek() != Some('{') {
        return Err(Error::InvalidConfig(
            "expected JSON object `{...}`".to_string(),
        ));
    }
    p.bump();
    p.skip_ws();

    let mut format: Option<Format> = None;
    let mut compression_level: Option<u32> = None;

    if p.peek() == Some('}') {
        p.bump();
    } else {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect(':')?;
            p.skip_ws();
            match key.as_str() {
                "format" => {
                    if format.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `format`".to_string(),
                        ));
                    }
                    let val = p.parse_string()?;
                    format = Some(Format::from_str_strict(&val).ok_or_else(|| {
                        Error::InvalidConfig(format!(
                            "unsupported format `{val}`; expected `bgzf` or `gzip`"
                        ))
                    })?);
                }
                "compressionLevel" => {
                    if compression_level.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate config field `compressionLevel`".to_string(),
                        ));
                    }
                    let level = p.parse_non_negative_u32()?;
                    if level > MAX_COMPRESSION_LEVEL {
                        return Err(Error::InvalidConfig(format!(
                            "compressionLevel {level} out of range; expected integer in 0..=9"
                        )));
                    }
                    compression_level = Some(level);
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
    }

    p.skip_ws();
    if p.i != p.s.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing tokens after config JSON object".to_string(),
        ));
    }

    let cfg = Config {
        format: format.unwrap_or(Format::Bgzf),
        compression_level: compression_level.unwrap_or(DEFAULT_COMPRESSION_LEVEL),
    };
    cfg.validate()?;
    Ok(cfg)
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

    fn parse_non_negative_u32(&mut self) -> Result<u32, Error> {
        let start = self.i;
        match self.peek() {
            Some('0') => {
                self.bump();
                if matches!(self.peek(), Some('0'..='9')) {
                    return Err(Error::InvalidConfig(
                        "leading zeros are not allowed in JSON integers".to_string(),
                    ));
                }
            }
            Some('1'..='9') => {
                while matches!(self.peek(), Some('0'..='9')) {
                    self.bump();
                }
            }
            Some('-') => {
                return Err(Error::InvalidConfig(
                    "compressionLevel must be a non-negative integer in 0..=9".to_string(),
                ));
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "expected integer in 0..=9 for `compressionLevel`".to_string(),
                ));
            }
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err(Error::InvalidConfig(
                "compressionLevel must be an exact integer, not a float or exponent".to_string(),
            ));
        }
        self.s[start..self.i].parse::<u32>().map_err(|_| {
            Error::InvalidConfig(
                "compressionLevel out of range; expected integer in 0..=9".to_string(),
            )
        })
    }
}
