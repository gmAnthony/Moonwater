//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.bam-mod-pileup`.
//!
//! All BAM decoding, SAMv1 §1.7 `MM`/`ML` parsing, CIGAR projection, and
//! deterministic pileup aggregation live in `moonwater-bam-mod-pileup`
//! (`#![forbid(unsafe_code)]`, optional format adapter recorded in ADR-0012
//! Option 2A / ADR-0004), and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_bam_mod_pileup::{parse_config, pileup, Error, Limits};
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive decompressed BAM byte cap for browser WASM runs (64 MiB).
/// Prevents decompression bombs from exhausting browser linear memory.
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

pub fn execute_bam_mod_pileup(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_DECOMPRESSED_BYTES);
    let result = pileup(input, &config, limits).map_err(map_error)?;
    Ok(result.to_bed_bytes())
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::DecompressedTooLarge { .. }
        | Error::TooManyReferences { .. }
        | Error::RefNameTooLong { .. }
        | Error::Overflow
        | Error::Io(_) => AbiError::limit(err.kind_name(), err.to_string()),
        other => AbiError::input(
            other.kind_name(),
            other.to_string(),
            None,
            other.record_index(),
        ),
    }
}

export_moonwater_abi_v1!(execute_bam_mod_pileup);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_mod_pileup::BGZF_EOF_BLOCK;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT};

    fn minimal_empty_bam() -> Vec<u8> {
        let mut out = vec![
            0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, 0x42, 0x43,
            0x02, 0x00, 0x21, 0x00, 0x73, 0x72, 0xf4, 0x65, 0x64, 0x80, 0x02, 0x00, 0x7c, 0xb1,
            0x74, 0xcc, 0x0c, 0x00, 0x00, 0x00,
        ];
        out.extend_from_slice(&BGZF_EOF_BLOCK);
        out
    }

    #[test]
    fn executes_valid_empty_bam_to_empty_bed() {
        let bam = minimal_empty_bam();
        let out = execute_bam_mod_pileup(&bam, b"{}").expect("valid empty BAM");
        assert!(out.is_empty());
    }

    #[test]
    fn maps_bad_config_plain_sam_and_limits() {
        let bam = minimal_empty_bam();
        assert_eq!(
            execute_bam_mod_pileup(&bam, b"{\"unknown\":true}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_mod_pileup(&bam, b"{\"modCodes\":[]}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_mod_pileup(b"@HD\tVN:1.6\n", b"{}")
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
        assert_eq!(
            map_error(Error::DecompressedTooLarge { limit: 64 }).status,
            STATUS_LIMIT
        );
    }
}
