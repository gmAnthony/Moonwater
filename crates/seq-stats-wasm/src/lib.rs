//! WebAssembly `moonwater-abi-v1` and `moonwater-stream-v1` entry points for
//! `moonwater.seq-stats`.
//!
//! All scientific logic lives in `moonwater-seq-stats` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_stats::{compute_stats, parse_config, Error, Limits, Stats, StatsStream};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for whole-buffer browser WASM runs (never alter valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["sequences"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_seq_stats(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES, WASM_MAX_RECORDS);
    let stats = compute_stats(input, &config, &limits).map_err(map_error)?;
    Ok(stats.to_canonical_json())
}

struct SeqStatsStreamSession {
    stream: Option<StatsStream>,
    finished: Option<Stats>,
}

impl StreamSession for SeqStatsStreamSession {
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
        let stats = stream.finish().map_err(map_error)?;
        self.finished = Some(stats);
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stats = self
            .finished
            .ok_or_else(|| AbiError::config("streaming port `sequences` has not reached EOF"))?;
        out.extend_from_slice(&stats.to_canonical_json());
        Ok(())
    }
}

pub fn begin_seq_stats_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_record_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    Ok(Box::new(SeqStatsStreamSession {
        stream: Some(StatsStream::new(&config, &limits)),
        finished: None,
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::TooManyRecords { .. } => AbiError::limit("too_many_records", err.to_string()),
        Error::LengthOverflow => AbiError::limit("length_overflow", err.to_string()),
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

export_moonwater_abi_v1!(execute_seq_stats);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_seq_stats_stream);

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
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_seq_stats_stream);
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
    fn executes_fasta_to_canonical_json() {
        let out = execute_seq_stats(b">a\nACGT\n", br#"{"format":"fasta"}"#).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            r#"{"baseCounts":{"a":1,"c":1,"g":1,"n":0,"other":0,"t":1,"u":0},"calledBases":4,"emptyRecordCount":0,"gcBases":2,"l50":1,"maxLength":4,"minLength":4,"n50":4,"recordCount":1,"totalBases":4}"#
        );
    }

    #[test]
    fn maps_malformed_input_to_input_status() {
        let err = execute_seq_stats(b"@r1\nACGT\n+\n!!\n", br#"{"format":"fastq"}"#).unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "length_mismatch");
        assert_eq!(err.line, Some(4));
        assert_eq!(err.record, Some(0));
    }

    #[test]
    fn maps_bad_config_to_config_status() {
        let err = execute_seq_stats(b">a\nA\n", br#"{"format":"bam"}"#).unwrap_err();
        assert_eq!(err.status, STATUS_CONFIG);
    }

    #[test]
    fn maps_oversized_record_to_limit_status() {
        let err = map_error(Error::TooManyRecords { limit: 10 });
        assert_eq!(err.status, STATUS_LIMIT);
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["sequences"]"#);
    }

    #[test]
    fn stream_parity_across_chunk_sizes_for_multiline_fasta_and_fastq() {
        let fasta = b">chr1 desc\r\nGGCC\r\nNNAA\r\n>chr2\nACGTACGT\n>empty\n>chr3\nTTUU\n";
        let fa_cfg = br#"{"format":"fasta"}"#;
        let single_fa = execute_seq_stats(fasta, fa_cfg).unwrap();
        assert_eq!(run_stream(fasta, fa_cfg, b"{}", 1).unwrap(), single_fa);
        assert_eq!(run_stream(fasta, fa_cfg, b"{}", 13).unwrap(), single_fa);
        assert_eq!(run_stream(fasta, fa_cfg, b"{}", 65536).unwrap(), single_fa);

        let fastq = b"@r1\nACGTACGT\n+\nIIIIIIII\n@r2\r\nGGCC\r\n+\r\n!5?I\r\n@r3\n\n+\n\n";
        let fq_cfg = br#"{"format":"fastq"}"#;
        let single_fq = execute_seq_stats(fastq, fq_cfg).unwrap();
        assert_eq!(run_stream(fastq, fq_cfg, b"{}", 1).unwrap(), single_fq);
        assert_eq!(run_stream(fastq, fq_cfg, b"{}", 13).unwrap(), single_fq);
        assert_eq!(run_stream(fastq, fq_cfg, b"{}", 65536).unwrap(), single_fq);
    }

    #[test]
    fn stream_error_and_limit_parity() {
        let bad_fq = b"@r1\nACGT\n+\n!!\n";
        let fq_cfg = br#"{"format":"fastq"}"#;
        let single_err = execute_seq_stats(bad_fq, fq_cfg).unwrap_err();
        let (st, body) = run_stream(bad_fq, fq_cfg, b"{}", 13).unwrap_err();
        assert_eq!(st, single_err.status);
        assert_eq!(body.as_bytes(), single_err.to_canonical_json());

        let (st, body) = run_stream(
            b">a\nACGT\n>b\nACGT\n",
            br#"{"format":"fasta"}"#,
            br#"{"maxRecords":1}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#));
    }
}
