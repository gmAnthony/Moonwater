//! Integration tests for v0.7.0 showcase multi-port DAG recipes:
//! - `recipes/nanopore-multimodal-bam-prep.json` (`moonwater.nanopore-multimodal-bam-prep`)
//! - `recipes/harmonized-window-gc-profile.json` (`moonwater.harmonized-window-gc-profile`)
//!
//! Covers:
//! - `check-recipe --json` topology, external input fan-out, Decision 4A port typing,
//!   step ordering, and `scientificValidation: "not-provided"`
//! - `run-recipe` end-to-end execution verified byte-for-byte against independent manual
//!   step-by-step tool invocations
//! - ADR-0008 multi-input recipe receipt generation, offline `verify-receipt --json`,
//!   and tamper detection (output tamper and input tamper)
//! - Fail-closed `chrom_naming_mismatch` and `unmapped_chrom` rejection (exit code 2,
//!   0 stdout bytes, structured ADR-0010 stderr JSON with `step`, `tool`, and `hint`)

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
fn nanopore_multimodal_bam_prep_matches_manual_3_sink_bundle_and_verifies_receipt() {
    let dir = unique_temp_dir("moonwater-nanopore-multimodal");
    let recipe_path = repo_root().join("recipes/nanopore-multimodal-bam-prep.json");
    let recipe_text = std::fs::read_to_string(&recipe_path).unwrap();

    // 1. Validate recipe structure via library and CLI `check-recipe --json`.
    let validated =
        check_recipe(&recipe_text).expect("nanopore-multimodal-bam-prep must pass check_recipe");
    assert!(validated.has_explicit_inputs());
    assert!(validated.is_dag());
    assert_eq!(validated.topology(), "dag");
    assert_eq!(validated.inputs.len(), 6);
    assert_eq!(
        validated.unique_input_names(),
        vec!["alignments", "genome", "repeats", "sites"]
    );
    assert_eq!(validated.ordered_steps.len(), 5);
    assert_eq!(validated.sink_indices().len(), 3);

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
    assert_eq!(check_obj.get("ok"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        check_obj.get("topology").and_then(JsonValue::as_str),
        Some("dag")
    );
    assert_eq!(
        check_obj
            .get("scientificValidation")
            .and_then(JsonValue::as_str),
        Some("not-provided")
    );
    assert_eq!(
        check_obj
            .get("inputs")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(6)
    );

    // Verify incompatible external input fan-out (BAM port + chrom.sizes port under one name)
    // is rejected fail-closed with `incompatible_recipe`.
    let bad_fanout = r#"{
        "ref": {"id": "bad.ext-fanout", "version": "0.1.0"},
        "inputs": [
            {"name": "shared", "toStep": "bam_qc", "toPort": "alignments"},
            {"name": "shared", "toStep": "make_bins", "toPort": "genome"}
        ],
        "steps": [
            {"id": "bam_qc", "tool": {"id": "moonwater.bam-stats", "version": "0.1.0"}, "config": {"requireBgzfEof": false}},
            {"id": "make_bins", "tool": {"id": "moonwater.bed-windows", "version": "0.1.0"}, "config": {"emitName": false, "minWindowSize": 1, "stepSize": 50, "windowSize": 50}}
        ],
        "edges": []
    }"#;
    let fanout_err = check_recipe(bad_fanout).expect_err("incompatible external fan-out must fail");
    assert_eq!(fanout_err.exit_code, EXIT_CONFIG);
    assert_eq!(fanout_err.kind, "incompatible_recipe");
    assert_eq!(fanout_err.port.as_deref(), Some("shared"));

    // 2. Prepare inputs: real BAM fixture + mixed SNP/indel VCF + 100 kb tiling genome + repeat mask.
    let bam_path = repo_root().join("crates/bam-allele-counts/fixtures/sample.bam");
    let bam_bytes = std::fs::read(&bam_path).unwrap();
    let sites_path = repo_root().join("crates/bam-allele-counts/fixtures/sites-with-indels.vcf");
    let sites_bytes = std::fs::read(&sites_path).unwrap();

    // Genome yields 6 raw 100 kb bins:
    //   chr1_1 [0, 100000), chr1_2 [100000, 200000), chr1_3 [200000, 250000),
    //   chr2_1 [0, 100000), chr2_2 [100000, 150000), chrM_1 [0, 16569).
    // Repeat mask overlaps chr1_2 -> excluded by `bed-intersect (exclude-a)`, leaving 5 bins.
    let genome_bytes = b"chr1\t250000\nchr2\t150000\nchrM\t16569\n";
    let repeats_bytes = b"chr1\t150000\t160000\trepeat_centromere\n";

    let genome_path = dir.join("genome.chrom.sizes");
    let repeats_path = dir.join("repeats.bed");
    let out_path = dir.join("multimodal-bundle.json");
    let receipt_path = dir.join("multimodal.receipt.json");
    std::fs::write(&genome_path, genome_bytes).unwrap();
    std::fs::write(&repeats_path, repeats_bytes).unwrap();

    // 3. Independent manual step-by-step oracle for all 3 terminal JSON sinks.
    let limits = ExecLimits::default();

    let mut expected_bam_qc_bytes = Vec::new();
    run_tool(
        find_tool("moonwater.bam-stats@0.1.0").unwrap(),
        br#"{"requireBgzfEof":false}"#,
        Cursor::new(&bam_bytes),
        &mut expected_bam_qc_bytes,
        &limits,
    )
    .unwrap();

    let mut raw_bins = Vec::new();
    run_tool(
        find_tool("moonwater.bed-windows@0.1.0").unwrap(),
        br#"{"emitName":true,"minWindowSize":1,"stepSize":100000,"windowSize":100000}"#,
        Cursor::new(genome_bytes),
        &mut raw_bins,
        &limits,
    )
    .unwrap();

    let mut unmasked_bins = Vec::new();
    let mut intersect_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    intersect_inputs.insert("a".to_string(), Box::new(Cursor::new(raw_bins)));
    intersect_inputs.insert("b".to_string(), Box::new(Cursor::new(repeats_bytes)));
    run_tool_multi(
        find_tool("moonwater.bed-intersect@0.1.0").unwrap(),
        br#"{"mode":"exclude-a"}"#,
        &mut intersect_inputs,
        &mut unmasked_bins,
        &limits,
    )
    .unwrap();

    let mut expected_depth_bytes = Vec::new();
    let mut depth_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    depth_inputs.insert(
        "alignments".to_string(),
        Box::new(Cursor::new(bam_bytes.clone())),
    );
    depth_inputs.insert("targets".to_string(), Box::new(Cursor::new(unmasked_bins)));
    run_tool_multi(
        find_tool("moonwater.bam-depth@0.1.0").unwrap(),
        br#"{"chromMismatchPolicy":"reject","countDeletions":false,"depthThresholds":[1,10,20,30],"minMapq":0,"primaryOnly":true,"requireBgzfEof":false}"#,
        &mut depth_inputs,
        &mut expected_depth_bytes,
        &limits,
    )
    .unwrap();

    let mut expected_allele_bytes = Vec::new();
    let mut allele_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    allele_inputs.insert("alignments".to_string(), Box::new(Cursor::new(bam_bytes)));
    allele_inputs.insert("sites".to_string(), Box::new(Cursor::new(sites_bytes)));
    run_tool_multi(
        find_tool("moonwater.bam-allele-counts@0.1.0").unwrap(),
        br#"{"chromMismatchPolicy":"reject","minBaseq":0,"minMapq":0,"nonSnpPolicy":"skip","primaryOnly":true,"requireBgzfEof":false}"#,
        &mut allele_inputs,
        &mut expected_allele_bytes,
        &limits,
    )
    .unwrap();

    let mut expected_outputs = BTreeMap::new();
    expected_outputs.insert(
        "allele_counts".to_string(),
        parse_json(std::str::from_utf8(&expected_allele_bytes).unwrap()).unwrap(),
    );
    expected_outputs.insert(
        "bam_qc".to_string(),
        parse_json(std::str::from_utf8(&expected_bam_qc_bytes).unwrap()).unwrap(),
    );
    expected_outputs.insert(
        "binned_depth".to_string(),
        parse_json(std::str::from_utf8(&expected_depth_bytes).unwrap()).unwrap(),
    );
    let mut expected_recipe_ref = BTreeMap::new();
    expected_recipe_ref.insert(
        "id".to_string(),
        JsonValue::String("moonwater.nanopore-multimodal-bam-prep".to_string()),
    );
    expected_recipe_ref.insert(
        "version".to_string(),
        JsonValue::String("0.1.0".to_string()),
    );
    let mut expected_bundle = BTreeMap::new();
    expected_bundle.insert("outputs".to_string(), JsonValue::Object(expected_outputs));
    expected_bundle.insert("recipe".to_string(), JsonValue::Object(expected_recipe_ref));
    expected_bundle.insert(
        "schemaVersion".to_string(),
        JsonValue::String("1".to_string()),
    );
    let mut expected_bundle_bytes = JsonValue::Object(expected_bundle)
        .to_canonical_string()
        .into_bytes();
    expected_bundle_bytes.push(b'\n');

    // 4. Execute recipe via CLI with all 4 `--input-port` flags and `--receipt`.
    let run_out = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("repeats={}", repeats_path.display()),
            "--input-port",
            &format!("sites={}", sites_path.display()),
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

    let actual_bundle_bytes = std::fs::read(&out_path).unwrap();
    assert_eq!(actual_bundle_bytes, expected_bundle_bytes);

    let bundle_json = parse_json(std::str::from_utf8(&actual_bundle_bytes).unwrap()).unwrap();
    let outputs_obj = bundle_json
        .as_object()
        .unwrap()
        .get("outputs")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert_eq!(
        outputs_obj.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["allele_counts", "bam_qc", "binned_depth"]
    );

    let bam_qc_header = outputs_obj
        .get("bam_qc")
        .and_then(JsonValue::as_object)
        .and_then(|o| o.get("header"))
        .and_then(JsonValue::as_object)
        .unwrap();
    assert_eq!(
        bam_qc_header.get("bgzfEofPresent"),
        Some(&JsonValue::Bool(true))
    );

    let depth_obj = outputs_obj
        .get("binned_depth")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert_eq!(depth_obj.get("targetCount"), Some(&JsonValue::Int(5)));
    assert_eq!(
        depth_obj.get("totalTargetBases"),
        Some(&JsonValue::Int(316_569))
    );

    let allele_obj = outputs_obj
        .get("allele_counts")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert_eq!(allele_obj.get("siteCount"), Some(&JsonValue::Int(2)));
    assert_eq!(
        allele_obj.get("skippedNonSnpCount"),
        Some(&JsonValue::Int(4))
    );
    assert_eq!(
        allele_obj.get("totalEvaluatedDepth"),
        Some(&JsonValue::Int(9))
    );

    // 5. Verify ADR-0008 multi-input receipt (`alignments`, `genome`, `repeats`, `sites`),
    //    offline `verify-receipt --json`, and tamper detection.
    let receipt_text = std::fs::read_to_string(&receipt_path).unwrap();
    let receipt_val = parse_json(receipt_text.trim()).unwrap();
    let receipt_inputs = receipt_val
        .as_object()
        .unwrap()
        .get("inputs")
        .and_then(JsonValue::as_object)
        .unwrap();
    let input_keys: Vec<&str> = receipt_inputs.keys().map(String::as_str).collect();
    assert_eq!(input_keys, vec!["alignments", "genome", "repeats", "sites"]);

    let verify_ok = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("repeats={}", repeats_path.display()),
            "--input-port",
            &format!("sites={}", sites_path.display()),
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
    let report = parse_json(std::str::from_utf8(&verify_ok.stdout).unwrap()).unwrap();
    assert_eq!(
        report.as_object().unwrap().get("verified"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        report.as_object().unwrap().get("outputMatch"),
        Some(&JsonValue::Bool(true))
    );

    // Tamper detection: alter 1 byte in output bundle -> verify-receipt must fail closed.
    let tampered_out = dir.join("multimodal-tampered.json");
    let mut tampered_bytes = actual_bundle_bytes.clone();
    tampered_bytes[0] = b' ';
    std::fs::write(&tampered_out, &tampered_bytes).unwrap();
    let verify_tampered_out = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("repeats={}", repeats_path.display()),
            "--input-port",
            &format!("sites={}", sites_path.display()),
            "--output",
            tampered_out.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        verify_tampered_out.status.code(),
        Some(i32::from(EXIT_INPUT))
    );

    // Tamper detection: alter `repeats` input -> verify-receipt must detect input digest mismatch.
    let tampered_repeats = dir.join("repeats-tampered.bed");
    std::fs::write(&tampered_repeats, b"chr1\t210000\t220000\tother\n").unwrap();
    let verify_tampered_in = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("repeats={}", tampered_repeats.display()),
            "--input-port",
            &format!("sites={}", sites_path.display()),
            "--output",
            out_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        verify_tampered_in.status.code(),
        Some(i32::from(EXIT_INPUT))
    );

    // 6a. Fail-closed `chrom_naming_mismatch` on `sites` (Ensembl 1/MT vs UCSC chr1/chrM BAM).
    let mismatch_sites =
        repo_root().join("crates/bam-allele-counts/fixtures/sites-chrom-mismatch.vcf");
    let sites_mm = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("repeats={}", repeats_path.display()),
            "--input-port",
            &format!("sites={}", mismatch_sites.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(sites_mm.status.code(), Some(i32::from(EXIT_INPUT)));
    assert!(
        sites_mm.stdout.is_empty(),
        "fail-closed mismatch must leak 0 stdout bytes"
    );
    let sites_mm_err = parse_stderr_json(&sites_mm.stderr);
    assert_eq!(
        sites_mm_err.get("kind").and_then(JsonValue::as_str),
        Some("chrom_naming_mismatch")
    );
    assert_eq!(
        sites_mm_err.get("step").and_then(JsonValue::as_str),
        Some("allele_counts")
    );
    assert_eq!(
        sites_mm_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bam-allele-counts")
    );
    assert!(sites_mm_err
        .get("hint")
        .and_then(JsonValue::as_str)
        .is_some());

    // 6b. Fail-closed `chrom_naming_mismatch` on `genome` (Ensembl 1/2 bins vs UCSC chr1/chr2 BAM).
    let ensembl_genome = dir.join("genome-ensembl.chrom.sizes");
    std::fs::write(&ensembl_genome, b"1\t250000\n2\t150000\n").unwrap();
    let genome_mm = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("genome={}", ensembl_genome.display()),
            "--input-port",
            &format!("repeats={}", repeats_path.display()),
            "--input-port",
            &format!("sites={}", sites_path.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(genome_mm.status.code(), Some(i32::from(EXIT_INPUT)));
    assert!(
        genome_mm.stdout.is_empty(),
        "fail-closed mismatch must leak 0 stdout bytes"
    );
    let genome_mm_err = parse_stderr_json(&genome_mm.stderr);
    assert_eq!(
        genome_mm_err.get("kind").and_then(JsonValue::as_str),
        Some("chrom_naming_mismatch")
    );
    assert_eq!(
        genome_mm_err.get("step").and_then(JsonValue::as_str),
        Some("binned_depth")
    );
    assert_eq!(
        genome_mm_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bam-depth")
    );
    assert!(genome_mm_err
        .get("hint")
        .and_then(JsonValue::as_str)
        .is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn harmonized_window_gc_profile_matches_manual_pipeline_and_verifies_receipt() {
    let dir = unique_temp_dir("moonwater-harmonized-gc");
    let recipe_path = repo_root().join("recipes/harmonized-window-gc-profile.json");
    let recipe_text = std::fs::read_to_string(&recipe_path).unwrap();

    // 1. Validate Decision 4A recipe structure via library and CLI `check-recipe --json`.
    let validated = check_recipe(&recipe_text)
        .expect("harmonized-window-gc-profile must pass Decision 4A check_recipe");
    assert!(validated.has_explicit_inputs());
    assert!(validated.is_dag());
    assert_eq!(validated.topology(), "dag");
    assert_eq!(validated.inputs.len(), 4);
    assert_eq!(
        validated.unique_input_names(),
        vec!["genome", "aliases", "repeats", "reference"]
    );
    assert_eq!(validated.ordered_steps.len(), 4);
    assert_eq!(validated.sink_indices().len(), 1);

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
    assert_eq!(check_obj.get("ok"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        check_obj.get("topology").and_then(JsonValue::as_str),
        Some("dag")
    );
    assert_eq!(
        check_obj
            .get("scientificValidation")
            .and_then(JsonValue::as_str),
        Some("not-provided")
    );
    assert_eq!(
        check_obj
            .get("inputs")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(4)
    );

    // 2. Prepare synthetic inputs:
    //    - RefSeq/Ensembl 5-column .fa.fai (`NC_060925.1` length 250,000, `MT` length 100)
    //    - 2-column TSV alias map (`NC_060925.1 -> chr1`, `MT -> chrM`)
    //    - Repeat mask excluding window `chr1_2` (`[100000, 200000)`)
    //    - Deterministic FASTA reference for `chr1` (250 kb) and `chrM` (100 bp)
    //      with known AT/GC ratios, N bases, and soft-masked lowercase bases.
    let genome_bytes = concat!(
        "NC_060925.1\t250000\t6\t250000\t250001\n",
        "MT\t100\t250013\t100\t101\n",
    )
    .as_bytes();
    let aliases_bytes = b"# RefSeq + Ensembl to UCSC\nNC_060925.1\tchr1\nMT\tchrM\n";
    let repeats_bytes = b"chr1\t120000\t125000\trepeat_line1\n";

    // chr1 [0, 100000): 50,000 'A' + 25,000 'C' + 25,000 'g' (soft-masked) -> AT=0.500000, GC=0.500000, masked=25000
    // chr1 [100000, 200000): 100,000 'N' (excluded by repeats)
    // chr1 [200000, 250000): 30,000 'T' + 10,000 'G' + 10,000 'N' -> AT=0.600000, GC=0.200000, masked=0
    // chrM [0, 100): 25 'a' + 25 'c' + 25 'G' + 25 'T' -> AT=0.500000, GC=0.500000, masked=50
    let mut chr1_seq = Vec::with_capacity(250_000);
    chr1_seq.extend(std::iter::repeat_n(b'A', 50_000));
    chr1_seq.extend(std::iter::repeat_n(b'C', 25_000));
    chr1_seq.extend(std::iter::repeat_n(b'g', 25_000));
    chr1_seq.extend(std::iter::repeat_n(b'N', 100_000));
    chr1_seq.extend(std::iter::repeat_n(b'T', 30_000));
    chr1_seq.extend(std::iter::repeat_n(b'G', 10_000));
    chr1_seq.extend(std::iter::repeat_n(b'N', 10_000));

    let mut chr_m_seq = Vec::with_capacity(100);
    chr_m_seq.extend(std::iter::repeat_n(b'a', 25));
    chr_m_seq.extend(std::iter::repeat_n(b'c', 25));
    chr_m_seq.extend(std::iter::repeat_n(b'G', 25));
    chr_m_seq.extend(std::iter::repeat_n(b'T', 25));

    let mut fasta_bytes = Vec::with_capacity(250_200);
    fasta_bytes.extend_from_slice(b">chr1\n");
    fasta_bytes.extend_from_slice(&chr1_seq);
    fasta_bytes.extend_from_slice(b"\n>chrM\n");
    fasta_bytes.extend_from_slice(&chr_m_seq);
    fasta_bytes.push(b'\n');

    let genome_path = dir.join("genome.fa.fai");
    let aliases_path = dir.join("aliases.tsv");
    let repeats_path = dir.join("repeats.bed");
    let reference_path = dir.join("reference.fa");
    let out_path = dir.join("window-gc.bed");
    let receipt_path = dir.join("harmonized-gc.receipt.json");
    std::fs::write(&genome_path, genome_bytes).unwrap();
    std::fs::write(&aliases_path, aliases_bytes).unwrap();
    std::fs::write(&repeats_path, repeats_bytes).unwrap();
    std::fs::write(&reference_path, &fasta_bytes).unwrap();

    // 3. Independent manual step-by-step oracle.
    let limits = ExecLimits::default();

    let mut renamed_genome = Vec::new();
    let mut rename_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    rename_inputs.insert("input".to_string(), Box::new(Cursor::new(genome_bytes)));
    rename_inputs.insert("aliases".to_string(), Box::new(Cursor::new(aliases_bytes)));
    run_tool_multi(
        find_tool("moonwater.chrom-rename@0.1.0").unwrap(),
        br#"{"format":"chrom_sizes","unmappedPolicy":"reject"}"#,
        &mut rename_inputs,
        &mut renamed_genome,
        &limits,
    )
    .unwrap();

    let mut windows_bed = Vec::new();
    run_tool(
        find_tool("moonwater.bed-windows@0.1.0").unwrap(),
        br#"{"emitName":true,"minWindowSize":1,"stepSize":100000,"windowSize":100000}"#,
        Cursor::new(&renamed_genome),
        &mut windows_bed,
        &limits,
    )
    .unwrap();

    let mut masked_windows = Vec::new();
    let mut intersect_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    intersect_inputs.insert("a".to_string(), Box::new(Cursor::new(windows_bed)));
    intersect_inputs.insert("b".to_string(), Box::new(Cursor::new(repeats_bytes)));
    run_tool_multi(
        find_tool("moonwater.bed-intersect@0.1.0").unwrap(),
        br#"{"mode":"exclude-a"}"#,
        &mut intersect_inputs,
        &mut masked_windows,
        &limits,
    )
    .unwrap();

    let mut expected_nuc = Vec::new();
    let mut nuc_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    nuc_inputs.insert(
        "intervals".to_string(),
        Box::new(Cursor::new(masked_windows)),
    );
    nuc_inputs.insert("reference".to_string(), Box::new(Cursor::new(fasta_bytes)));
    run_tool_multi(
        find_tool("moonwater.bed-nuc@0.1.0").unwrap(),
        br#"{"chromMismatchPolicy":"reject","gcDenominator":"total"}"#,
        &mut nuc_inputs,
        &mut expected_nuc,
        &limits,
    )
    .unwrap();

    // 4. Execute recipe via CLI with all 4 `--input-port` flags and `--receipt`.
    let run_out = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("aliases={}", aliases_path.display()),
            "--input-port",
            &format!("repeats={}", repeats_path.display()),
            "--input-port",
            &format!("reference={}", reference_path.display()),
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

    let actual_nuc = std::fs::read(&out_path).unwrap();
    assert_eq!(actual_nuc, expected_nuc);
    assert_eq!(
        std::str::from_utf8(&actual_nuc).unwrap(),
        concat!(
            "chr1\t0\t100000\t0.500000\t0.500000\t50000\t25000\t25000\t0\t0\t0\t25000\t100000\n",
            "chr1\t200000\t250000\t0.600000\t0.200000\t0\t0\t10000\t30000\t10000\t0\t0\t50000\n",
            "chrM\t0\t100\t0.500000\t0.500000\t25\t25\t25\t25\t0\t0\t50\t100\n",
        )
    );

    // 5. Verify ADR-0008 multi-input receipt (`aliases`, `genome`, `reference`, `repeats`),
    //    offline `verify-receipt --json`, and tamper detection.
    let receipt_text = std::fs::read_to_string(&receipt_path).unwrap();
    let receipt_val = parse_json(receipt_text.trim()).unwrap();
    let receipt_inputs = receipt_val
        .as_object()
        .unwrap()
        .get("inputs")
        .and_then(JsonValue::as_object)
        .unwrap();
    let input_keys: Vec<&str> = receipt_inputs.keys().map(String::as_str).collect();
    assert_eq!(
        input_keys,
        vec!["aliases", "genome", "reference", "repeats"]
    );

    let verify_ok = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("aliases={}", aliases_path.display()),
            "--input-port",
            &format!("repeats={}", repeats_path.display()),
            "--input-port",
            &format!("reference={}", reference_path.display()),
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
    let report = parse_json(std::str::from_utf8(&verify_ok.stdout).unwrap()).unwrap();
    assert_eq!(
        report.as_object().unwrap().get("verified"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        report.as_object().unwrap().get("outputMatch"),
        Some(&JsonValue::Bool(true))
    );

    // Tamper detection: alter output TSV -> verify-receipt fails closed.
    let tampered_out = dir.join("window-gc-tampered.bed");
    let mut tampered_nuc = actual_nuc.clone();
    tampered_nuc.push(b'\n');
    std::fs::write(&tampered_out, &tampered_nuc).unwrap();
    let verify_tampered = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("aliases={}", aliases_path.display()),
            "--input-port",
            &format!("repeats={}", repeats_path.display()),
            "--input-port",
            &format!("reference={}", reference_path.display()),
            "--output",
            tampered_out.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(verify_tampered.status.code(), Some(i32::from(EXIT_INPUT)));

    // 6a. Fail-closed `unmapped_chrom` in `harmonize_genome`: unmapped scaffold in genome.
    let unmapped_genome = dir.join("genome-unmapped.chrom.sizes");
    std::fs::write(&unmapped_genome, b"NC_060925.1\t250000\nGL000192.1\t500\n").unwrap();
    let unmapped = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("genome={}", unmapped_genome.display()),
            "--input-port",
            &format!("aliases={}", aliases_path.display()),
            "--input-port",
            &format!("repeats={}", repeats_path.display()),
            "--input-port",
            &format!("reference={}", reference_path.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(unmapped.status.code(), Some(i32::from(EXIT_INPUT)));
    assert!(
        unmapped.stdout.is_empty(),
        "fail-closed unmapped_chrom must leak 0 stdout bytes"
    );
    let unmapped_err = parse_stderr_json(&unmapped.stderr);
    assert_eq!(
        unmapped_err.get("kind").and_then(JsonValue::as_str),
        Some("unmapped_chrom")
    );
    assert_eq!(
        unmapped_err.get("step").and_then(JsonValue::as_str),
        Some("harmonize_genome")
    );
    assert_eq!(
        unmapped_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.chrom-rename")
    );
    assert!(unmapped_err
        .get("hint")
        .and_then(JsonValue::as_str)
        .is_some());

    // 6b. Fail-closed `chrom_naming_mismatch` in `window_gc`: aliases map to Ensembl `1`/`MT`
    //     while FASTA reference uses UCSC `chr1`/`chrM`.
    let ensembl_aliases = dir.join("aliases-to-ensembl.tsv");
    std::fs::write(&ensembl_aliases, b"NC_060925.1\t1\nMT\tMT\n").unwrap();
    let mismatch = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("genome={}", genome_path.display()),
            "--input-port",
            &format!("aliases={}", ensembl_aliases.display()),
            "--input-port",
            &format!("repeats={}", repeats_path.display()),
            "--input-port",
            &format!("reference={}", reference_path.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(mismatch.status.code(), Some(i32::from(EXIT_INPUT)));
    assert!(
        mismatch.stdout.is_empty(),
        "fail-closed chrom_naming_mismatch must leak 0 stdout bytes"
    );
    let mm_err = parse_stderr_json(&mismatch.stderr);
    assert_eq!(
        mm_err.get("kind").and_then(JsonValue::as_str),
        Some("chrom_naming_mismatch")
    );
    assert_eq!(
        mm_err.get("step").and_then(JsonValue::as_str),
        Some("window_gc")
    );
    assert_eq!(
        mm_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-nuc")
    );
    assert!(mm_err.get("hint").and_then(JsonValue::as_str).is_some());

    let _ = std::fs::remove_dir_all(&dir);
}
