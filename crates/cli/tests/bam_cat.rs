//! Native end-to-end integration tests for `moonwater.bam-cat` in the unified CLI.

#![cfg(not(target_arch = "wasm32"))]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use moonwater_bamio::{BamRecordWriteRef, BamWriter, ReferenceSeq};
use moonwater_cli::json::{parse_json, JsonValue};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "moonwater-bam-cat-cli-test-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn moonwater_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_moonwater"))
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../bam-cat/fixtures")
        .join(name)
}

fn make_bam_with_header(header_text: &str, refs: &[ReferenceSeq], read_name: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut writer = BamWriter::new(&mut out, header_text.as_bytes(), refs, 6).unwrap();
    let rec = BamRecordWriteRef {
        ref_id: -1,
        pos: -1,
        bin: 4680,
        mapq: 0,
        flag: 4,
        next_ref_id: -1,
        next_pos: -1,
        tlen: 0,
        read_name,
        cigar: &[],
        l_seq: 4,
        seq_packed: &[0x12, 0x48], // A C G T
        qual: &[30, 30, 30, 30],
        aux: &[],
    };
    writer.write_record_parts(&rec).unwrap();
    writer.finish().unwrap();
    out
}

#[test]
fn run_bam_cat_repeatable_input_port_matches_golden_and_verifies_receipt() {
    let tmp = TempDir::new("repeatable");
    let b1 = fixture_path("dorado_batch1.bam");
    let b2 = fixture_path("dorado_batch2.bam");
    let expected = fs::read(fixture_path("dorado_expected.bam")).unwrap();

    let out_bam = tmp.0.join("merged.bam");
    let receipt_json = tmp.0.join("receipt.json");

    let run = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-cat@0.1.0",
            "--config",
            "{}",
            "--input-port",
            &format!("alignments={}", b1.display()),
            "--input-port",
            &format!("alignments={}", b2.display()),
            "--output",
            out_bam.to_str().unwrap(),
            "--receipt",
            receipt_json.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(fs::read(&out_bam).unwrap(), expected);

    // Verify receipt with repeatable --input-port in identical order.
    let verify = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_json.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", b1.display()),
            "--input-port",
            &format!("alignments={}", b2.display()),
            "--output",
            out_bam.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify-receipt failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let parsed = parse_json(std::str::from_utf8(&verify.stdout).unwrap()).unwrap();
    assert_eq!(
        parsed.as_object().unwrap().get("verified"),
        Some(&JsonValue::Bool(true))
    );

    // Verify receipt fails closed if input order is swapped!
    let verify_swapped = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_json.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", b2.display()),
            "--input-port",
            &format!("alignments={}", b1.display()),
            "--output",
            out_bam.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        !verify_swapped.status.success(),
        "verify-receipt MUST fail when variadic input order changes"
    );
}

#[test]
fn run_bam_cat_input_list_manifest_matches_repeatable_flags_and_verifies_receipt() {
    let tmp = TempDir::new("input-list");
    let b1 = fixture_path("dorado_batch1.bam");
    let b2 = fixture_path("dorado_batch2.bam");
    let expected = fs::read(fixture_path("dorado_expected.bam")).unwrap();

    let manifest = tmp.0.join("batches.txt");
    fs::write(&manifest, format!("{}\n\n{}\n", b1.display(), b2.display())).unwrap();

    let out_bam = tmp.0.join("merged.bam");
    let receipt_json = tmp.0.join("receipt.json");

    let run = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-cat",
            "--config",
            "{}",
            "--input-list",
            &format!("alignments={}", manifest.display()),
            "--output",
            out_bam.to_str().unwrap(),
            "--receipt",
            receipt_json.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(fs::read(&out_bam).unwrap(), expected);

    let verify = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_json.to_str().unwrap(),
            "--input-list",
            &format!("alignments={}", manifest.display()),
            "--output",
            out_bam.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "verify-receipt via --input-list failed: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
}

#[test]
fn run_bam_cat_strict_rejects_new_read_group_while_first_allows() {
    let tmp = TempDir::new("rg-policy");
    let bam1_path = tmp.0.join("rg1.bam");
    let bam2_path = tmp.0.join("rg2.bam");
    fs::write(
        &bam1_path,
        make_bam_with_header("@HD\tVN:1.6\n@RG\tID:run1\tPL:ONT\n", &[], b"read1"),
    )
    .unwrap();
    fs::write(
        &bam2_path,
        make_bam_with_header("@HD\tVN:1.6\n@RG\tID:run2\tPL:ONT\n", &[], b"read2"),
    )
    .unwrap();

    let out_strict = tmp.0.join("strict.bam");
    let strict_run = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-cat",
            "--config",
            r#"{"headerPolicy":"strict"}"#,
            "--input-port",
            &format!("alignments={}", bam1_path.display()),
            "--input-port",
            &format!("alignments={}", bam2_path.display()),
            "--output",
            out_strict.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        strict_run.status.code(),
        Some(2),
        "expected exit code 2 on @RG mismatch, stderr: {}",
        String::from_utf8_lossy(&strict_run.stderr)
    );
    assert!(
        String::from_utf8_lossy(&strict_run.stderr).contains("header_read_group_mismatch"),
        "stderr: {}",
        String::from_utf8_lossy(&strict_run.stderr)
    );

    let out_first = tmp.0.join("first.bam");
    let first_run = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-cat",
            "--config",
            r#"{"headerPolicy":"first"}"#,
            "--input-port",
            &format!("alignments={}", bam1_path.display()),
            "--input-port",
            &format!("alignments={}", bam2_path.display()),
            "--output",
            out_first.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        first_run.status.success(),
        "headerPolicy=first should succeed: {}",
        String::from_utf8_lossy(&first_run.stderr)
    );
    assert!(!fs::read(&out_first).unwrap().is_empty());
}

#[test]
fn run_bam_cat_rejects_duplicate_input_port_on_non_variadic_tool() {
    let tmp = TempDir::new("non-variadic");
    let f1 = tmp.0.join("a.bed");
    let f2 = tmp.0.join("b.bed");
    fs::write(&f1, b"chr1\t0\t10\n").unwrap();
    fs::write(&f2, b"chr1\t5\t15\n").unwrap();
    let out = tmp.0.join("out.bed");

    let run = moonwater_bin()
        .args([
            "run",
            "moonwater.bed-intersect",
            "--config",
            "{}",
            "--input-port",
            &format!("a={}", f1.display()),
            "--input-port",
            &format!("a={}", f2.display()),
            "--input-port",
            &format!("b={}", f2.display()),
            "--output",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(3));
}

#[test]
fn vendor_bam_cat_writes_self_contained_source() {
    let tmp = TempDir::new("vendor");
    let dest = tmp.0.join("vendored");
    let run = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bam-cat",
            "--out",
            dest.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "vendor failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(dest.join("moonwater-bam-cat/src/lib.rs").is_file());
    assert!(dest.join("moonwater-bamio/src/bgzf.rs").is_file());
}
