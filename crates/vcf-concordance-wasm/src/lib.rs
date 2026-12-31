//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.vcf-concordance`.
//!
//! All scientific logic lives in `moonwater-vcf-concordance` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_vcf_concordance::{compare_vcf, parse_config, Error, Limits, VcfConcordanceStream};
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for legacy whole-buffer browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
///
/// The `truth` callset is indexed incrementally first, then `query` streams
/// incrementally line-by-line probing against `truth` before emitting the
/// canonical JSON concordance report at `finish`.
pub const STREAM_PORT_ORDER: &[&str] = &["truth", "query"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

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

struct VcfConcordanceStreamSession {
    stream: VcfConcordanceStream,
}

impl StreamSession for VcfConcordanceStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "truth" => self.stream.push_truth(chunk).map_err(map_error),
            "query" => self.stream.push_query(chunk).map_err(map_error),
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.vcf-concordance"
            ))),
        }
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "truth" => self.stream.end_truth().map_err(map_error),
            "query" => self.stream.end_query().map_err(map_error),
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.vcf-concordance"
            ))),
        }
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let report = self.stream.finish().map_err(map_error)?;
        out.extend_from_slice(&report.to_canonical_json_line());
        Ok(())
    }
}

pub fn begin_vcf_concordance_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    Ok(Box::new(VcfConcordanceStreamSession {
        stream: VcfConcordanceStream::new(config, limits),
    }))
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
        Error::UnsortedInput { line, record, .. } => {
            AbiError::input("unsorted_input", err.to_string(), Some(line), Some(record))
        }
        Error::VcfIo { port, source } => match source.kind() {
            VcfIoErrorKind::LineTooLong { .. } => {
                AbiError::limit("line_too_long", format!("port `{port}`: {source}"))
            }
            VcfIoErrorKind::TooManyRecords { .. } => {
                AbiError::limit("too_many_records", format!("port `{port}`: {source}"))
            }
            VcfIoErrorKind::HeaderTooLarge { .. } => {
                AbiError::limit("header_too_large", format!("port `{port}`: {source}"))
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

export_moonwater_abi_v2!(execute_vcf_concordance);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_vcf_concordance_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_port_order_abi, stream_push_slice,
        STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT, STATUS_OK,
    };

    fn run_stream(
        truth: &[u8],
        query: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String, usize)> {
        let st = stream_begin_slice(
            STREAM_PORT_ORDER,
            config,
            meta,
            begin_vcf_concordance_stream,
        );
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap(), 0));
        }
        let mut out = Vec::new();
        for chunk in truth.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"truth", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"truth");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
        }
        out.extend_from_slice(&output_bytes());
        for chunk in query.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"query", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap(), out.len()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"query");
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
        let expected_json = "{\"byChrom\":[{\"chrom\":\"chr1\",\"falseNegatives\":1,\"falsePositives\":1,\"truePositives\":1}],\"f1\":0.500000,\"falseNegatives\":1,\"falsePositives\":1,\"genotypeStats\":{\"compared\":1,\"concordanceRate\":1.000000,\"concordant\":1,\"discordant\":0,\"missing\":0},\"matchMode\":\"exact_allele\",\"precision\":0.500000,\"queryCount\":2,\"recall\":0.500000,\"truePositives\":1,\"truthCount\":2}\n";
        assert_eq!(std::str::from_utf8(&out).unwrap(), expected_json);

        // assumeSorted=true matches assumeSorted=false byte-for-byte on sorted inputs.
        let out_sorted = execute_vcf_concordance(&decoded, br#"{"assumeSorted":true}"#).unwrap();
        assert_eq!(out_sorted, out);

        // Unsorted input with assumeSorted=true fails closed with STATUS_INPUT and kind "unsorted_input".
        let unsorted_query = b"##fileformat=VCFv4.2\n\
                               #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                               chr1\t30\t.\tG\tA\t50\tPASS\t.\tGT\t0/1\n\
                               chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t1/0\n";
        let unsorted_err = execute_vcf_concordance(
            &[
                ("query", unsorted_query.as_slice()),
                ("truth", truth.as_slice()),
            ],
            br#"{"assumeSorted":true}"#,
        )
        .unwrap_err();
        assert_eq!(unsorted_err.status, STATUS_INPUT);
        assert_eq!(unsorted_err.kind, "unsorted_input");
        assert_eq!(unsorted_err.line, Some(4));
        assert_eq!(unsorted_err.record, Some(1));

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
        assert_eq!(
            execute_vcf_concordance(
                &[("truth", vcf.as_slice()), ("query", vcf.as_slice())],
                br#"{"assumeSorted":"true"}"#
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );
    }

    #[test]
    fn stream_port_order_matches_contract() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["truth","query"]"#);
    }

    #[test]
    fn stream_chunk_invariance_matches_abi_v2_across_modes() {
        let truth = b"##fileformat=VCFv4.2\r\n\
                      ##FORMAT=<ID=GT,Number=1,Type=String,Description=\"Genotype\">\r\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\r\n\
                      chr1\t10\t.\tA\tG,C\t50\tPASS\t.\tGT\t0|1\r\n\
                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t1|1\n\
                      chr1\t20\t.\tC\tT\t20\tLowQual\t.\tGT\t1/1\n\
                      chr1\t30\t.\tG\t.\t50\tPASS\t.\tGT\t0/0\n\
                      chr2\t50\t.\tAT\tA\t80\tPASS\t.\tGT\t./.";
        let query = b"##fileformat=VCFv4.2\r\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t1|0\r\n\
                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0|1\n\
                      chr1\t20\t.\tC\tT\t20\tLowQual\t.\tGT\t1/1\n\
                      chr1\t40\t.\tT\tA\t60\tPASS\t.\tGT\t0/1\n\
                      chr1\t40\t.\tT\tA\t60\tPASS\t.\tGT\t1/1\n\
                      chr2\t50\t.\tAT\tA\t80\tPASS\t.\tGT\t0/1";
        let header_only_no_nl =
            b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1";

        let configs: &[(&str, &[u8])] = &[
            ("default", b"{}"),
            ("sorted_default", br#"{"assumeSorted":true}"#),
            ("pass_only", br#"{"passOnly":true}"#),
            (
                "sorted_pass_only",
                br#"{"assumeSorted":true,"passOnly":true}"#,
            ),
            ("site_pos", br#"{"matchMode":"site_pos"}"#),
            (
                "sorted_site_pos",
                br#"{"assumeSorted":true,"matchMode":"site_pos"}"#,
            ),
            ("phase_sensitive", br#"{"phaseSensitive":true}"#),
            (
                "sorted_phase_sensitive",
                br#"{"assumeSorted":true,"phaseSensitive":true}"#,
            ),
            ("no_genotypes", br#"{"compareGenotypes":false}"#),
            (
                "sorted_no_genotypes",
                br#"{"assumeSorted":true,"compareGenotypes":false}"#,
            ),
        ];

        for &(label, cfg) in configs {
            let expected = execute_vcf_concordance(
                &[("truth", truth.as_slice()), ("query", query.as_slice())],
                cfg,
            )
            .expect(label);
            for chunk_size in [1, 13, 65536] {
                let streamed = run_stream(truth, query, cfg, b"{}", chunk_size).expect(label);
                assert_eq!(
                    streamed, expected,
                    "{label}: chunk_size={chunk_size} mismatch"
                );
            }
        }

        // Header-only VCFs without trailing newline
        let expected_empty = execute_vcf_concordance(
            &[
                ("truth", header_only_no_nl.as_slice()),
                ("query", header_only_no_nl.as_slice()),
            ],
            br#"{"assumeSorted":true}"#,
        )
        .unwrap();
        for chunk_size in [1, 13, 65536] {
            let streamed = run_stream(
                header_only_no_nl,
                header_only_no_nl,
                br#"{"assumeSorted":true}"#,
                b"{}",
                chunk_size,
            )
            .unwrap();
            assert_eq!(streamed, expected_empty, "header_only chunk={chunk_size}");
        }
    }

    #[test]
    fn stream_error_and_limit_parity_matches_abi_v2() {
        let truth = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n\
                      chr1\t20\t.\tC\tT\t50\tPASS\t.\tGT\t1/1\n";
        let query = b"##fileformat=VCFv4.2\n\
                      #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                      chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t1/0\n\
                      chr1\t30\t.\tG\tA\t50\tPASS\t.\tGT\t0/1\n";

        // Unsorted truth and unsorted query under assumeSorted=true
        let unsorted = b"##fileformat=VCFv4.2\n\
                         #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                         chr2\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n\
                         chr1\t20\t.\tC\tT\t50\tPASS\t.\tGT\t1/1\n";
        for (t, q) in [
            (unsorted.as_slice(), query.as_slice()),
            (truth.as_slice(), unsorted.as_slice()),
        ] {
            let single =
                execute_vcf_concordance(&[("truth", t), ("query", q)], br#"{"assumeSorted":true}"#)
                    .unwrap_err();
            for chunk_size in [1, 13, 65536] {
                let (st, body, emitted) =
                    run_stream(t, q, br#"{"assumeSorted":true}"#, b"{}", chunk_size).unwrap_err();
                assert_eq!(st, single.status);
                assert_eq!(emitted, 0);
                assert_eq!(body.as_bytes(), single.to_canonical_json());
            }
        }

        // Chrom mismatch -> STATUS_INPUT, 0 bytes emitted
        let mismatch_query = b"##fileformat=VCFv4.2\n\
                               #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                               1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n";
        let single_mm = execute_vcf_concordance(
            &[
                ("truth", truth.as_slice()),
                ("query", mismatch_query.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        for chunk_size in [1, 13, 65536] {
            let (st, body, emitted) =
                run_stream(truth, mismatch_query, b"{}", b"{}", chunk_size).unwrap_err();
            assert_eq!(st, STATUS_INPUT);
            assert_eq!(emitted, 0);
            assert_eq!(body.as_bytes(), single_mm.to_canonical_json());
        }

        // Missing sample (with and without trailing newline)
        let sites_only = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO";
        let single_ms = execute_vcf_concordance(
            &[
                ("truth", truth.as_slice()),
                ("query", sites_only.as_slice()),
            ],
            b"{}",
        )
        .unwrap_err();
        let (st, body, emitted) = run_stream(truth, sites_only, b"{}", b"{}", 7).unwrap_err();
        assert_eq!(st, STATUS_INPUT);
        assert_eq!(emitted, 0);
        assert_eq!(body.as_bytes(), single_ms.to_canonical_json());

        // Malformed / compressed / empty inputs on truth and query
        for bad in [
            &b""[..],
            &b"##fileformat=VCFv4.2\n"[..],
            &b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\nchr1\t0\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n"[..],
            &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00][..],
        ] {
            let single_t = execute_vcf_concordance(
                &[("truth", bad), ("query", query.as_slice())],
                b"{}",
            )
            .unwrap_err();
            let (st, body, emitted) = run_stream(bad, query, b"{}", b"{}", 13).unwrap_err();
            assert_eq!(st, single_t.status);
            assert_eq!(emitted, 0);
            assert_eq!(body.as_bytes(), single_t.to_canonical_json());

            let single_q = execute_vcf_concordance(
                &[("truth", truth.as_slice()), ("query", bad)],
                b"{}",
            )
            .unwrap_err();
            let (st, body, emitted) = run_stream(truth, bad, b"{}", b"{}", 13).unwrap_err();
            assert_eq!(st, single_q.status);
            assert_eq!(emitted, 0);
            assert_eq!(body.as_bytes(), single_q.to_canonical_json());
        }

        // Out-of-order streaming port (`query` before `truth`) -> STATUS_CONFIG
        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                b"{}",
                b"{}",
                begin_vcf_concordance_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"query", query), STATUS_CONFIG);

        // maxLineBytes -> STATUS_LIMIT
        let (st, body, emitted) =
            run_stream(truth, query, b"{}", br#"{"maxLineBytes":30}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert_eq!(emitted, 0);
        assert!(body.contains(r#""kind":"line_too_long""#), "{body}");

        // maxRecords on truth -> STATUS_LIMIT
        let (st, body, emitted) =
            run_stream(truth, query, b"{}", br#"{"maxRecords":1}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert_eq!(emitted, 0);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");

        // maxRecords on query -> STATUS_LIMIT
        let one_truth = b"##fileformat=VCFv4.2\n\
                          #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\tS1\n\
                          chr1\t10\t.\tA\tG\t50\tPASS\t.\tGT\t0/1\n";
        let (st, body, emitted) =
            run_stream(one_truth, query, b"{}", br#"{"maxRecords":1}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert_eq!(emitted, 0);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");
    }
}
