//! Structured PHI-safe error types for `moonwater-bamio`.
//!
//! Error messages never echo read names (`QNAME`), biological sequences (`SEQ`),
//! quality scores (`QUAL`), SAM header lines, reference names, or auxiliary tag
//! payloads (Constitution Article 3, ADR-0010).

use std::fmt;
use std::io;

/// Structured PHI-safe error returned by [`crate::BamReader`] and
/// [`crate::BamRecordBuf`] operations.
#[derive(Debug)]
pub enum BamError {
    /// Empty input, plain-text SAM, CRAM, non-gzip bytes, or invalid `BAM\x01` magic.
    InvalidBamMagic(String),
    /// Corrupt DEFLATE payload, CRC32/ISIZE mismatch, truncated gzip member, or trailing garbage.
    InvalidGzip(String),
    /// Trailing 28-byte SAMv1 §4.1.2 BGZF EOF block missing while `require_bgzf_eof == true`.
    MissingBgzfEof,
    /// Unexpected EOF while reading the BAM header.
    TruncatedBamHeader(String),
    /// Malformed reference sequence name in the BAM header dictionary.
    InvalidRefName(String),
    /// Unexpected EOF while reading a BAM alignment record.
    TruncatedBamRecord { record: u64 },
    /// Malformed BAM alignment record framing (`block_size < 32` or variable-section bounds mismatch).
    InvalidRecordFraming { record: u64, message: String },
    /// Malformed BAM read name (`l_read_name == 0` or missing trailing NUL byte).
    InvalidReadName { record: u64, message: String },
    /// Out-of-range `ref_id` or `next_ref_id` (`< -1` or `>= n_ref`).
    InvalidRefId {
        record: u64,
        field: &'static str,
        value: i32,
        reference_count: u32,
    },
    /// Unknown CIGAR operation code `> 8`.
    InvalidCigarOp { record: u64, op: u32 },
    /// Malformed SAMv1 §4.2.4 auxiliary tag framing.
    InvalidAuxData { record: u64 },
    /// Decompressed byte stream exceeded [`crate::Limits::max_decompressed_bytes`].
    DecompressedTooLarge { limit: u64 },
    /// BAM header SAM text (`l_text`) exceeded [`crate::Limits::max_header_text_bytes`].
    HeaderTextTooLarge { limit: usize },
    /// BAM header reference count (`n_ref`) exceeded [`crate::Limits::max_references`].
    TooManyReferences { limit: u32 },
    /// BAM header reference name length (`l_name`) exceeded [`crate::Limits::max_ref_name_bytes`].
    RefNameTooLong { limit: usize },
    /// Exact integer counter or index overflowed.
    Overflow,
    /// Underlying input/output failure.
    Io(io::Error),
}

impl BamError {
    /// Stable machine-readable snake_case error kind identifier.
    pub const fn kind_name(&self) -> &'static str {
        match self {
            BamError::InvalidBamMagic(_) => "invalid_bam_magic",
            BamError::InvalidGzip(_) => "invalid_gzip",
            BamError::MissingBgzfEof => "missing_bgzf_eof",
            BamError::TruncatedBamHeader(_) => "truncated_bam_header",
            BamError::InvalidRefName(_) => "invalid_ref_name",
            BamError::TruncatedBamRecord { .. } => "truncated_bam_record",
            BamError::InvalidRecordFraming { .. } => "invalid_record_framing",
            BamError::InvalidReadName { .. } => "invalid_read_name",
            BamError::InvalidRefId { .. } => "invalid_ref_id",
            BamError::InvalidCigarOp { .. } => "invalid_cigar_op",
            BamError::InvalidAuxData { .. } => "invalid_aux_data",
            BamError::DecompressedTooLarge { .. } => "decompressed_too_large",
            BamError::HeaderTextTooLarge { .. } => "header_text_too_large",
            BamError::TooManyReferences { .. } => "too_many_references",
            BamError::RefNameTooLong { .. } => "ref_name_too_long",
            BamError::Overflow => "overflow",
            BamError::Io(_) => "io_error",
        }
    }

    /// Optional 0-based alignment record index when known.
    pub const fn record_index(&self) -> Option<u64> {
        match self {
            BamError::TruncatedBamRecord { record }
            | BamError::InvalidRecordFraming { record, .. }
            | BamError::InvalidReadName { record, .. }
            | BamError::InvalidRefId { record, .. }
            | BamError::InvalidCigarOp { record, .. }
            | BamError::InvalidAuxData { record } => Some(*record),
            _ => None,
        }
    }

    /// Returns `true` when the failure was caused by an execution limit or counter overflow.
    pub const fn is_limit(&self) -> bool {
        matches!(
            self,
            BamError::DecompressedTooLarge { .. }
                | BamError::HeaderTextTooLarge { .. }
                | BamError::TooManyReferences { .. }
                | BamError::RefNameTooLong { .. }
                | BamError::Overflow
        )
    }

    /// Contract CLI exit code (`1` = I/O, `2` = invalid input, `4` = limit/overflow).
    pub const fn exit_code(&self) -> u8 {
        match self {
            BamError::Io(_) => 1,
            BamError::DecompressedTooLarge { .. }
            | BamError::HeaderTextTooLarge { .. }
            | BamError::TooManyReferences { .. }
            | BamError::RefNameTooLong { .. }
            | BamError::Overflow => 4,
            _ => 2,
        }
    }
}

impl fmt::Display for BamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BamError::InvalidBamMagic(msg) => write!(f, "invalid BAM magic: {msg}"),
            BamError::InvalidGzip(msg) => write!(f, "invalid gzip/BGZF stream: {msg}"),
            BamError::MissingBgzfEof => write!(
                f,
                "missing 28-byte SAMv1 BGZF EOF marker (required because requireBgzfEof=true)"
            ),
            BamError::TruncatedBamHeader(msg) => write!(f, "truncated BAM header: {msg}"),
            BamError::InvalidRefName(msg) => write!(f, "invalid BAM reference name: {msg}"),
            BamError::TruncatedBamRecord { record } => {
                write!(f, "truncated BAM alignment record (record {record})")
            }
            BamError::InvalidRecordFraming { record, message } => {
                write!(
                    f,
                    "invalid BAM alignment record framing: {message} (record {record})"
                )
            }
            BamError::InvalidReadName { record, message } => {
                write!(f, "invalid BAM read name: {message} (record {record})")
            }
            BamError::InvalidRefId {
                record,
                field,
                value,
                reference_count,
            } => write!(
                f,
                "out-of-range {field} ({value}) for BAM header with {reference_count} reference(s) (record {record})"
            ),
            BamError::InvalidCigarOp { record, op } => write!(
                f,
                "invalid CIGAR operation code {op}; expected 0..=8 (record {record})"
            ),
            BamError::InvalidAuxData { record } => write!(
                f,
                "malformed auxiliary tag framing in BAM record (record {record})"
            ),
            BamError::DecompressedTooLarge { limit } => write!(
                f,
                "decompressed BAM stream exceeds max_decompressed_bytes limit ({limit} bytes)"
            ),
            BamError::HeaderTextTooLarge { limit } => write!(
                f,
                "BAM header text exceeds max_header_text_bytes limit ({limit} bytes)"
            ),
            BamError::TooManyReferences { limit } => write!(
                f,
                "BAM header reference count exceeds max_references limit ({limit})"
            ),
            BamError::RefNameTooLong { limit } => write!(
                f,
                "BAM reference name length exceeds max_ref_name_bytes limit ({limit} bytes)"
            ),
            BamError::Overflow => write!(f, "BAM stream counter overflowed"),
            BamError::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for BamError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            BamError::Io(err) => Some(err),
            _ => None,
        }
    }
}
