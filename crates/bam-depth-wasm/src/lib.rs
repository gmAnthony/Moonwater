//! WebAssembly `moonwater-abi-v2` entry point for `moonwater.bam-depth`.
//!
//! All BAM/BED parsing and per-base depth accumulation live in `moonwater-bam-depth`
//! (`#![forbid(unsafe_code)]`, optional format adapter recorded in ADR-0012
//! Option 2A / ADR-0004), and all linear-memory FFI and multi-input envelope
//! decoding live in `moonwater-wasm-abi`.

use moonwater_bam_depth::{compute_depth, parse_config, Error, Limits};
use moonwater_wasm_abi::{export_moonwater_abi_v2, AbiError};

/// Defensive decompressed BAM byte cap for browser WASM runs (64 MiB).
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
/// Defensive total BED target base cap for browser WASM runs (4 Mi bases, ~32 MiB diff array).
const WASM_MAX_TOTAL_TARGET_BASES: u64 = 4 * 1024 * 1024;
/// Defensive single BED line cap for browser WASM runs (1 MiB).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
/// Defensive BED target record cap for browser WASM runs (500,000 targets).
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_bam_depth(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut alignments: Option<&[u8]> = None;
    let mut targets: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "alignments" => {
                if alignments.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `alignments`"));
                }
            }
            "targets" => {
                if targets.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `targets`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bam-depth (expected `alignments` and `targets`)"
                )));
            }
        }
    }

    let alignments_bytes = alignments.ok_or_else(|| {
        AbiError::config("missing required input port `alignments` for moonwater.bam-depth")
    })?;
    let targets_bytes = targets.ok_or_else(|| {
        AbiError::config("missing required input port `targets` for moonwater.bam-depth")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_DECOMPRESSED_BYTES,
        WASM_MAX_TOTAL_TARGET_BASES,
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORDS,
    );
    let summary =
        compute_depth(alignments_bytes, targets_bytes, &config, &limits).map_err(map_error)?;
    Ok(summary.to_canonical_json())
}

fn map_error(err: Error) -> AbiError {
    match &err {
        Error::InvalidConfig(msg) => AbiError::config(msg.clone()),
        Error::Io(_) => AbiError::limit("io_error", err.to_string()),
        _ if err.is_limit() => AbiError::limit(err.kind_name(), err.to_string()),
        _ => AbiError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        ),
    }
}

export_moonwater_abi_v2!(execute_bam_depth);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_depth::BGZF_EOF_BLOCK;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT,
    };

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
    fn executes_valid_empty_inputs_through_abi_v2() {
        let bam = minimal_empty_bam();
        let bed = b"# empty\n";
        let env =
            encode_multi_inputs(&[("alignments", bam.as_slice()), ("targets", bed.as_slice())])
                .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out = execute_bam_depth(&decoded, b"{}").expect("valid empty inputs");
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.contains("\"bgzfEofPresent\":true"));
        assert!(text.contains("\"targetCount\":0"));
        assert!(text.contains("\"meanDepth\":null"));
    }

    #[test]
    fn maps_port_config_input_and_limit_errors() {
        let bam = minimal_empty_bam();
        let bed = b"chr1\t0\t10\texon1\n";

        assert_eq!(
            execute_bam_depth(&[("alignments", bam.as_slice())], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_depth(
                &[
                    ("alignments", bam.as_slice()),
                    ("targets", bed.as_slice()),
                    ("extra", b"".as_slice()),
                ],
                b"{}"
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_depth(
                &[("alignments", bam.as_slice()), ("targets", bed.as_slice())],
                br#"{"depthThresholds":[]}"#
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_depth(
                &[
                    ("alignments", b"@HD\tVN:1.6\n".as_slice()),
                    ("targets", bed.as_slice())
                ],
                b"{}"
            )
            .unwrap_err()
            .status,
            STATUS_INPUT
        );
        assert_eq!(
            map_error(Error::TargetBasesTooLarge { limit: 100 }).status,
            STATUS_LIMIT
        );
    }
}
