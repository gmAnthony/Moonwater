//! WebAssembly `moonwater-abi-v2` entry point for `moonwater.vcf-bed-intersect`.
//!
//! All scientific logic lives in `moonwater-vcf-bed-intersect` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_vcf_bed_intersect::{intersect_vcf_bed, parse_config, Error, Limits};
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;
use moonwater_wasm_abi::{export_moonwater_abi_v2, AbiError};

/// Defensive execution limits for browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

pub fn execute_vcf_bed_intersect(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut regions: Option<&[u8]> = None;
    let mut variants: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "regions" => {
                if regions.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `regions`"));
                }
            }
            "variants" => {
                if variants.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `variants`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.vcf-bed-intersect (expected `regions` and `variants`)"
                )));
            }
        }
    }

    let regions_bytes = regions.ok_or_else(|| {
        AbiError::config("missing required input port `regions` for moonwater.vcf-bed-intersect")
    })?;
    let variants_bytes = variants.ok_or_else(|| {
        AbiError::config("missing required input port `variants` for moonwater.vcf-bed-intersect")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    intersect_vcf_bed(variants_bytes, regions_bytes, &mut output, &config, &limits)
        .map_err(map_error)?;
    Ok(output)
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::Overflow => AbiError::limit("overflow", err.to_string()),
        Error::ChromNamingMismatch { .. } => {
            AbiError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
        Error::BedIo(source) => match source.kind() {
            BedIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", format!("port `regions`: {source}"))
            }
            BedIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", format!("port `regions`: {source}"))
            }
            kind => AbiError::input(
                bedio_kind_name(kind),
                format!("port `regions`: {source}"),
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

export_moonwater_abi_v2!(execute_vcf_bed_intersect);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, STATUS_CONFIG, STATUS_INPUT,
    };

    #[test]
    fn executes_keep_exclude_and_mismatch_guardrail_through_abi_v2() {
        let bed = b"chr1\t11\t20\n";
        let vcf = b"##fileformat=VCFv4.2\n\
                    #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                    chr1\t10\tdel3\tATG\tA\t90\tPASS\t.\n\
                    chr1\t11\tadj\tC\tT\t80\tPASS\t.\n";

        let env = encode_multi_inputs(&[("variants", vcf.as_slice()), ("regions", bed.as_slice())])
            .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out_keep = execute_vcf_bed_intersect(
            &decoded,
            br#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
        )
        .unwrap();
        assert_eq!(
            out_keep,
            b"##fileformat=VCFv4.2\n\
              #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
              chr1\t10\tdel3\tATG\tA\t90\tPASS\t.\n"
        );

        let out_excl = execute_vcf_bed_intersect(
            &decoded,
            br#"{"chromMismatchPolicy":"reject","mode":"exclude"}"#,
        )
        .unwrap();
        assert_eq!(
            out_excl,
            b"##fileformat=VCFv4.2\n\
              #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
              chr1\t11\tadj\tC\tT\t80\tPASS\t.\n"
        );

        // Silent chromosome mismatch rejected with STATUS_INPUT and kind "chrom_naming_mismatch".
        let bad_bed = b"1\t11\t20\n";
        let mismatch_err = execute_vcf_bed_intersect(
            &[
                ("regions", bad_bed.as_slice()),
                ("variants", vcf.as_slice()),
            ],
            br#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
        )
        .unwrap_err();
        assert_eq!(mismatch_err.status, STATUS_INPUT);
        assert_eq!(mismatch_err.kind, "chrom_naming_mismatch");

        // Explicit ignore succeeds with header-only output.
        let ignored = execute_vcf_bed_intersect(
            &[
                ("regions", bad_bed.as_slice()),
                ("variants", vcf.as_slice()),
            ],
            br#"{"chromMismatchPolicy":"ignore","mode":"keep"}"#,
        )
        .unwrap();
        assert_eq!(
            ignored,
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        );
    }

    #[test]
    fn rejects_missing_unknown_ports_bad_config_and_malformed_inputs() {
        let vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";
        let bed = b"chr1\t0\t10\n";
        let cfg = br#"{"chromMismatchPolicy":"reject","mode":"keep"}"#;

        assert_eq!(
            execute_vcf_bed_intersect(&[("regions", bed.as_slice())], cfg)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_vcf_bed_intersect(
                &[
                    ("regions", bed.as_slice()),
                    ("variants", vcf.as_slice()),
                    ("extra", b"".as_slice())
                ],
                cfg
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_vcf_bed_intersect(
                &[("regions", bed.as_slice()), ("variants", vcf.as_slice())],
                br#"{"mode":"keep"}"#
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );

        let bad_vcf = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t0\t.\tA\tG\t50\tPASS\t.\n";
        let err = execute_vcf_bed_intersect(
            &[
                ("regions", bed.as_slice()),
                ("variants", bad_vcf.as_slice()),
            ],
            cfg,
        )
        .unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "invalid_pos");
        assert_eq!(err.line, Some(3));
        assert_eq!(err.record, Some(0));
    }
}
