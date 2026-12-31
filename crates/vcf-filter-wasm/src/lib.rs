//! WebAssembly `moonwater-abi-v1` and `moonwater-stream-v1` entry points for
//! `moonwater.vcf-filter`.
//!
//! All scientific logic lives in `moonwater-vcf-filter` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_vcf_filter::{filter_vcf, parse_config, Error, Limits, VcfFilterStream};
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for whole-buffer browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["variants"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_vcf_filter(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    filter_vcf(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

struct VcfFilterStreamSession {
    stream: Option<VcfFilterStream>,
}

impl StreamSession for VcfFilterStreamSession {
    fn push(&mut self, _port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("streaming port `variants` already ended"))?;
        stream.push(chunk, out).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, _port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming port `variants` already ended"))?;
        stream.finish(out).map_err(map_error)?;
        Ok(())
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        Ok(())
    }
}

pub fn begin_vcf_filter_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    let stream = VcfFilterStream::new(config, &limits).map_err(map_error)?;
    Ok(Box::new(VcfFilterStreamSession {
        stream: Some(stream),
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidQual { line, record, .. } => {
            AbiError::input("invalid_qual", err.to_string(), Some(line), Some(record))
        }
        Error::MissingSample { .. } => {
            AbiError::input("missing_sample", err.to_string(), None, None)
        }
        Error::InvalidFormatValue { line, record, .. } => AbiError::input(
            "invalid_format_value",
            err.to_string(),
            Some(line),
            Some(record),
        ),
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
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

export_moonwater_abi_v1!(execute_vcf_filter);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_vcf_filter_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT,
        STATUS_OK,
    };

    fn run_stream(
        input: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<(Vec<u8>, usize), (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_vcf_filter_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        let mut emitted_during_push = 0usize;
        for chunk in input.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"variants", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            let chunk_out = output_bytes();
            emitted_during_push += chunk_out.len();
            out.extend_from_slice(&chunk_out);
        }
        let st = stream_end_port_slice(b"variants");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        out.extend_from_slice(&output_bytes());
        let st = stream_finish_abi();
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        out.extend_from_slice(&output_bytes());
        Ok((out, emitted_during_push))
    }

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

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["variants"]"#);
    }

    #[test]
    fn stream_incremental_output_and_chunk_parity_including_crlf_and_no_final_nl() {
        let cfg = br#"{"biallelicOnly":true,"chrom":"","minQual":30,"missingQualPolicy":"drop","passOnly":true,"variantType":"snp"}"#;
        let input = b"##fileformat=VCFv4.2\r\n\
                      ##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\r\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n\
                      chr1\t10\trs1\tA\tG\t3e1\tPASS\t.\r\n\
                      chr1\t20\trs2\tC\tT\t29.9999999999999999\tPASS\t.\n\
                      chr2\t30\trs3\tG\tA\t50\tPASS\t.";
        let single = execute_vcf_filter(input, cfg).unwrap();
        let (out_1, push_1) = run_stream(input, cfg, b"{}", 1).unwrap();
        let (out_13, push_13) = run_stream(input, cfg, b"{}", 13).unwrap();
        let (out_64k, push_64k) = run_stream(input, cfg, b"{}", 65536).unwrap();
        assert_eq!(out_1, single);
        assert_eq!(out_13, single);
        assert_eq!(out_64k, single);
        assert!(
            push_1 > 0,
            "vcf-filter must emit header/records during push (1B)"
        );
        assert!(
            push_13 > 0,
            "vcf-filter must emit header/records during push"
        );
        assert!(push_64k > 0);

        // Header-only VCF (without trailing newline)
        let header_only = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO";
        let single_hdr = execute_vcf_filter(header_only, cfg).unwrap();
        assert_eq!(
            run_stream(header_only, cfg, b"{}", 13).unwrap().0,
            single_hdr
        );
        assert_eq!(
            run_stream(header_only, cfg, b"{}", 65536).unwrap().0,
            single_hdr
        );
    }

    #[test]
    fn stream_error_and_limit_parity() {
        let default_cfg = br#"{"biallelicOnly":false,"chrom":"","minQual":0,"missingQualPolicy":"keep","passOnly":false,"variantType":"all"}"#;
        let cases: &[&[u8]] = &[
            b"",
            b"##fileformat=VCFv4.2\nchr1\t10\t.\tA\tG\t50\tPASS\t.\n",
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t0\t.\tA\tG\t50\tPASS\t.\n",
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t-1\tPASS\t.\n",
        ];
        for &bad in cases {
            let single_err = execute_vcf_filter(bad, default_cfg).unwrap_err();
            let (st, body) = run_stream(bad, default_cfg, b"{}", 13).unwrap_err();
            assert_eq!(st, single_err.status);
            assert_eq!(body.as_bytes(), single_err.to_canonical_json());
        }

        // Missing #CHROM header must emit zero bytes before failing.
        let st = stream_begin_slice(
            STREAM_PORT_ORDER,
            default_cfg,
            b"{}",
            begin_vcf_filter_stream,
        );
        assert_eq!(st, STATUS_OK);
        assert_eq!(
            stream_push_slice(b"variants", b"##fileformat=VCFv4.2\n"),
            STATUS_OK
        );
        assert!(output_bytes().is_empty());
        assert_eq!(stream_end_port_slice(b"variants"), STATUS_INPUT);

        // maxLineBytes enforcement in header and mid-body (including without newline)
        let (st, body) = run_stream(
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
            default_cfg,
            br#"{"maxLineBytes":30}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"line_too_long""#));

        let (st, body) = run_stream(
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t50\tPASS\tDP=123456789012345678901234567890",
            default_cfg,
            br#"{"maxLineBytes":48}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"line_too_long""#));

        // maxRecords enforcement
        let (st, body) = run_stream(
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t50\tPASS\t.\nchr1\t20\t.\tC\tT\t50\tPASS\t.\n",
            default_cfg,
            br#"{"maxRecords":1}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#));

        // Compressed input rejected identically at byte 0
        let gz_magic = &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
        let single_gz = execute_vcf_filter(gz_magic, default_cfg).unwrap_err();
        let (st, body) = run_stream(gz_magic, default_cfg, b"{}", 1).unwrap_err();
        assert_eq!(st, single_gz.status);
        assert_eq!(body.as_bytes(), single_gz.to_canonical_json());
    }
}
