//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.bed-merge`.
//!
//! All scientific logic lives in `moonwater-bed-merge` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_bed_merge::{merge_intervals, parse_config, Error, Limits};
use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_bed_merge(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    merge_intervals(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::Overflow => AbiError::limit("overflow", err.to_string()),
        Error::BedIo(bed_err) => match bed_err.kind() {
            BedIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", bed_err.to_string())
            }
            BedIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", bed_err.to_string())
            }
            kind => AbiError::input(
                bedio_kind_name(kind),
                bed_err.to_string(),
                bed_err.line(),
                bed_err.record_index(),
            ),
        },
    }
}

fn bedio_kind_name(kind: BedIoErrorKind) -> &'static str {
    match kind {
        BedIoErrorKind::CompressedInput => "compressed_input",
        BedIoErrorKind::TooFewFields { .. } => "too_few_fields",
        BedIoErrorKind::InvalidChrom => "invalid_chrom",
        BedIoErrorKind::InvalidStart => "invalid_start",
        BedIoErrorKind::InvalidEnd => "invalid_end",
        BedIoErrorKind::EmptyOrInvertedInterval { .. } => "empty_or_inverted_interval",
        BedIoErrorKind::LineTooLong { .. } => "line_too_long",
        BedIoErrorKind::TooManyRecords { .. } => "too_many_records",
        BedIoErrorKind::AfterError => "after_error",
        BedIoErrorKind::InvalidWrite => "invalid_write",
        BedIoErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

export_moonwater_abi_v1!(execute_bed_merge);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT};

    #[test]
    fn merges_bed_intervals_to_canonical_bed3() {
        let out = execute_bed_merge(
            b"chr2\t5\t10\nchr1\t20\t30\nchr1\t10\t20\n",
            br#"{"distance":0}"#,
        )
        .unwrap();
        assert_eq!(out, b"chr1\t10\t30\nchr2\t5\t10\n");
    }

    #[test]
    fn rejects_invalid_config_and_inverted_interval() {
        assert_eq!(
            execute_bed_merge(b"chr1\t0\t10\n", br#"{"distance":-1}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_merge(b"chr1\t20\t10\n", br#"{"distance":0}"#)
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
    }
}
