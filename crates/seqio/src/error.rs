use std::fmt;
use std::io;

/// What went wrong. Each variant is a distinct, documented rejection rule.
///
/// The enum is `non_exhaustive` so new rules can be added in a minor release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The underlying reader or writer failed. [`Error::io_error`] holds the cause.
    Io,
    /// The input starts with a gzip, bzip2, xz, or zstd signature. This crate reads
    /// plain text only; decompress before reading.
    CompressedInput,
    /// A record does not start where one must. FASTA expects `>`; FASTQ expects `@`.
    MissingHeader,
    /// A FASTA line starts with `;`. Old-style comment lines are not supported.
    CommentLine,
    /// A sequence byte is outside printable ASCII (`0x21..=0x7E`).
    /// `column` is 1-based within the line.
    InvalidSequenceByte { byte: u8, column: usize },
    /// A quality byte is outside printable ASCII (`0x21..=0x7E`).
    /// `column` is 1-based within the line.
    InvalidQualityByte { byte: u8, column: usize },
    /// A header contains a line break. Only writers report this.
    InvalidHeader,
    /// A FASTQ record ended before its sequence, `+` line, and quality line were all read.
    TruncatedRecord,
    /// The third line of a FASTQ record does not start with `+`.
    MissingSeparator,
    /// The FASTQ `+` line repeats a name that differs from the `@` header.
    SeparatorMismatch,
    /// The FASTQ sequence and quality lengths differ.
    LengthMismatch { sequence: usize, quality: usize },
    /// The record's stored bytes would exceed [`crate::ReaderLimits::max_record_bytes`].
    /// The record is rejected, never truncated.
    RecordTooLarge { limit: usize },
    /// The reader already returned an error. Its position is no longer meaningful,
    /// so it refuses to continue.
    AfterError,
}

/// A structured error with the position where it was detected.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    line: Option<u64>,
    record: Option<u64>,
    io: Option<io::Error>,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind, line: Option<u64>, record: Option<u64>) -> Self {
        Error {
            kind,
            line,
            record,
            io: None,
        }
    }

    pub(crate) fn io(err: io::Error, line: Option<u64>, record: Option<u64>) -> Self {
        Error {
            kind: ErrorKind::Io,
            line,
            record,
            io: Some(err),
        }
    }

    /// The rejection rule that fired.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// 1-based input line number, for reader errors that have one.
    pub fn line(&self) -> Option<u64> {
        self.line
    }

    /// 0-based index of the record being read or written, once a record has started.
    pub fn record_index(&self) -> Option<u64> {
        self.record
    }

    /// The I/O error behind an [`ErrorKind::Io`] error.
    pub fn io_error(&self) -> Option<&io::Error> {
        self.io.as_ref()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ErrorKind::Io => match &self.io {
                Some(e) => write!(f, "I/O error: {e}")?,
                None => f.write_str("I/O error")?,
            },
            ErrorKind::CompressedInput => f.write_str(
                "input is compressed (gzip, bzip2, xz, or zstd signature); decompress it first",
            )?,
            ErrorKind::MissingHeader => f.write_str("expected a record header")?,
            ErrorKind::CommentLine => {
                f.write_str("FASTA comment lines starting with ';' are not supported")?
            }
            ErrorKind::InvalidSequenceByte { byte, column } => write!(
                f,
                "sequence byte 0x{byte:02x} at column {column} is not printable ASCII"
            )?,
            ErrorKind::InvalidQualityByte { byte, column } => write!(
                f,
                "quality byte 0x{byte:02x} at column {column} is not printable ASCII"
            )?,
            ErrorKind::InvalidHeader => f.write_str("header contains a line break")?,
            ErrorKind::TruncatedRecord => f.write_str("FASTQ record is truncated")?,
            ErrorKind::MissingSeparator => f.write_str("expected a FASTQ '+' line")?,
            ErrorKind::SeparatorMismatch => {
                f.write_str("FASTQ '+' line names a different record than the '@' header")?
            }
            ErrorKind::LengthMismatch { sequence, quality } => write!(
                f,
                "FASTQ sequence has {sequence} bytes but quality has {quality}"
            )?,
            ErrorKind::RecordTooLarge { limit } => {
                write!(f, "record exceeds the {limit}-byte limit")?
            }
            ErrorKind::AfterError => f.write_str("reader already failed; no further records")?,
        }
        if let Some(line) = self.line {
            write!(f, " (line {line})")?;
        }
        if let Some(record) = self.record {
            write!(f, " (record {record})")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.io
            .as_ref()
            .map(|e| e as &(dyn std::error::Error + 'static))
    }
}
