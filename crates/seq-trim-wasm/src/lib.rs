//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.seq-trim`.
//!
//! All scientific logic lives in `moonwater-seq-trim` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_trim::{parse_config, trim_reads, Error, Limits};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive per-record limit for browser WASM runs (never alters valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;
/// Defensive record count limit for browser WASM runs.
const WASM_MAX_RECORDS: usize = 1_000_000;

pub fn execute_seq_trim(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    trim_reads(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidQualityScore { record, .. } => {
            AbiError::input("invalid_quality_score", err.to_string(), None, Some(record))
        }
        Error::TooManyRecords { .. } => AbiError::limit("too_many_records", err.to_string()),
        Error::SeqIo(seq_err) => match seq_err.kind() {
            SeqIoErrorKind::RecordTooLarge { .. } => {
                AbiError::limit("record_too_large", seq_err.to_string())
            }
            kind => AbiError::input(
                seqio_kind_name(kind),
                seq_err.to_string(),
                seq_err.line(),
                seq_err.record_index(),
            ),
        },
    }
}

fn seqio_kind_name(kind: SeqIoErrorKind) -> &'static str {
    match kind {
        SeqIoErrorKind::CompressedInput => "compressed_input",
        SeqIoErrorKind::MissingHeader => "missing_header",
        SeqIoErrorKind::CommentLine => "comment_line",
        SeqIoErrorKind::InvalidSequenceByte { .. } => "invalid_sequence_byte",
        SeqIoErrorKind::InvalidQualityByte { .. } => "invalid_quality_byte",
        SeqIoErrorKind::MissingSeparator => "missing_separator",
        SeqIoErrorKind::SeparatorMismatch => "separator_mismatch",
        SeqIoErrorKind::LengthMismatch { .. } => "length_mismatch",
        SeqIoErrorKind::TruncatedRecord => "truncated_record",
        SeqIoErrorKind::RecordTooLarge { .. } => "record_too_large",
        SeqIoErrorKind::InvalidHeader => "invalid_header",
        SeqIoErrorKind::AfterError => "after_error",
        SeqIoErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

export_moonwater_abi_v1!(execute_seq_trim);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT};

    #[test]
    fn trims_adapter_and_mott_exactly() {
        let cfg = br#"{"adapter3Prime":"AGATCGGAAG","adapterMinOverlap":5,"minLength":6,"phredOffset":33,"qualityThreshold":20,"qualityTrimMode":"mott","trim5PrimeQuality":false,"trimLeft":0,"trimRight":0}"#;
        let input = b"@r1\nACGTACGTAGATCGGAAGTT\n+\nIIIIIIIIIIIIIIIIIIII\n@r2\nGGGCCCAAATTT\n+\nIIIIII!!!!!I\n";
        let out = execute_seq_trim(input, cfg).unwrap();
        assert_eq!(out, b"@r1\nACGTACGT\n+\nIIIIIIII\n@r2\nGGGCCC\n+\nIIIIII\n");
    }

    #[test]
    fn rejects_invalid_config_and_out_of_range_phred64() {
        let bad_cfg = br#"{"phredOffset":33,"qualityTrimMode":"mott","trim5PrimeQuality":true}"#;
        assert_eq!(
            execute_seq_trim(b"@r\nACGT\n+\nIIII\n", bad_cfg)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        let phred64_cfg = br#"{"phredOffset":64}"#;
        let err = execute_seq_trim(b"@r\nACGT\n+\nI!II\n", phred64_cfg).unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "invalid_quality_score");
    }
}
