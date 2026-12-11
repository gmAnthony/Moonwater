//! Native end-to-end CLI integration tests for `moonwater.bam-stats` (ADR-0012 Option 2A).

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
            "moonwater-bam-stats-{label}-{}-{stamp}",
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
        .join("bam-stats")
        .join("fixtures")
}

#[test]
fn run_bam_stats_matches_goldens_and_supports_receipts() {
    let fx = fixtures_dir();
    let sample_bam = fx.join("sample.bam");
    let expected_sample = std::fs::read_to_string(fx.join("expected-sample.json")).unwrap();

    let tmp = TempDir::new("receipt");
    let out_path = tmp.path().join("stats.json");
    let receipt_path = tmp.path().join("receipt.json");

    // 1. Run with --receipt
    let run_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-stats",
            "--config",
            r#"{"requireBgzfEof":true}"#,
            "--input",
            sample_bam.to_str().unwrap(),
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
    let actual = std::fs::read_to_string(&out_path).unwrap();
    assert_eq!(actual, expected_sample);

    // 2. Verify receipt offline with --input and --output
    let verify_out = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input",
            sample_bam.to_str().unwrap(),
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

    // 3. empty.bam and no-eof.bam (default requireBgzfEof=false)
    for (bam, exp) in [
        ("empty.bam", "expected-empty.json"),
        ("no-eof.bam", "expected-no-eof.json"),
    ] {
        let out = moonwater_bin()
            .args([
                "run",
                "moonwater.bam-stats",
                "--config",
                "{}",
                "--input",
                fx.join(bam).to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{bam}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::str::from_utf8(&out.stdout).unwrap(),
            std::fs::read_to_string(fx.join(exp)).unwrap()
        );
    }
}

#[test]
fn enforces_require_bgzf_eof_bomb_limit_and_decompress_guard() {
    let fx = fixtures_dir();

    // 1. requireBgzfEof: true rejects no-eof.bam with exit 2 (missing_bgzf_eof)
    let no_eof = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-stats",
            "--config",
            r#"{"requireBgzfEof":true}"#,
            "--input",
            fx.join("no-eof.bam").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(no_eof.status.code(), Some(2));
    let err = parse_json(std::str::from_utf8(&no_eof.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(
        obj.get("kind"),
        Some(&JsonValue::String("missing_bgzf_eof".to_string()))
    );
    assert_eq!(
        obj.get("tool"),
        Some(&JsonValue::String("moonwater.bam-stats".to_string()))
    );

    // 2. --max-decompressed-bytes rejects sample.bam with exit 4 (decompressed_too_large) + hint
    let bomb = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-stats",
            "--config",
            "{}",
            "--max-decompressed-bytes",
            "32",
            "--input",
            fx.join("sample.bam").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bomb.status.code(), Some(4));
    let err = parse_json(std::str::from_utf8(&bomb.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(
        obj.get("kind"),
        Some(&JsonValue::String("decompressed_too_large".to_string()))
    );
    assert!(obj.get("hint").is_some());

    // 3. Combining --decompress gzip with moonwater.bam-stats rejected with exit 3
    let bad_decomp = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-stats",
            "--config",
            "{}",
            "--decompress",
            "gzip",
            "--input",
            fx.join("sample.bam").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_decomp.status.code(), Some(3));
    let err = parse_json(std::str::from_utf8(&bad_decomp.stderr).unwrap()).unwrap();
    assert_eq!(
        err.as_object().unwrap().get("kind"),
        Some(&JsonValue::String("invalid_config".to_string()))
    );
}

#[test]
fn phi_safe_diagnostics_never_echo_read_names_or_sequences() {
    // Plain-text SAM containing synthetic PHI sentinel in QNAME and SEQ
    let sam_with_phi = b"@HD\tVN:1.6\tSO:coordinate\n\
                         @CO\tPATIENT_HEADER_SECRET_001\n\
                         @SQ\tSN:chr1\tLN:1000\n\
                         PATIENT_QNAME_SECRET_002\t0\tchr1\t10\t60\t8M\t*\t0\t0\tACGTACGT\tIIIIIIII\n";

    for format in ["json", "text"] {
        let mut child = moonwater_bin()
            .args([
                "--error-format",
                format,
                "run",
                "moonwater.bam-stats",
                "--config",
                "{}",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(sam_with_phi)
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        let stderr = std::str::from_utf8(&out.stderr).unwrap();
        assert!(!stderr.contains("PATIENT_HEADER_SECRET_001"));
        assert!(!stderr.contains("PATIENT_QNAME_SECRET_002"));
        assert!(!stderr.contains("ACGTACGT"));
    }

    // Truncated BAM fixture also emits structured record=0 without echoing data
    let trunc = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-stats",
            "--config",
            "{}",
            "--input",
            fixtures_dir().join("truncated.bam").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(trunc.status.code(), Some(2));
    let err = parse_json(std::str::from_utf8(&trunc.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(
        obj.get("kind"),
        Some(&JsonValue::String("truncated_bam_record".to_string()))
    );
    assert_eq!(obj.get("record"), Some(&JsonValue::Int(0)));
}

#[test]
fn vendor_and_describe_support_bam_stats() {
    let desc = moonwater_bin()
        .args(["describe", "moonwater.bam-stats@0.1.0", "--json"])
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
            "moonwater.bam-stats",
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
    assert!(out_dir.join("moonwater-bamio/src/lib.rs").is_file());
    assert!(out_dir.join("moonwater-bam-stats/Cargo.toml").is_file());
    assert!(out_dir.join("moonwater-bam-stats/src/lib.rs").is_file());
}
