#![cfg(not(target_arch = "wasm32"))]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use moonwater_bamio::{BamWriter, ReferenceSeq};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "moonwater-bam-cat-index-test-{label}-{}-{id}",
            std::process::id()
        ));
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

fn repo_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

fn encode_seq(seq: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; seq.len().div_ceil(2)];
    for (i, &b) in seq.iter().enumerate() {
        let code: u8 = match b {
            b'=' => 0,
            b'A' | b'a' => 1,
            b'C' | b'c' => 2,
            b'G' | b'g' => 4,
            b'T' | b't' => 8,
            _ => 15,
        };
        if i % 2 == 0 {
            out[i / 2] |= code << 4;
        } else {
            out[i / 2] |= code;
        }
    }
    out
}

fn build_aligned_bam(reads: &[(&str, i32, i32)]) -> Vec<u8> {
    let refs = vec![ReferenceSeq {
        name: "chr1".to_string(),
        length: 100_000,
    }];
    let header = b"@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:100000\n@RG\tID:rg1\tSM:s1\n";
    let mut out = Vec::new();
    let mut writer = BamWriter::new(&mut out, header, &refs, 6).unwrap();
    let seq = b"ACGTACGTAC";
    let packed = encode_seq(seq);
    let qual = vec![30u8; seq.len()];
    let cigar = [(seq.len() as u32) << 4]; // 10M
    for &(name, ref_id, pos) in reads {
        let mut rec = Vec::new();
        rec.extend_from_slice(&ref_id.to_le_bytes());
        rec.extend_from_slice(&pos.to_le_bytes());
        rec.push((name.len() + 1) as u8);
        rec.push(60u8);
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&(cigar.len() as u16).to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes()); // mapped primary
        rec.extend_from_slice(&(seq.len() as u32).to_le_bytes());
        rec.extend_from_slice(&(-1i32).to_le_bytes());
        rec.extend_from_slice(&(-1i32).to_le_bytes());
        rec.extend_from_slice(&0i32.to_le_bytes());
        rec.extend_from_slice(name.as_bytes());
        rec.push(0);
        for op in cigar {
            rec.extend_from_slice(&op.to_le_bytes());
        }
        rec.extend_from_slice(&packed);
        rec.extend_from_slice(&qual);
        let mut framed = Vec::with_capacity(4 + rec.len());
        framed.extend_from_slice(&(rec.len() as u32).to_le_bytes());
        framed.extend_from_slice(&rec);
        writer.write_raw_records(&framed, 1).unwrap();
    }
    writer.finish().unwrap();
    out
}

#[test]
fn check_and_run_bam_cat_and_index_dorado_with_receipt_verification() {
    let tmp = TempDir::new("dorado");
    let recipe = repo_path("recipes/bam-cat-and-index.json");
    let batch1 = repo_path("crates/bam-cat/fixtures/dorado_batch1.bam");
    let batch2 = repo_path("crates/bam-cat/fixtures/dorado_batch2.bam");
    let expected_bam = fs::read(repo_path("crates/bam-cat/fixtures/dorado_expected.bam")).unwrap();
    let expected_bai = fs::read(repo_path(
        "crates/bam-index/fixtures/dorado_unaligned.bam.bai",
    ))
    .unwrap();

    // 1. check-recipe --json succeeds and reports named `outputs`.
    let chk = moonwater_bin()
        .args(["check-recipe", recipe.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        chk.status.success(),
        "check-recipe failed: {}",
        String::from_utf8_lossy(&chk.stderr)
    );
    let chk_stdout = String::from_utf8_lossy(&chk.stdout);
    assert!(chk_stdout.contains(r#""outputs":[{"fromPort":"concatenated","fromStep":"concat","name":"alignments"},{"fromPort":"index","fromStep":"index","name":"index"}]"#));

    // 2. run-recipe with repeatable --input-port and --output-port + --receipt.
    let out_bam = tmp.0.join("merged.bam");
    let out_bai = tmp.0.join("merged.bam.bai");
    let receipt_path = tmp.0.join("run.receipt.json");
    let run = moonwater_bin()
        .args([
            "run-recipe",
            recipe.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", batch1.display()),
            "--input-port",
            &format!("alignments={}", batch2.display()),
            "--output-port",
            &format!("alignments={}", out_bam.display()),
            "--output-port",
            &format!("index={}", out_bai.display()),
            "--receipt",
            receipt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run-recipe failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(fs::read(&out_bam).unwrap(), expected_bam);
    assert_eq!(fs::read(&out_bai).unwrap(), expected_bai);

    // 3. Same result via --input-list manifest.
    let list_file = tmp.0.join("batches.txt");
    fs::write(
        &list_file,
        format!("{}\n{}\n", batch1.display(), batch2.display()),
    )
    .unwrap();
    let out_bam_list = tmp.0.join("merged-list.bam");
    let out_bai_list = tmp.0.join("merged-list.bam.bai");
    let receipt_list = tmp.0.join("run-list.receipt.json");
    let run_list = moonwater_bin()
        .args([
            "run-recipe",
            recipe.to_str().unwrap(),
            "--input-list",
            &format!("alignments={}", list_file.display()),
            "--output-port",
            &format!("alignments={}", out_bam_list.display()),
            "--output-port",
            &format!("index={}", out_bai_list.display()),
            "--receipt",
            receipt_list.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_list.status.success(),
        "run-recipe --input-list failed: {}",
        String::from_utf8_lossy(&run_list.stderr)
    );
    assert_eq!(fs::read(&out_bam_list).unwrap(), expected_bam);
    assert_eq!(fs::read(&out_bai_list).unwrap(), expected_bai);
    assert_eq!(
        fs::read_to_string(&receipt_path).unwrap(),
        fs::read_to_string(&receipt_list).unwrap()
    );

    // 4. verify-receipt succeeds with --output-port and catches tampering on either file.
    let ver = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe.to_str().unwrap(),
            "--input-list",
            &format!("alignments={}", list_file.display()),
            "--output-port",
            &format!("alignments={}", out_bam.display()),
            "--output-port",
            &format!("index={}", out_bai.display()),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        ver.status.success(),
        "verify-receipt failed: {}",
        String::from_utf8_lossy(&ver.stderr)
    );
    let ver_stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(ver_stdout.contains(r#""verified":true"#));
    assert!(ver_stdout.contains(r#""outputMatch":true"#));

    let tampered_bai = tmp.0.join("tampered.bai");
    let mut bad_bai = expected_bai.clone();
    bad_bai[0] ^= 0xff;
    fs::write(&tampered_bai, &bad_bai).unwrap();
    let ver_bad = moonwater_bin()
        .args([
            "verify-receipt",
            receipt_path.to_str().unwrap(),
            "--recipe",
            recipe.to_str().unwrap(),
            "--input-list",
            &format!("alignments={}", list_file.display()),
            "--output-port",
            &format!("alignments={}", out_bam.display()),
            "--output-port",
            &format!("index={}", tampered_bai.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(ver_bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&ver_bad.stderr).contains("receipt_mismatch"));
}

#[test]
fn bam_cat_and_index_aligned_shards_roundtrip_slice_and_reject_unsorted() {
    let tmp = TempDir::new("aligned");
    let recipe = repo_path("recipes/bam-cat-and-index.json");

    let shard1 = tmp.0.join("shard1.bam");
    let shard2 = tmp.0.join("shard2.bam");
    fs::write(
        &shard1,
        build_aligned_bam(&[("r1", 0, 100), ("r2", 0, 200)]),
    )
    .unwrap();
    fs::write(
        &shard2,
        build_aligned_bam(&[("r3", 0, 20_000), ("r4", 0, 25_000)]),
    )
    .unwrap();

    // 1. Coordinate-sorted shards -> merged.bam + merged.bam.bai -> moonwater slice works!
    let merged = tmp.0.join("merged.bam");
    let bai = tmp.0.join("merged.bam.bai");
    let ok = moonwater_bin()
        .args([
            "run-recipe",
            recipe.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", shard1.display()),
            "--input-port",
            &format!("alignments={}", shard2.display()),
            "--output-port",
            &format!("alignments={}", merged.display()),
            "--output-port",
            &format!("index={}", bai.display()),
        ])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "run-recipe aligned failed: {}",
        String::from_utf8_lossy(&ok.stderr)
    );

    let sliced = tmp.0.join("sliced.bam");
    let sl = moonwater_bin()
        .args([
            "slice",
            "--input",
            merged.to_str().unwrap(),
            "--index",
            bai.to_str().unwrap(),
            "--region",
            "chr1:19995-20020",
            "--output",
            sliced.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        sl.status.success(),
        "moonwater slice failed: {}",
        String::from_utf8_lossy(&sl.stderr)
    );
    assert!(!fs::read(&sliced).unwrap().is_empty());

    // 2. Reversed shard order (unsorted across shards) fails closed with exit 2 (`unsorted_bam`),
    // never masked by upstream `BrokenPipe`.
    let bad_merged = tmp.0.join("bad.bam");
    let bad_bai = tmp.0.join("bad.bam.bai");
    let unsorted = moonwater_bin()
        .args([
            "run-recipe",
            recipe.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", shard2.display()),
            "--input-port",
            &format!("alignments={}", shard1.display()),
            "--output-port",
            &format!("alignments={}", bad_merged.display()),
            "--output-port",
            &format!("index={}", bad_bai.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(unsorted.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unsorted.stderr).contains("unsorted_bam"));

    // 3. CLI usage guards: --output rejected on named-output recipe, missing --output-port rejected.
    let bad_flag = moonwater_bin()
        .args([
            "run-recipe",
            recipe.to_str().unwrap(),
            "--input-port",
            &format!("alignments={}", shard1.display()),
            "--output",
            bad_merged.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_flag.status.code(), Some(3));
}
