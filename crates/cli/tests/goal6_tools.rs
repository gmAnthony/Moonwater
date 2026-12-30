#![cfg(not(target_arch = "wasm32"))]
//! End-to-end CLI and Phase E single-pass fusion integration tests for Goal 6 (ADR-0037):
//! - `moonwater.mod-pileup-to-features@0.1.0`
//! - `moonwater.bam-bin-counts@0.1.0`
//! - `moonwater.linear-infer@0.1.0`
//! - Extended Phase E `BamFanoutKernel` fusing `bam-longread-qc` + `bam-bin-counts` + `bam-mod-pileup`
//!   feeding `mod-pileup-to-features -> linear-infer`.

use std::path::PathBuf;
use std::process::Command;

use moonwater_cli::fusion::{plan_recipe_fusion, FusedKernel};
use moonwater_cli::registry::{check_recipe, plan_recipe_waves};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

#[test]
fn cli_runs_all_three_goal6_tools_matching_fixtures() {
    let root = repo_root();

    // 1. moonwater.mod-pileup-to-features@0.1.0
    let mptf_dir = root.join("crates/mod-pileup-to-features/fixtures");
    let exp_default = std::fs::read(mptf_dir.join("expected-default.tsv")).unwrap();
    let out = moonwater_bin()
        .args([
            "run",
            "moonwater.mod-pileup-to-features@0.1.0",
            "--config",
            "{}",
            "--input-port",
            &format!("manifest={}", mptf_dir.join("manifest.bed").display()),
            "--input-port",
            &format!("pileup={}", mptf_dir.join("pileup.bed").display()),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, exp_default);

    // 2. moonwater.bam-bin-counts@0.1.0 (uniform @SQ bins + explicit annotated windows)
    let bbc_dir = root.join("crates/bam-bin-counts/fixtures");
    let exp_uniform = std::fs::read(bbc_dir.join("expected-uniform.tsv")).unwrap();
    let out_u = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-bin-counts@0.1.0",
            "--config",
            r#"{"binSizeBp":1000}"#,
            "--input-port",
            &format!("alignments={}", bbc_dir.join("sample-cfdna.bam").display()),
            "--input-port",
            &format!("windows={}", bbc_dir.join("empty.bed").display()),
        ])
        .output()
        .unwrap();
    assert!(
        out_u.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_u.stderr)
    );
    assert_eq!(out_u.stdout, exp_uniform);

    let exp_win = std::fs::read(bbc_dir.join("expected-windows.tsv")).unwrap();
    let out_w = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-bin-counts@0.1.0",
            "--config",
            "{}",
            "--input-port",
            &format!("alignments={}", bbc_dir.join("sample-cfdna.bam").display()),
            "--input-port",
            &format!("windows={}", bbc_dir.join("windows.bed").display()),
        ])
        .output()
        .unwrap();
    assert!(
        out_w.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_w.stderr)
    );
    assert_eq!(out_w.stdout, exp_win);

    // 3. moonwater.linear-infer@0.1.0 (masked linear/softmax + NNLS deconvolution + abstention exit 0)
    let li_dir = root.join("crates/linear-infer/fixtures");
    let exp_lin = std::fs::read(li_dir.join("expected-linear.json")).unwrap();
    let out_lin = moonwater_bin()
        .args([
            "run",
            "moonwater.linear-infer@0.1.0",
            "--config",
            r#"{"classLabels":["synthetic_pos","synthetic_neg"],"featureNames":["cg0001","cg0002","cg0003","cg0004"],"minObservedFeatures":2,"minTopProbability":0.9}"#,
            "--input-port",
            &format!("model={}", li_dir.join("demo-linear.safetensors").display()),
            "--input-port",
            &format!("features={}", li_dir.join("features-masked.tsv").display()),
        ])
        .output()
        .unwrap();
    assert!(
        out_lin.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_lin.stderr)
    );
    assert_eq!(out_lin.stdout, exp_lin);

    // Abstention gate exits 0 with abstain:true and predictedClass:null (ADR-0037 §4 #2)
    let out_abs = moonwater_bin()
        .args([
            "run",
            "moonwater.linear-infer@0.1.0",
            "--config",
            r#"{"classLabels":["synthetic_pos","synthetic_neg"],"featureNames":["cg0001","cg0002","cg0003","cg0004"],"minObservedFeatures":4}"#,
            "--input-port",
            &format!("model={}", li_dir.join("demo-linear.safetensors").display()),
            "--input-port",
            &format!("features={}", li_dir.join("features-masked.tsv").display()),
        ])
        .output()
        .unwrap();
    assert!(out_abs.status.success());
    let abs_txt = String::from_utf8(out_abs.stdout).unwrap();
    assert!(abs_txt.contains("\"abstain\":true"));
    assert!(abs_txt.contains("\"predictedClass\":null"));
    assert!(abs_txt.contains("\"insufficient_observed_features\""));

    let exp_nnls = std::fs::read(li_dir.join("expected-nnls.json")).unwrap();
    let out_nnls = moonwater_bin()
        .args([
            "run",
            "moonwater.linear-infer@0.1.0",
            "--config",
            r#"{"mode":"nnls","format":"wide_tsv","weightTensor":"signature","biasTensor":null,"classLabels":["cell_A","cell_B","cell_C"]}"#,
            "--input-port",
            &format!("model={}", li_dir.join("demo-nnls.safetensors").display()),
            "--input-port",
            &format!("features={}", li_dir.join("features-nnls.tsv").display()),
        ])
        .output()
        .unwrap();
    assert!(
        out_nnls.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_nnls.stderr)
    );
    assert_eq!(out_nnls.stdout, exp_nnls);
}

#[test]
fn phase_e_fuses_longread_qc_bin_counts_and_mod_pileup_in_single_pass() {
    let recipe_json = r#"{
  "ref": {
    "id": "moonwater.test-longread-edge-fusion",
    "version": "0.1.0"
  },
  "name": "Test single-pass long-read oncology BAM fan-out",
  "summary": "Fuses bam-longread-qc, bam-bin-counts, and bam-mod-pileup into one BGZF BAM pass feeding mod-pileup-merge -> mod-pileup-to-features -> linear-infer.",
  "maturity": "experimental",
  "inputs": [
    { "name": "alignments", "toStep": "lr_qc", "toPort": "alignments" },
    { "name": "targets", "toStep": "lr_qc", "toPort": "targets" },
    { "name": "alignments", "toStep": "bin_counts", "toPort": "alignments" },
    { "name": "windows", "toStep": "bin_counts", "toPort": "windows" },
    { "name": "alignments", "toStep": "mod_pileup", "toPort": "alignments" },
    { "name": "prior_pileup", "toStep": "merge_pileup", "toPort": "right" },
    { "name": "manifest", "toStep": "features", "toPort": "manifest" },
    { "name": "model", "toStep": "classify", "toPort": "model" }
  ],
  "steps": [
    {
      "id": "lr_qc",
      "tool": { "id": "moonwater.bam-longread-qc", "version": "0.1.0" },
      "config": { "minMapq": 0 }
    },
    {
      "id": "bin_counts",
      "tool": { "id": "moonwater.bam-bin-counts", "version": "0.1.0" },
      "config": { "binSizeBp": 1000, "pairedEndMode": "all_reads", "minMapq": 0 }
    },
    {
      "id": "mod_pileup",
      "tool": { "id": "moonwater.bam-mod-pileup", "version": "1.0.0" },
      "config": { "base": "C", "modCodes": ["m"] }
    },
    {
      "id": "merge_pileup",
      "tool": { "id": "moonwater.mod-pileup-merge", "version": "1.0.0" },
      "config": {}
    },
    {
      "id": "features",
      "tool": { "id": "moonwater.mod-pileup-to-features", "version": "0.1.0" },
      "config": {}
    },
    {
      "id": "classify",
      "tool": { "id": "moonwater.linear-infer", "version": "0.1.0" },
      "config": { "classLabels": ["synthetic_pos", "synthetic_neg"], "featureNames": ["cg0001", "cg0002", "cg0003", "cg0004"] }
    }
  ],
  "edges": [
    { "fromStep": "mod_pileup", "fromPort": "pileup", "toStep": "merge_pileup", "toPort": "left" },
    { "fromStep": "merge_pileup", "fromPort": "merged", "toStep": "features", "toPort": "pileup" },
    { "fromStep": "features", "fromPort": "features", "toStep": "classify", "toPort": "features" }
  ],
  "outputs": [
    { "name": "qc", "fromStep": "lr_qc", "fromPort": "summary" },
    { "name": "bins", "fromStep": "bin_counts", "fromPort": "bins" },
    { "name": "predictions", "fromStep": "classify", "fromPort": "predictions" }
  ]
}"#;

    let validated = check_recipe(recipe_json).expect("recipe must validate cleanly");
    let waves = plan_recipe_waves(&validated);
    let plan = plan_recipe_fusion(&validated, &waves);
    assert_eq!(plan.kernels.len(), 1);
    match &plan.kernels[0] {
        FusedKernel::BamFanout(k) => {
            assert_eq!(k.source_input, "alignments");
            assert_eq!(k.consumers.len(), 3);
            assert_eq!(k.eliminated_bgzf_decodes, 2);
            assert!(k.field_mask.reads_general_aux);
            assert!(k.field_mask.reads_seq);
        }
        other => panic!("expected BamFanout kernel, got {other:?}"),
    }
}
