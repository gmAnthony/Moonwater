//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.bed-nuc`.
//!
//! All scientific logic lives in `moonwater-bed-nuc` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bed_nuc::{parse_config, profile_intervals, BedNucStream, Error, Limits};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for legacy whole-buffer browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;
const WASM_MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const WASM_MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

/// Declared streaming input port order (`moonwater-stream-v1`).
///
/// The FASTA `reference` port is streamed into the case-preserving contig map
/// first (dropping raw FASTA bytes immediately) so BED3+ `intervals` can stream
/// line-by-line while preserving the contract's 0-bytes-on-error guarantee.
pub const STREAM_PORT_ORDER: &[&str] = &["reference", "intervals"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_bed_nuc(inputs: &[(&str, &[u8])], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let mut intervals: Option<&[u8]> = None;
    let mut reference: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "intervals" => {
                if intervals.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `intervals`"));
                }
            }
            "reference" => {
                if reference.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `reference`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bed-nuc (expected `intervals` and `reference`)"
                )));
            }
        }
    }

    let intervals_bytes = intervals.ok_or_else(|| {
        AbiError::config("missing required input port `intervals` for moonwater.bed-nuc")
    })?;
    let reference_bytes = reference.ok_or_else(|| {
        AbiError::config("missing required input port `reference` for moonwater.bed-nuc")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORD_BYTES,
        WASM_MAX_RECORDS,
        WASM_MAX_INPUT_BYTES,
        WASM_MAX_OUTPUT_BYTES,
    );
    let mut output = Vec::new();
    profile_intervals(
        intervals_bytes,
        reference_bytes,
        &mut output,
        &config,
        &limits,
    )
    .map_err(map_error)?;
    Ok(output)
}

struct BedNucStreamSession {
    stream: BedNucStream,
}

impl StreamSession for BedNucStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "reference" => {
                self.stream.push_reference(chunk).map_err(map_error)?;
                Ok(())
            }
            "intervals" => {
                self.stream.push_intervals(chunk, out).map_err(map_error)?;
                Ok(())
            }
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.bed-nuc"
            ))),
        }
    }

    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "reference" => {
                self.stream.end_reference().map_err(map_error)?;
                Ok(())
            }
            "intervals" => {
                self.stream.end_intervals(out).map_err(map_error)?;
                Ok(())
            }
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.bed-nuc"
            ))),
        }
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        let _report = self.stream.finish().map_err(map_error)?;
        Ok(())
    }
}

pub fn begin_bed_nuc_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_record_bytes()),
        saturate_usize(meta.effective_max_records()),
        saturate_usize(meta.effective_max_input_bytes()),
        saturate_usize(meta.effective_max_output_bytes()),
    );
    Ok(Box::new(BedNucStreamSession {
        stream: BedNucStream::new(config, limits),
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        other if other.is_limit() => AbiError::limit(other.kind_name(), other.to_string()),
        other => AbiError::input(
            other.kind_name(),
            other.to_string(),
            other.line(),
            other.record(),
        ),
    }
}

export_moonwater_abi_v2!(execute_bed_nuc);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bed_nuc_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_port_order_abi, stream_push_slice,
        STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT, STATUS_OK,
    };

    fn run_stream(
        reference: &[u8],
        intervals: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String, usize)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_bed_nuc_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap(), 0));
        }
        let mut out = Vec::new();
        for chunk in reference.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"reference", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"reference");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
        }
        out.extend_from_slice(&output_bytes());
        for chunk in intervals.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"intervals", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"intervals");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
        }
        out.extend_from_slice(&output_bytes());
        let st = stream_finish_abi();
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
        }
        out.extend_from_slice(&output_bytes());
        Ok(out)
    }

    #[test]
    fn executes_total_and_acgt_through_abi_v2() {
        let reference = b">chr1\nACGTacgtNNNN\n";
        let intervals = b"chr1\t0\t8\tr1\nchr1\t8\t12\tall_n\n";

        let env = encode_multi_inputs(&[
            ("reference", reference.as_slice()),
            ("intervals", intervals.as_slice()),
        ])
        .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out_total = execute_bed_nuc(&decoded, b"{}").unwrap();
        assert_eq!(
            out_total,
            b"chr1\t0\t8\tr1\t0.500000\t0.500000\t2\t2\t2\t2\t0\t0\t4\t8\n\
              chr1\t8\t12\tall_n\t0.000000\t0.000000\t0\t0\t0\t0\t4\t0\t0\t4\n"
        );

        let out_acgt = execute_bed_nuc(&decoded, br#"{"gcDenominator":"acgt"}"#).unwrap();
        assert_eq!(
            out_acgt,
            b"chr1\t0\t8\tr1\t0.500000\t0.500000\t2\t2\t2\t2\t0\t0\t4\t8\n\
              chr1\t8\t12\tall_n\t.\t.\t0\t0\t0\t0\t4\t0\t0\t4\n"
        );
    }

    #[test]
    fn rejects_missing_ports_bad_config_mismatch_and_oob() {
        let reference = b">chr1\nACGT\n";
        assert_eq!(
            execute_bed_nuc(&[("reference", reference.as_slice())], b"{}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bed_nuc(
                &[
                    ("intervals", b"chr1\t0\t4\n".as_slice()),
                    ("reference", reference.as_slice()),
                ],
                br#"{"gcDenominator":"bogus"}"#,
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );

        let mm = execute_bed_nuc(
            &[
                ("intervals", b"1\t0\t4\n".as_slice()),
                ("reference", reference.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(mm.status, STATUS_INPUT);
        assert_eq!(mm.kind, "chrom_naming_mismatch");

        let oob = execute_bed_nuc(
            &[
                ("intervals", b"chr1\t0\t5\n".as_slice()),
                ("reference", reference.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        assert_eq!(oob.status, STATUS_INPUT);
        assert_eq!(oob.kind, "out_of_bounds");
        assert_eq!(oob.line, Some(1));
        assert_eq!(oob.record, Some(0));
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["reference","intervals"]"#);
    }

    #[test]
    fn stream_chunk_size_invariance_across_modes_and_edge_cases() {
        let reference = b">chr1 synthetic\r\nACGTac\r\ngtNNNN\r\n>chr2\nGGGTTTuuuAAA\n";
        let intervals = b"# comment\r\ntrack name=test\r\n\r\nchr1\t0\t8\tr1\r\nchr1\t8\t12\tall_n\nchr2\t0\t12\tmixed";
        let empty_intervals = b"# only comment\n\n";

        type Case<'a> = (&'a str, &'a [u8], &'a [u8], &'a [u8]);
        let cases: &[Case<'_>] = &[
            ("total_default", reference, intervals, b"{}"),
            ("acgt", reference, intervals, br#"{"gcDenominator":"acgt"}"#),
            (
                "ignore_mismatch_valid",
                reference,
                intervals,
                br#"{"chromMismatchPolicy":"ignore","gcDenominator":"total"}"#,
            ),
            ("empty_intervals", reference, empty_intervals, b"{}"),
            ("empty_both", b"", b"", b"{}"),
        ];

        for &(label, ref_bytes, iv_bytes, cfg) in cases {
            let expected =
                execute_bed_nuc(&[("reference", ref_bytes), ("intervals", iv_bytes)], cfg)
                    .expect(label);
            for chunk_size in [1usize, 13, 65536] {
                let out = run_stream(ref_bytes, iv_bytes, cfg, b"{}", chunk_size).expect(label);
                assert_eq!(out, expected, "{label}: chunk={chunk_size} mismatch");
            }
        }
    }

    #[test]
    fn stream_error_zero_bytes_and_limit_parity() {
        let reference = b">chr1\nACGTacgtNNNN\n>chr2\nGGGGCCCC\n";
        let intervals = b"chr1\t0\t8\tr1\nchr2\t0\t8\tr2\n";

        // Chrom mismatch must emit 0 bytes across chunk sizes
        let mismatch_iv = b"1\t0\t4\n2\t0\t4\n";
        let single_mm = execute_bed_nuc(
            &[
                ("reference", reference.as_slice()),
                ("intervals", mismatch_iv.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        for chunk in [1usize, 13, 65536] {
            let (st, body, emitted) =
                run_stream(reference, mismatch_iv, b"{}", b"{}", chunk).unwrap_err();
            assert_eq!(st, STATUS_INPUT);
            assert_eq!(emitted, 0, "0 output bytes on chrom_naming_mismatch");
            assert_eq!(body.as_bytes(), single_mm.to_canonical_json());
        }

        // Mixed unknown + valid must fail with unknown_chrom and 0 bytes emitted
        let mixed_iv = b"1\t0\t4\nchr1\t0\t4\n";
        let single_mixed = execute_bed_nuc(
            &[
                ("reference", reference.as_slice()),
                ("intervals", mixed_iv.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        for chunk in [1usize, 13, 65536] {
            let (st, body, emitted) =
                run_stream(reference, mixed_iv, b"{}", b"{}", chunk).unwrap_err();
            assert_eq!(st, single_mixed.status);
            assert_eq!(emitted, 0);
            assert_eq!(body.as_bytes(), single_mixed.to_canonical_json());
        }

        // Row 0 valid + row 1 out_of_bounds must still emit 0 bytes (contract guarantee)
        let oob_iv = b"chr1\t0\t8\nchr1\t0\t99\n";
        let single_oob = execute_bed_nuc(
            &[
                ("reference", reference.as_slice()),
                ("intervals", oob_iv.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        for chunk in [1usize, 13, 65536] {
            let (st, body, emitted) =
                run_stream(reference, oob_iv, b"{}", b"{}", chunk).unwrap_err();
            assert_eq!(st, single_oob.status);
            assert_eq!(emitted, 0, "0 output bytes on mid-stream out_of_bounds");
            assert_eq!(body.as_bytes(), single_oob.to_canonical_json());
        }

        // Empty reference + non-empty intervals -> empty_reference
        let single_empty_ref = execute_bed_nuc(
            &[
                ("reference", b"".as_slice()),
                ("intervals", intervals.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        for chunk in [1usize, 13, 65536] {
            let (st, body, emitted) = run_stream(b"", intervals, b"{}", b"{}", chunk).unwrap_err();
            assert_eq!(st, single_empty_ref.status);
            assert_eq!(emitted, 0);
            assert_eq!(body.as_bytes(), single_empty_ref.to_canonical_json());
        }

        // Compressed intervals / malformed BED / bad reference
        let gzip_bytes = [0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
        for bad_iv in [&gzip_bytes[..], &b"chr1\t5\t3\n"[..], &b"bad"[..]] {
            let single_err = execute_bed_nuc(
                &[("reference", reference.as_slice()), ("intervals", bad_iv)],
                b"{}",
            )
            .unwrap_err();
            for chunk in [1usize, 13, 65536] {
                let (st, body, emitted) =
                    run_stream(reference, bad_iv, b"{}", b"{}", chunk).unwrap_err();
                assert_eq!(st, single_err.status);
                assert_eq!(emitted, 0);
                assert_eq!(body.as_bytes(), single_err.to_canonical_json());
            }
        }

        // Out-of-order port (`intervals` before `reference`) -> STATUS_CONFIG
        assert_eq!(
            stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_bed_nuc_stream),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"intervals", intervals), STATUS_CONFIG);

        // Limits: maxLineBytes, maxRecordBytes, maxRecords, maxOutputBytes, maxInputBytes
        let (st, body, emitted) =
            run_stream(reference, intervals, b"{}", br#"{"maxLineBytes":5}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert_eq!(emitted, 0);
        assert!(body.contains(r#""kind":"line_too_long""#), "{body}");

        let (st, body, emitted) =
            run_stream(reference, intervals, b"{}", br#"{"maxRecordBytes":8}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert_eq!(emitted, 0);
        assert!(body.contains(r#""kind":"record_too_large""#), "{body}");

        let (st, body, emitted) =
            run_stream(reference, intervals, b"{}", br#"{"maxRecords":1}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert_eq!(emitted, 0);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");

        let (st, body, emitted) =
            run_stream(reference, intervals, b"{}", br#"{"maxOutputBytes":10}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert_eq!(emitted, 0);
        assert!(body.contains(r#""kind":"output_too_large""#), "{body}");

        let (st, body, emitted) =
            run_stream(reference, intervals, b"{}", br#"{"maxInputBytes":10}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert_eq!(emitted, 0);
        assert!(body.contains(r#""kind":"limit_exceeded""#), "{body}");
    }
}
