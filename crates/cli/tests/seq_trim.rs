//! End-to-end `moonwater` CLI integration tests for `moonwater.seq-trim` v0.1.0
//! (execution, `--threads`, ADR-0010 `tool` error context, receipts, and vendoring).

#![cfg(not(target_arch = "wasm32"))]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use moonwater_cli::json::{parse_json, JsonValue};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mw-seq-trim-cli-{label}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn describe_and_run_seq_trim_mott_adapter_and_threads_parity() {
    let desc = moonwater_bin()
        .args(["describe", "moonwater.seq-trim@0.1.0", "--json"])
        .output()
        .unwrap();
    assert!(desc.status.success());
    let parsed = parse_json(std::str::from_utf8(&desc.stdout).unwrap()).unwrap();
    assert_eq!(
        parsed
            .as_object()
            .and_then(|o| o.get("tool"))
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("ref"))
            .and_then(JsonValue::as_object)
            .and_then(|r| r.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.seq-trim")
    );

    let input = include_bytes!("../../seq-trim/fixtures/reads-mott-adapter.fq");
    let expected = include_bytes!("../../seq-trim/fixtures/expected-mott-adapter.fq");
    let config = r#"{"phredOffset":33,"adapter3Prime":"AGATCGGAAG","adapterMinOverlap":5,"qualityTrimMode":"mott","qualityThreshold":20,"minLength":6}"#;

    for threads in ["1", "4"] {
        let mut child = moonwater_bin()
            .args([
                "run",
                "moonwater.seq-trim",
                "--config",
                config,
                "--threads",
                threads,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "threads={threads} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, expected);
    }
}

#[test]
fn seq_trim_cli_errors_include_adr0010_tool_context() {
    // 1. Invalid Phred+64 byte -> exit 2, kind=invalid_quality_score, record=1, tool=moonwater.seq-trim
    let bad_phred = include_bytes!("../../seq-trim/fixtures/invalid-phred64.fq");
    let mut child = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-trim",
            "--config",
            r#"{"phredOffset":64}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.as_mut().unwrap().write_all(bad_phred).unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = parse_json(std::str::from_utf8(&out.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(obj.get("exitCode"), Some(&JsonValue::Int(2)));
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_quality_score")
    );
    assert_eq!(obj.get("record"), Some(&JsonValue::Int(1)));
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.seq-trim")
    );

    // 2. Invalid config (trim5PrimeQuality=true with mott) -> exit 3, tool=moonwater.seq-trim
    let bad_cfg = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-trim",
            "--config",
            r#"{"phredOffset":33,"qualityTrimMode":"mott","trim5PrimeQuality":true}"#,
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(bad_cfg.status.code(), Some(3));
    let err = parse_json(std::str::from_utf8(&bad_cfg.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(obj.get("exitCode"), Some(&JsonValue::Int(3)));
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_config")
    );
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.seq-trim")
    );

    // 3. Execution limit --max-records exceeded -> exit 4, kind=too_many_records, tool=moonwater.seq-trim
    let input = include_bytes!("../../seq-trim/fixtures/reads-mott-adapter.fq");
    let mut child = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-trim",
            "--config",
            r#"{"phredOffset":33}"#,
            "--max-records",
            "2",
            "--threads",
            "2",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.as_mut().unwrap().write_all(input).unwrap();
    let lim = child.wait_with_output().unwrap();
    assert_eq!(lim.status.code(), Some(4));
    let err = parse_json(std::str::from_utf8(&lim.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(obj.get("exitCode"), Some(&JsonValue::Int(4)));
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("too_many_records")
    );
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.seq-trim")
    );
}

#[test]
fn seq_trim_receipt_roundtrip_verifies_across_threads() {
    let tmp = TempDir::new("receipt");
    let input_path = tmp.path().join("reads.fq");
    let output_path = tmp.path().join("trimmed.fq");
    let receipt_path = tmp.path().join("receipt.json");
    std::fs::write(
        &input_path,
        include_bytes!("../../seq-trim/fixtures/reads-mott-adapter.fq"),
    )
    .unwrap();

    let cfg = r#"{"phredOffset":33,"adapter3Prime":"AGATCGGAAG","adapterMinOverlap":5,"qualityTrimMode":"mott","qualityThreshold":20,"minLength":6}"#;
    let run = moonwater_bin()
        .args([
            "run",
            "moonwater.seq-trim",
            "--config",
            cfg,
            "--threads",
            "1",
            "--input",
            input_path.to_str().unwrap(),
            "--output",
            output_path.to_str().unwrap(),
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );

    let verify = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input",
            input_path.to_str().unwrap(),
            "--output",
            output_path.to_str().unwrap(),
            "--threads",
            "4",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );
}
