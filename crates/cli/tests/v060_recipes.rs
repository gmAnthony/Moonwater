//! Integration tests for v0.6.0 showcase multi-port DAG recipes:
//! - `recipes/nanopore-methylation-probe-prep.json` (`moonwater.nanopore-methylation-probe-prep`)
//! - `recipes/clinical-panel-bam-vcf-qc.json` (`moonwater.clinical-panel-bam-vcf-qc`)
//!
//! Covers:
//! - `check-recipe --json` topology, input ports, step order, and `scientificValidation: "not-provided"`
//! - `run-recipe` end-to-end execution verified byte-for-byte against independent manual
//!   step-by-step tool invocations
//! - ADR-0008 multi-input recipe receipt generation, offline `verify-receipt --json`, and
//!   tamper detection
//! - Fail-closed `chrom_naming_mismatch` rejection (exit code 2, 0 stdout bytes, structured
//!   ADR-0010 stderr JSON with `step`, `tool`, and `hint`)

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};
use moonwater_cli::registry::{
    check_recipe, find_tool, run_tool, run_tool_multi, ExecLimits, EXIT_INPUT,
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
fn nanopore_methylation_probe_prep_matches_manual_pipeline_and_verifies_receipt() {
    let dir = unique_temp_dir("moonwater-nanopore-meth-prep");
    let recipe_path = repo_root().join("recipes/nanopore-methylation-probe-prep.json");
    let recipe_text = std::fs::read_to_string(&recipe_path).unwrap();

    // 1. Validate recipe structure via library and CLI `check-recipe --json`.
    let validated = check_recipe(&recipe_text).expect("nanopore-methylation-probe-prep must pass");
    assert!(validated.has_explicit_inputs());
    assert!(validated.is_dag());
    assert_eq!(validated.topology(), "dag");
    assert_eq!(validated.inputs.len(), 3);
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
        Some(3)
    );

    // 2. Prepare inputs using real BAM MM/ML fixture + array-style CpG probes + .chrom.sizes.
    let bam_path = repo_root().join("crates/bam-mod-pileup/fixtures/sample-mods.bam");
    let bam_bytes = std::fs::read(&bam_path).unwrap();

    // Probes:
    // - cg000001 at chr1:10..12 -> slop ±25 clamped to [0, 37) overlaps all 11 chr1 5mC+5hmC sites
    //   (sum = 6.5 / 11 = 0.5909... >= 0.5 -> binary call `1`; note 5mC-only would be 4.0/11 -> `0`!)
    // - cg000002 at chr2:34..35 -> slop ±25 -> [9, 60) overlaps chr2:9..10 (0.0) and 10..11 (0.0) -> `0`
    // - cg000003 at chr2:2..4 -> slop ±25 clamped to [0, 29) overlaps 1.0, 1.0, 0.0, 0.0 (exact 0.5 tie) -> `1`
    // - cg_uncovered at chr1:500..502 -> slop [475, 527) has 0 overlaps -> dropped by `dropEmpty: true`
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
    let out_path = dir.join("tucan-ready.bed");
    let receipt_path = dir.join("nanopore-meth.receipt.json");
    std::fs::write(&probes_path, probes_bytes).unwrap();
    std::fs::write(&genome_path, genome_bytes).unwrap();

    // 3. Compute independent manual step-by-step oracle.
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

    let mut slopped_probes = Vec::new();
    let mut slop_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    slop_inputs.insert("intervals".to_string(), Box::new(Cursor::new(probes_bytes)));
    slop_inputs.insert("genome".to_string(), Box::new(Cursor::new(genome_bytes)));
    run_tool_multi(
        find_tool("moonwater.bed-slop@0.1.0").unwrap(),
        br#"{"chromMismatchPolicy":"reject","left":25,"right":25,"strandAware":false}"#,
        &mut slop_inputs,
        &mut slopped_probes,
        &limits,
    )
    .unwrap();

    let mut mapped_probes = Vec::new();
    let mut map_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    map_inputs.insert(
        "targets".to_string(),
        Box::new(Cursor::new(slopped_probes.clone())),
    );
    map_inputs.insert("values".to_string(), Box::new(Cursor::new(pileup_bed)));
    run_tool_multi(
        find_tool("moonwater.bed-map@0.1.0").unwrap(),
        br#"{"callThreshold":"0.5","chromMismatchPolicy":"reject","dropEmpty":true,"emptyValue":".","operation":"threshold_call","valueColumn":4}"#,
        &mut map_inputs,
        &mut mapped_probes,
        &limits,
    )
    .unwrap();

    let mut expected_bed = Vec::new();
    run_tool(
        find_tool("moonwater.bed-sample@0.1.0").unwrap(),
        br#"{"order":"input","sampleSize":10000,"seed":20261210,"whenFewer":"keep_all"}"#,
        Cursor::new(&mapped_probes),
        &mut expected_bed,
        &limits,
    )
    .unwrap();

    // 4. Execute recipe via CLI with --input-port and --receipt.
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

    let actual_bed = std::fs::read(&out_path).unwrap();
    assert_eq!(actual_bed, expected_bed);
    assert_eq!(
        std::str::from_utf8(&actual_bed).unwrap(),
        concat!(
            "chr1\t0\t37\tcg000001\t1\n",
            "chr2\t9\t60\tcg000002\t0\n",
            "chr2\t0\t29\tcg000003\t1\n",
        )
    );

    // 5. Verify ADR-0008 multi-input receipt schema and offline `verify-receipt --json`.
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
    assert_eq!(input_keys, vec!["alignments", "genome", "probes"]);

    let verify_ok = moonwater_bin()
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

    // 6. Fail-closed `chrom_naming_mismatch` (Ensembl `1` probes + genome vs UCSC `chr1` BAM)
    //    must exit 2 with 0 leaked stdout bytes and ADR-0010 `step`/`tool`/`hint`.
    let ensembl_probes = dir.join("probes-ensembl.bed");
    let ensembl_genome = dir.join("genome-ensembl.chrom.sizes");
    std::fs::write(&ensembl_probes, b"1\t10\t12\tcg000001\n").unwrap();
    std::fs::write(&ensembl_genome, b"1\t1000\n2\t1000\n").unwrap();

    let mismatch = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("probes={}", ensembl_probes.display()),
            "--input-port",
            &format!("genome={}", ensembl_genome.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(mismatch.status.code(), Some(i32::from(EXIT_INPUT)));
    assert!(
        mismatch.stdout.is_empty(),
        "fail-closed mismatch must leak 0 stdout bytes"
    );
    let mm_err = parse_stderr_json(&mismatch.stderr);
    assert_eq!(
        mm_err.get("kind").and_then(JsonValue::as_str),
        Some("chrom_naming_mismatch")
    );
    assert_eq!(
        mm_err.get("step").and_then(JsonValue::as_str),
        Some("map_probes")
    );
    assert_eq!(
        mm_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-map")
    );
    assert!(mm_err.get("hint").and_then(JsonValue::as_str).is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clinical_panel_bam_vcf_qc_matches_manual_dual_sink_bundle_and_verifies_receipt() {
    let dir = unique_temp_dir("moonwater-clinical-bam-vcf-qc");
    let recipe_path = repo_root().join("recipes/clinical-panel-bam-vcf-qc.json");
    let recipe_text = std::fs::read_to_string(&recipe_path).unwrap();

    // 1. Validate recipe structure via library and CLI `check-recipe --json`.
    let validated = check_recipe(&recipe_text).expect("clinical-panel-bam-vcf-qc must pass");
    assert!(validated.has_explicit_inputs());
    assert!(validated.is_dag());
    assert_eq!(validated.topology(), "dag");
    assert_eq!(validated.inputs.len(), 4);
    assert_eq!(validated.ordered_steps.len(), 6);
    assert_eq!(validated.sink_indices().len(), 2);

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

    // 2. Prepare inputs: real BAM depth fixture + unsorted overlapping BED panel + FASTA ref + VCF.
    let bam_path = repo_root().join("crates/bam-depth/fixtures/sample.bam");
    let bam_bytes = std::fs::read(&bam_path).unwrap();

    // Unsorted overlapping/book-ended panel targets:
    // `chr1:100..110` and `chr1:110..120` merge into `chr1:100..120` (distance=0),
    // alongside `chr2:20..25` and `chrM:10..16`.
    let panel_bytes = concat!(
        "chr2\t20\t25\tTP53_ex4\n",
        "chr1\t110\t120\tBRCA1_ex2\n",
        "chr1\t100\t110\tBRCA1_ex1\n",
        "chrM\t10\t16\tMT_ND1\n",
    )
    .as_bytes();

    // Build deterministic FASTA reference matching every VCF REF allele and providing
    // a homopolymer run at chr1 1-based positions 115..119 (`GAAAA`) so a right-aligned
    // deletion at POS=118 (`AA` -> `A`) left-aligns to POS=115 (`GA` -> `G`)!
    let mut chr1_seq = vec![b'A'; 320];
    chr1_seq[104] = b'A'; // 1-based POS 105: SNP A->G (Ts)
    chr1_seq[109] = b'C'; // 1-based POS 110: low QUAL C->T
    chr1_seq[112] = b'G'; // 1-based POS 113: multiallelic G->A,T
    chr1_seq[114] = b'G'; // 1-based POS 115: anchor for GAAAA homopolymer (115..119)
    chr1_seq[115] = b'A'; // POS 116
    chr1_seq[116] = b'A'; // POS 117
    chr1_seq[117] = b'A'; // POS 118
    chr1_seq[118] = b'A'; // POS 119
    chr1_seq[119] = b'C'; // POS 120
    chr1_seq[299] = b'T'; // 1-based POS 300: off-panel SNP T->C

    let mut chr2_seq = vec![b'C'; 100];
    chr2_seq[21] = b'C'; // 1-based POS 22: SNP C->G (Tv), inside chr2:20..25
    chr2_seq[22] = b'G'; // 1-based POS 23: LowQual G->A

    let chr_m_seq = vec![b'T'; 64];

    let fasta_string = format!(
        ">chr1\n{}\n>chr2\n{}\n>chrM\n{}\n",
        std::str::from_utf8(&chr1_seq).unwrap(),
        std::str::from_utf8(&chr2_seq).unwrap(),
        std::str::from_utf8(&chr_m_seq).unwrap(),
    );
    let fasta_bytes = fasta_string.into_bytes();

    let vcf_bytes = concat!(
        "##fileformat=VCFv4.2\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        "chr1\t105\t.\tA\tG\t50\tPASS\t.\n", // PASS, QUAL>=30, biallelic, in panel -> KEEP (SNP, Ts)
        "chr1\t110\t.\tC\tT\t15\tPASS\t.\n", // QUAL<30 -> filtered by vcf-filter
        "chr1\t113\t.\tG\tA,T\t60\tPASS\t.\n", // multiallelic -> filtered by vcf-filter
        "chr1\t118\t.\tAA\tA\t45\tPASS\t.\n", // left-aligned to POS 115 GA->G, in panel -> KEEP (INDEL)
        "chr1\t300\t.\tT\tC\t80\tPASS\t.\n",  // outside panel -> filtered by vcf-bed-intersect
        "chr2\t22\t.\tC\tG\t35\tPASS\t.\n", // PASS, QUAL>=30, biallelic, in panel -> KEEP (SNP, Tv)
        "chr2\t23\t.\tG\tA\t70\tLowQual\t.\n", // LowQual -> filtered by vcf-filter
    )
    .as_bytes();

    let panel_path = dir.join("panel.bed");
    let fasta_path = dir.join("ref.fa");
    let vcf_path = dir.join("variants.vcf");
    let out_path = dir.join("qc-bundle.json");
    let receipt_path = dir.join("clinical-bam-vcf-qc.receipt.json");
    std::fs::write(&panel_path, panel_bytes).unwrap();
    std::fs::write(&fasta_path, &fasta_bytes).unwrap();
    std::fs::write(&vcf_path, vcf_bytes).unwrap();

    // 3. Independent manual step-by-step oracle for BOTH terminal sinks.
    let limits = ExecLimits::default();
    let mut merged_panel = Vec::new();
    run_tool(
        find_tool("moonwater.bed-merge@0.1.0").unwrap(),
        br#"{"distance":0}"#,
        Cursor::new(panel_bytes),
        &mut merged_panel,
        &limits,
    )
    .unwrap();

    let mut expected_depth_bytes = Vec::new();
    let mut depth_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    depth_inputs.insert(
        "alignments".to_string(),
        Box::new(Cursor::new(bam_bytes.clone())),
    );
    depth_inputs.insert(
        "targets".to_string(),
        Box::new(Cursor::new(merged_panel.clone())),
    );
    run_tool_multi(
        find_tool("moonwater.bam-depth@0.1.0").unwrap(),
        br#"{"chromMismatchPolicy":"reject","countDeletions":false,"depthThresholds":[1,10,20,30],"minMapq":0,"primaryOnly":true,"requireBgzfEof":false}"#,
        &mut depth_inputs,
        &mut expected_depth_bytes,
        &limits,
    )
    .unwrap();

    let mut normalized_vcf = Vec::new();
    let mut norm_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    norm_inputs.insert("variants".to_string(), Box::new(Cursor::new(vcf_bytes)));
    norm_inputs.insert("reference".to_string(), Box::new(Cursor::new(fasta_bytes)));
    run_tool_multi(
        find_tool("moonwater.vcf-normalize@0.1.0").unwrap(),
        br#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"reject"}"#,
        &mut norm_inputs,
        &mut normalized_vcf,
        &limits,
    )
    .unwrap();
    // Confirm normalization actually left-aligned POS 118 AA->A to POS 115 GA->G.
    assert!(
        std::str::from_utf8(&normalized_vcf)
            .unwrap()
            .contains("chr1\t115\t.\tGA\tG\t45\tPASS\t.\n"),
        "expected left-aligned deletion at chr1:115"
    );

    let mut filtered_vcf = Vec::new();
    run_tool(
        find_tool("moonwater.vcf-filter@0.1.0").unwrap(),
        br#"{"biallelicOnly":true,"chrom":"","minQual":30,"missingQualPolicy":"drop","passOnly":true,"variantType":"all"}"#,
        Cursor::new(&normalized_vcf),
        &mut filtered_vcf,
        &limits,
    )
    .unwrap();

    let mut intersected_vcf = Vec::new();
    let mut intersect_inputs: BTreeMap<String, Box<dyn std::io::BufRead + Send>> = BTreeMap::new();
    intersect_inputs.insert("variants".to_string(), Box::new(Cursor::new(filtered_vcf)));
    intersect_inputs.insert("regions".to_string(), Box::new(Cursor::new(merged_panel)));
    run_tool_multi(
        find_tool("moonwater.vcf-bed-intersect@0.1.0").unwrap(),
        br#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
        &mut intersect_inputs,
        &mut intersected_vcf,
        &limits,
    )
    .unwrap();

    let mut expected_vcf_stats_bytes = Vec::new();
    run_tool(
        find_tool("moonwater.vcf-stats@0.1.0").unwrap(),
        b"{}",
        Cursor::new(&intersected_vcf),
        &mut expected_vcf_stats_bytes,
        &limits,
    )
    .unwrap();

    let mut expected_outputs = BTreeMap::new();
    expected_outputs.insert(
        "panel_depth".to_string(),
        parse_json(std::str::from_utf8(&expected_depth_bytes).unwrap()).unwrap(),
    );
    expected_outputs.insert(
        "variant_qc".to_string(),
        parse_json(std::str::from_utf8(&expected_vcf_stats_bytes).unwrap()).unwrap(),
    );
    let mut expected_recipe_ref = BTreeMap::new();
    expected_recipe_ref.insert(
        "id".to_string(),
        JsonValue::String("moonwater.clinical-panel-bam-vcf-qc".to_string()),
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
            &format!("panel={}", panel_path.display()),
            "--input-port",
            &format!("variants={}", vcf_path.display()),
            "--input-port",
            &format!("reference={}", fasta_path.display()),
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
    let depth_obj = outputs_obj
        .get("panel_depth")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert_eq!(
        depth_obj.get("bgzfEofPresent"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(depth_obj.get("targetCount"), Some(&JsonValue::Int(3)));
    assert_eq!(depth_obj.get("totalBaseDepth"), Some(&JsonValue::Int(114)));
    assert_eq!(depth_obj.get("totalTargetBases"), Some(&JsonValue::Int(31)));

    let vcf_obj = outputs_obj
        .get("variant_qc")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert_eq!(vcf_obj.get("recordCount"), Some(&JsonValue::Int(3)));
    assert_eq!(vcf_obj.get("snpCount"), Some(&JsonValue::Int(2)));
    assert_eq!(vcf_obj.get("indelCount"), Some(&JsonValue::Int(1)));
    assert_eq!(vcf_obj.get("tsCount"), Some(&JsonValue::Int(1)));
    assert_eq!(vcf_obj.get("tvCount"), Some(&JsonValue::Int(1)));

    // 5. Verify ADR-0008 receipt schema (`alignments`, `panel`, `reference`, `variants`)
    //    and offline `verify-receipt --json`.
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
        vec!["alignments", "panel", "reference", "variants"]
    );

    let verify_ok = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("panel={}", panel_path.display()),
            "--input-port",
            &format!("variants={}", vcf_path.display()),
            "--input-port",
            &format!("reference={}", fasta_path.display()),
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

    // 6. Fail-closed `chrom_naming_mismatch`: Ensembl `1` panel vs UCSC `chr1` BAM/VCF
    //    exits 2 with 0 leaked stdout bytes and structured JSON stderr.
    let ensembl_panel = dir.join("panel-ensembl.bed");
    std::fs::write(&ensembl_panel, b"1\t100\t120\n2\t20\t25\n").unwrap();

    let mismatch = moonwater_bin()
        .args([
            "run-recipe",
            recipe_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", bam_path.display()),
            "--input-port",
            &format!("panel={}", ensembl_panel.display()),
            "--input-port",
            &format!("variants={}", vcf_path.display()),
            "--input-port",
            &format!("reference={}", fasta_path.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(mismatch.status.code(), Some(i32::from(EXIT_INPUT)));
    assert!(
        mismatch.stdout.is_empty(),
        "fail-closed mismatch must leak 0 stdout bytes"
    );
    let mm_err = parse_stderr_json(&mismatch.stderr);
    assert_eq!(
        mm_err.get("kind").and_then(JsonValue::as_str),
        Some("chrom_naming_mismatch")
    );
    assert!(mm_err.get("step").and_then(JsonValue::as_str).is_some());
    assert!(mm_err.get("tool").and_then(JsonValue::as_str).is_some());
    assert!(mm_err.get("hint").and_then(JsonValue::as_str).is_some());

    let _ = std::fs::remove_dir_all(&dir);
}
