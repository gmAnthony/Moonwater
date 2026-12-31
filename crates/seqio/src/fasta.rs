//! FASTA reading.

use std::io::BufRead;

use crate::error::{Error, ErrorKind};
use crate::line::{self, Line, LineError};
use crate::record::FastaRecord;
use crate::ReaderLimits;

/// Streaming FASTA reader.
///
/// # Accepted input
///
/// - A record is a header line starting with `>` followed by zero or more
///   sequence lines. The header is the rest of that line, kept byte for byte.
/// - Sequence lines are concatenated without their line breaks. Every sequence
///   byte must be printable ASCII (`0x21..=0x7E`). No alphabet is imposed and
///   case is preserved.
/// - Lines end in `\n` or `\r\n`. The final line may lack a line break.
/// - Empty lines are skipped anywhere.
/// - Empty input yields no records. A header with no sequence lines yields an
///   empty sequence.
///
/// # Rejected input
///
/// Non-empty content before the first `>`, `;` comment lines, non-printable
/// sequence bytes, compressed input, and records larger than the configured
/// limit. After any error the reader refuses to continue.
pub struct FastaReader<R> {
    inner: R,
    limits: ReaderLimits,
    line: u64,
    records: u64,
    started: bool,
    failed: bool,
    scratch: Vec<u8>,
}

impl<R: BufRead> FastaReader<R> {
    /// A reader with [`ReaderLimits::default`].
    pub fn new(inner: R) -> Self {
        Self::with_limits(inner, ReaderLimits::default())
    }

    pub fn with_limits(inner: R, limits: ReaderLimits) -> Self {
        FastaReader {
            inner,
            limits,
            line: 0,
            records: 0,
            started: false,
            failed: false,
            scratch: Vec::new(),
        }
    }

    /// Read the next record into `record`, reusing its buffers.
    ///
    /// Returns `Ok(true)` when a record was read and `Ok(false)` at end of input.
    /// On error the contents of `record` are unspecified.
    pub fn read_record(&mut self, record: &mut FastaRecord) -> Result<bool, Error> {
        if self.failed {
            return Err(Error::new(ErrorKind::AfterError, None, None));
        }
        let result = self.read_inner(record);
        match result {
            Ok(true) => self.records += 1,
            Ok(false) => {}
            Err(_) => self.failed = true,
        }
        result
    }

    /// Number of records read successfully so far.
    pub fn records_read(&self) -> u64 {
        self.records
    }

    pub fn get_ref(&self) -> &R {
        &self.inner
    }

    pub fn into_inner(self) -> R {
        self.inner
    }

    fn io_err(&self, e: std::io::Error, in_record: bool) -> Error {
        Error::io(
            e,
            Some(self.line).filter(|&l| l > 0),
            in_record.then_some(self.records),
        )
    }

    fn err(&self, kind: ErrorKind, in_record: bool) -> Error {
        Error::new(kind, Some(self.line), in_record.then_some(self.records))
    }

    fn line_err(&self, e: LineError, limit: usize) -> Error {
        match e {
            LineError::Io(e) => self.io_err(e, true),
            LineError::TooLong => self.err(ErrorKind::RecordTooLarge { limit }, true),
        }
    }

    fn read_inner(&mut self, record: &mut FastaRecord) -> Result<bool, Error> {
        record.clear();
        let max = self.limits.max_record_bytes;

        // Find the header, skipping empty lines.
        loop {
            let next = line::peek(&mut self.inner).map_err(|e| self.io_err(e, false))?;
            match next {
                None => return Ok(false),
                Some(b'>') => break,
                Some(_) => {}
            }
            if !self.started && !matches!(next, Some(b'\n' | b'\r')) {
                self.line = 1;
                let (prefix, n) = line::read_prefix::<R, 6>(&mut self.inner)
                    .map_err(|e| self.io_err(e, false))?;
                if line::looks_compressed(&prefix[..n]) {
                    return Err(Error::new(ErrorKind::CompressedInput, Some(1), None));
                }
                return Err(self.err(ErrorKind::MissingHeader, false));
            }
            self.line += 1;
            self.scratch.clear();
            match line::read_line(&mut self.inner, &mut self.scratch, max) {
                Ok(_) => {}
                Err(LineError::Io(e)) => return Err(self.io_err(e, false)),
                Err(LineError::TooLong) => {
                    return Err(self.err(ErrorKind::MissingHeader, false));
                }
            }
            self.started = true;
            if !self.scratch.is_empty() {
                return Err(self.err(ErrorKind::MissingHeader, false));
            }
        }
        self.started = true;

        // Header.
        line::consume_one(&mut self.inner);
        self.line += 1;
        line::read_line(&mut self.inner, &mut record.header, max)
            .map_err(|e| self.line_err(e, max))?;

        // Sequence lines until the next header or end of input.
        loop {
            let (consumed, done, fall_back) = {
                let buf = match line::fill(&mut self.inner) {
                    Ok(b) => b,
                    Err(e) => return Err(self.io_err(e, true)),
                };
                if buf.is_empty() {
                    return Ok(true);
                }
                let mut pos = 0usize;
                let mut finished_record = false;
                let mut need_slow = false;
                let cap = max.saturating_sub(record.header.len());
                while pos < buf.len() {
                    let b = buf[pos];
                    if b == b'>' {
                        finished_record = true;
                        break;
                    }
                    if b == b';' {
                        need_slow = true;
                        break;
                    }
                    let Some(nl) = line::find_newline(&buf[pos..]) else {
                        need_slow = true;
                        break;
                    };
                    let raw = &buf[pos..pos + nl];
                    let seq_line = if raw.last() == Some(&b'\r') {
                        &raw[..raw.len() - 1]
                    } else {
                        raw
                    };
                    let Some(new_len) = record.seq.len().checked_add(seq_line.len()) else {
                        need_slow = true;
                        break;
                    };
                    if new_len > cap {
                        need_slow = true;
                        break;
                    }
                    if line::first_non_graphic(seq_line).is_some() {
                        need_slow = true;
                        break;
                    }
                    record.seq.extend_from_slice(seq_line);
                    pos += nl + 1;
                    self.line += 1;
                }
                (pos, finished_record, need_slow)
            };
            if consumed > 0 {
                self.inner.consume(consumed);
            }
            if done {
                return Ok(true);
            }
            if !fall_back {
                continue;
            }

            let next = line::peek(&mut self.inner).map_err(|e| self.io_err(e, true))?;
            match next {
                None | Some(b'>') => return Ok(true),
                Some(b';') => {
                    self.line += 1;
                    return Err(self.err(ErrorKind::CommentLine, true));
                }
                Some(_) => {}
            }
            self.line += 1;
            let start = record.seq.len();
            let cap = max.saturating_sub(record.header.len());
            match line::read_line(&mut self.inner, &mut record.seq, cap) {
                Ok(Line::Read) | Ok(Line::Eof) => {}
                Err(e) => return Err(self.line_err(e, max)),
            }
            if let Some(i) = line::first_non_graphic(&record.seq[start..]) {
                let byte = record.seq[start + i];
                return Err(self.err(
                    ErrorKind::InvalidSequenceByte {
                        byte,
                        column: i + 1,
                    },
                    true,
                ));
            }
        }
    }
}

/// Owned-record iteration. Yields at most one error, then stops.
impl<R: BufRead> Iterator for FastaReader<R> {
    type Item = Result<FastaRecord, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        let mut record = FastaRecord::default();
        match self.read_record(&mut record) {
            Ok(true) => Some(Ok(record)),
            Ok(false) => None,
            Err(e) => Some(Err(e)),
        }
    }
}
