//! WebAssembly `moonwater-stream-v2` variadic entry point for `moonwater.vcf-concat`.
//!
//! All VCF 4.x parsing, header compatibility checks, and monotonic shard
//! verification live in `moonwater-vcf-concat` (`#![forbid(unsafe_code)]`,
//! `0` external crates, ADR-0033), and all linear-memory FFI lives in
//! `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_vcf_concat::{parse_config, Error, Limits, VcfConcatStream};
use moonwater_wasm_abi::{
    export_moonwater_stream_v2, AbiError, StreamMeta, StreamPortSpec, StreamSession,
};

/// Declared `moonwater-stream-v2` port descriptors for `moonwater.vcf-concat`.
pub const STREAM_PORT_SPECS: &[StreamPortSpec] = &[StreamPortSpec::variadic("variants", 1)];

struct VcfConcatStreamSession {
    stream: Option<VcfConcatStream>,
    ended: bool,
}

impl StreamSession for VcfConcatStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "variants" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.vcf-concat"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `variants` has already reached EOF"))?;
        stream.push(chunk, out).map_err(map_error)?;
        Ok(())
    }

    fn end_item(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "variants" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.vcf-concat"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `variants` has already reached EOF"))?;
        stream.end_item(out).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "variants" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.vcf-concat"
            )));
        }
        if self.ended {
            return Err(AbiError::config("port `variants` has already reached EOF"));
        }
        self.ended = true;
        Ok(())
    }

    fn finish(mut self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if !self.ended {
            return Err(AbiError::config(
                "cannot finish streaming session: port `variants` has not ended",
            ));
        }
        let stream = self
            .stream
            .take()
            .ok_or_else(|| AbiError::config("vcf-concat stream already finalized"))?;
        stream.finish(out).map_err(map_error)?;
        Ok(())
    }
}

pub fn begin_vcf_concat_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        usize::try_from(meta.effective_max_line_bytes()).unwrap_or(usize::MAX),
        usize::try_from(meta.effective_max_records()).unwrap_or(usize::MAX),
    );
    let max_items = usize::try_from(meta.effective_max_items()).unwrap_or(usize::MAX);
    let stream = VcfConcatStream::with_max_items(config, limits, max_items);
    Ok(Box::new(VcfConcatStreamSession {
        stream: Some(stream),
        ended: false,
    }))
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
        _ => AbiError::input(err.kind_name(), err.to_string(), err.line(), err.record()),
    }
}

export_moonwater_stream_v2!(STREAM_PORT_SPECS, begin_vcf_concat_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_vcf_concat::{concat_slices, Config};
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_v2_slice, stream_end_item_slice, stream_end_port_slice,
        stream_finish_abi, stream_port_order_v2_abi, stream_port_specs_abi, stream_push_slice,
        STATUS_CONFIG, STATUS_INPUT, STATUS_OK,
    };

    const SHARD1: &[u8] = include_bytes!("../../vcf-concat/fixtures/shard1.vcf");
    const SHARD2: &[u8] = include_bytes!("../../vcf-concat/fixtures/shard2.vcf");

    fn run_stream_v2(
        items: &[&[u8]],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_v2_slice(STREAM_PORT_SPECS, config, meta, begin_vcf_concat_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let mut out = Vec::new();
        for item in items {
            for chunk in item.chunks(chunk_size.max(1)) {
                let st = stream_push_slice(b"variants", chunk);
                if st != STATUS_OK {
                    return Err((st, String::from_utf8(output_bytes()).unwrap()));
                }
                out.extend_from_slice(&output_bytes());
            }
            let st = stream_end_item_slice(b"variants");
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
            out.extend_from_slice(&output_bytes());
        }
        let st = stream_end_port_slice(b"variants");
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
    fn stream_v2_port_specs_and_chunk_invariance_match_core() {
        assert_eq!(stream_port_order_v2_abi(STREAM_PORT_SPECS), STATUS_OK);
        assert_eq!(output_bytes(), br#"["variants"]"#);
        assert_eq!(stream_port_specs_abi(STREAM_PORT_SPECS), STATUS_OK);
        assert_eq!(
            output_bytes(),
            br#"[{"minItems":1,"name":"variants","variadic":true}]"#
        );

        let expected = concat_slices(&[SHARD1, SHARD2], &Config::default(), Limits::default())
            .unwrap();
        for chunk_size in [1usize, 9, 47, 4096] {
            let got = run_stream_v2(&[SHARD1, SHARD2], b"{}", b"{}", chunk_size).unwrap();
            assert_eq!(got, expected, "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn rejects_invalid_config_zero_items_and_overlapping_shards() {
        let err = run_stream_v2(&[], b"{}", b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_CONFIG);

        let err = run_stream_v2(&[SHARD1], br#"{"bad":true}"#, b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_CONFIG);

        let err = run_stream_v2(&[SHARD2, SHARD1], b"{}", b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_INPUT);
    }
}
