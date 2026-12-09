//! WebAssembly `moonwater-abi-v2` entry point for `moonwater.fastq-pair-check`.
//!
//! All scientific logic lives in `moonwater-fastq-pair-check` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

use moonwater_fastq_pair_check::{check_fastq_pairs, parse_config, Error, Limits};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v2, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_fastq_pair_check(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut r1: Option<&[u8]> = None;
    let mut r2: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "r1" => {
                if r1.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `r1`"));
                }
            }
            "r2" => {
                if r2.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `r2`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.fastq-pair-check (expected `r1` and `r2`)"
                )));
            }
        }
    }

    let r1_bytes = r1.ok_or_else(|| {
        AbiError::config("missing required input port `r1` for moonwater.fastq-pair-check")
    })?;
    let r2_bytes = r2.ok_or_else(|| {
        AbiError::config("missing required input port `r2` for moonwater.fastq-pair-check")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES, WASM_MAX_RECORDS);
    let report = check_fastq_pairs(r1_bytes, r2_bytes, &config, &limits).map_err(map_error)?;
    Ok(report.to_canonical_json())
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::Overflow => AbiError::limit("overflow", err.to_string()),
        Error::TooManyRecords { .. } => AbiError::limit("too_many_records", err.to_string()),
        Error::PairMismatch(mismatch) => AbiError::input(
            "pair_mismatch",
            mismatch.to_string(),
            None,
            Some(mismatch.record),
        ),
        Error::InvalidReadId { record, .. } => {
            AbiError::input("invalid_read_id", err.to_string(), None, Some(record))
        }
        Error::SeqIo { port, source } => match source.kind() {
            SeqIoErrorKind::RecordTooLarge { .. } => {
                AbiError::limit("record_too_large", format!("port `{port}`: {source}"))
            }
            kind => AbiError::input(
                seqio_kind_name(kind),
                format!("port `{port}`: {source}"),
                source.line(),
                source.record_index(),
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

export_moonwater_abi_v2!(execute_fastq_pair_check);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, STATUS_CONFIG, STATUS_INPUT,
    };

    #[test]
    fn executes_sync_report_and_reject_through_abi_v2_envelope() {
        let r1 = b"@read_1/1\nACGT\n+\nIIII\n@read_2 1:N:0:ATCG\nTTAA\n+\nHHHH\n";
        let r2 = b"@read_1/2\nTGCA\n+\nIIII\n@read_2 2:N:0:ATCG\nGGCC\n+\nHHHH\n";

        let env = encode_multi_inputs(&[("r2", r2.as_slice()), ("r1", r1.as_slice())]).unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out = execute_fastq_pair_check(
            &decoded,
            br#"{"idMatching":"illumina","mismatchPolicy":"report"}"#,
        )
        .unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"firstMismatch":null,"idMatching":"illumina","matchedPairs":2,"mismatchCount":0,"mismatchPolicy":"report","r1Bases":8,"r1Records":2,"r2Bases":8,"r2Records":2,"synchronized":true}"#
        );

        let mismatch_r2 = b"@read_1/2\nTGCA\n+\nIIII\n@read_9 2:N:0:ATCG\nGGCC\n+\nHHHH\n";
        let err = execute_fastq_pair_check(
            &[("r1", r1.as_slice()), ("r2", mismatch_r2.as_slice())],
            br#"{"idMatching":"illumina","mismatchPolicy":"reject"}"#,
        )
        .unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "pair_mismatch");
        assert_eq!(err.record, Some(1));
    }

    #[test]
    fn rejects_missing_unknown_ports_bad_config_and_malformed_fastq() {
        let fq = b"@r1/1\nACGT\n+\nIIII\n";
        let cfg = br#"{"idMatching":"illumina","mismatchPolicy":"report"}"#;

        assert_eq!(
            execute_fastq_pair_check(&[("r1", fq.as_slice())], cfg)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_fastq_pair_check(
                &[
                    ("r1", fq.as_slice()),
                    ("r2", fq.as_slice()),
                    ("r3", b"".as_slice()),
                ],
                cfg
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_fastq_pair_check(
                &[("r1", fq.as_slice()), ("r2", fq.as_slice())],
                br#"{"idMatching":"illumina"}"#
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );

        let bad_fq = b"@r1/1\nACGT\n+\nII\n";
        let err =
            execute_fastq_pair_check(&[("r1", bad_fq.as_slice()), ("r2", fq.as_slice())], cfg)
                .unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "length_mismatch");
        assert_eq!(err.line, Some(4));
        assert_eq!(err.record, Some(0));
    }
}
