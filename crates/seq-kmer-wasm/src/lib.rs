//! WebAssembly `moonwater-abi-v1` and `moonwater-stream-v1` entry points for
//! `moonwater.seq-kmer`.
//!
//! All scientific logic lives in `moonwater-seq-kmer` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_seq_kmer::{count_kmers, parse_config, Error, KmerCounts, KmerStream, Limits};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive per-record limit for legacy whole-buffer browser WASM runs (never alters valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;
/// Defensive distinct k-mer cap for legacy whole-buffer browser WASM runs (never alters valid results).
const WASM_MAX_DISTINCT_KMERS: usize = 500_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["sequences"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_seq_kmer(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES, WASM_MAX_DISTINCT_KMERS);
    let result = count_kmers(input, &config, &limits).map_err(map_error)?;
    Ok(result.to_canonical_json())
}

struct SeqKmerStreamSession {
    stream: Option<KmerStream>,
    finished: Option<KmerCounts>,
}

impl StreamSession for SeqKmerStreamSession {
    fn push(&mut self, _port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("streaming port `sequences` already ended"))?;
        stream.push(chunk).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, _port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming port `sequences` already ended"))?;
        let counts = stream.finish().map_err(map_error)?;
        self.finished = Some(counts);
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let counts = self
            .finished
            .ok_or_else(|| AbiError::config("streaming port `sequences` has not reached EOF"))?;
        out.extend_from_slice(&counts.to_canonical_json());
        Ok(())
    }
}

pub fn begin_seq_kmer_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_record_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    let stream = KmerStream::new(&config, &limits).map_err(map_error)?;
    Ok(Box::new(SeqKmerStreamSession {
        stream: Some(stream),
        finished: None,
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidBase { record, .. } => {
            AbiError::input("invalid_base", err.to_string(), None, Some(record))
        }
        Error::TooManyDistinctKmers { .. } => {
            AbiError::limit("too_many_distinct_kmers", err.to_string())
        }
        Error::CountOverflow => AbiError::limit("count_overflow", err.to_string()),
        Error::SeqIo(seq_err) => match seq_err.kind() {
            SeqIoErrorKind::RecordTooLarge { .. } => {
                AbiError::limit("record_too_large", seq_err.to_string())
            }
            kind => AbiError::input(
                seqio_kind_name(kind),
                seq_err.to_string(),
                seq_err.line(),
                seq_err.record_index(),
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
        SeqIoErrorKind::MissingSeparator => "missing_separator",
        SeqIoErrorKind::SeparatorMismatch => "separator_mismatch",
        SeqIoErrorKind::LengthMismatch { .. } => "length_mismatch",
        SeqIoErrorKind::TruncatedRecord => "truncated_record",
        SeqIoErrorKind::RecordTooLarge { .. } => "record_too_large",
        SeqIoErrorKind::InvalidHeader => "invalid_header",
        SeqIoErrorKind::AfterError => "after_error",
        SeqIoErrorKind::Io => "io_error",
        _ => "input_error",
    }
}

export_moonwater_abi_v1!(execute_seq_kmer);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_seq_kmer_stream);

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
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_seq_kmer_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for chunk in input.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"sequences", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"sequences");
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
    fn counts_canonical_dna_kmers() {
        let cfg = br#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":true,"format":"fasta","k":3,"minCount":1}"#;
        let out = execute_seq_kmer(b">c1\nACGTnTTT\n>c2\naaa\n", cfg).unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"alphabet":"dna","canonical":true,"distinctKmers":2,"emittedKmers":2,"k":3,"kmers":[{"count":2,"kmer":"AAA"},{"count":2,"kmer":"ACG"}],"minCount":1,"recordCount":2,"skippedBases":1,"totalKmers":4}"#
        );
    }

    #[test]
    fn rejects_invalid_k_and_ambiguous_base_under_reject() {
        let bad_k = br#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":true,"format":"fasta","k":32,"minCount":1}"#;
        assert_eq!(
            execute_seq_kmer(b">a\nACGT\n", bad_k).unwrap_err().status,
            STATUS_CONFIG
        );
        let reject_cfg = br#"{"alphabet":"dna","ambiguousBasePolicy":"reject","canonical":true,"format":"fasta","k":3,"minCount":1}"#;
        assert_eq!(
            execute_seq_kmer(b">a\nACGTN\n", reject_cfg)
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["sequences"]"#);
    }

    #[test]
    fn stream_parity_across_chunk_sizes_for_canonical_noncanonical_fasta_and_fastq() {
        let dna_fa = b">c1 desc\r\nACGTn\r\nTTT\r\n>c2\naaaACGTacgt\n>short\nAC\n";
        let dna_canon = br#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":true,"format":"fasta","k":3,"minCount":1}"#;
        let dna_strand = br#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":false,"format":"fasta","k":4,"minCount":2}"#;

        for cfg in [&dna_canon[..], &dna_strand[..]] {
            let expected = execute_seq_kmer(dna_fa, cfg).unwrap();
            assert_eq!(run_stream(dna_fa, cfg, b"{}", 1).unwrap(), expected);
            assert_eq!(run_stream(dna_fa, cfg, b"{}", 13).unwrap(), expected);
            assert_eq!(run_stream(dna_fa, cfg, b"{}", 65536).unwrap(), expected);
        }

        let rna_fq = b"@r1\nACGUACGU\n+\nIIIIIIII\n@r2\r\nGGCCnAAUU\r\n+\r\nIIIIIIIII\r\n";
        let rna_strand = br#"{"alphabet":"rna","ambiguousBasePolicy":"skip","canonical":false,"format":"fastq","k":3,"minCount":1}"#;
        let rna_canon = br#"{"alphabet":"rna","ambiguousBasePolicy":"skip","canonical":true,"format":"fastq","k":3,"minCount":1}"#;

        for cfg in [&rna_strand[..], &rna_canon[..]] {
            let expected = execute_seq_kmer(rna_fq, cfg).unwrap();
            assert_eq!(run_stream(rna_fq, cfg, b"{}", 1).unwrap(), expected);
            assert_eq!(run_stream(rna_fq, cfg, b"{}", 13).unwrap(), expected);
            assert_eq!(run_stream(rna_fq, cfg, b"{}", 65536).unwrap(), expected);
        }

        // Empty input
        let expected_empty = execute_seq_kmer(b"", dna_canon).unwrap();
        assert_eq!(
            run_stream(b"", dna_canon, b"{}", 13).unwrap(),
            expected_empty
        );
    }

    #[test]
    fn stream_error_and_limit_parity() {
        let reject_cfg = br#"{"alphabet":"dna","ambiguousBasePolicy":"reject","canonical":true,"format":"fasta","k":3,"minCount":1}"#;
        let bad_base = b">r0\nACGT\n>r1\nACGTN\n";
        let single_err = execute_seq_kmer(bad_base, reject_cfg).unwrap_err();
        let (st, body) = run_stream(bad_base, reject_cfg, b"{}", 13).unwrap_err();
        assert_eq!(st, single_err.status);
        assert_eq!(body.as_bytes(), single_err.to_canonical_json());

        let fq_cfg = br#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":true,"format":"fastq","k":3,"minCount":1}"#;
        let bad_fq = b"@r1\nACGT\n+\n!!\n";
        let single_fq_err = execute_seq_kmer(bad_fq, fq_cfg).unwrap_err();
        let (st, body) = run_stream(bad_fq, fq_cfg, b"{}", 13).unwrap_err();
        assert_eq!(st, single_fq_err.status);
        assert_eq!(body.as_bytes(), single_fq_err.to_canonical_json());

        // Invalid config
        let bad_cfg = br#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":true,"format":"fasta","k":32,"minCount":1}"#;
        let (st, _) = run_stream(b">a\nACGT\n", bad_cfg, b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_CONFIG);

        // maxRecords -> too_many_distinct_kmers (STATUS_LIMIT)
        let fa_cfg = br#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":false,"format":"fasta","k":3,"minCount":1}"#;
        let (st, body) =
            run_stream(b">a\nACGTACGT\n", fa_cfg, br#"{"maxRecords":2}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(
            body.contains(r#""kind":"too_many_distinct_kmers""#),
            "{body}"
        );

        // maxRecordBytes -> record_too_large (STATUS_LIMIT)
        let (st, body) = run_stream(
            b">a\nACGTACGTACGTACGT\n",
            fa_cfg,
            br#"{"maxRecordBytes":8}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"record_too_large""#), "{body}");

        // Compressed input rejected
        let gz = &[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
        let single_gz = execute_seq_kmer(gz, fa_cfg).unwrap_err();
        let (st, body) = run_stream(gz, fa_cfg, b"{}", 1).unwrap_err();
        assert_eq!(st, single_gz.status);
        assert_eq!(body.as_bytes(), single_gz.to_canonical_json());
    }
}
