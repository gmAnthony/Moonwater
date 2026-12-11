//! WebAssembly `moonwater-abi-v2` entry point for `moonwater.bed-map`.
//!
//! All scientific logic lives in `moonwater-bed-map` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

use moonwater_bed_map::{map_intervals, parse_config, Error, Limits};
use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v2, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_bed_map(inputs: &[(&str, &[u8])], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let mut targets: Option<&[u8]> = None;
    let mut values: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "targets" => {
                if targets.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `targets`"));
                }
            }
            "values" => {
                if values.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `values`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bed-map (expected `targets` and `values`)"
                )));
            }
        }
    }

    let targets_bytes = targets.ok_or_else(|| {
        AbiError::config("missing required input port `targets` for moonwater.bed-map")
    })?;
    let values_bytes = values.ok_or_else(|| {
        AbiError::config("missing required input port `values` for moonwater.bed-map")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    map_intervals(targets_bytes, values_bytes, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidValueColumn { line, record, .. } => AbiError::input(
            "invalid_value_column",
            err.to_string(),
            Some(line),
            Some(record),
        ),
        Error::InvalidNumericValue { line, record, .. } => AbiError::input(
            "invalid_numeric_value",
            err.to_string(),
            Some(line),
            Some(record),
        ),
        Error::ChromNamingMismatch { .. } => {
            AbiError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        Error::Overflow => AbiError::limit("overflow", err.to_string()),
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
        Error::BedIo { port, source } => match source.kind() {
            BedIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", format!("port `{port}`: {source}"))
            }
            BedIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", format!("port `{port}`: {source}"))
            }
            kind => AbiError::input(
                bedio_kind_name(kind),
                format!("port `{port}`: {source}"),
                source.line(),
                source.record_index(),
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

export_moonwater_abi_v2!(execute_bed_map);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, STATUS_CONFIG, STATUS_INPUT,
    };

    #[test]
    fn executes_mean_and_threshold_call_through_abi_v2() {
        let targets = b"chr1\t10\t30\tp1\nchr1\t50\t70\tp2\n";
        let values = b"chr1\t12\t13\t0.25\nchr1\t20\t21\t0.75\n";

        let env = encode_multi_inputs(&[
            ("values", values.as_slice()),
            ("targets", targets.as_slice()),
        ])
        .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out_mean = execute_bed_map(&decoded, b"{}").unwrap();
        assert_eq!(
            out_mean,
            b"chr1\t10\t30\tp1\t0.500000\nchr1\t50\t70\tp2\t.\n"
        );

        let out_thresh = execute_bed_map(
            &decoded,
            br#"{"operation":"threshold_call","callThreshold":"0.5","dropEmpty":true}"#,
        )
        .unwrap();
        assert_eq!(out_thresh, b"chr1\t10\t30\tp1\t1\n");
    }

    #[test]
    fn rejects_invalid_numeric_chrom_mismatch_missing_ports_and_bad_config() {
        assert_eq!(
            execute_bed_map(&[("targets", b"chr1\t0\t10\n")], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_map(
                &[
                    ("targets", b"chr1\t0\t10\n"),
                    ("values", b"chr1\t0\t10\t1\n")
                ],
                br#"{"valueColumn":3}"#,
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );

        let num_err = execute_bed_map(
            &[
                ("targets", b"chr1\t0\t10\n".as_slice()),
                ("values", b"chr1\t0\t10\tbad\n".as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(num_err.status, STATUS_INPUT);
        assert_eq!(num_err.kind, "invalid_numeric_value");
        assert_eq!(num_err.line, Some(1));
        assert_eq!(num_err.record, Some(0));

        let mm_err = execute_bed_map(
            &[
                ("targets", b"1\t0\t10\n".as_slice()),
                ("values", b"chr1\t0\t10\t0.5\n".as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(mm_err.status, STATUS_INPUT);
        assert_eq!(mm_err.kind, "chrom_naming_mismatch");
    }
}
