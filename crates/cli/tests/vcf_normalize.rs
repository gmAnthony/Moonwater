//! Native integration tests for `moonwater.vcf-normalize` through `moonwater-cli`:
//! multi-input `--input-port`, ADR-0008 provenance receipts, ADR-0010 structured
//! `tool` + `port` (`variants`/`reference`) errors, and `moonwater vendor` / `copy`.

#![cfg(not(target_arch = "wasm32"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "moonwater-vcf-normalize-cli-{label}-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn vcf_normalize_cli_executes_standard_skip_receipt_and_error_contracts() {
    let fx = repo_root().join("crates/vcf-normalize/fixtures");
    let reference = fx.join("reference.fa");
    let variants = fx.join("variants.vcf");
    let expected_norm = std::fs::read(fx.join("expected-normalized.vcf")).unwrap();
    let expected_skip = std::fs::read(fx.join("expected-ref-mismatch-skip.vcf")).unwrap();

    let tmp = unique_temp_dir("run");
    let receipt_path = tmp.join("vcf-normalize.receipt.json");

    // 1. Standard normalization + multi-input ADR-0008 receipt
    let out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-normalize",
            "--config",
            r#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"reject"}"#,
            "--input-port",
            &format!("reference={}", reference.display()),
            "--input-port",
            &format!("variants={}", variants.display()),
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
    assert_eq!(out.stdout, expected_norm);

    let receipt = parse_json(&std::fs::read_to_string(&receipt_path).unwrap()).unwrap();
    let obj = receipt.as_object().unwrap();
    assert_eq!(
        obj.get("tool")
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.vcf-normalize")
    );
    let inputs = obj.get("inputs").and_then(JsonValue::as_object).unwrap();
    assert!(inputs.contains_key("reference"));
    assert!(inputs.contains_key("variants"));

    // Verify receipt self-checks with `moonwater verify-receipt`
    let verify_out = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input-port",
            &format!("reference={}", reference.display()),
            "--input-port",
            &format!("variants={}", variants.display()),
            "--output",
            fx.join("expected-normalized.vcf").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        verify_out.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_out.stderr)
    );

    // 2. refMismatchPolicy=skip matches bcftools norm -c x
    let skip_out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-normalize",
            "--config",
            r#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"skip"}"#,
            "--input-port",
            &format!("reference={}", reference.display()),
            "--input-port",
            &format!(
                "variants={}",
                fx.join("variants-ref-mismatch.vcf").display()
            ),
        ])
        .output()
        .unwrap();
    assert!(
        skip_out.status.success(),
        "{}",
        String::from_utf8_lossy(&skip_out.stderr)
    );
    assert_eq!(skip_out.stdout, expected_skip);

    // 3. refMismatchPolicy=reject fails closed with ADR-0010 tool + port=variants + hint
    let default_cfg = r#"{"chromMismatchPolicy":"reject","refMismatchPolicy":"reject"}"#;
    let ref_err_out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-normalize",
            "--config",
            default_cfg,
            "--input-port",
            &format!("reference={}", reference.display()),
            "--input-port",
            &format!(
                "variants={}",
                fx.join("variants-ref-mismatch.vcf").display()
            ),
        ])
        .output()
        .unwrap();
    assert_eq!(ref_err_out.status.code(), Some(2));
    let ref_err = parse_json(std::str::from_utf8(&ref_err_out.stderr).unwrap()).unwrap();
    let ref_obj = ref_err.as_object().unwrap();
    assert_eq!(
        ref_obj.get("kind").and_then(JsonValue::as_str),
        Some("ref_mismatch")
    );
    assert_eq!(
        ref_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.vcf-normalize")
    );
    assert_eq!(
        ref_obj.get("port").and_then(JsonValue::as_str),
        Some("variants")
    );
    assert_eq!(ref_obj.get("line"), Some(&JsonValue::Int(7)));
    assert_eq!(ref_obj.get("record"), Some(&JsonValue::Int(1)));
    assert!(ref_obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 4. Silent chromosome naming mismatch fails closed with 0 stdout bytes + hint
    let chrom_err_out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-normalize",
            "--config",
            default_cfg,
            "--input-port",
            &format!("reference={}", reference.display()),
            "--input-port",
            &format!(
                "variants={}",
                fx.join("variants-chrom-mismatch.vcf").display()
            ),
        ])
        .output()
        .unwrap();
    assert_eq!(chrom_err_out.status.code(), Some(2));
    assert!(
        chrom_err_out.stdout.is_empty(),
        "0 stdout bytes leaked on chrom_naming_mismatch"
    );
    let chrom_err = parse_json(std::str::from_utf8(&chrom_err_out.stderr).unwrap()).unwrap();
    let chrom_obj = chrom_err.as_object().unwrap();
    assert_eq!(
        chrom_obj.get("kind").and_then(JsonValue::as_str),
        Some("chrom_naming_mismatch")
    );
    assert_eq!(
        chrom_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.vcf-normalize")
    );
    assert!(chrom_obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 5. Duplicate contig in FASTA reference fails closed with port=reference, kind=duplicate_chrom
    let dup_ref = tmp.join("dup.fa");
    std::fs::write(&dup_ref, b">chr1\nACGT\n>chr1\nTGCA\n").unwrap();
    let dup_err_out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-normalize",
            "--config",
            default_cfg,
            "--input-port",
            &format!("reference={}", dup_ref.display()),
            "--input-port",
            &format!("variants={}", variants.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(dup_err_out.status.code(), Some(2));
    let dup_err = parse_json(std::str::from_utf8(&dup_err_out.stderr).unwrap()).unwrap();
    let dup_obj = dup_err.as_object().unwrap();
    assert_eq!(
        dup_obj.get("kind").and_then(JsonValue::as_str),
        Some("duplicate_chrom")
    );
    assert_eq!(
        dup_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.vcf-normalize")
    );
    assert_eq!(
        dup_obj.get("port").and_then(JsonValue::as_str),
        Some("reference")
    );

    // 6. Out-of-bounds REF span fails closed with port=variants, kind=coordinate_out_of_bounds
    let oob_err_out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-normalize",
            "--config",
            default_cfg,
            "--input-port",
            &format!("reference={}", reference.display()),
            "--input-port",
            &format!("variants={}", fx.join("variants-oob.vcf").display()),
        ])
        .output()
        .unwrap();
    assert_eq!(oob_err_out.status.code(), Some(2));
    let oob_err = parse_json(std::str::from_utf8(&oob_err_out.stderr).unwrap()).unwrap();
    let oob_obj = oob_err.as_object().unwrap();
    assert_eq!(
        oob_obj.get("kind").and_then(JsonValue::as_str),
        Some("coordinate_out_of_bounds")
    );
    assert_eq!(
        oob_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.vcf-normalize")
    );
    assert_eq!(
        oob_obj.get("port").and_then(JsonValue::as_str),
        Some("variants")
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
