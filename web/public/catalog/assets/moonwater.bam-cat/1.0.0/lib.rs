//! Moonwater Microtool: `moonwater.bam-cat`
//! Version: `1.0.0`
//! Contract: `specs/tools/bam-cat-v1.md` (ADR-0026)
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter reusing `moonwater-bamio` (ADR-0004/ADR-0012
//! pure-Rust `flate2` / `miniz_oxide` + `crc32fast`, 0 new external crates,
//! `#![forbid(unsafe_code)]`, 0 WASM host imports).
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Read, Write};

pub use moonwater_bamio::{
    Limits, ReferenceSeq, BGZF_EOF_BLOCK, BGZF_MAX_BLOCK_SIZE, DEFAULT_COMPRESSION_LEVEL,
    DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_HEADER_TEXT_BYTES, DEFAULT_MAX_REFERENCES,
    DEFAULT_MAX_REF_NAME_BYTES, MAX_COMPRESSION_LEVEL,
};

use moonwater_bamio::{
    compress_bgzf_bytes_into, inflate_bgzf_block, parse_bgzf_block_meta, probe_bgzf_block_len,
    BamError, BgzfHeaderStatus,
};

/// Default maximum input BAM items permitted in a single concatenation session (100,000).
pub const DEFAULT_MAX_ITEMS: u64 = 100_000;

/// Header compatibility policy across concatenated BAM inputs (`specs/tools/bam-cat-v1.md` §4.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HeaderPolicy {
    /// Emit input #1's SAM header verbatim and fail closed if any input `2..N`
    /// declares an `@RG` `ID` not present in input #1's header.
    #[default]
    Strict,
    /// Emit input #1's SAM header verbatim and enforce binary `@SQ` reference
    /// dictionary equality only (`samtools cat` parity).
    First,
}

impl HeaderPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            HeaderPolicy::Strict => "strict",
            HeaderPolicy::First => "first",
        }
    }
}

/// Explicit scientific configuration for `moonwater.bam-cat` (`schema.moonwater.bam-cat.v1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Header compatibility policy (`"strict"` default, or `"first"`).
    pub header_policy: HeaderPolicy,
    /// When `true`, inflate and verify DEFLATE/CRC32/ISIZE on every body BGZF block
    /// before emitting its verified raw bytes (default: `false`).
    pub verify_blocks: bool,
    /// BGZF DEFLATE level (`0..=9`, default `6`) used only for the single
    /// header/record boundary BGZF block re-compressed per input `2..N`.
    pub compression_level: u32,
    /// When `true`, fail closed with exit code `2` (`missing_bgzf_eof`) if any
    /// input BAM lacks the trailing 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK`.
    pub require_bgzf_eof: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            header_policy: HeaderPolicy::Strict,
            verify_blocks: false,
            compression_level: DEFAULT_COMPRESSION_LEVEL,
            require_bgzf_eof: false,
        }
    }
}

impl Config {
    /// Validate scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.compression_level > MAX_COMPRESSION_LEVEL {
            return Err(Error::InvalidConfig(format!(
                "compressionLevel {} exceeds maximum {MAX_COMPRESSION_LEVEL}",
                self.compression_level
            )));
        }
        Ok(())
    }
}

/// Structured PHI-safe error returned by `moonwater.bam-cat`.
///
/// Error messages never echo read names (`QNAME`), biological sequences (`SEQ`),
/// quality scores (`QUAL`), SAM header lines, reference names, `@RG` IDs, or
/// auxiliary tag payloads (Constitution Article 3, ADR-0010).
#[derive(Debug)]
pub enum Error {
    InvalidConfig(String),
    TooFewInputItems,
    UnterminatedStreamItem,
    InvalidBgzf { item: u64, message: String },
    InvalidBam { item: u64, message: String },
    MissingBgzfEof { item: u64 },
    TruncatedInput { item: u64, message: String },
    ReferenceDictionaryMismatch { item: u64, message: String },
    HeaderReadGroupMismatch { item: u64 },
    HeaderTextTooLarge { item: u64, limit: usize },
    TooManyReferences { item: u64, limit: u32 },
    RefNameTooLong { item: u64, limit: usize },
    DecompressedTooLarge { item: u64, limit: u64 },
    TooManyItems { limit: u64 },
    Overflow,
    Io(io::Error),
}

impl Error {
    /// Stable machine-readable snake_case error kind identifier (`specs/tools/bam-cat-v1.md` §7).
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::TooFewInputItems => "too_few_input_items",
            Error::UnterminatedStreamItem => "unterminated_stream_item",
            Error::InvalidBgzf { .. } => "invalid_bgzf",
            Error::InvalidBam { .. } => "invalid_bam",
            Error::MissingBgzfEof { .. } => "missing_bgzf_eof",
            Error::TruncatedInput { .. } => "truncated_input",
            Error::ReferenceDictionaryMismatch { .. } => "reference_dictionary_mismatch",
            Error::HeaderReadGroupMismatch { .. } => "header_read_group_mismatch",
            Error::HeaderTextTooLarge { .. } => "header_text_too_large",
            Error::TooManyReferences { .. } => "too_many_references",
            Error::RefNameTooLong { .. } => "ref_name_too_long",
            Error::DecompressedTooLarge { .. } => "decompressed_too_large",
            Error::TooManyItems { .. } => "too_many_items",
            Error::Overflow => "overflow",
            Error::Io(_) => "io_error",
        }
    }

    /// Returns `true` when the error was caused by a defensive execution limit or overflow.
    pub const fn is_limit(&self) -> bool {
        matches!(
            self,
            Error::HeaderTextTooLarge { .. }
                | Error::TooManyReferences { .. }
                | Error::RefNameTooLong { .. }
                | Error::DecompressedTooLarge { .. }
                | Error::TooManyItems { .. }
                | Error::Overflow
        )
    }

    /// Contract CLI exit code (`1` = I/O, `2` = input, `3` = config, `4` = limit).
    pub const fn exit_code(&self) -> u8 {
        match self {
            Error::Io(_) => 1,
            Error::InvalidConfig(_) | Error::TooFewInputItems | Error::UnterminatedStreamItem => 3,
            Error::HeaderTextTooLarge { .. }
            | Error::TooManyReferences { .. }
            | Error::RefNameTooLong { .. }
            | Error::DecompressedTooLarge { .. }
            | Error::TooManyItems { .. }
            | Error::Overflow => 4,
            Error::InvalidBgzf { .. }
            | Error::InvalidBam { .. }
            | Error::MissingBgzfEof { .. }
            | Error::TruncatedInput { .. }
            | Error::ReferenceDictionaryMismatch { .. }
            | Error::HeaderReadGroupMismatch { .. } => 2,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidConfig(msg) => write!(f, "invalid configuration: {msg}"),
            Error::TooFewInputItems => {
                write!(f, "bam-cat requires at least 1 input BAM item")
            }
            Error::UnterminatedStreamItem => {
                write!(
                    f,
                    "cannot finish bam-cat while an input BAM item is still open"
                )
            }
            Error::InvalidBgzf { item, message } => {
                write!(f, "input item {item}: invalid BGZF stream: {message}")
            }
            Error::InvalidBam { item, message } => {
                write!(f, "input item {item}: invalid BAM stream: {message}")
            }
            Error::MissingBgzfEof { item } => write!(
                f,
                "input item {item}: missing trailing 28-byte SAMv1 BGZF EOF marker"
            ),
            Error::TruncatedInput { item, message } => {
                write!(f, "input item {item}: truncated input: {message}")
            }
            Error::ReferenceDictionaryMismatch { item, message } => write!(
                f,
                "input item {item}: reference sequence dictionary mismatch: {message}"
            ),
            Error::HeaderReadGroupMismatch { item } => write!(
                f,
                "input item {item}: SAM header declares an @RG ID not present in input item 1 (use headerPolicy=\"first\" to bypass)"
            ),
            Error::HeaderTextTooLarge { item, limit } => write!(
                f,
                "input item {item}: BAM header text exceeds max_header_text_bytes limit ({limit} bytes)"
            ),
            Error::TooManyReferences { item, limit } => write!(
                f,
                "input item {item}: BAM reference dictionary exceeds max_references limit ({limit})"
            ),
            Error::RefNameTooLong { item, limit } => write!(
                f,
                "input item {item}: BAM reference name exceeds max_ref_name_bytes limit ({limit} bytes)"
            ),
            Error::DecompressedTooLarge { item, limit } => write!(
                f,
                "input item {item}: decompressed BAM header exceeds max_decompressed_bytes limit ({limit} bytes)"
            ),
            Error::TooManyItems { limit } => {
                write!(f, "input item count exceeds max_items limit ({limit})")
            }
            Error::Overflow => write!(f, "exact integer counter overflowed"),
            Error::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {}

/// Format an [`Error`] as canonical compact Error Contract v2 JSON (`ADR-0010`).
pub fn format_error_json(err: &Error) -> String {
    let mut out = String::new();
    out.push_str("{\"kind\":");
    push_json_string(&mut out, err.kind_name());
    out.push_str(",\"message\":");
    push_json_string(&mut out, &err.to_string());
    out.push('}');
    out
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

// ============================================================================
// Strict zero-dependency JSON configuration parser (`schema.moonwater.bam-cat.v1`)
// ============================================================================

/// Parse strict UTF-8 JSON configuration bytes into [`Config`].
///
/// An empty byte slice or `{}` selects all defaults. Unknown keys, duplicate
/// keys, invalid UTF-8, wrong JSON types, out-of-range integers, or trailing
/// bytes fail closed with [`Error::InvalidConfig`].
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    if bytes.is_empty() {
        return Ok(Config::default());
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config must be valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut cfg = Config::default();
    let mut seen_header_policy = false;
    let mut seen_verify_blocks = false;
    let mut seen_compression_level = false;
    let mut seen_require_eof = false;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();

            match key.as_str() {
                "headerPolicy" => {
                    if seen_header_policy {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `headerPolicy`".to_string(),
                        ));
                    }
                    seen_header_policy = true;
                    let val = p.parse_string()?;
                    cfg.header_policy = match val.as_str() {
                        "strict" => HeaderPolicy::Strict,
                        "first" => HeaderPolicy::First,
                        other => {
                            return Err(Error::InvalidConfig(format!(
                                "invalid headerPolicy `{other}` (expected `strict` or `first`)"
                            )));
                        }
                    };
                }
                "verifyBlocks" => {
                    if seen_verify_blocks {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `verifyBlocks`".to_string(),
                        ));
                    }
                    seen_verify_blocks = true;
                    cfg.verify_blocks = p.parse_bool("verifyBlocks")?;
                }
                "compressionLevel" => {
                    if seen_compression_level {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `compressionLevel`".to_string(),
                        ));
                    }
                    seen_compression_level = true;
                    let val = p.parse_u64("compressionLevel")?;
                    if val > u64::from(MAX_COMPRESSION_LEVEL) {
                        return Err(Error::InvalidConfig(format!(
                            "compressionLevel {val} out of range (expected 0..={MAX_COMPRESSION_LEVEL})"
                        )));
                    }
                    cfg.compression_level = val as u32;
                }
                "requireBgzfEof" => {
                    if seen_require_eof {
                        return Err(Error::InvalidConfig(
                            "duplicate config key `requireBgzfEof`".to_string(),
                        ));
                    }
                    seen_require_eof = true;
                    cfg.require_bgzf_eof = p.parse_bool("requireBgzfEof")?;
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
                Some(b'}') => break,
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in config JSON object".to_string(),
                    ));
                }
            }
        }
    }

    p.expect_byte(b'}')?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing bytes after config JSON object".to_string(),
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
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{}` in config JSON",
                expected as char
            ))),
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or_else(|| {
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
                    b'u' => {
                        let code = self.parse_hex4()?;
                        let ch = char::from_u32(u32::from(code)).ok_or_else(|| {
                            Error::InvalidConfig("unsupported surrogate escape in config".into())
                        })?;
                        out.push(ch);
                    }
                    _ => {
                        return Err(Error::InvalidConfig(
                            "invalid escape sequence in config string".to_string(),
                        ));
                    }
                }
            } else if b < 0x20 {
                return Err(Error::InvalidConfig(
                    "unescaped control character in config string".to_string(),
                ));
            } else {
                let tail = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| Error::InvalidConfig("config must be valid UTF-8".to_string()))?;
                let ch = tail.chars().next().ok_or_else(|| {
                    Error::InvalidConfig("unterminated string in config JSON".to_string())
                })?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(Error::InvalidConfig(
            "unterminated string in config JSON".to_string(),
        ))
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        let end = self
            .pos
            .checked_add(4)
            .filter(|&e| e <= self.bytes.len())
            .ok_or_else(|| {
                Error::InvalidConfig("truncated \\uXXXX escape in config JSON".to_string())
            })?;
        let mut val: u16 = 0;
        for &b in &self.bytes[self.pos..end] {
            let digit = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a' + 10),
                b'A'..=b'F' => u16::from(b - b'A' + 10),
                _ => {
                    return Err(Error::InvalidConfig(
                        "invalid hex digit in \\uXXXX escape in config JSON".to_string(),
                    ));
                }
            };
            val = (val << 4) | digit;
        }
        self.pos = end;
        Ok(val)
    }

    fn parse_bool(&mut self, key: &str) -> Result<bool, Error> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "config key `{key}` must be a boolean"
            )))
        }
    }

    fn parse_u64(&mut self, key: &str) -> Result<u64, Error> {
        let start = self.pos;
        let first = self.peek().ok_or_else(|| {
            Error::InvalidConfig(format!("expected non-negative integer for `{key}`"))
        })?;
        if !first.is_ascii_digit() {
            return Err(Error::InvalidConfig(format!(
                "config key `{key}` must be a non-negative integer"
            )));
        }
        let mut acc: u64 = 0;
        while let Some(b) = self.peek() {
            if !b.is_ascii_digit() {
                break;
            }
            if self.pos == start + 1 && first == b'0' {
                return Err(Error::InvalidConfig(format!(
                    "leading zero not permitted in JSON integer for `{key}`"
                )));
            }
            acc = acc
                .checked_mul(10)
                .and_then(|v| v.checked_add(u64::from(b - b'0')))
                .ok_or_else(|| Error::InvalidConfig(format!("config key `{key}` overflows u64")))?;
            self.pos += 1;
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "config key `{key}` must be an integer, not a floating-point number"
            )));
        }
        Ok(acc)
    }
}

// ============================================================================
// Incremental SAMv1 §4.2 BAM header parser with exact block-offset tracking
// ============================================================================

/// Incremental line-by-line `@RG` `ID` extractor over raw SAM header text bytes.
///
/// Uses `O(max_rg_line_len + num_rg_ids)` memory so even a multi-megabyte header
/// is scanned without buffering the full SAM header text in RAM.
#[derive(Default)]
struct RgIdScanner {
    at_line_start: bool,
    capturing_rg: bool,
    prefix: [u8; 4],
    prefix_len: usize,
    line_buf: Vec<u8>,
    rg_ids: BTreeSet<String>,
}

impl RgIdScanner {
    fn new() -> Self {
        Self {
            at_line_start: true,
            capturing_rg: false,
            prefix: [0u8; 4],
            prefix_len: 0,
            line_buf: Vec::new(),
            rg_ids: BTreeSet::new(),
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' {
                self.finish_line();
                self.at_line_start = true;
                self.capturing_rg = false;
                self.prefix_len = 0;
                continue;
            }
            if self.at_line_start {
                self.prefix[self.prefix_len] = b;
                self.prefix_len += 1;
                if self.prefix_len == 4 {
                    self.at_line_start = false;
                    if &self.prefix == b"@RG\t" {
                        self.capturing_rg = true;
                        self.line_buf.clear();
                    }
                }
            } else if self.capturing_rg {
                self.line_buf.push(b);
            }
        }
    }

    fn finish_line(&mut self) {
        if !self.capturing_rg {
            return;
        }
        if self.line_buf.last() == Some(&b'\r') {
            self.line_buf.pop();
        }
        for field in self.line_buf.split(|&b| b == b'\t') {
            if let Some(id_bytes) = field.strip_prefix(b"ID:") {
                if let Ok(id_str) = std::str::from_utf8(id_bytes) {
                    if !id_str.is_empty() {
                        self.rg_ids.insert(id_str.to_string());
                    }
                }
                break;
            }
        }
        self.line_buf.clear();
    }

    fn finish(mut self) -> BTreeSet<String> {
        self.finish_line();
        self.rg_ids
    }
}

enum HeaderStage {
    Magic,
    HeaderTextLen,
    HeaderText { remaining: usize },
    NRef,
    RefNameLen { idx: u32 },
    RefName { idx: u32, len: usize },
    RefLen { idx: u32, name: String },
    Done,
}

struct ParsedHeaderSummary {
    references: Vec<ReferenceSeq>,
    rg_ids: BTreeSet<String>,
}

struct IncrementalHeaderParser {
    item: u64,
    limits: Limits,
    collect_rg_ids: bool,
    stage: HeaderStage,
    u32_buf: [u8; 4],
    u32_len: usize,
    rg_scanner: RgIdScanner,
    n_ref: u32,
    name_buf: Vec<u8>,
    references: Vec<ReferenceSeq>,
    expected_refs: Option<usize>,
}

impl IncrementalHeaderParser {
    fn new(item: u64, limits: Limits, collect_rg_ids: bool, expected_refs: Option<usize>) -> Self {
        Self {
            item,
            limits,
            collect_rg_ids,
            stage: HeaderStage::Magic,
            u32_buf: [0u8; 4],
            u32_len: 0,
            rg_scanner: RgIdScanner::new(),
            n_ref: 0,
            name_buf: Vec::new(),
            references: Vec::new(),
            expected_refs,
        }
    }

    /// Feed inflated bytes from one BGZF block.
    ///
    /// Returns `Ok(Some(consumed))` as soon as the binary BAM header completes,
    /// where `consumed <= data.len()` is the exact byte offset where alignment
    /// records begin inside `data`. Returns `Ok(None)` if more header bytes are
    /// needed from subsequent BGZF blocks.
    fn feed(
        &mut self,
        data: &[u8],
        first_refs: Option<&[ReferenceSeq]>,
    ) -> Result<Option<usize>, Error> {
        let mut pos = 0usize;
        while pos < data.len() {
            match &mut self.stage {
                HeaderStage::Magic => {
                    let take = (4 - self.u32_len).min(data.len() - pos);
                    self.u32_buf[self.u32_len..self.u32_len + take]
                        .copy_from_slice(&data[pos..pos + take]);
                    self.u32_len += take;
                    pos += take;
                    if self.u32_len == 4 {
                        if &self.u32_buf != b"BAM\x01" {
                            return Err(Error::InvalidBam {
                                item: self.item,
                                message: "missing SAMv1 binary BAM\\x01 magic".to_string(),
                            });
                        }
                        self.u32_len = 0;
                        self.stage = HeaderStage::HeaderTextLen;
                    }
                }
                HeaderStage::HeaderTextLen => {
                    let take = (4 - self.u32_len).min(data.len() - pos);
                    self.u32_buf[self.u32_len..self.u32_len + take]
                        .copy_from_slice(&data[pos..pos + take]);
                    self.u32_len += take;
                    pos += take;
                    if self.u32_len == 4 {
                        let raw = i32::from_le_bytes(self.u32_buf);
                        self.u32_len = 0;
                        if raw < 0 {
                            return Err(Error::InvalidBam {
                                item: self.item,
                                message: "negative BAM header field (l_text)".to_string(),
                            });
                        }
                        let l_text = raw as usize;
                        if l_text > self.limits.max_header_text_bytes {
                            return Err(Error::HeaderTextTooLarge {
                                item: self.item,
                                limit: self.limits.max_header_text_bytes,
                            });
                        }
                        if l_text == 0 {
                            self.stage = HeaderStage::NRef;
                        } else {
                            self.stage = HeaderStage::HeaderText { remaining: l_text };
                        }
                    }
                }
                HeaderStage::HeaderText { remaining } => {
                    let take = (*remaining).min(data.len() - pos);
                    if self.collect_rg_ids {
                        self.rg_scanner.feed(&data[pos..pos + take]);
                    }
                    pos += take;
                    *remaining -= take;
                    if *remaining == 0 {
                        self.stage = HeaderStage::NRef;
                    }
                }
                HeaderStage::NRef => {
                    let take = (4 - self.u32_len).min(data.len() - pos);
                    self.u32_buf[self.u32_len..self.u32_len + take]
                        .copy_from_slice(&data[pos..pos + take]);
                    self.u32_len += take;
                    pos += take;
                    if self.u32_len == 4 {
                        let raw = i32::from_le_bytes(self.u32_buf);
                        self.u32_len = 0;
                        if raw < 0 {
                            return Err(Error::InvalidBam {
                                item: self.item,
                                message: "negative BAM header field (n_ref)".to_string(),
                            });
                        }
                        let n_ref = raw as u32;
                        if n_ref > self.limits.max_references {
                            return Err(Error::TooManyReferences {
                                item: self.item,
                                limit: self.limits.max_references,
                            });
                        }
                        if let Some(exp) = self.expected_refs {
                            if n_ref as usize != exp {
                                return Err(Error::ReferenceDictionaryMismatch {
                                    item: self.item,
                                    message: format!(
                                        "reference count differs (got {n_ref}, expected {exp})"
                                    ),
                                });
                            }
                        }
                        self.n_ref = n_ref;
                        if n_ref == 0 {
                            self.stage = HeaderStage::Done;
                            return Ok(Some(pos));
                        }
                        if first_refs.is_none() {
                            self.references.reserve((n_ref as usize).min(1024));
                        }
                        self.stage = HeaderStage::RefNameLen { idx: 0 };
                    }
                }
                HeaderStage::RefNameLen { idx } => {
                    let idx = *idx;
                    let take = (4 - self.u32_len).min(data.len() - pos);
                    self.u32_buf[self.u32_len..self.u32_len + take]
                        .copy_from_slice(&data[pos..pos + take]);
                    self.u32_len += take;
                    pos += take;
                    if self.u32_len == 4 {
                        let raw = i32::from_le_bytes(self.u32_buf);
                        self.u32_len = 0;
                        if raw < 0 {
                            return Err(Error::InvalidBam {
                                item: self.item,
                                message: "negative BAM header field (l_name)".to_string(),
                            });
                        }
                        let l_name = raw as usize;
                        if l_name == 0 {
                            return Err(Error::InvalidBam {
                                item: self.item,
                                message: format!("reference {idx} has zero l_name"),
                            });
                        }
                        let max_with_nul = self
                            .limits
                            .max_ref_name_bytes
                            .checked_add(1)
                            .ok_or(Error::Overflow)?;
                        if l_name > max_with_nul {
                            return Err(Error::RefNameTooLong {
                                item: self.item,
                                limit: self.limits.max_ref_name_bytes,
                            });
                        }
                        self.name_buf.clear();
                        self.name_buf.reserve(l_name.min(4096));
                        self.stage = HeaderStage::RefName { idx, len: l_name };
                    }
                }
                HeaderStage::RefName { idx, len } => {
                    let idx = *idx;
                    let len = *len;
                    let need = len - self.name_buf.len();
                    let take = need.min(data.len() - pos);
                    self.name_buf.extend_from_slice(&data[pos..pos + take]);
                    pos += take;
                    if self.name_buf.len() == len {
                        if self.name_buf.last() != Some(&0) {
                            return Err(Error::InvalidBam {
                                item: self.item,
                                message: format!(
                                    "reference {idx} name is missing trailing NUL byte"
                                ),
                            });
                        }
                        let raw_name = &self.name_buf[..len - 1];
                        if raw_name.is_empty() || raw_name.contains(&0) {
                            return Err(Error::InvalidBam {
                                item: self.item,
                                message: format!(
                                    "reference {idx} name is empty or contains interior NUL byte"
                                ),
                            });
                        }
                        let name = std::str::from_utf8(raw_name)
                            .map_err(|_| Error::InvalidBam {
                                item: self.item,
                                message: format!("reference {idx} name is not valid UTF-8"),
                            })?
                            .to_string();
                        self.name_buf.clear();
                        self.stage = HeaderStage::RefLen { idx, name };
                    }
                }
                HeaderStage::RefLen { idx, name } => {
                    let idx = *idx;
                    let take = (4 - self.u32_len).min(data.len() - pos);
                    self.u32_buf[self.u32_len..self.u32_len + take]
                        .copy_from_slice(&data[pos..pos + take]);
                    self.u32_len += take;
                    pos += take;
                    if self.u32_len == 4 {
                        let raw = i32::from_le_bytes(self.u32_buf);
                        self.u32_len = 0;
                        if raw < 0 {
                            return Err(Error::InvalidBam {
                                item: self.item,
                                message: "negative BAM header field (l_ref)".to_string(),
                            });
                        }
                        let l_ref = raw as u32;
                        let name = std::mem::take(name);
                        if let Some(expected) = first_refs {
                            let exp = &expected[idx as usize];
                            if exp.name != name || exp.length != l_ref {
                                return Err(Error::ReferenceDictionaryMismatch {
                                    item: self.item,
                                    message: format!(
                                        "reference entry {idx} differs from input item 1"
                                    ),
                                });
                            }
                        } else {
                            self.references.push(ReferenceSeq {
                                name,
                                length: l_ref,
                            });
                        }
                        let next_idx = idx + 1;
                        if next_idx == self.n_ref {
                            self.stage = HeaderStage::Done;
                            return Ok(Some(pos));
                        }
                        self.stage = HeaderStage::RefNameLen { idx: next_idx };
                    }
                }
                HeaderStage::Done => return Ok(Some(pos)),
            }
        }
        Ok(None)
    }

    fn into_summary(self) -> ParsedHeaderSummary {
        ParsedHeaderSummary {
            references: self.references,
            rg_ids: self.rg_scanner.finish(),
        }
    }
}

// ============================================================================
// Streaming zero-recompression BGZF BAM concatenator (`BamCatStream`)
// ============================================================================

enum ItemPhase {
    ReadingHeader(Box<IncrementalHeaderParser>),
    SplicingBody,
}

/// Chunk-invariant, zero-recompression streaming BGZF BAM concatenator.
///
/// Streams arbitrarily many SAMv1 §4.1 BGZF BAM files in `O(header + 64 KiB)` RAM:
/// - Input #1's BGZF blocks are emitted verbatim (stripping only trailing empty EOF blocks).
/// - Inputs `2..N` inflate only their leading header BGZF block(s), validate `@SQ` and
///   (under `HeaderPolicy::Strict`) `@RG` IDs, re-compress only the single boundary block
///   straddling header end and alignment record #1, and raw-copy all remaining body BGZF
///   blocks verbatim.
/// - [`BamCatStream::finish`] emits exactly one canonical 28-byte [`BGZF_EOF_BLOCK`].
const MAX_CONSECUTIVE_EMPTY_BLOCKS: usize = 1024;

pub struct BamCatStream {
    config: Config,
    limits: Limits,
    max_items: u64,
    completed_items: u64,
    item_open: bool,
    /// Compressed byte accumulator for the currently open item (`<= 64 KiB + chunk`).
    raw_buf: Vec<u8>,
    raw_pos: usize,
    /// Number of complete BGZF blocks parsed in the current item.
    blocks_in_item: u64,
    /// Whether the most recently parsed complete BGZF block in the current item was
    /// the exact 28-byte SAMv1 §4.1.2 `BGZF_EOF_BLOCK`.
    last_block_was_canonical_eof: bool,
    /// Pending empty BGZF blocks (`ISIZE == 0 && CRC32 == 0`) withheld at the tail of
    /// the current item so terminal EOF markers are stripped while interior empty blocks
    /// (if any) are preserved verbatim.
    pending_empty_blocks: Vec<Vec<u8>>,
    /// Leading raw BGZF blocks held during input #1's header parsing so malformed
    /// headers fail closed with 0 emitted bytes.
    first_item_header_blocks: Vec<Vec<u8>>,
    /// Consecutive empty BGZF blocks encountered while reading the current item's header.
    header_empty_blocks: usize,
    /// Cumulative inflated bytes processed while reading the current item's header.
    header_inflated_bytes: u64,
    /// Current per-item phase (`None` when no item is open).
    phase: Option<ItemPhase>,
    /// Reusable scratch buffer for inflating header / verified blocks (`<= 64 KiB`).
    inflated_scratch: Vec<u8>,
    /// Reference dictionary recorded from input #1.
    first_refs: Option<Vec<ReferenceSeq>>,
    /// `@RG` `ID` set recorded from input #1 (populated under `HeaderPolicy::Strict`).
    first_rg_ids: BTreeSet<String>,
    /// Poison flag set on any error so callers cannot continue a failed stream.
    poisoned: bool,
}

impl BamCatStream {
    /// Create a new streaming BAM concatenator with explicit scientific [`Config`]
    /// and defensive [`Limits`].
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        Self::with_max_items(config, limits, DEFAULT_MAX_ITEMS)
    }

    /// Create a new streaming BAM concatenator with an explicit `max_items` limit.
    pub fn with_max_items(config: Config, limits: Limits, max_items: u64) -> Result<Self, Error> {
        config.validate()?;
        if max_items == 0 {
            return Err(Error::InvalidConfig("max_items must be >= 1".to_string()));
        }
        Ok(Self {
            config,
            limits,
            max_items,
            completed_items: 0,
            item_open: false,
            raw_buf: Vec::with_capacity(BGZF_MAX_BLOCK_SIZE),
            raw_pos: 0,
            blocks_in_item: 0,
            last_block_was_canonical_eof: false,
            pending_empty_blocks: Vec::new(),
            first_item_header_blocks: Vec::new(),
            header_empty_blocks: 0,
            header_inflated_bytes: 0,
            phase: None,
            inflated_scratch: Vec::with_capacity(BGZF_MAX_BLOCK_SIZE),
            first_refs: None,
            first_rg_ids: BTreeSet::new(),
            poisoned: false,
        })
    }

    fn current_item_number(&self) -> u64 {
        self.completed_items + 1
    }

    fn open_item_if_needed(&mut self) -> Result<(), Error> {
        if self.item_open {
            return Ok(());
        }
        let next = self.completed_items.checked_add(1).ok_or(Error::Overflow)?;
        if next > self.max_items {
            self.poisoned = true;
            return Err(Error::TooManyItems {
                limit: self.max_items,
            });
        }
        let collect_rg = self.config.header_policy == HeaderPolicy::Strict;
        let expected_refs = self.first_refs.as_ref().map(Vec::len);
        self.item_open = true;
        self.raw_buf.clear();
        self.raw_pos = 0;
        self.blocks_in_item = 0;
        self.last_block_was_canonical_eof = false;
        self.pending_empty_blocks.clear();
        self.first_item_header_blocks.clear();
        self.header_empty_blocks = 0;
        self.header_inflated_bytes = 0;
        self.phase = Some(ItemPhase::ReadingHeader(Box::new(
            IncrementalHeaderParser::new(next, self.limits, collect_rg, expected_refs),
        )));
        Ok(())
    }

    /// Push a chunk of compressed BGZF BAM bytes for the current input BAM item,
    /// appending any ready output BGZF blocks into `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::InvalidConfig(
                "bam-cat stream is poisoned after a prior error".to_string(),
            ));
        }
        if let Err(err) = self.open_item_if_needed() {
            self.poisoned = true;
            return Err(err);
        }
        if chunk.is_empty() {
            return Ok(());
        }

        self.raw_buf.extend_from_slice(chunk);
        let res = self.drain_complete_blocks(out);
        if res.is_err() {
            self.poisoned = true;
        }
        res
    }

    fn drain_complete_blocks(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        let item = self.current_item_number();
        loop {
            let avail = &self.raw_buf[self.raw_pos..];
            if avail.is_empty() {
                break;
            }
            let total_len = match probe_bgzf_block_len(avail) {
                Ok(BgzfHeaderStatus::NeedMore) => break,
                Ok(BgzfHeaderStatus::Ready { total_len }) => total_len,
                Err(err) => {
                    return Err(map_bgzf_error(item, err));
                }
            };
            if avail.len() < total_len {
                break;
            }
            let block_start = self.raw_pos;
            let block_end = block_start + total_len;
            self.raw_pos = block_end;
            self.blocks_in_item = self.blocks_in_item.checked_add(1).ok_or(Error::Overflow)?;
            self.process_block(block_start, block_end, out)?;
        }

        // Compact consumed prefix so `raw_buf` remains bounded to `O(64 KiB)`.
        if self.raw_pos >= self.raw_buf.len() {
            self.raw_buf.clear();
            self.raw_pos = 0;
        } else if self.raw_pos >= BGZF_MAX_BLOCK_SIZE {
            self.raw_buf.copy_within(self.raw_pos.., 0);
            self.raw_buf.truncate(self.raw_buf.len() - self.raw_pos);
            self.raw_pos = 0;
        }
        Ok(())
    }

    fn process_block(
        &mut self,
        block_start: usize,
        block_end: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let item = self.current_item_number();
        let is_first_item = item == 1;

        let reading_header = matches!(self.phase, Some(ItemPhase::ReadingHeader(_)));
        if reading_header {
            let block = &self.raw_buf[block_start..block_end];
            // Always inflate and fully verify header blocks (DEFLATE + CRC32 + ISIZE).
            let _meta = inflate_bgzf_block(block, &mut self.inflated_scratch)
                .map_err(|err| map_bgzf_error(item, err))?;
            if self.inflated_scratch.is_empty() {
                self.header_empty_blocks += 1;
                if self.header_empty_blocks > MAX_CONSECUTIVE_EMPTY_BLOCKS {
                    return Err(Error::InvalidBgzf {
                        item,
                        message:
                            "excessive consecutive empty BGZF blocks before BAM header completion"
                                .to_string(),
                    });
                }
            } else {
                self.header_empty_blocks = 0;
            }
            self.header_inflated_bytes = self
                .header_inflated_bytes
                .checked_add(self.inflated_scratch.len() as u64)
                .ok_or(Error::Overflow)?;
            if self.header_inflated_bytes > self.limits.max_decompressed_bytes {
                return Err(Error::DecompressedTooLarge {
                    item,
                    limit: self.limits.max_decompressed_bytes,
                });
            }
            if is_first_item {
                self.first_item_header_blocks.push(block.to_vec());
            }

            let Some(ItemPhase::ReadingHeader(mut parser)) = self.phase.take() else {
                unreachable!();
            };
            let feed_res = parser.feed(&self.inflated_scratch, self.first_refs.as_deref());
            match feed_res {
                Ok(None) => {
                    self.phase = Some(ItemPhase::ReadingHeader(parser));
                    return Ok(());
                }
                Ok(Some(consumed_in_block)) => {
                    let summary = parser.into_summary();
                    if is_first_item {
                        self.first_refs = Some(summary.references);
                        self.first_rg_ids = summary.rg_ids;
                        let buffered = std::mem::take(&mut self.first_item_header_blocks);
                        for raw_hdr_block in buffered {
                            self.emit_spliced_block(item, &raw_hdr_block, false, out)?;
                        }
                    } else {
                        if self.config.header_policy == HeaderPolicy::Strict {
                            for rg_id in &summary.rg_ids {
                                if !self.first_rg_ids.contains(rg_id) {
                                    return Err(Error::HeaderReadGroupMismatch { item });
                                }
                            }
                        }
                        let tail = &self.inflated_scratch[consumed_in_block..];
                        if !tail.is_empty() {
                            compress_bgzf_bytes_into(tail, self.config.compression_level, out)
                                .map_err(|err| map_bgzf_error(item, err))?;
                            self.last_block_was_canonical_eof = false;
                        } else {
                            // Header ended cleanly on this BGZF block boundary; record EOF flag
                            // only if the block itself was somehow canonical EOF (impossible for
                            // non-empty header, so false).
                            self.last_block_was_canonical_eof = false;
                        }
                    }
                    self.phase = Some(ItemPhase::SplicingBody);
                    return Ok(());
                }
                Err(err) => return Err(err),
            }
        }

        // Body splicing phase: fast BGZF framing check + verbatim raw block copy
        // (or full inflate + CRC32 verification when `verify_blocks == true`).
        let block = self.raw_buf[block_start..block_end].to_vec();
        self.emit_spliced_block(item, &block, self.config.verify_blocks, out)
    }

    fn emit_spliced_block(
        &mut self,
        item: u64,
        block: &[u8],
        verify_inflate: bool,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let meta = if verify_inflate {
            inflate_bgzf_block(block, &mut self.inflated_scratch)
                .map_err(|err| map_bgzf_error(item, err))?
        } else {
            parse_bgzf_block_meta(block).map_err(|err| map_bgzf_error(item, err))?
        };

        if meta.isize == 0 && meta.crc32 == 0 {
            if self.pending_empty_blocks.len() >= MAX_CONSECUTIVE_EMPTY_BLOCKS {
                return Err(Error::InvalidBgzf {
                    item,
                    message: "excessive consecutive empty BGZF blocks".to_string(),
                });
            }
            self.pending_empty_blocks.push(block.to_vec());
            self.last_block_was_canonical_eof = block == BGZF_EOF_BLOCK;
        } else {
            for empty_block in self.pending_empty_blocks.drain(..) {
                out.extend_from_slice(&empty_block);
            }
            out.extend_from_slice(block);
            self.last_block_was_canonical_eof = false;
        }
        Ok(())
    }

    /// Signal EOF of the current input BAM item, validating completeness and
    /// stripping trailing empty BGZF EOF block(s) before the next item.
    pub fn end_item(&mut self, _out: &mut Vec<u8>) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::InvalidConfig(
                "bam-cat stream is poisoned after a prior error".to_string(),
            ));
        }
        if let Err(err) = self.open_item_if_needed() {
            self.poisoned = true;
            return Err(err);
        }
        let item = self.current_item_number();

        if self.raw_pos < self.raw_buf.len() {
            self.poisoned = true;
            return Err(Error::TruncatedInput {
                item,
                message: format!(
                    "trailing {} incomplete compressed byte(s) at end of BGZF stream",
                    self.raw_buf.len() - self.raw_pos
                ),
            });
        }
        if self.blocks_in_item == 0 {
            self.poisoned = true;
            return Err(Error::InvalidBam {
                item,
                message: "empty 0-byte BAM input item".to_string(),
            });
        }
        if !matches!(self.phase, Some(ItemPhase::SplicingBody)) {
            self.poisoned = true;
            return Err(Error::TruncatedInput {
                item,
                message: "unexpected EOF inside binary BAM header".to_string(),
            });
        }
        if self.config.require_bgzf_eof && !self.last_block_was_canonical_eof {
            self.poisoned = true;
            return Err(Error::MissingBgzfEof { item });
        }

        // Drop withheld trailing empty BGZF EOF block(s) so intermediate EOF markers
        // are stripped cleanly between concatenated BAMs.
        self.pending_empty_blocks.clear();
        self.first_item_header_blocks.clear();
        self.header_empty_blocks = 0;
        self.header_inflated_bytes = 0;
        self.raw_buf.clear();
        self.raw_pos = 0;
        self.blocks_in_item = 0;
        self.last_block_was_canonical_eof = false;
        self.phase = None;
        self.item_open = false;
        self.completed_items = self.completed_items.checked_add(1).ok_or(Error::Overflow)?;
        Ok(())
    }

    /// Finalize concatenation across all items and emit exactly one canonical
    /// 28-byte SAMv1 §4.1.2 [`BGZF_EOF_BLOCK`].
    pub fn finish(self, out: &mut Vec<u8>) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::InvalidConfig(
                "bam-cat stream is poisoned after a prior error".to_string(),
            ));
        }
        if self.item_open {
            return Err(Error::UnterminatedStreamItem);
        }
        if self.completed_items == 0 {
            return Err(Error::TooFewInputItems);
        }
        out.extend_from_slice(&BGZF_EOF_BLOCK);
        Ok(())
    }
}

fn map_bgzf_error(item: u64, err: BamError) -> Error {
    match err {
        BamError::Io(io_err) => Error::Io(io_err),
        BamError::Overflow => Error::Overflow,
        BamError::MissingBgzfEof => Error::MissingBgzfEof { item },
        BamError::HeaderTextTooLarge { limit } => Error::HeaderTextTooLarge { item, limit },
        BamError::TooManyReferences { limit } => Error::TooManyReferences { item, limit },
        BamError::RefNameTooLong { limit } => Error::RefNameTooLong { item, limit },
        BamError::DecompressedTooLarge { limit } => Error::DecompressedTooLarge { item, limit },
        BamError::InvalidGzip(msg) => Error::InvalidBgzf { item, message: msg },
        other => Error::InvalidBam {
            item,
            message: other.to_string(),
        },
    }
}

/// Concatenate an ordered sequence of BGZF BAM readers into `writer` in bounded
/// `O(header + 64 KiB)` memory.
pub fn concat_readers<R, I, W>(
    readers: I,
    writer: &mut W,
    config: &Config,
    limits: Limits,
) -> Result<(), Error>
where
    R: Read,
    I: IntoIterator<Item = R>,
    W: Write,
{
    let mut stream = BamCatStream::new(config.clone(), limits)?;
    let mut read_buf = vec![0u8; 256 * 1024];
    let mut out_buf = Vec::with_capacity(256 * 1024);

    for mut reader in readers {
        loop {
            let n = reader.read(&mut read_buf).map_err(Error::Io)?;
            if n == 0 {
                break;
            }
            out_buf.clear();
            stream.push(&read_buf[..n], &mut out_buf)?;
            if !out_buf.is_empty() {
                writer.write_all(&out_buf).map_err(Error::Io)?;
            }
        }
        out_buf.clear();
        stream.end_item(&mut out_buf)?;
        if !out_buf.is_empty() {
            writer.write_all(&out_buf).map_err(Error::Io)?;
        }
    }

    out_buf.clear();
    stream.finish(&mut out_buf)?;
    if !out_buf.is_empty() {
        writer.write_all(&out_buf).map_err(Error::Io)?;
    }
    writer.flush().map_err(Error::Io)?;
    Ok(())
}

/// Concatenate an ordered slice of in-memory BGZF BAM buffers into a `Vec<u8>`.
pub fn concat_slices(inputs: &[&[u8]], config: &Config, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    concat_readers(inputs.iter().copied(), &mut out, config, limits)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bamio::{
        reg2bin, BamReader, BamRecordBuf, BamRecordWriteRef, BamWriter, FLAG_UNMAPPED,
    };

    fn pack_seq(seq: &[u8]) -> Vec<u8> {
        let mut packed = vec![0u8; seq.len().div_ceil(2)];
        for (i, &base) in seq.iter().enumerate() {
            let code: u8 = match base {
                b'A' => 1,
                b'C' => 2,
                b'G' => 4,
                b'T' => 8,
                _ => 15,
            };
            if i % 2 == 0 {
                packed[i / 2] |= code << 4;
            } else {
                packed[i / 2] |= code;
            }
        }
        packed
    }

    type TestRecord<'a> = (&'a str, i32, i32, u16, &'a [u8], &'a [u8], &'a [u8]);

    fn make_bam(header_text: &str, refs: &[ReferenceSeq], records: &[TestRecord<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut writer = BamWriter::new(&mut out, header_text.as_bytes(), refs, 6).unwrap();
        for &(qname, ref_id, pos, flag, seq, qual, aux) in records {
            let cigar: &[u32] = if flag & FLAG_UNMAPPED != 0 {
                &[]
            } else {
                &[(seq.len() as u32) << 4]
            };
            let mapq = if flag & FLAG_UNMAPPED != 0 { 0 } else { 60 };
            let bin = if pos >= 0 {
                reg2bin(pos, pos + seq.len().max(1) as i32)
            } else {
                4680
            };
            let seq_packed = pack_seq(seq);
            let raw_qual: Vec<u8> = qual.iter().map(|&q| q.saturating_sub(33)).collect();
            let rec = BamRecordWriteRef {
                ref_id,
                pos,
                mapq,
                bin,
                flag,
                next_ref_id: -1,
                next_pos: -1,
                tlen: 0,
                read_name: qname.as_bytes(),
                cigar,
                l_seq: seq.len() as u32,
                seq_packed: &seq_packed,
                qual: &raw_qual,
                aux,
            };
            writer.write_record_parts(&rec).unwrap();
        }
        writer.finish().unwrap();
        out
    }

    fn read_all_qnames(bam: &[u8]) -> (Vec<ReferenceSeq>, Vec<String>, bool) {
        let mut reader = BamReader::new_with_header_text(bam, Limits::default()).unwrap();
        let refs = reader.header().references.clone();
        let mut rec = BamRecordBuf::default();
        let mut names = Vec::new();
        while reader.next_record(&mut rec).unwrap() {
            names.push(
                std::str::from_utf8(rec.read_name_bytes())
                    .unwrap()
                    .to_string(),
            );
        }
        let has_eof = reader.finish(true).unwrap();
        (refs, names, has_eof)
    }

    #[test]
    fn concatenates_unaligned_dorado_bams_across_all_chunk_sizes() {
        let header = "@HD\tVN:1.6\tSO:unknown\n\
                      @RG\tID:run1_dorado_bc01\tPL:ONT\tPU:FAW12345\tDS:basecall_model=dna_r10.4.1_e8.2_400bps_sup@v5.0.0\n\
                      @PG\tID:dorado\tPN:dorado\tVN:0.8.0\n";
        let aux = b"RGZrun1_dorado_bc01\0";
        let b1 = make_bam(
            header,
            &[],
            &[
                (
                    "read_001",
                    -1,
                    -1,
                    FLAG_UNMAPPED,
                    b"ACGTACGT",
                    b"IIIIIIII",
                    aux,
                ),
                (
                    "read_002",
                    -1,
                    -1,
                    FLAG_UNMAPPED,
                    b"TGCATGCA",
                    b"HHHHHHHH",
                    aux,
                ),
            ],
        );
        let b2 = make_bam(
            header,
            &[],
            &[(
                "read_003",
                -1,
                -1,
                FLAG_UNMAPPED,
                b"GGGGAAAA",
                b"JJJJJJJJ",
                aux,
            )],
        );
        let b3_empty = make_bam(header, &[], &[]);
        let b4 = make_bam(
            header,
            &[],
            &[("read_004", -1, -1, FLAG_UNMAPPED, b"CCCC", b"IIII", aux)],
        );

        let cfg = Config::default();
        let oneshot = concat_slices(&[&b1, &b2, &b3_empty, &b4], &cfg, Limits::default()).unwrap();
        assert!(oneshot.ends_with(&BGZF_EOF_BLOCK));

        let (refs, names, has_eof) = read_all_qnames(&oneshot);
        assert!(refs.is_empty());
        assert!(has_eof);
        assert_eq!(names, vec!["read_001", "read_002", "read_003", "read_004"]);

        // Chunk invariance across 1 B, 7 B, 19 B, 67 B, 4096 B, and full-item chunks.
        for chunk_size in [1usize, 7, 19, 67, 4096, 1024 * 1024] {
            let mut stream = BamCatStream::new(cfg.clone(), Limits::default()).unwrap();
            let mut streamed = Vec::new();
            for item in [&b1, &b2, &b3_empty, &b4] {
                for ch in item.chunks(chunk_size) {
                    stream.push(ch, &mut streamed).unwrap();
                }
                stream.end_item(&mut streamed).unwrap();
            }
            stream.finish(&mut streamed).unwrap();
            assert_eq!(streamed, oneshot, "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn concatenates_aligned_bams_and_multi_block_headers() {
        let refs = vec![
            ReferenceSeq {
                name: "chr1".to_string(),
                length: 1000,
            },
            ReferenceSeq {
                name: "chr2".to_string(),
                length: 2000,
            },
        ];
        // Build a large multi-block header (> 70 KiB decompressed) to force header spanning >1 BGZF block.
        let mut big_header = String::from("@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000\n@SQ\tSN:chr2\tLN:2000\n@RG\tID:rg1\tSM:S1\n");
        for i in 0..1200 {
            big_header.push_str(&format!(
                "@CO\tcomment_line_{i:04}_padding_padding_padding_padding_padding_padding\n"
            ));
        }
        let b1 = make_bam(
            &big_header,
            &refs,
            &[("aln_1", 0, 10, 0, b"ACGTACGT", b"IIIIIIII", b"")],
        );
        let b2 = make_bam(
            &big_header,
            &refs,
            &[("aln_2", 1, 50, 0, b"TTTTTTTT", b"IIIIIIII", b"")],
        );

        let merged = concat_slices(&[&b1, &b2], &Config::default(), Limits::default()).unwrap();
        let (got_refs, names, has_eof) = read_all_qnames(&merged);
        assert_eq!(got_refs, refs);
        assert!(has_eof);
        assert_eq!(names, vec!["aln_1", "aln_2"]);
    }

    #[test]
    fn enforces_strict_rg_policy_and_allows_first_policy() {
        let h1 = "@HD\tVN:1.6\tSO:unknown\n@RG\tID:bc01\tPL:ONT\n";
        let h2 = "@HD\tVN:1.6\tSO:unknown\n@RG\tID:bc02\tPL:ONT\n";
        let b1 = make_bam(
            h1,
            &[],
            &[("r1", -1, -1, FLAG_UNMAPPED, b"ACGT", b"IIII", b"")],
        );
        let b2 = make_bam(
            h2,
            &[],
            &[("r2", -1, -1, FLAG_UNMAPPED, b"TGCA", b"IIII", b"")],
        );

        // Strict default rejects undeclared @RG ID in item 2 (and is PHI-safe: never echoes "bc02").
        let err = concat_slices(&[&b1, &b2], &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "header_read_group_mismatch");
        assert_eq!(err.exit_code(), 2);
        assert!(!err.to_string().contains("bc02"));

        // Explicit `headerPolicy: "first"` succeeds (samtools cat parity).
        let cfg = Config {
            header_policy: HeaderPolicy::First,
            ..Config::default()
        };
        let merged = concat_slices(&[&b1, &b2], &cfg, Limits::default()).unwrap();
        let (_, names, _) = read_all_qnames(&merged);
        assert_eq!(names, vec!["r1", "r2"]);
    }

    #[test]
    fn rejects_reference_dictionary_mismatch_in_both_policies() {
        let r1 = vec![ReferenceSeq {
            name: "chr1".to_string(),
            length: 1000,
        }];
        let r2 = vec![ReferenceSeq {
            name: "1".to_string(),
            length: 1000,
        }];
        let b1 = make_bam("@HD\tVN:1.6\n@SQ\tSN:chr1\tLN:1000\n", &r1, &[]);
        let b2 = make_bam("@HD\tVN:1.6\n@SQ\tSN:1\tLN:1000\n", &r2, &[]);

        for policy in [HeaderPolicy::Strict, HeaderPolicy::First] {
            let cfg = Config {
                header_policy: policy,
                ..Config::default()
            };
            let err = concat_slices(&[&b1, &b2], &cfg, Limits::default()).unwrap_err();
            assert_eq!(err.kind_name(), "reference_dictionary_mismatch");
            assert_eq!(err.exit_code(), 2);
            assert!(!err.to_string().contains("chr1"));
        }
    }

    #[test]
    fn rejects_plain_gzip_missing_eof_corrupt_body_and_empty_items() {
        // Plain RFC 1952 gzip (no BGZF BC subfield) rejected with invalid_bgzf.
        let plain_gz: &[u8] = &[
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x03, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let err = concat_slices(&[plain_gz], &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "invalid_bgzf");
        assert_eq!(err.exit_code(), 2);

        // Missing BGZF EOF rejected when require_bgzf_eof == true, accepted when false.
        let b1 = make_bam(
            "@HD\tVN:1.6\n",
            &[],
            &[("r1", -1, -1, FLAG_UNMAPPED, b"ACGT", b"IIII", b"")],
        );
        let b1_no_eof = &b1[..b1.len() - 28];
        let merged_lenient =
            concat_slices(&[b1_no_eof], &Config::default(), Limits::default()).unwrap();
        assert!(merged_lenient.ends_with(&BGZF_EOF_BLOCK));

        let err = concat_slices(
            &[b1_no_eof],
            &Config {
                require_bgzf_eof: true,
                ..Config::default()
            },
            Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "missing_bgzf_eof");

        // Empty 0-byte item rejected.
        let err = concat_slices(&[&b1, &[]], &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "invalid_bam");

        // Zero inputs rejected with too_few_input_items (exit 3).
        let err = concat_slices(&[], &Config::default(), Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "too_few_input_items");
        assert_eq!(err.exit_code(), 3);

        // Corrupt CRC in a body BGZF block: caught when verify_blocks == true.
        let header = "@HD\tVN:1.6\n";
        let mut records_big = Vec::new();
        let seq = vec![b'A'; 500];
        let qual = vec![b'I'; 500];
        // Create enough records so body spans a second BGZF block beyond the header block.
        let names: Vec<String> = (0..200).map(|i| format!("read_{i:04}")).collect();
        for name in &names {
            records_big.push((
                name.as_str(),
                -1,
                -1,
                FLAG_UNMAPPED,
                seq.as_slice(),
                qual.as_slice(),
                &b""[..],
            ));
        }
        let mut multi_block = make_bam(header, &[], &records_big);
        // Flip a CRC byte in the last non-EOF block.
        let corrupt_idx = multi_block.len() - 28 - 6;
        multi_block[corrupt_idx] ^= 0xff;
        let err = concat_slices(
            &[&multi_block],
            &Config {
                verify_blocks: true,
                ..Config::default()
            },
            Limits::default(),
        )
        .unwrap_err();
        assert_eq!(err.kind_name(), "invalid_bgzf");
    }

    #[test]
    fn parses_and_validates_strict_config_json() {
        assert_eq!(parse_config(b"").unwrap(), Config::default());
        assert_eq!(parse_config(b"{}").unwrap(), Config::default());
        let cfg = parse_config(
            br#"{"headerPolicy":"first","verifyBlocks":true,"compressionLevel":3,"requireBgzfEof":true}"#,
        )
        .unwrap();
        assert_eq!(cfg.header_policy, HeaderPolicy::First);
        assert!(cfg.verify_blocks);
        assert_eq!(cfg.compression_level, 3);
        assert!(cfg.require_bgzf_eof);

        assert_eq!(
            parse_config(br#"{"unknown":1}"#).unwrap_err().exit_code(),
            3
        );
        assert_eq!(
            parse_config(br#"{"compressionLevel":10}"#)
                .unwrap_err()
                .exit_code(),
            3
        );
        assert_eq!(
            parse_config(br#"{"headerPolicy":"merge"}"#)
                .unwrap_err()
                .exit_code(),
            3
        );
        assert_eq!(
            parse_config(br#"{"verifyBlocks":true,"verifyBlocks":false}"#)
                .unwrap_err()
                .exit_code(),
            3
        );
    }
}
