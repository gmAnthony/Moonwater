//! WebAssembly `moonwater-stream-v2` + additive zero-host-import demand-paged merge
//! entry point for `moonwater.bam-merge`.
//!
//! Tool ID: `moonwater.bam-merge`
//! Version: `0.1.0`
//! Contract: `specs/tools/bam-merge-v1.md` (ADR-0038)
//! License: `MIT OR Apache-2.0`
//!
//! Provenance notice: This crate is designed to be inspected and copied
//! directly into your own codebase. If you modify these files, update their
//! provenance identifiers—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! All BAM decoding, header merging, k-way merge ordering, and BGZF encoding live
//! in `moonwater-bam-merge` (`#![forbid(unsafe_code)]`, 0 new external crates,
//! 0 WASM host imports), and all linear-memory FFI lives in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bam_merge::{
    parse_config, BamDemandMerge, BamMergeStream, DemandMergeAction, Error, Limits,
};
use moonwater_wasm_abi::{
    export_moonwater_demand_merge_v1, export_moonwater_stream_v2, AbiError, DemandMergeSession,
    DemandMergeStep, StreamMeta, StreamPortSpec, StreamSession,
};

/// Declared `moonwater-stream-v2` port descriptors for `moonwater.bam-merge`.
pub const STREAM_PORT_SPECS: &[StreamPortSpec] = &[StreamPortSpec::variadic("alignments", 1)];

struct BamMergeStreamSession {
    stream: Option<BamMergeStream>,
    ended: bool,
}

impl StreamSession for BamMergeStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-merge"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        stream.push(chunk).map_err(map_error)?;
        Ok(())
    }

    fn end_item(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-merge"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        stream.end_item().map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-merge"
            )));
        }
        if self.ended {
            return Err(AbiError::config(
                "port `alignments` has already reached EOF",
            ));
        }
        self.ended = true;
        Ok(())
    }

    fn finish(mut self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `alignments` has not ended",
            ));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("bam-merge stream already finalized"))?;
        stream.finish(out).map_err(map_error)?;
        Ok(())
    }
}

pub fn begin_bam_merge_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(map_error)?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes())
        .with_max_items(meta.effective_max_items());
    let stream =
        BamMergeStream::new(config, limits, meta.effective_max_input_bytes()).map_err(map_error)?;
    Ok(Box::new(BamMergeStreamSession {
        stream: Some(stream),
        ended: false,
    }))
}

struct BamDemandMergeSession {
    inner: BamDemandMerge,
}

impl DemandMergeSession for BamDemandMergeSession {
    fn step(&mut self, out: &mut Vec<u8>) -> Result<DemandMergeStep, AbiError> {
        match self.inner.step(out).map_err(map_error)? {
            DemandMergeAction::OutputChunk => Ok(DemandMergeStep::OutputChunk),
            DemandMergeAction::NeedShard(idx) => Ok(DemandMergeStep::NeedShard(idx)),
            DemandMergeAction::Done => Ok(DemandMergeStep::Done),
        }
    }

    fn push_shard(&mut self, shard_index: u32, chunk: &[u8]) -> Result<(), AbiError> {
        self.inner.push_shard(shard_index, chunk).map_err(map_error)
    }

    fn end_shard(&mut self, shard_index: u32) -> Result<(), AbiError> {
        self.inner.end_shard(shard_index).map_err(map_error)
    }
}

pub fn begin_demand_merge(
    shard_count: u32,
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn DemandMergeSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(map_error)?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes())
        .with_max_items(meta.effective_max_items());
    let inner = BamDemandMerge::new(shard_count, config, limits).map_err(map_error)?;
    Ok(Box::new(BamDemandMergeSession { inner }))
}

fn map_error(err: Error) -> AbiError {
    match &err {
        Error::InvalidConfig(msg) => AbiError::config(msg.clone()),
        Error::TooFewInputItems | Error::UnterminatedStreamItem => {
            AbiError::config_kind(err.kind_name(), err.to_string())
        }
        _ if err.is_limit() || err.exit_code() == 1 => {
            AbiError::limit(err.kind_name(), err.to_string())
        }
        _ => AbiError::input(err.kind_name(), err.to_string(), None, err.record_index()),
    }
}

export_moonwater_stream_v2!(STREAM_PORT_SPECS, begin_bam_merge_stream);
export_moonwater_demand_merge_v1!(begin_demand_merge);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_merge::{merge_slices, Config, BGZF_EOF_BLOCK};
    use moonwater_wasm_abi::{
        demand_merge_begin_slice, demand_merge_end_shard_abi, demand_merge_push_shard_slice,
        demand_merge_step_abi, output_bytes, stream_begin_v2_slice, stream_end_item_slice,
        stream_end_port_slice, stream_finish_abi, stream_port_order_v2_abi, stream_port_specs_abi,
        stream_push_slice, STATUS_CONFIG, STATUS_INPUT, STATUS_NEED_SHARD, STATUS_OK,
        STATUS_OUTPUT_CHUNK,
    };

    const SHARD1: &[u8] = include_bytes!("../../bam-merge/fixtures/shard1.bam");
    const SHARD2: &[u8] = include_bytes!("../../bam-merge/fixtures/shard2.bam");
    const UNSORTED: &[u8] = include_bytes!("../../bam-merge/fixtures/unsorted.bam");

    fn run_stream_v2(
        items: &[&[u8]],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_v2_slice(STREAM_PORT_SPECS, config, meta, begin_bam_merge_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for item in items {
            for chunk in item.chunks(chunk_size.max(1)) {
                let st = stream_push_slice(b"alignments", chunk);
                if st != STATUS_OK {
                    return Err((st, String::from_utf8(output_bytes()).unwrap()));
                }
                out.extend_from_slice(&output_bytes());
            }
            let st = stream_end_item_slice(b"alignments");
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

    fn run_demand_merge(
        shards: &[&[u8]],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = demand_merge_begin_slice(shards.len() as u32, config, meta, begin_demand_merge);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut offsets = vec![0usize; shards.len()];
        let mut out = Vec::new();
        loop {
            let st = demand_merge_step_abi();
            match st {
                STATUS_OUTPUT_CHUNK => {
                    out.extend_from_slice(&output_bytes());
                }
                STATUS_NEED_SHARD => {
                    let msg = String::from_utf8(output_bytes()).unwrap();
                    let prefix = "{\"shardIndex\":";
                    let idx_str = msg
                        .strip_prefix(prefix)
                        .and_then(|s| s.strip_suffix('}'))
                        .expect("valid shardIndex JSON");
                    let idx: u32 = idx_str.parse().unwrap();
                    let s = idx as usize;
                    if offsets[s] >= shards[s].len() {
                        let rc = demand_merge_end_shard_abi(idx);
                        if rc != STATUS_OK {
                            return Err((rc, String::from_utf8(output_bytes()).unwrap()));
                        }
                    } else {
                        let end = (offsets[s] + chunk_size.max(1)).min(shards[s].len());
                        let rc = demand_merge_push_shard_slice(idx, &shards[s][offsets[s]..end]);
                        if rc != STATUS_OK {
                            return Err((rc, String::from_utf8(output_bytes()).unwrap()));
                        }
                        offsets[s] = end;
                    }
                }
                STATUS_OK => {
                    out.extend_from_slice(&output_bytes());
                    return Ok(out);
                }
                err_status => {
                    return Err((err_status, String::from_utf8(output_bytes()).unwrap()));
                }
            }
        }
    }

    #[test]
    fn stream_v2_and_demand_merge_match_core_bit_for_bit() {
        assert_eq!(stream_port_order_v2_abi(STREAM_PORT_SPECS), STATUS_OK);
        assert_eq!(output_bytes(), br#"["alignments"]"#);
        assert_eq!(stream_port_specs_abi(STREAM_PORT_SPECS), STATUS_OK);
        assert_eq!(
            output_bytes(),
            br#"[{"minItems":1,"name":"alignments","variadic":true}]"#
        );

        let expected =
            merge_slices(&[SHARD1, SHARD2], &Config::default(), Limits::default()).unwrap();
        assert!(expected.ends_with(&BGZF_EOF_BLOCK));

        for chunk_size in [1usize, 17, 67, 4096] {
            let s_out = run_stream_v2(&[SHARD1, SHARD2], b"{}", b"{}", chunk_size).unwrap();
            assert_eq!(s_out, expected, "stream_v2 chunk_size={chunk_size}");

            let d_out = run_demand_merge(&[SHARD1, SHARD2], b"{}", b"{}", chunk_size).unwrap();
            assert_eq!(d_out, expected, "demand_merge chunk_size={chunk_size}");
        }
    }

    #[test]
    fn rejects_unsorted_invalid_config_and_zero_shards() {
        let err = run_stream_v2(&[], b"{}", b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_CONFIG);

        let err = run_stream_v2(&[SHARD1], br#"{"bad":true}"#, b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_CONFIG);

        let err = run_stream_v2(&[UNSORTED], b"{}", b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_INPUT);
        assert!(err.1.contains("\"unsorted_bam\""));

        let err = run_demand_merge(&[UNSORTED], b"{}", b"{}", 19).unwrap_err();
        assert_eq!(err.0, STATUS_INPUT);
        assert!(err.1.contains("\"unsorted_bam\""));
    }
}
