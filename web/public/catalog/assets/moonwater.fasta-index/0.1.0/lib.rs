//! Moonwater Microtool: `moonwater.fasta-index`
//! Version: `0.1.0`
//! Contract: `specs/tools/fasta-index-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: none (0 external dependencies, 0 internal dependencies, `std` only)
//! Data-flow: `O(1)-streaming`; input `fasta` (stream-probe); emission `incremental-records`
//! (pipelineBreaker: `false`, volume: `fixed-summary`, compute: `light`).
//! Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_fasta_index::{index_fasta, Config, Limits};
//!
//! let fasta: &[u8] = b">chr1 desc\nACGTAC\nGTAC\n>chr2\nTTTT\n";
//! let mut out = Vec::new();
//! let report = index_fasta(fasta, &mut out, &Config::default(), &Limits::default())?;
//! assert_eq!(out, b"chr1\t10\t11\t6\t7\nchr2\t4\t29\t4\t5\n");
//! assert_eq!(report.contig_count, 2);
//! assert_eq!(report.total_bases, 14);
//! # Ok::<(), moonwater_fasta_index::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::fmt;
use std::io::{BufRead, Write};

/// Scientific configuration for `moonwater.fasta-index`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    /// When `false` (default), 0-bp FASTA entries fail closed with `empty_sequence`.
    /// When `true`, emits `NAME\t0\tOFFSET\t0\t0` for 0-bp records.
    pub allow_empty_sequences: bool,
}

impl Config {
    pub const fn new(allow_empty_sequences: bool) -> Self {
        Self {
            allow_empty_sequences,
        }
    }
}

/// Execution limits (Constitution Articles 4 & 6). Never alter valid outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_records: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
    pub const DEFAULT_MAX_RECORDS: usize = 10_000_000;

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

/// Summary returned alongside the `.fai` TSV output stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FastaIndexReport {
    pub contig_count: u64,
    pub total_bases: u64,
    pub bytes_scanned: u64,
}

/// Structured error kinds for `moonwater.fasta-index`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    InvalidConfig,
    CompressedInput,
    InvalidUtf8,
    MissingFastaHeader,
    EmptySequenceName,
    InvalidSequenceName,
    DuplicateSequenceName,
    EmptySequence,
    InvalidSequenceByte,
    InconsistentLineWidth,
    BlankLineInSequence,
    LineTooLong { limit: usize },
    TooManyRecords { limit: usize },
    Overflow,
    AfterError,
    Io,
}

/// Structured error returned by `moonwater.fasta-index`.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    message: String,
    line: Option<u64>,
    record: Option<u64>,
}

impl Error {
    fn new(
        kind: ErrorKind,
        message: impl Into<String>,
        line: Option<u64>,
        record: Option<u64>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            line,
            record,
        }
    }

    pub fn kind(&self) -> &ErrorKind {
        &self.kind
    }

    pub fn line(&self) -> Option<u64> {
        self.line
    }

    pub fn record(&self) -> Option<u64> {
        self.record
    }

    pub fn is_config(&self) -> bool {
        matches!(self.kind, ErrorKind::InvalidConfig)
    }

    pub fn is_limit(&self) -> bool {
        matches!(
            self.kind,
            ErrorKind::LineTooLong { .. } | ErrorKind::TooManyRecords { .. } | ErrorKind::Overflow
        )
    }

    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            ErrorKind::InvalidConfig => "invalid_config",
            ErrorKind::CompressedInput => "compressed_input",
            ErrorKind::InvalidUtf8 => "invalid_utf8",
            ErrorKind::MissingFastaHeader => "missing_fasta_header",
            ErrorKind::EmptySequenceName => "empty_sequence_name",
            ErrorKind::InvalidSequenceName => "invalid_sequence_name",
            ErrorKind::DuplicateSequenceName => "duplicate_sequence_name",
            ErrorKind::EmptySequence => "empty_sequence",
            ErrorKind::InvalidSequenceByte => "invalid_sequence_byte",
            ErrorKind::InconsistentLineWidth => "inconsistent_line_width",
            ErrorKind::BlankLineInSequence => "blank_line_in_sequence",
            ErrorKind::LineTooLong { .. } => "line_too_long",
            ErrorKind::TooManyRecords { .. } => "too_many_records",
            ErrorKind::Overflow => "overflow",
            ErrorKind::AfterError => "after_error",
            ErrorKind::Io => "io_error",
        }
    }

    pub fn exit_code(&self) -> u8 {
        if self.is_config() {
            3
        } else if self.is_limit() {
            4
        } else if matches!(self.kind, ErrorKind::Io) {
            1
        } else {
            2
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for Error {}

fn check_compressed_magic(buf: &[u8]) -> Result<(), Error> {
    if (buf.len() >= 2 && buf[0] == 0x1F && buf[1] == 0x8B)
        || (buf.len() >= 3 && &buf[..3] == b"BZh")
        || (buf.len() >= 6 && &buf[..6] == b"\xFD7zXZ\x00")
        || (buf.len() >= 4 && buf[..4] == [0x28, 0xB5, 0x2F, 0xFD])
    {
        return Err(Error::new(
            ErrorKind::CompressedInput,
            "compressed input detected at byte 0; decompress before indexing plain-text FASTA",
            Some(1),
            None,
        ));
    }
    Ok(())
}

struct ActiveContig {
    name: String,
    header_line: u64,
    record_idx: u64,
    offset: u64,
    length: u64,
    line_bases: Option<u64>,
    line_width: Option<u64>,
    saw_short_or_eof_line: bool,
}

/// Single-pass streaming FASTA `.fai` indexer (`moonwater-stream-v1`).
pub struct FastaIndexStream {
    config: Config,
    limits: Limits,
    buf: Vec<u8>,
    magic_probe: Vec<u8>,
    checked_magic: bool,
    byte_offset: u64,
    line_num: u64,
    seen_names: HashSet<String>,
    active: Option<ActiveContig>,
    report: FastaIndexReport,
    failed: bool,
    finished: bool,
}

impl FastaIndexStream {
    pub fn new(config: Config, limits: Limits) -> Self {
        Self {
            config,
            limits,
            buf: Vec::new(),
            magic_probe: Vec::with_capacity(6),
            checked_magic: false,
            byte_offset: 0,
            line_num: 0,
            seen_names: HashSet::new(),
            active: None,
            report: FastaIndexReport::default(),
            failed: false,
            finished: false,
        }
    }

    pub fn push<W: Write>(&mut self, chunk: &[u8], out: &mut W) -> Result<(), Error> {
        if self.failed {
            return Err(Error::new(
                ErrorKind::AfterError,
                "fasta-index stream cannot continue after a previous error",
                None,
                None,
            ));
        }
        if self.finished {
            return Err(Error::new(
                ErrorKind::InvalidConfig,
                "fasta-index stream has already finished",
                None,
                None,
            ));
        }
        let res = self.push_inner(chunk, out);
        if res.is_err() {
            self.failed = true;
        }
        res
    }

    fn push_inner<W: Write>(&mut self, chunk: &[u8], out: &mut W) -> Result<(), Error> {
        if !self.checked_magic {
            let need = 6usize.saturating_sub(self.magic_probe.len());
            let take = need.min(chunk.len());
            self.magic_probe.extend_from_slice(&chunk[..take]);
            check_compressed_magic(&self.magic_probe)?;
            if self.magic_probe.len() >= 6 {
                self.checked_magic = true;
            }
        }

        let cap = self.limits.max_line_bytes;
        let mut start = 0usize;
        while start < chunk.len() {
            if let Some(rel) = chunk[start..].iter().position(|&b| b == b'\n') {
                let end = start + rel + 1;
                if self.buf.is_empty() {
                    let line = &chunk[start..end];
                    let without_lf = &line[..line.len() - 1];
                    let content = without_lf.strip_suffix(b"\r").unwrap_or(without_lf);
                    self.line_num += 1;
                    if content.len() > cap {
                        return Err(Error::new(
                            ErrorKind::LineTooLong { limit: cap },
                            format!("line {} exceeds max_line_bytes ({cap})", self.line_num),
                            Some(self.line_num),
                            None,
                        ));
                    }
                    self.process_line(line, true, out)?;
                } else {
                    let seg = &chunk[start..end - 1];
                    let trailing_cr = (!seg.is_empty() && seg[seg.len() - 1] == b'\r')
                        || (seg.is_empty() && self.buf.last() == Some(&b'\r'));
                    let raw_len = self.buf.len().checked_add(seg.len()).ok_or_else(|| {
                        Error::new(
                            ErrorKind::LineTooLong { limit: cap },
                            format!("line {} exceeds max_line_bytes ({cap})", self.line_num + 1),
                            Some(self.line_num + 1),
                            None,
                        )
                    })?;
                    let eff_len = raw_len - usize::from(trailing_cr);
                    if eff_len > cap {
                        return Err(Error::new(
                            ErrorKind::LineTooLong { limit: cap },
                            format!("line {} exceeds max_line_bytes ({cap})", self.line_num + 1),
                            Some(self.line_num + 1),
                            None,
                        ));
                    }
                    self.buf.extend_from_slice(&chunk[start..end]);
                    self.line_num += 1;
                    let owned = std::mem::take(&mut self.buf);
                    let res = self.process_line(&owned, true, out);
                    self.buf = owned;
                    self.buf.clear();
                    res?;
                }
                start = end;
            } else {
                let rem = &chunk[start..];
                let new_len = self.buf.len().checked_add(rem.len()).ok_or_else(|| {
                    Error::new(
                        ErrorKind::LineTooLong { limit: cap },
                        format!("line {} exceeds max_line_bytes ({cap})", self.line_num + 1),
                        Some(self.line_num + 1),
                        None,
                    )
                })?;
                let allowed = new_len <= cap
                    || (cap < usize::MAX
                        && new_len == cap + 1
                        && !rem.is_empty()
                        && rem[rem.len() - 1] == b'\r');
                if !allowed {
                    return Err(Error::new(
                        ErrorKind::LineTooLong { limit: cap },
                        format!("line {} exceeds max_line_bytes ({cap})", self.line_num + 1),
                        Some(self.line_num + 1),
                        None,
                    ));
                }
                self.buf.extend_from_slice(rem);
                break;
            }
        }
        Ok(())
    }

    pub fn finish<W: Write>(mut self, out: &mut W) -> Result<FastaIndexReport, Error> {
        if self.failed {
            return Err(Error::new(
                ErrorKind::AfterError,
                "fasta-index stream cannot finish after a previous error",
                None,
                None,
            ));
        }
        if self.finished {
            return Err(Error::new(
                ErrorKind::InvalidConfig,
                "fasta-index stream has already finished",
                None,
                None,
            ));
        }
        if !self.checked_magic && !self.magic_probe.is_empty() {
            check_compressed_magic(&self.magic_probe)?;
            self.checked_magic = true;
        }
        if !self.buf.is_empty() {
            self.line_num += 1;
            let owned = std::mem::take(&mut self.buf);
            self.process_line(&owned, false, out)?;
        }
        self.flush_active(out)?;
        self.finished = true;
        self.report.bytes_scanned = self.byte_offset;
        Ok(self.report)
    }

    fn flush_active<W: Write>(&mut self, out: &mut W) -> Result<(), Error> {
        let Some(contig) = self.active.take() else {
            return Ok(());
        };
        if contig.length == 0 && !self.config.allow_empty_sequences {
            return Err(Error::new(
                ErrorKind::EmptySequence,
                format!(
                    "line {}: sequence record {} has 0 bases (set allowEmptySequences=true to emit 0-length entries)",
                    contig.header_line, contig.record_idx
                ),
                Some(contig.header_line),
                Some(contig.record_idx),
            ));
        }
        let lb = contig.line_bases.unwrap_or(0);
        let lw = contig.line_width.unwrap_or(0);
        writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}",
            contig.name, contig.length, contig.offset, lb, lw
        )
        .map_err(|e| Error::new(ErrorKind::Io, format!("output I/O error: {e}"), None, None))?;
        self.report.contig_count += 1;
        self.report.total_bases = self
            .report
            .total_bases
            .checked_add(contig.length)
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::Overflow,
                    "total FASTA base count overflowed u64",
                    Some(self.line_num),
                    Some(contig.record_idx),
                )
            })?;
        Ok(())
    }

    fn process_line<W: Write>(
        &mut self,
        raw_line: &[u8],
        has_lf: bool,
        out: &mut W,
    ) -> Result<(), Error> {
        let raw_len = raw_line.len() as u64;
        let without_lf = if has_lf && raw_line.ends_with(b"\n") {
            &raw_line[..raw_line.len() - 1]
        } else {
            raw_line
        };
        let content = without_lf.strip_suffix(b"\r").unwrap_or(without_lf);

        let next_offset = self.byte_offset.checked_add(raw_len).ok_or_else(|| {
            Error::new(
                ErrorKind::Overflow,
                "FASTA byte offset overflowed u64",
                Some(self.line_num),
                None,
            )
        })?;

        if content.starts_with(b">") {
            self.flush_active(out)?;
            if self.seen_names.len() >= self.limits.max_records {
                return Err(Error::new(
                    ErrorKind::TooManyRecords {
                        limit: self.limits.max_records,
                    },
                    format!(
                        "line {}: contig count exceeds max_records ({})",
                        self.line_num, self.limits.max_records
                    ),
                    Some(self.line_num),
                    Some(self.seen_names.len() as u64),
                ));
            }
            let header_str = std::str::from_utf8(&content[1..]).map_err(|_| {
                Error::new(
                    ErrorKind::InvalidUtf8,
                    format!(
                        "line {}: FASTA header contains invalid UTF-8",
                        self.line_num
                    ),
                    Some(self.line_num),
                    None,
                )
            })?;
            let name = header_str
                .split([' ', '\t', '\x0B', '\x0C'])
                .next()
                .unwrap_or("");
            if name.is_empty() {
                return Err(Error::new(
                    ErrorKind::EmptySequenceName,
                    format!(
                        "line {}: FASTA header has empty sequence name",
                        self.line_num
                    ),
                    Some(self.line_num),
                    None,
                ));
            }
            if name.bytes().any(|b| b < 0x21 || b == 0x7F) {
                return Err(Error::new(
                    ErrorKind::InvalidSequenceName,
                    format!(
                        "line {}: FASTA sequence name contains invalid control character",
                        self.line_num
                    ),
                    Some(self.line_num),
                    None,
                ));
            }
            let record_idx = self.seen_names.len() as u64;
            if !self.seen_names.insert(name.to_string()) {
                return Err(Error::new(
                    ErrorKind::DuplicateSequenceName,
                    format!("line {}: duplicate FASTA sequence name", self.line_num),
                    Some(self.line_num),
                    Some(record_idx),
                ));
            }
            self.active = Some(ActiveContig {
                name: name.to_string(),
                header_line: self.line_num,
                record_idx,
                offset: next_offset,
                length: 0,
                line_bases: None,
                line_width: None,
                saw_short_or_eof_line: false,
            });
            self.byte_offset = next_offset;
            return Ok(());
        }

        let Some(contig) = self.active.as_mut() else {
            return Err(Error::new(
                ErrorKind::MissingFastaHeader,
                format!(
                    "line {}: sequence or text bytes encountered before first `>` FASTA header",
                    self.line_num
                ),
                Some(self.line_num),
                None,
            ));
        };

        if content.is_empty() {
            return Err(Error::new(
                ErrorKind::BlankLineInSequence,
                format!(
                    "line {}: blank line inside FASTA sequence record",
                    self.line_num
                ),
                Some(self.line_num),
                Some(contig.record_idx),
            ));
        }

        if let Some(col) = content.iter().position(|&b| !(0x21..=0x7E).contains(&b)) {
            return Err(Error::new(
                ErrorKind::InvalidSequenceByte,
                format!(
                    "line {}: invalid FASTA sequence byte at column {} (expected printable ASCII 0x21..=0x7E)",
                    self.line_num,
                    col + 1
                ),
                Some(self.line_num),
                Some(contig.record_idx),
            ));
        }

        let bases = content.len() as u64;
        match (contig.line_bases, contig.line_width) {
            (None, None) => {
                contig.line_bases = Some(bases);
                contig.line_width = Some(raw_len);
                if !has_lf {
                    contig.saw_short_or_eof_line = true;
                }
            }
            (Some(lb), Some(lw)) => {
                if contig.saw_short_or_eof_line {
                    return Err(Error::new(
                        ErrorKind::InconsistentLineWidth,
                        format!(
                            "line {}: inconsistent FASTA sequence line width after a shorter line",
                            self.line_num
                        ),
                        Some(self.line_num),
                        Some(contig.record_idx),
                    ));
                }
                if bases > lb {
                    return Err(Error::new(
                        ErrorKind::InconsistentLineWidth,
                        format!(
                            "line {}: FASTA sequence line ({bases} bases) exceeds first line width ({lb} bases)",
                            self.line_num
                        ),
                        Some(self.line_num),
                        Some(contig.record_idx),
                    ));
                } else if bases < lb {
                    // Shorter line is permitted only as the final line of this contig.
                    contig.saw_short_or_eof_line = true;
                } else if !has_lf {
                    contig.saw_short_or_eof_line = true;
                } else if raw_len != lw {
                    // Same base count, different terminator width (mixed LF vs CRLF).
                    return Err(Error::new(
                        ErrorKind::InconsistentLineWidth,
                        format!(
                            "line {}: mixed line endings (raw width {raw_len} != expected {lw})",
                            self.line_num
                        ),
                        Some(self.line_num),
                        Some(contig.record_idx),
                    ));
                }
            }
            _ => unreachable!(),
        }

        contig.length = contig.length.checked_add(bases).ok_or_else(|| {
            Error::new(
                ErrorKind::Overflow,
                "contig length overflowed u64",
                Some(self.line_num),
                Some(contig.record_idx),
            )
        })?;
        self.byte_offset = next_offset;
        Ok(())
    }
}

/// Index a plain-text FASTA `BufRead` stream into a `.fai` `Write` sink.
pub fn index_fasta<R: BufRead, W: Write>(
    mut reader: R,
    out: &mut W,
    config: &Config,
    limits: &Limits,
) -> Result<FastaIndexReport, Error> {
    let mut stream = FastaIndexStream::new(*config, *limits);
    loop {
        let chunk = reader
            .fill_buf()
            .map_err(|e| Error::new(ErrorKind::Io, format!("input I/O error: {e}"), None, None))?;
        if chunk.is_empty() {
            break;
        }
        let n = chunk.len();
        stream.push(chunk, out)?;
        reader.consume(n);
    }
    stream.finish(out)
}

/// Convenience in-memory helper returning `.fai` bytes.
pub fn index_fasta_bytes(fasta: &[u8], config: &Config, limits: &Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    index_fasta(fasta, &mut out, config, limits)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// Strict zero-dependency JSON config parser (`schema.moonwater.fasta-index.v1`)
// ---------------------------------------------------------------------------

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, ch: u8) -> Result<(), Error> {
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&ch) {
            self.pos += 1;
            Ok(())
        } else {
            Err(Error::new(
                ErrorKind::InvalidConfig,
                format!(
                    "invalid config: expected `{}` at byte {}",
                    ch as char, self.pos
                ),
                None,
                None,
            ))
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        if self.pos + 4 > self.bytes.len() {
            return Err(Error::new(
                ErrorKind::InvalidConfig,
                "invalid config: incomplete \\u escape",
                None,
                None,
            ));
        }
        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).map_err(|_| {
            Error::new(
                ErrorKind::InvalidConfig,
                "invalid config: invalid \\u escape",
                None,
                None,
            )
        })?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::new(
                ErrorKind::InvalidConfig,
                "invalid config: invalid \\u hex digit",
                None,
                None,
            ));
        }
        let code = u16::from_str_radix(hex, 16).map_err(|_| {
            Error::new(
                ErrorKind::InvalidConfig,
                "invalid config: invalid \\u hex escape",
                None,
                None,
            )
        })?;
        self.pos += 4;
        Ok(code)
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => {
                    return String::from_utf8(out).map_err(|_| {
                        Error::new(
                            ErrorKind::InvalidConfig,
                            "invalid config: invalid UTF-8 in string",
                            None,
                            None,
                        )
                    });
                }
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(Error::new(
                            ErrorKind::InvalidConfig,
                            "invalid config: unterminated escape",
                            None,
                            None,
                        ));
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0C),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let hi = self.parse_hex4()?;
                            let ch = if (0xD800..=0xDBFF).contains(&hi) {
                                if !self.bytes[self.pos..].starts_with(b"\\u") {
                                    return Err(Error::new(
                                        ErrorKind::InvalidConfig,
                                        "invalid config: unpaired UTF-16 high surrogate",
                                        None,
                                        None,
                                    ));
                                }
                                self.pos += 2;
                                let lo = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return Err(Error::new(
                                        ErrorKind::InvalidConfig,
                                        "invalid config: invalid UTF-16 low surrogate",
                                        None,
                                        None,
                                    ));
                                }
                                let code = 0x10000
                                    + (((u32::from(hi) - 0xD800) << 10) | (u32::from(lo) - 0xDC00));
                                char::from_u32(code).ok_or_else(|| {
                                    Error::new(
                                        ErrorKind::InvalidConfig,
                                        "invalid config: invalid unicode codepoint",
                                        None,
                                        None,
                                    )
                                })?
                            } else if (0xDC00..=0xDFFF).contains(&hi) {
                                return Err(Error::new(
                                    ErrorKind::InvalidConfig,
                                    "invalid config: unexpected UTF-16 low surrogate",
                                    None,
                                    None,
                                ));
                            } else {
                                char::from_u32(u32::from(hi)).ok_or_else(|| {
                                    Error::new(
                                        ErrorKind::InvalidConfig,
                                        "invalid config: invalid unicode codepoint",
                                        None,
                                        None,
                                    )
                                })?
                            };
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        _ => {
                            return Err(Error::new(
                                ErrorKind::InvalidConfig,
                                format!("invalid config: unsupported escape `\\{}`", esc as char),
                                None,
                                None,
                            ))
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err(Error::new(
                        ErrorKind::InvalidConfig,
                        "invalid config: control character in string",
                        None,
                        None,
                    ))
                }
                _ => out.push(b),
            }
        }
        Err(Error::new(
            ErrorKind::InvalidConfig,
            "invalid config: unterminated string",
            None,
            None,
        ))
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
            Err(Error::new(
                ErrorKind::InvalidConfig,
                format!("invalid config: expected boolean at byte {}", self.pos),
                None,
                None,
            ))
        }
    }
}

/// Parse strict JSON configuration (`schema.moonwater.fasta-index.v1`).
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    if bytes
        .iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        return Ok(Config::default());
    }
    let mut parser = JsonParser::new(bytes);
    parser.expect(b'{')?;
    let mut config = Config::default();
    let mut seen = HashSet::new();

    if parser.peek() != Some(b'}') {
        loop {
            let key = parser.parse_string()?;
            if !seen.insert(key.clone()) {
                return Err(Error::new(
                    ErrorKind::InvalidConfig,
                    format!("invalid config: duplicate key `{key}`"),
                    None,
                    None,
                ));
            }
            parser.expect(b':')?;
            match key.as_str() {
                "allowEmptySequences" => {
                    config.allow_empty_sequences = parser.parse_bool()?;
                }
                other => {
                    return Err(Error::new(
                        ErrorKind::InvalidConfig,
                        format!("invalid config: unknown key `{other}` for moonwater.fasta-index"),
                        None,
                        None,
                    ))
                }
            }
            match parser.peek() {
                Some(b',') => parser.pos += 1,
                Some(b'}') => break,
                _ => {
                    return Err(Error::new(
                        ErrorKind::InvalidConfig,
                        format!(
                            "invalid config: expected `,` or `}}` at byte {}",
                            parser.pos
                        ),
                        None,
                        None,
                    ))
                }
            }
        }
    }
    parser.expect(b'}')?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(Error::new(
            ErrorKind::InvalidConfig,
            "invalid config: trailing bytes after JSON object",
            None,
            None,
        ));
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_lf_and_crlf_matching_samtools_faidx() {
        let lf = b">chr1 desc here\nACGTAC\nGTAC\n>chr2\nTTTT\n";
        let out_lf = index_fasta_bytes(lf, &Config::default(), &Limits::default()).unwrap();
        assert_eq!(out_lf, b"chr1\t10\t16\t6\t7\nchr2\t4\t34\t4\t5\n");

        let crlf = b">chr1\r\nACGTAC\r\nGT\r\n>chr2\r\nAAAA\r\n";
        let out_crlf = index_fasta_bytes(crlf, &Config::default(), &Limits::default()).unwrap();
        assert_eq!(out_crlf, b"chr1\t8\t7\t6\t8\nchr2\t4\t26\t4\t6\n");
    }

    #[test]
    fn allow_empty_sequences_default_rejects_and_opt_in_emits() {
        let empty = b">chr1\n>chr2\nACGT\n";
        let err = index_fasta_bytes(empty, &Config::default(), &Limits::default()).unwrap_err();
        assert_eq!(err.kind_name(), "empty_sequence");
        assert_eq!(err.exit_code(), 2);

        let cfg = parse_config(br#"{"allowEmptySequences":true}"#).unwrap();
        let out = index_fasta_bytes(empty, &cfg, &Limits::default()).unwrap();
        assert_eq!(out, b"chr1\t0\t6\t0\t0\nchr2\t4\t12\t4\t5\n");
    }

    #[test]
    fn rejects_inconsistent_widths_blank_lines_duplicates_and_compression() {
        let bad_wrap = b">chr1\nACGT\nAC\nACGT\n";
        assert_eq!(
            index_fasta_bytes(bad_wrap, &Config::default(), &Limits::default())
                .unwrap_err()
                .kind_name(),
            "inconsistent_line_width"
        );

        let mixed_eol = b">chr1\nACGT\nACGT\r\n";
        assert_eq!(
            index_fasta_bytes(mixed_eol, &Config::default(), &Limits::default())
                .unwrap_err()
                .kind_name(),
            "inconsistent_line_width"
        );

        let blank = b">chr1\nACGT\n\nACGT\n";
        assert_eq!(
            index_fasta_bytes(blank, &Config::default(), &Limits::default())
                .unwrap_err()
                .kind_name(),
            "blank_line_in_sequence"
        );

        let dup = b">chr1\nACGT\n>chr1\nTTTT\n";
        assert_eq!(
            index_fasta_bytes(dup, &Config::default(), &Limits::default())
                .unwrap_err()
                .kind_name(),
            "duplicate_sequence_name"
        );

        let gz = b"\x1f\x8b\x08\x00hello";
        assert_eq!(
            index_fasta_bytes(gz, &Config::default(), &Limits::default())
                .unwrap_err()
                .kind_name(),
            "compressed_input"
        );
    }

    #[test]
    fn stream_chunk_invariance_from_1_byte_to_full() {
        let fasta = b">chr1 desc\nACGTAC\nGTAC\n>chr2\nTTTT\n>chr3\nGGGGCC";
        let expected = index_fasta_bytes(fasta, &Config::default(), &Limits::default()).unwrap();
        for chunk_sz in [1usize, 2, 5, 13, 64] {
            let mut stream = FastaIndexStream::new(Config::default(), Limits::default());
            let mut out = Vec::new();
            for c in fasta.chunks(chunk_sz) {
                stream.push(c, &mut out).unwrap();
            }
            stream.finish(&mut out).unwrap();
            assert_eq!(out, expected);
        }
    }
}
