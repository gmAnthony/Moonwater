use std::io::{self, BufRead};

use crate::error::{Error, ErrorKind};
use crate::header::VcfHeader;
use crate::record::{is_valid_alt_raw, is_valid_ascii_token, VcfRecord};
use crate::Limits;

pub(crate) const MAGIC_LEN: usize = 6;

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
                let remaining_recs =
                    (self.limits.max_records as u64).saturating_sub(self.records_read);
                match scan_chunk_newlines(buf, out.len(), target, max_line, remaining_recs) {
                    Ok((pos, local_count, hit_too_long)) => {
                        if local_count > 0 {
                            out.extend_from_slice(&buf[..pos]);
                            self.inner.consume(pos);
                            self.line_number += local_count;
                            self.records_read += local_count;
                            count += local_count;
                            if hit_too_long {
                                return Ok(Some((first_line_no, first_rec_idx, count)));
                            }
                            continue;
                        }
                    }
                    Err(limit) => {
                        self.line_number += 1;
                        self.failed = true;
                        return Err(Error::new(
                            ErrorKind::LineTooLong { limit },
                            Some(self.line_number),
                            Some(self.records_read),
                        ));
                    }
                }
            }

            // Fallback for a single line spanning buffer refills or EOF without trailing `\n`.
            self.line_buf.clear();
            let read_any = match self.read_bounded_line_inner(false) {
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

        let mut header_lines: Vec<Vec<u8>> = Vec::new();
        let mut header_bytes: usize = 0;
        let first_cost = self.line_buf.len().saturating_add(1);
        if self.limits.max_header_lines == 0 {
            self.failed = true;
            return Err(Error::new(
                ErrorKind::HeaderTooLarge {
                    limit: self.limits.max_header_lines,
                },
                Some(self.line_number),
                None,
            ));
        }
        if first_cost > self.limits.max_header_bytes {
            self.failed = true;
            return Err(Error::new(
                ErrorKind::HeaderTooLarge {
                    limit: self.limits.max_header_bytes,
                },
                Some(self.line_number),
                None,
            ));
        }
        header_bytes += first_cost;
        header_lines.push(self.line_buf.clone());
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
                if header_lines.len() >= self.limits.max_header_lines {
                    self.failed = true;
                    return Err(Error::new(
                        ErrorKind::HeaderTooLarge {
                            limit: self.limits.max_header_lines,
                        },
                        Some(self.line_number),
                        None,
                    ));
                }
                let line_cost = self.line_buf.len().saturating_add(1);
                let Some(next_bytes) = header_bytes.checked_add(line_cost) else {
                    self.failed = true;
                    return Err(Error::new(
                        ErrorKind::HeaderTooLarge {
                            limit: self.limits.max_header_bytes,
                        },
                        Some(self.line_number),
                        None,
                    ));
                };
                if next_bytes > self.limits.max_header_bytes {
                    self.failed = true;
                    return Err(Error::new(
                        ErrorKind::HeaderTooLarge {
                            limit: self.limits.max_header_bytes,
                        },
                        Some(self.line_number),
                        None,
                    ));
                }
                header_bytes = next_bytes;
                meta_line_count += 1;
                header_lines.push(self.line_buf.clone());
                continue;
            }
            if self.line_buf.starts_with(b"#") {
                if header_lines.len() >= self.limits.max_header_lines {
                    self.failed = true;
                    return Err(Error::new(
                        ErrorKind::HeaderTooLarge {
                            limit: self.limits.max_header_lines,
                        },
                        Some(self.line_number),
                        None,
                    ));
                }
                let line_cost = self.line_buf.len().saturating_add(1);
                if header_bytes
                    .checked_add(line_cost)
                    .is_none_or(|b| b > self.limits.max_header_bytes)
                {
                    self.failed = true;
                    return Err(Error::new(
                        ErrorKind::HeaderTooLarge {
                            limit: self.limits.max_header_bytes,
                        },
                        Some(self.line_number),
                        None,
                    ));
                }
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
        self.read_bounded_line_inner(true)
    }

    fn read_bounded_line_inner(&mut self, strip_cr: bool) -> Result<bool, LineReadError> {
        let mut any = false;
        let cap = self.limits.max_line_bytes;

        // First drain any buffered magic-probe bytes.
        if self.prefix_pos < self.prefix_len {
            any = true;
            let slice = &self.prefix[self.prefix_pos..self.prefix_len];
            let newline = slice.iter().position(|&b| b == b'\n');
            let take = newline.unwrap_or(slice.len());
            if let Some(i) = newline {
                let trailing_cr = i > 0 && slice[i - 1] == b'\r';
                let eff_len = i - usize::from(trailing_cr);
                if eff_len > cap {
                    return Err(LineReadError::TooLong);
                }
                self.line_buf.extend_from_slice(&slice[..i]);
                self.prefix_pos += i + 1;
                if strip_cr {
                    strip_trailing_cr(&mut self.line_buf);
                }
                return Ok(true);
            } else {
                let allowed = take <= cap
                    || (cap < usize::MAX
                        && take == cap + 1
                        && take > 0
                        && slice[take - 1] == b'\r');
                if !allowed {
                    return Err(LineReadError::TooLong);
                }
                self.line_buf.extend_from_slice(&slice[..take]);
                self.prefix_pos = self.prefix_len;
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
            let newline = find_newline(buf);
            let take = newline.unwrap_or(buf.len());
            if let Some(i) = newline {
                let trailing_cr = (i > 0 && buf[i - 1] == b'\r')
                    || (i == 0 && self.line_buf.last() == Some(&b'\r'));
                let eff_len = self
                    .line_buf
                    .len()
                    .checked_add(i)
                    .ok_or(LineReadError::TooLong)?
                    - usize::from(trailing_cr);
                if eff_len > cap {
                    return Err(LineReadError::TooLong);
                }
                self.line_buf.extend_from_slice(&buf[..i]);
                self.inner.consume(i + 1);
                break;
            } else {
                let new_len = self
                    .line_buf
                    .len()
                    .checked_add(take)
                    .ok_or(LineReadError::TooLong)?;
                let allowed = new_len <= cap
                    || (cap < usize::MAX
                        && new_len == cap + 1
                        && take > 0
                        && buf[take - 1] == b'\r');
                if !allowed {
                    return Err(LineReadError::TooLong);
                }
                self.line_buf.extend_from_slice(&buf[..take]);
                self.inner.consume(take);
            }
        }
        if strip_cr {
            strip_trailing_cr(&mut self.line_buf);
        }
        Ok(true)
    }
}

enum LineReadError {
    Io(io::Error),
    TooLong,
}

pub(crate) fn strip_trailing_cr(buf: &mut Vec<u8>) {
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
pub(crate) fn looks_compressed(prefix: &[u8]) -> bool {
    const SIGS: [&[u8]; 4] = [
        &[0x1f, 0x8b],                         // gzip
        b"BZh",                                // bzip2
        &[0x28, 0xb5, 0x2f, 0xfd],             // zstd
        &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], // xz
    ];
    SIGS.iter().any(|sig| prefix.starts_with(sig))
}

pub(crate) fn parse_column_header(line: &[u8]) -> Result<(usize, Vec<String>), ErrorKind> {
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
    let mut seen = std::collections::HashSet::with_capacity(cols.len() - 9);
    for &raw in &cols[9..] {
        if raw.is_empty() {
            return Err(ErrorKind::InvalidHeader);
        }
        let s = std::str::from_utf8(raw).map_err(|_| ErrorKind::InvalidHeader)?;
        if s.chars().any(char::is_control) {
            return Err(ErrorKind::InvalidHeader);
        }
        if !seen.insert(s) {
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

// ---------------------------------------------------------------------------
// Safe compile-time hybrid delimiter & newline scanning (Issue #142).
//
// - On targets with guaranteed 128-bit SIMD (`x86_64` SSE2, or `wasm32` built
//   with `+simd128`), 64-byte auto-vectorizable bitmasks (`block64_mask_autovec`)
//   lower cleanly to `pcmpeqb`+`pmovmskb` / `i8x16.eq`+`i8x16.bitmask` under
//   `#![forbid(unsafe_code)]`.
// - On scalar targets (including baseline `wasm32` `opt-level = "z"` without
//   `simd128`), carry-free 8-byte `u64` SWAR (`eq_byte_mask`) avoids scalarizing
//   the 16-byte loop while still delivering 1.3x-4.0x speedups over per-byte scans.
// ---------------------------------------------------------------------------

const LO7: u64 = 0x7F7F_7F7F_7F7F_7F7F;
const HI: u64 = 0x8080_8080_8080_8080;
const TAB_SPLAT: u64 = 0x0909_0909_0909_0909;
const NL_SPLAT: u64 = 0x0A0A_0A0A_0A0A_0A0A;

/// Carry-free 8-lane byte-equality mask.
///
/// Bit `8*i + 7` is `1` iff byte `i` of `w` equals the splatted target byte;
/// all other bits are `0`. Because `(x_i & 0x7F) + 0x7F <= 254 < 256`, no carry
/// can ever propagate across byte lanes (avoiding the Mycroft borrow false
/// positive when `target` is followed by `target ^ 1`).
#[inline(always)]
const fn eq_byte_mask(w: u64, splat: u64) -> u64 {
    let x = w ^ splat;
    !((x & LO7).wrapping_add(LO7) | x) & HI
}

#[inline]
fn find_byte_swar(haystack: &[u8], splat: u64, needle: u8) -> Option<usize> {
    let (chunks, rem) = haystack.as_chunks::<8>();
    let mut offset = 0usize;
    for chunk in chunks {
        let m = eq_byte_mask(u64::from_le_bytes(*chunk), splat);
        if m != 0 {
            return Some(offset + (m.trailing_zeros() >> 3) as usize);
        }
        offset += 8;
    }
    for (i, &b) in rem.iter().enumerate() {
        if b == needle {
            return Some(offset + i);
        }
    }
    None
}

#[inline]
fn scan_tabs_swar(slice: &[u8], base_offset: usize, tabs: &mut [usize; 7], tab_count: &mut usize) {
    let (chunks, rem) = slice.as_chunks::<8>();
    let mut iter = chunks.iter();
    let mut offset = base_offset;

    while *tab_count < 7 {
        let Some(chunk) = iter.next() else {
            break;
        };
        let mut m = eq_byte_mask(u64::from_le_bytes(*chunk), TAB_SPLAT);
        while m != 0 {
            let lane = (m.trailing_zeros() >> 3) as usize;
            if *tab_count < 7 {
                tabs[*tab_count] = offset + lane;
            }
            *tab_count += 1;
            m &= m - 1;
        }
        offset += 8;
    }

    if *tab_count >= 7 {
        for chunk in iter {
            *tab_count += eq_byte_mask(u64::from_le_bytes(*chunk), TAB_SPLAT).count_ones() as usize;
        }
    }

    let rem_base = base_offset + slice.len() - rem.len();
    for (i, &b) in rem.iter().enumerate() {
        if b == b'\t' {
            if *tab_count < 7 {
                tabs[*tab_count] = rem_base + i;
            }
            *tab_count += 1;
        }
    }
}

#[cfg(any(test, target_arch = "x86_64", target_feature = "simd128"))]
#[inline(always)]
fn mask16_autovec(chunk: &[u8; 16], needle: u8) -> u16 {
    let mut m = 0u16;
    let mut i = 0;
    while i < 16 {
        m |= u16::from(chunk[i] == needle) << i;
        i += 1;
    }
    m
}

#[cfg(any(test, target_arch = "x86_64", target_feature = "simd128"))]
#[inline(always)]
fn block64_mask_autovec(blk: &[u8; 64], needle: u8) -> u64 {
    let (lanes, _) = blk.as_chunks::<16>();
    let m0 = u64::from(mask16_autovec(&lanes[0], needle));
    let m1 = u64::from(mask16_autovec(&lanes[1], needle));
    let m2 = u64::from(mask16_autovec(&lanes[2], needle));
    let m3 = u64::from(mask16_autovec(&lanes[3], needle));
    m0 | (m1 << 16) | (m2 << 32) | (m3 << 48)
}

#[cfg(any(test, target_arch = "x86_64", target_feature = "simd128"))]
#[inline]
fn find_newline_autovec64(buf: &[u8]) -> Option<usize> {
    let (blocks, rem) = buf.as_chunks::<64>();
    let mut offset = 0usize;
    for blk in blocks {
        let mask = block64_mask_autovec(blk, b'\n');
        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }
        offset += 64;
    }
    find_byte_swar(rem, NL_SPLAT, b'\n').map(|i| offset + i)
}

/// Index of the first `\n` byte in `buf`, if any.
#[inline]
pub fn find_newline(buf: &[u8]) -> Option<usize> {
    #[cfg(any(target_arch = "x86_64", target_feature = "simd128"))]
    {
        find_newline_autovec64(buf)
    }
    #[cfg(not(any(target_arch = "x86_64", target_feature = "simd128")))]
    {
        find_byte_swar(buf, NL_SPLAT, b'\n')
    }
}

#[cfg(any(test, target_arch = "x86_64", target_feature = "simd128"))]
fn scan_chunk_newlines_autovec64(
    buf: &[u8],
    out_len: usize,
    target: usize,
    max_line: usize,
    remaining_recs: u64,
) -> Result<(usize, u64, bool), usize> {
    if buf.is_empty() || out_len >= target || remaining_recs == 0 {
        return Ok((0, 0, false));
    }

    let mut pos = 0usize;
    let mut count = 0u64;
    let mut offset = 0usize;
    let (blocks, rem) = buf.as_chunks::<64>();

    for blk in blocks {
        let mut mask = block64_mask_autovec(blk, b'\n');
        while mask != 0 {
            let nl_idx = offset + mask.trailing_zeros() as usize;
            let rel_nl = nl_idx - pos;
            let trailing_cr = rel_nl > 0 && buf[nl_idx - 1] == b'\r';
            let eff_len = rel_nl - usize::from(trailing_cr);
            if eff_len > max_line {
                if count > 0 {
                    return Ok((pos, count, true));
                }
                return Err(max_line);
            }
            count += 1;
            pos = nl_idx + 1;
            if out_len + pos >= target || count >= remaining_recs {
                return Ok((pos, count, false));
            }
            mask &= mask - 1;
        }
        offset += 64;
    }

    for (i, &b) in rem.iter().enumerate() {
        if b == b'\n' {
            let nl_idx = offset + i;
            let rel_nl = nl_idx - pos;
            let trailing_cr = rel_nl > 0 && buf[nl_idx - 1] == b'\r';
            let eff_len = rel_nl - usize::from(trailing_cr);
            if eff_len > max_line {
                if count > 0 {
                    return Ok((pos, count, true));
                }
                return Err(max_line);
            }
            count += 1;
            pos = nl_idx + 1;
            if out_len + pos >= target || count >= remaining_recs {
                return Ok((pos, count, false));
            }
        }
    }

    Ok((pos, count, false))
}

#[cfg(any(test, not(any(target_arch = "x86_64", target_feature = "simd128"))))]
fn scan_chunk_newlines_swar(
    buf: &[u8],
    out_len: usize,
    target: usize,
    max_line: usize,
    remaining_recs: u64,
) -> Result<(usize, u64, bool), usize> {
    let mut pos = 0usize;
    let mut count = 0u64;
    while pos < buf.len() && out_len + pos < target && count < remaining_recs {
        let Some(rel_nl) = find_byte_swar(&buf[pos..], NL_SPLAT, b'\n') else {
            break;
        };
        let trailing_cr = rel_nl > 0 && buf[pos + rel_nl - 1] == b'\r';
        let eff_len = rel_nl - usize::from(trailing_cr);
        if eff_len > max_line {
            if count > 0 {
                return Ok((pos, count, true));
            }
            return Err(max_line);
        }
        count += 1;
        pos += rel_nl + 1;
    }
    Ok((pos, count, false))
}

/// Fast-path newline scan for `VcfReader::read_raw_chunk`.
///
/// Returns `Ok((bytes_consumed, lines_counted, hit_too_long))` or `Err(max_line)`
/// if the very first complete line in `buf` exceeds `max_line`.
#[inline]
fn scan_chunk_newlines(
    buf: &[u8],
    out_len: usize,
    target: usize,
    max_line: usize,
    remaining_recs: u64,
) -> Result<(usize, u64, bool), usize> {
    #[cfg(any(target_arch = "x86_64", target_feature = "simd128"))]
    {
        scan_chunk_newlines_autovec64(buf, out_len, target, max_line, remaining_recs)
    }
    #[cfg(not(any(target_arch = "x86_64", target_feature = "simd128")))]
    {
        scan_chunk_newlines_swar(buf, out_len, target, max_line, remaining_recs)
    }
}

#[cfg(any(test, target_arch = "x86_64", target_feature = "simd128"))]
fn scan_tabs_autovec64(line: &[u8], tabs: &mut [usize; 7]) -> usize {
    let mut tab_count = 0usize;
    let mut offset = 0usize;
    let (blocks, rem) = line.as_chunks::<64>();
    let mut iter = blocks.iter();

    while tab_count < 7 {
        let Some(blk) = iter.next() else {
            break;
        };
        let mut mask = block64_mask_autovec(blk, b'\t');
        while mask != 0 {
            if tab_count < 7 {
                tabs[tab_count] = offset + mask.trailing_zeros() as usize;
                tab_count += 1;
                mask &= mask - 1;
            } else {
                tab_count += mask.count_ones() as usize;
                break;
            }
        }
        offset += 64;
    }

    if tab_count >= 7 {
        for blk in iter {
            tab_count += block64_mask_autovec(blk, b'\t').count_ones() as usize;
        }
    }

    if !rem.is_empty() {
        let tail_base = line.len() - rem.len();
        scan_tabs_swar(rem, tail_base, tabs, &mut tab_count);
    }

    tab_count
}

fn parse_vcf_line(line: &[u8], expected_cols: usize) -> Result<ParsedVcfLine<'_>, ErrorKind> {
    let mut tabs = [0usize; 7];
    #[cfg(any(target_arch = "x86_64", target_feature = "simd128"))]
    let tab_count = scan_tabs_autovec64(line, &mut tabs);
    #[cfg(not(any(target_arch = "x86_64", target_feature = "simd128")))]
    let tab_count = {
        let mut count = 0usize;
        scan_tabs_swar(line, 0, &mut tabs, &mut count);
        count
    };

    let found = tab_count + 1;
    if found < 8 {
        return Err(ErrorKind::TooFewFields { found });
    }
    if found != expected_cols {
        return Err(ErrorKind::ColumnCountMismatch {
            expected: expected_cols,
            found,
        });
    }

    let chrom = &line[..tabs[0]];
    let pos_raw = &line[tabs[0] + 1..tabs[1]];
    let id = &line[tabs[1] + 1..tabs[2]];
    let ref_allele = &line[tabs[2] + 1..tabs[3]];
    let alt_raw = &line[tabs[3] + 1..tabs[4]];
    let qual = &line[tabs[4] + 1..tabs[5]];
    let filter = &line[tabs[5] + 1..tabs[6]];
    let tail = &line[tabs[6] + 1..];

    if !is_valid_ascii_token(chrom) {
        return Err(ErrorKind::InvalidChrom);
    }
    let pos = parse_u64_positive(pos_raw).ok_or(ErrorKind::InvalidPos)?;
    if !is_valid_ascii_token(id) {
        return Err(ErrorKind::InvalidId);
    }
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
    for (offset, col) in tail.split(|&b| b == b'\t').enumerate() {
        if col.is_empty() {
            return Err(ErrorKind::InvalidField);
        }
        if offset == 1 {
            if !is_valid_ascii_token(col) {
                return Err(ErrorKind::InvalidField);
            }
        } else if col.iter().any(|&b| b < 0x20 || b == 0x7F) {
            return Err(ErrorKind::InvalidField);
        }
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

#[cfg(test)]
mod swar_tests {
    use super::*;

    #[test]
    fn eq_byte_mask_is_carry_free_across_all_bytes_and_borrow_traps() {
        // Exhaustively verify all 256 byte values against both '\t' and '\n' in every lane.
        for (needle, splat) in [(b'\t', TAB_SPLAT), (b'\n', NL_SPLAT)] {
            for b in 0u8..=255u8 {
                let bytes = [b; 8];
                let mask = eq_byte_mask(u64::from_le_bytes(bytes), splat);
                let expected = if b == needle { HI } else { 0 };
                assert_eq!(mask, expected, "all-lane check failed for byte {b:#04x}");
            }
            // Specifically verify the Mycroft borrow-trap pair (needle followed by needle ^ 1)
            // at every adjacent lane position.
            for lane in 0..7 {
                let mut bytes = [b'A'; 8];
                bytes[lane] = needle;
                bytes[lane + 1] = needle ^ 1;
                let mask = eq_byte_mask(u64::from_le_bytes(bytes), splat);
                let expected = 0x80u64 << (lane * 8);
                assert_eq!(
                    mask, expected,
                    "borrow-trap false positive at lane {lane} for needle {needle:#04x}"
                );
            }
        }
    }

    #[test]
    fn tab_scanners_match_reference_split_across_boundaries_and_wide_lines() {
        let mut cases: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"\t\t\t\t\t\t\t".to_vec(),
            b"chr1\t10\t.\tA\tG\t50\tPASS\t.".to_vec(),
            // Embed Mycroft borrow-trap bytes (0x08 after \t) in INFO/sample columns.
            b"chr1\t10\t.\tA\tG\t50\tPASS\t\x08\tGT\t0/1\t\x08\t1/1".to_vec(),
        ];

        // Sweep padding lengths so every tab straddles 8-, 16-, and 64-byte boundaries.
        for pad in 0..=80 {
            let mut line = Vec::new();
            line.extend_from_slice(b"chr1");
            line.extend(std::iter::repeat_n(b'X', pad));
            line.extend_from_slice(b"\t12345\t.\tA\tG\t99\tPASS\tDP=42\tGT");
            for s in 0..16 {
                line.push(b'\t');
                line.extend_from_slice(if s % 2 == 0 { b"0/1:30" } else { b"0/0:25" });
            }
            cases.push(line);
        }

        for line in &cases {
            let ref_tabs: Vec<usize> = line
                .iter()
                .enumerate()
                .filter_map(|(i, &b)| (b == b'\t').then_some(i))
                .collect();

            let mut swar_tabs = [0usize; 7];
            let mut swar_count = 0usize;
            scan_tabs_swar(line, 0, &mut swar_tabs, &mut swar_count);

            let mut av_tabs = [0usize; 7];
            let av_count = scan_tabs_autovec64(line, &mut av_tabs);

            assert_eq!(swar_count, ref_tabs.len());
            assert_eq!(av_count, ref_tabs.len());
            let k = ref_tabs.len().min(7);
            assert_eq!(&swar_tabs[..k], &ref_tabs[..k]);
            assert_eq!(&av_tabs[..k], &ref_tabs[..k]);
        }
    }

    #[test]
    fn newline_scanners_match_reference_position_and_limits() {
        // Construct a multi-line buffer spanning >3x 64-byte blocks with a long line in the middle.
        let mut buf = Vec::new();
        for len in [0usize, 1, 7, 8, 15, 16, 63, 64, 65, 127, 128, 129, 20] {
            buf.extend(std::iter::repeat_n(b'A', len));
            buf.push(b'\n');
        }
        buf.extend_from_slice(b"unterminated_tail");

        // Compare find_newline_autovec64 and find_byte_swar on every suffix.
        for start in 0..=buf.len() {
            let slice = &buf[start..];
            let expected = slice.iter().position(|&b| b == b'\n');
            assert_eq!(find_newline_autovec64(slice), expected);
            assert_eq!(find_byte_swar(slice, NL_SPLAT, b'\n'), expected);
        }

        // Compare scan_chunk_newlines_autovec64 and scan_chunk_newlines_swar against exact reference.
        let reference_scan =
            |b: &[u8], out_len: usize, target: usize, max_line: usize, rem: u64| {
                let mut pos = 0usize;
                let mut count = 0u64;
                while pos < b.len() && out_len + pos < target && count < rem {
                    let Some(rel_nl) = b[pos..].iter().position(|&c| c == b'\n') else {
                        break;
                    };
                    if rel_nl > max_line {
                        if count > 0 {
                            return Ok((pos, count, true));
                        }
                        return Err(max_line);
                    }
                    count += 1;
                    pos += rel_nl + 1;
                }
                Ok((pos, count, false))
            };

        for target in [1usize, 16, 64, 128, 512, 4096] {
            for max_line in [0usize, 7, 8, 63, 64, 127, 128, 256] {
                for rem in [0u64, 1, 3, 10, 100] {
                    let expected = reference_scan(&buf, 0, target, max_line, rem);
                    assert_eq!(
                        scan_chunk_newlines_autovec64(&buf, 0, target, max_line, rem),
                        expected,
                        "autovec64 mismatch target={target} max_line={max_line} rem={rem}"
                    );
                    assert_eq!(
                        scan_chunk_newlines_swar(&buf, 0, target, max_line, rem),
                        expected,
                        "swar mismatch target={target} max_line={max_line} rem={rem}"
                    );
                }
            }
        }
    }

    #[test]
    fn read_raw_chunk_slow_fallback_preserves_double_cr() {
        let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t30\tPASS\t.\r\r\n";
        let mut reader = VcfReader::with_limits(
            std::io::BufReader::with_capacity(4, &vcf[..]),
            Limits::default(),
        )
        .unwrap();
        let mut chunk = Vec::new();
        let meta = reader
            .read_raw_chunk(1024, &mut chunk)
            .unwrap()
            .expect("chunk emitted");
        assert_eq!(meta.2, 1);
        assert!(
            chunk.ends_with(b"\r\r\n"),
            "expected slow boundary fallback to preserve double CR, got {:?}",
            String::from_utf8_lossy(&chunk)
        );

        let mut fast_reader = VcfReader::with_limits(
            std::io::BufReader::with_capacity(4096, &vcf[..]),
            Limits::default(),
        )
        .unwrap();
        let mut fast_chunk = Vec::new();
        fast_reader
            .read_raw_chunk(1024, &mut fast_chunk)
            .unwrap()
            .expect("fast chunk emitted");
        assert_eq!(chunk, fast_chunk);

        let mut line = chunk.strip_suffix(b"\n").unwrap();
        if line.last() == Some(&b'\r') {
            line = &line[..line.len() - 1];
        }
        let mut rec = VcfRecord::default();
        let mut direct_rec = VcfRecord::default();
        let chunk_res = parse_record_line(line, 8, meta.0, meta.1, &mut rec);
        let mut direct_reader = VcfReader::new(&vcf[..]).unwrap();
        let direct_res = direct_reader.read_record(&mut direct_rec);
        assert_eq!(chunk_res.is_ok(), direct_res.is_ok());
        assert_eq!(line, direct_reader.last_line());
    }
}
