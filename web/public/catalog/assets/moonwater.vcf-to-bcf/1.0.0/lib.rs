//! Moonwater Microtool: `moonwater.vcf-to-bcf`
//! Version: `1.0.0`
//! Contract: `specs/tools/vcf-to-bcf-v1.md` (VCF 4.x -> GA4GH BCFv2.2 BGZF, ADR-0019 Phase 2C)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter (`released`; `scientificValidation: "not-provided"`).
//! Reuses `moonwater-bcfio` and `moonwater-bamio::BgzfWriter` (ADR-0004 pure-Rust
//! `flate2`/`miniz_oxide`/`crc32fast`, 0 new external crates, 0 C dependencies,
//! `#![forbid(unsafe_code)]`).
//!
//! Provenance notice: This file is designed to be inspected and copied directly
//! into your own codebase. If you modify this file, update its provenance
//! identifiers—upstream Moonwater conformance evidence applies only to the
//! unmodified `1.0.0` implementation.

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};

use moonwater_bcfio::{
    encode_vcf_fields_to_record, BcfError, BcfHeader, BcfRecordBuf, BcfWriter,
    DEFAULT_COMPRESSION_LEVEL, DEFAULT_MAX_HEADER_TEXT_BYTES, DEFAULT_MAX_RECORDS, DEFAULT_THREADS,
    MAX_COMPRESSION_LEVEL,
};

pub use moonwater_bcfio::BGZF_EOF_BLOCK;

/// Default per-line byte limit for plain-text VCF input (1 MiB).
pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;

/// Scientific/format configuration for `moonwater.vcf-to-bcf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// DEFLATE compression level (`0..=9`, default `6`).
    pub compression_level: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            compression_level: DEFAULT_COMPRESSION_LEVEL,
        }
    }
}

/// Defensive execution limits for `moonwater.vcf-to-bcf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum byte length allowed for a single plain-text VCF input line.
    pub max_line_bytes: usize,
    /// Maximum total header text bytes before `#CHROM`.
    pub max_header_bytes: usize,
    /// Maximum number of variant records permitted.
    pub max_records: u64,
    /// Explicit worker thread count (`>= 1`) for parallel BGZF block compression on native.
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_header_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_records: DEFAULT_MAX_RECORDS,
            threads: DEFAULT_THREADS,
        }
    }
}

impl Limits {
    pub const fn new(max_line_bytes: usize, max_records: u64) -> Self {
        Self {
            max_line_bytes,
            max_header_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_records,
            threads: DEFAULT_THREADS,
        }
    }

    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = if threads == 0 { 1 } else { threads };
        self
    }
}

/// Summary counters returned by [`convert_reader`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConvertStats {
    pub records_converted: u64,
}

/// Structured error type for `moonwater.vcf-to-bcf`.
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    CompressedInput { format: &'static str },
    InvalidUtf8 { line: u64, detail: String },
    LineTooLong { line: u64, limit: usize },
    Bcf(BcfError),
    Io(io::Error),
}

impl Error {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::CompressedInput { .. } => "compressed_input",
            Error::InvalidUtf8 { .. } => "invalid_utf8",
            Error::LineTooLong { .. } => "line_too_long",
            Error::Bcf(err) => err.kind_name(),
            Error::Io(_) => "io_error",
        }
    }

    pub fn is_limit(&self) -> bool {
        match self {
            Error::LineTooLong { .. } => true,
            Error::Bcf(err) => err.is_limit(),
            _ => false,
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Error::InvalidConfig(_) | Error::CompressedInput { .. } | Error::InvalidUtf8 { .. } => {
                2
            }
            Error::LineTooLong { .. } | Error::Io(_) => 1,
            Error::Bcf(err) => err.exit_code(),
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
            Error::CompressedInput { format } => write!(
                f,
                "compressed input detected ({format}); moonwater.vcf-to-bcf requires plain-text VCF 4.x (decompress first with moonwater.gzip-decompress)"
            ),
            Error::InvalidUtf8 { line, detail } => {
                write!(f, "invalid UTF-8 on VCF line {line}: {detail}")
            }
            Error::LineTooLong { line, limit } => {
                write!(f, "VCF line {line} exceeds max_line_bytes ({limit})")
            }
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
            _ => None,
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

fn detect_compressed_magic(prefix: &[u8]) -> Option<&'static str> {
    if prefix.len() >= 2 && prefix[0] == 0x1f && prefix[1] == 0x8b {
        return Some("gzip/BGZF");
    }
    if prefix.len() >= 3 && prefix[0] == b'B' && prefix[1] == b'Z' && prefix[2] == b'h' {
        return Some("bzip2");
    }
    if prefix.len() >= 6 && prefix[..6] == [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00] {
        return Some("xz");
    }
    if prefix.len() >= 4 && prefix[..4] == [0x28, 0xb5, 0x2f, 0xfd] {
        return Some("zstd");
    }
    None
}

fn encode_vcf_data_line(
    header: &BcfHeader,
    line: &str,
    record_index: u64,
    rec_buf: &mut BcfRecordBuf,
) -> Result<(), Error> {
    let cols: Vec<&str> = line.split('\t').collect();
    if cols.len() < 8 {
        return Err(Error::Bcf(BcfError::InvalidRecord {
            record_index,
            detail: format!(
                "expected at least 8 tab-separated VCF columns, found {}",
                cols.len()
            ),
        }));
    }
    let pos1: u64 = cols[1].parse().map_err(|_| {
        Error::Bcf(BcfError::InvalidRecord {
            record_index,
            detail: "invalid VCF POS integer".to_string(),
        })
    })?;
    let (format_raw, samples_raw) = if cols.len() == 8 {
        (None, &[][..])
    } else if cols.len() == 9 {
        return Err(Error::Bcf(BcfError::InvalidRecord {
            record_index,
            detail: "VCF record has 9 columns (FORMAT present without any sample values)"
                .to_string(),
        }));
    } else {
        (Some(cols[8]), &cols[9..])
    };

    encode_vcf_fields_to_record(
        header,
        record_index,
        cols[0],
        pos1,
        cols[2],
        cols[3],
        cols[4],
        cols[5],
        cols[6],
        cols[7],
        format_raw,
        samples_raw,
        rec_buf,
    )?;
    Ok(())
}

/// Stream a plain-text VCF 4.x reader into a deterministic BGZF GA4GH BCFv2.2 writer.
pub fn convert_reader<R: Read, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: Limits,
) -> Result<ConvertStats, Error> {
    if config.compression_level > MAX_COMPRESSION_LEVEL {
        return Err(Error::InvalidConfig(format!(
            "compressionLevel {} exceeds maximum {MAX_COMPRESSION_LEVEL}",
            config.compression_level
        )));
    }

    let mut br = BufReader::with_capacity(64 * 1024, reader);
    let mut header_text = String::new();
    let mut line_buf = Vec::with_capacity(1024);
    let mut line_no = 0u64;
    let mut checked_magic = false;
    let mut header_opt: Option<BcfHeader> = None;

    // 1. Read header lines up to `#CHROM\t...`
    loop {
        line_buf.clear();
        let n = read_bounded_line(&mut br, &mut line_buf, limits.max_line_bytes, line_no + 1)?;
        if n == 0 {
            break;
        }
        line_no += 1;
        if !checked_magic {
            checked_magic = true;
            if let Some(fmt) = detect_compressed_magic(&line_buf) {
                return Err(Error::CompressedInput { format: fmt });
            }
        }
        let line_str = std::str::from_utf8(&line_buf).map_err(|e| Error::InvalidUtf8 {
            line: line_no,
            detail: e.to_string(),
        })?;
        let clean = line_str
            .strip_suffix('\n')
            .unwrap_or(line_str)
            .strip_suffix('\r')
            .unwrap_or_else(|| line_str.strip_suffix('\n').unwrap_or(line_str));
        if clean.is_empty() {
            continue;
        }
        if clean.starts_with('#') {
            if header_text.len().saturating_add(clean.len() + 1) > limits.max_header_bytes {
                return Err(Error::Bcf(BcfError::LimitExceeded {
                    detail: format!(
                        "VCF header exceeds max_header_bytes ({})",
                        limits.max_header_bytes
                    ),
                }));
            }
            header_text.push_str(clean);
            header_text.push('\n');
            if clean.starts_with("#CHROM\t") {
                header_opt = Some(BcfHeader::parse(&header_text)?);
                break;
            }
        } else {
            return Err(Error::Bcf(BcfError::InvalidHeader {
                detail: format!("encountered variant data on line {line_no} before #CHROM header"),
            }));
        }
    }

    let header = header_opt.ok_or_else(|| {
        Error::Bcf(BcfError::InvalidHeader {
            detail: "missing #CHROM header line in VCF input".to_string(),
        })
    })?;

    let mut bcf_writer =
        BcfWriter::with_threads(writer, &header, config.compression_level, limits.threads)?;
    let mut rec_buf = BcfRecordBuf::default();
    let mut records = 0u64;

    loop {
        line_buf.clear();
        let n = read_bounded_line(&mut br, &mut line_buf, limits.max_line_bytes, line_no + 1)?;
        if n == 0 {
            break;
        }
        line_no += 1;
        let line_str = std::str::from_utf8(&line_buf).map_err(|e| Error::InvalidUtf8 {
            line: line_no,
            detail: e.to_string(),
        })?;
        let clean = line_str
            .strip_suffix('\n')
            .unwrap_or(line_str)
            .strip_suffix('\r')
            .unwrap_or_else(|| line_str.strip_suffix('\n').unwrap_or(line_str));
        if clean.is_empty() {
            continue;
        }
        records += 1;
        if records > limits.max_records {
            return Err(Error::Bcf(BcfError::LimitExceeded {
                detail: format!(
                    "VCF record count exceeded max_records ({})",
                    limits.max_records
                ),
            }));
        }
        encode_vcf_data_line(&header, clean, records, &mut rec_buf)?;
        bcf_writer.write_record(&rec_buf)?;
    }

    bcf_writer.finish()?;
    Ok(ConvertStats {
        records_converted: records,
    })
}

/// Convert an in-memory plain-text VCF 4.x slice into deterministic BGZF BCFv2.2 bytes.
pub fn convert_to_vec(input: &[u8], config: &Config, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    convert_reader(input, &mut out, config, limits)?;
    Ok(out)
}

fn read_bounded_line<R: BufRead>(
    br: &mut R,
    dst: &mut Vec<u8>,
    max_line_bytes: usize,
    line_no: u64,
) -> Result<usize, Error> {
    let mut total = 0usize;
    loop {
        let avail = br.fill_buf()?;
        if avail.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total.saturating_add(take) > max_line_bytes {
                return Err(Error::LineTooLong {
                    line: line_no,
                    limit: max_line_bytes,
                });
            }
            dst.extend_from_slice(&avail[..take]);
            br.consume(take);
            total += take;
            return Ok(total);
        }
        let take = avail.len();
        if total.saturating_add(take) > max_line_bytes {
            return Err(Error::LineTooLong {
                line: line_no,
                limit: max_line_bytes,
            });
        }
        dst.extend_from_slice(avail);
        br.consume(take);
        total += take;
    }
}

/// Push-based incremental plain-text VCF 4.x -> BGZF BCFv2.2 stream (`moonwater-stream-v1`).
pub struct VcfToBcfStream {
    config: Config,
    limits: Limits,
    magic_buf: Vec<u8>,
    magic_checked: bool,
    pending_line: Vec<u8>,
    line_no: u64,
    header_text: String,
    header: Option<BcfHeader>,
    writer: Option<BcfWriter<Vec<u8>>>,
    rec_buf: BcfRecordBuf,
    records: u64,
}

impl VcfToBcfStream {
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        if config.compression_level > MAX_COMPRESSION_LEVEL {
            return Err(Error::InvalidConfig(format!(
                "compressionLevel {} exceeds maximum {MAX_COMPRESSION_LEVEL}",
                config.compression_level
            )));
        }
        Ok(Self {
            config,
            limits,
            magic_buf: Vec::with_capacity(6),
            magic_checked: false,
            pending_line: Vec::with_capacity(1024),
            line_no: 0,
            header_text: String::new(),
            header: None,
            writer: None,
            rec_buf: BcfRecordBuf::default(),
            records: 0,
        })
    }

    /// Push plain-text VCF bytes and append any completed BGZF BCF blocks into `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        if chunk.is_empty() {
            return Ok(());
        }

        if !self.magic_checked {
            let need = 6 - self.magic_buf.len();
            let take = need.min(chunk.len());
            self.magic_buf.extend_from_slice(&chunk[..take]);
            if let Some(fmt) = detect_compressed_magic(&self.magic_buf) {
                return Err(Error::CompressedInput { format: fmt });
            }
            if self.magic_buf.len() == 6 {
                self.magic_checked = true;
            }
        }

        let mut start = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'\n' {
                let seg = &chunk[start..=i];
                if self.pending_line.len().saturating_add(seg.len()) > self.limits.max_line_bytes {
                    return Err(Error::LineTooLong {
                        line: self.line_no + 1,
                        limit: self.limits.max_line_bytes,
                    });
                }
                self.pending_line.extend_from_slice(seg);
                self.process_pending_line(out)?;
                self.pending_line.clear();
                start = i + 1;
            }
        }

        if start < chunk.len() {
            let rem = &chunk[start..];
            if self.pending_line.len().saturating_add(rem.len()) > self.limits.max_line_bytes {
                return Err(Error::LineTooLong {
                    line: self.line_no + 1,
                    limit: self.limits.max_line_bytes,
                });
            }
            self.pending_line.extend_from_slice(rem);
        }

        Ok(())
    }

    /// Finalize the VCF stream, emit remaining BGZF blocks + canonical EOF block into `out`.
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        if !self.magic_checked {
            if let Some(fmt) = detect_compressed_magic(&self.magic_buf) {
                return Err(Error::CompressedInput { format: fmt });
            }
        }
        if !self.pending_line.is_empty() {
            self.process_pending_line(out)?;
            self.pending_line.clear();
        }
        let writer = self.writer.take().ok_or_else(|| {
            Error::Bcf(BcfError::InvalidHeader {
                detail: "missing #CHROM header line in VCF input".to_string(),
            })
        })?;
        let final_bytes = writer.finish()?;
        out.extend_from_slice(&final_bytes);
        Ok(())
    }

    fn process_pending_line(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        self.line_no += 1;
        let line_str = std::str::from_utf8(&self.pending_line).map_err(|e| Error::InvalidUtf8 {
            line: self.line_no,
            detail: e.to_string(),
        })?;
        let clean = line_str
            .strip_suffix('\n')
            .unwrap_or(line_str)
            .strip_suffix('\r')
            .unwrap_or_else(|| line_str.strip_suffix('\n').unwrap_or(line_str));
        if clean.is_empty() {
            return Ok(());
        }

        if self.header.is_none() {
            if !clean.starts_with('#') {
                return Err(Error::Bcf(BcfError::InvalidHeader {
                    detail: format!(
                        "encountered variant data on line {} before #CHROM header",
                        self.line_no
                    ),
                }));
            }
            if self.header_text.len().saturating_add(clean.len() + 1) > self.limits.max_header_bytes
            {
                return Err(Error::Bcf(BcfError::LimitExceeded {
                    detail: format!(
                        "VCF header exceeds max_header_bytes ({})",
                        self.limits.max_header_bytes
                    ),
                }));
            }
            self.header_text.push_str(clean);
            self.header_text.push('\n');
            if clean.starts_with("#CHROM\t") {
                let hdr = BcfHeader::parse(&self.header_text)?;
                let mut writer = BcfWriter::new(Vec::new(), &hdr, self.config.compression_level)?;
                drain_writer(&mut writer, out);
                self.header = Some(hdr);
                self.writer = Some(writer);
                self.header_text.clear();
                self.header_text.shrink_to_fit();
            }
            return Ok(());
        }

        self.records += 1;
        if self.records > self.limits.max_records {
            return Err(Error::Bcf(BcfError::LimitExceeded {
                detail: format!(
                    "VCF record count exceeded max_records ({})",
                    self.limits.max_records
                ),
            }));
        }
        let header = self.header.as_ref().unwrap();
        encode_vcf_data_line(header, clean, self.records, &mut self.rec_buf)?;
        let writer = self.writer.as_mut().unwrap();
        writer.write_record(&self.rec_buf)?;
        drain_writer(writer, out);
        Ok(())
    }
}

fn drain_writer(writer: &mut BcfWriter<Vec<u8>>, out: &mut Vec<u8>) {
    let buf = writer.inner_mut();
    if !buf.is_empty() {
        out.extend_from_slice(buf);
        buf.clear();
    }
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser
// ---------------------------------------------------------------------------

/// Parse strict JSON configuration for `moonwater.vcf-to-bcf`.
///
/// Accepts `{}` or `{"compressionLevel": 0..=9}` (default `6`). Rejects unknown keys,
/// duplicate keys, non-integer/out-of-range values, and trailing tokens.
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
    let mut seen_level = false;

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
            "compressionLevel" => {
                if seen_level {
                    return Err(Error::InvalidConfig(
                        "duplicate config key `compressionLevel`".to_string(),
                    ));
                }
                seen_level = true;
                let lvl = p.parse_u32("compressionLevel")?;
                if lvl > MAX_COMPRESSION_LEVEL {
                    return Err(Error::InvalidConfig(format!(
                        "compressionLevel must be in 0..={MAX_COMPRESSION_LEVEL}, got {lvl}"
                    )));
                }
                cfg.compression_level = lvl;
            }
            other => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config key `{other}`"
                )));
            }
        }
        p.skip_ws();
        match p.peek() {
            Some(b',') => p.pos += 1,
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

    fn parse_u32(&mut self, field: &str) -> Result<u32, Error> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be a non-negative JSON integer"
            )));
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "field `{field}` must be an integer, not a float"
            )));
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos]).unwrap();
        if raw.len() > 1 && raw.starts_with('0') {
            return Err(Error::InvalidConfig(format!(
                "leading zeros not allowed in JSON integer for `{field}`"
            )));
        }
        raw.parse::<u32>()
            .map_err(|_| Error::InvalidConfig(format!("integer out of range for `{field}`: {raw}")))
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

        let line_lim = Error::LineTooLong { line: 3, limit: 8 };
        assert!(line_lim.is_limit());
        assert_eq!(line_lim.exit_code(), 1);
        assert_eq!(line_lim.kind_name(), "line_too_long");

        let bcf_lim = Error::Bcf(BcfError::LimitExceeded {
            detail: "too many records".to_string(),
        });
        assert!(bcf_lim.is_limit());
        assert_eq!(bcf_lim.exit_code(), 1);
        assert_eq!(bcf_lim.kind_name(), "limit_exceeded");

        let bad_cfg = Error::InvalidConfig("bad level".to_string());
        assert!(!bad_cfg.is_limit());
        assert_eq!(bad_cfg.exit_code(), 2);
    }
}
