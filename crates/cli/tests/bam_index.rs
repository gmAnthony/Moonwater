//! Native end-to-end integration tests for `moonwater.bam-index` in the unified CLI.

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
            "moonwater-bam-index-cli-test-{tag}-{}-{id}",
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
        .join("../bam-index/fixtures")
        .join(name)
}

#[test]
fn run_bam_index_bai_csi_and_dorado_match_goldens_and_verify_receipts() {
    let tmp = TempDir::new("goldens");
    let sample_bam = fixture_path("sample.bam");
    let expected_bai = fs::read(fixture_path("sample.bam.bai")).unwrap();
    let expected_csi = fs::read(fixture_path("sample.bam.csi")).unwrap();

    // 1. Default BAI
    let out_bai = tmp.0.join("sample.bam.bai");
    let receipt_bai = tmp.0.join("receipt-bai.json");
    let run_bai = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-index@0.1.0",
            "--config",
            "{}",
            "--input",
            sample_bam.to_str().unwrap(),
            "--output",
            out_bai.to_str().unwrap(),
            "--receipt",
            receipt_bai.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_bai.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run_bai.stderr)
    );
    assert_eq!(fs::read(&out_bai).unwrap(), expected_bai);

    let verify = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_bai.to_str().unwrap(),
            "--input",
            sample_bam.to_str().unwrap(),
            "--output",
            out_bai.to_str().unwrap(),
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

    // 2. CSI
    let out_csi = tmp.0.join("sample.bam.csi");
    let run_csi = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-index",
            "--config",
            r#"{"format":"csi"}"#,
            "--input",
            sample_bam.to_str().unwrap(),
            "--output",
            out_csi.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_csi.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run_csi.stderr)
    );
    assert_eq!(fs::read(&out_csi).unwrap(), expected_csi);

    // 3. Round-trip with `moonwater slice` using BOTH generated `.bai` and `.csi`!
    let slice_bai = tmp.0.join("sliced-bai.bam");
    let slice_csi = tmp.0.join("sliced-csi.bam");
    for (idx_path, out_path) in [(&out_bai, &slice_bai), (&out_csi, &slice_csi)] {
        let sl = moonwater_bin()
            .args([
                "slice",
                "--input",
                sample_bam.to_str().unwrap(),
                "--index",
                idx_path.to_str().unwrap(),
                "--region",
                "chr1:95-115",
                "--output",
                out_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            sl.status.success(),
            "moonwater slice failed with {}: {}",
            idx_path.display(),
            String::from_utf8_lossy(&sl.stderr)
        );
    }
    assert_eq!(fs::read(&slice_bai).unwrap(), fs::read(&slice_csi).unwrap());

    // 4. Unaligned 0-ref Dorado BAM -> valid 0-ref .bai
    let dorado_bam = fixture_path("dorado_unaligned.bam");
    let expected_dorado_bai = fs::read(fixture_path("dorado_unaligned.bam.bai")).unwrap();
    let out_dorado_bai = tmp.0.join("dorado.bam.bai");
    let run_dorado = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-index",
            "--config",
            "{}",
            "--input",
            dorado_bam.to_str().unwrap(),
            "--output",
            out_dorado_bai.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_dorado.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run_dorado.stderr)
    );
    assert_eq!(fs::read(&out_dorado_bai).unwrap(), expected_dorado_bai);
}

#[test]
fn run_bam_index_rejects_unsorted_bam_and_gzip_decompress_flag() {
    let tmp = TempDir::new("errors");
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 10_000,
    }];
    let unsorted_path = tmp.0.join("unsorted.bam");
    let mut bam_bytes = Vec::new();
    let mut writer =
        BamWriter::new(&mut bam_bytes, b"@HD\tVN:1.6\tSO:coordinate\n", &refs, 6).unwrap();
    for (name, pos) in [(b"r1".as_slice(), 500), (b"r2".as_slice(), 100)] {
        let rec = BamRecordWriteRef {
            ref_id: 0,
            pos,
            mapq: 60,
            bin: 4681,
            flag: 0,
            next_ref_id: -1,
            next_pos: -1,
            tlen: 0,
            read_name: name,
            cigar: &[4u32 << 4],
            l_seq: 4,
            seq_packed: &[0x12, 0x48],
            qual: &[30, 30, 30, 30],
            aux: &[],
        };
        writer.write_record_parts(&rec).unwrap();
    }
    writer.finish().unwrap();
    fs::write(&unsorted_path, &bam_bytes).unwrap();

    let out = tmp.0.join("out.bai");
    let unsorted_run = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-index",
            "--config",
            "{}",
            "--input",
            unsorted_path.to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(unsorted_run.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unsorted_run.stderr).contains("unsorted_bam"));

    // Rejects --decompress gzip (exit 3)
    let gz_run = moonwater_bin()
        .args([
            "run",
            "moonwater.bam-index",
            "--config",
            "{}",
            "--input",
            fixture_path("sample.bam").to_str().unwrap(),
            "--decompress",
            "gzip",
            "--output",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(gz_run.status.code(), Some(3));
}

#[test]
fn vendor_bam_index_writes_self_contained_source() {
    let tmp = TempDir::new("vendor");
    let dest = tmp.0.join("vendored");
    let run = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bam-index",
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
    assert!(dest.join("moonwater-bam-index/src/lib.rs").is_file());
    assert!(dest.join("moonwater-bamio/src/bgzf.rs").is_file());
}
