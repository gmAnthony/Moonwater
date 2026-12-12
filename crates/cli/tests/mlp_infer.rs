//! Native end-to-end CLI integration tests for `moonwater.mlp-infer` (ADR-0014 Option 3A)
//! and the 13th curated recipe `recipes/nanopore-methylation-to-mlp-infer.json`.

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};
use moonwater_cli::registry::{
    check_recipe, find_tool, run_tool, run_tool_multi, ExecLimits, EXIT_CONFIG, EXIT_INPUT,
    EXIT_LIMIT,
};

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn fixtures_dir() -> PathBuf {
    repo_root().join("crates/mlp-infer/fixtures")
}

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn parse_stderr_json(stderr: &[u8]) -> BTreeMap<String, JsonValue> {
    let text = std::str::from_utf8(stderr).expect("stderr UTF-8");
    parse_json(text.trim())
        .expect("stderr canonical JSON")
        .as_object()
        .expect("stderr JSON object")
        .clone()
}

const DEMO_MLP_TSV_CFG: &str = r#"{"classLabels":["class_alpha","class_beta","class_gamma"],"format":"tsv","layers":[{"bias":"fc1.bias","type":"linear","weight":"fc1.weight"},{"bias":"ln1.bias","eps":"1e-5","type":"layer_norm","weight":"ln1.weight"},{"fn":"gelu","type":"activation"},{"bias":"fc2.bias","type":"linear","weight":"fc2.weight"}],"outputActivation":"softmax"}"#;

const DEMO_MLP_BED_CFG: &str = r#"{"classLabels":["class_alpha","class_beta","class_gamma"],"duplicateFeaturePolicy":"reject","featureNameColumn":4,"featureNames":["cg000001","cg000002","cg000003","cg_uncovered"],"format":"bed_values","layers":[{"bias":"fc1.bias","type":"linear","weight":"fc1.weight"},{"bias":"ln1.bias","eps":"1e-5","type":"layer_norm","weight":"ln1.weight"},{"fn":"gelu","type":"activation"},{"bias":"fc2.bias","type":"linear","weight":"fc2.weight"}],"missingFeaturePolicy":"zero","outputActivation":"softmax","sampleId":"probe_sample_1","valueColumn":5}"#;

#[test]
fn describe_and_run_mlp_infer_with_receipt_verification() {
    let dir = unique_temp_dir("moonwater-mlp-infer-cli");
    let fx = fixtures_dir();
    let model = fx.join("demo-mlp.safetensors");
    let samples = fx.join("samples.tsv");
    let probes = fx.join("probes.bed");
    let expected_tsv = std::fs::read(fx.join("expected-tsv.json")).unwrap();
    let expected_bed = std::fs::read(fx.join("expected-bed-values.json")).unwrap();

    // 1. Describe tool metadata
    let desc = moonwater_bin()
        .args(["describe", "moonwater.mlp-infer", "--json"])
        .output()
        .unwrap();
    assert!(desc.status.success());
    let desc_json = parse_json(std::str::from_utf8(&desc.stdout).unwrap()).unwrap();
    let tool_obj = desc_json
        .as_object()
        .unwrap()
        .get("tool")
        .unwrap()
        .as_object()
        .unwrap();
    assert_eq!(
        tool_obj.get("domain").and_then(JsonValue::as_str),
        Some("inference")
    );
    assert_eq!(
        tool_obj.get("kind").and_then(JsonValue::as_str),
        Some("reducer")
    );

    // 2. `moonwater run moonwater.mlp-infer` on TSV
    let run_tsv = moonwater_bin()
        .args([
            "run",
            "moonwater.mlp-infer",
            "--config",
            DEMO_MLP_TSV_CFG,
            "--input-port",
            &format!("model={}", model.display()),
            "--input-port",
            &format!("features={}", samples.display()),
        ])
        .output()
        .unwrap();
    assert!(
        run_tsv.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run_tsv.stderr)
    );
    assert_eq!(run_tsv.stdout, expected_tsv);

    // 3. `moonwater mlp-infer` subcommand on BED values + --receipt + verify-receipt
    let out_bed = dir.join("bed-preds.json");
    let receipt_path = dir.join("mlp-infer.receipt.json");
    let sub = moonwater_bin()
        .args([
            "mlp-infer",
            "--model",
            model.to_str().unwrap(),
            "--features",
            probes.to_str().unwrap(),
            "--config",
            DEMO_MLP_BED_CFG,
            "--output",
            out_bed.to_str().unwrap(),
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        sub.status.success(),
        "mlp-infer subcommand failed: {}",
        String::from_utf8_lossy(&sub.stderr)
    );
    assert_eq!(std::fs::read(&out_bed).unwrap(), expected_bed);

    let verify = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input-port",
            &format!("model={}", model.display()),
            "--input-port",
            &format!("features={}", probes.display()),
            "--output",
            out_bed.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify-receipt failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let verify_json = parse_json(std::str::from_utf8(&verify.stdout).unwrap()).unwrap();
    assert_eq!(
        verify_json.as_object().unwrap().get("verified"),
        Some(&JsonValue::Bool(true))
    );

    // Tampered model fails verify-receipt with exit 2
    let tampered_model = dir.join("tampered.safetensors");
    let mut bad_bytes = std::fs::read(&model).unwrap();
    *bad_bytes.last_mut().unwrap() ^= 0x01;
    std::fs::write(&tampered_model, &bad_bytes).unwrap();
    let verify_bad = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input-port",
            &format!("model={}", tampered_model.display()),
            "--input-port",
            &format!("features={}", probes.display()),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(verify_bad.status.code(), Some(i32::from(EXIT_INPUT)));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn decision_4a_format_resolved_features_port_typing() {
    // bed-sample.sampled (semantic.intervals.plain-text-bed3) -> mlp-infer(format="bed_values").features PASSES
    let compatible_recipe = r#"{
      "ref": {"id": "test.bed-to-mlp-ok", "version": "0.1.0"},
      "name": "BED sample to MLP bed_values",
      "inputs": [
        {"name": "intervals", "toStep": "sample", "toPort": "intervals"},
        {"name": "model", "toStep": "infer", "toPort": "model"}
      ],
      "steps": [
        {
          "id": "sample",
          "tool": {"id": "moonwater.bed-sample", "version": "0.1.0"},
          "config": {"order": "input", "sampleSize": 100, "seed": 1, "whenFewer": "keep_all"}
        },
        {
          "id": "infer",
          "tool": {"id": "moonwater.mlp-infer", "version": "0.1.0"},
          "config": {
            "format": "bed_values",
            "featureNames": ["cg000001", "cg000002"],
            "layers": [{"type": "linear", "weight": "fc1.weight"}]
          }
        }
      ],
      "edges": [
        {"fromStep": "sample", "fromPort": "sampled", "toStep": "infer", "toPort": "features"}
      ]
    }"#;
    let validated =
        check_recipe(compatible_recipe).expect("bed_values recipe must pass Decision 4A");
    assert_eq!(validated.ordered_steps.len(), 2);

    // bed-sample.sampled (semantic.intervals.plain-text-bed3) -> mlp-infer(format="tsv").features FAILS CLOSED
    let incompatible_recipe = r#"{
      "ref": {"id": "test.bed-to-mlp-bad", "version": "0.1.0"},
      "name": "BED sample to MLP tsv mismatch",
      "inputs": [
        {"name": "intervals", "toStep": "sample", "toPort": "intervals"},
        {"name": "model", "toStep": "infer", "toPort": "model"}
      ],
      "steps": [
        {
          "id": "sample",
          "tool": {"id": "moonwater.bed-sample", "version": "0.1.0"},
          "config": {"order": "input", "sampleSize": 100, "seed": 1, "whenFewer": "keep_all"}
        },
        {
          "id": "infer",
          "tool": {"id": "moonwater.mlp-infer", "version": "0.1.0"},
          "config": {
            "format": "tsv",
            "layers": [{"type": "linear", "weight": "fc1.weight"}]
          }
        }
      ],
      "edges": [
        {"fromStep": "sample", "fromPort": "sampled", "toStep": "infer", "toPort": "features"}
      ]
    }"#;
    let err = check_recipe(incompatible_recipe).unwrap_err();
    assert_eq!(err.exit_code, EXIT_CONFIG);
    assert_eq!(err.kind, "incompatible_recipe");
}

#[test]
fn nanopore_methylation_to_mlp_infer_recipe_end_to_end_and_receipt() {
    let dir = unique_temp_dir("moonwater-nanopore-to-mlp");
    let recipe_path = repo_root().join("recipes/nanopore-methylation-to-mlp-infer.json");
    let recipe_text = std::fs::read_to_string(&recipe_path).unwrap();

    let validated = check_recipe(&recipe_text).expect("13th curated recipe must validate");
    assert_eq!(validated.topology(), "dag");
    assert_eq!(validated.inputs.len(), 4);
    assert_eq!(validated.ordered_steps.len(), 5);
    assert_eq!(validated.sink_indices().len(), 1);

    let check_out = moonwater_bin()
        .args(["check-recipe", recipe_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(check_out.status.success());
    let check_json = parse_json(std::str::from_utf8(&check_out.stdout).unwrap()).unwrap();
    let check_obj = check_json.as_object().unwrap();
    assert_eq!(check_obj.get("ok"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        check_obj
            .get("scientificValidation")
            .and_then(JsonValue::as_str),
        Some("not-provided")
    );

    let bam_path = repo_root().join("crates/bam-mod-pileup/fixtures/sample-mods.bam");
    let bam_bytes = std::fs::read(&bam_path).unwrap();
    let model_path = fixtures_dir().join("demo-mlp.safetensors");
    let model_bytes = std::fs::read(&model_path).unwrap();

    let probes_bytes = concat!(
        "chr1\t10\t12\tcg000001\n",
        "chr2\t34\t35\tcg000002\n",
        "chr2\t2\t4\tcg000003\n",
        "chr1\t500\t502\tcg_uncovered\n",
    )
    .as_bytes();
    let genome_bytes = b"chr1\t1000\nchr2\t1000\n";

    let probes_path = dir.join("probes.bed");
    let genome_path = dir.join("genome.chrom.sizes");
    let out_path = dir.join("predictions.json");
    let receipt_path = dir.join("nanopore-mlp.receipt.json");
    std::fs::write(&probes_path, probes_bytes).unwrap();
    std::fs::write(&genome_path, genome_bytes).unwrap();

    // Independent manual 5-step oracle
    let limits = ExecLimits::default();
    let mut pileup_bed = Vec::new();
    run_tool(
        find_tool("moonwater.bam-mod-pileup@0.1.0").unwrap(),
        br#"{"base":"C","maxUnmodProbByte":127,"minMapq":0,"minModProbByte":128,"minValidCov":1,"modCodes":["m","h"],"primaryOnly":true,"requireBgzfEof":false}"#,
        Cursor::new(&bam_bytes),
        &mut pileup_bed,
        &limits,
    )
    .unwrap();

    let mut slopped = Vec::new();
    let mut slop_in: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    slop_in.insert("intervals".to_string(), Box::new(Cursor::new(probes_bytes)));
    slop_in.insert("genome".to_string(), Box::new(Cursor::new(genome_bytes)));
    run_tool_multi(
        find_tool("moonwater.bed-slop@0.1.0").unwrap(),
        br#"{"chromMismatchPolicy":"reject","left":25,"right":25,"strandAware":false}"#,
        &mut slop_in,
        &mut slopped,
        &limits,
    )
    .unwrap();

    let mut mapped = Vec::new();
    let mut map_in: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    map_in.insert("targets".to_string(), Box::new(Cursor::new(slopped)));
    map_in.insert("values".to_string(), Box::new(Cursor::new(pileup_bed)));
    run_tool_multi(
        find_tool("moonwater.bed-map@0.1.0").unwrap(),
        br#"{"callThreshold":"0.5","chromMismatchPolicy":"reject","dropEmpty":true,"emptyValue":".","operation":"threshold_call","valueColumn":4}"#,
        &mut map_in,
        &mut mapped,
        &limits,
    )
    .unwrap();

    let mut sampled = Vec::new();
    run_tool(
        find_tool("moonwater.bed-sample@0.1.0").unwrap(),
        br#"{"order":"input","sampleSize":10000,"seed":20261210,"whenFewer":"keep_all"}"#,
        Cursor::new(&mapped),
        &mut sampled,
        &limits,
    )
    .unwrap();

    let mut expected_json = Vec::new();
    let mut mlp_in: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    mlp_in.insert("model".to_string(), Box::new(Cursor::new(model_bytes)));
    mlp_in.insert("features".to_string(), Box::new(Cursor::new(sampled)));
    let step5_cfg = r#"{"classLabels":["class_alpha","class_beta","class_gamma"],"duplicateFeaturePolicy":"reject","featureNameColumn":4,"featureNames":["cg000001","cg000002","cg000003","cg_uncovered"],"format":"bed_values","layers":[{"bias":"fc1.bias","type":"linear","weight":"fc1.weight"},{"bias":"ln1.bias","eps":"1e-5","type":"layer_norm","weight":"ln1.weight"},{"fn":"gelu","type":"activation"},{"bias":"fc2.bias","type":"linear","weight":"fc2.weight"}],"missingFeaturePolicy":"zero","outputActivation":"softmax","sampleId":"nanopore_sample_1","valueColumn":5}"#;
    run_tool_multi(
        find_tool("moonwater.mlp-infer@0.1.0").unwrap(),
        step5_cfg.as_bytes(),
        &mut mlp_in,
        &mut expected_json,
        &limits,
    )
    .unwrap();

    // Run 5-step recipe via CLI with --receipt
    let run_out = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("probes={}", probes_path.display()),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("model={}", model_path.display()),
            "--output",
            out_path.to_str().unwrap(),
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "run-recipe failed: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let actual_json = std::fs::read(&out_path).unwrap();
    assert_eq!(actual_json, expected_json);

    let parsed = parse_json(std::str::from_utf8(&actual_json).unwrap()).unwrap();
    let root = parsed.as_object().unwrap();
    assert_eq!(root.get("sampleCount"), Some(&JsonValue::Int(1)));
    assert_eq!(
        root.get("modelSha256").and_then(JsonValue::as_str),
        Some("9b71439b31d8afb4c4186ee7ffce3a8ea5493fabcebd2252455178e3b65bdb8e")
    );
    let pred0 = root
        .get("predictions")
        .and_then(JsonValue::as_array)
        .unwrap()[0]
        .as_object()
        .unwrap();
    assert_eq!(
        pred0.get("sampleId").and_then(JsonValue::as_str),
        Some("nanopore_sample_1")
    );
    assert_eq!(
        pred0.get("predictedLabel").and_then(JsonValue::as_str),
        Some("class_alpha")
    );

    // Offline verify-receipt
    let verify = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("probes={}", probes_path.display()),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("model={}", model_path.display()),
            "--output",
            out_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify-receipt failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn vendor_copy_and_fail_closed_errors() {
    let dir = unique_temp_dir("moonwater-mlp-vendor-copy");
    let fx = fixtures_dir();

    // Vendor single-file layout
    let vendor_dir = dir.join("vendored");
    let vout = moonwater_bin()
        .args([
            "vendor",
            "moonwater.mlp-infer",
            "--out",
            vendor_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        vout.status.success(),
        "vendor failed: {}",
        String::from_utf8_lossy(&vout.stderr)
    );
    assert!(vendor_dir.join("mlp_infer.rs").is_file());
    assert!(vendor_dir.join("README.md").is_file());

    // Copy with conformance tests
    let copy_dir = dir.join("copied");
    let cout = moonwater_bin()
        .args([
            "copy",
            "moonwater.mlp-infer",
            "--with-tests",
            "--to",
            copy_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(cout.status.success());
    assert!(copy_dir.join("mlp_infer.rs").is_file());
    assert!(copy_dir.join("tests/mlp_infer_conformance.rs").is_file());

    // Fail-closed error JSON on NaN feature
    let bad = moonwater_bin()
        .args([
            "run",
            "moonwater.mlp-infer",
            "--config",
            DEMO_MLP_TSV_CFG,
            "--input-port",
            &format!("model={}", fx.join("demo-mlp.safetensors").display()),
            "--input-port",
            &format!("features={}", fx.join("nan-feature.tsv").display()),
        ])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(i32::from(EXIT_INPUT)));
    assert!(bad.stdout.is_empty());
    let err_obj = parse_stderr_json(&bad.stderr);
    assert_eq!(
        err_obj.get("kind").and_then(JsonValue::as_str),
        Some("non_finite_feature")
    );

    // Fail-closed limit error (exit 4)
    let lim = moonwater_bin()
        .args([
            "mlp-infer",
            "--model",
            fx.join("demo-mlp.safetensors").to_str().unwrap(),
            "--features",
            fx.join("samples.tsv").to_str().unwrap(),
            "--config",
            DEMO_MLP_TSV_CFG,
            "--max-records",
            "1",
        ])
        .output()
        .unwrap();
    assert_eq!(lim.status.code(), Some(i32::from(EXIT_LIMIT)));
    assert!(lim.stdout.is_empty());
    let lim_obj = parse_stderr_json(&lim.stderr);
    assert_eq!(
        lim_obj.get("kind").and_then(JsonValue::as_str),
        Some("too_many_records")
    );

    let _ = std::fs::remove_dir_all(&dir);
}
