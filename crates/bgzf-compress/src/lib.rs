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

/// Maximum uncompressed payload bytes per BGZF block (`0xFF00` = 65,280 bytes),
/// matching `htslib`/`bgzip` block partitioning and leaving headroom below the
/// SAMv1 §4.1 65,536-byte compressed block ceiling.
pub const BGZF_MAX_ISIZE: usize = 65_280;

/// Strict SAMv1 §4.1 maximum total byte length of any single BGZF block (`BSIZE + 1 <= 65,536`).
pub const BGZF_MAX_BLOCK_SIZE: usize = 65_536;

/// Default DEFLATE compression level (balanced speed/ratio).
pub const DEFAULT_COMPRESSION_LEVEL: u32 = 6;

/// Maximum valid DEFLATE compression level (`0..=9`).
pub const MAX_COMPRESSION_LEVEL: u32 = 9;

/// Canonical 28-byte SAMv1 §4.1.2 empty BGZF EOF block appended unconditionally to every BGZF stream.
pub const BGZF_EOF_BLOCK: [u8; 28] = [
    0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
    0x1b, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Canonical 20-byte empty RFC 1952 gzip member emitted for 0-byte input in `"gzip"` mode
/// (`MTIME = 0`, `XFL = 0`, `OS = 255`, no `FNAME`/`FCOMMENT`).
pub const EMPTY_GZIP_MEMBER: [u8; 20] = [
    0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// Deterministic 10-byte RFC 1952 gzip header for `"gzip"` mode (`FLG = 0`, `MTIME = 0`, `XFL = 0`, `OS = 255`).
const GZIP_FIXED_HEADER: [u8; 10] = [0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff];

/// Fixed BGZF header (18 bytes) + trailer (8 bytes) framing overhead per block.
const BGZF_FRAMING_OVERHEAD: usize = 18 + 8;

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

/// Explicit scientific configuration for `moonwater.bgzf-compress` v0.1.0.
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

/// Compress a non-empty chunk into one (or recursively halved) SAMv1 §4.1 BGZF block(s),
/// strictly enforcing `block_len <= 65,536` (`BSIZE <= 65,535`).
fn write_bgzf_chunk<W: Write>(
    chunk: &[u8],
    level: Compression,
    scratch: &mut Vec<u8>,
    writer: &mut W,
) -> io::Result<(u64, u64)> {
    debug_assert!(!chunk.is_empty());

    scratch.clear();
    let mut encoder = DeflateEncoder::new(std::mem::take(scratch), level);
    encoder.write_all(chunk)?;
    *scratch = encoder.finish()?;

    let block_len = BGZF_FRAMING_OVERHEAD.saturating_add(scratch.len());
    if block_len > BGZF_MAX_BLOCK_SIZE {
        // Pathological incompressible expansion: deterministically split in half until
        // every emitted block strictly satisfies SAMv1 §4.1 (BSIZE + 1 <= 65,536).
        debug_assert!(chunk.len() > 1);
        let mid = chunk.len() / 2;
        let (bytes_left, blocks_left) = write_bgzf_chunk(&chunk[..mid], level, scratch, writer)?;
        let (bytes_right, blocks_right) = write_bgzf_chunk(&chunk[mid..], level, scratch, writer)?;
        return Ok((bytes_left + bytes_right, blocks_left + blocks_right));
    }

    let bsize = (block_len - 1) as u16;
    let bsize_le = bsize.to_le_bytes();
    let header: [u8; 18] = [
        0x1f,
        0x8b,
        0x08,
        0x04, // FEXTRA
        0x00,
        0x00,
        0x00,
        0x00, // MTIME = 0
        0x00, // XFL = 0
        0xff, // OS = 255 (unknown)
        0x06,
        0x00, // XLEN = 6
        b'B',
        b'C', // SI1 = 'B', SI2 = 'C'
        0x02,
        0x00, // SLEN = 2
        bsize_le[0],
        bsize_le[1], // BSIZE = block_len - 1
    ];

    let mut crc = Crc::new();
    crc.update(chunk);
    let crc32_le = crc.sum().to_le_bytes();
    let isize_le = (chunk.len() as u32).to_le_bytes();

    writer.write_all(&header)?;
    writer.write_all(scratch)?;
    writer.write_all(&crc32_le)?;
    writer.write_all(&isize_le)?;

    Ok((block_len as u64, 1))
}

fn compress_bgzf<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    level: Compression,
) -> Result<CompressStats, Error> {
    let mut buf = vec![0u8; BGZF_MAX_ISIZE];
    let mut scratch = Vec::with_capacity(BGZF_MAX_BLOCK_SIZE);
    let mut input_bytes: u64 = 0;
    let mut output_bytes: u64 = 0;
    let mut blocks: u64 = 0;

    loop {
        let n = read_chunk_exact_or_eof(&mut reader, &mut buf).map_err(Error::Io)?;
        if n == 0 {
            break;
        }
        input_bytes = input_bytes.saturating_add(n as u64);
        let (written, emitted) =
            write_bgzf_chunk(&buf[..n], level, &mut scratch, &mut writer).map_err(Error::Io)?;
        output_bytes = output_bytes.saturating_add(written);
        blocks = blocks.saturating_add(emitted);
    }

    writer.write_all(&BGZF_EOF_BLOCK).map_err(Error::Io)?;
    output_bytes = output_bytes.saturating_add(BGZF_EOF_BLOCK.len() as u64);
    blocks = blocks.saturating_add(1);

    Ok(CompressStats {
        input_bytes,
        output_bytes,
        blocks,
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
/// SAMv1 §4.1 BGZF or single-member RFC 1952 gzip.
///
/// Uses fixed `O(1)` streaming auxiliary buffers (`65,280`-byte input chunk buffer)
/// and guarantees bit-for-bit identical output across native, `wasm32-wasip1`, and
/// `wasm32-unknown-unknown` targets with zero timestamps, filenames, or OS leakage.
pub fn compress<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
) -> Result<CompressStats, Error> {
    config.validate()?;
    let level = Compression::new(config.compression_level);
    match config.format {
        Format::Bgzf => compress_bgzf(reader, writer, level),
        Format::Gzip => compress_gzip(reader, writer, level),
    }
}

/// Convenience helper compressing an in-memory byte slice into a `Vec<u8>`.
pub fn compress_to_vec(input: &[u8], config: &Config) -> Result<(Vec<u8>, CompressStats), Error> {
    let mut out = Vec::new();
    let stats = compress(input, &mut out, config)?;
    Ok((out, stats))
}

/// Parse the strict JSON configuration object for `moonwater.bgzf-compress` v0.1.0.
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
