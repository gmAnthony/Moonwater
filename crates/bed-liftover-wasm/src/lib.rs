//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.bed-liftover`.
//!
//! All scientific logic lives in `moonwater-bed-liftover` (`#![forbid(unsafe_code)]`,
//! 0 external dependencies), and all linear-memory FFI and envelope decoding live in
//! `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bed_liftover::{
    liftover_intervals_bytes, parse_config, BedLiftoverStream, Error, Limits,
};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 2_000_000;
const WASM_MAX_CHAINS: usize = 500_000;
const WASM_MAX_CHAIN_BLOCKS: usize = 5_000_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["chains", "intervals"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_bed_liftover(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut chains: Option<&[u8]> = None;
    let mut intervals: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "chains" => {
                if chains.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `chains`"));
                }
            }
            "intervals" => {
                if intervals.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `intervals`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bed-liftover (expected `chains` and `intervals`)"
                )));
            }
        }
    }

    let chains_bytes = chains.ok_or_else(|| {
        AbiError::config("missing required input port `chains` for moonwater.bed-liftover")
    })?;
    let intervals_bytes = intervals.ok_or_else(|| {
        AbiError::config("missing required input port `intervals` for moonwater.bed-liftover")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORDS,
        WASM_MAX_CHAINS,
        WASM_MAX_CHAIN_BLOCKS,
    );
    liftover_intervals_bytes(chains_bytes, intervals_bytes, &config, &limits).map_err(map_error)
}

struct BedLiftoverSession {
    stream: BedLiftoverStream,
}

impl StreamSession for BedLiftoverSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "chains" => self.stream.push_chains(chunk).map_err(map_error),
            "intervals" => self.stream.push_intervals(chunk, out).map_err(map_error),
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.bed-liftover"
            ))),
        }
    }

    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "chains" => self.stream.end_chains().map_err(map_error),
            "intervals" => self.stream.end_intervals(out).map_err(map_error),
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.bed-liftover"
            ))),
        }
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        self.stream.finish(out).map_err(map_error)
    }
}

pub fn begin_bed_liftover_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
        WASM_MAX_CHAINS,
        WASM_MAX_CHAIN_BLOCKS,
    );
    Ok(Box::new(BedLiftoverSession {
        stream: BedLiftoverStream::new(config, limits),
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

export_moonwater_abi_v2!(execute_bed_liftover);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bed_liftover_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_push_slice, STATUS_OK,
    };

    #[test]
    fn abi_v2_and_stream_v1_match_byte_for_byte() {
        let chains = b"\
chain 50000 chr1 1000 + 100 350 chr1 2000 + 1100 1360 1
100 10 20
140

chain 30000 chr2 1000 + 200 400 chr2 1000 - 100 300 2
200
";
        let intervals = b"chr1\t110\t160\texon1\t100\t+\nchr2\t210\t260\tinv_exon\t200\t+\n";

        let env = encode_multi_inputs(&[
            ("chains", chains.as_slice()),
            ("intervals", intervals.as_slice()),
        ])
        .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();
        let expected = execute_bed_liftover(&decoded, b"{}").unwrap();

        for chunk_sz in [1usize, 7] {
            let status =
                stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_bed_liftover_stream);
            assert_eq!(status, STATUS_OK);
            let mut streamed = Vec::new();
            for chunk in chains.chunks(chunk_sz) {
                assert_eq!(stream_push_slice(b"chains", chunk), STATUS_OK);
                streamed.extend_from_slice(&output_bytes());
            }
            assert_eq!(stream_end_port_slice(b"chains"), STATUS_OK);
            streamed.extend_from_slice(&output_bytes());
            for chunk in intervals.chunks(chunk_sz.min(5)) {
                assert_eq!(stream_push_slice(b"intervals", chunk), STATUS_OK);
                streamed.extend_from_slice(&output_bytes());
            }
            assert_eq!(stream_end_port_slice(b"intervals"), STATUS_OK);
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
            execute_bed_liftover(&[("chains", b"")], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_liftover(
                &[("chains", b""), ("intervals", b""), ("extra", b"")],
                b"{}"
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_liftover(&[("chains", b""), ("intervals", b"")], b"{\"bad\":1}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_liftover(&[("chains", b"not a chain\n"), ("intervals", b"")], b"{}")
                .unwrap_err()
                .status,
            STATUS_INPUT
        );

        let chains = b"chain 500 chr1 1000 + 0 100 chr1 1000 + 0 100 1\n100\n";
        let intervals = b"chr1\t0\t10\nchr1\t20\t30\n";
        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                br#"{"maxRecords":1}"#,
                begin_bed_liftover_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"chains", chains), STATUS_OK);
        assert_eq!(stream_end_port_slice(b"chains"), STATUS_OK);
        assert_eq!(stream_push_slice(b"intervals", intervals), STATUS_LIMIT);

        assert_eq!(
            stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_bed_liftover_stream),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"bogus", b"x"), STATUS_CONFIG);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);
    }
}
