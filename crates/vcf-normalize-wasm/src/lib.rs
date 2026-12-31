//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.vcf-normalize`.
//!
//! All scientific logic lives in `moonwater-vcf-normalize` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_vcf_normalize::{normalize_vcf, parse_config, Error, Limits, VcfNormalizeStream};
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for legacy whole-buffer browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_REFERENCE_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
///
/// The FASTA `reference` port is streamed into the uppercase contig map first
/// (dropping raw FASTA bytes immediately) so VCF `variants` can stream
/// incrementally in `O(1)` per record.
pub const STREAM_PORT_ORDER: &[&str] = &["reference", "variants"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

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

struct VcfNormalizeStreamSession {
    stream: VcfNormalizeStream,
}

impl StreamSession for VcfNormalizeStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "reference" => {
                self.stream.push_reference(chunk).map_err(map_error)?;
                Ok(())
            }
            "variants" => {
                self.stream.push_variants(chunk, out).map_err(map_error)?;
                Ok(())
            }
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.vcf-normalize"
            ))),
        }
    }

    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "reference" => {
                self.stream.end_reference().map_err(map_error)?;
                Ok(())
            }
            "variants" => {
                self.stream.end_variants(out).map_err(map_error)?;
                Ok(())
            }
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.vcf-normalize"
            ))),
        }
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        let _report = self.stream.finish().map_err(map_error)?;
        Ok(())
    }
}

pub fn begin_vcf_normalize_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_record_bytes()),
        saturate_usize(meta.effective_max_input_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    Ok(Box::new(VcfNormalizeStreamSession {
        stream: VcfNormalizeStream::new(config, limits),
    }))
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
            VcfIoErrorKind::HeaderTooLarge { .. } => {
                AbiError::limit("header_too_large", format!("port `variants`: {source}"))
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

export_moonwater_abi_v2!(execute_vcf_normalize);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_vcf_normalize_stream);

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
        variants: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<(Vec<u8>, usize), (u32, String, usize)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_vcf_normalize_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap(), 0));
        }
        let mut out = Vec::new();
        let mut emitted_during_push = 0usize;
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
        for chunk in variants.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"variants", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
            }
            let chunk_out = output_bytes();
            emitted_during_push += chunk_out.len();
            out.extend_from_slice(&chunk_out);
        }
        let st = stream_end_port_slice(b"variants");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
        }
        out.extend_from_slice(&output_bytes());
        let st = stream_finish_abi();
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
        }
        out.extend_from_slice(&output_bytes());
        Ok((out, emitted_during_push))
    }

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

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["reference","variants"]"#);
    }

    #[test]
    fn stream_chunk_size_invariance_and_incremental_output() {
        let reference = b">chr1 synthetic\r\nAAAAACGTAC\r\nGTAAAACCCC\r\n>chr2\nGGGTTTAAACCC\n";
        let vcf_valid = b"##fileformat=VCFv4.2\r\n\
                          ##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\r\n\
                          #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n\
                          chr1\t14\tdel1\tAAAC\tAC\t80\tPASS\tDP=20\r\n\
                          chr2\t4\tsnv1\tT\tC\t90\tPASS\tDP=30\n\
                          chr2\t7\tins1\tAAA\tAAAAA\t70\tPASS\tDP=15";
        let vcf_with_mismatch = b"##fileformat=VCFv4.2\n\
                                  #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                                  chr1\t6\tbad\tG\tT\t50\tPASS\t.\n\
                                  chr1\t14\tdel1\tAAAC\tAC\t80\tPASS\t.\n";
        let vcf_header_only_no_nl =
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO";

        let cfg_reject = br#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"reject"}"#;
        let cfg_skip = br#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"skip"}"#;

        type Case<'a> = (&'a str, &'a [u8], &'a [u8], &'a [u8], bool);
        let cases: &[Case<'_>] = &[
            ("valid_reject", reference, vcf_valid, cfg_reject, true),
            ("valid_skip", reference, vcf_valid, cfg_skip, true),
            (
                "skip_mismatch",
                reference,
                vcf_with_mismatch,
                cfg_skip,
                true,
            ),
            (
                "header_only_no_nl",
                reference,
                vcf_header_only_no_nl,
                cfg_reject,
                false,
            ),
        ];

        for &(label, ref_bytes, var_bytes, cfg, expect_push_output) in cases {
            let expected =
                execute_vcf_normalize(&[("reference", ref_bytes), ("variants", var_bytes)], cfg)
                    .expect(label);

            for chunk_size in [1usize, 13, 65536] {
                let (out, emitted_during_push) =
                    run_stream(ref_bytes, var_bytes, cfg, b"{}", chunk_size).expect(label);
                assert_eq!(out, expected, "{label}: chunk={chunk_size} mismatch");
                if expect_push_output {
                    assert!(
                        emitted_during_push > 0,
                        "{label}: expected incremental output during push (chunk={chunk_size})"
                    );
                }
            }
        }
    }

    #[test]
    fn stream_error_and_limit_parity() {
        let reference = b">chr1 synthetic\nAAAAACGTACGTAAAACCCC\n";
        let vcf = b"##fileformat=VCFv4.2\n\
                    #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                    chr1\t14\tdel1\tAAAC\tAC\t80\tPASS\t.\n\
                    chr1\t6\tbad\tG\tT\t50\tPASS\t.\n";
        let cfg_reject = br#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"reject"}"#;

        // Chrom mismatch must emit 0 bytes across chunk sizes
        let mismatch_vcf =
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n1\t6\t.\tC\tT\t50\tPASS\t.\n";
        let single_mm = execute_vcf_normalize(
            &[
                ("reference", reference.as_slice()),
                ("variants", mismatch_vcf.as_slice()),
            ],
            cfg_reject,
        )
        .unwrap_err();
        for chunk in [1usize, 13, 65536] {
            let (st, body, emitted) =
                run_stream(reference, mismatch_vcf, cfg_reject, b"{}", chunk).unwrap_err();
            assert_eq!(st, STATUS_INPUT);
            assert_eq!(emitted, 0, "0 output bytes on chrom_naming_mismatch");
            assert_eq!(body.as_bytes(), single_mm.to_canonical_json());
        }

        // Reference errors (empty, duplicate, compressed, invalid chrom)
        for bad_ref in [
            &b""[..],
            &b">chr1\nACGT\n>chr1\nTGCA\n"[..],
            &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00][..],
            &b"> \nACGT\n"[..],
        ] {
            let single_err = execute_vcf_normalize(
                &[("reference", bad_ref), ("variants", vcf.as_slice())],
                cfg_reject,
            )
            .unwrap_err();
            for chunk in [1usize, 13, 65536] {
                let (st, body, emitted) =
                    run_stream(bad_ref, vcf, cfg_reject, b"{}", chunk).unwrap_err();
                assert_eq!(st, single_err.status);
                assert_eq!(emitted, 0);
                assert_eq!(body.as_bytes(), single_err.to_canonical_json());
            }
        }

        // Variants errors (ref_mismatch, OOB, empty, missing header, compressed)
        for bad_vcf in [
            &vcf[..],
            &b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t20\t.\tCC\tC\t50\tPASS\t.\n"[..],
            &b""[..],
            &b"##fileformat=VCFv4.2\n"[..],
            &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00][..],
        ] {
            let single_err = execute_vcf_normalize(
                &[("reference", reference.as_slice()), ("variants", bad_vcf)],
                cfg_reject,
            )
            .unwrap_err();
            for chunk in [1usize, 13, 65536] {
                let (st, body, _) =
                    run_stream(reference, bad_vcf, cfg_reject, b"{}", chunk).unwrap_err();
                assert_eq!(st, single_err.status);
                assert_eq!(body.as_bytes(), single_err.to_canonical_json());
            }
        }

        // Out-of-order port (`variants` before `reference`) -> STATUS_CONFIG
        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                cfg_reject,
                b"{}",
                begin_vcf_normalize_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"variants", vcf), STATUS_CONFIG);

        // Limits: maxLineBytes, maxRecordBytes, maxRecords, maxInputBytes
        let (st, body, _) =
            run_stream(reference, vcf, cfg_reject, br#"{"maxLineBytes":30}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"line_too_long""#), "{body}");

        let (st, body, _) =
            run_stream(reference, vcf, cfg_reject, br#"{"maxRecordBytes":10}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"record_too_large""#), "{body}");

        let (st, body, _) = run_stream(
            b">chr1\nACGT\n>chr2\nTGCA\n",
            vcf,
            cfg_reject,
            br#"{"maxRecords":1}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");

        let (st, body, _) =
            run_stream(reference, vcf, cfg_reject, br#"{"maxInputBytes":16}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"limit_exceeded""#), "{body}");
    }
}
