//! Native integration tests for `moonwater.vcf-concordance` through `moonwater-cli`:
//! multi-input `--input-port` (`truth`, `query`), ADR-0008 provenance receipts,
//! ADR-0010 structured `tool` + `port` errors, and `--max-records` limit enforcement.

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
        "moonwater-vcf-concordance-cli-{label}-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn vcf_concordance_cli_executes_modes_receipt_and_error_contracts() {
    let fx = repo_root().join("crates/vcf-concordance/fixtures");
    let truth = fx.join("truth.vcf");
    let query = fx.join("query.vcf");
    let expected_exact = std::fs::read(fx.join("expected-exact-allele.json")).unwrap();
    let expected_pass = std::fs::read(fx.join("expected-pass-only.json")).unwrap();
    let expected_site = std::fs::read(fx.join("expected-site-pos.json")).unwrap();
    let expected_phase = std::fs::read(fx.join("expected-phase-sensitive.json")).unwrap();

    let tmp = unique_temp_dir("run");
    let receipt_path = tmp.join("vcf-concordance.receipt.json");

    // 1. Default exact_allele + genotype concordance + multi-input ADR-0008 receipt
    let out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-concordance",
            "--config",
            r#"{"chromMismatchPolicy":"reject","compareGenotypes":true,"matchMode":"exact_allele","passOnly":false,"phaseSensitive":false,"sampleIndex":0}"#,
            "--input-port",
            &format!("truth={}", truth.display()),
            "--input-port",
            &format!("query={}", query.display()),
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
    assert_eq!(out.stdout, expected_exact);

    let receipt = parse_json(&std::fs::read_to_string(&receipt_path).unwrap()).unwrap();
    let obj = receipt.as_object().unwrap();
    assert_eq!(
        obj.get("tool")
            .and_then(JsonValue::as_object)
            .and_then(|t| t.get("id"))
            .and_then(JsonValue::as_str),
        Some("moonwater.vcf-concordance")
    );
    let inputs = obj.get("inputs").and_then(JsonValue::as_object).unwrap();
    assert!(inputs.contains_key("truth"));
    assert!(inputs.contains_key("query"));

    // Verify receipt self-checks with `moonwater verify-receipt`
    let verify_out = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--input-port",
            &format!("truth={}", truth.display()),
            "--input-port",
            &format!("query={}", query.display()),
            "--output",
            fx.join("expected-exact-allele.json").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        verify_out.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_out.stderr)
    );

    // 2. passOnly=true, site_pos, and phaseSensitive=true
    for (cfg, expected) in [
        (r#"{"passOnly":true}"#, &expected_pass),
        (r#"{"matchMode":"site_pos"}"#, &expected_site),
        (r#"{"phaseSensitive":true}"#, &expected_phase),
    ] {
        let res = moonwater_bin()
            .args([
                "run",
                "moonwater.vcf-concordance",
                "--config",
                cfg,
                "--input-port",
                &format!("truth={}", truth.display()),
                "--input-port",
                &format!("query={}", query.display()),
            ])
            .output()
            .unwrap();
        assert!(
            res.status.success(),
            "cfg {cfg} failed: {}",
            String::from_utf8_lossy(&res.stderr)
        );
        assert_eq!(&res.stdout, expected, "cfg {cfg} output mismatch");
    }

    // 3. Silent chromosome naming mismatch fails closed with 0 stdout bytes + hint
    let chrom_err_out = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-concordance",
            "--config",
            "{}",
            "--input-port",
            &format!("truth={}", truth.display()),
            "--input-port",
            &format!("query={}", fx.join("query-chrom-mismatch.vcf").display()),
        ])
        .output()
        .unwrap();
    assert_eq!(chrom_err_out.status.code(), Some(2));
    assert!(chrom_err_out.stdout.is_empty());
    let chrom_err = parse_json(std::str::from_utf8(&chrom_err_out.stderr).unwrap()).unwrap();
    let chrom_obj = chrom_err.as_object().unwrap();
    assert_eq!(
        chrom_obj.get("kind").and_then(JsonValue::as_str),
        Some("chrom_naming_mismatch")
    );
    assert_eq!(
        chrom_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.vcf-concordance")
    );
    assert!(chrom_obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 4. Missing sample on query fails closed with ADR-0010 tool + port=query + hint
    let sites_only = fx.join("sites-only.vcf");
    let miss_q = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-concordance",
            "--config",
            "{}",
            "--input-port",
            &format!("truth={}", truth.display()),
            "--input-port",
            &format!("query={}", sites_only.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(miss_q.status.code(), Some(2));
    let miss_q_err = parse_json(std::str::from_utf8(&miss_q.stderr).unwrap()).unwrap();
    let miss_q_obj = miss_q_err.as_object().unwrap();
    assert_eq!(
        miss_q_obj.get("kind").and_then(JsonValue::as_str),
        Some("missing_sample")
    );
    assert_eq!(
        miss_q_obj.get("tool").and_then(JsonValue::as_str),
        Some("moonwater.vcf-concordance")
    );
    assert_eq!(
        miss_q_obj.get("port").and_then(JsonValue::as_str),
        Some("query")
    );
    assert!(miss_q_obj.get("hint").and_then(JsonValue::as_str).is_some());

    // 5. Missing sample on truth fails closed with port=truth
    let miss_t = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-concordance",
            "--config",
            "{}",
            "--input-port",
            &format!("truth={}", sites_only.display()),
            "--input-port",
            &format!("query={}", query.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(miss_t.status.code(), Some(2));
    let miss_t_err = parse_json(std::str::from_utf8(&miss_t.stderr).unwrap()).unwrap();
    let miss_t_obj = miss_t_err.as_object().unwrap();
    assert_eq!(
        miss_t_obj.get("kind").and_then(JsonValue::as_str),
        Some("missing_sample")
    );
    assert_eq!(
        miss_t_obj.get("port").and_then(JsonValue::as_str),
        Some("truth")
    );

    // 6. Per-port --max-records limit returns EXIT_LIMIT (4) with port attribution
    let lim_t = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-concordance",
            "--config",
            "{}",
            "--max-records",
            "2",
            "--input-port",
            &format!("truth={}", truth.display()),
            "--input-port",
            &format!("query={}", fx.join("header-only.vcf").display()),
        ])
        .output()
        .unwrap();
    assert_eq!(lim_t.status.code(), Some(4));
    let lim_t_err = parse_json(std::str::from_utf8(&lim_t.stderr).unwrap()).unwrap();
    let lim_t_obj = lim_t_err.as_object().unwrap();
    assert_eq!(
        lim_t_obj.get("kind").and_then(JsonValue::as_str),
        Some("too_many_records")
    );
    assert_eq!(
        lim_t_obj.get("port").and_then(JsonValue::as_str),
        Some("truth")
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
