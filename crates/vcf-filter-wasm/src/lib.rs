//! WebAssembly `moonwater-abi-v1` entry point for `moonwater.vcf-filter`.
//!
//! All scientific logic lives in `moonwater-vcf-filter` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_vcf_filter::{filter_vcf, parse_config, Error, Limits};
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v1, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_vcf_filter(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    filter_vcf(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidQual { line, record, .. } => {
            AbiError::input("invalid_qual", err.to_string(), Some(line), Some(record))
        }
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
        Error::VcfIo(vcf_err) => match vcf_err.kind() {
            VcfIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", vcf_err.to_string())
            }
            VcfIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", vcf_err.to_string())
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

export_moonwater_abi_v1!(execute_vcf_filter);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{STATUS_CONFIG, STATUS_INPUT};

    #[test]
    fn filters_vcf_preserving_header_and_exact_qual_threshold() {
        let input = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                      chr1\t10\trs1\tA\tG\t3e1\tPASS\t.\n\
                      chr1\t20\trs2\tC\tT\t29.9999999999999999\tPASS\t.\n";
        let cfg = br#"{"biallelicOnly":true,"chrom":"","minQual":30,"missingQualPolicy":"drop","passOnly":true,"variantType":"snp"}"#;
        let out = execute_vcf_filter(input, cfg).unwrap();
        assert_eq!(
            out,
            b"##fileformat=VCFv4.2\n\
              #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
              chr1\t10\trs1\tA\tG\t3e1\tPASS\t.\n"
        );
    }

    #[test]
    fn rejects_invalid_config_and_invalid_qual() {
        assert_eq!(
            execute_vcf_filter(
                b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
                b"{}",
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        let default_cfg = br#"{"biallelicOnly":false,"chrom":"","minQual":0,"missingQualPolicy":"keep","passOnly":false,"variantType":"all"}"#;
        assert_eq!(
            execute_vcf_filter(
                b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t-1\tPASS\t.\n",
                default_cfg,
            )
            .unwrap_err()
            .status,
            STATUS_INPUT
        );
    }
}
