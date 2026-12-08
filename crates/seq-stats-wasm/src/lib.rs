//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.seq-stats`.
//!
//! All scientific logic lives in `moonwater-seq-stats` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_stats::{compute_stats, parse_config, Error, Limits};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_seq_stats(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES, WASM_MAX_RECORDS);
    let stats = compute_stats(input, &config, &limits).map_err(map_error)?;
    Ok(stats.to_canonical_json())
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::TooManyRecords { .. } => AbiError::limit("too_many_records", err.to_string()),
        Error::LengthOverflow => AbiError::limit("length_overflow", err.to_string()),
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

export_moonwater_abi_v1!(execute_seq_stats);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT};

    #[test]
    fn executes_fasta_to_canonical_json() {
        let out = execute_seq_stats(b">a\nACGT\n", br#"{"format":"fasta"}"#).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            r#"{"baseCounts":{"a":1,"c":1,"g":1,"n":0,"other":0,"t":1,"u":0},"calledBases":4,"emptyRecordCount":0,"gcBases":2,"l50":1,"maxLength":4,"minLength":4,"n50":4,"recordCount":1,"totalBases":4}"#
        );
    }

    #[test]
    fn maps_malformed_input_to_input_status() {
        let err = execute_seq_stats(b"@r1\nACGT\n+\n!!\n", br#"{"format":"fastq"}"#).unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "length_mismatch");
        assert_eq!(err.line, Some(4));
        assert_eq!(err.record, Some(0));
    }

    #[test]
    fn maps_bad_config_to_config_status() {
        let err = execute_seq_stats(b">a\nA\n", br#"{"format":"bam"}"#).unwrap_err();
        assert_eq!(err.status, STATUS_CONFIG);
    }

    #[test]
    fn maps_oversized_record_to_limit_status() {
        let err = map_error(Error::TooManyRecords { limit: 10 });
        assert_eq!(err.status, STATUS_LIMIT);
    }
}
