//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry point for `moonwater.vcf-to-bcf`.
//!
//! All VCF 4.x parsing, BCFv2.2 binary encoding, and deterministic BGZF compression live in
//! `moonwater-vcf-to-bcf` / `moonwater-bcfio` (`#![forbid(unsafe_code)]`, 0 new external crates),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_vcf_to_bcf::{convert_to_vec, parse_config, Error, Limits, VcfToBcfStream};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.vcf-to-bcf`.
pub const STREAM_PORT_ORDER: &[&str] = &["variants"];

pub fn execute_vcf_to_bcf(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    convert_to_vec(input, &config, Limits::default()).map_err(map_error)
}

struct VcfToBcfStreamSession {
    stream: Option<VcfToBcfStream>,
    ended: bool,
}

impl StreamSession for VcfToBcfStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "variants" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.vcf-to-bcf"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `variants` has already reached EOF"))?;
        stream.push(chunk, out).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "variants" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.vcf-to-bcf"
            )));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("port `variants` has already reached EOF"))?;
        stream.finish(out).map_err(map_error)?;
        self.ended = true;
        Ok(())
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `variants` has not ended",
            ));
        }
        Ok(())
    }
}

pub fn begin_vcf_to_bcf_stream(
    config_bytes: &[u8],
    _meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let stream = VcfToBcfStream::new(config, Limits::default()).map_err(map_error)?;
    Ok(Box::new(VcfToBcfStreamSession {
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

export_moonwater_abi_v1!(execute_vcf_to_bcf);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_vcf_to_bcf_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_vcf_to_bcf::BGZF_EOF_BLOCK;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_OK,
    };

    const SAMPLE_VCF: &[u8] = include_bytes!("../../vcf-to-bcf/fixtures/sample.vcf");
    const EXPECTED_BCF: &[u8] = include_bytes!("../../vcf-to-bcf/fixtures/expected-sample.bcf");

    fn run_stream(vcf: &[u8], config: &[u8], chunk_size: usize) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, b"{}", begin_vcf_to_bcf_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for chunk in vcf.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"variants", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"variants");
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
        assert_eq!(output_bytes(), br#"["variants"]"#);

        let oneshot = execute_vcf_to_bcf(SAMPLE_VCF, b"{}").unwrap();
        assert!(oneshot.ends_with(&BGZF_EOF_BLOCK));
        assert_eq!(oneshot, EXPECTED_BCF);

        for chunk_size in [1usize, 7, 67, 4096] {
            let streamed = run_stream(SAMPLE_VCF, b"{}", chunk_size).unwrap();
            assert_eq!(streamed, oneshot, "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn rejects_invalid_config_and_compressed_input() {
        let err = run_stream(SAMPLE_VCF, br#"{"compressionLevel":10}"#, 64).unwrap_err();
        assert_eq!(err.0, STATUS_CONFIG);

        let err = run_stream(&[0x1f, 0x8b, 0x08, 0x00], b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_INPUT);
    }
}
