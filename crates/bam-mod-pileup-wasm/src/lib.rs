//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry point for `moonwater.bam-mod-pileup`.
//!
//! All BAM decoding, SAMv1 §1.7 `MM`/`ML` parsing, CIGAR projection, and
//! deterministic pileup aggregation live in `moonwater-bam-mod-pileup`
//! (`#![forbid(unsafe_code)]`, optional format adapter recorded in ADR-0012
//! Option 2A / ADR-0004), and all linear-memory FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bam_mod_pileup::{
    parse_config, pileup, BamModPileupStream, Error, Limits, PileupResult,
};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive decompressed BAM byte cap for legacy whole-buffer `mw_execute` runs (64 MiB).
/// Prevents decompression bombs from exhausting browser linear memory.
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.bam-mod-pileup`.
pub const STREAM_PORT_ORDER: &[&str] = &["alignments"];

pub fn execute_bam_mod_pileup(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_DECOMPRESSED_BYTES);
    let result = pileup(input, &config, limits).map_err(map_error)?;
    Ok(result.to_bed_bytes())
}

struct BamModPileupStreamSession {
    stream: Option<BamModPileupStream>,
    completed: Option<PileupResult>,
}

impl StreamSession for BamModPileupStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-mod-pileup"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        stream.push(chunk).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-mod-pileup"
            )));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        let result = stream.finish().map_err(map_error)?;
        self.completed = Some(result);
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let result = self.completed.ok_or_else(|| {
            AbiError::config("cannot finish streaming session: port `alignments` has not ended")
        })?;
        out.extend_from_slice(&result.to_bed_bytes());
        Ok(())
    }
}

pub fn begin_bam_mod_pileup_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes());
    let stream = BamModPileupStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(BamModPileupStreamSession {
        stream: Some(stream),
        completed: None,
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::DecompressedTooLarge { .. }
        | Error::TooManyReferences { .. }
        | Error::RefNameTooLong { .. }
        | Error::Overflow
        | Error::Io(_) => AbiError::limit(err.kind_name(), err.to_string()),
        other => AbiError::input(
            other.kind_name(),
            other.to_string(),
            None,
            other.record_index(),
        ),
    }
}

export_moonwater_abi_v1!(execute_bam_mod_pileup);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bam_mod_pileup_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_mod_pileup::BGZF_EOF_BLOCK;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT,
        STATUS_OK,
    };

    const SAMPLE_MODS_BAM: &[u8] = include_bytes!("../../bam-mod-pileup/fixtures/sample-mods.bam");
    const NO_MODS_BAM: &[u8] = include_bytes!("../../bam-mod-pileup/fixtures/no-mods.bam");
    const BAD_MM_BAM: &[u8] = include_bytes!("../../bam-mod-pileup/fixtures/bad-mm.bam");
    const NOT_A_BAM_SAM: &[u8] = include_bytes!("../../bam-mod-pileup/fixtures/not-a-bam.sam");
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
        bam: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_bam_mod_pileup_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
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

    fn build_synthetic_multiblock_mod_bam(record_count: usize) -> Vec<u8> {
        let mut raw = Vec::with_capacity(record_count * 220 + 128);
        let header_text = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000000\n";
        raw.extend_from_slice(b"BAM\x01");
        raw.extend_from_slice(&(header_text.len() as u32).to_le_bytes());
        raw.extend_from_slice(header_text);
        raw.extend_from_slice(&1u32.to_le_bytes());
        let ref_name = b"chr1\0";
        raw.extend_from_slice(&(ref_name.len() as u32).to_le_bytes());
        raw.extend_from_slice(ref_name);
        raw.extend_from_slice(&1_000_000u32.to_le_bytes());

        // Sequence of length 100: "CG" repeated 50 times (nibble C=2, G=4 => packed byte 0x24).
        // Aux tags: MM:Z:C+m?,0; + ML:B:C,[200 or 20] (calling first C on each read).
        let l_seq: u32 = 100;
        let cigar_word: u32 = l_seq << 4; // 100M
        let qname = b"r\0";
        let mm_tag = b"MMZC+m?,0;\0";
        for i in 0..record_count {
            let prob: u8 = if i % 2 == 0 { 220 } else { 10 };
            let mut aux = Vec::with_capacity(mm_tag.len() + 9);
            aux.extend_from_slice(mm_tag);
            aux.extend_from_slice(b"MLBC");
            aux.extend_from_slice(&1u32.to_le_bytes());
            aux.push(prob);

            let block_size: u32 =
                32 + qname.len() as u32 + 4 + (l_seq / 2) + l_seq + aux.len() as u32;
            let pos = 100i32;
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
            raw.resize(raw.len() + (l_seq as usize / 2), 0x24); // CG...
            raw.resize(raw.len() + l_seq as usize, 30);
            raw.extend_from_slice(&aux);
        }
        encode_multiblock_bgzf(&raw)
    }

    #[test]
    fn executes_valid_empty_bam_to_empty_bed() {
        let bam = minimal_empty_bam();
        let out = execute_bam_mod_pileup(&bam, b"{}").expect("valid empty BAM");
        assert!(out.is_empty());
    }

    #[test]
    fn maps_bad_config_plain_sam_and_limits() {
        let bam = minimal_empty_bam();
        assert_eq!(
            execute_bam_mod_pileup(&bam, b"{\"unknown\":true}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_mod_pileup(&bam, b"{\"modCodes\":[]}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_mod_pileup(b"@HD\tVN:1.6\n", b"{}")
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
        assert_eq!(
            map_error(Error::DecompressedTooLarge { limit: 64 }).status,
            STATUS_LIMIT
        );
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["alignments"]"#);
    }

    #[test]
    fn stream_matches_single_shot_across_fixtures_and_chunk_sizes() {
        let empty_bam = minimal_empty_bam();
        let cases: &[(&str, &[u8], &[u8])] = &[
            ("sample_5mc", SAMPLE_MODS_BAM, b"{}"),
            (
                "sample_5mc_5hmc",
                SAMPLE_MODS_BAM,
                br#"{"modCodes":["m","h"]}"#,
            ),
            (
                "sample_high_conf",
                SAMPLE_MODS_BAM,
                br#"{"minModProbByte":192,"maxUnmodProbByte":63}"#,
            ),
            ("no_mods", NO_MODS_BAM, b"{}"),
            ("empty_bam", empty_bam.as_slice(), b"{}"),
        ];

        for &(label, bam, cfg) in cases {
            let expected = execute_bam_mod_pileup(bam, cfg).expect(label);
            let s_full = run_stream(bam, cfg, b"{}", bam.len().max(1)).expect(label);
            let s_13 = run_stream(bam, cfg, b"{}", 13).expect(label);
            let s_64k = run_stream(bam, cfg, b"{}", 65536).expect(label);
            assert_eq!(s_full, expected, "{label}: full mismatch");
            assert_eq!(s_13, expected, "{label}: 13B mismatch");
            assert_eq!(s_64k, expected, "{label}: 64KiB mismatch");
            if label == "sample_5mc" {
                let s_1 = run_stream(bam, cfg, b"{}", 1).expect(label);
                assert_eq!(s_1, expected, "{label}: 1B mismatch");
            }
        }
    }

    #[test]
    fn stream_error_parity_bad_mm_sam_truncated_no_eof_config_and_limits() {
        // Malformed MM/ML tag -> STATUS_INPUT (invalid_mod_tag)
        let single_mm = execute_bam_mod_pileup(BAD_MM_BAM, b"{}").unwrap_err();
        for chunk in [13, 65536] {
            let (st, body) = run_stream(BAD_MM_BAM, b"{}", b"{}", chunk).unwrap_err();
            assert_eq!(st, STATUS_INPUT);
            assert_eq!(st, single_mm.status);
            assert!(body.contains(r#""kind":"invalid_mod_tag""#), "{body}");
        }

        // Plain-text SAM -> STATUS_INPUT
        let (st, body) = run_stream(NOT_A_BAM_SAM, b"{}", b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_INPUT);
        assert!(body.contains(r#""kind":"invalid_bam_magic""#), "{body}");

        // Truncated BAM -> STATUS_INPUT
        let (st, _) = run_stream(TRUNCATED_BAM, b"{}", b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_INPUT);

        // Missing BGZF EOF when requireBgzfEof=true -> STATUS_INPUT
        let (st, body) =
            run_stream(NO_EOF_BAM, br#"{"requireBgzfEof":true}"#, b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_INPUT);
        assert!(body.contains(r#""kind":"missing_bgzf_eof""#), "{body}");

        // Invalid config -> STATUS_CONFIG
        let (st, _) = run_stream(SAMPLE_MODS_BAM, br#"{"modCodes":[]}"#, b"{}", 64).unwrap_err();
        assert_eq!(st, STATUS_CONFIG);

        // maxDecompressedBytes limit enforced -> STATUS_LIMIT
        let (st, body) = run_stream(
            SAMPLE_MODS_BAM,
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
        let bam = build_synthetic_multiblock_mod_bam(5_000);
        assert!(bam.len() > 1_000_000, "bam len = {}", bam.len());

        let expected = execute_bam_mod_pileup(&bam, b"{}").expect("single-shot multiblock");
        let s_13 = run_stream(&bam, b"{}", b"{}", 13).expect("stream 13B");
        let s_64k = run_stream(&bam, b"{}", b"{}", 65536).expect("stream 64KiB");
        let s_128m = run_stream(&bam, b"{}", br#"{"maxDecompressedBytes":134217728}"#, 65536)
            .expect("stream 128MiB meta");
        assert_eq!(s_13, expected);
        assert_eq!(s_64k, expected);
        assert_eq!(s_128m, expected);
        assert_eq!(
            std::str::from_utf8(&s_64k).unwrap(),
            "chr1\t100\t101\t0.500000\t5000\t2500\t2500\t+\n"
        );

        let (st, body) =
            run_stream(&bam, b"{}", br#"{"maxDecompressedBytes":262144}"#, 16384).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(
            body.contains(r#""kind":"decompressed_too_large""#),
            "{body}"
        );
    }
}
