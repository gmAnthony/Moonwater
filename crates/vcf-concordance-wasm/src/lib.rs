//! WebAssembly `moonwater-abi-v2` entry point for `moonwater.vcf-concordance`.
//!
//! All scientific logic lives in `moonwater-vcf-concordance` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

use moonwater_vcf_concordance::{compare_vcf, parse_config, Error, Limits};
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v2, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_vcf_concordance(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut truth: Option<&[u8]> = None;
    let mut query: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "truth" => {
                if truth.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `truth`"));
                }
            }
            "query" => {
                if query.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `query`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.vcf-concordance (expected `truth` and `query`)"
                )));
            }
        }
    }

    let truth_bytes = truth.ok_or_else(|| {
        AbiError::config("missing required input port `truth` for moonwater.vcf-concordance")
    })?;
    let query_bytes = query.ok_or_else(|| {
        AbiError::config("missing required input port `query` for moonwater.vcf-concordance")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let report = compare_vcf(truth_bytes, query_bytes, &config, &limits).map_err(map_error)?;
    Ok(report.to_canonical_json_line())
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::Overflow => AbiError::limit("overflow", err.to_string()),
        Error::ChromNamingMismatch { .. } => {
            AbiError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        Error::MissingSample { .. } => {
            AbiError::input("missing_sample", err.to_string(), None, None)
        }
        Error::VcfIo { port, source } => match source.kind() {
            VcfIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", format!("port `{port}`: {source}"))
            }
            VcfIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", format!("port `{port}`: {source}"))
            }
            kind => AbiError::input(
                vcfio_kind_name(kind),
                format!("port `{port}`: {source}"),
                source.line(),
                source.record_index(),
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

export_moonwater_abi_v2!(execute_vcf_concordance);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, STATUS_CONFIG, STATUS_INPUT,
    };

    #[test]
    fn executes_concordance_and_guardrails_through_abi_v2() {
        let truth = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n\
                      chr1\t20\t.\tC\tT\t50\tPASS\t.\tGT\t1/1\n";
        let query = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t1/0\n\
                      chr1\t30\t.\tG\tA\t50\tPASS\t.\tGT\t0/1\n";

        let env = encode_multi_inputs(&[("truth", truth.as_slice()), ("query", query.as_slice())])
            .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out = execute_vcf_concordance(&decoded, b"{}").unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            "{\"byChrom\":[{\"chrom\":\"chr1\",\"falseNegatives\":1,\"falsePositives\":1,\"truePositives\":1}],\"f1\":0.500000,\"falseNegatives\":1,\"falsePositives\":1,\"genotypeStats\":{\"compared\":1,\"concordanceRate\":1.000000,\"concordant\":1,\"discordant\":0,\"missing\":0},\"matchMode\":\"exact_allele\",\"precision\":0.500000,\"queryCount\":2,\"recall\":0.500000,\"truePositives\":1,\"truthCount\":2}\n"
        );

        // Silent chromosome mismatch fails closed with STATUS_INPUT and kind "chrom_naming_mismatch".
        let no_chr_query = b"##fileformat=VCFv4.2\n\
                             #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                             1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n";
        let mismatch_err = execute_vcf_concordance(
            &[
                ("query", no_chr_query.as_slice()),
                ("truth", truth.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(mismatch_err.status, STATUS_INPUT);
        assert_eq!(mismatch_err.kind, "chrom_naming_mismatch");

        // Missing sample fails closed with STATUS_INPUT and kind "missing_sample".
        let sites_only = b"##fileformat=VCFv4.2\n\
                           #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                           chr1\t10\t.\tA\tG\t50\tPASS\t.\n";
        let sample_err = execute_vcf_concordance(
            &[
                ("query", sites_only.as_slice()),
                ("truth", truth.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(sample_err.status, STATUS_INPUT);
        assert_eq!(sample_err.kind, "missing_sample");
    }

    #[test]
    fn rejects_missing_or_unknown_ports_and_bad_config() {
        let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";
        assert_eq!(
            execute_vcf_concordance(&[("truth", vcf.as_slice())], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_vcf_concordance(
                &[
                    ("truth", vcf.as_slice()),
                    ("query", vcf.as_slice()),
                    ("extra", b"".as_slice()),
                ],
                b"{}"
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_vcf_concordance(
                &[("truth", vcf.as_slice()), ("query", vcf.as_slice())],
                br#"{"matchMode":"bogus"}"#
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
    }
}
