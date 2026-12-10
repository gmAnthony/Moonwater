//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.gff-to-bed`.
//!
//! All scientific logic lives in `moonwater-gff-to-bed` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_gff_to_bed::{gff_to_bed, parse_config, Error, Limits};
use moonwater_gffio::ErrorKind as GffIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_gff_to_bed(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut out = Vec::new();
    gff_to_bed(input, &mut out, &config, &limits).map_err(map_error)?;
    Ok(out)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
        Error::GffIo(gff_err) => match gff_err.kind() {
            GffIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", gff_err.to_string())
            }
            GffIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", gff_err.to_string())
            }
            kind => AbiError::input(
                gffio_kind_name(kind),
                gff_err.to_string(),
                gff_err.line(),
                gff_err.record_index(),
            ),
        },
    }
}

fn gffio_kind_name(kind: GffIoErrorKind) -> &'static str {
    match kind {
        GffIoErrorKind::CompressedInput => "compressed_input",
        GffIoErrorKind::TooFewFields { .. } => "too_few_fields",
        GffIoErrorKind::TooManyFields { .. } => "too_many_fields",
        GffIoErrorKind::InvalidSeqid => "invalid_seqid",
        GffIoErrorKind::InvalidSource => "invalid_source",
        GffIoErrorKind::InvalidFeatureType => "invalid_feature_type",
        GffIoErrorKind::InvalidStart => "invalid_start",
        GffIoErrorKind::InvalidEnd => "invalid_end",
        GffIoErrorKind::InvalidInterval { .. } => "invalid_interval",
        GffIoErrorKind::InvalidScore => "invalid_score",
        GffIoErrorKind::InvalidStrand => "invalid_strand",
        GffIoErrorKind::InvalidPhase => "invalid_phase",
        GffIoErrorKind::InvalidAttributes => "invalid_attributes",
        GffIoErrorKind::LineTooLong { .. } => "line_too_long",
        GffIoErrorKind::TooManyRecords { .. } => "too_many_records",
        GffIoErrorKind::AfterError => "after_error",
        GffIoErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

export_moonwater_abi_v1!(execute_gff_to_bed);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT};

    #[test]
    fn converts_gff3_to_bed6() {
        let gff3 = b"##gff-version 3\nchr1\tref\texon\t101\t200\t.\t?\t.\tID=ex%3A1\n";
        let out = execute_gff_to_bed(gff3, br#"{"format":"gff3"}"#).unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            "chr1\t100\t200\tex:1\t0\t.\n"
        );
    }

    #[test]
    fn rejects_invalid_bed_columns_and_inverted_interval() {
        assert_eq!(
            execute_gff_to_bed(b"", br#"{"format":"gff3","bedColumns":4}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_gff_to_bed(
                b"chr1\tref\texon\t200\t100\t.\t+\t.\tID=inv\n",
                br#"{"format":"gff3"}"#
            )
            .unwrap_err()
            .status,
            STATUS_INPUT
        );
    }
}
