//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry point for `moonwater.bam-stats`.
//!
//! All BAM decoding and statistical accumulation live in `moonwater-bam-stats`
//! (`#![forbid(unsafe_code)]`, optional format adapter recorded in ADR-0012
//! Option 2A / ADR-0004), and all linear-memory FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bam_stats::{analyze, parse_config, BamStats, BamStatsStream, Error, Limits};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive decompressed BAM byte cap for legacy whole-buffer `mw_execute` runs (64 MiB).
/// Prevents decompression bombs from exhausting browser linear memory.
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.bam-stats`.
pub const STREAM_PORT_ORDER: &[&str] = &["alignments"];

pub fn execute_bam_stats(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_DECOMPRESSED_BYTES);
    let stats = analyze(input, &config, limits).map_err(map_error)?;
    Ok(stats.to_canonical_json())
}

struct BamStatsStreamSession {
    stream: Option<BamStatsStream>,
    completed: Option<BamStats>,
}

impl StreamSession for BamStatsStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-stats"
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
                "unknown streaming port `{port}` for moonwater.bam-stats"
            )));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        let stats = stream.finish().map_err(map_error)?;
        self.completed = Some(stats);
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stats = self.completed.ok_or_else(|| {
            AbiError::config("cannot finish streaming session: port `alignments` has not ended")
        })?;
        out.extend_from_slice(&stats.to_canonical_json());
        Ok(())
    }
}

pub fn begin_bam_stats_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes());
    Ok(Box::new(BamStatsStreamSession {
        stream: Some(BamStatsStream::new(config, limits)),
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

export_moonwater_abi_v1!(execute_bam_stats);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bam_stats_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_stats::BGZF_EOF_BLOCK;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT,
        STATUS_OK,
    };

    const SAMPLE_BAM: &[u8] = include_bytes!("../../bam-stats/fixtures/sample.bam");
    const EMPTY_BAM: &[u8] = include_bytes!("../../bam-stats/fixtures/empty.bam");
    const NO_EOF_BAM: &[u8] = include_bytes!("../../bam-stats/fixtures/no-eof.bam");
    const NOT_A_BAM_SAM: &[u8] = include_bytes!("../../bam-stats/fixtures/not-a-bam.sam");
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
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_bam_stats_stream);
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

    /// Encode raw BAM bytes as a valid multi-block SAMv1 §4.1 BGZF stream using
    /// stored DEFLATE blocks (32 KiB per BGZF block) with zero external crates.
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
            out.push(0x01); // BFINAL=1, BTYPE=00 (stored)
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
        let mut raw = Vec::with_capacity(record_count * 128 + 128);
        let header_text = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:1000000\n";
        raw.extend_from_slice(b"BAM\x01");
        raw.extend_from_slice(&(header_text.len() as u32).to_le_bytes());
        raw.extend_from_slice(header_text);
        raw.extend_from_slice(&1u32.to_le_bytes()); // n_ref = 1
        let ref_name = b"chr1\0";
        raw.extend_from_slice(&(ref_name.len() as u32).to_le_bytes());
        raw.extend_from_slice(ref_name);
        raw.extend_from_slice(&1_000_000u32.to_le_bytes());

        let l_seq: u32 = 100;
        let cigar_word: u32 = l_seq << 4; // 100M
        let qname = b"r\0";
        let block_size: u32 = 32 + qname.len() as u32 + 4 + (l_seq / 2) + l_seq;
        for i in 0..record_count {
            let pos = (i as i32) * 10;
            raw.extend_from_slice(&block_size.to_le_bytes());
            raw.extend_from_slice(&0i32.to_le_bytes()); // ref_id = 0
            raw.extend_from_slice(&pos.to_le_bytes());
            raw.push(qname.len() as u8);
            raw.push(60u8); // mapq
            raw.extend_from_slice(&4680u16.to_le_bytes()); // bin
            raw.extend_from_slice(&1u16.to_le_bytes()); // n_cigar_op
            raw.extend_from_slice(&0u16.to_le_bytes()); // flag (primary mapped)
            raw.extend_from_slice(&l_seq.to_le_bytes());
            raw.extend_from_slice(&(-1i32).to_le_bytes()); // next_ref_id
            raw.extend_from_slice(&(-1i32).to_le_bytes()); // next_pos
            raw.extend_from_slice(&0i32.to_le_bytes()); // tlen
            raw.extend_from_slice(qname);
            raw.extend_from_slice(&cigar_word.to_le_bytes());
            raw.resize(raw.len() + (l_seq as usize / 2), 0x11); // packed 'A's
            raw.resize(raw.len() + l_seq as usize, 30); // Phred 30
        }
        encode_multiblock_bgzf(&raw)
    }

    #[test]
    fn executes_valid_empty_bam_to_canonical_json() {
        let bam = minimal_empty_bam();
        let out = execute_bam_stats(&bam, b"{}").expect("valid empty BAM");
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.contains("\"bgzfEofPresent\":true"));
        assert!(text.contains("\"referenceCount\":0"));
        assert!(text.contains("\"unplacedUnmapped\":0"));
    }

    #[test]
    fn maps_bad_config_and_plain_sam_and_limits() {
        let bam = minimal_empty_bam();
        assert_eq!(
            execute_bam_stats(&bam, b"{\"unknown\":true}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_stats(b"@HD\tVN:1.6\n", b"{}")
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
        for (name, bam) in [
            ("sample.bam", SAMPLE_BAM),
            ("empty.bam", EMPTY_BAM),
            ("no-eof.bam", NO_EOF_BAM),
        ] {
            let expected = execute_bam_stats(bam, b"{}").expect(name);
            let s_full = run_stream(bam, b"{}", b"{}", bam.len().max(1)).expect(name);
            let s_13 = run_stream(bam, b"{}", b"{}", 13).expect(name);
            let s_64k = run_stream(bam, b"{}", b"{}", 65536).expect(name);
            assert_eq!(s_full, expected, "{name}: full-chunk mismatch");
            assert_eq!(s_13, expected, "{name}: 13B-chunk mismatch");
            assert_eq!(s_64k, expected, "{name}: 64KiB-chunk mismatch");
            if name == "sample.bam" {
                let s_1 = run_stream(bam, b"{}", b"{}", 1).expect(name);
                assert_eq!(s_1, expected, "{name}: 1B-chunk mismatch");
            }
        }
    }

    #[test]
    fn stream_error_parity_invalid_truncated_no_eof_config_and_limits() {
        // Plain-text SAM rejected with STATUS_INPUT
        let single_sam = execute_bam_stats(NOT_A_BAM_SAM, b"{}").unwrap_err();
        let (st, body) = run_stream(NOT_A_BAM_SAM, b"{}", b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_INPUT);
        assert_eq!(st, single_sam.status);
        assert!(body.contains(r#""kind":"invalid_bam_magic""#), "{body}");

        // Truncated BAM rejected with STATUS_INPUT regardless of chunk size
        let single_trunc = execute_bam_stats(TRUNCATED_BAM, b"{}").unwrap_err();
        for chunk in [13, 65536] {
            let (st, body) = run_stream(TRUNCATED_BAM, b"{}", b"{}", chunk).unwrap_err();
            assert_eq!(st, STATUS_INPUT);
            assert_eq!(st, single_trunc.status);
            assert!(
                body.contains(r#""kind":"truncated_bam_record""#)
                    || body.contains(r#""kind":"invalid_gzip""#),
                "{body}"
            );
        }

        // Missing BGZF EOF when requireBgzfEof: true -> STATUS_INPUT
        let single_eof = execute_bam_stats(NO_EOF_BAM, br#"{"requireBgzfEof":true}"#).unwrap_err();
        let (st, body) =
            run_stream(NO_EOF_BAM, br#"{"requireBgzfEof":true}"#, b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_INPUT);
        assert_eq!(st, single_eof.status);
        assert!(body.contains(r#""kind":"missing_bgzf_eof""#), "{body}");

        // Invalid config -> STATUS_CONFIG
        let (st, body) = run_stream(SAMPLE_BAM, br#"{"unknown":true}"#, b"{}", 64).unwrap_err();
        assert_eq!(st, STATUS_CONFIG);
        assert!(body.contains(r#""kind":"invalid_config""#), "{body}");

        // Invalid meta -> STATUS_CONFIG
        let (st, _) = run_stream(SAMPLE_BAM, b"{}", br#"{"bogus":1}"#, 64).unwrap_err();
        assert_eq!(st, STATUS_CONFIG);

        // maxDecompressedBytes limit enforced -> STATUS_LIMIT
        let (st, body) =
            run_stream(SAMPLE_BAM, b"{}", br#"{"maxDecompressedBytes":64}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(
            body.contains(r#""kind":"decompressed_too_large""#),
            "{body}"
        );
    }

    #[test]
    fn stream_multiblock_synthetic_bgzf_and_meta_limits() {
        // 6,000 records * ~192 B/rec => >1.1 MiB decompressed & >1.1 MiB compressed across ~36 BGZF blocks.
        let bam = build_synthetic_multiblock_bam(6_000);
        assert!(bam.len() > 1_000_000, "bam len = {}", bam.len());

        let expected = execute_bam_stats(&bam, b"{}").expect("single-shot multiblock");
        let s_13 = run_stream(&bam, b"{}", b"{}", 13).expect("stream 13B");
        let s_64k = run_stream(&bam, b"{}", b"{}", 65536).expect("stream 64KiB");
        // Verify explicit maxDecompressedBytes > 64 MiB (128 MiB) succeeds cleanly.
        let s_128m = run_stream(&bam, b"{}", br#"{"maxDecompressedBytes":134217728}"#, 65536)
            .expect("stream 128MiB meta");
        assert_eq!(s_13, expected);
        assert_eq!(s_64k, expected);
        assert_eq!(s_128m, expected);
        let text = std::str::from_utf8(&s_64k).unwrap();
        assert!(text.contains(r#""total":6000"#), "{text}");
        assert!(text.contains(r#""bgzfEofPresent":true"#), "{text}");

        // Custom limit below decompressed size fails closed with STATUS_LIMIT (4).
        let (st, body) =
            run_stream(&bam, b"{}", br#"{"maxDecompressedBytes":262144}"#, 16384).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(
            body.contains(r#""kind":"decompressed_too_large""#),
            "{body}"
        );
    }
}
