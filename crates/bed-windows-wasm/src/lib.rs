//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.bed-windows`.
//!
//! All scientific logic lives in `moonwater-bed-windows` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_bed_windows::{generate_windows, parse_config, Error, Limits};
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;
const WASM_MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
const WASM_MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

pub fn execute_bed_windows(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORDS,
        WASM_MAX_INPUT_BYTES,
        WASM_MAX_OUTPUT_BYTES,
    );
    let mut output = Vec::new();
    generate_windows(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    if err.is_config() {
        AbiError::config(err.to_string())
    } else if err.is_limit() {
        AbiError::limit(err.kind_name(), err.to_string())
    } else {
        AbiError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        )
    }
}

export_moonwater_abi_v1!(execute_bed_windows);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT};

    #[test]
    fn generates_tiling_sliding_and_named_windows_through_abi_v1() {
        let genome = b"# synthetic\nchr1\t100\nchr2\t75\t101\t60\t61\nchr3\t30\n";

        let tiling = execute_bed_windows(
            genome,
            br#"{"emitName":false,"minWindowSize":1,"stepSize":50,"windowSize":50}"#,
        )
        .unwrap();
        assert_eq!(
            tiling,
            b"chr1\t0\t50\nchr1\t50\t100\nchr2\t0\t50\nchr2\t50\t75\nchr3\t0\t30\n"
        );

        let sliding = execute_bed_windows(
            genome,
            br#"{"emitName":false,"minWindowSize":1,"stepSize":25,"windowSize":50}"#,
        )
        .unwrap();
        assert_eq!(
            sliding,
            b"chr1\t0\t50\nchr1\t25\t75\nchr1\t50\t100\nchr2\t0\t50\nchr2\t25\t75\nchr3\t0\t30\n"
        );

        let named = execute_bed_windows(
            genome,
            br#"{"emitName":true,"minWindowSize":40,"stepSize":50,"windowSize":50}"#,
        )
        .unwrap();
        assert_eq!(
            named,
            b"chr1\t0\t50\tchr1_1\nchr1\t50\t100\tchr1_2\nchr2\t0\t50\tchr2_1\n"
        );
    }

    #[test]
    fn rejects_invalid_config_malformed_genome_and_oversized_output() {
        assert_eq!(
            execute_bed_windows(b"chr1\t100\n", b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_windows(b"chr1\t100\n", br#"{"windowSize":50,"minWindowSize":60}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );

        let empty = execute_bed_windows(b"# empty\n", br#"{"windowSize":50}"#).unwrap_err();
        assert_eq!(empty.status, STATUS_INPUT);
        assert_eq!(empty.kind, "empty_genome");

        let zero = execute_bed_windows(b"chr1\t0\n", br#"{"windowSize":50}"#).unwrap_err();
        assert_eq!(zero.status, STATUS_INPUT);
        assert_eq!(zero.kind, "invalid_chrom_size");

        let huge =
            execute_bed_windows(b"chr1\t1000000000000\n", br#"{"windowSize":1}"#).unwrap_err();
        assert_eq!(huge.status, STATUS_LIMIT);
        assert_eq!(huge.kind, "output_too_large");
    }
}
