//! WebAssembly `moonwater-abi-v2` + `moonwater-stream-v1` entry point for `moonwater.bam-chimeric`.
//!
//! All BAM/BED parsing, `SA:Z:` breakpoint projection, clustering, and gene
//! annotation live in `moonwater-bam-chimeric` (`#![forbid(unsafe_code)]`,
//! ADR-0018 Phase 2 / ADR-0012 Option 2A / ADR-0004), and all linear-memory
//! FFI and multi-input envelope decoding live in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bam_chimeric::{extract_chimeric, parse_config, BamChimericStream, Error, Limits};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive decompressed BAM byte cap for legacy whole-buffer `mw_execute` runs (64 MiB).
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
/// Defensive single BED line cap for browser WASM runs (1 MiB).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
/// Defensive BED gene record cap for browser WASM runs (500,000 intervals).
const WASM_MAX_RECORDS: usize = 500_000;
/// Defensive distinct chimeric breakpoint cap for browser WASM runs (200,000 pairs).
const WASM_MAX_UNIQUE_BREAKPOINTS: usize = 200_000;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.bam-chimeric`.
///
/// The smaller BED `genes` port is ingested and indexed first so the multi-GB
/// `alignments` BAM port can stream in `O(1)` working memory per record.
pub const STREAM_PORT_ORDER: &[&str] = &["genes", "alignments"];

pub fn execute_bam_chimeric(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut alignments: Option<&[u8]> = None;
    let mut genes: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "alignments" => {
                if alignments.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `alignments`"));
                }
            }
            "genes" => {
                if genes.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `genes`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bam-chimeric (expected `alignments` and `genes`)"
                )));
            }
        }
    }

    let alignments_bytes = alignments.ok_or_else(|| {
        AbiError::config("missing required input port `alignments` for moonwater.bam-chimeric")
    })?;
    let genes_bytes = genes.ok_or_else(|| {
        AbiError::config("missing required input port `genes` for moonwater.bam-chimeric")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_DECOMPRESSED_BYTES,
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORDS,
        WASM_MAX_UNIQUE_BREAKPOINTS,
    );
    let report =
        extract_chimeric(alignments_bytes, genes_bytes, &config, &limits).map_err(map_error)?;
    Ok(report.to_canonical_json())
}

struct BamChimericStreamSession {
    stream: BamChimericStream,
}

impl StreamSession for BamChimericStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "genes" => self.stream.push_genes(chunk).map_err(map_error)?,
            "alignments" => self.stream.push_alignments(chunk).map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.bam-chimeric"
                )));
            }
        }
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "genes" => self.stream.end_genes().map_err(map_error)?,
            "alignments" => self.stream.end_alignments().map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.bam-chimeric"
                )));
            }
        }
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let report = self.stream.finish().map_err(map_error)?;
        out.extend_from_slice(&report.to_canonical_json());
        Ok(())
    }
}

pub fn begin_bam_chimeric_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        meta.effective_max_decompressed_bytes(),
        usize::try_from(meta.effective_max_line_bytes()).unwrap_or(usize::MAX),
        usize::try_from(meta.effective_max_records()).unwrap_or(usize::MAX),
        WASM_MAX_UNIQUE_BREAKPOINTS,
    );
    let stream = BamChimericStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(BamChimericStreamSession { stream }))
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

export_moonwater_abi_v2!(execute_bam_chimeric);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bam_chimeric_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_chimeric::BGZF_EOF_BLOCK;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_port_order_abi, stream_push_slice,
        STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT, STATUS_OK,
    };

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
        genes: &[u8],
        bam: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_bam_chimeric_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for chunk in genes.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"genes", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"genes");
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

    const SAMPLE_BAM: &[u8] = include_bytes!("../../bam-chimeric/fixtures/sample.bam");
    const GENES_BED: &[u8] = include_bytes!("../../bam-chimeric/fixtures/genes.bed");
    const GENES_NO_CHR_BED: &[u8] = include_bytes!("../../bam-chimeric/fixtures/genes-no-chr.bed");
    const EMPTY_BED: &[u8] = include_bytes!("../../bam-chimeric/fixtures/empty.bed");

    #[test]
    fn executes_valid_empty_inputs_through_abi_v2_and_stream_v1() {
        let bam = minimal_empty_bam();
        let bed = b"# empty\n";
        let env = encode_multi_inputs(&[("alignments", bam.as_slice()), ("genes", bed.as_slice())])
            .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let single = execute_bam_chimeric(&decoded, b"{}").expect("valid empty inputs");
        let text = std::str::from_utf8(&single).unwrap();
        assert!(text.contains("\"bgzfEofPresent\":true"));
        assert!(text.contains("\"candidateCount\":0"));

        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["genes","alignments"]"#);

        let streamed = run_stream(bed, &bam, b"{}", b"{}", 13).expect("stream empty");
        assert_eq!(streamed, single);
    }

    #[test]
    fn stream_matches_single_shot_across_fixtures_and_chunk_sizes() {
        let cases = [
            ("default", GENES_BED, SAMPLE_BAM, &b"{}"[..]),
            (
                "stranded_no_itd",
                GENES_BED,
                SAMPLE_BAM,
                br#"{"allowSameGeneItd":false,"canonicalizeOrientation":false,"minSupportingReads":1}"#,
            ),
            ("empty_genes", EMPTY_BED, SAMPLE_BAM, b"{}"),
            (
                "ignore_chrom_mismatch",
                GENES_NO_CHR_BED,
                SAMPLE_BAM,
                br#"{"chromMismatchPolicy":"ignore"}"#,
            ),
        ];

        for (label, bed, bam, cfg) in cases {
            let expected =
                execute_bam_chimeric(&[("alignments", bam), ("genes", bed)], cfg).expect(label);
            let s_13 = run_stream(bed, bam, cfg, b"{}", 13).expect(label);
            let s_64k = run_stream(bed, bam, cfg, b"{}", 65536).expect(label);
            assert_eq!(s_13, expected, "{label}: 13B mismatch");
            assert_eq!(s_64k, expected, "{label}: 64KiB mismatch");
            if label == "default" {
                let s_1 = run_stream(bed, bam, cfg, b"{}", 1).expect(label);
                assert_eq!(s_1, expected, "{label}: 1B mismatch");
            }
        }

        let (st, body) = run_stream(GENES_NO_CHR_BED, SAMPLE_BAM, b"{}", b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_INPUT);
        assert!(body.contains(r#""kind":"chrom_naming_mismatch""#), "{body}");
    }

    #[test]
    fn maps_port_config_input_and_limit_errors() {
        let bam = minimal_empty_bam();
        let bed = b"chr1\t0\t10\tGENE1\n";

        assert_eq!(
            execute_bam_chimeric(&[("alignments", bam.as_slice())], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_chimeric(
                &[("alignments", bam.as_slice()), ("genes", bed.as_slice())],
                br#"{"minSupportingReads":0}"#
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_chimeric(
                &[
                    ("alignments", b"@HD\tVN:1.6\n".as_slice()),
                    ("genes", bed.as_slice())
                ],
                b"{}"
            )
            .unwrap_err()
            .status,
            STATUS_INPUT
        );
        assert_eq!(
            map_error(Error::TooManyBreakpoints { limit: 100 }).status,
            STATUS_LIMIT
        );
    }
}
