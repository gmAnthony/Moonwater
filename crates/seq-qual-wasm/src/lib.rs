//! WebAssembly `moonwater-abi-v1` and `moonwater-stream-v1` entry points for
//! `moonwater.seq-qual`.
//!
//! All scientific logic lives in `moonwater-seq-qual` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_qual::{
    compute_qual_summary, parse_config, Error, Limits, QualStream, QualSummary,
};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive per-record limit for whole-buffer browser WASM runs (never alters valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["reads"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_seq_qual(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES);
    let summary = compute_qual_summary(input, &config, &limits).map_err(map_error)?;
    Ok(summary.to_canonical_json())
}

struct SeqQualStreamSession {
    stream: Option<QualStream>,
    finished: Option<QualSummary>,
}

impl StreamSession for SeqQualStreamSession {
    fn push(&mut self, _port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("streaming port `reads` already ended"))?;
        stream.push(chunk).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, _port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming port `reads` already ended"))?;
        let summary = stream.finish().map_err(map_error)?;
        self.finished = Some(summary);
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let summary = self
            .finished
            .ok_or_else(|| AbiError::config("streaming port `reads` has not reached EOF"))?;
        out.extend_from_slice(&summary.to_canonical_json());
        Ok(())
    }
}

pub fn begin_seq_qual_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(saturate_usize(meta.effective_max_record_bytes()));
    Ok(Box::new(SeqQualStreamSession {
        stream: Some(QualStream::new(&config, &limits)),
        finished: None,
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidQualityScore { record, .. } => {
            AbiError::input("invalid_quality_score", err.to_string(), None, Some(record))
        }
        Error::Overflow => AbiError::limit("overflow", err.to_string()),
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

export_moonwater_abi_v1!(execute_seq_qual);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_seq_qual_stream);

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
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_seq_qual_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for chunk in input.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"reads", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"reads");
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
    fn summarizes_phred33_fastq_to_canonical_json() {
        let out = execute_seq_qual(b"@r1\nACGT\n+\n!5?I\n", br#"{"encoding":"phred33"}"#).unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"emptyRecordCount":0,"encoding":"phred33","maxQ":40,"medianQ":20,"minQ":0,"q20Bases":3,"q30Bases":2,"qHistogram":[{"count":1,"q":0},{"count":1,"q":20},{"count":1,"q":30},{"count":1,"q":40}],"recordCount":1,"sumQ":90,"totalBases":4}"#
        );
    }

    #[test]
    fn rejects_bad_config_and_out_of_range_phred64() {
        assert_eq!(
            execute_seq_qual(b"@r1\nA\n+\nI\n", br#"{"encoding":"solexa"}"#)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_seq_qual(b"@r1\nAC\n+\n!I\n", br#"{"encoding":"phred64"}"#)
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["reads"]"#);
    }

    #[test]
    fn stream_parity_across_chunk_sizes() {
        let fastq = b"@r1\nACGT\n+\n!5?I\n@r2\r\nGGCCAA\r\n+\r\nIIIIII\r\n@r3\n\n+\n\n";
        let cfg = br#"{"encoding":"phred33"}"#;
        let single = execute_seq_qual(fastq, cfg).unwrap();
        assert_eq!(run_stream(fastq, cfg, b"{}", 1).unwrap(), single);
        assert_eq!(run_stream(fastq, cfg, b"{}", 13).unwrap(), single);
        assert_eq!(run_stream(fastq, cfg, b"{}", 65536).unwrap(), single);
    }

    #[test]
    fn stream_error_and_limit_parity() {
        let bad = b"@r1\nAC\n+\n!I\n";
        let cfg64 = br#"{"encoding":"phred64"}"#;
        let single_err = execute_seq_qual(bad, cfg64).unwrap_err();
        let (st, body) = run_stream(bad, cfg64, b"{}", 13).unwrap_err();
        assert_eq!(st, single_err.status);
        assert_eq!(body.as_bytes(), single_err.to_canonical_json());

        let (st, body) = run_stream(
            b"@r1\nACGTACGT\n+\nIIIIIIII\n",
            br#"{"encoding":"phred33"}"#,
            br#"{"maxRecordBytes":10}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"record_too_large""#));
    }
}
