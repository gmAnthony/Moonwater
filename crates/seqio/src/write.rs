//! FASTA and FASTQ writing.
//!
//! Writers validate each record before writing any of its bytes, so a rejected
//! record leaves no partial output. Output always uses `\n` line breaks and
//! ends every line, including the last, with one.

use std::io::{self, Write};
use std::num::NonZeroUsize;

use crate::error::{Error, ErrorKind};
use crate::line::first_non_graphic;
use crate::record::{FastaRecord, FastqRecord};

/// How FASTA sequence lines are wrapped. There is no default; callers choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineWidth {
    /// Each sequence on a single line.
    Unwrapped,
    /// At most this many bytes per sequence line. Only the last line of a
    /// record may be shorter. An empty sequence writes no sequence line.
    Wrap(NonZeroUsize),
}

fn check_header(header: &[u8], record: u64) -> Result<(), Error> {
    if header.iter().any(|&b| b == b'\n' || b == b'\r') {
        return Err(Error::new(ErrorKind::InvalidHeader, None, Some(record)));
    }
    Ok(())
}

fn check_seq(seq: &[u8], record: u64) -> Result<(), Error> {
    match first_non_graphic(seq) {
        Some(i) => Err(Error::new(
            ErrorKind::InvalidSequenceByte {
                byte: seq[i],
                column: i + 1,
            },
            None,
            Some(record),
        )),
        None => Ok(()),
    }
}

/// Streaming FASTA writer.
pub struct FastaWriter<W> {
    inner: W,
    width: LineWidth,
    records: u64,
}

impl<W: Write> FastaWriter<W> {
    pub fn new(inner: W, width: LineWidth) -> Self {
        FastaWriter {
            inner,
            width,
            records: 0,
        }
    }

    /// Validate and write one record.
    ///
    /// Rejects a header containing `\n` or `\r` and any sequence byte outside
    /// printable ASCII, so everything written reads back unchanged.
    pub fn write_record(&mut self, header: &[u8], seq: &[u8]) -> Result<(), Error> {
        let index = self.records;
        check_header(header, index)?;
        check_seq(seq, index)?;
        self.emit(header, seq)
            .map_err(|e| Error::io(e, None, Some(index)))?;
        self.records += 1;
        Ok(())
    }

    pub fn write(&mut self, record: &FastaRecord) -> Result<(), Error> {
        self.write_record(&record.header, &record.seq)
    }

    fn emit(&mut self, header: &[u8], seq: &[u8]) -> io::Result<()> {
        let w = &mut self.inner;
        w.write_all(b">")?;
        w.write_all(header)?;
        w.write_all(b"\n")?;
        if seq.is_empty() {
            return Ok(());
        }
        match self.width {
            LineWidth::Unwrapped => {
                w.write_all(seq)?;
                w.write_all(b"\n")?;
            }
            LineWidth::Wrap(n) => {
                for chunk in seq.chunks(n.get()) {
                    w.write_all(chunk)?;
                    w.write_all(b"\n")?;
                }
            }
        }
        Ok(())
    }

    /// Number of records written so far.
    pub fn records_written(&self) -> u64 {
        self.records
    }

    pub fn flush(&mut self) -> Result<(), Error> {
        self.inner.flush().map_err(|e| Error::io(e, None, None))
    }

    pub fn get_ref(&self) -> &W {
        &self.inner
    }

    /// Return the inner writer without flushing it.
    pub fn into_inner(self) -> W {
        self.inner
    }
}

/// Streaming FASTQ writer. Always writes the four-line layout with a bare `+`.
pub struct FastqWriter<W> {
    inner: W,
    records: u64,
}

impl<W: Write> FastqWriter<W> {
    pub fn new(inner: W) -> Self {
        FastqWriter { inner, records: 0 }
    }

    /// Validate and write one record.
    ///
    /// Rejects a header containing `\n` or `\r`, sequence or quality bytes
    /// outside printable ASCII, and unequal sequence and quality lengths.
    pub fn write_record(&mut self, header: &[u8], seq: &[u8], qual: &[u8]) -> Result<(), Error> {
        let index = self.records;
        check_header(header, index)?;
        check_seq(seq, index)?;
        if let Some(i) = first_non_graphic(qual) {
            return Err(Error::new(
                ErrorKind::InvalidQualityByte {
                    byte: qual[i],
                    column: i + 1,
                },
                None,
                Some(index),
            ));
        }
        if seq.len() != qual.len() {
            return Err(Error::new(
                ErrorKind::LengthMismatch {
                    sequence: seq.len(),
                    quality: qual.len(),
                },
                None,
                Some(index),
            ));
        }
        let w = &mut self.inner;
        let result = (|| {
            w.write_all(b"@")?;
            w.write_all(header)?;
            w.write_all(b"\n")?;
            w.write_all(seq)?;
            w.write_all(b"\n+\n")?;
            w.write_all(qual)?;
            w.write_all(b"\n")
        })();
        result.map_err(|e| Error::io(e, None, Some(index)))?;
        self.records += 1;
        Ok(())
    }

    pub fn write(&mut self, record: &FastqRecord) -> Result<(), Error> {
        self.write_record(&record.header, &record.seq, &record.qual)
    }

    /// Number of records written so far.
    pub fn records_written(&self) -> u64 {
        self.records
    }

    pub fn flush(&mut self) -> Result<(), Error> {
        self.inner.flush().map_err(|e| Error::io(e, None, None))
    }

    pub fn get_ref(&self) -> &W {
        &self.inner
    }

    /// Return the inner writer without flushing it.
    pub fn into_inner(self) -> W {
        self.inner
    }
}
