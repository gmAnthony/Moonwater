//! WebAssembly `moonwater-abi-v2` entry point for `moonwater.bed-nuc`.
//!
//! All scientific logic lives in `moonwater-bed-nuc` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

use moonwater_bed_nuc::{parse_config, profile_intervals, Error, Limits};
use moonwater_wasm_abi::{export_moonwater_abi_v2, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;
const WASM_MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const WASM_MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

pub fn execute_bed_nuc(inputs: &[(&str, &[u8])], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let mut intervals: Option<&[u8]> = None;
    let mut reference: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "intervals" => {
                if intervals.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `intervals`"));
                }
            }
            "reference" => {
                if reference.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `reference`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bed-nuc (expected `intervals` and `reference`)"
                )));
            }
        }
    }

    let intervals_bytes = intervals.ok_or_else(|| {
        AbiError::config("missing required input port `intervals` for moonwater.bed-nuc")
    })?;
    let reference_bytes = reference.ok_or_else(|| {
        AbiError::config("missing required input port `reference` for moonwater.bed-nuc")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORD_BYTES,
        WASM_MAX_RECORDS,
        WASM_MAX_INPUT_BYTES,
        WASM_MAX_OUTPUT_BYTES,
    );
    let mut output = Vec::new();
    profile_intervals(
        intervals_bytes,
        reference_bytes,
        &mut output,
        &config,
        &limits,
    )
    .map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        other if other.is_limit() => AbiError::limit(other.kind_name(), other.to_string()),
        other => AbiError::input(
            other.kind_name(),
            other.to_string(),
            other.line(),
            other.record(),
        ),
    }
}

export_moonwater_abi_v2!(execute_bed_nuc);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, STATUS_CONFIG, STATUS_INPUT,
    };

    #[test]
    fn executes_total_and_acgt_through_abi_v2() {
        let reference = b">chr1\nACGTacgtNNNN\n";
        let intervals = b"chr1\t0\t8\tr1\nchr1\t8\t12\tall_n\n";

        let env = encode_multi_inputs(&[
            ("reference", reference.as_slice()),
            ("intervals", intervals.as_slice()),
        ])
        .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out_total = execute_bed_nuc(&decoded, b"{}").unwrap();
        assert_eq!(
            out_total,
            b"chr1\t0\t8\tr1\t0.500000\t0.500000\t2\t2\t2\t2\t0\t0\t4\t8\n\
              chr1\t8\t12\tall_n\t0.000000\t0.000000\t0\t0\t0\t0\t4\t0\t0\t4\n"
        );

        let out_acgt = execute_bed_nuc(&decoded, br#"{"gcDenominator":"acgt"}"#).unwrap();
        assert_eq!(
            out_acgt,
            b"chr1\t0\t8\tr1\t0.500000\t0.500000\t2\t2\t2\t2\t0\t0\t4\t8\n\
              chr1\t8\t12\tall_n\t.\t.\t0\t0\t0\t0\t4\t0\t0\t4\n"
        );
    }

    #[test]
    fn rejects_missing_ports_bad_config_mismatch_and_oob() {
        let reference = b">chr1\nACGT\n";
        assert_eq!(
            execute_bed_nuc(&[("reference", reference.as_slice())], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_nuc(
                &[
                    ("intervals", b"chr1\t0\t4\n".as_slice()),
                    ("reference", reference.as_slice()),
                ],
                br#"{"gcDenominator":"bogus"}"#,
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );

        let mm = execute_bed_nuc(
            &[
                ("intervals", b"1\t0\t4\n".as_slice()),
                ("reference", reference.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(mm.status, STATUS_INPUT);
        assert_eq!(mm.kind, "chrom_naming_mismatch");

        let oob = execute_bed_nuc(
            &[
                ("intervals", b"chr1\t0\t5\n".as_slice()),
                ("reference", reference.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(oob.status, STATUS_INPUT);
        assert_eq!(oob.kind, "out_of_bounds");
        assert_eq!(oob.line, Some(1));
        assert_eq!(oob.record, Some(0));
    }
}
