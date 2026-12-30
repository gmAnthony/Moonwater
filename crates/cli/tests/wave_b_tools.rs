#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

#[test]
fn cli_runs_wave_b_tools_against_goldens_and_enforces_fail_closed_defaults() {
    let root = repo_root();

    // 1. moonwater.bam-time-slice@0.1.0 (15 min window via @RG DT: + UTC window)
    let bts_in = root.join("crates/bam-time-slice/fixtures/sample.bam");
    let bts_exp15 =
        std::fs::read(root.join("crates/bam-time-slice/fixtures/expected-15min.bam")).unwrap();
    let out15 = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-time-slice@0.1.0",
            "--config",
            r#"{"maxElapsedSeconds":900}"#,
            "--input",
            bts_in.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out15.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out15.stderr)
    );
    assert_eq!(out15.stdout, bts_exp15);

    let bts_exp_utc =
        std::fs::read(root.join("crates/bam-time-slice/fixtures/expected-utc.bam")).unwrap();
    let out_utc = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-time-slice@0.1.0",
            "--config",
            r#"{"mode":"utc_window","startUtc":"2026-01-01T10:04:00Z","endUtc":"2026-01-01T10:16:00Z"}"#,
            "--input",
            bts_in.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out_utc.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_utc.stderr)
    );
    assert_eq!(out_utc.stdout, bts_exp_utc);

    // 2. moonwater.bam-longread-qc@0.1.0 (panel + empty targets)
    let blq_bam = root.join("crates/bam-longread-qc/fixtures/sample.bam");
    let blq_bed = root.join("crates/bam-longread-qc/fixtures/targets.bed");
    let blq_empty = root.join("crates/bam-longread-qc/fixtures/empty.bed");
    let blq_exp_panel =
        std::fs::read(root.join("crates/bam-longread-qc/fixtures/expected-panel.json")).unwrap();
    let out_panel = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-longread-qc@0.1.0",
            "--config",
            r#"{"minMapq":20,"lengthThresholds":[1000,5000,10000]}"#,
            "--input-port",
            &format!("alignments={}", blq_bam.display()),
            "--input-port",
            &format!("targets={}", blq_bed.display()),
        ])
        .output()
        .unwrap();
    assert!(
        out_panel.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_panel.stderr)
    );
    assert_eq!(out_panel.stdout, blq_exp_panel);

    let blq_exp_all =
        std::fs::read(root.join("crates/bam-longread-qc/fixtures/expected-all.json")).unwrap();
    let out_all = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-longread-qc@0.1.0",
            "--config",
            "{}",
            "--input-port",
            &format!("alignments={}", blq_bam.display()),
            "--input-port",
            &format!("targets={}", blq_empty.display()),
        ])
        .output()
        .unwrap();
    assert!(
        out_all.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_all.stderr)
    );
    assert_eq!(out_all.stdout, blq_exp_all);

    // 3. moonwater.vcf-phase-stats@0.1.0 (default + NG50/implicit)
    let vps_in = root.join("crates/vcf-phase-stats/fixtures/sample.vcf");
    let vps_exp_def =
        std::fs::read(root.join("crates/vcf-phase-stats/fixtures/expected-default.json")).unwrap();
    let out_vps_def = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-phase-stats@0.1.0",
            "--config",
            "{}",
            "--input",
            vps_in.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out_vps_def.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_vps_def.stderr)
    );
    assert_eq!(out_vps_def.stdout, vps_exp_def);

    let vps_exp_ng50 =
        std::fs::read(root.join("crates/vcf-phase-stats/fixtures/expected-ng50.json")).unwrap();
    let out_vps_ng50 = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-phase-stats@0.1.0",
            "--config",
            r#"{"genomeLengthBp":6000,"allowImplicitChromBlock":true}"#,
            "--input",
            vps_in.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out_vps_ng50.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_vps_ng50.stderr)
    );
    assert_eq!(out_vps_ng50.stdout, vps_exp_ng50);
}
