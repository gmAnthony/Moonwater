//! Native end-to-end CLI integration tests for Goal 5 Wave A tools
//! (`moonwater.bed-subtract@0.1.0` and `moonwater.fasta-index@0.1.0`).

#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;
use std::process::Command;

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

#[test]
fn cli_runs_bed_subtract_trim_and_remove_entire_and_verifies_goldens() {
    let root = repo_root();
    let a = root.join("crates/bed-subtract/fixtures/targets-a.bed");
    let b = root.join("crates/bed-subtract/fixtures/mask-b.bed");
    let exp_trim =
        std::fs::read(root.join("crates/bed-subtract/fixtures/expected-trim.bed")).unwrap();
    let exp_rem =
        std::fs::read(root.join("crates/bed-subtract/fixtures/expected-remove-entire-f50.bed"))
            .unwrap();

    let out_trim = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-subtract",
            "--config",
            "{}",
            "--input-port",
            &format!("b={}", b.display()),
            "--input-port",
            &format!("a={}", a.display()),
        ])
        .output()
        .unwrap();
    assert!(
        out_trim.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_trim.stderr)
    );
    assert_eq!(out_trim.stdout, exp_trim);

    let out_rem = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-subtract",
            "--config",
            r#"{"mode":"remove_entire","minOverlapFraction":"0.5"}"#,
            "--input-port",
            &format!("b={}", b.display()),
            "--input-port",
            &format!("a={}", a.display()),
        ])
        .output()
        .unwrap();
    assert!(
        out_rem.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_rem.stderr)
    );
    assert_eq!(out_rem.stdout, exp_rem);
}

#[test]
fn cli_runs_fasta_index_default_and_allow_empty_and_rejects_empty_default() {
    let root = repo_root();
    let ref_fa = root.join("crates/fasta-index/fixtures/reference.fa");
    let ref_fai = std::fs::read(root.join("crates/fasta-index/fixtures/reference.fa.fai")).unwrap();
    let empty_fa = root.join("crates/fasta-index/fixtures/empty-contig.fa");
    let empty_fai =
        std::fs::read(root.join("crates/fasta-index/fixtures/empty-contig.fa.fai")).unwrap();

    let out_ref = moonwater_bin()
        .args([
            "run",
            "moonwater.fasta-index",
            "--config",
            "{}",
            "--input",
            &ref_fa.display().to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        out_ref.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_ref.stderr)
    );
    assert_eq!(out_ref.stdout, ref_fai);

    let out_empty_err = moonwater_bin()
        .args([
            "run",
            "moonwater.fasta-index",
            "--config",
            "{}",
            "--input",
            &empty_fa.display().to_string(),
        ])
        .output()
        .unwrap();
    assert_eq!(out_empty_err.status.code(), Some(2));

    let out_empty_ok = moonwater_bin()
        .args([
            "run",
            "moonwater.fasta-index",
            "--config",
            r#"{"allowEmptySequences":true}"#,
            "--input",
            &empty_fa.display().to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        out_empty_ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_empty_ok.stderr)
    );
    assert_eq!(out_empty_ok.stdout, empty_fai);
}

#[test]
fn cli_runs_vcf_query_vcf_concat_and_tabix_index_against_goldens() {
    let root = repo_root();

    // 1. vcf-query (long mode golden)
    let vcf = root.join("crates/vcf-query/fixtures/sample.vcf");
    let exp_long = std::fs::read(root.join("crates/vcf-query/fixtures/expected-long.tsv")).unwrap();
    let out_q = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-query",
            "--config",
            r#"{"columns":["CHROM","POS","SAMPLE","INFO/DP","INFO/SOMATIC","FORMAT/GT","FORMAT/AF"],"sampleMode":"long"}"#,
            "--input",
            &vcf.display().to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        out_q.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_q.stderr)
    );
    assert_eq!(out_q.stdout, exp_long);

    // 2. vcf-concat (variadic --input-port variants=... --input-port variants=...)
    let s1 = root.join("crates/vcf-concat/fixtures/shard1.vcf");
    let s2 = root.join("crates/vcf-concat/fixtures/shard2.vcf");
    let exp_cat =
        std::fs::read(root.join("crates/vcf-concat/fixtures/expected-concat.vcf")).unwrap();
    let out_c = moonwater_bin()
        .args([
            "run",
            "moonwater.vcf-concat",
            "--config",
            "{}",
            "--input-port",
            &format!("variants={}", s1.display()),
            "--input-port",
            &format!("variants={}", s2.display()),
        ])
        .output()
        .unwrap();
    assert!(
        out_c.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_c.stderr)
    );
    assert_eq!(out_c.stdout, exp_cat);

    // 3. tabix-index (BGZF VCF -> .tbi golden)
    let vcf_gz = root.join("crates/tabix-index/fixtures/sample.vcf.gz");
    let exp_tbi =
        std::fs::read(root.join("crates/tabix-index/fixtures/sample.vcf.gz.tbi")).unwrap();
    let out_t = moonwater_bin()
        .args([
            "run",
            "moonwater.tabix-index",
            "--config",
            r#"{"preset":"vcf","indexFormat":"tbi"}"#,
            "--input",
            &vcf_gz.display().to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        out_t.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_t.stderr)
    );
    assert_eq!(out_t.stdout, exp_tbi);
}
