//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.seq-revcomp`.
//!
//! All scientific logic lives in `moonwater-seq-revcomp` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_revcomp::{parse_config, revcomp_sequences, Error, Limits};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive per-record limit for browser WASM runs (never alters valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;

pub fn execute_seq_revcomp(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES);
    let mut output = Vec::new();
    revcomp_sequences(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidAlphabetByte { record, .. } => {
            AbiError::input("invalid_alphabet_byte", err.to_string(), None, Some(record))
        }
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

export_moonwater_abi_v1!(execute_seq_revcomp);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT};

    #[test]
    fn revcomps_dna_fasta_and_fastq() {
        let fa_cfg =
            br#"{"alphabet":"dna","format":"fasta","lineWidth":0,"unknownBytePolicy":"reject"}"#;
        let out_fa = execute_seq_revcomp(b">a\nACGtRY\n", fa_cfg).unwrap();
        assert_eq!(out_fa, b">a\nRYaCGT\n");

        let fq_cfg =
            br#"{"alphabet":"dna","format":"fastq","lineWidth":0,"unknownBytePolicy":"reject"}"#;
        let out_fq = execute_seq_revcomp(b"@r1\nACGT\n+\n!#I~\n", fq_cfg).unwrap();
        assert_eq!(out_fq, b"@r1\nACGT\n+\n~I#!\n");
    }

    #[test]
    fn rejects_invalid_config_and_unknown_alphabet_byte() {
        let bad_cfg =
            br#"{"alphabet":"dna","format":"fastq","lineWidth":60,"unknownBytePolicy":"reject"}"#;
        assert_eq!(
            execute_seq_revcomp(b"@r\nAC\n+\nII\n", bad_cfg)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );

        let dna_cfg =
            br#"{"alphabet":"dna","format":"fasta","lineWidth":0,"unknownBytePolicy":"reject"}"#;
        assert_eq!(
            execute_seq_revcomp(b">rna_in_dna\nAUGC\n", dna_cfg)
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
    }
}
