//! Integration tests for Multi-Port Recipe Wiring & Acyclic Fan-In DAGs (ADR-0011).
//!
//! Covers:
//! - `check-recipe` & `run-recipe` on `recipes/clinical-panel-vcf-qc.json` and
//!   `recipes/gff-exon-panel-vcf-stats.json` (verified byte-for-byte against
//!   independent manual step-by-step execution).
//! - Single-root diamond DAG (`bed-merge(d=0)` + `bed-merge(d=50)` -> `bed-intersect` -> `bed-stats`)
//!   proving zero deadlock on >1 MiB input and exact equivalence with manual execution.
//! - ADR-0008 multi-input recipe receipt generation, offline `verify-receipt` round-trip
//!   across `--threads 4`, and tamper detection on each named input port and output.
//! - ADR-0010 `step`/`tool`/`port`/`hint` errors on `chrom_naming_mismatch`, malformed
//!   input port, cycles (`unsupported_topology`), duplicate port bindings, unbound ports
//!   (`incompatible_recipe`), and CLI usage guardrails (`invalid_usage`).

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};
use moonwater_cli::registry::{
    check_recipe, find_tool, plan_recipe_waves, run_recipe, run_recipe_buffered, run_recipe_multi,
    run_recipe_multi_with_pipe, run_recipe_with_pipe, run_tool, run_tool_multi,
    validated_recipe_json, ExecLimits, RecipeEdgeFlowKind, EXIT_CONFIG, EXIT_INPUT,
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

#[test]
fn clinical_panel_vcf_qc_matches_manual_step_by_step_and_verifies_receipt() {
    let dir = unique_temp_dir("moonwater-clinical-panel-qc");
    let recipe_path = repo_root().join("recipes/clinical-panel-vcf-qc.json");
    let recipe_text = std::fs::read_to_string(&recipe_path).unwrap();

    // 1. Validate recipe topology and declared inputs.
    let validated = check_recipe(&recipe_text).expect("clinical-panel-vcf-qc must validate");
    assert!(validated.has_explicit_inputs());
    assert!(validated.is_dag());
    assert_eq!(validated.topology(), "dag");
    assert_eq!(validated.inputs.len(), 2);
    assert_eq!(validated.ordered_steps.len(), 4);

    let check_out = moonwater_bin()
        .args(["check-recipe", recipe_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        check_out.status.success(),
        "check-recipe failed: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let check_json = parse_json(std::str::from_utf8(&check_out.stdout).unwrap()).unwrap();
    let check_obj = check_json.as_object().unwrap();
    assert_eq!(
        check_obj.get("topology").and_then(JsonValue::as_str),
        Some("dag")
    );
    assert_eq!(
        check_obj
            .get("inputs")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(2)
    );

    // Prepare realistic VCF + unsorted overlapping BED panel.
    let vcf_bytes = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        "chr1\t105\t.\tA\tG\t50\tPASS\t.\n", // PASS, QUAL>=30, biallelic, inside [100,120) -> KEEP (SNP, Ts)
        "chr1\t110\t.\tC\tT\t15\tPASS\t.\n", // QUAL<30 -> filtered out by vcf-filter
        "chr1\t115\t.\tG\tA,T\t60\tPASS\t.\n", // multiallelic -> filtered out by vcf-filter
        "chr1\t118\t.\tAT\tA\t45\tPASS\t.\n", // PASS, QUAL>=30, biallelic, deletion spans [117,119) -> KEEP (INDEL)
        "chr1\t500\t.\tT\tC\t80\tPASS\t.\n",  // outside panel -> filtered out by vcf-bed-intersect
        "chr2\t205\t.\tC\tG\t35\tPASS\t.\n",  // PASS, QUAL>=30, inside [200,220) -> KEEP (SNP, Tv)
        "chr2\t210\t.\tG\tA\t70\tLowQual\t.\n", // LowQual -> filtered out by vcf-filter
    )
    .as_bytes();
    let panel_bytes = concat!(
        "chr2\t200\t220\tgeneB\n",
        "chr1\t110\t120\texon2\n",
        "chr1\t100\t112\texon1\n",
    )
    .as_bytes();

    let vcf_path = dir.join("variants.vcf");
    let panel_path = dir.join("panel.bed");
    let out_path = dir.join("stats.json");
    let receipt_path = dir.join("clinical-qc.receipt.json");
    std::fs::write(&vcf_path, vcf_bytes).unwrap();
    std::fs::write(&panel_path, panel_bytes).unwrap();

    // 2. Manual step-by-step oracle.
    let limits = ExecLimits::default();
    let mut filtered_vcf = Vec::new();
    run_tool(
        find_tool("moonwater.vcf-filter@1.0.0").unwrap(),
        br#"{"biallelicOnly":true,"chrom":"","minQual":30,"missingQualPolicy":"drop","passOnly":true,"variantType":"all"}"#,
        Cursor::new(vcf_bytes),
        &mut filtered_vcf,
        &limits,
    )
    .unwrap();
    let mut merged_panel = Vec::new();
    run_tool(
        find_tool("moonwater.bed-merge@1.0.0").unwrap(),
        br#"{"distance":0}"#,
        Cursor::new(panel_bytes),
        &mut merged_panel,
        &limits,
    )
    .unwrap();
    let mut intersected_vcf = Vec::new();
    let mut multi_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    multi_inputs.insert(
        "variants".to_string(),
        Box::new(Cursor::new(filtered_vcf.clone())),
    );
    multi_inputs.insert(
        "regions".to_string(),
        Box::new(Cursor::new(merged_panel.clone())),
    );
    run_tool_multi(
        find_tool("moonwater.vcf-bed-intersect@1.0.0").unwrap(),
        br#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
        &mut multi_inputs,
        &mut intersected_vcf,
        &limits,
    )
    .unwrap();
    let mut expected_stats = Vec::new();
    run_tool(
        find_tool("moonwater.vcf-stats@1.0.0").unwrap(),
        b"{}",
        Cursor::new(&intersected_vcf),
        &mut expected_stats,
        &limits,
    )
    .unwrap();

    // 3. Execute recipe via CLI with --input-port and --receipt.
    let run_out = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("variants={}", vcf_path.display()),
            "--input-port",
            &format!("panel={}", panel_path.display()),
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
    let actual_stats = std::fs::read(&out_path).unwrap();
    assert_eq!(actual_stats, expected_stats);

    let stats_json = parse_json(std::str::from_utf8(&actual_stats).unwrap()).unwrap();
    let stats_obj = stats_json.as_object().unwrap();
    assert_eq!(stats_obj.get("recordCount"), Some(&JsonValue::Int(3)));
    assert_eq!(stats_obj.get("snpCount"), Some(&JsonValue::Int(2)));
    assert_eq!(stats_obj.get("indelCount"), Some(&JsonValue::Int(1)));
    assert_eq!(stats_obj.get("tsCount"), Some(&JsonValue::Int(1)));
    assert_eq!(stats_obj.get("tvCount"), Some(&JsonValue::Int(1)));

    // 4. Inspect ADR-0008 multi-input receipt schema (sorted input port keys: panel, variants).
    let receipt_text = std::fs::read_to_string(&receipt_path).unwrap();
    let receipt_val = parse_json(receipt_text.trim()).unwrap();
    let receipt_obj = receipt_val.as_object().unwrap();
    assert_eq!(
        receipt_obj.get("kind").and_then(JsonValue::as_str),
        Some("recipe")
    );
    let receipt_inputs = receipt_obj
        .get("inputs")
        .and_then(JsonValue::as_object)
        .unwrap();
    let input_keys: Vec<&str> = receipt_inputs.keys().map(String::as_str).collect();
    assert_eq!(input_keys, vec!["panel", "variants"]);

    // 5. Offline verify-receipt succeeds under --threads 4 with --output.
    let verify_ok = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("variants={}", vcf_path.display()),
            "--input-port",
            &format!("panel={}", panel_path.display()),
            "--output",
            out_path.to_str().unwrap(),
            "--threads",
            "4",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_ok.status.success(),
        "verify-receipt failed: {}",
        String::from_utf8_lossy(&verify_ok.stderr)
    );
    let report = parse_json(std::str::from_utf8(&verify_ok.stdout).unwrap()).unwrap();
    assert_eq!(
        report.as_object().unwrap().get("verified"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        report.as_object().unwrap().get("outputMatch"),
        Some(&JsonValue::Bool(true))
    );

    // 6. Tamper detection: modifying `panel` fails with EXIT_INPUT (2) + `receipt_mismatch`.
    let tampered_panel = dir.join("panel-tampered.bed");
    std::fs::write(&tampered_panel, b"chr1\t100\t120\n").unwrap();
    let verify_tamper = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("variants={}", vcf_path.display()),
            "--input-port",
            &format!("panel={}", tampered_panel.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(verify_tamper.status.code(), Some(i32::from(EXIT_INPUT)));
    let tamper_err = parse_stderr_json(&verify_tamper.stderr);
    assert_eq!(
        tamper_err.get("kind").and_then(JsonValue::as_str),
        Some("receipt_mismatch")
    );
    assert_eq!(
        tamper_err.get("port").and_then(JsonValue::as_str),
        Some("panel")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gff_exon_panel_vcf_stats_matches_manual_step_by_step_and_verifies_receipt() {
    let dir = unique_temp_dir("moonwater-gff-exon-vcf-stats");
    let recipe_path = repo_root().join("recipes/gff-exon-panel-vcf-stats.json");
    let recipe_text = std::fs::read_to_string(&recipe_path).unwrap();

    let validated = check_recipe(&recipe_text).expect("gff-exon-panel-vcf-stats must validate");
    assert_eq!(validated.topology(), "dag");
    assert_eq!(validated.inputs.len(), 2);

    // GFF3 with overlapping exons (1-based closed [101, 115] & [110, 120] -> BED [100, 120))
    // plus a non-exon CDS feature that must be ignored by `featureType: "exon"`.
    let gff3_bytes = concat!(
        "##gff-version 3\n",
        "chr1\tsrc\tgene\t1\t500\t.\t+\t.\tID=g1\n",
        "chr1\tsrc\texon\t101\t115\t.\t+\t.\tID=e1\n",
        "chr1\tsrc\texon\t110\t120\t.\t+\t.\tID=e2\n",
        "chr1\tsrc\tCDS\t300\t350\t.\t+\t0\tID=c1\n",
    )
    .as_bytes();
    let vcf_bytes = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        "chr1\t105\t.\tA\tG\t40\tPASS\t.\n", // in merged exon [100, 120) -> KEEP
        "chr1\t120\t.\tC\tT\t40\tPASS\t.\n", // 1-based pos 120 -> 0-based [119, 120), overlaps [100, 120) -> KEEP
        "chr1\t121\t.\tG\tA\t40\tPASS\t.\n", // 0-based [120, 121), book-ended -> EXCLUDE
        "chr1\t320\t.\tT\tC\t40\tPASS\t.\n", // in CDS only (not exon) -> EXCLUDE
    )
    .as_bytes();

    let gff_path = dir.join("ann.gff3");
    let vcf_path = dir.join("variants.vcf");
    let out_path = dir.join("exon-stats.json");
    let receipt_path = dir.join("exon-stats.receipt.json");
    std::fs::write(&gff_path, gff3_bytes).unwrap();
    std::fs::write(&vcf_path, vcf_bytes).unwrap();

    // Independent manual execution.
    let limits = ExecLimits::default();
    let mut exons_bed = Vec::new();
    run_tool(
        find_tool("moonwater.gff-to-bed@1.0.0").unwrap(),
        br#"{"bedColumns":3,"featureType":"exon","format":"gff3","nameAttribute":"ID"}"#,
        Cursor::new(gff3_bytes),
        &mut exons_bed,
        &limits,
    )
    .unwrap();
    let mut merged_exons = Vec::new();
    run_tool(
        find_tool("moonwater.bed-merge@1.0.0").unwrap(),
        br#"{"distance":0}"#,
        Cursor::new(&exons_bed),
        &mut merged_exons,
        &limits,
    )
    .unwrap();
    let mut exonic_vcf = Vec::new();
    let mut multi_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    multi_inputs.insert(
        "regions".to_string(),
        Box::new(Cursor::new(merged_exons.clone())),
    );
    multi_inputs.insert("variants".to_string(), Box::new(Cursor::new(vcf_bytes)));
    run_tool_multi(
        find_tool("moonwater.vcf-bed-intersect@1.0.0").unwrap(),
        br#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
        &mut multi_inputs,
        &mut exonic_vcf,
        &limits,
    )
    .unwrap();
    let mut expected_stats = Vec::new();
    run_tool(
        find_tool("moonwater.vcf-stats@1.0.0").unwrap(),
        b"{}",
        Cursor::new(&exonic_vcf),
        &mut expected_stats,
        &limits,
    )
    .unwrap();

    let run_out = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("annotations={}", gff_path.display()),
            "--input-port",
            &format!("variants={}", vcf_path.display()),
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
    let actual_stats = std::fs::read(&out_path).unwrap();
    assert_eq!(actual_stats, expected_stats);
    let stats_json = parse_json(std::str::from_utf8(&actual_stats).unwrap()).unwrap();
    assert_eq!(
        stats_json.as_object().unwrap().get("recordCount"),
        Some(&JsonValue::Int(2))
    );

    let verify_ok = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("annotations={}", gff_path.display()),
            "--input-port",
            &format!("variants={}", vcf_path.display()),
            "--output",
            out_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_ok.status.success(),
        "verify-receipt failed: {}",
        String::from_utf8_lossy(&verify_ok.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn diamond_dag_single_input_reconverging_at_bed_intersect_runs_without_deadlock() {
    // True diamond DAG:
    //   root (`bed-merge` distance=0)
    //     ├──> branch_a (`bed-merge` distance=5)  ──> join.a (`bed-intersect`)
    //     └──> branch_b (`bed-merge` distance=25) ──> join.b (`bed-intersect`)
    //                                                    └──> stats (`bed-stats`)
    // On >1 MiB input, naive bounded pipes would deadlock because `bed-intersect`
    // drains `b` to EOF before reading `a`; ADR-0011 staged topological evaluation
    // is mathematically deadlock-free.
    let diamond_json = r#"{
        "ref": {"id": "test.bed-diamond", "version": "1.0.0"},
        "steps": [
            {"id": "root", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 0}},
            {"id": "branch_a", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 5}},
            {"id": "branch_b", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 25}},
            {"id": "join", "tool": {"id": "moonwater.bed-intersect", "version": "1.0.0"}, "config": {"mode": "intersect"}},
            {"id": "stats", "tool": {"id": "moonwater.bed-stats", "version": "1.0.0"}, "config": {}}
        ],
        "edges": [
            {"fromStep": "root", "fromPort": "merged", "toStep": "branch_a", "toPort": "intervals"},
            {"fromStep": "root", "fromPort": "merged", "toStep": "branch_b", "toPort": "intervals"},
            {"fromStep": "branch_a", "fromPort": "merged", "toStep": "join", "toPort": "a"},
            {"fromStep": "branch_b", "fromPort": "merged", "toStep": "join", "toPort": "b"},
            {"fromStep": "join", "fromPort": "intersected", "toStep": "stats", "toPort": "intervals"}
        ]
    }"#;

    let validated = check_recipe(diamond_json).expect("valid diamond DAG must pass check_recipe");
    assert!(!validated.has_explicit_inputs());
    assert!(validated.has_fan_in());
    assert!(validated.is_dag());
    assert_eq!(validated.topology(), "dag");

    let report = parse_json(&validated_recipe_json(&validated)).unwrap();
    assert_eq!(
        report
            .as_object()
            .unwrap()
            .get("topology")
            .and_then(JsonValue::as_str),
        Some("dag")
    );

    // Generate >1 MiB synthetic BED input so any bounded pipe deadlock would trigger immediately.
    let mut big_bed = Vec::with_capacity(1_300_000);
    for i in 0..55_000u64 {
        let start = i * 40;
        let end = start + 10;
        let line = format!("chr1\t{start}\t{end}\n");
        big_bed.extend_from_slice(line.as_bytes());
    }
    assert!(big_bed.len() > 1_000_000);

    let limits = ExecLimits::default();
    let mut out_stream = Vec::new();
    run_recipe(&validated, Cursor::new(&big_bed), &mut out_stream, &limits)
        .expect("diamond DAG must execute without deadlock");

    let mut out_buffered = Vec::new();
    run_recipe_buffered(
        &validated,
        Cursor::new(&big_bed),
        &mut out_buffered,
        &limits,
    )
    .expect("buffered diamond DAG must execute cleanly");
    assert_eq!(out_stream, out_buffered);

    // Since branch_a (d=5) intervals are a subset of branch_b (d=25) merged intervals,
    // intersecting branch_a with branch_b reproduces branch_a's intervals exactly.
    let mut expected_branch_a = Vec::new();
    run_tool(
        find_tool("moonwater.bed-merge@1.0.0").unwrap(),
        br#"{"distance":5}"#,
        Cursor::new(&big_bed),
        &mut expected_branch_a,
        &limits,
    )
    .unwrap();
    let mut expected_stats = Vec::new();
    run_tool(
        find_tool("moonwater.bed-stats@1.0.0").unwrap(),
        b"{}",
        Cursor::new(&expected_branch_a),
        &mut expected_stats,
        &limits,
    )
    .unwrap();
    assert_eq!(out_stream, expected_stats);
}

#[test]
fn multi_port_recipe_surfaces_adr0010_errors_and_rejects_invalid_topologies_and_usage() {
    let dir = unique_temp_dir("moonwater-multi-port-errors");
    let recipe_path = repo_root().join("recipes/clinical-panel-vcf-qc.json");

    // 1. chrom_naming_mismatch (`chr1` in VCF vs `1` in BED) -> EXIT_INPUT (2),
    //    step="intersect", tool="moonwater.vcf-bed-intersect", hint present.
    let vcf_chr1 = dir.join("chr1.vcf");
    let bed_1 = dir.join("1.bed");
    std::fs::write(
        &vcf_chr1,
        "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t105\t.\tA\tG\t50\tPASS\t.\n",
    )
    .unwrap();
    std::fs::write(&bed_1, "1\t100\t120\n").unwrap();

    let mismatch = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("variants={}", vcf_chr1.display()),
            "--input-port",
            &format!("panel={}", bed_1.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(mismatch.status.code(), Some(i32::from(EXIT_INPUT)));
    let mm_err = parse_stderr_json(&mismatch.stderr);
    assert_eq!(
        mm_err.get("kind").and_then(JsonValue::as_str),
        Some("chrom_naming_mismatch")
    );
    assert_eq!(
        mm_err.get("step").and_then(JsonValue::as_str),
        Some("intersect")
    );
    assert_eq!(
        mm_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.vcf-bed-intersect")
    );
    assert!(mm_err.get("hint").and_then(JsonValue::as_str).is_some());

    // 2. Malformed BED on `panel` port -> step="merge_panel", tool="moonwater.bed-merge", port="panel".
    let bad_bed = dir.join("bad.bed");
    std::fs::write(&bad_bed, "chr1\t200\t100\n").unwrap();
    let bad_panel = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("variants={}", vcf_chr1.display()),
            "--input-port",
            &format!("panel={}", bad_bed.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_panel.status.code(), Some(i32::from(EXIT_INPUT)));
    let bp_err = parse_stderr_json(&bad_panel.stderr);
    assert_eq!(
        bp_err.get("step").and_then(JsonValue::as_str),
        Some("merge_panel")
    );
    assert_eq!(
        bp_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-merge")
    );
    assert_eq!(
        bp_err.get("port").and_then(JsonValue::as_str),
        Some("panel")
    );

    // 3. Passing `--input` to a multi-input recipe fails closed with EXIT_CONFIG (3) / `invalid_usage`.
    let bad_usage = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input",
            vcf_chr1.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_usage.status.code(), Some(i32::from(EXIT_CONFIG)));
    assert_eq!(
        parse_stderr_json(&bad_usage.stderr)
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("invalid_usage")
    );

    // 4. Missing required `--input-port panel=...` fails closed with EXIT_CONFIG (3) / `invalid_usage` + port.
    let missing_port = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("variants={}", vcf_chr1.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(missing_port.status.code(), Some(i32::from(EXIT_CONFIG)));
    let mp_err = parse_stderr_json(&missing_port.stderr);
    assert_eq!(
        mp_err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_usage")
    );
    assert_eq!(
        mp_err.get("port").and_then(JsonValue::as_str),
        Some("panel")
    );

    // 5. Unknown `--input-port` fails closed with EXIT_CONFIG (3) / `invalid_usage` + port.
    let unknown_port = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("variants={}", vcf_chr1.display()),
            "--input-port",
            &format!("panel={}", bed_1.display()),
            "--input-port",
            &format!("bogus={}", bed_1.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(unknown_port.status.code(), Some(i32::from(EXIT_CONFIG)));
    let up_err = parse_stderr_json(&unknown_port.stderr);
    assert_eq!(
        up_err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_usage")
    );
    assert_eq!(
        up_err.get("port").and_then(JsonValue::as_str),
        Some("bogus")
    );

    // 6. Multi-port cycle rejected with `unsupported_topology`.
    let cycle_with_inputs = r#"{
        "ref": {"id": "bad.dag-cycle", "version": "1.0.0"},
        "inputs": [
            {"name": "seed", "toStep": "a", "toPort": "a"}
        ],
        "steps": [
            {"id": "a", "tool": {"id": "moonwater.bed-intersect", "version": "1.0.0"}, "config": {"mode": "intersect"}},
            {"id": "b", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 0}}
        ],
        "edges": [
            {"fromStep": "a", "fromPort": "intersected", "toStep": "b", "toPort": "intervals"},
            {"fromStep": "b", "fromPort": "merged", "toStep": "a", "toPort": "b"}
        ]
    }"#;
    let cyc_err = check_recipe(cycle_with_inputs).expect_err("DAG cycle must be rejected");
    assert_eq!(cyc_err.exit_code, EXIT_CONFIG);
    assert_eq!(cyc_err.kind, "unsupported_topology");

    // 7. Duplicate port binding (external input + edge targeting the same port) -> `incompatible_recipe`.
    let dup_port = r#"{
        "ref": {"id": "bad.dup-binding", "version": "1.0.0"},
        "inputs": [
            {"name": "a_in", "toStep": "m", "toPort": "intervals"},
            {"name": "b_in", "toStep": "j", "toPort": "a"}
        ],
        "steps": [
            {"id": "m", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 0}},
            {"id": "j", "tool": {"id": "moonwater.bed-intersect", "version": "1.0.0"}, "config": {"mode": "intersect"}}
        ],
        "edges": [
            {"fromStep": "m", "fromPort": "merged", "toStep": "j", "toPort": "a"}
        ]
    }"#;
    let dup_err = check_recipe(dup_port).expect_err("duplicate port binding must be rejected");
    assert_eq!(dup_err.exit_code, EXIT_CONFIG);
    assert_eq!(dup_err.kind, "incompatible_recipe");
    assert_eq!(dup_err.step.as_deref(), Some("j"));
    assert_eq!(dup_err.port.as_deref(), Some("a"));

    // 8. Unbound input port (`j.b` never bound) -> `incompatible_recipe`.
    let missing_binding = r#"{
        "ref": {"id": "bad.unbound", "version": "1.0.0"},
        "inputs": [
            {"name": "a_in", "toStep": "j", "toPort": "a"}
        ],
        "steps": [
            {"id": "j", "tool": {"id": "moonwater.bed-intersect", "version": "1.0.0"}, "config": {"mode": "intersect"}}
        ],
        "edges": []
    }"#;
    let unbound_err = check_recipe(missing_binding).expect_err("unbound port must be rejected");
    assert_eq!(unbound_err.exit_code, EXIT_CONFIG);
    assert_eq!(unbound_err.kind, "incompatible_recipe");
    assert_eq!(unbound_err.step.as_deref(), Some("j"));
    assert_eq!(unbound_err.port.as_deref(), Some("b"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_plan_decomposes_nanopore_clinical_and_diamond_recipes() {
    // 1. Nanopore methylation probe prep:
    // Wave 0 = expand_probes -> (StageCut) map_probes.targets
    // Wave 1 = pileup -> (StreamEdge) map_probes.values -> (StreamEdge) sample_probes.intervals
    let nanopore = check_recipe(
        &std::fs::read_to_string(repo_root().join("recipes/nanopore-methylation-probe-prep.json"))
            .unwrap(),
    )
    .unwrap();
    let nano_plan = plan_recipe_waves(&nanopore);
    assert_eq!(nano_plan.num_waves, 2);
    let nano_step_wave = |id: &str| {
        let idx = nanopore
            .ordered_steps
            .iter()
            .position(|s| s.id == id)
            .unwrap();
        nano_plan.wave_of_step[idx]
    };
    assert_eq!(nano_step_wave("expand_probes"), 0);
    assert_eq!(nano_step_wave("pileup"), 1);
    assert_eq!(nano_step_wave("map_probes"), 1);
    assert_eq!(nano_step_wave("sample_probes"), 1);
    assert_eq!(nano_plan.edge_kinds[0], RecipeEdgeFlowKind::StageCut);
    assert_eq!(nano_plan.edge_kinds[1], RecipeEdgeFlowKind::StreamEdge);
    assert_eq!(nano_plan.edge_kinds[2], RecipeEdgeFlowKind::StreamEdge);

    // 2. Clinical panel BAM + VCF QC:
    // Wave 0 = merge_panel -> (StageCut fan-out) panel_depth.targets & intersect.regions
    // Wave 1 = panel_depth || (norm_vcf -> filter_vcf -> intersect -> variant_qc)
    let clinical = check_recipe(
        &std::fs::read_to_string(repo_root().join("recipes/clinical-panel-bam-vcf-qc.json"))
            .unwrap(),
    )
    .unwrap();
    let clin_plan = plan_recipe_waves(&clinical);
    assert_eq!(clin_plan.num_waves, 2);
    let clin_step_wave = |id: &str| {
        let idx = clinical
            .ordered_steps
            .iter()
            .position(|s| s.id == id)
            .unwrap();
        clin_plan.wave_of_step[idx]
    };
    assert_eq!(clin_step_wave("merge_panel"), 0);
    assert_eq!(clin_step_wave("panel_depth"), 1);
    assert_eq!(clin_step_wave("norm_vcf"), 1);
    assert_eq!(clin_step_wave("filter_vcf"), 1);
    assert_eq!(clin_step_wave("intersect"), 1);
    assert_eq!(clin_step_wave("variant_qc"), 1);
    assert_eq!(
        clin_plan.edge_kinds,
        vec![
            RecipeEdgeFlowKind::StageCut,
            RecipeEdgeFlowKind::StageCut,
            RecipeEdgeFlowKind::StreamEdge,
            RecipeEdgeFlowKind::StreamEdge,
            RecipeEdgeFlowKind::StreamEdge,
        ]
    );

    // 3. Single-root diamond BED DAG:
    // Wave 0 = root, Wave 1 = branch_b (materializes join.b index),
    // Wave 2 = branch_a -> (StreamEdge) join -> (StreamEdge) stats
    let diamond = check_recipe(
        r#"{
            "ref": {"id": "test.bed-diamond-waves", "version": "1.0.0"},
            "steps": [
                {"id": "root", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 0}},
                {"id": "branch_a", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 5}},
                {"id": "branch_b", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 25}},
                {"id": "join", "tool": {"id": "moonwater.bed-intersect", "version": "1.0.0"}, "config": {"mode": "intersect"}},
                {"id": "stats", "tool": {"id": "moonwater.bed-stats", "version": "1.0.0"}, "config": {}}
            ],
            "edges": [
                {"fromStep": "root", "fromPort": "merged", "toStep": "branch_a", "toPort": "intervals"},
                {"fromStep": "root", "fromPort": "merged", "toStep": "branch_b", "toPort": "intervals"},
                {"fromStep": "branch_a", "fromPort": "merged", "toStep": "join", "toPort": "a"},
                {"fromStep": "branch_b", "fromPort": "merged", "toStep": "join", "toPort": "b"},
                {"fromStep": "join", "fromPort": "intersected", "toStep": "stats", "toPort": "intervals"}
            ]
        }"#,
    )
    .unwrap();
    let dia_plan = plan_recipe_waves(&diamond);
    assert_eq!(dia_plan.num_waves, 3);
    let dia_step_wave = |id: &str| {
        let idx = diamond
            .ordered_steps
            .iter()
            .position(|s| s.id == id)
            .unwrap();
        dia_plan.wave_of_step[idx]
    };
    assert_eq!(dia_step_wave("root"), 0);
    assert_eq!(dia_step_wave("branch_b"), 1);
    assert_eq!(dia_step_wave("branch_a"), 1);
    assert_eq!(dia_step_wave("join"), 2);
    assert_eq!(dia_step_wave("stats"), 2);
    assert_eq!(
        dia_plan.edge_kinds,
        vec![
            RecipeEdgeFlowKind::StageCut,
            RecipeEdgeFlowKind::StageCut,
            RecipeEdgeFlowKind::StageCut,
            RecipeEdgeFlowKind::StageCut,
            RecipeEdgeFlowKind::StreamEdge,
        ]
    );
}

#[test]
fn multi_port_over_1mib_tight_pipe_threads4_and_diamond_parity() {
    let clinical = check_recipe(
        &std::fs::read_to_string(repo_root().join("recipes/clinical-panel-vcf-qc.json")).unwrap(),
    )
    .unwrap();

    // Generate >1.2 MiB VCF + panel BED covering chr1 and chr2.
    let mut vcf = Vec::with_capacity(1_350_000);
    vcf.extend_from_slice(b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n");
    for i in 0..45_000u64 {
        let pos = 100 + i * 20;
        let line = format!("chr1\t{pos}\t.\tA\tG\t50\tPASS\t.\n");
        vcf.extend_from_slice(line.as_bytes());
    }
    assert!(vcf.len() > 1_000_000);

    let panel_bed: &'static [u8] = b"chr1\t0\t1000000\tpanel_roi\n";

    let run_multi_bytes = |chunk_bytes: usize, max_chunks: usize, threads: usize| {
        let mut readers: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
        readers.insert("variants".to_string(), Box::new(Cursor::new(vcf.clone())));
        readers.insert("panel".to_string(), Box::new(Cursor::new(panel_bed)));
        let limits = ExecLimits {
            threads,
            ..ExecLimits::default()
        };
        let mut out = Vec::new();
        run_recipe_multi_with_pipe(
            &clinical,
            &mut readers,
            &mut out,
            &limits,
            chunk_bytes,
            max_chunks,
        )
        .unwrap();
        out
    };

    let mut default_readers: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    default_readers.insert("variants".to_string(), Box::new(Cursor::new(vcf.clone())));
    default_readers.insert("panel".to_string(), Box::new(Cursor::new(panel_bed)));
    let mut default_out = Vec::new();
    run_recipe_multi(
        &clinical,
        &mut default_readers,
        &mut default_out,
        &ExecLimits::default(),
    )
    .unwrap();

    let tight_t1 = run_multi_bytes(64, 2, 1);
    let tight_t4 = run_multi_bytes(64, 2, 4);
    assert_eq!(default_out, tight_t1);
    assert_eq!(default_out, tight_t4);

    // Also verify diamond DAG under tight pipe (64 B × 2) and threads=4 matches buffered oracle.
    let diamond = check_recipe(
        r#"{
            "ref": {"id": "test.bed-diamond-tight", "version": "1.0.0"},
            "steps": [
                {"id": "root", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 0}},
                {"id": "branch_a", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 5}},
                {"id": "branch_b", "tool": {"id": "moonwater.bed-merge", "version": "1.0.0"}, "config": {"distance": 25}},
                {"id": "join", "tool": {"id": "moonwater.bed-intersect", "version": "1.0.0"}, "config": {"mode": "intersect"}},
                {"id": "stats", "tool": {"id": "moonwater.bed-stats", "version": "1.0.0"}, "config": {}}
            ],
            "edges": [
                {"fromStep": "root", "fromPort": "merged", "toStep": "branch_a", "toPort": "intervals"},
                {"fromStep": "root", "fromPort": "merged", "toStep": "branch_b", "toPort": "intervals"},
                {"fromStep": "branch_a", "fromPort": "merged", "toStep": "join", "toPort": "a"},
                {"fromStep": "branch_b", "fromPort": "merged", "toStep": "join", "toPort": "b"},
                {"fromStep": "join", "fromPort": "intersected", "toStep": "stats", "toPort": "intervals"}
            ]
        }"#,
    )
    .unwrap();
    let mut big_bed = Vec::with_capacity(1_200_000);
    for i in 0..55_000u64 {
        let start = i * 40;
        let end = start + 10;
        let line = format!("chr1\t{start}\t{end}\n");
        big_bed.extend_from_slice(line.as_bytes());
    }
    let mut buf_out = Vec::new();
    run_recipe_buffered(
        &diamond,
        Cursor::new(&big_bed),
        &mut buf_out,
        &ExecLimits::default(),
    )
    .unwrap();
    let mut tight_diamond = Vec::new();
    run_recipe_with_pipe(
        &diamond,
        Cursor::new(&big_bed),
        &mut tight_diamond,
        &ExecLimits {
            threads: 4,
            ..ExecLimits::default()
        },
        64,
        2,
    )
    .unwrap();
    assert_eq!(buf_out, tight_diamond);
}

#[test]
fn multi_port_midstream_vcf_error_takes_upstream_precedence_under_tight_pipe() {
    let clinical = check_recipe(
        &std::fs::read_to_string(repo_root().join("recipes/clinical-panel-vcf-qc.json")).unwrap(),
    )
    .unwrap();

    // Valid prefix exceeding 300 KiB followed by a malformed VCF record (bad POS=0).
    let mut bad_vcf = Vec::with_capacity(360_000);
    bad_vcf.extend_from_slice(
        b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
    );
    for i in 0..7_000u64 {
        let pos = 100 + i * 10;
        let line = format!("chr1\t{pos}\t.\tA\tG\t50\tPASS\t.\n");
        bad_vcf.extend_from_slice(line.as_bytes());
    }
    bad_vcf.extend_from_slice(b"chr1\t0\t.\tA\tG\t50\tPASS\t.\n");

    let panel_bed: &'static [u8] = b"chr1\t0\t100000\troi\n";
    let mut readers: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    readers.insert("variants".to_string(), Box::new(Cursor::new(bad_vcf)));
    readers.insert("panel".to_string(), Box::new(Cursor::new(panel_bed)));

    let err = run_recipe_multi_with_pipe(
        &clinical,
        &mut readers,
        &mut Vec::new(),
        &ExecLimits {
            threads: 4,
            ..ExecLimits::default()
        },
        64,
        2,
    )
    .expect_err("mid-stream invalid VCF must report primary upstream error");
    assert_eq!(err.exit_code, EXIT_INPUT);
    assert_eq!(err.step.as_deref(), Some("filter_vcf"));
    assert_eq!(err.tool.as_deref(), Some("moonwater.vcf-filter"));
}

#[test]
fn streaming_external_port_fanout_streams_without_buffering_and_cancels_on_error() {
    let recipe = check_recipe(
        &std::fs::read_to_string(repo_root().join("recipes/nanopore-multimodal-bam-prep.json"))
            .unwrap(),
    )
    .unwrap();
    let bam_bytes =
        std::fs::read(repo_root().join("crates/bam-allele-counts/fixtures/sample.bam")).unwrap();
    assert!(
        bam_bytes.len() > 128,
        "fixture BAM must exceed tight max_input_bytes cap to prove non-buffered streaming"
    );
    let sites_bytes =
        std::fs::read(repo_root().join("crates/bam-allele-counts/fixtures/sites-with-indels.vcf"))
            .unwrap();
    let mismatch_sites_bytes = std::fs::read(
        repo_root().join("crates/bam-allele-counts/fixtures/sites-chrom-mismatch.vcf"),
    )
    .unwrap();
    let genome_bytes: &'static [u8] = b"chr1\t250000\nchr2\t150000\nchrM\t16569\n";
    let repeats_bytes: &'static [u8] = b"chr1\t150000\t160000\trepeat_centromere\n";

    let build_readers = |sites: Vec<u8>| -> BTreeMap<String, Box<dyn std::io::BufRead + Send>> {
        let mut readers: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
        readers.insert(
            "alignments".to_string(),
            Box::new(Cursor::new(bam_bytes.clone())),
        );
        readers.insert("genome".to_string(), Box::new(Cursor::new(genome_bytes)));
        readers.insert("repeats".to_string(), Box::new(Cursor::new(repeats_bytes)));
        readers.insert("sites".to_string(), Box::new(Cursor::new(sites)));
        readers
    };

    // 1. Baseline default run vs tight-pipe streaming fan-out with max_input_bytes smaller
    //    than the BAM file (proves `alignments` is never buffered into `ext_buffers`).
    let mut default_out = Vec::new();
    run_recipe_multi(
        &recipe,
        &mut build_readers(sites_bytes.clone()),
        &mut default_out,
        &ExecLimits::default(),
    )
    .unwrap();

    for threads in [1usize, 4usize] {
        let mut tight_out = Vec::new();
        run_recipe_multi_with_pipe(
            &recipe,
            &mut build_readers(sites_bytes.clone()),
            &mut tight_out,
            &ExecLimits {
                threads,
                max_input_bytes: 64,
                ..ExecLimits::default()
            },
            64,
            2,
        )
        .unwrap();
        assert_eq!(default_out, tight_out);
    }

    // 2. Early consumer failure (chrom_naming_mismatch in allele_counts) cancels sibling
    //    fan-out readers cleanly without deadlock under tight backpressure.
    let err = run_recipe_multi_with_pipe(
        &recipe,
        &mut build_readers(mismatch_sites_bytes),
        &mut Vec::new(),
        &ExecLimits {
            threads: 4,
            max_input_bytes: 64,
            ..ExecLimits::default()
        },
        64,
        2,
    )
    .expect_err("chrom mismatch in fan-out consumer must fail closed");
    assert_eq!(err.exit_code, EXIT_INPUT);
    assert_eq!(err.kind, "chrom_naming_mismatch");
    assert_eq!(err.step.as_deref(), Some("allele_counts"));
}
