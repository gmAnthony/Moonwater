//! WebAssembly `moonwater-abi-v2` entry point for `moonwater.chrom-rename`.
//!
//! All scientific logic lives in `moonwater-chrom-rename` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

use moonwater_chrom_rename::{parse_config, rename_chroms, Error, Limits};
use moonwater_wasm_abi::{export_moonwater_abi_v2, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;
const WASM_MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

pub fn execute_chrom_rename(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut input_stream: Option<&[u8]> = None;
    let mut aliases_stream: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "input" => {
                if input_stream.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `input`"));
                }
            }
            "aliases" => {
                if aliases_stream.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `aliases`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.chrom-rename (expected `input` and `aliases`)"
                )));
            }
        }
    }

    let input_bytes = input_stream.ok_or_else(|| {
        AbiError::config("missing required input port `input` for moonwater.chrom-rename")
    })?;
    let aliases_bytes = aliases_stream.ok_or_else(|| {
        AbiError::config("missing required input port `aliases` for moonwater.chrom-rename")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORDS,
        WASM_MAX_INPUT_BYTES,
        WASM_MAX_OUTPUT_BYTES,
    );
    let mut output = Vec::new();
    rename_chroms(input_bytes, aliases_bytes, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    if err.is_config() {
        AbiError::config(err.to_string())
    } else if err.is_limit() {
        AbiError::limit(err.kind_name(), err.to_string())
    } else {
        AbiError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    }
}

export_moonwater_abi_v2!(execute_chrom_rename);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, STATUS_CONFIG, STATUS_INPUT,
    };

    #[test]
    fn executes_all_formats_through_abi_v2() {
        let aliases = b"NC_060925.1\tchr1\nMT\tchrM\n";
        let bed = b"NC_060925.1\t10\t20\tgeneA\nMT\t0\t5\tgeneM\n";

        let env =
            encode_multi_inputs(&[("aliases", aliases.as_slice()), ("input", bed.as_slice())])
                .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out = execute_chrom_rename(&decoded, br#"{"format":"bed"}"#).unwrap();
        assert_eq!(out, b"chr1\t10\t20\tgeneA\nchrM\t0\t5\tgeneM\n");
    }

    #[test]
    fn rejects_missing_ports_bad_config_and_unmapped_contigs() {
        assert_eq!(
            execute_chrom_rename(&[("input", b"1\t0\t10\n")], br#"{"format":"bed"}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_chrom_rename(
                &[("input", b"1\t0\t10\n"), ("aliases", b"1\tchr1\n"),],
                b"{}",
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );

        let err = execute_chrom_rename(
            &[
                ("input", b"2\t0\t10\n".as_slice()),
                ("aliases", b"1\tchr1\n".as_slice()),
            ],
            br#"{"format":"bed","unmappedPolicy":"reject"}"#,
        )
        .unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "unmapped_chrom");
        assert_eq!(err.line, Some(1));
        assert_eq!(err.record, Some(0));
    }
}
