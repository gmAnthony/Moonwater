use std::fmt;
use std::io;

/// What went wrong while reading plain-text GFF3 or GTF data.
///
/// Each variant corresponds to an explicit, documented rejection rule.
/// Error messages are PHI-safe: they report structural rule violations and
/// positions without echoing raw unvalidated field values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Underlying reader I/O error. [`Error::io_error`] holds the cause.
    Io,
    /// Input starts with a gzip, bzip2, xz, or zstd signature. Plain text only;
    /// decompress before reading.
    CompressedInput,
    /// Feature line has fewer than 9 tab-separated columns.
    TooFewFields { found: usize },
    /// Feature line has more than 9 tab-separated columns.
    TooManyFields { found: usize },
    /// `seqid` (column 1) is empty or contains whitespace or non-printable ASCII.
    InvalidSeqid,
    /// `source` (column 2) is empty or contains control or non-ASCII characters.
    InvalidSource,
    /// `feature_type` (column 3) is empty or contains control or non-ASCII characters.
    InvalidFeatureType,
    /// `start` (column 4) is not a valid unsigned ASCII `u64` integer.
    InvalidStart,
    /// `end` (column 5) is not a valid unsigned ASCII `u64` integer.
    InvalidEnd,
    /// Coordinates violate strict 1-based closed `[start, end]` semantics (`start == 0` or `start > end`).
    InvalidInterval { start: u64, end: u64 },
    /// `score` (column 6) is neither `.` nor a finite ASCII decimal/scientific float.
    InvalidScore,
    /// `strand` (column 7) is not one of `+`, `-`, `.`, `?`.
    InvalidStrand,
    /// `phase` (column 8) is not one of `0`, `1`, `2`, `.`.
    InvalidPhase,
    /// `attributes` (column 9) is not valid UTF-8 or contains ASCII control characters.
    InvalidAttributes,
    /// Input line exceeded [`crate::Limits::max_line_bytes`]. Rejected, never truncated.
    LineTooLong { limit: usize },
    /// Feature record count exceeded [`crate::Limits::max_records`]. Rejected, never truncated.
    TooManyRecords { limit: usize },
    /// Reader already returned an error and refuses to continue.
    AfterError,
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

    /// 0-based index of the feature record being read, when applicable.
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
                "GFF/GTF feature line must have exactly 9 tab-separated fields, found {found}"
            )?,
            ErrorKind::TooManyFields { found } => write!(
                f,
                "GFF/GTF feature line must have exactly 9 tab-separated fields, found {found}"
            )?,
            ErrorKind::InvalidSeqid => f.write_str(
                "GFF/GTF seqid (column 1) must be non-empty printable ASCII without whitespace (0x21..=0x7E)",
            )?,
            ErrorKind::InvalidSource => f.write_str(
                "GFF/GTF source (column 2) must be non-empty printable ASCII without tabs or control characters",
            )?,
            ErrorKind::InvalidFeatureType => f.write_str(
                "GFF/GTF feature type (column 3) must be non-empty printable ASCII without tabs or control characters",
            )?,
            ErrorKind::InvalidStart => {
                f.write_str("GFF/GTF start coordinate (column 4) must be an unsigned ASCII u64 integer")?
            }
            ErrorKind::InvalidEnd => {
                f.write_str("GFF/GTF end coordinate (column 5) must be an unsigned ASCII u64 integer")?
            }
            ErrorKind::InvalidInterval { start, end } => write!(
                f,
                "GFF/GTF interval [{start}, {end}] is invalid; strict 1-based closed requires 1 <= start <= end"
            )?,
            ErrorKind::InvalidScore => f.write_str(
                "GFF/GTF score (column 6) must be `.` or a finite ASCII decimal/scientific float",
            )?,
            ErrorKind::InvalidStrand => {
                f.write_str("GFF/GTF strand (column 7) must be one of `+`, `-`, `.`, or `?`")?
            }
            ErrorKind::InvalidPhase => {
                f.write_str("GFF/GTF phase (column 8) must be one of `0`, `1`, `2`, or `.`")?
            }
            ErrorKind::InvalidAttributes => f.write_str(
                "GFF/GTF attributes (column 9) must be valid UTF-8 without ASCII control characters",
            )?,
            ErrorKind::LineTooLong { limit } => {
                write!(f, "input line exceeds the {limit}-byte limit")?
            }
            ErrorKind::TooManyRecords { limit } => {
                write!(f, "GFF/GTF record count exceeds the {limit}-record limit")?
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
