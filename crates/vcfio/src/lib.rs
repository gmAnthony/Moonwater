//! Streaming plain-text VCF 4.x reader for Moonwater microtools.
//!
//! - Plain text only. Compressed input (gzip, bzip2, xz, zstd) is detected at
//!   byte offset 0 and rejected with [`ErrorKind::CompressedInput`].
//! - Zero external dependencies, `#![forbid(unsafe_code)]`, no threads, no global state.
//! - Portable across native targets, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! - Invalid input returns a structured [`Error`] with line and record positions;
//!   it never panics.
//!
//! ```
//! use moonwater_vcfio::{VcfReader, VcfRecord};
//!
//! let input: &[u8] = b"##fileformat=VCFv4.2\n\
//!                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
//!                      chr1\t100\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n";
//! let mut reader = VcfReader::new(input)?;
//! assert_eq!(reader.header().file_format, "VCFv4.2");
//! assert_eq!(reader.header().sample_count, 1);
//! let mut record = VcfRecord::default();
//! assert!(reader.read_record(&mut record)?);
//! assert_eq!(record.chrom, "chr1");
//! assert_eq!(record.pos, 100);
//! assert_eq!(record.ref_allele, "A");
//! assert_eq!(record.alt_raw, "G");
//! assert!(record.is_pass());
//! assert!(!reader.read_record(&mut record)?);
//! # Ok::<(), moonwater_vcfio::Error>(())
//! ```

#![forbid(unsafe_code)]

mod error;
mod header;
mod push;
mod reader;
mod record;

pub use error::{Error, ErrorKind};
pub use header::VcfHeader;
pub use push::{PushVcfDecoder, PushVcfError};
pub use reader::{find_newline, parse_record_line, VcfReader};
pub use record::VcfRecord;

/// Execution limits for [`VcfReader`]. These bound memory and record count;
/// they never silently truncate or alter valid scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum content bytes allowed for a single input line (excluding `\n` and
    /// any single trailing `\r` immediately before `\n` or EOF). Larger lines
    /// fail with [`ErrorKind::LineTooLong`].
    pub max_line_bytes: usize,
    /// Maximum number of variant records permitted. Exceeding this limit fails
    /// with [`ErrorKind::TooManyRecords`].
    pub max_records: usize,
    /// Maximum cumulative bytes retained across `##fileformat`, `##...`, and
    /// `#CHROM` header lines (counting 1 newline byte per line). Exceeding this
    /// limit fails with [`ErrorKind::HeaderTooLarge`].
    pub max_header_bytes: usize,
    /// Maximum number of header lines (`##fileformat`, `##...`, and `#CHROM`).
    /// Exceeding this limit fails with [`ErrorKind::HeaderTooLarge`].
    pub max_header_lines: usize,
}

impl Limits {
    /// Default per-line byte limit (1 MiB).
    pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
    /// Default maximum variant record count (50,000,000).
    pub const DEFAULT_MAX_RECORDS: usize = 50_000_000;
    /// Default maximum cumulative header bytes (64 MiB).
    pub const DEFAULT_MAX_HEADER_BYTES: usize = 64 * 1024 * 1024;
    /// Default maximum header line count (1,000,000).
    pub const DEFAULT_MAX_HEADER_LINES: usize = 1_000_000;

    pub const fn new(max_line_bytes: usize, max_records: usize) -> Self {
        Self {
            max_line_bytes,
            max_records,
            max_header_bytes: Self::DEFAULT_MAX_HEADER_BYTES,
            max_header_lines: Self::DEFAULT_MAX_HEADER_LINES,
        }
    }

    pub const fn with_max_header_bytes(mut self, max_header_bytes: usize) -> Self {
        self.max_header_bytes = max_header_bytes;
        self
    }

    pub const fn with_max_header_lines(mut self, max_header_lines: usize) -> Self {
        self.max_header_lines = max_header_lines;
        self
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_LINE_BYTES, Self::DEFAULT_MAX_RECORDS)
    }
}
