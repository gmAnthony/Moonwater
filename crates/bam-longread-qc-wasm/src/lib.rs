//! WebAssembly `moonwater-abi-v2` + `moonwater-stream-v1` entry point for `moonwater.bam-longread-qc`.
//!
//! All BAM/BED parsing, exact hybrid read-length N50/N90 histogram, phasing-tag counts,
//! and adaptive-sampling enrichment live in `moonwater-bam-longread-qc` (`#![forbid(unsafe_code)]`,
//! ADR-0036 reusing `moonwater-bamio` + `moonwater-bedio`), and all linear-memory FFI
//! lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bam_longread_qc::{compute_qc, parse_config, BamLongreadQcStream, Error, Limits};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.bam-longread-qc`.
pub const STREAM_PORT_ORDER: &[&str] = &["targets", "alignments"];

pub fn execute_bam_longread_qc(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut alignments: Option<&[u8]> = None;
    let mut targets: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "alignments" => {
                if alignments.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `alignments`"));
                }
            }
            "targets" => {
                if targets.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `targets`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bam-longread-qc (expected `alignments` and `targets`)"
                )));
            }
        }
    }

    let alignments_bytes = alignments.ok_or_else(|| {
        AbiError::config("missing required input port `alignments` for moonwater.bam-longread-qc")
    })?;
    let targets_bytes = targets.unwrap_or(b"");

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_DECOMPRESSED_BYTES,
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORDS,
    );
    let summary =
        compute_qc(alignments_bytes, targets_bytes, &config, &limits).map_err(map_error)?;
    Ok(summary.to_canonical_json())
}

struct BamLongreadQcStreamSession {
    stream: BamLongreadQcStream,
}

impl StreamSession for BamLongreadQcStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "targets" => self.stream.push_targets(chunk).map_err(map_error)?,
            "alignments" => self.stream.push_alignments(chunk).map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.bam-longread-qc"
                )));
            }
        }
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "targets" => self.stream.end_targets().map_err(map_error)?,
            "alignments" => self.stream.end_alignments().map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.bam-longread-qc"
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

pub fn begin_bam_longread_qc_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        meta.effective_max_decompressed_bytes(),
        usize::try_from(meta.effective_max_line_bytes()).unwrap_or(usize::MAX),
        usize::try_from(meta.effective_max_records()).unwrap_or(usize::MAX),
    );
    let stream = BamLongreadQcStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(BamLongreadQcStreamSession { stream }))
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

export_moonwater_abi_v2!(execute_bam_longread_qc);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bam_longread_qc_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_OK,
    };

    const SAMPLE_BAM: &[u8] = include_bytes!("../../bam-depth/fixtures/sample.bam");
    const TARGETS_BED: &[u8] = include_bytes!("../../bam-depth/fixtures/targets.bed");

    fn run_stream(
        targets: &[u8],
        bam: &[u8],
        config: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(
            STREAM_PORT_ORDER,
            config,
            b"{}",
            begin_bam_longread_qc_stream,
        );
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        for chunk in targets.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"targets", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
        }
        let st = stream_end_port_slice(b"targets");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        for chunk in bam.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"alignments", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
        }
        let st = stream_end_port_slice(b"alignments");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let st = stream_finish_abi();
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        Ok(output_bytes())
    }

    #[test]
    fn stream_matches_abi_v2_across_chunk_sizes() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["targets","alignments"]"#);

        let oneshot = execute_bam_longread_qc(
            &[("alignments", SAMPLE_BAM), ("targets", TARGETS_BED)],
            b"{}",
        )
        .unwrap();
        for chunk in [1usize, 7, 67, 4096] {
            let streamed = run_stream(TARGETS_BED, SAMPLE_BAM, b"{}", chunk).unwrap();
            assert_eq!(streamed, oneshot, "chunk={chunk}");
        }
    }

    #[test]
    fn maps_config_input_limit_port_order_and_mwi2_errors() {
        use moonwater_wasm_abi::{decode_multi_inputs, STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT};

        // Malformed MWI2 envelope rejected.
        assert!(decode_multi_inputs(b"BAD!").is_err());

        // Missing/duplicate/unknown ports & bad config -> STATUS_CONFIG.
        assert_eq!(
            execute_bam_longread_qc(&[], b"{}").unwrap_err().status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_longread_qc(
                &[("alignments", SAMPLE_BAM), ("alignments", SAMPLE_BAM)],
                b"{}"
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_longread_qc(&[("alignments", SAMPLE_BAM), ("bogus", b"")], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_longread_qc(&[("alignments", SAMPLE_BAM)], b"{\"unknown\":1}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );

        // Bad BAM input -> STATUS_INPUT.
        assert_eq!(
            execute_bam_longread_qc(&[("alignments", b"NOT_BAM")], b"{}")
                .unwrap_err()
                .status,
            STATUS_INPUT
        );

        // Tight StreamMeta limit -> STATUS_LIMIT.
        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                br#"{"maxRecords":1}"#,
                begin_bam_longread_qc_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"targets", TARGETS_BED), STATUS_LIMIT);

        // Wrong port / premature finish -> STATUS_CONFIG.
        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                b"{}",
                begin_bam_longread_qc_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"bogus", b"x"), STATUS_CONFIG);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);
    }
}
