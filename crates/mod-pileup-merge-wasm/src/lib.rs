//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.mod-pileup-merge`.
//!
//! All scientific logic lives in `moonwater-mod-pileup-merge` (`#![forbid(unsafe_code)]`,
//! 0 external dependencies), and all linear-memory FFI and envelope decoding live in
//! `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_mod_pileup_merge::{
    merge_pileups_bytes, parse_config, Error, Limits, ModPileupMergeStream,
};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: u64 = 2_000_000;
const WASM_MAX_SITES: usize = 1_000_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["left", "right"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_mod_pileup_merge(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut left: Option<&[u8]> = None;
    let mut right: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "left" => {
                if left.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `left`"));
                }
            }
            "right" => {
                if right.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `right`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.mod-pileup-merge (expected `left` and `right`)"
                )));
            }
        }
    }

    let left_bytes = left.ok_or_else(|| {
        AbiError::config("missing required input port `left` for moonwater.mod-pileup-merge")
    })?;
    let right_bytes = right.ok_or_else(|| {
        AbiError::config("missing required input port `right` for moonwater.mod-pileup-merge")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS, WASM_MAX_SITES);
    merge_pileups_bytes(left_bytes, right_bytes, &config, &limits).map_err(map_error)
}

struct ModPileupMergeSession {
    stream: ModPileupMergeStream,
}

impl StreamSession for ModPileupMergeSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "left" => self.stream.push_left(chunk).map_err(map_error),
            "right" => self.stream.push_right(chunk).map_err(map_error),
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.mod-pileup-merge"
            ))),
        }
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "left" => self.stream.end_left().map_err(map_error),
            "right" => self.stream.end_right().map_err(map_error),
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.mod-pileup-merge"
            ))),
        }
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let merged = self.stream.finish().map_err(map_error)?;
        out.extend_from_slice(&merged);
        Ok(())
    }
}

pub fn begin_mod_pileup_merge_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let max_records = meta.effective_max_records();
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        max_records,
        saturate_usize(max_records),
    );
    Ok(Box::new(ModPileupMergeSession {
        stream: ModPileupMergeStream::new(config, limits),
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

export_moonwater_abi_v2!(execute_mod_pileup_merge);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_mod_pileup_merge_stream);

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
        let left = b"chr1\t100\t101\t1.000000\t2\t2\t0\t+\nchr2\t50\t51\t0.500000\t2\t1\t1\t-\n";
        let right = b"chr1\t100\t101\t0.000000\t1\t0\t1\t+\nchr1\t300\t301\t1.000000\t3\t3\t0\t+\n";

        let env =
            encode_multi_inputs(&[("left", left.as_slice()), ("right", right.as_slice())]).unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();
        let expected = execute_mod_pileup_merge(&decoded, b"{}").unwrap();

        for (l_chunk, r_chunk) in [(7usize, 5usize), (1, 1)] {
            let status = stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                b"{}",
                begin_mod_pileup_merge_stream,
            );
            assert_eq!(status, STATUS_OK);
            for chunk in left.chunks(l_chunk) {
                assert_eq!(stream_push_slice(b"left", chunk), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"left"), STATUS_OK);
            for chunk in right.chunks(r_chunk) {
                assert_eq!(stream_push_slice(b"right", chunk), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"right"), STATUS_OK);
            assert_eq!(stream_finish_abi(), STATUS_OK);
            assert_eq!(output_bytes(), expected);
        }
    }

    #[test]
    fn rejects_missing_ports_and_bad_counts() {
        assert_eq!(
            execute_mod_pileup_merge(&[("left", b"".as_slice())], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        let bad = b"chr1\t100\t101\t0.500000\t9\t1\t1\t+\n";
        let err = execute_mod_pileup_merge(
            &[("left", bad.as_slice()), ("right", b"".as_slice())],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "inconsistent_counts");
    }
}
