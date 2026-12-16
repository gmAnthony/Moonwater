//! Native end-to-end integration tests for ADR-0008 self-certifying execution
//! provenance receipts (`--receipt` and `moonwater verify-receipt`).

#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use moonwater_cli::json::{parse_json, JsonValue};
use moonwater_cli::sha256::sha256_hex;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("moonwater-receipt-test-{label}-{pid}-{n}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn parse_json_object(bytes: &[u8]) -> BTreeMap<String, JsonValue> {
    let text = std::str::from_utf8(bytes).expect("utf-8 JSON");
    parse_json(text.trim())
        .expect("valid JSON")
        .as_object()
        .expect("JSON object")
        .clone()
}

fn write_file(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).expect("write temp file");
}

#[test]
fn single_input_seq_stats_and_seq_kmer_verify_across_thread_counts() {
    let dir = temp_dir("single-threads");
    let fasta = repo_root().join("crates/seq-filter/fixtures/contigs.fa");

    // 1. seq-stats: generate receipt at --threads 1, verify at --threads 4 with --json.
    let stats_out = dir.join("stats.json");
    let stats_receipt = dir.join("stats.receipt.json");
    let run_stats = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--threads",
            "1",
            "--input",
        ])
        .arg(&fasta)
        .arg("--output")
        .arg(&stats_out)
        .arg("--receipt")
        .arg(&stats_receipt)
        .output()
        .unwrap();
    assert!(
        run_stats.status.success(),
        "seq-stats failed: {}",
        String::from_utf8_lossy(&run_stats.stderr)
    );

    let receipt_bytes = fs::read(&stats_receipt).unwrap();
    assert!(
        receipt_bytes.ends_with(b"\n"),
        "receipt file must end with trailing newline"
    );
    let receipt_obj = parse_json_object(&receipt_bytes);
    assert_eq!(
        receipt_obj.get("schemaVersion").and_then(JsonValue::as_str),
        Some("1")
    );
    assert_eq!(
        receipt_obj.get("kind").and_then(JsonValue::as_str),
        Some("tool")
    );
    assert_eq!(receipt_obj.get("decompress"), Some(&JsonValue::Null));
    let inputs_obj = receipt_obj
        .get("inputs")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert!(inputs_obj.contains_key("sequences"));

    let verify_stats = moonwater_bin()
        .arg("verify-receipt")
        .arg(&stats_receipt)
        .arg("--input")
        .arg(&fasta)
        .arg("--output")
        .arg(&stats_out)
        .args(["--threads", "4", "--json"])
        .output()
        .unwrap();
    assert!(
        verify_stats.status.success(),
        "verify-receipt seq-stats failed: {}",
        String::from_utf8_lossy(&verify_stats.stderr)
    );
    let report = parse_json_object(&verify_stats.stdout);
    assert_eq!(report.get("verified"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("inputMatch"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("outputMatch"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("recomputedMatch"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("kind").and_then(JsonValue::as_str), Some("tool"));

    // 2. seq-kmer: generate at --threads 1, verify at --threads 4 without --output (outputMatch=null).
    let kmer_out = dir.join("kmer.json");
    let kmer_receipt = dir.join("kmer.receipt.json");
    let kmer_cfg = r#"{"alphabet":"dna","ambiguousBasePolicy":"skip","canonical":true,"format":"fasta","k":4,"minCount":1}"#;
    let run_kmer = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-kmer",
            "--config",
            kmer_cfg,
            "--threads",
            "1",
            "--input",
        ])
        .arg(&fasta)
        .arg("--output")
        .arg(&kmer_out)
        .arg("--receipt")
        .arg(&kmer_receipt)
        .output()
        .unwrap();
    assert!(
        run_kmer.status.success(),
        "seq-kmer failed: {}",
        String::from_utf8_lossy(&run_kmer.stderr)
    );

    let verify_kmer = moonwater_bin()
        .arg("verify-receipt")
        .arg(&kmer_receipt)
        .arg("--input")
        .arg(&fasta)
        .args(["--threads", "4", "--json"])
        .output()
        .unwrap();
    assert!(
        verify_kmer.status.success(),
        "verify-receipt seq-kmer failed: {}",
        String::from_utf8_lossy(&verify_kmer.stderr)
    );
    let kmer_report = parse_json_object(&verify_kmer.stdout);
    assert_eq!(kmer_report.get("verified"), Some(&JsonValue::Bool(true)));
    assert_eq!(kmer_report.get("inputMatch"), Some(&JsonValue::Bool(true)));
    assert_eq!(kmer_report.get("outputMatch"), Some(&JsonValue::Null));
    assert_eq!(
        kmer_report.get("recomputedMatch"),
        Some(&JsonValue::Bool(true))
    );

    // 3. seq-detect (early-stopping reader): receipt still binds FULL input file SHA-256.
    let detect_receipt = dir.join("detect.receipt.json");
    let run_detect = moonwater_bin()
        .args(["run", "moonwater.seq-detect", "--config", "{}", "--input"])
        .arg(&fasta)
        .arg("--receipt")
        .arg(&detect_receipt)
        .output()
        .unwrap();
    assert!(run_detect.status.success());
    let detect_obj = parse_json_object(&fs::read(&detect_receipt).unwrap());
    let raw_fasta = fs::read(&fasta).unwrap();
    let bytes_port = detect_obj
        .get("inputs")
        .and_then(JsonValue::as_object)
        .unwrap()
        .get("bytes")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert_eq!(
        bytes_port.get("bytes"),
        Some(&JsonValue::Int(raw_fasta.len() as i64))
    );
    assert_eq!(
        bytes_port.get("sha256").and_then(JsonValue::as_str),
        Some(sha256_hex(&raw_fasta).as_str())
    );

    let verify_detect = moonwater_bin()
        .arg("verify-receipt")
        .arg(&detect_receipt)
        .arg("--input")
        .arg(&fasta)
        .output()
        .unwrap();
    assert!(verify_detect.status.success());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multi_input_bed_intersect_receipt_generates_and_verifies() {
    let dir = temp_dir("multi-input");
    let bed_a = repo_root().join("crates/bed-intersect/fixtures/a.bed");
    let bed_b = repo_root().join("crates/bed-intersect/fixtures/b.bed");
    let out_file = dir.join("intersected.bed");
    let receipt_file = dir.join("intersect.receipt.json");

    let run = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input-port",
            &format!("a={}", bed_a.display()),
            "--input-port",
            &format!("b={}", bed_b.display()),
        ])
        .arg("--output")
        .arg(&out_file)
        .arg("--receipt")
        .arg(&receipt_file)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "bed-intersect failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let receipt_obj = parse_json_object(&fs::read(&receipt_file).unwrap());
    let inputs = receipt_obj
        .get("inputs")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert!(inputs.contains_key("a"));
    assert!(inputs.contains_key("b"));

    let verify = moonwater_bin()
        .arg("verify-receipt")
        .arg(&receipt_file)
        .args([
            "--input-port",
            &format!("a={}", bed_a.display()),
            "--input-port",
            &format!("b={}", bed_b.display()),
        ])
        .arg("--output")
        .arg(&out_file)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify-receipt bed-intersect failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let report = parse_json_object(&verify.stdout);
    assert_eq!(report.get("verified"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("inputMatch"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("outputMatch"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("recomputedMatch"), Some(&JsonValue::Bool(true)));

    // Tampering with port `b` must fail with exit 2 and kind=receipt_mismatch.
    let mut bad_b = fs::read(&bed_b).unwrap();
    bad_b.push(b'\n');
    let tampered_b = dir.join("b-tampered.bed");
    write_file(&tampered_b, &bad_b);

    let verify_bad = moonwater_bin()
        .arg("verify-receipt")
        .arg(&receipt_file)
        .args([
            "--input-port",
            &format!("a={}", bed_a.display()),
            "--input-port",
            &format!("b={}", tampered_b.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(verify_bad.status.code(), Some(2));
    let err = parse_json_object(&verify_bad.stderr);
    assert_eq!(
        err.get("kind").and_then(JsonValue::as_str),
        Some("receipt_mismatch")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multi_step_recipe_receipt_generates_and_verifies() {
    let dir = temp_dir("recipe");
    let recipe = repo_root().join("recipes/filter-revcomp-stats.json");
    let fasta = repo_root().join("crates/seq-filter/fixtures/contigs.fa");
    let out_file = dir.join("recipe-out.json");
    let receipt_file = dir.join("recipe.receipt.json");

    let run = moonwater_bin()
        .arg("run-recipe")
        .arg(&recipe)
        .arg("--input")
        .arg(&fasta)
        .arg("--output")
        .arg(&out_file)
        .arg("--receipt")
        .arg(&receipt_file)
        .args(["--threads", "1"])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run-recipe failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let receipt_obj = parse_json_object(&fs::read(&receipt_file).unwrap());
    assert_eq!(
        receipt_obj.get("kind").and_then(JsonValue::as_str),
        Some("recipe")
    );
    let recipe_meta = receipt_obj
        .get("recipe")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert_eq!(
        recipe_meta.get("id").and_then(JsonValue::as_str),
        Some("moonwater.filter-revcomp-stats")
    );
    assert_eq!(
        recipe_meta.get("version").and_then(JsonValue::as_str),
        Some("1.0.0")
    );

    let verify = moonwater_bin()
        .arg("verify-receipt")
        .arg(&receipt_file)
        .arg("--recipe")
        .arg(&recipe)
        .arg("--input")
        .arg(&fasta)
        .arg("--output")
        .arg(&out_file)
        .args(["--threads", "4", "--json"])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify-receipt recipe failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let report = parse_json_object(&verify.stdout);
    assert_eq!(report.get("verified"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("recipeMatch"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("inputMatch"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("outputMatch"), Some(&JsonValue::Bool(true)));
    assert_eq!(report.get("recomputedMatch"), Some(&JsonValue::Bool(true)));

    // Missing --recipe on a recipe receipt must exit 3 (invalid_config).
    let missing_recipe = moonwater_bin()
        .arg("verify-receipt")
        .arg(&receipt_file)
        .arg("--input")
        .arg(&fasta)
        .output()
        .unwrap();
    assert_eq!(missing_recipe.status.code(), Some(3));
    let err = parse_json_object(&missing_recipe.stderr);
    assert_eq!(
        err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_config")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn opt_in_decompress_gzip_hashes_raw_compressed_bytes_and_verifies() {
    let dir = temp_dir("gzip");
    let gz_fasta = repo_root().join("crates/gzip-decompress/fixtures/sample.fa.gz");
    let raw_gz_bytes = fs::read(&gz_fasta).unwrap();
    let expected_raw_sha256 = sha256_hex(&raw_gz_bytes);

    let out_file = dir.join("stats.json");
    let receipt_file = dir.join("gz.receipt.json");

    let run = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--decompress",
            "gzip",
            "--input",
        ])
        .arg(&gz_fasta)
        .arg("--output")
        .arg(&out_file)
        .arg("--receipt")
        .arg(&receipt_file)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "gzip run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let receipt_obj = parse_json_object(&fs::read(&receipt_file).unwrap());
    assert_eq!(
        receipt_obj.get("decompress").and_then(JsonValue::as_str),
        Some("gzip")
    );
    let seq_port = receipt_obj
        .get("inputs")
        .and_then(JsonValue::as_object)
        .unwrap()
        .get("sequences")
        .and_then(JsonValue::as_object)
        .unwrap();
    assert_eq!(
        seq_port.get("bytes"),
        Some(&JsonValue::Int(raw_gz_bytes.len() as i64))
    );
    assert_eq!(
        seq_port.get("sha256").and_then(JsonValue::as_str),
        Some(expected_raw_sha256.as_str())
    );

    let verify = moonwater_bin()
        .arg("verify-receipt")
        .arg(&receipt_file)
        .arg("--input")
        .arg(&gz_fasta)
        .arg("--output")
        .arg(&out_file)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify-receipt gzip failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let report = parse_json_object(&verify.stdout);
    assert_eq!(report.get("verified"), Some(&JsonValue::Bool(true)));

    // Corrupting a byte inside `.fa.gz` must surface `receipt_mismatch` (exit 2),
    // not merely a generic decompression error.
    let mut bad_gz = raw_gz_bytes.clone();
    let mid = bad_gz.len() / 2;
    bad_gz[mid] ^= 0x01;
    let bad_gz_path = dir.join("tampered.fa.gz");
    write_file(&bad_gz_path, &bad_gz);

    let verify_bad = moonwater_bin()
        .arg("verify-receipt")
        .arg(&receipt_file)
        .arg("--input")
        .arg(&bad_gz_path)
        .output()
        .unwrap();
    assert_eq!(verify_bad.status.code(), Some(2));
    let err = parse_json_object(&verify_bad.stderr);
    assert_eq!(
        err.get("kind").and_then(JsonValue::as_str),
        Some("receipt_mismatch")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tamper_detection_catches_input_output_receipt_and_recipe_modifications() {
    let dir = temp_dir("tamper");
    let fasta_src = repo_root().join("crates/seq-filter/fixtures/contigs.fa");
    let fasta_bytes = fs::read(&fasta_src).unwrap();
    let fasta_file = dir.join("input.fa");
    write_file(&fasta_file, &fasta_bytes);

    let out_file = dir.join("out.json");
    let receipt_file = dir.join("tool.receipt.json");

    let run = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--input",
        ])
        .arg(&fasta_file)
        .arg("--output")
        .arg(&out_file)
        .arg("--receipt")
        .arg(&receipt_file)
        .output()
        .unwrap();
    assert!(run.status.success());

    // 1. Modified input byte (still valid FASTA, different base).
    let mut tampered_input_bytes = fasta_bytes.clone();
    let idx = tampered_input_bytes
        .iter()
        .position(|&b| b == b'A')
        .expect("contains A");
    tampered_input_bytes[idx] = b'T';
    let tampered_input = dir.join("input-tampered.fa");
    write_file(&tampered_input, &tampered_input_bytes);

    let res_input = moonwater_bin()
        .arg("verify-receipt")
        .arg(&receipt_file)
        .arg("--input")
        .arg(&tampered_input)
        .arg("--output")
        .arg(&out_file)
        .output()
        .unwrap();
    assert_eq!(res_input.status.code(), Some(2));
    let err_input = parse_json_object(&res_input.stderr);
    assert_eq!(
        err_input.get("kind").and_then(JsonValue::as_str),
        Some("receipt_mismatch")
    );
    assert!(err_input
        .get("message")
        .and_then(JsonValue::as_str)
        .unwrap()
        .contains("sequences"));

    // 2. Modified output file byte.
    let mut tampered_out_bytes = fs::read(&out_file).unwrap();
    tampered_out_bytes.push(b' ');
    let tampered_out = dir.join("out-tampered.json");
    write_file(&tampered_out, &tampered_out_bytes);

    let res_output = moonwater_bin()
        .arg("verify-receipt")
        .arg(&receipt_file)
        .arg("--input")
        .arg(&fasta_file)
        .arg("--output")
        .arg(&tampered_out)
        .output()
        .unwrap();
    assert_eq!(res_output.status.code(), Some(2));
    let err_output = parse_json_object(&res_output.stderr);
    assert_eq!(
        err_output.get("kind").and_then(JsonValue::as_str),
        Some("receipt_mismatch")
    );
    assert!(err_output
        .get("message")
        .and_then(JsonValue::as_str)
        .unwrap()
        .contains("output file"));

    // 3. Modified receipt `output.sha256`.
    let receipt_text = fs::read_to_string(&receipt_file).unwrap();
    let parsed = parse_json(&receipt_text).unwrap();
    let mut root = parsed.as_object().unwrap().clone();
    let mut out_obj = root.get("output").unwrap().as_object().unwrap().clone();
    let orig_hex = out_obj.get("sha256").and_then(JsonValue::as_str).unwrap();
    let fake_hex = if let Some(rest) = orig_hex.strip_prefix('0') {
        format!("1{rest}")
    } else {
        format!("0{}", &orig_hex[1..])
    };
    out_obj.insert("sha256".to_string(), JsonValue::String(fake_hex));
    root.insert("output".to_string(), JsonValue::Object(out_obj));
    let tampered_receipt = dir.join("tampered.receipt.json");
    write_file(
        &tampered_receipt,
        format!("{}\n", JsonValue::Object(root).to_canonical_string()).as_bytes(),
    );

    let res_receipt = moonwater_bin()
        .arg("verify-receipt")
        .arg(&tampered_receipt)
        .arg("--input")
        .arg(&fasta_file)
        .output()
        .unwrap();
    assert_eq!(res_receipt.status.code(), Some(2));
    let err_receipt = parse_json_object(&res_receipt.stderr);
    assert_eq!(
        err_receipt.get("kind").and_then(JsonValue::as_str),
        Some("receipt_mismatch")
    );
    assert!(err_receipt
        .get("message")
        .and_then(JsonValue::as_str)
        .unwrap()
        .contains("recomputed output"));

    // 4. Modified recipe file.
    let recipe_src = repo_root().join("recipes/filter-revcomp-stats.json");
    let recipe_text = fs::read_to_string(&recipe_src).unwrap();
    let recipe_file = dir.join("recipe.json");
    write_file(&recipe_file, recipe_text.as_bytes());
    let recipe_receipt = dir.join("recipe.receipt.json");

    let run_recipe = moonwater_bin()
        .arg("run-recipe")
        .arg(&recipe_file)
        .arg("--input")
        .arg(&fasta_file)
        .arg("--receipt")
        .arg(&recipe_receipt)
        .output()
        .unwrap();
    assert!(run_recipe.status.success());

    let modified_recipe = recipe_text.replace("\"minLength\": 5", "\"minLength\": 6");
    assert_ne!(modified_recipe, recipe_text);
    let tampered_recipe_file = dir.join("recipe-tampered.json");
    write_file(&tampered_recipe_file, modified_recipe.as_bytes());

    let res_recipe = moonwater_bin()
        .arg("verify-receipt")
        .arg(&recipe_receipt)
        .arg("--recipe")
        .arg(&tampered_recipe_file)
        .arg("--input")
        .arg(&fasta_file)
        .output()
        .unwrap();
    assert_eq!(res_recipe.status.code(), Some(2));
    let err_recipe = parse_json_object(&res_recipe.stderr);
    assert_eq!(
        err_recipe.get("kind").and_then(JsonValue::as_str),
        Some("receipt_mismatch")
    );
    assert!(err_recipe
        .get("message")
        .and_then(JsonValue::as_str)
        .unwrap()
        .contains("recipe"));

    // 5. Malformed receipt file returns exit 2 with kind=invalid_receipt.
    let malformed_receipt = dir.join("malformed.receipt.json");
    write_file(&malformed_receipt, b"{\"schemaVersion\":\"99\"}\n");
    let res_malformed = moonwater_bin()
        .arg("verify-receipt")
        .arg(&malformed_receipt)
        .arg("--input")
        .arg(&fasta_file)
        .output()
        .unwrap();
    assert_eq!(res_malformed.status.code(), Some(2));
    let err_malformed = parse_json_object(&res_malformed.stderr);
    assert_eq!(
        err_malformed.get("kind").and_then(JsonValue::as_str),
        Some("invalid_receipt")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failed_run_must_not_create_receipt_file() {
    let dir = temp_dir("failed-run");
    let bad_fq = repo_root().join("crates/seq-filter/fixtures/malformed-length.fq");
    let receipt_file = dir.join("should-not-exist.receipt.json");

    let run = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fastq"}"#,
            "--input",
        ])
        .arg(&bad_fq)
        .arg("--receipt")
        .arg(&receipt_file)
        .output()
        .unwrap();

    assert_eq!(run.status.code(), Some(2));
    assert!(
        !receipt_file.exists(),
        "failed run MUST NOT create `--receipt` file"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn receipts_are_deterministic_and_privacy_safe_across_different_paths() {
    let dir = temp_dir("privacy");
    let sub_a = dir.join("hospital_a_phi_secret");
    let sub_b = dir.join("public_clean_dir");
    fs::create_dir_all(&sub_a).unwrap();
    fs::create_dir_all(&sub_b).unwrap();

    let payload = fs::read(repo_root().join("crates/seq-filter/fixtures/contigs.fa")).unwrap();
    let path_a = sub_a.join("patient_12345_private.fa");
    let path_b = sub_b.join("sample.fa");
    write_file(&path_a, &payload);
    write_file(&path_b, &payload);

    let receipt_a = dir.join("a.receipt.json");
    let receipt_b = dir.join("b.receipt.json");

    let run_a = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{ "format": "fasta" }"#,
            "--threads",
            "1",
            "--input",
        ])
        .arg(&path_a)
        .arg("--receipt")
        .arg(&receipt_a)
        .output()
        .unwrap();
    assert!(run_a.status.success());

    let run_b = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--threads",
            "4",
            "--input",
        ])
        .arg(&path_b)
        .arg("--receipt")
        .arg(&receipt_b)
        .output()
        .unwrap();
    assert!(run_b.status.success());

    let bytes_a = fs::read(&receipt_a).unwrap();
    let bytes_b = fs::read(&receipt_b).unwrap();
    assert_eq!(
        bytes_a, bytes_b,
        "receipts for identical inputs/config must be byte-for-byte identical regardless of paths, formatting, time, or thread count"
    );

    let text = std::str::from_utf8(&bytes_a).unwrap();
    assert!(!text.contains("hospital_a"));
    assert!(!text.contains("patient_12345"));
    assert!(!text.contains("threads"));
    assert!(!text.contains("timestamp"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parallel_bgzf_and_bam_tools_verify_receipts_across_threads() {
    let dir = temp_dir("parallel_bgzf_bam");

    // 1. Multi-block payload (> 200 KiB) through bgzf-compress at 1T vs 4T.
    let raw_path = dir.join("multi.fq");
    let raw_payload: Vec<u8> = b"@r1\nACGTACGTNNTTGGCCAA\n+\nIIIIIIIIIIIIIIIIII\n".repeat(5000);
    fs::write(&raw_path, &raw_payload).unwrap();

    let bgz_1t = dir.join("out_1t.bgz");
    let bgz_4t = dir.join("out_4t.bgz");
    let rec_bgz = dir.join("bgz.receipt.json");
    let r1 = moonwater_bin()
        .args([
            "run",
            "moonwater.bgzf-compress",
            "--config",
            r#"{"format":"bgzf","compressionLevel":6}"#,
            "--threads",
            "1",
            "--input",
        ])
        .arg(&raw_path)
        .arg("--output")
        .arg(&bgz_1t)
        .arg("--receipt")
        .arg(&rec_bgz)
        .output()
        .unwrap();
    assert!(
        r1.status.success(),
        "bgzf 1T failed: {}",
        String::from_utf8_lossy(&r1.stderr)
    );

    let r4 = moonwater_bin()
        .args([
            "run",
            "moonwater.bgzf-compress",
            "--config",
            r#"{"format":"bgzf","compressionLevel":6}"#,
            "--threads",
            "4",
            "--input",
        ])
        .arg(&raw_path)
        .arg("--output")
        .arg(&bgz_4t)
        .output()
        .unwrap();
    assert!(
        r4.status.success(),
        "bgzf 4T failed: {}",
        String::from_utf8_lossy(&r4.stderr)
    );
    assert_eq!(fs::read(&bgz_1t).unwrap(), fs::read(&bgz_4t).unwrap());

    let verify_bgz = moonwater_bin()
        .arg("verify-receipt")
        .arg(&rec_bgz)
        .arg("--input")
        .arg(&raw_path)
        .arg("--output")
        .arg(&bgz_4t)
        .args(["--threads", "4", "--json"])
        .output()
        .unwrap();
    assert!(
        verify_bgz.status.success(),
        "bgzf verify-receipt 4T failed: {}",
        String::from_utf8_lossy(&verify_bgz.stderr)
    );
    let report = parse_json_object(&verify_bgz.stdout);
    assert_eq!(report.get("verified"), Some(&JsonValue::Bool(true)));

    // 2. BAM tools (bam-stats, bam-redact, bam-filter) 1T == 4T byte & receipt parity.
    let bam_path = repo_root().join("crates/bam-stats/fixtures/sample.bam");
    for (tool, cfg) in [
        ("moonwater.bam-stats", r#"{}"#),
        ("moonwater.bam-redact", r#"{"seed":42}"#),
        ("moonwater.bam-filter", r#"{"minMapq":10}"#),
    ] {
        let out1 = dir.join(format!("{tool}_1t.out"));
        let out4 = dir.join(format!("{tool}_4t.out"));
        let rec = dir.join(format!("{tool}.receipt.json"));
        let s1 = moonwater_bin()
            .args(["run", tool, "--config", cfg, "--threads", "1", "--input"])
            .arg(&bam_path)
            .arg("--output")
            .arg(&out1)
            .arg("--receipt")
            .arg(&rec)
            .output()
            .unwrap();
        assert!(
            s1.status.success(),
            "{tool} 1T failed: {}",
            String::from_utf8_lossy(&s1.stderr)
        );

        let s4 = moonwater_bin()
            .args(["run", tool, "--config", cfg, "--threads", "4", "--input"])
            .arg(&bam_path)
            .arg("--output")
            .arg(&out4)
            .output()
            .unwrap();
        assert!(
            s4.status.success(),
            "{tool} 4T failed: {}",
            String::from_utf8_lossy(&s4.stderr)
        );
        assert_eq!(
            fs::read(&out1).unwrap(),
            fs::read(&out4).unwrap(),
            "{tool} 1T != 4T output mismatch"
        );

        let ver = moonwater_bin()
            .arg("verify-receipt")
            .arg(&rec)
            .arg("--input")
            .arg(&bam_path)
            .arg("--output")
            .arg(&out4)
            .args(["--threads", "4", "--json"])
            .output()
            .unwrap();
        assert!(ver.status.success(), "{tool} verify-receipt 4T failed");
        let rep = parse_json_object(&ver.stdout);
        assert_eq!(rep.get("verified"), Some(&JsonValue::Bool(true)));
    }

    let _ = fs::remove_dir_all(&dir);
}
