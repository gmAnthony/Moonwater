//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.seq-kmer`.
//!
//! All scientific logic lives in `moonwater-seq-kmer` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_kmer::{count_kmers, parse_config, Error, Limits};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive per-record limit for browser WASM runs (never alters valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;
/// Defensive distinct k-mer cap for browser WASM runs (never alters valid results).
const WASM_MAX_DISTINCT_KMERS: usize = 500_000;

pub fn execute_seq_kmer(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES, WASM_MAX_DISTINCT_KMERS);
    let result = count_kmers(input, &config, &limits).map_err(map_error)?;
    Ok(result.to_canonical_json())
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidBase { record, .. } => {
            AbiError::input("invalid_base", err.to_string(), None, Some(record))
        }
        Error::TooManyDistinctKmers { .. } => {
            AbiError::limit("too_many_distinct_kmers", err.to_string())
        }
        Error::CountOverflow => AbiError::limit("count_overflow", err.to_string()),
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

export_moonwater_abi_v1!(execute_seq_kmer);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT};

    #[test]
    fn counts_canonical_dna_kmers() {
        let cfg = br#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":true,"format":"fasta","k":3,"minCount":1}"#;
        let out = execute_seq_kmer(b">c1\nACGTnTTT\n>c2\naaa\n", cfg).unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"alphabet":"dna","canonical":true,"distinctKmers":2,"emittedKmers":2,"k":3,"kmers":[{"count":2,"kmer":"AAA"},{"count":2,"kmer":"ACG"}],"minCount":1,"recordCount":2,"skippedBases":1,"totalKmers":4}"#
        );
    }

    #[test]
    fn rejects_invalid_k_and_ambiguous_base_under_reject() {
        let bad_k = br#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":true,"format":"fasta","k":32,"minCount":1}"#;
        assert_eq!(
            execute_seq_kmer(b">a\nACGT\n", bad_k).unwrap_err().status,
            STATUS_CONFIG
        );
        let reject_cfg = br#"{"alphabet":"dna","ambiguousBasePolicy":"reject","canonical":true,"format":"fasta","k":3,"minCount":1}"#;
        assert_eq!(
            execute_seq_kmer(b">a\nACGTN\n", reject_cfg)
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
    }
}
