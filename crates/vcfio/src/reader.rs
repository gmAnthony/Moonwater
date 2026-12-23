use std::io::{self, BufRead};

use crate::error::{Error, ErrorKind};
use crate::header::VcfHeader;
use crate::record::{is_valid_alt_raw, is_valid_ascii_token, VcfRecord};
use crate::Limits;

const MAGIC_LEN: usize = 6;

const FIXED_HEADER_COLS: [&[u8]; 8] = [
    b"#CHROM", b"POS", b"ID", b"REF", b"ALT", b"QUAL", b"FILTER", b"INFO",
];

/// Streaming plain-text VCF 4.x reader over any [`std::io::BufRead`].
///
/// Rejects compressed container signatures at byte offset 0, validates the
/// mandatory `##fileformat=VCFv...` and `#CHROM` header lines upon construction,
/// streams variant records in `O(L_max)` memory using a single reused
/// [`VcfRecord`], and enforces explicit [`Limits`].
pub struct VcfReader<R> {
    inner: R,
    limits: Limits,
    header: VcfHeader,
    line_buf: Vec<u8>,
    prefix: [u8; MAGIC_LEN],
    prefix_pos: usize,
    prefix_len: usize,
    failed: bool,
    line_number: u64,
    records_read: u64,
}

impl<R: BufRead> VcfReader<R> {
    /// Create a reader with [`Limits::default()`] and validate the VCF header.
    pub fn new(inner: R) -> Result<Self, Error> {
        Self::with_limits(inner, Limits::default())
    }

    /// Create a reader with explicit execution limits and validate the VCF header.
    pub fn with_limits(inner: R, limits: Limits) -> Result<Self, Error> {
        let mut reader = Self {
            inner,
            limits,
            header: VcfHeader {
                file_format: String::new(),
                meta_line_count: 0,
                column_count: 8,
                sample_count: 0,
                samples: Vec::new(),
                header_lines: Vec::new(),
            },
            line_buf: Vec::new(),
            prefix: [0u8; MAGIC_LEN],
            prefix_pos: 0,
            prefix_len: 0,
            failed: false,
            line_number: 0,
            records_read: 0,
        };
        reader.check_leading_magic()?;
        reader.header = reader.read_and_validate_header()?;
        Ok(reader)
    }

    /// Validated header metadata (`file_format`, `sample_count`, `samples`, etc.).
    pub fn header(&self) -> &VcfHeader {
        &self.header
    }

    /// Read the next valid VCF data record into `record`.
    ///
    /// Returns `Ok(true)` when a record was populated, `Ok(false)` on clean EOF,
    /// or a structured [`Error`] on invalid input, I/O failure, or execution limit
    /// violation.
    pub fn read_record(&mut self, record: &mut VcfRecord) -> Result<bool, Error> {
        if self.failed {
            return Err(Error::new(ErrorKind::AfterError, None, None));
        }

        self.line_buf.clear();
        let read_any = match self.read_bounded_line() {
            Ok(v) => v,
            Err(LineReadError::Io(e)) => {
                self.failed = true;
                return Err(Error::io(
                    e,
                    Some(self.line_number + 1),
                    Some(self.records_read),
                ));
            }
            Err(LineReadError::TooLong) => {
                self.line_number += 1;
                self.failed = true;
                return Err(Error::new(
                    ErrorKind::LineTooLong {
                        limit: self.limits.max_line_bytes,
                    },
                    Some(self.line_number),
                    Some(self.records_read),
                ));
            }
        };

        if !read_any {
            return Ok(false);
        }
        self.line_number += 1;
        let line_no = Some(self.line_number);
        let rec_idx = Some(self.records_read);

        if self.line_buf.is_empty() {
            self.failed = true;
            return Err(Error::new(ErrorKind::EmptyLine, line_no, rec_idx));
        }
        if self.line_buf.starts_with(b"#") {
            self.failed = true;
            return Err(Error::new(ErrorKind::InvalidHeader, line_no, rec_idx));
        }

        let parsed = parse_vcf_line(&self.line_buf, self.header.column_count).map_err(|kind| {
            self.failed = true;
            Error::new(kind, line_no, rec_idx)
        })?;

        if self.records_read >= self.limits.max_records as u64 {
            self.failed = true;
            return Err(Error::new(
                ErrorKind::TooManyRecords {
                    limit: self.limits.max_records,
                },
                line_no,
                rec_idx,
            ));
        }

        let chrom = std::str::from_utf8(parsed.chrom)
            .expect("validated printable ASCII chrom is valid UTF-8");
        let ref_allele = std::str::from_utf8(parsed.ref_allele)
            .expect("validated printable ASCII ref is valid UTF-8");
        let alt_raw = std::str::from_utf8(parsed.alt_raw)
            .expect("validated printable ASCII alt is valid UTF-8");
        let qual = std::str::from_utf8(parsed.qual)
            .expect("validated printable ASCII qual is valid UTF-8");
        let filter = std::str::from_utf8(parsed.filter)
            .expect("validated printable ASCII filter is valid UTF-8");

        record.chrom.clear();
        record.chrom.push_str(chrom);
        record.pos = parsed.pos;
        record.ref_allele.clear();
        record.ref_allele.push_str(ref_allele);
        record.alt_raw.clear();
        record.alt_raw.push_str(alt_raw);
        record.qual.clear();
        record.qual.push_str(qual);
        record.filter.clear();
        record.filter.push_str(filter);

        self.records_read += 1;
        Ok(true)
    }

    /// Read a batch of complete `\n`-delimited raw VCF data lines into `out`
    /// (up to approximately `target_bytes`), enforcing `max_line_bytes` and
    /// `max_records` identically to [`Self::read_record`].
    ///
    /// Returns `Ok(Some((first_line_no, first_rec_idx, record_count)))` when at
    /// least one line was read, or `Ok(None)` on clean EOF.
    pub fn read_raw_chunk(
        &mut self,
        target_bytes: usize,
        out: &mut Vec<u8>,
    ) -> Result<Option<(u64, u64, u64)>, Error> {
        if self.failed {
            return Err(Error::new(ErrorKind::AfterError, None, None));
        }
        out.clear();
        let target = target_bytes.max(1);
        let first_line_no = self.line_number + 1;
        let first_rec_idx = self.records_read;
        let mut count: u64 = 0;

        // Fast path: once prefix bytes are drained (always true after header),
        // copy whole lines directly from the underlying BufRead buffer.
        while out.len() < target {
            if self.records_read >= self.limits.max_records as u64 {
                // Check if another line exists so we only fail on actual excess records.
                self.line_buf.clear();
                let has_more = match self.read_bounded_line() {
                    Ok(v) => v,
                    Err(LineReadError::Io(e)) => {
                        self.failed = true;
                        return Err(Error::io(
                            e,
                            Some(self.line_number + 1),
                            Some(self.records_read),
                        ));
                    }
                    Err(LineReadError::TooLong) => {
                        self.line_number += 1;
                        self.failed = true;
                        return Err(Error::new(
                            ErrorKind::LineTooLong {
                                limit: self.limits.max_line_bytes,
                            },
                            Some(self.line_number),
                            Some(self.records_read),
                        ));
                    }
                };
                if !has_more {
                    break;
                }
                self.line_number += 1;
                if self.line_buf.is_empty() {
                    self.failed = true;
                    return Err(Error::new(
                        ErrorKind::EmptyLine,
                        Some(self.line_number),
                        Some(self.records_read),
                    ));
                }
                if self.line_buf.starts_with(b"#") {
                    self.failed = true;
                    return Err(Error::new(
                        ErrorKind::InvalidHeader,
                        Some(self.line_number),
                        Some(self.records_read),
                    ));
                }
                self.failed = true;
                return Err(Error::new(
                    ErrorKind::TooManyRecords {
                        limit: self.limits.max_records,
                    },
                    Some(self.line_number),
                    Some(self.records_read),
                ));
            }

            if self.prefix_pos >= self.prefix_len {
                let buf = match fill(&mut self.inner) {
                    Ok(b) => b,
                    Err(e) => {
                        self.failed = true;
                        return Err(Error::io(
                            e,
                            Some(self.line_number + 1),
                            Some(self.records_read),
                        ));
                    }
                };
                if buf.is_empty() {
                    break;
                }
                // Fast scan complete lines inside `buf` without intermediate `line_buf` copy.
                let max_line = self.limits.max_line_bytes;
                let max_recs = self.limits.max_records as u64;
                let mut pos = 0usize;
                let mut took_any = false;
                while pos < buf.len() && out.len() + pos < target && self.records_read < max_recs {
                    let Some(rel_nl) = buf[pos..].iter().position(|&b| b == b'\n') else {
                        break;
                    };
                    if rel_nl > max_line {
                        if took_any {
                            out.extend_from_slice(&buf[..pos]);
                            self.inner.consume(pos);
                            return Ok(Some((first_line_no, first_rec_idx, count)));
                        }
                        self.line_number += 1;
                        self.failed = true;
                        return Err(Error::new(
                            ErrorKind::LineTooLong { limit: max_line },
                            Some(self.line_number),
                            Some(self.records_read),
                        ));
                    }
                    self.line_number += 1;
                    self.records_read += 1;
                    count += 1;
                    pos += rel_nl + 1;
                    took_any = true;
                }
                if took_any {
                    out.extend_from_slice(&buf[..pos]);
                    self.inner.consume(pos);
                    continue;
                }
            }

            // Fallback for a single line spanning buffer refills or EOF without trailing `\n`.
            self.line_buf.clear();
            let read_any = match self.read_bounded_line() {
                Ok(v) => v,
                Err(LineReadError::Io(e)) => {
                    self.failed = true;
                    return Err(Error::io(
                        e,
                        Some(self.line_number + 1),
                        Some(self.records_read),
                    ));
                }
                Err(LineReadError::TooLong) => {
                    self.line_number += 1;
                    self.failed = true;
                    return Err(Error::new(
                        ErrorKind::LineTooLong {
                            limit: self.limits.max_line_bytes,
                        },
                        Some(self.line_number),
                        Some(self.records_read),
                    ));
                }
            };
            if !read_any {
                break;
            }
            self.line_number += 1;
            self.records_read += 1;
            count += 1;
            out.extend_from_slice(&self.line_buf);
            out.push(b'\n');
        }

        if count == 0 {
            Ok(None)
        } else {
            Ok(Some((first_line_no, first_rec_idx, count)))
        }
    }

    /// Raw line bytes (with trailing `\r`/`\n` stripped) of the most recently read
    /// record (or the `#CHROM` header line before any record is read).
    ///
    /// Allows streaming filters to emit matching records verbatim without
    /// re-serializing columns or allocating per-record buffers.
    pub fn last_line(&self) -> &[u8] {
        &self.line_buf
    }

    /// Number of valid variant records yielded so far.
    pub const fn records_read(&self) -> u64 {
        self.records_read
    }

    /// Total physical lines read so far (header + data).
    pub const fn lines_read(&self) -> u64 {
        self.line_number
    }

    /// Consume the reader and return the underlying stream.
    pub fn into_inner(self) -> R {
        self.inner
    }

    fn check_leading_magic(&mut self) -> Result<(), Error> {
        while self.prefix_len < MAGIC_LEN {
            let buf = match fill(&mut self.inner) {
                Ok(b) => b,
                Err(e) => {
                    self.failed = true;
                    return Err(Error::io(e, Some(1), None));
                }
            };
            if buf.is_empty() {
                break;
            }
            let take = buf.len().min(MAGIC_LEN - self.prefix_len);
            self.prefix[self.prefix_len..self.prefix_len + take].copy_from_slice(&buf[..take]);
            self.inner.consume(take);
            self.prefix_len += take;
        }
        if self.prefix_len == 0 {
            self.failed = true;
            return Err(Error::new(ErrorKind::EmptyInput, None, None));
        }
        if looks_compressed(&self.prefix[..self.prefix_len]) {
            self.failed = true;
            return Err(Error::new(ErrorKind::CompressedInput, Some(1), None));
        }
        Ok(())
    }

    fn read_and_validate_header(&mut self) -> Result<VcfHeader, Error> {
        // 1. Find the first non-empty line, which must be `##fileformat=VCFv...`.
        let file_format = loop {
            self.line_buf.clear();
            let read_any = match self.read_bounded_line() {
                Ok(v) => v,
                Err(LineReadError::Io(e)) => {
                    self.failed = true;
                    return Err(Error::io(e, Some(self.line_number + 1), None));
                }
                Err(LineReadError::TooLong) => {
                    self.line_number += 1;
                    self.failed = true;
                    return Err(Error::new(
                        ErrorKind::LineTooLong {
                            limit: self.limits.max_line_bytes,
                        },
                        Some(self.line_number),
                        None,
                    ));
                }
            };
            if !read_any {
                self.failed = true;
                return Err(Error::new(ErrorKind::MissingFileFormat, None, None));
            }
            self.line_number += 1;
            if self.line_buf.is_empty() {
                continue;
            }
            let Some(fmt) = self.line_buf.strip_prefix(b"##fileformat=") else {
                self.failed = true;
                return Err(Error::new(
                    ErrorKind::MissingFileFormat,
                    Some(self.line_number),
                    None,
                ));
            };
            if !fmt.starts_with(b"VCFv") || fmt.len() <= b"VCFv".len() || !is_valid_ascii_token(fmt)
            {
                self.failed = true;
                return Err(Error::new(
                    ErrorKind::MissingFileFormat,
                    Some(self.line_number),
                    None,
                ));
            }
            let fmt_str = std::str::from_utf8(fmt)
                .expect("validated printable ASCII fileformat is valid UTF-8");
            break fmt_str.to_string();
        };

        let mut header_lines: Vec<Vec<u8>> = vec![self.line_buf.clone()];
        let mut meta_line_count: u64 = 1;

        // 2. Consume `##...` meta-information lines until `#CHROM\t...`.
        loop {
            self.line_buf.clear();
            let read_any = match self.read_bounded_line() {
                Ok(v) => v,
                Err(LineReadError::Io(e)) => {
                    self.failed = true;
                    return Err(Error::io(e, Some(self.line_number + 1), None));
                }
                Err(LineReadError::TooLong) => {
                    self.line_number += 1;
                    self.failed = true;
                    return Err(Error::new(
                        ErrorKind::LineTooLong {
                            limit: self.limits.max_line_bytes,
                        },
                        Some(self.line_number),
                        None,
                    ));
                }
            };
            if !read_any {
                self.failed = true;
                return Err(Error::new(ErrorKind::MissingHeader, None, None));
            }
            self.line_number += 1;
            if self.line_buf.is_empty() {
                self.failed = true;
                return Err(Error::new(
                    ErrorKind::EmptyLine,
                    Some(self.line_number),
                    None,
                ));
            }
            if self.line_buf.starts_with(b"##") {
                meta_line_count += 1;
                header_lines.push(self.line_buf.clone());
                continue;
            }
            if self.line_buf.starts_with(b"#") {
                let (column_count, samples) = parse_column_header(&self.line_buf).map_err(|k| {
                    self.failed = true;
                    Error::new(k, Some(self.line_number), None)
                })?;
                let sample_count = samples.len();
                header_lines.push(self.line_buf.clone());
                return Ok(VcfHeader {
                    file_format,
                    meta_line_count,
                    column_count,
                    sample_count,
                    samples,
                    header_lines,
                });
            }
            self.failed = true;
            return Err(Error::new(
                ErrorKind::MissingHeader,
                Some(self.line_number),
                None,
            ));
        }
    }

    fn read_bounded_line(&mut self) -> Result<bool, LineReadError> {
        let mut any = false;
        let cap = self.limits.max_line_bytes;

        // First drain any buffered magic-probe bytes.
        if self.prefix_pos < self.prefix_len {
            any = true;
            let slice = &self.prefix[self.prefix_pos..self.prefix_len];
            let newline = slice.iter().position(|&b| b == b'\n');
            let take = newline.unwrap_or(slice.len());
            if take > cap {
                return Err(LineReadError::TooLong);
            }
            self.line_buf.extend_from_slice(&slice[..take]);
            match newline {
                Some(i) => {
                    self.prefix_pos += i + 1;
                    strip_trailing_cr(&mut self.line_buf);
                    return Ok(true);
                }
                None => {
                    self.prefix_pos = self.prefix_len;
                }
            }
        }

        loop {
            let buf = fill(&mut self.inner).map_err(LineReadError::Io)?;
            if buf.is_empty() {
                if !any {
                    return Ok(false);
                }
                break;
            }
            any = true;
            let newline = buf.iter().position(|&b| b == b'\n');
            let take = newline.unwrap_or(buf.len());
            let new_len = self
                .line_buf
                .len()
                .checked_add(take)
                .ok_or(LineReadError::TooLong)?;
            if new_len > cap {
                return Err(LineReadError::TooLong);
            }
            self.line_buf.extend_from_slice(&buf[..take]);
            match newline {
                Some(i) => {
                    self.inner.consume(i + 1);
                    break;
                }
                None => self.inner.consume(take),
            }
        }
        strip_trailing_cr(&mut self.line_buf);
        Ok(true)
    }
}

enum LineReadError {
    Io(io::Error),
    TooLong,
}

fn strip_trailing_cr(buf: &mut Vec<u8>) {
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
}

fn fill<R: BufRead>(r: &mut R) -> io::Result<&[u8]> {
    let len = loop {
        match r.fill_buf() {
            Ok(buf) => break buf.len(),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    };
    if len == 0 {
        return Ok(&[]);
    }
    r.fill_buf()
}

/// Compressed container signatures rejected at byte offset 0 (matching `seqio`/`bedio`).
fn looks_compressed(prefix: &[u8]) -> bool {
    const SIGS: [&[u8]; 4] = [
        &[0x1f, 0x8b],                         // gzip
        b"BZh",                                // bzip2
        &[0x28, 0xb5, 0x2f, 0xfd],             // zstd
        &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], // xz
    ];
    SIGS.iter().any(|sig| prefix.starts_with(sig))
}

fn parse_column_header(line: &[u8]) -> Result<(usize, Vec<String>), ErrorKind> {
    let cols: Vec<&[u8]> = line.split(|&b| b == b'\t').collect();
    if cols.len() < FIXED_HEADER_COLS.len() {
        return Err(ErrorKind::InvalidHeader);
    }
    for (idx, expected) in FIXED_HEADER_COLS.iter().enumerate() {
        if cols[idx] != *expected {
            return Err(ErrorKind::InvalidHeader);
        }
    }
    if cols.len() == 8 {
        return Ok((8, Vec::new()));
    }
    if cols[8] != b"FORMAT" {
        return Err(ErrorKind::InvalidHeader);
    }
    let mut samples = Vec::with_capacity(cols.len() - 9);
    for &raw in &cols[9..] {
        if raw.is_empty() {
            return Err(ErrorKind::InvalidHeader);
        }
        let s = std::str::from_utf8(raw).map_err(|_| ErrorKind::InvalidHeader)?;
        if s.chars().any(char::is_control) {
            return Err(ErrorKind::InvalidHeader);
        }
        samples.push(s.to_string());
    }
    Ok((cols.len(), samples))
}

struct ParsedVcfLine<'a> {
    chrom: &'a [u8],
    pos: u64,
    ref_allele: &'a [u8],
    alt_raw: &'a [u8],
    qual: &'a [u8],
    filter: &'a [u8],
}

fn parse_vcf_line(line: &[u8], expected_cols: usize) -> Result<ParsedVcfLine<'_>, ErrorKind> {
    let mut chrom: &[u8] = &[];
    let mut pos_raw: &[u8] = &[];
    let mut ref_allele: &[u8] = &[];
    let mut alt_raw: &[u8] = &[];
    let mut qual: &[u8] = &[];
    let mut filter: &[u8] = &[];
    let mut found: usize = 0;

    for col in line.split(|&b| b == b'\t') {
        match found {
            0 => chrom = col,
            1 => pos_raw = col,
            3 => ref_allele = col,
            4 => alt_raw = col,
            5 => qual = col,
            6 => filter = col,
            _ => {}
        }
        found += 1;
    }

    if found < 8 {
        return Err(ErrorKind::TooFewFields { found });
    }
    if found != expected_cols {
        return Err(ErrorKind::ColumnCountMismatch {
            expected: expected_cols,
            found,
        });
    }
    if !is_valid_ascii_token(chrom) {
        return Err(ErrorKind::InvalidChrom);
    }
    let pos = parse_u64_positive(pos_raw).ok_or(ErrorKind::InvalidPos)?;
    if !is_valid_ascii_token(ref_allele) {
        return Err(ErrorKind::InvalidRef);
    }
    if !is_valid_alt_raw(alt_raw) {
        return Err(ErrorKind::InvalidAlt);
    }
    if !is_valid_ascii_token(qual) {
        return Err(ErrorKind::InvalidQual);
    }
    if !is_valid_ascii_token(filter) {
        return Err(ErrorKind::InvalidFilter);
    }

    Ok(ParsedVcfLine {
        chrom,
        pos,
        ref_allele,
        alt_raw,
        qual,
        filter,
    })
}

fn parse_u64_positive(bytes: &[u8]) -> Option<u64> {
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
    if val == 0 {
        return None;
    }
    Some(val)
}

/// Parse one stripped VCF data line (without trailing `\r`/`\n`) into `record`
/// with exact line/record error attribution matching [`VcfReader::read_record`].
pub fn parse_record_line(
    line: &[u8],
    expected_cols: usize,
    line_no: u64,
    rec_idx: u64,
    record: &mut VcfRecord,
) -> Result<(), Error> {
    if line.is_empty() {
        return Err(Error::new(
            ErrorKind::EmptyLine,
            Some(line_no),
            Some(rec_idx),
        ));
    }
    if line.starts_with(b"#") {
        return Err(Error::new(
            ErrorKind::InvalidHeader,
            Some(line_no),
            Some(rec_idx),
        ));
    }
    let parsed = parse_vcf_line(line, expected_cols)
        .map_err(|kind| Error::new(kind, Some(line_no), Some(rec_idx)))?;
    let chrom =
        std::str::from_utf8(parsed.chrom).expect("validated printable ASCII chrom is valid UTF-8");
    let ref_allele = std::str::from_utf8(parsed.ref_allele)
        .expect("validated printable ASCII ref is valid UTF-8");
    let alt_raw =
        std::str::from_utf8(parsed.alt_raw).expect("validated printable ASCII alt is valid UTF-8");
    let qual =
        std::str::from_utf8(parsed.qual).expect("validated printable ASCII qual is valid UTF-8");
    let filter = std::str::from_utf8(parsed.filter)
        .expect("validated printable ASCII filter is valid UTF-8");

    record.chrom.clear();
    record.chrom.push_str(chrom);
    record.pos = parsed.pos;
    record.ref_allele.clear();
    record.ref_allele.push_str(ref_allele);
    record.alt_raw.clear();
    record.alt_raw.push_str(alt_raw);
    record.qual.clear();
    record.qual.push_str(qual);
    record.filter.clear();
    record.filter.push_str(filter);
    Ok(())
}
