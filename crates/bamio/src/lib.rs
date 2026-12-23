//! Moonwater Shared Format Reader: `moonwater-bamio`
//! Version: `1.0.0`
//! Contract: SAMv1 §4.1 (BGZF) & §4.2 (binary BAM), Constitution Article 10
//! License: `MIT OR Apache-2.0`
//! Classification: Optional read-only format adapter crate (ADR-0012 Option 2A
//! reusing ADR-0004 `flate2 1.1.11` / `miniz_oxide 0.9.1`).
//! External dependency: `flate2` (`default-features = false, features = ["rust_backend"]`),
//! pure-Rust DEFLATE via `miniz_oxide` + `crc32fast`, zero C dependencies, portable
//! across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bamio::{BamReader, BamRecordBuf, Limits, BGZF_EOF_BLOCK};
//!
//! // Minimal valid BGZF-compressed header-only BAM (0 references, 0 records).
//! let mut bam = vec![
//!     0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00,
//!     0x42, 0x43, 0x02, 0x00, 0x21, 0x00, 0x73, 0x72, 0xf4, 0x65, 0x64, 0x80,
//!     0x02, 0x00, 0x7c, 0xb1, 0x74, 0xcc, 0x0c, 0x00, 0x00, 0x00,
//! ];
//! bam.extend_from_slice(&BGZF_EOF_BLOCK);
//!
//! let mut reader = BamReader::new(bam.as_slice(), Limits::default())?;
//! assert_eq!(reader.header().references.len(), 0);
//! let mut rec = BamRecordBuf::default();
//! assert!(!reader.next_record(&mut rec)?);
//! assert!(reader.finish(true)?);
//! # Ok::<(), moonwater_bamio::BamError>(())
//! ```

#![forbid(unsafe_code)]

mod bgzf;
mod error;
pub mod index;
mod push;
mod reader;
mod record;
mod writer;

pub use bgzf::{
    compress_bgzf_bytes_into, inflate_bgzf_block, parse_bgzf_block_meta, probe_bgzf_block_len,
    BgzfBlockMeta, BgzfHeaderStatus,
};
pub use error::BamError;
pub use index::{
    slice_bam_region, slice_tabix_region, BaiIndex, BamSliceReport, BgzfSeekReader, Chunk,
    CsiIndex, GenomicIndex, IndexError, TabixHeader, TabixSliceReport, TbiIndex, VirtualOffset,
};
pub use push::{PushBamDecoder, PushBamError};
pub use reader::BamReader;
pub use record::{
    AuxField, AuxIter, AuxRawField, AuxRawIter, AuxValue, BamRecordBuf, CigarOp, CigarOpsIter,
    FLAG_DUPLICATE, FLAG_MATE_REVERSE, FLAG_MATE_UNMAPPED, FLAG_PAIRED, FLAG_PROPER_PAIR,
    FLAG_QC_FAIL, FLAG_READ1, FLAG_READ2, FLAG_REVERSE, FLAG_SECONDARY, FLAG_SUPPLEMENTARY,
    FLAG_UNMAPPED, SEQ_DECODE_TABLE,
};
pub use writer::{
    encode_record_into, reg2bin, BamRecordWriteRef, BamWriter, BgzfWriter, BGZF_MAX_BLOCK_SIZE,
    BGZF_MAX_ISIZE, DEFAULT_COMPRESSION_LEVEL, MAX_COMPRESSION_LEVEL,
};

/// Standard 28-byte SAMv1 §4.1.2 empty BGZF EOF block.
pub const BGZF_EOF_BLOCK: [u8; 28] = [
    0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
    0x1b, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Default maximum decompressed BAM bytes for native CLI execution (4 GiB).
///
/// Guards against gzip/BGZF decompression bombs; never alters valid outputs within the limit.
pub const DEFAULT_MAX_DECOMPRESSED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Default maximum reference sequences permitted in a BAM header dictionary.
pub const DEFAULT_MAX_REFERENCES: u32 = 10_000_000;

/// Default maximum byte length for a single BAM reference sequence name (1 MiB).
pub const DEFAULT_MAX_REF_NAME_BYTES: usize = 1024 * 1024;

/// Default maximum byte length for SAM header text (`l_text`, 64 MiB).
pub const DEFAULT_MAX_HEADER_TEXT_BYTES: usize = 64 * 1024 * 1024;

/// Default explicit worker thread count for BGZF inflation/deflation (`1`, single-threaded fast path).
pub const DEFAULT_THREADS: usize = 1;

/// Defensive execution limits (not scientific configuration; never alter valid outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum decompressed BAM bytes permitted before failing with [`BamError::DecompressedTooLarge`].
    pub max_decompressed_bytes: u64,
    /// Maximum reference entries (`n_ref`) permitted in the BAM header dictionary.
    pub max_references: u32,
    /// Maximum byte length (`l_name`) permitted for a single reference sequence name.
    pub max_ref_name_bytes: usize,
    /// Maximum byte length (`l_text`) permitted for the SAM header text.
    pub max_header_text_bytes: usize,
    /// Explicit worker thread count (`>= 1`) for deterministic parallel BGZF inflation/deflation
    /// (ADR-0006 / ADR-0017 Pillar 4; ignored on `wasm32`, where execution stays single-threaded).
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            threads: DEFAULT_THREADS,
        }
    }
}

impl Limits {
    /// Construct execution limits with an explicit decompressed byte ceiling.
    pub const fn new(max_decompressed_bytes: u64) -> Self {
        Self {
            max_decompressed_bytes,
            max_references: DEFAULT_MAX_REFERENCES,
            max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            threads: DEFAULT_THREADS,
        }
    }

    /// Return a copy of these limits with an explicit worker thread count (`>= 1`).
    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }
}

/// One reference sequence entry from the BAM binary header dictionary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceSeq {
    /// UTF-8 reference sequence name (without trailing NUL byte).
    pub name: String,
    /// Reference sequence length (`l_ref`).
    pub length: u32,
}

/// Parsed BAM header metadata and reference dictionary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BamHeader {
    /// Reference sequence dictionary entries in exact BAM `ref_id` order (`0..n_ref`).
    pub references: Vec<ReferenceSeq>,
    /// Exact byte length of the SAM header text (`l_text`).
    pub header_text_bytes: u64,
    /// Sort order (`SO:<val>`) extracted from the first `@HD` header line, if present.
    pub sort_order: Option<String>,
    /// Raw SAM header text bytes when constructed with `new_with_header_text` / `retain_header_text = true`.
    pub header_text: Option<Vec<u8>>,
}
