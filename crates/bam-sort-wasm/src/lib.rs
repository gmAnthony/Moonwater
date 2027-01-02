//! WebAssembly `moonwater-abi-v1` + `moonwater-stream-v1` + additive zero-host-import
//! OPFS spill-sort entry point for `moonwater.bam-sort`.
//!
//! Tool ID: `moonwater.bam-sort`
//! Version: `0.1.0`
//! Contract: `specs/tools/bam-sort-v1.md` (ADR-0038)
//! License: `MIT OR Apache-2.0`
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! All BAM decoding, arena run buffering, deterministic sorting, spill run
//! serialization, and BGZF encoding live in `moonwater-bam-sort`
//! (`#![forbid(unsafe_code)]`, 0 new external crates, 0 WASM host imports),
//! and all linear-memory FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bam_sort::{
    parse_config, sort_to_vec, BamSortStream, BamSpillSorter, Error, Limits, SpillSortAction,
    SpillSortFinishAction,
};
use moonwater_wasm_abi::{
    export_moonwater_abi_v1, export_moonwater_spill_sort_v1, export_moonwater_stream_v1, AbiError,
    SpillSortFinish, SpillSortSession, SpillSortStep, StreamMeta, StreamSession,
};

/// Defensive decompressed BAM byte cap for legacy whole-buffer `mw_execute` runs (64 MiB).
const WASM_MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Declared `moonwater-stream-v1` port ingestion order for `moonwater.bam-sort`.
pub const STREAM_PORT_ORDER: &[&str] = &["alignments"];

pub fn execute_bam_sort(input: &[u8], config_bytes: &[u8]) -> Result<Vec<u8>, AbiError> {
    let config = parse_config(config_bytes).map_err(map_error)?;
    let limits = Limits::new(WASM_MAX_DECOMPRESSED_BYTES);
    sort_to_vec(input, &config, &limits).map_err(map_error)
}

struct BamSortStreamSession {
    stream: Option<BamSortStream>,
    ended: bool,
}

impl StreamSession for BamSortStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-sort"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        stream.push(chunk).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-sort"
            )));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        stream.finish(out).map_err(map_error)?;
        self.ended = true;
        Ok(())
    }

    fn finish(self: Box<Self>, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `alignments` has not ended",
            ));
        }
        Ok(())
    }
}

pub fn begin_bam_sort_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(map_error)?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes());
    let stream = BamSortStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(BamSortStreamSession {
        stream: Some(stream),
        ended: false,
    }))
}

struct BamSpillSortSession {
    inner: BamSpillSorter,
}

impl SpillSortSession for BamSpillSortSession {
    fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<SpillSortStep, AbiError> {
        match self.inner.push(chunk, out).map_err(map_error)? {
            SpillSortAction::Continue => Ok(SpillSortStep::Continue),
            SpillSortAction::SpillRunReady => Ok(SpillSortStep::SpillRunReady),
        }
    }

    fn ack_spill(&mut self) -> Result<(), AbiError> {
        self.inner.ack_spill().map_err(map_error)
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<SpillSortFinish, AbiError> {
        match self.inner.finish(out).map_err(map_error)? {
            SpillSortFinishAction::DirectOutput => Ok(SpillSortFinish::DirectOutput),
            SpillSortFinishAction::FinalSpillRun => Ok(SpillSortFinish::FinalSpillRun),
        }
    }
}

pub fn begin_spill_sort(
    max_memory_bytes: u64,
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn SpillSortSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(map_error)?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes())
        .with_max_memory_bytes(max_memory_bytes);
    let inner = BamSpillSorter::new(config, limits).map_err(map_error)?;
    Ok(Box::new(BamSpillSortSession { inner }))
}

fn map_error(err: Error) -> AbiError {
    match &err {
        Error::InvalidConfig(msg) => AbiError::config(msg.clone()),
        _ if err.is_limit() || err.exit_code() == 1 => {
            AbiError::limit(err.kind_name(), err.to_string())
        }
        _ => AbiError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

export_moonwater_abi_v1!(execute_bam_sort);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_bam_sort_stream);
export_moonwater_spill_sort_v1!(begin_spill_sort);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_sort::BGZF_EOF_BLOCK;
    use moonwater_wasm_abi::{
        output_bytes, spill_sort_ack_spill_abi, spill_sort_begin_slice, spill_sort_finish_abi,
        spill_sort_push_slice, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_CONFIG, STATUS_FINAL_SPILL_RUN,
        STATUS_INPUT, STATUS_OK, STATUS_SPILL_RUN_READY,
    };

    const UNSORTED_BAM: &[u8] = include_bytes!("../../bam-sort/fixtures/unsorted.bam");

    fn run_stream(
        bam: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_bam_sort_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for chunk in bam.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"alignments", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"alignments");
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
    fn stream_v1_and_spill_sort_zero_spill_match_abi_v1_bit_for_bit() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["alignments"]"#);

        for cfg in [
            b"{}".as_slice(),
            br#"{"sortOrder":"queryname","querynameOrder":"natural"}"#.as_slice(),
            br#"{"sortOrder":"queryname","querynameOrder":"lexicographical"}"#.as_slice(),
        ] {
            let oneshot = execute_bam_sort(UNSORTED_BAM, cfg).unwrap();
            assert!(oneshot.ends_with(&BGZF_EOF_BLOCK));

            for chunk_size in [1usize, 17, 67, 4096] {
                let streamed = run_stream(UNSORTED_BAM, cfg, b"{}", chunk_size).unwrap();
                assert_eq!(streamed, oneshot, "stream chunk_size={chunk_size}");
            }

            // Zero-spill path through SpillSortSession (1 MiB budget on small fixture).
            assert_eq!(
                spill_sort_begin_slice(1024 * 1024, cfg, b"{}", begin_spill_sort),
                STATUS_OK
            );
            for chunk in UNSORTED_BAM.chunks(29) {
                let rc = spill_sort_push_slice(chunk);
                assert_eq!(rc, STATUS_OK);
            }
            assert_eq!(spill_sort_finish_abi(), STATUS_OK);
            assert_eq!(output_bytes(), oneshot);
        }
    }

    #[test]
    fn rejects_invalid_config_small_memory_and_plain_sam() {
        assert_eq!(
            spill_sort_begin_slice(1024, b"{}", b"{}", begin_spill_sort),
            STATUS_CONFIG
        );
        let err = run_stream(UNSORTED_BAM, br#"{"bad":true}"#, b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_CONFIG);

        let err = run_stream(b"@HD\tVN:1.6\n", b"{}", b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_INPUT);

        // Verify STATUS_SPILL_RUN_READY / STATUS_FINAL_SPILL_RUN constants stay wired.
        assert_eq!(STATUS_SPILL_RUN_READY, 10);
        assert_eq!(STATUS_FINAL_SPILL_RUN, 13);
        let _ = spill_sort_ack_spill_abi;
    }
}
