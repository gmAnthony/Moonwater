use std::fmt;
use std::io;

/// What went wrong while reading or writing plain-text BED3+ data.
///
/// Each variant corresponds to an explicit, documented rejection rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Underlying reader or writer I/O error. [`Error::io_error`] holds the cause.
    Io,
    /// Input starts with a gzip, bzip2, xz, or zstd signature. Plain text only;
    /// decompress before reading.
    CompressedInput,
    /// Interval line has fewer than 3 tab-separated columns.
    TooFewFields { found: usize },
    /// Chromosome name (column 1) is empty or contains whitespace or non-printable ASCII.
    InvalidChrom,
    /// Start coordinate (column 2) is not a valid unsigned ASCII `u64` integer.
    InvalidStart,
    /// End coordinate (column 3) is not a valid unsigned ASCII `u64` integer.
    InvalidEnd,
    /// Interval violates strict 0-based half-open `[start, end)` semantics (`start >= end`).
    EmptyOrInvertedInterval { start: u64, end: u64 },
    /// Input line exceeded [`crate::Limits::max_line_bytes`]. Rejected, never truncated.
    LineTooLong { limit: usize },
    /// Interval record count exceeded [`crate::Limits::max_records`]. Rejected, never truncated.
    TooManyRecords { limit: usize },
    /// Reader already returned an error and refuses to continue.
    AfterError,
    /// Writer was asked to emit an invalid BED3 record (invalid `chrom` or `start >= end`).
    InvalidWrite,
}

/// Structured error with the 1-based line number and 0-based record index where detected.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    line: Option<u64>,
    record: Option<u64>,
    io: Option<io::Error>,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind, line: Option<u64>, record: Option<u64>) -> Self {
        Self {
            kind,
            line,
            record,
            io: None,
        }
    }

    pub(crate) fn io(err: io::Error, line: Option<u64>, record: Option<u64>) -> Self {
        Self {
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

    /// 1-based input line number, when applicable.
    pub fn line(&self) -> Option<u64> {
        self.line
    }

    /// 0-based index of the interval record being read, when applicable.
    pub fn record_index(&self) -> Option<u64> {
        self.record
    }

    /// Underlying `std::io::Error` for [`ErrorKind::Io`].
    pub fn io_error(&self) -> Option<&io::Error> {
        self.io.as_ref()
    }

    /// Returns `true` when the failure was caused by an execution limit rather than malformed input.
    pub fn is_limit(&self) -> bool {
        matches!(
            self.kind,
            ErrorKind::LineTooLong { .. } | ErrorKind::TooManyRecords { .. }
        )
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
            ErrorKind::TooFewFields { found } => write!(
                f,
                "BED interval line must have at least 3 tab-separated fields, found {found}"
            )?,
            ErrorKind::InvalidChrom => f.write_str(
                "chromosome name must be non-empty printable ASCII without whitespace (0x21..=0x7E)",
            )?,
            ErrorKind::InvalidStart => {
                f.write_str("BED start coordinate must be an unsigned ASCII u64 integer")?
            }
            ErrorKind::InvalidEnd => {
                f.write_str("BED end coordinate must be an unsigned ASCII u64 integer")?
            }
            ErrorKind::EmptyOrInvertedInterval { start, end } => write!(
                f,
                "BED interval [{start}, {end}) is empty or inverted; strict 0-based half-open requires start < end"
            )?,
            ErrorKind::LineTooLong { limit } => {
                write!(f, "input line exceeds the {limit}-byte limit")?
            }
            ErrorKind::TooManyRecords { limit } => {
                write!(f, "BED interval count exceeds the {limit}-record limit")?
            }
            ErrorKind::AfterError => f.write_str("reader already failed; no further records")?,
            ErrorKind::InvalidWrite => {
                f.write_str("cannot write invalid BED3 record (invalid chrom or start >= end)")?
            }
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
