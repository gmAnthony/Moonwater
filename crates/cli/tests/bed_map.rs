//! Native CLI integration tests for `moonwater.bed-map`: multi-input
//! `--input-port targets=... --input-port values=...`, ADR-0008 receipts,
//! ADR-0010 `tool`/`port`/`line`/`record`/`hint` error contracts, PHI safety,
//! and `moonwater vendor` / `moonwater copy`.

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
        "moonwater-bed-map-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn bed_map_cli_executes_operations_receipt_and_error_contracts() {
    let fx = repo_root().join("crates/bed-map/fixtures");
    let targets = fx.join("targets.bed");
    let values = fx.join("values.bed");
    let expected_mean = std::fs::read(fx.join("expected-mean.bed")).unwrap();
    let expected_thresh = std::fs::read(fx.join("expected-threshold-call-drop-empty.bed")).unwrap();
    let expected_count = std::fs::read(fx.join("expected-count.bed")).unwrap();

    let tmp = unique_temp_dir("cli");
    let receipt_path = tmp.join("bed-map.receipt.json");

    // 1. Default mean + ADR-0008 multi-input receipt
    let out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-map",
            "--config",
            "{}",
            "--input-port",
            &format!("targets={}", targets.display()),
            "--input-port",
            &format!("values={}", values.display()),
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, expected_mean);

    let receipt_text = std::fs::read_to_string(&receipt_path).unwrap();
    let receipt = parse_json(&receipt_text).unwrap();
    let obj = receipt.as_object().unwrap();
    assert_eq!(
        obj.get("tool")
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.bed-map")
    );
    let inputs = obj.get("inputs").and_then(JsonValue::as_object).unwrap();
    assert!(inputs.contains_key("targets"));
    assert!(inputs.contains_key("values"));

    // 2. threshold_call + dropEmpty=true
    let thresh_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-map",
            "--config",
            r#"{"operation":"threshold_call","callThreshold":"0.5","dropEmpty":true}"#,
            "--input-port",
            &format!("targets={}", targets.display()),
            "--input-port",
            &format!("values={}", values.display()),
        ])
        .output()
        .unwrap();
    assert!(thresh_out.status.success());
    assert_eq!(thresh_out.stdout, expected_thresh);

    // 3. count
    let count_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-map",
            "--config",
            r#"{"operation":"count"}"#,
            "--input-port",
            &format!("targets={}", targets.display()),
            "--input-port",
            &format!("values={}", values.display()),
        ])
        .output()
        .unwrap();
    assert!(count_out.status.success());
    assert_eq!(count_out.stdout, expected_count);

    // 4. ADR-0010 chrom_naming_mismatch includes tool + hint, 0 stdout bytes
    let mm_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-map",
            "--config",
            "{}",
            "--input-port",
            &format!("targets={}", fx.join("targets-no-chr.bed").display()),
            "--input-port",
            &format!("values={}", values.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(mm_out.status.code(), Some(2));
    assert!(mm_out.stdout.is_empty());
    let mm_err = parse_json(std::str::from_utf8(&mm_out.stderr).unwrap()).unwrap();
    let mm_obj = mm_err.as_object().unwrap();
    assert_eq!(
        mm_obj.get("kind").and_then(JsonValue::as_str),
        Some("chrom_naming_mismatch")
    );
    assert_eq!(
        mm_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-map")
    );
    assert!(mm_obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 5. ADR-0010 invalid_numeric_value includes port=values, line, record, and omits raw payload (PHI-safe)
    let bad_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-map",
            "--config",
            "{}",
            "--input-port",
            &format!("targets={}", targets.display()),
            "--input-port",
            &format!("values={}", fx.join("malformed-value.bed").display()),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_out.status.code(), Some(2));
    assert!(bad_out.stdout.is_empty());
    let bad_stderr = std::str::from_utf8(&bad_out.stderr).unwrap();
    assert!(!bad_stderr.contains("not_a_number"));
    let bad_err = parse_json(bad_stderr).unwrap();
    let bad_obj = bad_err.as_object().unwrap();
    assert_eq!(
        bad_obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_numeric_value")
    );
    assert_eq!(
        bad_obj.get("port").and_then(JsonValue::as_str),
        Some("values")
    );
    assert_eq!(bad_obj.get("line"), Some(&JsonValue::Int(2)));
    assert_eq!(bad_obj.get("record"), Some(&JsonValue::Int(1)));

    // 6. Single-input invocation fails with exit 3 (invalid_usage)
    let single_out = moonwater_bin()
        .args(["run", "moonwater.bed-map", "--config", "{}"])
        .output()
        .unwrap();
    assert_eq!(single_out.status.code(), Some(3));

    // 7. `moonwater vendor moonwater.bed-map` emits standalone zero-external-dep path crates
    let vendor_dir = tmp.join("vendored");
    let vendor_out = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bed-map",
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
    assert!(vendor_dir.join("moonwater-bed-map/Cargo.toml").is_file());
    assert!(vendor_dir.join("moonwater-bed-map/src/lib.rs").is_file());
    assert!(vendor_dir.join("moonwater-bedio/Cargo.toml").is_file());

    let _ = std::fs::remove_dir_all(&tmp);
}
