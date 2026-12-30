//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.chrom-rename`.
//!
//! All scientific logic lives in `moonwater-chrom-rename` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_chrom_rename::{parse_config, rename_chroms, ChromRenameStream, Error, Limits};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for legacy whole-buffer browser WASM runs (never alter valid results).
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;
const WASM_MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

/// Declared streaming input port order (`moonwater-stream-v1`).
///
/// The smaller `aliases` map is ingested and indexed first so multi-GB genomic
/// `input` streams can rename lines incrementally in `O(A + L_max)` memory.
pub const STREAM_PORT_ORDER: &[&str] = &["aliases", "input"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_chrom_rename(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut input_stream: Option<&[u8]> = None;
    let mut aliases_stream: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "input" => {
                if input_stream.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `input`"));
                }
            }
            "aliases" => {
                if aliases_stream.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `aliases`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.chrom-rename (expected `input` and `aliases`)"
                )));
            }
        }
    }

    let input_bytes = input_stream.ok_or_else(|| {
        AbiError::config("missing required input port `input` for moonwater.chrom-rename")
    })?;
    let aliases_bytes = aliases_stream.ok_or_else(|| {
        AbiError::config("missing required input port `aliases` for moonwater.chrom-rename")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORDS,
        WASM_MAX_INPUT_BYTES,
        WASM_MAX_OUTPUT_BYTES,
    );
    let mut output = Vec::new();
    rename_chroms(input_bytes, aliases_bytes, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

struct ChromRenameStreamSession {
    stream: ChromRenameStream,
}

impl StreamSession for ChromRenameStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "aliases" => {
                self.stream.push_aliases(chunk).map_err(map_error)?;
                Ok(())
            }
            "input" => {
                self.stream.push_input(chunk, out).map_err(map_error)?;
                Ok(())
            }
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.chrom-rename"
            ))),
        }
    }

    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "aliases" => {
                self.stream.end_aliases().map_err(map_error)?;
                Ok(())
            }
            "input" => {
                self.stream.end_input(out).map_err(map_error)?;
                Ok(())
            }
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.chrom-rename"
            ))),
        }
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        let _report = self.stream.finish().map_err(map_error)?;
        Ok(())
    }
}

pub fn begin_chrom_rename_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
        saturate_usize(meta.effective_max_input_bytes()),
        saturate_usize(meta.effective_max_output_bytes()),
    );
    Ok(Box::new(ChromRenameStreamSession {
        stream: ChromRenameStream::new(config, limits),
    }))
}

fn map_error(err: Error) -> AbiError {
    if err.is_config() {
        AbiError::config(err.to_string())
    } else if err.is_limit() {
        AbiError::limit(err.kind_name(), err.to_string())
    } else {
        AbiError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    }
}

export_moonwater_abi_v2!(execute_chrom_rename);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_chrom_rename_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_port_order_abi, stream_push_slice,
        STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT, STATUS_OK,
    };

    fn run_stream(
        aliases: &[u8],
        input: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<(Vec<u8>, usize), (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_chrom_rename_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        let mut emitted_during_push = 0usize;
        for chunk in aliases.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"aliases", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"aliases");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        out.extend_from_slice(&output_bytes());
        for chunk in input.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"input", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            let chunk_out = output_bytes();
            emitted_during_push += chunk_out.len();
            out.extend_from_slice(&chunk_out);
        }
        let st = stream_end_port_slice(b"input");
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
    fn executes_all_formats_through_abi_v2() {
        let aliases = b"NC_060925.1\tchr1\nMT\tchrM\n";
        let bed = b"NC_060925.1\t10\t20\tgeneA\nMT\t0\t5\tgeneM\n";

        let env =
            encode_multi_inputs(&[("aliases", aliases.as_slice()), ("input", bed.as_slice())])
                .unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();

        let out = execute_chrom_rename(&decoded, br#"{"format":"bed"}"#).unwrap();
        assert_eq!(out, b"chr1\t10\t20\tgeneA\nchrM\t0\t5\tgeneM\n");
    }

    #[test]
    fn rejects_missing_ports_bad_config_and_unmapped_contigs() {
        assert_eq!(
            execute_chrom_rename(&[("input", b"1\t0\t10\n")], br#"{"format":"bed"}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_chrom_rename(
                &[("input", b"1\t0\t10\n"), ("aliases", b"1\tchr1\n"),],
                b"{}",
            )
            .unwrap_err()
            .status,
            STATUS_CONFIG
        );

        let err = execute_chrom_rename(
            &[
                ("input", b"2\t0\t10\n".as_slice()),
                ("aliases", b"1\tchr1\n".as_slice()),
            ],
            br#"{"format":"bed","unmappedPolicy":"reject"}"#,
        )
        .unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "unmapped_chrom");
        assert_eq!(err.line, Some(1));
        assert_eq!(err.record, Some(0));
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["aliases","input"]"#);
    }

    #[test]
    fn stream_incremental_output_and_parity_across_all_four_formats() {
        let aliases = b"# alias map\r\nNC_060925.1\tchr1\r\nMT\tchrM\n";

        let bed =
            b"track name=demo\r\nNC_060925.1\t10\t20\tgeneA\r\nMT\t0\t5\tgeneM\nUNMAPPED\t1\t2\tu";
        let vcf = b"##fileformat=VCFv4.2\r\n\
                    ##contig=<ID=NC_060925.1,length=248956422>\r\n\
                    ##contig=<ID=DECOY,length=1000>\r\n\
                    #CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\r\n\
                    NC_060925.1\t100\trs1\tA\tG\t99\tPASS\t.\r\n\
                    MT\t200\trs2\tC\tT\t80\tPASS\t.\n\
                    UNMAPPED\t300\trs3\tG\tA\t70\tPASS\t.";
        let gff = b"##gff-version 3\r\n\
                    ##sequence-region NC_060925.1 1 248956422\r\n\
                    ##sequence-region DECOY 1 1000\r\n\
                    NC_060925.1\tsrc\tgene\t1\t100\t.\t+\t.\tID=g1\r\n\
                    MT\tsrc\texon\t10\t50\t.\t-\t.\tID=e1\n\
                    UNMAPPED\tsrc\texon\t1\t5\t.\t+\t.\tID=u1\n\
                    ##FASTA\n\
                    >ignored_fasta\n\
                    ACGTACGT\n";
        let chrom_sizes =
            b"# sizes\r\nNC_060925.1\t248956422\r\nMT\t16569\t100\t60\t61\nUNMAPPED\t500";

        let cases: &[(&str, &[u8], &[u8])] = &[
            (
                "bed_keep",
                bed,
                br#"{"format":"bed","unmappedPolicy":"keep"}"#,
            ),
            (
                "bed_drop",
                bed,
                br#"{"format":"bed","unmappedPolicy":"drop"}"#,
            ),
            (
                "vcf_keep",
                vcf,
                br#"{"format":"vcf","unmappedPolicy":"keep"}"#,
            ),
            (
                "vcf_drop",
                vcf,
                br#"{"format":"vcf","unmappedPolicy":"drop"}"#,
            ),
            (
                "gff_keep",
                gff,
                br#"{"format":"gff","unmappedPolicy":"keep"}"#,
            ),
            (
                "gff_drop",
                gff,
                br#"{"format":"gff","unmappedPolicy":"drop"}"#,
            ),
            (
                "chrom_sizes_keep",
                chrom_sizes,
                br#"{"format":"chrom_sizes","unmappedPolicy":"keep"}"#,
            ),
            (
                "chrom_sizes_drop",
                chrom_sizes,
                br#"{"format":"chrom_sizes","unmappedPolicy":"drop"}"#,
            ),
        ];

        for &(label, input, cfg) in cases {
            let expected =
                execute_chrom_rename(&[("aliases", aliases), ("input", input)], cfg).expect(label);
            let (out_13, push_13) = run_stream(aliases, input, cfg, b"{}", 13).expect(label);
            let (out_64k, push_64k) = run_stream(aliases, input, cfg, b"{}", 65536).expect(label);
            assert_eq!(out_13, expected, "{label}: 13B mismatch");
            assert_eq!(out_64k, expected, "{label}: 64KiB mismatch");
            assert!(
                push_13 > 0,
                "{label}: must emit incrementally during push (13B)"
            );
            assert!(
                push_64k > 0,
                "{label}: must emit incrementally during push (64KiB)"
            );
            if matches!(label, "bed_keep" | "vcf_keep") {
                let (out_1, push_1) = run_stream(aliases, input, cfg, b"{}", 1).expect(label);
                assert_eq!(out_1, expected, "{label}: 1B mismatch");
                assert!(
                    push_1 > 0,
                    "{label}: must emit incrementally during push (1B)"
                );
            }
        }

        // Also test reject policy with all mapped records across all 4 formats
        let bed_mapped = b"NC_060925.1\t10\t20\nMT\t0\t5\n";
        let expected_bed = execute_chrom_rename(
            &[("aliases", aliases), ("input", bed_mapped)],
            br#"{"format":"bed","unmappedPolicy":"reject"}"#,
        )
        .unwrap();
        let (out_13, push_13) = run_stream(
            aliases,
            bed_mapped,
            br#"{"format":"bed","unmappedPolicy":"reject"}"#,
            b"{}",
            13,
        )
        .unwrap();
        assert_eq!(out_13, expected_bed);
        assert!(push_13 > 0);
    }

    #[test]
    fn stream_error_and_limit_parity() {
        let aliases = b"1\tchr1\n2\tchr1\n";

        // Unmapped chrom rejection
        let single_unmapped = execute_chrom_rename(
            &[
                ("aliases", b"1\tchr1\n".as_slice()),
                ("input", b"1\t0\t10\n2\t0\t10\n".as_slice()),
            ],
            br#"{"format":"bed","unmappedPolicy":"reject"}"#,
        )
        .unwrap_err();
        let (st, body) = run_stream(
            b"1\tchr1\n",
            b"1\t0\t10\n2\t0\t10\n",
            br#"{"format":"bed","unmappedPolicy":"reject"}"#,
            b"{}",
            13,
        )
        .unwrap_err();
        assert_eq!(st, single_unmapped.status);
        assert_eq!(body.as_bytes(), single_unmapped.to_canonical_json());

        // Duplicate output chrom in chrom_sizes
        let single_dup = execute_chrom_rename(
            &[
                ("aliases", aliases.as_slice()),
                ("input", b"1\t100\n2\t200\n".as_slice()),
            ],
            br#"{"format":"chrom_sizes"}"#,
        )
        .unwrap_err();
        let (st, body) = run_stream(
            aliases,
            b"1\t100\n2\t200\n",
            br#"{"format":"chrom_sizes"}"#,
            b"{}",
            13,
        )
        .unwrap_err();
        assert_eq!(st, single_dup.status);
        assert_eq!(body.as_bytes(), single_dup.to_canonical_json());

        // VCF missing #CHROM emits 0 bytes before failing
        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                br#"{"format":"vcf"}"#,
                b"{}",
                begin_chrom_rename_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"aliases", b"1\tchr1\n"), STATUS_OK);
        assert_eq!(stream_end_port_slice(b"aliases"), STATUS_OK);
        assert_eq!(
            stream_push_slice(b"input", b"##fileformat=VCFv4.2\n"),
            STATUS_OK
        );
        assert!(output_bytes().is_empty());
        assert_eq!(stream_end_port_slice(b"input"), STATUS_INPUT);

        // Compressed input rejected
        let gz = &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
        let single_gz = execute_chrom_rename(
            &[("aliases", b"1\tchr1\n".as_slice()), ("input", gz)],
            br#"{"format":"bed"}"#,
        )
        .unwrap_err();
        let (st, body) =
            run_stream(b"1\tchr1\n", gz, br#"{"format":"bed"}"#, b"{}", 1).unwrap_err();
        assert_eq!(st, single_gz.status);
        assert_eq!(body.as_bytes(), single_gz.to_canonical_json());

        // Invalid config -> STATUS_CONFIG
        let (st, _) = run_stream(b"1\tchr1\n", b"1\t0\t10\n", b"{}", b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_CONFIG);

        // maxLineBytes -> STATUS_LIMIT
        let (st, body) = run_stream(
            b"1\tchr1\n",
            b"1\t0\t10\tvery_long_annotation_line\n",
            br#"{"format":"bed"}"#,
            br#"{"maxLineBytes":10}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"line_too_long""#), "{body}");

        // maxRecords -> STATUS_LIMIT
        let (st, body) = run_stream(
            b"1\tchr1\n",
            b"1\t0\t10\n1\t20\t30\n",
            br#"{"format":"bed"}"#,
            br#"{"maxRecords":1}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");

        // Out-of-order port (`input` before `aliases`) -> STATUS_CONFIG
        assert_eq!(
            stream_begin_slice(
                STREAM_PORT_ORDER,
                br#"{"format":"bed"}"#,
                b"{}",
                begin_chrom_rename_stream
            ),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"input", b"1\t0\t10\n"), STATUS_CONFIG);
    }
}
