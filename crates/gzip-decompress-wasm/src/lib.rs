//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.gzip-decompress`.
//!
//! All decompression logic lives in `moonwater-gzip-decompress`
//! (`#![forbid(unsafe_code)]`, optional adapter dependency recorded in ADR-0004),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_gzip_decompress::{decompress_to_vec, parse_config, Error, Limits};
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive decompressed output cap for browser WASM runs (10 MiB).
/// Prevents decompression bombs from exhausting browser linear memory.
const WASM_MAX_OUTPUT_BYTES: usize = 10 * 1024 * 1024;

pub fn execute_gzip_decompress(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_OUTPUT_BYTES);
    let (out, _report) = decompress_to_vec(input, &config, &limits).map_err(map_error)?;
    Ok(out)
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

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT};

    const EMPTY_GZ: &[u8] = &[
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x03, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00,
    ];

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
}
