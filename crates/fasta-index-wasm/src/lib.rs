//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry points for
//! `moonwater.fasta-index`.
//!
//! All FASTA scanning and `.fai` serialization live in `moonwater-fasta-index`
//! (`#![forbid(unsafe_code)]`, zero dependencies), and all linear-memory FFI
//! lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_fasta_index::{index_fasta_bytes, parse_config, Error, FastaIndexStream, Limits};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_RECORDS: usize = 2_000_000;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.fasta-index`.
pub const STREAM_PORT_ORDER: &[&str] = &["fasta"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_fasta_index(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    index_fasta_bytes(input, &config, &limits).map_err(map_error)
}

struct FastaIndexSession {
    stream: Option<FastaIndexStream>,
    ended: bool,
}

impl StreamSession for FastaIndexSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "fasta" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.fasta-index"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `fasta` has already reached EOF"))?;
        stream.push(chunk, out).map_err(map_error)
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "fasta" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.fasta-index"
            )));
        }
        if self.ended {
            return Err(AbiError::config("port `fasta` has already reached EOF"));
        }
        self.ended = true;
        Ok(())
    }

    fn finish(mut self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `fasta` has not ended",
            ));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming session already finished"))?;
        stream.finish(out).map(|_| ()).map_err(map_error)
    }
}

pub fn begin_fasta_index_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    Ok(Box::new(FastaIndexSession {
        stream: Some(FastaIndexStream::new(config, limits)),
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

export_moonwater_abi_v1!(execute_fasta_index);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_fasta_index_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_OK,
    };

    #[test]
    fn abi_v1_and_stream_v1_match_byte_for_byte() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["fasta"]"#);

        let fasta = b">chr1 desc here\nACGTAC\nGTAC\n>chr2\nTTTT\n";
        let expected = execute_fasta_index(fasta, b"{}").unwrap();
        assert_eq!(expected, b"chr1\t10\t16\t6\t7\nchr2\t4\t34\t4\t5\n");

        for chunk_sz in [1usize, 3] {
            let st = stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_fasta_index_stream);
            assert_eq!(st, STATUS_OK);
            let mut streamed = Vec::new();
            for c in fasta.chunks(chunk_sz) {
                assert_eq!(stream_push_slice(b"fasta", c), STATUS_OK);
                streamed.extend_from_slice(&output_bytes());
            }
            assert_eq!(stream_end_port_slice(b"fasta"), STATUS_OK);
            streamed.extend_from_slice(&output_bytes());
            assert_eq!(stream_finish_abi(), STATUS_OK);
            streamed.extend_from_slice(&output_bytes());
            assert_eq!(streamed, expected, "chunk_sz={chunk_sz}");
        }
    }

    #[test]
    fn maps_config_input_sticky_after_error_limit_and_port_errors() {
        use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT};

        assert_eq!(
            execute_fasta_index(b">c\nACGT\n", b"{\"bad\":1}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_fasta_index(b"\x1f\x8b\x08\x00\x00\x00", b"{}")
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
        let bad_byte_err = execute_fasta_index(b">chr1\nAC GT\n", b"{}").unwrap_err();
        assert_eq!(bad_byte_err.status, STATUS_INPUT);
        assert!(bad_byte_err.kind.contains("invalid_sequence_byte"));

        // After an error, wasm-abi drops the session (STATUS_CONFIG on reuse),
        // while FastaIndexStream itself stays sticky with `after_error`.
        assert_eq!(
            stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_fasta_index_stream),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"fasta", b">chr1\nAC GT\n"), STATUS_INPUT);
        assert_eq!(stream_push_slice(b"fasta", b"ACGT\n"), STATUS_CONFIG);
        let mut core_stream = FastaIndexStream::new(Default::default(), Limits::default());
        let mut core_out = Vec::new();
        assert_eq!(
            core_stream
                .push(b">chr1\nAC GT\n", &mut core_out)
                .unwrap_err()
                .kind_name(),
            "invalid_sequence_byte"
        );
        assert_eq!(
            core_stream
                .push(b"ACGT\n", &mut core_out)
                .unwrap_err()
                .kind_name(),
            "after_error"
        );

        // Tight maxLineBytes -> STATUS_LIMIT.
        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                br#"{"maxLineBytes":4}"#,
                begin_fasta_index_stream
            ),
            STATUS_OK
        );
        assert_eq!(
            stream_push_slice(b"fasta", b">chr1\nACGTAC\n"),
            STATUS_LIMIT
        );

        // Unknown port / premature finish -> STATUS_CONFIG.
        assert_eq!(
            stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_fasta_index_stream),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"bogus", b"x"), STATUS_CONFIG);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);
    }
}
