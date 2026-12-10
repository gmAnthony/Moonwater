//! End-to-end CLI tests for `moonwater.gff-stats`, `moonwater.gff-to-bed`,
//! ADR-0010 structured error context, ADR-0008 receipts, `copy --with-gffio`,
//! `vendor` compilation, and BED composition.

#![cfg(not(target_arch = "wasm32"))]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "moonwater-gff-test-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn gff_stats_and_gff_to_bed_cli_run_and_receipt_verify() {
    let tmp = temp_dir("receipt");
    let gff_path = tmp.join("sample.gff3");
    let stats_out_path = tmp.join("stats.json");
    let stats_receipt_path = tmp.join("stats.receipt.json");
    let bed_out_path = tmp.join("out.bed");
    let bed_receipt_path = tmp.join("bed.receipt.json");

    let gff3 = concat!(
        "##gff-version 3\n",
        "chr1\tRefSeq\tgene\t101\t200\t.\t+\t.\tID=gene%3A1;Name=Alpha\n",
        "chr1\tRefSeq\texon\t101\t150\t42.5\t+\t.\tID=ex1;Parent=gene%3A1\n",
        "chr2\tpred\texon\t5\t5\t.\t?\t.\t.\n",
        "##FASTA\n",
        ">chr1\nACGT\n",
    );
    std::fs::write(&gff_path, gff3).unwrap();

    // 1. Run gff-stats with ADR-0008 receipt
    let run_stats = moonwater_bin()
        .args([
            "run",
            "moonwater.gff-stats",
            "--config",
            r#"{"format":"gff3"}"#,
            "--input",
            gff_path.to_str().unwrap(),
            "--output",
            stats_out_path.to_str().unwrap(),
            "--receipt",
            stats_receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_stats.status.success(),
        "{}",
        String::from_utf8_lossy(&run_stats.stderr)
    );
    let stats_json = std::fs::read_to_string(&stats_out_path).unwrap();
    assert_eq!(
        stats_json.trim(),
        r#"{"featureTypeCounts":[{"count":2,"featureType":"exon"},{"count":1,"featureType":"gene"}],"maxLength":100,"medianLength":50,"minLength":1,"recordCount":3,"seqidCount":2,"seqids":[{"recordCount":2,"seqid":"chr1","totalSpanBases":150},{"recordCount":1,"seqid":"chr2","totalSpanBases":1}],"strandCounts":{"minus":0,"plus":2,"unknown":1,"unstranded":0},"totalSpanBases":151}"#
    );

    let verify_stats = moonwater_bin()
        .args([
            "verify-receipt",
            stats_receipt_path.to_str().unwrap(),
            "--input",
            gff_path.to_str().unwrap(),
            "--output",
            stats_out_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_stats.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_stats.stderr)
    );

    // 2. Run gff-to-bed with ADR-0008 receipt
    let run_bed = moonwater_bin()
        .args([
            "run",
            "moonwater.gff-to-bed",
            "--config",
            r#"{"format":"gff3","bedColumns":6,"nameAttribute":"ID"}"#,
            "--input",
            gff_path.to_str().unwrap(),
            "--output",
            bed_out_path.to_str().unwrap(),
            "--receipt",
            bed_receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_bed.status.success(),
        "{}",
        String::from_utf8_lossy(&run_bed.stderr)
    );
    let bed_text = std::fs::read_to_string(&bed_out_path).unwrap();
    assert_eq!(
        bed_text,
        "chr1\t100\t200\tgene:1\t0\t+\n\
         chr1\t100\t150\tex1\t42.5\t+\n\
         chr2\t4\t5\t.\t0\t.\n"
    );

    let verify_bed = moonwater_bin()
        .args([
            "verify-receipt",
            bed_receipt_path.to_str().unwrap(),
            "--input",
            gff_path.to_str().unwrap(),
            "--output",
            bed_out_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify_bed.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_bed.stderr)
    );

    // 3. Pipe gff-to-bed output directly into moonwater.bed-merge and moonwater.bed-stats
    let merged = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-merge",
            "--config",
            r#"{"distance":0}"#,
            "--input",
            bed_out_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(merged.status.success());
    assert_eq!(
        std::str::from_utf8(&merged.stdout).unwrap(),
        "chr1\t100\t200\nchr2\t4\t5\n"
    );

    let bed_stats = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-stats",
            "--config",
            "{}",
            "--input",
            bed_out_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(bed_stats.status.success());
    let bed_stats_json = parse_json(std::str::from_utf8(&bed_stats.stdout).unwrap()).unwrap();
    assert_eq!(
        bed_stats_json.as_object().unwrap().get("totalBases"),
        Some(&JsonValue::Int(151))
    );
    assert_eq!(
        bed_stats_json.as_object().unwrap().get("mergedBases"),
        Some(&JsonValue::Int(101))
    );

    std::fs::remove_dir_all(&tmp).ok();
}

#[test]
fn structured_adr0010_errors_include_tool_context() {
    // Malformed start=0 -> exit 2 with kind=invalid_interval and tool=moonwater.gff-stats
    let mut child = moonwater_bin()
        .args([
            "run",
            "moonwater.gff-stats",
            "--config",
            r#"{"format":"gff3"}"#,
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
        .write_all(b"chr1\tsrc\tgene\t0\t10\t.\t+\t.\tID=bad\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = parse_json(std::str::from_utf8(&out.stderr).unwrap()).unwrap();
    let obj = err.as_object().unwrap();
    assert_eq!(
        obj.get("kind").and_then(JsonValue::as_str),
        Some("invalid_interval")
    );
    assert_eq!(
        obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.gff-stats")
    );
    assert_eq!(obj.get("line"), Some(&JsonValue::Int(1)));

    // Invalid bedColumns=4 -> exit 3 with tool=moonwater.gff-to-bed
    let bad_cfg = moonwater_bin()
        .args([
            "run",
            "moonwater.gff-to-bed",
            "--config",
            r#"{"format":"gff3","bedColumns":4}"#,
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(bad_cfg.status.code(), Some(3));
    let err_cfg = parse_json(std::str::from_utf8(&bad_cfg.stderr).unwrap()).unwrap();
    let obj_cfg = err_cfg.as_object().unwrap();
    assert_eq!(
        obj_cfg.get("kind").and_then(JsonValue::as_str),
        Some("invalid_config")
    );
    assert_eq!(
        obj_cfg.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.gff-to-bed")
    );
}

#[test]
fn copy_with_gffio_and_vendor_compile_standalone() {
    let tmp = temp_dir("vendor-copy");

    // 1. copy --with-gffio --with-tests
    let copy_dir = tmp.join("copied");
    let copy_out = moonwater_bin()
        .args([
            "copy",
            "moonwater.gff-to-bed",
            "--to",
            copy_dir.to_str().unwrap(),
            "--with-gffio",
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
    assert!(copy_dir.join("gff_to_bed.rs").is_file());
    assert!(copy_dir.join("gffio/Cargo.toml").is_file());
    assert!(copy_dir.join("gffio/src/lib.rs").is_file());
    assert!(copy_dir.join("gffio/src/attributes.rs").is_file());
    assert!(copy_dir.join("tests/gff_to_bed_conformance.rs").is_file());

    // 2. vendor moonwater.gff-stats and cargo check --offline standalone!
    let vendor_dir = tmp.join("vendored-gff-stats");
    let vendor_out = moonwater_bin()
        .args([
            "vendor",
            "moonwater.gff-stats",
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
    assert!(vendor_dir.join("moonwater-gffio/Cargo.toml").is_file());
    assert!(vendor_dir.join("moonwater-gff-stats/Cargo.toml").is_file());
    assert!(vendor_dir.join("moonwater-gff-stats/src/lib.rs").is_file());

    let check = Command::new("cargo")
        .args(["check", "--offline"])
        .current_dir(vendor_dir.join("moonwater-gff-stats"))
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "vendored moonwater-gff-stats failed cargo check --offline:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );

    // 3. vendor moonwater.gff-to-bed and cargo check --offline standalone!
    let vendor_bed_dir = tmp.join("vendored-gff-to-bed");
    let vendor_bed_out = moonwater_bin()
        .args([
            "vendor",
            "moonwater.gff-to-bed",
            "--out",
            vendor_bed_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        vendor_bed_out.status.success(),
        "{}",
        String::from_utf8_lossy(&vendor_bed_out.stderr)
    );
    let check_bed = Command::new("cargo")
        .args(["check", "--offline"])
        .current_dir(vendor_bed_dir.join("moonwater-gff-to-bed"))
        .output()
        .unwrap();
    assert!(
        check_bed.status.success(),
        "vendored moonwater-gff-to-bed failed cargo check --offline:\n{}",
        String::from_utf8_lossy(&check_bed.stderr)
    );

    std::fs::remove_dir_all(&tmp).ok();
}
