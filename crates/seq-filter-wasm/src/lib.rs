//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.seq-filter`.
//!
//! All scientific logic lives in `moonwater-seq-filter` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_filter::{filter_sequences, parse_config, Error, Limits};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive per-record limit for browser WASM runs (never alters valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;

pub fn execute_seq_filter(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES);
    let mut output = Vec::new();
    filter_sequences(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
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

export_moonwater_abi_v1!(execute_seq_filter);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT};

    #[test]
    fn filters_fasta_bytes_exactly() {
        let cfg =
            br#"{"format":"fasta","lineWidth":0,"maxLength":1000,"maxNBases":1,"minLength":4}"#;
        let out = execute_seq_filter(b">a\nACG\n>b\nACGTN\n>c\nNNACGT\n", cfg).unwrap();
        assert_eq!(out, b">b\nACGTN\n");
    }

    #[test]
    fn rejects_invalid_config_and_malformed_input() {
        let bad_cfg =
            br#"{"format":"fastq","lineWidth":60,"maxLength":100,"maxNBases":10,"minLength":0}"#;
        assert_eq!(
            execute_seq_filter(b"@r\nAC\n+\nII\n", bad_cfg)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        let good_fq =
            br#"{"format":"fastq","lineWidth":0,"maxLength":100,"maxNBases":10,"minLength":0}"#;
        assert_eq!(
            execute_seq_filter(b"@r\nACGT\n+\n!!\n", good_fq)
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
    }
}
