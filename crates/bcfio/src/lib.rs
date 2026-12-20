//! Moonwater Shared Format Adapter: `moonwater-bcfio`
//! Version: `0.1.0`
//! Contract: GA4GH VCFv4.2/4.3 & BCFv2.2 binary specification, ADR-0019 Phase 2C,
//! Constitution Article 10
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter crate reusing ADR-0004 `flate2 1.1.11`
//! (`miniz_oxide 0.9.1` + `crc32fast 1.5.6`) and `moonwater-bamio`'s BGZF writer.
//! Zero new external crates in `Cargo.lock`, zero C dependencies,
//! `#![forbid(unsafe_code)]`, portable across native, `wasm32-unknown-unknown`,
//! and `wasm32-wasip1`.
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.

#![forbid(unsafe_code)]

mod codec;
mod error;
mod header;
mod push;
mod reader;
mod writer;

pub use codec::{
    decode_record_to_vcf_line, decode_record_to_vcf_line_with_scratch, encode_vcf_fields_to_record,
    encode_vcf_fields_to_record_with_scratch, BcfCodecScratch, BcfRecordBuf, FLOAT_EOV_BITS,
    FLOAT_MISSING_BITS, INT16_EOV, INT16_MISSING, INT32_EOV, INT32_MISSING, INT8_EOV, INT8_MISSING,
};
pub use error::BcfError;
pub use header::{BcfHeader, HeaderTagDef, TagType};
pub use push::{BcfEvent, PushBcfDecoder, PushBcfError};
pub use reader::BcfReader;
pub use writer::BcfWriter;

pub use moonwater_bamio::{
    BgzfWriter, BGZF_EOF_BLOCK, DEFAULT_COMPRESSION_LEVEL, MAX_COMPRESSION_LEVEL,
};

/// GA4GH BCFv2.2 5-byte magic header (`BCF\x02\x02`).
pub const BCF_MAGIC_V2_2: [u8; 5] = *b"BCF\x02\x02";

/// GA4GH BCFv2.1 5-byte magic header (`BCF\x02\x01`, accepted on read).
pub const BCF_MAGIC_V2_1: [u8; 5] = *b"BCF\x02\x01";

/// Default maximum decompressed BCF bytes for native CLI execution (4 GiB).
pub const DEFAULT_MAX_DECOMPRESSED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Default maximum byte length for BCF header text (`l_text`, 64 MiB).
pub const DEFAULT_MAX_HEADER_TEXT_BYTES: usize = 64 * 1024 * 1024;

/// Default maximum byte length for a single BCF record (`l_shared + l_indiv`, 64 MiB).
pub const DEFAULT_MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;

/// Default maximum record count (50,000,000).
pub const DEFAULT_MAX_RECORDS: u64 = 50_000_000;

/// Default explicit worker thread count for BGZF inflation/deflation (`1`).
pub const DEFAULT_THREADS: usize = 1;

/// Defensive execution limits (not scientific configuration; never alter valid outputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum decompressed BCF bytes permitted before failing with [`BcfError::DecompressedTooLarge`].
    pub max_decompressed_bytes: u64,
    /// Maximum byte length (`l_text`) permitted for BCF header text.
    pub max_header_text_bytes: usize,
    /// Maximum byte length (`l_shared + l_indiv`) permitted for a single BCF record.
    pub max_record_bytes: usize,
    /// Maximum variant record count permitted.
    pub max_records: u64,
    /// Explicit worker thread count (`>= 1`) for deterministic parallel BGZF inflation/deflation
    /// (ignored on `wasm32`, where execution remains single-threaded).
    pub threads: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_record_bytes: DEFAULT_MAX_RECORD_BYTES,
            max_records: DEFAULT_MAX_RECORDS,
            threads: DEFAULT_THREADS,
        }
    }
}

impl Limits {
    /// Construct execution limits with an explicit decompressed byte ceiling.
    pub const fn new(max_decompressed_bytes: u64) -> Self {
        Self {
            max_decompressed_bytes,
            max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
            max_record_bytes: DEFAULT_MAX_RECORD_BYTES,
            max_records: DEFAULT_MAX_RECORDS,
            threads: DEFAULT_THREADS,
        }
    }

    /// Return a copy of these limits with an explicit BGZF worker thread count (`>= 1`).
    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = if threads == 0 { 1 } else { threads };
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_HEADER: &str = "\
##fileformat=VCFv4.2
##FILTER=<ID=LowQual,Description=\"Low quality\">
##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">
##INFO=<ID=SOMATIC,Number=0,Type=Flag,Description=\"Somatic\">
##INFO=<ID=END,Number=1,Type=Integer,Description=\"End\">
##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">
##FORMAT=<ID=DP,Number=1,Type=Integer,Description=\"Sample depth\">
##FORMAT=<ID=AD,Number=R,Type=Integer,Description=\"Allelic depth\">
##contig=<ID=chr1,length=100000>
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tTUMOR\tNORMAL
";

    #[test]
    fn header_shares_string_idx_and_implicitly_binds_pass_zero() {
        let hdr = BcfHeader::parse(SAMPLE_HEADER).unwrap();
        assert_eq!(hdr.string_name(0), Some("PASS"));
        assert_eq!(hdr.string_idx("PASS"), Some(0));
        assert_eq!(hdr.contig_idx("chr1"), Some(0));
        assert_eq!(
            hdr.info_def("DP").unwrap().idx,
            hdr.format_def("DP").unwrap().idx
        );
        assert_eq!(hdr.samples, vec!["TUMOR", "NORMAL"]);

        let bcf_txt = hdr.to_bcf_header_text();
        assert!(bcf_txt.contains("ID=PASS,Description=\"All filters passed\",IDX=0"));
        assert!(bcf_txt.contains("##contig=<ID=chr1,length=100000,IDX=0>"));
        let stripped = BcfHeader::parse(&bcf_txt).unwrap().to_vcf_header_text(true);
        assert!(!stripped.contains(",IDX="));
    }

    #[test]
    fn bcf_writer_and_reader_roundtrip_records_and_bgzf_eof() {
        let hdr = BcfHeader::parse(SAMPLE_HEADER).unwrap();
        let mut writer = BcfWriter::new(Vec::new(), &hdr, DEFAULT_COMPRESSION_LEVEL).unwrap();
        let mut rec = BcfRecordBuf::default();
        encode_vcf_fields_to_record(
            &hdr,
            1,
            "chr1",
            100,
            "rs1",
            "A",
            "G",
            ".",
            "PASS",
            "DP=50;SOMATIC",
            Some("GT:DP:AD"),
            &["0/1:30:20,10", "0|0:20:20,0"],
            &mut rec,
        )
        .unwrap();
        writer.write_record(&rec).unwrap();
        let bcf_bytes = writer.finish().unwrap();
        assert!(bcf_bytes.ends_with(&BGZF_EOF_BLOCK));

        let mut reader = BcfReader::new(bcf_bytes.as_slice(), Limits::default()).unwrap();
        let mut out_rec = BcfRecordBuf::default();
        assert!(reader.next_record(&mut out_rec).unwrap());
        let mut line = String::new();
        decode_record_to_vcf_line(reader.header(), &out_rec, 1, &mut line).unwrap();
        assert_eq!(
            line,
            "chr1\t100\trs1\tA\tG\t.\tPASS\tDP=50;SOMATIC\tGT:DP:AD\t0/1:30:20,10\t0|0:20:20,0\n"
        );
        assert!(!reader.next_record(&mut out_rec).unwrap());
        assert!(reader.finish(true).unwrap());
    }
}
