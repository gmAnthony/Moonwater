//! WebAssembly `moonwater-abi-v2` + `moonwater-stream-v1` entry point for
//! `moonwater.bam-bin-counts`.

#![forbid(unsafe_code)]

use moonwater_bam_bin_counts::{count_bins, parse_config, BamBinCountsStream, Error, Limits};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_WINDOWS: usize = 500_000;

/// Declared `moonwater-stream-v1` port ingestion order (`windows` first, then `alignments`).
pub const STREAM_PORT_ORDER: &[&str] = &["windows", "alignments"];

pub fn execute_bam_bin_counts(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut alignments: Option<&[u8]> = None;
    let mut windows: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "alignments" => {
                if alignments.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `alignments`"));
                }
            }
            "windows" => {
                if windows.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `windows`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.bam-bin-counts (expected `windows` and `alignments`)"
                )));
            }
        }
    }

    let alignments_bytes = alignments.ok_or_else(|| {
        AbiError::config("missing required input port `alignments` for moonwater.bam-bin-counts")
    })?;
    let windows_bytes = windows.unwrap_or(b"");

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_DECOMPRESSED_BYTES,
        WASM_MAX_LINE_BYTES,
        WASM_MAX_WINDOWS,
    );
    let result =
        count_bins(alignments_bytes, windows_bytes, &config, &limits).map_err(map_error)?;
    Ok(result.to_tsv_bytes())
}

struct BamBinCountsSession {
    stream: BamBinCountsStream,
}

impl StreamSession for BamBinCountsSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "windows" => self.stream.push_windows(chunk).map_err(map_error)?,
            "alignments" => self.stream.push_alignments(chunk).map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.bam-bin-counts"
                )));
            }
        }
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "windows" => self.stream.end_windows().map_err(map_error)?,
            "alignments" => self.stream.end_alignments().map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.bam-bin-counts"
                )));
            }
        }
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let result = self.stream.finish().map_err(map_error)?;
        out.extend_from_slice(&result.to_tsv_bytes());
        Ok(())
    }
}

pub fn begin_bam_bin_counts_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        meta.effective_max_decompressed_bytes(),
        usize::try_from(meta.effective_max_line_bytes()).unwrap_or(usize::MAX),
        usize::try_from(meta.effective_max_records()).unwrap_or(usize::MAX),
    );
    let stream = BamBinCountsStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(BamBinCountsSession { stream }))
}

fn map_error(err: Error) -> AbiError {
    if err.is_config() {
        AbiError::config(err.to_string())
    } else if err.is_limit() {
        AbiError::limit(err.kind_name(), err.to_string())
    } else {
        AbiError::input(
            err.kind_name(),
            err.to_string(),
            err.line(),
            err.record_index(),
        )
    }
}

export_moonwater_abi_v2!(execute_bam_bin_counts);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bam_bin_counts_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_OK,
    };

    const SAMPLE_BAM: &[u8] = include_bytes!("../../bam-depth/fixtures/sample.bam");

    #[test]
    fn stream_matches_abi_v2_across_chunk_sizes() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["windows","alignments"]"#);
        let cfg = br#"{"binSizeBp":1000,"pairedEndMode":"all_reads","minMapq":0}"#;
        let single =
            execute_bam_bin_counts(&[("alignments", SAMPLE_BAM), ("windows", b"")], cfg).unwrap();
        for chunk in [1usize, 7, 67, 4096] {
            assert_eq!(
                stream_begin_slice(STREAM_PORT_ORDER, cfg, b"{}", begin_bam_bin_counts_stream),
                STATUS_OK
            );
            assert_eq!(stream_end_port_slice(b"windows"), STATUS_OK);
            for c in SAMPLE_BAM.chunks(chunk) {
                assert_eq!(stream_push_slice(b"alignments", c), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"alignments"), STATUS_OK);
            assert_eq!(stream_finish_abi(), STATUS_OK);
            assert_eq!(output_bytes(), single, "chunk={chunk}");
        }
    }
}
