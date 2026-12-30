//! WebAssembly `moonwater-abi-v1` and `moonwater-stream-v1` entry points for
//! `moonwater.seq-filter`.
//!
//! All scientific logic lives in `moonwater-seq-filter` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_filter::{filter_sequences, parse_config, Error, FilterStream, Limits};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive per-record limit for whole-buffer browser WASM runs (never alters valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["sequences"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_seq_filter(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES);
    let mut output = Vec::new();
    filter_sequences(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

struct SeqFilterStreamSession {
    stream: Option<FilterStream>,
}

impl StreamSession for SeqFilterStreamSession {
    fn push(&mut self, _port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("streaming port `sequences` already ended"))?;
        stream.push(chunk, out).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, _port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming port `sequences` already ended"))?;
        stream.finish(out).map_err(map_error)?;
        Ok(())
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        Ok(())
    }
}

pub fn begin_seq_filter_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(saturate_usize(meta.effective_max_record_bytes()));
    let stream = FilterStream::new(config, &limits).map_err(map_error)?;
    Ok(Box::new(SeqFilterStreamSession {
        stream: Some(stream),
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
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

export_moonwater_abi_v1!(execute_seq_filter);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_seq_filter_stream);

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
    ) -> Result<(Vec<u8>, usize), (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_seq_filter_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        let mut emitted_during_push = 0usize;
        for chunk in input.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"sequences", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            let chunk_out = output_bytes();
            emitted_during_push += chunk_out.len();
            out.extend_from_slice(&chunk_out);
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
        Ok((out, emitted_during_push))
    }

    #[test]
    fn filters_fasta_bytes_exactly() {
        let cfg =
            br#"{"format":"fasta","lineWidth":0,"maxLength":1000,"maxNBases":1,"minLength":4}"#;
        let out = execute_seq_filter(b">a\nACG\n>b\nACGTN\n>c\nNNACGT\n", cfg).unwrap();
        assert_eq!(out, b">b\nACGTN\n");
    }

    #[test]
    fn rejects_invalid_config_and_malformed_input() {
        let bad_cfg =
            br#"{"format":"fastq","lineWidth":60,"maxLength":100,"maxNBases":10,"minLength":0}"#;
        assert_eq!(
            execute_seq_filter(b"@r\nAC\n+\nII\n", bad_cfg)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        let good_fq =
            br#"{"format":"fastq","lineWidth":0,"maxLength":100,"maxNBases":10,"minLength":0}"#;
        assert_eq!(
            execute_seq_filter(b"@r\nACGT\n+\n!!\n", good_fq)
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
    fn stream_incremental_output_and_chunk_parity() {
        let fasta = b">a\nACG\n>b desc\r\nACGT\r\nN\r\n>c\nNNACGT\n>d\nGGGGCCCCAAAA\n";
        let fa_cfg =
            br#"{"format":"fasta","lineWidth":4,"maxLength":1000,"maxNBases":1,"minLength":4}"#;
        let single_fa = execute_seq_filter(fasta, fa_cfg).unwrap();
        let (out_1, push_1) = run_stream(fasta, fa_cfg, b"{}", 1).unwrap();
        let (out_13, push_13) = run_stream(fasta, fa_cfg, b"{}", 13).unwrap();
        let (out_64k, push_64k) = run_stream(fasta, fa_cfg, b"{}", 65536).unwrap();
        assert_eq!(out_1, single_fa);
        assert_eq!(out_13, single_fa);
        assert_eq!(out_64k, single_fa);
        assert!(
            push_1 > 0,
            "FASTA filter must emit incrementally during push (1B)"
        );
        assert!(
            push_13 > 0,
            "FASTA filter must emit incrementally during push"
        );
        assert!(push_64k > 0);

        let fastq = b"@r1\nACG\n+\nIII\n@r2\nACGTN\n+\nIIIII\n@r3\nGGGGCCCC\n+\nIIIIIIII\n";
        let fq_cfg =
            br#"{"format":"fastq","lineWidth":0,"maxLength":1000,"maxNBases":1,"minLength":4}"#;
        let single_fq = execute_seq_filter(fastq, fq_cfg).unwrap();
        let (fq_1, fq_push_1) = run_stream(fastq, fq_cfg, b"{}", 1).unwrap();
        let (fq_13, fq_push_13) = run_stream(fastq, fq_cfg, b"{}", 13).unwrap();
        let (fq_64k, fq_push_64k) = run_stream(fastq, fq_cfg, b"{}", 65536).unwrap();
        assert_eq!(fq_1, single_fq);
        assert_eq!(fq_13, single_fq);
        assert_eq!(fq_64k, single_fq);
        assert_eq!(fq_push_1, single_fq.len());
        assert_eq!(fq_push_13, single_fq.len());
        assert_eq!(fq_push_64k, single_fq.len());
    }

    #[test]
    fn stream_error_and_limit_parity() {
        let good_fq =
            br#"{"format":"fastq","lineWidth":0,"maxLength":100,"maxNBases":10,"minLength":0}"#;
        let bad = b"@r\nACGT\n+\n!!\n";
        let single_err = execute_seq_filter(bad, good_fq).unwrap_err();
        let (st, body) = run_stream(bad, good_fq, b"{}", 13).unwrap_err();
        assert_eq!(st, single_err.status);
        assert_eq!(body.as_bytes(), single_err.to_canonical_json());

        let (st, body) = run_stream(
            b">long\nACGTACGTACGT\n",
            br#"{"format":"fasta","lineWidth":0,"maxLength":100,"maxNBases":10,"minLength":0}"#,
            br#"{"maxRecordBytes":8}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"record_too_large""#));
    }
}
