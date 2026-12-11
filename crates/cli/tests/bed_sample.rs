//! Native CLI integration tests for `moonwater.bed-sample`:
//! `moonwater run`, `moonwater describe`, ADR-0008 receipts + `verify-receipt`,
//! ADR-0010 structured errors (`insufficient_records` with `tool` + `hint`,
//! `invalid_config` exit 3, malformed BED even with `sampleSize: 0`),
//! `moonwater copy --with-bedio --with-tests`, and `moonwater vendor`.

#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;
use std::process::Command;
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
        "moonwater-bed-sample-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn bed_sample_cli_executes_modes_receipt_and_error_contracts() {
    let fx = repo_root().join("crates/bed-sample/fixtures");
    let probes = fx.join("probes.bed");
    let malformed = fx.join("malformed.bed");
    let expected_input = std::fs::read(fx.join("expected-input-order.bed")).unwrap();
    let expected_shuffled = std::fs::read(fx.join("expected-shuffled.bed")).unwrap();
    let expected_keep_all = std::fs::read(fx.join("expected-keep-all.bed")).unwrap();

    let tmp = unique_temp_dir("run");
    let receipt_path = tmp.join("bed-sample.receipt.json");
    let out_path = tmp.join("sampled.bed");

    // 1. Input order + ADR-0008 receipt + offline verify-receipt
    let run_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-sample",
            "--config",
            r#"{"order":"input","sampleSize":4,"seed":42,"whenFewer":"keep_all"}"#,
            "--input",
            probes.to_str().unwrap(),
            "--output",
            out_path.to_str().unwrap(),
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
    assert_eq!(std::fs::read(&out_path).unwrap(), expected_input);

    let receipt = parse_json(&std::fs::read_to_string(&receipt_path).unwrap()).unwrap();
    assert_eq!(
        receipt
            .as_object()
            .unwrap()
            .get("tool")
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.bed-sample")
    );

    let verify_out = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input",
            probes.to_str().unwrap(),
            "--output",
            out_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_out.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_out.stderr)
    );

    // 2. Shuffled order
    let shuf_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-sample",
            "--config",
            r#"{"order":"shuffled","sampleSize":4,"seed":42}"#,
            "--input",
            probes.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(shuf_out.status.success());
    assert_eq!(shuf_out.stdout, expected_shuffled);

    // 3. whenFewer = keep_all
    let keep_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-sample",
            "--config",
            r#"{"sampleSize":20,"seed":42,"whenFewer":"keep_all"}"#,
            "--input",
            probes.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(keep_out.status.success());
    assert_eq!(keep_out.stdout, expected_keep_all);

    // 4. whenFewer = reject -> exit 2, 0 stdout bytes, insufficient_records + tool + hint
    let rej_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-sample",
            "--config",
            r#"{"sampleSize":20,"seed":42,"whenFewer":"reject"}"#,
            "--input",
            probes.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(rej_out.status.code(), Some(2));
    assert!(rej_out.stdout.is_empty());
    let rej_err = parse_json(std::str::from_utf8(&rej_out.stderr).unwrap()).unwrap();
    let rej_obj = rej_err.as_object().unwrap();
    assert_eq!(
        rej_obj.get("kind").and_then(JsonValue::as_str),
        Some("insufficient_records")
    );
    assert_eq!(
        rej_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-sample")
    );
    assert!(rej_obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 5. Malformed BED rejected even when sampleSize = 0
    let bad_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-sample",
            "--config",
            r#"{"sampleSize":0,"seed":42}"#,
            "--input",
            malformed.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_out.status.code(), Some(2));
    assert!(bad_out.stdout.is_empty());

    // 6. Missing required seed -> exit 3 (invalid_config)
    let cfg_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-sample",
            "--config",
            r#"{"sampleSize":4}"#,
            "--input",
            probes.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(cfg_out.status.code(), Some(3));
    assert!(cfg_out.stdout.is_empty());

    // 7. Unknown config key -> exit 3 (invalid_config)
    let unk_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-sample",
            "--config",
            r#"{"sampleSize":4,"seed":42,"extra":1}"#,
            "--input",
            probes.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(unk_out.status.code(), Some(3));

    // 8. `moonwater copy` and `moonwater vendor`
    let copy_dir = tmp.join("copied");
    let copy_out = moonwater_bin()
        .args([
            "copy",
            "moonwater.bed-sample",
            "--to",
            copy_dir.to_str().unwrap(),
            "--with-bedio",
            "--with-tests",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        copy_out.status.success(),
        "{}",
        String::from_utf8_lossy(&copy_out.stderr)
    );
    assert!(copy_dir.join("bed_sample.rs").is_file());
    assert!(copy_dir.join("tests/bed_sample_conformance.rs").is_file());
    assert!(copy_dir.join("bedio/Cargo.toml").is_file());

    let vendor_dir = tmp.join("vendored");
    let vendor_out = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bed-sample",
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
    assert!(vendor_dir.join("moonwater-bed-sample/Cargo.toml").is_file());
    assert!(vendor_dir.join("moonwater-bed-sample/src/lib.rs").is_file());
    assert!(vendor_dir.join("moonwater-bedio/Cargo.toml").is_file());

    let _ = std::fs::remove_dir_all(&tmp);
}
