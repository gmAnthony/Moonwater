//! Streaming FASTA and FASTQ readers and writers for Moonwater microtools.
//!
//! - Plain text only. Compressed input is detected and rejected with
//!   [`ErrorKind::CompressedInput`].
//! - No dependencies, no `unsafe`, no threads, no global state.
//! - The same code builds for native targets and `wasm32-unknown-unknown`.
//!   Readers take any [`std::io::BufRead`], so a browser host can pass a byte slice.
//! - Invalid input returns a structured [`Error`]; it never panics.
//! - Bytes are not assumed to be UTF-8, and no sequence alphabet is imposed.
//!   Alphabet and quality-encoding checks are scientific choices left to tools.
//!
//! ```
//! use moonwater_seqio::{FastaReader, FastaRecord};
//!
//! let input: &[u8] = b">chr1 test\nACGT\nAC\n>chr2\nGG\n";
//! let mut reader = FastaReader::new(input);
//! let mut record = FastaRecord::default();
//! let mut lengths = Vec::new();
//! while reader.read_record(&mut record)? {
//!     lengths.push((record.id().to_vec(), record.seq.len()));
//! }
//! assert_eq!(lengths, vec![(b"chr1".to_vec(), 6), (b"chr2".to_vec(), 2)]);
//! # Ok::<(), moonwater_seqio::Error>(())
//! ```

#![forbid(unsafe_code)]

mod error;
pub mod fai;
mod fasta;
mod fastq;
mod line;
mod push;
mod record;
mod write;

pub use error::{Error, ErrorKind};
pub use fai::{parse_region, FaiByteRange, FaiEntry, FaiError, FaiIndex, GenomicRegion};
pub use fasta::FastaReader;
pub use fastq::FastqReader;
pub use push::{Format, PushSeqDecoder, PushSeqError, Record};
pub use record::{FastaRecord, FastqRecord, FastqRecordRef};
pub use write::{FastaWriter, FastqWriter, LineWidth};

/// Resource limits for readers. These bound memory; they never change which
/// bytes a successfully read record contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReaderLimits {
    /// Maximum bytes held for one record: header, sequence, and quality
    /// together, excluding `\n` and a single trailing `\r` before `\n` or EOF.
    /// Larger records fail with [`ErrorKind::RecordTooLarge`].
    pub max_record_bytes: usize,
}

impl ReaderLimits {
    /// The default limit, 1 GiB. Large enough for an unwrapped human
    /// chromosome, small enough to fit a 32-bit WebAssembly address space.
    pub const DEFAULT_MAX_RECORD_BYTES: usize = 1 << 30;

    pub const fn new(max_record_bytes: usize) -> Self {
        ReaderLimits { max_record_bytes }
    }
}

impl Default for ReaderLimits {
    fn default() -> Self {
        ReaderLimits::new(Self::DEFAULT_MAX_RECORD_BYTES)
    }
}
