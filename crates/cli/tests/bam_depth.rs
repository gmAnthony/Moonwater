//! Native end-to-end CLI integration tests for `moonwater.bam-depth` (ADR-0012 Option 2A).

#![cfg(not(target_arch = "wasm32"))]

use std::path::{Path, PathBuf};
use std::process::Command;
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
            "moonwater-bam-depth-{label}-{}-{stamp}",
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

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("bam-depth")
        .join("fixtures")
}

#[test]
fn run_bam_depth_matches_goldens_and_supports_multi_port_receipts() {
    let fx = fixtures_dir();
    let sample_bam = fx.join("sample.bam");
    let targets_bed = fx.join("targets.bed");
    let expected_default = std::fs::read_to_string(fx.join("expected-default.json")).unwrap();
    let expected_del = std::fs::read_to_string(fx.join("expected-with-deletions.json")).unwrap();
    let expected_empty = std::fs::read_to_string(fx.join("expected-empty.json")).unwrap();

    let tmp = TempDir::new("receipt");
    let out_path = tmp.path().join("depth.json");
    let receipt_path = tmp.path().join("receipt.json");

    // 1. Default run with --receipt
    let run_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-depth",
            "--config",
            r#"{"requireBgzfEof":true}"#,
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("targets={}", targets_bed.display()),
            "--output",
            out_path.to_str().unwrap(),
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&out_path).unwrap(),
        expected_default
    );

    // 2. Verify multi-port receipt offline
    let verify_out = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("targets={}", targets_bed.display()),
            "--output",
            out_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&verify_out.stderr)
    );
    let report = parse_json(std::str::from_utf8(&verify_out.stdout).unwrap()).unwrap();
    assert_eq!(
        report.as_object().unwrap().get("verified"),
        Some(&JsonValue::Bool(true))
    );

    // 3. countDeletions=true matches expected-with-deletions.json
    let del_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-depth",
            "--config",
            r#"{"countDeletions":true}"#,
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("targets={}", targets_bed.display()),
        ])
        .output()
        .unwrap();
    assert!(
        del_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&del_out.stderr)
    );
    assert_eq!(std::str::from_utf8(&del_out.stdout).unwrap(), expected_del);

    // 4. empty.bed matches expected-empty.json
    let empty_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-depth",
            "--config",
            "{}",
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("targets={}", fx.join("empty.bed").display()),
        ])
        .output()
        .unwrap();
    assert!(
        empty_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&empty_out.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&empty_out.stdout).unwrap(),
        expected_empty
    );
}

#[test]
fn enforces_chrom_mismatch_guardrail_config_and_bomb_limit() {
    let fx = fixtures_dir();
    let sample_bam = fx.join("sample.bam");
    let targets_bed = fx.join("targets.bed");
    let targets_no_chr = fx.join("targets-no-chr.bed");

    // 1. Default chromMismatchPolicy=reject fails closed with exit 2 + 0 stdout bytes + hint
    let mm = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-depth",
            "--config",
            "{}",
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("targets={}", targets_no_chr.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(mm.status.code(), Some(2));
    assert!(mm.stdout.is_empty());
    let err = parse_json(std::str::from_utf8(&mm.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(
        obj.get("kind"),
        Some(&JsonValue::String("chrom_naming_mismatch".to_string()))
    );
    assert_eq!(
        obj.get("tool"),
        Some(&JsonValue::String("moonwater.bam-depth".to_string()))
    );
    assert!(obj.get("hint").is_some());

    // 2. chromMismatchPolicy=ignore succeeds with 0 depth
    let ign = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-depth",
            "--config",
            r#"{"chromMismatchPolicy":"ignore"}"#,
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("targets={}", targets_no_chr.display()),
        ])
        .output()
        .unwrap();
    assert!(ign.status.success());
    let parsed = parse_json(std::str::from_utf8(&ign.stdout).unwrap()).unwrap();
    assert_eq!(
        parsed.as_object().unwrap().get("totalBaseDepth"),
        Some(&JsonValue::Int(0))
    );

    // 3. --max-decompressed-bytes rejects with exit 4 (decompressed_too_large) + port=alignments + hint
    let bomb = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-depth",
            "--config",
            "{}",
            "--max-decompressed-bytes",
            "32",
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("targets={}", targets_bed.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(bomb.status.code(), Some(4));
    assert!(bomb.stdout.is_empty());
    let err = parse_json(std::str::from_utf8(&bomb.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(
        obj.get("kind"),
        Some(&JsonValue::String("decompressed_too_large".to_string()))
    );
    assert_eq!(
        obj.get("port"),
        Some(&JsonValue::String("alignments".to_string()))
    );
    assert!(obj.get("hint").is_some());

    // 4. Invalid config (unsorted depthThresholds) fails with exit 3
    let bad_cfg = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-depth",
            "--config",
            r#"{"depthThresholds":[20,10]}"#,
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("targets={}", targets_bed.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_cfg.status.code(), Some(3));
}

#[test]
fn describe_and_vendor_support_bam_depth() {
    let desc = moonwater_bin()
        .args(["describe", "moonwater.bam-depth@0.1.0", "--json"])
        .output()
        .unwrap();
    assert!(desc.status.success());
    let parsed = parse_json(std::str::from_utf8(&desc.stdout).unwrap()).unwrap();
    assert_eq!(
        parsed
            .as_object()
            .unwrap()
            .get("tool")
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("domain"))
            .and_then(JsonValue::as_str),
        Some("alignments")
    );

    let tmp = TempDir::new("vendor");
    let out_dir = tmp.path().join("vendored");
    let vend = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bam-depth",
            "--out",
            out_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        vend.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&vend.stderr)
    );
    assert!(out_dir.join("moonwater-bamio/Cargo.toml").is_file());
    assert!(out_dir.join("moonwater-bedio/Cargo.toml").is_file());
    assert!(out_dir.join("moonwater-bam-depth/Cargo.toml").is_file());
    assert!(out_dir.join("moonwater-bam-depth/src/lib.rs").is_file());
}
