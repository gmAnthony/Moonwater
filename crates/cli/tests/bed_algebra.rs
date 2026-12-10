//! Native CLI integration tests for `moonwater.bed-complement` and
//! `moonwater.bed-slop`: multi-input `--input-port`, ADR-0008 receipts,
//! ADR-0010 `tool`/`port`/`hint` error contracts, and `moonwater copy --with-bedio`.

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
        "moonwater-bed-algebra-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn bed_complement_cli_executes_modes_receipt_and_error_contracts() {
    let fx = repo_root().join("crates/bed-complement/fixtures");
    let intervals = fx.join("intervals.bed");
    let genome = fx.join("genome.chrom.sizes");
    let expected_genome = std::fs::read(fx.join("expected-genome-order.bed")).unwrap();
    let expected_lex = std::fs::read(fx.join("expected-lexicographic.bed")).unwrap();

    let tmp = unique_temp_dir("complement");
    let receipt_path = tmp.join("complement.receipt.json");

    // 1. Genome order + ADR-0008 multi-input receipt
    let out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-complement",
            "--config",
            r#"{"chromMismatchPolicy":"reject","chromOrder":"genome"}"#,
            "--input-port",
            &format!("intervals={}", intervals.display()),
            "--input-port",
            &format!("genome={}", genome.display()),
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
    assert_eq!(out.stdout, expected_genome);

    let receipt_text = std::fs::read_to_string(&receipt_path).unwrap();
    let receipt = parse_json(&receipt_text).unwrap();
    let obj = receipt.as_object().unwrap();
    assert_eq!(
        obj.get("tool")
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.bed-complement")
    );
    let inputs = obj.get("inputs").and_then(JsonValue::as_object).unwrap();
    assert!(inputs.contains_key("intervals"));
    assert!(inputs.contains_key("genome"));

    // 2. Lexicographic order
    let lex_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-complement",
            "--config",
            r#"{"chromOrder":"lexicographic"}"#,
            "--input-port",
            &format!("intervals={}", intervals.display()),
            "--input-port",
            &format!("genome={}", genome.display()),
        ])
        .output()
        .unwrap();
    assert!(lex_out.status.success());
    assert_eq!(lex_out.stdout, expected_lex);

    // 3. ADR-0010 chrom_naming_mismatch includes tool + hint
    let mm_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-complement",
            "--config",
            "{}",
            "--input-port",
            &format!("intervals={}", fx.join("mismatch-intervals.bed").display()),
            "--input-port",
            &format!("genome={}", genome.display()),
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
        Some("moonwater.bed-complement")
    );
    assert!(mm_obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 4. ADR-0010 coordinate_out_of_bounds includes tool + port=intervals + line + record
    let oob_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-complement",
            "--config",
            "{}",
            "--input-port",
            &format!("intervals={}", fx.join("oob-intervals.bed").display()),
            "--input-port",
            &format!("genome={}", genome.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(oob_out.status.code(), Some(2));
    let oob_err = parse_json(std::str::from_utf8(&oob_out.stderr).unwrap()).unwrap();
    let oob_obj = oob_err.as_object().unwrap();
    assert_eq!(
        oob_obj.get("kind").and_then(JsonValue::as_str),
        Some("coordinate_out_of_bounds")
    );
    assert_eq!(
        oob_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-complement")
    );
    assert_eq!(
        oob_obj.get("port").and_then(JsonValue::as_str),
        Some("intervals")
    );
    assert_eq!(oob_obj.get("line"), Some(&JsonValue::Int(1)));
    assert_eq!(oob_obj.get("record"), Some(&JsonValue::Int(0)));

    // 5. Genome error includes port=genome
    let bad_genome = tmp.join("bad.chrom.sizes");
    std::fs::write(&bad_genome, b"chr1\t0\n").unwrap();
    let bad_g_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-complement",
            "--config",
            "{}",
            "--input-port",
            &format!("intervals={}", intervals.display()),
            "--input-port",
            &format!("genome={}", bad_genome.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_g_out.status.code(), Some(2));
    let bad_g_err = parse_json(std::str::from_utf8(&bad_g_out.stderr).unwrap()).unwrap();
    let bad_g_obj = bad_g_err.as_object().unwrap();
    assert_eq!(
        bad_g_obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_chrom_size")
    );
    assert_eq!(
        bad_g_obj.get("port").and_then(JsonValue::as_str),
        Some("genome")
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn bed_slop_cli_executes_modes_receipt_error_contracts_and_copy_with_bedio() {
    let fx = repo_root().join("crates/bed-slop/fixtures");
    let intervals = fx.join("intervals.bed");
    let genome = fx.join("genome.chrom.sizes");
    let expected_unstranded = std::fs::read(fx.join("expected-unstranded.bed")).unwrap();
    let expected_stranded = std::fs::read(fx.join("expected-strand-aware.bed")).unwrap();

    let tmp = unique_temp_dir("slop");
    let receipt_path = tmp.join("slop.receipt.json");

    // 1. Unstranded + receipt
    let out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-slop",
            "--config",
            r#"{"chromMismatchPolicy":"reject","left":5,"right":10,"strandAware":false}"#,
            "--input-port",
            &format!("intervals={}", intervals.display()),
            "--input-port",
            &format!("genome={}", genome.display()),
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
    assert_eq!(out.stdout, expected_unstranded);

    let receipt = parse_json(&std::fs::read_to_string(&receipt_path).unwrap()).unwrap();
    let obj = receipt.as_object().unwrap();
    assert_eq!(
        obj.get("tool")
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.bed-slop")
    );
    let inputs = obj.get("inputs").and_then(JsonValue::as_object).unwrap();
    assert!(inputs.contains_key("intervals"));
    assert!(inputs.contains_key("genome"));

    // 2. Strand-aware
    let stranded_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-slop",
            "--config",
            r#"{"left":5,"right":10,"strandAware":true}"#,
            "--input-port",
            &format!("intervals={}", intervals.display()),
            "--input-port",
            &format!("genome={}", genome.display()),
        ])
        .output()
        .unwrap();
    assert!(stranded_out.status.success());
    assert_eq!(stranded_out.stdout, expected_stranded);

    // 3. Invalid strand fails closed with port=intervals, kind=invalid_strand
    let strand_err_out = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-slop",
            "--config",
            r#"{"left":5,"right":10,"strandAware":true}"#,
            "--input-port",
            &format!("intervals={}", fx.join("invalid-strand.bed").display()),
            "--input-port",
            &format!("genome={}", genome.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(strand_err_out.status.code(), Some(2));
    let strand_err = parse_json(std::str::from_utf8(&strand_err_out.stderr).unwrap()).unwrap();
    let strand_obj = strand_err.as_object().unwrap();
    assert_eq!(
        strand_obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_strand")
    );
    assert_eq!(
        strand_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.bed-slop")
    );
    assert_eq!(
        strand_obj.get("port").and_then(JsonValue::as_str),
        Some("intervals")
    );

    // 4. `moonwater copy --with-bedio` emits bedio/src/genome.rs cleanly
    let copy_dir = tmp.join("copied");
    let copy_out = moonwater_bin()
        .args([
            "copy",
            "moonwater.bed-slop",
            "--to",
            copy_dir.to_str().unwrap(),
            "--with-bedio",
        ])
        .output()
        .unwrap();
    assert!(
        copy_out.status.success(),
        "{}",
        String::from_utf8_lossy(&copy_out.stderr)
    );
    assert!(copy_dir.join("bed_slop.rs").exists());
    assert!(copy_dir.join("bedio/src/genome.rs").exists());

    let _ = std::fs::remove_dir_all(&tmp);
}
