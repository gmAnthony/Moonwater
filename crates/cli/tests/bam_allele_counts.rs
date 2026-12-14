//! Native end-to-end CLI integration tests for `moonwater.bam-allele-counts` (ADR-0012 Option 2A).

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
            "moonwater-bam-allele-counts-{label}-{}-{stamp}",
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
        .join("bam-allele-counts")
        .join("fixtures")
}

#[test]
fn run_and_subcommand_match_goldens_and_support_multi_port_receipts() {
    let fx = fixtures_dir();
    let sample_bam = fx.join("sample.bam");
    let sites_vcf = fx.join("sites.vcf");
    let sites_indels = fx.join("sites-with-indels.vcf");
    let header_only = fx.join("header-only.vcf");
    let expected_default = std::fs::read_to_string(fx.join("expected-default.json")).unwrap();
    let expected_bq20 = std::fs::read_to_string(fx.join("expected-min-baseq20.json")).unwrap();
    let expected_skip = std::fs::read_to_string(fx.join("expected-skip-non-snp.json")).unwrap();
    let expected_empty = std::fs::read_to_string(fx.join("expected-empty.json")).unwrap();

    let tmp = TempDir::new("receipt");
    let out_path = tmp.path().join("counts.json");
    let receipt_path = tmp.path().join("receipt.json");

    // 1. Default run via `moonwater run` with --receipt
    let run_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-allele-counts",
            "--config",
            r#"{"requireBgzfEof":true}"#,
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("sites={}", sites_vcf.display()),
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
            &format!("sites={}", sites_vcf.display()),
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

    // 3. Direct subcommand `moonwater bam-allele-counts --min-baseq 20` with receipt
    let sub_out_path = tmp.path().join("sub_bq20.json");
    let sub_receipt = tmp.path().join("sub_receipt.json");
    let sub = moonwater_bin()
        .args([
            "bam-allele-counts",
            "--alignments",
            sample_bam.to_str().unwrap(),
            "--sites",
            sites_vcf.to_str().unwrap(),
            "--min-baseq",
            "20",
            "--output",
            sub_out_path.to_str().unwrap(),
            "--receipt",
            sub_receipt.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        sub.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&sub.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&sub_out_path).unwrap(),
        expected_bq20
    );

    // Verify subcommand receipt offline
    let verify_sub = moonwater_bin()
        .args([
            "verify-receipt",
            sub_receipt.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("sites={}", sites_vcf.display()),
            "--output",
            sub_out_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_sub.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&verify_sub.stderr)
    );

    // 4. nonSnpPolicy=skip via subcommand matches expected-skip-non-snp.json
    let skip_out = moonwater_bin()
        .args([
            "bam-allele-counts",
            "-a",
            sample_bam.to_str().unwrap(),
            "-s",
            sites_indels.to_str().unwrap(),
            "--non-snp-policy",
            "skip",
        ])
        .output()
        .unwrap();
    assert!(
        skip_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&skip_out.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&skip_out.stdout).unwrap(),
        expected_skip
    );

    // 5. header-only.vcf matches expected-empty.json
    let empty_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-allele-counts",
            "--config",
            "{}",
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("sites={}", header_only.display()),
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
fn enforces_non_snp_chrom_mismatch_config_and_limit_guards() {
    let fx = fixtures_dir();
    let sample_bam = fx.join("sample.bam");
    let sites_vcf = fx.join("sites.vcf");
    let sites_indels = fx.join("sites-with-indels.vcf");
    let sites_mismatch = fx.join("sites-chrom-mismatch.vcf");

    // 1. Default nonSnpPolicy=reject fails closed with exit 2 + 0 stdout + hint
    let ns = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-allele-counts",
            "--config",
            "{}",
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("sites={}", sites_indels.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(ns.status.code(), Some(2));
    assert!(ns.stdout.is_empty());
    let err = parse_json(std::str::from_utf8(&ns.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(
        obj.get("kind"),
        Some(&JsonValue::String("non_snp_site".to_string()))
    );
    assert_eq!(
        obj.get("port"),
        Some(&JsonValue::String("sites".to_string()))
    );
    assert!(obj.get("hint").is_some());

    // 2. Default chromMismatchPolicy=reject fails closed with exit 2 + 0 stdout + hint
    let mm = moonwater_bin()
        .args([
            "bam-allele-counts",
            "--alignments",
            sample_bam.to_str().unwrap(),
            "--sites",
            sites_mismatch.to_str().unwrap(),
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
        Some(&JsonValue::String(
            "moonwater.bam-allele-counts".to_string()
        ))
    );
    assert!(obj.get("hint").is_some());

    // 3. chromMismatchPolicy=ignore succeeds with 0 evaluated depth
    let ign = moonwater_bin()
        .args([
            "bam-allele-counts",
            "--alignments",
            sample_bam.to_str().unwrap(),
            "--sites",
            sites_mismatch.to_str().unwrap(),
            "--chrom-mismatch-policy",
            "ignore",
        ])
        .output()
        .unwrap();
    assert!(ign.status.success());
    let parsed = parse_json(std::str::from_utf8(&ign.stdout).unwrap()).unwrap();
    assert_eq!(
        parsed.as_object().unwrap().get("totalEvaluatedDepth"),
        Some(&JsonValue::Int(0))
    );

    // 4. --max-decompressed-bytes rejects with exit 4 (decompressed_too_large) + port=alignments
    let bomb = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-allele-counts",
            "--config",
            "{}",
            "--max-decompressed-bytes",
            "32",
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("sites={}", sites_vcf.display()),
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

    // 5. Invalid config (minBaseq=94) fails with exit 3
    let bad_cfg = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-allele-counts",
            "--config",
            r#"{"minBaseq":94}"#,
            "--input-port",
            &format!("alignments={}", sample_bam.display()),
            "--input-port",
            &format!("sites={}", sites_vcf.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_cfg.status.code(), Some(3));
}

#[test]
fn describe_and_vendor_support_bam_allele_counts() {
    let desc = moonwater_bin()
        .args(["describe", "moonwater.bam-allele-counts@1.0.0", "--json"])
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
            "moonwater.bam-allele-counts",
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
    assert!(out_dir.join("moonwater-vcfio/Cargo.toml").is_file());
    assert!(out_dir
        .join("moonwater-bam-allele-counts/Cargo.toml")
        .is_file());
    assert!(out_dir
        .join("moonwater-bam-allele-counts/src/lib.rs")
        .is_file());
}
