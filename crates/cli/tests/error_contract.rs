//! Integration tests for ADR-0010: Error Contract v2.
//!
//! Covers:
//! 1. Structured `tool`, `port`, `line`, `record`, `hint` on multi-input tools
//!    (`bed-intersect`, `vcf-bed-intersect`, `fastq-pair-check`) and canonical JSON key order.
//! 2. Structured `step`, `tool`, `port`, `hint` on linear and fan-out recipes
//!    (`run-recipe`, `check-recipe`).
//! 3. Refined `EXIT_CONFIG = 3` machine `kind` taxonomy (`unknown_tool`,
//!    `invalid_usage`, `incompatible_recipe`, `unsupported_topology`, `invalid_config`).
//! 4. `--error-format text` vs `--error-format json` (before and after subcommand,
//!    identical exit codes, zero stdout corruption, exact text layout).
//! 5. PHI non-echo regression tests across malformed FASTA, FASTQ, BED, and VCF inputs
//!    in both `json` and `text` error formats.

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use moonwater_cli::json::{parse_json, JsonValue};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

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

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "moonwater-error-contract-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn parse_stderr_json(stderr: &[u8]) -> std::collections::BTreeMap<String, JsonValue> {
    let text = std::str::from_utf8(stderr).expect("stderr UTF-8");
    let parsed = parse_json(text.trim()).unwrap_or_else(|e| {
        panic!("stderr was not valid JSON ({e}): {text:?}");
    });
    // Verify canonical lexicographical key ordering matches raw serialization.
    assert_eq!(
        text.trim(),
        parsed.to_canonical_string(),
        "stderr JSON must be canonical (lexicographically sorted keys, compact)"
    );
    parsed
        .as_object()
        .expect("stderr JSON root must be object")
        .clone()
}

fn run_with_stdin(args: &[&str], stdin_bytes: &[u8]) -> std::process::Output {
    let mut child = moonwater_bin()
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn moonwater");
    child
        .stdin
        .as_mut()
        .expect("stdin pipe")
        .write_all(stdin_bytes)
        .expect("write stdin");
    child.wait_with_output().expect("wait moonwater")
}

#[test]
fn multi_input_tools_populate_tool_port_line_record_and_hint() {
    let tmp = TempDir::new("multi-input");

    // 1. bed-intersect: malformed BED on port `b` (inverted interval on line 2, record 1)
    let bed_a = tmp.path().join("a.bed");
    let bed_b_bad = tmp.path().join("b_bad.bed");
    std::fs::write(&bed_a, "chr1\t10\t20\n").unwrap();
    std::fs::write(&bed_b_bad, "chr1\t0\t5\nchr1\t20\t10\n").unwrap();

    let out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input-port",
            &format!("a={}", bed_a.display()),
            "--input-port",
            &format!("b={}", bed_b_bad.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let err = parse_stderr_json(&out.stderr);
    assert_eq!(err.get("exitCode"), Some(&JsonValue::Int(2)));
    assert_eq!(
        err.get("kind").and_then(JsonValue::as_str),
        Some("empty_or_inverted_interval")
    );
    assert_eq!(
        err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-intersect")
    );
    assert_eq!(err.get("port").and_then(JsonValue::as_str), Some("b"));
    assert_eq!(err.get("line"), Some(&JsonValue::Int(2)));
    assert_eq!(err.get("record"), Some(&JsonValue::Int(1)));
    assert!(!err.contains_key("step"));

    // 2. vcf-bed-intersect: malformed BED on port `regions` AND malformed VCF on port `variants`
    let vcf_ok = tmp.path().join("ok.vcf");
    let vcf_bad = tmp.path().join("bad.vcf");
    let vcf_chr1 = "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t15\t.\tA\tG\t50\tPASS\t.\n";
    let vcf_bad_pos = "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\nchr1\t0\t.\tA\tG\t50\tPASS\t.\n";
    std::fs::write(&vcf_ok, vcf_chr1).unwrap();
    std::fs::write(&vcf_bad, vcf_bad_pos).unwrap();

    let regions_err_out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-bed-intersect",
            "--config",
            r#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
            "--input-port",
            &format!("variants={}", vcf_ok.display()),
            "--input-port",
            &format!("regions={}", bed_b_bad.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(regions_err_out.status.code(), Some(2));
    let reg_err = parse_stderr_json(&regions_err_out.stderr);
    assert_eq!(
        reg_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.vcf-bed-intersect")
    );
    assert_eq!(
        reg_err.get("port").and_then(JsonValue::as_str),
        Some("regions")
    );
    assert_eq!(reg_err.get("line"), Some(&JsonValue::Int(2)));
    assert_eq!(reg_err.get("record"), Some(&JsonValue::Int(1)));

    let variants_err_out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-bed-intersect",
            "--config",
            r#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
            "--input-port",
            &format!("variants={}", vcf_bad.display()),
            "--input-port",
            &format!("regions={}", bed_a.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(variants_err_out.status.code(), Some(2));
    let var_err = parse_stderr_json(&variants_err_out.stderr);
    assert_eq!(
        var_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.vcf-bed-intersect")
    );
    assert_eq!(
        var_err.get("port").and_then(JsonValue::as_str),
        Some("variants")
    );
    assert_eq!(
        var_err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_pos")
    );
    assert_eq!(var_err.get("line"), Some(&JsonValue::Int(3)));
    assert_eq!(var_err.get("record"), Some(&JsonValue::Int(0)));

    // 3. vcf-bed-intersect: chrom_naming_mismatch includes actionable hint
    let bed_no_chr = tmp.path().join("no_chr.bed");
    std::fs::write(&bed_no_chr, "1\t10\t20\n").unwrap();
    let mismatch_out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-bed-intersect",
            "--config",
            r#"{"chromMismatchPolicy":"reject","mode":"keep"}"#,
            "--input-port",
            &format!("variants={}", vcf_ok.display()),
            "--input-port",
            &format!("regions={}", bed_no_chr.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(mismatch_out.status.code(), Some(2));
    let mm_err = parse_stderr_json(&mismatch_out.stderr);
    assert_eq!(
        mm_err.get("kind").and_then(JsonValue::as_str),
        Some("chrom_naming_mismatch")
    );
    assert_eq!(
        mm_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.vcf-bed-intersect")
    );
    assert_eq!(
        mm_err.get("hint").and_then(JsonValue::as_str),
        Some(
            "Harmonize contig names (for example, chr1 vs 1) or set chromMismatchPolicy to \"ignore\"."
        )
    );

    // 4. fastq-pair-check: SeqIo error on port `r2`, InvalidReadId on port `r1`,
    //    and TooManyRecords limit error with port + hint.
    let fq_ok = tmp.path().join("ok.fq");
    let fq_bad_len = tmp.path().join("bad_len.fq");
    let fq_empty_id = tmp.path().join("empty_id.fq");
    std::fs::write(&fq_ok, "@r1/1\nACGT\n+\nIIII\n@r2/1\nACGT\n+\nIIII\n").unwrap();
    std::fs::write(&fq_bad_len, "@r1/2\nACGT\n+\nII\n").unwrap();
    std::fs::write(&fq_empty_id, "@\nACGT\n+\nIIII\n").unwrap();

    let r2_err_out = moonwater_bin()
        .args([
            "run",
            "moonwater.fastq-pair-check",
            "--config",
            r#"{"idMatching":"illumina","mismatchPolicy":"report"}"#,
            "--input-port",
            &format!("r1={}", fq_ok.display()),
            "--input-port",
            &format!("r2={}", fq_bad_len.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(r2_err_out.status.code(), Some(2));
    let r2_err = parse_stderr_json(&r2_err_out.stderr);
    assert_eq!(
        r2_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.fastq-pair-check")
    );
    assert_eq!(r2_err.get("port").and_then(JsonValue::as_str), Some("r2"));
    assert_eq!(
        r2_err.get("kind").and_then(JsonValue::as_str),
        Some("length_mismatch")
    );
    assert_eq!(r2_err.get("line"), Some(&JsonValue::Int(4)));
    assert_eq!(r2_err.get("record"), Some(&JsonValue::Int(0)));

    let id_err_out = moonwater_bin()
        .args([
            "run",
            "moonwater.fastq-pair-check",
            "--config",
            r#"{"idMatching":"illumina","mismatchPolicy":"report"}"#,
            "--input-port",
            &format!("r1={}", fq_empty_id.display()),
            "--input-port",
            &format!("r2={}", fq_ok.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(id_err_out.status.code(), Some(2));
    let id_err = parse_stderr_json(&id_err_out.stderr);
    assert_eq!(
        id_err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_read_id")
    );
    assert_eq!(id_err.get("port").and_then(JsonValue::as_str), Some("r1"));
    assert_eq!(id_err.get("record"), Some(&JsonValue::Int(0)));

    let lim_out = moonwater_bin()
        .args([
            "run",
            "moonwater.fastq-pair-check",
            "--config",
            r#"{"idMatching":"illumina","mismatchPolicy":"report"}"#,
            "--max-records",
            "1",
            "--input-port",
            &format!("r1={}", fq_ok.display()),
            "--input-port",
            &format!("r2={}", fq_ok.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(lim_out.status.code(), Some(4));
    let lim_err = parse_stderr_json(&lim_out.stderr);
    assert_eq!(
        lim_err.get("kind").and_then(JsonValue::as_str),
        Some("too_many_records")
    );
    assert_eq!(
        lim_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.fastq-pair-check")
    );
    assert_eq!(lim_err.get("port").and_then(JsonValue::as_str), Some("r1"));
    assert_eq!(
        lim_err.get("hint").and_then(JsonValue::as_str),
        Some("Increase the relevant --max-* execution limit if this input size is expected.")
    );

    // 5. Missing and unknown --input-port bindings report `invalid_usage`, `tool`, and `port`
    let missing_port = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input-port",
            &format!("a={}", bed_a.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(missing_port.status.code(), Some(3));
    let mp_err = parse_stderr_json(&missing_port.stderr);
    assert_eq!(
        mp_err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_usage")
    );
    assert_eq!(
        mp_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-intersect")
    );
    assert_eq!(mp_err.get("port").and_then(JsonValue::as_str), Some("b"));

    let unknown_port = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            "--input-port",
            &format!("a={}", bed_a.display()),
            "--input-port",
            &format!("bogus={}", bed_a.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(unknown_port.status.code(), Some(3));
    let up_err = parse_stderr_json(&unknown_port.stderr);
    assert_eq!(
        up_err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_usage")
    );
    assert_eq!(
        up_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-intersect")
    );
    assert_eq!(
        up_err.get("port").and_then(JsonValue::as_str),
        Some("bogus")
    );

    // 6. Unopted compressed input attaches compressed_input hint
    let gz_bytes = [0x1fu8, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
    let gz_out = run_with_stdin(
        &[
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
        ],
        &gz_bytes,
    );
    assert_eq!(gz_out.status.code(), Some(2));
    let gz_err = parse_stderr_json(&gz_out.stderr);
    assert_eq!(
        gz_err.get("kind").and_then(JsonValue::as_str),
        Some("compressed_input")
    );
    assert_eq!(
        gz_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.seq-stats")
    );
    assert_eq!(
        gz_err.get("hint").and_then(JsonValue::as_str),
        Some("Re-run with --decompress gzip if this input is RFC 1952 gzip/BGZF.")
    );
}

#[test]
fn recipe_validation_and_execution_populate_step_tool_port_and_refined_kinds() {
    let tmp = TempDir::new("recipes");
    let root = repo_root();

    // 1. Linear recipe failure in middle step `revcomp` (invalid DNA byte `Z`)
    let linear_recipe = root.join("recipes/filter-revcomp-stats.json");
    let bad_fasta = b">r1\nACGTACGTACGT\n>r2\nACGTZACGTACG\n";
    let lin_out = run_with_stdin(&["run-recipe", linear_recipe.to_str().unwrap()], bad_fasta);
    assert_eq!(lin_out.status.code(), Some(2));
    let lin_err = parse_stderr_json(&lin_out.stderr);
    assert_eq!(
        lin_err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_alphabet_byte")
    );
    assert_eq!(
        lin_err.get("step").and_then(JsonValue::as_str),
        Some("revcomp")
    );
    assert_eq!(
        lin_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.seq-revcomp")
    );

    // 2. Fan-out recipe (`fastq-qc-bundle`) sink limit failure in step `kmer`
    let fanout_recipe = root.join("recipes/fastq-qc-bundle.json");
    let fastq_in = b"@r1\nACGTACGTACGTACGT\n+\nIIIIIIIIIIIIIIII\n";
    let fan_out = run_with_stdin(
        &[
            "run-recipe",
            fanout_recipe.to_str().unwrap(),
            "--max-distinct-kmers",
            "1",
        ],
        fastq_in,
    );
    assert_eq!(fan_out.status.code(), Some(4));
    assert!(fan_out.stdout.is_empty());
    let fan_err = parse_stderr_json(&fan_out.stderr);
    assert_eq!(
        fan_err.get("kind").and_then(JsonValue::as_str),
        Some("too_many_distinct_kmers")
    );
    assert_eq!(
        fan_err.get("step").and_then(JsonValue::as_str),
        Some("kmer")
    );
    assert_eq!(
        fan_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.seq-kmer")
    );
    assert_eq!(
        fan_err.get("hint").and_then(JsonValue::as_str),
        Some("Increase the relevant --max-* execution limit if this input size is expected.")
    );

    // 3. check-recipe: incompatible port wiring -> `incompatible_recipe` with step/tool/port
    let bad_ports_path = tmp.path().join("bad-ports.json");
    std::fs::write(
        &bad_ports_path,
        r#"{
            "ref": {"id": "bad.ports", "version": "1.0.0"},
            "steps": [
                {"id": "stats", "tool": {"id": "moonwater.seq-stats", "version": "1.0.0"}, "config": {"format": "fasta"}},
                {"id": "filter", "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"}, "config": {"format": "fasta", "lineWidth": 0, "maxLength": 100, "maxNBases": 0, "minLength": 0}}
            ],
            "edges": [{"fromStep": "stats", "fromPort": "stats", "toStep": "filter", "toPort": "sequences"}]
        }"#,
    )
    .unwrap();
    let bad_ports_out = moonwater_bin()
        .args(["check-recipe", bad_ports_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(bad_ports_out.status.code(), Some(3));
    let bp_err = parse_stderr_json(&bad_ports_out.stderr);
    assert_eq!(
        bp_err.get("kind").and_then(JsonValue::as_str),
        Some("incompatible_recipe")
    );
    assert_eq!(
        bp_err.get("step").and_then(JsonValue::as_str),
        Some("filter")
    );
    assert_eq!(
        bp_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.seq-filter")
    );
    assert_eq!(
        bp_err.get("port").and_then(JsonValue::as_str),
        Some("sequences")
    );

    // 4. check-recipe: cyclic self-loop topology -> `unsupported_topology` with step + hint
    let cycle_path = tmp.path().join("cycle.json");
    std::fs::write(
        &cycle_path,
        r#"{
            "ref": {"id": "bad.cycle", "version": "1.0.0"},
            "steps": [
                {"id": "filter", "tool": {"id": "moonwater.seq-filter", "version": "1.0.0"}, "config": {"format": "fasta", "lineWidth": 0, "maxLength": 1000, "maxNBases": 10, "minLength": 1}}
            ],
            "edges": [
                {"fromStep": "filter", "fromPort": "filtered", "toStep": "filter", "toPort": "sequences"}
            ]
        }"#,
    )
    .unwrap();
    let cyc_out = moonwater_bin()
        .args(["check-recipe", cycle_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(cyc_out.status.code(), Some(3));
    let cyc_err = parse_stderr_json(&cyc_out.stderr);
    assert_eq!(
        cyc_err.get("kind").and_then(JsonValue::as_str),
        Some("unsupported_topology")
    );
    assert_eq!(
        cyc_err.get("step").and_then(JsonValue::as_str),
        Some("filter")
    );
    assert_eq!(
        cyc_err.get("hint").and_then(JsonValue::as_str),
        Some("Recipes must form a valid acyclic DAG (no cycles or self-loops; declare `inputs` for multi-input recipes).")
    );
}

#[test]
fn refined_exit_config_taxonomy_covers_all_five_kinds() {
    // 1. unknown_tool (with tool + hint)
    let unk = moonwater_bin()
        .args(["describe", "moonwater.does-not-exist"])
        .output()
        .unwrap();
    assert_eq!(unk.status.code(), Some(3));
    let unk_err = parse_stderr_json(&unk.stderr);
    assert_eq!(
        unk_err.get("kind").and_then(JsonValue::as_str),
        Some("unknown_tool")
    );
    assert_eq!(
        unk_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.does-not-exist")
    );
    assert_eq!(
        unk_err.get("hint").and_then(JsonValue::as_str),
        Some("Run `moonwater list --json` to see available microtools.")
    );

    // 2. invalid_usage (unknown subcommand, unknown flag, bad --error-format)
    for bad_args in [
        vec!["not-a-command"],
        vec!["list", "--bogus-flag"],
        vec!["--error-format", "yaml", "list"],
        vec!["list", "--error-format=xml"],
    ] {
        let out = moonwater_bin().args(&bad_args).output().unwrap();
        assert_eq!(out.status.code(), Some(3), "args={bad_args:?}");
        let err = parse_stderr_json(&out.stderr);
        assert_eq!(
            err.get("kind").and_then(JsonValue::as_str),
            Some("invalid_usage"),
            "args={bad_args:?}"
        );
    }

    // 3. invalid_config (scientific config enum + --threads 0)
    let bad_cfg = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"bam"}"#,
        ])
        .output()
        .unwrap();
    assert_eq!(bad_cfg.status.code(), Some(3));
    let cfg_err = parse_stderr_json(&bad_cfg.stderr);
    assert_eq!(
        cfg_err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_config")
    );
    assert_eq!(
        cfg_err.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.seq-stats")
    );

    let threads0 = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--threads",
            "0",
            "--config",
            r#"{"format":"fasta"}"#,
        ])
        .output()
        .unwrap();
    assert_eq!(threads0.status.code(), Some(3));
    let t0_err = parse_stderr_json(&threads0.stderr);
    assert_eq!(
        t0_err.get("kind").and_then(JsonValue::as_str),
        Some("invalid_config")
    );
}

#[test]
fn error_format_text_and_json_preserve_exit_codes_and_stdout() {
    // 1. Before subcommand vs after subcommand vs `=text` form produce identical text & exit code.
    let before = run_with_stdin(
        &[
            "--error-format",
            "text",
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fastq"}"#,
        ],
        b"@r1\nACGT\n+\n!!\n",
    );
    let after = run_with_stdin(
        &[
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fastq"}"#,
            "--error-format",
            "text",
        ],
        b"@r1\nACGT\n+\n!!\n",
    );
    let equals_form = run_with_stdin(
        &[
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fastq"}"#,
            "--error-format=text",
        ],
        b"@r1\nACGT\n+\n!!\n",
    );
    let json_default = run_with_stdin(
        &[
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fastq"}"#,
        ],
        b"@r1\nACGT\n+\n!!\n",
    );

    assert_eq!(before.status.code(), Some(2));
    assert_eq!(after.status.code(), Some(2));
    assert_eq!(equals_form.status.code(), Some(2));
    assert_eq!(json_default.status.code(), Some(2));
    assert!(before.stdout.is_empty());
    assert!(after.stdout.is_empty());
    assert!(equals_form.stdout.is_empty());
    assert!(json_default.stdout.is_empty());
    assert_eq!(before.stderr, after.stderr);
    assert_eq!(before.stderr, equals_form.stderr);

    let text = std::str::from_utf8(&before.stderr).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.len(),
        2,
        "expected header + context line, got:\n{text}"
    );
    assert!(
        lines[0].starts_with("error[length_mismatch] (exit 2): "),
        "line 0: {}",
        lines[0]
    );
    assert_eq!(lines[1], "  tool: moonwater.seq-stats  line: 4  record: 0");

    // 2. With hint line present (unknown_tool)
    let unk_text = moonwater_bin()
        .args(["--error-format", "text", "describe", "moonwater.nope"])
        .output()
        .unwrap();
    assert_eq!(unk_text.status.code(), Some(3));
    assert!(unk_text.stdout.is_empty());
    let unk_lines: Vec<&str> = std::str::from_utf8(&unk_text.stderr)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(unk_lines.len(), 3);
    assert!(unk_lines[0].starts_with("error[unknown_tool] (exit 3): "));
    assert_eq!(unk_lines[1], "  tool: moonwater.nope");
    assert_eq!(
        unk_lines[2],
        "  hint: Run `moonwater list --json` to see available microtools."
    );

    // 3. When no context or hint fields exist (e.g. unknown subcommand), emit single line only.
    let minimal_text = moonwater_bin()
        .args(["--error-format", "text", "bogus-subcmd"])
        .output()
        .unwrap();
    assert_eq!(minimal_text.status.code(), Some(3));
    let min_lines: Vec<&str> = std::str::from_utf8(&minimal_text.stderr)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(min_lines.len(), 1);
    assert!(min_lines[0].starts_with("error[invalid_usage] (exit 3): "));

    // 4. --error-format text NEVER alters stdout or exit code on successful runs.
    let ok_json = run_with_stdin(
        &[
            "--error-format",
            "json",
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
        ],
        b">s1\nACGT\n",
    );
    let ok_text = run_with_stdin(
        &[
            "--error-format",
            "text",
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
        ],
        b">s1\nACGT\n",
    );
    assert!(ok_json.status.success());
    assert!(ok_text.status.success());
    assert_eq!(ok_json.stdout, ok_text.stdout);
    assert!(ok_json.stderr.is_empty());
    assert!(ok_text.stderr.is_empty());
}

#[test]
fn phi_sentinels_never_appear_in_stderr_json_or_text() {
    let tmp = TempDir::new("phi");
    const MRN: &str = "PATIENT_SECRET_MRN_998877";
    const SECRET_SEQ: &str = "ACGTACGTACGTSECRETREAD";

    // Malformed FASTA carrying patient MRN + secret sequence on a missing-header / comment line
    let bad_fasta = format!(">{MRN}\n{SECRET_SEQ}\n;{MRN} {SECRET_SEQ}\n");
    // Malformed FASTQ carrying patient MRN in header + secret sequence + length mismatch
    let bad_fastq = format!("@{MRN}\n{SECRET_SEQ}\n+\n!!!!\n");
    // Malformed BED carrying patient MRN in extra column and invalid coordinates
    let bad_bed = format!("chr1\t20\t10\t{MRN}\t{SECRET_SEQ}\n");
    // Malformed VCF with patient MRN in sample/ID/INFO and invalid POS
    let bad_vcf_pos = format!(
        "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t{MRN}\nchr1\t0\t{MRN}\tA\tG\t50\tPASS\tSEQ={SECRET_SEQ}\tGT\t0/1\n"
    );
    // Malformed VCF with patient MRN directly inside invalid QUAL column (vcf-filter)
    let bad_vcf_qual = format!(
        "##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\t{MRN}\nchr1\t100\t{MRN}\tA\tG\t{MRN}\tPASS\tSEQ={SECRET_SEQ}\tGT\t0/1\n"
    );

    // Paired-end FASTQ mismatch with patient MRN in read IDs under `mismatchPolicy: "reject"`
    let r1_path = tmp.path().join("r1.fq");
    let r2_path = tmp.path().join("r2.fq");
    std::fs::write(
        &r1_path,
        format!(
            "@{MRN}_A/1\n{SECRET_SEQ}\n+\n{}\n",
            "I".repeat(SECRET_SEQ.len())
        ),
    )
    .unwrap();
    std::fs::write(
        &r2_path,
        format!(
            "@{MRN}_B/2\n{SECRET_SEQ}\n+\n{}\n",
            "I".repeat(SECRET_SEQ.len())
        ),
    )
    .unwrap();

    for fmt in ["json", "text"] {
        let stdin_cases: Vec<(Vec<&str>, &[u8])> = vec![
            (
                vec![
                    "--error-format",
                    fmt,
                    "run",
                    "moonwater.seq-stats",
                    "--config",
                    r#"{"format":"fasta"}"#,
                ],
                bad_fasta.as_bytes(),
            ),
            (
                vec![
                    "--error-format",
                    fmt,
                    "run",
                    "moonwater.seq-stats",
                    "--config",
                    r#"{"format":"fastq"}"#,
                ],
                bad_fastq.as_bytes(),
            ),
            (
                vec![
                    "--error-format",
                    fmt,
                    "run",
                    "moonwater.bed-stats",
                    "--config",
                    "{}",
                ],
                bad_bed.as_bytes(),
            ),
            (
                vec![
                    "--error-format",
                    fmt,
                    "run",
                    "moonwater.vcf-stats",
                    "--config",
                    "{}",
                ],
                bad_vcf_pos.as_bytes(),
            ),
            (
                vec![
                    "--error-format",
                    fmt,
                    "run",
                    "moonwater.vcf-filter",
                    "--config",
                    r#"{"biallelicOnly":false,"chrom":"","minQual":0,"missingQualPolicy":"keep","passOnly":false,"variantType":"all"}"#,
                ],
                bad_vcf_qual.as_bytes(),
            ),
        ];

        for (args, payload) in stdin_cases {
            let out = run_with_stdin(&args, payload);
            assert_eq!(out.status.code(), Some(2), "expected exit 2 for {args:?}");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !stderr.contains(MRN),
                "PHI MRN leaked in {fmt} stderr for {args:?}: {stderr}"
            );
            assert!(
                !stderr.contains(SECRET_SEQ),
                "PHI sequence leaked in {fmt} stderr for {args:?}: {stderr}"
            );
        }

        // Also check fastq-pair-check reject mode with MRN in read IDs
        let pair_out = moonwater_bin()
            .args([
                "--error-format",
                fmt,
                "run",
                "moonwater.fastq-pair-check",
                "--config",
                r#"{"idMatching":"illumina","mismatchPolicy":"reject"}"#,
                "--input-port",
                &format!("r1={}", r1_path.display()),
                "--input-port",
                &format!("r2={}", r2_path.display()),
            ])
            .output()
            .unwrap();
        assert_eq!(pair_out.status.code(), Some(2));
        let pair_stderr = String::from_utf8_lossy(&pair_out.stderr);
        assert!(
            !pair_stderr.contains(MRN),
            "PHI MRN leaked in fastq-pair-check {fmt} stderr: {pair_stderr}"
        );
        assert!(
            !pair_stderr.contains(SECRET_SEQ),
            "PHI sequence leaked in fastq-pair-check {fmt} stderr: {pair_stderr}"
        );
    }
}

#[test]
fn bcf_to_vcf_and_vcf_to_bcf_separate_limits_from_io_errors() {
    let tmp = TempDir::new("bcf-io-vs-limit");
    let vcf_path = tmp.path().join("sample.vcf");
    let bcf_path = tmp.path().join("sample.bcf");
    let vcf_bytes = concat!(
        "##fileformat=VCFv4.2\n",
        "##contig=<ID=chr1,length=1000>\n",
        "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n",
        "chr1\t10\t.\tA\tG\t50\tPASS\t.\n",
    );
    std::fs::write(&vcf_path, vcf_bytes).unwrap();

    // Generate a valid BGZF-compressed BCF fixture using moonwater.vcf-to-bcf.
    let gen = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-to-bcf",
            "--config",
            "{}",
            "--input",
            vcf_path.to_str().unwrap(),
            "--output",
            bcf_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        gen.status.success(),
        "failed to create BCF fixture: {}",
        String::from_utf8_lossy(&gen.stderr)
    );

    // 1. vcf-to-bcf resource limit -> exit 4 (`line_too_long`)
    let vcf_lim = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-to-bcf",
            "--config",
            "{}",
            "--input",
            vcf_path.to_str().unwrap(),
            "--max-line-bytes",
            "4",
        ])
        .output()
        .unwrap();
    assert_eq!(vcf_lim.status.code(), Some(4));
    let vcf_lim_err = parse_stderr_json(&vcf_lim.stderr);
    assert_eq!(vcf_lim_err.get("exitCode"), Some(&JsonValue::Int(4)));
    assert_eq!(
        vcf_lim_err.get("kind").and_then(JsonValue::as_str),
        Some("line_too_long")
    );

    // 2. bcf-to-vcf resource limit -> exit 4 (`decompressed_too_large`)
    let bcf_lim = moonwater_bin()
        .args([
            "run",
            "moonwater.bcf-to-vcf",
            "--config",
            "{}",
            "--input",
            bcf_path.to_str().unwrap(),
            "--max-decompressed-bytes",
            "4",
        ])
        .output()
        .unwrap();
    assert_eq!(bcf_lim.status.code(), Some(4));
    let bcf_lim_err = parse_stderr_json(&bcf_lim.stderr);
    assert_eq!(bcf_lim_err.get("exitCode"), Some(&JsonValue::Int(4)));
    assert_eq!(
        bcf_lim_err.get("kind").and_then(JsonValue::as_str),
        Some("decompressed_too_large")
    );

    // 3. Passing a directory as --input triggers an EISDIR read failure inside
    // both converters, confirming Io errors map to exit 1 (`io_error`) rather than exit 4.
    let dir_input = tmp.path().join("is_a_dir");
    std::fs::create_dir(&dir_input).unwrap();
    for tool_id in ["moonwater.vcf-to-bcf", "moonwater.bcf-to-vcf"] {
        let io_out = moonwater_bin()
            .args([
                "run",
                tool_id,
                "--config",
                "{}",
                "--input",
                dir_input.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(
            io_out.status.code(),
            Some(1),
            "expected exit 1 (io_error) for {tool_id}, got {:?}: {}",
            io_out.status.code(),
            String::from_utf8_lossy(&io_out.stderr)
        );
        let io_err = parse_stderr_json(&io_out.stderr);
        assert_eq!(io_err.get("exitCode"), Some(&JsonValue::Int(1)));
        assert_eq!(
            io_err.get("kind").and_then(JsonValue::as_str),
            Some("io_error")
        );
    }
}
