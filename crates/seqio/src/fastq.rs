//! FASTQ reading.

use std::io::BufRead;

use crate::error::{Error, ErrorKind};
use crate::line::{self, Line, LineError};
use crate::record::FastqRecord;
use crate::ReaderLimits;

/// Streaming FASTQ reader for the four-line layout.
///
/// # Accepted input
///
/// Each record is exactly four lines:
///
/// 1. `@` followed by the header, kept byte for byte.
/// 2. The sequence, which may be empty. Every byte must be printable ASCII
///    (`0x21..=0x7E`); no alphabet is imposed.
/// 3. `+`, optionally followed by a copy of the header.
/// 4. The quality string, printable ASCII, the same length as the sequence.
///    Quality bytes are returned raw; no Phred offset is assumed or decoded.
///
/// Lines end in `\n` or `\r\n`. The final line may lack a line break. Empty
/// lines are skipped between records only, because inside a record an empty
/// line is an empty sequence or quality string.
///
/// Multi-line (wrapped) FASTQ is not supported: a wrapped record fails as a
/// length mismatch or a missing `+` line rather than being guessed at.
///
/// # Rejected input
///
/// Anything that breaks the layout above, compressed input, and records
/// larger than the configured limit. After any error the reader refuses to
/// continue.
pub struct FastqReader<R> {
    inner: R,
    limits: ReaderLimits,
    line: u64,
    records: u64,
    started: bool,
    failed: bool,
    scratch: Vec<u8>,
}

impl<R: BufRead> FastqReader<R> {
    /// A reader with [`ReaderLimits::default`].
    pub fn new(inner: R) -> Self {
        Self::with_limits(inner, ReaderLimits::default())
    }

    pub fn with_limits(inner: R, limits: ReaderLimits) -> Self {
        FastqReader {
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
    pub fn read_record(&mut self, record: &mut FastqRecord) -> Result<bool, Error> {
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

    /// Read one required line of the current record.
    fn record_line(
        &mut self,
        which: Buf,
        record: &mut FastqRecord,
        cap: usize,
    ) -> Result<(), Error> {
        self.line += 1;
        let out = match which {
            Buf::Seq => &mut record.seq,
            Buf::Qual => &mut record.qual,
            Buf::Scratch => {
                self.scratch.clear();
                &mut self.scratch
            }
        };
        match line::read_line(&mut self.inner, out, cap) {
            Ok(Line::Read) => Ok(()),
            Ok(Line::Eof) => Err(self.err(ErrorKind::TruncatedRecord, true)),
            Err(LineError::Io(e)) => Err(self.io_err(e, true)),
            Err(LineError::TooLong) => Err(self.err(
                ErrorKind::RecordTooLarge {
                    limit: self.limits.max_record_bytes,
                },
                true,
            )),
        }
    }

    fn read_inner(&mut self, record: &mut FastqRecord) -> Result<bool, Error> {
        record.clear();
        let max = self.limits.max_record_bytes;

        // Find the header, skipping empty lines.
        loop {
            let next = line::peek(&mut self.inner).map_err(|e| self.io_err(e, false))?;
            match next {
                None => return Ok(false),
                Some(b'@') => break,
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

        // Line 1: header.
        line::consume_one(&mut self.inner);
        self.line += 1;
        match line::read_line(&mut self.inner, &mut record.header, max) {
            Ok(_) => {}
            Err(LineError::Io(e)) => return Err(self.io_err(e, true)),
            Err(LineError::TooLong) => {
                return Err(self.err(ErrorKind::RecordTooLarge { limit: max }, true))
            }
        }

        // Line 2: sequence.
        let cap = max.saturating_sub(record.header.len());
        self.record_line(Buf::Seq, record, cap)?;
        if let Some(i) = line::first_non_graphic(&record.seq) {
            let byte = record.seq[i];
            return Err(self.err(
                ErrorKind::InvalidSequenceByte {
                    byte,
                    column: i + 1,
                },
                true,
            ));
        }

        // Line 3: separator. Bounded by the header length it may repeat.
        let cap = record.header.len().saturating_add(2);
        match self.record_line(Buf::Scratch, record, cap) {
            Ok(()) => {}
            Err(e) if matches!(e.kind(), ErrorKind::RecordTooLarge { .. }) => {
                return Err(self.err(ErrorKind::SeparatorMismatch, true));
            }
            Err(e) => return Err(e),
        }
        match self.scratch.split_first() {
            Some((b'+', rest)) => {
                if !rest.is_empty() && rest != record.header.as_slice() {
                    return Err(self.err(ErrorKind::SeparatorMismatch, true));
                }
            }
            _ => return Err(self.err(ErrorKind::MissingSeparator, true)),
        }

        // Line 4: quality, bounded by the remaining record budget.
        let cap = max
            .saturating_sub(record.header.len())
            .saturating_sub(record.seq.len());
        self.record_line(Buf::Qual, record, cap)?;
        if let Some(i) = line::first_non_graphic(&record.qual) {
            let byte = record.qual[i];
            return Err(self.err(
                ErrorKind::InvalidQualityByte {
                    byte,
                    column: i + 1,
                },
                true,
            ));
        }
        if record.qual.len() != record.seq.len() {
            return Err(self.err(
                ErrorKind::LengthMismatch {
                    sequence: record.seq.len(),
                    quality: record.qual.len(),
                },
                true,
            ));
        }
        Ok(true)
    }
}

#[derive(Clone, Copy)]
enum Buf {
    Seq,
    Qual,
    Scratch,
}

/// Owned-record iteration. Yields at most one error, then stops.
impl<R: BufRead> Iterator for FastqReader<R> {
    type Item = Result<FastqRecord, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        let mut record = FastqRecord::default();
        match self.read_record(&mut record) {
            Ok(true) => Some(Ok(record)),
            Ok(false) => None,
            Err(e) => Some(Err(e)),
        }
    }
}
