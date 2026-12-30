//! WebAssembly `moonwater-abi-v1` and `moonwater-stream-v1` entry points for
//! `moonwater.bed-sample`.
//!
//! All scientific logic lives in `moonwater-bed-sample` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bed_sample::{parse_config, sample_intervals, BedSampleStream, Error, Limits};
use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for legacy whole-buffer browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["intervals"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_bed_sample(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    sample_intervals(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

struct BedSampleStreamSession {
    stream: BedSampleStream,
}

impl StreamSession for BedSampleStreamSession {
    fn push(&mut self, _port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        self.stream.push(chunk).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, _port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        self.stream.end_intervals().map_err(map_error)?;
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        self.stream.finish(out).map_err(map_error)?;
        Ok(())
    }
}

pub fn begin_bed_sample_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    Ok(Box::new(BedSampleStreamSession {
        stream: BedSampleStream::new(config, &limits),
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InsufficientRecords { .. } => {
            AbiError::input("insufficient_records", err.to_string(), None, None)
        }
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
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

export_moonwater_abi_v1!(execute_bed_sample);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bed_sample_stream);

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
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_bed_sample_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for chunk in input.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"intervals", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"intervals");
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
    fn samples_bed5_deterministically_through_abi_v1() {
        let input = b"\
# comment
chr1\t100\t200\tGAIN\tP001
chr1\t300\t450\tNEUTRAL\tP002
chr2\t50\t125\tLOSS\tP003
chr2\t500\t600\tNEUTRAL\tP004
";
        let cfg = br#"{"order":"input","sampleSize":2,"seed":42,"whenFewer":"keep_all"}"#;
        let out_a = execute_bed_sample(input, cfg).unwrap();
        let out_b = execute_bed_sample(input, cfg).unwrap();
        assert_eq!(out_a, out_b);
        assert_eq!(out_a.iter().filter(|&&b| b == b'\n').count(), 2);
    }

    #[test]
    fn rejects_invalid_config_insufficient_records_and_malformed_bed() {
        assert_eq!(
            execute_bed_sample(b"chr1\t0\t10\n", b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_sample(b"chr1\t0\t10\n", br#"{"sampleSize":-1,"seed":1}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        let ins = execute_bed_sample(
            b"chr1\t0\t10\n",
            br#"{"sampleSize":3,"seed":42,"whenFewer":"reject"}"#,
        )
        .unwrap_err();
        assert_eq!(ins.status, STATUS_INPUT);
        assert_eq!(ins.kind, "insufficient_records");

        let bad =
            execute_bed_sample(b"chr1\t20\t10\n", br#"{"sampleSize":0,"seed":42}"#).unwrap_err();
        assert_eq!(bad.status, STATUS_INPUT);
        assert_eq!(bad.kind, "empty_or_inverted_interval");
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["intervals"]"#);
    }

    #[test]
    fn stream_parity_across_orders_sizes_and_chunk_boundaries() {
        let bed = b"# comment\r\n\
                    track name=demo\r\n\
                    chr1\t100\t200\tGAIN\tP001\r\n\
                    chr1\t300\t450\tNEUTRAL\tP002\r\n\
                    chr2\t50\t125\tLOSS\tP003\n\
                    chr2\t500\t600\tNEUTRAL\tP004\n\
                    chr3\t10\t20\tGAIN\tP005\n\
                    chr4\t30\t40\tLOSS\tP006";

        let configs: &[(&str, &[u8])] = &[
            (
                "order_input",
                br#"{"order":"input","sampleSize":3,"seed":42,"whenFewer":"keep_all"}"#,
            ),
            (
                "order_shuffled",
                br#"{"order":"shuffled","sampleSize":3,"seed":42,"whenFewer":"keep_all"}"#,
            ),
            (
                "shuffle_all",
                br#"{"order":"shuffled","sampleSize":10,"seed":999,"whenFewer":"keep_all"}"#,
            ),
            (
                "sample_zero",
                br#"{"order":"input","sampleSize":0,"seed":0,"whenFewer":"reject"}"#,
            ),
        ];

        for &(label, cfg) in configs {
            let expected = execute_bed_sample(bed, cfg).expect(label);
            let out_13 = run_stream(bed, cfg, b"{}", 13).expect(label);
            let out_64k = run_stream(bed, cfg, b"{}", 65536).expect(label);
            assert_eq!(out_13, expected, "{label}: 13B mismatch");
            assert_eq!(out_64k, expected, "{label}: 64KiB mismatch");
            if label == "order_shuffled" {
                let out_1 = run_stream(bed, cfg, b"{}", 1).expect(label);
                assert_eq!(out_1, expected, "{label}: 1B mismatch");
            }
        }

        // Empty input with keep_all
        let empty_cfg = br#"{"order":"input","sampleSize":3,"seed":42,"whenFewer":"keep_all"}"#;
        let expected_empty = execute_bed_sample(b"", empty_cfg).unwrap();
        assert_eq!(
            run_stream(b"", empty_cfg, b"{}", 13).unwrap(),
            expected_empty
        );
    }

    #[test]
    fn stream_error_and_limit_parity() {
        // Insufficient records under whenFewer=reject
        let ins_cfg = br#"{"sampleSize":3,"seed":42,"whenFewer":"reject"}"#;
        let short_bed = b"chr1\t0\t10\nchr1\t20\t30\n";
        let single_ins = execute_bed_sample(short_bed, ins_cfg).unwrap_err();
        let (st, body) = run_stream(short_bed, ins_cfg, b"{}", 13).unwrap_err();
        assert_eq!(st, single_ins.status);
        assert_eq!(body.as_bytes(), single_ins.to_canonical_json());

        // Malformed BED even when sampleSize == 0
        let zero_cfg = br#"{"sampleSize":0,"seed":42}"#;
        let bad_bed = b"chr1\t0\t10\nchr1\t20\t10\n";
        let single_bad = execute_bed_sample(bad_bed, zero_cfg).unwrap_err();
        let (st, body) = run_stream(bad_bed, zero_cfg, b"{}", 13).unwrap_err();
        assert_eq!(st, single_bad.status);
        assert_eq!(body.as_bytes(), single_bad.to_canonical_json());

        // Compressed input rejected at byte 0
        let gz = &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
        let single_gz = execute_bed_sample(gz, zero_cfg).unwrap_err();
        let (st, body) = run_stream(gz, zero_cfg, b"{}", 1).unwrap_err();
        assert_eq!(st, single_gz.status);
        assert_eq!(body.as_bytes(), single_gz.to_canonical_json());

        // Invalid config -> STATUS_CONFIG
        let (st, _) = run_stream(short_bed, b"{}", b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_CONFIG);

        // maxLineBytes -> STATUS_LIMIT
        let (st, body) = run_stream(
            b"chr1\t0\t10\tvery_long_annotation_payload\n",
            zero_cfg,
            br#"{"maxLineBytes":15}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"line_too_long""#), "{body}");

        // maxRecords -> STATUS_LIMIT
        let (st, body) = run_stream(short_bed, zero_cfg, br#"{"maxRecords":1}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");
    }
}
