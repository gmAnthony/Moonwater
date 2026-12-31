//! Incremental push-based plain-text VCF 4.x decoder for chunked streaming
//! (e.g. `moonwater-stream-v1` browser Web Workers and fused streaming recipes).
//!
//! Accepts arbitrarily chunked UTF-8/ASCII VCF bytes via [`PushVcfDecoder::push`]
//! and finalizes via [`PushVcfDecoder::finish`], enforcing the exact header,
//! compressed-magic, record-validation, `max_line_bytes`, `max_records`, and
//! sticky-error contracts of [`crate::VcfReader`] in `O(L_max)` memory.

use std::fmt;

use crate::error::{Error, ErrorKind};
use crate::header::VcfHeader;
use crate::reader::{
    find_newline, looks_compressed, parse_column_header, parse_record_line, strip_trailing_cr,
    MAGIC_LEN,
};
use crate::record::{is_valid_ascii_token, VcfRecord};
use crate::Limits;

/// Structured error returned by [`PushVcfDecoder::push`] and [`PushVcfDecoder::finish`].
#[derive(Debug)]
pub enum PushVcfError<E> {
    /// VCF framing, header, record validation, or execution-limit error.
    Decode(Error),
    /// Downstream callback error propagated verbatim.
    Callback(E),
}

impl<E> From<Error> for PushVcfError<E> {
    fn from(err: Error) -> Self {
        Self::Decode(err)
    }
}

impl<E: fmt::Display> fmt::Display for PushVcfError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(err) => write!(f, "{err}"),
            Self::Callback(err) => write!(f, "{err}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for PushVcfError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decode(err) => Some(err),
            Self::Callback(err) => Some(err),
        }
    }
}

enum Phase {
    /// Waiting for up to `MAGIC_LEN` bytes to reject compressed container headers.
    CheckMagic,
    /// Skipping leading empty lines until `##fileformat=VCFv...`.
    FileFormat,
    /// Reading `##...` meta lines until `#CHROM\t...`.
    MetaOrChrom {
        file_format: String,
        meta_line_count: u64,
        header_bytes: usize,
        header_lines: Vec<Vec<u8>>,
    },
    /// Validated header present; parsing variant data records.
    Records,
}

/// Incremental push-based plain-text VCF 4.x decoder with bounded per-line memory.
///
/// Reuses one internal [`VcfRecord`] and one line buffer across all emitted
/// records so steady-state streaming performs zero per-record heap allocations.
pub struct PushVcfDecoder {
    limits: Limits,
    phase: Phase,
    header: Option<VcfHeader>,
    prefix: [u8; MAGIC_LEN],
    prefix_len: usize,
    line_buf: Vec<u8>,
    record: VcfRecord,
    line_number: u64,
    records_read: u64,
    failed: bool,
    finished: bool,
}

impl Default for PushVcfDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl PushVcfDecoder {
    /// Create a push decoder with [`Limits::default()`].
    pub fn new() -> Self {
        Self::with_limits(Limits::default())
    }

    /// Create a push decoder with explicit execution [`Limits`].
    pub fn with_limits(limits: Limits) -> Self {
        Self {
            limits,
            phase: Phase::CheckMagic,
            header: None,
            prefix: [0u8; MAGIC_LEN],
            prefix_len: 0,
            line_buf: Vec::new(),
            record: VcfRecord::default(),
            line_number: 0,
            records_read: 0,
            failed: false,
            finished: false,
        }
    }

    /// Validated header once `#CHROM` has been parsed, or `None` beforehand.
    #[inline]
    pub fn header(&self) -> Option<&VcfHeader> {
        self.header.as_ref()
    }

    /// Number of valid variant records emitted so far.
    #[inline]
    pub const fn records_read(&self) -> u64 {
        self.records_read
    }

    /// Total physical lines read so far (header + data).
    #[inline]
    pub const fn lines_read(&self) -> u64 {
        self.line_number
    }

    /// Push the next chunk of plain-text VCF bytes, invoking `on_record` for
    /// each complete validated variant record discovered in `chunk`.
    ///
    /// Callback arguments: `(header, record_mut, raw_line_without_crlf, line_no, record_idx)`.
    /// Passing `&mut VcfRecord` allows downstream fused stages (such as
    /// `vcf-normalize`) to mutate alleles in place without cloning.
    pub fn push<E>(
        &mut self,
        chunk: &[u8],
        on_record: &mut impl FnMut(&VcfHeader, &mut VcfRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushVcfError<E>> {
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

    /// Signal EOF on the VCF stream, flushing any final line without a trailing
    /// `\n`, validating header completeness, and returning the parsed [`VcfHeader`].
    pub fn finish<E>(
        &mut self,
        on_record: &mut impl FnMut(&VcfHeader, &mut VcfRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<VcfHeader, PushVcfError<E>> {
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
        on_record: &mut impl FnMut(&VcfHeader, &mut VcfRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushVcfError<E>> {
        if matches!(self.phase, Phase::CheckMagic) {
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
            self.phase = Phase::FileFormat;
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
        on_record: &mut impl FnMut(&VcfHeader, &mut VcfRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<VcfHeader, PushVcfError<E>> {
        if matches!(self.phase, Phase::CheckMagic) {
            if self.prefix_len == 0 {
                return Err(Error::new(ErrorKind::EmptyInput, None, None).into());
            }
            if looks_compressed(&self.prefix[..self.prefix_len]) {
                return Err(Error::new(ErrorKind::CompressedInput, Some(1), None).into());
            }
            self.phase = Phase::FileFormat;
            let prefix = self.prefix;
            let len = self.prefix_len;
            self.feed_bytes(&prefix[..len], on_record)?;
        }

        if !self.line_buf.is_empty() {
            strip_trailing_cr(&mut self.line_buf);
            self.process_complete_line(on_record)?;
            self.line_buf.clear();
        }

        match self.phase {
            Phase::CheckMagic => Err(Error::new(ErrorKind::EmptyInput, None, None).into()),
            Phase::FileFormat => Err(Error::new(ErrorKind::MissingFileFormat, None, None).into()),
            Phase::MetaOrChrom { .. } => {
                Err(Error::new(ErrorKind::MissingHeader, None, None).into())
            }
            Phase::Records => Ok(self
                .header
                .clone()
                .expect("header populated before entering Records phase")),
        }
    }

    fn feed_bytes<E>(
        &mut self,
        mut input: &[u8],
        on_record: &mut impl FnMut(&VcfHeader, &mut VcfRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushVcfError<E>> {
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
                    // Fast zero-copy path for a complete line wholly inside `input`.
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
        let rec_idx = matches!(self.phase, Phase::Records).then_some(self.records_read);
        Error::new(
            ErrorKind::LineTooLong {
                limit: self.limits.max_line_bytes,
            },
            Some(self.line_number),
            rec_idx,
        )
    }

    fn process_complete_line<E>(
        &mut self,
        on_record: &mut impl FnMut(&VcfHeader, &mut VcfRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushVcfError<E>> {
        // Temporarily take `line_buf` so we can borrow `&self.header` and `&mut self.record`
        // cleanly without cloning the line bytes.
        let line_buf = std::mem::take(&mut self.line_buf);
        let res = self.process_line_slice(&line_buf, on_record);
        self.line_buf = line_buf;
        res
    }

    fn process_line_slice<E>(
        &mut self,
        line: &[u8],
        on_record: &mut impl FnMut(&VcfHeader, &mut VcfRecord, &[u8], u64, u64) -> Result<(), E>,
    ) -> Result<(), PushVcfError<E>> {
        self.line_number += 1;
        let line_no = self.line_number;

        match &mut self.phase {
            Phase::CheckMagic => unreachable!("CheckMagic resolved before feeding lines"),
            Phase::FileFormat => {
                if line.is_empty() {
                    return Ok(());
                }
                let Some(fmt) = line.strip_prefix(b"##fileformat=") else {
                    return Err(
                        Error::new(ErrorKind::MissingFileFormat, Some(line_no), None).into(),
                    );
                };
                if !fmt.starts_with(b"VCFv")
                    || fmt.len() <= b"VCFv".len()
                    || !is_valid_ascii_token(fmt)
                {
                    return Err(
                        Error::new(ErrorKind::MissingFileFormat, Some(line_no), None).into(),
                    );
                }
                if self.limits.max_header_lines == 0 {
                    return Err(Error::new(
                        ErrorKind::HeaderTooLarge {
                            limit: self.limits.max_header_lines,
                        },
                        Some(line_no),
                        None,
                    )
                    .into());
                }
                let first_cost = line.len().saturating_add(1);
                if first_cost > self.limits.max_header_bytes {
                    return Err(Error::new(
                        ErrorKind::HeaderTooLarge {
                            limit: self.limits.max_header_bytes,
                        },
                        Some(line_no),
                        None,
                    )
                    .into());
                }
                let fmt_str = std::str::from_utf8(fmt)
                    .expect("validated printable ASCII fileformat is valid UTF-8")
                    .to_string();
                self.phase = Phase::MetaOrChrom {
                    file_format: fmt_str,
                    meta_line_count: 1,
                    header_bytes: first_cost,
                    header_lines: vec![line.to_vec()],
                };
                Ok(())
            }
            Phase::MetaOrChrom {
                file_format,
                meta_line_count,
                header_bytes,
                header_lines,
            } => {
                if line.is_empty() {
                    return Err(Error::new(ErrorKind::EmptyLine, Some(line_no), None).into());
                }
                if line.starts_with(b"##") {
                    if header_lines.len() >= self.limits.max_header_lines {
                        return Err(Error::new(
                            ErrorKind::HeaderTooLarge {
                                limit: self.limits.max_header_lines,
                            },
                            Some(line_no),
                            None,
                        )
                        .into());
                    }
                    let line_cost = line.len().saturating_add(1);
                    let Some(next_bytes) = header_bytes.checked_add(line_cost) else {
                        return Err(Error::new(
                            ErrorKind::HeaderTooLarge {
                                limit: self.limits.max_header_bytes,
                            },
                            Some(line_no),
                            None,
                        )
                        .into());
                    };
                    if next_bytes > self.limits.max_header_bytes {
                        return Err(Error::new(
                            ErrorKind::HeaderTooLarge {
                                limit: self.limits.max_header_bytes,
                            },
                            Some(line_no),
                            None,
                        )
                        .into());
                    }
                    *header_bytes = next_bytes;
                    *meta_line_count += 1;
                    header_lines.push(line.to_vec());
                    return Ok(());
                }
                if line.starts_with(b"#") {
                    if header_lines.len() >= self.limits.max_header_lines {
                        return Err(Error::new(
                            ErrorKind::HeaderTooLarge {
                                limit: self.limits.max_header_lines,
                            },
                            Some(line_no),
                            None,
                        )
                        .into());
                    }
                    let line_cost = line.len().saturating_add(1);
                    if header_bytes
                        .checked_add(line_cost)
                        .is_none_or(|b| b > self.limits.max_header_bytes)
                    {
                        return Err(Error::new(
                            ErrorKind::HeaderTooLarge {
                                limit: self.limits.max_header_bytes,
                            },
                            Some(line_no),
                            None,
                        )
                        .into());
                    }
                    let (column_count, samples) = parse_column_header(line)
                        .map_err(|k| Error::new(k, Some(line_no), None))?;
                    let sample_count = samples.len();
                    header_lines.push(line.to_vec());
                    let hdr = VcfHeader {
                        file_format: std::mem::take(file_format),
                        meta_line_count: *meta_line_count,
                        column_count,
                        sample_count,
                        samples,
                        header_lines: std::mem::take(header_lines),
                    };
                    self.header = Some(hdr);
                    self.phase = Phase::Records;
                    return Ok(());
                }
                Err(Error::new(ErrorKind::MissingHeader, Some(line_no), None).into())
            }
            Phase::Records => {
                let rec_idx = self.records_read;
                let header = self
                    .header
                    .as_ref()
                    .expect("header present in Records phase");
                parse_record_line(
                    line,
                    header.column_count,
                    line_no,
                    rec_idx,
                    &mut self.record,
                )?;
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
                on_record(header, &mut self.record, line, line_no, rec_idx)
                    .map_err(PushVcfError::Callback)?;
                self.records_read += 1;
                Ok(())
            }
        }
    }
}
