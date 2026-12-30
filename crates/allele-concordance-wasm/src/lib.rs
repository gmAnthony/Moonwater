//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.allele-concordance`.
//!
//! All scientific logic lives in `moonwater-allele-concordance` (`#![forbid(unsafe_code)]`,
//! 0 external dependencies), and all linear-memory FFI and envelope decoding live in
//! `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_allele_concordance::{
    compare_allele_counts_bytes, parse_config, AlleleConcordanceStream, Error, Limits,
};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const WASM_MAX_SITES: usize = 500_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["sampleA", "sampleB"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_allele_concordance(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut sample_a: Option<&[u8]> = None;
    let mut sample_b: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "sampleA" => {
                if sample_a.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `sampleA`"));
                }
            }
            "sampleB" => {
                if sample_b.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `sampleB`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.allele-concordance (expected `sampleA` and `sampleB`)"
                )));
            }
        }
    }

    let a_bytes = sample_a.ok_or_else(|| {
        AbiError::config("missing required input port `sampleA` for moonwater.allele-concordance")
    })?;
    let b_bytes = sample_b.ok_or_else(|| {
        AbiError::config("missing required input port `sampleB` for moonwater.allele-concordance")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_INPUT_BYTES, WASM_MAX_SITES);
    let summary =
        compare_allele_counts_bytes(a_bytes, b_bytes, &config, &limits).map_err(map_error)?;
    Ok(summary.to_canonical_json().into_bytes())
}

struct AlleleConcordanceSession {
    stream: AlleleConcordanceStream,
}

impl StreamSession for AlleleConcordanceSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "sampleA" => self.stream.push_sample_a(chunk).map_err(map_error),
            "sampleB" => self.stream.push_sample_b(chunk).map_err(map_error),
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.allele-concordance"
            ))),
        }
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "sampleA" => self.stream.end_sample_a().map_err(map_error),
            "sampleB" => self.stream.end_sample_b().map_err(map_error),
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.allele-concordance"
            ))),
        }
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let summary = self.stream.finish().map_err(map_error)?;
        out.extend_from_slice(summary.to_canonical_json().as_bytes());
        Ok(())
    }
}

pub fn begin_allele_concordance_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_INPUT_BYTES,
        saturate_usize(meta.effective_max_records()).min(WASM_MAX_SITES),
    );
    let stream = AlleleConcordanceStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(AlleleConcordanceSession { stream }))
}

fn map_error(err: Error) -> AbiError {
    if err.is_config() {
        AbiError::config(err.to_string())
    } else if err.is_limit() {
        AbiError::limit(err.kind_name(), err.to_string())
    } else {
        AbiError::input(err.kind_name(), err.to_string(), None, None)
    }
}

export_moonwater_abi_v2!(execute_allele_concordance);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_allele_concordance_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT,
        STATUS_OK,
    };

    #[test]
    fn abi_v2_and_stream_v1_match_byte_for_byte() {
        let a = br#"{"sites":[{"chrom":"chr1","pos":100,"ref":"A","alt":"G","depth":100,"refCount":100,"altCount":0},{"chrom":"chr1","pos":200,"ref":"C","alt":"T","depth":100,"refCount":50,"altCount":50}]}"#;
        let b = br#"{"sites":[{"chrom":"chr1","pos":100,"ref":"A","alt":"G","depth":100,"refCount":99,"altCount":1},{"chrom":"chr1","pos":200,"ref":"C","alt":"T","depth":100,"refCount":0,"altCount":100}]}"#;
        let cfg = br#"{"minInformativeSites":2}"#;

        let env =
            encode_multi_inputs(&[("sampleA", a.as_slice()), ("sampleB", b.as_slice())]).unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();
        let expected = execute_allele_concordance(&decoded, cfg).unwrap();

        for (a_chunk, b_chunk) in [(17usize, 19usize), (1, 1)] {
            let status = stream_begin_slice(
                STREAM_PORT_ORDER,
                cfg,
                b"{}",
                begin_allele_concordance_stream,
            );
            assert_eq!(status, STATUS_OK);
            for chunk in a.chunks(a_chunk) {
                assert_eq!(stream_push_slice(b"sampleA", chunk), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"sampleA"), STATUS_OK);
            for chunk in b.chunks(b_chunk) {
                assert_eq!(stream_push_slice(b"sampleB", chunk), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"sampleB"), STATUS_OK);
            assert_eq!(stream_finish_abi(), STATUS_OK);
            assert_eq!(output_bytes(), expected);
        }
        assert!(std::str::from_utf8(&expected)
            .unwrap()
            .contains(r#""verdict":"matched""#));
    }

    #[test]
    fn rejects_missing_ports_and_malformed_json() {
        assert_eq!(
            execute_allele_concordance(&[("sampleA", b"{}".as_slice())], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        let err = execute_allele_concordance(
            &[
                ("sampleA", b"{not json".as_slice()),
                ("sampleB", b"{}".as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "invalid_json");
    }
}
