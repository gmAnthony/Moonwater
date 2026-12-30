use std::fmt;
use std::io;

/// What went wrong while reading plain-text VCF 4.x data.
///
/// Each variant corresponds to an explicit, documented rejection rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Underlying reader I/O error. [`Error::io_error`] holds the cause.
    Io,
    /// Input starts with a gzip, bzip2, xz, or zstd signature. Plain text only;
    /// decompress before reading.
    CompressedInput,
    /// Input is 0 bytes. Valid VCF 4.x requires `##fileformat=` and `#CHROM` headers.
    EmptyInput,
    /// First non-empty line is not a valid `##fileformat=VCFv...` meta-information line.
    MissingFileFormat,
    /// Missing `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO` column header line.
    MissingHeader,
    /// Malformed `#CHROM` header line (wrong fixed columns, non-`FORMAT` 9th column,
    /// invalid sample name, or unexpected `#` header line in the data body).
    InvalidHeader,
    /// Unexpected blank line inside the VCF header or data body.
    EmptyLine,
    /// Data line has fewer than 8 tab-separated columns.
    TooFewFields { found: usize },
    /// Data line column count does not match the `#CHROM` header column count.
    ColumnCountMismatch { expected: usize, found: usize },
    /// Chromosome name (column 1) is empty or contains whitespace or non-printable ASCII.
    InvalidChrom,
    /// Position (column 2) is not a positive unsigned ASCII `u64` integer (`>= 1`).
    InvalidPos,
    /// Variant identifier field (column 3) is empty or contains whitespace or non-printable ASCII.
    InvalidId,
    /// Reference allele (column 4) is empty or contains whitespace or non-printable ASCII.
    InvalidRef,
    /// Alternate allele field (column 5) is empty, contains whitespace or non-printable ASCII,
    /// or contains an empty comma-separated allele.
    InvalidAlt,
    /// Quality field (column 6) is empty or contains whitespace or non-printable ASCII.
    InvalidQual,
    /// Filter field (column 7) is empty or contains whitespace or non-printable ASCII.
    InvalidFilter,
    /// INFO, FORMAT, or sample column is empty or contains invalid control/non-token bytes.
    InvalidField,
    /// Input line exceeded [`crate::Limits::max_line_bytes`]. Rejected, never truncated.
    LineTooLong { limit: usize },
    /// Variant record count exceeded [`crate::Limits::max_records`]. Rejected, never truncated.
    TooManyRecords { limit: usize },
    /// VCF header exceeded [`crate::Limits::max_header_bytes`] or [`crate::Limits::max_header_lines`].
    HeaderTooLarge { limit: usize },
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

    /// 0-based index of the variant record being read, when applicable.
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
            ErrorKind::LineTooLong { .. }
                | ErrorKind::TooManyRecords { .. }
                | ErrorKind::HeaderTooLarge { .. }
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
            ErrorKind::EmptyInput => f.write_str(
                "empty input; valid VCF 4.x requires ##fileformat= and #CHROM header lines",
            )?,
            ErrorKind::MissingFileFormat => f.write_str(
                "first non-empty line must be a valid ##fileformat=VCFv... meta-information line",
            )?,
            ErrorKind::MissingHeader => f.write_str(
                "missing required #CHROM\\tPOS\\tID\\tREF\\tALT\\tQUAL\\tFILTER\\tINFO column header line",
            )?,
            ErrorKind::InvalidHeader => {
                f.write_str("malformed VCF header or unexpected '#' header line in data body")?
            }
            ErrorKind::EmptyLine => f.write_str("unexpected empty line in VCF input")?,
            ErrorKind::TooFewFields { found } => write!(
                f,
                "VCF data line must have at least 8 tab-separated fields, found {found}"
            )?,
            ErrorKind::ColumnCountMismatch { expected, found } => write!(
                f,
                "VCF data line has {found} tab-separated columns, but #CHROM header declares {expected}"
            )?,
            ErrorKind::InvalidChrom => f.write_str(
                "VCF CHROM field must be non-empty printable ASCII without whitespace (0x21..=0x7E)",
            )?,
            ErrorKind::InvalidPos => {
                f.write_str("VCF POS field must be a positive unsigned ASCII u64 integer (>= 1)")?
            }
            ErrorKind::InvalidId => f.write_str(
                "VCF ID field must be non-empty printable ASCII without whitespace (0x21..=0x7E)",
            )?,
            ErrorKind::InvalidRef => f.write_str(
                "VCF REF field must be non-empty printable ASCII without whitespace (0x21..=0x7E)",
            )?,
            ErrorKind::InvalidAlt => f.write_str(
                "VCF ALT field must be non-empty printable ASCII without whitespace or empty comma-separated alleles",
            )?,
            ErrorKind::InvalidQual => f.write_str(
                "VCF QUAL field must be non-empty printable ASCII without whitespace (0x21..=0x7E)",
            )?,
            ErrorKind::InvalidFilter => f.write_str(
                "VCF FILTER field must be non-empty printable ASCII without whitespace (0x21..=0x7E)",
            )?,
            ErrorKind::InvalidField => f.write_str(
                "VCF INFO, FORMAT, or sample field is empty or contains invalid control bytes",
            )?,
            ErrorKind::LineTooLong { limit } => {
                write!(f, "input line exceeds the {limit}-byte limit")?
            }
            ErrorKind::TooManyRecords { limit } => {
                write!(f, "VCF record count exceeds the {limit}-record limit")?
            }
            ErrorKind::HeaderTooLarge { limit } => {
                write!(f, "VCF header exceeds the {limit}-byte or line limit")?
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
