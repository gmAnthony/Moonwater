//! Push-based incremental FASTA and FASTQ decoder (`ADR-0013` /
//! `moonwater-stream-v1`).
//!
//! Accepts arbitrarily chunked plain-text FASTA or FASTQ bytes via
//! [`PushSeqDecoder::push`] and finalizes via [`PushSeqDecoder::finish`],
//! preserving exact record, error-kind, line-number, and record-index parity
//! with [`crate::FastaReader`] and [`crate::FastqReader`].

use std::fmt;

use crate::error::{Error, ErrorKind};
use crate::line;
use crate::record::{FastaRecord, FastqRecord};
use crate::ReaderLimits;

/// Plain-text sequence format accepted by [`PushSeqDecoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Fasta,
    Fastq,
}

/// A parsed FASTA or FASTQ record emitted by [`PushSeqDecoder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    Fasta(FastaRecord),
    Fastq(FastqRecord),
}

impl Record {
    /// Raw header bytes after `>` or `@`, without the line break.
    #[inline]
    pub fn header(&self) -> &[u8] {
        match self {
            Record::Fasta(r) => &r.header,
            Record::Fastq(r) => &r.header,
        }
    }

    /// Header bytes before the first ASCII space or tab.
    #[inline]
    pub fn id(&self) -> &[u8] {
        match self {
            Record::Fasta(r) => r.id(),
            Record::Fastq(r) => r.id(),
        }
    }

    /// Header bytes after the first ASCII space or tab, if present.
    #[inline]
    pub fn description(&self) -> Option<&[u8]> {
        match self {
            Record::Fasta(r) => r.description(),
            Record::Fastq(r) => r.description(),
        }
    }

    /// Sequence bytes with line breaks removed.
    #[inline]
    pub fn seq(&self) -> &[u8] {
        match self {
            Record::Fasta(r) => &r.seq,
            Record::Fastq(r) => &r.seq,
        }
    }

    /// Raw quality bytes for FASTQ records, or `None` for FASTA records.
    #[inline]
    pub fn qual(&self) -> Option<&[u8]> {
        match self {
            Record::Fasta(_) => None,
            Record::Fastq(r) => Some(&r.qual),
        }
    }

    /// Borrow as [`FastaRecord`] when this record is FASTA.
    #[inline]
    pub fn as_fasta(&self) -> Option<&FastaRecord> {
        match self {
            Record::Fasta(r) => Some(r),
            Record::Fastq(_) => None,
        }
    }

    /// Borrow as [`FastqRecord`] when this record is FASTQ.
    #[inline]
    pub fn as_fastq(&self) -> Option<&FastqRecord> {
        match self {
            Record::Fasta(_) => None,
            Record::Fastq(r) => Some(r),
        }
    }

    fn clear(&mut self) {
        match self {
            Record::Fasta(r) => r.clear(),
            Record::Fastq(r) => r.clear(),
        }
    }
}

/// Structured error returned by [`PushSeqDecoder::push`] and [`PushSeqDecoder::finish`].
#[derive(Debug)]
pub enum PushSeqError<E> {
    /// Sequence parsing, format validation, or `ReaderLimits` error.
    Seq(Error),
    /// Error returned by the caller-supplied `on_record` callback.
    Callback(E),
}

impl<E> From<Error> for PushSeqError<E> {
    fn from(err: Error) -> Self {
        PushSeqError::Seq(err)
    }
}

impl<E: fmt::Display> fmt::Display for PushSeqError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PushSeqError::Seq(err) => fmt::Display::fmt(err, f),
            PushSeqError::Callback(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for PushSeqError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PushSeqError::Seq(err) => Some(err),
            PushSeqError::Callback(err) => Some(err),
        }
    }
}

enum LineStep {
    NeedMore,
    Complete,
    TooLong,
}

/// Append bytes from `*input` into `out` up to `\n`, enforcing `out.len() <= cap`
/// excluding a single trailing `\r` before `\n` or EOF (matching
/// [`crate::line::read_line`] exactly).
fn feed_line_segment(input: &mut &[u8], out: &mut Vec<u8>, start: usize, cap: usize) -> LineStep {
    if input.is_empty() {
        return LineStep::NeedMore;
    }
    let newline = line::find_newline(input);
    if let Some(i) = newline {
        let trailing_cr = (i > 0 && input[i - 1] == b'\r')
            || (i == 0 && out.len() > start && out.last() == Some(&b'\r'));
        let Some(raw_len) = out.len().checked_add(i) else {
            return LineStep::TooLong;
        };
        let eff_len = raw_len - usize::from(trailing_cr);
        if eff_len > cap {
            return LineStep::TooLong;
        }
        out.extend_from_slice(&input[..i]);
        *input = &input[i + 1..];
        LineStep::Complete
    } else {
        let take = input.len();
        let Some(new_len) = out.len().checked_add(take) else {
            return LineStep::TooLong;
        };
        let allowed =
            new_len <= cap || (cap < usize::MAX && new_len == cap + 1 && input[take - 1] == b'\r');
        if !allowed {
            return LineStep::TooLong;
        }
        out.extend_from_slice(input);
        *input = &[];
        LineStep::NeedMore
    }
}

fn strip_trailing_cr(out: &mut Vec<u8>, start: usize) {
    if out.len() > start && out.last() == Some(&b'\r') {
        out.pop();
    }
}

enum State {
    /// Between records (or before the first record), skipping empty lines.
    FindHeader,
    /// Leading non-header, non-newline bytes on line 1 before `started == true`:
    /// collect up to 6 bytes to distinguish compressed magic signatures from
    /// plain-text `MissingHeader` identically across arbitrary chunk sizes.
    CheckCompressedPrefix { prefix: [u8; 6], len: usize },
    /// Reading a blank line (or invalid non-header line) between records.
    SkipBlankLine,
    /// Reading the remainder of a FASTA `>` header line.
    FastaHeader,
    /// At the start of a potential FASTA sequence line (or next `>` header).
    FastaSeqLineStart,
    /// Reading one FASTA sequence line into `record.seq[line_start..]`.
    FastaSeqLineBody { line_start: usize, cap: usize },
    /// Reading the remainder of a FASTQ `@` header line (line 1 of 4).
    FastqHeader,
    /// Waiting for the first byte of a FASTQ sequence line (line 2 of 4).
    FastqSeqStart,
    /// Reading a FASTQ sequence line (line 2 of 4).
    FastqSeqBody { cap: usize },
    /// Waiting for the first byte of a FASTQ `+` separator line (line 3 of 4).
    FastqSepStart,
    /// Reading a FASTQ `+` separator line (line 3 of 4).
    FastqSepBody { cap: usize },
    /// Waiting for the first byte of a FASTQ quality line (line 4 of 4).
    FastqQualStart,
    /// Reading a FASTQ quality line (line 4 of 4).
    FastqQualBody { cap: usize },
}

/// Push-based incremental FASTA/FASTQ decoder with bounded per-record memory.
///
/// Reuses one internal [`Record`] buffer across all emitted records so steady-state
/// streaming performs zero per-record heap allocations.
pub struct PushSeqDecoder {
    format: Format,
    limits: ReaderLimits,
    line: u64,
    records: u64,
    started: bool,
    failed: bool,
    finished: bool,
    state: State,
    record: Record,
    scratch: Vec<u8>,
}

impl PushSeqDecoder {
    /// Construct a push decoder for `format` using [`ReaderLimits::default`].
    pub fn new(format: Format) -> Self {
        Self::with_limits(format, ReaderLimits::default())
    }

    /// Construct a push decoder for `format` with explicit [`ReaderLimits`].
    pub fn with_limits(format: Format, limits: ReaderLimits) -> Self {
        let record = match format {
            Format::Fasta => Record::Fasta(FastaRecord::default()),
            Format::Fastq => Record::Fastq(FastqRecord::default()),
        };
        Self {
            format,
            limits,
            line: 0,
            records: 0,
            started: false,
            failed: false,
            finished: false,
            state: State::FindHeader,
            record,
            scratch: Vec::new(),
        }
    }

    /// Configured sequence format ([`Format::Fasta`] or [`Format::Fastq`]).
    #[inline]
    pub const fn format(&self) -> Format {
        self.format
    }

    /// Number of complete records emitted successfully so far.
    #[inline]
    pub const fn records_read(&self) -> u64 {
        self.records
    }

    fn err(&self, kind: ErrorKind, in_record: bool) -> Error {
        Error::new(kind, Some(self.line), in_record.then_some(self.records))
    }

    fn record_header_mut(&mut self) -> &mut Vec<u8> {
        match &mut self.record {
            Record::Fasta(r) => &mut r.header,
            Record::Fastq(r) => &mut r.header,
        }
    }

    fn record_seq_mut(&mut self) -> &mut Vec<u8> {
        match &mut self.record {
            Record::Fasta(r) => &mut r.seq,
            Record::Fastq(r) => &mut r.seq,
        }
    }

    fn fastq_record(&self) -> &FastqRecord {
        match &self.record {
            Record::Fastq(r) => r,
            Record::Fasta(_) => unreachable!("FASTQ state active on FASTA decoder"),
        }
    }

    fn fastq_record_mut(&mut self) -> &mut FastqRecord {
        match &mut self.record {
            Record::Fastq(r) => r,
            Record::Fasta(_) => unreachable!("FASTQ state active on FASTA decoder"),
        }
    }

    fn emit_record<E>(
        &mut self,
        on_record: &mut impl FnMut(&Record) -> Result<(), E>,
    ) -> Result<(), PushSeqError<E>> {
        on_record(&self.record).map_err(PushSeqError::Callback)?;
        self.records += 1;
        Ok(())
    }

    /// Push the next chunk of plain-text FASTA/FASTQ bytes, invoking `on_record`
    /// for each complete validated record discovered in the chunk.
    pub fn push<E>(
        &mut self,
        chunk: &[u8],
        on_record: &mut impl FnMut(&Record) -> Result<(), E>,
    ) -> Result<(), PushSeqError<E>> {
        if self.failed || self.finished {
            return Err(Error::new(ErrorKind::AfterError, None, None).into());
        }
        let result = self.push_inner(chunk, on_record);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn push_inner<E>(
        &mut self,
        mut input: &[u8],
        on_record: &mut impl FnMut(&Record) -> Result<(), E>,
    ) -> Result<(), PushSeqError<E>> {
        let max = self.limits.max_record_bytes;
        let marker = match self.format {
            Format::Fasta => b'>',
            Format::Fastq => b'@',
        };

        while !input.is_empty() {
            match &mut self.state {
                State::FindHeader => {
                    let b = input[0];
                    if b == marker {
                        self.started = true;
                        self.line += 1;
                        self.record.clear();
                        input = &input[1..];
                        self.state = match self.format {
                            Format::Fasta => State::FastaHeader,
                            Format::Fastq => State::FastqHeader,
                        };
                    } else if !self.started && !matches!(b, b'\n' | b'\r') {
                        self.state = State::CheckCompressedPrefix {
                            prefix: [0u8; 6],
                            len: 0,
                        };
                    } else {
                        self.line += 1;
                        self.scratch.clear();
                        self.state = State::SkipBlankLine;
                    }
                }

                State::CheckCompressedPrefix { prefix, len } => {
                    let need = 6 - *len;
                    let take = input.len().min(need);
                    prefix[*len..*len + take].copy_from_slice(&input[..take]);
                    *len += take;
                    input = &input[take..];
                    if *len == 6 {
                        self.line = 1;
                        if line::looks_compressed(prefix) {
                            return Err(
                                Error::new(ErrorKind::CompressedInput, Some(1), None).into()
                            );
                        }
                        return Err(self.err(ErrorKind::MissingHeader, false).into());
                    }
                }

                State::SkipBlankLine => {
                    match feed_line_segment(&mut input, &mut self.scratch, 0, max) {
                        LineStep::NeedMore => return Ok(()),
                        LineStep::TooLong => {
                            return Err(self.err(ErrorKind::MissingHeader, false).into());
                        }
                        LineStep::Complete => {
                            strip_trailing_cr(&mut self.scratch, 0);
                            self.started = true;
                            if !self.scratch.is_empty() {
                                return Err(self.err(ErrorKind::MissingHeader, false).into());
                            }
                            self.state = State::FindHeader;
                        }
                    }
                }

                State::FastaHeader => {
                    let header = self.record_header_mut();
                    match feed_line_segment(&mut input, header, 0, max) {
                        LineStep::NeedMore => return Ok(()),
                        LineStep::TooLong => {
                            return Err(self
                                .err(ErrorKind::RecordTooLarge { limit: max }, true)
                                .into());
                        }
                        LineStep::Complete => {
                            strip_trailing_cr(header, 0);
                            self.state = State::FastaSeqLineStart;
                        }
                    }
                }

                State::FastaSeqLineStart => {
                    let b = input[0];
                    if b == b'>' {
                        self.emit_record(on_record)?;
                        self.record.clear();
                        self.line += 1;
                        input = &input[1..];
                        self.state = State::FastaHeader;
                    } else if b == b';' {
                        self.line += 1;
                        return Err(self.err(ErrorKind::CommentLine, true).into());
                    } else {
                        self.line += 1;
                        let header_len = self.record.header().len();
                        let line_start = self.record.seq().len();
                        let cap = max.saturating_sub(header_len);
                        self.state = State::FastaSeqLineBody { line_start, cap };
                    }
                }

                State::FastaSeqLineBody { line_start, cap } => {
                    let line_start = *line_start;
                    let cap = *cap;
                    let seq = self.record_seq_mut();
                    match feed_line_segment(&mut input, seq, line_start, cap) {
                        LineStep::NeedMore => return Ok(()),
                        LineStep::TooLong => {
                            return Err(self
                                .err(ErrorKind::RecordTooLarge { limit: max }, true)
                                .into());
                        }
                        LineStep::Complete => {
                            strip_trailing_cr(seq, line_start);
                            if let Some(i) = line::first_non_graphic(&seq[line_start..]) {
                                let byte = seq[line_start + i];
                                return Err(self
                                    .err(
                                        ErrorKind::InvalidSequenceByte {
                                            byte,
                                            column: i + 1,
                                        },
                                        true,
                                    )
                                    .into());
                            }
                            self.state = State::FastaSeqLineStart;
                        }
                    }
                }

                State::FastqHeader => {
                    let header = self.record_header_mut();
                    match feed_line_segment(&mut input, header, 0, max) {
                        LineStep::NeedMore => return Ok(()),
                        LineStep::TooLong => {
                            return Err(self
                                .err(ErrorKind::RecordTooLarge { limit: max }, true)
                                .into());
                        }
                        LineStep::Complete => {
                            strip_trailing_cr(header, 0);
                            self.state = State::FastqSeqStart;
                        }
                    }
                }

                State::FastqSeqStart => {
                    self.line += 1;
                    let cap = max.saturating_sub(self.record.header().len());
                    self.state = State::FastqSeqBody { cap };
                }

                State::FastqSeqBody { cap } => {
                    let cap = *cap;
                    let seq = self.record_seq_mut();
                    match feed_line_segment(&mut input, seq, 0, cap) {
                        LineStep::NeedMore => return Ok(()),
                        LineStep::TooLong => {
                            return Err(self
                                .err(ErrorKind::RecordTooLarge { limit: max }, true)
                                .into());
                        }
                        LineStep::Complete => {
                            strip_trailing_cr(seq, 0);
                            if let Some(i) = line::first_non_graphic(seq) {
                                let byte = seq[i];
                                return Err(self
                                    .err(
                                        ErrorKind::InvalidSequenceByte {
                                            byte,
                                            column: i + 1,
                                        },
                                        true,
                                    )
                                    .into());
                            }
                            self.state = State::FastqSepStart;
                        }
                    }
                }

                State::FastqSepStart => {
                    self.line += 1;
                    self.scratch.clear();
                    let cap = self.record.header().len().saturating_add(2);
                    self.state = State::FastqSepBody { cap };
                }

                State::FastqSepBody { cap } => {
                    let cap = *cap;
                    match feed_line_segment(&mut input, &mut self.scratch, 0, cap) {
                        LineStep::NeedMore => return Ok(()),
                        LineStep::TooLong => {
                            return Err(self.err(ErrorKind::SeparatorMismatch, true).into());
                        }
                        LineStep::Complete => {
                            strip_trailing_cr(&mut self.scratch, 0);
                            self.validate_fastq_separator()?;
                            self.state = State::FastqQualStart;
                        }
                    }
                }

                State::FastqQualStart => {
                    self.line += 1;
                    let fq = self.fastq_record();
                    let cap = max
                        .saturating_sub(fq.header.len())
                        .saturating_sub(fq.seq.len());
                    self.state = State::FastqQualBody { cap };
                }

                State::FastqQualBody { cap } => {
                    let cap = *cap;
                    let qual = &mut self.fastq_record_mut().qual;
                    match feed_line_segment(&mut input, qual, 0, cap) {
                        LineStep::NeedMore => return Ok(()),
                        LineStep::TooLong => {
                            return Err(self
                                .err(ErrorKind::RecordTooLarge { limit: max }, true)
                                .into());
                        }
                        LineStep::Complete => {
                            strip_trailing_cr(qual, 0);
                            self.validate_fastq_qual()?;
                            self.emit_record(on_record)?;
                            self.record.clear();
                            self.state = State::FindHeader;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_fastq_separator(&self) -> Result<(), Error> {
        let header = self.record.header();
        match self.scratch.split_first() {
            Some((b'+', rest)) => {
                if !rest.is_empty() && rest != header {
                    return Err(self.err(ErrorKind::SeparatorMismatch, true));
                }
                Ok(())
            }
            _ => Err(self.err(ErrorKind::MissingSeparator, true)),
        }
    }

    fn validate_fastq_qual(&self) -> Result<(), Error> {
        let fq = self.fastq_record();
        if let Some(i) = line::first_non_graphic(&fq.qual) {
            let byte = fq.qual[i];
            return Err(self.err(
                ErrorKind::InvalidQualityByte {
                    byte,
                    column: i + 1,
                },
                true,
            ));
        }
        if fq.qual.len() != fq.seq.len() {
            return Err(self.err(
                ErrorKind::LengthMismatch {
                    sequence: fq.seq.len(),
                    quality: fq.qual.len(),
                },
                true,
            ));
        }
        Ok(())
    }

    /// Signal EOF on the input stream, flushing any final pending record or
    /// reporting truncation / validation errors.
    pub fn finish<E>(
        &mut self,
        on_record: &mut impl FnMut(&Record) -> Result<(), E>,
    ) -> Result<(), PushSeqError<E>> {
        if self.failed {
            return Err(Error::new(ErrorKind::AfterError, None, None).into());
        }
        if self.finished {
            return Ok(());
        }
        let result = self.finish_inner(on_record);
        if result.is_err() {
            self.failed = true;
        } else {
            self.finished = true;
        }
        result
    }

    fn finish_inner<E>(
        &mut self,
        on_record: &mut impl FnMut(&Record) -> Result<(), E>,
    ) -> Result<(), PushSeqError<E>> {
        match &self.state {
            State::FindHeader => Ok(()),

            State::CheckCompressedPrefix { prefix, len } => {
                let len = *len;
                let slice = &prefix[..len];
                self.line = 1;
                if line::looks_compressed(slice) {
                    return Err(Error::new(ErrorKind::CompressedInput, Some(1), None).into());
                }
                Err(self.err(ErrorKind::MissingHeader, false).into())
            }

            State::SkipBlankLine => {
                strip_trailing_cr(&mut self.scratch, 0);
                self.started = true;
                if !self.scratch.is_empty() {
                    return Err(self.err(ErrorKind::MissingHeader, false).into());
                }
                Ok(())
            }

            State::FastaHeader => {
                let header = self.record_header_mut();
                strip_trailing_cr(header, 0);
                self.emit_record(on_record)
            }

            State::FastaSeqLineStart => self.emit_record(on_record),

            State::FastaSeqLineBody { line_start, .. } => {
                let line_start = *line_start;
                let seq = self.record_seq_mut();
                strip_trailing_cr(seq, line_start);
                if let Some(i) = line::first_non_graphic(&seq[line_start..]) {
                    let byte = seq[line_start + i];
                    return Err(self
                        .err(
                            ErrorKind::InvalidSequenceByte {
                                byte,
                                column: i + 1,
                            },
                            true,
                        )
                        .into());
                }
                self.emit_record(on_record)
            }

            State::FastqHeader | State::FastqSeqStart => {
                self.line += 1;
                Err(self.err(ErrorKind::TruncatedRecord, true).into())
            }

            State::FastqSeqBody { .. } => {
                let seq = self.record_seq_mut();
                strip_trailing_cr(seq, 0);
                if let Some(i) = line::first_non_graphic(seq) {
                    let byte = seq[i];
                    return Err(self
                        .err(
                            ErrorKind::InvalidSequenceByte {
                                byte,
                                column: i + 1,
                            },
                            true,
                        )
                        .into());
                }
                self.line += 1;
                Err(self.err(ErrorKind::TruncatedRecord, true).into())
            }

            State::FastqSepStart => {
                self.line += 1;
                Err(self.err(ErrorKind::TruncatedRecord, true).into())
            }

            State::FastqSepBody { .. } => {
                strip_trailing_cr(&mut self.scratch, 0);
                self.validate_fastq_separator()?;
                self.line += 1;
                Err(self.err(ErrorKind::TruncatedRecord, true).into())
            }

            State::FastqQualStart => {
                self.line += 1;
                Err(self.err(ErrorKind::TruncatedRecord, true).into())
            }

            State::FastqQualBody { .. } => {
                let qual = &mut self.fastq_record_mut().qual;
                strip_trailing_cr(qual, 0);
                self.validate_fastq_qual()?;
                self.emit_record(on_record)
            }
        }
    }
}
