//! Streaming plain-text BED3+ reader and canonical BED3 writer for Moonwater microtools.
//!
//! - Plain text only. Compressed input (gzip, bzip2, xz, zstd) is detected at
//!   byte offset 0 and rejected with [`ErrorKind::CompressedInput`].
//! - Zero external dependencies, `#![forbid(unsafe_code)]`, no threads, no global state.
//! - Portable across native targets, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! - Invalid input returns a structured [`Error`] with line and record positions;
//!   it never panics.
//!
//! ```
//! use moonwater_bedio::{write_bed3, BedReader, BedRecord};
//!
//! let input: &[u8] = b"# comment\ntrack name=demo\nchr1\t10\t20\tfeat1\nchr2\t0\t5\n";
//! let mut reader = BedReader::new(input);
//! let mut record = BedRecord::default();
//! let mut out = Vec::new();
//! while reader.read_record(&mut record)? {
//!     write_bed3(&mut out, &record.chrom, record.start, record.end)?;
//! }
//! assert_eq!(out, b"chr1\t10\t20\nchr2\t0\t5\n");
//! # Ok::<(), moonwater_bedio::Error>(())
//! ```

#![forbid(unsafe_code)]

mod error;
pub mod genome;
mod push;
mod reader;
mod record;
mod writer;

pub use error::{Error, ErrorKind};
pub use genome::{normalize_chrom, Genome, GenomeError, GenomeErrorKind};
pub use push::{PushBedDecoder, PushBedError};
pub use reader::BedReader;
pub use record::BedRecord;
pub use writer::{write_bed3, write_bed_with_extra, write_record};

/// Execution limits for [`BedReader`] and [`PushBedDecoder`]. These bound memory
/// and record count; they never silently truncate or alter valid scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum content bytes allowed for a single input line (excluding `\n` and
    /// any single trailing `\r` immediately before `\n` or EOF). Larger lines
    /// fail with [`ErrorKind::LineTooLong`].
    pub max_line_bytes: usize,
    /// Maximum number of interval records permitted. Exceeding this limit fails
    /// with [`ErrorKind::TooManyRecords`].
    pub max_records: usize,
}

impl Limits {
    /// Default per-line byte limit (1 MiB).
    pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
    /// Default maximum interval record count (50,000,000).
    pub const DEFAULT_MAX_RECORDS: usize = 50_000_000;

    pub const fn new(max_line_bytes: usize, max_records: usize) -> Self {
        Self {
            max_line_bytes,
            max_records,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_LINE_BYTES, Self::DEFAULT_MAX_RECORDS)
    }
}
