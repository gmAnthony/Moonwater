//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry points for
//! `moonwater.vcf-query`.
//!
//! All VCF parsing and TSV projection live in `moonwater-vcf-query`
//! (`#![forbid(unsafe_code)]`, zero external dependencies), and all linear-memory
//! FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_vcf_query::{parse_config, query_vcf_bytes, Error, Limits, VcfQueryStream};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_RECORDS: usize = 2_000_000;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.vcf-query`.
pub const STREAM_PORT_ORDER: &[&str] = &["variants"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_vcf_query(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    query_vcf_bytes(input, &config, &limits).map_err(map_error)
}

struct VcfQuerySession {
    stream: Option<VcfQueryStream>,
    ended: bool,
}

impl StreamSession for VcfQuerySession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "variants" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.vcf-query"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `variants` has already reached EOF"))?;
        stream.push(chunk, out).map_err(map_error)
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "variants" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.vcf-query"
            )));
        }
        if self.ended {
            return Err(AbiError::config("port `variants` has already reached EOF"));
        }
        self.ended = true;
        Ok(())
    }

    fn finish(mut self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `variants` has not ended",
            ));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming session already finished"))?;
        stream.finish(out).map(|_| ()).map_err(map_error)
    }
}

pub fn begin_vcf_query_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    let stream = VcfQueryStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(VcfQuerySession {
        stream: Some(stream),
        ended: false,
    }))
}

fn map_error(err: Error) -> AbiError {
    if err.is_config() {
        AbiError::config(err.to_string())
    } else if err.is_limit() {
        AbiError::limit(err.kind_name(), err.to_string())
    } else {
        AbiError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    }
}

export_moonwater_abi_v1!(execute_vcf_query);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_vcf_query_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_OK,
    };

    const SAMPLE: &[u8] = include_bytes!("../../vcf-query/fixtures/sample.vcf");

    #[test]
    fn abi_v1_and_stream_v1_match_byte_for_byte() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["variants"]"#);

        let cfg = br#"{"columns":["CHROM","POS","SAMPLE","INFO/DP","INFO/SOMATIC","FORMAT/GT","FORMAT/AF"],"sampleMode":"long"}"#;
        let expected = execute_vcf_query(SAMPLE, cfg).unwrap();

        for chunk_sz in [1usize, 13, 64, SAMPLE.len()] {
            assert_eq!(
                stream_begin_slice(STREAM_PORT_ORDER, cfg, b"{}", begin_vcf_query_stream),
                STATUS_OK
            );
            let mut got = Vec::new();
            for chunk in SAMPLE.chunks(chunk_sz) {
                assert_eq!(stream_push_slice(b"variants", chunk), STATUS_OK);
                got.extend_from_slice(&output_bytes());
            }
            assert_eq!(stream_end_port_slice(b"variants"), STATUS_OK);
            got.extend_from_slice(&output_bytes());
            assert_eq!(stream_finish_abi(), STATUS_OK);
            got.extend_from_slice(&output_bytes());
            assert_eq!(got, expected, "chunk_sz={chunk_sz}");
        }
    }

    #[test]
    fn maps_config_input_limit_and_port_order_errors() {
        use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT};

        assert_eq!(
            execute_vcf_query(SAMPLE, b"{\"bad\":1}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_vcf_query(b"\x1f\x8b\x08\x00\x00\x00", b"{}")
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
        let mut bad_utf8 =
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t.\tPASS\tN=".to_vec();
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        bad_utf8.push(b'\n');
        assert_eq!(
            execute_vcf_query(&bad_utf8, br#"{"columns":["CHROM","INFO/N"]}"#)
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
        assert_eq!(
            execute_vcf_query(
                SAMPLE,
                br#"{"columns":["INFO/MISSING"],"allowUndeclaredTags":false}"#
            )
            .unwrap_err()
            .status,
            STATUS_INPUT
        );

        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                br#"{"maxRecords":1}"#,
                begin_vcf_query_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"variants", SAMPLE), STATUS_LIMIT);

        assert_eq!(
            stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_vcf_query_stream),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"bogus", b"x"), STATUS_CONFIG);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);
    }
}
