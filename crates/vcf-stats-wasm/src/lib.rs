//! WebAssembly `moonwater-abi-v1` and `moonwater-stream-v1` entry points for
//! `moonwater.vcf-stats`.
//!
//! All scientific logic lives in `moonwater-vcf-stats` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_vcf_stats::{
    compute_vcf_stats, parse_config, Error, Limits, VcfStats, VcfStatsStream,
};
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

pub fn execute_vcf_stats(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let stats = compute_vcf_stats(input, &config, &limits).map_err(map_error)?;
    Ok(stats.to_canonical_json())
}

struct VcfStatsStreamSession {
    stream: Option<VcfStatsStream>,
    finished: Option<VcfStats>,
}

impl StreamSession for VcfStatsStreamSession {
    fn push(&mut self, _port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("streaming port `variants` already ended"))?;
        stream.push(chunk).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, _port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming port `variants` already ended"))?;
        let stats = stream.finish().map_err(map_error)?;
        self.finished = Some(stats);
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stats = self
            .finished
            .ok_or_else(|| AbiError::config("streaming port `variants` has not reached EOF"))?;
        out.extend_from_slice(&stats.to_canonical_json());
        Ok(())
    }
}

pub fn begin_vcf_stats_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    Ok(Box::new(VcfStatsStreamSession {
        stream: Some(VcfStatsStream::new(&config, &limits)),
        finished: None,
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::Overflow => AbiError::limit("overflow", err.to_string()),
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

export_moonwater_abi_v1!(execute_vcf_stats);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_vcf_stats_stream);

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
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_vcf_stats_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for chunk in input.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"variants", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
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
        Ok(out)
    }

    #[test]
    fn summarizes_vcf_to_canonical_json() {
        let input = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n";
        let out = execute_vcf_stats(input, b"{}").unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"chromCount":1,"chromosomes":[{"chrom":"chr1","indelCount":0,"mnpCount":0,"multiallelicCount":0,"otherCount":0,"passCount":1,"recordCount":1,"snpCount":1,"tsCount":1,"tvCount":0}],"indelCount":0,"mnpCount":0,"multiallelicCount":0,"otherCount":0,"passCount":1,"recordCount":1,"sampleCount":1,"snpCount":1,"tsCount":1,"tvCount":0}"#
        );
    }

    #[test]
    fn rejects_invalid_config_and_malformed_vcf() {
        assert_eq!(
            execute_vcf_stats(
                b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
                br#"{"passOnly":true}"#,
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_vcf_stats(
                b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t0\t.\tA\tG\t.\tPASS\t.\n",
                b"{}",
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
    fn stream_parity_across_chunk_sizes_and_header_only() {
        let input = b"##fileformat=VCFv4.2\r\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\tS2\r\n\
                      chr2\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\t1/1\r\n\
                      chr1\t20\t.\tC\tA,CT\t40\tLowQual\t.\tGT\t1/2\t0/0";
        let single = execute_vcf_stats(input, b"{}").unwrap();
        assert_eq!(run_stream(input, b"{}", b"{}", 1).unwrap(), single);
        assert_eq!(run_stream(input, b"{}", b"{}", 13).unwrap(), single);
        assert_eq!(run_stream(input, b"{}", b"{}", 65536).unwrap(), single);

        let header_only =
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1";
        let single_hdr = execute_vcf_stats(header_only, b"{}").unwrap();
        assert_eq!(
            run_stream(header_only, b"{}", b"{}", 13).unwrap(),
            single_hdr
        );
        assert_eq!(
            run_stream(header_only, b"{}", b"{}", 65536).unwrap(),
            single_hdr
        );
    }

    #[test]
    fn stream_error_and_limit_parity() {
        let cases: &[&[u8]] = &[
            b"",
            b"##fileformat=VCFv4.2\nchr1\t10\t.\tA\tG\t.\tPASS\t.\n",
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t0\t.\tA\tG\t.\tPASS\t.\n",
        ];
        for &bad in cases {
            let single_err = execute_vcf_stats(bad, b"{}").unwrap_err();
            let (st, body) = run_stream(bad, b"{}", b"{}", 13).unwrap_err();
            assert_eq!(st, single_err.status);
            assert_eq!(body.as_bytes(), single_err.to_canonical_json());
        }

        let (st, body) = run_stream(
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t50\tPASS\t.\n",
            b"{}",
            br#"{"maxLineBytes":30}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"line_too_long""#));

        let (st, body) = run_stream(
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t10\t.\tA\tG\t50\tPASS\t.\nchr1\t20\t.\tC\tT\t50\tPASS\t.\n",
            b"{}",
            br#"{"maxRecords":1}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#));

        let gz_magic = &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
        let single_gz = execute_vcf_stats(gz_magic, b"{}").unwrap_err();
        let (st, body) = run_stream(gz_magic, b"{}", b"{}", 1).unwrap_err();
        assert_eq!(st, single_gz.status);
        assert_eq!(body.as_bytes(), single_gz.to_canonical_json());
    }
}
