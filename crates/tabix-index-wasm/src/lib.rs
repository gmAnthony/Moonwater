//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry point for `moonwater.tabix-index`.
//!
//! All virtual-offset BGZF scanning, coordinate-sort verification, and `.tbi`/`.csi`
//! serialization live in `moonwater-tabix-index` (`#![forbid(unsafe_code)]`, 0 new external
//! crates, ADR-0033), and all linear-memory FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_tabix_index::{index_to_vec, parse_config, Error, Limits, TabixIndexStream};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive decompressed byte cap for legacy whole-buffer `mw_execute` runs (64 MiB).
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.tabix-index`.
pub const STREAM_PORT_ORDER: &[&str] = &["records"];

pub fn execute_tabix_index(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_DECOMPRESSED_BYTES);
    index_to_vec(input, &config, limits).map_err(map_error)
}

struct TabixIndexStreamSession {
    stream: Option<TabixIndexStream>,
    ended: bool,
}

impl StreamSession for TabixIndexStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "records" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.tabix-index"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `records` has already reached EOF"))?;
        stream.push(chunk).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "records" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.tabix-index"
            )));
        }
        if self.ended {
            return Err(AbiError::config("port `records` has already reached EOF"));
        }
        self.ended = true;
        Ok(())
    }

    fn finish(mut self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `records` has not ended",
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

pub fn begin_tabix_index_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes());
    let stream = TabixIndexStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(TabixIndexStreamSession {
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
        _ => AbiError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

export_moonwater_abi_v1!(execute_tabix_index);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_tabix_index_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_OK,
    };

    const SAMPLE_VCF_GZ: &[u8] = include_bytes!("../../tabix-index/fixtures/sample.vcf.gz");
    const SAMPLE_VCF_TBI: &[u8] = include_bytes!("../../tabix-index/fixtures/sample.vcf.gz.tbi");

    #[test]
    fn abi_v1_and_stream_v1_match_golden_and_chunk_invariance() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["records"]"#);

        let cfg = br#"{"preset":"vcf","indexFormat":"tbi"}"#;
        let expected = execute_tabix_index(SAMPLE_VCF_GZ, cfg).unwrap();
        assert_eq!(expected, SAMPLE_VCF_TBI);

        for chunk_sz in [1usize, 11, 64, SAMPLE_VCF_GZ.len()] {
            assert_eq!(
                stream_begin_slice(STREAM_PORT_ORDER, cfg, b"{}", begin_tabix_index_stream),
                STATUS_OK
            );
            let mut got = Vec::new();
            for chunk in SAMPLE_VCF_GZ.chunks(chunk_sz) {
                assert_eq!(stream_push_slice(b"records", chunk), STATUS_OK);
                got.extend_from_slice(&output_bytes());
            }
            assert_eq!(stream_end_port_slice(b"records"), STATUS_OK);
            got.extend_from_slice(&output_bytes());
            assert_eq!(stream_finish_abi(), STATUS_OK);
            got.extend_from_slice(&output_bytes());
            assert_eq!(got, expected, "chunk_sz={chunk_sz}");
        }

        // Reject missing preset & non-BGZF
        assert_eq!(
            stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_tabix_index_stream),
            STATUS_CONFIG
        );
        assert_eq!(
            stream_begin_slice(STREAM_PORT_ORDER, cfg, b"{}", begin_tabix_index_stream),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"records", b"plain text\n"), STATUS_INPUT);
    }
}
