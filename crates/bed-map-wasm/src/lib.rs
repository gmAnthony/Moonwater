//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.bed-map`.
//!
//! All scientific logic lives in `moonwater-bed-map` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bed_map::{map_intervals, parse_config, BedMapStream, Error, Limits};
use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for legacy whole-buffer browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
///
/// The smaller BED `targets` port is ingested and indexed first so multi-GB BED
/// `values` can stream line-by-line updating per-target accumulators in
/// `O(num_targets)` RAM.
pub const STREAM_PORT_ORDER: &[&str] = &["targets", "values"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_bed_map(inputs: &[(&str, &[u8])], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let mut targets: Option<&[u8]> = None;
    let mut values: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "targets" => {
                if targets.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `targets`"));
                }
            }
            "values" => {
                if values.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `values`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bed-map (expected `targets` and `values`)"
                )));
            }
        }
    }

    let targets_bytes = targets.ok_or_else(|| {
        AbiError::config("missing required input port `targets` for moonwater.bed-map")
    })?;
    let values_bytes = values.ok_or_else(|| {
        AbiError::config("missing required input port `values` for moonwater.bed-map")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_LINE_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    map_intervals(targets_bytes, values_bytes, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

struct BedMapStreamSession {
    stream: BedMapStream,
}

impl StreamSession for BedMapStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "targets" => self.stream.push_targets(chunk).map_err(map_error)?,
            "values" => self.stream.push_values(chunk).map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.bed-map"
                )));
            }
        }
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "targets" => self.stream.end_targets().map_err(map_error)?,
            "values" => self.stream.end_values().map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.bed-map"
                )));
            }
        }
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        self.stream.finish(out).map_err(map_error)?;
        Ok(())
    }
}

pub fn begin_bed_map_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    let stream = BedMapStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(BedMapStreamSession { stream }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidValueColumn { line, record, .. } => AbiError::input(
            "invalid_value_column",
            err.to_string(),
            Some(line),
            Some(record),
        ),
        Error::InvalidNumericValue { line, record, .. } => AbiError::input(
            "invalid_numeric_value",
            err.to_string(),
            Some(line),
            Some(record),
        ),
        Error::ChromNamingMismatch { .. } => {
            AbiError::input("chrom_naming_mismatch", err.to_string(), None, None)
        }
        Error::Overflow => AbiError::limit("overflow", err.to_string()),
        Error::Io(io_err) => AbiError::input("io_error", io_err.to_string(), None, None),
        Error::BedIo { port, source } => match source.kind() {
            BedIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", format!("port `{port}`: {source}"))
            }
            BedIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", format!("port `{port}`: {source}"))
            }
            kind => AbiError::input(
                bedio_kind_name(kind),
                format!("port `{port}`: {source}"),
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

export_moonwater_abi_v2!(execute_bed_map);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bed_map_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_port_order_abi, stream_push_slice,
        STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT, STATUS_OK,
    };

    fn run_stream(
        targets: &[u8],
        values: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_bed_map_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for chunk in targets.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"targets", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"targets");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        out.extend_from_slice(&output_bytes());
        for chunk in values.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"values", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"values");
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
    fn executes_mean_and_threshold_call_through_abi_v2() {
        let targets = b"chr1\t10\t30\tp1\nchr1\t50\t70\tp2\n";
        let values = b"chr1\t12\t13\t0.25\nchr1\t20\t21\t0.75\n";

        let env = encode_multi_inputs(&[
            ("values", values.as_slice()),
            ("targets", targets.as_slice()),
        ])
        .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out_mean = execute_bed_map(&decoded, b"{}").unwrap();
        assert_eq!(
            out_mean,
            b"chr1\t10\t30\tp1\t0.500000\nchr1\t50\t70\tp2\t.\n"
        );

        let out_thresh = execute_bed_map(
            &decoded,
            br#"{"operation":"threshold_call","callThreshold":"0.5","dropEmpty":true}"#,
        )
        .unwrap();
        assert_eq!(out_thresh, b"chr1\t10\t30\tp1\t1\n");
    }

    #[test]
    fn rejects_invalid_numeric_chrom_mismatch_missing_ports_and_bad_config() {
        assert_eq!(
            execute_bed_map(&[("targets", b"chr1\t0\t10\n")], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_map(
                &[
                    ("targets", b"chr1\t0\t10\n"),
                    ("values", b"chr1\t0\t10\t1\n")
                ],
                br#"{"valueColumn":3}"#,
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );

        let num_err = execute_bed_map(
            &[
                ("targets", b"chr1\t0\t10\n".as_slice()),
                ("values", b"chr1\t0\t10\tbad\n".as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(num_err.status, STATUS_INPUT);
        assert_eq!(num_err.kind, "invalid_numeric_value");
        assert_eq!(num_err.line, Some(1));
        assert_eq!(num_err.record, Some(0));

        let mm_err = execute_bed_map(
            &[
                ("targets", b"1\t0\t10\n".as_slice()),
                ("values", b"chr1\t0\t10\t0.5\n".as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(mm_err.status, STATUS_INPUT);
        assert_eq!(mm_err.kind, "chrom_naming_mismatch");
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["targets","values"]"#);
    }

    #[test]
    fn stream_parity_across_all_operations_and_chunk_sizes() {
        let targets = b"# targets\r\n\
                        chr2\t0\t100\tuncov\r\n\
                        chr1\t10\t30\tp1\r\n\
                        chr1\t20\t40\tp2\n\
                        chr1\t50\t70\tp3";
        let values = b"track name=v\r\n\
                       chr1\t12\t13\t0.25\t10\r\n\
                       chr1\t20\t21\t0.75\t20\r\n\
                       chr1\t25\t26\t0.5\t30\n\
                       chr1\t30\t35\t-0.125\t40";

        let configs: &[(&str, &[u8])] = &[
            ("count", br#"{"operation":"count"}"#),
            ("sum", br#"{"operation":"sum"}"#),
            ("mean", br#"{"operation":"mean"}"#),
            ("median", br#"{"operation":"median"}"#),
            ("min", br#"{"operation":"min"}"#),
            ("max", br#"{"operation":"max"}"#),
            (
                "threshold_call",
                br#"{"operation":"threshold_call","callThreshold":"0.5","dropEmpty":false}"#,
            ),
            (
                "threshold_call_drop_col5",
                br#"{"operation":"threshold_call","valueColumn":5,"callThreshold":"25","dropEmpty":true}"#,
            ),
            (
                "mean_custom_empty",
                br#"{"operation":"mean","emptyValue":"NA","dropEmpty":false}"#,
            ),
        ];

        for &(label, cfg) in configs {
            let expected =
                execute_bed_map(&[("targets", targets), ("values", values)], cfg).expect(label);
            let out_13 = run_stream(targets, values, cfg, b"{}", 13).expect(label);
            let out_64k = run_stream(targets, values, cfg, b"{}", 65536).expect(label);
            assert_eq!(out_13, expected, "{label}: 13B mismatch");
            assert_eq!(out_64k, expected, "{label}: 64KiB mismatch");
            if label == "mean" {
                let out_1 = run_stream(targets, values, cfg, b"{}", 1).expect(label);
                assert_eq!(out_1, expected, "{label}: 1B mismatch");
            }
        }

        // Empty targets & empty values
        for &(label, t, v) in &[
            ("empty_targets", &b""[..], &values[..]),
            ("empty_values", &targets[..], &b"# none\n"[..]),
            ("both_empty", &b""[..], &b""[..]),
        ] {
            let expected = execute_bed_map(&[("targets", t), ("values", v)], b"{}").expect(label);
            assert_eq!(run_stream(t, v, b"{}", b"{}", 13).unwrap(), expected);
            assert_eq!(run_stream(t, v, b"{}", b"{}", 65536).unwrap(), expected);
        }
    }

    #[test]
    fn stream_error_chrom_mismatch_and_limit_parity() {
        // Chrom mismatch parity (exact canonical JSON including lexicographic tie-breaking)
        let t_mm = b"2\t0\t10\n1\t0\t10\n";
        let v_mm = b"chr2\t0\t10\t0.5\nchr1\t0\t10\t0.5\n";
        let single_mm = execute_bed_map(
            &[("targets", t_mm.as_slice()), ("values", v_mm.as_slice())],
            b"{}",
        )
        .unwrap_err();
        for chunk in [13, 65536] {
            let (st, body) = run_stream(t_mm, v_mm, b"{}", b"{}", chunk).unwrap_err();
            assert_eq!(st, STATUS_INPUT);
            assert_eq!(body.as_bytes(), single_mm.to_canonical_json());
        }

        // Ignore chrom mismatch succeeds identically
        let ignored = execute_bed_map(
            &[("targets", t_mm.as_slice()), ("values", v_mm.as_slice())],
            br#"{"chromMismatchPolicy":"ignore"}"#,
        )
        .unwrap();
        assert_eq!(
            run_stream(
                t_mm,
                v_mm,
                br#"{"chromMismatchPolicy":"ignore"}"#,
                b"{}",
                13
            )
            .unwrap(),
            ignored
        );

        // Invalid numeric value in values -> STATUS_INPUT with exact line & record
        let bad_num = b"chr1\t0\t10\t0.5\nchr1\t10\t20\tbad\n";
        let single_num = execute_bed_map(
            &[
                ("targets", b"chr1\t0\t30\n".as_slice()),
                ("values", bad_num.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        let (st, body) = run_stream(b"chr1\t0\t30\n", bad_num, b"{}", b"{}", 13).unwrap_err();
        assert_eq!(st, single_num.status);
        assert_eq!(body.as_bytes(), single_num.to_canonical_json());

        // Compressed input on values -> STATUS_INPUT
        let gz = &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
        let single_gz = execute_bed_map(
            &[("targets", b"chr1\t0\t10\n".as_slice()), ("values", gz)],
            b"{}",
        )
        .unwrap_err();
        let (st, body) = run_stream(b"chr1\t0\t10\n", gz, b"{}", b"{}", 1).unwrap_err();
        assert_eq!(st, single_gz.status);
        assert_eq!(body.as_bytes(), single_gz.to_canonical_json());

        // Invalid config -> STATUS_CONFIG
        let (st, _) = run_stream(
            b"chr1\t0\t10\n",
            b"chr1\t0\t10\t1\n",
            br#"{"valueColumn":3}"#,
            b"{}",
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_CONFIG);

        // Out-of-order port (`values` before `targets`) -> STATUS_CONFIG
        assert_eq!(
            stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_bed_map_stream),
            STATUS_OK
        );
        assert_eq!(
            stream_push_slice(b"values", b"chr1\t0\t10\t1\n"),
            STATUS_CONFIG
        );

        // maxLineBytes on values -> STATUS_LIMIT
        let (st, body) = run_stream(
            b"chr1\t0\t10\n",
            b"chr1\t0\t10\t0.12345678901234567890\n",
            b"{}",
            br#"{"maxLineBytes":15}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"line_too_long""#), "{body}");

        // maxRecords on values -> STATUS_LIMIT
        let (st, body) = run_stream(
            b"chr1\t0\t10\n",
            b"chr1\t0\t5\t1\nchr1\t5\t10\t2\n",
            b"{}",
            br#"{"maxRecords":1}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");

        // maxRecords on targets -> STATUS_LIMIT
        let (st, body) = run_stream(
            b"chr1\t0\t10\nchr1\t10\t20\n",
            b"chr1\t0\t5\t1\n",
            b"{}",
            br#"{"maxRecords":1}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");
    }
}
