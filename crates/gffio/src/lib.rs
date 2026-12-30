//! Streaming plain-text GFF3 and GTF reader for Moonwater microtools.
//!
//! - Explicit format (`Format::Gff3` vs `Format::Gtf`): no silent auto-detection.
//! - Plain text only: compressed inputs (gzip, bzip2, xz, zstd) are detected at
//!   byte offset 0 and rejected with [`ErrorKind::CompressedInput`].
//! - Zero external dependencies, `#![forbid(unsafe_code)]`, no threads, no global state.
//! - Portable across native targets, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//! - Invalid input returns a structured [`Error`] with line and record positions;
//!   it never panics.
//!
//! ```
//! use moonwater_gffio::{Format, GffReader, GffRecord, Strand};
//!
//! let gff3 = concat!(
//!     "##gff-version 3\n",
//!     "chr1\tref\tgene\t101\t200\t.\t+\t.\tID=gene1;Name=Alpha%201\n",
//!     "##FASTA\n>chr1\nACGT\n",
//! );
//! let mut reader = GffReader::new(gff3.as_bytes(), Format::Gff3);
//! let mut rec = GffRecord::default();
//! assert!(reader.read_record(&mut rec)?);
//! assert_eq!(rec.seqid, "chr1");
//! assert_eq!(rec.feature_type, "gene");
//! assert_eq!(rec.start, 101);
//! assert_eq!(rec.end, 200);
//! assert_eq!(rec.len(), 100);
//! assert_eq!(rec.strand, Strand::Plus);
//! assert_eq!(rec.attribute("ID").as_deref(), Some("gene1"));
//! assert_eq!(rec.attribute("Name").as_deref(), Some("Alpha 1"));
//! assert!(!reader.read_record(&mut rec)?);
//! # Ok::<(), moonwater_gffio::Error>(())
//! ```

#![forbid(unsafe_code)]

mod attributes;
mod error;
mod reader;
mod record;

pub use attributes::{get_gff3_attribute, get_gtf_attribute, percent_decode_gff3};
pub use error::{Error, ErrorKind};
pub use reader::GffReader;
pub use record::{GffRecord, Phase, Strand};

/// Explicit annotation grammar format. No silent auto-detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Format {
    /// Generic Feature Format version 3 (Sequence Ontology GFF3).
    #[default]
    Gff3,
    /// Gene Transfer Format (GTF / GFF2).
    Gtf,
}

impl Format {
    /// Canonical lowercase format identifier (`"gff3"` or `"gtf"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Gff3 => "gff3",
            Format::Gtf => "gtf",
        }
    }

    /// Parse exact format identifier (`"gff3"` or `"gtf"`).
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "gff3" => Some(Format::Gff3),
            "gtf" => Some(Format::Gtf),
            _ => None,
        }
    }
}

/// Execution limits for [`GffReader`]. These bound memory and record count;
/// they never silently truncate or alter valid scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single input line (excluding `\n` and a
    /// single trailing `\r` before `\n` or EOF). Larger lines fail with
    /// [`ErrorKind::LineTooLong`].
    pub max_line_bytes: usize,
    /// Maximum number of annotation records permitted. Exceeding this limit fails
    /// with [`ErrorKind::TooManyRecords`].
    pub max_records: usize,
}

impl Limits {
    /// Default per-line byte limit (1 MiB).
    pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
    /// Default maximum annotation record count (50,000,000).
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
