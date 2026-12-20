//! Conformance tests for `moonwater.mlp-infer` v1.0.0 (`specs/tools/mlp-infer-v1.md`).

#![forbid(unsafe_code)]

use moonwater_mlp_infer::{infer, parse_config, Limits, MlpInferStream};

const DEMO_MLP_SAFETENSORS: &[u8] = include_bytes!("../fixtures/demo-mlp.safetensors");
const DEMO_BN_F64_SAFETENSORS: &[u8] = include_bytes!("../fixtures/demo-bn-f64.safetensors");
const SAMPLES_TSV: &[u8] = include_bytes!("../fixtures/samples.tsv");
const PROBES_BED: &[u8] = include_bytes!("../fixtures/probes.bed");
const EXPECTED_TSV_JSON: &[u8] = include_bytes!("../fixtures/expected-tsv.json");
const EXPECTED_BED_JSON: &[u8] = include_bytes!("../fixtures/expected-bed-values.json");
const EXPECTED_BN_F64_JSON: &[u8] = include_bytes!("../fixtures/expected-bn-f64.json");
const MALFORMED_SAFETENSORS: &[u8] = include_bytes!("../fixtures/malformed.safetensors");
const NAN_FEATURE_TSV: &[u8] = include_bytes!("../fixtures/nan-feature.tsv");
const MISSING_FEATURE_TSV: &[u8] = include_bytes!("../fixtures/missing-feature.tsv");

const DEMO_MLP_TSV_CFG: &[u8] = br#"{
  "classLabels": ["class_alpha", "class_beta", "class_gamma"],
  "format": "tsv",
  "layers": [
    {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
    {"type": "layer_norm", "weight": "ln1.weight", "bias": "ln1.bias", "eps": 1e-5},
    {"type": "activation", "fn": "gelu"},
    {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"}
  ],
  "outputActivation": "softmax"
}"#;

const DEMO_MLP_BED_CFG: &[u8] = br#"{
  "classLabels": ["class_alpha", "class_beta", "class_gamma"],
  "duplicateFeaturePolicy": "reject",
  "featureNameColumn": 4,
  "featureNames": ["cg000001", "cg000002", "cg000003", "cg_uncovered"],
  "format": "bed_values",
  "layers": [
    {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
    {"type": "layer_norm", "weight": "ln1.weight", "bias": "ln1.bias", "eps": 1e-5},
    {"type": "activation", "fn": "gelu"},
    {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"}
  ],
  "missingFeaturePolicy": "zero",
  "outputActivation": "softmax",
  "sampleId": "probe_sample_1",
  "valueColumn": 5
}"#;

const DEMO_BN_F64_CFG: &[u8] = br#"{
  "classLabels": ["neg", "pos"],
  "format": "tsv",
  "layers": [
    {
      "type": "batch_norm",
      "runningMean": "bn0.running_mean",
      "runningVar": "bn0.running_var",
      "weight": "bn0.weight",
      "bias": "bn0.bias",
      "eps": 1e-5
    },
    {"type": "activation", "fn": "relu"},
    {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"}
  ],
  "outputActivation": "sigmoid"
}"#;

#[test]
fn golden_tsv_multi_sample_matches_exact_bytes() {
    let cfg = parse_config(DEMO_MLP_TSV_CFG).unwrap();
    let mut out = Vec::new();
    let report = infer(
        DEMO_MLP_SAFETENSORS,
        SAMPLES_TSV,
        &mut out,
        &cfg,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(report.sample_count, 3);
    assert_eq!(out, EXPECTED_TSV_JSON);
}

#[test]
fn golden_bed_values_matches_exact_bytes() {
    let cfg = parse_config(DEMO_MLP_BED_CFG).unwrap();
    let mut out = Vec::new();
    let report = infer(
        DEMO_MLP_SAFETENSORS,
        PROBES_BED,
        &mut out,
        &cfg,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(report.sample_count, 1);
    assert_eq!(out, EXPECTED_BED_JSON);
}

#[test]
fn golden_bn_f64_matches_exact_bytes() {
    let cfg = parse_config(DEMO_BN_F64_CFG).unwrap();
    let mut out = Vec::new();
    let report = infer(
        DEMO_BN_F64_SAFETENSORS,
        SAMPLES_TSV,
        &mut out,
        &cfg,
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(report.sample_count, 3);
    assert_eq!(out, EXPECTED_BN_F64_JSON);
}

#[test]
fn stream_chunk_invariance_13b_and_64kib() {
    type FixtureCase<'a> = (&'a [u8], &'a [u8], &'a [u8], &'a [u8]);
    let cases: &[FixtureCase<'_>] = &[
        (
            DEMO_MLP_SAFETENSORS,
            SAMPLES_TSV,
            DEMO_MLP_TSV_CFG,
            EXPECTED_TSV_JSON,
        ),
        (
            DEMO_MLP_SAFETENSORS,
            PROBES_BED,
            DEMO_MLP_BED_CFG,
            EXPECTED_BED_JSON,
        ),
        (
            DEMO_BN_F64_SAFETENSORS,
            SAMPLES_TSV,
            DEMO_BN_F64_CFG,
            EXPECTED_BN_F64_JSON,
        ),
    ];

    for &(model, features, cfg_bytes, expected) in cases {
        let cfg = parse_config(cfg_bytes).unwrap();
        for &chunk_size in &[13usize, 65_536usize] {
            let mut stream = MlpInferStream::new(cfg.clone(), Limits::default());
            for c in model.chunks(chunk_size) {
                stream.push_model(c).unwrap();
            }
            stream.end_model().unwrap();
            for c in features.chunks(chunk_size) {
                stream.push_features(c).unwrap();
            }
            stream.end_features().unwrap();
            let (_, json) = stream.finish().unwrap();
            assert_eq!(json, expected, "chunk_size={chunk_size} mismatch");
        }
    }
}

#[test]
fn fail_closed_invalid_fixtures_and_limits() {
    let cfg = parse_config(DEMO_MLP_TSV_CFG).unwrap();

    let mut out = Vec::new();
    let err = infer(
        MALFORMED_SAFETENSORS,
        SAMPLES_TSV,
        &mut out,
        &cfg,
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.kind_name(), "malformed_safetensors");
    assert!(out.is_empty());

    let mut out2 = Vec::new();
    let err2 = infer(
        DEMO_MLP_SAFETENSORS,
        NAN_FEATURE_TSV,
        &mut out2,
        &cfg,
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err2.exit_code(), 2);
    assert_eq!(err2.kind_name(), "non_finite_feature");
    assert_eq!(err2.line(), Some(2));
    assert!(out2.is_empty());

    let cfg_req = parse_config(
        br#"{
            "format": "tsv",
            "featureNames": ["cg000001", "cg000002", "cg000003", "cg_uncovered"],
            "layers": [
                {"type": "linear", "weight": "fc1.weight", "bias": "fc1.bias"},
                {"type": "linear", "weight": "fc2.weight", "bias": "fc2.bias"}
            ]
        }"#,
    )
    .unwrap();
    let err3 = infer(
        DEMO_MLP_SAFETENSORS,
        MISSING_FEATURE_TSV,
        &mut Vec::new(),
        &cfg_req,
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(err3.exit_code(), 2);
    assert_eq!(err3.kind_name(), "missing_feature");

    // Limit errors (exit code 4)
    let tiny_header = Limits::new(16, 1024 * 1024, 1024 * 1024, 1024, 100, 1024 * 1024);
    let err_hdr = infer(
        DEMO_MLP_SAFETENSORS,
        SAMPLES_TSV,
        &mut Vec::new(),
        &cfg,
        &tiny_header,
    )
    .unwrap_err();
    assert_eq!(err_hdr.exit_code(), 4);
    assert_eq!(err_hdr.kind_name(), "header_too_large");

    let tiny_rec = Limits::new(1024 * 1024, 1024 * 1024, 1024 * 1024, 1024, 1, 1024 * 1024);
    let err_rec = infer(
        DEMO_MLP_SAFETENSORS,
        SAMPLES_TSV,
        &mut Vec::new(),
        &cfg,
        &tiny_rec,
    )
    .unwrap_err();
    assert_eq!(err_rec.exit_code(), 4);
    assert_eq!(err_rec.kind_name(), "too_many_records");
}
