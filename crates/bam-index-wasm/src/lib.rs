//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry point for `moonwater.bam-index`.
//!
//! All virtual-offset BGZF/BAM streaming, coordinate-sort verification, and
//! `.bai`/`.csi` serialization live in `moonwater-bam-index`
//! (`#![forbid(unsafe_code)]`, ADR-0026 reusing ADR-0004/ADR-0012
//! `moonwater-bamio`), and all linear-memory FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bam_index::{index_to_vec, parse_config, BamIndexStream, Error, Limits};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive decompressed BAM byte cap for legacy whole-buffer `mw_execute` runs (64 MiB).
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.bam-index`.
pub const STREAM_PORT_ORDER: &[&str] = &["alignments"];

pub fn execute_bam_index(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_DECOMPRESSED_BYTES);
    index_to_vec(input, &config, limits).map_err(map_error)
}

struct BamIndexStreamSession {
    stream: Option<BamIndexStream>,
    ended: bool,
}

impl StreamSession for BamIndexStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-index"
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
                "unknown streaming port `{port}` for moonwater.bam-index"
            )));
        }
        if self.ended {
            return Err(AbiError::config(
                "port `alignments` has already reached EOF",
            ));
        }
        self.ended = true;
        Ok(())
    }

    fn finish(mut self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `alignments` has not ended",
            ));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming session already finished"))?;
        stream.finish(out).map_err(map_error)?;
        Ok(())
    }
}

pub fn begin_bam_index_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes());
    let stream = BamIndexStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(BamIndexStreamSession {
        stream: Some(stream),
        ended: false,
    }))
}

fn map_error(err: Error) -> AbiError {
    match &err {
        Error::InvalidConfig(msg) => AbiError::config(msg.clone()),
        _ if err.is_limit() || err.exit_code() == 1 => {
            AbiError::limit(err.kind_name(), err.to_string())
        }
        _ => AbiError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

export_moonwater_abi_v1!(execute_bam_index);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bam_index_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_OK,
    };

    const SAMPLE_BAM: &[u8] = include_bytes!("../../bam-index/fixtures/sample.bam");
    const SAMPLE_BAI: &[u8] = include_bytes!("../../bam-index/fixtures/sample.bam.bai");
    const SAMPLE_CSI: &[u8] = include_bytes!("../../bam-index/fixtures/sample.bam.csi");
    const DORADO_BAM: &[u8] = include_bytes!("../../bam-index/fixtures/dorado_unaligned.bam");
    const DORADO_BAI: &[u8] = include_bytes!("../../bam-index/fixtures/dorado_unaligned.bam.bai");

    fn run_stream(
        bam: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_bam_index_stream);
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

    #[test]
    fn port_order_and_single_shot_match_goldens() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["alignments"]"#);

        assert_eq!(execute_bam_index(SAMPLE_BAM, b"{}").unwrap(), SAMPLE_BAI);
        assert_eq!(
            execute_bam_index(SAMPLE_BAM, br#"{"format":"csi"}"#).unwrap(),
            SAMPLE_CSI
        );
        assert_eq!(execute_bam_index(DORADO_BAM, b"{}").unwrap(), DORADO_BAI);
    }

    #[test]
    fn stream_chunk_invariance_matches_single_shot_and_rejects_errors() {
        for chunk_sz in [1usize, 7, 67, 4096] {
            assert_eq!(
                run_stream(SAMPLE_BAM, b"{}", b"{}", chunk_sz).unwrap(),
                SAMPLE_BAI
            );
            assert_eq!(
                run_stream(SAMPLE_BAM, br#"{"format":"csi"}"#, b"{}", chunk_sz).unwrap(),
                SAMPLE_CSI
            );
            assert_eq!(
                run_stream(DORADO_BAM, b"{}", b"{}", chunk_sz).unwrap(),
                DORADO_BAI
            );
        }

        let (st, msg) =
            run_stream(SAMPLE_BAM, br#"{"format":"bai","minShift":15}"#, b"{}", 64).unwrap_err();
        assert_eq!(st, STATUS_CONFIG);
        assert!(msg.contains("invalid_config"));

        let (st2, msg2) = run_stream(b"not a bgzf bam", b"{}", b"{}", 7).unwrap_err();
        assert_eq!(st2, STATUS_INPUT);
        assert!(msg2.contains("invalid_bgzf"));
    }
}
