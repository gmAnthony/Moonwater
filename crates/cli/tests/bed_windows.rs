//! Native CLI integration tests for `moonwater.bed-windows`:
//! - `moonwater bed-windows` subcommand (`--window-size`, `--step-size`,
//!   `--min-window-size`, `--emit-name`, `--decompress gzip`, `--receipt`,
//!   `--max-input-bytes`, `--max-output-bytes`)
//! - `moonwater run moonwater.bed-windows` + `moonwater describe`
//! - ADR-0008 receipts + `moonwater verify-receipt`
//! - ADR-0010 structured JSON stderr (`invalid_config` exit 3,
//!   `empty_genome` / `invalid_chrom_size` exit 2, `input_too_large` /
//!   `output_too_large` exit 4 with 0 stdout bytes)
//! - `moonwater copy --with-bedio --with-tests` and `moonwater vendor`.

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
        "moonwater-bed-windows-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn bed_windows_subcommand_and_run_execute_all_modes_and_receipts() {
    let fx = repo_root().join("crates/bed-windows/fixtures");
    let genome = fx.join("genome.chrom.sizes");
    let expected_tiling = std::fs::read(fx.join("expected-tiling.bed")).unwrap();
    let expected_sliding = std::fs::read(fx.join("expected-sliding.bed")).unwrap();
    let expected_min = std::fs::read(fx.join("expected-min-window.bed")).unwrap();
    let expected_named = std::fs::read(fx.join("expected-named.bed")).unwrap();

    let tmp = unique_temp_dir("run");
    let receipt_sub = tmp.join("subcommand.receipt.json");
    let out_sub = tmp.join("tiling.bed");

    // 1. Direct `moonwater bed-windows` subcommand + ADR-0008 receipt + offline verify-receipt
    let sub_out = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--input",
            genome.to_str().unwrap(),
            "--output",
            out_sub.to_str().unwrap(),
            "--receipt",
            receipt_sub.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        sub_out.status.success(),
        "{}",
        String::from_utf8_lossy(&sub_out.stderr)
    );
    assert_eq!(std::fs::read(&out_sub).unwrap(), expected_tiling);

    let receipt = parse_json(&std::fs::read_to_string(&receipt_sub).unwrap()).unwrap();
    assert_eq!(
        receipt
            .as_object()
            .unwrap()
            .get("tool")
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.bed-windows")
    );

    let verify_out = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_sub.to_str().unwrap(),
            "--input",
            genome.to_str().unwrap(),
            "--output",
            out_sub.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_out.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_out.stderr)
    );

    // 2. Sliding windows (Approved Decision 1A) via `moonwater bed-windows`
    let sliding_out = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--step-size",
            "25",
            genome.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        sliding_out.status.success(),
        "{}",
        String::from_utf8_lossy(&sliding_out.stderr)
    );
    assert_eq!(sliding_out.stdout, expected_sliding);

    // 3. minWindowSize tail drop via `moonwater bed-windows`
    let min_out = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--min-window-size",
            "40",
            "--input",
            genome.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        min_out.status.success(),
        "{}",
        String::from_utf8_lossy(&min_out.stderr)
    );
    assert_eq!(min_out.stdout, expected_min);

    // 4. BED4 --emit-name via `moonwater bed-windows` AND `moonwater run`
    let named_sub = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--emit-name",
            "--input",
            genome.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        named_sub.status.success(),
        "{}",
        String::from_utf8_lossy(&named_sub.stderr)
    );
    assert_eq!(named_sub.stdout, expected_named);

    let named_run = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-windows",
            "--config",
            r#"{"windowSize":50,"emitName":true}"#,
            "--input",
            genome.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        named_run.status.success(),
        "{}",
        String::from_utf8_lossy(&named_run.stderr)
    );
    assert_eq!(named_run.stdout, expected_named);

    // 5. --decompress gzip using moonwater.bgzf-compress to build an RFC 1952 gzip fixture
    let gz_genome = tmp.join("genome.chrom.sizes.gz");
    let compress_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bgzf-compress",
            "--config",
            r#"{"format":"gzip","compressionLevel":6}"#,
            "--input",
            genome.to_str().unwrap(),
            "--output",
            gz_genome.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        compress_out.status.success(),
        "{}",
        String::from_utf8_lossy(&compress_out.stderr)
    );

    let receipt_gz = tmp.join("gz.receipt.json");
    let gz_out = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--step-size",
            "25",
            "--decompress",
            "gzip",
            "--input",
            gz_genome.to_str().unwrap(),
            "--receipt",
            receipt_gz.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        gz_out.status.success(),
        "{}",
        String::from_utf8_lossy(&gz_out.stderr)
    );
    assert_eq!(gz_out.stdout, expected_sliding);

    let verify_gz = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_gz.to_str().unwrap(),
            "--input",
            gz_genome.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_gz.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_gz.stderr)
    );

    // 6. Compressed input WITHOUT --decompress gzip fails closed (exit 2, compressed_input)
    let raw_gz_err = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--input",
            gz_genome.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(raw_gz_err.status.code(), Some(2));
    assert!(raw_gz_err.stdout.is_empty());
    let err_json = parse_json(std::str::from_utf8(&raw_gz_err.stderr).unwrap()).unwrap();
    let err_obj = err_json.as_object().unwrap();
    assert_eq!(
        err_obj.get("kind").and_then(JsonValue::as_str),
        Some("compressed_input")
    );
    assert_eq!(
        err_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-windows")
    );

    std::fs::remove_dir_all(&tmp).ok();
}

#[test]
fn bed_windows_cli_enforces_error_codes_and_limits_with_zero_stdout() {
    let fx = repo_root().join("crates/bed-windows/fixtures");
    let genome = fx.join("genome.chrom.sizes");
    let empty = fx.join("empty.chrom.sizes");
    let invalid_zero = fx.join("invalid-zero-length.chrom.sizes");

    // 1. Empty genome -> exit 2, empty_genome, 0 stdout bytes
    let empty_out = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--input",
            empty.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(empty_out.status.code(), Some(2));
    assert!(empty_out.stdout.is_empty());
    let empty_err = parse_json(std::str::from_utf8(&empty_out.stderr).unwrap()).unwrap();
    assert_eq!(
        empty_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("empty_genome")
    );

    // 2. Zero-length contig -> exit 2, invalid_chrom_size, line 2, 0 stdout bytes
    let zero_out = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--input",
            invalid_zero.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(zero_out.status.code(), Some(2));
    assert!(zero_out.stdout.is_empty());
    let zero_err = parse_json(std::str::from_utf8(&zero_out.stderr).unwrap()).unwrap();
    let zero_obj = zero_err.as_object().unwrap();
    assert_eq!(
        zero_obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_chrom_size")
    );
    assert_eq!(zero_obj.get("line"), Some(&JsonValue::Int(2)));

    // 3. Invalid config: minWindowSize > windowSize -> exit 3, invalid_config, 0 stdout bytes
    let bad_cfg = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--min-window-size",
            "51",
            "--input",
            genome.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_cfg.status.code(), Some(3));
    assert!(bad_cfg.stdout.is_empty());
    let bad_cfg_err = parse_json(std::str::from_utf8(&bad_cfg.stderr).unwrap()).unwrap();
    assert_eq!(
        bad_cfg_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("invalid_config")
    );

    // 4. Invalid config via `moonwater run` unknown key -> exit 3
    let unknown_key = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-windows",
            "--config",
            r#"{"windowSize":50,"extra":1}"#,
            "--input",
            genome.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(unknown_key.status.code(), Some(3));
    assert!(unknown_key.stdout.is_empty());

    // 5. Execution limit: --max-input-bytes exceeded -> exit 4, input_too_large, 0 stdout bytes
    let in_lim = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--max-input-bytes",
            "10",
            "--input",
            genome.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(in_lim.status.code(), Some(4));
    assert!(in_lim.stdout.is_empty());
    let in_err = parse_json(std::str::from_utf8(&in_lim.stderr).unwrap()).unwrap();
    let in_obj = in_err.as_object().unwrap();
    assert_eq!(
        in_obj.get("kind").and_then(JsonValue::as_str),
        Some("input_too_large")
    );
    assert!(in_obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 6. Execution limit: --max-output-bytes exceeded -> exit 4, output_too_large, 0 stdout bytes
    let out_lim = moonwater_bin()
        .args([
            "bed-windows",
            "--window-size",
            "50",
            "--max-output-bytes",
            "20",
            "--input",
            genome.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out_lim.status.code(), Some(4));
    assert!(out_lim.stdout.is_empty());
    let out_err = parse_json(std::str::from_utf8(&out_lim.stderr).unwrap()).unwrap();
    let out_obj = out_err.as_object().unwrap();
    assert_eq!(
        out_obj.get("kind").and_then(JsonValue::as_str),
        Some("output_too_large")
    );
    assert!(out_obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 7. Stdin piping works cleanly with `moonwater bed-windows`
    let mut child = moonwater_bin()
        .args(["bed-windows", "--window-size", "25"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"chr1\t40\n")
            .unwrap();
    }
    let stdin_out = child.wait_with_output().unwrap();
    assert!(stdin_out.status.success());
    assert_eq!(stdin_out.stdout, b"chr1\t0\t25\nchr1\t25\t40\n");
}

#[test]
fn bed_windows_describe_copy_and_vendor_work_offline() {
    // 1. `moonwater describe moonwater.bed-windows --json`
    let desc = moonwater_bin()
        .args(["describe", "moonwater.bed-windows", "--json"])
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
            .and_then(|t| t.get("ref"))
            .and_then(JsonValue::as_object)
            .and_then(|r| r.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.bed-windows")
    );

    // 2. `moonwater copy moonwater.bed-windows --to <dir> --with-bedio --with-tests`
    let tmp_copy = unique_temp_dir("copy");
    let copy_out = moonwater_bin()
        .args([
            "copy",
            "moonwater.bed-windows",
            "--to",
            tmp_copy.to_str().unwrap(),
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
    assert!(tmp_copy.join("bed_windows.rs").is_file());
    assert!(tmp_copy.join("tests/bed_windows_conformance.rs").is_file());
    assert!(tmp_copy.join("bedio/src/lib.rs").is_file());

    // 3. `moonwater vendor moonwater.bed-windows --out <dir>`
    let tmp_vendor = unique_temp_dir("vendor");
    let vendor_out = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bed-windows",
            "--out",
            tmp_vendor.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        vendor_out.status.success(),
        "{}",
        String::from_utf8_lossy(&vendor_out.stderr)
    );
    let vendor_json = parse_json(std::str::from_utf8(&vendor_out.stdout).unwrap()).unwrap();
    assert_eq!(
        vendor_json.as_object().unwrap().get("externalDependencies"),
        Some(&JsonValue::Int(0))
    );
    assert!(tmp_vendor
        .join("moonwater-bed-windows/Cargo.toml")
        .is_file());
    assert!(tmp_vendor
        .join("moonwater-bed-windows/src/lib.rs")
        .is_file());
    assert!(tmp_vendor.join("moonwater-bedio/Cargo.toml").is_file());

    std::fs::remove_dir_all(&tmp_copy).ok();
    std::fs::remove_dir_all(&tmp_vendor).ok();
}
