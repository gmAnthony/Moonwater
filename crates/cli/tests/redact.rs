//! Native end-to-end integration tests for `moonwater.redact` via the unified `moonwater` CLI.

#![cfg(not(target_arch = "wasm32"))]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "moonwater-cli-redact-{label}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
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

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn run_redact_matches_all_four_format_goldens_and_verifies_receipt() {
    let root = repo_root();
    let fdir = root.join("crates/redact/fixtures");

    let cases = [
        (
            "sample.fq",
            "expected-fastq-keep.fq",
            r#"{"format":"fastq","seed":42,"qualities":"keep","preserveMateSuffix":true}"#,
        ),
        (
            "sample.fa",
            "expected-fasta.fa",
            r#"{"format":"fasta","seed":42,"preserveMateSuffix":true}"#,
        ),
        (
            "sample.bed",
            "expected-bed-pseudonymize.bed",
            r#"{"format":"bed","seed":42,"chromPolicy":"pseudonymize","coordinateShift":"random_offset"}"#,
        ),
        (
            "sample.vcf",
            "expected-vcf-clear.vcf",
            r#"{"format":"vcf","seed":42,"chromPolicy":"pseudonymize","coordinateShift":"random_offset","infoPolicy":"clear"}"#,
        ),
    ];

    for (in_name, exp_name, cfg) in cases {
        let out = moonwater_bin()
            .args([
                "run",
                "moonwater.redact",
                "--config",
                cfg,
                "--input",
                fdir.join(in_name).to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "failed on {in_name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let expected = std::fs::read(fdir.join(exp_name)).unwrap();
        assert_eq!(out.stdout, expected, "mismatch for {in_name}");
    }

    // Emit and verify a self-certifying ADR-0008 receipt on VCF redaction.
    let tmp = TempDir::new("receipt");
    let out_vcf = tmp.path().join("redacted.vcf");
    let receipt_path = tmp.path().join("redact.receipt.json");
    let run_out = moonwater_bin()
        .args([
            "run",
            "moonwater.redact",
            "--config",
            r#"{"format":"vcf","seed":42,"chromPolicy":"pseudonymize","coordinateShift":"random_offset","infoPolicy":"clear"}"#,
            "--input",
            fdir.join("sample.vcf").to_str().unwrap(),
            "--output",
            out_vcf.to_str().unwrap(),
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "{}",
        String::from_utf8_lossy(&run_out.stderr)
    );

    let verify_out = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input",
            fdir.join("sample.vcf").to_str().unwrap(),
            "--output",
            out_vcf.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_out.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_out.stderr)
    );
}

#[test]
fn redact_errors_carry_adr0010_tool_context_and_leak_zero_phi() {
    // 1. Missing required seed -> exit 3, kind=invalid_config, tool=moonwater.redact
    let cfg_err = moonwater_bin()
        .args(["run", "moonwater.redact", "--config", r#"{"format":"vcf"}"#])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert_eq!(cfg_err.status.code(), Some(3));
    let parsed = parse_json(std::str::from_utf8(&cfg_err.stderr).unwrap()).unwrap();
    let obj = parsed.as_object().unwrap();
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_config")
    );
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.redact")
    );

    // 2. Compressed input -> exit 2, kind=compressed_input, tool=moonwater.redact, hint present
    let mut child = moonwater_bin()
        .args([
            "run",
            "moonwater.redact",
            "--config",
            r#"{"format":"fastq","seed":42}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"\x1f\x8b\x08\x00\x00\x00")
        .unwrap();
    let gz_err = child.wait_with_output().unwrap();
    assert_eq!(gz_err.status.code(), Some(2));
    let parsed = parse_json(std::str::from_utf8(&gz_err.stderr).unwrap()).unwrap();
    let obj = parsed.as_object().unwrap();
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("compressed_input")
    );
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.redact")
    );
    assert!(obj
        .get("hint")
        .and_then(JsonValue::as_str)
        .is_some_and(|h| h.contains("--decompress gzip")));

    // 3. Malformed FASTQ with patient MRN in header -> exit 2, tool=moonwater.redact, ZERO PHI echo
    let mut child = moonwater_bin()
        .args([
            "run",
            "moonwater.redact",
            "--config",
            r#"{"format":"fastq","seed":42}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"@SECRET_PATIENT_MRN_998877\nACGT\n+\n")
        .unwrap();
    let trunc_err = child.wait_with_output().unwrap();
    assert_eq!(trunc_err.status.code(), Some(2));
    let stderr_text = std::str::from_utf8(&trunc_err.stderr).unwrap();
    assert!(!stderr_text.contains("SECRET_PATIENT_MRN_998877"));
    let parsed = parse_json(stderr_text).unwrap();
    let obj = parsed.as_object().unwrap();
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.redact")
    );

    // 4. Coordinate overflow on BED -> exit 4, kind=coordinate_overflow, tool=moonwater.redact
    let mut child = moonwater_bin()
        .args([
            "run",
            "moonwater.redact",
            "--config",
            r#"{"format":"bed","seed":42}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("chr1\t{}\t{}\n", u64::MAX - 5, u64::MAX).as_bytes())
        .unwrap();
    let ov_err = child.wait_with_output().unwrap();
    assert_eq!(ov_err.status.code(), Some(4));
    let parsed = parse_json(std::str::from_utf8(&ov_err.stderr).unwrap()).unwrap();
    let obj = parsed.as_object().unwrap();
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("coordinate_overflow")
    );
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.redact")
    );
}

#[test]
fn vendor_and_copy_redact_emit_zero_dep_layout() {
    let tmp = TempDir::new("vendor");
    let vendor_dir = tmp.path().join("vendored");
    let vendor_out = moonwater_bin()
        .args([
            "vendor",
            "moonwater.redact",
            "--out",
            vendor_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        vendor_out.status.success(),
        "{}",
        String::from_utf8_lossy(&vendor_out.stderr)
    );
    assert!(vendor_dir.join("moonwater-redact/Cargo.toml").is_file());
    assert!(vendor_dir.join("moonwater-redact/src/lib.rs").is_file());
    assert!(vendor_dir.join("moonwater-seqio/Cargo.toml").is_file());
    assert!(vendor_dir.join("moonwater-bedio/Cargo.toml").is_file());
    assert!(vendor_dir.join("moonwater-vcfio/Cargo.toml").is_file());

    let copy_dir = tmp.path().join("copied");
    let copy_out = moonwater_bin()
        .args([
            "copy",
            "moonwater.redact",
            "--to",
            copy_dir.to_str().unwrap(),
            "--with-seqio",
            "--with-bedio",
            "--with-vcfio",
            "--with-tests",
        ])
        .output()
        .unwrap();
    assert!(
        copy_out.status.success(),
        "{}",
        String::from_utf8_lossy(&copy_out.stderr)
    );
    assert!(copy_dir.join("redact.rs").is_file());
    assert!(copy_dir.join("tests/redact_conformance.rs").is_file());
}
