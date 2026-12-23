//! Native CLI integration tests for v1.4.0 Pillar #4 human-friendly ergonomics:
//! - `moonwater --version` / `-V` / `version` (compatible with `--error-format`)
//! - `moonwater doctor [--json]` (deterministic, offline, privacy-safe self-checks)
//! - `moonwater run` positional `[FILE]` and `--echo-config` (`json` and `text`)
//! - Explicit zero-guessing single-file shortcuts: `seq-stats`, `bam-stats`,
//!   `vcf-stats`, `bed-stats`, `gff-stats`, and `seq-detect` (byte-identical to
//!   `moonwater run` with verified ADR-0008 receipts).

#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "moonwater-cli-ergonomics-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn version_flags_and_subcommand_print_package_version() {
    let expected = format!("moonwater {}\n", env!("CARGO_PKG_VERSION"));
    for args in [
        vec!["--version"],
        vec!["-V"],
        vec!["version"],
        vec!["--error-format", "text", "--version"],
        vec!["version", "--error-format", "json"],
    ] {
        let out = moonwater_bin().args(&args).output().unwrap();
        assert!(
            out.status.success(),
            "args={args:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8(out.stdout).unwrap(), expected);
        assert!(out.stderr.is_empty());
    }

    let extra = moonwater_bin().args(["version", "extra"]).output().unwrap();
    assert_eq!(extra.status.code(), Some(3));
}

#[test]
fn doctor_human_and_json_pass_without_leaking_host_or_env() {
    let sentinel = "MW_DOCTOR_SECRET_SENTINEL_9f8a7b6c";
    let json_out = moonwater_bin()
        .env("MOONWATER_DOCTOR_SENTINEL", sentinel)
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert!(
        json_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    assert!(json_out.stderr.is_empty());

    let stdout = String::from_utf8(json_out.stdout).unwrap();
    assert!(!stdout.contains(sentinel));
    assert!(!stdout.contains("/home/"));
    assert!(!stdout.contains("/Users/"));
    assert!(!stdout.contains("/tmp/"));

    let trimmed = stdout.trim();
    let parsed = parse_json(trimmed).unwrap();
    assert_eq!(parsed.to_canonical_string(), trimmed);
    let root = parsed.as_object().unwrap();
    assert_eq!(root.get("status").and_then(JsonValue::as_str), Some("ok"));
    assert_eq!(root.get("toolCount"), Some(&JsonValue::Int(43)));
    assert_eq!(
        root.get("scientificValidation").and_then(JsonValue::as_str),
        Some("not-provided")
    );
    assert_eq!(
        root.get("version").and_then(JsonValue::as_str),
        Some(env!("CARGO_PKG_VERSION"))
    );

    let checks = root.get("checks").and_then(JsonValue::as_array).unwrap();
    assert_eq!(checks.len(), 3);
    let names: Vec<&str> = checks
        .iter()
        .map(|c| {
            let obj = c.as_object().unwrap();
            assert_eq!(obj.get("ok"), Some(&JsonValue::Bool(true)));
            obj.get("name").and_then(JsonValue::as_str).unwrap()
        })
        .collect();
    assert_eq!(
        names,
        vec![
            "catalog_registry",
            "sha256_selftest",
            "execution_and_receipt_roundtrip"
        ]
    );

    let human_out = moonwater_bin()
        .env("MOONWATER_DOCTOR_SENTINEL", sentinel)
        .arg("doctor")
        .output()
        .unwrap();
    assert!(human_out.status.success());
    let human = String::from_utf8(human_out.stdout).unwrap();
    assert!(!human.contains(sentinel));
    assert!(human.contains("catalog_registry"));
    assert!(human.contains("sha256_selftest"));
    assert!(human.contains("execution_and_receipt_roundtrip"));
    assert!(human.contains("scientificValidation: not-provided"));

    let help = moonwater_bin().args(["doctor", "--help"]).output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout)
        .unwrap()
        .contains("moonwater doctor [--json]"));

    let bad = moonwater_bin()
        .args(["doctor", "--bogus"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(3));
}

#[test]
fn run_positional_file_and_echo_config_preserve_stdout_and_validate_usage() {
    let fasta = repo_root().join("crates/seq-stats/fixtures/mixed-contigs.fa");
    let fasta_str = fasta.to_str().unwrap();

    let baseline = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats@1.0.0",
            "--config",
            r#"{"format":"fasta"}"#,
            "--input",
            fasta_str,
        ])
        .output()
        .unwrap();
    assert!(baseline.status.success());
    assert!(baseline.stderr.is_empty());

    // Positional [FILE] + JSON --echo-config
    let pos_json = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats@1.0.0",
            "--config",
            r#"{"format": "fasta"}"#,
            "--echo-config",
            fasta_str,
        ])
        .output()
        .unwrap();
    assert!(pos_json.status.success());
    assert_eq!(pos_json.stdout, baseline.stdout);
    let stderr_json = String::from_utf8(pos_json.stderr).unwrap();
    assert_eq!(
        stderr_json,
        r#"{"notice":"resolved_config","resolvedConfig":{"format":"fasta"},"tool":"moonwater.seq-stats@1.0.0"}
"#
    );

    // Positional [FILE] + text --echo-config
    let pos_text = moonwater_bin()
        .args([
            "--error-format",
            "text",
            "run",
            "moonwater.seq-stats@1.0.0",
            "--config",
            r#"{"format":"fasta"}"#,
            "--echo-config",
            fasta_str,
        ])
        .output()
        .unwrap();
    assert!(pos_text.status.success());
    assert_eq!(pos_text.stdout, baseline.stdout);
    let stderr_text = String::from_utf8(pos_text.stderr).unwrap();
    assert_eq!(
        stderr_text,
        "moonwater: resolved config for moonwater.seq-stats@1.0.0: {\"format\":\"fasta\"}\n"
    );

    // Positional `-` reads stdin
    let mut child = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats@1.0.0",
            "--config",
            r#"{"format":"fasta"}"#,
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&std::fs::read(&fasta).unwrap())
        .unwrap();
    let stdin_out = child.wait_with_output().unwrap();
    assert!(stdin_out.status.success());
    assert_eq!(stdin_out.stdout, baseline.stdout);

    // Invalid config with --echo-config fails closed without emitting resolved_config
    let bad_cfg = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats@1.0.0",
            "--config",
            r#"{"format":"bogus"}"#,
            "--echo-config",
            fasta_str,
        ])
        .output()
        .unwrap();
    assert_eq!(bad_cfg.status.code(), Some(3));
    assert!(!String::from_utf8(bad_cfg.stderr)
        .unwrap()
        .contains("resolved_config"));

    // Positional [FILE] without --config still fails closed (exit 3)
    let no_cfg = moonwater_bin()
        .args(["run", "moonwater.seq-stats", fasta_str])
        .output()
        .unwrap();
    assert_eq!(no_cfg.status.code(), Some(3));

    // Combining positional [FILE] with --input fails (exit 3)
    let both = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--input",
            fasta_str,
            fasta_str,
        ])
        .output()
        .unwrap();
    assert_eq!(both.status.code(), Some(3));

    // Combining positional [FILE] with --input-port fails (exit 3)
    let both_port = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            "--input-port",
            &format!("sequences={fasta_str}"),
            fasta_str,
        ])
        .output()
        .unwrap();
    assert_eq!(both_port.status.code(), Some(3));

    // >1 positional [FILE] fails (exit 3)
    let two_pos = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-stats",
            "--config",
            r#"{"format":"fasta"}"#,
            fasta_str,
            fasta_str,
        ])
        .output()
        .unwrap();
    assert_eq!(two_pos.status.code(), Some(3));

    // Multi-input tool rejects positional [FILE] with exit 3 and mentions --input-port
    let bed = repo_root().join("crates/bed-stats/fixtures/unsorted.bed");
    let multi = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-intersect",
            "--config",
            r#"{"mode":"intersect"}"#,
            bed.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(multi.status.code(), Some(3));
    let multi_err = String::from_utf8(multi.stderr).unwrap();
    assert!(multi_err.contains("--input-port"));
}

#[test]
fn all_six_shortcuts_match_run_verify_receipts_and_never_guess_formats() {
    let root = repo_root();
    let tmp = unique_temp_dir("shortcuts");

    // 1. --help works on all 6 shortcuts
    for cmd in [
        "seq-stats",
        "bam-stats",
        "vcf-stats",
        "bed-stats",
        "gff-stats",
        "seq-detect",
    ] {
        let help = moonwater_bin().args([cmd, "--help"]).output().unwrap();
        assert!(help.status.success(), "{cmd} --help failed");
        assert!(String::from_utf8(help.stdout)
            .unwrap()
            .contains(&format!("moonwater {cmd}")));
    }

    // 2. Fail-closed zero-guessing format checks (even with obvious extensions!)
    let fa_path = root.join("crates/seq-stats/fixtures/mixed-contigs.fa");
    let fq_path = root.join("crates/seq-stats/fixtures/sample-reads.fq");
    let gff3_path = root.join("crates/gff-stats/fixtures/sample.gff3");
    let gtf_path = root.join("crates/gff-stats/fixtures/sample.gtf");
    for args in [
        vec!["seq-stats", fa_path.to_str().unwrap()],
        vec!["seq-stats", fq_path.to_str().unwrap()],
        vec!["gff-stats", gff3_path.to_str().unwrap()],
        vec!["gff-stats", gtf_path.to_str().unwrap()],
    ] {
        let out = moonwater_bin().args(&args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(3),
            "expected exit 3 for {args:?}, got {:?}",
            out.status.code()
        );
        assert!(out.stdout.is_empty());
    }

    // 3. Shortcut parity + ADR-0008 receipt verification for all 6 tools
    let cases: Vec<(&str, Vec<String>, &str, String, PathBuf)> = vec![
        (
            "seq-stats-fasta",
            vec![
                "seq-stats".into(),
                "--format".into(),
                "fasta".into(),
                fa_path.to_str().unwrap().into(),
            ],
            "moonwater.seq-stats@1.0.0",
            r#"{"format":"fasta"}"#.into(),
            fa_path.clone(),
        ),
        (
            "seq-stats-fastq",
            vec![
                "seq-stats".into(),
                "-f".into(),
                "fastq".into(),
                fq_path.to_str().unwrap().into(),
            ],
            "moonwater.seq-stats@1.0.0",
            r#"{"format":"fastq"}"#.into(),
            fq_path.clone(),
        ),
        (
            "bam-stats",
            vec![
                "bam-stats".into(),
                root.join("crates/bam-stats/fixtures/sample.bam")
                    .to_str()
                    .unwrap()
                    .into(),
            ],
            "moonwater.bam-stats@1.0.0",
            r#"{"requireBgzfEof":false}"#.into(),
            root.join("crates/bam-stats/fixtures/sample.bam"),
        ),
        (
            "vcf-stats",
            vec![
                "vcf-stats".into(),
                root.join("crates/vcf-stats/fixtures/sample.vcf")
                    .to_str()
                    .unwrap()
                    .into(),
            ],
            "moonwater.vcf-stats@1.0.0",
            r#"{"includeSvBreakdown":false}"#.into(),
            root.join("crates/vcf-stats/fixtures/sample.vcf"),
        ),
        (
            "vcf-stats-sv",
            vec![
                "vcf-stats".into(),
                "--include-sv-breakdown".into(),
                root.join("crates/vcf-stats/fixtures/sample.vcf")
                    .to_str()
                    .unwrap()
                    .into(),
            ],
            "moonwater.vcf-stats@1.0.0",
            r#"{"includeSvBreakdown":true}"#.into(),
            root.join("crates/vcf-stats/fixtures/sample.vcf"),
        ),
        (
            "bed-stats",
            vec![
                "bed-stats".into(),
                root.join("crates/bed-stats/fixtures/unsorted.bed")
                    .to_str()
                    .unwrap()
                    .into(),
            ],
            "moonwater.bed-stats@1.0.0",
            "{}".into(),
            root.join("crates/bed-stats/fixtures/unsorted.bed"),
        ),
        (
            "gff-stats-gff3",
            vec![
                "gff-stats".into(),
                "--format".into(),
                "gff3".into(),
                gff3_path.to_str().unwrap().into(),
            ],
            "moonwater.gff-stats@1.0.0",
            r#"{"format":"gff3"}"#.into(),
            gff3_path.clone(),
        ),
        (
            "gff-stats-gtf",
            vec![
                "gff-stats".into(),
                "-f".into(),
                "gtf".into(),
                gtf_path.to_str().unwrap().into(),
            ],
            "moonwater.gff-stats@1.0.0",
            r#"{"format":"gtf"}"#.into(),
            gtf_path.clone(),
        ),
        (
            "seq-detect",
            vec![
                "seq-detect".into(),
                root.join("crates/seq-detect/fixtures/sample.fa")
                    .to_str()
                    .unwrap()
                    .into(),
            ],
            "moonwater.seq-detect@1.0.0",
            "{}".into(),
            root.join("crates/seq-detect/fixtures/sample.fa"),
        ),
    ];

    for (label, mut shortcut_args, tool_id, config_json, input_path) in cases {
        let receipt_path = tmp.join(format!("{label}.receipt.json"));
        let output_path = tmp.join(format!("{label}.out.json"));
        shortcut_args.push("--receipt".into());
        shortcut_args.push(receipt_path.to_str().unwrap().into());
        shortcut_args.push("--output".into());
        shortcut_args.push(output_path.to_str().unwrap().into());
        shortcut_args.push("--echo-config".into());

        let sc_out = moonwater_bin().args(&shortcut_args).output().unwrap();
        assert!(
            sc_out.status.success(),
            "{label} shortcut failed: {}",
            String::from_utf8_lossy(&sc_out.stderr)
        );
        assert!(sc_out.stdout.is_empty());
        assert!(String::from_utf8(sc_out.stderr)
            .unwrap()
            .contains("\"notice\":\"resolved_config\""));

        let run_out = moonwater_bin()
            .args([
                "run",
                tool_id,
                "--config",
                &config_json,
                "--input",
                input_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            run_out.status.success(),
            "{label} run failed: {}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        assert_eq!(std::fs::read(&output_path).unwrap(), run_out.stdout);

        let verify_out = moonwater_bin()
            .args([
                "verify-receipt",
                receipt_path.to_str().unwrap(),
                "--input",
                input_path.to_str().unwrap(),
                "--output",
                output_path.to_str().unwrap(),
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            verify_out.status.success(),
            "{label} verify-receipt failed: {}",
            String::from_utf8_lossy(&verify_out.stderr)
        );
        let verified = parse_json(std::str::from_utf8(&verify_out.stdout).unwrap().trim()).unwrap();
        assert_eq!(
            verified.as_object().unwrap().get("verified"),
            Some(&JsonValue::Bool(true))
        );
    }

    // 4. bam-stats --require-bgzf-eof rejects no-eof.bam (exit 2) and rejects --decompress (exit 3)
    let no_eof = root.join("crates/bam-stats/fixtures/no-eof.bam");
    let eof_fail = moonwater_bin()
        .args(["bam-stats", "--require-bgzf-eof", no_eof.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(eof_fail.status.code(), Some(2));

    let bam_gz_reject = moonwater_bin()
        .args([
            "bam-stats",
            "--decompress",
            "gzip",
            no_eof.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bam_gz_reject.status.code(), Some(3));

    // 5. seq-stats with explicit --decompress gzip + receipt round-trip
    let gz_fa = root.join("crates/seq-detect/fixtures/sample.fa.gz");
    let gz_receipt = tmp.join("seq-stats-gz.receipt.json");
    let gz_out_file = tmp.join("seq-stats-gz.out.json");
    let gz_res = moonwater_bin()
        .args([
            "seq-stats",
            "--format",
            "fasta",
            "--decompress",
            "gzip",
            "--input",
            gz_fa.to_str().unwrap(),
            "--output",
            gz_out_file.to_str().unwrap(),
            "--receipt",
            gz_receipt.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        gz_res.status.success(),
        "seq-stats --decompress gzip failed: {}",
        String::from_utf8_lossy(&gz_res.stderr)
    );
    let gz_verify = moonwater_bin()
        .args([
            "verify-receipt",
            gz_receipt.to_str().unwrap(),
            "--input",
            gz_fa.to_str().unwrap(),
            "--output",
            gz_out_file.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        gz_verify.status.success(),
        "seq-stats gz verify-receipt failed: {}",
        String::from_utf8_lossy(&gz_verify.stderr)
    );

    // 6. Reject combining positional [FILE] with --input on shortcuts
    let dup = moonwater_bin()
        .args([
            "seq-stats",
            "-f",
            "fasta",
            "-i",
            fa_path.to_str().unwrap(),
            fa_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(dup.status.code(), Some(3));

    let _ = std::fs::remove_dir_all(&tmp);
}
