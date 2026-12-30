use std::io::{self, BufRead};

use crate::error::{Error, ErrorKind};
use crate::record::{is_valid_chrom, BedRecord};
use crate::Limits;

pub(crate) const MAGIC_LEN: usize = 6;

/// Streaming plain-text BED3+ reader over any [`std::io::BufRead`].
///
/// Enforces strict 0-based half-open `[start, end)` validation, rejects
/// compressed container signatures at byte offset 0, skips blank lines and
/// UCSC header/comment lines (`#`, `track `, `track\t`, `browser `, `browser\t`)
/// deterministically, and bounds memory via [`Limits`].
pub struct BedReader<R> {
    inner: R,
    limits: Limits,
    line_buf: Vec<u8>,
    prefix: [u8; MAGIC_LEN],
    prefix_pos: usize,
    prefix_len: usize,
    checked_magic: bool,
    failed: bool,
    line_number: u64,
    records_read: u64,
    blank_lines_skipped: u64,
    header_or_comment_lines_skipped: u64,
}

impl<R: BufRead> BedReader<R> {
    /// Create a reader with [`Limits::default()`].
    pub fn new(inner: R) -> Self {
        Self::with_limits(inner, Limits::default())
    }

    /// Create a reader with explicit execution limits.
    pub fn with_limits(inner: R, limits: Limits) -> Self {
        Self {
            inner,
            limits,
            line_buf: Vec::new(),
            prefix: [0u8; MAGIC_LEN],
            prefix_pos: 0,
            prefix_len: 0,
            checked_magic: false,
            failed: false,
            line_number: 0,
            records_read: 0,
            blank_lines_skipped: 0,
            header_or_comment_lines_skipped: 0,
        }
    }

    /// Read the next valid BED3+ interval into `record`.
    ///
    /// Returns `Ok(true)` when a record was populated, `Ok(false)` on clean EOF,
    /// or a structured [`Error`] on invalid input, compressed data, I/O failure,
    /// or execution limit violation.
    pub fn read_record(&mut self, record: &mut BedRecord) -> Result<bool, Error> {
        if self.failed {
            return Err(Error::new(ErrorKind::AfterError, None, None));
        }

        if !self.checked_magic {
            self.check_leading_magic()?;
        }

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
                return Ok(false);
            }
            self.line_number += 1;

            if self.line_buf.is_empty() {
                self.blank_lines_skipped += 1;
                continue;
            }
            if is_comment_or_ucsc_header(&self.line_buf) {
                self.header_or_comment_lines_skipped += 1;
                continue;
            }

            let line_no = Some(self.line_number);
            let rec_idx = Some(self.records_read);
            let parsed = parse_bed3_line(&self.line_buf).map_err(|kind| {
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

            let chrom_str = std::str::from_utf8(parsed.chrom)
                .expect("validated printable ASCII chrom is valid UTF-8");
            record.chrom.clear();
            record.chrom.push_str(chrom_str);
            record.start = parsed.start;
            record.end = parsed.end;
            self.records_read += 1;
            return Ok(true);
        }
    }

    /// Number of valid BED intervals yielded so far.
    pub const fn records_read(&self) -> u64 {
        self.records_read
    }

    /// Number of blank lines (`\n` / `\r\n`) skipped so far.
    pub const fn blank_lines_skipped(&self) -> u64 {
        self.blank_lines_skipped
    }

    /// Number of comment (`#`) or UCSC header (`track`/`browser`) lines skipped so far.
    pub const fn header_or_comment_lines_skipped(&self) -> u64 {
        self.header_or_comment_lines_skipped
    }

    /// Total physical lines read so far.
    pub const fn lines_read(&self) -> u64 {
        self.line_number
    }

    /// Raw bytes of the most recently read record line (excluding `\n` / `\r\n`).
    ///
    /// Empty before the first successful [`BedReader::read_record`] call or after EOF.
    pub fn current_line(&self) -> &[u8] {
        &self.line_buf
    }

    /// Verbatim BED4+ suffix bytes (everything after the 3rd tab separator) of
    /// the most recently read record, or `None` when the line has exactly 3 fields.
    pub fn current_extra_fields(&self) -> Option<&[u8]> {
        let mut tabs = 0usize;
        for (idx, &b) in self.line_buf.iter().enumerate() {
            if b == b'\t' {
                tabs += 1;
                if tabs == 3 {
                    return Some(&self.line_buf[idx + 1..]);
                }
            }
        }
        None
    }

    /// Consume the reader and return the underlying stream.
    pub fn into_inner(self) -> R {
        self.inner
    }

    fn check_leading_magic(&mut self) -> Result<(), Error> {
        self.checked_magic = true;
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
        if looks_compressed(&self.prefix[..self.prefix_len]) {
            self.failed = true;
            return Err(Error::new(ErrorKind::CompressedInput, Some(1), None));
        }
        Ok(())
    }

    fn read_bounded_line(&mut self) -> Result<bool, LineReadError> {
        let mut any = false;
        let cap = self.limits.max_line_bytes;

        // First drain any buffered magic-probe bytes.
        if self.prefix_pos < self.prefix_len {
            any = true;
            let slice = &self.prefix[self.prefix_pos..self.prefix_len];
            let newline = slice.iter().position(|&b| b == b'\n');
            if let Some(i) = newline {
                let trailing_cr = i > 0 && slice[i - 1] == b'\r';
                let eff_len = i - usize::from(trailing_cr);
                if eff_len > cap {
                    return Err(LineReadError::TooLong);
                }
                self.line_buf.extend_from_slice(&slice[..i]);
                self.prefix_pos += i + 1;
                strip_trailing_cr(&mut self.line_buf);
                return Ok(true);
            } else {
                let take = slice.len();
                let allowed = take <= cap
                    || (cap < usize::MAX
                        && take == cap + 1
                        && take > 0
                        && slice[take - 1] == b'\r');
                if !allowed {
                    return Err(LineReadError::TooLong);
                }
                self.line_buf.extend_from_slice(slice);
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
                let take = buf.len();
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
                self.line_buf.extend_from_slice(buf);
                self.inner.consume(take);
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

const LO7: u64 = 0x7F7F_7F7F_7F7F_7F7F;
const HI: u64 = 0x8080_8080_8080_8080;
const NL_SPLAT: u64 = 0x0A0A_0A0A_0A0A_0A0A;

#[inline(always)]
const fn eq_byte_mask(w: u64, splat: u64) -> u64 {
    let x = w ^ splat;
    !((x & LO7).wrapping_add(LO7) | x) & HI
}

#[inline]
fn find_newline_swar(buf: &[u8]) -> Option<usize> {
    let (chunks, rem) = buf.as_chunks::<8>();
    let mut offset = 0usize;
    for chunk in chunks {
        let m = eq_byte_mask(u64::from_le_bytes(*chunk), NL_SPLAT);
        if m != 0 {
            return Some(offset + (m.trailing_zeros() >> 3) as usize);
        }
        offset += 8;
    }
    for (i, &b) in rem.iter().enumerate() {
        if b == b'\n' {
            return Some(offset + i);
        }
    }
    None
}

#[cfg(any(test, target_arch = "x86_64", target_feature = "simd128"))]
#[inline(always)]
fn mask16_eq(chunk: &[u8; 16], needle: u8) -> u16 {
    let mut m = 0u16;
    let mut i = 0;
    while i < 16 {
        m |= u16::from(chunk[i] == needle) << i;
        i += 1;
    }
    m
}

#[cfg(any(test, target_arch = "x86_64", target_feature = "simd128"))]
#[inline]
fn find_newline_autovec(buf: &[u8]) -> Option<usize> {
    let Some((first, rest)) = buf.split_first_chunk::<16>() else {
        return find_newline_swar(buf);
    };
    let m = mask16_eq(first, b'\n');
    if m != 0 {
        return Some(m.trailing_zeros() as usize);
    }

    let (blocks, rem) = rest.as_chunks::<64>();
    let mut offset = 16usize;
    for blk in blocks {
        let (lanes, _) = blk.as_chunks::<16>();
        let m0 = u64::from(mask16_eq(&lanes[0], b'\n'));
        let m1 = u64::from(mask16_eq(&lanes[1], b'\n'));
        let m2 = u64::from(mask16_eq(&lanes[2], b'\n'));
        let m3 = u64::from(mask16_eq(&lanes[3], b'\n'));
        let mask = m0 | (m1 << 16) | (m2 << 32) | (m3 << 48);
        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }
        offset += 64;
    }

    let (tail16, rem2) = rem.as_chunks::<16>();
    for lane in tail16 {
        let m = mask16_eq(lane, b'\n');
        if m != 0 {
            return Some(offset + m.trailing_zeros() as usize);
        }
        offset += 16;
    }
    find_newline_swar(rem2).map(|i| offset + i)
}

#[inline]
pub(crate) fn find_newline(buf: &[u8]) -> Option<usize> {
    #[cfg(any(target_arch = "x86_64", target_feature = "simd128"))]
    {
        find_newline_autovec(buf)
    }
    #[cfg(not(any(target_arch = "x86_64", target_feature = "simd128")))]
    {
        find_newline_swar(buf)
    }
}

pub(crate) fn strip_trailing_cr(buf: &mut Vec<u8>) {
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
}

pub(crate) fn fill<R: BufRead>(r: &mut R) -> io::Result<&[u8]> {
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

/// Compressed container signatures rejected at byte offset 0 (matching `moonwater-seqio`).
pub(crate) fn looks_compressed(prefix: &[u8]) -> bool {
    const SIGS: [&[u8]; 4] = [
        &[0x1f, 0x8b],                         // gzip
        b"BZh",                                // bzip2
        &[0x28, 0xb5, 0x2f, 0xfd],             // zstd
        &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], // xz
    ];
    SIGS.iter().any(|sig| prefix.starts_with(sig))
}

/// Standard UCSC BED header/comment lines skipped deterministically.
pub(crate) fn is_comment_or_ucsc_header(line: &[u8]) -> bool {
    line.starts_with(b"#")
        || line == b"track"
        || line.starts_with(b"track ")
        || line.starts_with(b"track\t")
        || line == b"browser"
        || line.starts_with(b"browser ")
        || line.starts_with(b"browser\t")
}

pub(crate) struct ParsedBed3<'a> {
    pub(crate) chrom: &'a [u8],
    pub(crate) start: u64,
    pub(crate) end: u64,
}

pub(crate) fn parse_bed3_line(line: &[u8]) -> Result<ParsedBed3<'_>, ErrorKind> {
    let mut fields = line.split(|&b| b == b'\t');
    let chrom = match fields.next() {
        Some(f) => f,
        None => return Err(ErrorKind::TooFewFields { found: 0 }),
    };
    let start_raw = match fields.next() {
        Some(f) => f,
        None => return Err(ErrorKind::TooFewFields { found: 1 }),
    };
    let end_raw = match fields.next() {
        Some(f) => f,
        None => return Err(ErrorKind::TooFewFields { found: 2 }),
    };

    if !is_valid_chrom(chrom) {
        return Err(ErrorKind::InvalidChrom);
    }
    let start = parse_u64_strict(start_raw).ok_or(ErrorKind::InvalidStart)?;
    let end = parse_u64_strict(end_raw).ok_or(ErrorKind::InvalidEnd)?;
    if start >= end {
        return Err(ErrorKind::EmptyOrInvertedInterval { start, end });
    }

    Ok(ParsedBed3 { chrom, start, end })
}

pub(crate) fn parse_u64_strict(bytes: &[u8]) -> Option<u64> {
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
    Some(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_newline_variants_match_scalar() {
        let mut buf = [0x0bu8; 160];
        for len in 0..=buf.len() {
            let slice = &mut buf[..len];
            slice.fill(0x0b);
            assert_eq!(find_newline_swar(slice), None);
            assert_eq!(find_newline_autovec(slice), None);
            for pos in 0..len {
                slice[pos] = b'\n';
                assert_eq!(find_newline_swar(slice), Some(pos));
                assert_eq!(find_newline_autovec(slice), Some(pos));
                slice[pos] = 0x0b;
            }
        }
    }
}
