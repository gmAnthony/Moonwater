//! Native CLI integration tests for `moonwater.bed-nuc`:
//! - `moonwater bed-nuc` subcommand (`--intervals`, `--reference`, `--gc-denominator`,
//!   `--chrom-mismatch-policy`, `--decompress gzip`, `--receipt`, `--max-input-bytes`,
//!   `--max-output-bytes`)
//! - `moonwater run moonwater.bed-nuc` multi-port execution + ADR-0008 receipt verification
//! - ADR-0010 structured JSON stderr with `tool`/`port`/`line`/`record`/`hint` and 0 stdout bytes
//! - `moonwater vendor moonwater.bed-nuc` offline source vendoring

#![cfg(not(target_arch = "wasm32"))]

use std::io::Write;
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
        "moonwater-bed-nuc-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn bed_nuc_cli_subcommand_run_receipt_decompress_limits_and_vendor() {
    let fx = repo_root().join("crates/bed-nuc/fixtures");
    let intervals = fx.join("intervals.bed");
    let reference = fx.join("reference.fa");
    let expected_total = std::fs::read(fx.join("expected-total.bed")).unwrap();
    let expected_acgt = std::fs::read(fx.join("expected-acgt.bed")).unwrap();

    let tmp = unique_temp_dir("cli");
    let receipt_run = tmp.join("bed-nuc-run.receipt.json");
    let receipt_sub = tmp.join("bed-nuc-sub.receipt.json");
    let receipt_gz = tmp.join("bed-nuc-gz.receipt.json");

    // 1. Unified `moonwater run moonwater.bed-nuc` (default total) + ADR-0008 receipt + verify-receipt
    let run_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-nuc",
            "--config",
            "{}",
            "--input-port",
            &format!("intervals={}", intervals.display()),
            "--input-port",
            &format!("reference={}", reference.display()),
            "--receipt",
            receipt_run.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "{}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert_eq!(run_out.stdout, expected_total);

    let receipt = parse_json(&std::fs::read_to_string(&receipt_run).unwrap()).unwrap();
    let obj = receipt.as_object().unwrap();
    assert_eq!(
        obj.get("tool")
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.bed-nuc")
    );
    let inputs = obj.get("inputs").and_then(JsonValue::as_object).unwrap();
    assert!(inputs.contains_key("intervals"));
    assert!(inputs.contains_key("reference"));

    let verify_run = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_run.to_str().unwrap(),
            "--input-port",
            &format!("intervals={}", intervals.display()),
            "--input-port",
            &format!("reference={}", reference.display()),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_run.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_run.stderr)
    );

    // 2. Direct `moonwater bed-nuc` subcommand with `--gc-denominator acgt` + `--receipt`
    let sub_out = moonwater_bin()
        .args([
            "bed-nuc",
            "--intervals",
            intervals.to_str().unwrap(),
            "--reference",
            reference.to_str().unwrap(),
            "--gc-denominator",
            "acgt",
            "--chrom-mismatch-policy",
            "reject",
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
    assert_eq!(sub_out.stdout, expected_acgt);

    let verify_sub = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_sub.to_str().unwrap(),
            "--input-port",
            &format!("intervals={}", intervals.display()),
            "--input-port",
            &format!("reference={}", reference.display()),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_sub.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_sub.stderr)
    );

    // 3. `moonwater bed-nuc --decompress gzip` with BGZF-compressed reference.fa.gz + plain intervals.bed + receipt verification
    let ref_gz_path = tmp.join("reference.fa.gz");
    let mut bgzf_child = moonwater_bin()
        .args([
            "run",
            "moonwater.bgzf-compress",
            "--config",
            "{}",
            "--output",
            ref_gz_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    bgzf_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&std::fs::read(&reference).unwrap())
        .unwrap();
    let bgzf_out = bgzf_child.wait_with_output().unwrap();
    assert!(
        bgzf_out.status.success(),
        "{}",
        String::from_utf8_lossy(&bgzf_out.stderr)
    );

    // Without --decompress gzip, compressed FASTA fails closed with compressed_input (exit 2)
    let no_decomp = moonwater_bin()
        .args([
            "bed-nuc",
            "--intervals",
            intervals.to_str().unwrap(),
            "--reference",
            ref_gz_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(no_decomp.status.code(), Some(2));
    assert!(no_decomp.stdout.is_empty());
    let no_decomp_err = parse_json(std::str::from_utf8(&no_decomp.stderr).unwrap()).unwrap();
    assert_eq!(
        no_decomp_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("compressed_input")
    );

    // With --decompress gzip, succeeds identically and verifies via `verify-receipt`
    let gz_out = moonwater_bin()
        .args([
            "bed-nuc",
            "--intervals",
            intervals.to_str().unwrap(),
            "--reference",
            ref_gz_path.to_str().unwrap(),
            "--decompress",
            "gzip",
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
    assert_eq!(gz_out.stdout, expected_total);

    let verify_gz = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_gz.to_str().unwrap(),
            "--input-port",
            &format!("intervals={}", intervals.display()),
            "--input-port",
            &format!("reference={}", ref_gz_path.display()),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_gz.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_gz.stderr)
    );

    // 4. ADR-0010 chrom_naming_mismatch: exit 2, 0 stdout bytes, tool + hint present
    let mm_out = moonwater_bin()
        .args([
            "bed-nuc",
            "--intervals",
            fx.join("intervals-no-chr.bed").to_str().unwrap(),
            "--reference",
            reference.to_str().unwrap(),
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
        Some("moonwater.bed-nuc")
    );
    assert!(mm_obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 5. ADR-0010 out_of_bounds on row 2: exit 2, 0 stdout bytes, port=intervals, line=2, record=1
    let oob_out = moonwater_bin()
        .args([
            "bed-nuc",
            "--intervals",
            fx.join("intervals-out-of-bounds.bed").to_str().unwrap(),
            "--reference",
            reference.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(oob_out.status.code(), Some(2));
    assert!(oob_out.stdout.is_empty());
    let oob_err = parse_json(std::str::from_utf8(&oob_out.stderr).unwrap()).unwrap();
    let oob_obj = oob_err.as_object().unwrap();
    assert_eq!(
        oob_obj.get("kind").and_then(JsonValue::as_str),
        Some("out_of_bounds")
    );
    assert_eq!(
        oob_obj.get("port").and_then(JsonValue::as_str),
        Some("intervals")
    );
    assert_eq!(oob_obj.get("line"), Some(&JsonValue::Int(2)));
    assert_eq!(oob_obj.get("record"), Some(&JsonValue::Int(1)));

    // 6. ADR-0010 unknown_chrom on row 2: exit 2, 0 stdout bytes, port=intervals, line=2, record=1
    let unk_out = moonwater_bin()
        .args([
            "bed-nuc",
            "--intervals",
            fx.join("intervals-missing-chrom.bed").to_str().unwrap(),
            "--reference",
            reference.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(unk_out.status.code(), Some(2));
    assert!(unk_out.stdout.is_empty());
    let unk_err = parse_json(std::str::from_utf8(&unk_out.stderr).unwrap()).unwrap();
    let unk_obj = unk_err.as_object().unwrap();
    assert_eq!(
        unk_obj.get("kind").and_then(JsonValue::as_str),
        Some("unknown_chrom")
    );
    assert_eq!(
        unk_obj.get("port").and_then(JsonValue::as_str),
        Some("intervals")
    );
    assert_eq!(unk_obj.get("line"), Some(&JsonValue::Int(2)));
    assert_eq!(unk_obj.get("record"), Some(&JsonValue::Int(1)));

    // 7. Execution limits: --max-input-bytes and --max-output-bytes return exit 4 + 0 stdout bytes
    let lim_in = moonwater_bin()
        .args([
            "bed-nuc",
            "--intervals",
            intervals.to_str().unwrap(),
            "--reference",
            reference.to_str().unwrap(),
            "--max-input-bytes",
            "20",
        ])
        .output()
        .unwrap();
    assert_eq!(lim_in.status.code(), Some(4));
    assert!(lim_in.stdout.is_empty());
    let lim_in_err = parse_json(std::str::from_utf8(&lim_in.stderr).unwrap()).unwrap();
    assert_eq!(
        lim_in_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("input_too_large")
    );

    let lim_out = moonwater_bin()
        .args([
            "bed-nuc",
            "--intervals",
            intervals.to_str().unwrap(),
            "--reference",
            reference.to_str().unwrap(),
            "--max-output-bytes",
            "50",
        ])
        .output()
        .unwrap();
    assert_eq!(lim_out.status.code(), Some(4));
    assert!(lim_out.stdout.is_empty());
    let lim_out_err = parse_json(std::str::from_utf8(&lim_out.stderr).unwrap()).unwrap();
    assert_eq!(
        lim_out_err
            .as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("output_too_large")
    );

    // 8. Single-input `run` invocation fails with exit 3 (invalid_usage)
    let single_out = moonwater_bin()
        .args(["run", "moonwater.bed-nuc", "--config", "{}"])
        .output()
        .unwrap();
    assert_eq!(single_out.status.code(), Some(3));

    // 9. `moonwater vendor moonwater.bed-nuc` emits standalone zero-external-dep path crates
    let vendor_dir = tmp.join("vendored");
    let vendor_out = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bed-nuc",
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
    assert!(vendor_dir.join("moonwater-bed-nuc/Cargo.toml").is_file());
    assert!(vendor_dir.join("moonwater-bed-nuc/src/lib.rs").is_file());
    assert!(vendor_dir.join("moonwater-bedio/Cargo.toml").is_file());
    assert!(vendor_dir.join("moonwater-seqio/Cargo.toml").is_file());

    let _ = std::fs::remove_dir_all(&tmp);
}
