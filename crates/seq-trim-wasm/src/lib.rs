//! WebAssembly `moonwater-abi-v1` and `moonwater-stream-v1` entry points for
//! `moonwater.seq-trim`.
//!
//! All scientific logic lives in `moonwater-seq-trim` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

use moonwater_seq_trim::{parse_config, trim_reads, Error, Limits, TrimStream};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive per-record limit for whole-buffer browser WASM runs (never alters valid results).
const WASM_MAX_RECORD_BYTES: usize = 5 * 1024 * 1024;
/// Defensive record count limit for whole-buffer browser WASM runs.
const WASM_MAX_RECORDS: usize = 1_000_000;

/// Declared streaming input port order (`moonwater-stream-v1`).
pub const STREAM_PORT_ORDER: &[&str] = &["reads"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_seq_trim(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_RECORD_BYTES, WASM_MAX_RECORDS);
    let mut output = Vec::new();
    trim_reads(input, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

struct SeqTrimStreamSession {
    stream: Option<TrimStream>,
}

impl StreamSession for SeqTrimStreamSession {
    fn push(&mut self, _port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("streaming port `reads` already ended"))?;
        stream.push(chunk, out).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, _port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("streaming port `reads` already ended"))?;
        stream.finish(out).map_err(map_error)?;
        Ok(())
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        Ok(())
    }
}

pub fn begin_seq_trim_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        saturate_usize(meta.effective_max_record_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    let stream = TrimStream::new(config, &limits).map_err(map_error)?;
    Ok(Box::new(SeqTrimStreamSession {
        stream: Some(stream),
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        Error::InvalidQualityScore { record, .. } => {
            AbiError::input("invalid_quality_score", err.to_string(), None, Some(record))
        }
        Error::TooManyRecords { .. } => AbiError::limit("too_many_records", err.to_string()),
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

export_moonwater_abi_v1!(execute_seq_trim);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_seq_trim_stream);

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
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_seq_trim_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        let mut emitted_during_push = 0usize;
        for chunk in input.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"reads", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            let chunk_out = output_bytes();
            emitted_during_push += chunk_out.len();
            out.extend_from_slice(&chunk_out);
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
        Ok((out, emitted_during_push))
    }

    #[test]
    fn trims_adapter_and_mott_exactly() {
        let cfg = br#"{"adapter3Prime":"AGATCGGAAG","adapterMinOverlap":5,"minLength":6,"phredOffset":33,"qualityThreshold":20,"qualityTrimMode":"mott","trim5PrimeQuality":false,"trimLeft":0,"trimRight":0}"#;
        let input = b"@r1\nACGTACGTAGATCGGAAGTT\n+\nIIIIIIIIIIIIIIIIIIII\n@r2\nGGGCCCAAATTT\n+\nIIIIII!!!!!I\n";
        let out = execute_seq_trim(input, cfg).unwrap();
        assert_eq!(out, b"@r1\nACGTACGT\n+\nIIIIIIII\n@r2\nGGGCCC\n+\nIIIIII\n");
    }

    #[test]
    fn rejects_invalid_config_and_out_of_range_phred64() {
        let bad_cfg = br#"{"phredOffset":33,"qualityTrimMode":"mott","trim5PrimeQuality":true}"#;
        assert_eq!(
            execute_seq_trim(b"@r\nACGT\n+\nIIII\n", bad_cfg)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        let phred64_cfg = br#"{"phredOffset":64}"#;
        let err = execute_seq_trim(b"@r\nACGT\n+\nI!II\n", phred64_cfg).unwrap_err();
        assert_eq!(err.status, STATUS_INPUT);
        assert_eq!(err.kind, "invalid_quality_score");
    }

    #[test]
    fn stream_port_order_matches_manifest() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["reads"]"#);
    }

    #[test]
    fn stream_incremental_output_and_chunk_parity() {
        let cfg = br#"{"adapter3Prime":"AGATCGGAAG","adapterMinOverlap":5,"minLength":6,"phredOffset":33,"qualityThreshold":20,"qualityTrimMode":"mott","trim5PrimeQuality":false,"trimLeft":0,"trimRight":0}"#;
        let input = b"@r1\nACGTACGTAGATCGGAAGTT\n+\nIIIIIIIIIIIIIIIIIIII\n@r2\r\nGGGCCCAAATTT\r\n+\r\nIIIIII!!!!!I\r\n@r3\nACG\n+\nIII\n";
        let single = execute_seq_trim(input, cfg).unwrap();
        let (out_1, push_1) = run_stream(input, cfg, b"{}", 1).unwrap();
        let (out_13, push_13) = run_stream(input, cfg, b"{}", 13).unwrap();
        let (out_64k, push_64k) = run_stream(input, cfg, b"{}", 65536).unwrap();
        assert_eq!(out_1, single);
        assert_eq!(out_13, single);
        assert_eq!(out_64k, single);
        assert_eq!(push_1, single.len());
        assert_eq!(push_13, single.len());
        assert_eq!(push_64k, single.len());
    }

    #[test]
    fn stream_error_and_limit_parity() {
        let phred64_cfg = br#"{"phredOffset":64}"#;
        let bad = b"@r1\nACGT\n+\nIIII\n@r2\nACGT\n+\nI!II\n";
        let single_err = execute_seq_trim(bad, phred64_cfg).unwrap_err();
        let (st, body) = run_stream(bad, phred64_cfg, b"{}", 13).unwrap_err();
        assert_eq!(st, single_err.status);
        assert_eq!(body.as_bytes(), single_err.to_canonical_json());

        let (st, body) = run_stream(
            b"@r1\nACGT\n+\nIIII\n@r2\nACGT\n+\nIIII\n",
            br#"{"phredOffset":33}"#,
            br#"{"maxRecords":1}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#));
    }
}
