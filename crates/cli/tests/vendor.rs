//! Native integration tests for `moonwater vendor`.

#![cfg(not(target_arch = "wasm32"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use moonwater_cli::json::{parse_json, JsonValue};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "moonwater-vendor-{label}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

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

#[test]
fn vendor_list_reports_all_tools_and_emitted_files() {
    let human = moonwater_bin().args(["vendor", "--list"]).output().unwrap();
    assert!(
        human.status.success(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let stdout = String::from_utf8(human.stdout).unwrap();
    for tool_id in [
        "moonwater.bam-allele-counts",
        "moonwater.bam-depth",
        "moonwater.bam-filter",
        "moonwater.bam-mod-pileup",
        "moonwater.bam-redact",
        "moonwater.bam-stats",
        "moonwater.bcf-to-vcf",
        "moonwater.bed-complement",
        "moonwater.bed-intersect",
        "moonwater.bed-map",
        "moonwater.bed-merge",
        "moonwater.bed-nuc",
        "moonwater.bed-sample",
        "moonwater.bed-slop",
        "moonwater.bed-stats",
        "moonwater.bed-windows",
        "moonwater.bgzf-compress",
        "moonwater.chrom-rename",
        "moonwater.fastq-pair-check",
        "moonwater.gff-stats",
        "moonwater.gff-to-bed",
        "moonwater.gzip-decompress",
        "moonwater.redact",
        "moonwater.seq-detect",
        "moonwater.seq-filter",
        "moonwater.seq-kmer",
        "moonwater.seq-qual",
        "moonwater.seq-revcomp",
        "moonwater.seq-stats",
        "moonwater.seq-trim",
        "moonwater.vcf-bed-intersect",
        "moonwater.vcf-concordance",
        "moonwater.vcf-filter",
        "moonwater.vcf-normalize",
        "moonwater.vcf-stats",
        "moonwater.vcf-to-bcf",
    ] {
        assert!(stdout.contains(tool_id), "missing {tool_id} in:\n{stdout}");
    }
    assert!(stdout.contains("chrom_rename.rs"));
    assert!(stdout.contains("seq_detect.rs"));
    assert!(stdout.contains("moonwater-bamio/Cargo.toml"));
    assert!(stdout.contains("moonwater-bcfio/Cargo.toml"));
    assert!(stdout.contains("moonwater-bam-allele-counts/Cargo.toml"));
    assert!(stdout.contains("moonwater-bam-depth/Cargo.toml"));
    assert!(stdout.contains("moonwater-bam-mod-pileup/Cargo.toml"));
    assert!(stdout.contains("moonwater-bam-stats/Cargo.toml"));
    assert!(stdout.contains("moonwater-bcf-to-vcf/Cargo.toml"));
    assert!(stdout.contains("moonwater-bedio/Cargo.toml"));
    assert!(stdout.contains("moonwater-bed-complement/Cargo.toml"));
    assert!(stdout.contains("moonwater-bed-intersect/Cargo.toml"));
    assert!(stdout.contains("moonwater-bed-map/Cargo.toml"));
    assert!(stdout.contains("moonwater-bed-merge/Cargo.toml"));
    assert!(stdout.contains("moonwater-bed-nuc/Cargo.toml"));
    assert!(stdout.contains("moonwater-bed-sample/Cargo.toml"));
    assert!(stdout.contains("moonwater-bed-slop/Cargo.toml"));
    assert!(stdout.contains("moonwater-bed-windows/Cargo.toml"));
    assert!(stdout.contains("moonwater-bgzf-compress/Cargo.toml"));
    assert!(stdout.contains("moonwater-fastq-pair-check/Cargo.toml"));
    assert!(stdout.contains("moonwater-gffio/Cargo.toml"));
    assert!(stdout.contains("moonwater-gff-stats/Cargo.toml"));
    assert!(stdout.contains("moonwater-gff-to-bed/Cargo.toml"));
    assert!(stdout.contains("moonwater-gzip-decompress/Cargo.toml"));
    assert!(stdout.contains("moonwater-redact/Cargo.toml"));
    assert!(stdout.contains("moonwater-seqio/Cargo.toml"));
    assert!(stdout.contains("moonwater-seq-qual/Cargo.toml"));
    assert!(stdout.contains("moonwater-seq-trim/Cargo.toml"));
    assert!(stdout.contains("moonwater-vcfio/Cargo.toml"));
    assert!(stdout.contains("moonwater-vcf-bed-intersect/Cargo.toml"));
    assert!(stdout.contains("moonwater-vcf-concordance/Cargo.toml"));
    assert!(stdout.contains("moonwater-vcf-filter/Cargo.toml"));
    assert!(stdout.contains("moonwater-vcf-normalize/Cargo.toml"));
    assert!(stdout.contains("moonwater-vcf-stats/Cargo.toml"));
    assert!(stdout.contains("moonwater-vcf-to-bcf/Cargo.toml"));

    let json_out = moonwater_bin()
        .args(["vendor", "--list", "--json"])
        .output()
        .unwrap();
    assert!(json_out.status.success());
    let parsed = parse_json(std::str::from_utf8(&json_out.stdout).unwrap()).unwrap();
    let arr = parsed.as_array().unwrap();
    assert_eq!(arr.len(), 44);
    for adapter_id in [
        "moonwater.bam-allele-counts",
        "moonwater.bam-cat",
        "moonwater.bam-depth",
        "moonwater.bam-filter",
        "moonwater.bam-index",
        "moonwater.bam-mod-pileup",
        "moonwater.bam-redact",
        "moonwater.bam-stats",
        "moonwater.bcf-to-vcf",
        "moonwater.bgzf-compress",
        "moonwater.gzip-decompress",
        "moonwater.vcf-to-bcf",
    ] {
        let item = arr
            .iter()
            .find(|v| {
                v.as_object()
                    .and_then(|o| o.get("id"))
                    .and_then(JsonValue::as_str)
                    == Some(adapter_id)
            })
            .unwrap_or_else(|| panic!("{adapter_id} in vendor --list --json"));
        assert_eq!(
            item.as_object().and_then(|o| o.get("externalDependencies")),
            Some(&JsonValue::Int(1))
        );
    }
}

#[test]
fn vendor_seq_detect_emits_verbatim_single_file_compiles_and_enforces_overwrite_safety() {
    let tmp = TempDir::new("seq-detect");
    let out_dir = tmp.path().join("vendored");

    let first = moonwater_bin()
        .args([
            "vendor",
            "moonwater.seq-detect",
            "--out",
            out_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let payload = parse_json(std::str::from_utf8(&first.stdout).unwrap()).unwrap();
    assert_eq!(
        payload
            .as_object()
            .unwrap()
            .get("layout")
            .and_then(JsonValue::as_str),
        Some("single-file")
    );

    let vendored_src = out_dir.join("seq_detect.rs");
    let expected_src = std::fs::read_to_string(repo_root().join("crates/seq-detect/src/lib.rs"))
        .expect("read canonical seq-detect lib.rs");
    let actual_src = std::fs::read_to_string(&vendored_src).expect("read vendored seq_detect.rs");
    assert_eq!(actual_src, expected_src);

    let readme = std::fs::read_to_string(out_dir.join("README.md")).expect("read README.md");
    assert!(readme.contains("mod seq_detect;"));
    assert!(readme.contains("MIT OR Apache-2.0"));

    // Verify standalone compilation directly with rustc (zero external crates).
    let rlib = tmp.path().join("libseq_detect.rlib");
    let rustc_out = Command::new("rustc")
        .args([
            "--edition",
            "2021",
            "--crate-type",
            "lib",
            "--crate-name",
            "seq_detect",
            "-D",
            "warnings",
            "-o",
            rlib.to_str().unwrap(),
            vendored_src.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        rustc_out.status.success(),
        "rustc failed:\n{}",
        String::from_utf8_lossy(&rustc_out.stderr)
    );

    // Overwrite protection: without --force, must fail with exit code 2 and leave file intact.
    std::fs::write(&vendored_src, "// sentinel\n").unwrap();
    let refuse = moonwater_bin()
        .args([
            "vendor",
            "moonwater.seq-detect",
            "--out",
            out_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(refuse.status.code(), Some(2));
    let err = parse_json(std::str::from_utf8(&refuse.stderr).unwrap()).unwrap();
    assert_eq!(
        err.as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("file_exists")
    );
    assert_eq!(
        std::fs::read_to_string(&vendored_src).unwrap(),
        "// sentinel\n"
    );

    // With --force, overwrites cleanly and restores exact canonical source.
    let forced = moonwater_bin()
        .args([
            "vendor",
            "moonwater.seq-detect",
            "--out",
            out_dir.to_str().unwrap(),
            "--force",
        ])
        .output()
        .unwrap();
    assert!(
        forced.status.success(),
        "{}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&vendored_src).unwrap(),
        expected_src
    );
}

#[test]
fn vendor_seq_qual_emits_standalone_path_crates_that_pass_cargo_test_and_enforces_overwrite_safety()
{
    let tmp = TempDir::new("seq-qual");
    let out_dir = tmp.path().join("vendored");
    let target_dir = tmp.path().join("target");

    let first = moonwater_bin()
        .args([
            "vendor",
            "moonwater.seq-qual",
            "--out",
            out_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let payload = parse_json(std::str::from_utf8(&first.stdout).unwrap()).unwrap();
    assert_eq!(
        payload
            .as_object()
            .unwrap()
            .get("layout")
            .and_then(JsonValue::as_str),
        Some("path-crates")
    );

    let seqio_toml = std::fs::read_to_string(out_dir.join("moonwater-seqio/Cargo.toml")).unwrap();
    let qual_toml = std::fs::read_to_string(out_dir.join("moonwater-seq-qual/Cargo.toml")).unwrap();
    assert!(!seqio_toml.contains(".workspace"));
    assert!(!qual_toml.contains(".workspace"));
    assert!(!qual_toml.contains("[[bin]]"));
    assert!(qual_toml.contains(r#"moonwater-seqio = { path = "../moonwater-seqio" }"#));

    let expected_src = std::fs::read_to_string(repo_root().join("crates/seq-qual/src/lib.rs"))
        .expect("read canonical seq-qual lib.rs");
    let actual_src =
        std::fs::read_to_string(out_dir.join("moonwater-seq-qual/src/lib.rs")).unwrap();
    assert_eq!(actual_src, expected_src);

    // Must compile AND pass unit/doc tests standalone outside the Moonwater workspace, offline.
    let cargo_test = Command::new("cargo")
        .args([
            "test",
            "--offline",
            "--manifest-path",
            out_dir
                .join("moonwater-seq-qual/Cargo.toml")
                .to_str()
                .unwrap(),
        ])
        .env("CARGO_TARGET_DIR", &target_dir)
        .output()
        .unwrap();
    assert!(
        cargo_test.status.success(),
        "standalone cargo test failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&cargo_test.stdout),
        String::from_utf8_lossy(&cargo_test.stderr)
    );

    // Without --force, must refuse with exit code 2.
    let refuse = moonwater_bin()
        .args([
            "vendor",
            "moonwater.seq-qual",
            "--out",
            out_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(refuse.status.code(), Some(2));
    let err = parse_json(std::str::from_utf8(&refuse.stderr).unwrap()).unwrap();
    assert_eq!(
        err.as_object()
            .unwrap()
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("file_exists")
    );

    // With --force, succeeds cleanly.
    let forced = moonwater_bin()
        .args([
            "vendor",
            "moonwater.seq-qual",
            "--out",
            out_dir.to_str().unwrap(),
            "--force",
        ])
        .output()
        .unwrap();
    assert!(
        forced.status.success(),
        "{}",
        String::from_utf8_lossy(&forced.stderr)
    );
}

#[test]
fn vendor_all_remaining_path_crate_tools_compile_standalone_offline() {
    let tmp = TempDir::new("all-path-crates");
    let target_dir = tmp.path().join("target");

    for (tool_id, crate_name, crate_dir) in [
        (
            "moonwater.bed-complement",
            "moonwater-bed-complement",
            "bed-complement",
        ),
        (
            "moonwater.bed-intersect",
            "moonwater-bed-intersect",
            "bed-intersect",
        ),
        ("moonwater.bed-merge", "moonwater-bed-merge", "bed-merge"),
        ("moonwater.bed-slop", "moonwater-bed-slop", "bed-slop"),
        ("moonwater.bed-stats", "moonwater-bed-stats", "bed-stats"),
        (
            "moonwater.fastq-pair-check",
            "moonwater-fastq-pair-check",
            "fastq-pair-check",
        ),
        ("moonwater.seq-filter", "moonwater-seq-filter", "seq-filter"),
        ("moonwater.seq-kmer", "moonwater-seq-kmer", "seq-kmer"),
        (
            "moonwater.seq-revcomp",
            "moonwater-seq-revcomp",
            "seq-revcomp",
        ),
        ("moonwater.seq-stats", "moonwater-seq-stats", "seq-stats"),
        (
            "moonwater.vcf-bed-intersect",
            "moonwater-vcf-bed-intersect",
            "vcf-bed-intersect",
        ),
        (
            "moonwater.vcf-concordance",
            "moonwater-vcf-concordance",
            "vcf-concordance",
        ),
        ("moonwater.vcf-filter", "moonwater-vcf-filter", "vcf-filter"),
        (
            "moonwater.vcf-normalize",
            "moonwater-vcf-normalize",
            "vcf-normalize",
        ),
        ("moonwater.vcf-stats", "moonwater-vcf-stats", "vcf-stats"),
    ] {
        let out_dir = tmp.path().join(crate_dir);
        let res = moonwater_bin()
            .args(["vendor", tool_id, "--out", out_dir.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            res.status.success(),
            "vendor failed for {tool_id}:\n{}",
            String::from_utf8_lossy(&res.stderr)
        );

        let expected =
            std::fs::read_to_string(repo_root().join(format!("crates/{crate_dir}/src/lib.rs")))
                .unwrap();
        let actual =
            std::fs::read_to_string(out_dir.join(format!("{crate_name}/src/lib.rs"))).unwrap();
        assert_eq!(actual, expected, "source mismatch for {tool_id}");

        let check = Command::new("cargo")
            .args([
                "check",
                "--offline",
                "--manifest-path",
                out_dir
                    .join(format!("{crate_name}/Cargo.toml"))
                    .to_str()
                    .unwrap(),
            ])
            .env("CARGO_TARGET_DIR", &target_dir)
            .output()
            .unwrap();
        assert!(
            check.status.success(),
            "standalone cargo check failed for {tool_id}:\n{}",
            String::from_utf8_lossy(&check.stderr)
        );
    }
}

#[test]
fn vendor_bam_stats_bundles_bamio_and_passes_cargo_check() {
    let tmp = TempDir::new("bam-stats");
    let out_dir = tmp.path().join("vendored");
    let target_dir = tmp.path().join("target");

    let res = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bam-stats",
            "--out",
            out_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        res.status.success(),
        "vendor failed for moonwater.bam-stats:\n{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let payload = parse_json(std::str::from_utf8(&res.stdout).unwrap()).unwrap();
    let obj = payload.as_object().unwrap();
    assert_eq!(
        obj.get("layout").and_then(JsonValue::as_str),
        Some("path-crates")
    );

    let bamio_toml = std::fs::read_to_string(out_dir.join("moonwater-bamio/Cargo.toml")).unwrap();
    let stats_toml =
        std::fs::read_to_string(out_dir.join("moonwater-bam-stats/Cargo.toml")).unwrap();
    assert!(!bamio_toml.contains(".workspace"));
    assert!(!stats_toml.contains(".workspace"));
    assert!(!stats_toml.contains("[[bin]]"));
    assert!(stats_toml.contains(r#"moonwater-bamio = { path = "../moonwater-bamio" }"#));

    for rel in [
        "src/lib.rs",
        "src/error.rs",
        "src/reader.rs",
        "src/record.rs",
    ] {
        let expected =
            std::fs::read_to_string(repo_root().join(format!("crates/bamio/{rel}"))).unwrap();
        let actual =
            std::fs::read_to_string(out_dir.join(format!("moonwater-bamio/{rel}"))).unwrap();
        assert_eq!(actual, expected, "bamio source mismatch for {rel}");
    }
    let expected_stats =
        std::fs::read_to_string(repo_root().join("crates/bam-stats/src/lib.rs")).unwrap();
    let actual_stats =
        std::fs::read_to_string(out_dir.join("moonwater-bam-stats/src/lib.rs")).unwrap();
    assert_eq!(actual_stats, expected_stats);

    let check = Command::new("cargo")
        .args([
            "check",
            "--offline",
            "--manifest-path",
            out_dir
                .join("moonwater-bam-stats/Cargo.toml")
                .to_str()
                .unwrap(),
        ])
        .env("CARGO_TARGET_DIR", &target_dir)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "standalone cargo check failed for moonwater.bam-stats:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn vendor_bam_allele_counts_bundles_bamio_and_vcfio_and_passes_cargo_check() {
    let tmp = TempDir::new("bam-allele-counts");
    let out_dir = tmp.path().join("vendored");
    let target_dir = tmp.path().join("target");

    let res = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bam-allele-counts",
            "--out",
            out_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        res.status.success(),
        "vendor failed for moonwater.bam-allele-counts:\n{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let payload = parse_json(std::str::from_utf8(&res.stdout).unwrap()).unwrap();
    let obj = payload.as_object().unwrap();
    assert_eq!(
        obj.get("layout").and_then(JsonValue::as_str),
        Some("path-crates")
    );

    let counts_toml =
        std::fs::read_to_string(out_dir.join("moonwater-bam-allele-counts/Cargo.toml")).unwrap();
    assert!(!counts_toml.contains(".workspace"));
    assert!(!counts_toml.contains("[[bin]]"));
    assert!(counts_toml.contains(r#"moonwater-bamio = { path = "../moonwater-bamio" }"#));
    assert!(counts_toml.contains(r#"moonwater-vcfio = { path = "../moonwater-vcfio" }"#));

    let expected_src =
        std::fs::read_to_string(repo_root().join("crates/bam-allele-counts/src/lib.rs")).unwrap();
    let actual_src =
        std::fs::read_to_string(out_dir.join("moonwater-bam-allele-counts/src/lib.rs")).unwrap();
    assert_eq!(actual_src, expected_src);

    let check = Command::new("cargo")
        .args([
            "check",
            "--offline",
            "--manifest-path",
            out_dir
                .join("moonwater-bam-allele-counts/Cargo.toml")
                .to_str()
                .unwrap(),
        ])
        .env("CARGO_TARGET_DIR", &target_dir)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "standalone cargo check failed for moonwater.bam-allele-counts:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn vendor_bam_depth_bundles_bamio_and_bedio_and_passes_cargo_check() {
    let tmp = TempDir::new("bam-depth");
    let out_dir = tmp.path().join("vendored");
    let target_dir = tmp.path().join("target");

    let res = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bam-depth",
            "--out",
            out_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        res.status.success(),
        "vendor failed for moonwater.bam-depth:\n{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let payload = parse_json(std::str::from_utf8(&res.stdout).unwrap()).unwrap();
    let obj = payload.as_object().unwrap();
    assert_eq!(
        obj.get("layout").and_then(JsonValue::as_str),
        Some("path-crates")
    );

    let depth_toml =
        std::fs::read_to_string(out_dir.join("moonwater-bam-depth/Cargo.toml")).unwrap();
    assert!(!depth_toml.contains(".workspace"));
    assert!(!depth_toml.contains("[[bin]]"));
    assert!(depth_toml.contains(r#"moonwater-bamio = { path = "../moonwater-bamio" }"#));
    assert!(depth_toml.contains(r#"moonwater-bedio = { path = "../moonwater-bedio" }"#));

    let expected_depth =
        std::fs::read_to_string(repo_root().join("crates/bam-depth/src/lib.rs")).unwrap();
    let actual_depth =
        std::fs::read_to_string(out_dir.join("moonwater-bam-depth/src/lib.rs")).unwrap();
    assert_eq!(actual_depth, expected_depth);

    let check = Command::new("cargo")
        .args([
            "check",
            "--offline",
            "--manifest-path",
            out_dir
                .join("moonwater-bam-depth/Cargo.toml")
                .to_str()
                .unwrap(),
        ])
        .env("CARGO_TARGET_DIR", &target_dir)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "standalone cargo check failed for moonwater.bam-depth:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn vendor_bam_mod_pileup_bundles_bamio_and_passes_cargo_check() {
    let tmp = TempDir::new("bam-mod-pileup");
    let out_dir = tmp.path().join("vendored");
    let target_dir = tmp.path().join("target");

    let res = moonwater_bin()
        .args([
            "vendor",
            "moonwater.bam-mod-pileup",
            "--out",
            out_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        res.status.success(),
        "vendor failed for moonwater.bam-mod-pileup:\n{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let payload = parse_json(std::str::from_utf8(&res.stdout).unwrap()).unwrap();
    let obj = payload.as_object().unwrap();
    assert_eq!(
        obj.get("layout").and_then(JsonValue::as_str),
        Some("path-crates")
    );

    let bamio_toml = std::fs::read_to_string(out_dir.join("moonwater-bamio/Cargo.toml")).unwrap();
    let pileup_toml =
        std::fs::read_to_string(out_dir.join("moonwater-bam-mod-pileup/Cargo.toml")).unwrap();
    assert!(!bamio_toml.contains(".workspace"));
    assert!(!pileup_toml.contains(".workspace"));
    assert!(!pileup_toml.contains("[[bin]]"));
    assert!(pileup_toml.contains(r#"moonwater-bamio = { path = "../moonwater-bamio" }"#));

    let expected_src =
        std::fs::read_to_string(repo_root().join("crates/bam-mod-pileup/src/lib.rs")).unwrap();
    let actual_src =
        std::fs::read_to_string(out_dir.join("moonwater-bam-mod-pileup/src/lib.rs")).unwrap();
    assert_eq!(actual_src, expected_src);

    let check = Command::new("cargo")
        .args([
            "check",
            "--offline",
            "--manifest-path",
            out_dir
                .join("moonwater-bam-mod-pileup/Cargo.toml")
                .to_str()
                .unwrap(),
        ])
        .env("CARGO_TARGET_DIR", &target_dir)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "standalone cargo check failed for moonwater.bam-mod-pileup:\n{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn vendor_usage_errors_return_exit_code_3() {
    for args in [
        &["vendor", "moonwater.seq-qual"][..],
        &["vendor", "moonwater.unknown", "--out", "/tmp/unused"][..],
        &["vendor", "--list", "--out", "/tmp/unused"][..],
    ] {
        let out = moonwater_bin().args(args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(3),
            "expected exit code 3 for {:?}, got {:?}",
            args,
            out.status.code()
        );
    }
}
