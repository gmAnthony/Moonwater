//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.bed-sample`.
//!
//! All scientific logic lives in `moonwater-bed-sample` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_bed_sample::{parse_config, sample_intervals, Error, Limits};
use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_bed_sample(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    sample_intervals(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InsufficientRecords { .. } => {
            AbiError::input("insufficient_records", err.to_string(), None, None)
        }
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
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

export_moonwater_abi_v1!(execute_bed_sample);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT};

    #[test]
    fn samples_bed5_deterministically_through_abi_v1() {
        let input = b"\
# comment
chr1\t100\t200\tGAIN\tP001
chr1\t300\t450\tNEUTRAL\tP002
chr2\t50\t125\tLOSS\tP003
chr2\t500\t600\tNEUTRAL\tP004
";
        let cfg = br#"{"order":"input","sampleSize":2,"seed":42,"whenFewer":"keep_all"}"#;
        let out_a = execute_bed_sample(input, cfg).unwrap();
        let out_b = execute_bed_sample(input, cfg).unwrap();
        assert_eq!(out_a, out_b);
        assert_eq!(out_a.iter().filter(|&&b| b == b'\n').count(), 2);
    }

    #[test]
    fn rejects_invalid_config_insufficient_records_and_malformed_bed() {
        assert_eq!(
            execute_bed_sample(b"chr1\t0\t10\n", b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_sample(b"chr1\t0\t10\n", br#"{"sampleSize":-1,"seed":1}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        let ins = execute_bed_sample(
            b"chr1\t0\t10\n",
            br#"{"sampleSize":3,"seed":42,"whenFewer":"reject"}"#,
        )
        .unwrap_err();
        assert_eq!(ins.status, STATUS_INPUT);
        assert_eq!(ins.kind, "insufficient_records");

        let bad =
            execute_bed_sample(b"chr1\t20\t10\n", br#"{"sampleSize":0,"seed":42}"#).unwrap_err();
        assert_eq!(bad.status, STATUS_INPUT);
        assert_eq!(bad.kind, "empty_or_inverted_interval");
    }
}
