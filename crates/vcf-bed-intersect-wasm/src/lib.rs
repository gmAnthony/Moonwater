//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.vcf-bed-intersect`.
//!
//! All scientific logic lives in `moonwater-vcf-bed-intersect` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_vcf_bed_intersect::{
    intersect_vcf_bed, parse_config, Error, Limits, VcfBedIntersectStream,
};
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for legacy whole-buffer browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
///
/// The smaller BED `regions` port is ingested and indexed first so multi-GB VCF
/// `variants` can stream incrementally in `O(L_max + N_r)` memory.
pub const STREAM_PORT_ORDER: &[&str] = &["regions", "variants"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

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

struct VcfBedIntersectStreamSession {
    stream: VcfBedIntersectStream,
}

impl StreamSession for VcfBedIntersectStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "regions" => {
                self.stream.push_regions(chunk).map_err(map_error)?;
                Ok(())
            }
            "variants" => {
                self.stream.push_variants(chunk, out).map_err(map_error)?;
                Ok(())
            }
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.vcf-bed-intersect"
            ))),
        }
    }

    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "regions" => {
                self.stream.end_regions().map_err(map_error)?;
                Ok(())
            }
            "variants" => {
                self.stream.end_variants(out).map_err(map_error)?;
                Ok(())
            }
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.vcf-bed-intersect"
            ))),
        }
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        let _report = self.stream.finish().map_err(map_error)?;
        Ok(())
    }
}

pub fn begin_vcf_bed_intersect_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    Ok(Box::new(VcfBedIntersectStreamSession {
        stream: VcfBedIntersectStream::new(config, limits),
    }))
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
        VcfIoErrorKind::InvalidId => "invalid_id",
        VcfIoErrorKind::InvalidRef => "invalid_ref",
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

export_moonwater_abi_v2!(execute_vcf_bed_intersect);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_vcf_bed_intersect_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_port_order_abi, stream_push_slice,
        STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT, STATUS_OK,
    };

    fn run_stream(
        regions: &[u8],
        variants: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<(Vec<u8>, usize), (u32, String, usize)> {
        let st = stream_begin_slice(
            STREAM_PORT_ORDER,
            config,
            meta,
            begin_vcf_bed_intersect_stream,
        );
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap(), 0));
        }
        let mut out = Vec::new();
        let mut emitted_during_push = 0usize;
        for chunk in regions.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"regions", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"regions");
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

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["regions","variants"]"#);
    }

    #[test]
    fn stream_incremental_output_and_chunk_parity_across_modes_and_empty_bed() {
        let bed = b"# regions\r\nchr1\t11\t20\r\nchr2\t50\t60\n";
        let vcf = b"##fileformat=VCFv4.2\r\n\
                    ##INFO=<ID=DP,Number=1,Type=Integer,Description=\"Depth\">\r\n\
                    #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n\
                    chr3\t5\tpre\tA\tG\t70\tPASS\t.\r\n\
                    chr1\t10\tdel3\tATG\tA\t90\tPASS\t.\r\n\
                    chr1\t11\tadj\tC\tT\t80\tPASS\t.\n\
                    chr2\t55\thit2\tG\tC\t60\tPASS\t.";

        type Case<'a> = (&'a str, &'a [u8], &'a [u8], &'a [u8], bool);
        let cases: &[Case<'_>] = &[
            (
                "keep_reject",
                bed,
                vcf,
                br#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
                true,
            ),
            (
                "exclude_reject",
                bed,
                vcf,
                br#"{"chromMismatchPolicy":"reject","mode":"exclude"}"#,
                true,
            ),
            (
                "keep_ignore",
                bed,
                vcf,
                br#"{"chromMismatchPolicy":"ignore","mode":"keep"}"#,
                true,
            ),
            (
                "empty_bed_keep",
                b"# empty\n",
                vcf,
                br#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
                true,
            ),
            (
                "empty_bed_exclude",
                b"",
                vcf,
                br#"{"chromMismatchPolicy":"reject","mode":"exclude"}"#,
                true,
            ),
            (
                "header_only_no_nl",
                bed,
                b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO",
                br#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
                false,
            ),
            (
                "disjoint_non_colliding_chroms",
                b"chr9\t0\t100\n",
                vcf,
                br#"{"chromMismatchPolicy":"reject","mode":"exclude"}"#,
                false,
            ),
        ];

        for &(label, r, v, cfg, expect_push_output) in cases {
            let expected =
                execute_vcf_bed_intersect(&[("regions", r), ("variants", v)], cfg).expect(label);
            let (out_13, push_13) = run_stream(r, v, cfg, b"{}", 13).expect(label);
            let (out_64k, push_64k) = run_stream(r, v, cfg, b"{}", 65536).expect(label);
            assert_eq!(out_13, expected, "{label}: 13B mismatch");
            assert_eq!(out_64k, expected, "{label}: 64KiB mismatch");
            if label == "keep_reject" {
                let (out_1, push_1) = run_stream(r, v, cfg, b"{}", 1).expect(label);
                assert_eq!(out_1, expected, "{label}: 1B mismatch");
                assert!(
                    push_1 > 0,
                    "{label}: expected incremental output during push (1B)"
                );
            }
            if expect_push_output {
                assert!(
                    push_13 > 0,
                    "{label}: expected incremental output during push (13B)"
                );
                assert!(
                    push_64k > 0,
                    "{label}: expected incremental output during push (64KiB)"
                );
            }
        }
    }

    #[test]
    fn stream_error_chrom_mismatch_zero_bytes_and_limit_parity() {
        let cfg_keep = br#"{"chromMismatchPolicy":"reject","mode":"keep"}"#;
        let cfg_excl = br#"{"chromMismatchPolicy":"reject","mode":"exclude"}"#;
        let vcf = b"##fileformat=VCFv4.2\n\
                    #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n\
                    chr1\t10\tdel3\tATG\tA\t90\tPASS\t.\n\
                    chr1\t11\tadj\tC\tT\t80\tPASS\t.\n";
        let bad_bed = b"1\t11\t20\n";

        // Chrom mismatch must reject with 0 bytes ever emitted in BOTH keep and exclude modes.
        for cfg in [&cfg_keep[..], &cfg_excl[..]] {
            let single_err = execute_vcf_bed_intersect(
                &[
                    ("regions", bad_bed.as_slice()),
                    ("variants", vcf.as_slice()),
                ],
                cfg,
            )
            .unwrap_err();
            for chunk in [13, 65536] {
                let (st, body, emitted_before_err) =
                    run_stream(bad_bed, vcf, cfg, b"{}", chunk).unwrap_err();
                assert_eq!(st, STATUS_INPUT);
                assert_eq!(emitted_before_err, 0, "0 output bytes on chrom mismatch");
                assert_eq!(body.as_bytes(), single_err.to_canonical_json());
            }
        }

        // Invalid BED on regions
        let bad_regions = b"chr1\t20\t10\n";
        let single_bed_err = execute_vcf_bed_intersect(
            &[
                ("regions", bad_regions.as_slice()),
                ("variants", vcf.as_slice()),
            ],
            cfg_keep,
        )
        .unwrap_err();
        let (st, body, _) = run_stream(bad_regions, vcf, cfg_keep, b"{}", 13).unwrap_err();
        assert_eq!(st, single_bed_err.status);
        assert_eq!(body.as_bytes(), single_bed_err.to_canonical_json());

        // Invalid VCF (missing #CHROM, bad POS, compressed)
        let good_bed = b"chr1\t0\t100\n";
        for bad_vcf in [
            &b""[..],
            &b"##fileformat=VCFv4.2\n"[..],
            &b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t0\t.\tA\tG\t50\tPASS\t.\n"[..],
            &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00][..],
        ] {
            let single_err = execute_vcf_bed_intersect(
                &[("regions", good_bed.as_slice()), ("variants", bad_vcf)],
                cfg_keep,
            )
            .unwrap_err();
            let (st, body, _) = run_stream(good_bed, bad_vcf, cfg_keep, b"{}", 13).unwrap_err();
            assert_eq!(st, single_err.status);
            assert_eq!(body.as_bytes(), single_err.to_canonical_json());
        }

        // Invalid config -> STATUS_CONFIG
        let (st, _, _) = run_stream(good_bed, vcf, br#"{"mode":"keep"}"#, b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_CONFIG);

        // Out-of-order port (`variants` before `regions`) -> STATUS_CONFIG
        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                cfg_keep,
                b"{}",
                begin_vcf_bed_intersect_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"variants", vcf), STATUS_CONFIG);

        // maxLineBytes on variants -> STATUS_LIMIT
        let (st, body, _) =
            run_stream(good_bed, vcf, cfg_keep, br#"{"maxLineBytes":30}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"line_too_long""#), "{body}");

        // maxRecords on variants -> STATUS_LIMIT
        let (st, body, _) =
            run_stream(good_bed, vcf, cfg_keep, br#"{"maxRecords":1}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");

        // maxRecords on regions -> STATUS_LIMIT
        let (st, body, _) = run_stream(
            b"chr1\t0\t10\nchr1\t20\t30\n",
            vcf,
            cfg_keep,
            br#"{"maxRecords":1}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");
    }
}
