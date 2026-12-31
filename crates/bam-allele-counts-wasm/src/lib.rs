//! WebAssembly `moonwater-abi-v2` + `moonwater-stream-v1` entry point for `moonwater.bam-allele-counts`.
//!
//! All BAM/VCF parsing and exact per-site allele counting live in
//! `moonwater-bam-allele-counts` (`#![forbid(unsafe_code)]`, optional format
//! adapter recorded in ADR-0012 Option 2A / ADR-0004), and all linear-memory
//! FFI and multi-input envelope decoding live in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bam_allele_counts::{
    compute_allele_counts, parse_config, BamAlleleCountsStream, Error, Limits,
};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive decompressed BAM byte cap for legacy whole-buffer `mw_execute` runs (64 MiB).
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
/// Defensive single VCF line cap for legacy browser WASM runs (1 MiB).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
/// Defensive VCF record cap for legacy browser WASM runs (500,000 records).
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.bam-allele-counts`.
///
/// The smaller VCF `sites` port is ingested and indexed first so the multi-GB
/// `alignments` BAM port can stream in `O(1)` memory per record.
pub const STREAM_PORT_ORDER: &[&str] = &["sites", "alignments"];

pub fn execute_bam_allele_counts(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut alignments: Option<&[u8]> = None;
    let mut sites: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "alignments" => {
                if alignments.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `alignments`"));
                }
            }
            "sites" => {
                if sites.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `sites`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bam-allele-counts (expected `alignments` and `sites`)"
                )));
            }
        }
    }

    let alignments_bytes = alignments.ok_or_else(|| {
        AbiError::config("missing required input port `alignments` for moonwater.bam-allele-counts")
    })?;
    let sites_bytes = sites.ok_or_else(|| {
        AbiError::config("missing required input port `sites` for moonwater.bam-allele-counts")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_DECOMPRESSED_BYTES,
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORDS,
    );
    let summary = compute_allele_counts(alignments_bytes, sites_bytes, &config, &limits)
        .map_err(map_error)?;
    Ok(summary.to_canonical_json())
}

struct BamAlleleCountsStreamSession {
    stream: BamAlleleCountsStream,
}

impl StreamSession for BamAlleleCountsStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "sites" => self.stream.push_sites(chunk).map_err(map_error)?,
            "alignments" => self.stream.push_alignments(chunk).map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.bam-allele-counts"
                )));
            }
        }
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "sites" => self.stream.end_sites().map_err(map_error)?,
            "alignments" => self.stream.end_alignments().map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.bam-allele-counts"
                )));
            }
        }
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let summary = self.stream.finish().map_err(map_error)?;
        out.extend_from_slice(&summary.to_canonical_json());
        Ok(())
    }
}

pub fn begin_bam_allele_counts_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        meta.effective_max_decompressed_bytes(),
        usize::try_from(meta.effective_max_line_bytes()).unwrap_or(usize::MAX),
        usize::try_from(meta.effective_max_records()).unwrap_or(usize::MAX),
    );
    let stream = BamAlleleCountsStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(BamAlleleCountsStreamSession { stream }))
}

fn map_error(err: Error) -> AbiError {
    match &err {
        Error::InvalidConfig(msg) => AbiError::config(msg.clone()),
        Error::Io(_) => AbiError::limit("io_error", err.to_string()),
        _ if err.is_limit() => AbiError::limit(err.kind_name(), err.to_string()),
        _ => AbiError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

export_moonwater_abi_v2!(execute_bam_allele_counts);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bam_allele_counts_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_allele_counts::BGZF_EOF_BLOCK;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_port_order_abi, stream_push_slice,
        STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT, STATUS_OK,
    };

    const SAMPLE_BAM: &[u8] = include_bytes!("../../bam-allele-counts/fixtures/sample.bam");
    const SITES_VCF: &[u8] = include_bytes!("../../bam-allele-counts/fixtures/sites.vcf");
    const SITES_WITH_INDELS_VCF: &[u8] =
        include_bytes!("../../bam-allele-counts/fixtures/sites-with-indels.vcf");
    const SITES_CHROM_MISMATCH_VCF: &[u8] =
        include_bytes!("../../bam-allele-counts/fixtures/sites-chrom-mismatch.vcf");
    const HEADER_ONLY_VCF: &[u8] =
        include_bytes!("../../bam-allele-counts/fixtures/header-only.vcf");
    const NO_EOF_BAM: &[u8] = include_bytes!("../../bam-stats/fixtures/no-eof.bam");
    const TRUNCATED_BAM: &[u8] = include_bytes!("../../bam-stats/fixtures/truncated.bam");

    fn minimal_empty_bam() -> Vec<u8> {
        let mut out = vec![
            0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, 0x42, 0x43,
            0x02, 0x00, 0x21, 0x00, 0x73, 0x72, 0xf4, 0x65, 0x64, 0x80, 0x02, 0x00, 0x7c, 0xb1,
            0x74, 0xcc, 0x0c, 0x00, 0x00, 0x00,
        ];
        out.extend_from_slice(&BGZF_EOF_BLOCK);
        out
    }

    fn run_stream(
        sites: &[u8],
        bam: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(
            STREAM_PORT_ORDER,
            config,
            meta,
            begin_bam_allele_counts_stream,
        );
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for chunk in sites.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"sites", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"sites");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        out.extend_from_slice(&output_bytes());
        for chunk in bam.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"alignments", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"alignments");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        out.extend_from_slice(&output_bytes());
        let st = stream_finish_abi();
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        out.extend_from_slice(&output_bytes());
        Ok(out)
    }

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xffff_ffff;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn encode_multiblock_bgzf(raw: &[u8]) -> Vec<u8> {
        const BLOCK_LEN: usize = 32 * 1024;
        let mut out = Vec::with_capacity(raw.len() + (raw.len() / BLOCK_LEN + 2) * 32);
        for chunk in raw.chunks(BLOCK_LEN) {
            let len = chunk.len() as u16;
            let nlen = !len;
            let bsize = (18 + 5 + chunk.len() + 8 - 1) as u16;
            out.extend_from_slice(&[
                0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, b'B', b'C',
                0x02, 0x00,
            ]);
            out.extend_from_slice(&bsize.to_le_bytes());
            out.push(0x01);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&nlen.to_le_bytes());
            out.extend_from_slice(chunk);
            out.extend_from_slice(&crc32_ieee(chunk).to_le_bytes());
            out.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        }
        out.extend_from_slice(&BGZF_EOF_BLOCK);
        out
    }

    fn build_synthetic_multiblock_bam(record_count: usize) -> Vec<u8> {
        let mut raw = Vec::with_capacity(record_count * 200 + 128);
        let header_text = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000000\n";
        raw.extend_from_slice(b"BAM\x01");
        raw.extend_from_slice(&(header_text.len() as u32).to_le_bytes());
        raw.extend_from_slice(header_text);
        raw.extend_from_slice(&1u32.to_le_bytes());
        let ref_name = b"chr1\0";
        raw.extend_from_slice(&(ref_name.len() as u32).to_le_bytes());
        raw.extend_from_slice(ref_name);
        raw.extend_from_slice(&1_000_000u32.to_le_bytes());

        let l_seq: u32 = 100;
        let cigar_word: u32 = l_seq << 4; // 100M
        let qname = b"r\0";
        let block_size: u32 = 32 + qname.len() as u32 + 4 + (l_seq / 2) + l_seq;
        for i in 0..record_count {
            let pos = 50i32; // covers 0-based [50, 150), i.e. 1-based [51, 150]
            let seq_byte = if i % 4 == 0 { 0x44 } else { 0x11 }; // 25% 'G', 75% 'A'
            raw.extend_from_slice(&block_size.to_le_bytes());
            raw.extend_from_slice(&0i32.to_le_bytes());
            raw.extend_from_slice(&pos.to_le_bytes());
            raw.push(qname.len() as u8);
            raw.push(60u8);
            raw.extend_from_slice(&4680u16.to_le_bytes());
            raw.extend_from_slice(&1u16.to_le_bytes());
            raw.extend_from_slice(&0u16.to_le_bytes());
            raw.extend_from_slice(&l_seq.to_le_bytes());
            raw.extend_from_slice(&(-1i32).to_le_bytes());
            raw.extend_from_slice(&(-1i32).to_le_bytes());
            raw.extend_from_slice(&0i32.to_le_bytes());
            raw.extend_from_slice(qname);
            raw.extend_from_slice(&cigar_word.to_le_bytes());
            raw.resize(raw.len() + (l_seq as usize / 2), seq_byte);
            raw.resize(raw.len() + l_seq as usize, 30);
        }
        encode_multiblock_bgzf(&raw)
    }

    #[test]
    fn executes_valid_empty_inputs_through_abi_v2() {
        let bam = minimal_empty_bam();
        let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";
        let env = encode_multi_inputs(&[("alignments", bam.as_slice()), ("sites", vcf.as_slice())])
            .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out = execute_bam_allele_counts(&decoded, b"{}").expect("valid empty inputs");
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.contains("\"bgzfEofPresent\":true"));
        assert!(text.contains("\"siteCount\":0"));
        assert!(text.contains("\"coveredSiteCount\":0"));
    }

    #[test]
    fn maps_port_config_input_and_limit_errors() {
        let bam = minimal_empty_bam();
        let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t50\tPASS\t.\n";

        assert_eq!(
            execute_bam_allele_counts(&[("alignments", bam.as_slice())], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_allele_counts(
                &[
                    ("alignments", bam.as_slice()),
                    ("sites", vcf.as_slice()),
                    ("extra", b"".as_slice()),
                ],
                b"{}"
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_allele_counts(
                &[("alignments", bam.as_slice()), ("sites", vcf.as_slice())],
                br#"{"minBaseq":94}"#
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_allele_counts(
                &[
                    ("alignments", b"@HD\tVN:1.6\n".as_slice()),
                    ("sites", vcf.as_slice())
                ],
                b"{}"
            )
            .unwrap_err()
            .status,
            STATUS_INPUT
        );
        assert_eq!(map_error(Error::Overflow).status, STATUS_LIMIT);
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["sites","alignments"]"#);
    }

    #[test]
    fn stream_matches_single_shot_across_fixtures_and_chunk_sizes() {
        let empty_bam = minimal_empty_bam();
        let cases = [
            ("default", SITES_VCF, SAMPLE_BAM, &b"{}"[..]),
            ("minBaseq20", SITES_VCF, SAMPLE_BAM, br#"{"minBaseq":20}"#),
            (
                "skip_non_snp",
                SITES_WITH_INDELS_VCF,
                SAMPLE_BAM,
                br#"{"nonSnpPolicy":"skip"}"#,
            ),
            ("header_only_vcf", HEADER_ONLY_VCF, SAMPLE_BAM, b"{}"),
            ("empty_bam", SITES_VCF, empty_bam.as_slice(), b"{}"),
            (
                "ignore_chrom_mismatch",
                SITES_CHROM_MISMATCH_VCF,
                SAMPLE_BAM,
                br#"{"chromMismatchPolicy":"ignore"}"#,
            ),
        ];

        for (label, vcf, bam, cfg) in cases {
            let expected = execute_bam_allele_counts(&[("alignments", bam), ("sites", vcf)], cfg)
                .expect(label);
            let s_full =
                run_stream(vcf, bam, cfg, b"{}", bam.len().max(vcf.len()).max(1)).expect(label);
            let s_13 = run_stream(vcf, bam, cfg, b"{}", 13).expect(label);
            let s_64k = run_stream(vcf, bam, cfg, b"{}", 65536).expect(label);
            assert_eq!(s_full, expected, "{label}: full mismatch");
            assert_eq!(s_13, expected, "{label}: 13B mismatch");
            assert_eq!(s_64k, expected, "{label}: 64KiB mismatch");
            if label == "default" {
                let s_1 = run_stream(vcf, bam, cfg, b"{}", 1).expect(label);
                assert_eq!(s_1, expected, "{label}: 1B mismatch");
            }
        }
    }

    #[test]
    fn stream_error_parity_chrom_mismatch_non_snp_truncated_no_eof_config_and_limits() {
        // Chrom naming mismatch rejected with STATUS_INPUT
        let single_mm = execute_bam_allele_counts(
            &[
                ("alignments", SAMPLE_BAM),
                ("sites", SITES_CHROM_MISMATCH_VCF),
            ],
            b"{}",
        )
        .unwrap_err();
        for chunk in [13, 65536] {
            let (st, body) =
                run_stream(SITES_CHROM_MISMATCH_VCF, SAMPLE_BAM, b"{}", b"{}", chunk).unwrap_err();
            assert_eq!(st, STATUS_INPUT);
            assert_eq!(st, single_mm.status);
            assert!(body.contains(r#""kind":"chrom_naming_mismatch""#), "{body}");
        }

        // Non-SNP site under default reject policy -> STATUS_INPUT
        let (st, body) =
            run_stream(SITES_WITH_INDELS_VCF, SAMPLE_BAM, b"{}", b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_INPUT);
        assert!(body.contains(r#""kind":"non_snp_site""#), "{body}");

        // Truncated BAM -> STATUS_INPUT
        let (st, _) = run_stream(SITES_VCF, TRUNCATED_BAM, b"{}", b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_INPUT);

        // Missing BGZF EOF when requireBgzfEof=true -> STATUS_INPUT
        let (st, body) = run_stream(
            HEADER_ONLY_VCF,
            NO_EOF_BAM,
            br#"{"requireBgzfEof":true}"#,
            b"{}",
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_INPUT);
        assert!(body.contains(r#""kind":"missing_bgzf_eof""#), "{body}");

        // Invalid config -> STATUS_CONFIG
        let (st, _) =
            run_stream(SITES_VCF, SAMPLE_BAM, br#"{"minBaseq":94}"#, b"{}", 64).unwrap_err();
        assert_eq!(st, STATUS_CONFIG);

        // Out-of-order port (`alignments` before `sites`) -> STATUS_CONFIG
        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                b"{}",
                begin_bam_allele_counts_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"alignments", SAMPLE_BAM), STATUS_CONFIG);

        // maxLineBytes limit enforced on sites -> STATUS_LIMIT
        let (st, body) =
            run_stream(SITES_VCF, SAMPLE_BAM, b"{}", br#"{"maxLineBytes":10}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"line_too_long""#), "{body}");

        // maxRecords limit enforced on sites -> STATUS_LIMIT
        let (st, body) =
            run_stream(SITES_VCF, SAMPLE_BAM, b"{}", br#"{"maxRecords":1}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");

        // maxDecompressedBytes limit enforced on alignments -> STATUS_LIMIT
        let (st, body) = run_stream(
            SITES_VCF,
            SAMPLE_BAM,
            b"{}",
            br#"{"maxDecompressedBytes":64}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(
            body.contains(r#""kind":"decompressed_too_large""#),
            "{body}"
        );
    }

    #[test]
    fn stream_multiblock_synthetic_bgzf_and_meta_limits() {
        let bam = build_synthetic_multiblock_bam(6_000);
        assert!(bam.len() > 1_000_000, "bam len = {}", bam.len());
        let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t75\t.\tA\tG\t50\tPASS\t.\nchr1\t100\t.\tA\tG\t50\tPASS\t.\n";

        let expected = execute_bam_allele_counts(
            &[("alignments", bam.as_slice()), ("sites", vcf.as_slice())],
            b"{}",
        )
        .expect("single-shot multiblock");
        let s_13 = run_stream(vcf, &bam, b"{}", b"{}", 13).expect("stream 13B");
        let s_64k = run_stream(vcf, &bam, b"{}", b"{}", 65536).expect("stream 64KiB");
        let s_128m = run_stream(
            vcf,
            &bam,
            b"{}",
            br#"{"maxDecompressedBytes":134217728}"#,
            65536,
        )
        .expect("stream 128MiB meta");
        assert_eq!(s_13, expected);
        assert_eq!(s_64k, expected);
        assert_eq!(s_128m, expected);
        let text = std::str::from_utf8(&s_64k).unwrap();
        assert!(text.contains(r#""altFraction":"0.250000""#), "{text}");
        assert!(text.contains(r#""depth":6000"#), "{text}");

        let (st, body) = run_stream(
            vcf,
            &bam,
            b"{}",
            br#"{"maxDecompressedBytes":262144}"#,
            16384,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(
            body.contains(r#""kind":"decompressed_too_large""#),
            "{body}"
        );
    }
}
