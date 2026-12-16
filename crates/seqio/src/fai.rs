//! Pure-Rust, zero-dependency SAMtools `.fai` FASTA index parser, builder, and
//! bounded random-access subsequence extractor (`#![forbid(unsafe_code)]`).
//!
//! Specification: SAMtools `faidx(5)` 5-column tab-separated table:
//! `NAME\tLENGTH\tOFFSET\tLINEBASES\tLINEWIDTH`.
//!
//! - 0 external dependencies; portable across native, `wasm32-unknown-unknown`,
//!   and `wasm32-wasip1`.
//! - Supports both `Read + Seek` native random access ([`FaiIndex::extract_slice`])
//!   and pure byte-range planning + slice decoding ([`FaiEntry::byte_range`] +
//!   [`FaiEntry::decode_raw_slice`]) so browser hosts can fetch only the exact
//!   byte range from a multi-gigabyte GRCh38 `File` via `File.slice()`.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};

/// Default maximum number of contigs accepted when parsing a `.fai` file.
pub const DEFAULT_MAX_FAI_CONTIGS: usize = 10_000_000;
/// Default maximum line length accepted when parsing a `.fai` file (1 MiB).
pub const DEFAULT_MAX_FAI_LINE_BYTES: usize = 1024 * 1024;

/// One 5-column entry from a SAMtools `.fai` index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaiEntry {
    /// Contig identifier (first whitespace-delimited token of the FASTA header).
    pub name: String,
    /// Total sequence length in bases (`LENGTH`).
    pub length: u64,
    /// 0-based byte offset of the first base of this contig in the FASTA file (`OFFSET`).
    pub offset: u64,
    /// Number of sequence bases per wrapped FASTA line (`LINEBASES`).
    pub line_bases: u64,
    /// Number of bytes per wrapped FASTA line including `\n` or `\r\n` (`LINEWIDTH`).
    pub line_width: u64,
}

/// Exact byte range inside an uncompressed FASTA file corresponding to a
/// 0-based half-open genomic interval `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaiByteRange {
    /// 0-based starting byte offset in the FASTA file.
    pub start_byte: u64,
    /// Exact number of bytes to read from `start_byte` (inclusive of inter-line breaks).
    pub byte_len: u64,
}

/// Structured error produced while parsing, building, or querying a `.fai` index.
#[derive(Debug)]
pub enum FaiError {
    /// Input begins with gzip/BGZF/bzip2/xz/zstd magic bytes (plain-text only).
    CompressedInput,
    /// `.fai` file contains zero contig entries.
    EmptyIndex,
    /// A `.fai` line exceeded the defensive line-byte ceiling.
    LineTooLong { line: u64, limit: usize },
    /// Contig count exceeded the defensive contig ceiling.
    TooManyContigs { limit: usize },
    /// Malformed 5-column `.fai` record.
    InvalidRecord { line: u64, detail: String },
    /// Duplicate contig name inside `.fai` or FASTA.
    DuplicateContig { name: String, line: u64 },
    /// Requested contig does not exist in the `.fai` index.
    UnknownContig { name: String },
    /// Requested 0-based half-open interval `[start, end)` is invalid or exceeds `length`.
    OutOfBounds {
        name: String,
        start: u64,
        end: u64,
        length: u64,
    },
    /// Arithmetic overflow computing FASTA byte offsets.
    Overflow,
    /// Raw FASTA bytes at the indexed offset did not match the `.fai` geometry
    /// (truncated FASTA, stale `.fai`, invalid sequence byte, or misplaced newline).
    FastaMismatch { name: String, detail: String },
    /// Non-uniform FASTA sequence line width encountered while building a `.fai`.
    InconsistentLineLength { name: String, line: u64 },
    /// Malformed FASTA syntax while building a `.fai`.
    InvalidFasta { line: u64, detail: String },
    /// Underlying I/O error.
    Io(io::Error),
}

impl FaiError {
    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            FaiError::LineTooLong { .. } | FaiError::TooManyContigs { .. } | FaiError::Overflow
        )
    }

    pub fn is_io(&self) -> bool {
        matches!(self, FaiError::Io(_))
    }
}

impl fmt::Display for FaiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FaiError::CompressedInput => write!(
                f,
                "compressed input detected; `.fai` and indexed FASTA files must be plain text"
            ),
            FaiError::EmptyIndex => write!(f, "FASTA index (.fai) contains zero contigs"),
            FaiError::LineTooLong { line, limit } => {
                write!(
                    f,
                    "`.fai` line {line} exceeds maximum length of {limit} bytes"
                )
            }
            FaiError::TooManyContigs { limit } => {
                write!(f, "`.fai` contig count exceeds maximum of {limit}")
            }
            FaiError::InvalidRecord { line, detail } => {
                write!(f, "invalid `.fai` record on line {line}: {detail}")
            }
            FaiError::DuplicateContig { name, line } => {
                write!(f, "duplicate contig `{name}` on line {line}")
            }
            FaiError::UnknownContig { name } => {
                write!(f, "contig `{name}` not found in `.fai` index")
            }
            FaiError::OutOfBounds {
                name,
                start,
                end,
                length,
            } => write!(
                f,
                "interval `{name}:{start}-{end}` out of bounds for contig length {length}"
            ),
            FaiError::Overflow => write!(f, "FASTA byte offset calculation overflowed u64"),
            FaiError::FastaMismatch { name, detail } => {
                write!(
                    f,
                    "FASTA bytes for contig `{name}` do not match `.fai` index: {detail}"
                )
            }
            FaiError::InconsistentLineLength { name, line } => write!(
                f,
                "FASTA contig `{name}` has inconsistent line length at line {line}; `.fai` requires uniform wrapping"
            ),
            FaiError::InvalidFasta { line, detail } => {
                write!(f, "invalid FASTA syntax at line {line}: {detail}")
            }
            FaiError::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for FaiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FaiError::Io(err) => Some(err),
            _ => None,
        }
    }
}

fn is_compressed_magic(buf: &[u8]) -> bool {
    (buf.len() >= 2 && buf[0] == 0x1f && buf[1] == 0x8b)
        || (buf.len() >= 3 && buf[0] == b'B' && buf[1] == b'Z' && buf[2] == b'h')
        || (buf.len() >= 6 && buf[..6] == [0xfd, b'7', b'z', b'X', b'Z', 0x00])
        || (buf.len() >= 4 && buf[..4] == [0x28, 0xb5, 0x2f, 0xfd])
}

impl FaiEntry {
    /// Compute the exact FASTA byte range `[start_byte, start_byte + byte_len)`
    /// covering the 0-based half-open sequence interval `[start, end)`.
    pub fn byte_range(&self, start: u64, end: u64) -> Result<FaiByteRange, FaiError> {
        if start > end || end > self.length {
            return Err(FaiError::OutOfBounds {
                name: self.name.clone(),
                start,
                end,
                length: self.length,
            });
        }
        if start == end {
            return Ok(FaiByteRange {
                start_byte: self.offset,
                byte_len: 0,
            });
        }
        if self.line_bases == 0 || self.line_width < self.line_bases {
            return Err(FaiError::FastaMismatch {
                name: self.name.clone(),
                detail: "invalid line_bases / line_width geometry".to_string(),
            });
        }
        let start_line = start / self.line_bases;
        let start_col = start % self.line_bases;
        let start_byte = start_line
            .checked_mul(self.line_width)
            .and_then(|v| v.checked_add(start_col))
            .and_then(|v| self.offset.checked_add(v))
            .ok_or(FaiError::Overflow)?;

        let last_base = end - 1;
        let last_line = last_base / self.line_bases;
        let last_col = last_base % self.line_bases;
        let last_byte = last_line
            .checked_mul(self.line_width)
            .and_then(|v| v.checked_add(last_col))
            .and_then(|v| self.offset.checked_add(v))
            .ok_or(FaiError::Overflow)?;

        let byte_len = last_byte
            .checked_sub(start_byte)
            .and_then(|d| d.checked_add(1))
            .ok_or(FaiError::Overflow)?;

        Ok(FaiByteRange {
            start_byte,
            byte_len,
        })
    }

    /// Decode and strictly validate raw FASTA bytes fetched from
    /// [`Self::byte_range`]`(start, end)` into pure sequence bytes appended to `out`.
    ///
    /// Rejects truncated buffers, non-printable sequence characters, `>` header
    /// markers inside sequence regions, or unexpected bytes in newline slots.
    pub fn decode_raw_slice(
        &self,
        start: u64,
        end: u64,
        raw: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), FaiError> {
        let range = self.byte_range(start, end)?;
        let expected_len = usize::try_from(range.byte_len).map_err(|_| FaiError::Overflow)?;
        if raw.len() != expected_len {
            return Err(FaiError::FastaMismatch {
                name: self.name.clone(),
                detail: format!(
                    "expected {expected_len} raw FASTA bytes for [{start}, {end}), got {}",
                    raw.len()
                ),
            });
        }
        if start == end {
            return Ok(());
        }
        let seq_len = usize::try_from(end - start).map_err(|_| FaiError::Overflow)?;
        let nl_len =
            usize::try_from(self.line_width - self.line_bases).map_err(|_| FaiError::Overflow)?;
        out.reserve(seq_len);

        let mut remaining_bases = seq_len;
        let mut col = usize::try_from(start % self.line_bases).map_err(|_| FaiError::Overflow)?;
        let line_bases = usize::try_from(self.line_bases).map_err(|_| FaiError::Overflow)?;
        let mut cursor = 0usize;

        while remaining_bases > 0 {
            let take = remaining_bases.min(line_bases - col);
            let chunk = raw
                .get(cursor..cursor + take)
                .ok_or_else(|| FaiError::FastaMismatch {
                    name: self.name.clone(),
                    detail: "unexpected end of raw FASTA slice".to_string(),
                })?;
            for &b in chunk {
                if !(0x21..=0x7E).contains(&b) || b == b'>' {
                    return Err(FaiError::FastaMismatch {
                        name: self.name.clone(),
                        detail: format!(
                            "unexpected byte 0x{b:02x} inside sequence slice [{start}, {end})"
                        ),
                    });
                }
            }
            out.extend_from_slice(chunk);
            cursor += take;
            remaining_bases -= take;
            col = 0;

            if remaining_bases > 0 {
                let nl =
                    raw.get(cursor..cursor + nl_len)
                        .ok_or_else(|| FaiError::FastaMismatch {
                            name: self.name.clone(),
                            detail: "missing line break inside wrapped FASTA slice".to_string(),
                        })?;
                if !nl.iter().all(|&b| b == b'\n' || b == b'\r') {
                    return Err(FaiError::FastaMismatch {
                        name: self.name.clone(),
                        detail: "expected line break bytes at LINEWIDTH boundary".to_string(),
                    });
                }
                cursor += nl_len;
            }
        }
        if cursor != raw.len() {
            return Err(FaiError::FastaMismatch {
                name: self.name.clone(),
                detail: "trailing bytes after decoded FASTA slice".to_string(),
            });
        }
        Ok(())
    }
}

/// Parsed SAMtools `.fai` index preserving original contig order and `O(1)` lookup by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaiIndex {
    entries: Vec<FaiEntry>,
    by_name: HashMap<String, usize>,
}

impl FaiIndex {
    /// Parse a SAMtools `.fai` index from any [`BufRead`] using default defensive limits.
    pub fn parse<R: BufRead>(reader: R) -> Result<Self, FaiError> {
        Self::parse_with_limits(reader, DEFAULT_MAX_FAI_CONTIGS, DEFAULT_MAX_FAI_LINE_BYTES)
    }

    /// Parse a SAMtools `.fai` index with explicit defensive limits.
    pub fn parse_with_limits<R: BufRead>(
        mut reader: R,
        max_contigs: usize,
        max_line_bytes: usize,
    ) -> Result<Self, FaiError> {
        let head = reader.fill_buf().map_err(FaiError::Io)?;
        if is_compressed_magic(head) {
            return Err(FaiError::CompressedInput);
        }

        let mut entries = Vec::new();
        let mut by_name = HashMap::new();
        let mut line_buf = Vec::new();
        let mut line_no: u64 = 0;

        loop {
            line_buf.clear();
            let n = read_bounded_line(&mut reader, &mut line_buf, max_line_bytes, line_no + 1)?;
            if n == 0 {
                break;
            }
            line_no += 1;
            if line_buf.ends_with(b"\n") {
                line_buf.pop();
                if line_buf.ends_with(b"\r") {
                    line_buf.pop();
                }
            }
            if line_buf.is_empty() {
                return Err(FaiError::InvalidRecord {
                    line: line_no,
                    detail: "blank line in `.fai` index".to_string(),
                });
            }
            if entries.len() >= max_contigs {
                return Err(FaiError::TooManyContigs { limit: max_contigs });
            }

            let line_str = std::str::from_utf8(&line_buf).map_err(|_| FaiError::InvalidRecord {
                line: line_no,
                detail: "non-UTF-8 bytes in `.fai` record".to_string(),
            })?;
            let mut cols = line_str.split('\t');
            let name = cols.next().unwrap_or("");
            let len_s = cols.next().ok_or_else(|| FaiError::InvalidRecord {
                line: line_no,
                detail: "expected 5 tab-separated columns (missing LENGTH)".to_string(),
            })?;
            let off_s = cols.next().ok_or_else(|| FaiError::InvalidRecord {
                line: line_no,
                detail: "expected 5 tab-separated columns (missing OFFSET)".to_string(),
            })?;
            let lb_s = cols.next().ok_or_else(|| FaiError::InvalidRecord {
                line: line_no,
                detail: "expected 5 tab-separated columns (missing LINEBASES)".to_string(),
            })?;
            let lw_s = cols.next().ok_or_else(|| FaiError::InvalidRecord {
                line: line_no,
                detail: "expected 5 tab-separated columns (missing LINEWIDTH)".to_string(),
            })?;
            if cols.next().is_some() {
                return Err(FaiError::InvalidRecord {
                    line: line_no,
                    detail: "expected exactly 5 tab-separated columns".to_string(),
                });
            }

            if name.is_empty() || !name.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
                return Err(FaiError::InvalidRecord {
                    line: line_no,
                    detail: "contig name must be non-empty printable ASCII without whitespace"
                        .to_string(),
                });
            }
            let length = len_s.parse::<u64>().map_err(|_| FaiError::InvalidRecord {
                line: line_no,
                detail: format!("invalid LENGTH `{len_s}`"),
            })?;
            let offset = off_s.parse::<u64>().map_err(|_| FaiError::InvalidRecord {
                line: line_no,
                detail: format!("invalid OFFSET `{off_s}`"),
            })?;
            let line_bases = lb_s.parse::<u64>().map_err(|_| FaiError::InvalidRecord {
                line: line_no,
                detail: format!("invalid LINEBASES `{lb_s}`"),
            })?;
            let line_width = lw_s.parse::<u64>().map_err(|_| FaiError::InvalidRecord {
                line: line_no,
                detail: format!("invalid LINEWIDTH `{lw_s}`"),
            })?;

            if length > 0 && (line_bases == 0 || line_width < line_bases) {
                return Err(FaiError::InvalidRecord {
                    line: line_no,
                    detail: format!(
                        "invalid geometry LINEBASES={line_bases}, LINEWIDTH={line_width} for non-empty contig"
                    ),
                });
            }
            if line_width < line_bases || line_width - line_bases > 2 {
                return Err(FaiError::InvalidRecord {
                    line: line_no,
                    detail: format!(
                        "LINEWIDTH ({line_width}) must equal LINEBASES ({line_bases}) plus 0, 1 (LF), or 2 (CRLF)"
                    ),
                });
            }

            if by_name.contains_key(name) {
                return Err(FaiError::DuplicateContig {
                    name: name.to_string(),
                    line: line_no,
                });
            }
            let idx = entries.len();
            let owned_name = name.to_string();
            by_name.insert(owned_name.clone(), idx);
            entries.push(FaiEntry {
                name: owned_name,
                length,
                offset,
                line_bases,
                line_width,
            });
        }

        if entries.is_empty() {
            return Err(FaiError::EmptyIndex);
        }

        Ok(Self { entries, by_name })
    }

    /// Build a SAMtools-compatible `.fai` index by streaming a plain-text FASTA
    /// file in `O(number_of_contigs)` memory.
    ///
    /// Enforces `samtools faidx` uniform line-length rules (all non-final lines
    /// of each contig must share identical `LINEBASES` and `LINEWIDTH`, and the
    /// final line must not exceed `LINEBASES`).
    pub fn build<R: BufRead>(mut reader: R) -> Result<Self, FaiError> {
        let head = reader.fill_buf().map_err(FaiError::Io)?;
        if is_compressed_magic(head) {
            return Err(FaiError::CompressedInput);
        }

        let mut entries: Vec<FaiEntry> = Vec::new();
        let mut by_name: HashMap<String, usize> = HashMap::new();
        let mut line_buf = Vec::new();
        let mut byte_offset: u64 = 0;
        let mut line_no: u64 = 0;

        struct CurrentContig {
            name: String,
            length: u64,
            offset: u64,
            line_bases: Option<u64>,
            line_width: Option<u64>,
            seen_short_line: bool,
        }
        let mut current: Option<CurrentContig> = None;

        let finalize = |cur: CurrentContig,
                        entries: &mut Vec<FaiEntry>,
                        by_name: &mut HashMap<String, usize>| {
            let idx = entries.len();
            by_name.insert(cur.name.clone(), idx);
            entries.push(FaiEntry {
                name: cur.name,
                length: cur.length,
                offset: cur.offset,
                line_bases: cur.line_bases.unwrap_or(0),
                line_width: cur.line_width.unwrap_or(0),
            });
        };

        loop {
            line_buf.clear();
            let raw_len = read_bounded_line(
                &mut reader,
                &mut line_buf,
                DEFAULT_MAX_FAI_LINE_BYTES,
                line_no + 1,
            )?;
            if raw_len == 0 {
                break;
            }
            line_no += 1;
            let line_start_offset = byte_offset;
            byte_offset = byte_offset
                .checked_add(raw_len as u64)
                .ok_or(FaiError::Overflow)?;

            let mut content_len = raw_len;
            if content_len > 0 && line_buf[content_len - 1] == b'\n' {
                content_len -= 1;
                if content_len > 0 && line_buf[content_len - 1] == b'\r' {
                    content_len -= 1;
                }
            }
            let content = &line_buf[..content_len];

            if content.starts_with(b">") {
                if let Some(cur) = current.take() {
                    finalize(cur, &mut entries, &mut by_name);
                }
                let header = &content[1..];
                let id_bytes = header.split(u8::is_ascii_whitespace).next().unwrap_or(&[]);
                if id_bytes.is_empty() || !id_bytes.iter().all(|&b| (0x21..=0x7E).contains(&b)) {
                    return Err(FaiError::InvalidFasta {
                        line: line_no,
                        detail: "empty or non-printable FASTA contig name".to_string(),
                    });
                }
                let name = std::str::from_utf8(id_bytes)
                    .expect("validated printable ASCII contig name is UTF-8")
                    .to_string();
                if by_name.contains_key(&name) {
                    return Err(FaiError::DuplicateContig {
                        name,
                        line: line_no,
                    });
                }
                current = Some(CurrentContig {
                    name,
                    length: 0,
                    offset: byte_offset,
                    line_bases: None,
                    line_width: None,
                    seen_short_line: false,
                });
            } else if content.is_empty() {
                if let Some(cur) = current.as_mut() {
                    if cur.length > 0 {
                        cur.seen_short_line = true;
                    } else {
                        cur.offset = byte_offset;
                    }
                }
            } else {
                let cur = current.as_mut().ok_or_else(|| FaiError::InvalidFasta {
                    line: line_no,
                    detail: "sequence data before first `>` header".to_string(),
                })?;
                if !content.iter().all(|&b| (0x21..=0x7E).contains(&b)) {
                    return Err(FaiError::InvalidFasta {
                        line: line_no,
                        detail: "non-printable or whitespace byte in FASTA sequence line"
                            .to_string(),
                    });
                }
                let bases = content.len() as u64;
                let width = raw_len as u64;
                if cur.seen_short_line {
                    return Err(FaiError::InconsistentLineLength {
                        name: cur.name.clone(),
                        line: line_no,
                    });
                }
                match (cur.line_bases, cur.line_width) {
                    (None, None) => {
                        cur.offset = line_start_offset;
                        cur.line_bases = Some(bases);
                        cur.line_width = Some(width);
                    }
                    (Some(lb), Some(lw)) => {
                        if bases > lb || (bases == lb && width != lw) {
                            return Err(FaiError::InconsistentLineLength {
                                name: cur.name.clone(),
                                line: line_no,
                            });
                        }
                        if bases < lb {
                            cur.seen_short_line = true;
                        }
                    }
                    _ => unreachable!(),
                }
                cur.length = cur.length.checked_add(bases).ok_or(FaiError::Overflow)?;
            }
        }

        if let Some(cur) = current.take() {
            finalize(cur, &mut entries, &mut by_name);
        }
        if entries.is_empty() {
            return Err(FaiError::EmptyIndex);
        }
        Ok(Self { entries, by_name })
    }

    /// Write this index in canonical 5-column SAMtools `.fai` format.
    pub fn write<W: Write>(&self, mut writer: W) -> Result<(), FaiError> {
        for e in &self.entries {
            writeln!(
                writer,
                "{}\t{}\t{}\t{}\t{}",
                e.name, e.length, e.offset, e.line_bases, e.line_width
            )
            .map_err(FaiError::Io)?;
        }
        Ok(())
    }

    /// All contig entries in original `.fai` order.
    pub fn entries(&self) -> &[FaiEntry] {
        &self.entries
    }

    /// Number of contigs in the `.fai` index.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the index has zero contigs.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up one contig entry by exact name.
    pub fn get(&self, name: &str) -> Option<&FaiEntry> {
        self.by_name.get(name).map(|&idx| &self.entries[idx])
    }

    /// Seek into `fasta` and extract the exact 0-based half-open sequence
    /// interval `[start, end)` for `chrom`, appending the raw bases (preserving
    /// original case) to `out`.
    pub fn extract_slice<R: Read + Seek>(
        &self,
        fasta: &mut R,
        chrom: &str,
        start: u64,
        end: u64,
        out: &mut Vec<u8>,
    ) -> Result<(), FaiError> {
        let entry = self.get(chrom).ok_or_else(|| FaiError::UnknownContig {
            name: chrom.to_string(),
        })?;
        let range = entry.byte_range(start, end)?;
        if range.byte_len == 0 {
            return Ok(());
        }
        let raw_len = usize::try_from(range.byte_len).map_err(|_| FaiError::Overflow)?;
        fasta
            .seek(SeekFrom::Start(range.start_byte))
            .map_err(FaiError::Io)?;
        let mut raw = vec![0u8; raw_len];
        let mut filled = 0usize;
        while filled < raw_len {
            let n = fasta.read(&mut raw[filled..]).map_err(FaiError::Io)?;
            if n == 0 {
                return Err(FaiError::FastaMismatch {
                    name: entry.name.clone(),
                    detail: format!(
                        "unexpected EOF reading FASTA slice [{start}, {end}) at byte offset {}",
                        range.start_byte + filled as u64
                    ),
                });
            }
            filled += n;
        }
        entry.decode_raw_slice(start, end, &raw, out)
    }
}

/// Parsed genomic region specification (`chrom` or 1-based inclusive `chrom:start-end`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenomicRegion {
    /// Contig name.
    pub chrom: String,
    /// Optional 0-based half-open `[start, end)` coordinate bounds (`None` = entire contig).
    pub span: Option<(u64, u64)>,
}

/// Parse a `samtools` / `tabix`-style region string (`chrom`, `chrom:pos`, or
/// 1-based inclusive `chrom:start-end`) into a 0-based half-open [`GenomicRegion`].
pub fn parse_region(spec: &str) -> Result<GenomicRegion, String> {
    if spec.is_empty() {
        return Err("region specification must not be empty".to_string());
    }
    if let Some((chrom, coords)) = spec.rsplit_once(':') {
        if !coords.is_empty() && coords.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            if chrom.is_empty() {
                return Err(format!("missing contig name in region `{spec}`"));
            }
            if let Some((start_s, end_s)) = coords.split_once('-') {
                let start_1 = start_s
                    .parse::<u64>()
                    .map_err(|_| format!("invalid region start `{start_s}` in `{spec}`"))?;
                let end_1 = end_s
                    .parse::<u64>()
                    .map_err(|_| format!("invalid region end `{end_s}` in `{spec}`"))?;
                if start_1 == 0 {
                    return Err(format!(
                        "region start must be >= 1 (1-based inclusive) in `{spec}`"
                    ));
                }
                if end_1 < start_1 {
                    return Err(format!(
                        "region end ({end_1}) must be >= start ({start_1}) in `{spec}`"
                    ));
                }
                return Ok(GenomicRegion {
                    chrom: chrom.to_string(),
                    span: Some((start_1 - 1, end_1)),
                });
            } else {
                let pos_1 = coords
                    .parse::<u64>()
                    .map_err(|_| format!("invalid region position `{coords}` in `{spec}`"))?;
                if pos_1 == 0 {
                    return Err(format!(
                        "region position must be >= 1 (1-based) in `{spec}`"
                    ));
                }
                return Ok(GenomicRegion {
                    chrom: chrom.to_string(),
                    span: Some((pos_1 - 1, pos_1)),
                });
            }
        }
    }
    if !spec.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return Err(format!("invalid contig name in region `{spec}`"));
    }
    Ok(GenomicRegion {
        chrom: spec.to_string(),
        span: None,
    })
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_line_bytes: usize,
    line_no: u64,
) -> Result<usize, FaiError> {
    let mut total = 0usize;
    loop {
        let avail = reader.fill_buf().map_err(FaiError::Io)?;
        if avail.is_empty() {
            return Ok(total);
        }
        let nl = avail.iter().position(|&b| b == b'\n');
        let take = match nl {
            Some(pos) => pos + 1,
            None => avail.len(),
        };
        if total.saturating_add(take) > max_line_bytes {
            return Err(FaiError::LineTooLong {
                line: line_no,
                limit: max_line_bytes,
            });
        }
        buf.extend_from_slice(&avail[..take]);
        reader.consume(take);
        total += take;
        if nl.is_some() {
            return Ok(total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn builds_parses_and_extracts_lf_and_crlf_wrapped_fasta() {
        let fasta_lf = b">chr1 synthetic\nACGTAC\nGTACGT\nacgt\n>chr2\nNNNN\n";
        let fai = FaiIndex::build(Cursor::new(fasta_lf.as_slice())).expect("build fai");
        assert_eq!(fai.len(), 2);
        let c1 = fai.get("chr1").unwrap();
        assert_eq!(c1.length, 16);
        assert_eq!(c1.offset, 16);
        assert_eq!(c1.line_bases, 6);
        assert_eq!(c1.line_width, 7);

        let mut serialized = Vec::new();
        fai.write(&mut serialized).unwrap();
        let parsed = FaiIndex::parse(Cursor::new(&serialized)).expect("parse fai");
        assert_eq!(parsed, fai);

        let full = b"ACGTACGTACGTacgt";
        let mut cursor = Cursor::new(fasta_lf.as_slice());
        for start in 0..=16u64 {
            for end in start..=16u64 {
                let mut out = Vec::new();
                parsed
                    .extract_slice(&mut cursor, "chr1", start, end, &mut out)
                    .unwrap();
                assert_eq!(out, &full[start as usize..end as usize]);
            }
        }

        // CRLF FASTA
        let fasta_crlf = b">c1\r\nACGT\r\nTGCA\r\nGG\r\n";
        let fai_crlf = FaiIndex::build(Cursor::new(fasta_crlf.as_slice())).expect("build crlf");
        let e = fai_crlf.get("c1").unwrap();
        assert_eq!(e.line_bases, 4);
        assert_eq!(e.line_width, 6);
        let mut cur_crlf = Cursor::new(fasta_crlf.as_slice());
        let mut out = Vec::new();
        fai_crlf
            .extract_slice(&mut cur_crlf, "c1", 2, 10, &mut out)
            .unwrap();
        assert_eq!(out, b"GTTGCAGG");
    }

    #[test]
    fn rejects_stale_fai_and_inconsistent_wrapping_fail_closed() {
        let bad_fasta = b">chr1\nACGT\nACGTAC\n";
        let err = FaiIndex::build(Cursor::new(bad_fasta.as_slice())).unwrap_err();
        assert!(matches!(err, FaiError::InconsistentLineLength { .. }));

        let fai = FaiIndex::parse(Cursor::new(b"chr1\t10\t6\t5\t6\n".as_slice())).unwrap();
        let mut stale_fasta = Cursor::new(b">chr1\nACGT>ACGT\n".as_slice());
        let err = fai
            .extract_slice(&mut stale_fasta, "chr1", 0, 10, &mut Vec::new())
            .unwrap_err();
        assert!(matches!(err, FaiError::FastaMismatch { .. }));
    }

    #[test]
    fn parses_genomic_regions_including_colons_in_contig_names() {
        assert_eq!(
            parse_region("chr1").unwrap(),
            GenomicRegion {
                chrom: "chr1".to_string(),
                span: None
            }
        );
        assert_eq!(
            parse_region("chr1:10-20").unwrap(),
            GenomicRegion {
                chrom: "chr1".to_string(),
                span: Some((9, 20))
            }
        );
        assert_eq!(
            parse_region("HLA-A*01:01:5-15").unwrap(),
            GenomicRegion {
                chrom: "HLA-A*01:01".to_string(),
                span: Some((4, 15))
            }
        );
        assert_eq!(
            parse_region("chr1:7").unwrap(),
            GenomicRegion {
                chrom: "chr1".to_string(),
                span: Some((6, 7))
            }
        );
        assert!(parse_region("chr1:0-10").is_err());
        assert!(parse_region("chr1:20-10").is_err());
    }
}
