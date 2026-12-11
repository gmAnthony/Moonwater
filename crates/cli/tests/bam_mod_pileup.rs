//! Native end-to-end CLI integration tests for `moonwater.bam-mod-pileup` (ADR-0012 Option 2A),
//! including provenance receipts, bomb limits, PHI-safe diagnostics, vendoring, and direct
//! composition into `moonwater.bed-map`.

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
            "moonwater-bam-mod-pileup-{label}-{}-{stamp}",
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
        .join("bam-mod-pileup")
        .join("fixtures")
}

#[test]
fn run_bam_mod_pileup_matches_goldens_and_supports_receipts() {
    let fx = fixtures_dir();
    let sample_bam = fx.join("sample-mods.bam");
    let expected_5mc = std::fs::read_to_string(fx.join("expected-5mc.bed")).unwrap();
    let expected_5mc_5hmc = std::fs::read_to_string(fx.join("expected-5mc-5hmc.bed")).unwrap();
    let expected_hc = std::fs::read_to_string(fx.join("expected-high-conf.bed")).unwrap();

    let tmp = TempDir::new("receipt");
    let out_path = tmp.path().join("pileup.bed");
    let receipt_path = tmp.path().join("receipt.json");

    // 1. Run default 5mC with --receipt and requireBgzfEof=true
    let run_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-mod-pileup",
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
    assert_eq!(std::fs::read_to_string(&out_path).unwrap(), expected_5mc);

    // 2. Verify receipt offline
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

    // 3. Combined 5mC + 5hmC and high-confidence configs
    for (cfg, expected) in [
        (r#"{"modCodes":["m","h"]}"#, expected_5mc_5hmc),
        (
            r#"{"minModProbByte":192,"maxUnmodProbByte":63}"#,
            expected_hc,
        ),
    ] {
        let out = moonwater_bin()
            .args([
                "run",
                "moonwater.bam-mod-pileup",
                "--config",
                cfg,
                "--input",
                sample_bam.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "cfg={cfg}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::str::from_utf8(&out.stdout).unwrap(), expected);
    }

    // 4. no-mods.bam emits 0 bytes with exit 0
    let no_mods = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-mod-pileup",
            "--config",
            "{}",
            "--input",
            fx.join("no-mods.bam").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(no_mods.status.success());
    assert!(no_mods.stdout.is_empty());
}

#[test]
fn composes_directly_into_bed_map_threshold_call() {
    let fx = fixtures_dir();
    let tmp = TempDir::new("compose");
    let pileup_bed = tmp.path().join("pileup.bed");
    let targets_bed = tmp.path().join("targets.bed");

    // Step 1: Run bam-mod-pileup
    let pileup_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-mod-pileup",
            "--config",
            r#"{"base":"C","modCodes":["m","h"]}"#,
            "--input",
            fx.join("sample-mods.bam").to_str().unwrap(),
            "--output",
            pileup_bed.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        pileup_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pileup_out.stderr)
    );

    // Step 2: Pipe pileup directly into moonwater.bed-map (valueColumn=4, threshold_call, callThreshold="0.5")
    std::fs::write(
        &targets_bed,
        "chr1\t10\t16\twin_high\nchr1\t18\t21\twin_low\nchr2\t0\t3\twin_empty\n",
    )
    .unwrap();

    let map_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-map",
            "--config",
            r#"{"operation":"threshold_call","valueColumn":4,"callThreshold":"0.5","dropEmpty":true}"#,
            "--input-port",
            &format!("targets={}", targets_bed.display()),
            "--input-port",
            &format!("values={}", pileup_bed.display()),
        ])
        .output()
        .unwrap();
    assert!(
        map_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&map_out.stderr)
    );
    // win_high [10,16): sites at 10(1.0), 11(0.5), 14(1.0), 15(0.5) -> mean 0.75 >= 0.5 -> 1
    // win_low  [18,21): sites at 19(0.0), 20(0.0) -> mean 0.0 < 0.5 -> 0
    // win_empty [0,3): dropped because dropEmpty=true
    assert_eq!(
        std::str::from_utf8(&map_out.stdout).unwrap(),
        "chr1\t10\t16\twin_high\t1\nchr1\t18\t21\twin_low\t0\n"
    );
}

#[test]
fn enforces_bomb_limit_decompress_guard_and_phi_safe_errors() {
    let fx = fixtures_dir();

    // 1. --max-decompressed-bytes rejects sample-mods.bam with exit 4 (decompressed_too_large)
    let bomb = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-mod-pileup",
            "--config",
            "{}",
            "--max-decompressed-bytes",
            "32",
            "--input",
            fx.join("sample-mods.bam").to_str().unwrap(),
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

    // 2. Combining --decompress gzip with moonwater.bam-mod-pileup rejected with exit 3
    let bad_decomp = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-mod-pileup",
            "--config",
            "{}",
            "--decompress",
            "gzip",
            "--input",
            fx.join("sample-mods.bam").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_decomp.status.code(), Some(3));
    let err = parse_json(std::str::from_utf8(&bad_decomp.stderr).unwrap()).unwrap();
    assert_eq!(
        err.as_object().unwrap().get("kind"),
        Some(&JsonValue::String("invalid_config".to_string()))
    );

    // 3. bad-mm.bam emits invalid_mod_tag (exit 2) without leaking PHI read name/seq
    for format in ["json", "text"] {
        let bad_mm = moonwater_bin()
            .args([
                "--error-format",
                format,
                "run",
                "moonwater.bam-mod-pileup",
                "--config",
                "{}",
                "--input",
                fx.join("bad-mm.bam").to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(bad_mm.status.code(), Some(2));
        let stderr = std::str::from_utf8(&bad_mm.stderr).unwrap();
        assert!(!stderr.contains("PATIENT_SECRET_QNAME_001"));
        assert!(!stderr.contains("CGATCGAT"));
        assert!(!stderr.contains("C+m.,0,0"));
        if format == "json" {
            let parsed = parse_json(stderr).unwrap();
            let o = parsed.as_object().unwrap();
            assert_eq!(
                o.get("kind"),
                Some(&JsonValue::String("invalid_mod_tag".to_string()))
            );
            assert_eq!(o.get("record"), Some(&JsonValue::Int(0)));
        }
    }

    // 4. Plain-text SAM on stdin fails closed with invalid_bam_magic (exit 2)
    let mut child = moonwater_bin()
        .args(["run", "moonwater.bam-mod-pileup", "--config", "{}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(std::fs::read(fx.join("not-a-bam.sam")).unwrap().as_slice())
        .unwrap();
    let sam_out = child.wait_with_output().unwrap();
    assert_eq!(sam_out.status.code(), Some(2));
    let err = parse_json(std::str::from_utf8(&sam_out.stderr).unwrap()).unwrap();
    assert_eq!(
        err.as_object().unwrap().get("kind"),
        Some(&JsonValue::String("invalid_bam_magic".to_string()))
    );
}
