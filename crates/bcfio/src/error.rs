//! Structured error types for `moonwater-bcfio`.

use std::fmt;
use std::io;

/// Structured BCFv2.2 / BGZF reading, decoding, encoding, or execution-limit error.
#[derive(Debug)]
pub enum BcfError {
    /// Input does not begin with RFC 1952 gzip/BGZF magic bytes (`1f 8b`).
    NotGzip { found_prefix: Vec<u8> },
    /// Decompressed stream does not start with `BCF\x02\x01` or `BCF\x02\x02`.
    InvalidMagic { found: Vec<u8> },
    /// Corrupt gzip/BGZF framing, DEFLATE stream, or CRC32/ISIZE mismatch.
    CorruptGzip { detail: String },
    /// Input ended unexpectedly mid-header or mid-record.
    TruncatedInput { context: &'static str },
    /// Missing canonical 28-byte SAMv1 §4.1.2 BGZF EOF block when `requireBgzfEof` is true.
    MissingBgzfEof,
    /// Malformed or invalid BCF/VCF header text or dictionary.
    InvalidHeader { detail: String },
    /// Malformed binary BCF record or VCF record field.
    InvalidRecord { record_index: u64, detail: String },
    /// Record referenced a contig not declared in `##contig`.
    UndeclaredContig { record_index: u64, chrom: String },
    /// Record referenced a FILTER/INFO/FORMAT tag not declared in the header.
    UndeclaredTag {
        record_index: u64,
        kind: &'static str,
        tag: String,
    },
    /// Decompressed stream exceeded `Limits::max_decompressed_bytes`.
    DecompressedTooLarge { limit: u64 },
    /// Header text, record size, or record count exceeded defensive execution limits.
    LimitExceeded { detail: String },
    /// Underlying I/O error.
    Io(io::Error),
}

impl BcfError {
    /// Stable snake_case error kind name for Error Contract v2 / WASM ABI reporting.
    pub fn kind_name(&self) -> &'static str {
        match self {
            BcfError::NotGzip { .. } => "not_gzip",
            BcfError::InvalidMagic { .. } => "invalid_magic",
            BcfError::CorruptGzip { .. } => "corrupt_gzip",
            BcfError::TruncatedInput { .. } => "truncated_input",
            BcfError::MissingBgzfEof => "missing_bgzf_eof",
            BcfError::InvalidHeader { .. } => "invalid_header",
            BcfError::InvalidRecord { .. } => "invalid_record",
            BcfError::UndeclaredContig { .. } => "undeclared_contig",
            BcfError::UndeclaredTag { .. } => "undeclared_tag",
            BcfError::DecompressedTooLarge { .. } => "decompressed_too_large",
            BcfError::LimitExceeded { .. } => "limit_exceeded",
            BcfError::Io(_) => "io_error",
        }
    }

    /// True if this error represents an execution limit failure rather than an
    /// input/format validation failure or I/O error.
    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            BcfError::DecompressedTooLarge { .. } | BcfError::LimitExceeded { .. }
        )
    }

    /// Standalone CLI exit code (`2` for input/format errors, `1` for limits/I/O).
    /// Unified CLI (`moonwater`) maps `is_limit()` to ADR-0010 exit `4` and `Io(_)` to exit `1`.
    pub fn exit_code(&self) -> u8 {
        if self.is_limit() || matches!(self, BcfError::Io(_)) {
            1
        } else {
            2
        }
    }

    /// 1-based record index when the failure occurred on a specific variant record.
    pub fn record_index(&self) -> Option<u64> {
        match self {
            BcfError::InvalidRecord { record_index, .. }
            | BcfError::UndeclaredContig { record_index, .. }
            | BcfError::UndeclaredTag { record_index, .. } => Some(*record_index),
            _ => None,
        }
    }
}

impl fmt::Display for BcfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BcfError::NotGzip { found_prefix } => {
                if found_prefix.is_empty() {
                    write!(
                        f,
                        "empty input: expected BGZF/gzip-compressed BCFv2.2 stream"
                    )
                } else {
                    write!(
                        f,
                        "input is not BGZF/gzip compressed (expected magic 1f 8b, found {:02x?})",
                        found_prefix
                    )
                }
            }
            BcfError::InvalidMagic { found } => write!(
                f,
                "invalid BCF magic header (expected BCF\\x02\\x01 or BCF\\x02\\x02, found {:02x?})",
                found
            ),
            BcfError::CorruptGzip { detail } => {
                write!(f, "corrupt BGZF/gzip stream: {detail}")
            }
            BcfError::TruncatedInput { context } => {
                write!(f, "truncated BCF stream while reading {context}")
            }
            BcfError::MissingBgzfEof => write!(
                f,
                "missing canonical 28-byte SAMv1 §4.1.2 BGZF EOF block (file may be truncated)"
            ),
            BcfError::InvalidHeader { detail } => write!(f, "invalid BCF/VCF header: {detail}"),
            BcfError::InvalidRecord {
                record_index,
                detail,
            } => write!(f, "invalid BCF/VCF record #{record_index}: {detail}"),
            BcfError::UndeclaredContig {
                record_index,
                chrom: _,
            } => write!(
                f,
                "record #{record_index} references a contig not declared in ##contig header"
            ),
            BcfError::UndeclaredTag {
                record_index,
                kind,
                tag: _,
            } => write!(
                f,
                "record #{record_index} references an undeclared {kind} tag"
            ),
            BcfError::DecompressedTooLarge { limit } => write!(
                f,
                "decompressed BCF stream exceeds execution limit of {limit} bytes"
            ),
            BcfError::LimitExceeded { detail } => write!(f, "execution limit exceeded: {detail}"),
            BcfError::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for BcfError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            BcfError::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for BcfError {
    fn from(err: io::Error) -> Self {
        BcfError::Io(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_classification_separates_io_from_limits() {
        let io_err = BcfError::Io(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
        assert!(!io_err.is_limit());
        assert_eq!(io_err.exit_code(), 1);
        assert_eq!(io_err.kind_name(), "io_error");

        let decomp = BcfError::DecompressedTooLarge { limit: 16 };
        assert!(decomp.is_limit());
        assert_eq!(decomp.exit_code(), 1);
        assert_eq!(decomp.kind_name(), "decompressed_too_large");

        let lim = BcfError::LimitExceeded {
            detail: "too many records".to_string(),
        };
        assert!(lim.is_limit());
        assert_eq!(lim.exit_code(), 1);
        assert_eq!(lim.kind_name(), "limit_exceeded");

        let fmt_err = BcfError::InvalidHeader {
            detail: "missing #CHROM".to_string(),
        };
        assert!(!fmt_err.is_limit());
        assert_eq!(fmt_err.exit_code(), 2);
    }
}
