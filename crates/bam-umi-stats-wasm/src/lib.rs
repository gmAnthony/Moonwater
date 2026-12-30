//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` entry point for
//! `moonwater.bam-umi-stats`.

#![forbid(unsafe_code)]

use moonwater_bam_umi_stats::{
    analyze, parse_config, BamUmiStats, BamUmiStatsStream, Error, Limits,
};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
const WASM_MAX_FAMILIES: usize = 500_000;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.bam-umi-stats`.
pub const STREAM_PORT_ORDER: &[&str] = &["alignments"];

pub fn execute_bam_umi_stats(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(WASM_MAX_DECOMPRESSED_BYTES, WASM_MAX_FAMILIES);
    let stats = analyze(input, &config, limits).map_err(map_error)?;
    Ok(stats.to_canonical_json())
}

struct BamUmiStatsStreamSession {
    stream: Option<BamUmiStatsStream>,
    completed: Option<BamUmiStats>,
}

impl StreamSession for BamUmiStatsStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-umi-stats"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        stream.push(chunk).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-umi-stats"
            )));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        let stats = stream.finish().map_err(map_error)?;
        self.completed = Some(stats);
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let stats = self.completed.ok_or_else(|| {
            AbiError::config("cannot finish streaming session: port `alignments` has not ended")
        })?;
        out.extend_from_slice(&stats.to_canonical_json());
        Ok(())
    }
}

pub fn begin_bam_umi_stats_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes(), WASM_MAX_FAMILIES);
    Ok(Box::new(BamUmiStatsStreamSession {
        stream: Some(BamUmiStatsStream::new(config, limits)),
        completed: None,
    }))
}

fn map_error(err: Error) -> AbiError {
    match err {
        Error::InvalidConfig(msg) => AbiError::config(msg),
        e if e.is_limit() => AbiError::limit(e.kind_name(), e.to_string()),
        other => AbiError::input(
            other.kind_name(),
            other.to_string(),
            None,
            other.record_index(),
        ),
    }
}

export_moonwater_abi_v1!(execute_bam_umi_stats);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bam_umi_stats_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_umi_stats::BGZF_EOF_BLOCK;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_OK,
    };

    fn minimal_empty_bam() -> Vec<u8> {
        let mut out = vec![
            0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00, 0x42, 0x43,
            0x02, 0x00, 0x21, 0x00, 0x73, 0x72, 0xf4, 0x65, 0x64, 0x80, 0x02, 0x00, 0x7c, 0xb1,
            0x74, 0xcc, 0x0c, 0x00, 0x00, 0x00,
        ];
        out.extend_from_slice(&BGZF_EOF_BLOCK);
        out
    }

    #[test]
    fn executes_and_streams_empty_bam_and_rejects_bad_inputs() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["alignments"]"#);

        let bam = minimal_empty_bam();
        let sync = execute_bam_umi_stats(&bam, b"{}").unwrap();
        let text = std::str::from_utf8(&sync).unwrap();
        assert!(text.contains("\"bgzfEofPresent\":true"));
        assert!(text.contains("\"distinctFamilies\":0"));

        for chunk_sz in [5usize, 1] {
            assert_eq!(
                stream_begin_slice(STREAM_PORT_ORDER, b"{}", b"{}", begin_bam_umi_stats_stream),
                STATUS_OK
            );
            for chunk in bam.chunks(chunk_sz) {
                assert_eq!(stream_push_slice(b"alignments", chunk), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"alignments"), STATUS_OK);
            assert_eq!(stream_finish_abi(), STATUS_OK);
            assert_eq!(output_bytes(), sync);
        }

        assert_eq!(
            execute_bam_umi_stats(&bam, b"{\"unknown\":1}")
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            execute_bam_umi_stats(b"@HD\tVN:1.6\n", b"{}")
                .unwrap_err()
                .status,
            STATUS_INPUT
        );
    }
}
