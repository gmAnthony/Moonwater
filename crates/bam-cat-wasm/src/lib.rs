//! WebAssembly `moonwater-stream-v2` entry point for `moonwater.bam-cat`.
//!
//! All zero-recompression BGZF BAM block splicing and header validation live
//! in `moonwater-bam-cat` (`#![forbid(unsafe_code)]`, ADR-0026 reusing
//! ADR-0004/ADR-0012 `moonwater-bamio`), and all linear-memory FFI lives in
//! `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_bam_cat::{parse_config, BamCatStream, Error, Limits};
use moonwater_wasm_abi::{
    export_moonwater_stream_v2, AbiError, StreamMeta, StreamPortSpec, StreamSession,
};

/// Declared `moonwater-stream-v2` port descriptors for `moonwater.bam-cat`.
pub const STREAM_PORT_SPECS: &[StreamPortSpec] = &[StreamPortSpec::variadic("alignments", 1)];

struct BamCatStreamSession {
    stream: Option<BamCatStream>,
    ended: bool,
}

impl StreamSession for BamCatStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-cat"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        stream.push(chunk, out).map_err(map_error)?;
        Ok(())
    }

    fn end_item(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-cat"
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| AbiError::config("port `alignments` has already reached EOF"))?;
        stream.end_item(out).map_err(map_error)?;
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        if port != "alignments" {
            return Err(AbiError::config(format!(
                "unknown streaming port `{port}` for moonwater.bam-cat"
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
            .ok_or_else(|| AbiError::config("bam-cat stream already finalized"))?;
        stream.finish(out).map_err(map_error)?;
        Ok(())
    }
}

pub fn begin_bam_cat_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(meta.effective_max_decompressed_bytes());
    let stream = BamCatStream::with_max_items(config, limits, meta.effective_max_items())
        .map_err(map_error)?;
    Ok(Box::new(BamCatStreamSession {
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
        _ => AbiError::input(err.kind_name(), err.to_string(), None, None),
    }
}

export_moonwater_stream_v2!(STREAM_PORT_SPECS, begin_bam_cat_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_bam_cat::{concat_slices, Config, BGZF_EOF_BLOCK};
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_v2_slice, stream_end_item_slice, stream_end_port_slice,
        stream_finish_abi, stream_port_order_v2_abi, stream_port_specs_abi, stream_push_slice,
        STATUS_CONFIG, STATUS_INPUT, STATUS_OK,
    };

    const SAMPLE_BAM: &[u8] = include_bytes!("../../bam-stats/fixtures/sample.bam");

    fn run_stream_v2(
        items: &[&[u8]],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_v2_slice(STREAM_PORT_SPECS, config, meta, begin_bam_cat_stream);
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

    #[test]
    fn stream_v2_port_specs_and_chunk_invariance_match_core() {
        assert_eq!(stream_port_order_v2_abi(STREAM_PORT_SPECS), STATUS_OK);
        assert_eq!(output_bytes(), br#"["alignments"]"#);
        assert_eq!(stream_port_specs_abi(STREAM_PORT_SPECS), STATUS_OK);
        assert_eq!(
            output_bytes(),
            br#"[{"minItems":1,"name":"alignments","variadic":true}]"#
        );

        let expected = concat_slices(
            &[SAMPLE_BAM, SAMPLE_BAM],
            &Config::default(),
            Limits::default(),
        )
        .unwrap();
        assert!(expected.ends_with(&BGZF_EOF_BLOCK));

        for chunk_size in [1usize, 13, 67, 4096] {
            let got = run_stream_v2(&[SAMPLE_BAM, SAMPLE_BAM], b"{}", b"{}", chunk_size).unwrap();
            assert_eq!(got, expected, "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn rejects_invalid_config_zero_items_and_non_bgzf() {
        let err = run_stream_v2(&[], b"{}", b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_CONFIG);

        let err = run_stream_v2(&[SAMPLE_BAM], br#"{"bad":true}"#, b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_CONFIG);

        let err = run_stream_v2(&[b"@HD\tVN:1.6\n"], b"{}", b"{}", 64).unwrap_err();
        assert_eq!(err.0, STATUS_INPUT);
    }
}
