//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.bed-subtract`.
//!
//! All scientific logic lives in `moonwater-bed-subtract` (`#![forbid(unsafe_code)]`,
//! 0 external dependencies), and all linear-memory FFI and envelope decoding live in
//! `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bed_subtract::{
    parse_config, subtract_intervals_bytes, BedSubtractStream, Error, Limits,
};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 2_000_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["b", "a"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_bed_subtract(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut port_a: Option<&[u8]> = None;
    let mut port_b: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "a" => {
                if port_a.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `a`"));
                }
            }
            "b" => {
                if port_b.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `b`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bed-subtract (expected `b` and `a`)"
                )));
            }
        }
    }

    let b_bytes = port_b.ok_or_else(|| {
        AbiError::config("missing required input port `b` for moonwater.bed-subtract")
    })?;
    let a_bytes = port_a.ok_or_else(|| {
        AbiError::config("missing required input port `a` for moonwater.bed-subtract")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    subtract_intervals_bytes(b_bytes, a_bytes, &config, &limits).map_err(map_error)
}

struct BedSubtractSession {
    stream: BedSubtractStream,
}

impl StreamSession for BedSubtractSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "b" => self.stream.push_b(chunk).map_err(map_error),
            "a" => self.stream.push_a(chunk, out).map_err(map_error),
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.bed-subtract"
            ))),
        }
    }

    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "b" => self.stream.end_b().map_err(map_error),
            "a" => self.stream.end_a(out).map_err(map_error),
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.bed-subtract"
            ))),
        }
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        self.stream.finish().map(|_| ()).map_err(map_error)
    }
}

pub fn begin_bed_subtract_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    Ok(Box::new(BedSubtractSession {
        stream: BedSubtractStream::new(config, limits),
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

export_moonwater_abi_v2!(execute_bed_subtract);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bed_subtract_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_push_slice, STATUS_OK,
    };

    #[test]
    fn abi_v2_and_stream_v1_match_byte_for_byte() {
        let a = b"chr1\t10\t50\texon1\t100\t+\nchr1\t60\t80\texon2\t200\t-\n";
        let b = b"chr1\t20\t30\nchr1\t40\t65\n";

        let env = encode_multi_inputs(&[("b", b.as_slice()), ("a", a.as_slice())]).unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();
        let expected = execute_bed_subtract(&decoded, b"{}").unwrap();
        assert_eq!(
            expected,
            b"chr1\t10\t20\texon1\t100\t+\nchr1\t30\t40\texon1\t100\t+\nchr1\t65\t80\texon2\t200\t-\n"
        );

        for chunk_sz in [1usize, 5] {
            let st = stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_bed_subtract_stream);
            assert_eq!(st, STATUS_OK);
            let mut streamed = Vec::new();
            for c in b.chunks(chunk_sz) {
                assert_eq!(stream_push_slice(b"b", c), STATUS_OK);
                streamed.extend_from_slice(&output_bytes());
            }
            assert_eq!(stream_end_port_slice(b"b"), STATUS_OK);
            streamed.extend_from_slice(&output_bytes());
            for c in a.chunks(chunk_sz.min(3)) {
                assert_eq!(stream_push_slice(b"a", c), STATUS_OK);
                streamed.extend_from_slice(&output_bytes());
            }
            assert_eq!(stream_end_port_slice(b"a"), STATUS_OK);
            streamed.extend_from_slice(&output_bytes());
            assert_eq!(stream_finish_abi(), STATUS_OK);
            streamed.extend_from_slice(&output_bytes());
            assert_eq!(streamed, expected, "chunk_sz={chunk_sz}");
        }
    }

    #[test]
    fn maps_config_input_limit_port_order_and_mwi2_errors() {
        use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT};

        assert!(decode_multi_inputs(b"BAD!").is_err());
        assert_eq!(
            execute_bed_subtract(&[("a", b"")], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_subtract(&[("b", b""), ("a", b""), ("bogus", b"")], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_subtract(&[("b", b""), ("a", b"")], b"{\"unknown\":true}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_subtract(&[("b", b"bad_bed\n"), ("a", b"")], b"{}")
                .unwrap_err()
                .status,
            STATUS_INPUT
        );

        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                br#"{"maxRecords":1}"#,
                begin_bed_subtract_stream
            ),
            STATUS_OK
        );
        assert_eq!(
            stream_push_slice(b"b", b"chr1\t0\t10\nchr1\t20\t30\n"),
            STATUS_LIMIT
        );

        assert_eq!(
            stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_bed_subtract_stream),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"bogus", b"x"), STATUS_CONFIG);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);
    }
}
