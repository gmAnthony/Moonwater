//! FASTQ reading.

use std::io::BufRead;

use crate::error::{Error, ErrorKind};
use crate::line::{self, Line, LineError};
use crate::record::{FastqRecord, FastqRecordRef};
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

    /// Construct a reader starting at explicit `initial_line` (0-based lines already consumed)
    /// and `initial_records` (0-based records already consumed), for deterministic chunk-parallel
    /// workers sharing exact line/record error attribution with sequential [`Self::read_record`].
    pub fn with_offsets(
        inner: R,
        limits: ReaderLimits,
        initial_line: u64,
        initial_records: u64,
    ) -> Self {
        FastqReader {
            inner,
            limits,
            line: initial_line,
            records: initial_records,
            started: true,
            failed: false,
            scratch: Vec::new(),
        }
    }

    /// Read a batch of complete 4-line FASTQ records into `out` (up to approximately
    /// `target_bytes`), returning `Ok(Some((initial_line, first_rec_idx, record_count)))`
    /// where `initial_line` and `first_rec_idx` can be passed straight to [`Self::with_offsets`].
    pub fn read_raw_chunk(
        &mut self,
        target_bytes: usize,
        out: &mut Vec<u8>,
    ) -> Result<Option<(u64, u64, u64)>, Error> {
        if self.failed {
            return Err(Error::new(ErrorKind::AfterError, None, None));
        }
        out.clear();
        let max = self.limits.max_record_bytes;
        let target = target_bytes.max(1);

        // Skip leading / inter-record blank lines with exact compressed-input detection.
        loop {
            let next = match line::peek(&mut self.inner) {
                Ok(n) => n,
                Err(e) => {
                    self.failed = true;
                    return Err(self.io_err(e, false));
                }
            };
            match next {
                None => return Ok(None),
                Some(b'@') => break,
                Some(_) => {}
            }
            if !self.started && !matches!(next, Some(b'\n' | b'\r')) {
                self.line = 1;
                let (prefix, n) = match line::read_prefix::<R, 6>(&mut self.inner) {
                    Ok(p) => p,
                    Err(e) => {
                        self.failed = true;
                        return Err(self.io_err(e, false));
                    }
                };
                self.failed = true;
                if line::looks_compressed(&prefix[..n]) {
                    return Err(Error::new(ErrorKind::CompressedInput, Some(1), None));
                }
                return Err(self.err(ErrorKind::MissingHeader, false));
            }
            self.line += 1;
            self.scratch.clear();
            match line::read_line(&mut self.inner, &mut self.scratch, max) {
                Ok(_) => {}
                Err(LineError::Io(e)) => {
                    self.failed = true;
                    return Err(self.io_err(e, false));
                }
                Err(LineError::TooLong) => {
                    self.failed = true;
                    return Err(self.err(ErrorKind::MissingHeader, false));
                }
            }
            self.started = true;
            if !self.scratch.is_empty() {
                self.failed = true;
                return Err(self.err(ErrorKind::MissingHeader, false));
            }
        }
        self.started = true;

        let initial_line = self.line;
        let first_rec_idx = self.records;
        let mut count: u64 = 0;

        // Fast path: scan complete 4-line records directly inside `fill_buf()`.
        while out.len() < target {
            let buf = match line::fill(&mut self.inner) {
                Ok(b) => b,
                Err(e) => {
                    if count > 0 {
                        return Ok(Some((initial_line, first_rec_idx, count)));
                    }
                    self.failed = true;
                    return Err(self.io_err(e, false));
                }
            };
            if buf.is_empty() {
                break;
            }
            let mut pos = 0usize;
            let mut took_any = false;
            while pos < buf.len() && out.len() + pos < target {
                if buf[pos] != b'@' {
                    break;
                }
                // Find 4 newlines inside `buf[pos..]`.
                let Some(rel1) = line::find_newline(&buf[pos..]) else {
                    break;
                };
                let l2 = pos + rel1 + 1;
                let Some(rel2) = line::find_newline(&buf[l2..]) else {
                    break;
                };
                let l3 = l2 + rel2 + 1;
                let l4 = if buf.get(l3) == Some(&b'+') && buf.get(l3 + 1) == Some(&b'\n') {
                    l3 + 2
                } else {
                    let Some(rel3) = line::find_newline(&buf[l3..]) else {
                        break;
                    };
                    l3 + rel3 + 1
                };
                let Some(rel4) = line::find_newline(&buf[l4..]) else {
                    break;
                };
                pos = l4 + rel4 + 1;
                self.line += 4;
                self.records += 1;
                count += 1;
                took_any = true;
            }
            if took_any {
                out.extend_from_slice(&buf[..pos]);
                self.inner.consume(pos);
                continue;
            }
            if count > 0 {
                // Next record spans buffer refill or starts with a blank/malformed line;
                // flush accumulated chunk now so next call handles it cleanly.
                break;
            }

            // Slow path (`count == 0`): copy 1 full 4-line record across buffer refills.
            let line_cap = max.saturating_add(4);
            let mut lines_copied = 0u64;
            for line_idx in 0..4 {
                self.scratch.clear();
                match line::read_line(&mut self.inner, &mut self.scratch, line_cap) {
                    Ok(Line::Read) => {
                        out.extend_from_slice(&self.scratch);
                        out.push(b'\n');
                        lines_copied += 1;
                    }
                    Ok(Line::Eof) => break,
                    Err(LineError::Io(e)) => {
                        self.failed = true;
                        return Err(self.io_err(e, true));
                    }
                    Err(LineError::TooLong) => {
                        // Emit a line strictly longer than `line_cap` so the worker reports
                        // exact `RecordTooLarge` (or `SeparatorMismatch` on line 3) at the
                        // exact line & record instead of `TruncatedRecord`.
                        let mut emitted = 0usize;
                        if self.scratch.is_empty() {
                            if line_idx == 0 {
                                out.push(b'@');
                                emitted = 1;
                            } else if line_idx == 2 {
                                out.push(b'+');
                                emitted = 1;
                            }
                        } else {
                            out.extend_from_slice(&self.scratch);
                            emitted = self.scratch.len();
                        }
                        let pad = line_cap.saturating_add(1).saturating_sub(emitted);
                        if pad > 0 {
                            out.resize(out.len() + pad, b'A');
                        }
                        out.push(b'\n');
                        self.failed = true;
                        lines_copied += 1;
                        break;
                    }
                }
            }
            self.line += lines_copied;
            self.records += 1;
            count += 1;
            break;
        }

        if count == 0 {
            Ok(None)
        } else {
            Ok(Some((initial_line, first_rec_idx, count)))
        }
    }

    /// Stream all remaining FASTQ records as zero-copy [`FastqRecordRef`] slices
    /// when records fit inside the underlying `BufRead` buffer, falling back to
    /// an internal reusable [`FastqRecord`] only for boundary-straddling, CRLF,
    /// blank-line, or edge-case records.
    ///
    /// Preserves exact validation, record counts, line numbers, sticky error
    /// state, and error diagnostics identical to [`Self::read_record`].
    pub fn try_for_each_record<E: From<Error>>(
        &mut self,
        mut f: impl FnMut(FastqRecordRef<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        if self.failed {
            return Err(E::from(Error::new(ErrorKind::AfterError, None, None)));
        }
        let max = self.limits.max_record_bytes;
        let mut boundary_rec = FastqRecord::default();
        loop {
            let (buf_len, consumed, cb_err) = {
                let buf = match line::fill(&mut self.inner) {
                    Ok(b) => b,
                    Err(e) => {
                        self.failed = true;
                        return Err(E::from(self.io_err(e, false)));
                    }
                };
                if buf.is_empty() {
                    return Ok(());
                }
                let mut pos = 0usize;
                let mut err: Option<E> = None;
                while pos < buf.len() {
                    let Some((rec_ref, len)) = try_parse_fastq_in_buf(&buf[pos..], max) else {
                        break;
                    };
                    pos += len;
                    self.started = true;
                    self.line += 4;
                    self.records += 1;
                    if let Err(e) = f(rec_ref) {
                        err = Some(e);
                        break;
                    }
                }
                (buf.len(), pos, err)
            };
            if consumed > 0 {
                self.inner.consume(consumed);
            }
            if let Some(e) = cb_err {
                return Err(e);
            }
            if consumed == buf_len {
                continue;
            }
            let result = self.read_inner(&mut boundary_rec);
            match result {
                Ok(true) => {
                    self.records += 1;
                    f(boundary_rec.as_ref())?;
                }
                Ok(false) => return Ok(()),
                Err(e) => {
                    self.failed = true;
                    return Err(E::from(e));
                }
            }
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
        let fast_consumed = match line::fill(&mut self.inner) {
            Ok(buf) => {
                if let Some((rec_ref, consumed)) =
                    try_parse_fastq_in_buf(buf, self.limits.max_record_bytes)
                {
                    record.clear();
                    record.header.extend_from_slice(rec_ref.header);
                    record.seq.extend_from_slice(rec_ref.seq);
                    record.qual.extend_from_slice(rec_ref.qual);
                    Some(consumed)
                } else {
                    None
                }
            }
            Err(e) => {
                self.failed = true;
                return Err(self.io_err(e, false));
            }
        };
        if let Some(consumed) = fast_consumed {
            self.inner.consume(consumed);
            self.started = true;
            self.line += 4;
            self.records += 1;
            return Ok(true);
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

/// Fast-path parser for one LF-delimited, valid FASTQ record completely
/// contained within `buf`.
///
/// Returns `Some((record_ref, consumed_bytes))` only when every validity,
/// separator, length, and `max_record_bytes` invariant holds identically to
/// `FastqReader::read_inner`. Returns `None` on any buffer boundary, CRLF,
/// blank line, or malformed/oversized record so callers fall back to the
/// slow path with exact error diagnostics.
#[inline]
fn try_parse_fastq_in_buf(buf: &[u8], max: usize) -> Option<(FastqRecordRef<'_>, usize)> {
    if *buf.first()? != b'@' {
        return None;
    }

    // Line 1: header after `@` up to `\n`.
    let after_at = &buf[1..];
    let nl1 = line::find_newline(after_at)?;
    let header = &after_at[..nl1];
    if header.last() == Some(&b'\r') || header.len() > max {
        return None;
    }

    // Line 2: sequence up to `\n`.
    let l2_start = 1 + nl1 + 1;
    let rem2 = buf.get(l2_start..)?;
    let nl2 = line::find_newline(rem2)?;
    let seq = &rem2[..nl2];
    if seq.last() == Some(&b'\r') {
        return None;
    }
    let header_plus_seq = header.len().checked_add(seq.len())?;
    if header_plus_seq > max {
        return None;
    }
    if line::first_non_graphic(seq).is_some() {
        return None;
    }

    // Line 3: `+` or `+<header>` followed by `\n`.
    let l3_start = l2_start + nl2 + 1;
    let rem3 = buf.get(l3_start..)?;
    if *rem3.first()? != b'+' {
        return None;
    }
    let l4_start = if rem3.get(1) == Some(&b'\n') {
        l3_start + 2
    } else {
        let sep_end = 1usize.checked_add(header.len())?;
        if rem3.get(sep_end) != Some(&b'\n') {
            return None;
        }
        if &rem3[1..sep_end] != header {
            return None;
        }
        l3_start + sep_end + 1
    };

    // Line 4: quality of exact length `seq.len()`, terminated by `\n`.
    // Because `first_non_graphic(qual)` rejects `\n` (0x0A) and `\r` (0x0D),
    // verifying `buf[l4_start + seq.len()] == b'\n'` and `first_non_graphic(qual).is_none()`
    // guarantees `l4_start + seq.len()` is the first `\n` on line 4, no `\r` is
    // present, `qual.len() == seq.len()`, and every byte is printable ASCII.
    let total_bytes = header_plus_seq.checked_add(seq.len())?;
    if total_bytes > max {
        return None;
    }
    let qual_end = l4_start.checked_add(seq.len())?;
    if *buf.get(qual_end)? != b'\n' {
        return None;
    }
    let qual = &buf[l4_start..qual_end];
    if line::first_non_graphic(qual).is_some() {
        return None;
    }

    Some((FastqRecordRef { header, seq, qual }, qual_end + 1))
}
