//! WebAssembly `moonwater-abi-v2` + `moonwater-stream-v1` entry point for
//! `moonwater.tree-infer`.

#![forbid(unsafe_code)]

use moonwater_tree_infer::{infer, parse_config, Error, Limits, TreeInferStream};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

const WASM_MAX_HEADER_BYTES: usize = 4 * 1024 * 1024;
const WASM_MAX_MODEL_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_NODES: usize = 1_000_000;
const WASM_MAX_TREES: usize = 50_000;
const WASM_MAX_TREE_DEPTH: usize = 1_024;
const WASM_MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;

/// Declared `moonwater-stream-v1` port ingestion order (`model` first, then `features`).
pub const STREAM_PORT_ORDER: &[&str] = &["model", "features"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_tree_infer(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut model: Option<&[u8]> = None;
    let mut features: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "model" => {
                if model.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `model`"));
                }
            }
            "features" => {
                if features.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `features`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.tree-infer (expected `model` and `features`)"
                )));
            }
        }
    }

    let model_bytes = model.ok_or_else(|| {
        AbiError::config("missing required input port `model` for moonwater.tree-infer")
    })?;
    let features_bytes = features.ok_or_else(|| {
        AbiError::config("missing required input port `features` for moonwater.tree-infer")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_HEADER_BYTES,
        WASM_MAX_MODEL_BYTES,
        WASM_MAX_NODES,
        WASM_MAX_TREES,
        WASM_MAX_TREE_DEPTH,
        WASM_MAX_INPUT_BYTES,
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORDS,
    );
    let report = infer(model_bytes, features_bytes, &config, &limits).map_err(map_error)?;
    Ok(report.to_canonical_json())
}

struct TreeInferSession {
    stream: TreeInferStream,
}

impl StreamSession for TreeInferSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "model" => self.stream.push_model(chunk).map_err(map_error)?,
            "features" => self.stream.push_features(chunk).map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.tree-infer"
                )));
            }
        }
        Ok(())
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "model" => self.stream.end_model().map_err(map_error)?,
            "features" => self.stream.end_features().map_err(map_error)?,
            other => {
                return Err(AbiError::config(format!(
                    "unknown streaming port `{other}` for moonwater.tree-infer"
                )));
            }
        }
        Ok(())
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let report = self.stream.finish().map_err(map_error)?;
        out.extend_from_slice(&report.to_canonical_json());
        Ok(())
    }
}

pub fn begin_tree_infer_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let max_input = saturate_usize(meta.effective_max_input_bytes());
    let limits = Limits::new(
        WASM_MAX_HEADER_BYTES,
        max_input,
        WASM_MAX_NODES,
        WASM_MAX_TREES,
        WASM_MAX_TREE_DEPTH,
        max_input,
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
    );
    let stream = TreeInferStream::new(config, limits).map_err(map_error)?;
    Ok(Box::new(TreeInferSession { stream }))
}

fn map_error(err: Error) -> AbiError {
    if err.is_config() {
        AbiError::config(err.to_string())
    } else if err.is_limit() {
        AbiError::limit(err.kind_name(), err.to_string())
    } else {
        AbiError::input(err.kind_name(), err.to_string(), err.line(), None)
    }
}

export_moonwater_abi_v2!(execute_tree_infer);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_tree_infer_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        output_bytes, stream_begin_slice, stream_end_port_slice, stream_finish_abi,
        stream_port_order_abi, stream_push_slice, STATUS_OK,
    };

    fn demo_json_model() -> Vec<u8> {
        br#"{
            "format": "moonwater-tree-json-v1",
            "featureNames": ["cg1", "cg2"],
            "classLabels": ["neg", "pos"],
            "splitOperator": "lt",
            "link": "sigmoid",
            "treeRoots": [0],
            "treeClassIndex": [0],
            "treeWeights": [1.0],
            "baseScores": [0.0],
            "featureIndices": [0, -1, -1],
            "thresholds": [0.5, -1.0, 2.0],
            "leftChildren": [1, -1, -1],
            "rightChildren": [2, -1, -1],
            "nodeFlags": [1, 0, 0]
        }"#
        .to_vec()
    }

    #[test]
    fn stream_matches_abi_v2_across_chunk_sizes() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["model","features"]"#);
        let model = demo_json_model();
        let feats = b"feature_id\tvalue\tobserved\tvalid_cov\tmod_count\ncg1\t0.5\t1\t5\t5\ncg2\tNA\t0\t0\t0\n";
        let cfg = br#"{"modelFormat":"json"}"#;
        let single = execute_tree_infer(&[("model", &model), ("features", feats)], cfg).unwrap();
        for chunk in [1usize, 7, 67, 4096] {
            assert_eq!(
                stream_begin_slice(STREAM_PORT_ORDER, cfg, b"{}", begin_tree_infer_stream),
                STATUS_OK
            );
            for c in model.chunks(chunk) {
                assert_eq!(stream_push_slice(b"model", c), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"model"), STATUS_OK);
            for c in feats.chunks(chunk) {
                assert_eq!(stream_push_slice(b"features", c), STATUS_OK);
            }
            assert_eq!(stream_end_port_slice(b"features"), STATUS_OK);
            assert_eq!(stream_finish_abi(), STATUS_OK);
            assert_eq!(output_bytes(), single, "chunk={chunk}");
        }
    }
}
