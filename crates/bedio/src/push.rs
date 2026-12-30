//! Incremental push-based plain-text BED3+ decoder for bounded-memory chunked
//! streaming (e.g. `moonwater-stream-v1` auxiliary target/region/gene ports).
//!
//! Accepts arbitrarily chunked ASCII/UTF-8 BED3+ bytes via
//! [`PushBedDecoder::push`] and finalizes via [`PushBedDecoder::finish`],
//! enforcing the exact compressed-magic, comment/blank-line skipping,
//! record-validation, LF/CRLF `max_line_bytes`, `max_records`, and sticky-error
//! contracts of [`crate::BedReader`] in `O(L_max)` memory.

use std::fmt;

use crate::error::{Error, ErrorKind};
use crate::reader::{
    find_newline, is_comment_or_ucsc_header, looks_compressed, parse_bed3_line, strip_trailing_cr,
    MAGIC_LEN,
};
use crate::record::BedRecord;
use crate::Limits;

/// Structured error returned by [`PushBedDecoder::push`] and [`PushBedDecoder::finish`].
#[derive(Debug)]
pub enum PushBedError<E> {
    /// BED framing, validation, compressed-input, or execution-limit error.
    Decode(Error),
    /// Downstream callback error propagated verbatim.
    Callback(E),
}

impl<E> From<Error> for PushBedError<E> {
    fn from(err: Error) -> Self {
        Self::Decode(err)
    }
}

impl<E: fmt::Display> fmt::Display for PushBedError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(err) => write!(f, "{err}"),
            Self::Callback(err) => write!(f, "{err}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for PushBedError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decode(err) => Some(err),
            Self::Callback(err) => Some(err),
        }
    }
}

/// Incremental push-based plain-text BED3+ decoder with bounded per-line memory.
pub struct PushBedDecoder {
    limits: Limits,
    prefix: [u8; MAGIC_LEN],
    prefix_len: usize,
    checked_magic: bool,
    line_buf: Vec<u8>,
    record: BedRecord,
    line_number: u64,
    records_read: u64,
    blank_lines_skipped: u64,
    header_or_comment_lines_skipped: u64,
    failed: bool,
    finished: bool,
}

impl Default for PushBedDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl PushBedDecoder {
    /// Create a push decoder with [`Limits::default()`].
    pub fn new() -> Self {
        Self::with_limits(Limits::default())
    }

    /// Create a push decoder with explicit execution [`Limits`].
    pub fn with_limits(limits: Limits) -> Self {
        Self {
            limits,
            prefix: [0u8; MAGIC_LEN],
            prefix_len: 0,
            checked_magic: false,
            line_buf: Vec::new(),
            record: BedRecord::default(),
            line_number: 0,
            records_read: 0,
            blank_lines_skipped: 0,
            header_or_comment_lines_skipped: 0,
            failed: false,
            finished: false,
        }
    }

    /// Number of valid BED intervals emitted so far.
    #[inline]
    pub const fn records_read(&self) -> u64 {
        self.records_read
    }

    /// Total physical lines read so far.
    #[inline]
    pub const fn lines_read(&self) -> u64 {
        self.line_number
    }

    /// Number of blank lines (`\n` / `\r\n`) skipped so far.
    #[inline]
    pub const fn blank_lines_skipped(&self) -> u64 {
        self.blank_lines_skipped
    }

    /// Number of comment (`#`) or UCSC header (`track`/`browser`) lines skipped so far.
    #[inline]
    pub const fn header_or_comment_lines_skipped(&self) -> u64 {
        self.header_or_comment_lines_skipped
    }

    /// Push the next chunk of plain-text BED3+ bytes, invoking `on_record` for
    /// each complete validated BED interval discovered in `chunk`.
    ///
    /// Callback arguments: `(record, raw_line_without_crlf, line_no, record_idx)`.
    pub fn push<E>(
        &mut self,
        chunk: &[u8],
        on_record: &mut impl FnMut(&BedRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushBedError<E>> {
        if self.failed || self.finished {
            return Err(Error::new(ErrorKind::AfterError, None, None).into());
        }
        if chunk.is_empty() {
            return Ok(());
        }
        let result = self.push_inner(chunk, on_record);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    /// Signal EOF on the BED stream, flushing any final line without a trailing
    /// `\n` and validating any short magic probe.
    pub fn finish<E>(
        &mut self,
        on_record: &mut impl FnMut(&BedRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushBedError<E>> {
        if self.failed || self.finished {
            return Err(Error::new(ErrorKind::AfterError, None, None).into());
        }
        let result = self.finish_inner(on_record);
        if result.is_err() {
            self.failed = true;
        } else {
            self.finished = true;
        }
        result
    }

    fn push_inner<E>(
        &mut self,
        mut input: &[u8],
        on_record: &mut impl FnMut(&BedRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushBedError<E>> {
        if !self.checked_magic {
            let need = MAGIC_LEN - self.prefix_len;
            let take = input.len().min(need);
            self.prefix[self.prefix_len..self.prefix_len + take].copy_from_slice(&input[..take]);
            self.prefix_len += take;
            input = &input[take..];

            if self.prefix_len < MAGIC_LEN {
                return Ok(());
            }
            if looks_compressed(&self.prefix[..self.prefix_len]) {
                return Err(Error::new(ErrorKind::CompressedInput, Some(1), None).into());
            }
            self.checked_magic = true;
            let prefix = self.prefix;
            self.feed_bytes(&prefix, on_record)?;
        }

        if !input.is_empty() {
            self.feed_bytes(input, on_record)?;
        }
        Ok(())
    }

    fn finish_inner<E>(
        &mut self,
        on_record: &mut impl FnMut(&BedRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushBedError<E>> {
        if !self.checked_magic {
            self.checked_magic = true;
            if self.prefix_len > 0 {
                if looks_compressed(&self.prefix[..self.prefix_len]) {
                    return Err(Error::new(ErrorKind::CompressedInput, Some(1), None).into());
                }
                let prefix = self.prefix;
                let len = self.prefix_len;
                self.feed_bytes(&prefix[..len], on_record)?;
            }
        }

        if !self.line_buf.is_empty() {
            strip_trailing_cr(&mut self.line_buf);
            self.process_complete_line(on_record)?;
            self.line_buf.clear();
        }
        Ok(())
    }

    fn feed_bytes<E>(
        &mut self,
        mut input: &[u8],
        on_record: &mut impl FnMut(&BedRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushBedError<E>> {
        let cap = self.limits.max_line_bytes;

        while !input.is_empty() {
            let nl = find_newline(input);
            if let Some(i) = nl {
                let trailing_cr = (i > 0 && input[i - 1] == b'\r')
                    || (i == 0 && self.line_buf.last() == Some(&b'\r'));
                let eff_len = self
                    .line_buf
                    .len()
                    .checked_add(i)
                    .ok_or_else(|| self.line_too_long_err())?
                    - usize::from(trailing_cr);
                if eff_len > cap {
                    return Err(self.line_too_long_err().into());
                }
                if self.line_buf.is_empty() {
                    let mut line = &input[..i];
                    if line.last() == Some(&b'\r') {
                        line = &line[..line.len() - 1];
                    }
                    input = &input[i + 1..];
                    self.process_line_slice(line, on_record)?;
                } else {
                    self.line_buf.extend_from_slice(&input[..i]);
                    input = &input[i + 1..];
                    strip_trailing_cr(&mut self.line_buf);
                    self.process_complete_line(on_record)?;
                    self.line_buf.clear();
                }
            } else {
                let take = input.len();
                let new_len = self
                    .line_buf
                    .len()
                    .checked_add(take)
                    .ok_or_else(|| self.line_too_long_err())?;
                let allowed = new_len <= cap
                    || (cap < usize::MAX
                        && new_len == cap + 1
                        && take > 0
                        && input[take - 1] == b'\r');
                if !allowed {
                    return Err(self.line_too_long_err().into());
                }
                self.line_buf.extend_from_slice(input);
                break;
            }
        }
        Ok(())
    }

    fn line_too_long_err(&mut self) -> Error {
        self.line_number += 1;
        Error::new(
            ErrorKind::LineTooLong {
                limit: self.limits.max_line_bytes,
            },
            Some(self.line_number),
            None,
        )
    }

    fn process_complete_line<E>(
        &mut self,
        on_record: &mut impl FnMut(&BedRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushBedError<E>> {
        let line_buf = std::mem::take(&mut self.line_buf);
        let res = self.process_line_slice(&line_buf, on_record);
        self.line_buf = line_buf;
        res
    }

    fn process_line_slice<E>(
        &mut self,
        line: &[u8],
        on_record: &mut impl FnMut(&BedRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushBedError<E>> {
        self.line_number += 1;
        if line.is_empty() {
            self.blank_lines_skipped += 1;
            return Ok(());
        }
        if is_comment_or_ucsc_header(line) {
            self.header_or_comment_lines_skipped += 1;
            return Ok(());
        }

        let line_no = self.line_number;
        let rec_idx = self.records_read;
        let parsed =
            parse_bed3_line(line).map_err(|kind| Error::new(kind, Some(line_no), Some(rec_idx)))?;

        if self.records_read >= self.limits.max_records as u64 {
            return Err(Error::new(
                ErrorKind::TooManyRecords {
                    limit: self.limits.max_records,
                },
                Some(line_no),
                Some(rec_idx),
            )
            .into());
        }

        let chrom_str = std::str::from_utf8(parsed.chrom)
            .expect("validated printable ASCII chrom is valid UTF-8");
        self.record.chrom.clear();
        self.record.chrom.push_str(chrom_str);
        self.record.start = parsed.start;
        self.record.end = parsed.end;

        on_record(&self.record, line, line_no, rec_idx).map_err(PushBedError::Callback)?;
        self.records_read += 1;
        Ok(())
    }
}
