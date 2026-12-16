//! WebAssembly `moonwater-abi-v2` entry point for `moonwater.vcf-normalize`.
//!
//! All scientific logic lives in `moonwater-vcf-normalize` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_vcf_normalize::{normalize_vcf, parse_config, Error, Limits};
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v2, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_REFERENCE_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_vcf_normalize(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut reference: Option<&[u8]> = None;
    let mut variants: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "reference" => {
                if reference.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `reference`"));
                }
            }
            "variants" => {
                if variants.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `variants`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.vcf-normalize (expected `reference` and `variants`)"
                )));
            }
        }
    }

    let reference_bytes = reference.ok_or_else(|| {
        AbiError::config("missing required input port `reference` for moonwater.vcf-normalize")
    })?;
    let variants_bytes = variants.ok_or_else(|| {
        AbiError::config("missing required input port `variants` for moonwater.vcf-normalize")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORD_BYTES,
        WASM_MAX_REFERENCE_BYTES,
        WASM_MAX_RECORDS,
    );
    let mut output = Vec::new();
    normalize_vcf(
        variants_bytes,
        reference_bytes,
        &mut output,
        &config,
        &limits,
    )
    .map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::Overflow => AbiError::limit("overflow", err.to_string()),
        Error::TooManyReferenceContigs { .. } => {
            AbiError::limit("too_many_records", err.to_string())
        }
        Error::ReferenceTooLarge { .. } => AbiError::limit("reference_too_large", err.to_string()),
        Error::EmptyReference => AbiError::input("empty_reference", err.to_string(), None, None),
        Error::InvalidRefChrom { record } => {
            AbiError::input("invalid_chrom", err.to_string(), None, Some(record))
        }
        Error::DuplicateChrom { record, .. } => {
            AbiError::input("duplicate_chrom", err.to_string(), None, Some(record))
        }
        Error::ChromNamingMismatch { .. } => {
            AbiError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        Error::UnknownChrom { line, record, .. } => {
            AbiError::input("unknown_chrom", err.to_string(), Some(line), Some(record))
        }
        Error::CoordinateOutOfBounds { line, record, .. } => AbiError::input(
            "coordinate_out_of_bounds",
            err.to_string(),
            Some(line),
            Some(record),
        ),
        Error::RefMismatch { line, record, .. } => {
            AbiError::input("ref_mismatch", err.to_string(), Some(line), Some(record))
        }
        Error::Fai(source) => {
            if source.is_limit() {
                AbiError::limit("limit_exceeded", format!("port `reference`: {source}"))
            } else {
                AbiError::input(
                    "invalid_fai",
                    format!("port `reference`: {source}"),
                    None,
                    None,
                )
            }
        }
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
        Error::SeqIo(source) => match source.kind() {
            SeqIoErrorKind::RecordTooLarge { .. } => {
                AbiError::limit("record_too_large", format!("port `reference`: {source}"))
            }
            kind => AbiError::input(
                seqio_kind_name(kind),
                format!("port `reference`: {source}"),
                source.line(),
                source.record_index(),
            ),
        },
        Error::VcfIo(source) => match source.kind() {
            VcfIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", format!("port `variants`: {source}"))
            }
            VcfIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", format!("port `variants`: {source}"))
            }
            kind => AbiError::input(
                vcfio_kind_name(kind),
                format!("port `variants`: {source}"),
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
        SeqIoErrorKind::InvalidHeader => "invalid_header",
        SeqIoErrorKind::TruncatedRecord => "truncated_record",
        SeqIoErrorKind::MissingSeparator => "missing_separator",
        SeqIoErrorKind::SeparatorMismatch => "separator_mismatch",
        SeqIoErrorKind::LengthMismatch { .. } => "length_mismatch",
        SeqIoErrorKind::RecordTooLarge { .. } => "record_too_large",
        SeqIoErrorKind::AfterError => "after_error",
        SeqIoErrorKind::Io => "io_error",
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
        VcfIoErrorKind::InvalidAlt => "invalid_alt",
        VcfIoErrorKind::InvalidQual => "invalid_qual",
        VcfIoErrorKind::InvalidFilter => "invalid_filter",
        VcfIoErrorKind::LineTooLong { .. } => "line_too_long",
        VcfIoErrorKind::TooManyRecords { .. } => "too_many_records",
        VcfIoErrorKind::AfterError => "after_error",
        VcfIoErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

export_moonwater_abi_v2!(execute_vcf_normalize);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, STATUS_CONFIG, STATUS_INPUT,
    };

    #[test]
    fn executes_left_align_skip_and_guardrails_through_abi_v2() {
        let reference = b">chr1 synthetic\nAAAAACGTACGTAAAACCCC\n";
        let vcf = b"##fileformat=VCFv4.2\n\
                    #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                    chr1\t14\tdel1\tAAAC\tAC\t80\tPASS\t.\n\
                    chr1\t6\tbad\tG\tT\t50\tPASS\t.\n";

        let env = encode_multi_inputs(&[
            ("variants", vcf.as_slice()),
            ("reference", reference.as_slice()),
        ])
        .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        // Default refMismatchPolicy=reject fails closed with ref_mismatch
        let err = execute_vcf_normalize(
            &decoded,
            br#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"reject"}"#,
        )
        .unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "ref_mismatch");
        assert_eq!(err.line, Some(4));
        assert_eq!(err.record, Some(1));

        // refMismatchPolicy=skip drops mismatched record and normalizes valid record
        let out = execute_vcf_normalize(
            &decoded,
            br#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"skip"}"#,
        )
        .unwrap();
        assert_eq!(
            out,
            b"##fileformat=VCFv4.2\n\
              #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
              chr1\t12\tdel1\tTAA\tT\t80\tPASS\t.\n"
        );

        // Silent chromosome mismatch fails closed
        let mismatch_vcf =
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n1\t6\t.\tC\tT\t50\tPASS\t.\n";
        let mm = execute_vcf_normalize(
            &[
                ("reference", reference.as_slice()),
                ("variants", mismatch_vcf.as_slice()),
            ],
            br#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"reject"}"#,
        )
        .unwrap_err();
        assert_eq!(mm.status, STATUS_INPUT);
        assert_eq!(mm.kind, "chrom_naming_mismatch");
    }

    #[test]
    fn rejects_missing_ports_and_bad_config() {
        let reference = b">chr1\nACGT\n";
        let cfg = br#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"reject"}"#;
        assert_eq!(
            execute_vcf_normalize(&[("reference", reference.as_slice())], cfg)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_vcf_normalize(
                &[
                    ("reference", reference.as_slice()),
                    (
                        "variants",
                        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
                            .as_slice()
                    ),
                ],
                br#"{"refMismatchPolicy":"reject"}"#,
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
    }
}
