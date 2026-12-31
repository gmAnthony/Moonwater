//! Moonwater Shared Format Adapter: `moonwater-bcfio`
//! Version: `1.0.0`
//! Contract: GA4GH VCFv4.2/4.3 & BCFv2.2 binary specification, ADR-0019 Phase 2C,
//! ADR-0031, Constitution Article 10
//! License: `MIT OR Apache-2.0`
//! Classification: Optional format adapter crate reusing ADR-0004 `flate2 1.1.11`
//! (`miniz_oxide 0.9.1` + `crc32fast 1.5.6`) and `moonwater-bgzf`.
//! Zero new external crates in `Cargo.lock`, zero C dependencies,
//! `#![forbid(unsafe_code)]`, portable across native, `wasm32-unknown-unknown`,
//! and `wasm32-wasip1`.
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.

#![forbid(unsafe_code)]

mod codec;
mod error;
mod header;
mod push;
mod reader;
mod writer;

pub use codec::{
    decode_record_to_vcf_bytes_with_scratch, decode_record_to_vcf_line,
    decode_record_to_vcf_line_with_scratch, encode_vcf_fields_to_record,
    encode_vcf_fields_to_record_with_scratch, BcfCodecScratch, BcfRecordBuf, FLOAT_EOV_BITS,
    FLOAT_MISSING_BITS, INT16_EOV, INT16_MISSING, INT32_EOV, INT32_MISSING, INT8_EOV, INT8_MISSING,
};
pub use error::BcfError;
pub use header::{BcfHeader, HeaderTagDef, TagType};
pub use push::{BcfEvent, PushBcfDecoder, PushBcfError};
pub use reader::BcfReader;
pub use writer::BcfWriter;

pub use moonwater_bgzf::{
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

    #[test]
    fn diploid_gt_fast_path_and_fallbacks_roundtrip_identically() {
        let hdr = BcfHeader::parse(SAMPLE_HEADER).unwrap();
        let mut scratch = BcfCodecScratch::new();
        let mut rec = BcfRecordBuf::default();
        let mut line = String::new();

        // Standard diploid GT-only and multi-field FORMAT cases
        let cases: &[(&str, &str, [&str; 2], &str)] = &[
            ("G", "GT", ["0/0", "0/1"], "GT\t0/0\t0/1"),
            ("G", "GT", ["1/0", "1/1"], "GT\t1/0\t1/1"),
            ("G", "GT", ["./.", ".|."], "GT\t./.\t.|."),
            ("G", "GT", ["0|0", "0|1"], "GT\t0|0\t0|1"),
            ("G", "GT", ["1|0", "1|1"], "GT\t1|0\t1|1"),
            ("G", "GT", ["./1", "0|."], "GT\t./1\t0|."),
            (
                "G,C,T,AA,AC,AG,AT,CA,CC",
                "GT",
                ["0/2", "9|9"],
                "GT\t0/2\t9|9",
            ),
            // Fallback cases (haploid, missing, polyploid, multi-digit)
            ("G", "GT", ["0/1", "."], "GT\t0/1\t."),
            ("G,C", "GT", ["0/1/2", "1|0"], "GT\t0/1/2\t1|0"),
            (
                "G,C,T,AA,AC,AG,AT,CA,CC,CG",
                "GT",
                ["0/10", "1/1"],
                "GT\t0/10\t1/1",
            ),
            ("G", "GT", ["1", "0"], "GT\t1\t0"),
            // Multi-field FORMAT
            ("G", "GT:DP", ["0/1:30", "1|1:42"], "GT:DP\t0/1:30\t1|1:42"),
            ("G", "GT:DP", ["0/1:30", ".:42"], "GT:DP\t0/1:30\t.:42"),
            ("G", "GT:DP", ["0/1", "1|0:5"], "GT:DP\t0/1:.\t1|0:5"),
        ];

        for (i, &(alt, fmt, samples, expected_tail)) in cases.iter().enumerate() {
            encode_vcf_fields_to_record_with_scratch(
                &hdr,
                (i + 1) as u64,
                "chr1",
                100 + i as u64,
                ".",
                "A",
                alt,
                "60",
                "PASS",
                "DP=50",
                Some(fmt),
                &samples,
                &mut rec,
                &mut scratch,
            )
            .unwrap();
            line.clear();
            decode_record_to_vcf_line_with_scratch(
                &hdr,
                &rec,
                (i + 1) as u64,
                &mut line,
                &mut scratch,
            )
            .unwrap();
            let expected = format!(
                "chr1\t{}\t.\tA\t{alt}\t60\tPASS\tDP=50\t{expected_tail}\n",
                100 + i
            );
            assert_eq!(
                line, expected,
                "mismatch on case {i}: alt={alt} fmt={fmt} samples={samples:?}"
            );
        }

        // Malformed extra colon in GT-only FORMAT must still error via fallback
        let err = encode_vcf_fields_to_record_with_scratch(
            &hdr,
            99,
            "chr1",
            200,
            ".",
            "A",
            "G",
            ".",
            "PASS",
            ".",
            Some("GT"),
            &["0/1", "0/1:30"],
            &mut rec,
            &mut scratch,
        )
        .unwrap_err();
        assert!(matches!(err, BcfError::InvalidRecord { .. }));

        // Out-of-range GT allele indices must fail closed on decode (fast path and fallback).
        for gt_bad in ["0/2", "0/10"] {
            encode_vcf_fields_to_record_with_scratch(
                &hdr,
                100,
                "chr1",
                201,
                ".",
                "A",
                "G",
                ".",
                "PASS",
                ".",
                Some("GT"),
                &[gt_bad, "0/1"],
                &mut rec,
                &mut scratch,
            )
            .unwrap();
            line.clear();
            let err =
                decode_record_to_vcf_line_with_scratch(&hdr, &rec, 100, &mut line, &mut scratch)
                    .unwrap_err();
            assert!(
                matches!(err, BcfError::InvalidRecord { .. }),
                "expected out-of-range GT {gt_bad} to fail decode"
            );
        }
    }

    #[test]
    fn scratch_mru_caches_remain_sound_across_different_headers() {
        let hdr_a = BcfHeader::parse(SAMPLE_HEADER).unwrap();
        let hdr_b_text = "\
##fileformat=VCFv4.2
##contig=<ID=chr2,length=100000>
##contig=<ID=chr1,length=100000>
##INFO=<ID=AC,Number=A,Type=Integer,Description=\"AC\">
##INFO=<ID=AF,Number=A,Type=Float,Description=\"AF\">
##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">
##FORMAT=<ID=DP,Number=1,Type=Integer,Description=\"Sample depth\">
##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2
";
        let hdr_b = BcfHeader::parse(hdr_b_text).unwrap();
        assert_ne!(hdr_a.contig_idx("chr1"), hdr_b.contig_idx("chr1"));
        assert_ne!(
            hdr_a.info_def("DP").unwrap().idx,
            hdr_b.info_def("DP").unwrap().idx
        );

        let mut scratch = BcfCodecScratch::new();
        let mut rec_a = BcfRecordBuf::default();
        let mut rec_b = BcfRecordBuf::default();
        let mut line = String::new();

        encode_vcf_fields_to_record_with_scratch(
            &hdr_a,
            1,
            "chr1",
            10,
            ".",
            "A",
            "G",
            "50",
            "PASS",
            "DP=20",
            Some("GT:DP"),
            &["0/1:10", "1/1:10"],
            &mut rec_a,
            &mut scratch,
        )
        .unwrap();
        encode_vcf_fields_to_record_with_scratch(
            &hdr_b,
            1,
            "chr1",
            10,
            ".",
            "A",
            "G",
            "50",
            "PASS",
            "DP=20",
            Some("GT:DP"),
            &["0/1:10", "1/1:10"],
            &mut rec_b,
            &mut scratch,
        )
        .unwrap();

        decode_record_to_vcf_line(&hdr_b, &rec_b, 1, &mut line).unwrap();
        assert_eq!(
            line,
            "chr1\t10\t.\tA\tG\t50\tPASS\tDP=20\tGT:DP\t0/1:10\t1/1:10\n"
        );
    }

    #[test]
    fn byte_direct_decoder_and_f32_cache_match_std_display_identically() {
        let hdr_text = "\
##fileformat=VCFv4.2
##contig=<ID=chr1,length=100000>
##INFO=<ID=AF,Number=A,Type=Float,Description=\"Allele Frequency\">
##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">
##FORMAT=<ID=GQ,Number=1,Type=Float,Description=\"Genotype Quality\">
#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2
";
        let hdr = BcfHeader::parse(hdr_text).unwrap();
        let mut scratch = BcfCodecScratch::new();
        let mut rec = BcfRecordBuf::default();

        // Exercise -0.0, +0.0, exact integers, boundary +/-2^24, fractional floats (cache miss + hit),
        // subnormal (>20 byte Display), large float (>20 byte Display), and missing ".".
        let test_floats: &[f32] = &[
            0.0,
            -0.0,
            1.0,
            -1.0,
            30.0,
            -42.0,
            16_777_216.0,
            -16_777_216.0,
            0.01,
            0.42,
            0.5,
            0.99,
            0.42, // cache hit
            -12.345,
            1.4e-45_f32, // >20 byte Display
            3.4e38_f32,  // >20 byte Display
        ];

        for (i, &val) in test_floats.iter().enumerate() {
            let expected_str = if val == 0.0 {
                "0".to_string()
            } else {
                format!("{val}")
            };
            encode_vcf_fields_to_record_with_scratch(
                &hdr,
                (i + 1) as u64,
                "chr1",
                100 + i as u64,
                ".",
                "A",
                "G",
                &expected_str,
                "PASS",
                &format!("AF={expected_str}"),
                Some("GT:GQ"),
                &[&format!("0/1:{expected_str}"), "./.:."],
                &mut rec,
                &mut scratch,
            )
            .unwrap();

            let mut bytes_out = Vec::new();
            let mut str_out = String::new();
            decode_record_to_vcf_bytes_with_scratch(
                &hdr,
                &rec,
                (i + 1) as u64,
                &mut bytes_out,
                &mut scratch,
            )
            .unwrap();
            decode_record_to_vcf_line_with_scratch(
                &hdr,
                &rec,
                (i + 1) as u64,
                &mut str_out,
                &mut scratch,
            )
            .unwrap();
            assert_eq!(bytes_out, str_out.as_bytes());
            let expected_line = format!(
                "chr1\t{}\t.\tA\tG\t{expected_str}\tPASS\tAF={expected_str}\tGT:GQ\t0/1:{expected_str}\t./.:.\n",
                100 + i
            );
            assert_eq!(str_out, expected_line, "float parity mismatch for {val:?}");
        }
    }

    #[test]
    fn sparse_idx_header_and_record_roundtrip_without_dense_oom() {
        let sparse_hdr = concat!(
            "##fileformat=VCFv4.2\n",
            "##contig=<ID=chrSparse,IDX=5000000>\n",
            "##FILTER=<ID=LOWQ,Description=\"Low quality\",IDX=5000001>\n",
            "##INFO=<ID=SFLAG,Number=0,Type=Flag,Description=\"Sparse flag\",IDX=5000002>\n",
            "##INFO=<ID=SDP,Number=1,Type=Integer,Description=\"Sparse dp\",IDX=5000003>\n",
            "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"GT\",IDX=5000004>\n",
            "##FORMAT=<ID=SNT,Number=1,Type=String,Description=\"Note\",IDX=5000005>\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        );
        let hdr = BcfHeader::parse(sparse_hdr).unwrap();
        assert_eq!(hdr.contig_name(5_000_000), Some("chrSparse"));
        assert_eq!(hdr.string_name(5_000_001), Some("LOWQ"));
        assert!(hdr.info_is_flag_by_idx(5_000_002));
        assert!(!hdr.info_is_flag_by_idx(5_000_003));
        assert_eq!(
            hdr.info_def_by_idx(5_000_003).map(|d| d.id.as_str()),
            Some("SDP")
        );
        assert_eq!(
            hdr.format_def_by_idx(5_000_005).map(|d| d.id.as_str()),
            Some("SNT")
        );

        let mut rec = BcfRecordBuf::default();
        let mut scratch = BcfCodecScratch::new();
        encode_vcf_fields_to_record_with_scratch(
            &hdr,
            1,
            "chrSparse",
            42,
            ".",
            "A",
            "G",
            "30",
            "LOWQ",
            "SFLAG;SDP=9",
            Some("GT:SNT"),
            &["0/1:ok"],
            &mut rec,
            &mut scratch,
        )
        .unwrap();
        let mut line = String::new();
        decode_record_to_vcf_line_with_scratch(&hdr, &rec, 1, &mut line, &mut scratch).unwrap();
        assert_eq!(
            line,
            "chrSparse\t42\t.\tA\tG\t30\tLOWQ\tSFLAG;SDP=9\tGT:SNT\t0/1:ok\n"
        );
    }

    #[test]
    fn decoder_rejects_trailing_bytes_non_finite_sentinels_and_forbidden_delimiters() {
        let hdr_text = concat!(
            "##fileformat=VCFv4.2\n",
            "##contig=<ID=chr1>\n",
            "##INFO=<ID=DP,Number=1,Type=Integer,Description=\"DP\">\n",
            "##INFO=<ID=AF,Number=1,Type=Float,Description=\"AF\">\n",
            "##INFO=<ID=NOTE,Number=1,Type=String,Description=\"NOTE\">\n",
            "##FORMAT=<ID=GT,Number=1,Type=String,Description=\"GT\">\n",
            "##FORMAT=<ID=FNOTE,Number=1,Type=String,Description=\"FNOTE\">\n",
            "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n",
        );
        let hdr = BcfHeader::parse(hdr_text).unwrap();
        let mut base = BcfRecordBuf::default();
        let mut scratch = BcfCodecScratch::new();
        encode_vcf_fields_to_record_with_scratch(
            &hdr,
            1,
            "chr1",
            10,
            ".",
            "A",
            "G",
            "30",
            "PASS",
            ".",
            Some("GT"),
            &["0/1"],
            &mut base,
            &mut scratch,
        )
        .unwrap();

        let assert_invalid = |r: &BcfRecordBuf, label: &str| {
            let mut out = String::new();
            let err = decode_record_to_vcf_line(&hdr, r, 1, &mut out).unwrap_err();
            assert!(
                matches!(err, BcfError::InvalidRecord { .. }),
                "{label}: expected InvalidRecord, got {err:?}"
            );
        };

        // Trailing bytes in shared and indiv (n_fmt > 0, n_fmt == 0, n_sample == 0).
        let mut r = base.clone();
        r.shared.push(0);
        assert_invalid(&r, "shared trailing");

        let mut r = base.clone();
        r.indiv.push(0);
        assert_invalid(&r, "indiv trailing n_fmt>0");

        let mut r = base.clone();
        r.shared[23] = 0; // n_fmt = 0
        r.indiv = vec![0];
        assert_invalid(&r, "indiv trailing n_fmt==0");

        let sites_hdr = BcfHeader::parse(
            "##fileformat=VCFv4.2\n##contig=<ID=chr1>\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        )
        .unwrap();
        let mut srec = BcfRecordBuf::default();
        encode_vcf_fields_to_record(
            &sites_hdr,
            1,
            "chr1",
            10,
            ".",
            "A",
            "G",
            ".",
            "PASS",
            ".",
            None,
            &[],
            &mut srec,
        )
        .unwrap();
        srec.indiv.push(0);
        let mut out = String::new();
        assert!(matches!(
            decode_record_to_vcf_line(&sites_hdr, &srec, 1, &mut out).unwrap_err(),
            BcfError::InvalidRecord { .. }
        ));

        // Non-finite QUAL (NaN, +Inf, EOV).
        for bad_bits in [f32::NAN.to_bits(), f32::INFINITY.to_bits(), FLOAT_EOV_BITS] {
            let mut r = base.clone();
            r.shared[12..16].copy_from_slice(&bad_bits.to_le_bytes());
            assert_invalid(&r, "non-finite QUAL");
        }

        // Helper to build a single INFO entry on a fresh sites-only base record.
        let make_info_rec = |tag: &str, typed: &[u8]| -> BcfRecordBuf {
            let mut r = BcfRecordBuf::default();
            encode_vcf_fields_to_record(
                &hdr,
                1,
                "chr1",
                10,
                ".",
                "A",
                "G",
                ".",
                "PASS",
                ".",
                Some("GT"),
                &["0/1"],
                &mut r,
            )
            .unwrap();
            r.shared[16..18].copy_from_slice(&1u16.to_le_bytes()); // n_info = 1
            let key_idx = hdr.string_idx(tag).unwrap() as i8 as u8;
            r.shared.push((1 << 4) | 1); // scalar INT8 key
            r.shared.push(key_idx);
            r.shared.extend_from_slice(typed);
            r
        };

        // Reserved negative sentinels (INT8=-126, INT16=-32766, INT32=-2147483646).
        assert_invalid(
            &make_info_rec("DP", &[(1 << 4) | 1, (-126i8) as u8]),
            "INT8 reserved sentinel",
        );
        let mut i16_bytes = vec![(1 << 4) | 2];
        i16_bytes.extend_from_slice(&(-32_766i16).to_le_bytes());
        assert_invalid(&make_info_rec("DP", &i16_bytes), "INT16 reserved sentinel");
        let mut i32_bytes = vec![(1 << 4) | 3];
        i32_bytes.extend_from_slice(&(-2_147_483_646i32).to_le_bytes());
        assert_invalid(&make_info_rec("DP", &i32_bytes), "INT32 reserved sentinel");

        // Non-finite INFO float32.
        let mut f_bytes = vec![(1 << 4) | 5];
        f_bytes.extend_from_slice(&f32::INFINITY.to_le_bytes());
        assert_invalid(&make_info_rec("AF", &f_bytes), "INFO Inf");

        // INFO TYPE_CHAR: [0x07] -> '.', ';' and control chars rejected.
        let dot_rec = make_info_rec("NOTE", &[(1 << 4) | 7, 0x07]);
        let mut out = String::new();
        decode_record_to_vcf_line(&hdr, &dot_rec, 1, &mut out).unwrap();
        assert!(out.contains("\tNOTE=.\t"), "got {out}");
        assert_invalid(
            &make_info_rec("NOTE", &[(3 << 4) | 7, b'a', b';', b'b']),
            "INFO ;",
        );
        assert_invalid(
            &make_info_rec("NOTE", &[(3 << 4) | 7, b'a', b'\t', b'b']),
            "INFO ctrl",
        );

        // FORMAT TYPE_CHAR: ':' and control chars rejected.
        let mut r_fmt = base.clone();
        r_fmt.shared[23] = 1;
        let fidx = hdr.string_idx("FNOTE").unwrap() as i8 as u8;
        r_fmt.indiv = vec![(1 << 4) | 1, fidx, (3 << 4) | 7, b'a', b':', b'b'];
        assert_invalid(&r_fmt, "FORMAT :");
        r_fmt.indiv = vec![(1 << 4) | 1, fidx, (3 << 4) | 7, b'a', b'\n', b'b'];
        assert_invalid(&r_fmt, "FORMAT ctrl");
    }

    #[test]
    fn push_decoder_reports_decompressed_too_large_not_corrupt_gzip() {
        let hdr = BcfHeader::parse(SAMPLE_HEADER).unwrap();
        let mut bcf_bytes = Vec::new();
        let mut writer = BcfWriter::new(&mut bcf_bytes, &hdr, 6).unwrap();
        let mut rec = BcfRecordBuf::default();
        for i in 0..8u64 {
            encode_vcf_fields_to_record(
                &hdr,
                i + 1,
                "chr1",
                100 + i,
                ".",
                "A",
                "G",
                "40",
                "PASS",
                "DP=20",
                Some("GT:DP"),
                &["0/1:10", "1/1:10"],
                &mut rec,
            )
            .unwrap();
            writer.write_record(&rec).unwrap();
        }
        writer.finish().unwrap();

        let limits = Limits::new(32);
        let mut dec = PushBcfDecoder::new(limits);
        let mut saw_too_large = false;
        for b in bcf_bytes.chunks(1) {
            match dec.push::<(), _>(b, |_| Ok(())) {
                Ok(()) => {}
                Err(PushBcfError::Bcf(BcfError::DecompressedTooLarge { limit })) => {
                    assert_eq!(limit, 32);
                    saw_too_large = true;
                    break;
                }
                Err(other) => panic!("expected DecompressedTooLarge, got {other:?}"),
            }
        }
        if !saw_too_large {
            let err = dec.finish::<(), _>(true, |_| Ok(())).unwrap_err();
            assert!(
                matches!(
                    err,
                    PushBcfError::Bcf(BcfError::DecompressedTooLarge { limit: 32 })
                ),
                "expected DecompressedTooLarge on finish, got {err:?}"
            );
        }
    }
}
