//! WebAssembly `moonwater-abi-v2` entry point for `moonwater.bed-intersect`.
//!
//! All scientific logic lives in `moonwater-bed-intersect` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

use moonwater_bed_intersect::{intersect_intervals, parse_config, Error, Limits};
use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v2, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_bed_intersect(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut port_a: Option<&[u8]> = None;
    let mut port_b: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "a" => {
                if port_a.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `a`"));
                }
            }
            "b" => {
                if port_b.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `b`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bed-intersect (expected `a` and `b`)"
                )));
            }
        }
    }

    let a_bytes = port_a.ok_or_else(|| {
        AbiError::config("missing required input port `a` for moonwater.bed-intersect")
    })?;
    let b_bytes = port_b.ok_or_else(|| {
        AbiError::config("missing required input port `b` for moonwater.bed-intersect")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    intersect_intervals(a_bytes, b_bytes, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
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

export_moonwater_abi_v2!(execute_bed_intersect);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, STATUS_CONFIG, STATUS_INPUT,
    };

    #[test]
    fn executes_all_three_modes_through_abi_v2_envelope() {
        let a = b"chr2\t50\t80\nchr1\t10\t20\nchr1\t30\t40\n";
        let b = b"chr1\t15\t30\nchr2\t60\t70\nchr2\t70\t90\n";

        let env = encode_multi_inputs(&[("b", b.as_slice()), ("a", a.as_slice())]).unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out_int = execute_bed_intersect(&decoded, br#"{"mode":"intersect"}"#).unwrap();
        assert_eq!(out_int, b"chr1\t15\t20\nchr2\t60\t80\n");

        let out_keep = execute_bed_intersect(&decoded, br#"{"mode":"keep-a"}"#).unwrap();
        assert_eq!(out_keep, b"chr1\t10\t20\nchr2\t50\t80\n");

        let out_excl = execute_bed_intersect(&decoded, br#"{"mode":"exclude-a"}"#).unwrap();
        assert_eq!(out_excl, b"chr1\t30\t40\n");
    }

    #[test]
    fn rejects_missing_unknown_ports_bad_config_and_malformed_bed() {
        assert_eq!(
            execute_bed_intersect(&[("a", b"chr1\t0\t10\n")], br#"{"mode":"intersect"}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_intersect(
                &[("a", b"chr1\t0\t10\n"), ("b", b"chr1\t0\t10\n"), ("c", b"")],
                br#"{"mode":"intersect"}"#
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_intersect(
                &[("a", b"chr1\t0\t10\n"), ("b", b"chr1\t0\t10\n")],
                br#"{"mode":"bogus"}"#
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        let input_err = execute_bed_intersect(
            &[("a", b"chr1\t50\t30\n"), ("b", b"chr1\t0\t10\n")],
            br#"{"mode":"intersect"}"#,
        )
        .unwrap_err();
        assert_eq!(input_err.status, STATUS_INPUT);
        assert_eq!(input_err.kind, "empty_or_inverted_interval");
        assert_eq!(input_err.line, Some(1));
        assert_eq!(input_err.record, Some(0));
    }
}
