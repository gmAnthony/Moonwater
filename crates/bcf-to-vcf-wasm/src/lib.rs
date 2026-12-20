//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry point for `moonwater.bcf-to-vcf`.
//!
//! All BCFv2.2 decoding and VCF formatting live in `moonwater-bcf-to-vcf` / `moonwater-bcfio`
//! (`#![forbid(unsafe_code)]`, 0 new external crates), and all linear-memory FFI lives in
//! `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bcf_to_vcf::{convert_to_vec, parse_config, BcfToVcfStream, Error, Limits};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive decompressed BCF byte cap for legacy whole-buffer `mw_execute` runs (64 MiB).
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.bcf-to-vcf`.
pub const STREAM_PORT_ORDER: &[&str] = &["bcf"];

pub fn execute_bcf_to_vcf(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_DECOMPRESSED_BYTES);
    convert_to_vec(input, &config, limits).map_err(map_error)
}

struct BcfToVcfStreamSession {
    stream: Option<BcfToVcfStream>,
    ended: bool,
}

impl StreamSession for BcfToVcfStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "bcf" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bcf-to-vcf"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `bcf` has already reached EOF"))?;
        stream.push(chunk, out).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "bcf" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bcf-to-vcf"
            )));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("port `bcf` has already reached EOF"))?;
        stream.finish(out).map_err(map_error)?;
        self.ended = true;
        Ok(())
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `bcf` has not ended",
            ));
        }
        Ok(())
    }
}

pub fn begin_bcf_to_vcf_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes());
    let stream = BcfToVcfStream::new(config, limits);
    Ok(Box::new(BcfToVcfStreamSession {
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

export_moonwater_abi_v1!(execute_bcf_to_vcf);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bcf_to_vcf_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_OK,
    };

    const SAMPLE_BCF: &[u8] = include_bytes!("../../bcf-to-vcf/fixtures/sample.bcf");
    const EXPECTED_VCF: &[u8] = include_bytes!("../../bcf-to-vcf/fixtures/expected-sample.vcf");

    fn run_stream(bcf: &[u8], config: &[u8], chunk_size: usize) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, b"{}", begin_bcf_to_vcf_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for chunk in bcf.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"bcf", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"bcf");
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
    fn stream_chunk_invariance_matches_abi_v1_and_golden() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["bcf"]"#);

        let oneshot = execute_bcf_to_vcf(SAMPLE_BCF, b"{}").unwrap();
        assert_eq!(oneshot, EXPECTED_VCF);

        for chunk_size in [1usize, 7, 67, 4096] {
            let streamed = run_stream(SAMPLE_BCF, b"{}", chunk_size).unwrap();
            assert_eq!(streamed, oneshot, "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn rejects_invalid_config_and_non_bcf_input() {
        let err = run_stream(SAMPLE_BCF, br#"{"unknown":true}"#, 64).unwrap_err();
        assert_eq!(err.0, STATUS_CONFIG);

        let err = run_stream(b"##fileformat=VCFv4.2\n", b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_INPUT);
    }
}
