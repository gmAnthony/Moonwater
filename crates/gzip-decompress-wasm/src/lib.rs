//! WebAssembly `moonwater-abi-v1` and `moonwater-stream-v1` entry points for
//! `moonwater.gzip-decompress`.
//!
//! All decompression logic lives in `moonwater-gzip-decompress`
//! (`#![forbid(unsafe_code)]`, optional adapter dependency recorded in ADR-0004),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_gzip_decompress::{decompress_to_vec, parse_config, Error, Limits, PushDecompressor};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive decompressed output cap for whole-buffer browser WASM runs (10 MiB).
/// Prevents decompression bombs from exhausting browser linear memory.
const WASM_MAX_OUTPUT_BYTES: usize = 10 * 1024 * 1024;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["compressed"];

pub fn execute_gzip_decompress(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_OUTPUT_BYTES);
    let (out, _report) = decompress_to_vec(input, &config, &limits).map_err(map_error)?;
    Ok(out)
}

struct GzipDecompressStreamSession {
    stream: Option<PushDecompressor>,
}

impl StreamSession for GzipDecompressStreamSession {
    fn push(&mut self, _port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("streaming port `compressed` already ended"))?;
        stream.push_into(chunk, out).map_err(map_error)
    }

    fn end_port(&mut self, _port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming port `compressed` already ended"))?;
        let (remaining, _report) = stream.finish().map_err(map_error)?;
        out.extend_from_slice(&remaining);
        Ok(())
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        Ok(())
    }
}

pub fn begin_gzip_decompress_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let _config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let max_decompressed = meta.effective_max_decompressed_bytes();
    Ok(Box::new(GzipDecompressStreamSession {
        stream: Some(PushDecompressor::new(max_decompressed)),
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::EmptyInput => AbiError::input("empty_input", err.to_string(), None, None),
        Error::InvalidGzip(_) => AbiError::input("invalid_gzip", err.to_string(), None, None),
        Error::OutputTooLarge { .. } => AbiError::limit("output_too_large", err.to_string()),
        Error::Io(_) => AbiError::limit("io_error", err.to_string()),
    }
}

export_moonwater_abi_v1!(execute_gzip_decompress);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_gzip_decompress_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT,
        STATUS_OK,
    };

    const EMPTY_GZ: &[u8] = &[
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x03, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    const SAMPLE_FA_GZ: &[u8] = include_bytes!("../../gzip-decompress/fixtures/sample.fa.gz");
    const BGZF_MULTI_GZ: &[u8] = include_bytes!("../../gzip-decompress/fixtures/bgzf-multi.bed.gz");
    const INVALID_PLAIN: &[u8] = include_bytes!("../../gzip-decompress/fixtures/invalid-plain.txt");
    const INVALID_TRUNCATED: &[u8] =
        include_bytes!("../../gzip-decompress/fixtures/invalid-truncated.gz");
    const INVALID_CORRUPT_CRC: &[u8] =
        include_bytes!("../../gzip-decompress/fixtures/invalid-corrupt-crc.gz");
    const INVALID_TRAILING_GARBAGE: &[u8] =
        include_bytes!("../../gzip-decompress/fixtures/invalid-trailing-garbage.gz");

    fn run_stream(
        input: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<(Vec<u8>, usize), (u32, String)> {
        let st = stream_begin_slice(
            STREAM_PORT_ORDER,
            config,
            meta,
            begin_gzip_decompress_stream,
        );
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        let mut emitted_during_push = 0usize;
        for chunk in input.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"compressed", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            let chunk_out = output_bytes();
            emitted_during_push += chunk_out.len();
            out.extend_from_slice(&chunk_out);
        }
        let st = stream_end_port_slice(b"compressed");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        out.extend_from_slice(&output_bytes());
        let st = stream_finish_abi();
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        out.extend_from_slice(&output_bytes());
        Ok((out, emitted_during_push))
    }

    #[test]
    fn executes_valid_gzip_to_exact_bytes() {
        let out = execute_gzip_decompress(EMPTY_GZ, b"{}").expect("valid gzip");
        assert!(out.is_empty());
    }

    #[test]
    fn maps_bad_config_to_config_status() {
        let err = execute_gzip_decompress(EMPTY_GZ, b"{\"unknown\":true}").unwrap_err();
        assert_eq!(err.status, STATUS_CONFIG);
    }

    #[test]
    fn maps_plain_text_and_empty_input_to_input_status() {
        let err_empty = execute_gzip_decompress(b"", b"{}").unwrap_err();
        assert_eq!(err_empty.status, STATUS_INPUT);
        let err_plain = execute_gzip_decompress(b">c1\nACGT\n", b"{}").unwrap_err();
        assert_eq!(err_plain.status, STATUS_INPUT);
    }

    #[test]
    fn maps_output_limit_to_limit_status() {
        let err = map_error(Error::OutputTooLarge { limit: 16 });
        assert_eq!(err.status, STATUS_LIMIT);
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["compressed"]"#);
    }

    #[test]
    fn stream_incremental_output_and_chunk_parity_for_gzip_and_bgzf() {
        for fixture in [EMPTY_GZ, SAMPLE_FA_GZ, BGZF_MULTI_GZ] {
            let single = execute_gzip_decompress(fixture, b"{}").unwrap();
            let (out_1, push_1) = run_stream(fixture, b"{}", b"{}", 1).unwrap();
            let (out_13, push_13) = run_stream(fixture, b"{}", b"{}", 13).unwrap();
            let (out_64k, push_64k) = run_stream(fixture, b"{}", b"{}", 65536).unwrap();
            assert_eq!(out_1, single);
            assert_eq!(out_13, single);
            assert_eq!(out_64k, single);
            if !single.is_empty() {
                assert!(
                    push_1 > 0,
                    "gzip-decompress must emit incrementally during push (1B)"
                );
                assert!(
                    push_13 > 0,
                    "gzip-decompress must emit incrementally during push (13B)"
                );
                assert!(
                    push_64k > 0,
                    "gzip-decompress must emit incrementally during push (64KiB)"
                );
            }
        }
    }

    #[test]
    fn stream_error_and_limit_parity() {
        let mut trailing_one_byte = SAMPLE_FA_GZ.to_vec();
        trailing_one_byte.push(0x00);
        let mut trailing_0x1f = SAMPLE_FA_GZ.to_vec();
        trailing_0x1f.push(0x1f);
        let mut trailing_magic_only = SAMPLE_FA_GZ.to_vec();
        trailing_magic_only.extend_from_slice(&[0x1f, 0x8b]);

        for (name, bytes, expected_kind) in [
            ("empty", &b""[..], "empty_input"),
            ("single_byte", &[0x1fu8][..], "invalid_gzip"),
            ("plain_text", INVALID_PLAIN, "invalid_gzip"),
            ("truncated", INVALID_TRUNCATED, "invalid_gzip"),
            ("corrupt_crc", INVALID_CORRUPT_CRC, "invalid_gzip"),
            ("trailing_garbage", INVALID_TRAILING_GARBAGE, "invalid_gzip"),
            ("trailing_one_byte", &trailing_one_byte[..], "invalid_gzip"),
            ("trailing_0x1f", &trailing_0x1f[..], "invalid_gzip"),
            (
                "trailing_magic_only",
                &trailing_magic_only[..],
                "invalid_gzip",
            ),
        ] {
            let single_err = execute_gzip_decompress(bytes, b"{}").unwrap_err();
            assert_eq!(single_err.status, STATUS_INPUT, "{name} single status");
            assert_eq!(single_err.kind, expected_kind, "{name} single kind");
            for chunk_size in [1, 13, 65536] {
                let (st, body) = run_stream(bytes, b"{}", b"{}", chunk_size)
                    .expect_err(&format!("{name} (chunk={chunk_size}) must fail"));
                assert_eq!(
                    st, STATUS_INPUT,
                    "{name} stream status (chunk={chunk_size})"
                );
                assert!(
                    body.contains(&format!(r#""kind":"{expected_kind}""#)),
                    "{name} stream body (chunk={chunk_size}): {body}"
                );
            }
        }

        // Exact maxDecompressedBytes succeeds; exact - 1 fails with STATUS_LIMIT (4).
        let expected_len = execute_gzip_decompress(SAMPLE_FA_GZ, b"{}").unwrap().len();
        let exact_meta = format!("{{\"maxDecompressedBytes\":{expected_len}}}");
        assert_eq!(
            run_stream(SAMPLE_FA_GZ, b"{}", exact_meta.as_bytes(), 13)
                .unwrap()
                .0
                .len(),
            expected_len
        );
        let over_meta = format!("{{\"maxDecompressedBytes\":{}}}", expected_len - 1);
        let (st, body) = run_stream(SAMPLE_FA_GZ, b"{}", over_meta.as_bytes(), 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"output_too_large""#));
    }
}
