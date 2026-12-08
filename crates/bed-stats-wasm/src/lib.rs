//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.bed-stats`.
//!
//! All scientific logic lives in `moonwater-bed-stats` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_bed_stats::{compute_bed_stats, parse_config, Error, Limits};
use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_bed_stats(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let stats = compute_bed_stats(input, &config, &limits).map_err(map_error)?;
    Ok(stats.to_canonical_json())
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

export_moonwater_abi_v1!(execute_bed_stats);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT};

    #[test]
    fn summarizes_bed_intervals_to_canonical_json() {
        let out = execute_bed_stats(b"chr1\t10\t20\nchr1\t15\t25\n", b"{}").unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"chromCount":1,"chromosomes":[{"chrom":"chr1","intervalCount":2,"mergedBases":15,"mergedIntervalCount":1,"totalBases":20}],"intervalCount":2,"maxLength":10,"medianLength":10,"mergedBases":15,"mergedIntervalCount":1,"minLength":10,"totalBases":20}"#
        );
    }

    #[test]
    fn rejects_invalid_config_and_empty_interval() {
        assert_eq!(
            execute_bed_stats(b"chr1\t0\t10\n", br#"{"distance":0}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_stats(b"chr1\t10\t10\n", b"{}")
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
    }
}
