//! WebAssembly `moonwater-abi-v1` and `moonwater-stream-v1` entry points for
//! `moonwater.redact`.
//!
//! All scientific logic lives in `moonwater-redact` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_redact::{parse_config, redact, Error, Limits, RedactStream};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for single-shot browser WASM runs (never alter valid results).
const WASM_MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["input"];

fn saturate_usize(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

pub fn execute_redact(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES, WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    redact(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

struct RedactStreamSession {
    stream: Option<RedactStream>,
}

impl StreamSession for RedactStreamSession {
    fn push(&mut self, _port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("streaming port `input` already ended"))?;
        stream.push(chunk, out).map_err(map_error)
    }

    fn end_port(&mut self, _port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming port `input` already ended"))?;
        stream.finish(out).map_err(map_error)?;
        Ok(())
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        Ok(())
    }
}

pub fn begin_redact_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_record_bytes()),
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    Ok(Box::new(RedactStreamSession {
        stream: Some(RedactStream::new(config, &limits)),
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::TooManyRecords { .. } => AbiError::limit("too_many_records", err.to_string()),
        Error::CoordinateOverflow { .. } => AbiError::limit("coordinate_overflow", err.to_string()),
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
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
        Error::BedIo(bed_err) => match bed_err.kind() {
            BedIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", bed_err.to_string())
            }
            BedIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", bed_err.to_string())
            }
            kind => AbiError::input(
                bedio_kind_name(kind),
                bed_err.to_string(),
                bed_err.line(),
                bed_err.record_index(),
            ),
        },
        Error::VcfIo(vcf_err) => match vcf_err.kind() {
            VcfIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", vcf_err.to_string())
            }
            VcfIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", vcf_err.to_string())
            }
            VcfIoErrorKind::HeaderTooLarge { .. } => {
                AbiError::limit("header_too_large", vcf_err.to_string())
            }
            kind => AbiError::input(
                vcfio_kind_name(kind),
                vcf_err.to_string(),
                vcf_err.line(),
                vcf_err.record_index(),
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

fn vcfio_kind_name(kind: VcfIoErrorKind) -> &'static str {
    match kind {
        VcfIoErrorKind::CompressedInput => "compressed_input",
        VcfIoErrorKind::EmptyInput => "empty_input",
        VcfIoErrorKind::MissingFileFormat => "missing_fileformat",
        VcfIoErrorKind::MissingHeader => "missing_header",
        VcfIoErrorKind::InvalidHeader => "invalid_header",
        VcfIoErrorKind::EmptyLine => "empty_line",
        VcfIoErrorKind::TooFewFields { .. } => "too_few_fields",
        VcfIoErrorKind::ColumnCountMismatch { .. } => "column_count_mismatch",
        VcfIoErrorKind::InvalidChrom => "invalid_chrom",
        VcfIoErrorKind::InvalidPos => "invalid_pos",
        VcfIoErrorKind::InvalidRef => "invalid_ref",
        VcfIoErrorKind::InvalidId => "invalid_id",
        VcfIoErrorKind::InvalidAlt => "invalid_alt",
        VcfIoErrorKind::InvalidQual => "invalid_qual",
        VcfIoErrorKind::InvalidFilter => "invalid_filter",
        VcfIoErrorKind::InvalidField => "invalid_field",
        VcfIoErrorKind::LineTooLong { .. } => "line_too_long",
        VcfIoErrorKind::TooManyRecords { .. } => "too_many_records",
        VcfIoErrorKind::HeaderTooLarge { .. } => "header_too_large",
        VcfIoErrorKind::AfterError => "after_error",
        VcfIoErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

export_moonwater_abi_v1!(execute_redact);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_redact_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT,
        STATUS_OK,
    };

    #[test]
    fn redacts_fastq_and_strips_phi() {
        let input = b"@PATIENT_JANE_DOE/1 MRN=998877\nACGTN\n+\nIIIII\n";
        let cfg = br#"{"chromPolicy":"keep","coordinateShift":"random_offset","format":"fastq","infoPolicy":"clear","preserveMateSuffix":true,"qualities":"keep","seed":42}"#;
        let out = execute_redact(input, cfg).unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.starts_with("@read_000001/1\n"));
        assert!(!text.contains("PATIENT_JANE_DOE"));
        assert!(!text.contains("998877"));
    }

    #[test]
    fn rejects_invalid_config_input_and_overflow() {
        assert_eq!(
            execute_redact(b">a\nACGT\n", b"{}").unwrap_err().status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_redact(
                b"\x1f\x8b\x08\x00\x00\x00",
                br#"{"format":"fasta","seed":42}"#,
            )
            .unwrap_err()
            .status,
            STATUS_INPUT
        );
        let overflow_bed = format!("chr1\t{}\t{}\n", u64::MAX - 5, u64::MAX);
        assert_eq!(
            execute_redact(overflow_bed.as_bytes(), br#"{"format":"bed","seed":42}"#)
                .unwrap_err()
                .status,
            STATUS_LIMIT
        );
    }

    #[test]
    fn streaming_abi_matches_single_shot_across_formats() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["input"]"#);

        let cases: &[(&[u8], &[u8])] = &[
            (
                b"@PATIENT_JANE_DOE/1 MRN=998877\nACGTN\n+\nIIIII\n@PATIENT_JANE_DOE/2\nTTTT\n+\nHHHH\n",
                br#"{"format":"fastq","seed":42}"#,
            ),
            (
                b"chr1\t10\t50\tPHI_NAME\nchr2\t100\t200\n",
                br#"{"chromPolicy":"pseudonymize","format":"bed","seed":17}"#,
            ),
            (
                b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tPT1\nchr1\t50\trs1\tA\tG\t50\tPASS\tDP=10\tGT\t0/1\n",
                br#"{"chromPolicy":"pseudonymize","format":"vcf","infoPolicy":"preserve_shape","seed":7}"#,
            ),
        ];

        for &(input, cfg) in cases {
            let expected = execute_redact(input, cfg).unwrap();
            for chunk_size in [1usize, 7, 32] {
                assert_eq!(
                    stream_begin_slice(STREAM_PORT_ORDER, cfg, b"{}", begin_redact_stream),
                    STATUS_OK
                );
                let mut streamed = Vec::new();
                for chunk in input.chunks(chunk_size) {
                    assert_eq!(stream_push_slice(b"input", chunk), STATUS_OK);
                    streamed.extend_from_slice(&output_bytes());
                }
                assert_eq!(stream_end_port_slice(b"input"), STATUS_OK);
                streamed.extend_from_slice(&output_bytes());
                assert_eq!(stream_finish_abi(), STATUS_OK);
                streamed.extend_from_slice(&output_bytes());
                assert_eq!(streamed, expected);
            }
        }
    }
}
