//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry point for `moonwater.bam-filter`.
//!
//! All BAM decoding, flag/MAPQ/length/region/tag filtering, and BGZF BAM encoding
//! live in `moonwater-bam-filter` (`#![forbid(unsafe_code)]`, ADR-0017 Pillar 2
//! reusing ADR-0004/ADR-0012 `moonwater-bamio`), and all linear-memory FFI lives
//! in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bam_filter::{filter_to_vec, parse_config, BamFilterStream, Error, Limits};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive decompressed BAM byte cap for legacy whole-buffer `mw_execute` runs (64 MiB).
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.bam-filter`.
pub const STREAM_PORT_ORDER: &[&str] = &["alignments"];

pub fn execute_bam_filter(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_DECOMPRESSED_BYTES);
    filter_to_vec(input, &config, limits).map_err(map_error)
}

struct BamFilterStreamSession {
    stream: Option<BamFilterStream>,
    ended: bool,
}

impl StreamSession for BamFilterStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-filter"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        stream.push(chunk, out).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-filter"
            )));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        stream.finish(out).map_err(map_error)?;
        self.ended = true;
        Ok(())
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `alignments` has not ended",
            ));
        }
        Ok(())
    }
}

pub fn begin_bam_filter_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes());
    let stream = BamFilterStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(BamFilterStreamSession {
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

export_moonwater_abi_v1!(execute_bam_filter);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bam_filter_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_filter::BGZF_EOF_BLOCK;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_OK,
    };

    const SAMPLE_BAM: &[u8] = include_bytes!("../../bam-stats/fixtures/sample.bam");

    fn run_stream(
        bam: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_bam_filter_stream);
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
    fn stream_port_order_and_chunk_invariance_match_abi_v1() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["alignments"]"#);

        let cfg = br#"{"excludeFlags":3844,"minMapq":20}"#;
        let oneshot = execute_bam_filter(SAMPLE_BAM, cfg).unwrap();
        assert!(oneshot.ends_with(&BGZF_EOF_BLOCK));

        for chunk_size in [1usize, 7, 67, 4096] {
            let streamed = run_stream(SAMPLE_BAM, cfg, b"{}", chunk_size).unwrap();
            assert_eq!(streamed, oneshot, "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn rejects_invalid_config_and_non_bam_input() {
        let err = run_stream(
            SAMPLE_BAM,
            br#"{"stripTags":["OQ"],"keepTags":["RG"]}"#,
            b"{}",
            64,
        )
        .unwrap_err();
        assert_eq!(err.0, STATUS_CONFIG);

        let err = run_stream(b"@HD\tVN:1.6\n", b"{}", b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_INPUT);
    }
}
