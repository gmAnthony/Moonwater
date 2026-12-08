//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.seq-detect`.
//!
//! All scientific logic lives in `moonwater-seq-detect` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_detect::{detect_format, parse_config, Error, Limits};
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive limit on leading empty lines for browser WASM runs (never alters valid results).
const WASM_MAX_LEADING_EMPTY_LINES: u64 = 100_000;

pub fn execute_seq_detect(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LEADING_EMPTY_LINES);
    let detection = detect_format(input, &config, &limits).map_err(map_error)?;
    Ok(detection.to_canonical_json())
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::TooManyLeadingEmptyLines { .. } => {
            AbiError::limit("too_many_leading_empty_lines", err.to_string())
        }
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
    }
}

export_moonwater_abi_v1!(execute_seq_detect);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::STATUS_CONFIG;

    #[test]
    fn detects_fasta_and_gzip() {
        let out_fa = execute_seq_detect(b">c1\nACGT\n", b"{}").unwrap();
        assert_eq!(
            std::str::from_utf8(&out_fa).unwrap(),
            r#"{"bytesInspected":1,"compression":null,"format":"fasta","leadingEmptyLines":0}"#
        );

        let out_gz = execute_seq_detect(b"\x1f\x8b\x08\x00", b"{}").unwrap();
        assert_eq!(
            std::str::from_utf8(&out_gz).unwrap(),
            r#"{"bytesInspected":2,"compression":"gzip","format":"compressed","leadingEmptyLines":0}"#
        );
    }

    #[test]
    fn rejects_non_empty_config() {
        let err = execute_seq_detect(b">c1\nA\n", br#"{"format":"fasta"}"#).unwrap_err();
        assert_eq!(err.status, STATUS_CONFIG);
    }
}
