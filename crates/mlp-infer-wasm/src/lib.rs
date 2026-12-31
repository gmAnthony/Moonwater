//! WebAssembly `moonwater-abi-v2` and `moonwater-stream-v1` entry points for
//! `moonwater.mlp-infer`.
//!
//! All scientific logic lives in `moonwater-mlp-infer` (`#![forbid(unsafe_code)]`),
//! and all linear-memory FFI and envelope decoding live in `moonwater-wasm-abi`.

#![forbid(unsafe_code)]

use moonwater_mlp_infer::{infer, parse_config, Error, Limits, MlpInferStream};
use moonwater_wasm_abi::{
    export_moonwater_abi_v2, export_moonwater_stream_v1, AbiError, StreamMeta, StreamSession,
};

/// Defensive execution limits for legacy whole-buffer browser WASM runs (never alter valid results).
const WASM_MAX_HEADER_BYTES: usize = 4 * 1024 * 1024;
const WASM_MAX_MODEL_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
const WASM_MAX_LINE_BYTES: usize = 1024 * 1024;
const WASM_MAX_RECORDS: usize = 500_000;
const WASM_MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

/// Declared streaming input port order (`moonwater-stream-v1`).
///
/// The `model` safetensors binary is validated, compiled, and its raw buffer
/// freed on `end_port("model")` before `features` streams line-by-line.
pub const STREAM_PORT_ORDER: &[&str] = &["model", "features"];

fn saturate_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

pub fn execute_mlp_infer(
    inputs: &[(&str, &[u8])],
    config_bytes: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut model_stream: Option<&[u8]> = None;
    let mut features_stream: Option<&[u8]> = None;

    for &(name, bytes) in inputs {
        match name {
            "model" => {
                if model_stream.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `model`"));
                }
            }
            "features" => {
                if features_stream.replace(bytes).is_some() {
                    return Err(AbiError::config("duplicate input port `features`"));
                }
            }
            other => {
                return Err(AbiError::config(format!(
                    "unknown input port `{other}` for moonwater.mlp-infer (expected `model` and `features`)"
                )));
            }
        }
    }

    let model_bytes = model_stream.ok_or_else(|| {
        AbiError::config("missing required input port `model` for moonwater.mlp-infer")
    })?;
    let features_bytes = features_stream.ok_or_else(|| {
        AbiError::config("missing required input port `features` for moonwater.mlp-infer")
    })?;

    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let limits = Limits::new(
        WASM_MAX_HEADER_BYTES,
        WASM_MAX_MODEL_BYTES,
        WASM_MAX_INPUT_BYTES,
        WASM_MAX_LINE_BYTES,
        WASM_MAX_RECORDS,
        WASM_MAX_OUTPUT_BYTES,
    );
    let mut output = Vec::new();
    infer(model_bytes, features_bytes, &mut output, &config, &limits).map_err(map_error)?;
    Ok(output)
}

struct MlpInferStreamSession {
    stream: MlpInferStream,
}

impl StreamSession for MlpInferStreamSession {
    fn push(&mut self, port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "model" => {
                self.stream.push_model(chunk).map_err(map_error)?;
                Ok(())
            }
            "features" => {
                self.stream.push_features(chunk).map_err(map_error)?;
                Ok(())
            }
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.mlp-infer"
            ))),
        }
    }

    fn end_port(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        match port {
            "model" => {
                self.stream.end_model().map_err(map_error)?;
                Ok(())
            }
            "features" => {
                self.stream.end_features().map_err(map_error)?;
                Ok(())
            }
            other => Err(AbiError::config(format!(
                "unknown streaming port `{other}` for moonwater.mlp-infer"
            ))),
        }
    }

    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
        let (_report, json) = self.stream.finish().map_err(map_error)?;
        out.extend_from_slice(&json);
        Ok(())
    }
}

pub fn begin_mlp_infer_stream(
    config_bytes: &[u8],
    meta: StreamMeta,
) -> Result<Box<dyn StreamSession>, AbiError> {
    let config = parse_config(config_bytes).map_err(|e| AbiError::config(e.to_string()))?;
    let max_input = saturate_usize(meta.effective_max_input_bytes());
    let limits = Limits::new(
        Limits::DEFAULT_MAX_HEADER_BYTES,
        max_input,
        max_input,
        saturate_usize(meta.effective_max_line_bytes()),
        saturate_usize(meta.effective_max_records()),
        saturate_usize(meta.effective_max_output_bytes()),
    );
    Ok(Box::new(MlpInferStreamSession {
        stream: MlpInferStream::new(config, limits),
    }))
}

fn map_error(err: Error) -> AbiError {
    if err.is_config() {
        AbiError::config(err.to_string())
    } else if err.is_limit() {
        AbiError::limit(err.kind_name(), err.to_string())
    } else {
        AbiError::input(err.kind_name(), err.to_string(), err.line(), err.record())
    }
}

export_moonwater_abi_v2!(execute_mlp_infer);
export_moonwater_stream_v1!(STREAM_PORT_ORDER, begin_mlp_infer_stream);

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_wasm_abi::{
        decode_multi_inputs, encode_multi_inputs, output_bytes, stream_begin_slice,
        stream_end_port_slice, stream_finish_abi, stream_port_order_abi, stream_push_slice,
        STATUS_CONFIG, STATUS_INPUT, STATUS_LIMIT, STATUS_OK,
    };

    const DEMO_MLP: &[u8] = include_bytes!("../../mlp-infer/fixtures/demo-mlp.safetensors");
    const DEMO_BN_F64: &[u8] = include_bytes!("../../mlp-infer/fixtures/demo-bn-f64.safetensors");
    const SAMPLES_TSV: &[u8] = include_bytes!("../../mlp-infer/fixtures/samples.tsv");
    const PROBES_BED: &[u8] = include_bytes!("../../mlp-infer/fixtures/probes.bed");
    const EXPECTED_TSV: &[u8] = include_bytes!("../../mlp-infer/fixtures/expected-tsv.json");
    const EXPECTED_BED: &[u8] = include_bytes!("../../mlp-infer/fixtures/expected-bed-values.json");
    const EXPECTED_BN_F64: &[u8] = include_bytes!("../../mlp-infer/fixtures/expected-bn-f64.json");
    const MALFORMED: &[u8] = include_bytes!("../../mlp-infer/fixtures/malformed.safetensors");
    const NAN_TSV: &[u8] = include_bytes!("../../mlp-infer/fixtures/nan-feature.tsv");

    const TSV_CFG: &[u8] = br#"{"classLabels":["class_alpha","class_beta","class_gamma"],"format":"tsv","layers":[{"type":"linear","weight":"fc1.weight","bias":"fc1.bias"},{"type":"layer_norm","weight":"ln1.weight","bias":"ln1.bias","eps":1e-5},{"type":"activation","fn":"gelu"},{"type":"linear","weight":"fc2.weight","bias":"fc2.bias"}],"outputActivation":"softmax"}"#;
    const BED_CFG: &[u8] = br#"{"classLabels":["class_alpha","class_beta","class_gamma"],"duplicateFeaturePolicy":"reject","featureNameColumn":4,"featureNames":["cg000001","cg000002","cg000003","cg_uncovered"],"format":"bed_values","layers":[{"type":"linear","weight":"fc1.weight","bias":"fc1.bias"},{"type":"layer_norm","weight":"ln1.weight","bias":"ln1.bias","eps":1e-5},{"type":"activation","fn":"gelu"},{"type":"linear","weight":"fc2.weight","bias":"fc2.bias"}],"missingFeaturePolicy":"zero","outputActivation":"softmax","sampleId":"probe_sample_1","valueColumn":5}"#;
    const BN_CFG: &[u8] = br#"{"classLabels":["neg","pos"],"format":"tsv","layers":[{"type":"batch_norm","runningMean":"bn0.running_mean","runningVar":"bn0.running_var","weight":"bn0.weight","bias":"bn0.bias","eps":1e-5},{"type":"activation","fn":"relu"},{"type":"linear","weight":"fc1.weight","bias":"fc1.bias"}],"outputActivation":"sigmoid"}"#;

    fn run_stream(
        model: &[u8],
        features: &[u8],
        config: &[u8],
        meta: &[u8],
        chunk_size: usize,
    ) -> Result<Vec<u8>, (u32, String)> {
        let st = stream_begin_slice(STREAM_PORT_ORDER, config, meta, begin_mlp_infer_stream);
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        for chunk in model.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"model", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
        }
        let st = stream_end_port_slice(b"model");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        for chunk in features.chunks(chunk_size.max(1)) {
            let st = stream_push_slice(b"features", chunk);
            if st != STATUS_OK {
                return Err((st, String::from_utf8(output_bytes()).unwrap()));
            }
        }
        let st = stream_end_port_slice(b"features");
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        let st = stream_finish_abi();
        if st != STATUS_OK {
            return Err((st, String::from_utf8(output_bytes()).unwrap()));
        }
        Ok(output_bytes())
    }

    #[test]
    fn stream_port_order_matches_contract() {
        assert_eq!(stream_port_order_abi(STREAM_PORT_ORDER), STATUS_OK);
        assert_eq!(output_bytes(), br#"["model","features"]"#);
    }

    #[test]
    fn single_shot_equals_stream_13b_and_64kib_across_all_fixtures() {
        type WasmFixtureCase<'a> = (&'a str, &'a [u8], &'a [u8], &'a [u8], &'a [u8]);
        let cases: &[WasmFixtureCase<'_>] = &[
            ("tsv", DEMO_MLP, SAMPLES_TSV, TSV_CFG, EXPECTED_TSV),
            ("bed_values", DEMO_MLP, PROBES_BED, BED_CFG, EXPECTED_BED),
            ("bn_f64", DEMO_BN_F64, SAMPLES_TSV, BN_CFG, EXPECTED_BN_F64),
        ];

        for &(label, model, features, cfg, expected) in cases {
            let env = encode_multi_inputs(&[("features", features), ("model", model)]).unwrap();
            let decoded = decode_multi_inputs(&env).unwrap();
            let single = execute_mlp_infer(&decoded, cfg).expect(label);
            assert_eq!(single, expected, "{label}: single-shot mismatch");

            let out_13 = run_stream(model, features, cfg, b"{}", 13).expect(label);
            let out_64k = run_stream(model, features, cfg, b"{}", 65_536).expect(label);
            assert_eq!(out_13, single, "{label}: 13B stream mismatch");
            assert_eq!(out_64k, single, "{label}: 64KiB stream mismatch");
            if label == "tsv" {
                let out_1 = run_stream(model, features, cfg, b"{}", 1).expect(label);
                assert_eq!(out_1, single, "{label}: 1B stream mismatch");
            }
        }
    }

    #[test]
    fn error_and_limit_parity_between_single_shot_and_stream() {
        // Malformed safetensors -> STATUS_INPUT
        let single_mal =
            execute_mlp_infer(&[("model", MALFORMED), ("features", SAMPLES_TSV)], TSV_CFG)
                .unwrap_err();
        let (st, body) = run_stream(MALFORMED, SAMPLES_TSV, TSV_CFG, b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_INPUT);
        assert_eq!(st, single_mal.status);
        assert_eq!(body.as_bytes(), single_mal.to_canonical_json());

        // NaN feature -> STATUS_INPUT
        let single_nan =
            execute_mlp_infer(&[("model", DEMO_MLP), ("features", NAN_TSV)], TSV_CFG).unwrap_err();
        let (st, body) = run_stream(DEMO_MLP, NAN_TSV, TSV_CFG, b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_INPUT);
        assert_eq!(st, single_nan.status);
        assert_eq!(body.as_bytes(), single_nan.to_canonical_json());

        // Missing port / bad config -> STATUS_CONFIG
        assert_eq!(
            execute_mlp_infer(&[("model", DEMO_MLP)], TSV_CFG)
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        let (st, _) = run_stream(DEMO_MLP, SAMPLES_TSV, b"{}", b"{}", 13).unwrap_err();
        assert_eq!(st, STATUS_CONFIG);

        // Out-of-order streaming (`features` before `model`) -> STATUS_CONFIG
        assert_eq!(
            stream_begin_slice(STREAM_PORT_ORDER, TSV_CFG, b"{}", begin_mlp_infer_stream),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"features", SAMPLES_TSV), STATUS_CONFIG);

        // STATUS_LIMIT enforcement: maxLineBytes
        let (st, body) =
            run_stream(DEMO_MLP, SAMPLES_TSV, TSV_CFG, br#"{"maxLineBytes":8}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"line_too_long""#), "{body}");

        // STATUS_LIMIT enforcement: maxRecords
        let (st, body) =
            run_stream(DEMO_MLP, SAMPLES_TSV, TSV_CFG, br#"{"maxRecords":1}"#, 13).unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"too_many_records""#), "{body}");

        // STATUS_LIMIT enforcement: maxInputBytes (enforced by wasm-abi boundary)
        let (st, body) = run_stream(
            DEMO_MLP,
            SAMPLES_TSV,
            TSV_CFG,
            br#"{"maxInputBytes":100}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(body.contains(r#""kind":"limit_exceeded""#), "{body}");

        // STATUS_LIMIT enforcement: maxOutputBytes
        let (st, body) = run_stream(
            DEMO_MLP,
            SAMPLES_TSV,
            TSV_CFG,
            br#"{"maxOutputBytes":50}"#,
            13,
        )
        .unwrap_err();
        assert_eq!(st, STATUS_LIMIT);
        assert!(
            body.contains(r#""kind":"output_too_large""#)
                || body.contains(r#""kind":"limit_exceeded""#),
            "{body}"
        );
    }
}
