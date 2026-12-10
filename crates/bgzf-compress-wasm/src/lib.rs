//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.bgzf-compress`.
//!
//! All compression logic lives in `moonwater-bgzf-compress`
//! (`#![forbid(unsafe_code)]`, optional adapter dependency recorded in ADR-0012 Option 1A
//! reusing ADR-0004 `flate2`), and all linear-memory FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bgzf_compress::{compress_to_vec, parse_config, Error};
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

pub fn execute_bgzf_compress(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let (out, _stats) = compress_to_vec(input, &config).map_err(map_error)?;
    Ok(out)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::Io(_) => AbiError::limit("io_error", err.to_string()),
    }
}

export_moonwater_abi_v1!(execute_bgzf_compress);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bgzf_compress::{BGZF_EOF_BLOCK, EMPTY_GZIP_MEMBER};
    use moonwater_wasm_abi::STATUS_CONFIG;

    #[test]
    fn executes_empty_input_to_canonical_bgzf_and_gzip() {
        let bgzf = execute_bgzf_compress(b"", b"{}").expect("valid empty bgzf");
        assert_eq!(bgzf, BGZF_EOF_BLOCK);

        let gzip = execute_bgzf_compress(b"", br#"{"format":"gzip","compressionLevel":6}"#)
            .expect("valid empty gzip");
        assert_eq!(gzip, EMPTY_GZIP_MEMBER);
    }

    #[test]
    fn executes_non_empty_payload_deterministically() {
        let a = execute_bgzf_compress(
            b">c1\nACGTACGT\n",
            br#"{"format":"bgzf","compressionLevel":6}"#,
        )
        .expect("valid bgzf");
        let b = execute_bgzf_compress(b">c1\nACGTACGT\n", b"{}").expect("default bgzf");
        assert_eq!(a, b);
        assert!(a.ends_with(&BGZF_EOF_BLOCK));
    }

    #[test]
    fn maps_bad_config_to_config_status() {
        for bad in [
            &b"{\"unknown\":true}"[..],
            &b"{\"format\":\"zstd\"}"[..],
            &b"{\"compressionLevel\":10}"[..],
            &b"{\"compressionLevel\":-1}"[..],
        ] {
            let err = execute_bgzf_compress(b"ACGT", bad).unwrap_err();
            assert_eq!(err.status, STATUS_CONFIG);
        }
    }
}
