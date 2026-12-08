//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.seq-qual`.
//!
//! All scientific logic lives in `moonwater-seq-qual` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_qual::{compute_qual_summary, parse_config, Error, Limits};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive per-record limit for browser WASM runs (never alters valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;

pub fn execute_seq_qual(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES);
    let summary = compute_qual_summary(input, &config, &limits).map_err(map_error)?;
    Ok(summary.to_canonical_json())
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidQualityScore { record, .. } => {
            AbiError::input("invalid_quality_score", err.to_string(), None, Some(record))
        }
        Error::Overflow => AbiError::limit("overflow", err.to_string()),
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

export_moonwater_abi_v1!(execute_seq_qual);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT};

    #[test]
    fn summarizes_phred33_fastq_to_canonical_json() {
        let out = execute_seq_qual(b"@r1\nACGT\n+\n!5?I\n", br#"{"encoding":"phred33"}"#).unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"emptyRecordCount":0,"encoding":"phred33","maxQ":40,"medianQ":20,"minQ":0,"q20Bases":3,"q30Bases":2,"qHistogram":[{"count":1,"q":0},{"count":1,"q":20},{"count":1,"q":30},{"count":1,"q":40}],"recordCount":1,"sumQ":90,"totalBases":4}"#
        );
    }

    #[test]
    fn rejects_bad_config_and_out_of_range_phred64() {
        assert_eq!(
            execute_seq_qual(b"@r1\nA\n+\nI\n", br#"{"encoding":"solexa"}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_seq_qual(b"@r1\nAC\n+\n!I\n", br#"{"encoding":"phred64"}"#)
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
    }
}
