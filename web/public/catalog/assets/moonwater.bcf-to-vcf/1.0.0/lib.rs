//! Moonwater Microtool: `moonwater.bcf-to-vcf`
//! Version: `1.0.0`
//! Contract: `specs/tools/bcf-to-vcf-v1.md` (GA4GH BCFv2.2 -> VCF 4.x, ADR-0019 Phase 2C)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter (`released`; `scientificValidation: "not-provided"`).
//! Reuses `moonwater-bcfio` (ADR-0004 pure-Rust `flate2`/`miniz_oxide`/`crc32fast`,
//! 0 new external crates, 0 C dependencies, `#![forbid(unsafe_code)]`).
//!
//! Provenance notice: This file is designed to be inspected and copied directly
//! into your own codebase. If you modify this file, update its provenance
//! identifiers—upstream Moonwater conformance evidence applies only to the
//! unmodified `1.0.0` implementation.

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, Read, Write};

use moonwater_bcfio::{
    decode_record_to_vcf_line, BcfError, BcfEvent, BcfReader, BcfRecordBuf, PushBcfDecoder,
    PushBcfError,
};

pub use moonwater_bcfio::{
    Limits, DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES, DEFAULT_MAX_RECORDS,
    DEFAULT_MAX_RECORD_BYTES, DEFAULT_THREADS,
};

/// Scientific/format configuration for `moonwater.bcf-to-vcf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Fail closed if the input stream lacks the canonical 28-byte SAMv1 §4.1.2 BGZF EOF block.
    pub require_bgzf_eof: bool,
    /// Strip `,IDX=<n>` BCF dictionary attributes from `##contig`/`##FILTER`/`##INFO`/`##FORMAT`
    /// header lines in the emitted VCF (default `true`, matching `bcftools view -Ov`).
    pub strip_idx_attributes: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            require_bgzf_eof: false,
            strip_idx_attributes: true,
        }
    }
}

/// Summary counters returned by [`convert_reader`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConvertStats {
    pub records_converted: u64,
    pub has_bgzf_eof: bool,
}

/// Structured error type for `moonwater.bcf-to-vcf`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    Bcf(BcfError),
    Io(io::Error),
}

impl Error {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::Bcf(err) => err.kind_name(),
            Error::Io(_) => "io_error",
        }
    }

    pub fn is_limit(&self) -> bool {
        match self {
            Error::InvalidConfig(_) | Error::Io(_) => false,
            Error::Bcf(err) => err.is_limit(),
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Error::InvalidConfig(_) => 2,
            Error::Bcf(err) => err.exit_code(),
            Error::Io(_) => 1,
        }
    }

    pub fn record_index(&self) -> Option<u64> {
        match self {
            Error::Bcf(err) => err.record_index(),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Bcf(err) => fmt::Display::fmt(err, f),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Bcf(err) => Some(err),
            Error::Io(err) => Some(err),
            Error::InvalidConfig(_) => None,
        }
    }
}

impl From<BcfError> for Error {
    fn from(err: BcfError) -> Self {
        Error::Bcf(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

/// Stream a BGZF/gzip BCFv2.2 reader into a plain-text VCF 4.x writer.
pub fn convert_reader<R: Read, W: Write>(
    reader: R,
    mut writer: W,
    config: &Config,
    limits: Limits,
) -> Result<ConvertStats, Error> {
    let mut bcf = BcfReader::new(reader, limits)?;
    let header_text = bcf.header().to_vcf_header_text(config.strip_idx_attributes);
    writer.write_all(header_text.as_bytes())?;

    let mut rec = BcfRecordBuf::default();
    let mut line = String::with_capacity(1024);
    let mut count = 0u64;

    while bcf.next_record(&mut rec)? {
        count += 1;
        line.clear();
        decode_record_to_vcf_line(bcf.header(), &rec, count, &mut line)?;
        writer.write_all(line.as_bytes())?;
    }

    let has_bgzf_eof = bcf.finish(config.require_bgzf_eof)?;
    writer.flush()?;
    Ok(ConvertStats {
        records_converted: count,
        has_bgzf_eof,
    })
}

/// Convert an in-memory BCFv2.2 buffer into a plain-text VCF 4.x byte vector.
pub fn convert_to_vec(input: &[u8], config: &Config, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    convert_reader(input, &mut out, config, limits)?;
    Ok(out)
}

/// Push-based incremental BCFv2.2 -> VCF 4.x stream (`moonwater-stream-v1`).
pub struct BcfToVcfStream {
    config: Config,
    decoder: PushBcfDecoder,
    line_buf: String,
}

impl BcfToVcfStream {
    pub fn new(config: Config, limits: Limits) -> Self {
        Self {
            config,
            decoder: PushBcfDecoder::new(limits),
            line_buf: String::with_capacity(1024),
        }
    }

    /// Push compressed BCF bytes and append decoded VCF bytes directly to `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let strip_idx = self.config.strip_idx_attributes;
        let line_buf = &mut self.line_buf;
        self.decoder
            .push(chunk, |event| match event {
                BcfEvent::Header(header) => {
                    let hdr = header.to_vcf_header_text(strip_idx);
                    out.extend_from_slice(hdr.as_bytes());
                    Ok(())
                }
                BcfEvent::Record {
                    header,
                    record,
                    record_index,
                } => {
                    line_buf.clear();
                    decode_record_to_vcf_line(header, record, record_index, line_buf)?;
                    out.extend_from_slice(line_buf.as_bytes());
                    Ok(())
                }
            })
            .map_err(map_push_err)
    }

    /// Finalize the BCF stream, flush trailing decoded records, and verify optional BGZF EOF.
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<bool, Error> {
        let strip_idx = self.config.strip_idx_attributes;
        let require_eof = self.config.require_bgzf_eof;
        let line_buf = &mut self.line_buf;
        self.decoder
            .finish(require_eof, |event| match event {
                BcfEvent::Header(header) => {
                    let hdr = header.to_vcf_header_text(strip_idx);
                    out.extend_from_slice(hdr.as_bytes());
                    Ok(())
                }
                BcfEvent::Record {
                    header,
                    record,
                    record_index,
                } => {
                    line_buf.clear();
                    decode_record_to_vcf_line(header, record, record_index, line_buf)?;
                    out.extend_from_slice(line_buf.as_bytes());
                    Ok(())
                }
            })
            .map_err(map_push_err)
    }
}

fn map_push_err(err: PushBcfError<Error>) -> Error {
    match err {
        PushBcfError::Bcf(e) => Error::Bcf(e),
        PushBcfError::Callback(e) => e,
    }
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser
// ---------------------------------------------------------------------------

/// Parse strict JSON configuration for `moonwater.bcf-to-vcf`.
///
/// Accepts `{}` or any subset of `requireBgzfEof` (bool, default `false`) and
/// `stripIdxAttributes` (bool, default `true`). Rejects unknown keys, duplicate
/// keys, wrong types, and trailing tokens.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| Error::InvalidConfig(format!("config is not valid UTF-8: {e}")))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Config::default());
    }
    let mut p = JsonParser::new(trimmed.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut cfg = Config::default();
    let mut seen_require_eof = false;
    let mut seen_strip_idx = false;

    if p.peek() == Some(b'}') {
        p.pos += 1;
        p.expect_eof()?;
        return Ok(cfg);
    }

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect_byte(b':')?;
        p.skip_ws();
        match key.as_str() {
            "requireBgzfEof" => {
                if seen_require_eof {
                    return Err(Error::InvalidConfig(
                        "duplicate config key `requireBgzfEof`".to_string(),
                    ));
                }
                seen_require_eof = true;
                cfg.require_bgzf_eof = p.parse_bool("requireBgzfEof")?;
            }
            "stripIdxAttributes" => {
                if seen_strip_idx {
                    return Err(Error::InvalidConfig(
                        "duplicate config key `stripIdxAttributes`".to_string(),
                    ));
                }
                seen_strip_idx = true;
                cfg.strip_idx_attributes = p.parse_bool("stripIdxAttributes")?;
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
            Some(b'}') => {
                p.pos += 1;
                break;
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "expected `,` or `}` in config JSON object".to_string(),
                ));
            }
        }
    }

    p.expect_eof()?;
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

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), Error> {
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(Error::InvalidConfig(format!(
                "expected `{}` at byte {}",
                expected as char, self.pos
            )))
        }
    }

    fn expect_eof(&mut self) -> Result<(), Error> {
        self.skip_ws();
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(Error::InvalidConfig(format!(
                "unexpected trailing token at byte {}",
                self.pos
            )))
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let esc = self
                    .peek()
                    .ok_or_else(|| Error::InvalidConfig("unterminated escape".to_string()))?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    _ => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported JSON escape `\\{}`",
                            esc as char
                        )));
                    }
                }
            } else if b < 0x20 {
                return Err(Error::InvalidConfig(
                    "unescaped control character in JSON string".to_string(),
                ));
            } else {
                out.push(b as char);
            }
        }
        Err(Error::InvalidConfig("unterminated JSON string".to_string()))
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
                "field `{field}` must be a JSON boolean"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_classification_separates_io_from_limits() {
        let io_err = Error::Io(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
        assert!(!io_err.is_limit());
        assert_eq!(io_err.exit_code(), 1);
        assert_eq!(io_err.kind_name(), "io_error");

        let bcf_io = Error::Bcf(BcfError::Io(io::Error::other("disk failure")));
        assert!(!bcf_io.is_limit());
        assert_eq!(bcf_io.exit_code(), 1);
        assert_eq!(bcf_io.kind_name(), "io_error");

        let decomp = Error::Bcf(BcfError::DecompressedTooLarge { limit: 16 });
        assert!(decomp.is_limit());
        assert_eq!(decomp.exit_code(), 1);
        assert_eq!(decomp.kind_name(), "decompressed_too_large");

        let lim = Error::Bcf(BcfError::LimitExceeded {
            detail: "too many records".to_string(),
        });
        assert!(lim.is_limit());
        assert_eq!(lim.exit_code(), 1);
        assert_eq!(lim.kind_name(), "limit_exceeded");

        let cfg = Error::InvalidConfig("bad key".to_string());
        assert!(!cfg.is_limit());
        assert_eq!(cfg.exit_code(), 2);
    }
}
